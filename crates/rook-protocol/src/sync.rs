//! The sync wire protocol (v1): what a daemon, a viewer and the relay say to each other over
//! one WebSocket per client. One JSON message per text frame, at most [`MAX_FRAME_BYTES`].
//!
//! Privacy is part of the contract: a [`RemoteCard`] is a *minimized* [`SessionCard`]. It has no
//! working directory, no error text, no environment and no terminal output, and its free text
//! is truncated. Anything that is not in these types cannot leave the computer.
//!
//! Every message rejects unknown fields, so a peer cannot smuggle extra data past a validator
//! that only knows today's shape. Structs say so with `deny_unknown_fields`; the tagged enums
//! (which the TS generator cannot take that attribute on) are checked in [`ClientMsg::decode`].

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::board::{CardTokens, SessionCard};
use crate::event::{AgentKind, Risk, SessionState};

/// Protocol version carried in `hello`.
pub const SYNC_VERSION: u32 = 1;
/// Largest accepted frame, in bytes.
pub const MAX_FRAME_BYTES: usize = 64 * 1024;
/// Longest task or step text sent to the cloud, in characters.
pub const MAX_TEXT_CHARS: usize = 120;
/// Longest id (session, approval, computer) accepted from a peer.
pub const MAX_ID_LEN: usize = 128;
/// Most cards in one snapshot or delta.
pub const MAX_CARDS: usize = 500;
/// Most pending approvals sent at once.
pub const MAX_APPROVALS: usize = 100;

/// Who is connecting.
#[derive(Serialize, Deserialize, TS, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SyncRole {
    /// A computer running `rookd`: sends snapshots, receives commands.
    Daemon,
    /// A phone, web page or CLI: watches computers, sends commands.
    Viewer,
}

/// A session card with only what a remote viewer may see.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemoteCard {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub parent_id: Option<String>,
    pub root_id: String,
    pub agent: AgentKind,
    pub state: SessionState,
    /// Truncated to [`MAX_TEXT_CHARS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub task: Option<String>,
    /// Truncated to [`MAX_TEXT_CHARS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub step: Option<String>,
    #[ts(type = "number")]
    pub created_at: u64,
    #[ts(type = "number")]
    pub updated_at: u64,
    pub tokens: CardTokens,
    pub cost_usd: f64,
    pub cost_estimated_usd: f64,
    pub pending_approvals: u32,
    /// The registered project this session belongs to (an opaque id, never a path).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub project: Option<String>,
}

fn truncate(s: &str) -> String {
    s.chars().take(MAX_TEXT_CHARS).collect()
}

impl RemoteCard {
    /// Minimize a local card. `project` is the registered project id for its directory, if any.
    pub fn from_card(card: &SessionCard, project: Option<String>) -> Self {
        Self {
            id: card.id.clone(),
            parent_id: card.parent_id.clone(),
            root_id: card.root_id.clone(),
            agent: card.agent,
            state: card.state,
            task: card.task.as_deref().map(truncate),
            step: card.step.as_deref().map(truncate),
            created_at: card.created_at,
            updated_at: card.updated_at,
            tokens: card.tokens,
            cost_usd: card.cost_usd,
            cost_estimated_usd: card.cost_estimated_usd,
            pending_approvals: card.pending_approvals,
            project,
        }
    }
}

/// A permission request waiting for an answer, as a remote viewer sees it. The tool and the action
/// are shown (cut to [`MAX_TEXT_CHARS`]) because that is exactly what the person is asked to
/// decide on; nothing else about the session comes with it.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemoteApproval {
    pub id: String,
    pub session_id: String,
    pub agent: AgentKind,
    pub tool: String,
    pub action: String,
    pub risk: Risk,
    /// `false` when the agent offered no one-time allow: the request can only be denied.
    pub can_allow: bool,
    /// Unix epoch milliseconds when it is denied by itself.
    #[ts(type = "number")]
    pub expires_at: u64,
}

impl RemoteApproval {
    /// Cut the free text to the shared limit.
    pub fn clipped(mut self) -> Self {
        self.tool = truncate(&self.tool);
        self.action = truncate(&self.action);
        self
    }
}

