//! An opt-in copy of what a structured agent printed, line by line, for diagnosing an adapter.
//!
//! Off by default: the lines hold the agent's whole transcript (code, paths, tool output), which
//! the event store keeps only in part. `ROOK_RAW_LOG=1` turns it on; each session then gets
//! `<home>/raw-logs/<session id>.jsonl`, private to the user and cut at [`MAX_BYTES`].

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;

/// Most bytes kept per session; later lines are dropped.
pub const MAX_BYTES: u64 = 8 * 1024 * 1024;

pub struct RawLog {
    file: File,
    written: u64,
}

/// A session id is safe as a file name: letters, digits and `-_:.`, never a path.
fn safe_name(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_:.".contains(c))
}

impl RawLog {
    /// The log of one session, appended to when it continues. `None` when the id is not a safe
    /// file name or the file cannot be opened (the session runs on without it).
    pub fn open(dir: &Path, session_id: &str) -> Option<Self> {
        if !safe_name(session_id) {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .ok()?;
        }
        #[cfg(not(unix))]
        std::fs::create_dir_all(dir).ok()?;
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(dir.join(format!("{session_id}.jsonl"))).ok()?;
        let written = file.metadata().map(|m| m.len()).unwrap_or(0);
        Some(Self { file, written })
    }

    /// Append one line. Past the cap nothing more is written.
    pub fn line(&mut self, line: &str) {
        let n = line.len() as u64 + 1;
        if self.written + n > MAX_BYTES {
            return;
        }
        if writeln!(self.file, "{line}").is_ok() {
            self.written += n;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_appended_and_a_session_that_continues_adds_to_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = RawLog::open(dir.path(), "s1:2-0").unwrap();
        log.line("{\"a\":1}");
        drop(log);
        RawLog::open(dir.path(), "s1:2-0")
            .unwrap()
            .line("{\"b\":2}");
        let text = std::fs::read_to_string(dir.path().join("s1:2-0.jsonl")).unwrap();
        assert_eq!(text, "{\"a\":1}\n{\"b\":2}\n");
    }

    #[cfg(unix)]
    #[test]
    fn the_log_is_private_to_the_user() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("raw-logs");
        RawLog::open(&sub, "s1").unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&sub), 0o700);
        assert_eq!(mode(&sub.join("s1.jsonl")), 0o600);
    }

    #[test]
    fn an_unsafe_session_id_gets_no_file() {
        let dir = tempfile::tempdir().unwrap();
        for id in ["", "../x", "a/b", ".hidden", "a\\b"] {
            assert!(RawLog::open(dir.path(), id).is_none(), "{id}");
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn nothing_is_written_past_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = RawLog::open(dir.path(), "s1").unwrap();
        log.written = MAX_BYTES - 3;
        log.line("abcdef");
        log.line("ab");
        let text = std::fs::read_to_string(dir.path().join("s1.jsonl")).unwrap();
        assert_eq!(text, "ab\n");
    }
}
