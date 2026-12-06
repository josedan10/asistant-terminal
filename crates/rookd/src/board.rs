//! The Mission Control board (R1): session cards folded from events. Pure, so the order of
//! events, usage refreshes and resource samples can be tested without a daemon.
//!
//! Usage totals and costs are not summed from events here: the store's rollups are the one
//! source of truth (they include the estimated cost), and `set_usage` copies them in.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rook_protocol::{AgentEvent, BoardDelta, CardTokens, EventKind, SessionCard, SessionState};

/// Longest error message kept on a card.
pub const ERROR_MAX: usize = 200;
/// Longest step text kept on a card.
pub const STEP_MAX: usize = 200;

fn cut(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

fn terminal(state: SessionState) -> bool {
    matches!(
        state,
        SessionState::Done | SessionState::Failed | SessionState::Stopped
    )
}

/// Usage totals for one session, from the store's rollups.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct UsageTotals {
    pub tokens: CardTokens,
    pub cost_usd: f64,
    pub cost_estimated_usd: f64,
    pub unpriced_turns: u64,
}

/// What the sampler knows about one live session.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Resources {
    pub rss_bytes: Option<u64>,
    pub cpu_pct: Option<f32>,
    pub isolated: bool,
    pub assisted: bool,
}

pub struct Board {
    cards: BTreeMap<String, SessionCard>,
    /// Pending approval id → the session that asked.
    pending: HashMap<String, String>,
    dirty: BTreeSet<String>,
    removed: BTreeSet<String>,
    /// Most root sessions kept; the oldest finished ones leave first.
    max_roots: usize,
}

impl Board {
    pub fn new(max_roots: usize) -> Self {
        Self {
            cards: BTreeMap::new(),
            pending: HashMap::new(),
            dirty: BTreeSet::new(),
            removed: BTreeSet::new(),
            max_roots: max_roots.max(1),
        }
    }

    pub fn get(&self, id: &str) -> Option<&SessionCard> {
        self.cards.get(id)
    }

    pub fn len(&self) -> usize {
        self.cards.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cards.is_empty()
    }

    /// Every card, oldest first.
    pub fn cards(&self) -> Vec<SessionCard> {
        let mut cards: Vec<_> = self.cards.values().cloned().collect();
        cards.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        cards
    }

    /// Add a card built elsewhere (from the store), linking it into the tree.
    pub fn insert(&mut self, card: SessionCard) {
        let id = card.id.clone();
        let parent = card.parent_id.clone();
        self.cards.insert(id.clone(), card);
        self.link(&id, parent.as_deref());
        self.dirty.insert(id);
        self.prune();
    }

    /// Remember a pending approval found in the inbox when the board was built.
    pub fn add_pending(&mut self, approval: &str, session: &str) {
        if self.pending.contains_key(approval) {
            return;
        }
        if let Some(card) = self.cards.get_mut(session) {
            card.pending_approvals += 1;
            self.pending.insert(approval.into(), session.into());
            self.dirty.insert(session.into());
        }
    }

    /// Put `id` under `parent` (when both are known), and adopt cards that named `id` as their
    /// parent before it existed.
    fn link(&mut self, id: &str, parent: Option<&str>) {
        let parent = parent.filter(|p| *p != id);
        if let Some(p) = parent
            && let Some(parent_card) = self.cards.get_mut(p)
        {
            if !parent_card.children.iter().any(|c| c == id) {
                parent_card.children.push(id.into());
                self.dirty.insert(p.into());
            }
            let root = parent_card.root_id.clone();
            if let Some(card) = self.cards.get_mut(id) {
                card.root_id = root;
            }
        }
        let orphans: Vec<String> = self
            .cards
            .values()
            .filter(|c| c.parent_id.as_deref() == Some(id) && c.id != id)
            .map(|c| c.id.clone())
            .collect();
        let root = self.cards.get(id).map(|c| c.root_id.clone());
        for o in orphans {
            if let Some(card) = self.cards.get_mut(id)
                && !card.children.contains(&o)
            {
                card.children.push(o.clone());
            }
            if let (Some(root), Some(child)) = (&root, self.cards.get_mut(&o)) {
                child.root_id = root.clone();
            }
            self.dirty.insert(o);
        }
    }

