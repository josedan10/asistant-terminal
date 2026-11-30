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
use rook_adapters::{Context, Out, StreamParser, claude, codex};
use rook_protocol::{AgentEvent, AgentKind, EventKind, SessionState};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};

use crate::agent_logs;
use crate::awake::KeepAwake;
use crate::bus::Bus;
use crate::policy::{Decision, Policy};
use crate::proctree::{self, Grace, Sampler, StopLevel, TreeUsage};
use crate::profiles::Profiles;
use crate::ring::Ring;
use crate::state::Machine;
use crate::{env, pty};

pub const RING_BYTES: usize = 256 * 1024;
pub const RING_LINES: usize = 5_000;
/// Longest structured-output line parsed; longer lines (huge tool results) are skipped.
pub const MAX_LINE: usize = 4 * 1024 * 1024;

/// Agents Rook reads through a structured output mode instead of a terminal.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Adapter {
    Claude,
    Codex,
}

impl Adapter {
    pub fn agent(self) -> AgentKind {
        match self {
            Adapter::Claude => AgentKind::Claude,
            Adapter::Codex => AgentKind::Codex,
        }
    }

    /// The command line for one non-interactive run. `sandbox` only applies to Codex
    /// (read-only when not given); Claude's tools are governed by its permission settings.
    pub fn argv(self, prompt: &str, model: Option<&str>, sandbox: Option<Sandbox>) -> Vec<String> {
        match self {
            Adapter::Claude => claude::argv("claude", prompt, model),
            Adapter::Codex => codex::argv("codex", prompt, model, sandbox.unwrap_or_default()),
        }
    }

    fn parser(self, ctx: Context) -> Box<dyn StreamParser> {
        match self {
            Adapter::Claude => Box::new(claude::ClaudeParser::new(ctx)),
            Adapter::Codex => Box::new(codex::CodexParser::new(ctx)),
        }
    }

    /// Where the agent keeps the session log named by the parser's `log_key`, if it has one.
    fn session_log(self, env: &BTreeMap<String, String>, key: &str) -> Option<PathBuf> {
        match self {
            Adapter::Claude => None,
            Adapter::Codex => agent_logs::codex_rollout(&agent_logs::codex_home(env)?, key),
        }
    }
}

#[derive(thiserror::Error, Debug)]
pub enum SessionError {
    #[error("policy denied: {0}")]
    Denied(String),
    #[error("needs approval: {0}")]
    NeedsApproval(String),
    #[error("unknown session {0}")]
    Unknown(String),
    #[error("session {0} is not running")]
    NotRunning(String),
    #[error("session {0} does not take input (structured output mode)")]
    NoInput(String),
    #[error(transparent)]
    Env(#[from] env::EnvError),
    #[error("spawn failed: {0}")]
    Spawn(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("process inspection failed: {0}")]
    Process(String),
}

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
}

pub struct Live {
    pub id: String,
    pub agent: AgentKind,
    pub pid: u32,
    /// Whether the agent runs with an isolated profile.
    pub isolated: bool,
    pub adapter: Option<Adapter>,
    machine: Mutex<Machine>,
    /// Scrollback; output is pushed and broadcast while holding this lock (no gap on attach).
    ring: Mutex<Ring>,
    out: broadcast::Sender<Arc<[u8]>>,
    /// PTY input; structured sessions have none.
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    stopping: AtomicBool,
    exited: watch::Sender<Option<SessionState>>,
    usage: Mutex<TreeUsage>,
}

impl Live {
    pub fn state(&self) -> SessionState {
        lock(&self.machine).state()
    }

