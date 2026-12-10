//! JSON-RPC 2.0 dispatch. One request per line in, one response per line out.
//!
//! Every connection must start with `rook.hello` (protocol version check). Params are never
//! logged: only method names and error codes.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use rook_adapters::codex::Sandbox;
use rook_protocol::AgentKind;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::AbortHandle;

use crate::PROTOCOL_VERSION;
use crate::approvals::ApprovalError;
use crate::b64;
use crate::board_feed;
use crate::bus::Bus;
use crate::routing::{Complexity, Role};
use crate::sessions::{Adapter, Attach, Manager, RefreshError, SessionError, StartRequest};
use crate::store::Scope;
use crate::sync::service::{SyncError, SyncService};
use crate::teams::{RoleChoice, TeamError, TeamRequest, Teams};
use crate::worktrees::WorktreeError;

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;
pub const HELLO_REQUIRED: i64 = -32002;
pub const PROTOCOL_MISMATCH: i64 = -32003;
pub const POLICY_DENIED: i64 = -32010;
pub const NEEDS_APPROVAL: i64 = -32011;
pub const UNKNOWN_SESSION: i64 = -32012;
pub const NOT_RUNNING: i64 = -32013;
pub const UNKNOWN_APPROVAL: i64 = -32014;
pub const UNKNOWN_WORKTREE: i64 = -32015;
pub const UNKNOWN_TEAM: i64 = -32016;

pub const MAX_TAIL: u32 = 500;

pub struct Ctx {
    pub bus: Bus,
    pub started: Instant,
    pub shutdown: watch::Sender<bool>,
    pub sessions: Arc<Manager>,
    /// Syncing to the relay (`sync.*`); `None` where the daemon does not offer it (tests).
    pub sync: Option<Arc<SyncService>>,
    /// Teams of agents working on one goal (`teams.*`).
    pub teams: Arc<Teams>,
}

/// Per-connection state. `outbox` carries responses and notifications (attached output) to the
/// connection's writer; without it (unit tests) `sessions.attach` is refused.
#[derive(Default)]
pub struct ConnState {
    pub hello: bool,
    pub outbox: Option<mpsc::Sender<String>>,
    attached: HashMap<String, AbortHandle>,
    /// The live board feed (`board.subscribe`), at most one per connection.
    board: Option<AbortHandle>,
    after_reply: Vec<oneshot::Sender<()>>,
}

impl ConnState {
    pub fn with_outbox(outbox: mpsc::Sender<String>) -> Self {
        Self {
            hello: false,
            outbox: Some(outbox),
            attached: HashMap::new(),
            board: None,
            after_reply: Vec::new(),
        }
    }

    /// Call once the reply to the last request is queued: attached streams start after it.
    pub fn reply_sent(&mut self) {
        for go in self.after_reply.drain(..) {
            let _ = go.send(());
        }
    }

    pub fn attached(&self) -> usize {
        self.attached.len()
    }
}