    fn ensure(&mut self, id: &str, parent: Option<&str>, e: &AgentEvent) {
        if self.cards.contains_key(id) {
            return;
        }
        let card = SessionCard::new(id, parent.map(String::from), e.agent, e.ts);
        self.cards.insert(id.into(), card);
        self.link(id, parent);
        self.prune();
    }

    /// Fold one event into the board.
    pub fn apply(&mut self, e: &AgentEvent) {
        let id = e.session_id.as_str();
        self.ensure(id, e.parent_id.as_deref(), e);
        if let EventKind::SubagentSpawned { child_id, task } = &e.kind {
            let child = AgentEvent {
                session_id: child_id.clone(),
                parent_id: Some(id.into()),
                ..e.clone()
            };
            self.ensure(child_id, Some(id), &child);
            if let Some(c) = self.cards.get_mut(child_id) {
                if c.task.is_none() {
                    c.task = Some(task.clone());
                }
                if c.cwd.is_empty()
                    && let Some(parent_cwd) = self.cards.get(id).map(|p| p.cwd.clone())
                    && let Some(c) = self.cards.get_mut(child_id)
                {
                    c.cwd = parent_cwd;
                }
            }
            self.dirty.insert(child_id.clone());
        }
        if let EventKind::ApprovalRequest { id: approval, .. } = &e.kind
            && !self.pending.contains_key(approval)
        {
            self.pending.insert(approval.clone(), id.into());
            if let Some(c) = self.cards.get_mut(id) {
                c.pending_approvals += 1;
            }
        }
        if let EventKind::ApprovalResolved { id: approval, .. } = &e.kind
            && let Some(asker) = self.pending.remove(approval)
        {
            if let Some(c) = self.cards.get_mut(&asker) {
                c.pending_approvals = c.pending_approvals.saturating_sub(1);
            }
            self.dirty.insert(asker);
        }
        let Some(card) = self.cards.get_mut(id) else {
            return;
        };
        card.updated_at = card.updated_at.max(e.ts);
        match &e.kind {
            EventKind::Started { cwd, model, task } => {
                card.cwd = cwd.clone();
                if model.is_some() {
                    card.model = model.clone();
                }
                if task.is_some() {
                    card.task = task.clone();
                }
            }
            EventKind::State { state } => {
                card.state = *state;
                if terminal(*state) {
                    card.step = None;
                    card.rss_bytes = None;
                    card.cpu_pct = None;
                }
            }
            EventKind::ToolCall { name, summary, .. } => {
                let step = if summary.is_empty() {
                    name.clone()
                } else {
                    format!("{name}: {summary}")
                };
                card.step = Some(cut(&step, STEP_MAX));
            }
            EventKind::Progress {
                step: Some(step), ..
            } => card.step = Some(cut(step, STEP_MAX)),
            EventKind::Finished { .. } => card.step = None,
            EventKind::Error { message } => card.last_error = Some(cut(message, ERROR_MAX)),
            _ => {}
        }
        self.dirty.insert(id.into());
    }

    /// Copy a session's usage totals from the store. Unchanged totals change nothing.
    pub fn set_usage(&mut self, id: &str, u: UsageTotals) {
        if let Some(c) = self.cards.get_mut(id) {
            let before = (c.tokens, c.cost_usd, c.cost_estimated_usd, c.unpriced_turns);
            c.tokens = u.tokens;
            c.cost_usd = u.cost_usd;
            c.cost_estimated_usd = u.cost_estimated_usd;
            c.unpriced_turns = u.unpriced_turns;
            if before != (c.tokens, c.cost_usd, c.cost_estimated_usd, c.unpriced_turns) {
                self.dirty.insert(id.into());
            }
        }
    }

