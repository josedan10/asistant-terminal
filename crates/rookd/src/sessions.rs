//! Live sessions: a command in a PTY, or an agent with a structured output mode on pipes.
//!
//! Start: policy → clean env → isolation → spawn → `Running` (plus `Started` for PTY sessions;
//! structured sessions get theirs from the agent's own init event).
//! - PTY: a reader thread fills the ring buffer and fans output out to attached viewers.
//! - Structured: stdout lines go through the adapter's parser onto the bus; stderr fills the ring.
//!
//! A waiter thread cleans up leftover processes, lets the parser flush its totals, then records
//! the final state (`Done` / `Failed`, or `Stopped` after a stop request).

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rook_adapters::codex::Sandbox;
use rook_adapters::mcp::McpServer;
use rook_adapters::{Context, Out, PermissionAsk, StreamParser, acp, antigravity, claude, codex};
use rook_protocol::{AgentEvent, AgentKind, EventKind, Risk, SessionState};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};

use crate::agent_logs;
use crate::approvals::{self, Approvals, Waiting};
use crate::awake::KeepAwake;
use crate::bus::Bus;
use crate::policy::{Decision, Policy, PolicyHandle, denied_when_assisted};
use crate::proctree::{self, Grace, Sampler, StopLevel, TreeUsage};
use crate::profiles::Profiles;
use crate::ring::Ring;
use crate::shared_context::{self, SharedItem};
use crate::shell::{self, UserShell};
use crate::state::Machine;
use crate::worktrees::Worktrees;
use crate::{env, pty};

pub const RING_BYTES: usize = 256 * 1024;
pub const RING_LINES: usize = 5_000;
/// Longest structured-output line parsed; longer lines (huge tool results) are skipped.
pub const MAX_LINE: usize = 4 * 1024 * 1024;
/// How long an agent gets to exit after Rook closes its stdin at the end of a conversation.
pub const INPUT_CLOSED_GRACE: Duration = Duration::from_secs(5);

/// Agents Rook reads through a structured output mode instead of a terminal.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Adapter {
    Claude,
    Codex,
    /// Grok Build over the Agent Client Protocol (`grok agent stdio`).
    Grok,
    /// Antigravity's print mode (`agy -p … --output-format stream-json`); Gemini models run here.
    Antigravity,
}

impl Adapter {
    pub fn agent(self) -> AgentKind {
        match self {
            Adapter::Claude => AgentKind::Claude,
            Adapter::Codex => AgentKind::Codex,
            Adapter::Grok => AgentKind::Grok,
            Adapter::Antigravity => AgentKind::Antigravity,
        }
    }

    /// ACP agents get the prompt over stdin, so they need a pipe; the others must get none.
    pub fn needs_stdin(self) -> bool {
        matches!(self, Adapter::Grok)
    }

    /// Whether a model can be chosen on the command line.
    pub fn takes_model(self) -> bool {
        !matches!(self, Adapter::Grok)
    }

    /// The command line for one non-interactive run. `sandbox` only applies to Codex
    /// (read-only when not given); Claude's tools are governed by its permission settings.
    /// ACP agents get the prompt later, over the protocol.
    pub fn argv(self, prompt: &str, model: Option<&str>, sandbox: Option<Sandbox>) -> Vec<String> {
        match self {
            Adapter::Claude => claude::argv("claude", prompt, model),
            Adapter::Codex => codex::argv("codex", prompt, model, sandbox.unwrap_or_default()),
            Adapter::Grok => acp::grok_argv("grok"),
            Adapter::Antigravity => antigravity::argv(
                antigravity::PROGRAM,
                prompt,
                model,
                sandbox.unwrap_or_default(),
            ),
        }
    }

    /// The command line for the next turn of a conversation, or `None` for an agent that cannot
    /// be resumed yet (Claude Code and Codex can).
    pub fn resume_argv(
        self,
        argv: &[String],
        session_id: &str,
        prompt: &str,
    ) -> Option<Vec<String>> {
        match self {
            Adapter::Claude => claude::resume_argv(argv, session_id, prompt),
            Adapter::Codex => codex::resume_argv(argv, session_id, prompt),
            Adapter::Grok => None,
            Adapter::Antigravity => antigravity::resume_argv(argv, session_id, prompt),
        }
    }

    /// The command line with another model (`--model <id>`), or `None` for an agent that takes no
    /// model. An earlier `--model` pair is replaced, so turns never stack flags. Codex takes its
    /// options before the `--` that comes before the prompt; Claude's come after the prompt.
    pub fn with_model(self, argv: &[String], model: Option<&str>) -> Option<Vec<String>> {
        if !self.takes_model() {
            return None;
        }
        let mut v = argv.to_vec();
        while let Some(at) = v.iter().position(|a| a == "--model") {
            let end = (at + 2).min(v.len());
            v.drain(at..end);
        }
        if let Some(m) = model {
            let pair = ["--model".to_string(), m.to_string()];
            match self {
                Adapter::Codex => {
                    let at = v.iter().rposition(|a| a == "--").unwrap_or(v.len());
                    v.splice(at..at, pair);
                }
                _ => v.extend(pair),
            }
        }
        Some(v)
    }

    /// The command with its first prompt emptied, for storing: Claude takes the prompt after `-p`,
    /// Codex as the argument after the last `--`. A resumed turn sets its own prompt anyway.
    fn without_prompt(self, argv: &[String]) -> Vec<String> {
        let mut v = argv.to_vec();
        let at = match self {
            Adapter::Claude | Adapter::Antigravity => v.iter().position(|a| a == "-p"),
            Adapter::Codex => v.iter().rposition(|a| a == "--"),
            Adapter::Grok => None,
        };
        if let Some(slot) = at.and_then(|i| v.get_mut(i + 1)) {
            slot.clear();
        }
        v
    }

    /// Whether one process serves the whole conversation and takes each reply as another prompt
    /// (ACP), instead of a new process per turn that resumes the agent's own conversation.
    pub fn live_conversation(self) -> bool {
        matches!(self, Adapter::Grok)
    }

    /// `servers` reach ACP agents through the protocol; the others got them on the command line.
    fn parser(
        self,
        ctx: Context,
        prompt: &str,
        servers: Vec<McpServer>,
        conversation: bool,
    ) -> Box<dyn StreamParser> {
        match self {
            Adapter::Claude => Box::new(claude::ClaudeParser::new(ctx)),
            Adapter::Codex => Box::new(codex::CodexParser::new(ctx)),
            Adapter::Antigravity => Box::new(antigravity::AntigravityParser::new(ctx)),
            Adapter::Grok => Box::new(
                acp::AcpClient::new(ctx, prompt)
                    .with_mcp_servers(servers)
                    .with_conversation(conversation),
            ),
        }
    }

    /// Where the agent keeps the session log named by the parser's `log_key`, if it has one.
    fn session_log(self, env: &BTreeMap<String, String>, key: &str) -> Option<PathBuf> {
        match self {
            Adapter::Claude | Adapter::Grok | Adapter::Antigravity => None,
            Adapter::Codex => agent_logs::codex_rollout(&agent_logs::codex_home(env)?, key),
        }
    }
}

#[derive(thiserror::Error, Debug)]
pub enum RefreshError {
    #[error("usage refresh is not available here")]
    Unavailable,
    #[error("refreshed a moment ago; try again in {0} s")]
    Wait(u64),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Session(SessionError),
}

#[derive(thiserror::Error, Debug)]
pub enum SessionError {
    #[error("policy denied: {0}")]
    Denied(String),
    #[error("needs approval: {0}")]
    NeedsApproval(String),
    /// Not live, and not a conversation the store can bring back (see [`Continuation`]).
    #[error("unknown session {0}")]
    Unknown(String),
    #[error("session {0} is not running")]
    NotRunning(String),
    #[error("session {0} is still running; stop it first")]
    StillRunning(String),
    #[error("session {0} does not take input (structured output mode)")]
    NoInput(String),
    #[error("session {0} is not a conversation that can be continued")]
    NoConversation(String),
    #[error("session {0} is not waiting for a reply")]
    NotWaiting(String),
    /// A conversation whose agent takes no model choice on the command line.
    #[error("session {0} cannot choose a model")]
    NoModel(String),
    /// Only a Codex conversation has a sandbox to choose.
    #[error("session {0} has no sandbox to choose (only codex conversations do)")]
    NoSandbox(String),
    /// Assisted mode needs a structured conversation, between turns.
    #[error("session {0} cannot be assisted: {1}")]
    NotAssistable(String, &'static str),
    #[error("could not start the shell: {0}")]
    Shell(String),
    /// Shared context refused: empty, too long, a secret, or too much is already held.
    #[error("{0}")]
    Shared(String),
    /// Ended, but it was started before the daemon kept how it was started, so it cannot be run again.
    #[error("session {0} was started before its command was kept; start a new session instead")]
    NoRecipe(String),
    #[error(transparent)]
    Env(#[from] env::EnvError),
    #[error("spawn failed: {0}")]
    Spawn(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("process inspection failed: {0}")]
    Process(String),
    #[error("store: {0}")]
    Store(String),
}

/// What a conversation needs to be taken up again by a new process after the daemon restarts:
/// the agent's own conversation id (known only once a turn ends) and the command it started with.
/// The prompt is left out and so is the environment (it may carry values), so the store never
/// holds them; the next reply is the prompt.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Continuation {
    pub adapter: Adapter,
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub worktree: Option<PathBuf>,
    pub task: Option<String>,
    pub isolate: bool,
    pub resume: String,
    /// Assisted mode, so a conversation brought back after a restart is still held to it.
    #[serde(default)]
    pub assisted: bool,
}

impl Continuation {
    /// `None` when the agent cannot resume this conversation with `resume`.
    fn of(live: &Live, resume: &str) -> Option<Self> {
        let adapter = live.adapter?;
        let argv = adapter.without_prompt(&live.argv_now());
        adapter.resume_argv(&argv, resume, "")?;
        Some(Self {
            adapter,
            argv,
            cwd: live.request.cwd.clone(),
            worktree: live.request.worktree.clone(),
            task: live.request.task.clone(),
            isolate: live.request.isolate,
            resume: resume.to_string(),
            assisted: live.assist.on(),
        })
    }

