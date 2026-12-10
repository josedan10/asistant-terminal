//! Teams: one goal worked on by several agents in turn, in one isolated worktree.
//!
//! Rook routes each role (see [`crate::routing`]) and runs the orchestrator first: a read-only
//! session that decides which roles the goal needs and the task of each one. A small goal (open
//! the pull request, rename a function) gets one coder; a full feature gets the planner, coder,
//! tester and reviewer. Only those stages run, in that order. When the orchestrator cannot plan
//! (no candidate, it failed, or its reply is not a plan) the coder alone works on the goal, and
//! the team's `planNote` says why.
//!
//! The planner knows the change once it has read the code, so it ends with `NEXT:` and the later
//! steps that still have work (or `none`). The others are dropped from the round (`dropped`): a
//! goal that turns out to be a docs edit does not run a tester and a reviewer. The planner can only
//! drop steps, never add one.
//!
//! Every stage's prompt starts with the four roles and the stage's own files, goal and duties. The
//! reviewer ends with a verdict; open comments send the round back to the coder, tester and
//! reviewer, in that order, until none is left (at most [`MAX_REVISIONS`] times).
//!
//! A stage that fails (a non-zero exit, a signing error) does not end the round: its summary goes
//! on as a note that starts `(the {role} stage failed)`, the later steps still run, and the team is
//! failed once they and any revisions are done. Only a stop or a queued message ends a round early.
//!
//! Only what a stage said (its summary, or its last reply when that is longer) reaches the next
//! one, never its transcript; each reviewer's is cut on its own. Reviewers may
//! run side by side; every other role runs one candidate, so two agents never write to the
//! worktree at once. A person can message a team at any time. A team that has ended starts a new
//! round on the message at once; a team that is working queues it, and before its next step the
//! orchestrator plans a new round with the message and what is left of the current one, so it can
//! keep, change or drop the steps not done yet. Every round runs in the same worktree.
//!
//! A message sent while the team works continues the flow rather than replacing it: the round it
//! starts keeps the goal and adds the message to it, hands on what finished stages said, and keeps
//! the pending steps when the orchestrator cannot plan.
//!
//! A person can choose who takes any role, when the team starts or before the role's stage does.
//! A choice holds for later rounds too, until it is cleared.
//!
//! A team's state is saved to the store as it changes. After a daemon restart the teams are read
//! back (see [`Teams::restore`]): the whole flow stays readable, and a team that was working is
//! stopped (its run ended with the daemon) and can take a new message. The stage sessions stay in
//! the store like any other session.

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
/// Most times a reviewer's open comments send a round back to the coder, tester and reviewer.
pub const MAX_REVISIONS: u32 = 3;
/// Longest task the orchestrator may give one role (characters).
pub const TASK_MAX: usize = 1_000;
/// Longest goal, for a team and for each follow-up (characters).
pub const GOAL_MAX: usize = 4_000;
/// Most messages a team holds for its orchestrator at once.
pub const QUEUE_MAX: usize = 20;
/// How often a working team's state is written to the store.
const SAVE_EVERY: Duration = Duration::from_millis(500);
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

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TeamStatus {
    Running,
    Done,
    Failed,
    Stopped,
    /// A role had no candidate that could take it now; the team waits for capacity.
    Deferred,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum StageState {
    Running,
    Done,
    Failed,
    Stopped,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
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
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PlannedBy {
    /// The orchestrator has not answered yet.
    Pending,
    /// The orchestrator chose the steps.
    Orchestrator,
    /// The orchestrator could not plan, so the coder alone works on the goal; `planNote` says why.
    /// The name is kept for the wire.
    Every,
}

/// Where a line of a team's plan came from.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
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
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RoleLine {
    pub role: Role,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub source: RoleSource,
    pub reason: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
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
    /// Why the coder alone runs, when the orchestrator could not plan.
    pub plan_note: Option<String>,
    /// Steps of the current round the planner found no work for; they do not run.
    pub dropped: Vec<Step>,
    /// Goals given after the first one, oldest first. The current round works on the last.
    pub follow_ups: Vec<String>,
    /// Messages sent while the team works, oldest first. Before its next step the orchestrator
    /// takes them all as the goal of a new round.
    pub queued: Vec<String>,
    pub created_at: u64,
}

/// Who a person chose for a role, over the routed candidate.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoleChoice {
    pub role: Role,
    pub agent: String,
    pub model: Option<String>,
}

type Choices = BTreeMap<Role, RoleChoice>;

/// What is stored for a team: its state, the routing tags a follow-up is routed with, and the
/// roles a person chose.
#[derive(Serialize, Deserialize)]
struct Saved {
    team: Team,
    tags: Vec<String>,
    #[serde(default)]
    choices: Vec<RoleChoice>,
}

/// What a person asks for when starting a team.
pub struct TeamRequest {
    pub goal: String,
    /// A git repository; the team works in its own worktree of it.
    pub repo: PathBuf,
    pub tags: Vec<String>,
    pub complexity: Option<Complexity>,
    pub profile: Option<String>,
    /// Roles the person chose an agent and model for; the others are routed.
    pub choices: Vec<RoleChoice>,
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
    /// The roles a person chose, applied over the routed plan in every round.
    choices: Mutex<Choices>,
    /// Roles whose stage has started this round. Taken under the team lock, so a choice cannot
    /// land after it.
    claimed: Mutex<BTreeSet<Role>>,
    /// What the last round left: its goal and each stage's summary, for a follow-up.
    last: Mutex<Option<Earlier>>,
}

/// A round that has ended, as the next one sees it: its goal, what each stage said, and, when it
/// ended before every step ran, why and which steps were left.
#[derive(Clone, Debug, Default)]
pub struct Earlier {
    pub goal: String,
    pub handoffs: Vec<(Role, String)>,
    /// Why the round ended early: a message came, a person stopped it, or a stage failed.
    pub cut: Option<String>,
    /// The steps that did not finish, in order (the task is empty when there was no plan).
    pub unfinished: Vec<Step>,
    /// The next round continues this one: a person added to it while the team worked.
    pub live: bool,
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
             a short plan. Only the start of your reply reaches the coder, so begin with these, in \
             this order: the files to change, the change to make in each, and how to verify it \
             (the commands or tests to run). Put the risks after them. Do not edit files."
        }
        Role::Coder => {
            "You are the coder for this goal. Do your task in this repository. When the planner left \
             a plan, start from it and open the files it names first; you have the last word on the \
             implementation. When you change behaviour, add or update its tests. Reply with a short \
             summary of what you did and why."
        }
        Role::Tester => {
            "You are the tester for this goal. Run the test suite, add the tests the change is \
             missing, and reply with what passes and what fails. Do not change behaviour to make a \
             test pass."
        }
        Role::Reviewer => {
            "You are the reviewer for this goal. Review the change for security, correctness, \
             practices and performance. Reply with findings, most severe first. Do not edit files. \
             Raise every comment that must be fixed now, in this one reply: the coder gets only \
             what you list, and each new comment on a later review costs the team another round. \
             End your reply with one line: `VERDICT: APPROVED` when no comment is left open, or \
             `VERDICT: COMMENTS` when you leave any comment that must be fixed."
        }
        Role::Orchestrator => {
            "You are the orchestrator for this goal in this repository. Decide which roles the goal \
             needs and give each one its task. The roles, in the order they run: planner (researches \
             and plans, does not edit), coder (changes the code and runs git), tester (runs and adds \
             tests), reviewer (reviews the change, does not edit). Every role you add is a full \
             session, so choose the smallest set of roles that gets the goal done: a small or \
             mechanical goal, such as a commit, a pull request or a rename, needs only the coder, \
             and so does a change to documentation or other text alone (no tester, no reviewer). \
             Add the planner, tester or reviewer only when it has its own deliverable, and name \
             that deliverable in its task (for example: the files and steps for a change across \
             modules; tests for a case the coder will not cover; a review of a security-sensitive \
             change). When you cannot tell how big the change is without research, add the \
             planner: once it has read the code it drops the later steps that have nothing to do. \
             Do not edit files. Reply with only this JSON, no other text: \
             {\"steps\":[{\"role\":\"coder\",\"task\":\"what the coder does\"}]}"
        }
    }
}

