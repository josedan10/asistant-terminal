//! Teams: one goal worked on by several agents in turn, in one isolated worktree.
//!
//! Rook routes each role (see [`crate::routing`]) and runs the orchestrator first: a read-only
//! session that decides which roles the goal needs and the task of each one. A small goal (open
//! the pull request, rename a function) gets one coder; a full feature gets the planner, coder,
//! tester and reviewer. Only those stages run, in that order. When the orchestrator cannot plan
//! (no candidate, it failed, or its reply is not a plan) every stage runs, as before.
//!
//! Only what a stage said (its summary) reaches the next one, never its transcript. Reviewers may
//! run side by side; every other role runs one candidate, so two agents never write to the
//! worktree at once. A team that has ended can take a follow-up goal: the orchestrator plans it
//! again in the same worktree, with what the last round left.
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
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;

use crate::bus::Bus;
use crate::routing::{self, Candidate, Capacity, Complexity, Resolution, Role, RolesConfig};
use crate::sessions::{Adapter, Manager, SessionError, StartRequest};

/// Longest handoff kept for the next stage's prompt (characters).
pub const HANDOFF_MAX: usize = 2_000;
/// Longest task the orchestrator may give one role (characters).
pub const TASK_MAX: usize = 1_000;
/// Longest goal, for a team and for each follow-up (characters).
pub const GOAL_MAX: usize = 4_000;
/// The order of the pipeline. The orchestrator plans it and has no stage of its own in it.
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
    /// 0 for the team's goal, then 1, 2… for each follow-up.
    pub round: u32,
}

/// One step of a round's plan: a stage role and the task it was given.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Step {
    pub role: Role,
    pub task: String,
}

/// Who decided the stages of the current round.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PlannedBy {
    /// The orchestrator has not answered yet.
    Pending,
    /// The orchestrator chose the steps.
    Orchestrator,
    /// The orchestrator could not plan, so every stage runs; `planNote` says why.
    Every,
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
    /// The plan for the stage roles. Routed when a round starts; a role not yet started can change.
    /// Once the orchestrator has planned, only the roles it chose are left.
    pub roles: Vec<RoleLine>,
    /// The current round's steps, in the order they run. Empty until it is planned.
    pub steps: Vec<Step>,
    pub planned_by: PlannedBy,
    /// Why every stage runs, when the orchestrator could not plan.
    pub plan_note: Option<String>,
    /// Goals given after the first one, oldest first. The current round works on the last.
    pub follow_ups: Vec<String>,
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
    /// The routing tags and the profile chosen at the start, so a follow-up is routed the same way.
    tags: Vec<String>,
    profile: String,
    /// The plan as it was routed at the start of the round, so clearing a choice can restore it.
    routed: Mutex<Vec<RoleLine>>,
    /// Roles whose stage has started this round. Taken under the team lock, so a choice cannot
    /// land after it.
    claimed: Mutex<BTreeSet<Role>>,
    /// What the last round left: its goal and each stage's summary, for a follow-up.
    last: Mutex<Option<Earlier>>,
}

/// A round that has ended, as the next one sees it: its goal and what each stage said.
#[derive(Clone, Debug, Default)]
pub struct Earlier {
    pub goal: String,
    pub handoffs: Vec<(Role, String)>,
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
            "You are the coder for this goal. Do your task in this repository, following the plan \
             where there is one; you have the last word on the implementation. When you change \
             behaviour, add or update its tests. Reply with a short summary of what you did and why."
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
        Role::Orchestrator => {
            "You are the orchestrator for this goal in this repository. Decide which roles the goal \
             needs and give each one its task. The roles, in the order they run: planner (researches \
             and plans, does not edit), coder (changes the code and runs git), tester (runs and adds \
             tests), reviewer (reviews the change, does not edit). Choose only the roles the goal \
             needs: a small or mechanical goal, such as a commit, a pull request or a rename, needs \
             only the coder; a new feature needs all four. Do not edit files. Reply with only this \
             JSON, no other text: {\"steps\":[{\"role\":\"coder\",\"task\":\"what the coder does\"}]}"
        }
    }
}

