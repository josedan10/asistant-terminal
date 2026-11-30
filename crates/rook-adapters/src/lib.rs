//! Agent adapters: pure parsers that turn an agent CLI's structured output into normalized
//! [`EventKind`]s. They do no I/O; `rookd` owns the processes and feeds them lines.

pub mod claude;
pub mod codex;
pub mod codex_log;

pub use rook_protocol::AgentKind;
use rook_protocol::EventKind;

/// Agents Rook plans to support, in adapter-matrix order.
pub const SUPPORTED_AGENTS: [AgentKind; 8] = [
    AgentKind::Claude,
    AgentKind::Codex,
    AgentKind::Cursor,
    AgentKind::Gemini,
    AgentKind::Junie,
    AgentKind::Grok,
    AgentKind::Local,
    AgentKind::Antigravity,
];

/// One normalized event, addressed to the Rook session it belongs to (the root session or a
/// subagent's child session). `rookd` stamps the agent kind and the time.
#[derive(Debug, Clone, PartialEq)]
pub struct Out {
    pub session_id: String,
    pub parent_id: Option<String>,
    pub kind: EventKind,
}

/// What a parser knows about the session it parses.
#[derive(Debug, Clone)]
pub struct Context {
    /// The Rook session id; subagents become `<session_id>:<child>`.
    pub session_id: String,
    pub cwd: String,
    pub task: Option<String>,
    /// Clock in Unix epoch ms (injected so parsers stay deterministic in tests).
    pub now_ms: fn() -> u64,
}

/// A line-oriented stream parser for one agent session.
pub trait StreamParser: Send {
    /// Parse one line of the agent's stdout.
    fn feed(&mut self, line: &str) -> Vec<Out>;
    /// The stream ended (process exited): flush totals.
    fn finish(&mut self) -> Vec<Out>;

    /// Some agents keep facts the stream lacks (plan windows, a cancelled turn's usage) in a
    /// session log. After EOF and before [`finish`](Self::finish), `rookd` asks for the log's
    /// key (Codex: the thread id), locates the file and feeds it here line by line.
    fn log_key(&self) -> Option<String> {
        None
    }

    /// One line of the session log named by [`log_key`](Self::log_key).
    fn feed_log(&mut self, _line: &str) {}
}

/// Longest tool summary kept (paths, commands, patterns; never file contents).
pub const SUMMARY_MAX: usize = 200;
/// Longest message text kept per event.
pub const TEXT_MAX: usize = 16 * 1024;

/// Truncate to at most `max` bytes on a char boundary, marking the cut with `…`.
pub fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn supported_agents_are_unique() {
        let set: HashSet<_> = SUPPORTED_AGENTS.iter().collect();
        assert_eq!(set.len(), SUPPORTED_AGENTS.len());
    }

    #[test]
    fn truncate_respects_char_boundaries() {
        assert_eq!(truncate("short", 10), "short");
        assert_eq!(truncate("abcdef", 3), "abc…");
        assert_eq!(truncate("añb", 2), "a…", "ñ is two bytes; never split it");
    }
}
