//! Doing what a remote viewer asks, and nothing else.
//!
//! The wire already cannot express anything beyond five commands (approve, deny, stop, kill,
//! stop all). This is the second wall, on the computer itself: ids are validated again, the same
//! policy and approval rules apply as for a person at the keyboard (a request the agent offered
//! no one-time allow for can only be denied), commands are rate limited per user, and every
//! attempt, refused ones included, is written to the audit log before the answer goes back.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rook_protocol::{Decider, RemoteCommand, valid_id};

use crate::approvals::ApprovalError;
use crate::sessions::{Manager, SessionError};
use crate::store::{AuditEntry, Store};

/// Commands a user may send per minute (the kill switch is exempt).
pub const PER_MINUTE: f64 = 10.0;

/// What the computer tells the viewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub ok: bool,
    /// Why it failed, or a short note when it worked.
    pub reason: Option<String>,
}

impl Outcome {
    fn ok(note: impl Into<String>) -> Self {
        Self {
            ok: true,
            reason: Some(note.into()),
        }
    }

    fn refused(why: impl Into<String>) -> Self {
        Self {
            ok: false,
            reason: Some(why.into()),
        }
    }
}

/// A token bucket per user: `PER_MINUTE` tokens, refilled steadily.
#[derive(Default)]
struct Limiter(HashMap<String, (f64, u64)>);

impl Limiter {
    fn take(&mut self, user: &str, now_ms: u64) -> bool {
        let entry = self
            .0
            .entry(user.to_string())
            .or_insert((PER_MINUTE, now_ms));
        let elapsed = now_ms.saturating_sub(entry.1) as f64 / 60_000.0;
        entry.0 = (entry.0 + elapsed * PER_MINUTE).min(PER_MINUTE);
        entry.1 = now_ms;
        // A hair of tolerance: refills are fractions, and 5 s + 1 s must equal 6 s.
        if entry.0 >= 1.0 - 1e-9 {
            entry.0 -= 1.0;
            true
        } else {
            false
        }
    }
}

pub struct Executor {
    sessions: Arc<Manager>,
    store: Store,
    limiter: Mutex<Limiter>,
    now_ms: fn() -> u64,
}

fn system_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// `(kind, target)` as recorded in the audit log.
fn describe(c: &RemoteCommand) -> (&'static str, Option<String>) {
    match c {
        RemoteCommand::Approve { approval_id } => ("approve", Some(approval_id.clone())),
        RemoteCommand::Deny { approval_id } => ("deny", Some(approval_id.clone())),
        RemoteCommand::Stop { session_id } => ("stop", Some(session_id.clone())),
        RemoteCommand::Kill { session_id } => ("kill", Some(session_id.clone())),
        RemoteCommand::StopAll => ("stop_all", None),
    }
}

impl Executor {
    pub fn new(sessions: Arc<Manager>, store: Store) -> Self {
        Self {
            sessions,
            store,
            limiter: Mutex::new(Limiter::default()),
            now_ms: system_ms,
        }
    }

    /// A fixed clock, for tests.
    pub fn with_clock(mut self, now_ms: fn() -> u64) -> Self {
        self.now_ms = now_ms;
        self
    }

    /// Carry out one command from user `by` and record it. Never panics on bad input.
    pub async fn run(&self, command_id: &str, by: &str, command: RemoteCommand) -> Outcome {
        let (kind, target) = describe(&command);
        let outcome = self.decide(command_id, by, command).await;
        let entry = AuditEntry {
            id: 0,
            ts: (self.now_ms)(),
            // What is stored is bounded and printable whatever the peer sent.
            user_id: by
                .chars()
                .filter(|c| c.is_ascii_graphic())
                .take(128)
                .collect(),
            command_id: command_id
                .chars()
                .filter(|c| c.is_ascii_graphic())
                .take(128)
                .collect(),
            kind: kind.into(),
            target: target.map(|t| {
                t.chars()
                    .filter(|c| c.is_ascii_graphic())
                    .take(128)
                    .collect()
            }),
            ok: outcome.ok,
            reason: outcome.reason.clone(),
        };
        if let Err(e) = self.store.append_audit(entry).await {
            // The command already ran; say so loudly rather than hide it.
            tracing::error!(error = %e, kind, "could not write the remote command audit entry");
        }
        tracing::info!(kind, ok = outcome.ok, "remote command");
        outcome
    }

    async fn decide(&self, command_id: &str, by: &str, command: RemoteCommand) -> Outcome {
        if !valid_id(command_id) || by.is_empty() || by.len() > 128 || command.validate().is_err() {
            return Outcome::refused("invalid command");
        }
        let kill_switch = matches!(command, RemoteCommand::StopAll);
        let allowed = kill_switch
            || self
                .limiter
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take(by, (self.now_ms)());
        if !allowed {
            return Outcome::refused("rate limited: at most 10 commands a minute");
        }
        match command {
            RemoteCommand::Approve { approval_id } => self.answer(&approval_id, true).await,
            RemoteCommand::Deny { approval_id } => self.answer(&approval_id, false).await,
            RemoteCommand::Stop { session_id } => match self.sessions.stop(&session_id).await {
                Ok(level) => Outcome::ok(format!("stopped ({level:?})")),
                Err(e) => session_refusal(e),
            },
            RemoteCommand::Kill { session_id } => match self.sessions.kill(&session_id).await {
                Ok(level) => Outcome::ok(format!("killed ({level:?})")),
                Err(e) => session_refusal(e),
            },
            RemoteCommand::StopAll => {
                self.sessions.stop_all().await;
                Outcome::ok("every running session was stopped")
            }
        }
    }

    async fn answer(&self, approval_id: &str, allow: bool) -> Outcome {
        match self
            .sessions
            .approvals()
            .resolve(approval_id, allow, Decider::Remote)
            .await
        {
            Ok(()) => Outcome::ok(if allow { "allowed" } else { "denied" }),
            Err(ApprovalError::Unknown(_)) => Outcome::refused("that request is no longer waiting"),
            Err(ApprovalError::DenyOnly(_)) => {
                Outcome::refused("the agent offered no one-time allow, so it can only be denied")
            }
        }
    }
}

fn session_refusal(e: SessionError) -> Outcome {
    match e {
        SessionError::Unknown(_) => Outcome::refused("unknown session"),
        other => Outcome::refused(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limiter_allows_a_burst_then_refills_steadily_per_user() {
        let mut l = Limiter::default();
        for _ in 0..10 {
            assert!(l.take("a", 0));
        }
        assert!(!l.take("a", 0), "the eleventh in the same instant");
        assert!(l.take("b", 0), "another user has its own allowance");
        assert!(
            !l.take("a", 5_000),
            "five seconds earns less than one command"
        );
        assert!(l.take("a", 6_000), "one command every six seconds");
        assert!(!l.take("a", 6_001));
        // A long pause refills to the cap, not beyond it.
        for _ in 0..10 {
            assert!(l.take("a", 3_600_000));
        }
        assert!(!l.take("a", 3_600_000));
    }
}