    fn request(self) -> StartRequest {
        StartRequest {
            agent: self.adapter.agent(),
            argv: self.argv,
            cwd: self.cwd,
            worktree: self.worktree,
            env: BTreeMap::new(),
            task: self.task,
            rows: 24,
            cols: 80,
            isolate: self.isolate,
            adapter: Some(self.adapter),
            prompt: None,
            assisted: self.assisted,
        }
    }
}

/// How a session was started, kept in the store so `sessions.restart` can run it again after the
/// daemon restarts. The environment is left out (it may carry values), so a restart from the store
/// runs with the daemon's own environment, as a resumed conversation does.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Recipe {
    pub agent: AgentKind,
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub worktree: Option<PathBuf>,
    pub task: Option<String>,
    pub rows: u16,
    pub cols: u16,
    pub isolate: bool,
    pub adapter: Option<Adapter>,
    pub prompt: Option<String>,
    /// Assisted mode (see [`Assist`]); a restart from the store starts the same way.
    #[serde(default)]
    pub assisted: bool,
}

impl Recipe {
    fn of(req: &StartRequest) -> Self {
        Self {
            agent: req.agent,
            argv: req.argv.clone(),
            cwd: req.cwd.clone(),
            worktree: req.worktree.clone(),
            task: req.task.clone(),
            rows: req.rows,
            cols: req.cols,
            isolate: req.isolate,
            adapter: req.adapter,
            prompt: req.prompt.clone(),
            assisted: req.assisted,
        }
    }

    fn request(self) -> StartRequest {
        StartRequest {
            agent: self.agent,
            argv: self.argv,
            cwd: self.cwd,
            worktree: self.worktree,
            env: BTreeMap::new(),
            task: self.task,
            rows: self.rows,
            cols: self.cols,
            isolate: self.isolate,
            adapter: self.adapter,
            prompt: self.prompt,
            assisted: self.assisted,
        }
    }
}

/// How a session is being launched.
enum Launch {
    /// One run: it finishes when the agent does.
    Single,
    /// A conversation. `resume` is set for a later turn (the agent's id to resume).
    Conversation { resume: Option<String> },
}

/// Longest user message kept in the timeline (the agent still gets all of it).
const MESSAGE_MAX: usize = 4_000;

#[derive(Clone)]
pub struct StartRequest {
    pub agent: AgentKind,
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    /// Defaults to `cwd`. The cwd must be inside it.
    pub worktree: Option<PathBuf>,
    pub env: BTreeMap<String, String>,
    pub task: Option<String>,
    pub rows: u16,
    pub cols: u16,
    /// Run the agent with an isolated Rook profile when Rook knows how (R14).
    pub isolate: bool,
    /// Read the agent's structured output with this adapter (pipes) instead of a PTY.
    pub adapter: Option<Adapter>,
    /// The prompt, for adapters that send it over a protocol (ACP); others carry it in `argv`.
    pub prompt: Option<String>,
    /// Assisted mode: the person gets a shell of their own in `cwd` and the agent only reads,
    /// explains and suggests. Needs a conversation.
    pub assisted: bool,
}

/// Assisted mode of one session, shared by every turn's [`Live`] (a later turn is a new process,
/// but the person's shell and the mode stay).
pub struct Assist {
    on: AtomicBool,
    shell: Mutex<Option<Arc<UserShell>>>,
}

impl Assist {
    fn new(on: bool) -> Arc<Self> {
        Arc::new(Self {
            on: AtomicBool::new(on),
            shell: Mutex::new(None),
        })
    }

    pub fn on(&self) -> bool {
        self.on.load(Ordering::SeqCst)
    }

    /// End the person's shell, if there is one. Blocking.
    fn stop_shell(&self, grace: Grace) {
        let shell = lock(&self.shell).take();
        if let Some(shell) = shell {
            shell.stop(grace);
        }
    }
}

pub struct Live {
    pub id: String,
    pub agent: AgentKind,
    pub pid: u32,
    /// Whether the agent runs with an isolated profile.
    pub isolated: bool,
    pub adapter: Option<Adapter>,
    /// How it was started, kept in memory only (it may carry env values) so it can be restarted.
    request: StartRequest,
    machine: Mutex<Machine>,
    /// Scrollback; output is pushed and broadcast while holding this lock (no gap on attach).
    ring: Mutex<Ring>,
    out: broadcast::Sender<Arc<[u8]>>,
    /// PTY input; structured sessions have none.
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    stopping: AtomicBool,
    exited: watch::Sender<Option<SessionState>>,
    usage: Mutex<TreeUsage>,
    /// A conversation: when a turn ends well the session waits for a reply instead of finishing.
    conversation: bool,
    /// The agent's own id for the conversation, which the next turn resumes.
    resume: Mutex<Option<String>>,
    /// A live conversation (one process, several prompts): where the next prompt goes.
    prompt_tx: Mutex<Option<std::sync::mpsc::Sender<String>>>,
    /// Whether this session currently holds the machine awake (a conversation waiting for a reply
    /// does not, so an idle one never keeps a laptop from sleeping).
    holding_awake: AtomicBool,
    /// Made up at launch and handed only to this session's permission server (`approvals.ask`).
    secret: String,
    /// The model the next turn of a conversation runs with (`sessions.setModel`), if one was chosen.
    model: Mutex<Option<String>>,
    /// What a Codex conversation's next turn may touch (`sessions.setSandbox`), if it was changed.
    sandbox: Mutex<Option<Sandbox>>,
    /// Context shared into this conversation, sent with its next message.
    shared: Mutex<Vec<SharedItem>>,
    assist: Arc<Assist>,
}

impl Live {
    /// The command the next turn runs: the launch command, with the chosen model when there is one.
    /// The sandbox a person chose for Codex replaces the one it started with.
    fn argv_now(&self) -> Vec<String> {
        let base = &self.request.argv;
        let argv = match (self.adapter, lock(&self.model).clone()) {
            (Some(adapter), Some(model)) => adapter
                .with_model(base, Some(&model))
                .unwrap_or_else(|| base.clone()),
            _ => base.clone(),
        };
        match (self.adapter, *lock(&self.sandbox)) {
            (Some(Adapter::Codex), Some(sandbox)) => codex::with_sandbox(&argv, sandbox),
            _ => argv,
        }
    }

    /// A conversation the store knows from before a restart: no process, waiting for a reply. Its
    /// next turn resumes the agent's conversation (see [`Manager::reply`]).
    fn restored(id: &str, c: Continuation) -> Self {
        let resume = c.resume.clone();
        let assisted = c.assisted;
        let request = c.request();
        let (out, _) = broadcast::channel(256);
        // A process that ended with its turn, as a waiting conversation's always has.
        let (exited, _) = watch::channel(Some(SessionState::WaitingInput));
        Self {
            id: id.to_string(),
            agent: request.agent,
            pid: 0,
            isolated: false,
            adapter: request.adapter,
            request,
            machine: Mutex::new(Machine::waiting()),
            ring: Mutex::new(Ring::new(RING_BYTES, RING_LINES)),
            out,
            writer: Mutex::new(None),
            stopping: AtomicBool::new(false),
            exited,
            usage: Mutex::default(),
            conversation: true,
            resume: Mutex::new(Some(resume)),
            prompt_tx: Mutex::new(None),
            holding_awake: AtomicBool::new(false),
            secret: new_secret(),
            model: Mutex::new(None),
            sandbox: Mutex::new(None),
            shared: Mutex::new(Vec::new()),
            assist: Assist::new(assisted),
        }
    }
}

impl Waiting for Live {
    fn set_waiting(&self, waiting: bool) -> Option<SessionState> {
        let (from, to) = if waiting {
            (SessionState::Running, SessionState::NeedsApproval)
        } else {
            (SessionState::NeedsApproval, SessionState::Running)
        };
        let mut m = lock(&self.machine);
        if m.state() != from {
            return None;
        }
        m.to(to).ok()
    }
}

impl Live {
    /// The folder the session was started in.
    pub fn cwd(&self) -> &std::path::Path {
        &self.request.cwd
    }

    pub fn state(&self) -> SessionState {
        lock(&self.machine).state()
    }