fn short(text: &str) -> String {
    text.chars().take(HANDOFF_MAX).collect()
}

/// What an earlier round left, as a prompt section.
fn earlier_section(earlier: Option<&Earlier>) -> String {
    let Some(e) = earlier else {
        return String::new();
    };
    let mut out = format!(
        "\n\nEarlier on this team (same worktree):\nGoal: {}",
        e.goal
    );
    for (from, text) in &e.handoffs {
        out.push_str(&format!("\nThe {} said: {}", from.name(), short(text)));
    }
    out
}

/// The orchestrator's prompt: its instruction, the goal, and what an earlier round left.
pub fn orchestrator_prompt(goal: &str, earlier: Option<&Earlier>) -> String {
    format!(
        "{}\n\nGoal:\n{goal}{}",
        instruction(Role::Orchestrator),
        earlier_section(earlier)
    )
}

/// The prompt of one stage: its instruction, the goal, the task the orchestrator gave it (if
/// any), what an earlier round left, and the summaries of the stages before it this round.
pub fn stage_prompt(
    role: Role,
    goal: &str,
    task: Option<&str>,
    earlier: Option<&Earlier>,
    handoffs: &[(Role, String)],
) -> String {
    let mut prompt = format!("{}\n\nGoal:\n{goal}", instruction(role));
    if let Some(task) = task {
        prompt.push_str(&format!("\n\nYour task:\n{task}"));
    }
    prompt.push_str(&earlier_section(earlier));
    for (from, text) in handoffs {
        prompt.push_str(&format!("\n\nFrom the {}:\n{}", from.name(), short(text)));
    }
    prompt
}

/// The steps in an orchestrator's reply: JSON `{"steps":[{"role","task"}]}`, possibly wrapped in
/// prose or a code fence. Each stage role at most once, each with a task; they run in pipeline
/// order whatever order they came in.
pub fn parse_steps(reply: &str) -> Result<Vec<Step>, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Reply {
        steps: Vec<Step>,
    }
    let (Some(from), Some(to)) = (reply.find('{'), reply.rfind('}')) else {
        return Err("the reply has no JSON".into());
    };
    if to < from {
        return Err("the reply has no JSON".into());
    }
    let parsed: Reply = serde_json::from_str(&reply[from..=to])
        .map_err(|e| format!("the reply is not a plan ({e})"))?;
    if parsed.steps.is_empty() {
        return Err("the plan has no steps".into());
    }
    let mut seen = BTreeSet::new();
    let mut steps = Vec::new();
    for step in parsed.steps {
        if !STAGES.contains(&step.role) {
            return Err(format!("{} is not a stage role", step.role.name()));
        }
        if !seen.insert(step.role) {
            return Err(format!("the {} appears twice", step.role.name()));
        }
        let task = step.task.trim();
        if task.is_empty() {
            return Err(format!("the {} has no task", step.role.name()));
        }
        if task.chars().count() > TASK_MAX {
            return Err(format!(
                "the {}'s task is longer than {TASK_MAX} characters",
                step.role.name()
            ));
        }
        steps.push(Step {
            role: step.role,
            task: task.to_string(),
        });
    }
    steps.sort_by_key(|s| STAGES.iter().position(|r| *r == s.role));
    Ok(steps)
}

