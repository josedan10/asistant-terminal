//! Teams: one goal worked on by several agents in turn, in one isolated worktree.
//!
//! Rook plays the orchestrator. It routes each role (see [`crate::routing`]), starts a session for
//! the chosen agent and model, and waits for it. Stages run in order: planner, coder, tester,
//! reviewer. Only what a stage said (its summary) reaches the next one, never its transcript.
//! Reviewers may run side by side; every other role runs one candidate, so two agents never write
//! to the worktree at once.
//!
//! Team state lives in memory: a daemon restart ends a team's run, while the stage sessions it
//! started stay on the board like any other session.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rook_adapters::codex::Sandbox;
use rook_protocol::{EventKind, Role as Speaker, SessionState};
use serde::Serialize;
use tokio::task::JoinSet;

use crate::bus::Bus;
use crate::routing::{self, Candidate, Capacity, Complexity, Resolution, Role, RolesConfig};
use crate::sessions::{Adapter, Manager, SessionError, StartRequest};

/// Longest handoff kept for the next stage's prompt (characters).
pub const HANDOFF_MAX: usize = 2_000;
/// The order of the pipeline. The orchestrator is Rook itself, so it has no stage.
const STAGES: [Role; 4] = [Role::Planner, Role::Coder, Role::Tester, Role::Reviewer];

#[derive(Debug)]
pub enum TeamError {
    Unknown(String),
    /// Bad input for routing: an unknown profile, or a roles file that does not validate.
    Invalid(String),
    /// Worktrees are unavailable, or the repository could not be used.
    Worktree(String),
}

impl std::fmt::Display for TeamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TeamError::Unknown(id) => write!(f, "unknown team {id}"),
            TeamError::Invalid(m) | TeamError::Worktree(m) => f.write_str(m),
        }
    }
}

impl From<routing::RoutingError> for TeamError {
    fn from(e: routing::RoutingError) -> Self {
        TeamError::Invalid(e.to_string())
    }
}

