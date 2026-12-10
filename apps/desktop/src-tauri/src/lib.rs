pub mod account;
mod board;
mod folders;
mod images;
mod links;
mod oneshot;
mod ready;
mod terminal;

fn bench_mode() -> bool {
    ready::bench_enabled(std::env::var("ROOK_BENCH").ok().as_deref())
}

#[tauri::command]
fn app_ready(ms: u64) {
    if bench_mode() {
        println!("{}", ready::ready_line(ms));
    }
}

/// Whether the page should run the load scenario (open a terminal, record frame times).
#[tauri::command]
fn bench_load() -> bool {
    ready::load_enabled(
        bench_mode(),
        std::env::var("ROOK_BENCH_LOAD").ok().as_deref(),
    )
}

/// Frame-time stats from the page; printed for the benchmark in bench mode only.
#[tauri::command]
fn bench_frames(frames: u32, p50_ms: f64, p95_ms: f64) {
    if bench_mode() {
        println!("{}", ready::frames_line(frames, p50_ms, p95_ms));
    }
}

fn socket() -> Result<std::path::PathBuf, String> {
    Ok(rook_client::paths::Paths::resolve()
        .map_err(|e| e.to_string())?
        .socket())
}

/// One daemon call off the async runtime (the client is blocking).
async fn oneshot(
    method: &'static str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let socket = socket()?;
    tauri::async_runtime::spawn_blocking(move || oneshot::call(&socket, method, params))
        .await
        .map_err(|e| e.to_string())?
}

/// The latest plan-window readings (`usage.plans`).
#[tauri::command]
async fn usage_plans() -> Result<serde_json::Value, String> {
    oneshot("usage.plans", serde_json::Value::Null).await
}

/// Whether syncing to the relay is on, and how it is doing (`sync.status`). No secrets.
#[tauri::command]
async fn sync_status() -> Result<serde_json::Value, String> {
    oneshot("sync.status", serde_json::json!({})).await
}

/// Turn syncing on. The token goes to the daemon, which keeps it only in the OS keychain.
#[tauri::command]
async fn sync_enable(relay_url: String, token: String) -> Result<serde_json::Value, String> {
    oneshot(
        "sync.enable",
        serde_json::json!({ "relayUrl": relay_url, "token": token }),
    )
    .await
}

/// Turn syncing on with a one-time pairing code. The daemon redeems it at the relay and keeps the
/// device token it gets back only in the OS keychain; the token never passes through here.
#[tauri::command]
async fn sync_pair(relay_url: String, code: String) -> Result<serde_json::Value, String> {
    oneshot(
        "sync.pair",
        serde_json::json!({ "relayUrl": relay_url, "code": code }),
    )
    .await
}

#[tauri::command]
async fn sync_disable() -> Result<serde_json::Value, String> {
    oneshot("sync.disable", serde_json::json!({})).await
}

/// A page of the daemon's log of remote commands, newest first (`sync.audit`).
#[tauri::command]
async fn sync_audit(before: Option<i64>) -> Result<serde_json::Value, String> {
    oneshot(
        "sync.audit",
        serde_json::json!({ "before": before, "limit": 50 }),
    )
    .await
}

/// The folders remote viewers may see (`projects.list`).
#[tauri::command]
async fn projects_list() -> Result<serde_json::Value, String> {
    oneshot("projects.list", serde_json::json!({})).await
}

#[tauri::command]
async fn projects_add(name: String, path: String) -> Result<serde_json::Value, String> {
    oneshot(
        "projects.add",
        serde_json::json!({ "name": name, "path": path }),
    )
    .await
}

#[tauri::command]
async fn projects_remove(name: String) -> Result<serde_json::Value, String> {
    oneshot("projects.remove", serde_json::json!({ "name": name })).await
}

/// Pending permission requests (`approvals.list`).
#[tauri::command]
async fn approvals_list() -> Result<serde_json::Value, String> {
    oneshot("approvals.list", serde_json::Value::Null).await
}

/// Answer a request; `always_tool` also adds an exact "always allow" rule (allow only).
#[tauri::command]
async fn approvals_resolve(
    id: String,
    allow: bool,
    always_tool: Option<String>,
) -> Result<serde_json::Value, String> {
    let socket = socket()?;
    let calls = oneshot::resolve_calls(&id, allow, always_tool.as_deref());
    tauri::async_runtime::spawn_blocking(move || oneshot::call_all(&socket, calls))
        .await
        .map_err(|e| e.to_string())?
}

