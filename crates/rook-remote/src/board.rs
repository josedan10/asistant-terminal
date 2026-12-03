//! The viewer's copy of one computer's board, kept current from the relay's snapshot and deltas.

use std::collections::BTreeMap;

use rook_protocol::{RemoteApproval, RemoteCard, ServerMsg};

#[derive(Default, Debug)]
pub struct Board {
    cards: BTreeMap<String, RemoteCard>,
    approvals: Vec<RemoteApproval>,
    seq: Option<u64>,
}

impl Board {
    /// Fold in a message about `computer_id`; other computers' messages are ignored.
    /// Returns whether anything visible changed.
    pub fn apply(&mut self, computer_id: &str, msg: &ServerMsg) -> bool {
        match msg {
            ServerMsg::Snapshot {
                computer_id: c,
                seq,
                cards,
            } if c == computer_id => {
                self.cards = cards.iter().map(|c| (c.id.clone(), c.clone())).collect();
                self.seq = Some(*seq);
                true
            }
            ServerMsg::Delta {
                computer_id: c,
                seq,
                cards,
                removed,
            } if c == computer_id => {
                // A delta before any snapshot, or one that is not newer, says nothing reliable.
                match self.seq {
                    Some(last) if *seq > last => {}
                    _ => return false,
                }
                self.seq = Some(*seq);
                for id in removed {
                    self.cards.remove(id);
                }
                for card in cards {
                    self.cards.insert(card.id.clone(), card.clone());
                }
                true
            }
            ServerMsg::Approvals {
                computer_id: c,
                items,
            } if c == computer_id => {
                self.approvals = items.clone();
                true
            }
            _ => false,
        }
    }

    pub fn cards(&self) -> Vec<RemoteCard> {
        self.cards.values().cloned().collect()
    }

    pub fn approvals(&self) -> &[RemoteApproval] {
        &self.approvals
    }

    pub fn has_snapshot(&self) -> bool {
        self.seq.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rook_protocol::{AgentKind, CardTokens, SessionState};

    fn card(id: &str, state: SessionState) -> RemoteCard {
        RemoteCard {
            id: id.into(),
            parent_id: None,
            root_id: id.into(),
            agent: AgentKind::Codex,
            state,
            task: None,
            step: None,
            created_at: 1,
            updated_at: 1,
            tokens: CardTokens::default(),
            cost_usd: 0.0,
            cost_estimated_usd: 0.0,
            pending_approvals: 0,
            project: None,
        }
    }

    fn snap(c: &str, seq: u64, cards: Vec<RemoteCard>) -> ServerMsg {
        ServerMsg::Snapshot {
            computer_id: c.into(),
            seq,
            cards,
        }
    }

    fn delta(c: &str, seq: u64, cards: Vec<RemoteCard>, removed: Vec<&str>) -> ServerMsg {
        ServerMsg::Delta {
            computer_id: c.into(),
            seq,
            cards,
            removed: removed.into_iter().map(String::from).collect(),
        }
    }

    #[test]
    fn a_snapshot_then_deltas_build_the_board() {
        let mut b = Board::default();
        assert!(b.apply("m", &snap("m", 1, vec![card("a", SessionState::Running)])));
        assert!(b.apply(
            "m",
            &delta(
                "m",
                2,
                vec![
                    card("b", SessionState::Queued),
                    card("a", SessionState::Done)
                ],
                vec![]
            )
        ));
        let cards = b.cards();
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].state, SessionState::Done);
        assert!(b.apply("m", &delta("m", 3, vec![], vec!["a"])));
        assert_eq!(b.cards().len(), 1);
    }

    #[test]
    fn stale_early_and_foreign_messages_change_nothing() {
        let mut b = Board::default();
        // Before any snapshot a delta is not trusted.
        assert!(!b.apply(
            "m",
            &delta("m", 5, vec![card("x", SessionState::Running)], vec![])
        ));
        assert!(!b.has_snapshot());
        b.apply("m", &snap("m", 10, vec![card("a", SessionState::Running)]));
        // Not newer than the snapshot.
        assert!(!b.apply(
            "m",
            &delta("m", 10, vec![card("z", SessionState::Running)], vec![])
        ));
        // Another computer's data.
        assert!(!b.apply("m", &snap("other", 99, vec![])));
        assert_eq!(b.cards().len(), 1);
    }

    #[test]
    fn approvals_replace_the_previous_list() {
        let mut b = Board::default();
        let a = ServerMsg::Approvals {
            computer_id: "m".into(),
            items: vec![],
        };
        assert!(b.apply("m", &a));
        assert!(b.approvals().is_empty());
    }
}
