//! Plain-text views of the board. Everything that came from a computer (task, step, tool, action)
//! is agent-written text, so it is stripped of control characters before it reaches a terminal:
//! an escape sequence in a task name must not be able to rewrite the screen or the title.

use std::fmt::Write as _;

use rook_protocol::{ComputerInfo, RemoteApproval, RemoteCard};

/// Replace control characters (escape sequences, carriage returns, bells...) with a space and
/// collapse runs, so one value is always one line of visible text.
pub fn clean(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut gap = false;
    for ch in s.chars() {
        if ch.is_control()
            || matches!(
                ch,
                '\u{2028}' | '\u{2029}' | '\u{202e}' | '\u{200e}' | '\u{200f}'
            )
        {
            gap = true;
            continue;
        }
        if gap && !out.is_empty() {
            out.push(' ');
        }
        gap = false;
        out.push(ch);
    }
    out
}

fn name<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

pub fn computers(list: &[ComputerInfo]) -> String {
    if list.is_empty() {
        return "no computers yet: pair one from its Rook desktop app\n".into();
    }
    let mut out = String::new();
    for c in list {
        let _ = writeln!(
            out,
            "{:<26} {:<8} {}",
            clean(&c.computer_id),
            if c.online { "online" } else { "offline" },
            clean(&c.name)
        );
    }
    out
}

pub fn card_line(c: &RemoteCard) -> String {
    format!(
        "{:<16} {:<8} {:<14} ${:<8.2} {}{}",
        // Never cut: the id printed here is the one `stop` and `kill` need.
        clean(&c.id),
        name(&c.agent),
        name(&c.state),
        c.cost_usd + c.cost_estimated_usd,
        clean(c.task.as_deref().unwrap_or("")),
        c.step
            .as_deref()
            .map(|s| format!(" > {}", clean(s)))
            .unwrap_or_default(),
    )
}

pub fn board(cards: &[RemoteCard]) -> String {
    if cards.is_empty() {
        return "no sessions\n".into();
    }
    let mut sorted: Vec<&RemoteCard> = cards.iter().collect();
    sorted.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
    sorted.iter().fold(String::new(), |mut s, c| {
        s.push_str(&card_line(c));
        s.push('\n');
        s
    })
}

pub fn approval_line(a: &RemoteApproval) -> String {
    format!(
        "approval {} session {} {} {}: {}{}",
        clean(&a.id),
        clean(&a.session_id),
        name(&a.agent),
        clean(&a.tool),
        clean(&a.action),
        if a.can_allow {
            ""
        } else {
            " (can only be denied)"
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rook_protocol::{AgentKind, CardTokens, Risk, SessionState};

    fn card(task: &str) -> RemoteCard {
        RemoteCard {
            id: "s1".into(),
            parent_id: None,
            root_id: "s1".into(),
            agent: AgentKind::Claude,
            state: SessionState::NeedsApproval,
            task: Some(task.into()),
            step: Some("edit".into()),
            created_at: 1,
            updated_at: 2,
            tokens: CardTokens::default(),
            cost_usd: 1.0,
            cost_estimated_usd: 0.5,
            pending_approvals: 1,
            project: None,
        }
    }

    #[test]
    fn escape_sequences_cannot_reach_the_terminal() {
        let evil = "fix\x1b]0;pwned\x07 the\r\nbug\x1b[2J\u{202e}";
        let line = card_line(&card(evil));
        assert!(!line.chars().any(|c| c.is_control()), "{line:?}");
        assert!(!line.contains('\u{202e}'));
        assert!(line.contains("fix"));
        assert!(line.contains("bug"));
    }

    #[test]
    fn a_card_reads_as_one_line_with_agent_state_and_cost() {
        let line = card_line(&card("add tests"));
        assert!(line.contains("claude"));
        assert!(line.contains("needs_approval"));
        assert!(line.contains("$1.50"));
        assert!(line.ends_with("add tests > edit"));
        assert_eq!(line.lines().count(), 1);
    }

    #[test]
    fn a_long_session_id_is_printed_whole_so_it_can_be_pasted_into_stop() {
        let mut c = card("t");
        c.id = "s19a2b3c4d5e00a1".into();
        assert!(
            card_line(&c).starts_with("s19a2b3c4d5e00a1 "),
            "{}",
            card_line(&c)
        );
        c.id = "s".repeat(64);
        assert!(card_line(&c).contains(&c.id));
    }

    #[test]
    fn approvals_say_when_they_can_only_be_denied() {
        let a = RemoteApproval {
            id: "ap1".into(),
            session_id: "s1".into(),
            agent: AgentKind::Claude,
            tool: "Bash\x1b[31m".into(),
            action: "rm -rf build".into(),
            risk: Risk::High,
            can_allow: false,
            expires_at: 0,
        };
        let l = approval_line(&a);
        assert!(l.contains("can only be denied"));
        assert!(!l.contains('\u{1b}'));
    }

    #[test]
    fn an_empty_board_and_list_say_so() {
        assert_eq!(board(&[]), "no sessions\n");
        assert!(computers(&[]).contains("no computers"));
    }
}