/// What a viewer may ask a computer to do. There is deliberately no way to start a session,
/// run a command or touch files from here.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RemoteCommand {
    Approve {
        #[serde(rename = "approvalId")]
        #[ts(rename = "approvalId")]
        approval_id: String,
    },
    Deny {
        #[serde(rename = "approvalId")]
        #[ts(rename = "approvalId")]
        approval_id: String,
    },
    Stop {
        #[serde(rename = "sessionId")]
        #[ts(rename = "sessionId")]
        session_id: String,
    },
    Kill {
        #[serde(rename = "sessionId")]
        #[ts(rename = "sessionId")]
        session_id: String,
    },
    /// The kill switch: stop every running session.
    StopAll,
}

impl RemoteCommand {
    /// The command's name as the audit log records it.
    pub fn kind(&self) -> &'static str {
        match self {
            RemoteCommand::Approve { .. } => "approve",
            RemoteCommand::Deny { .. } => "deny",
            RemoteCommand::Stop { .. } => "stop",
            RemoteCommand::Kill { .. } => "kill",
            RemoteCommand::StopAll => "stop_all",
        }
    }

    /// The approval or session it names, if any.
    pub fn target(&self) -> Option<&str> {
        match self {
            RemoteCommand::Approve { approval_id } | RemoteCommand::Deny { approval_id } => {
                Some(approval_id)
            }
            RemoteCommand::Stop { session_id } | RemoteCommand::Kill { session_id } => {
                Some(session_id)
            }
            RemoteCommand::StopAll => None,
        }
    }
}

/// A computer a viewer can watch.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComputerInfo {
    pub computer_id: String,
    pub name: String,
    pub online: bool,
    /// Unix epoch milliseconds the relay last heard from it.
    #[ts(type = "number")]
    pub last_seen: u64,
}

/// Client -> relay.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    /// Must be the first frame.
    Hello {
        v: u32,
        role: SyncRole,
        token: String,
    },
    Ping,
    /// Instead of `hello`, on a connection that only wants to pair: trade a one-time pairing code
    /// (shown on a signed-in device) for this computer's device token. Answered once, then closed.
    Pair {
        code: String,
    },
    /// Daemon: the whole board.
    Snapshot {
        #[ts(type = "number")]
        seq: u64,
        cards: Vec<RemoteCard>,
    },
    /// Daemon: what changed since the last message.
    Delta {
        #[ts(type = "number")]
        seq: u64,
        cards: Vec<RemoteCard>,
        removed: Vec<String>,
    },
    /// Daemon: every approval waiting right now (replaces the previous list).
    Approvals {
        items: Vec<RemoteApproval>,
    },
    /// Daemon: the outcome of a command it was sent.
    CommandResult {
        id: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        reason: Option<String>,
    },
    /// Viewer: start receiving a computer's board.
    Watch {
        #[serde(rename = "computerId")]
        #[ts(rename = "computerId")]
        computer_id: String,
    },
    /// Viewer: send a command to a computer.
    Command {
        id: String,
        #[serde(rename = "computerId")]
        #[ts(rename = "computerId")]
        computer_id: String,
        command: RemoteCommand,
    },
}

/// Relay -> client.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Ready {
        #[serde(rename = "userId")]
        #[ts(rename = "userId")]
        user_id: String,
        #[serde(default, rename = "deviceId", skip_serializing_if = "Option::is_none")]
        #[ts(optional, rename = "deviceId")]
        device_id: Option<String>,
    },
    Pong,
    /// The answer to `pair`: the new device and its token. The token is shown here once and never
    /// again; the relay keeps only its hash.
    Paired {
        #[serde(rename = "deviceId")]
        #[ts(rename = "deviceId")]
        device_id: String,
        token: String,
    },
    Error {
        code: String,
        message: String,
    },
    /// Viewer: the user's computers, and again whenever one goes on or offline.
    Computers {
        computers: Vec<ComputerInfo>,
    },
    /// Viewer: a watched computer's board (the cached latest one first, then live).
    Snapshot {
        #[serde(rename = "computerId")]
        #[ts(rename = "computerId")]
        computer_id: String,
        #[ts(type = "number")]
        seq: u64,
        cards: Vec<RemoteCard>,
    },
    Delta {
        #[serde(rename = "computerId")]
        #[ts(rename = "computerId")]
        computer_id: String,
        #[ts(type = "number")]
        seq: u64,
        cards: Vec<RemoteCard>,
        removed: Vec<String>,
    },
    /// Viewer: a watched computer's waiting approvals (the cached list first, then on change).
    Approvals {
        #[serde(rename = "computerId")]
        #[ts(rename = "computerId")]
        computer_id: String,
        items: Vec<RemoteApproval>,
    },
    /// Daemon: a command from a viewer of the same user. `by` is that user's id, stamped by the
    /// relay (a viewer cannot choose it); the daemon records it in its audit log.
    Command {
        id: String,
        by: String,
        command: RemoteCommand,
    },
    /// Viewer: what a computer did with a command.
    CommandResult {
        id: String,
        #[serde(rename = "computerId")]
        #[ts(rename = "computerId")]
        computer_id: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        reason: Option<String>,
    },
}

