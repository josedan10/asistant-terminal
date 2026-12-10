//! `rookd run`: single-instance lock → store → socket → serve until a signal or `daemon.shutdown`.

use std::fs::{File, OpenOptions, TryLockError};
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::watch;

use crate::awake::KeepAwake;
use crate::bus::Bus;
use crate::paths::Paths;
use crate::policy::Policy;
use crate::prices::PriceTable;
use crate::proctree::Grace;
use crate::profiles::Profiles;
use crate::rpc::Ctx;
use crate::server;
use crate::sessions::{self, Manager};
use crate::store::Store;
use crate::sync::service::SyncService;
use crate::sync::token::Keychain;
use crate::worktrees::Worktrees;
use crate::{agent_logs, plan_sources};

#[derive(thiserror::Error, Debug)]
pub enum RunError {
    #[error("rookd is already running for this Rook home")]
    AlreadyRunning,
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

/// Take the single-instance lock. It is held until the returned file is dropped (process exit).
pub fn lock(paths: &Paths) -> Result<File, RunError> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(paths.lock())
        .map_err(anyhow::Error::from)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(RunError::AlreadyRunning),
        Err(TryLockError::Error(e)) => Err(RunError::Other(e.into())),
    }
}

pub fn run(paths: &Paths) -> Result<(), RunError> {
    paths.check_socket_len().map_err(anyhow::Error::from)?;
    paths.ensure().map_err(anyhow::Error::from)?;
    let _lock = lock(paths)?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(anyhow::Error::from)?;
    rt.block_on(serve(paths)).map_err(RunError::Other)
}

/// Where raw agent output is copied: `<home>/raw-logs` when `ROOK_RAW_LOG=1`, else nowhere.
fn raw_log_dir(paths: &Paths) -> Option<std::path::PathBuf> {
    (std::env::var("ROOK_RAW_LOG").as_deref() == Ok("1")).then(|| paths.home.join("raw-logs"))
}

async fn serve(paths: &Paths) -> anyhow::Result<()> {
    let policy = Policy::load(&paths.policy())?;
    let watch_codex = policy.watch_codex_logs;
    let prices = PriceTable::load(&paths.prices())?;
    let store = Store::open_with(paths.db(), prices)?;
    let bus = Bus::new(store.clone(), 1024);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let manager = Arc::new(
        Manager::new(
            bus.clone(),
            policy,
            Arc::new(KeepAwake::platform()),
            Grace::default(),
            context_profiles(),
        )
        .with_policy_file(paths.policy())
        .with_worktrees(Worktrees::open(paths.worktrees())?)
        .with_projects(crate::projects::Projects::open(paths.projects())?)
        .with_refresh_dir(paths.refresh())
        .with_codex_home(codex_home())
        .with_raw_log_dir(raw_log_dir(paths))
        .with_models_file(paths.models())
        .with_socket(paths.socket()),
    );
    let sync = SyncService::new(
        paths.sync(),
        Arc::new(Keychain::for_home(&paths.home)),
        bus.clone(),
        manager.clone(),
    );
    sync.resume().await;
    if watch_codex && let Some(home) = grok_home() {
        tokio::spawn(plan_sources::watch_grok(
            store.clone(),
            home,
            plan_sources::EVERY,
            shutdown_rx.clone(),
        ));
    }
    if watch_codex && let Some(home) = codex_home() {
        tokio::spawn(plan_sources::watch_codex(
            store.clone(),
            home,
            plan_sources::EVERY,
            shutdown_rx.clone(),
        ));
    }
    let teams = Arc::new(crate::teams::Teams::new(
        manager.clone(),
        bus.clone(),
        crate::teams::RolesSource::File(Some(paths.home.join("agent-roles.json"))),
    ));
    let restored = teams.restore().await;
    if restored > 0 {
        tracing::info!(teams = restored, "teams restored");
    }
    let ctx = Arc::new(Ctx {
        bus,
        started: Instant::now(),
        shutdown: shutdown_tx,
        sessions: manager.clone(),
        sync: Some(sync.clone()),
        teams,
    });
    let (listener, owner) = server::bind(&paths.socket())?;
    tracing::info!(
        pid = std::process::id(),
        version = env!("CARGO_PKG_VERSION"),
        "rookd started"
    );

    let signals = ctx.clone();
    tokio::spawn(async move {
        wait_for_signal().await;
        tracing::info!("shutdown signal received");
        let _ = signals.shutdown.send(true);
    });

    tokio::spawn(sessions::monitor(
        manager.clone(),
        std::time::Duration::from_secs(2),
        shutdown_rx.clone(),
    ));
    tokio::spawn(crate::cleanup::watch(
        manager.clone(),
        crate::cleanup::EVERY,
        crate::cleanup::MAX_AGE,
        shutdown_rx.clone(),
    ));
    server::serve(listener, owner, ctx, shutdown_rx).await;
    sync.shutdown().await;
    manager.stop_all().await;
    store.close().await;
    let _ = std::fs::remove_file(paths.socket());
    tracing::info!("rookd stopped");
    Ok(())
}

/// Where Grok keeps its data: `~/.grok` (its unified log has the billing readings).
fn grok_home() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".grok"))
}

/// Where Codex keeps its data: `$CODEX_HOME`, else `~/.codex`.
fn codex_home() -> Option<std::path::PathBuf> {
    let env: std::collections::BTreeMap<String, String> = ["CODEX_HOME", "HOME"]
        .iter()
        .filter_map(|k| std::env::var(k).ok().map(|v| ((*k).to_string(), v)))
        .collect();
    agent_logs::codex_home(&env)
}

async fn wait_for_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    match signal(SignalKind::terminate()) {
        Ok(mut term) => {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
        }
        Err(_) => {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

/// Isolated agents start `rook-context` with this daemon's own binary (`rookd context-mcp`).
fn context_profiles() -> Profiles {
    // The agent runs the binary the daemon itself was started from.
    // reason: MCP config must name this binary to serve context-mcp. review-by: 2027-05-30
    // nosemgrep: rust.lang.security.current-exe.current-exe
    match std::env::current_exe().and_then(|p| p.canonicalize()) {
        Ok(exe) => Profiles::with_context_server(exe),
        Err(e) => {
            tracing::warn!(error = %e, "rookd binary not found; agents get no code-nav server");
            Profiles::default()
        }
    }
}
