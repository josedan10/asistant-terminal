//! Locating agents' own session logs (read-only). Parsing them is the adapters' job.
//!
//! Codex writes `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-<time>-<thread_id>.jsonl`, with
//! `CODEX_HOME` defaulting to `~/.codex`. The session's own environment decides which home
//! applies, so a run with a dedicated `CODEX_HOME` is read from there.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Day directories searched, newest first, before giving up (a run is read right after it ends,
/// so its log is in one of the newest days unless the clock is far off).
pub const MAX_DAYS: usize = 62;

/// The Codex home a session with this environment uses.
pub fn codex_home(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    if let Some(h) = env.get("CODEX_HOME").filter(|h| !h.is_empty()) {
        return Some(PathBuf::from(h));
    }
    env.get("HOME")
        .filter(|h| !h.is_empty())
        .map(|h| Path::new(h).join(".codex"))
}

/// Thread ids are UUIDs; anything else is refused before it gets near a file name.
fn valid_thread_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// Child directories whose names are all digits, newest (largest) first.
fn numbered_dirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<(u32, PathBuf)> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let n = e.file_name().to_str()?.parse().ok()?;
            Some((n, e.path()))
        })
        .collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.0));
    dirs.into_iter().map(|(_, p)| p).collect()
}

/// The most recently written rollout logs (newest first), from the newest `MAX_DAYS` day
/// directories. Used to read plan readings from Codex sessions Rook did not start.
pub fn recent_rollouts(home: &Path, limit: usize) -> Vec<(PathBuf, std::time::SystemTime)> {
    let days = numbered_dirs(&home.join("sessions"))
        .into_iter()
        .flat_map(|year| numbered_dirs(&year))
        .flat_map(|month| numbered_dirs(&month))
        .take(MAX_DAYS);
    let mut found: Vec<(PathBuf, std::time::SystemTime)> = Vec::new();
    for day in days {
        let Ok(entries) = std::fs::read_dir(&day) else {
            continue;
        };
        for e in entries.flatten() {
            let name = e.file_name();
            let Some(name) = name.to_str() else { continue };
            if !(name.starts_with("rollout-") && name.ends_with(".jsonl")) {
                continue;
            }
            if let Ok(meta) = e.metadata()
                && meta.is_file()
                && let Ok(modified) = meta.modified()
            {
                found.push((e.path(), modified));
            }
        }
        // Days are newest first: once there are enough files, older days cannot be newer.
        if found.len() >= limit {
            break;
        }
    }
    found.sort_by_key(|(_, m)| std::cmp::Reverse(*m));
    found.truncate(limit);
    found
}

/// The rollout log of a Codex thread, searching the newest days first. Missing or rotated
/// logs are not an error: the caller just has fewer facts.
pub fn codex_rollout(home: &Path, thread_id: &str) -> Option<PathBuf> {
    if !valid_thread_id(thread_id) {
        return None;
    }
    let suffix = format!("-{thread_id}.jsonl");
    let days = numbered_dirs(&home.join("sessions"))
        .into_iter()
        .flat_map(|year| numbered_dirs(&year))
        .flat_map(|month| numbered_dirs(&month))
        .take(MAX_DAYS);
    for day in days {
        let Ok(entries) = std::fs::read_dir(&day) else {
            continue;
        };
        let found = entries.flatten().find(|e| {
            e.file_type().is_ok_and(|t| t.is_file())
                && e.file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with("rollout-") && n.ends_with(&suffix))
        });
        if let Some(e) = found {
            return Some(e.path());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_rollouts_are_newest_first_limited_and_only_rollout_logs() {
        let home = tempfile::tempdir().unwrap();
        let s = home.path().join("sessions");
        let t = |secs| std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        let mk = |rel: &str, secs: u64| {
            let p = s.join(rel);
            touch(&p);
            std::fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(t(secs))
                .unwrap();
            p
        };
        let old = mk("2026/11/20/rollout-a-1.jsonl", 100);
        let mid = mk("2026/11/28/rollout-b-2.jsonl", 300);
        let new = mk("2026/11/28/rollout-c-3.jsonl", 500);
        mk("2026/11/28/notes.txt", 900);
        mk("2026/11/28/rollout-d-4.json", 900);
        let got: Vec<PathBuf> = recent_rollouts(home.path(), 10)
            .into_iter()
            .map(|(p, _)| p)
            .collect();
        assert_eq!(got, [new.clone(), mid.clone(), old]);
        let two: Vec<PathBuf> = recent_rollouts(home.path(), 2)
            .into_iter()
            .map(|(p, _)| p)
            .collect();
        assert_eq!(two, [new, mid]);
        assert!(recent_rollouts(Path::new("/nonexistent/codex"), 3).is_empty());
    }

    const ID: &str = "01a2236b-67df-7e62-80f2-ca9c58a511a5";

    fn touch(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "{}\n").unwrap();
    }

    #[test]
    fn home_comes_from_codex_home_then_home() {
        let mut env = BTreeMap::new();
        assert_eq!(codex_home(&env), None);
        env.insert("HOME".to_string(), "/h".to_string());
        assert_eq!(codex_home(&env), Some(PathBuf::from("/h/.codex")));
        env.insert("CODEX_HOME".to_string(), "/c".to_string());
        assert_eq!(codex_home(&env), Some(PathBuf::from("/c")));
    }

    #[test]
    fn finds_the_threads_rollout_in_the_newest_days_first() {
        let home = tempfile::tempdir().unwrap();
        let s = home.path().join("sessions");
        let old = s.join(format!("2026/10/01/rollout-2026-10-01T00-00-00-{ID}.jsonl"));
        let new = s.join(format!("2026/11/28/rollout-2026-11-28T15-29-31-{ID}.jsonl"));
        touch(&old);
        touch(&new);
        touch(&s.join("2026/11/29/rollout-2026-11-29T00-00-00-other.jsonl"));
        touch(&s.join("notes/README.md")); // not a date directory: ignored
        assert_eq!(codex_rollout(home.path(), ID), Some(new));
        assert_eq!(codex_rollout(home.path(), "01a2236b-0000"), None);
    }

    #[test]
    fn missing_homes_and_odd_ids_find_nothing() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(codex_rollout(home.path(), ID), None, "no sessions dir");
        assert_eq!(codex_rollout(Path::new("/nonexistent/rook"), ID), None);
        touch(
            &home
                .path()
                .join("sessions/2026/11/28/rollout-x-../../etc.jsonl"),
        );
        for id in ["", "../../etc", "a/b", "*", &"a".repeat(65)] {
            assert_eq!(codex_rollout(home.path(), id), None, "{id:?}");
        }
    }

    #[test]
    fn the_search_is_bounded() {
        let home = tempfile::tempdir().unwrap();
        let s = home.path().join("sessions/2026");
        // The thread's log is older than MAX_DAYS newer day directories.
        touch(&s.join(format!("01/01/rollout-t-{ID}.jsonl")));
        for d in 0..MAX_DAYS {
            std::fs::create_dir_all(s.join(format!("{:02}/{:02}", 2 + d / 28, 1 + d % 28)))
                .unwrap();
        }
        assert_eq!(codex_rollout(home.path(), ID), None);
    }
}
