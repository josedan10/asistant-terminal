//! What leaves the computer, and how often. Board cards are minimized into [`RemoteCard`]s (no
//! paths, errors or output, short text), a session's updates are throttled to one per second,
//! and anything bigger than a frame is split.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rook_protocol::{ClientMsg, MAX_CARDS, MAX_FRAME_BYTES, RemoteCard, SessionCard};

/// A session is reported at most this often.
pub const MIN_GAP_MS: u64 = 1000;
/// Leave room in a frame for the envelope (`type`, `seq`, `removed`, …).
const FRAME_BUDGET: usize = MAX_FRAME_BYTES - 1024;

/// Minimize the board. The newest [`MAX_CARDS`] cards go, so a huge history cannot overrun the
/// relay's limit. `project` maps a working directory to a registered project id (the directory
/// itself is never sent).
pub fn minimize(
    cards: &[SessionCard],
    project: impl Fn(&str) -> Option<String>,
) -> Vec<RemoteCard> {
    let mut newest: Vec<&SessionCard> = cards.iter().collect();
    newest.sort_by_key(|c| std::cmp::Reverse(c.updated_at));
    newest
        .into_iter()
        .take(MAX_CARDS)
        .map(|c| RemoteCard::from_card(c, project(&c.cwd)))
        .collect()
}

fn encoded_len(card: &RemoteCard) -> usize {
    serde_json::to_string(card).map_or(0, |s| s.len() + 1)
}

/// Split `cards` into groups that each fit one frame.
fn chunks(cards: Vec<RemoteCard>) -> Vec<Vec<RemoteCard>> {
    let mut out: Vec<Vec<RemoteCard>> = Vec::new();
    let mut size = 0;
    for card in cards {
        let n = encoded_len(&card);
        match out.last_mut() {
            Some(last) if size + n <= FRAME_BUDGET => {
                last.push(card);
                size += n;
            }
            _ => {
                size = n;
                out.push(vec![card]);
            }
        }
    }
    out
}

/// A whole board as frames: a snapshot, then deltas for what did not fit (each its own `seq`).
pub fn snapshot_frames(seq: &mut u64, cards: Vec<RemoteCard>) -> Vec<ClientMsg> {
    let mut parts = chunks(cards).into_iter();
    *seq += 1;
    let mut frames = vec![ClientMsg::Snapshot {
        seq: *seq,
        cards: parts.next().unwrap_or_default(),
    }];
    for part in parts {
        *seq += 1;
        frames.push(ClientMsg::Delta {
            seq: *seq,
            cards: part,
            removed: Vec::new(),
        });
    }
    frames
}

/// A change as frames: cards split to fit, removals in the first frame.
pub fn delta_frames(seq: &mut u64, cards: Vec<RemoteCard>, removed: Vec<String>) -> Vec<ClientMsg> {
    let mut parts = chunks(cards).into_iter();
    let mut removed = Some(removed);
    let mut frames = Vec::new();
    loop {
        let part = parts.next();
        if part.is_none() && removed.is_none() {
            break;
        }
        let gone = removed.take().unwrap_or_default();
        if part.is_none() && gone.is_empty() {
            break;
        }
        *seq += 1;
        frames.push(ClientMsg::Delta {
            seq: *seq,
            cards: part.unwrap_or_default(),
            removed: gone,
        });
    }
    frames
}

/// Holds changes back so one session is reported at most once per [`MIN_GAP_MS`]. Time is passed
/// in (milliseconds on any steady clock), so this is plain data and easy to test.
#[derive(Default)]
pub struct Coalescer {
    last_sent: HashMap<String, u64>,
    pending: BTreeMap<String, RemoteCard>,
    removed: BTreeSet<String>,
}

impl Coalescer {
    /// Forget everything (after a reconnect a full snapshot is sent instead).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Record a change. The newest version of a card wins; a removal cancels a pending update.
    pub fn push(&mut self, cards: Vec<RemoteCard>, removed: Vec<String>) {
        for card in cards {
            self.removed.remove(&card.id);
            self.pending.insert(card.id.clone(), card);
        }
        for id in removed {
            self.pending.remove(&id);
            self.removed.insert(id);
        }
    }