    pub fn is_running(&self) -> bool {
        !crate::state::is_terminal(self.state())
    }

    pub fn is_assisted(&self) -> bool {
        self.assist.on()
    }
}

/// An attach: the scrollback so far, then live output.
pub struct Attach {
    pub replay: Vec<u8>,
    pub output: broadcast::Receiver<Arc<[u8]>>,
    pub exited: watch::Receiver<Option<SessionState>>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LiveInfo {
    pub id: String,
    pub agent: AgentKind,
    pub pid: u32,
    pub isolated: bool,
    pub adapter: Option<Adapter>,
    pub assisted: bool,
    pub state: SessionState,
    pub usage: TreeUsage,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 128 random bits as hex, for a session's permission secret.
fn new_secret() -> String {
    use std::io::Read;
    let mut b = [0u8; 16];
    // A failed read leaves zeros; the secret then only guards against a stray caller, not an
    // attacker, so say so rather than hand out something that looks random.
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .is_err()
    {
        tracing::warn!("no random source; permission secret is weak");
        let n = now_ms().to_le_bytes();
        b[..8].copy_from_slice(&n);
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Equality that takes the same time wherever the strings differ.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// Take the first `sent` shared items out: they went out with a message that was accepted.
fn drain_shared(live: &Live, sent: usize) {
    let mut held = lock(&live.shared);
    let n = sent.min(held.len());
    held.drain(..n);
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub struct Manager {
    bus: Bus,
    policy: PolicyHandle,
    awake: Arc<KeepAwake>,
    grace: Grace,
    profiles: Profiles,
    sessions: Mutex<HashMap<String, Arc<Live>>>,
    sampler: Mutex<Sampler>,
    counter: AtomicU64,
    /// The daemon's environment at startup; children only see its allowlisted part.
    parent_env: Vec<(String, String)>,
    approvals: Arc<Approvals>,
    worktrees: Option<Arc<Worktrees>>,
    projects: Arc<crate::projects::Projects>,
    refresh_dir: Option<PathBuf>,
    codex_home: Option<PathBuf>,
    /// Where a structured agent's raw output is copied to, when that is turned on.
    raw_log_dir: Option<PathBuf>,
    refresh_throttle: crate::usage_refresh::Throttle,
    models_file: Option<PathBuf>,
    /// The daemon's socket, so Claude Code's permission server can reach back (see `permission_ask`).
    socket: Option<PathBuf>,
}

impl Manager {
    pub fn new(
        bus: Bus,
        policy: Policy,
        awake: Arc<KeepAwake>,
        grace: Grace,
        profiles: Profiles,
    ) -> Self {
        Self {
            approvals: Approvals::new(bus.clone()),
            bus,
            policy: PolicyHandle::new(policy),
            awake,
            grace,
            profiles,
            sessions: Mutex::default(),
            sampler: Mutex::default(),
            counter: AtomicU64::new(0),
            parent_env: std::env::vars().collect(),
            worktrees: None,
            projects: Arc::new(crate::projects::Projects::in_memory()),
            refresh_dir: None,
            socket: None,
            codex_home: None,
            raw_log_dir: None,
            refresh_throttle: Default::default(),
            models_file: None,
        }
    }

    /// Persist policy changes made while running (e.g. "always allow") to `path`.
    pub fn with_policy_file(mut self, path: std::path::PathBuf) -> Self {
        self.policy = self.policy.with_file(path);
        self
    }

    /// The folders remote viewers may see (see `projects`).
    pub fn with_projects(mut self, projects: crate::projects::Projects) -> Self {
        self.projects = Arc::new(projects);
        self
    }

    pub fn projects(&self) -> &Arc<crate::projects::Projects> {
        &self.projects
    }

    /// Let this manager create git worktrees for agents (the daemon's `worktrees.*` calls).
    pub fn with_worktrees(mut self, worktrees: Worktrees) -> Self {
        self.worktrees = Some(Arc::new(worktrees));
        self
    }

    /// The socket this daemon listens on. With it, Claude Code sessions ask for permissions through
    /// the approvals inbox instead of being refused.
    pub fn with_socket(mut self, socket: PathBuf) -> Self {
        self.socket = Some(socket);
        self
    }

    /// Where the plan-usage refresh run works (an empty directory under the Rook home).
    pub fn with_refresh_dir(mut self, dir: PathBuf) -> Self {
        self.refresh_dir = Some(dir);
        self
    }

    /// Where Codex keeps its logs, so a refresh can read them at once.
    pub fn with_codex_home(mut self, home: Option<PathBuf>) -> Self {
        self.codex_home = home;
        self
    }

    /// Copy what each structured agent prints to a file in `dir` (see [`crate::raw_log`]).
    pub fn with_raw_log_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.raw_log_dir = dir;
        self
    }

    pub fn codex_home(&self) -> Option<&std::path::Path> {
        self.codex_home.as_deref()
    }

    /// Start the smallest possible Claude run so its plan windows reach the board. At most one a
    /// minute; the turn is given back if the run cannot start.
    pub async fn refresh_claude_usage(&self) -> Result<Arc<Live>, RefreshError> {
        let dir = self.refresh_dir.clone().ok_or(RefreshError::Unavailable)?;
        let model = crate::usage_refresh::cheapest_claude(&crate::prices::PriceTable::builtin())
            .ok_or(RefreshError::Unavailable)?;
        self.refresh_throttle
            .take(std::time::Instant::now())
            .map_err(RefreshError::Wait)?;
        let started = async {
            std::fs::create_dir_all(&dir)?;
            self.start(crate::usage_refresh::claude_request(&dir, &model))
                .await
                .map_err(RefreshError::Session)
        }
        .await;
        if started.is_err() {
            self.refresh_throttle.undo();
        }
        started
    }

    /// Where the user's extra model ids live (`models.json`).
    pub fn with_models_file(mut self, path: PathBuf) -> Self {
        self.models_file = Some(path);
        self
    }

    pub fn models_file(&self) -> Option<&std::path::Path> {
        self.models_file.as_deref()
    }

    pub fn worktrees(&self) -> Option<&Arc<Worktrees>> {
        self.worktrees.as_ref()
    }

    /// The live policy.
    pub fn policy(&self) -> &PolicyHandle {
        &self.policy
    }

    /// Permission requests agents are waiting on.
    pub fn approvals(&self) -> &Arc<Approvals> {
        &self.approvals
    }

    /// Replace the environment children inherit from (tests).
    pub fn with_parent_env(mut self, env: Vec<(String, String)>) -> Self {
        self.parent_env = env;
        self
    }

    fn new_id(&self) -> String {
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        format!("s{:x}{:04x}", now_ms(), n & 0xffff)
    }

    pub fn get(&self, id: &str) -> Result<Arc<Live>, SessionError> {
        lock(&self.sessions)
            .get(id)
            .cloned()
            .ok_or_else(|| SessionError::Unknown(id.into()))
    }

    /// The live session `id`, or a conversation that was waiting for a reply when the daemon last
    /// ran, brought back from the store. Anything else is unknown.
    pub async fn resolve(&self, id: &str) -> Result<Arc<Live>, SessionError> {
        match self.get(id) {
            Err(SessionError::Unknown(_)) => self.restore(id).await,
            found => found,
        }
    }

    async fn restore(&self, id: &str) -> Result<Arc<Live>, SessionError> {
        let row = self
            .bus
            .store()
            .continuation_async(id.to_string())
            .await
            .map_err(|e| SessionError::Store(e.to_string()))?;
        let json = match row {
            Some((state, Some(json))) if state == "waiting_input" => json,
            _ => return Err(SessionError::Unknown(id.into())),
        };
        let continuation: Continuation =
            serde_json::from_str(&json).map_err(|e| SessionError::Store(e.to_string()))?;
        let mut sessions = lock(&self.sessions);
        // Another request may have brought it back first.
        if let Some(live) = sessions.get(id) {
            return Ok(live.clone());
        }
        let live = Arc::new(Live::restored(id, continuation));
        sessions.insert(id.to_string(), live.clone());
        tracing::info!(session = %id, "conversation brought back from the store");
        Ok(live)
    }

    async fn publish(bus: &Bus, live_id: &str, agent: AgentKind, kind: EventKind) {
        let event = AgentEvent {
            session_id: live_id.into(),
            parent_id: None,
            agent,
            ts: now_ms(),
            kind,
        };
        if let Err(e) = bus.publish(event).await {
            tracing::error!(error = %e, "failed to record session event");
        }
    }

    pub async fn start(&self, req: StartRequest) -> Result<Arc<Live>, SessionError> {
        let id = self.new_id();
        self.launch(id, req, Launch::Single).await
    }

    /// The person's own terminal: a login shell in `cwd`, chosen here ([`shell::program`]), with
    /// the daemon's cleaned environment and nothing from a request. It does not need a policy
    /// rule. A deny rule for that exact path, or a directory outside the worktree, still refuses it.
    pub async fn start_terminal(
        &self,
        cwd: PathBuf,
        rows: u16,
        cols: u16,
    ) -> Result<Arc<Live>, SessionError> {
        let shell = self.login_shell()?;
        self.start(StartRequest {
            agent: AgentKind::Generic,
            argv: vec![shell.display().to_string(), "-l".into()],
            cwd,
            worktree: None,
            env: BTreeMap::new(),
            task: Some("Terminal".into()),
            rows,
            cols,
            isolate: false,
            adapter: None,
            prompt: None,
            assisted: false,
        })
        .await
    }

    /// The shell a person's terminal runs, from the daemon's cleaned environment.
    fn login_shell(&self) -> Result<PathBuf, SessionError> {
        let env = env::build(self.parent_env.clone(), "shell", &BTreeMap::new())?;
        Ok(shell::program(&env))
    }

    /// Start a structured session that continues across turns: when a turn ends well it waits for a
    /// reply ([`Manager::reply`]) instead of finishing, until it is stopped.
    pub async fn start_conversation(&self, req: StartRequest) -> Result<Arc<Live>, SessionError> {
        let id = self.new_id();
        self.launch(id, req, Launch::Conversation { resume: None })
            .await
    }

    /// Send the next message of a conversation that is waiting for one: the agent resumes its
    /// conversation in a new process, on the same session (same card, timeline and totals).
    pub async fn reply(&self, id: &str, text: &str) -> Result<Arc<Live>, SessionError> {
        let live = self.resolve(id).await?;
        let (Some(adapter), true) = (live.adapter, live.conversation) else {
            return Err(SessionError::NoConversation(id.into()));
        };
        if adapter.live_conversation() {
            return self.reply_live(live, text).await;
        }
        let resume = lock(&live.resume)
            .clone()
            .ok_or_else(|| SessionError::NoConversation(id.into()))?;
        let shared = lock(&live.shared).clone();
        let message = shared_context::compose(&shared, text);
        let argv = adapter
            .resume_argv(&live.argv_now(), &resume, &message)
            .ok_or_else(|| SessionError::NoConversation(id.into()))?;
        // Claim the turn so two replies at once cannot both start one.
        if live.state() != SessionState::WaitingInput
            || lock(&live.machine).to(SessionState::Running).is_err()
        {
            return Err(SessionError::NotWaiting(id.into()));
        }
        let mut req = live.request.clone();
        req.argv = argv;
        let user = EventKind::Message {
            role: rook_protocol::Role::User,
            text: text.chars().take(MESSAGE_MAX).collect(),
        };
        Self::publish(&self.bus, id, live.agent, user).await;
        match self
            .launch(
                id.to_string(),
                req,
                Launch::Conversation {
                    resume: Some(resume),
                },
            )
            .await
        {
            Ok(next) => {
                drain_shared(&live, shared.len());
                Ok(next)
            }
            Err(e) => {
                // Nothing started: it is still waiting for a reply.
                let _ = lock(&live.machine).to(SessionState::WaitingInput);
                Err(e)
            }
        }
    }

    /// A reply to a conversation whose agent is still running: the next prompt goes to it.
    async fn reply_live(&self, live: Arc<Live>, text: &str) -> Result<Arc<Live>, SessionError> {
        let id = live.id.clone();
        // Claim the turn so two replies at once cannot both send one.
        if live.state() != SessionState::WaitingInput
            || lock(&live.machine).to(SessionState::Running).is_err()
        {
            return Err(SessionError::NotWaiting(id));
        }
        let user = EventKind::Message {
            role: rook_protocol::Role::User,
            text: text.chars().take(MESSAGE_MAX).collect(),
        };
        Self::publish(&self.bus, &id, live.agent, user).await;
        Self::publish(
            &self.bus,
            &id,
            live.agent,
            EventKind::State {
                state: SessionState::Running,
            },
        )
        .await;
        if !live.holding_awake.swap(true, Ordering::SeqCst) {
            self.awake.session_started();
        }
        let shared = lock(&live.shared).clone();
        let message = shared_context::compose(&shared, text);
        let sent = lock(&live.prompt_tx)
            .clone()
            .is_some_and(|tx| tx.send(message).is_ok());
        if sent {
            drain_shared(&live, shared.len());
        } else {
            // The agent is gone or not listening: it is waiting for a reply it cannot take.
            let back = lock(&live.machine).to(SessionState::WaitingInput);
            if let Ok(state) = back {
                Self::publish(&self.bus, &id, live.agent, EventKind::State { state }).await;
            }
            if live.holding_awake.swap(false, Ordering::SeqCst) {
                self.awake.session_ended();
            }
            return Err(SessionError::NotWaiting(id));
        }
        Ok(live)
    }

    /// Choose the model a conversation's next turn runs with, or `None` for the agent's default.
    /// A waiting conversation keeps the choice in the store, so it survives a daemon restart.
    pub async fn set_model(&self, id: &str, model: Option<String>) -> Result<(), SessionError> {
        let live = self.resolve(id).await?;
        let (Some(adapter), true) = (live.adapter, live.conversation) else {
            return Err(SessionError::NoConversation(id.into()));
        };
        if !adapter.takes_model() {
            return Err(SessionError::NoModel(id.into()));
        }
        *lock(&live.model) = model;
        self.keep_continuation(&live).await
    }

    /// Choose what a Codex conversation's next turn may touch: its folder (`WorkspaceWrite`) or
    /// nothing (`ReadOnly`). Kept with the conversation, so it survives a daemon restart. An
    /// assisted conversation stays read-only whatever is chosen here.
    pub async fn set_sandbox(&self, id: &str, sandbox: Sandbox) -> Result<(), SessionError> {
        let live = self.resolve(id).await?;
        let (Some(Adapter::Codex), true) = (live.adapter, live.conversation) else {
            return Err(SessionError::NoSandbox(id.into()));
        };
        *lock(&live.sandbox) = Some(sandbox);
        self.keep_continuation(&live).await
    }

    /// Turn assisted mode on or off for a conversation. On: the person gets a shell of their own
    /// in the session's folder (a new one if theirs ended) and the agent is held to reading,
    /// explaining and suggesting from its next turn. Only between turns, so the turn that is
    /// running never changes what it may do. Off: the shell ends and the agent works as before.
    pub async fn set_assisted(&self, id: &str, on: bool) -> Result<(), SessionError> {
        let live = self.resolve(id).await?;
        if live.adapter.is_none() || !live.conversation {
            return Err(SessionError::NotAssistable(
                id.into(),
                "it is not a structured conversation",
            ));
        }
        if !live.is_running() {
            return Err(SessionError::NotRunning(id.into()));
        }
        if on {
            {
                // Under the lock a reply claims its turn with, so a turn never starts half way.
                let machine = lock(&live.machine);
                if !live.assist.on() && machine.state() != SessionState::WaitingInput {
                    return Err(SessionError::NotAssistable(
                        id.into(),
                        "wait until the agent's turn ends",
                    ));
                }
                live.assist.on.store(true, Ordering::SeqCst);
            }
            if let Err(e) = self.ensure_shell(&live.assist, id, &live.request, true) {
                live.assist.on.store(false, Ordering::SeqCst);
                return Err(e);
            }
        } else {
            live.assist.on.store(false, Ordering::SeqCst);
            let (assist, grace) = (live.assist.clone(), self.grace);
            let _ = tokio::task::spawn_blocking(move || assist.stop_shell(grace)).await;
        }
        self.keep_assisted(&live, on).await
    }

    /// Keep the mode where a restart finds it: the stored recipe, and the continuation of a
    /// conversation that is waiting for a reply.
    async fn keep_assisted(&self, live: &Live, on: bool) -> Result<(), SessionError> {
        let store = |e: String| SessionError::Store(e);
        let mut recipe = Recipe::of(&live.request);
        recipe.assisted = on;
        let json = serde_json::to_string(&recipe).map_err(|e| store(e.to_string()))?;
        self.bus
            .store()
            .set_recipe(live.id.clone(), live.agent, now_ms() as i64, json)
            .await
            .map_err(|e| store(e.to_string()))?;
        self.keep_continuation(live).await
    }

    /// Store how a conversation that waits for a reply continues, with its model and mode.
    async fn keep_continuation(&self, live: &Live) -> Result<(), SessionError> {
        let resume = lock(&live.resume).clone();
        let continuation = match (live.state() == SessionState::WaitingInput, resume) {
            (true, Some(resume)) => Continuation::of(live, &resume),
            _ => None,
        };
        if let Some(continuation) = continuation {
            let json = serde_json::to_string(&continuation)
                .map_err(|e| SessionError::Store(e.to_string()))?;
            self.bus
                .store()
                .set_continuation(live.id.clone(), json)
                .await
                .map_err(|e| SessionError::Store(e.to_string()))?;
        }
        Ok(())
    }

    /// Add a selection of text to a conversation's next message. Returns how many items now wait.
    pub async fn share(&self, id: &str, source: &str, text: &str) -> Result<usize, SessionError> {
        let live = self.resolve(id).await?;
        if !(live.conversation && live.adapter.is_some()) {
            return Err(SessionError::NoConversation(id.into()));
        }
        let item = shared_context::item(source, text).map_err(SessionError::Shared)?;
        let mut held = lock(&live.shared);
        shared_context::admit(&held, &item).map_err(SessionError::Shared)?;
        held.push(item);
        Ok(held.len())
    }

    /// What waits to be sent with a conversation's next message: each item's source and length.
    pub async fn shared(&self, id: &str) -> Result<Vec<(String, usize)>, SessionError> {
        let live = self.resolve(id).await?;
        let held = lock(&live.shared);
        Ok(held
            .iter()
            .map(|i| (i.source.clone(), i.text.chars().count()))
            .collect())
    }

    /// Drop everything shared with a conversation that has not been sent yet.
    pub async fn clear_shared(&self, id: &str) -> Result<usize, SessionError> {
        let live = self.resolve(id).await?;
        let mut held = lock(&live.shared);
        let n = held.len();
        held.clear();
        Ok(n)
    }

    /// A Claude Code tool call that needs a permission (from its `permission-mcp` server): a policy
    /// rule answers at once, else it waits in the inbox (denied after the policy's timeout).
    /// `true` means it may run once.
    pub async fn permission_ask(
        &self,
        session_id: &str,
        secret: &str,
        tool: &str,
        input: &serde_json::Value,
    ) -> Result<bool, SessionError> {
        let live = lock(&self.sessions)
            .get(session_id)
            .cloned()
            .ok_or_else(|| SessionError::Unknown(session_id.to_string()))?;
        // The secret was given only to this session's agent; without it anyone who can reach the
        // socket could queue approvals in another session's name.
        if live.adapter != Some(Adapter::Claude) || !same(secret, &live.secret) {
            return Err(SessionError::Unknown(session_id.to_string()));
        }
        if !live.is_running() {
            return Err(SessionError::NotRunning(session_id.to_string()));
        }
        let req = approvals::Request {
            session_id: live.id.clone(),
            parent_id: None,
            root_id: live.id.clone(),
            agent: live.agent,
            tool: tool.to_string(),
            action: format!("{tool}: {}", rook_adapters::claude::describe_input(input)),
            risk: if matches!(tool, "Edit" | "Write" | "MultiEdit" | "NotebookEdit") {
                Risk::Low
            } else {
                Risk::High
            },
            can_allow: true,
        };
        // Assisted: the agent only reads. Nothing a rule says, and nobody's click, lifts this.
        if live.assist.on() && denied_when_assisted(tool, None) {
            self.approvals.settled_by_policy(req, false).await;
            return Ok(false);
        }
        let (decision, timeout) = {
            let p = self.policy.read();
            (p.decide_tool(tool), p.approval_timeout())
        };
        match decision {
            Decision::Allow => {
                self.approvals.settled_by_policy(req, true).await;
                Ok(true)
            }
            Decision::Deny => {
                self.approvals.settled_by_policy(req, false).await;
                Ok(false)
            }
            Decision::Ask => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                let reply: approvals::Reply = Box::new(move |ok| {
                    let _ = tx.send(ok);
                });
                let root: Arc<dyn Waiting> = live;
                self.approvals.open(req, reply, root, timeout).await;
                Ok(rx.await.unwrap_or(false))
            }
        }
    }

    async fn launch(
        &self,
        id: String,
        req: StartRequest,
        mode: Launch,
    ) -> Result<Arc<Live>, SessionError> {
        let worktree = req.worktree.clone().unwrap_or_else(|| req.cwd.clone());
        // The Terminal button is the person's own login shell, which the daemon chose. Anything
        // else with no rule still asks. A deny rule, and a directory outside the worktree, still win.
        let person_terminal = req.adapter.is_none()
            && req.prompt.is_none()
            && req.env.is_empty()
            && !req.assisted
            && shell::is_login_invocation(&req.argv, &self.login_shell()?);
        let verdict = self.policy.read().decide(&req.argv, &req.cwd, &worktree);
        match verdict.decision {
            Decision::Allow => {}
            Decision::Deny => return Err(SessionError::Denied(verdict.reason)),
            Decision::Ask if person_terminal => {
                tracing::info!(program = %req.argv.first().map_or("", String::as_str), "policy: person's terminal");
            }
            Decision::Ask => return Err(SessionError::NeedsApproval(verdict.reason)),
        }
        let continuing_turn = matches!(&mode, Launch::Conversation { resume: Some(_) });
        if req.assisted
            && !continuing_turn
            && !(req.adapter.is_some() && matches!(mode, Launch::Conversation { .. }))
        {
            return Err(SessionError::NotAssistable(
                id,
                "it is not a structured conversation",
            ));
        }
        // A later turn keeps the mode (and the person's shell) its conversation has now.
        let assist = match (continuing_turn, self.get(&id)) {
            (true, Ok(first)) => first.assist.clone(),
            _ => Assist::new(req.assisted),
        };
        let child_env = env::build(self.parent_env.clone(), &id, &req.env)?;
        // Isolated agents get Rook's MCP servers instead of the user's (R11/R12).
        let servers = if req.isolate {
            let context7 = self.policy.read().context7_for(&req.cwd);
            self.profiles.servers(&req.cwd, context7)
        } else {
            Vec::new()
        };
        let secret = new_secret();
        // A structured Claude Code run asks Rook, not nobody, when a tool needs a permission.
        let permission = match (req.adapter, &self.socket) {
            (Some(Adapter::Claude), Some(socket)) => {
                self.profiles.permission_server(socket, &id, &secret)
            }
            _ => None,
        };
        let mut servers = servers;
        if req.isolate {
            servers.extend(permission.clone());
        }
        let (mut argv, isolated) = if req.isolate {
            let iso = self.profiles.isolate(&req.argv, &servers);
            (iso.argv, iso.isolated)
        } else {
            (req.argv.clone(), false)
        };
        if let Some(server) = &permission {
            if !isolated {
                // Not isolated: the user's own MCP servers stay, Rook's is added in front.
                let mut v = vec![
                    argv[0].clone(),
                    "--mcp-config".into(),
                    rook_adapters::mcp::claude_config(std::slice::from_ref(server)),
                ];
                v.extend(argv.drain(1..));
                argv = v;
            }
            argv = rook_adapters::claude::with_permission_prompt(&argv);
        }
        if !isolated {
            tracing::warn!(session = %id, "agent runs without an isolated profile");
        }
        if assist.on() {
            // The agent only reads: its shell and write tools are taken away on its command line.
            argv = match req.adapter {
                Some(Adapter::Claude) => claude::without_write_tools(&argv),
                Some(Adapter::Codex) => codex::read_only(&argv),
                // ACP agents have no such flag: their permission requests are refused instead.
                _ => argv,
            };
        }
        // Structured sessions keep the env to find the agent's session log after it exits.
        let log_env = req.adapter.map(|_| child_env.clone());
        let spec = pty::SpawnSpec {
            argv,
            cwd: req.cwd.clone(),
            env: child_env,
            rows: req.rows,
            cols: req.cols,
        };
        // The person's shell first: if it cannot start, no agent is left running without it.
        let made_shell = assist.on() && lock(&assist.shell).is_none();
        if assist.on() {
            self.ensure_shell(&assist, &id, &req, false)?;
        }
        let spawn_err = |e: anyhow::Error| SessionError::Spawn(e.to_string());
        let spawned = match req.adapter {
            None => pty::spawn(spec)
                .map(|c| (c.pid, c.reader, None, Some(c.writer), c.process, None))
                .map_err(spawn_err),
            Some(adapter) => pty::spawn_piped(spec, adapter.needs_stdin())
                .map(|c| (c.pid, c.stderr, Some(c.stdout), None, c.process, c.stdin))
                .map_err(spawn_err),
        };
        let (pid, output, stdout, writer, process, agent_stdin) = match spawned {
            Ok(v) => v,
            Err(e) => {
                if made_shell {
                    assist.stop_shell(Grace {
                        interrupt: Duration::ZERO,
                        terminate: Duration::ZERO,
                        ..self.grace
                    });
                }
                return Err(e);
            }
        };

        // A later turn runs a resume command, but the session keeps the command the conversation
        // started with: every turn is built from that one, so flags are never stacked or lost.
        let request = match (&mode, self.get(&id)) {
            (Launch::Conversation { resume: Some(_) }, Ok(first)) => first.request.clone(),
            _ => req.clone(),
        };
        let (out, _) = broadcast::channel(256);
        let (exited, _) = watch::channel(None);
        let live = Arc::new(Live {
            id: id.clone(),
            agent: req.agent,
            pid,
            isolated,
            adapter: req.adapter,
            request,
            machine: Mutex::new(Machine::default()),
            ring: Mutex::new(Ring::new(RING_BYTES, RING_LINES)),
            out,
            writer: Mutex::new(writer),
            stopping: AtomicBool::new(false),
            exited,
            usage: Mutex::default(),
            conversation: !matches!(mode, Launch::Single),
            resume: Mutex::new(match &mode {
                Launch::Conversation { resume } => resume.clone(),
                Launch::Single => None,
            }),
            prompt_tx: Mutex::new(None),
            holding_awake: AtomicBool::new(true),
            secret,
            model: Mutex::new(None),
            sandbox: Mutex::new(None),
            shared: Mutex::new(Vec::new()),
            assist: assist.clone(),
        });
        lock(&self.sessions).insert(id.clone(), live.clone());
        self.awake.session_started();
        tracing::info!(session = %id, pid = live.pid, "session started");
        // Before any event of this session, so the store has its recipe from the start. A later
        // turn keeps the first one (its argv is the resume command, not the request).
        if !matches!(&mode, Launch::Conversation { resume: Some(_) }) {
            let recipe = serde_json::to_string(&Recipe::of(&req))
                .map_err(|e| SessionError::Store(e.to_string()));
            let stored = match recipe {
                Ok(json) => self
                    .bus
                    .store()
                    .set_recipe(id.clone(), req.agent, now_ms() as i64, json)
                    .await
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            if let Err(e) = stored {
                tracing::warn!(session = %id, error = %e, "could not store how the session was started");
            }
        }

        let cwd = req.cwd.display().to_string();
        let continuing = matches!(&mode, Launch::Conversation { resume: Some(_) });
        if req.adapter.is_none() {
            let started = EventKind::Started {
                cwd: cwd.clone(),
                model: None,
                task: req.task.clone(),
            };
            Self::publish(&self.bus, &id, req.agent, started).await;
        }
        let running = lock(&live.machine).to(SessionState::Running);
        if let Ok(state) = running {
            Self::publish(&self.bus, &id, req.agent, EventKind::State { state }).await;
        }

        spawn_reader(live.clone(), output);
        let parsing = match (req.adapter, stdout) {
            (Some(adapter), Some(stdout)) => {
                let ctx = Context {
                    session_id: id.clone(),
                    cwd,
                    task: req.task,
                    now_ms,
                };
                let raw = self
                    .raw_log_dir
                    .as_deref()
                    .and_then(|dir| crate::raw_log::RawLog::open(dir, &id));
                Some(spawn_parser(Wiring {
                    bus: self.bus.clone(),
                    agent: req.agent,
                    adapter,
                    parser: adapter.parser(
                        ctx,
                        req.prompt.as_deref().unwrap_or_default(),
                        servers,
                        !matches!(mode, Launch::Single),
                    ),
                    stdout,
                    stdin: agent_stdin,
                    env: log_env.unwrap_or_default(),
                    live: live.clone(),
                    approvals: self.approvals.clone(),
                    policy: self.policy.clone(),
                    continuing,
                    awake: self.awake.clone(),
                    raw,
                }))
            }
            _ => None,
        };
        self.spawn_waiter(live.clone(), process, parsing);
        Ok(live)
    }

    fn spawn_waiter(
        &self,
        live: Arc<Live>,
        process: Box<dyn pty::PtyProcess>,
        parsing: Option<std::thread::JoinHandle<()>>,
    ) {
        let bus = self.bus.clone();
        let awake = self.awake.clone();
        let approvals = self.approvals.clone();
        let grace = self.grace;
        let rt = tokio::runtime::Handle::current();
        std::thread::spawn(move || {
            let status = process.wait();
            // The root is gone; make sure nothing it started outlives it.
            let leftovers = proctree::stop_tree(
                live.pid,
                Grace {
                    interrupt: Duration::ZERO,
                    ..grace
                },
            );
            match leftovers {
                Ok(StopLevel::AlreadyExited) => {}
                Ok(level) => {
                    tracing::info!(session = %live.id, ?level, "cleaned up leftover processes")
                }
                Err(e) => tracing::warn!(session = %live.id, error = %e, "leftover cleanup failed"),
            }
            // Every writer of the stdout pipe is gone now: the parser sees EOF and flushes its
            // totals (usage, Finished) before the final state is recorded.
            if let Some(parsing) = parsing {
                let _ = parsing.join();
            }
            // Nothing can answer the agent any more: deny what it still waits on (this also
            // takes the session out of NeedsApproval).
            rt.block_on(approvals.end_session(&live.id));
            let ended_well =
                !live.stopping.load(Ordering::SeqCst) && status.as_ref().is_ok_and(|ok| *ok);
            let can_continue = live.conversation && lock(&live.resume).is_some();
            let final_state = if live.stopping.load(Ordering::SeqCst) {
                SessionState::Stopped
            } else if ended_well && can_continue {
                // The turn is over, the conversation is not: wait for the person's reply.
                SessionState::WaitingInput
            } else if ended_well {
                SessionState::Done
            } else {
                SessionState::Failed
            };
            // The session is over for good: so is the person's shell.
            if crate::state::is_terminal(final_state) {
                live.assist.stop_shell(grace);
            }
            let moved = lock(&live.machine).to(final_state);
            if let Ok(state) = moved {
                rt.block_on(Self::publish(
                    &bus,
                    &live.id,
                    live.agent,
                    EventKind::State { state },
                ));
            }
            // send_replace: stores the value even when nobody is subscribed yet.
            live.exited.send_replace(Some(live.state()));
            if live.holding_awake.swap(false, Ordering::SeqCst) {
                awake.session_ended();
            }
            tracing::info!(session = %live.id, state = ?live.state(), "session ended");
        });
    }

    /// The person's shell of an assisted session: started when there is none yet (a conversation
    /// brought back after a restart), left alone once it has ended until assisted mode is asked
    /// for again. `None` for a session that is not assisted or is over.
    fn user_shell(&self, live: &Live) -> Result<Option<Arc<UserShell>>, SessionError> {
        if !live.assist.on() {
            return Ok(None);
        }
        if let Some(shell) = lock(&live.assist.shell).clone() {
            return Ok(Some(shell));
        }
        if !live.is_running() {
            return Ok(None);
        }
        self.ensure_shell(&live.assist, &live.id, &live.request, false)
            .map(Some)
    }

    /// Start the person's shell in the session's folder unless one is running (or, without
    /// `restart`, has run). It gets the daemon's cleaned environment only, never the request's.
    fn ensure_shell(
        &self,
        assist: &Assist,
        id: &str,
        req: &StartRequest,
        restart: bool,
    ) -> Result<Arc<UserShell>, SessionError> {
        let mut slot = lock(&assist.shell);
        if let Some(shell) = slot.as_ref().filter(|s| !restart || s.is_running()) {
            return Ok(shell.clone());
        }
        let env = env::build(self.parent_env.clone(), id, &BTreeMap::new())?;
        let shell = UserShell::start(
            shell::program(&env),
            req.cwd.clone(),
            env,
            req.rows,
            req.cols,
        )
        .map_err(|e| SessionError::Shell(e.to_string()))?;
        tracing::info!(session = %id, pid = shell.pid, "the person's shell started");
        *slot = Some(shell.clone());
        Ok(shell)
    }

    pub fn attach(&self, id: &str) -> Result<Attach, SessionError> {
        let live = self.get(id)?;
        if let Some(shell) = self.user_shell(&live)? {
            let view = shell.view();
            return Ok(Attach {
                replay: view.replay,
                output: view.output,
                exited: view.exited,
            });
        }
        let ring = lock(&live.ring);
        Ok(Attach {
            replay: ring.snapshot(),
            output: live.out.subscribe(),
            exited: live.exited.subscribe(),
        })
    }

    pub fn input(&self, id: &str, data: &[u8]) -> Result<(), SessionError> {
        let live = self.get(id)?;
        if !live.is_running() {
            return Err(SessionError::NotRunning(id.into()));
        }
        // An assisted session's terminal is the person's own shell, never the agent's pipes.
        if let Some(shell) = self.user_shell(&live)? {
            return match shell.write(data)? {
                true => Ok(()),
                false => Err(SessionError::NotRunning(id.into())),
            };
        }
        let mut guard = lock(&live.writer);
        let Some(w) = guard.as_mut() else {
            return Err(SessionError::NoInput(id.into()));
        };
        w.write_all(data)?;
        w.flush()?;
        Ok(())
    }

    /// End a conversation that is waiting for a reply: there is no process to stop, so it just
    /// becomes Stopped. Returns whether that was the case.
    async fn end_waiting(&self, live: &Live) -> bool {
        // An agent that is still running (a live conversation) is stopped like any other session.
        if live.exited.borrow().is_none() {
            return false;
        }
        let moved = {
            let mut m = lock(&live.machine);
            if m.state() != SessionState::WaitingInput {
                return false;
            }
            m.to(SessionState::Stopped)
        };
        if let Ok(state) = moved {
            let (assist, grace) = (live.assist.clone(), self.grace);
            let _ = tokio::task::spawn_blocking(move || assist.stop_shell(grace)).await;
            Self::publish(&self.bus, &live.id, live.agent, EventKind::State { state }).await;
            live.exited.send_replace(Some(state));
        }
        true
    }

    /// Stop a session (SIGINT → SIGTERM → SIGKILL on its tree) and wait for it to be recorded.
    pub async fn stop(&self, id: &str) -> Result<StopLevel, SessionError> {
        let live = self.resolve(id).await?;
        if self.end_waiting(&live).await {
            return Ok(StopLevel::AlreadyExited);
        }
        if live.exited.borrow().is_some() {
            return Ok(StopLevel::AlreadyExited);
        }
        live.stopping.store(true, Ordering::SeqCst);
        let (pid, grace) = (live.pid, self.grace);
        let level = tokio::task::spawn_blocking(move || proctree::stop_tree(pid, grace))
            .await
            .map_err(|e| SessionError::Process(e.to_string()))?
            .map_err(|e| SessionError::Process(e.to_string()))?;
        let mut exited = live.exited.subscribe();
        let _ =
            tokio::time::timeout(Duration::from_secs(5), exited.wait_for(Option::is_some)).await;
        // A conversation that was between turns as the process ended is stopped for good too.
        self.end_waiting(&live).await;
        Ok(level)
    }

    /// Stop a session now: no interrupt or terminate grace, straight to the kill step. For a
    /// session that ignored a graceful stop.
    pub async fn kill(&self, id: &str) -> Result<StopLevel, SessionError> {
        let live = self.resolve(id).await?;
        if self.end_waiting(&live).await {
            return Ok(StopLevel::AlreadyExited);
        }
        if live.exited.borrow().is_some() {
            return Ok(StopLevel::AlreadyExited);
        }
        live.stopping.store(true, Ordering::SeqCst);
        let pid = live.pid;
        let grace = Grace {
            interrupt: Duration::ZERO,
            terminate: Duration::ZERO,
            kill: self.grace.kill,
        };
        let level = tokio::task::spawn_blocking(move || proctree::stop_tree(pid, grace))
            .await
            .map_err(|e| SessionError::Process(e.to_string()))?
            .map_err(|e| SessionError::Process(e.to_string()))?;
        let mut exited = live.exited.subscribe();
        let _ =
            tokio::time::timeout(Duration::from_secs(5), exited.wait_for(Option::is_some)).await;
        Ok(level)
    }

    /// Wait until session `id` has ended, and return how it ended (`Done`, `Failed`, `Stopped`).
    pub async fn wait_ended(&self, id: &str) -> Result<SessionState, SessionError> {
        let live = self.get(id)?;
        let mut exited = live.exited.subscribe();
        let ended = *exited
            .wait_for(Option::is_some)
            .await
            .map_err(|_| SessionError::NotRunning(id.into()))?;
        ended.ok_or_else(|| SessionError::NotRunning(id.into()))
    }

    /// Start a new session from how `id` was started, once it has ended. An ended session this
    /// daemon no longer holds (it ran before a restart) is started from the store's recipe.
    pub async fn restart(&self, id: &str) -> Result<Arc<Live>, SessionError> {
        let request = match self.get(id) {
            Ok(live) => {
                if live.is_running() {
                    return Err(SessionError::StillRunning(id.into()));
                }
                live.request.clone()
            }
            Err(SessionError::Unknown(_)) => self.recipe_of_ended(id).await?,
            Err(e) => return Err(e),
        };
        self.start(request).await
    }

    /// The request of a session the store knows as ended. A session that is not ended is unknown
    /// here: its agent is not running under this daemon.
    async fn recipe_of_ended(&self, id: &str) -> Result<StartRequest, SessionError> {
        let row = self
            .bus
            .store()
            .recipe_async(id.to_string())
            .await
            .map_err(|e| SessionError::Store(e.to_string()))?;
        let (state, json) = match row {
            Some((state, json)) if matches!(state.as_str(), "done" | "failed" | "stopped") => {
                (state, json)
            }
            _ => return Err(SessionError::Unknown(id.into())),
        };
        let Some(json) = json else {
            tracing::debug!(session = %id, %state, "ended session has no stored recipe");
            return Err(SessionError::NoRecipe(id.into()));
        };
        let recipe: Recipe =
            serde_json::from_str(&json).map_err(|e| SessionError::Store(e.to_string()))?;
        Ok(recipe.request())
    }

    /// Stop every running session concurrently (daemon shutdown), so shutdown takes one
    /// escalation at most, not one per session.
    pub async fn stop_all(self: &Arc<Self>) {
        let ids: Vec<String> = lock(&self.sessions)
            .values()
            .filter(|l| l.is_running())
            .map(|l| l.id.clone())
            .collect();
        let mut stops = tokio::task::JoinSet::new();
        for id in ids {
            let m = self.clone();
            stops.spawn(async move { m.stop(&id).await });
        }
        while stops.join_next().await.is_some() {}
    }

    pub fn running(&self) -> usize {
        lock(&self.sessions)
            .values()
            .filter(|l| l.is_running())
            .count()
    }

    /// Refresh RSS/CPU of every running session's tree. Blocking (call off the async threads).
    pub fn sample(&self) {
        let running: Vec<Arc<Live>> = lock(&self.sessions)
            .values()
            .filter(|l| l.is_running())
            .cloned()
            .collect();
        let roots: Vec<u32> = running.iter().map(|l| l.pid).collect();
        let usage = lock(&self.sampler).sample(&roots);
        for l in running {
            *lock(&l.usage) = usage.get(&l.pid).copied().unwrap_or_default();
        }
    }

    pub fn release_sampler(&self) {
        lock(&self.sampler).sample(&[]);
    }

    pub fn store(&self) -> &crate::store::Store {
        self.bus.store()
    }

    /// The folders that sessions not yet ended work in (the worktree when there is one).
    pub fn busy_dirs(&self) -> Vec<PathBuf> {
        lock(&self.sessions)
            .values()
            .filter(|l| l.is_running())
            .map(|l| {
                l.request
                    .worktree
                    .clone()
                    .unwrap_or_else(|| l.request.cwd.clone())
            })
            .collect()
    }

    pub fn live(&self) -> Vec<LiveInfo> {
        let mut v: Vec<LiveInfo> = lock(&self.sessions)
            .values()
            .map(|l| LiveInfo {
                id: l.id.clone(),
                agent: l.agent,
                pid: l.pid,
                isolated: l.isolated,
                adapter: l.adapter,
                assisted: l.assist.on(),
                state: l.state(),
                usage: *lock(&l.usage),
            })
            .collect();
        v.sort_by(|a, b| a.id.cmp(&b.id));
        v
    }
}

fn spawn_reader(live: Arc<Live>, mut reader: Box<dyn Read + Send>) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut ring = lock(&live.ring);
                    ring.push(&buf[..n]);
                    let _ = live.out.send(Arc::from(&buf[..n]));
                }
            }
        }
    });
}