/// What every stage is told before it starts: the four roles and their standing jobs, then the
/// files, goal and responsibilities of the stage it is.
fn roles_brief(role: Role) -> String {
    let (files, goal, duties) = match role {
        Role::Planner => (
            "none. You are read-only: do not create, edit or delete any file.",
            "a plan the coder can follow without asking you anything.",
            "Start with the exact files to change, the change in each, and how to verify it; \
             then the risks.",
        ),
        Role::Coder => (
            "the files the plan or your task names, and the tests that cover them. \
             Touch no other file; if one is needed, say why in your reply.",
            "the goal done in the code, and every review comment answered.",
            "Implement the change; you have the last word on how. Fix each open review comment \
             you are given. Add or update the tests for what you change. Reply with what you \
             changed, file by file.",
        ),
        Role::Tester => (
            "test files only: the test modules and test directories for the change. Do not edit \
             any other file.",
            "the change is covered by tests that pass.",
            "Run the test suite, add or update the tests the change is missing, and reply with \
             what passes and what fails. Never change behaviour to make a test pass; report the \
             failure instead.",
        ),
        Role::Reviewer => (
            "none. You are read-only: do not create, edit or delete any file.",
            "a change with no open comment left.",
            "Review the change for security, correctness, practices and performance. List each \
             comment with its file and line, most severe first. Review only what the change \
             touched. End with `VERDICT: APPROVED` or `VERDICT: COMMENTS`.",
        ),
        Role::Orchestrator => return String::new(),
    };
    format!(
        "The team and its roles:\n\
         - planner: researches the code and plans the change. Does not edit files.\n\
         - coder: implements the change and has the last word on the implementation.\n\
         - tester: runs the tests and adds the missing ones. Does not change behaviour to make a \
         test pass.\n\
         - reviewer: reviews the change and leaves comments. Does not edit files.\n\
         When the reviewer leaves comments, the coder fixes them, the tester updates the tests and \
         the reviewer reviews again, until no comment is open.\n\n\
         You are the {name}.\n\
         Files you may touch: {files}\n\
         Your goal: {goal}\n\
         Your responsibilities: {duties}",
        name = role.name()
    )
}

/// What a reviewer said about the change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// No comment is left open.
    Approved,
    /// The reviewer left comments that must be fixed.
    Comments,
}

/// The verdict in a reviewer's reply: its last `VERDICT:` line. `None` when it has none.
pub fn parse_verdict(reply: &str) -> Option<Verdict> {
    let word = last_line_value(reply, "verdict")?.to_ascii_lowercase();
    if word.starts_with("approved") {
        Some(Verdict::Approved)
    } else if word.starts_with("comments") {
        Some(Verdict::Comments)
    } else {
        None
    }
}

/// The value of the last `key:` line of a reply, without markdown emphasis or code marks.
fn last_line_value(reply: &str, key: &str) -> Option<String> {
    reply.lines().rev().find_map(|l| {
        let l = l.trim().trim_matches(|c: char| c == '*' || c == '`');
        let (k, value) = l.split_once(':')?;
        k.trim_matches(|c: char| c == '*' || c == '`' || c.is_whitespace())
            .eq_ignore_ascii_case(key)
            .then(|| {
                value
                    .trim()
                    .trim_matches(|c: char| c == '*' || c == '`')
                    .to_string()
            })
    })
}

/// The later steps a planner says still have work: its last `NEXT:` line, roles separated by
/// commas or spaces (`NEXT: coder, reviewer`), or `NEXT: none`. `None` when it has no such line
/// or names anything but the coder, tester or reviewer; then every planned step runs.
pub fn parse_next(reply: &str) -> Option<BTreeSet<Role>> {
    let value = last_line_value(reply, "next")?;
    let words: Vec<String> = value
        .split(|c: char| c == ',' || c.is_whitespace())
        .map(|w| {
            w.trim_matches(|c: char| c == '.' || c == '`')
                .to_ascii_lowercase()
        })
        .filter(|w| !w.is_empty() && w != "and" && w != "the")
        .collect();
    if words.is_empty() {
        return None;
    }
    if words == ["none"] {
        return Some(BTreeSet::new());
    }
    words
        .iter()
        .map(|w| match w.as_str() {
            "coder" => Some(Role::Coder),
            "tester" => Some(Role::Tester),
            "reviewer" => Some(Role::Reviewer),
            _ => None,
        })
        .collect()
}

/// What the planner is told about the steps after it this round, so it can drop the ones its
/// research shows have nothing to do. Empty when no step follows it.
pub fn next_section(later: &[Role]) -> String {
    if later.is_empty() {
        return String::new();
    }
    let names: Vec<&str> = later.iter().map(|r| r.name()).collect();
    format!(
        "\n\nAfter you this round: {}. End your reply with one line, `NEXT:` and those that \
         still have work once you know the change (for example `NEXT: coder`), or `NEXT: none` \
         when nothing needs to change. The others do not run. Leave out the tester when no \
         behaviour changes (documentation or other text only), and the reviewer when the change \
         is small and low risk.",
        names.join(", ")
    )
}

/// Whether the reviewers' replies leave a comment open. One reviewer asking for changes is
/// enough; a reply with no verdict raises none.
fn has_open_comments(replies: &[String]) -> bool {
    replies
        .iter()
        .any(|r| parse_verdict(r) == Some(Verdict::Comments))
}

/// The task of a stage that answers the reviewer's open comments.
fn revision_task(role: Role) -> String {
    match role {
        Role::Coder => "The reviewer left open comments (see From the reviewer). Fix every one in \
                        the files it names, and reply with what you changed."
            .into(),
        Role::Tester => "The coder changed the code to answer the reviewer's comments. Update or \
                         add the tests for those changes, run the suite, and reply with what \
                         passes and what fails."
            .into(),
        _ => "Review the change again: check that each of your earlier comments is fixed and look \
              at what the fixes touched. Raise only a comment the fixes introduced or one you \
              missed before that is a bug or a security problem; leave style and extra-test \
              wishes out. End with `VERDICT: APPROVED` only when no comment is open."
            .into(),
    }
}