/// Where the role profiles come from: the user's file (validated on every use) or fixed profiles.
#[derive(Clone)]
pub enum RolesSource {
    File(Option<PathBuf>),
    Fixed(Box<RolesConfig>),
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TeamStatus {
    Running,
    Done,
    Failed,
    Stopped,
    /// A role had no candidate that could take it now; the team waits for capacity.
    Deferred,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum StageState {
    Running,
    Done,
    Failed,
    Stopped,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Stage {
    pub role: Role,
    pub agent: String,
    pub model: Option<String>,
    pub session_id: Option<String>,
    pub state: StageState,
    pub detail: Option<String>,
}

/// Where a line of a team's plan came from.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum RoleSource {
    /// Routed from the profile when the team started.
    Routed,
    /// Chosen by a person (`teams.setRole`).
    Chosen,
    /// No candidate could take the role; `reason` says why.
    Unrouted,
}

/// One line of a team's plan: which agent and model takes a stage role.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RoleLine {
    pub role: Role,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub source: RoleSource,
    pub reason: Option<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Team {
    pub id: String,
    pub goal: String,
    pub profile: String,
    pub reason: String,
    pub status: TeamStatus,
    pub detail: Option<String>,
    pub worktree: PathBuf,
    pub stages: Vec<Stage>,
    /// The plan for the stage roles. Fixed when the team starts; a role not yet started can change.
    pub roles: Vec<RoleLine>,
    pub created_at: u64,
}

/// What a person asks for when starting a team.
pub struct TeamRequest {
    pub goal: String,
    /// A git repository; the team works in its own worktree of it.
    pub repo: PathBuf,
    pub tags: Vec<String>,
    pub complexity: Option<Complexity>,
    pub profile: Option<String>,
}

/// One team's shared state. The driver task and the control calls both touch it.
struct Run {
    team: Mutex<Team>,
    stop: AtomicBool,
    /// The plan as it was routed at the start, so clearing a choice can restore it.
    routed: Vec<RoleLine>,
    /// Roles whose stage has started. Taken under the team lock, so a choice cannot land after it.
    claimed: Mutex<BTreeSet<Role>>,
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Teams {
    sessions: Arc<Manager>,
    bus: Bus,
    roles: RolesSource,
    runs: Mutex<BTreeMap<String, Arc<Run>>>,
    counter: AtomicU64,
}

/// The role instruction each stage starts with.
fn instruction(role: Role) -> &'static str {
    match role {
        Role::Planner => {
            "You are the planner for this goal in this repository. Research the code, then reply with \
             a short plan: the files to change, the steps, and the risks. Do not edit files."
        }
        Role::Coder => {
            "You are the coder for this goal. Implement it in this repository, following the plan \
             where it fits; you have the last word on the implementation. Add or update tests for \
             what you change. Reply with a short summary of what you changed and why."
        }
        Role::Tester => {
            "You are the tester for this goal. Run the test suite, add the tests the change is \
             missing, and reply with what passes and what fails. Do not change behaviour to make a \
             test pass."
        }
        Role::Reviewer => {
            "You are the reviewer for this goal. Review the change for security, correctness, \
             practices and performance. Reply with findings, most severe first. Do not edit files."
        }
        Role::Orchestrator => "You are the orchestrator; there is no stage for you.",
    }
}

/// The prompt of one stage: its instruction, the goal, and the summaries of the stages before.
pub fn stage_prompt(role: Role, goal: &str, handoffs: &[(Role, String)]) -> String {
    let mut prompt = format!("{}\n\nGoal:\n{goal}", instruction(role));
    for (from, text) in handoffs {
        let short: String = text.chars().take(HANDOFF_MAX).collect();
        prompt.push_str(&format!("\n\nFrom the {}:\n{short}", from.name()));
    }
    prompt
}

/// The structured adapter an agent runs through, or why there is none yet.
pub fn adapter_for(agent: &str) -> Result<Adapter, String> {
    match agent {
        "claude" => Ok(Adapter::Claude),
        "codex" => Ok(Adapter::Codex),
        "grok" => Ok(Adapter::Grok),
        other => Err(format!("no structured adapter for {other} yet")),
    }
}

/// A model id: what the agents accept on their command line (letters, digits, `._-[]`).
fn valid_model(m: &str) -> bool {
    !m.is_empty()
        && !m.starts_with('-')
        && m.len() <= 100
        && m.chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-[]".contains(c))
}

/// How one stage's session is started: the agent's own command, in the worktree, with the role's
/// sandbox (Codex only; Claude's tools follow its permission settings).
pub fn stage_request(
    role: Role,
    pick: &Candidate,
    prompt: String,
    worktree: &Path,
    task: String,
) -> Result<StartRequest, String> {
    let adapter = adapter_for(&pick.agent)?;
    let model = if adapter.takes_model() {
        pick.model.as_deref()
    } else {
        None
    };
    let sandbox = match role {
        Role::Coder | Role::Tester => Sandbox::WorkspaceWrite,
        _ => Sandbox::ReadOnly,
    };
    Ok(StartRequest {
        agent: adapter.agent(),
        argv: adapter.argv(&prompt, model, Some(sandbox)),
        cwd: worktree.to_path_buf(),
        worktree: Some(worktree.to_path_buf()),
        env: BTreeMap::new(),
        task: Some(task),
        rows: 40,
        cols: 120,
        isolate: true,
        adapter: Some(adapter),
        prompt: Some(prompt),
        assisted: false,
    })
}

/// What a finished stage left for the next one: its summary, else its last words.
fn summary_of(events: &[crate::store::StoredEvent]) -> String {
    for e in events.iter().rev() {
        if let EventKind::Finished {
            summary: Some(text),
        } = &e.event.kind
        {
            return text.clone();
        }
    }
    for e in events.iter().rev() {
        if let EventKind::Message {
            role: Speaker::Assistant,
            text,
        } = &e.event.kind
        {
            return text.clone();
        }
    }
    String::new()
}

struct Outcome {
    state: StageState,
    summary: String,
}

impl Teams {
    pub fn new(sessions: Arc<Manager>, bus: Bus, roles: RolesSource) -> Self {
        Self {
            sessions,
            bus,
            roles,
            runs: Mutex::new(BTreeMap::new()),
            counter: AtomicU64::new(0),
        }
    }

    fn config(&self) -> Result<RolesConfig, TeamError> {
        match &self.roles {
            RolesSource::Fixed(cfg) => Ok((**cfg).clone()),
            RolesSource::File(path) => routing::load(path.as_deref()).map_err(TeamError::Invalid),
        }
    }

    async fn capacity(&self) -> Result<Capacity, TeamError> {
        let plans = self
            .bus
            .store()
            .plans_async()
            .await
            .map_err(|e| TeamError::Worktree(e.to_string()))?;
        Ok(routing::capacity(&plans))
    }

    /// How the roles would be routed for these tags right now. Nothing is started.
    pub async fn plan(
        &self,
        tags: &[String],
        complexity: Option<Complexity>,
        profile: Option<&str>,
    ) -> Result<Resolution, TeamError> {
        let cfg = self.config()?;
        let capacity = self.capacity().await?;
        let tags = routing::routing_tags(tags, complexity);
        Ok(routing::resolve(&cfg, profile, &tags, &capacity)?)
    }

    fn run(&self, id: &str) -> Result<Arc<Run>, TeamError> {
        locked(&self.runs)
            .get(id)
            .cloned()
            .ok_or_else(|| TeamError::Unknown(id.into()))
    }

    pub fn get(&self, id: &str) -> Result<Team, TeamError> {
        Ok(locked(&self.run(id)?.team).clone())
    }

    pub fn list(&self) -> Vec<Team> {
        locked(&self.runs)
            .values()
            .map(|r| locked(&r.team).clone())
            .collect()
    }

    /// Start a team: pick the profile, plan who takes each stage role, make the worktree, and run
    /// the stages in the background. Returns the team as it is at the start.
    pub async fn start(self: &Arc<Self>, req: TeamRequest) -> Result<Team, TeamError> {
        let cfg = self.config()?;
        let tags = routing::routing_tags(&req.tags, req.complexity);
        let capacity = self.capacity().await?;
        let resolution = routing::resolve(&cfg, req.profile.as_deref(), &tags, &capacity)?;
        let worktrees = self
            .sessions
            .worktrees()
            .cloned()
            .ok_or_else(|| TeamError::Worktree("worktrees are not available".into()))?;
        let repo = req.repo.clone();
        let entry = tokio::task::spawn_blocking(move || worktrees.create(&repo, None))
            .await
            .map_err(|e| TeamError::Worktree(e.to_string()))?
            .map_err(|e| TeamError::Worktree(e.to_string()))?;
        let id = format!(
            "t{:x}{:04x}",
            crate::sessions::now_ms(),
            self.counter.fetch_add(1, Ordering::Relaxed) & 0xffff
        );
        let routed = plan_lines(&resolution);
        let team = Team {
            id: id.clone(),
            goal: req.goal.clone(),
            profile: resolution.profile.clone(),
            reason: resolution.reason.clone(),
            status: TeamStatus::Running,
            detail: None,
            worktree: entry.path.clone(),
            stages: Vec::new(),
            roles: routed.clone(),
            created_at: crate::sessions::now_ms(),
        };
        let run = Arc::new(Run {
            team: Mutex::new(team.clone()),
            stop: AtomicBool::new(false),
            routed,
            claimed: Mutex::new(BTreeSet::new()),
        });
        locked(&self.runs).insert(id, run.clone());
        let plan = Plan {
            goal: req.goal,
            worktree: entry.path,
        };
        tokio::spawn(self.clone().drive(run, plan));
        Ok(team)
    }

    /// Choose who takes a stage role: `agent` (and `model`) for it, or `None` to go back to the
    /// routed choice. Only a role whose stage has not started can change, and only while the team
    /// runs or is waiting for a role.
    pub fn set_role(
        &self,
        id: &str,
        role: Role,
        agent: Option<String>,
        model: Option<String>,
    ) -> Result<Team, TeamError> {
        let run = self.run(id)?;
        if !STAGES.contains(&role) {
            return Err(TeamError::Invalid(
                "only the planner, coder, tester and reviewer have stages".into(),
            ));
        }
        let lines: Vec<RoleLine> = match agent.as_deref() {
            Some(agent) => {
                let adapter = adapter_for(agent).map_err(TeamError::Invalid)?;
                if let Some(m) = model.as_deref() {
                    if !adapter.takes_model() {
                        return Err(TeamError::Invalid(format!("{agent} picks its own model")));
                    }
                    if !valid_model(m) {
                        return Err(TeamError::Invalid(
                            "model must be an id like claude-sonnet-5-5".into(),
                        ));
                    }
                }
                vec![RoleLine {
                    role,
                    agent: Some(agent.to_string()),
                    model,
                    source: RoleSource::Chosen,
                    reason: None,
                }]
            }
            None => run
                .routed
                .iter()
                .filter(|l| l.role == role)
                .cloned()
                .collect(),
        };
        // Team before claims: the driver takes both in the same order.
        let mut team = locked(&run.team);
        let claimed = locked(&run.claimed);
        if !matches!(team.status, TeamStatus::Running | TeamStatus::Deferred) {
            return Err(TeamError::Invalid("the team has ended".into()));
        }
        if claimed.contains(&role) {
            return Err(TeamError::Invalid(format!(
                "the {} stage has already started",
                role.name()
            )));
        }
        team.roles.retain(|l| l.role != role);
        team.roles.extend(lines);
        team.roles.sort_by_key(|l| l.role);
        Ok(team.clone())
    }

    /// Ask a team to stop: its running stage sessions are stopped and no later stage starts.
    pub async fn stop(&self, id: &str) -> Result<Team, TeamError> {
        let run = self.run(id)?;
        run.stop.store(true, Ordering::SeqCst);
        let running: Vec<String> = locked(&run.team)
            .stages
            .iter()
            .filter(|s| s.state == StageState::Running)
            .filter_map(|s| s.session_id.clone())
            .collect();
        for session in running {
            // A session that already ended is fine: the driver records its state.
            let _ = self.sessions.stop(&session).await;
        }
        Ok(locked(&run.team).clone())
    }

    async fn drive(self: Arc<Self>, run: Arc<Run>, plan: Plan) {
        let mut handoffs: Vec<(Role, String)> = Vec::new();
        for role in STAGES {
            let Some(lines) = self.wait_for_picks(&run, role).await else {
                return finish(&run, TeamStatus::Stopped, None);
            };
            // Reviewers may run side by side; every other role runs its first candidate only.
            let picks: Vec<Candidate> = lines
                .iter()
                .map(|l| Candidate {
                    agent: l.agent.clone().unwrap_or_default(),
                    model: l.model.clone(),
                    effort: None,
                    for_tags: None,
                })
                .collect();
            let picks: Vec<Candidate> = if role == Role::Reviewer {
                picks
            } else {
                picks.into_iter().take(1).collect()
            };
            let prompt = stage_prompt(role, &plan.goal, &handoffs);
            let mut set = JoinSet::new();
            for pick in picks {
                let (me, run, prompt) = (self.clone(), run.clone(), prompt.clone());
                let (worktree, goal) = (plan.worktree.clone(), plan.goal.clone());
                set.spawn(async move {
                    let task = format!("{}: {goal}", role.name());
                    me.run_stage(&run, role, &pick, prompt, &worktree, task)
                        .await
                });
            }
            let mut outcomes = Vec::new();
            while let Some(joined) = set.join_next().await {
                match joined {
                    Ok(o) => outcomes.push(o),
                    Err(e) => outcomes.push(Outcome {
                        state: StageState::Failed,
                        summary: e.to_string(),
                    }),
                }
            }
            if let Some(bad) = outcomes.iter().find(|o| o.state != StageState::Done) {
                let status = match bad.state {
                    StageState::Stopped => TeamStatus::Stopped,
                    _ => TeamStatus::Failed,
                };
                let detail = (status == TeamStatus::Failed)
                    .then(|| format!("the {} stage failed", role.name()));
                return finish(&run, status, detail);
            }
            let summary = outcomes
                .iter()
                .map(|o| o.summary.as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            handoffs.push((role, summary));
        }
        finish(&run, TeamStatus::Done, None);
    }

    /// The lines that take `role`, claimed for its stage. While none does the team is deferred and
    /// waits for a person to choose one. `None` when the team is stopped meanwhile.
    async fn wait_for_picks(&self, run: &Run, role: Role) -> Option<Vec<RoleLine>> {
        loop {
            if run.stop.load(Ordering::SeqCst) {
                return None;
            }
            {
                let mut team = locked(&run.team);
                let mut claimed = locked(&run.claimed);
                let lines: Vec<RoleLine> = team
                    .roles
                    .iter()
                    .filter(|l| l.role == role && l.agent.is_some())
                    .cloned()
                    .collect();
                if !lines.is_empty() {
                    claimed.insert(role);
                    if team.status == TeamStatus::Deferred {
                        team.status = TeamStatus::Running;
                        team.detail = None;
                    }
                    return Some(lines);
                }
                let reason = team
                    .roles
                    .iter()
                    .find(|l| l.role == role)
                    .and_then(|l| l.reason.clone())
                    .unwrap_or_default();
                team.status = TeamStatus::Deferred;
                team.detail = Some(if reason.is_empty() {
                    format!("no {} candidate is configured", role.name())
                } else {
                    format!("no {} candidate can take this now ({reason})", role.name())
                });
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// One stage's session: start it, wait for it to end, and read what it said.
    async fn run_stage(
        &self,
        run: &Run,
        role: Role,
        pick: &Candidate,
        prompt: String,
        worktree: &Path,
        task: String,
    ) -> Outcome {
        let index = {
            let mut team = locked(&run.team);
            team.stages.push(Stage {
                role,
                agent: pick.agent.clone(),
                model: pick.model.clone(),
                session_id: None,
                state: StageState::Running,
                detail: None,
            });
            team.stages.len() - 1
        };
        let fail = |detail: String| {
            locked(&run.team).stages[index].state = StageState::Failed;
            locked(&run.team).stages[index].detail = Some(detail.clone());
            Outcome {
                state: StageState::Failed,
                summary: detail,
            }
        };
        let request = match stage_request(role, pick, prompt, worktree, task) {
            Ok(r) => r,
            Err(e) => return fail(e),
        };
        let live = match self.sessions.start(request).await {
            Ok(live) => live,
            Err(e) => return fail(describe(&e)),
        };
        locked(&run.team).stages[index].session_id = Some(live.id.clone());
        // A stop that came before the session was recorded has not stopped it yet.
        if run.stop.load(Ordering::SeqCst) {
            let _ = self.sessions.stop(&live.id).await;
        }
        let ended = match self.sessions.wait_ended(&live.id).await {
            Ok(state) => state,
            Err(e) => return fail(describe(&e)),
        };
        let state = match ended {
            SessionState::Done => StageState::Done,
            SessionState::Stopped => StageState::Stopped,
            _ => StageState::Failed,
        };
        let events = self
            .bus
            .store()
            .events_page_async(live.id.clone(), None, 500)
            .await
            .map(|p| p.events)
            .unwrap_or_default();
        let summary = summary_of(&events);
        locked(&run.team).stages[index].state = state;
        Outcome { state, summary }
    }
}

/// What the driver needs, fixed when the team starts.
struct Plan {
    goal: String,
    worktree: PathBuf,
}

/// The plan a resolution gives the stage roles: a line per agent that takes a role, or one line
/// saying that no candidate can take it and why.
fn plan_lines(resolution: &Resolution) -> Vec<RoleLine> {
    let mut lines = Vec::new();
    for role in STAGES {
        let assignment = &resolution.roles[&role];
        if assignment.picks.is_empty() {
            let why: Vec<String> = assignment
                .skipped
                .iter()
                .map(|s| {
                    format!(
                        "{}/{}: {}",
                        s.candidate.agent,
                        s.candidate.model.as_deref().unwrap_or("default"),
                        s.reason
                    )
                })
                .collect();
            lines.push(RoleLine {
                role,
                agent: None,
                model: None,
                source: RoleSource::Unrouted,
                reason: Some(why.join("; ")),
            });
            continue;
        }
        // Reviewers may run side by side; every other role runs its first candidate only.
        let take = if role == Role::Reviewer {
            assignment.picks.len()
        } else {
            1
        };
        for pick in assignment.picks.iter().take(take) {
            lines.push(RoleLine {
                role,
                agent: Some(pick.agent.clone()),
                model: pick.model.clone(),
                source: RoleSource::Routed,
                reason: None,
            });
        }
    }
    lines
}

fn finish(run: &Run, status: TeamStatus, detail: Option<String>) {
    let mut team = locked(&run.team);
    team.status = status;
    team.detail = detail;
}

fn describe(e: &SessionError) -> String {
    e.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stage_prompt_carries_the_goal_and_only_the_summaries_before_it() {
        let handoffs = vec![(Role::Planner, "edit src/math.ts".to_string())];
        let p = stage_prompt(Role::Coder, "add subtract", &handoffs);
        assert!(p.starts_with("You are the coder"));
        assert!(p.contains("Goal:\nadd subtract"));
        assert!(p.contains("From the planner:\nedit src/math.ts"));
        assert!(!p.contains("reviewer"), "a stage never sees later stages");
    }

    #[test]
    fn a_long_handoff_is_cut_to_the_limit() {
        let long = "x".repeat(HANDOFF_MAX + 500);
        let p = stage_prompt(Role::Tester, "g", &[(Role::Coder, long)]);
        assert_eq!(p.matches('x').count(), HANDOFF_MAX);
    }

    #[test]
    fn the_coder_and_tester_may_write_and_the_others_may_not() {
        let pick = Candidate {
            agent: "codex".into(),
            model: None,
            effort: None,
            for_tags: None,
        };
        let wt = Path::new("/tmp/wt");
        let coder = stage_request(Role::Coder, &pick, "p".into(), wt, "t".into()).unwrap();
        let reviewer = stage_request(Role::Reviewer, &pick, "p".into(), wt, "t".into()).unwrap();
        let sandbox = |argv: &[String]| {
            argv.windows(2)
                .find(|w| w[0] == "--sandbox" || w[0].contains("sandbox_mode"))
                .map(|w| w.join(" "))
                .unwrap_or_default()
        };
        assert!(
            sandbox(&coder.argv).contains("workspace-write"),
            "{:?}",
            coder.argv
        );
        assert!(
            !sandbox(&reviewer.argv).contains("workspace-write"),
            "{:?}",
            reviewer.argv
        );
    }

    #[test]
    fn an_agent_without_an_adapter_is_refused_for_its_stage() {
        let pick = Candidate {
            agent: "cursor".into(),
            model: None,
            effort: None,
            for_tags: None,
        };
        let err = stage_request(
            Role::Coder,
            &pick,
            "p".into(),
            Path::new("/tmp"),
            "t".into(),
        )
        .err()
        .expect("refused");
        assert_eq!(err, "no structured adapter for cursor yet");
    }

    #[test]
    fn the_summary_is_the_finished_summary_else_the_last_words() {
        use rook_protocol::AgentEvent;
        let ev = |kind| crate::store::StoredEvent {
            seq: 1,
            event: AgentEvent {
                session_id: "s".into(),
                parent_id: None,
                agent: rook_protocol::AgentKind::Claude,
                ts: 1,
                kind,
            },
        };
        let said = vec![ev(EventKind::Message {
            role: Speaker::Assistant,
            text: "I looked".into(),
        })];
        assert_eq!(summary_of(&said), "I looked");
        let finished = vec![
            ev(EventKind::Message {
                role: Speaker::Assistant,
                text: "I looked".into(),
            }),
            ev(EventKind::Finished {
                summary: Some("the plan".into()),
            }),
        ];
        assert_eq!(summary_of(&finished), "the plan");
    }
}