impl Drop for ConnState {
    fn drop(&mut self) {
        for task in self.attached.values() {
            task.abort();
        }
        if let Some(board) = &self.board {
            board.abort();
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl RpcError {
    fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

pub fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn params<T: DeserializeOwned>(p: Value) -> Result<T, RpcError> {
    let p = if p.is_null() { json!({}) } else { p };
    serde_json::from_value(p).map_err(|e| RpcError::new(INVALID_PARAMS, e.to_string()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HelloParams {
    protocol_version: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TailParams {
    session_id: Option<String>,
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PageParams {
    session_id: String,
    before_seq: Option<i64>,
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BoardParams {
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TerminalParams {
    cwd: PathBuf,
    rows: Option<u16>,
    cols: Option<u16>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StartParams {
    /// Required for `command`; defaults to the adapter's agent.
    agent: Option<AgentKind>,
    /// A command for a PTY session. Exclusive with `adapter`.
    command: Option<Vec<String>>,
    /// Run an agent in its structured output mode (needs `prompt`).
    adapter: Option<Adapter>,
    prompt: Option<String>,
    model: Option<String>,
    /// Codex only: `read-only` (default) or `workspace-write`.
    sandbox: Option<Sandbox>,
    cwd: PathBuf,
    worktree: Option<PathBuf>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    task: Option<String>,
    rows: Option<u16>,
    cols: Option<u16>,
    isolate: Option<bool>,
    /// A structured Claude Code session that continues across turns (`sessions.reply`).
    #[serde(default)]
    conversation: bool,
    /// Assisted mode (needs `conversation`): the person gets a shell of their own in `cwd` and
    /// the agent only reads, explains and suggests.
    #[serde(default)]
    assisted: bool,
    /// Claude Code only. `false` keeps the `Co-Authored-By` trailer out of its commits; absent
    /// or `true` leaves Claude Code's own choice.
    coauthor: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetAssistedParams {
    session_id: String,
    assisted: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetSandboxParams {
    session_id: String,
    sandbox: Sandbox,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetModelParams {
    session_id: String,
    /// `null` returns the conversation to the agent's default model.
    model: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ShareParams {
    session_id: String,
    /// Where the text came from, as the person sees it.
    source: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SessionIdParams {
    session_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TeamPlanParams {
    #[serde(default)]
    tags: Vec<String>,
    complexity: Option<Complexity>,
    profile: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TeamStartParams {
    goal: String,
    cwd: PathBuf,
    #[serde(default)]
    tags: Vec<String>,
    complexity: Option<Complexity>,
    profile: Option<String>,
    /// Roles the person chose an agent and model for.
    #[serde(default)]
    roles: Vec<RoleChoice>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TeamIdParams {
    team_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TeamFollowUpParams {
    team_id: String,
    goal: String,
}

/// A team goal (or follow-up) has 1 to `GOAL_MAX` characters.
fn check_goal(goal: &str) -> Result<(), RpcError> {
    if goal.trim().is_empty() || goal.chars().count() > crate::teams::GOAL_MAX {
        return Err(RpcError::new(
            INVALID_PARAMS,
            "goal must be 1 to 4000 characters",
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TeamRoleParams {
    team_id: String,
    role: Role,
    /// `null` goes back to the routed choice for the role.
    agent: Option<String>,
    model: Option<String>,
}

fn team_error(e: TeamError) -> RpcError {
    let code = match &e {
        TeamError::Unknown(_) => UNKNOWN_TEAM,
        TeamError::Invalid(_) | TeamError::Worktree(_) => INVALID_PARAMS,
    };
    RpcError::new(code, e.to_string())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReplyParams {
    session_id: String,
    text: String,
}

/// Longest message accepted in one reply.
const REPLY_MAX: usize = 20_000;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AllowParams {
    tool: String,
    #[serde(default)]
    force: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AskParams {
    session_id: String,
    secret: String,
    tool: String,
    input: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ResolveParams {
    id: String,
    allow: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RollupParams {
    scope: Scope,
    key: Option<String>,
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SessionParams {
    session_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorktreeCreateParams {
    repo: PathBuf,
    base: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorktreeSweepParams {
    /// Clear what is at least this old; the timer's six hours when absent. 0 clears everything idle.
    max_age_secs: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorktreeRemoveParams {
    id: String,
    #[serde(default)]
    force: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DirectoryStatusParams {
    paths: Vec<PathBuf>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FilesListParams {
    path: PathBuf,
}

fn worktree_error(e: WorktreeError) -> RpcError {
    let code = match &e {
        WorktreeError::Unknown(_) => UNKNOWN_WORKTREE,
        WorktreeError::NotGit(_) | WorktreeError::BadBase(_) | WorktreeError::Dirty(_) => {
            INVALID_PARAMS
        }
        WorktreeError::Git(_) | WorktreeError::Io(_) => INTERNAL_ERROR,
    };
    RpcError::new(code, e.to_string())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AuditParams {
    /// Entries older than this row id.
    before: Option<i64>,
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectAddParams {
    name: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectRemoveParams {
    name: String,
}

fn project_error(e: crate::projects::ProjectError) -> RpcError {
    use crate::projects::ProjectError as E;
    let code = match e {
        E::File(_) => INTERNAL_ERROR,
        _ => INVALID_PARAMS,
    };
    RpcError::new(code, e.to_string())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SyncPairParams {
    relay_url: String,
    /// A one-time pairing code; it is used up by this call.
    code: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SyncEnableParams {
    relay_url: String,
    /// The device token, handed over once and kept only in the OS keychain.
    token: String,
}

fn sync_error(e: SyncError) -> RpcError {
    use crate::sync::token::TokenError;
    let code = match &e {
        SyncError::Config(crate::sync::config::ConfigError::File(_)) => INTERNAL_ERROR,
        SyncError::Config(_) | SyncError::Token(TokenError::Invalid) => INVALID_PARAMS,
        SyncError::Pair(
            crate::sync::pair::PairError::BadCode | crate::sync::pair::PairError::Refused,
        ) => INVALID_PARAMS,
        SyncError::Pair(_) => INTERNAL_ERROR,
        SyncError::Token(TokenError::Unavailable(_)) => INTERNAL_ERROR,
    };
    // The messages describe the problem, never the token.
    RpcError::new(code, e.to_string())
}

fn sync_service(ctx: &Ctx) -> Result<Arc<SyncService>, RpcError> {
    ctx.sync
        .clone()
        .ok_or_else(|| RpcError::new(INTERNAL_ERROR, "sync is not available"))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RefreshParams {
    agent: String,
}

fn refresh_error(e: RefreshError) -> RpcError {
    match e {
        RefreshError::Wait(_) => RpcError::new(INVALID_PARAMS, e.to_string()),
        RefreshError::Unavailable | RefreshError::Io(_) => {
            RpcError::new(INTERNAL_ERROR, e.to_string())
        }
        RefreshError::Session(s) => session_error(s),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StopParams {
    session_id: String,
    /// Skip the interrupt and terminate steps and kill the tree at once.
    #[serde(default)]
    force: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct InputParams {
    session_id: String,
    text: String,
}

fn worktrees(ctx: &Ctx) -> Result<Arc<crate::worktrees::Worktrees>, RpcError> {
    ctx.sessions
        .worktrees()
        .cloned()
        .ok_or_else(|| RpcError::new(INTERNAL_ERROR, "worktrees are not available"))
}

fn session_started(live: &crate::sessions::Live) -> Value {
    json!({
        "sessionId": live.id,
        "pid": live.pid,
        "isolated": live.isolated,
        "adapter": live.adapter,
        "assisted": live.is_assisted(),
    })
}

fn session_error(e: SessionError) -> RpcError {
    let code = match &e {
        SessionError::Denied(_) => POLICY_DENIED,
        SessionError::NeedsApproval(_) => NEEDS_APPROVAL,
        SessionError::Unknown(_) => UNKNOWN_SESSION,
        SessionError::NotRunning(_)
        | SessionError::NoInput(_)
        | SessionError::NoConversation(_)
        | SessionError::NotWaiting(_) => NOT_RUNNING,
        SessionError::StillRunning(_)
        | SessionError::NoRecipe(_)
        | SessionError::NoModel(_)
        | SessionError::NoSandbox(_)
        | SessionError::NotAssistable(..)
        | SessionError::Shared(_) => INVALID_PARAMS,
        SessionError::Env(_) => INVALID_PARAMS,
        SessionError::Spawn(_)
        | SessionError::Shell(_)
        | SessionError::Io(_)
        | SessionError::Process(_)
        | SessionError::Store(_) => INTERNAL_ERROR,
    };
    RpcError::new(code, e.to_string())
}

pub fn notification(method: &str, params: Value) -> String {
    json!({ "jsonrpc": "2.0", "method": method, "params": params }).to_string()
}

/// A model id: letters, digits and `._-[]`, not starting with `-` (it becomes an argument).
fn pty_size(rows: Option<u16>, cols: Option<u16>) -> Result<(u16, u16), RpcError> {
    let (rows, cols) = (rows.unwrap_or(40), cols.unwrap_or(120));
    if !(1..=1000).contains(&rows) || !(1..=1000).contains(&cols) {
        return Err(RpcError::new(
            INVALID_PARAMS,
            "rows and cols must be 1..=1000",
        ));
    }
    Ok((rows, cols))
}

fn valid_model(m: &str) -> bool {
    !m.is_empty()
        && !m.starts_with('-')
        && m.len() <= 100
        && m.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '[' | ']'))
}

fn start_params(p: StartParams) -> Result<StartRequest, RpcError> {
    let bad = |m: &str| Err(RpcError::new(INVALID_PARAMS, m));
    let prompt = p.prompt.clone();
    let coauthor = p.coauthor.unwrap_or(true);
    let (agent, argv) = match (p.command, p.adapter) {
        (Some(_), Some(_)) => return bad("give either command or adapter, not both"),
        (None, None) => return bad("command or adapter is required"),
        (Some(command), None) => {
            if p.prompt.is_some() || p.model.is_some() || p.sandbox.is_some() {
                return bad("prompt, model and sandbox go with an adapter");
            }
            let Some(agent) = p.agent else {
                return bad("agent is required with command");
            };
            (agent, command)
        }
        (None, Some(adapter)) => {
            if p.agent.is_some_and(|a| a != adapter.agent()) {
                return bad("agent does not match the adapter");
            }
            if p.sandbox.is_some() && adapter != Adapter::Codex {
                return bad("sandbox only applies to the codex adapter");
            }
            if p.model.is_some() && !adapter.takes_model() {
                return bad("this adapter uses the agent's own model choice");
            }
            let Some(prompt) = p.prompt.filter(|s| !s.trim().is_empty()) else {
                return bad("prompt is required with an adapter");
            };
            // The prompt is a positional argument: a leading `-` would be read as a flag.
            if prompt.starts_with('-') {
                return bad("prompt must not start with '-'");
            }
            if p.model.as_deref().is_some_and(|m| !valid_model(m)) {
                return bad("model must be an id like claude-sonnet-5-5");
            }
            let argv = adapter.argv(&prompt, p.model.as_deref(), p.sandbox);
            let argv = match adapter {
                Adapter::Claude => rook_adapters::claude::with_commit_trailer(&argv, coauthor),
                Adapter::Codex | Adapter::Grok | Adapter::Antigravity => argv,
            };
            (adapter.agent(), argv)
        }
    };
    if p.assisted && !(p.conversation && p.adapter.is_some()) {
        return bad("assisted needs a conversation with an adapter (claude, codex or grok)");
    }
    if argv.is_empty() || argv.iter().any(|a| a.contains('\0')) {
        return bad("command must be a non-empty list without NUL bytes");
    }
    if !p.cwd.is_absolute() || p.worktree.as_ref().is_some_and(|w| !w.is_absolute()) {
        return bad("cwd and worktree must be absolute paths");
    }
    let (rows, cols) = pty_size(p.rows, p.cols)?;
    Ok(StartRequest {
        agent,
        argv,
        cwd: p.cwd,
        worktree: p.worktree,
        env: p.env,
        task: p.task,
        rows,
        cols,
        isolate: p.isolate.unwrap_or(true),
        adapter: p.adapter,
        prompt: p.adapter.and(prompt),
        assisted: p.assisted,
    })
}

/// Forward a session's output to the connection as `session.output` notifications, then a
/// `session.exit` once it ends. Starts only after the attach reply has been queued.
async fn forward(
    id: String,
    attach: Attach,
    outbox: mpsc::Sender<String>,
    go: oneshot::Receiver<()>,
) {
    let Attach {
        mut output,
        mut exited,
        ..
    } = attach;
    if go.await.is_err() {
        return;
    }
    exited.mark_changed(); // a session that already ended reports its exit right away
    let out = |data: &[u8]| {
        notification(
            "session.output",
            json!({ "sessionId": id, "data": b64::encode(data) }),
        )
    };
    loop {
        tokio::select! {
            biased;
            r = output.recv() => match r {
                Ok(chunk) => {
                    if outbox.send(out(&chunk)).await.is_err() {
                        return;
                    }
                }
                Err(RecvError::Lagged(dropped)) => {
                    let n = notification("session.lagged", json!({ "sessionId": id, "dropped": dropped }));
                    if outbox.send(n).await.is_err() {
                        return;
                    }
                }
                Err(RecvError::Closed) => return,
            },
            r = exited.changed() => {
                let state = *exited.borrow();
                if r.is_ok() && state.is_none() {
                    continue;
                }
                while let Ok(chunk) = output.try_recv() {
                    let _ = outbox.send(out(&chunk)).await;
                }
                let _ = outbox
                    .send(notification("session.exit", json!({ "sessionId": id, "state": state })))
                    .await;
                return;
            }
        }
    }
}

/// Handle one raw line. Returns the response line (`None` for notifications).
pub async fn dispatch(ctx: &Ctx, conn: &mut ConnState, line: &[u8]) -> Option<String> {
    let msg: Value = match serde_json::from_slice(line) {
        Ok(v) => v,
        Err(_) => return Some(error_response(Value::Null, PARSE_ERROR, "parse error").to_string()),
    };
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str);
    let (Some(method), Some("2.0")) = (method, msg.get("jsonrpc").and_then(Value::as_str)) else {
        let id = id.unwrap_or(Value::Null);
        return Some(error_response(id, INVALID_REQUEST, "invalid request").to_string());
    };
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let result = call(ctx, conn, method, params).await;
    if let Err(e) = &result {
        tracing::debug!(method, code = e.code, "rpc error");
    }
    let id = id?; // a notification gets no response
    Some(
        match result {
            Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
            Err(e) => error_response(id, e.code, &e.message),
        }
        .to_string(),
    )
}

async fn call(ctx: &Ctx, conn: &mut ConnState, method: &str, p: Value) -> Result<Value, RpcError> {
    if method == "rook.hello" {
        let HelloParams { protocol_version } = params(p)?;
        if protocol_version != PROTOCOL_VERSION {
            return Err(RpcError::new(
                PROTOCOL_MISMATCH,
                format!(
                    "protocol v{protocol_version} not supported (daemon speaks v{PROTOCOL_VERSION})"
                ),
            ));
        }
        conn.hello = true;
        return Ok(json!({
            "daemonVersion": env!("CARGO_PKG_VERSION"),
            "protocolVersion": PROTOCOL_VERSION,
        }));
    }
    if !conn.hello {
        return Err(RpcError::new(HELLO_REQUIRED, "send rook.hello first"));
    }
    let internal = |e: crate::store::StoreError| RpcError::new(INTERNAL_ERROR, e.to_string());
    match method {
        "daemon.status" => {
            let NoParams {} = params(p)?;
            let sessions = ctx.bus.store().sessions_async().await.map_err(internal)?;
            Ok(json!({
                "pid": std::process::id(),
                "version": env!("CARGO_PKG_VERSION"),
                "uptimeMs": ctx.started.elapsed().as_millis() as u64,
                "sessions": sessions.len(),
                "running": ctx.sessions.running(),
            }))
        }
        "daemon.shutdown" => {
            let NoParams {} = params(p)?;
            tracing::info!("shutdown requested over IPC");
            let _ = ctx.shutdown.send(true);
            Ok(json!({ "ok": true }))
        }
        "sessions.list" => {
            let NoParams {} = params(p)?;
            let sessions = ctx.bus.store().sessions_async().await.map_err(internal)?;
            Ok(serde_json::to_value(sessions).unwrap_or_default())
        }
        "events.tail" => {
            let TailParams { session_id, limit } = params(p)?;
            let limit = limit.unwrap_or(100);
            if limit == 0 || limit > MAX_TAIL {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    format!("limit must be 1..={MAX_TAIL}"),
                ));
            }
            let events = ctx
                .bus
                .store()
                .tail_async(session_id, limit as usize)
                .await
                .map_err(internal)?;
            Ok(serde_json::to_value(events).unwrap_or_default())
        }
        "events.page" => {
            let PageParams {
                session_id,
                before_seq,
                limit,
            } = params(p)?;
            let limit = limit.unwrap_or(100);
            if limit == 0 || limit > MAX_TAIL {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    format!("limit must be 1..={MAX_TAIL}"),
                ));
            }
            let page = ctx
                .bus
                .store()
                .events_page_async(session_id, before_seq, limit as usize)
                .await
                .map_err(internal)?;
            Ok(serde_json::to_value(page).unwrap_or_default())
        }
        "sessions.start" => {
            let sp: StartParams = params(p)?;
            let conversation = sp.conversation;
            if conversation && sp.adapter.is_none() {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    "conversation needs a structured adapter (claude, codex or grok)",
                ));
            }
            let req = start_params(sp)?;
            let live = if conversation {
                ctx.sessions.start_conversation(req).await
            } else {
                ctx.sessions.start(req).await
            }
            .map_err(session_error)?;
            Ok(session_started(&live))
        }
        // The person's own login shell. The daemon chooses the program; the request only names
        // the folder. A policy rule is not required (see `Manager::start_terminal`).
        "sessions.terminal" => {
            let TerminalParams { cwd, rows, cols } = params(p)?;
            if !cwd.is_absolute() {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    "cwd must be an absolute path",
                ));
            }
            let (rows, cols) = pty_size(rows, cols)?;
            let live = ctx
                .sessions
                .start_terminal(cwd, rows, cols)
                .await
                .map_err(session_error)?;
            Ok(session_started(&live))
        }
        "usage.plans" => {
            let NoParams {} = params(p)?;
            let plans = ctx.bus.store().plans_async().await.map_err(internal)?;
            Ok(serde_json::to_value(plans).unwrap_or_default())
        }
        "usage.rollups" => {
            let RollupParams { scope, key, limit } = params(p)?;
            let limit = limit.unwrap_or(100);
            if limit == 0 || limit > MAX_TAIL {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    format!("limit must be 1..={MAX_TAIL}"),
                ));
            }
            let store = ctx.bus.store();
            let rows = store
                .rollups_async(scope, key, limit as usize)
                .await
                .map_err(internal)?;
            Ok(json!({ "priceVersion": store.price_version(), "rows": rows }))
        }
        "approvals.list" => {
            let NoParams {} = params(p)?;
            Ok(json!({ "approvals": ctx.sessions.approvals().list() }))
        }
        // For `rookd permission-mcp`, Claude Code's permission prompt: waits for the answer.
        "approvals.ask" => {
            let AskParams {
                session_id,
                secret,
                tool,
                input,
            } = params(p)?;
            if tool.is_empty() || tool.len() > 200 || tool.chars().any(char::is_control) {
                return Err(RpcError::new(INVALID_PARAMS, "bad tool name"));
            }
            let allow = ctx
                .sessions
                .permission_ask(&session_id, &secret, &tool, &input)
                .await
                .map_err(session_error)?;
            Ok(json!({ "allow": allow }))
        }
        "approvals.resolve" => {
            let ResolveParams { id, allow } = params(p)?;
            ctx.sessions
                .approvals()
                .resolve(&id, allow, rook_protocol::Decider::User)
                .await
                .map_err(|e| {
                    let code = match e {
                        ApprovalError::Unknown(_) => UNKNOWN_APPROVAL,
                        ApprovalError::DenyOnly(_) => INVALID_PARAMS,
                    };
                    RpcError::new(code, e.to_string())
                })?;
            Ok(json!({ "ok": true }))
        }
        "sync.enable" => {
            let SyncEnableParams { relay_url, token } = params(p)?;
            sync_service(ctx)?
                .enable(&relay_url, &token)
                .await
                .map_err(sync_error)?;
            Ok(json!({ "ok": true }))
        }
        "projects.list" => {
            let NoParams {} = params(p)?;
            let list = ctx.sessions.projects();
            Ok(json!({ "projects": list.list(), "restricts": list.restricts() }))
        }
        "projects.add" => {
            let ProjectAddParams { name, path } = params(p)?;
            let project = ctx
                .sessions
                .projects()
                .add(&name, std::path::Path::new(&path))
                .map_err(project_error)?;
            Ok(json!({ "project": project }))
        }
        "projects.remove" => {
            let ProjectRemoveParams { name } = params(p)?;
            ctx.sessions
                .projects()
                .remove(&name)
                .map_err(project_error)?;
            Ok(json!({ "ok": true }))
        }
        "sync.pair" => {
            let SyncPairParams { relay_url, code } = params(p)?;
            sync_service(ctx)?
                .pair(&relay_url, &code)
                .await
                .map_err(sync_error)?;
            Ok(json!({ "ok": true }))
        }
        "sync.audit" => {
            let AuditParams { before, limit } = params(p)?;
            let limit = limit.unwrap_or(50);
            if limit == 0 || limit > 200 {
                return Err(RpcError::new(INVALID_PARAMS, "limit must be 1..=200"));
            }
            let entries = ctx
                .bus
                .store()
                .audit_async(before, limit)
                .await
                .map_err(internal)?;
            let next = (entries.len() as u32 == limit)
                .then(|| entries.last().map(|e| e.id))
                .flatten();
            Ok(json!({ "entries": entries, "nextBefore": next }))
        }
        "sync.disable" => {
            let NoParams {} = params(p)?;
            sync_service(ctx)?.disable().await.map_err(sync_error)?;
            Ok(json!({ "ok": true }))
        }
        "teams.plan" => {
            let TeamPlanParams {
                tags,
                complexity,
                profile,
            } = params(p)?;
            let resolution = ctx
                .teams
                .plan(&tags, complexity, profile.as_deref())
                .await
                .map_err(team_error)?;
            Ok(serde_json::to_value(resolution).unwrap_or_default())
        }
        "teams.start" => {
            let TeamStartParams {
                goal,
                cwd,
                tags,
                complexity,
                profile,
                roles,
            } = params(p)?;
            check_goal(&goal)?;
            if !cwd.is_absolute() {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    "cwd must be an absolute path",
                ));
            }
            let team = ctx
                .teams
                .start(TeamRequest {
                    goal,
                    repo: cwd,
                    tags,
                    complexity,
                    profile,
                    choices: roles,
                })
                .await
                .map_err(team_error)?;
            Ok(serde_json::to_value(team).unwrap_or_default())
        }
        "teams.get" => {
            let TeamIdParams { team_id } = params(p)?;
            let team = ctx.teams.get(&team_id).map_err(team_error)?;
            Ok(serde_json::to_value(team).unwrap_or_default())
        }
        "teams.list" => {
            let NoParams {} = params(p)?;
            Ok(serde_json::to_value(ctx.teams.list()).unwrap_or_default())
        }
        "teams.setRole" => {
            let TeamRoleParams {
                team_id,
                role,
                agent,
                model,
            } = params(p)?;
            let team = ctx
                .teams
                .set_role(&team_id, role, agent, model)
                .map_err(team_error)?;
            Ok(serde_json::to_value(team).unwrap_or_default())
        }
        "teams.followUp" => {
            let TeamFollowUpParams { team_id, goal } = params(p)?;
            check_goal(&goal)?;
            let team = ctx
                .teams
                .follow_up(&team_id, goal)
                .await
                .map_err(team_error)?;
            Ok(serde_json::to_value(team).unwrap_or_default())
        }
        "teams.stop" => {
            let TeamIdParams { team_id } = params(p)?;
            let team = ctx.teams.stop(&team_id).await.map_err(team_error)?;
            Ok(serde_json::to_value(team).unwrap_or_default())
        }
        "sync.status" => {
            let NoParams {} = params(p)?;
            Ok(serde_json::to_value(sync_service(ctx)?.status()).unwrap_or_default())
        }
        "usage.refresh" => {
            let RefreshParams { agent } = params(p)?;
            match agent.as_str() {
                // One tiny Claude run (a few tokens of the user's plan): only ever on request.
                "claude" => {
                    let live = ctx
                        .sessions
                        .refresh_claude_usage()
                        .await
                        .map_err(refresh_error)?;
                    Ok(json!({ "agent": "claude", "sessionId": live.id }))
                }
                // Free: read Codex's own log right now instead of waiting for the next check.
                "codex" => {
                    let home = ctx
                        .sessions
                        .codex_home()
                        .map(std::path::Path::to_path_buf)
                        .ok_or_else(|| RpcError::new(INTERNAL_ERROR, "no Codex home is known"))?;
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_millis() as u64);
                    let plans = tokio::task::spawn_blocking(move || {
                        crate::plan_sources::codex_plans(&home, now)
                    })
                    .await
                    .map_err(|e| RpcError::new(INTERNAL_ERROR, e.to_string()))?;
                    let readings = plans.len();
                    for plan in plans {
                        ctx.bus.store().record_plan(plan).await.map_err(internal)?;
                    }
                    Ok(json!({ "agent": "codex", "readings": readings }))
                }
                _ => Err(RpcError::new(
                    INVALID_PARAMS,
                    "agent must be \"claude\" or \"codex\"",
                )),
            }
        }
        "models.list" => {
            let NoParams {} = params(p)?;
            let recent = ctx
                .bus
                .store()
                .recent_models_async(50)
                .await
                .map_err(internal)?;
            let (custom, warning) = ctx
                .sessions
                .models_file()
                .map(crate::models::load_custom)
                .unwrap_or_default();
            let models =
                crate::models::assemble(&crate::prices::PriceTable::builtin(), &recent, &custom);
            let mut reply = serde_json::to_value(models).unwrap_or_default();
            if let Some(w) = warning {
                reply["warning"] = json!(format!("models.json ignored: {w}"));
            }
            Ok(reply)
        }
        "policy.allow" => {
            let AllowParams { tool, force } = params(p)?;
            let changed = ctx
                .sessions
                .policy()
                .allow_tool(&tool, force)
                .map_err(|e| match e {
                    crate::policy::ChangeError::Invalid(_) => {
                        RpcError::new(INVALID_PARAMS, e.to_string())
                    }
                    crate::policy::ChangeError::Save(_) => {
                        RpcError::new(INTERNAL_ERROR, e.to_string())
                    }
                })?;
            Ok(json!({ "changed": changed }))
        }
        "sessions.reply" => {
            let ReplyParams { session_id, text } = params(p)?;
            if text.trim().is_empty() || text.chars().count() > REPLY_MAX || text.contains('\0') {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    format!("text must be 1..={REPLY_MAX} characters without NUL bytes"),
                ));
            }
            if text.trim_start().starts_with('-') {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    "text must not start with '-'",
                ));
            }
            let live = ctx
                .sessions
                .reply(&session_id, &text)
                .await
                .map_err(session_error)?;
            Ok(json!({ "sessionId": live.id }))
        }
        "sessions.setSandbox" => {
            let SetSandboxParams {
                session_id,
                sandbox,
            } = params(p)?;
            ctx.sessions
                .set_sandbox(&session_id, sandbox)
                .await
                .map_err(session_error)?;
            Ok(json!({ "sessionId": session_id, "sandbox": sandbox }))
        }
        "sessions.setModel" => {
            let SetModelParams { session_id, model } = params(p)?;
            if model.as_deref().is_some_and(|m| !valid_model(m)) {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    "model must be an id like claude-sonnet-5-5",
                ));
            }
            ctx.sessions
                .set_model(&session_id, model.clone())
                .await
                .map_err(session_error)?;
            Ok(json!({ "sessionId": session_id, "model": model }))
        }
        "sessions.setAssisted" => {
            let SetAssistedParams {
                session_id,
                assisted,
            } = params(p)?;
            ctx.sessions
                .set_assisted(&session_id, assisted)
                .await
                .map_err(session_error)?;
            Ok(json!({ "sessionId": session_id, "assisted": assisted }))
        }
        "sessions.share" => {
            let ShareParams {
                session_id,
                source,
                text,
            } = params(p)?;
            let pending = ctx
                .sessions
                .share(&session_id, &source, &text)
                .await
                .map_err(session_error)?;
            Ok(json!({ "sessionId": session_id, "pending": pending }))
        }
        "sessions.shared" => {
            let SessionIdParams { session_id } = params(p)?;
            let items = ctx
                .sessions
                .shared(&session_id)
                .await
                .map_err(session_error)?;
            let items: Vec<Value> = items
                .into_iter()
                .map(|(source, chars)| json!({ "source": source, "chars": chars }))
                .collect();
            Ok(json!({ "items": items }))
        }
        "sessions.changes" => {
            let SessionIdParams { session_id } = params(p)?;
            // The folder comes from the daemon's own record of the session, never from the caller.
            let cwd = match ctx.sessions.get(&session_id) {
                Ok(live) => live.cwd().to_path_buf(),
                Err(_) => ctx
                    .bus
                    .store()
                    .sessions_async()
                    .await
                    .map_err(internal)?
                    .into_iter()
                    .find(|row| row.id == session_id)
                    .map(|row| PathBuf::from(row.cwd))
                    .ok_or_else(|| session_error(SessionError::Unknown(session_id.clone())))?,
            };
            let start = ctx.sessions.worktrees().and_then(|w| w.start_of(&cwd));
            let changes = tokio::task::spawn_blocking(move || {
                crate::changes::changes(&cwd, start.as_deref())
            })
            .await
            .map_err(|e| RpcError::new(INTERNAL_ERROR, e.to_string()))?;
            Ok(serde_json::to_value(changes).unwrap_or_default())
        }
        "sessions.clearShared" => {
            let SessionIdParams { session_id } = params(p)?;
            let cleared = ctx
                .sessions
                .clear_shared(&session_id)
                .await
                .map_err(session_error)?;
            Ok(json!({ "sessionId": session_id, "cleared": cleared }))
        }
        "sessions.stop" => {
            let StopParams { session_id, force } = params(p)?;
            let level = if force {
                ctx.sessions.kill(&session_id).await
            } else {
                ctx.sessions.stop(&session_id).await
            }
            .map_err(session_error)?;
            Ok(json!({ "stoppedWith": level }))
        }
        "worktrees.create" => {
            let WorktreeCreateParams { repo, base } = params(p)?;
            let wt = worktrees(ctx)?;
            let entry = tokio::task::spawn_blocking(move || wt.create(&repo, base.as_deref()))
                .await
                .map_err(|e| RpcError::new(INTERNAL_ERROR, e.to_string()))?
                .map_err(worktree_error)?;
            Ok(serde_json::to_value(entry).unwrap_or_default())
        }
        "worktrees.list" => {
            let NoParams {} = params(p)?;
            let wt = worktrees(ctx)?;
            let list = tokio::task::spawn_blocking(move || wt.list())
                .await
                .map_err(|e| RpcError::new(INTERNAL_ERROR, e.to_string()))?;
            Ok(json!({ "worktrees": list }))
        }
        "directories.status" => {
            let DirectoryStatusParams { paths } = params(p)?;
            if paths.is_empty() || paths.len() > 16 {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    "paths must hold 1 to 16 directories",
                ));
            }
            if paths.iter().any(|p| !p.is_absolute()) {
                return Err(RpcError::new(INVALID_PARAMS, "each path must be absolute"));
            }
            let list = tokio::task::spawn_blocking(move || crate::worktrees::inspect_paths(&paths))
                .await
                .map_err(|e| RpcError::new(INTERNAL_ERROR, e.to_string()))?;
            Ok(json!({ "directories": list }))
        }
        "files.list" => {
            let FilesListParams { path } = params(p)?;
            let projects: Vec<PathBuf> = ctx
                .sessions
                .projects()
                .list()
                .into_iter()
                .map(|p| p.path)
                .collect();
            let worktrees = ctx.sessions.worktrees().cloned();
            let listing = tokio::task::spawn_blocking(move || {
                let entries = worktrees.map(|w| w.entries()).unwrap_or_default();
                let roots = crate::files::worktree_roots(&projects, &entries);
                crate::files::list(&path, &projects, &roots)
            })
            .await
            .map_err(|e| RpcError::new(INTERNAL_ERROR, e.to_string()))?
            .map_err(|e| match e {
                crate::files::FilesError::Io => RpcError::new(INTERNAL_ERROR, e.to_string()),
                _ => RpcError::new(INVALID_PARAMS, e.to_string()),
            })?;
            Ok(serde_json::to_value(listing).unwrap_or_default())
        }
        "worktrees.remove" => {
            let WorktreeRemoveParams { id, force } = params(p)?;
            let wt = worktrees(ctx)?;
            tokio::task::spawn_blocking(move || wt.remove(&id, force))
                .await
                .map_err(|e| RpcError::new(INTERNAL_ERROR, e.to_string()))?
                .map_err(worktree_error)?;
            Ok(json!({ "ok": true }))
        }
        "worktrees.sweep" => {
            let WorktreeSweepParams { max_age_secs } = params(p)?;
            worktrees(ctx)?;
            let age = max_age_secs.map_or(crate::cleanup::MAX_AGE, std::time::Duration::from_secs);
            let report = crate::cleanup::run(&ctx.sessions, age).await;
            Ok(serde_json::to_value(report).unwrap_or_default())
        }
        "sessions.restart" => {
            let SessionParams { session_id } = params(p)?;
            let live = ctx
                .sessions
                .restart(&session_id)
                .await
                .map_err(session_error)?;
            Ok(json!({
                "sessionId": live.id,
                "restartedFrom": session_id,
                "pid": live.pid,
                "isolated": live.isolated,
                "adapter": live.adapter,
            }))
        }
        "sessions.live" => {
            let NoParams {} = params(p)?;
            Ok(serde_json::to_value(ctx.sessions.live()).unwrap_or_default())
        }
        "sessions.input" => {
            let InputParams { session_id, text } = params(p)?;
            ctx.sessions
                .input(&session_id, text.as_bytes())
                .map_err(session_error)?;
            Ok(json!({ "ok": true }))
        }
        "sessions.attach" => {
            let SessionParams { session_id } = params(p)?;
            let state = ctx
                .sessions
                .resolve(&session_id)
                .await
                .map_err(session_error)?
                .state();
            let Some(outbox) = conn.outbox.clone() else {
                return Err(RpcError::new(
                    INTERNAL_ERROR,
                    "this connection cannot stream",
                ));
            };
            if conn.attached.contains_key(&session_id) {
                return Err(RpcError::new(INVALID_PARAMS, "already attached"));
            }
            let attach = ctx.sessions.attach(&session_id).map_err(session_error)?;
            let replay = b64::encode(&attach.replay);
            let (go, wait) = oneshot::channel();
            conn.after_reply.push(go);
            let task = tokio::spawn(forward(session_id.clone(), attach, outbox, wait));
            conn.attached.insert(session_id, task.abort_handle());
            Ok(json!({ "state": state, "replay": replay }))
        }
        "board.subscribe" => {
            let BoardParams { limit } = params(p)?;
            let roots = limit.map_or(board_feed::DEFAULT_ROOTS, |l| l as usize);
            if roots == 0 || roots > board_feed::MAX_ROOTS {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    format!("limit must be 1..={}", board_feed::MAX_ROOTS),
                ));
            }
            let Some(outbox) = conn.outbox.clone() else {
                return Err(RpcError::new(
                    INTERNAL_ERROR,
                    "this connection cannot stream",
                ));
            };
            if conn.board.is_some() {
                return Err(RpcError::new(INVALID_PARAMS, "already subscribed"));
            }
            let feed = board_feed::Feed::open(ctx.bus.clone(), ctx.sessions.clone(), roots)
                .await
                .map_err(|e| RpcError::new(INTERNAL_ERROR, e.to_string()))?;
            let snapshot = feed.snapshot();
            let (go, wait) = oneshot::channel();
            conn.after_reply.push(go);
            conn.board = Some(tokio::spawn(feed.run(outbox, wait)).abort_handle());
            Ok(serde_json::to_value(snapshot).unwrap_or_default())
        }
        "board.unsubscribe" => {
            let NoParams {} = params(p)?;
            match conn.board.take() {
                Some(task) => {
                    task.abort();
                    Ok(json!({ "ok": true }))
                }
                None => Err(RpcError::new(INVALID_PARAMS, "not subscribed")),
            }
        }
        "sessions.detach" => {
            let SessionParams { session_id } = params(p)?;
            match conn.attached.remove(&session_id) {
                Some(task) => {
                    task.abort();
                    Ok(json!({ "ok": true }))
                }
                None => Err(RpcError::new(INVALID_PARAMS, "not attached")),
            }
        }
        _ => Err(RpcError::new(
            METHOD_NOT_FOUND,
            format!("unknown method {method}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(extra: serde_json::Value) -> StartRequest {
        let mut v = serde_json::json!({
            "adapter": "claude", "prompt": "fix it", "cwd": "/work", "task": "fix it",
        });
        v.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let p: StartParams = serde_json::from_value(v).unwrap();
        start_params(p).unwrap()
    }

    #[test]
    fn a_team_start_takes_the_chosen_roles_and_refuses_unknown_fields_in_them() {
        let parse = |roles: serde_json::Value| {
            serde_json::from_value::<TeamStartParams>(serde_json::json!({
                "goal": "g", "cwd": "/repo", "roles": roles,
            }))
        };
        let p = parse(serde_json::json!([{ "role": "coder", "agent": "codex", "model": null }]))
            .unwrap();
        assert_eq!(p.roles.len(), 1);
        assert_eq!(p.roles[0].agent, "codex");
        assert!(
            parse(serde_json::json!([{ "role": "coder", "agent": "codex", "argv": [] }])).is_err()
        );
        assert!(parse(serde_json::json!([{ "role": "pilot", "agent": "codex" }])).is_err());
        let none: TeamStartParams =
            serde_json::from_value(serde_json::json!({ "goal": "g", "cwd": "/repo" })).unwrap();
        assert!(none.roles.is_empty());
    }

    #[test]
    fn coauthor_false_switches_the_commit_trailer_off_for_claude_only() {
        let on = request(serde_json::json!({}));
        assert!(!on.argv.contains(&"--settings".to_string()));
        assert!(
            !request(serde_json::json!({ "coauthor": true }))
                .argv
                .contains(&"--settings".to_string())
        );

        let off = request(serde_json::json!({ "coauthor": false }));
        assert!(off.argv.contains(&"--settings".to_string()));

        let codex = request(serde_json::json!({ "adapter": "codex", "coauthor": false }));
        assert!(!codex.argv.contains(&"--settings".to_string()));
    }
}
