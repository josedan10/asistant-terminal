//! Plan readings Rook did not get from a session it started: today, Codex's own session logs.
//!
//! Codex records the plan windows (percent used, reset time) in every session's log, including
//! sessions run in a plain terminal. Every minute the newest few logs are checked and the
//! readings stored, so the Plans panel follows Codex use outside Rook. Only the rate-limit lines
//! are read (from the tail of each file); nothing else in a log is kept, and nothing is sent
//! anywhere. It can be turned off with `"watchCodexLogs": false` in `policy.json`.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rook_adapters::codex_log::plans_in_log;
use rook_adapters::grok_log;
use rook_protocol::{PlanUsageSnapshot, PlanWindow};
use tokio::sync::watch;

use crate::agent_logs::recent_rollouts;
use crate::store::Store;

/// How often the logs are checked.
pub const EVERY: Duration = Duration::from_secs(60);
/// How many of the newest logs are looked at.
const LOGS: usize = 3;
/// How much of the end of a log is read: a small tail first (the newest rate-limit line is almost
/// always in it), widened only when it holds none. Keeps the daemon's memory flat even when it
/// looks at a very large log.
const TAILS: [u64; 3] = [64 * 1024, 256 * 1024, 512 * 1024];

/// A window as a map key (the protocol type has no `Hash`).
fn key(w: PlanWindow) -> String {
    format!("{w:?}")
}

fn ms(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// The last `want` bytes of a file as text, starting at a line boundary; and whether that is the
/// whole file.
fn read_tail(path: &Path, want: u64) -> Option<(String, bool)> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(want);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    f.take(want).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    // A cut in the middle of a line is not a line: drop up to the first newline.
    let text = if start > 0 {
        text.split_once('\n')
            .map_or(String::new(), |(_, rest)| rest.to_string())
    } else {
        text
    };
    Some((text, start == 0))
}

/// The newest reading of every plan window found in the newest Codex logs under `home`.
pub fn codex_plans(home: &Path, now: u64) -> Vec<PlanUsageSnapshot> {
    let mut found: HashMap<String, PlanUsageSnapshot> = HashMap::new();
    for (path, modified) in recent_rollouts(home, LOGS) {
        // Logs come newest first, so the first reading of a window is the newest; once both
        // windows are known no older log can improve on them.
        if found.len() >= 2 {
            break;
        }
        for want in TAILS {
            let Some((text, whole)) = read_tail(&path, want) else {
                break;
            };
            let plans = plans_in_log(&text, now, ms(modified).min(now));
            let any = !plans.is_empty();
            for plan in plans {
                found.entry(key(plan.window)).or_insert(plan);
            }
            if any || whole {
                break;
            }
        }
    }
    let mut plans: Vec<_> = found.into_values().collect();
    plans.sort_by_key(|p| key(p.window));
    plans
}

/// Grok's subscription reading, from the billing entries in its unified log under `home`
/// (`~/.grok`). Only the newest entries are read; an entry is kept only while its period runs.
pub fn grok_plans(home: &Path, now: u64) -> Vec<PlanUsageSnapshot> {
    let path = home.join("logs").join("unified.jsonl");
    for want in TAILS {
        let Some((text, whole)) = read_tail(&path, want) else {
            break;
        };
        let plans = grok_log::plans_in_log(&text, now);
        if !plans.is_empty() || whole {
            return plans;
        }
    }
    Vec::new()
}

/// Check the Codex logs every [`EVERY`] and store new readings, until `stop` fires.
pub async fn watch_codex(
    store: Store,
    home: PathBuf,
    every: Duration,
    stop: watch::Receiver<bool>,
) {
    watch_readings(store, "Codex", every, stop, move |now| {
        codex_plans(&home, now)
    })
    .await;
}

/// Check Grok's log every [`EVERY`] and store new readings, until `stop` fires.
pub async fn watch_grok(store: Store, home: PathBuf, every: Duration, stop: watch::Receiver<bool>) {
    watch_readings(store, "Grok", every, stop, move |now| {
        grok_plans(&home, now)
    })
    .await;
}