/// Call `f` with each line of `r` (lossy UTF-8). Lines longer than [`MAX_LINE`] are skipped
/// whole so one huge line can't grow memory.
fn for_each_line(r: impl Read, mut f: impl FnMut(&str)) {
    let mut reader = BufReader::new(r);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match (&mut reader)
            .take(MAX_LINE as u64)
            .read_until(b'\n', &mut buf)
        {
            Ok(0) | Err(_) => break,
            Ok(_) if buf.last() != Some(&b'\n') && buf.len() >= MAX_LINE => {
                tracing::warn!("skipped an oversize line");
                // Drop the rest of the line.
                loop {
                    buf.clear();
                    match (&mut reader)
                        .take(MAX_LINE as u64)
                        .read_until(b'\n', &mut buf)
                    {
                        Ok(0) | Err(_) => break,
                        Ok(_) if buf.last() == Some(&b'\n') => break,
                        Ok(_) => {}
                    }
                }
            }
            Ok(_) => f(&String::from_utf8_lossy(&buf)),
        }
    }
}

/// Everything a structured session's parser thread works with.
struct Wiring {
    bus: Bus,
    agent: AgentKind,
    adapter: Adapter,
    parser: Box<dyn StreamParser>,
    stdout: Box<dyn Read + Send>,
    /// The agent's stdin, for protocols that talk both ways (ACP).
    stdin: Option<Box<dyn Write + Send>>,
    /// The session's environment, to find the agent's session log.
    env: BTreeMap<String, String>,
    live: Arc<Live>,
    approvals: Arc<Approvals>,
    policy: PolicyHandle,
    /// A later turn of a conversation: the card already exists, so a second `Started` is dropped.
    continuing: bool,
    awake: Arc<KeepAwake>,
    /// A copy of every line the agent prints, when turned on.
    raw: Option<crate::raw_log::RawLog>,
}

