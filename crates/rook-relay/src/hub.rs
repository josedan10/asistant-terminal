//! Routing between the daemons and viewers that are connected, as a plain state machine: events
//! in, messages out. It does no I/O, so every isolation rule is a unit test.
//!
//! The one rule that matters: everything is keyed by `(user, computer)`, and a connection can
//! only ever look up its own user. Asking about another user's computer gets the same answer as
//! asking about one that does not exist.

use std::collections::{BTreeMap, HashMap, HashSet};

use rook_protocol::{
    ClientMsg, ComputerInfo, RemoteApproval, RemoteCard, RemoteCommand, ServerMsg, SyncRole,
};

use crate::auth::{Device, Identity};

pub type ConnId = u64;

/// Close codes (WebSocket application range).
pub mod close {
    pub const BAD_FRAME: u16 = 4400;
    pub const UNAUTHORIZED: u16 = 4401;
    pub const FORBIDDEN: u16 = 4403;
    pub const IDLE: u16 = 4408;
    pub const REPLACED: u16 = 4409;
    pub const BAD_VERSION: u16 = 4426;
    /// The relay could not check the credentials (its database is down): retry later.
    pub const UNAVAILABLE: u16 = 4503;
    pub const LIMIT: u16 = 4429;
}

/// What the relay records about one remote command once it has an outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRecord {
    pub user_id: String,
    /// The computer (device id) the command was for.
    pub computer_id: String,
    pub command_id: String,
    pub kind: &'static str,
    pub target: Option<String>,
    pub ok: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Send(ConnId, ServerMsg),
    Close(ConnId, u16, &'static str),
    /// Write this to the audit log.
    Audit(AuditRecord),
}

/// A command forwarded to a computer and not yet answered.
struct Pending {
    /// The viewer waiting for the answer; `None` once it has left (the audit still records it).
    viewer: Option<ConnId>,
    kind: &'static str,
    target: Option<String>,
    at: u64,
}

/// A command nobody answers for this long is recorded as unanswered.
const ANSWER_WITHIN_MS: u64 = 120_000;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub conns_per_user: usize,
    pub watchers_per_computer: usize,
    pub pending_per_viewer: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            conns_per_user: 4,
            watchers_per_computer: 8,
            pending_per_viewer: 32,
        }
    }
}

struct Conn {
    user: String,
    role: SyncRole,
    /// A daemon's computer id.
    computer: Option<String>,
    /// What a viewer is watching.
    watching: Option<String>,
}

#[derive(Default)]
struct Computer {
    name: String,
    conn: Option<ConnId>,
    last_seen: u64,
    seq: u64,
    cards: Option<BTreeMap<String, RemoteCard>>,
    /// Approvals the computer is waiting on (replaced whole each time it reports).
    approvals: Vec<RemoteApproval>,
}

type Key = (String, String);

pub struct Hub {
    limits: Limits,
    conns: HashMap<ConnId, Conn>,
    computers: HashMap<Key, Computer>,
    /// (user, computer, command id) -> the viewer waiting for the answer.
    pending: HashMap<(String, String, String), Pending>,
}

fn err(conn: ConnId, code: &str, message: &str) -> Out {
    Out::Send(
        conn,
        ServerMsg::Error {
            code: code.into(),
            message: message.into(),
        },
    )
}

