//! The approvals inbox (R9): permission requests an agent is blocked on, until a person
//! answers (`approvals.resolve`), the request times out, or the session ends. The last two
//! deny. Each request is recorded as an `ApprovalRequest` event and its outcome as an
//! `ApprovalResolved` event, on the session (root or subagent) whose tool call it is.
//!
//! While any request of a session tree waits, the root session is `NeedsApproval`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rook_protocol::{AgentEvent, AgentKind, Decider, EventKind, Risk, SessionState};
use serde::Serialize;

use crate::bus::Bus;

/// One waiting request, as the inbox shows it.
#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Approval {
    pub id: String,
    /// The session whose tool call it is (a subagent's child session, or the root).
    pub session_id: String,
    pub parent_id: Option<String>,
    /// The root session that owns the agent process.
    pub root_id: String,
    pub agent: AgentKind,
    pub tool: String,
    pub action: String,
    pub risk: Risk,
    /// Whether allowing is possible (the agent offered a one-time allow).
    pub can_allow: bool,
    pub created_at: u64,
    pub expires_at: u64,
}

/// Delivers the answer to the agent: `true` allows once, `false` denies.
pub type Reply = Box<dyn FnOnce(bool) + Send>;

/// How a root session's state follows its waiting requests.
pub trait Waiting: Send + Sync {
    /// Move to `NeedsApproval` (`true`) or back to `Running`; the new state if it changed.
    fn set_waiting(&self, waiting: bool) -> Option<SessionState>;
}

#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum ApprovalError {
    #[error("unknown approval {0}")]
    Unknown(String),
    #[error("approval {0} can only be denied (the agent offered no one-time allow)")]
    DenyOnly(String),
}

struct Pending {
    approval: Approval,
    reply: Reply,
    root: Arc<dyn Waiting>,
}

pub struct Approvals {
    bus: Bus,
    pending: Mutex<BTreeMap<String, Pending>>,
    counter: AtomicU64,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a new request needs besides its delivery.
pub struct Request {
    pub session_id: String,
    pub parent_id: Option<String>,
    pub root_id: String,
    pub agent: AgentKind,
    pub tool: String,
    pub action: String,
    pub risk: Risk,
    pub can_allow: bool,
}

impl Approvals {
    pub fn new(bus: Bus) -> Arc<Self> {
        Arc::new(Self {
            bus,
            pending: Mutex::default(),
            counter: AtomicU64::new(0),
        })
    }

    async fn publish(
        &self,
        session_id: &str,
        parent_id: Option<String>,
        agent: AgentKind,
        kind: EventKind,
    ) {
        let event = AgentEvent {
            session_id: session_id.into(),
            parent_id,
            agent,
            ts: now_ms(),
            kind,
        };
        if let Err(e) = self.bus.publish(event).await {
            tracing::error!(error = %e, "failed to record an approval event");
        }
    }

    async fn publish_state(&self, root_id: &str, agent: AgentKind, state: Option<SessionState>) {
        if let Some(state) = state {
            self.publish(root_id, None, agent, EventKind::State { state })
                .await;
        }
    }

    /// Record a request a policy rule settled without asking.
    pub async fn settled_by_policy(&self, req: Request, allowed: bool) -> String {
        let id = self.new_id(&req.root_id);
        self.publish(
            &req.session_id,
            req.parent_id.clone(),
            req.agent,
            EventKind::ApprovalRequest {
                id: id.clone(),
                action: req.action,
                risk: Some(req.risk),
            },
        )
        .await;
        self.publish(
            &req.session_id,
            req.parent_id,
            req.agent,
            EventKind::ApprovalResolved {
                id: id.clone(),
                allowed,
                by: Decider::Policy,
            },
        )
        .await;
        id
    }

    fn new_id(&self, root_id: &str) -> String {
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        format!("{root_id}.a{n}")
    }

