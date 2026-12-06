//! Asking an agent for its current plan usage on demand (`usage.refresh`), for the Plans panel's
//! Refresh button.
//!
//! Claude reports its plan windows in the stream of every run, so the only way to learn them
//! without the user doing anything is to make a run. The refresh makes the smallest one it can:
//! the cheapest Claude model, a one-word reply, in an empty scratch directory with Rook's
//! isolated profile (no tools, no project context). It spends a few tokens of the user's plan,
//! which is why it is only ever done when the user asks, and at most once a minute.
//! Codex is free: its log is checked at once instead.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::prices::PriceTable;
use crate::sessions::{Adapter, StartRequest};

/// The prompt: short, and asks for nothing that needs a tool.
pub const PROMPT: &str = "Reply with exactly the single word: ok";
/// Refreshes closer together than this are refused.
pub const MIN_GAP: Duration = Duration::from_secs(60);

/// The cheapest Claude model in the price table (lowest output price).
pub fn cheapest_claude(prices: &PriceTable) -> Option<String> {
    prices
        .models
        .iter()
        .filter(|(id, _)| id.starts_with("claude-"))
        .min_by(|a, b| a.1.output.total_cmp(&b.1.output).then_with(|| a.0.cmp(b.0)))
        .map(|(id, _)| id.clone())
}

/// The session that reads Claude's plan windows. `dir` is its (empty) working directory.
pub fn claude_request(dir: &Path, model: &str) -> StartRequest {
    StartRequest {
        agent: Adapter::Claude.agent(),
        argv: Adapter::Claude.argv(PROMPT, Some(model), None),
        cwd: dir.to_path_buf(),
        worktree: None,
        env: BTreeMap::new(),
        task: Some("Refresh plan usage".into()),
        rows: 24,
        cols: 80,
        isolate: true,
        adapter: Some(Adapter::Claude),
        prompt: Some(PROMPT.into()),
        assisted: false,
    }
}

/// Allows one refresh per [`MIN_GAP`].
#[derive(Default)]
pub struct Throttle(Mutex<Option<Instant>>);

impl Throttle {
    /// `Ok` and the clock restarts, or the seconds left to wait.
    pub fn take(&self, now: Instant) -> Result<(), u64> {
        let mut last = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = *last {
            let since = now.saturating_duration_since(t);
            if since < MIN_GAP {
                return Err((MIN_GAP - since).as_secs() + 1);
            }
        }
        *last = Some(now);
        Ok(())
    }

    /// Give the turn back (the start failed, so nothing was spent).
    pub fn undo(&self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cheapest_claude_model_is_chosen() {
        assert_eq!(
            cheapest_claude(&PriceTable::builtin()).as_deref(),
            Some("claude-haiku-5-5")
        );
        let mut t = PriceTable::builtin();
        t.models.retain(|k, _| !k.starts_with("claude-"));
        assert_eq!(cheapest_claude(&t), None);
    }

    #[test]
    fn the_request_is_the_smallest_isolated_claude_run() {
        let r = claude_request(Path::new("/home/rook/refresh"), "claude-haiku-5-5");
        assert_eq!(r.adapter, Some(Adapter::Claude));
        assert!(r.isolate && r.worktree.is_none() && r.env.is_empty());
        assert_eq!(r.cwd, Path::new("/home/rook/refresh"));
        assert_eq!(r.task.as_deref(), Some("Refresh plan usage"));
        let joined = r.argv.join(" ");
        assert!(joined.contains("--model claude-haiku-5-5"), "{joined}");
        assert!(r.argv.iter().any(|a| a == PROMPT), "{joined}");
        assert!(
            !joined.contains("--allowedTools"),
            "no tools are granted: {joined}"
        );
    }

    #[test]
    fn only_one_refresh_a_minute_and_a_failed_start_gives_the_turn_back() {
        let t = Throttle::default();
        let start = Instant::now();
        assert_eq!(t.take(start), Ok(()));
        let wait = t.take(start + Duration::from_secs(10)).unwrap_err();
        assert!((49..=51).contains(&wait), "{wait}");
        assert_eq!(t.take(start + Duration::from_secs(61)), Ok(()));
        t.undo();
        assert_eq!(t.take(start + Duration::from_secs(62)), Ok(()));
    }
}