type SharedStdin = Arc<Mutex<Option<Box<dyn Write + Send>>>>;

/// Write one protocol line to the agent; a closed or broken stdin is only logged.
fn write_line(stdin: &SharedStdin, line: &str) {
    if let Some(w) = lock(stdin).as_mut() {
        let sent = w
            .write_all(line.as_bytes())
            .and_then(|()| w.write_all(b"\n"))
            .and_then(|()| w.flush());
        if let Err(e) = sent {
            tracing::warn!(error = %e, "could not write to the agent");
        }
    }
}

/// Settle a permission request: a policy rule answers at once, else it waits in the inbox
/// (denied after the policy's timeout).
fn handle_ask(w: &Wiring, stdin: &SharedStdin, ask: PermissionAsk, rt: &tokio::runtime::Handle) {
    let req = approvals::Request {
        session_id: ask.session_id,
        parent_id: ask.parent_id,
        root_id: w.live.id.clone(),
        agent: w.agent,
        tool: ask.tool.clone(),
        action: ask.action,
        risk: ask.risk,
        can_allow: ask.allow.is_some(),
    };
    // Assisted: the agent only reads. A refusal is final, whatever a rule or the person would say.
    let decision = if w.live.assist.on() && denied_when_assisted(&ask.tool, Some(ask.risk)) {
        Decision::Deny
    } else {
        w.policy.read().decide_tool(&ask.tool)
    };
    match (decision, ask.allow) {
        (Decision::Allow, Some(allow)) => {
            write_line(stdin, &allow);
            rt.block_on(w.approvals.settled_by_policy(req, true));
        }
        // A rule allows the tool but the agent offers no one-time allow: Rook won't pick
        // "always", so the only safe answer is no.
        (Decision::Allow, None) | (Decision::Deny, _) => {
            write_line(stdin, &ask.deny);
            rt.block_on(w.approvals.settled_by_policy(req, false));
        }
        (Decision::Ask, allow) => {
            let (stdin, deny) = (stdin.clone(), ask.deny);
            let reply: approvals::Reply = Box::new(move |ok| match (&allow, ok) {
                (Some(allow), true) => write_line(&stdin, allow),
                _ => write_line(&stdin, &deny),
            });
            let root: Arc<dyn Waiting> = w.live.clone();
            rt.block_on(
                w.approvals
                    .open(req, reply, root, w.policy.read().approval_timeout()),
            );
        }
    }
}