/// The task a stage's session is listed under: `coder: goal`, and `coder (revision 2/3): goal`
/// when it answers the reviewer's comments, so the repeated steps of a team can be told apart.
pub fn session_task(role: Role, revision: u32, goal: &str) -> String {
    if revision == 0 {
        format!("{}: {goal}", role.name())
    } else {
        format!(
            "{} (revision {revision}/{MAX_REVISIONS}): {goal}",
            role.name()
        )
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
    let mut out = "\n\nEarlier on this team (same worktree):".to_string();
    // A round that continues this one already has its goal as the start of its own.
    if !e.live {
        out.push_str(&format!("\nGoal: {}", e.goal));
    }
    for (from, text) in &e.handoffs {
        out.push_str(&format!("\nThe {} said: {}", from.name(), short(text)));
    }
    if let Some(cut) = &e.cut {
        out.push_str(&format!("\nIt ended before every step ran: {cut}."));
    }
    if !e.unfinished.is_empty() {
        out.push_str("\nNot done yet:");
        for step in &e.unfinished {
            if step.task.is_empty() {
                out.push_str(&format!("\n- the {}", step.role.name()));
            } else {
                out.push_str(&format!("\n- the {}: {}", step.role.name(), step.task));
            }
        }
    }
    out
}

/// The orchestrator's prompt: its instruction, the goal, and what an earlier round left. When
/// that round left steps undone, it decides whether they still matter.
pub fn orchestrator_prompt(goal: &str, earlier: Option<&Earlier>) -> String {
    let mut prompt = format!(
        "{}\n\nGoal:\n{goal}{}",
        instruction(Role::Orchestrator),
        earlier_section(earlier)
    );
    if earlier.is_some_and(|e| e.live) {
        prompt.push_str(
            "\n\nThe team is in the middle of this work and a person added instructions (the \
             last part of the goal). The work continues, so do not start over. From what has \
             finished and what is not done yet, plan the steps still to run: keep the pending \
             steps and refine their tasks, add a step when the new instructions need one, and \
             drop one only when they replace it. When they ask for more changes, put the coder \
             first with the new work, and keep the tester and reviewer after it when they have \
             not run or the change needs them again. Do not repeat a finished step unless the \
             new instructions need it.",
        );
    } else if earlier.is_some_and(|e| !e.unfinished.is_empty()) {
        prompt.push_str(
            "\n\nThe goal above is a person's new message to this team. Plan what the team does \
             now: keep the steps not done yet, change them, or drop them if the message replaces \
             them. When the message asks for more changes and the tester or reviewer has not run \
             yet, put the coder first with the new work and keep them after it, so all the work \
             is tested and reviewed once. Do not repeat a step that already finished unless the \
             message needs it again.",
        );
    }
    prompt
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
    let mut prompt = format!(
        "{}\n\n{}\n\nGoal:\n{goal}",
        instruction(role),
        roles_brief(role)
    );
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

/// Whether a chosen agent can run a stage, and its model is one it accepts.
fn check_choice(agent: &str, model: Option<&str>) -> Result<(), TeamError> {
    let adapter = adapter_for(agent).map_err(TeamError::Invalid)?;
    if let Some(m) = model {
        if !adapter.takes_model() {
            return Err(TeamError::Invalid(format!("{agent} picks its own model")));
        }
        if !valid_model(m) {
            return Err(TeamError::Invalid(
                "model must be an id like claude-sonnet-5-5".into(),
            ));
        }
    }
    Ok(())
}

/// The choices of a start request, checked: each role once, on an agent that can run it.
fn checked_choices(choices: Vec<RoleChoice>) -> Result<Choices, TeamError> {
    let mut out = Choices::new();
    for c in choices {
        check_choice(&c.agent, c.model.as_deref())?;
        let role = c.role;
        if out.insert(role, c).is_some() {
            return Err(TeamError::Invalid(format!(
                "the {} is chosen twice",
                role.name()
            )));
        }
    }
    Ok(out)
}

fn chosen_line(c: &RoleChoice) -> RoleLine {
    RoleLine {
        role: c.role,
        agent: Some(c.agent.clone()),
        model: c.model.clone(),
        source: RoleSource::Chosen,
        reason: None,
    }
}

/// The routed plan with the person's choices in place of the stage roles they cover.
fn with_choices(mut lines: Vec<RoleLine>, choices: &Choices) -> Vec<RoleLine> {
    for c in choices.values().filter(|c| STAGES.contains(&c.role)) {
        lines.retain(|l| l.role != c.role);
        lines.push(chosen_line(c));
    }
    lines.sort_by_key(|l| l.role);
    lines
}

/// Who plans a round: the person's choice, else what routing picked.
fn orchestrator_for(resolution: &Resolution, choices: &Choices) -> Result<Candidate, String> {
    match choices.get(&Role::Orchestrator) {
        Some(c) => Ok(Candidate {
            agent: c.agent.clone(),
            model: c.model.clone(),
            effort: None,
            for_tags: None,
        }),
        None => orchestrator_of(resolution),
    }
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

/// What a finished stage left for the next one: the longer of its finished summary and its last
/// words. Some adapters cap the summary (Antigravity's is about 200 bytes), which would drop a
/// plan before the handoff limit applies.
fn summary_of(events: &[crate::store::StoredEvent]) -> String {
    let summary = events.iter().rev().find_map(|e| match &e.event.kind {
        EventKind::Finished {
            summary: Some(text),
        } => Some(text),
        _ => None,
    });
    let last = events.iter().rev().find_map(|e| match &e.event.kind {
        EventKind::Message {
            role: Speaker::Assistant,
            text,
        } => Some(text),
        _ => None,
    });
    match (summary, last) {
        (Some(s), Some(l)) if l.chars().count() > s.chars().count() => l.clone(),
        (Some(s), _) => s.clone(),
        (None, Some(l)) => l.clone(),
        (None, None) => String::new(),
    }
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
        // Checked before the worktree is made, so a refused start leaves nothing behind.
        let choices = checked_choices(req.choices)?;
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
            roles: with_choices(routed.clone(), &choices),
            steps: Vec::new(),
            planned_by: PlannedBy::Pending,
            plan_note: None,
            dropped: Vec::new(),
            follow_ups: Vec::new(),
            queued: Vec::new(),
            created_at: crate::sessions::now_ms(),
        };
        let orchestrator = orchestrator_for(&resolution, &choices);
        let run = Arc::new(Run {
            choices: Mutex::new(choices),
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
            title: req.goal.clone(),
            goal: req.goal,
            worktree: entry.path,
            orchestrator,
            round: 0,
            earlier: None,
        };
        tokio::spawn(self.clone().drive(run, plan));
        Ok(team)
    }

    /// The roles routed again with the team's profile and tags, for its next round.
    async fn route(&self, run: &Run) -> Result<Resolution, TeamError> {
        let cfg = self.config()?;
        let capacity = self.capacity().await?;
        Ok(routing::resolve_profile(
            &cfg,
            &run.profile,
            "follow-up on this team",
            &run.tags,
            &capacity,
        )?)
    }

    /// A person's message to a team, in the same worktree. A team that has ended starts a new
    /// round on it now. A team that works (or waits for a role) queues it: before its next step
    /// the orchestrator plans a new round with every queued message and what is left of this one.
    pub async fn follow_up(self: &Arc<Self>, id: &str, goal: String) -> Result<Team, TeamError> {
        let run = self.run(id)?;
        let mut resolution = None;
        loop {
            // Routing waits on the store, so it happens outside the lock; the status is checked
            // again under it. The driver ends a team only when nothing is queued, so a message
            // queued here is always taken.
            if resolution.is_none() && ended(locked(&run.team).status) {
                resolution = Some(self.route(&run).await?);
            }
            let mut team = locked(&run.team);
            if team.queued.len() >= QUEUE_MAX {
                return Err(TeamError::Invalid(format!(
                    "the team already has {QUEUE_MAX} messages waiting for its orchestrator"
                )));
            }
            if !ended(team.status) {
                team.queued.push(goal);
                return Ok(team.clone());
            }
            if let Some(resolution) = resolution.take() {
                team.queued.push(goal);
                let plan = begin_round(&run, &mut team, &resolution, false);
                let out = team.clone();
                drop(team);
                tokio::spawn(self.clone().drive(run, plan));
                return Ok(out);
            }
        }
    }

    /// Choose who takes a stage role: `agent` (and `model`) for it, or `None` to go back to the
    /// routed choice. Only a role whose stage has not started can change, and only while the team
    /// runs or is waiting for a role. The choice holds for later rounds.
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
        let choice = match agent {
            Some(agent) => {
                check_choice(&agent, model.as_deref())?;
                Some(RoleChoice { role, agent, model })
            }
            None => None,
        };
        let lines: Vec<RoleLine> = match &choice {
            Some(c) => vec![chosen_line(c)],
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
        match choice {
            Some(c) => locked(&run.choices).insert(role, c),
            None => locked(&run.choices).remove(&role),
        };
        team.roles.retain(|l| l.role != role);
        team.roles.extend(lines);
        team.roles.sort_by_key(|l| l.role);
        Ok(team.clone())
    }

    /// Ask a team to stop: its running stage sessions are stopped, no later stage starts, and the
    /// messages queued so far are dropped. A message sent after the stop starts the next round.
    pub async fn stop(&self, id: &str) -> Result<Team, TeamError> {
        let run = self.run(id)?;
        let running: Vec<String> = {
            let mut team = locked(&run.team);
            run.stop.store(true, Ordering::SeqCst);
            team.queued.clear();
            team.stages
                .iter()
                .filter(|s| s.state == StageState::Running)
                .filter_map(|s| s.session_id.clone())
                .collect()
        };
        for session in running {
            // A session that already ended is fine: the driver records its state.
            let _ = self.sessions.stop(&session).await;
        }
        Ok(locked(&run.team).clone())
    }

    /// Write the team's state to the store when it differs from `last`, the state written before.
    async fn save(&self, run: &Run, last: &mut String) {
        let saved = Saved {
            team: locked(&run.team).clone(),
            tags: run.tags.clone(),
            choices: locked(&run.choices).values().cloned().collect(),
        };
        let Ok(json) = serde_json::to_string(&saved) else {
            return;
        };
        if json == *last {
            return;
        }
        let ts = crate::sessions::now_ms() as i64;
        match self
            .bus
            .store()
            .save_team(saved.team.id.clone(), ts, json.clone())
            .await
        {
            Ok(()) => *last = json,
            Err(e) => tracing::warn!(team = %saved.team.id, error = %e, "could not save the team"),
        }
    }

    /// Read the saved teams back after a daemon restart. A team that was working has no driver
    /// any more: it and its running stages are stopped, and it can take a new message like any
    /// ended team. Returns how many teams were read.
    pub async fn restore(&self) -> usize {
        let rows = match self.bus.store().teams_async().await {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!(error = %e, "could not read the saved teams");
                return 0;
            }
        };
        let mut n = 0;
        for json in rows {
            let Ok(Saved {
                mut team,
                tags,
                choices,
            }) = serde_json::from_str::<Saved>(&json)
            else {
                continue;
            };
            if !ended(team.status) {
                team.status = TeamStatus::Stopped;
                team.detail = Some("the daemon restarted while the team was working".into());
            }
            for stage in &mut team.stages {
                if stage.state == StageState::Running {
                    stage.state = StageState::Stopped;
                }
            }
            team.queued.clear();
            let run = Arc::new(Run {
                tags,
                profile: team.profile.clone(),
                routed: Mutex::new(team.roles.clone()),
                choices: Mutex::new(choices.into_iter().map(|c| (c.role, c)).collect()),
                claimed: Mutex::new(BTreeSet::new()),
                last: Mutex::new(Some(restored(&team))),
                stop: AtomicBool::new(false),
                team: Mutex::new(team.clone()),
            });
            let mut last = json;
            self.save(&run, &mut last).await;
            locked(&self.runs).insert(team.id, run);
            n += 1;
        }
        n
    }

    /// Run the rounds, saving the team's state as it changes.
    async fn drive(self: Arc<Self>, run: Arc<Run>, plan: Plan) {
        let saver = {
            let (me, run) = (self.clone(), run.clone());
            tokio::spawn(async move {
                let mut last = String::new();
                loop {
                    me.save(&run, &mut last).await;
                    tokio::time::sleep(SAVE_EVERY).await;
                }
            })
        };
        self.rounds(&run, plan).await;
        saver.abort();
        self.save(&run, &mut String::new()).await;
    }

    /// Run rounds until one ends with no message queued: each queued message starts the next.
    async fn rounds(self: &Arc<Self>, run: &Arc<Run>, mut plan: Plan) {
        loop {
            let end = self.round(run, &plan).await;
            // What an earlier part of the same flow said still holds for a role that did not
            // speak again.
            let mut handoffs = match &plan.earlier {
                Some(e) if e.live => e.handoffs.clone(),
                _ => Vec::new(),
            };
            handoffs.retain(|(r, _)| !end.handoffs.iter().any(|(n, _)| n == r));
            handoffs.extend(end.handoffs);
            *locked(&run.last) = Some(Earlier {
                goal: plan.goal.clone(),
                handoffs,
                cut: end.cut,
                unfinished: end.unfinished,
                live: false,
            });
            {
                let mut team = locked(&run.team);
                if team.queued.is_empty() {
                    team.status = end.status;
                    team.detail = end.detail;
                    return;
                }
            }
            let resolution = match self.route(run).await {
                Ok(r) => r,
                Err(e) => {
                    return finish(
                        run,
                        TeamStatus::Failed,
                        Some(format!("the next round could not start ({e})")),
                    );
                }
            };
            let mut team = locked(&run.team);
            // A stop while routing dropped the messages.
            if team.queued.is_empty() {
                team.status = TeamStatus::Stopped;
                team.detail = None;
                return;
            }
            // A message after a stop redirects the team; any other continues its work.
            let live = !run.stop.load(Ordering::SeqCst);
            plan = begin_round(run, &mut team, &resolution, live);
        }
    }

    /// One round: the orchestrator plans it, then its steps run in order. A failed stage is
    /// handed on and the later steps still run (the team is failed after them). It ends early when
    /// a stage stops, or before a step when a message is queued.
    async fn round(self: &Arc<Self>, run: &Arc<Run>, plan: &Plan) -> RoundEnd {
        let mut handoffs: Vec<(Role, String)> = Vec::new();
        let Some(mut steps) = self.decide(run, plan).await else {
            return RoundEnd::cut(
                handoffs,
                &[],
                TeamStatus::Stopped,
                None,
                "a person stopped it",
            );
        };
        let mut last_review: Vec<String> = Vec::new();
        let mut failed: Option<Role> = None;
        if let Some(end) = self
            .pass(
                run,
                plan,
                0,
                &mut steps,
                &mut handoffs,
                &mut last_review,
                &mut failed,
            )
            .await
        {
            return end;
        }
        // Comments go back to the same roles, in order, until the reviewer leaves none open. A
        // role the planner dropped is not among them.
        let again: Vec<Role> = [Role::Coder, Role::Tester, Role::Reviewer]
            .into_iter()
            .filter(|r| steps.iter().any(|s| s.role == *r))
            .collect();
        let mut revisions: u32 = 0;
        while again.contains(&Role::Coder)
            && again.contains(&Role::Reviewer)
            && has_open_comments(&last_review)
        {
            if revisions == MAX_REVISIONS {
                return RoundEnd {
                    handoffs,
                    cut: None,
                    unfinished: Vec::new(),
                    status: TeamStatus::Failed,
                    detail: Some(match failed {
                        Some(role) => format!(
                            "the {} stage failed, and the reviewer still had open comments after {MAX_REVISIONS} revisions",
                            role.name()
                        ),
                        None => format!(
                            "the reviewer still had open comments after {MAX_REVISIONS} revisions"
                        ),
                    }),
                };
            }
            revisions += 1;
            let mut left: Vec<Planned> = again
                .iter()
                .map(|r| Planned {
                    role: *r,
                    task: Some(revision_task(*r)),
                })
                .collect();
            if let Some(end) = self
                .pass(
                    run,
                    plan,
                    revisions,
                    &mut left,
                    &mut handoffs,
                    &mut last_review,
                    &mut failed,
                )
                .await
            {
                return end;
            }
        }
        // A failed stage was handed on and the later steps ran; the team is still failed.
        let (status, detail) = match failed {
            Some(role) => (
                TeamStatus::Failed,
                Some(format!("the {} stage failed", role.name())),
            ),
            None => (TeamStatus::Done, None),
        };
        RoundEnd {
            handoffs,
            cut: None,
            unfinished: Vec::new(),
            status,
            detail,
        }
    }

    /// Run `steps` in order, each on the agents routed for its role. A reviewer's replies are kept
    /// in `last_review`. The planner's `NEXT:` line drops the later steps it found no work for,
    /// from `steps` and from the team. A stage that failed is handed on as a [`failure_note`] and
    /// the later steps still run; the first such role is kept in `failed`. `Some` is the round
    /// ending early (a stop or a queued message).
    #[allow(clippy::too_many_arguments)] // the round's running state, threaded through each pass
    async fn pass(
        self: &Arc<Self>,
        run: &Arc<Run>,
        plan: &Plan,
        revision: u32,
        steps: &mut Vec<Planned>,
        handoffs: &mut Vec<(Role, String)>,
        last_review: &mut Vec<String>,
        failed: &mut Option<Role>,
    ) -> Option<RoundEnd> {
        let mut n = 0;
        while n < steps.len() {
            let role = steps[n].role;
            match self.stage(run, plan, revision, handoffs, &steps[n..]).await {
                Ok((replies, stage_failed)) => {
                    if stage_failed && failed.is_none() {
                        *failed = Some(role);
                    }
                    if role == Role::Reviewer {
                        last_review.clone_from(&replies);
                    }
                    if role == Role::Planner
                        && !stage_failed
                        && let Some(keep) = replies.first().and_then(|r| parse_next(r))
                    {
                        drop_steps(run, steps, n + 1, &keep);
                    }
                    // One handoff per reply, so each reviewer is cut on its own and one long
                    // review cannot crowd out another.
                    handoffs.retain(|(r, _)| *r != role);
                    handoffs.extend(replies.into_iter().map(|r| (role, r)));
                }
                Err(end) => return Some(end),
            }
            n += 1;
        }
        None
    }

    /// One stage of the round on its routed agents: wait for them, run them, and give back what
    /// each said, and whether any of them failed (its reply is then a [`failure_note`]). `Err` is
    /// the round ending early; `left` is the steps from this one on.
    async fn stage(
        self: &Arc<Self>,
        run: &Arc<Run>,
        plan: &Plan,
        revision: u32,
        handoffs: &[(Role, String)],
        left: &[Planned],
    ) -> Result<(Vec<String>, bool), RoundEnd> {
        let (role, task) = (left[0].role, left[0].task.as_deref());
        let cut =
            |status, detail, why: &str| RoundEnd::cut(handoffs.to_vec(), left, status, detail, why);
        let lines = match self.wait_for_picks(run, role).await {
            Wait::Picks(lines) => lines,
            Wait::Stopped => return Err(cut(TeamStatus::Stopped, None, "a person stopped it")),
            Wait::Message => {
                return Err(cut(
                    TeamStatus::Stopped,
                    None,
                    "a person sent a new message",
                ));
            }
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
        let mut prompt = stage_prompt(role, &plan.goal, task, plan.earlier.as_ref(), handoffs);
        if role == Role::Planner {
            let later: Vec<Role> = left.iter().skip(1).map(|p| p.role).collect();
            prompt.push_str(&next_section(&later));
        }
        let mut set = JoinSet::new();
        for pick in picks {
            let (me, run) = (self.clone(), run.clone());
            let slot = Slot {
                role,
                pick,
                prompt: prompt.clone(),
                worktree: plan.worktree.clone(),
                task: session_task(role, revision, &plan.title),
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
        if outcomes.iter().any(|o| o.state == StageState::Stopped) {
            return Err(cut(TeamStatus::Stopped, None, "a person stopped it"));
        }
        let failed = outcomes.iter().any(|o| o.state == StageState::Failed);
        let replies = outcomes
            .into_iter()
            .map(|o| match o.state {
                StageState::Failed => failure_note(role, &o.summary),
                _ => o.summary,
            })
            .collect();
        Ok((replies, failed))
    }

    /// The round's steps: the orchestrator's plan, or the coder alone on the goal (without a task)
    /// when it cannot plan. The plan is written to the team, and role lines it left out are
    /// dropped. `None` when the team is stopped meanwhile.
    async fn decide(&self, run: &Run, plan: &Plan) -> Option<Vec<Planned>> {
        // Without a plan the coder takes the goal. In a round that continues another, the
        // testing and review still pending are not lost with it.
        let coder_alone = |why: String| {
            let mut steps = vec![Planned {
                role: Role::Coder,
                task: None,
            }];
            let pending = plan.earlier.iter().filter(|e| e.live);
            steps.extend(
                pending
                    .flat_map(|e| &e.unfinished)
                    .filter(|s| matches!(s.role, Role::Tester | Role::Reviewer))
                    .map(|s| Planned {
                        role: s.role,
                        task: (!s.task.is_empty()).then(|| s.task.clone()),
                    }),
            );
            let note = if steps.len() == 1 {
                format!("{why}; the coder works on the goal alone")
            } else {
                format!("{why}; the coder takes the goal, then the pending steps run")
            };
            (steps, PlannedBy::Every, Some(note))
        };
        let (steps, by, note) = match &plan.orchestrator {
            Err(why) => coder_alone(why.clone()),
            Ok(pick) => {
                if run.stop.load(Ordering::SeqCst) {
                    return None;
                }
                let prompt = orchestrator_prompt(&plan.goal, plan.earlier.as_ref());
                let task = format!("orchestrator: {}", plan.title);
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
                        coder_alone("the orchestrator failed".into())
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
                        Err(e) => coder_alone(format!("the orchestrator gave no plan ({e})")),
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
    /// waits for a person to choose one. Gives way to a stop, and to a queued message, which the
    /// orchestrator plans before the step starts.
    async fn wait_for_picks(&self, run: &Run, role: Role) -> Wait {
        loop {
            if run.stop.load(Ordering::SeqCst) {
                return Wait::Stopped;
            }
            {
                let mut team = locked(&run.team);
                if !team.queued.is_empty() {
                    return Wait::Message;
                }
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
                    return Wait::Picks(lines);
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
        let mut summary = summary_of(&events);
        if state == StageState::Failed && summary.trim().is_empty() {
            summary = "the session ended failed".to_string();
        }
        locked(&run.team).stages[index].state = state;
        Outcome { state, summary }
    }
}

/// What a failed stage hands on: a first line saying so, then what it said (nothing more when it
/// said nothing). The line comes first so the handoff cap cuts the summary, not the line.
fn failure_note(role: Role, summary: &str) -> String {
    let line = format!("(the {} stage failed)", role.name());
    if summary.trim().is_empty() {
        line
    } else {
        format!("{line}\n{summary}")
    }
}

/// What the driver needs, fixed when a round starts.
struct Plan {
    /// What the round's prompts work on.
    goal: String,
    /// What its sessions are listed under: the goal, or the messages that started the round.
    title: String,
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

/// A step as the driver runs it: no task when the coder runs without a plan.
struct Planned {
    role: Role,
    task: Option<String>,
}

/// What waiting for a role's picks came to.
enum Wait {
    Picks(Vec<RoleLine>),
    Stopped,
    /// A message is queued: the round gives way to the next one.
    Message,
}

/// How a round ended: what its stages said, and the team's status if no message follows it.
struct RoundEnd {
    handoffs: Vec<(Role, String)>,
    cut: Option<String>,
    unfinished: Vec<Step>,
    status: TeamStatus,
    detail: Option<String>,
}

impl RoundEnd {
    /// A round that ended before `left` ran, and why.
    fn cut(
        handoffs: Vec<(Role, String)>,
        left: &[Planned],
        status: TeamStatus,
        detail: Option<String>,
        why: &str,
    ) -> Self {
        RoundEnd {
            handoffs,
            cut: Some(why.to_string()),
            unfinished: left
                .iter()
                .map(|p| Step {
                    role: p.role,
                    task: p.task.clone().unwrap_or_default(),
                })
                .collect(),
            status,
            detail,
        }
    }
}

/// Drop the steps from `from` on whose role is not in `keep`, from the driver's steps and from the
/// team's plan, and record them in `dropped`. Only drops: a role in `keep` that was not planned
/// is not added.
fn drop_steps(run: &Run, steps: &mut Vec<Planned>, from: usize, keep: &BTreeSet<Role>) {
    let later = steps.split_off(from.min(steps.len()));
    let (kept, gone): (Vec<Planned>, Vec<Planned>) =
        later.into_iter().partition(|p| keep.contains(&p.role));
    steps.extend(kept);
    if gone.is_empty() {
        return;
    }
    let mut team = locked(&run.team);
    team.steps
        .retain(|s| !gone.iter().any(|g| g.role == s.role));
    team.roles
        .retain(|l| !gone.iter().any(|g| g.role == l.role));
    team.dropped.extend(gone.into_iter().map(|p| Step {
        role: p.role,
        task: p.task.unwrap_or_default(),
    }));
}

fn ended(status: TeamStatus) -> bool {
    matches!(
        status,
        TeamStatus::Done | TeamStatus::Failed | TeamStatus::Stopped
    )
}

/// Start the next round, under the team's lock: every queued message is its goal, the roles are
/// routed again (the person's choices still apply), and nothing of the last round's plan is left.
/// A `live` round continues the one before it, so it keeps that goal and adds the messages.
fn begin_round(run: &Run, team: &mut Team, resolution: &Resolution, live: bool) -> Plan {
    let routed = plan_lines(resolution);
    let message = std::mem::take(&mut team.queued).join("\n\n");
    let earlier = locked(&run.last).clone().map(|e| Earlier { live, ..e });
    let goal = match &earlier {
        Some(e) if e.live => format!(
            "{}\n\nAdded by the person while the team worked:\n{message}",
            e.goal
        ),
        _ => message.clone(),
    };
    locked(&run.claimed).clear();
    let choices = locked(&run.choices).clone();
    *locked(&run.routed) = routed.clone();
    run.stop.store(false, Ordering::SeqCst);
    team.status = TeamStatus::Running;
    team.detail = None;
    team.roles = with_choices(routed, &choices);
    team.steps = Vec::new();
    team.planned_by = PlannedBy::Pending;
    team.plan_note = None;
    team.dropped = Vec::new();
    team.follow_ups.push(message.clone());
    Plan {
        goal,
        title: message,
        worktree: team.worktree.clone(),
        orchestrator: orchestrator_for(resolution, &choices),
        round: team.follow_ups.len() as u32,
        earlier,
    }
}

/// What a team read back after a restart remembers of its last round: the goal and the steps that
/// did not finish. What the stages said is only in their sessions.
fn restored(team: &Team) -> Earlier {
    let round = team.follow_ups.len() as u32;
    let unfinished: Vec<Step> = team
        .steps
        .iter()
        .filter(|s| {
            !team
                .stages
                .iter()
                .any(|g| g.round == round && g.role == s.role && g.state == StageState::Done)
        })
        .cloned()
        .collect();
    Earlier {
        goal: team.follow_ups.last().unwrap_or(&team.goal).clone(),
        handoffs: Vec::new(),
        cut: (!unfinished.is_empty()).then(|| "the team did not get to them".to_string()),
        unfinished,
        live: false,
    }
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
        assert!(
            !p.contains("From the reviewer"),
            "no summary from a later stage"
        );
    }

    #[test]
    fn every_stage_is_told_all_the_roles_and_its_own_files_before_the_goal() {
        for role in STAGES {
            let p = stage_prompt(role, "add subtract", None, None, &[]);
            let goal = p.find("Goal:\nadd subtract").unwrap();
            let brief = p.find("The team and its roles:").unwrap();
            assert!(brief < goal, "{role:?}: the roles come before the goal");
            for line in [
                "- planner: researches",
                "- coder: implements the change and has the last word",
                "- tester: runs the tests",
                "- reviewer: reviews the change",
                "until no comment is open",
            ] {
                assert!(p.contains(line), "{role:?} lacks {line:?}");
            }
            assert!(p.contains(&format!("You are the {}.", role.name())));
            assert!(p.contains("Files you may touch: "));
            assert!(p.contains("Your goal: "));
            assert!(p.contains("Your responsibilities: "));
        }
        for (role, files, goal, duty) in [
            (
                Role::Planner,
                "none",
                "a plan the coder can follow",
                "Start with the exact files to change, the change in each, and how to verify",
            ),
            (
                Role::Coder,
                "the files the plan or your task names",
                "the goal done in the code, and every review comment answered",
                "Fix each open review comment",
            ),
            (
                Role::Tester,
                "test files only",
                "the change is covered by tests",
                "Never change behaviour to make a test pass",
            ),
            (
                Role::Reviewer,
                "none",
                "a change with no open comment left",
                "List each comment with its file and line",
            ),
        ] {
            let prompt = stage_prompt(role, "add subtract", None, None, &[]);
            let (brief, _) = prompt.split_once("\nGoal:\n").unwrap();
            assert!(brief.contains(&format!("Files you may touch: {files}")));
            assert!(brief.contains(&format!("Your goal: {goal}")));
            let (_, responsibilities) = brief.split_once("Your responsibilities: ").unwrap();
            assert!(
                responsibilities.contains(duty),
                "{role:?}: {responsibilities}"
            );
        }
        let orchestrator = orchestrator_prompt("g", None);
        assert!(!orchestrator.contains("Files you may touch"));
    }

    #[test]
    fn a_reviewers_verdict_is_its_last_verdict_line() {
        let v = parse_verdict;
        assert_eq!(v("fine.\nVERDICT: APPROVED"), Some(Verdict::Approved));
        assert_eq!(
            v("a.rs:3 bug\n\nVerdict: comments"),
            Some(Verdict::Comments)
        );
        assert_eq!(v("**VERDICT: COMMENTS**"), Some(Verdict::Comments));
        assert_eq!(v("`VERDICT: APPROVED`\n"), Some(Verdict::Approved));
        assert_eq!(
            v("VERDICT: COMMENTS\nfixed since\nVERDICT: APPROVED"),
            Some(Verdict::Approved),
            "the last one counts"
        );
        assert_eq!(v("looks good to me"), None);
        assert_eq!(v("VERDICT: maybe"), None);
        let open = |replies: &[&str]| {
            has_open_comments(&replies.iter().map(|r| r.to_string()).collect::<Vec<_>>())
        };
        assert!(!open(&["all good\nVERDICT: APPROVED"]));
        assert!(
            !open(&["no verdict at all"]),
            "no verdict raises no comment"
        );
        assert!(open(&["ok\nVERDICT: APPROVED", "bug\nVERDICT: COMMENTS"]));
        assert!(!open(&[]));
    }

    #[test]
    fn the_planners_next_line_names_the_later_steps_that_still_have_work() {
        let set = |roles: &[Role]| Some(roles.iter().copied().collect::<BTreeSet<Role>>());
        assert_eq!(parse_next("Files: a.md\nNEXT: coder"), set(&[Role::Coder]));
        assert_eq!(
            parse_next("plan\n**Next:** `coder, reviewer`"),
            set(&[Role::Coder, Role::Reviewer])
        );
        assert_eq!(
            parse_next("NEXT: the coder and the tester."),
            set(&[Role::Coder, Role::Tester])
        );
        assert_eq!(parse_next("nothing to change\nNEXT: none"), set(&[]));
        assert_eq!(
            parse_next("NEXT: none\nchanged my mind\nNEXT: coder tester"),
            set(&[Role::Coder, Role::Tester]),
            "the last one counts"
        );
        // Anything it cannot read keeps every planned step.
        assert_eq!(parse_next("a plan with no next line"), None);
        assert_eq!(parse_next("NEXT:"), None);
        assert_eq!(parse_next("Next: run the tests"), None);
        assert_eq!(parse_next("NEXT: coder, planner"), None);
        assert_eq!(parse_next("NEXT: orchestrator"), None);
    }

    #[test]
    fn the_planner_is_told_the_steps_after_it_and_how_to_drop_them() {
        let s = next_section(&[Role::Coder, Role::Tester, Role::Reviewer]);
        assert!(
            s.contains("After you this round: coder, tester, reviewer."),
            "{s}"
        );
        assert!(s.contains("`NEXT: none`"));
        assert!(s.contains("Leave out the tester when no behaviour changes"));
        assert_eq!(next_section(&[]), "", "nothing follows, nothing to drop");
    }

    #[test]
    fn the_orchestrator_keeps_text_only_goals_to_the_coder_and_a_new_message_before_the_review() {
        let first = orchestrator_prompt("fix the roadmap", None);
        assert!(
            first.contains("documentation or other text alone"),
            "{first}"
        );
        assert!(first.contains("add the planner: once it has read the code it drops"));
        assert!(!first.contains("put the coder first"));
        let earlier = Earlier {
            goal: "add subtract".into(),
            handoffs: vec![(Role::Coder, "added subtract".into())],
            cut: Some("a person sent a new message".into()),
            unfinished: vec![
                Step {
                    role: Role::Tester,
                    task: "test it".into(),
                },
                Step {
                    role: Role::Reviewer,
                    task: "review it".into(),
                },
            ],
            ..Earlier::default()
        };
        let next = orchestrator_prompt("also handle negatives", Some(&earlier));
        assert!(next.contains("Not done yet:\n- the tester: test it\n- the reviewer: review it"));
        assert!(
            next.contains("put the coder first with the new work and keep them after it"),
            "{next}"
        );
        assert!(next.contains("Do not repeat a step that already finished"));
    }

    #[test]
    fn a_revision_stage_is_listed_with_its_number() {
        assert_eq!(session_task(Role::Coder, 0, "g"), "coder: g");
        assert_eq!(
            session_task(Role::Reviewer, 2, "g"),
            format!("reviewer (revision 2/{MAX_REVISIONS}): g")
        );
    }

    #[test]
    fn the_reviewer_is_told_to_raise_every_comment_at_once() {
        assert!(instruction(Role::Reviewer).contains("every comment that must be fixed"));
    }

    #[test]
    fn a_revision_task_tells_each_role_what_to_redo() {
        assert!(revision_task(Role::Coder).contains("Fix every one"));
        assert!(revision_task(Role::Tester).contains("Update or add the tests"));
        assert!(revision_task(Role::Reviewer).contains("VERDICT: APPROVED"));
        assert!(revision_task(Role::Reviewer).contains("leave style"));
        let p = stage_prompt(
            Role::Coder,
            "g",
            Some(&revision_task(Role::Coder)),
            None,
            &[(Role::Reviewer, "a.rs:3 bug\nVERDICT: COMMENTS".into())],
        );
        assert!(p.contains("From the reviewer:\na.rs:3 bug"));
    }

    #[test]
    fn a_stage_prompt_carries_its_task_and_the_earlier_round() {
        let earlier = Earlier {
            goal: "add subtract".into(),
            handoffs: vec![(Role::Coder, "added subtract in math.ts".into())],
            ..Earlier::default()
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
        assert!(!p.contains("new message"));
        assert!(p.contains("the smallest set of roles"));
        assert!(p.contains("only when it has its own deliverable"));
        assert!(!p.contains("all four"), "no role set is the default");
    }

    #[test]
    fn the_planner_leads_with_files_change_and_check_and_the_coder_starts_from_them() {
        let p = stage_prompt(Role::Planner, "g", None, None, &[]);
        let at = |needle: &str| p.find(needle).unwrap_or_else(|| panic!("{needle}: {p}"));
        assert!(at("the files to change") < at("the change to make in each"));
        assert!(at("the change to make in each") < at("how to verify it"));
        assert!(at("how to verify it") < at("Put the risks after them"));
        assert!(p.contains("Only the start of your reply reaches the coder"));
        let c = stage_prompt(Role::Coder, "g", None, None, &[]);
        assert!(c.contains("start from it and open the files it names first"));
    }

    #[test]
    fn each_reviewer_is_cut_on_its_own() {
        let a = "\u{3b1}".repeat(HANDOFF_MAX + 100);
        let b = "\u{3b2}".repeat(HANDOFF_MAX + 100);
        let p = stage_prompt(
            Role::Coder,
            "g",
            None,
            None,
            &[(Role::Reviewer, a), (Role::Reviewer, b)],
        );
        assert_eq!(p.matches("From the reviewer:").count(), 2);
        assert_eq!(p.matches('\u{3b1}').count(), HANDOFF_MAX);
        assert_eq!(
            p.matches('\u{3b2}').count(),
            HANDOFF_MAX,
            "the first did not use its budget"
        );
    }

    #[test]
    fn a_round_cut_short_shows_the_orchestrator_why_and_what_is_left() {
        let earlier = Earlier {
            goal: "add subtract".into(),
            handoffs: vec![(Role::Planner, "edit math.ts".into())],
            cut: Some("a person sent a new message".into()),
            unfinished: vec![
                Step {
                    role: Role::Coder,
                    task: "write subtract".into(),
                },
                Step {
                    role: Role::Tester,
                    task: String::new(),
                },
            ],
            ..Earlier::default()
        };
        let p = orchestrator_prompt("use a bigint instead", Some(&earlier));
        assert!(p.contains("Goal:\nuse a bigint instead"));
        assert!(p.contains("The planner said: edit math.ts"));
        assert!(p.contains("It ended before every step ran: a person sent a new message."));
        assert!(p.contains("Not done yet:\n- the coder: write subtract\n- the tester"));
        assert!(p.contains("keep the steps not done yet, change them, or drop them"));
        // A stage sees what is left too, without the orchestrator's instruction.
        let s = stage_prompt(
            Role::Coder,
            "use a bigint instead",
            None,
            Some(&earlier),
            &[],
        );
        assert!(s.contains("- the coder: write subtract"));
        assert!(!s.contains("drop them"));
    }

    #[test]
    fn a_round_that_continues_one_is_planned_as_a_refinement_and_states_its_goal_once() {
        let earlier = Earlier {
            goal: "add subtract".into(),
            handoffs: vec![(Role::Coder, "added subtract".into())],
            live: true,
            ..Earlier::default()
        };
        // Even with nothing left to do, the orchestrator is told the work continues.
        let p = orchestrator_prompt("add subtract\n\nalso negatives", Some(&earlier));
        assert!(
            p.contains("The work continues, so do not start over"),
            "{p}"
        );
        assert!(p.contains("The coder said: added subtract"));
        assert_eq!(p.matches("add subtract").count(), 1, "{p}");
    }

    #[test]
    fn a_failed_stage_is_handed_on_with_a_first_line_that_says_so() {
        assert_eq!(
            failure_note(Role::Coder, "opened the PR"),
            "(the coder stage failed)\nopened the PR"
        );
        assert_eq!(
            failure_note(Role::Tester, "  "),
            "(the tester stage failed)"
        );
    }

    #[test]
    fn a_long_handoff_is_cut_to_the_limit() {
        let long = "\u{3a9}".repeat(HANDOFF_MAX + 500);
        let p = stage_prompt(Role::Tester, "g", None, None, &[(Role::Coder, long)]);
        assert_eq!(p.matches('\u{3a9}').count(), HANDOFF_MAX);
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
    fn a_choice_replaces_the_routed_lines_of_its_role_only() {
        let routed = |role, agent: &str| RoleLine {
            role,
            agent: Some(agent.into()),
            model: None,
            source: RoleSource::Routed,
            reason: None,
        };
        let choices = checked_choices(vec![
            RoleChoice {
                role: Role::Reviewer,
                agent: "claude".into(),
                model: Some("claude-opus-5-5".into()),
            },
            // The orchestrator has no stage line.
            RoleChoice {
                role: Role::Orchestrator,
                agent: "codex".into(),
                model: None,
            },
        ])
        .unwrap();
        let lines = with_choices(
            vec![
                routed(Role::Coder, "claude"),
                routed(Role::Reviewer, "codex"),
                routed(Role::Reviewer, "grok"),
            ],
            &choices,
        );
        let got: Vec<(Role, &str, RoleSource)> = lines
            .iter()
            .map(|l| (l.role, l.agent.as_deref().unwrap(), l.source))
            .collect();
        assert_eq!(
            got,
            vec![
                (Role::Coder, "claude", RoleSource::Routed),
                (Role::Reviewer, "claude", RoleSource::Chosen),
            ]
        );
    }

    #[test]
    fn a_choice_that_cannot_run_is_refused() {
        let choice = |agent: &str, model: Option<&str>| RoleChoice {
            role: Role::Coder,
            agent: agent.into(),
            model: model.map(String::from),
        };
        let err = |c: Vec<RoleChoice>| checked_choices(c).unwrap_err().to_string();
        assert!(err(vec![choice("cursor", None)]).contains("no structured adapter"));
        assert!(err(vec![choice("grok", Some("grok-4"))]).contains("picks its own model"));
        assert!(err(vec![choice("claude", Some("--yolo"))]).contains("model must be an id"));
        assert!(err(vec![choice("claude", None), choice("codex", None)]).contains("chosen twice"));
    }

    #[test]
    fn a_restored_team_remembers_its_goal_and_the_steps_not_done() {
        let step = |role, task: &str| Step {
            role,
            task: task.into(),
        };
        let stage = |role, round| Stage {
            role,
            agent: "claude".into(),
            model: None,
            session_id: None,
            state: StageState::Done,
            detail: None,
            round,
        };
        let team = Team {
            id: "t".into(),
            goal: "add subtract".into(),
            profile: "p".into(),
            reason: "r".into(),
            status: TeamStatus::Stopped,
            detail: None,
            worktree: PathBuf::from("/wt"),
            stages: vec![stage(Role::Coder, 1), stage(Role::Tester, 0)],
            roles: Vec::new(),
            steps: vec![step(Role::Coder, "code"), step(Role::Tester, "test")],
            planned_by: PlannedBy::Orchestrator,
            plan_note: None,
            dropped: Vec::new(),
            follow_ups: vec!["negatives too".into()],
            queued: Vec::new(),
            created_at: 0,
        };
        let e = restored(&team);
        assert_eq!(e.goal, "negatives too");
        assert_eq!(
            e.unfinished,
            vec![step(Role::Tester, "test")],
            "a stage of an earlier round does not finish this one's step"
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
    fn the_summary_is_the_longer_of_the_finished_summary_and_the_last_words() {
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
        let capped = vec![
            ev(EventKind::Message {
                role: Speaker::Assistant,
                text: "files: a.rs, b.rs; change: add subtract; verify: cargo test".into(),
            }),
            ev(EventKind::Finished {
                summary: Some("files: a.rs".into()),
            }),
        ];
        assert_eq!(
            summary_of(&capped),
            "files: a.rs, b.rs; change: add subtract; verify: cargo test",
            "a capped summary does not drop the longer reply"
        );
        assert_eq!(summary_of(&[]), "");
    }
}