    /// Queue a request; it is denied by itself after `timeout`.
    pub async fn open(
        self: &Arc<Self>,
        req: Request,
        reply: Reply,
        root: Arc<dyn Waiting>,
        timeout: Duration,
    ) -> Approval {
        let created_at = now_ms();
        let approval = Approval {
            id: self.new_id(&req.root_id),
            session_id: req.session_id,
            parent_id: req.parent_id,
            root_id: req.root_id,
            agent: req.agent,
            tool: req.tool,
            action: req.action,
            risk: req.risk,
            can_allow: req.can_allow,
            created_at,
            expires_at: created_at + timeout.as_millis() as u64,
        };
        self.publish(
            &approval.session_id,
            approval.parent_id.clone(),
            approval.agent,
            EventKind::ApprovalRequest {
                id: approval.id.clone(),
                action: approval.action.clone(),
                risk: Some(approval.risk),
            },
        )
        .await;
        let first = {
            let mut pending = lock(&self.pending);
            let first = !pending
                .values()
                .any(|p| p.approval.root_id == approval.root_id);
            pending.insert(
                approval.id.clone(),
                Pending {
                    approval: approval.clone(),
                    reply,
                    root: root.clone(),
                },
            );
            first
        };
        if first {
            self.publish_state(&approval.root_id, approval.agent, root.set_waiting(true))
                .await;
        }
        let me = Arc::clone(self);
        let id = approval.id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(timeout).await;
            // Already answered is fine: nothing left to time out.
            let _ = me.resolve(&id, false, Decider::Timeout).await;
        });
        approval
    }

    /// Answer a waiting request.
    pub async fn resolve(&self, id: &str, allow: bool, by: Decider) -> Result<(), ApprovalError> {
        let (p, last) = {
            let mut pending = lock(&self.pending);
            match pending.get(id) {
                None => return Err(ApprovalError::Unknown(id.into())),
                Some(p) if allow && !p.approval.can_allow => {
                    return Err(ApprovalError::DenyOnly(id.into()));
                }
                Some(_) => {}
            }
            let p = pending.remove(id).expect("checked above");
            let last = !pending
                .values()
                .any(|o| o.approval.root_id == p.approval.root_id);
            (p, last)
        };
        (p.reply)(allow);
        let a = &p.approval;
        tracing::info!(approval = %a.id, tool = %a.tool, allow, ?by, "approval resolved");
        self.publish(
            &a.session_id,
            a.parent_id.clone(),
            a.agent,
            EventKind::ApprovalResolved {
                id: a.id.clone(),
                allowed: allow,
                by,
            },
        )
        .await;
        if last {
            self.publish_state(&a.root_id, a.agent, p.root.set_waiting(false))
                .await;
        }
        Ok(())
    }

    /// Deny everything a session tree still waits on (it ended or is being stopped).
    pub async fn end_session(&self, root_id: &str) {
        let ids: Vec<String> = lock(&self.pending)
            .values()
            .filter(|p| p.approval.root_id == root_id)
            .map(|p| p.approval.id.clone())
            .collect();
        for id in ids {
            let _ = self.resolve(&id, false, Decider::SessionEnded).await;
        }
    }

    /// Waiting requests, oldest first.
    pub fn list(&self) -> Vec<Approval> {
        let mut all: Vec<Approval> = lock(&self.pending)
            .values()
            .map(|p| p.approval.clone())
            .collect();
        all.sort_by_key(|a| (a.created_at, a.id.clone()));
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use std::sync::mpsc;

    /// A root session that just records the state it was asked to take.
    struct Root(Mutex<SessionState>);

    impl Waiting for Root {
        fn set_waiting(&self, waiting: bool) -> Option<SessionState> {
            let next = if waiting {
                SessionState::NeedsApproval
            } else {
                SessionState::Running
            };
            let mut s = lock(&self.0);
            (*s != next).then(|| {
                *s = next;
                next
            })
        }
    }

    fn setup() -> (tempfile::TempDir, Bus, Arc<Approvals>, Arc<Root>) {
        let dir = tempfile::tempdir().unwrap();
        let bus = Bus::new(Store::open(dir.path().join("rook.db")).unwrap(), 64);
        let approvals = Approvals::new(bus.clone());
        (
            dir,
            bus,
            approvals,
            Arc::new(Root(Mutex::new(SessionState::Running))),
        )
    }

    fn req(session: &str, can_allow: bool) -> Request {
        Request {
            session_id: session.into(),
            parent_id: (session != "s1").then(|| "s1".to_string()),
            root_id: "s1".into(),
            agent: AgentKind::Grok,
            tool: "spawn_subagent".into(),
            action: "spawn_subagent: find add".into(),
            risk: Risk::High,
            can_allow,
        }
    }

    fn reply() -> (Reply, mpsc::Receiver<bool>) {
        let (tx, rx) = mpsc::channel();
        (Box::new(move |allow| tx.send(allow).unwrap()), rx)
    }

    fn kinds(bus: &Bus, session: &str) -> Vec<EventKind> {
        bus.store()
            .tail(Some(session), 100)
            .unwrap()
            .into_iter()
            .map(|e| e.event.kind)
            .collect()
    }

    #[tokio::test]
    async fn a_request_waits_until_answered_and_the_root_follows() {
        let (_d, bus, a, root) = setup();
        let (r1, rx1) = reply();
        let (r2, rx2) = reply();
        let first = a
            .open(req("s1", true), r1, root.clone(), Duration::from_secs(60))
            .await;
        let second = a
            .open(req("s1:c", true), r2, root.clone(), Duration::from_secs(60))
            .await;
        assert_eq!(a.list().len(), 2);
        assert_eq!(*lock(&root.0), SessionState::NeedsApproval);
        assert!(second.expires_at >= second.created_at + 60_000);

        a.resolve(&first.id, true, Decider::User).await.unwrap();
        assert!(rx1.recv().unwrap());
        assert_eq!(
            *lock(&root.0),
            SessionState::NeedsApproval,
            "one still waits"
        );
        a.resolve(&second.id, false, Decider::User).await.unwrap();
        assert!(!rx2.recv().unwrap());
        assert_eq!(*lock(&root.0), SessionState::Running);
        assert!(a.list().is_empty());

        let root_events = kinds(&bus, "s1");
        assert!(root_events.iter().any(|k| matches!(k, EventKind::ApprovalRequest { id, risk: Some(Risk::High), .. } if *id == first.id)));
        assert!(root_events.iter().any(|k| matches!(k, EventKind::ApprovalResolved { id, allowed: true, by: Decider::User } if *id == first.id)));
        assert!(root_events.iter().any(|k| matches!(
            k,
            EventKind::State {
                state: SessionState::NeedsApproval
            }
        )));
        assert!(root_events.iter().any(|k| matches!(
            k,
            EventKind::State {
                state: SessionState::Running
            }
        )));
        // The subagent's request is recorded on the subagent's session.
        assert!(
            kinds(&bus, "s1:c")
                .iter()
                .any(|k| matches!(k, EventKind::ApprovalResolved { allowed: false, .. }))
        );
        bus.store().close().await;
    }

    #[tokio::test]
    async fn unknown_and_deny_only_requests_are_refused() {
        let (_d, bus, a, root) = setup();
        assert_eq!(
            a.resolve("nope", true, Decider::User).await,
            Err(ApprovalError::Unknown("nope".into()))
        );
        let (r, rx) = reply();
        let ap = a
            .open(req("s1", false), r, root, Duration::from_secs(60))
            .await;
        assert_eq!(
            a.resolve(&ap.id, true, Decider::User).await,
            Err(ApprovalError::DenyOnly(ap.id.clone()))
        );
        assert_eq!(a.list().len(), 1, "still waiting");
        a.resolve(&ap.id, false, Decider::User).await.unwrap();
        assert!(!rx.recv().unwrap());
        assert_eq!(
            a.resolve(&ap.id, false, Decider::User).await,
            Err(ApprovalError::Unknown(ap.id)),
            "answered once"
        );
        bus.store().close().await;
    }

    #[tokio::test]
    async fn nobody_answering_denies_after_the_timeout() {
        let (_d, bus, a, root) = setup();
        let (r, rx) = reply();
        let ap = a
            .open(req("s1", true), r, root.clone(), Duration::from_millis(50))
            .await;
        let got = tokio::task::spawn_blocking(move || rx.recv_timeout(Duration::from_secs(5)))
            .await
            .unwrap();
        assert_eq!(got, Ok(false));
        assert!(a.list().is_empty());
        // The agent hears first; the record and the state change follow.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while *lock(&root.0) != SessionState::Running {
            assert!(std::time::Instant::now() < deadline, "root never resumed");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(kinds(&bus, "s1").iter().any(|k| matches!(k, EventKind::ApprovalResolved { id, allowed: false, by: Decider::Timeout } if *id == ap.id)));
        bus.store().close().await;
    }

    #[tokio::test]
    async fn ending_a_session_denies_its_requests_only() {
        let (_d, bus, a, root) = setup();
        let (r1, rx1) = reply();
        let (r2, _rx2) = reply();
        a.open(req("s1", true), r1, root.clone(), Duration::from_secs(60))
            .await;
        let mut other = req("s2", true);
        other.root_id = "s2".into();
        other.parent_id = None;
        let kept = a
            .open(other, r2, root.clone(), Duration::from_secs(60))
            .await;
        a.end_session("s1").await;
        assert!(!rx1.recv().unwrap());
        assert_eq!(a.list(), [kept]);
        assert!(kinds(&bus, "s1").iter().any(|k| matches!(
            k,
            EventKind::ApprovalResolved {
                by: Decider::SessionEnded,
                ..
            }
        )));
        bus.store().close().await;
    }

    #[tokio::test]
    async fn policy_decisions_are_recorded_without_waiting() {
        let (_d, bus, a, _root) = setup();
        let id = a.settled_by_policy(req("s1", true), true).await;
        assert!(a.list().is_empty());
        let k = kinds(&bus, "s1");
        assert!(
            k.iter()
                .any(|e| matches!(e, EventKind::ApprovalRequest { id: i, .. } if *i == id))
        );
        assert!(k.iter().any(|e| matches!(
            e,
            EventKind::ApprovalResolved {
                allowed: true,
                by: Decider::Policy,
                ..
            }
        )));
        assert!(
            !k.iter().any(|e| matches!(e, EventKind::State { .. })),
            "the session never waited"
        );
        bus.store().close().await;
    }
}