/// Parse a structured stdout stream line by line and publish what the adapter makes of it.
/// For protocols, write the parser's outgoing lines to stdin, settle its permission requests,
/// and close stdin when the conversation is over (stopping the agent if it lingers).
/// At EOF, feed the agent's session log (if the parser names one) before the final flush.
fn spawn_parser(mut w: Wiring) -> std::thread::JoinHandle<()> {
    let rt = tokio::runtime::Handle::current();
    std::thread::spawn(move || {
        let bus = w.bus.clone();
        let agent = w.agent;
        let continuing = w.continuing;
        let publish = |outs: Vec<Out>| {
            for out in outs {
                if continuing && matches!(out.kind, EventKind::Started { .. }) {
                    continue;
                }
                let event = AgentEvent {
                    session_id: out.session_id,
                    parent_id: out.parent_id,
                    agent,
                    ts: now_ms(),
                    kind: out.kind,
                };
                if let Err(e) = rt.block_on(bus.publish(event)) {
                    tracing::warn!(error = %e, "dropped an adapter event");
                }
            }
        };
        let stdin: SharedStdin = Arc::new(Mutex::new(w.stdin.take()));
        let mut first = std::mem::replace(&mut w.parser, Box::new(NoParser));
        if continuing {
            first.set_continuation();
        }
        // Shared so a live conversation's next prompt can be queued while this thread reads.
        let shared: Arc<Mutex<Box<dyn StreamParser>>> = Arc::new(Mutex::new(first));
        let stdout = std::mem::replace(&mut w.stdout, Box::new(std::io::empty()));
        let mut raw = w.raw.take();
        let mut closed = false;
        let mut talk = |parser: &mut Box<dyn StreamParser>| {
            for line in parser.outgoing() {
                write_line(&stdin, &line);
            }
            for ask in parser.asks() {
                handle_ask(&w, &stdin, ask, &rt);
            }
            if parser.input_done() && !closed {
                closed = true;
                lock(&stdin).take(); // EOF for the agent
                let live = w.live.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(INPUT_CLOSED_GRACE);
                    if live.exited.borrow().is_none() {
                        tracing::info!(session = %live.id, "agent kept running after its conversation ended");
                        proctree::signal_group(live.pid, "TERM");
                    }
                });
            }
        };
        // A live conversation takes its next prompts here: each is queued on the parser and the
        // request it produces is written to the agent.
        if w.live.conversation && w.adapter.live_conversation() {
            let (tx, rx) = std::sync::mpsc::channel::<String>();
            *lock(&w.live.prompt_tx) = Some(tx);
            let (shared, stdin, live) = (shared.clone(), stdin.clone(), w.live.clone());
            let (bus, rt) = (w.bus.clone(), rt.clone());
            std::thread::spawn(move || {
                for text in rx {
                    let lines = {
                        let mut p = lock(&shared);
                        if p.send_prompt(&text) {
                            p.outgoing()
                        } else {
                            Vec::new()
                        }
                    };
                    if lines.is_empty() {
                        // The agent could not take it: the conversation is waiting again.
                        let back = lock(&live.machine).to(SessionState::WaitingInput);
                        if let Ok(state) = back {
                            rt.block_on(Manager::publish(
                                &bus,
                                &live.id,
                                live.agent,
                                EventKind::State { state },
                            ));
                        }
                    }
                    for line in lines {
                        write_line(&stdin, &line);
                    }
                }
            });
        }
        talk(&mut lock(&shared));
        for_each_line(stdout, |line| {
            if let Some(raw) = raw.as_mut() {
                raw.line(line);
            }
            let mut parser = lock(&shared);
            publish(parser.feed(line));
            talk(&mut parser);
            if parser.turn_done() {
                // The turn ended and the agent waits for the next prompt: it is waiting for the
                // person, and holds nothing awake meanwhile.
                let moved = lock(&w.live.machine).to(SessionState::WaitingInput);
                if let Ok(state) = moved {
                    rt.block_on(Manager::publish(
                        &bus,
                        &w.live.id,
                        agent,
                        EventKind::State { state },
                    ));
                    if w.live.holding_awake.swap(false, Ordering::SeqCst) {
                        w.awake.session_ended();
                    }
                }
            }
        });
        // The process is gone: no more prompts, so the queue's thread can end.
        *lock(&w.live.prompt_tx) = None;
        let mut parser = lock(&shared);
        if let Some(path) = parser
            .log_key()
            .and_then(|key| w.adapter.session_log(&w.env, &key))
        {
            match std::fs::File::open(&path) {
                Ok(file) => for_each_line(file, |line| parser.feed_log(line)),
                Err(e) => tracing::warn!(error = %e, "could not read the agent's session log"),
            }
        }
        publish(parser.finish());
        if let Some(id) = parser.resume_id() {
            // Stored before the turn counts as waiting, so a reply after a restart can resume it.
            if let Some(continuation) = w
                .live
                .conversation
                .then(|| Continuation::of(&w.live, &id))
                .flatten()
            {
                let stored = serde_json::to_string(&continuation)
                    .map_err(|e| e.to_string())
                    .and_then(|json| {
                        rt.block_on(bus.store().set_continuation(w.live.id.clone(), json))
                            .map_err(|e| e.to_string())
                    });
                if let Err(e) = stored {
                    tracing::warn!(session = %w.live.id, error = %e, "could not store how the conversation continues");
                }
            }
            *lock(&w.live.resume) = Some(id);
        }
    })
}