    /// What may be sent at `now`: cards whose last report is at least a gap old, and all
    /// removals (cheap, and the viewer should not show a dead session).
    pub fn take_due(&mut self, now: u64) -> Option<(Vec<RemoteCard>, Vec<String>)> {
        let due: Vec<String> = self
            .pending
            .keys()
            .filter(|id| {
                self.last_sent
                    .get(*id)
                    .is_none_or(|t| now.saturating_sub(*t) >= MIN_GAP_MS)
            })
            .cloned()
            .collect();
        let cards: Vec<RemoteCard> = due
            .iter()
            .filter_map(|id| self.pending.remove(id))
            .collect();
        for c in &cards {
            self.last_sent.insert(c.id.clone(), now);
        }
        let removed: Vec<String> = std::mem::take(&mut self.removed).into_iter().collect();
        for id in &removed {
            self.last_sent.remove(id);
        }
        (!cards.is_empty() || !removed.is_empty()).then_some((cards, removed))
    }

    /// Milliseconds until something held back becomes sendable, if anything is held.
    pub fn next_due_in(&self, now: u64) -> Option<u64> {
        self.pending
            .keys()
            .map(|id| {
                self.last_sent
                    .get(id)
                    .map_or(0, |t| (t + MIN_GAP_MS).saturating_sub(now))
            })
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rook_protocol::{AgentKind, SessionState};

    fn card(id: &str, updated: u64) -> SessionCard {
        let mut c = SessionCard::new(id, None, AgentKind::Claude, 1);
        c.updated_at = updated;
        c
    }

    fn remote(id: &str, step: &str) -> RemoteCard {
        let mut c = card(id, 1);
        c.step = Some(step.into());
        RemoteCard::from_card(&c, None)
    }

    #[test]
    fn secrets_in_paths_and_errors_never_leave() {
        let mut c = card("s1", 1);
        c.cwd = "/Users/me/secret-client-project".into();
        c.last_error = Some("auth failed with key sk-live-abc".into());
        c.model = Some("claude".into());
        let out = minimize(&[c], |_| None);
        let json = serde_json::to_string(&out).unwrap();
        for leaked in [
            "secret-client-project",
            "sk-live-abc",
            "/Users/me",
            "cwd",
            "lastError",
        ] {
            assert!(!json.contains(leaked), "{leaked} leaked: {json}");
        }
    }

    #[test]
    fn the_project_id_replaces_the_directory() {
        let mut c = card("s1", 1);
        c.cwd = "/work/api".into();
        let out = minimize(&[c], |cwd| {
            (cwd == "/work/api").then(|| "proj-api".to_string())
        });
        assert_eq!(out[0].project.as_deref(), Some("proj-api"));
    }

    #[test]
    fn only_the_newest_cards_up_to_the_relay_limit_are_kept() {
        let cards: Vec<SessionCard> = (0..(MAX_CARDS as u64 + 50))
            .map(|i| card(&format!("s{i}"), i))
            .collect();
        let out = minimize(&cards, |_| None);
        assert_eq!(out.len(), MAX_CARDS);
        assert!(
            out.iter()
                .any(|c| c.id == format!("s{}", MAX_CARDS as u64 + 49))
        );
        assert!(!out.iter().any(|c| c.id == "s0"));
    }

    #[test]
    fn a_big_board_is_split_into_frames_that_each_fit() {
        let cards: Vec<RemoteCard> = (0..MAX_CARDS)
            .map(|i| {
                let mut c = card(&format!("session-{i}"), i as u64);
                c.task = Some("t".repeat(300));
                c.step = Some("s".repeat(300));
                RemoteCard::from_card(&c, Some("p".repeat(40)))
            })
            .collect();
        let mut seq = 0;
        let frames = snapshot_frames(&mut seq, cards);
        assert!(frames.len() > 1, "a big board does not fit one frame");
        assert!(matches!(frames[0], ClientMsg::Snapshot { seq: 1, .. }));
        let mut total = 0;
        for (i, f) in frames.iter().enumerate() {
            let json = serde_json::to_string(f).unwrap();
            assert!(
                json.len() <= MAX_FRAME_BYTES,
                "frame {i} is {} bytes",
                json.len()
            );
            assert!(
                ClientMsg::decode(&json).is_ok(),
                "the relay would refuse frame {i}"
            );
            total += match f {
                ClientMsg::Snapshot { cards, .. } | ClientMsg::Delta { cards, .. } => cards.len(),
                _ => 0,
            };
        }
        assert_eq!(total, MAX_CARDS);
        assert_eq!(seq as usize, frames.len(), "seq counts up by one per frame");
    }

    #[test]
    fn an_empty_board_is_still_a_snapshot() {
        let mut seq = 5;
        let frames = snapshot_frames(&mut seq, vec![]);
        assert_eq!(frames.len(), 1);
        assert!(matches!(&frames[0], ClientMsg::Snapshot { seq: 6, cards } if cards.is_empty()));
    }

    #[test]
    fn delta_frames_carry_removals_once_and_skip_empty_changes() {
        let mut seq = 0;
        assert!(delta_frames(&mut seq, vec![], vec![]).is_empty());
        let frames = delta_frames(&mut seq, vec![remote("a", "x")], vec!["gone".into()]);
        assert_eq!(frames.len(), 1);
        assert!(matches!(&frames[0], ClientMsg::Delta { removed, .. } if removed == &["gone"]));
        let only_removed = delta_frames(&mut seq, vec![], vec!["x".into()]);
        assert_eq!(only_removed.len(), 1);
    }

    #[test]
    fn a_burst_for_one_session_is_sent_at_most_once_a_second() {
        let mut c = Coalescer::default();
        let mut sent = 0;
        // 100 updates over 3 seconds, one every 30 ms.
        for i in 0..100u64 {
            let now = i * 30;
            c.push(vec![remote("s1", &format!("step {i}"))], vec![]);
            if c.take_due(now).is_some() {
                sent += 1;
            }
        }
        assert!(sent <= 4, "sent {sent} updates in 3 s");
        assert!(sent >= 3);
    }

    #[test]
    fn the_newest_version_wins_and_other_sessions_are_not_held_back() {
        let mut c = Coalescer::default();
        c.push(vec![remote("a", "1")], vec![]);
        assert!(c.take_due(0).is_some());
        c.push(vec![remote("a", "2")], vec![]);
        c.push(vec![remote("a", "3"), remote("b", "x")], vec![]);
        let (cards, _) = c.take_due(10).unwrap();
        assert_eq!(cards.len(), 1, "a is held back, b is new");
        assert_eq!(cards[0].id, "b");
        assert_eq!(c.next_due_in(10), Some(990));
        let (cards, _) = c.take_due(1000).unwrap();
        assert_eq!(cards[0].step.as_deref(), Some("3"));
        assert_eq!(c.next_due_in(1000), None);
    }

    #[test]
    fn removals_go_out_at_once_and_cancel_pending_updates() {
        let mut c = Coalescer::default();
        c.push(vec![remote("a", "1")], vec![]);
        c.take_due(0);
        c.push(vec![remote("a", "2")], vec![]);
        c.push(vec![], vec!["a".into()]);
        let (cards, removed) = c.take_due(1).unwrap();
        assert!(cards.is_empty());
        assert_eq!(removed, vec!["a"]);
        // The same id coming back later is reported straight away.
        c.push(vec![remote("a", "again")], vec![]);
        assert!(c.take_due(2).is_some());
    }

    #[test]
    fn reset_forgets_pending_work() {
        let mut c = Coalescer::default();
        c.push(vec![remote("a", "1")], vec!["b".into()]);
        c.reset();
        assert!(c.take_due(5000).is_none());
        assert_eq!(c.next_due_in(0), None);
    }

    #[test]
    fn state_is_part_of_the_minimized_card() {
        let mut c = card("s1", 1);
        c.state = SessionState::NeedsApproval;
        c.pending_approvals = 2;
        let out = minimize(&[c], |_| None);
        assert_eq!(out[0].state, SessionState::NeedsApproval);
        assert_eq!(out[0].pending_approvals, 2);
    }
}
