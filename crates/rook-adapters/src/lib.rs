//! Agent adapters: pure parsers that turn an agent CLI's structured output into normalized
//! [`EventKind`]s. They do no I/O; `rookd` owns the processes and feeds them lines.

pub mod acp;
pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod codex_log;
pub mod grok_log;
pub mod mcp;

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

/// A UUID in its usual 8-4-4-4-12 hex form. The conversation ids agents report end up on a command
/// line, so anything else, a flag included, is never passed on.
pub fn is_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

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

    /// Lines to write to the agent's stdin, for adapters that speak a protocol both ways (ACP).
    /// Called once before the first line is read and after every `feed`.
    fn outgoing(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// Permission requests the agent is waiting on. `rookd` settles each one (policy, the
    /// approvals inbox, or a timeout) by writing its `allow` or `deny` line to stdin.
    fn asks(&mut self) -> Vec<PermissionAsk> {
        Vec::new()
    }

    /// The id the agent itself gave this conversation, which a later process can resume
    /// (Claude Code: `--resume <session_id>`). `None` when the agent cannot be resumed.
    fn resume_id(&self) -> Option<String> {
        None
    }

    /// A turn of a live conversation just ended and the agent is waiting for the next prompt
    /// (reported once per turn). Only agents that keep one process for the whole conversation (ACP)
    /// ever say so.
    fn turn_done(&mut self) -> bool {
        false
    }

    /// Queue the next prompt of a live conversation; `outgoing` then returns the request to write.
    /// `false` when the agent cannot take one now.
    fn send_prompt(&mut self, _text: &str) -> bool {
        false
    }

    /// This process is a later turn of a conversation: facts the agent keeps for the whole
    /// conversation (a session log's running total) already include earlier turns.
    fn set_continuation(&mut self) {}

    /// The conversation is over: `rookd` closes stdin so the agent can exit.
    fn input_done(&self) -> bool {
        false
    }
}

/// A tool call the agent won't run until Rook answers.
#[derive(Debug, Clone, PartialEq)]
pub struct PermissionAsk {
    /// Unique within the Rook session tree (the agent's tool call id).
    pub id: String,
    /// The Rook session (root or subagent) whose tool call it is.
    pub session_id: String,
    pub parent_id: Option<String>,
    /// The tool's name, as policy rules match it.
    pub tool: String,
    /// A one-line description for the inbox (never file contents).
    pub action: String,
    pub risk: rook_protocol::Risk,
    /// The complete stdin line that allows the call once, or `None` if the agent offers no
    /// one-time allow (then only denying is possible).
    pub allow: Option<String>,
    /// The complete stdin line that refuses the call.
    pub deny: String,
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

/// A tool's name as Claude Code calls it, so every agent's actions read alike in the timeline
/// and on the board: Grok's `run_terminal_command`, Codex's `shell` and Antigravity's
/// `run_command` are all `Bash`. Another tool's `snake_case` name becomes `PascalCase`; MCP tools
/// (`mcp__server__tool`) and names that are not `snake_case` stay as they are. Display only:
/// policy rules match the agent's own name, on its permission asks.
pub fn tool_display_name(name: &str) -> String {
    let known = match name {
        "shell"
        | "bash"
        | "run_terminal_command"
        | "run_terminal_cmd"
        | "run_command"
        | "run_shell_command"
        | "command_execution" => "Bash",
        "read_file" | "view_file" | "read_many_files" => "Read",
        "write_file" | "write_to_file" | "create_file" => "Write",
        "edit"
        | "edit_file"
        | "replace"
        | "search_replace"
        | "str_replace"
        | "replace_file_content"
        | "multi_replace_file_content"
        | "apply_patch"
        | "file_change" => "Edit",
        "grep" | "grep_search" | "search_file_content" | "codebase_search" => "Grep",
        "glob" | "find_by_name" | "file_search" => "Glob",
        "list_dir" | "list_directory" | "ls" => "LS",
        "web_search" | "search_web" | "google_web_search" => "WebSearch",
        "web_fetch" | "fetch" | "read_url_content" => "WebFetch",
        "spawn_subagent" | "invoke_subagent" | "task" => "Task",
        "todo_write" | "write_todos" | "update_plan" => "TodoWrite",
        _ => "",
    };
    if !known.is_empty() {
        return known.to_string();
    }
    let snake = !name.is_empty()
        && !name.starts_with("mcp__")
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if !snake {
        return name.to_string();
    }
    name.split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
                .unwrap_or_default()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn tool_names_read_like_claudes() {
        for (agent_name, shown) in [
            ("run_terminal_command", "Bash"),
            ("shell", "Bash"),
            ("run_command", "Bash"),
            ("read_file", "Read"),
            ("grep", "Grep"),
            ("grep_search", "Grep"),
            ("edit", "Edit"),
            ("write_to_file", "Write"),
            ("find_by_name", "Glob"),
            ("web_search", "WebSearch"),
            ("read_url_content", "WebFetch"),
            ("spawn_subagent", "Task"),
            ("ask_permission", "AskPermission"),
            ("mcp__rook__search", "mcp__rook__search"),
            ("Read", "Read"),
            ("Find function add", "Find function add"),
            ("", ""),
        ] {
            assert_eq!(tool_display_name(agent_name), shown, "{agent_name}");
        }
    }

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