/// Placeholder left in [`Wiring`] once the parser thread owns the real parser.
struct NoParser;

impl StreamParser for NoParser {
    fn feed(&mut self, _line: &str) -> Vec<Out> {
        Vec::new()
    }
    fn finish(&mut self) -> Vec<Out> {
        Vec::new()
    }
}

/// Run the resource sampler every `every` while sessions are running, until shutdown.
pub async fn monitor(manager: Arc<Manager>, every: Duration, mut shutdown: watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(every);
    loop {
        tokio::select! {
            r = shutdown.changed() => {
                if r.is_err() || *shutdown.borrow() {
                    return;
                }
            }
            _ = tick.tick() => {
                if manager.running() == 0 {
                    manager.release_sampler(); // idle: no blocking thread, no process table
                    continue;
                }
                let m = manager.clone();
                let _ = tokio::task::spawn_blocking(move || m.sample()).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn the_claude_prompt_is_emptied_and_nothing_else_changes() {
        let argv = Adapter::Claude.argv("fix the tests", Some("claude-sonnet-5-5"), None);
        let stored = Adapter::Claude.without_prompt(&argv);
        assert_eq!(stored[2], "");
        assert_eq!(stored[..2], argv[..2]);
        assert_eq!(stored[3..], argv[3..]);
    }

    #[test]
    fn the_codex_prompt_after_the_last_separator_is_emptied() {
        let argv = Adapter::Codex.argv("-- not a flag", None, Some(Sandbox::WorkspaceWrite));
        let stored = Adapter::Codex.without_prompt(&argv);
        assert_eq!(stored.last().map(String::as_str), Some(""));
        assert_eq!(stored[..stored.len() - 1], argv[..argv.len() - 1]);
    }

    #[test]
    fn a_stored_command_still_resumes_with_the_next_prompt() {
        let id = "f3b09ab3-deb8-4697-bfee-2005ce950bdb";
        let claude = Adapter::Claude.without_prompt(&Adapter::Claude.argv("first", None, None));
        let resumed = Adapter::Claude.resume_argv(&claude, id, "second").unwrap();
        assert!(resumed.contains(&"second".to_string()));
        assert!(!resumed.contains(&"first".to_string()));
        assert!(resumed.windows(2).any(|w| w == words(&["--resume", id])));

        let codex = Adapter::Codex.without_prompt(&Adapter::Codex.argv(
            "first",
            None,
            Some(Sandbox::ReadOnly),
        ));
        let resumed = Adapter::Codex.resume_argv(&codex, id, "second").unwrap();
        assert_eq!(resumed.last().map(String::as_str), Some("second"));
        assert!(!resumed.contains(&"first".to_string()));
    }

    #[test]
    fn grok_never_stores_a_prompt_to_resume() {
        let argv = words(&["grok", "agent", "stdio"]);
        assert_eq!(Adapter::Grok.without_prompt(&argv), argv);
    }
}