/// The structured adapter an agent runs through, or why there is none yet.
pub fn adapter_for(agent: &str) -> Result<Adapter, String> {
    match agent {
        "claude" => Ok(Adapter::Claude),
        "codex" => Ok(Adapter::Codex),
        "grok" => Ok(Adapter::Grok),
        "antigravity" => Ok(Adapter::Antigravity),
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
            steps: Vec::new(),
            planned_by: PlannedBy::Pending,
            plan_note: None,
            follow_ups: Vec::new(),
            created_at: crate::sessions::now_ms(),
        };
        let run = Arc::new(Run {
            team: Mutex::new(team.clone()),
            stop: AtomicBool::new(false),
            tags,
            profile: resolution.profile.clone(),
            routed: Mutex::new(routed),
            claimed: Mutex::new(BTreeSet::new()),
            last: Mutex::new(None),
        });
        locked(&self.runs).insert(id, run.clone());
        let plan = Plan {
            goal: req.goal,
            worktree: entry.path,
            orchestrator: orchestrator_of(&resolution),
            round: 0,
            earlier: None,
        };
        tokio::spawn(self.clone().drive(run, plan));
        Ok(team)
    }

    /// Give a team that has ended another goal, in the same worktree: the roles are routed again
    /// with the team's profile, and the orchestrator plans the goal knowing what the last round
    /// left. Refused while the team still works or waits for a role.
    pub async fn follow_up(self: &Arc<Self>, id: &str, goal: String) -> Result<Team, TeamError> {
        let run = self.run(id)?;
        if !matches!(
            locked(&run.team).status,
            TeamStatus::Done | TeamStatus::Failed | TeamStatus::Stopped
        ) {
            return Err(TeamError::Invalid(
                "the team is still working; stop it or wait for it to end".into(),
            ));
        }
        let cfg = self.config()?;
        let capacity = self.capacity().await?;
        let resolution = routing::resolve_profile(
            &cfg,
            &run.profile,
            "follow-up on this team",
            &run.tags,
            &capacity,
        )?;
        let routed = plan_lines(&resolution);
        let (team, round) = {
            let mut team = locked(&run.team);
            let mut claimed = locked(&run.claimed);
            // Checked again under the lock: two follow-ups at once start one round.
            if !matches!(
                team.status,
                TeamStatus::Done | TeamStatus::Failed | TeamStatus::Stopped
            ) {
                return Err(TeamError::Invalid(
                    "the team is still working; stop it or wait for it to end".into(),
                ));
            }
            claimed.clear();
            *locked(&run.routed) = routed.clone();
            run.stop.store(false, Ordering::SeqCst);
            team.status = TeamStatus::Running;
            team.detail = None;
            team.roles = routed;
            team.steps = Vec::new();
            team.planned_by = PlannedBy::Pending;
            team.plan_note = None;
            team.follow_ups.push(goal.clone());
            (team.clone(), team.follow_ups.len() as u32)
        };
        let plan = Plan {
            goal,
            worktree: team.worktree.clone(),
            orchestrator: orchestrator_of(&resolution),
            round,
            earlier: locked(&run.last).clone(),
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
            None => locked(&run.routed)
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
        if team.planned_by != PlannedBy::Pending && !team.steps.iter().any(|s| s.role == role) {
            return Err(TeamError::Invalid(format!(
                "the {} is not in this round's plan",
                role.name()
            )));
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
        let end = |handoffs: Vec<(Role, String)>, status, detail| {
            *locked(&run.last) = Some(Earlier {
                goal: plan.goal.clone(),
                handoffs,
            });
            finish(&run, status, detail);
        };
        let Some(steps) = self.decide(&run, &plan).await else {
            return end(handoffs, TeamStatus::Stopped, None);
        };
        for step in steps {
            let role = step.role;
            let Some(lines) = self.wait_for_picks(&run, role).await else {
                return end(handoffs, TeamStatus::Stopped, None);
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
            let prompt = stage_prompt(
                role,
                &plan.goal,
                step.task.as_deref(),
                plan.earlier.as_ref(),
                &handoffs,
            );
            let mut set = JoinSet::new();
            for pick in picks {
                let (me, run) = (self.clone(), run.clone());
                let slot = Slot {
                    role,
                    pick,
                    prompt: prompt.clone(),
                    worktree: plan.worktree.clone(),
                    task: format!("{}: {}", role.name(), plan.goal),
                    round: plan.round,
                };
                set.spawn(async move { me.run_stage(&run, slot).await });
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
                return end(handoffs, status, detail);
            }
            let summary = outcomes
                .iter()
                .map(|o| o.summary.as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            handoffs.push((role, summary));
        }
        end(handoffs, TeamStatus::Done, None);
    }

    /// The round's steps: the orchestrator's plan, or every stage (without a task) when it cannot
    /// plan. The plan is written to the team, and role lines it left out are dropped. `None` when
    /// the team is stopped meanwhile.
    async fn decide(&self, run: &Run, plan: &Plan) -> Option<Vec<Planned>> {
        let every = |why: String| {
            let steps = STAGES
                .iter()
                .map(|r| Planned {
                    role: *r,
                    task: None,
                })
                .collect::<Vec<_>>();
            (
                steps,
                PlannedBy::Every,
                Some(format!("{why}; every stage runs")),
            )
        };
        let (steps, by, note) = match &plan.orchestrator {
            Err(why) => every(why.clone()),
            Ok(pick) => {
                if run.stop.load(Ordering::SeqCst) {
                    return None;
                }
                let prompt = orchestrator_prompt(&plan.goal, plan.earlier.as_ref());
                let task = format!("orchestrator: {}", plan.goal);
                let slot = Slot {
                    role: Role::Orchestrator,
                    pick: pick.clone(),
                    prompt,
                    worktree: plan.worktree.clone(),
                    task,
                    round: plan.round,
                };
                let outcome = self.run_stage(run, slot).await;
                match outcome.state {
                    StageState::Stopped => return None,
                    StageState::Failed | StageState::Running => {
                        every("the orchestrator failed".into())
                    }
                    StageState::Done => match parse_steps(&outcome.summary) {
                        Ok(steps) => (
                            steps
                                .into_iter()
                                .map(|s| Planned {
                                    role: s.role,
                                    task: Some(s.task),
                                })
                                .collect(),
                            PlannedBy::Orchestrator,
                            None,
                        ),
                        Err(e) => every(format!("the orchestrator gave no plan ({e})")),
                    },
                }
            }
        };
        let mut team = locked(&run.team);
        team.planned_by = by;
        team.plan_note = note;
        team.steps = steps
            .iter()
            .map(|s| Step {
                role: s.role,
                task: s.task.clone().unwrap_or_default(),
            })
            .collect();
        team.roles
            .retain(|l| steps.iter().any(|s| s.role == l.role));
        Some(steps)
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
    async fn run_stage(&self, run: &Run, slot: Slot) -> Outcome {
        let Slot {
            role,
            pick,
            prompt,
            worktree,
            task,
            round,
        } = slot;
        let index = {
            let mut team = locked(&run.team);
            team.stages.push(Stage {
                role,
                agent: pick.agent.clone(),
                model: pick.model.clone(),
                session_id: None,
                state: StageState::Running,
                detail: None,
                round,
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
        let request = match stage_request(role, &pick, prompt, &worktree, task) {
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

/// What the driver needs, fixed when a round starts.
struct Plan {
    goal: String,
    worktree: PathBuf,
    /// Who plans the round, or why no one can.
    orchestrator: Result<Candidate, String>,
    round: u32,
    earlier: Option<Earlier>,
}

/// Everything one stage's session needs to start: who runs it, with what prompt, where, and for
/// which round.
struct Slot {
    role: Role,
    pick: Candidate,
    prompt: String,
    worktree: PathBuf,
    task: String,
    round: u32,
}

/// A step as the driver runs it: no task when every stage runs without a plan.
struct Planned {
    role: Role,
    task: Option<String>,
}

/// The orchestrator a resolution picked, or why there is none that can run.
fn orchestrator_of(resolution: &Resolution) -> Result<Candidate, String> {
    let Some(assignment) = resolution.roles.get(&Role::Orchestrator) else {
        return Err("the profile has no orchestrator".into());
    };
    let Some(pick) = assignment.picks.first() else {
        return Err("no orchestrator candidate can take this now".into());
    };
    adapter_for(&pick.agent)
        .map_err(|e| format!("the orchestrator cannot run ({e})"))
        .map(|_| pick.clone())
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
        let p = stage_prompt(Role::Coder, "add subtract", None, None, &handoffs);
        assert!(p.starts_with("You are the coder"));
        assert!(p.contains("Goal:\nadd subtract"));
        assert!(p.contains("From the planner:\nedit src/math.ts"));
        assert!(!p.contains("Your task"), "no task without a plan");
        assert!(!p.contains("reviewer"), "a stage never sees later stages");
    }

    #[test]
    fn a_stage_prompt_carries_its_task_and_the_earlier_round() {
        let earlier = Earlier {
            goal: "add subtract".into(),
            handoffs: vec![(Role::Coder, "added subtract in math.ts".into())],
        };
        let p = stage_prompt(
            Role::Coder,
            "open the pull request",
            Some("push the branch and open a PR"),
            Some(&earlier),
            &[],
        );
        assert!(p.contains("Goal:\nopen the pull request"));
        assert!(p.contains("Your task:\npush the branch and open a PR"));
        assert!(p.contains("Earlier on this team (same worktree):\nGoal: add subtract"));
        assert!(p.contains("The coder said: added subtract in math.ts"));
    }

    #[test]
    fn the_orchestrator_prompt_asks_for_json_steps() {
        let p = orchestrator_prompt("open the pull request", None);
        assert!(p.starts_with("You are the orchestrator"));
        assert!(p.contains(r#"{"steps":[{"role":"coder","task":"#));
        assert!(p.contains("Goal:\nopen the pull request"));
        assert!(!p.contains("Earlier on this team"));
    }

    #[test]
    fn a_long_handoff_is_cut_to_the_limit() {
        let long = "x".repeat(HANDOFF_MAX + 500);
        let p = stage_prompt(Role::Tester, "g", None, None, &[(Role::Coder, long)]);
        assert_eq!(p.matches('x').count(), HANDOFF_MAX);
    }

    #[test]
    fn the_orchestrators_steps_are_read_from_its_reply_in_pipeline_order() {
        let reply = "Here is the plan:\n```json\n{\"steps\":[\
            {\"role\":\"reviewer\",\"task\":\"check it\"},\
            {\"role\":\"coder\",\"task\":\"  open the PR  \"}]}\n```";
        let steps = parse_steps(reply).unwrap();
        assert_eq!(
            steps,
            vec![
                Step {
                    role: Role::Coder,
                    task: "open the PR".into()
                },
                Step {
                    role: Role::Reviewer,
                    task: "check it".into()
                },
            ]
        );
    }

    #[test]
    fn a_reply_that_is_not_a_good_plan_is_refused() {
        let err = |r: &str| parse_steps(r).unwrap_err();
        assert_eq!(err("I would use the coder."), "the reply has no JSON");
        assert_eq!(err("} {"), "the reply has no JSON");
        assert!(err("{nope}").starts_with("the reply is not a plan"));
        assert_eq!(err(r#"{"steps":[]}"#), "the plan has no steps");
        assert!(err(r#"{"steps":[{"role":"pilot","task":"t"}]}"#).starts_with("the reply is not"));
        assert_eq!(
            err(r#"{"steps":[{"role":"orchestrator","task":"t"}]}"#),
            "orchestrator is not a stage role"
        );
        assert_eq!(
            err(r#"{"steps":[{"role":"coder","task":"a"},{"role":"coder","task":"b"}]}"#),
            "the coder appears twice"
        );
        assert_eq!(
            err(r#"{"steps":[{"role":"tester","task":"  "}]}"#),
            "the tester has no task"
        );
        let long = format!(
            r#"{{"steps":[{{"role":"coder","task":"{}"}}]}}"#,
            "x".repeat(TASK_MAX + 1)
        );
        assert!(err(&long).contains("longer than 1000"));
        assert!(
            err(r#"{"steps":[{"role":"coder","task":"t","shell":"rm"}]}"#)
                .starts_with("the reply is not a plan")
        );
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