    pub fn is_running(&self) -> bool {
        !crate::state::is_terminal(self.state())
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
    pub state: SessionState,
    pub usage: TreeUsage,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub struct Manager {
    bus: Bus,
    policy: Policy,
    awake: Arc<KeepAwake>,
    grace: Grace,
    profiles: Profiles,
    sessions: Mutex<HashMap<String, Arc<Live>>>,
    sampler: Mutex<Sampler>,
    counter: AtomicU64,
    /// The daemon's environment at startup; children only see its allowlisted part.
    parent_env: Vec<(String, String)>,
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
            bus,
            policy,
            awake,
            grace,
            profiles,
            sessions: Mutex::default(),
            sampler: Mutex::default(),
            counter: AtomicU64::new(0),
            parent_env: std::env::vars().collect(),
        }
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
        let worktree = req.worktree.clone().unwrap_or_else(|| req.cwd.clone());
        let verdict = self.policy.decide(&req.argv, &req.cwd, &worktree);
        match verdict.decision {
            Decision::Allow => {}
            Decision::Deny => return Err(SessionError::Denied(verdict.reason)),
            Decision::Ask => return Err(SessionError::NeedsApproval(verdict.reason)),
        }
        let id = self.new_id();
        let child_env = env::build(self.parent_env.clone(), &id, &req.env)?;
        let (argv, isolated) = if req.isolate {
            let iso = self.profiles.isolate(&req.argv)?;
            (iso.argv, iso.isolated)
        } else {
            (req.argv.clone(), false)
        };
        if !isolated {
            tracing::warn!(session = %id, "agent runs without an isolated profile");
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
        let spawn_err = |e: anyhow::Error| SessionError::Spawn(e.to_string());
        let (pid, output, stdout, writer, process) = match req.adapter {
            None => {
                let c = pty::spawn(spec).map_err(spawn_err)?;
                (c.pid, c.reader, None, Some(c.writer), c.process)
            }
            Some(_) => {
                let c = pty::spawn_piped(spec, false).map_err(spawn_err)?;
                (c.pid, c.stderr, Some(c.stdout), None, c.process)
            }
        };

        let (out, _) = broadcast::channel(256);
        let (exited, _) = watch::channel(None);
        let live = Arc::new(Live {
            id: id.clone(),
            agent: req.agent,
            pid,
            isolated,
            adapter: req.adapter,
            machine: Mutex::new(Machine::default()),
            ring: Mutex::new(Ring::new(RING_BYTES, RING_LINES)),
            out,
            writer: Mutex::new(writer),
            stopping: AtomicBool::new(false),
            exited,
            usage: Mutex::default(),
        });
        lock(&self.sessions).insert(id.clone(), live.clone());
        self.awake.session_started();
        tracing::info!(session = %id, pid = live.pid, "session started");

        let cwd = req.cwd.display().to_string();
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
                Some(spawn_parser(
                    self.bus.clone(),
                    req.agent,
                    adapter,
                    adapter.parser(ctx),
                    stdout,
                    log_env.unwrap_or_default(),
                ))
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
            let final_state = if live.stopping.load(Ordering::SeqCst) {
                SessionState::Stopped
            } else if status.as_ref().is_ok_and(|ok| *ok) {
                SessionState::Done
            } else {
                SessionState::Failed
            };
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
            awake.session_ended();
            tracing::info!(session = %live.id, state = ?live.state(), "session ended");
        });
    }

    pub fn attach(&self, id: &str) -> Result<Attach, SessionError> {
        let live = self.get(id)?;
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
        let mut guard = lock(&live.writer);
        let Some(w) = guard.as_mut() else {
            return Err(SessionError::NoInput(id.into()));
        };
        w.write_all(data)?;
        w.flush()?;
        Ok(())
    }

    /// Stop a session (SIGINT → SIGTERM → SIGKILL on its tree) and wait for it to be recorded.
    pub async fn stop(&self, id: &str) -> Result<StopLevel, SessionError> {
        let live = self.get(id)?;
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
        Ok(level)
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

    pub fn live(&self) -> Vec<LiveInfo> {
        let mut v: Vec<LiveInfo> = lock(&self.sessions)
            .values()
            .map(|l| LiveInfo {
                id: l.id.clone(),
                agent: l.agent,
                pid: l.pid,
                isolated: l.isolated,
                adapter: l.adapter,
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

/// Parse a structured stdout stream line by line and publish what the adapter makes of it.
/// At EOF, feed the agent's session log (if the parser names one) before the final flush.
fn spawn_parser(
    bus: Bus,
    agent: AgentKind,
    adapter: Adapter,
    mut parser: Box<dyn StreamParser>,
    stdout: Box<dyn Read + Send>,
    env: BTreeMap<String, String>,
) -> std::thread::JoinHandle<()> {
    let rt = tokio::runtime::Handle::current();
    std::thread::spawn(move || {
        let publish = |outs: Vec<Out>| {
            for out in outs {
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
        for_each_line(stdout, |line| publish(parser.feed(line)));
        if let Some(path) = parser
            .log_key()
            .and_then(|key| adapter.session_log(&env, &key))
        {
            match std::fs::File::open(&path) {
                Ok(file) => for_each_line(file, |line| parser.feed_log(line)),
                Err(e) => tracing::warn!(error = %e, "could not read the agent's session log"),
            }
        }
        publish(parser.finish());
    })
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