/// Start an agent from the launcher, optionally in its own git worktree.
#[tauri::command]
async fn session_launch(launch: oneshot::Launch) -> Result<serde_json::Value, String> {
    let socket = socket()?;
    tauri::async_runtime::spawn_blocking(move || oneshot::launch(&socket, &launch))
        .await
        .map_err(|e| e.to_string())?
}

/// Start a login shell in a project folder (`sessions.terminal`). The daemon chooses the shell.
#[tauri::command]
async fn terminal_start(cwd: String) -> Result<serde_json::Value, String> {
    let socket = socket()?;
    tauri::async_runtime::spawn_blocking(move || oneshot::terminal(&socket, &cwd))
        .await
        .map_err(|e| e.to_string())?
}

/// Open a web link from an agent's reply in the default browser (`http(s)` only).
#[tauri::command]
fn link_open(url: String) -> Result<(), String> {
    links::open(&url).map_err(|e| e.to_string())
}

/// Choose a folder with the system picker, opening at `start` (the folder typed so far) when it
/// exists. `None` when the person cancels.
#[tauri::command]
async fn folder_pick(
    app: tauri::AppHandle,
    start: Option<String>,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    tauri::async_runtime::spawn_blocking(move || {
        let mut picker = app.dialog().file().set_title("Choose the project folder");
        if let Some(dir) = folders::start_dir(start.as_deref(), folders::home()) {
            picker = picker.set_directory(dir);
        }
        // Blocking is fine here: this is a worker thread, and the picker runs on the main one.
        match picker.blocking_pick_folder() {
            None => Ok(None),
            Some(folder) => folder
                .into_path()
                .map(|p| Some(p.to_string_lossy().into_owned()))
                .map_err(|e| e.to_string()),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Write pasted images under `<cwd>/.rook/attachments` and return their absolute paths.
#[tauri::command]
async fn images_save(cwd: String, images: Vec<String>) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || images::save(std::path::Path::new(&cwd), &images))
        .await
        .map_err(|e| e.to_string())?
}

/// The next message of a conversation that is waiting for one (`sessions.reply`).
#[tauri::command]
async fn session_reply(session_id: String, text: String) -> Result<serde_json::Value, String> {
    oneshot(
        "sessions.reply",
        serde_json::json!({ "sessionId": session_id, "text": text }),
    )
    .await
}

/// Choose the model a conversation's next message runs with (`sessions.setModel`); `None` for the
/// agent's default.
#[tauri::command]
async fn session_set_model(
    session_id: String,
    model: Option<String>,
) -> Result<serde_json::Value, String> {
    oneshot(
        "sessions.setModel",
        serde_json::json!({ "sessionId": session_id, "model": model }),
    )
    .await
}

/// Choose what a Codex conversation's next message may touch (`sessions.setSandbox`):
/// `read-only` or `workspace-write` (its folder). The daemon refuses anything else.
#[tauri::command]
async fn session_set_sandbox(
    session_id: String,
    sandbox: String,
) -> Result<serde_json::Value, String> {
    oneshot(
        "sessions.setSandbox",
        serde_json::json!({ "sessionId": session_id, "sandbox": sandbox }),
    )
    .await
}

/// Turn assisted mode on or off for a conversation (`sessions.setAssisted`): the person's own
/// shell beside an agent that only reads, explains and suggests.
#[tauri::command]
async fn session_set_assisted(
    session_id: String,
    assisted: bool,
) -> Result<serde_json::Value, String> {
    oneshot(
        "sessions.setAssisted",
        serde_json::json!({ "sessionId": session_id, "assisted": assisted }),
    )
    .await
}

/// Queue a selection of text for a conversation's next message (`sessions.share`).
#[tauri::command]
async fn session_share(
    session_id: String,
    source: String,
    text: String,
) -> Result<serde_json::Value, String> {
    oneshot(
        "sessions.share",
        serde_json::json!({ "sessionId": session_id, "source": source, "text": text }),
    )
    .await
}

/// What waits to go out with a conversation's next message (`sessions.shared`).
#[tauri::command]
async fn session_shared(session_id: String) -> Result<serde_json::Value, String> {
    oneshot(
        "sessions.shared",
        serde_json::json!({ "sessionId": session_id }),
    )
    .await
}

/// What a session changed in its folder, as a read-only patch (`sessions.changes`). The daemon
/// picks the folder from its own record of the session; nothing here names a path.
#[tauri::command]
async fn session_changes(session_id: String) -> Result<serde_json::Value, String> {
    oneshot(
        "sessions.changes",
        serde_json::json!({ "sessionId": session_id }),
    )
    .await
}

/// Drop the selections shared with a conversation that were not sent (`sessions.clearShared`).
#[tauri::command]
async fn session_clear_shared(session_id: String) -> Result<serde_json::Value, String> {
    oneshot(
        "sessions.clearShared",
        serde_json::json!({ "sessionId": session_id }),
    )
    .await
}

/// Teams of agents on one goal, newest first in the daemon's order (`teams.list`).
#[tauri::command]
async fn teams_list() -> Result<serde_json::Value, String> {
    oneshot("teams.list", serde_json::Value::Null).await
}

/// How a team's roles would be routed right now (`teams.plan`). Nothing is started.
#[tauri::command]
async fn teams_plan() -> Result<serde_json::Value, String> {
    oneshot("teams.plan", serde_json::json!({})).await
}

/// `teams.start` params. `roles` (who the person chose) is left out when there are none.
fn team_start_params(goal: &str, cwd: &str, roles: Vec<serde_json::Value>) -> serde_json::Value {
    let mut params = serde_json::json!({ "goal": goal, "cwd": cwd });
    if !roles.is_empty() {
        params["roles"] = roles.into();
    }
    params
}

/// Start a team on a goal in a git repository (`teams.start`).
#[tauri::command]
async fn teams_start(
    goal: String,
    cwd: String,
    roles: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let params = team_start_params(&goal, &cwd, roles.unwrap_or_default());
    oneshot("teams.start", params).await
}

/// Choose who takes a stage role of a team; `agent: null` goes back to the routed choice.
#[tauri::command]
async fn teams_set_role(
    team_id: String,
    role: String,
    agent: Option<String>,
    model: Option<String>,
) -> Result<serde_json::Value, String> {
    oneshot(
        "teams.setRole",
        serde_json::json!({ "teamId": team_id, "role": role, "agent": agent, "model": model }),
    )
    .await
}

/// Stop a team: its running stage is stopped and no later stage starts (`teams.stop`).
#[tauri::command]
async fn teams_stop(team_id: String) -> Result<serde_json::Value, String> {
    oneshot("teams.stop", serde_json::json!({ "teamId": team_id })).await
}

/// Message a team (`teams.followUp`): an ended team starts a new round on it, a working team
/// queues it for its orchestrator.
#[tauri::command]
async fn teams_follow_up(team_id: String, goal: String) -> Result<serde_json::Value, String> {
    oneshot(
        "teams.followUp",
        serde_json::json!({ "teamId": team_id, "goal": goal }),
    )
    .await
}

/// Re-read an agent's plan usage now (`usage.refresh`): Claude makes one tiny request, Codex
/// reads its own log.
#[tauri::command]
async fn usage_refresh(agent: String) -> Result<serde_json::Value, String> {
    oneshot("usage.refresh", serde_json::json!({ "agent": agent })).await
}

/// The models the launcher can offer (`models.list`).
#[tauri::command]
async fn models_list() -> Result<serde_json::Value, String> {
    oneshot("models.list", serde_json::Value::Null).await
}

/// Worktrees rookd made for agents.
#[tauri::command]
async fn worktrees_list() -> Result<serde_json::Value, String> {
    oneshot("worktrees.list", serde_json::Value::Null).await
}

/// Branch, changed-file count, open pull request and local user for the board's directories.
#[tauri::command]
async fn directories_status(paths: Vec<String>) -> Result<serde_json::Value, String> {
    oneshot("directories.status", serde_json::json!({ "paths": paths })).await
}

/// One folder of a project, one level deep, for the file explorer. rookd checks the path.
#[tauri::command]
async fn files_list(path: String) -> Result<serde_json::Value, String> {
    oneshot("files.list", serde_json::json!({ "path": path })).await
}

/// Remove a worktree (`force` for one with uncommitted changes).
#[tauri::command]
async fn worktree_remove(id: String, force: bool) -> Result<serde_json::Value, String> {
    oneshot(
        "worktrees.remove",
        serde_json::json!({ "id": id, "force": force }),
    )
    .await
}

/// Stop a session; `force` kills it at once instead of asking it to finish.
#[tauri::command]
async fn session_stop(session_id: String, force: bool) -> Result<serde_json::Value, String> {
    oneshot("sessions.stop", oneshot::stop_params(&session_id, force)).await
}

/// Start an ended session again; the reply carries the new session's id.
#[tauri::command]
async fn session_restart(session_id: String) -> Result<serde_json::Value, String> {
    oneshot(
        "sessions.restart",
        serde_json::json!({ "sessionId": session_id }),
    )
    .await
}

/// One page of a session's timeline (`events.page`), older than `before_seq` when given.
#[tauri::command]
async fn events_page(
    session_id: String,
    before_seq: Option<i64>,
    limit: Option<u32>,
) -> Result<serde_json::Value, String> {
    oneshot(
        "events.page",
        oneshot::page_params(&session_id, before_seq, limit),
    )
    .await
}

/// The running board watcher's stop flag; a new watch replaces the old one.
#[derive(Default)]
struct Watcher(std::sync::Mutex<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>>);

/// Stream the live board to the WebView through `on_event` until the page asks again or closes.
#[tauri::command]
fn board_watch(watcher: tauri::State<'_, Watcher>, on_event: tauri::ipc::Channel<board::Msg>) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let previous = watcher
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(stop.clone());
    if let Some(old) = previous {
        old.store(true, Ordering::Relaxed);
    }
    std::thread::spawn(move || match rook_client::paths::Paths::resolve() {
        Ok(paths) => board::watch(&paths.socket(), &stop, |m| on_event.send(m).is_ok()),
        Err(e) => {
            let _ = on_event.send(board::Msg::Offline {
                error: Some(e.to_string()),
            });
        }
    });
}

/// Open terminals: session id → the control line to its attachment thread.
#[derive(Default)]
struct Terminals(
    std::sync::Mutex<std::collections::HashMap<String, std::sync::mpsc::Sender<terminal::Control>>>,
);

impl Terminals {
    fn lock(
        &self,
    ) -> std::sync::MutexGuard<
        '_,
        std::collections::HashMap<String, std::sync::mpsc::Sender<terminal::Control>>,
    > {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Attach a terminal view to a session; output arrives on `on_event`. Re-attaching the same
/// session replaces the previous view.
#[tauri::command]
fn terminal_attach(
    terminals: tauri::State<'_, Terminals>,
    session_id: String,
    on_event: tauri::ipc::Channel<terminal::TermMsg>,
) -> Result<(), String> {
    let socket = socket()?;
    let (tx, rx) = std::sync::mpsc::channel();
    if let Some(old) = terminals.lock().insert(session_id.clone(), tx) {
        let _ = old.send(terminal::Control::Detach);
    }
    std::thread::spawn(move || {
        terminal::run(&socket, &session_id, rx, |m| on_event.send(m).is_ok());
    });
    Ok(())
}

/// Keystrokes for an attached terminal (PTY sessions only).
#[tauri::command]
fn terminal_input(
    terminals: tauri::State<'_, Terminals>,
    session_id: String,
    data: String,
) -> Result<(), String> {
    let terminals = terminals.lock();
    let tx = terminals.get(&session_id).ok_or("terminal not attached")?;
    tx.send(terminal::Control::Input(data))
        .map_err(|_| "terminal closed".to_string())
}

/// Close a terminal view; the session keeps running.
#[tauri::command]
fn terminal_detach(terminals: tauri::State<'_, Terminals>, session_id: String) {
    if let Some(tx) = terminals.lock().remove(&session_id) {
        let _ = tx.send(terminal::Control::Detach);
    }
}

// ---- The signed-in person (memory only; no token ever reaches the page) ----

type Shared = std::sync::Arc<account::Account>;

/// Run one blocking account call off the async runtime.
async fn account_call<T: Send + 'static>(
    acct: &Shared,
    f: impl FnOnce(&account::Account) -> Result<T, account::AccountError> + Send + 'static,
) -> Result<T, String> {
    let acct = acct.clone();
    tauri::async_runtime::spawn_blocking(move || f(&acct))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

/// Where the person is: signed out, waiting for an authenticator code, or signed in.
#[tauri::command]
fn account_stage(acct: tauri::State<'_, Shared>) -> account::Stage {
    acct.stage()
}

/// Send the browser to GitHub and wait for it to come back (up to five minutes), then ask for the
/// authenticator code. The Supabase URL and anon key are public settings from the build.
#[tauri::command]
async fn account_sign_in(
    acct: tauri::State<'_, Shared>,
    supabase_url: String,
    anon_key: String,
) -> Result<account::Step, String> {
    account_call(&acct, move |a| {
        a.sign_in(
            &supabase_url,
            &anon_key,
            std::time::Duration::from_secs(300),
            &rook_auth::browser::open,
        )
    })
    .await
}

/// Pick up the session the last launch kept in the keychain, if it is still a two-factor session.
#[tauri::command]
async fn account_resume(
    acct: tauri::State<'_, Shared>,
    supabase_url: String,
    anon_key: String,
) -> Result<account::Stage, String> {
    account_call(&acct, move |a| a.resume(&supabase_url, &anon_key)).await
}

/// Whether the next launch will pick this session up (the keychain accepted it).
#[tauri::command]
fn account_remembered(acct: tauri::State<'_, Shared>) -> bool {
    acct.remembered()
}

#[tauri::command]
async fn account_verify(
    acct: tauri::State<'_, Shared>,
    code: String,
) -> Result<account::Stage, String> {
    account_call(&acct, move |a| a.verify(&code)).await
}

#[tauri::command]
async fn account_sign_out(acct: tauri::State<'_, Shared>) -> Result<(), String> {
    account_call(&acct, |a| {
        a.sign_out();
        Ok(())
    })
    .await
}

#[tauri::command]
async fn account_devices(
    acct: tauri::State<'_, Shared>,
) -> Result<Vec<rook_auth::rest::Device>, String> {
    account_call(&acct, |a| a.devices()).await
}

#[tauri::command]
async fn account_revoke(acct: tauri::State<'_, Shared>, device_id: String) -> Result<bool, String> {
    account_call(&acct, move |a| a.revoke(&device_id)).await
}

/// A one-time code for another computer. Shown once; valid five minutes.
#[tauri::command]
async fn account_create_pairing(
    acct: tauri::State<'_, Shared>,
    name: String,
) -> Result<rook_auth::rest::Pairing, String> {
    account_call(&acct, move |a| a.create_pairing(&name)).await
}

/// Pair this computer in one step: make a pairing, hand it to the local daemon and forget it. The
/// code goes from the server to the daemon here and never reaches the page.
#[tauri::command]
async fn account_pair_this_computer(
    acct: tauri::State<'_, Shared>,
    relay_url: String,
    name: String,
) -> Result<serde_json::Value, String> {
    let pairing = account_call(&acct, move |a| a.create_pairing(&name)).await?;
    oneshot(
        "sync.pair",
        serde_json::json!({ "relayUrl": relay_url, "code": pairing.code }),
    )
    .await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let started = std::time::Instant::now();
    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(Watcher::default())
        .manage(Terminals::default())
        .manage(Shared::new(account::Account::with_store(
            std::sync::Arc::new(account::Keychain),
        )))
        .setup(move |_app| {
            if bench_mode() {
                eprintln!("{}", ready::setup_line(started.elapsed().as_millis()));
            }
            Ok(())
        })
        .on_page_load(|_webview, payload| {
            if bench_mode() {
                let event = match payload.event() {
                    tauri::webview::PageLoadEvent::Started => "started",
                    tauri::webview::PageLoadEvent::Finished => "finished",
                };
                eprintln!("{}", ready::page_load_line(event, payload.url().as_str()));
            }
        })
        .invoke_handler(tauri::generate_handler![
            app_ready,
            bench_load,
            bench_frames,
            board_watch,
            usage_plans,
            sync_status,
            sync_enable,
            sync_pair,
            sync_disable,
            sync_audit,
            account_stage,
            account_sign_in,
            account_resume,
            account_remembered,
            account_verify,
            account_sign_out,
            account_devices,
            account_revoke,
            account_create_pairing,
            account_pair_this_computer,
            projects_list,
            projects_add,
            projects_remove,
            events_page,
            approvals_list,
            approvals_resolve,
            session_stop,
            session_restart,
            session_launch,
            terminal_start,
            session_reply,
            images_save,
            link_open,
            folder_pick,
            session_set_model,
            session_set_sandbox,
            session_set_assisted,
            session_share,
            session_shared,
            session_changes,
            session_clear_shared,
            teams_list,
            teams_plan,
            teams_start,
            teams_set_role,
            teams_stop,
            teams_follow_up,
            worktrees_list,
            directories_status,
            files_list,
            usage_refresh,
            models_list,
            worktree_remove,
            terminal_attach,
            terminal_input,
            terminal_detach
        ])
        .run(tauri::generate_context!())
        .expect("error while running Rook");
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_team_start_names_roles_only_when_the_person_chose_some() {
        let none = super::team_start_params("g", "/repo", Vec::new());
        assert_eq!(none, serde_json::json!({ "goal": "g", "cwd": "/repo" }));
        let role = serde_json::json!({ "role": "coder", "agent": "codex", "model": null });
        let some = super::team_start_params("g", "/repo", vec![role.clone()]);
        assert_eq!(some["roles"], serde_json::json!([role]));
    }
}