    /// Resource samples for the live sessions (`None` until the sampler measured them);
    /// sessions not in `live` lose theirs.
    pub fn set_resources(&mut self, live: &HashMap<String, Resources>) {
        for (id, card) in &mut self.cards {
            let (rss, cpu, isolated, assisted) = match live.get(id) {
                Some(r) => (
                    r.rss_bytes,
                    r.cpu_pct,
                    Some(r.isolated),
                    r.assisted.then_some(true),
                ),
                None => (None, None, card.isolated, card.assisted),
            };
            if (card.rss_bytes, card.cpu_pct, card.isolated, card.assisted)
                != (rss, cpu, isolated, assisted)
            {
                card.rss_bytes = rss;
                card.cpu_pct = cpu;
                card.isolated = isolated;
                card.assisted = assisted;
                self.dirty.insert(id.clone());
            }
        }
    }

    /// Changed and removed cards since the last call, if any.
    pub fn take_delta(&mut self) -> Option<BoardDelta> {
        if self.dirty.is_empty() && self.removed.is_empty() {
            return None;
        }
        let cards = std::mem::take(&mut self.dirty)
            .into_iter()
            .filter_map(|id| self.cards.get(&id).cloned())
            .collect();
        let removed = std::mem::take(&mut self.removed).into_iter().collect();
        Some(BoardDelta { cards, removed })
    }

    /// Forget what changed (after sending a full snapshot).
    pub fn clear_changes(&mut self) {
        self.dirty.clear();
        self.removed.clear();
    }

