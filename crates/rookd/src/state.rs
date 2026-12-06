//! Session state machine (R6): only listed transitions are allowed; terminal states are final.

use rook_protocol::SessionState::{self, *};

#[derive(thiserror::Error, Debug, PartialEq, Eq)]
#[error("illegal session transition {from:?} -> {to:?}")]
pub struct IllegalTransition {
    pub from: SessionState,
    pub to: SessionState,
}

pub const ALL: [SessionState; 8] = [
    Queued,
    Running,
    WaitingInput,
    NeedsApproval,
    Paused,
    Done,
    Failed,
    Stopped,
];

pub fn is_terminal(s: SessionState) -> bool {
    matches!(s, Done | Failed | Stopped)
}

/// The allowed next states from `from`.
pub fn next_states(from: SessionState) -> &'static [SessionState] {
    match from {
        Queued => &[Running, Failed, Stopped],
        Running => &[WaitingInput, NeedsApproval, Paused, Done, Failed, Stopped],
        WaitingInput => &[Running, Paused, Done, Failed, Stopped],
        NeedsApproval => &[Running, Paused, Failed, Stopped],
        Paused => &[Running, Failed, Stopped],
        Done | Failed | Stopped => &[],
    }
}

pub fn can_transition(from: SessionState, to: SessionState) -> bool {
    next_states(from).contains(&to)
}

/// A session's current state; changes only through [`Machine::to`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Machine(SessionState);

impl Default for Machine {
    fn default() -> Self {
        Self(Queued)
    }
}

impl Machine {
    /// A machine that is already waiting for a reply (a conversation brought back from the store).
    pub fn waiting() -> Self {
        Self(WaitingInput)
    }

    pub fn state(&self) -> SessionState {
        self.0
    }

    pub fn to(&mut self, next: SessionState) -> Result<SessionState, IllegalTransition> {
        if !can_transition(self.0, next) {
            return Err(IllegalTransition {
                from: self.0,
                to: next,
            });
        }
        self.0 = next;
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn happy_path_and_terminal_states() {
        let mut m = Machine::default();
        assert_eq!(m.state(), Queued);
        m.to(Running).unwrap();
        m.to(NeedsApproval).unwrap();
        m.to(Running).unwrap();
        m.to(Done).unwrap();
        assert_eq!(
            m.to(Running),
            Err(IllegalTransition {
                from: Done,
                to: Running
            })
        );
        assert_eq!(m.state(), Done);
    }

    #[test]
    fn queued_cannot_jump_to_done() {
        assert!(!can_transition(Queued, Done));
        assert!(!can_transition(Running, Queued));
        assert!(!can_transition(Running, Running), "no self-loops");
    }

    fn state() -> impl Strategy<Value = SessionState> {
        proptest::sample::select(ALL.to_vec())
    }

    proptest! {
        /// Any sequence of requests keeps the machine consistent: accepted moves are in the
        /// table, rejected ones leave the state unchanged, and a terminal state never changes.
        #[test]
        fn random_walks_respect_the_table(steps in proptest::collection::vec(state(), 0..64)) {
            let mut m = Machine::default();
            for to in steps {
                let before = m.state();
                match m.to(to) {
                    Ok(now) => {
                        prop_assert!(can_transition(before, to));
                        prop_assert!(!is_terminal(before));
                        prop_assert_eq!(now, to);
                    }
                    Err(e) => {
                        prop_assert_eq!(e, IllegalTransition { from: before, to });
                        prop_assert_eq!(m.state(), before);
                    }
                }
            }
        }

        #[test]
        fn every_non_terminal_state_can_be_stopped(s in state()) {
            prop_assert_eq!(can_transition(s, Stopped), !is_terminal(s));
        }
    }
}