#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum FrameError {
    #[error("frame is larger than {MAX_FRAME_BYTES} bytes")]
    TooLarge,
    #[error("malformed message: {0}")]
    Malformed(String),
    #[error("{0}")]
    Invalid(&'static str),
}

/// Every object key in `input` is also in `typed` (the same message after a typed round trip).
/// Values are not compared, so number formatting cannot cause a false rejection.
fn only_known_keys(input: &serde_json::Value, typed: &serde_json::Value) -> bool {
    use serde_json::Value::{Array, Object};
    match (input, typed) {
        (Object(a), Object(b)) => a
            .iter()
            .all(|(k, v)| b.get(k).is_some_and(|t| only_known_keys(v, t))),
        (Array(a), Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| only_known_keys(x, y))
        }
        _ => true,
    }
}

/// A pairing code as `create_pairing` makes it: `rkp_` and 64 lowercase hex digits.
pub fn valid_pairing_code(code: &str) -> bool {
    code.strip_prefix("rkp_").is_some_and(|hex| {
        hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// Ids (sessions, approvals, commands, computers) are short and made of safe characters only.
pub fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_ID_LEN
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'))
}

impl RemoteCommand {
    /// Ids are the only free-form part of a command, so they are the only thing to check.
    pub fn validate(&self) -> Result<(), FrameError> {
        let id = match self {
            RemoteCommand::Approve { approval_id } | RemoteCommand::Deny { approval_id } => {
                approval_id
            }
            RemoteCommand::Stop { session_id } | RemoteCommand::Kill { session_id } => session_id,
            RemoteCommand::StopAll => return Ok(()),
        };
        if valid_id(id) {
            Ok(())
        } else {
            Err(FrameError::Invalid("invalid id"))
        }
    }
}

impl ClientMsg {
    /// Decode one frame from a peer: size first, then shape, then the checks serde can't do.
    pub fn decode(frame: &str) -> Result<Self, FrameError> {
        if frame.len() > MAX_FRAME_BYTES {
            return Err(FrameError::TooLarge);
        }
        let raw: serde_json::Value =
            serde_json::from_str(frame).map_err(|e| FrameError::Malformed(e.to_string()))?;
        let msg: ClientMsg = serde_json::from_value(raw.clone())
            .map_err(|e| FrameError::Malformed(e.to_string()))?;
        // Anything the typed message dropped on the way in was a field we don't know.
        let typed = serde_json::to_value(&msg).unwrap_or_default();
        if !only_known_keys(&raw, &typed) {
            return Err(FrameError::Malformed("unknown field".into()));
        }
        msg.validate()?;
        Ok(msg)
    }

    fn validate(&self) -> Result<(), FrameError> {
        match self {
            ClientMsg::Hello { token, .. } if token.is_empty() || token.len() > 4096 => {
                Err(FrameError::Invalid("invalid token"))
            }
            ClientMsg::Pair { code } if !valid_pairing_code(code) => {
                Err(FrameError::Invalid("invalid pairing code"))
            }
            ClientMsg::Snapshot { cards, .. } | ClientMsg::Delta { cards, .. }
                if cards.len() > MAX_CARDS =>
            {
                Err(FrameError::Invalid("too many cards"))
            }
            ClientMsg::Approvals { items } if items.len() > MAX_APPROVALS => {
                Err(FrameError::Invalid("too many approvals"))
            }
            ClientMsg::Approvals { items } if items.iter().any(|a| !valid_id(&a.id)) => {
                Err(FrameError::Invalid("invalid id"))
            }
            ClientMsg::Delta { removed, .. } if removed.len() > MAX_CARDS => {
                Err(FrameError::Invalid("too many removed ids"))
            }
            ClientMsg::CommandResult { id, .. } if !valid_id(id) => {
                Err(FrameError::Invalid("invalid id"))
            }
            ClientMsg::Watch { computer_id } if !valid_id(computer_id) => {
                Err(FrameError::Invalid("invalid computer id"))
            }
            ClientMsg::Command {
                id,
                computer_id,
                command,
            } => {
                if !valid_id(id) || !valid_id(computer_id) {
                    return Err(FrameError::Invalid("invalid id"));
                }
                command.validate()
            }
            _ => Ok(()),
        }
    }
}

impl ServerMsg {
    pub fn encode(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card() -> SessionCard {
        let mut c = SessionCard::new("s1", None, AgentKind::Claude, 5);
        c.cwd = "/Users/someone/secret-project".into();
        c.last_error = Some("token sk-live-123 rejected".into());
        c.task = Some("t".repeat(500));
        c.step = Some("ls".into());
        c
    }

    #[test]
    fn a_remote_card_has_no_path_error_or_long_text() {
        let r = RemoteCard::from_card(&card(), Some("proj-1".into()));
        let json = serde_json::to_string(&r).unwrap();
        assert!(!json.contains("secret-project"), "{json}");
        assert!(!json.contains("sk-live"), "{json}");
        assert!(!json.contains("cwd") && !json.contains("lastError"));
        assert_eq!(
            r.task.as_deref().map(|t| t.chars().count()),
            Some(MAX_TEXT_CHARS)
        );
        assert_eq!(r.project.as_deref(), Some("proj-1"));
    }

    #[test]
    fn messages_round_trip() {
        let msgs = [
            ClientMsg::Hello {
                v: SYNC_VERSION,
                role: SyncRole::Viewer,
                token: "t".into(),
            },
            ClientMsg::Ping,
            ClientMsg::Snapshot {
                seq: 1,
                cards: vec![RemoteCard::from_card(&card(), None)],
            },
            ClientMsg::Delta {
                seq: 2,
                cards: vec![],
                removed: vec!["s9".into()],
            },
            ClientMsg::CommandResult {
                id: "c1".into(),
                ok: false,
                reason: Some("nope".into()),
            },
            ClientMsg::Watch {
                computer_id: "mac-1".into(),
            },
            ClientMsg::Command {
                id: "c2".into(),
                computer_id: "mac-1".into(),
                command: RemoteCommand::Approve {
                    approval_id: "a1".into(),
                },
            },
        ];
        for m in msgs {
            let json = serde_json::to_string(&m).unwrap();
            assert_eq!(ClientMsg::decode(&json).unwrap(), m, "{json}");
        }
        let s = ServerMsg::Ready {
            user_id: "u".into(),
            device_id: Some("d".into()),
        };
        assert_eq!(serde_json::from_str::<ServerMsg>(&s.encode()).unwrap(), s);
    }

    #[test]
    fn unknown_fields_and_types_are_rejected() {
        for bad in [
            r#"{"type":"ping","extra":1}"#,
            r#"{"type":"hello","v":1,"role":"viewer","token":"t","admin":true}"#,
            r#"{"type":"run_shell","cmd":"ls"}"#,
            r#"{"type":"command","id":"c","computerId":"m","command":{"kind":"start_session"}}"#,
            r#"{"type":"command","id":"c","computerId":"m","command":{"kind":"stop","sessionId":"s","force":true}}"#,
            "not json",
            "",
        ] {
            assert!(
                matches!(ClientMsg::decode(bad), Err(FrameError::Malformed(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn oversize_frames_and_bad_values_are_refused() {
        let big = format!(
            r#"{{"type":"ping","pad":"{}"}}"#,
            "x".repeat(MAX_FRAME_BYTES)
        );
        assert_eq!(ClientMsg::decode(&big), Err(FrameError::TooLarge));
        for bad in [
            r#"{"type":"hello","v":1,"role":"viewer","token":""}"#,
            r#"{"type":"watch","computerId":"../etc"}"#,
            r#"{"type":"watch","computerId":""}"#,
            r#"{"type":"command","id":"c","computerId":"m","command":{"kind":"stop","sessionId":"a b"}}"#,
            r#"{"type":"command","id":"c;rm","computerId":"m","command":{"kind":"stop_all"}}"#,
            r#"{"type":"command_result","id":"","ok":true}"#,
        ] {
            assert!(
                matches!(ClientMsg::decode(bad), Err(FrameError::Invalid(_))),
                "{bad}"
            );
        }
        let many = serde_json::to_string(&ClientMsg::Snapshot {
            seq: 1,
            cards: (0..=MAX_CARDS)
                .map(|i| {
                    let mut c = SessionCard::new(format!("s{i}"), None, AgentKind::Codex, 1);
                    c.task = None;
                    RemoteCard::from_card(&c, None)
                })
                .collect(),
        })
        .unwrap();
        // Too many cards is refused whether or not the frame also happens to be too large.
        assert!(ClientMsg::decode(&many).is_err());
    }

    #[test]
    fn a_javascript_peer_sending_whole_numbers_for_floats_is_not_rejected() {
        let frame = r#"{"type":"snapshot","seq":1,"cards":[{"id":"s1","rootId":"s1","agent":"claude","state":"running","createdAt":1,"updatedAt":2,"tokens":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"reasoning":0},"costUsd":0,"costEstimatedUsd":0,"pendingApprovals":0}]}"#;
        assert!(ClientMsg::decode(frame).is_ok());
        let extra = frame.replace(
            r#""pendingApprovals":0"#,
            r#""pendingApprovals":0,"cwd":"/home/x""#,
        );
        assert!(matches!(
            ClientMsg::decode(&extra),
            Err(FrameError::Malformed(_))
        ));
    }

    fn approval(id: &str) -> RemoteApproval {
        RemoteApproval {
            id: id.into(),
            session_id: "s1".into(),
            agent: AgentKind::Claude,
            tool: "Bash".into(),
            action: "x".repeat(500),
            risk: Risk::High,
            can_allow: true,
            expires_at: 9,
        }
    }

    #[test]
    fn approvals_round_trip_are_clipped_and_bounded() {
        let a = approval("s1.a0").clipped();
        assert_eq!(a.action.chars().count(), MAX_TEXT_CHARS);
        let json = serde_json::to_string(&ClientMsg::Approvals {
            items: vec![a.clone()],
        })
        .unwrap();
        assert_eq!(
            ClientMsg::decode(&json).unwrap(),
            ClientMsg::Approvals { items: vec![a] }
        );
        let too_many = ClientMsg::Approvals {
            items: (0..=MAX_APPROVALS)
                .map(|i| approval(&format!("a{i}")))
                .collect(),
        };
        let json = serde_json::to_string(&too_many).unwrap();
        assert!(ClientMsg::decode(&json).is_err());
        let bad_id = ClientMsg::Approvals {
            items: vec![approval("has space")],
        };
        let json = serde_json::to_string(&bad_id).unwrap();
        assert!(matches!(
            ClientMsg::decode(&json),
            Err(FrameError::Invalid(_))
        ));
        let extra = r#"{"type":"approvals","items":[{"id":"a","sessionId":"s","agent":"claude","tool":"t","action":"a","risk":"low","canAllow":true,"expiresAt":1,"cwd":"/x"}]}"#;
        assert!(matches!(
            ClientMsg::decode(extra),
            Err(FrameError::Malformed(_))
        ));
    }

    #[test]
    fn a_pairing_code_has_one_exact_shape() {
        let good = format!("rkp_{}", "ab01".repeat(16));
        assert!(valid_pairing_code(&good));
        for bad in [
            "",
            "rkp_",
            "rkp_abc",
            &format!("rkp_{}", "AB01".repeat(16)),
            &format!("rkd_{}", "ab01".repeat(16)),
            &format!("rkp_{}g", "ab01".repeat(16)),
            &format!("rkp_{}", "ab01".repeat(17)),
        ] {
            assert!(!valid_pairing_code(bad), "{bad}");
        }
        let frame = serde_json::to_string(&ClientMsg::Pair { code: good.clone() }).unwrap();
        assert_eq!(
            ClientMsg::decode(&frame).unwrap(),
            ClientMsg::Pair { code: good }
        );
        assert!(matches!(
            ClientMsg::decode(r#"{"type":"pair","code":"nope"}"#),
            Err(FrameError::Invalid(_))
        ));
        let paired = ServerMsg::Paired {
            device_id: "d".into(),
            token: "rkd_x".into(),
        };
        assert_eq!(
            serde_json::from_str::<ServerMsg>(&paired.encode()).unwrap(),
            paired
        );
    }

    #[test]
    fn stop_all_needs_no_id() {
        let m = ClientMsg::decode(
            r#"{"type":"command","id":"c1","computerId":"m","command":{"kind":"stop_all"}}"#,
        )
        .unwrap();
        assert!(matches!(
            m,
            ClientMsg::Command {
                command: RemoteCommand::StopAll,
                ..
            }
        ));
    }
}