    /// Drop the oldest finished root sessions (and their subagents) beyond `max_roots`.
    fn prune(&mut self) {
        let mut roots: Vec<(u64, String)> = self
            .cards
            .values()
            .filter(|c| c.root_id == c.id)
            .map(|c| (c.updated_at, c.id.clone()))
            .collect();
        if roots.len() <= self.max_roots {
            return;
        }
        roots.sort();
        let mut excess = roots.len() - self.max_roots;
        for (_, root) in roots {
            if excess == 0 {
                break;
            }
            if !self.cards.get(&root).is_some_and(|c| terminal(c.state)) {
                continue;
            }
            let gone: Vec<String> = self
                .cards
                .values()
                .filter(|c| c.root_id == root)
                .map(|c| c.id.clone())
                .collect();
            for id in gone {
                self.cards.remove(&id);
                self.dirty.remove(&id);
                self.pending.retain(|_, s| *s != id);
                self.removed.insert(id);
            }
            excess -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rook_protocol::{AgentKind, Decider};

    fn ev(session: &str, parent: Option<&str>, ts: u64, kind: EventKind) -> AgentEvent {
        AgentEvent {
            session_id: session.into(),
            parent_id: parent.map(String::from),
            agent: AgentKind::Claude,
            ts,
            kind,
        }
    }

    fn state(s: SessionState) -> EventKind {
        EventKind::State { state: s }
    }

    #[test]
    fn lifecycle_events_fill_the_card_and_terminal_states_keep_it() {
        let mut b = Board::new(10);
        b.apply(&ev(
            "s1",
            None,
            1,
            EventKind::Started {
                cwd: "/w".into(),
                model: Some("m".into()),
                task: Some("fix".into()),
            },
        ));
        b.apply(&ev("s1", None, 2, state(SessionState::Running)));
        let c = b.get("s1").unwrap();
        assert_eq!(
            (c.cwd.as_str(), c.model.as_deref(), c.task.as_deref()),
            ("/w", Some("m"), Some("fix"))
        );
        assert_eq!(c.state, SessionState::Running);
        assert_eq!((c.created_at, c.updated_at), (1, 2));
        b.apply(&ev("s1", None, 3, state(SessionState::Done)));
        assert_eq!(b.get("s1").unwrap().state, SessionState::Done);
        assert_eq!(b.len(), 1);
    }

    #[test]
    fn steps_follow_tool_calls_and_progress_and_clear_on_finish() {
        let mut b = Board::new(10);
        let call = |name: &str, summary: &str| EventKind::ToolCall {
            id: "c".into(),
            name: name.into(),
            summary: summary.into(),
        };
        b.apply(&ev("s1", None, 1, call("Bash", "cargo test")));
        assert_eq!(
            b.get("s1").unwrap().step.as_deref(),
            Some("Bash: cargo test")
        );
        b.apply(&ev("s1", None, 2, call("Read", "")));
        assert_eq!(b.get("s1").unwrap().step.as_deref(), Some("Read"));
        b.apply(&ev(
            "s1",
            None,
            3,
            EventKind::Progress {
                step: Some("compiling".into()),
                pct: None,
            },
        ));
        assert_eq!(b.get("s1").unwrap().step.as_deref(), Some("compiling"));
        b.apply(&ev("s1", None, 4, EventKind::Finished { summary: None }));
        assert_eq!(b.get("s1").unwrap().step, None);
        let long = "x".repeat(ERROR_MAX * 2);
        b.apply(&ev("s1", None, 5, EventKind::Error { message: long }));
        assert_eq!(
            b.get("s1")
                .unwrap()
                .last_error
                .as_ref()
                .unwrap()
                .chars()
                .count(),
            ERROR_MAX + 1
        );
    }

    #[test]
    fn subagents_join_their_parents_tree() {
        let mut b = Board::new(10);
        b.apply(&ev(
            "s1",
            None,
            1,
            EventKind::Started {
                cwd: "/w".into(),
                model: None,
                task: None,
            },
        ));
        b.apply(&ev(
            "s1",
            None,
            2,
            EventKind::SubagentSpawned {
                child_id: "s1:a".into(),
                task: "explore".into(),
            },
        ));
        b.apply(&ev("s1:a", Some("s1"), 3, state(SessionState::Running)));
        let root = b.get("s1").unwrap();
        assert_eq!(root.children, ["s1:a"]);
        let child = b.get("s1:a").unwrap();
        assert_eq!(child.parent_id.as_deref(), Some("s1"));
        assert_eq!(child.root_id, "s1");
        assert_eq!(child.task.as_deref(), Some("explore"));
        assert_eq!(child.cwd, "/w");
        // A grandchild seen before its parent is adopted when the parent appears.
        b.apply(&ev(
            "s1:a:b",
            Some("s1:a:x"),
            4,
            state(SessionState::Running),
        ));
        b.apply(&ev("s1:a:x", Some("s1:a"), 5, state(SessionState::Running)));
        assert_eq!(b.get("s1:a:x").unwrap().children, ["s1:a:b"]);
        assert_eq!(b.get("s1:a:b").unwrap().root_id, "s1");
    }

    #[test]
    fn approvals_count_on_the_asking_session_until_resolved() {
        let mut b = Board::new(10);
        let ask = |id: &str| EventKind::ApprovalRequest {
            id: id.into(),
            action: "rm".into(),
            risk: None,
        };
        b.apply(&ev("s1:a", Some("s1"), 1, ask("s1.a1")));
        b.apply(&ev("s1:a", Some("s1"), 2, ask("s1.a1")));
        b.apply(&ev("s1:a", Some("s1"), 3, ask("s1.a2")));
        assert_eq!(b.get("s1:a").unwrap().pending_approvals, 2);
        let resolved = EventKind::ApprovalResolved {
            id: "s1.a1".into(),
            allowed: true,
            by: Decider::User,
        };
        // Recorded on the root, still counted off the asker.
        b.apply(&ev("s1", None, 4, resolved.clone()));
        b.apply(&ev("s1", None, 5, resolved));
        assert_eq!(b.get("s1:a").unwrap().pending_approvals, 1);
        b.add_pending("s1.a9", "s1:a");
        b.add_pending("s1.a9", "s1:a");
        assert_eq!(b.get("s1:a").unwrap().pending_approvals, 2);
    }

    #[test]
    fn deltas_carry_changed_cards_once_and_usage_and_resources_only_when_changed() {
        let mut b = Board::new(10);
        b.apply(&ev("s1", None, 1, state(SessionState::Running)));
        b.apply(&ev("s1", None, 2, state(SessionState::Running)));
        let d = b.take_delta().unwrap();
        assert_eq!(d.cards.len(), 1);
        assert!(b.take_delta().is_none());
        let u = UsageTotals {
            tokens: CardTokens {
                input: 10,
                ..Default::default()
            },
            cost_usd: 0.5,
            cost_estimated_usd: 0.25,
            unpriced_turns: 1,
        };
        b.set_usage("s1", u);
        assert_eq!(b.take_delta().unwrap().cards[0].cost_usd, 0.5);
        b.set_usage("s1", u);
        assert!(b.take_delta().is_none());
        let live = HashMap::from([(
            "s1".to_string(),
            Resources {
                rss_bytes: Some(1024),
                cpu_pct: Some(2.0),
                isolated: true,
                assisted: true,
            },
        )]);
        b.set_resources(&live);
        let c = &b.take_delta().unwrap().cards[0];
        assert_eq!((c.rss_bytes, c.assisted), (Some(1024), Some(true)));
        b.set_resources(&live);
        assert!(b.take_delta().is_none());
        b.set_resources(&HashMap::new());
        let c = &b.take_delta().unwrap().cards[0];
        assert_eq!((c.rss_bytes, c.isolated), (None, Some(true)));
        assert_eq!(c.assisted, Some(true), "an ended session keeps its mode");
    }

    #[test]
    fn the_oldest_finished_roots_leave_with_their_subagents() {
        let mut b = Board::new(2);
        b.apply(&ev("old", None, 1, state(SessionState::Done)));
        b.apply(&ev("old:a", Some("old"), 1, state(SessionState::Done)));
        b.apply(&ev("busy", None, 0, state(SessionState::Running)));
        b.clear_changes();
        b.apply(&ev("new", None, 5, state(SessionState::Running)));
        assert!(b.get("old").is_none() && b.get("old:a").is_none());
        assert!(b.get("busy").is_some(), "running sessions are never pruned");
        let d = b.take_delta().unwrap();
        assert_eq!(d.removed, ["old", "old:a"]);
        assert_eq!(b.cards().len(), 2);
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        fn kind() -> impl Strategy<Value = EventKind> {
            prop_oneof![
                Just(state(SessionState::Running)),
                Just(state(SessionState::Done)),
                Just(EventKind::Finished { summary: None }),
                Just(EventKind::Error {
                    message: "e".into()
                }),
                (0..3u8).prop_map(|n| EventKind::ApprovalRequest {
                    id: format!("a{n}"),
                    action: "x".into(),
                    risk: None,
                }),
                (0..3u8).prop_map(|n| EventKind::ApprovalResolved {
                    id: format!("a{n}"),
                    allowed: false,
                    by: Decider::Timeout,
                }),
                (0..4u8).prop_map(|n| EventKind::SubagentSpawned {
                    child_id: format!("s{n}"),
                    task: "t".into(),
                }),
                Just(EventKind::ToolCall {
                    id: "c".into(),
                    name: "n".into(),
                    summary: "s".into()
                }),
            ]
        }

        fn event() -> impl Strategy<Value = AgentEvent> {
            (0..4u8, proptest::option::of(0..4u8), 0..100u64, kind()).prop_map(
                |(s, p, ts, kind)| {
                    ev(
                        &format!("s{s}"),
                        p.map(|p| format!("s{p}")).as_deref(),
                        ts,
                        kind,
                    )
                },
            )
        }

        proptest! {
            #[test]
            fn any_event_sequence_keeps_the_tree_consistent(
                events in proptest::collection::vec(event(), 0..60),
                max_roots in 1..4usize,
            ) {
                let mut b = Board::new(max_roots);
                for e in &events {
                    b.apply(e);
                }
                let cards = b.cards();
                for c in &cards {
                    for child in &c.children {
                        prop_assert!(b.get(child).is_some(), "child {child} of {} missing", c.id);
                    }
                    prop_assert!(!c.children.contains(&c.id), "{} is its own child", c.id);
                    let unique: BTreeSet<_> = c.children.iter().collect();
                    prop_assert_eq!(unique.len(), c.children.len());
                }
                let pending: u32 = cards.iter().map(|c| c.pending_approvals).sum();
                prop_assert!(pending <= 3);
            }
        }
    }
}
