//! Housekeeping for what agents leave behind: conversations nobody replied to and the worktrees
//! they worked in. One pass runs on a timer and on request (`worktrees.sweep`):
//!
//! 1. A conversation waiting for a reply with no activity for `max_age` is stopped.
//! 2. A worktree older than `max_age` is removed unless a session still works in it or it has
//!    uncommitted changes. Branches with unmerged commits survive (see `Worktrees::remove`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tokio::sync::watch;

use crate::sessions::Manager;
use crate::worktrees::Sweep;

/// How long a conversation or worktree may sit before the timer clears it.
pub const MAX_AGE: Duration = Duration::from_secs(6 * 60 * 60);
/// How often the timer looks.
pub const EVERY: Duration = Duration::from_secs(10 * 60);

#[derive(Serialize, Default, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    /// Idle conversations that were stopped.
    pub stopped: Vec<String>,
    pub worktrees: Sweep,
}

fn now_ms() -> i64 {
    i64::try_from(crate::sessions::now_ms()).unwrap_or(i64::MAX)
}

/// One cleanup pass for everything idle for `max_age` or more.
pub async fn run(manager: &Arc<Manager>, max_age: Duration) -> Report {
    let mut report = Report::default();
    let store = manager.store().clone();
    let cutoff = now_ms().saturating_sub(i64::try_from(max_age.as_millis()).unwrap_or(i64::MAX));
    let rows = store.sessions_async().await.unwrap_or_else(|e| {
        tracing::warn!(error = %e, "cleanup could not read the sessions");
        Vec::new()
    });
    for row in rows
        .iter()
        .filter(|r| r.state == "waiting_input" && r.updated_at <= cutoff)
    {
        match manager.stop(&row.id).await {
            Ok(_) => report.stopped.push(row.id.clone()),
            Err(e) => {
                tracing::warn!(session = %row.id, error = %e, "cleanup could not stop a conversation")
            }
        }
    }
    let Some(worktrees) = manager.worktrees().cloned() else {
        return report;
    };
    // Conversations still waiting (just replied to, or brought back later) hold their worktree.
    let mut busy = manager.busy_dirs();
    busy.extend(
        rows.iter()
            .filter(|r| r.state == "waiting_input" && !report.stopped.contains(&r.id))
            .map(|r| PathBuf::from(&r.cwd)),
    );
    report.worktrees = tokio::task::spawn_blocking(move || worktrees.sweep(max_age, &busy))
        .await
        .unwrap_or_default();
    if !report.stopped.is_empty() || !report.worktrees.removed.is_empty() {
        tracing::info!(
            stopped = report.stopped.len(),
            removed = report.worktrees.removed.len(),
            kept_dirty = report.worktrees.kept_dirty.len(),
            "cleanup pass"
        );
    }
    report
}

/// Run a pass every `every` until shutdown.
pub async fn watch(
    manager: Arc<Manager>,
    every: Duration,
    max_age: Duration,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut tick = tokio::time::interval(every);
    loop {
        tokio::select! {
            r = shutdown.changed() => {
                if r.is_err() || *shutdown.borrow() {
                    return;
                }
            }
            _ = tick.tick() => {
                run(&manager, max_age).await;
            }
        }
    }
}