impl Hub {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            conns: HashMap::new(),
            computers: HashMap::new(),
            pending: HashMap::new(),
        }
    }

    fn infos(&self, user: &str) -> Vec<ComputerInfo> {
        let mut v: Vec<ComputerInfo> = self
            .computers
            .iter()
            .filter(|((u, _), _)| u == user)
            .map(|((_, id), c)| ComputerInfo {
                computer_id: id.clone(),
                name: c.name.clone(),
                online: c.conn.is_some(),
                last_seen: c.last_seen,
            })
            .collect();
        v.sort_by(|a, b| a.computer_id.cmp(&b.computer_id));
        v
    }

    fn viewers_of(&self, user: &str) -> Vec<ConnId> {
        let mut v: Vec<ConnId> = self
            .conns
            .iter()
            .filter(|(_, c)| c.role == SyncRole::Viewer && c.user == user)
            .map(|(id, _)| *id)
            .collect();
        v.sort_unstable();
        v
    }

    fn presence(&self, user: &str) -> Vec<Out> {
        let computers = self.infos(user);
        self.viewers_of(user)
            .into_iter()
            .map(|v| {
                Out::Send(
                    v,
                    ServerMsg::Computers {
                        computers: computers.clone(),
                    },
                )
            })
            .collect()
    }

    /// A connection that proved its identity. Refused (closed) past the per-user cap.
    pub fn join(&mut self, conn: ConnId, role: SyncRole, id: Identity, now: u64) -> Vec<Out> {
        let user = id.user_id;
        let open = self.conns.values().filter(|c| c.user == user).count();
        if open >= self.limits.conns_per_user {
            return vec![Out::Close(conn, close::LIMIT, "too many connections")];
        }
        let mut out = Vec::new();
        let ready = ServerMsg::Ready {
            user_id: user.clone(),
            device_id: id.device.as_ref().map(|d| d.id.clone()),
        };
        out.push(Out::Send(conn, ready));
        match (role, id.device) {
            (SyncRole::Daemon, Some(Device { id: cid, name, .. })) => {
                let key = (user.clone(), cid.clone());
                let c = self.computers.entry(key).or_default();
                if let Some(old) = c.conn.replace(conn) {
                    out.push(Out::Close(
                        old,
                        close::REPLACED,
                        "replaced by a newer connection",
                    ));
                    self.conns.remove(&old);
                }
                let c = self
                    .computers
                    .get_mut(&(user.clone(), cid.clone()))
                    .expect("just inserted");
                c.name = name;
                c.last_seen = now;
                c.cards = None;
                c.approvals.clear();
                c.seq = 0;
                self.conns.insert(
                    conn,
                    Conn {
                        user: user.clone(),
                        role,
                        computer: Some(cid),
                        watching: None,
                    },
                );
                out.extend(self.presence(&user));
            }
            (SyncRole::Daemon, None) => {
                return vec![Out::Close(
                    conn,
                    close::FORBIDDEN,
                    "a daemon needs a device",
                )];
            }
            (SyncRole::Viewer, _) => {
                self.conns.insert(
                    conn,
                    Conn {
                        user: user.clone(),
                        role,
                        computer: None,
                        watching: None,
                    },
                );
                out.push(Out::Send(
                    conn,
                    ServerMsg::Computers {
                        computers: self.infos(&user),
                    },
                ));
            }
        }
        out
    }

    pub fn leave(&mut self, conn: ConnId, now: u64) -> Vec<Out> {
        let Some(c) = self.conns.remove(&conn) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        match c.role {
            SyncRole::Daemon => {
                if let Some(cid) = c.computer {
                    let key = (c.user.clone(), cid.clone());
                    if let Some(comp) = self.computers.get_mut(&key)
                        && comp.conn == Some(conn)
                    {
                        comp.conn = None;
                        comp.last_seen = now;
                        comp.cards = None;
                        comp.approvals.clear();
                        let orphaned: Vec<_> = self
                            .pending
                            .keys()
                            .filter(|(u, k, _)| *u == c.user && *k == cid)
                            .cloned()
                            .collect();
                        for key in orphaned {
                            if let Some(p) = self.pending.remove(&key) {
                                out.extend(Self::settle(
                                    &key,
                                    p,
                                    false,
                                    Some("the computer went offline".into()),
                                ));
                            }
                        }
                        out.extend(self.presence(&c.user));
                    }
                }
            }
            // The commands it sent may still run on the computer: keep them for the audit.
            SyncRole::Viewer => {
                for p in self.pending.values_mut() {
                    if p.viewer == Some(conn) {
                        p.viewer = None;
                    }
                }
            }
        }
        out
    }

    /// The computers (device ids) that have a daemon connected right now.
    pub fn connected_devices(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .conns
            .values()
            .filter(|c| c.role == SyncRole::Daemon)
            .filter_map(|c| c.computer.clone())
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }

    /// Disconnect every connection of a revoked device.
    pub fn kick_device(&mut self, device_id: &str) -> Vec<Out> {
        let conns: Vec<ConnId> = self
            .conns
            .iter()
            .filter(|(_, c)| c.computer.as_deref() == Some(device_id))
            .map(|(id, _)| *id)
            .collect();
        conns
            .into_iter()
            .map(|c| Out::Close(c, close::UNAUTHORIZED, "device revoked"))
            .collect()
    }

    pub fn message(&mut self, conn: ConnId, msg: ClientMsg, now: u64) -> Vec<Out> {
        let Some(c) = self.conns.get(&conn) else {
            return Vec::new();
        };
        let (user, role) = (c.user.clone(), c.role);
        match (role, msg) {
            (_, ClientMsg::Ping) => vec![Out::Send(conn, ServerMsg::Pong)],
            (SyncRole::Daemon, ClientMsg::Snapshot { seq, cards }) => self.daemon_board(
                conn,
                &user,
                now,
                |comp| {
                    comp.seq = seq;
                    comp.cards = Some(cards.iter().map(|c| (c.id.clone(), c.clone())).collect());
                },
                |computer_id| ServerMsg::Snapshot {
                    computer_id,
                    seq,
                    cards: cards.clone(),
                },
            ),
            (
                SyncRole::Daemon,
                ClientMsg::Delta {
                    seq,
                    cards,
                    removed,
                },
            ) => {
                let stale = self
                    .own_computer(conn, &user)
                    .is_some_and(|comp| comp.cards.is_none() || seq <= comp.seq);
                if stale {
                    return Vec::new();
                }
                self.daemon_board(
                    conn,
                    &user,
                    now,
                    |comp| {
                        comp.seq = seq;
                        if let Some(map) = comp.cards.as_mut() {
                            for c in &cards {
                                map.insert(c.id.clone(), c.clone());
                            }
                            for id in &removed {
                                map.remove(id);
                            }
                        }
                    },
                    |computer_id| ServerMsg::Delta {
                        computer_id,
                        seq,
                        cards: cards.clone(),
                        removed: removed.clone(),
                    },
                )
            }
            (SyncRole::Daemon, ClientMsg::CommandResult { id, ok, reason }) => {
                let Some(cid) = self.conns.get(&conn).and_then(|c| c.computer.clone()) else {
                    return Vec::new();
                };
                let key = (user, cid, id);
                match self.pending.remove(&key) {
                    Some(p) => Self::settle(&key, p, ok, reason),
                    None => Vec::new(),
                }
            }
            (SyncRole::Daemon, ClientMsg::Approvals { items }) => {
                let items: Vec<RemoteApproval> =
                    items.into_iter().map(RemoteApproval::clipped).collect();
                self.daemon_board(
                    conn,
                    &user,
                    now,
                    |comp| comp.approvals = items.clone(),
                    |computer_id| ServerMsg::Approvals {
                        computer_id,
                        items: items.clone(),
                    },
                )
            }
            (SyncRole::Viewer, ClientMsg::Watch { computer_id }) => {
                self.watch(conn, &user, computer_id)
            }
            (
                SyncRole::Viewer,
                ClientMsg::Command {
                    id,
                    computer_id,
                    command,
                },
            ) => self.command(conn, &user, id, computer_id, command, now),
            // Wrong role for this message, or a second hello.
            _ => vec![Out::Close(
                conn,
                close::FORBIDDEN,
                "message not allowed for this connection",
            )],
        }
    }

    fn own_computer(&self, conn: ConnId, user: &str) -> Option<&Computer> {
        let cid = self.conns.get(&conn)?.computer.clone()?;
        self.computers.get(&(user.to_string(), cid))
    }

    /// Apply a daemon's board change, then tell the user's viewers that watch it.
    fn daemon_board(
        &mut self,
        conn: ConnId,
        user: &str,
        now: u64,
        apply: impl FnOnce(&mut Computer),
        message: impl Fn(String) -> ServerMsg,
    ) -> Vec<Out> {
        let Some(cid) = self.conns.get(&conn).and_then(|c| c.computer.clone()) else {
            return Vec::new();
        };
        if let Some(comp) = self.computers.get_mut(&(user.to_string(), cid.clone())) {
            apply(comp);
            comp.last_seen = now;
        }
        self.conns
            .iter()
            .filter(|(_, c)| {
                c.role == SyncRole::Viewer && c.user == user && c.watching.as_deref() == Some(&cid)
            })
            .map(|(id, _)| *id)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .map(|v| Out::Send(v, message(cid.clone())))
            .collect()
    }

    fn watch(&mut self, conn: ConnId, user: &str, computer: String) -> Vec<Out> {
        let key = (user.to_string(), computer.clone());
        let Some(comp) = self.computers.get(&key) else {
            return vec![err(conn, "unknown_computer", "no such computer")];
        };
        let watchers = self
            .conns
            .values()
            .filter(|c| c.user == user && c.watching.as_deref() == Some(&computer))
            .count();
        let already = self
            .conns
            .get(&conn)
            .is_some_and(|c| c.watching.as_deref() == Some(&computer));
        if !already && watchers >= self.limits.watchers_per_computer {
            return vec![err(
                conn,
                "too_many_watchers",
                "too many viewers on this computer",
            )];
        }
        let cached = comp
            .cards
            .as_ref()
            .map(|m| (comp.seq, m.values().cloned().collect::<Vec<_>>()));
        let approvals = comp.approvals.clone();
        if let Some(c) = self.conns.get_mut(&conn) {
            c.watching = Some(computer.clone());
        }
        let mut out = Vec::new();
        if let Some((seq, cards)) = cached {
            out.push(Out::Send(
                conn,
                ServerMsg::Snapshot {
                    computer_id: computer.clone(),
                    seq,
                    cards,
                },
            ));
        }
        if !approvals.is_empty() {
            out.push(Out::Send(
                conn,
                ServerMsg::Approvals {
                    computer_id: computer,
                    items: approvals,
                },
            ));
        }
        out
    }

    fn command(
        &mut self,
        conn: ConnId,
        user: &str,
        id: String,
        computer: String,
        command: RemoteCommand,
        now: u64,
    ) -> Vec<Out> {
        let key = (user.to_string(), computer.clone());
        let Some(daemon) = self.computers.get(&key).and_then(|c| c.conn) else {
            let known = self.computers.contains_key(&key);
            return vec![if known {
                err(conn, "computer_offline", "the computer is offline")
            } else {
                err(conn, "unknown_computer", "no such computer")
            }];
        };
        let mut out = self.expire(now);
        let mine = self
            .pending
            .values()
            .filter(|p| p.viewer == Some(conn))
            .count();
        if mine >= self.limits.pending_per_viewer {
            out.push(err(
                conn,
                "too_many_pending",
                "too many commands waiting for an answer",
            ));
            return out;
        }
        let pkey = (user.to_string(), computer, id.clone());
        if self.pending.contains_key(&pkey) {
            out.push(err(
                conn,
                "duplicate_command",
                "that command id is already in flight",
            ));
            return out;
        }
        self.pending.insert(
            pkey,
            Pending {
                viewer: Some(conn),
                kind: command.kind(),
                target: command.target().map(str::to_string),
                at: now,
            },
        );
        out.push(Out::Send(
            daemon,
            ServerMsg::Command {
                id,
                by: user.to_string(),
                command,
            },
        ));
        out
    }

    /// The outcome of a pending command: tell the viewer (if still there) and record it.
    fn settle(
        key: &(String, String, String),
        p: Pending,
        ok: bool,
        reason: Option<String>,
    ) -> Vec<Out> {
        let (user, computer, id) = key;
        let mut out = Vec::new();
        if let Some(viewer) = p.viewer {
            out.push(Out::Send(
                viewer,
                ServerMsg::CommandResult {
                    id: id.clone(),
                    computer_id: computer.clone(),
                    ok,
                    reason: reason.clone(),
                },
            ));
        }
        out.push(Out::Audit(AuditRecord {
            user_id: user.clone(),
            computer_id: computer.clone(),
            command_id: id.clone(),
            kind: p.kind,
            target: p.target,
            ok,
            reason,
        }));
        out
    }

    /// Give up on commands the computer never answered.
    fn expire(&mut self, now: u64) -> Vec<Out> {
        let stale: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, p)| now.saturating_sub(p.at) > ANSWER_WITHIN_MS)
            .map(|(k, _)| k.clone())
            .collect();
        let mut out = Vec::new();
        for key in stale {
            if let Some(p) = self.pending.remove(&key) {
                out.extend(Self::settle(
                    &key,
                    p,
                    false,
                    Some("no answer from the computer".into()),
                ));
            }
        }
        out
    }

    /// Ids of computers the relay knows for `user` (tests, diagnostics).
    pub fn computers_of(&self, user: &str) -> HashSet<String> {
        self.computers
            .keys()
            .filter(|(u, _)| u == user)
            .map(|(_, c)| c.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests;