/// The loop both watchers share: read the readings now and then, and store each one that is new.
async fn watch_readings<F>(
    store: Store,
    agent: &'static str,
    every: Duration,
    mut stop: watch::Receiver<bool>,
    read: F,
) where
    F: Fn(u64) -> Vec<PlanUsageSnapshot> + Send + Sync + 'static,
{
    let read = Arc::new(read);
    let mut last: HashMap<String, (Option<u32>, Option<u64>, u64)> = HashMap::new();
    let mut tick = tokio::time::interval(every);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = stop.changed() => return,
        }
        let read = read.clone();
        let now = ms(SystemTime::now());
        let Ok(plans) = tokio::task::spawn_blocking(move || read(now)).await else {
            continue;
        };
        for plan in plans {
            let seen = (
                plan.used_pct.map(|p| (p * 100.0).round() as u32),
                plan.resets_at,
                plan.observed_at,
            );
            if last.get(&key(plan.window)) == Some(&seen) {
                continue;
            }
            last.insert(key(plan.window), seen);
            if let Err(e) = store.record_plan(plan).await {
                tracing::warn!(error = %e, agent, "could not store a plan reading from the agent's logs");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000;

    fn line(pct: f64, reset_s: u64) -> String {
        format!(
            r#"{{"type":"event_msg","payload":{{"type":"token_count","rate_limits":{{"plan_type":"pro","primary":{{"used_percent":{pct},"window_minutes":300,"resets_at":{reset_s}}},"secondary":{{"used_percent":{pct},"window_minutes":10080,"resets_at":{}}}}}}}}}"#,
            reset_s + 86_400
        )
    }

    fn write_log(home: &Path, rel: &str, body: &str, modified_ms: u64) {
        let p = home.join("sessions").join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, body).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&p)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_millis(modified_ms))
            .unwrap();
    }

    #[test]
    fn grok_readings_come_from_its_unified_log_and_a_missing_one_gives_nothing() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("logs")).unwrap();
        let billing = r#"{"ts":"2026-12-06T01:42:43.575Z","msg":"billing: fetched credits config","ctx":{"config":{"creditUsagePercent":37.0,"currentPeriod":{"type":"USAGE_PERIOD_TYPE_WEEKLY","start":"2026-12-01T16:59:34Z","end":"2026-12-08T16:59:34Z"}}}}"#;
        let other = r#"{"ts":"2026-12-06T01:43:00Z","msg":"unrelated"}"#;
        std::fs::write(
            home.path().join("logs").join("unified.jsonl"),
            format!("{billing}\n{other}\n"),
        )
        .unwrap();
        let plans = grok_plans(home.path(), 1_796_600_000_000);
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].used_pct, Some(37.0));
        assert_eq!(plans[0].provider, rook_protocol::Provider::Xai);
        let nowhere = home.path().join("not-here");
        assert!(grok_plans(&nowhere, 1_796_600_000_000).is_empty());
    }

    #[test]
    fn the_newest_logs_reading_wins_and_it_is_dated_by_the_file() {
        let home = tempfile::tempdir().unwrap();
        let reset = NOW / 1000 + 3600;
        write_log(
            home.path(),
            "2026/12/01/rollout-a-1.jsonl",
            &line(10.0, reset),
            NOW - 7_200_000,
        );
        write_log(
            home.path(),
            "2026/12/02/rollout-b-2.jsonl",
            &line(60.0, reset),
            NOW - 30_000,
        );
        let plans = codex_plans(home.path(), NOW);
        assert_eq!(plans.len(), 2);
        assert!(plans.iter().all(|p| p.used_pct == Some(60.0)));
        assert!(plans.iter().all(|p| p.observed_at == NOW - 30_000));
        assert!(
            plans
                .iter()
                .all(|p| p.source == rook_protocol::UsageSource::ParsedLog)
        );
    }

    #[test]
    fn a_big_log_is_read_from_its_end_without_a_broken_first_line() {
        let home = tempfile::tempdir().unwrap();
        let reset = NOW / 1000 + 3600;
        // A 1 MiB prompt on one line, then the real reading at the end.
        let body = format!("{}\n{}\n", "x".repeat(1024 * 1024), line(77.0, reset));
        write_log(
            home.path(),
            "2026/12/02/rollout-big-1.jsonl",
            &body,
            NOW - 1_000,
        );
        let plans = codex_plans(home.path(), NOW);
        assert_eq!(plans.first().and_then(|p| p.used_pct), Some(77.0));
    }

    #[test]
    fn the_newest_log_alone_settles_both_windows_so_older_ones_are_not_read() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let reset = NOW / 1000 + 3600;
        write_log(
            home.path(),
            "2026/12/02/rollout-new-1.jsonl",
            &line(50.0, reset),
            NOW - 1_000,
        );
        // An older log that cannot be opened proves it is never read.
        let old = home.path().join("sessions/2026/12/01/rollout-old-2.jsonl");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, line(5.0, reset)).unwrap();
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o000)).unwrap();
        let plans = codex_plans(home.path(), NOW);
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(plans.len(), 2);
        assert!(plans.iter().all(|p| p.used_pct == Some(50.0)), "{plans:?}");
    }

    #[test]
    fn windows_that_have_reset_and_missing_homes_give_nothing() {
        let home = tempfile::tempdir().unwrap();
        write_log(
            home.path(),
            "2026/12/02/rollout-old-1.jsonl",
            &line(90.0, NOW / 1000 - 10_000),
            NOW - 1_000,
        );
        let plans = codex_plans(home.path(), NOW);
        assert!(
            plans.iter().all(|p| p.window != PlanWindow::FiveHour),
            "{plans:?}"
        );
        assert!(codex_plans(Path::new("/nonexistent/codex"), NOW).is_empty());
    }

    #[test]
    fn the_watcher_stores_readings_once_and_stops_on_request() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(dir.path().join("rook.db")).unwrap();
            let home = dir.path().join("codex");
            let now = ms(SystemTime::now());
            write_log(
                &home,
                "2026/12/02/rollout-w-1.jsonl",
                &line(35.0, now / 1000 + 3600),
                now,
            );
            let (stop, stop_rx) = watch::channel(false);
            let task = tokio::spawn(watch_codex(
                store.clone(),
                home.clone(),
                Duration::from_millis(50),
                stop_rx,
            ));
            let mut got = Vec::new();
            for _ in 0..100 {
                got = store.plans_async().await.unwrap();
                if got.len() == 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert_eq!(got.len(), 2, "both windows were stored");
            assert!(
                got.iter()
                    .all(|p| p.used_pct == Some(35.0)
                        && p.provider == rook_protocol::Provider::Openai)
            );
            stop.send(true).unwrap();
            tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap();
            store.close().await;
        });
    }
}
