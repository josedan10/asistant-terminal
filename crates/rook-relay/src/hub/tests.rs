use rook_protocol::{AgentKind, CardTokens, Risk, SessionState};

use super::*;

fn card(id: &str) -> RemoteCard {
    RemoteCard {
        id: id.into(),
        parent_id: None,
        root_id: id.into(),
        agent: AgentKind::Claude,
        state: SessionState::Running,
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

fn daemon_id(user: &str, device: &str) -> Identity {
    Identity {
        user_id: user.into(),
        device: Some(Device {
            id: device.into(),
            user_id: user.into(),
            name: format!("name-{device}"),
        }),
    }
}

fn viewer_id(user: &str) -> Identity {
    Identity {
        user_id: user.into(),
        device: None,
    }
}

fn sends(out: &[Out], to: ConnId) -> Vec<&ServerMsg> {
    out.iter()
        .filter_map(|o| match o {
            Out::Send(c, m) if *c == to => Some(m),
            _ => None,
        })
        .collect()
}

fn closes(out: &[Out]) -> Vec<(ConnId, u16)> {
    out.iter()
        .filter_map(|o| match o {
            Out::Close(c, code, _) => Some((*c, *code)),
            _ => None,
        })
        .collect()
}

fn snap(seq: u64, ids: &[&str]) -> ClientMsg {
    ClientMsg::Snapshot {
        seq,
        cards: ids.iter().map(|i| card(i)).collect(),
    }
}

/// daemon 1 (user a, computer mac), viewer 2 (user a).
fn pair() -> Hub {
    let mut h = Hub::new(Limits::default());
    h.join(1, SyncRole::Daemon, daemon_id("a", "mac"), 10);
    h.join(2, SyncRole::Viewer, viewer_id("a"), 10);
    h
}

#[test]
fn a_viewer_gets_ready_and_the_computers_of_its_own_user_only() {
    let mut h = Hub::new(Limits::default());
    h.join(1, SyncRole::Daemon, daemon_id("a", "mac"), 5);
    h.join(2, SyncRole::Daemon, daemon_id("b", "pc"), 5);
    let out = h.join(3, SyncRole::Viewer, viewer_id("a"), 6);
    assert_eq!(
        sends(&out, 3)[0],
        &ServerMsg::Ready {
            user_id: "a".into(),
            device_id: None
        }
    );
    match sends(&out, 3)[1] {
        ServerMsg::Computers { computers } => {
            assert_eq!(computers.len(), 1);
            assert_eq!(computers[0].computer_id, "mac");
            assert!(computers[0].online);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn users_never_see_each_others_data_or_commands() {
    let mut h = Hub::new(Limits::default());
    h.join(1, SyncRole::Daemon, daemon_id("a", "mac"), 1);
    h.join(2, SyncRole::Viewer, viewer_id("b"), 1);
    h.message(1, snap(1, &["s1"]), 2);
    // Watching, and commanding, another user's computer looks exactly like a missing one.
    let watch = h.message(
        2,
        ClientMsg::Watch {
            computer_id: "mac".into(),
        },
        3,
    );
    let missing = h.message(
        2,
        ClientMsg::Watch {
            computer_id: "nope".into(),
        },
        3,
    );
    assert_eq!(watch, missing);
    let cmd = h.message(
        2,
        ClientMsg::Command {
            id: "c1".into(),
            computer_id: "mac".into(),
            command: RemoteCommand::StopAll,
        },
        3,
    );
    assert!(
        matches!(sends(&cmd, 2)[0], ServerMsg::Error { code, .. } if code == "unknown_computer")
    );
    assert!(sends(&cmd, 1).is_empty(), "the daemon never heard about it");
    // And a's later updates do not reach b.
    let out = h.message(1, snap(2, &["s1", "s2"]), 4);
    assert!(sends(&out, 2).is_empty());
}

#[test]
fn a_late_viewer_gets_the_cached_snapshot_then_live_deltas() {
    let mut h = pair();
    h.message(1, snap(1, &["s1", "s2"]), 11);
    let out = h.message(
        2,
        ClientMsg::Watch {
            computer_id: "mac".into(),
        },
        12,
    );
    match sends(&out, 2)[0] {
        ServerMsg::Snapshot {
            computer_id,
            seq,
            cards,
        } => {
            assert_eq!((computer_id.as_str(), *seq, cards.len()), ("mac", 1, 2));
        }
        other => panic!("{other:?}"),
    }
    let out = h.message(
        1,
        ClientMsg::Delta {
            seq: 2,
            cards: vec![card("s3")],
            removed: vec!["s1".into()],
        },
        13,
    );
    assert!(matches!(sends(&out, 2)[0], ServerMsg::Delta { seq: 2, .. }));
    // A viewer that joins after the delta sees the merged board.
    h.join(3, SyncRole::Viewer, viewer_id("a"), 14);
    let out = h.message(
        3,
        ClientMsg::Watch {
            computer_id: "mac".into(),
        },
        15,
    );
    match sends(&out, 3)[0] {
        ServerMsg::Snapshot { cards, seq, .. } => {
            let ids: Vec<_> = cards.iter().map(|c| c.id.as_str()).collect();
            assert_eq!((ids, *seq), (vec!["s2", "s3"], 2));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn stale_or_unbased_deltas_are_dropped() {
    let mut h = pair();
    h.message(
        2,
        ClientMsg::Watch {
            computer_id: "mac".into(),
        },
        11,
    );
    let before_any_snapshot = h.message(
        1,
        ClientMsg::Delta {
            seq: 1,
            cards: vec![card("x")],
            removed: vec![],
        },
        12,
    );
    assert!(before_any_snapshot.is_empty());
    h.message(1, snap(5, &["s1"]), 13);
    let old = h.message(
        1,
        ClientMsg::Delta {
            seq: 5,
            cards: vec![card("y")],
            removed: vec![],
        },
        14,
    );
    assert!(old.is_empty());
}

#[test]
fn presence_follows_the_daemon() {
    let mut h = pair();
    let out = h.leave(1, 20);
    match sends(&out, 2)[0] {
        ServerMsg::Computers { computers } => {
            assert!(!computers[0].online);
            assert_eq!(computers[0].last_seen, 20);
        }
        other => panic!("{other:?}"),
    }
    let out = h.join(3, SyncRole::Daemon, daemon_id("a", "mac"), 30);
    assert!(matches!(sends(&out, 2)[0], ServerMsg::Computers { computers } if computers[0].online));
    // The cache from before the disconnect is gone: a stale board is worse than none.
    let out = h.message(
        2,
        ClientMsg::Watch {
            computer_id: "mac".into(),
        },
        31,
    );
    assert!(out.is_empty());
}

#[test]
fn commands_reach_the_daemon_and_the_answer_returns_to_the_asker_only() {
    let mut h = pair();
    h.join(3, SyncRole::Viewer, viewer_id("a"), 10);
    let cmd = ClientMsg::Command {
        id: "c1".into(),
        computer_id: "mac".into(),
        command: RemoteCommand::Stop {
            session_id: "s1".into(),
        },
    };
    let out = h.message(2, cmd.clone(), 11);
    assert_eq!(
        sends(&out, 1)[0],
        &ServerMsg::Command {
            id: "c1".into(),
            by: "a".into(),
            command: RemoteCommand::Stop {
                session_id: "s1".into()
            }
        }
    );
    let dup = h.message(2, cmd, 12);
    assert!(
        matches!(sends(&dup, 2)[0], ServerMsg::Error { code, .. } if code == "duplicate_command")
    );
    let out = h.message(
        1,
        ClientMsg::CommandResult {
            id: "c1".into(),
            ok: true,
            reason: None,
        },
        13,
    );
    assert!(matches!(
        sends(&out, 2)[0],
        ServerMsg::CommandResult { ok: true, .. }
    ));
    assert!(sends(&out, 3).is_empty(), "another viewer does not see it");
    // An unsolicited result goes nowhere.
    let out = h.message(
        1,
        ClientMsg::CommandResult {
            id: "zzz".into(),
            ok: true,
            reason: None,
        },
        14,
    );
    assert!(out.is_empty());
}

#[test]
fn a_command_to_an_offline_computer_is_refused_and_pending_ones_fail_when_it_drops() {
    let mut h = pair();
    h.message(
        2,
        ClientMsg::Command {
            id: "c1".into(),
            computer_id: "mac".into(),
            command: RemoteCommand::StopAll,
        },
        11,
    );
    let out = h.leave(1, 12);
    assert!(sends(&out, 2).iter().any(|m| matches!(
        m,
        ServerMsg::CommandResult { id, ok: false, .. } if id == "c1"
    )));
    let out = h.message(
        2,
        ClientMsg::Command {
            id: "c2".into(),
            computer_id: "mac".into(),
            command: RemoteCommand::StopAll,
        },
        13,
    );
    assert!(
        matches!(sends(&out, 2)[0], ServerMsg::Error { code, .. } if code == "computer_offline")
    );
}

#[test]
fn each_role_can_only_send_its_own_messages() {
    let mut h = pair();
    for (conn, msg) in [
        (
            1,
            ClientMsg::Watch {
                computer_id: "mac".into(),
            },
        ),
        (
            1,
            ClientMsg::Command {
                id: "c".into(),
                computer_id: "mac".into(),
                command: RemoteCommand::StopAll,
            },
        ),
        (2, snap(1, &[])),
        (
            2,
            ClientMsg::CommandResult {
                id: "c".into(),
                ok: true,
                reason: None,
            },
        ),
        (
            2,
            ClientMsg::Hello {
                v: 1,
                role: SyncRole::Viewer,
                token: "t".into(),
            },
        ),
    ] {
        let out = h.message(conn, msg, 5);
        assert_eq!(closes(&out), vec![(conn, close::FORBIDDEN)], "conn {conn}");
    }
}

#[test]
fn connection_and_watcher_caps() {
    let mut h = Hub::new(Limits {
        conns_per_user: 3,
        watchers_per_computer: 2,
        pending_per_viewer: 2,
    });
    h.join(1, SyncRole::Daemon, daemon_id("a", "mac"), 1);
    h.join(2, SyncRole::Viewer, viewer_id("a"), 1);
    h.join(3, SyncRole::Viewer, viewer_id("a"), 1);
    let out = h.join(4, SyncRole::Viewer, viewer_id("a"), 1);
    assert_eq!(closes(&out), vec![(4, close::LIMIT)]);
    // Another user is not affected by a's cap.
    assert!(closes(&h.join(5, SyncRole::Viewer, viewer_id("b"), 1)).is_empty());

    h.join(6, SyncRole::Viewer, viewer_id("b"), 1);
    // Watchers: a's two viewers fit, a third would not (b cannot watch a's computer at all).
    assert!(
        h.message(
            2,
            ClientMsg::Watch {
                computer_id: "mac".into()
            },
            2
        )
        .is_empty()
    );
    assert!(
        h.message(
            3,
            ClientMsg::Watch {
                computer_id: "mac".into()
            },
            2
        )
        .is_empty()
    );
    let mut tight = Hub::new(Limits {
        conns_per_user: 10,
        watchers_per_computer: 1,
        pending_per_viewer: 2,
    });
    tight.join(1, SyncRole::Daemon, daemon_id("a", "mac"), 1);
    tight.join(2, SyncRole::Viewer, viewer_id("a"), 1);
    tight.join(3, SyncRole::Viewer, viewer_id("a"), 1);
    tight.message(
        2,
        ClientMsg::Watch {
            computer_id: "mac".into(),
        },
        2,
    );
    let out = tight.message(
        3,
        ClientMsg::Watch {
            computer_id: "mac".into(),
        },
        2,
    );
    assert!(
        matches!(sends(&out, 3)[0], ServerMsg::Error { code, .. } if code == "too_many_watchers")
    );
    // Re-watching the same computer is not a new watcher.
    assert!(!matches!(
        tight
            .message(
                2,
                ClientMsg::Watch {
                    computer_id: "mac".into()
                },
                3
            )
            .first(),
        Some(Out::Send(_, ServerMsg::Error { .. }))
    ));
}

#[test]
fn pending_commands_per_viewer_are_capped() {
    let mut h = Hub::new(Limits {
        conns_per_user: 10,
        watchers_per_computer: 8,
        pending_per_viewer: 2,
    });
    h.join(1, SyncRole::Daemon, daemon_id("a", "mac"), 1);
    h.join(2, SyncRole::Viewer, viewer_id("a"), 1);
    let send = |h: &mut Hub, id: &str| {
        h.message(
            2,
            ClientMsg::Command {
                id: id.into(),
                computer_id: "mac".into(),
                command: RemoteCommand::StopAll,
            },
            2,
        )
    };
    assert!(matches!(
        sends(&send(&mut h, "c1"), 1)[0],
        ServerMsg::Command { .. }
    ));
    assert!(matches!(
        sends(&send(&mut h, "c2"), 1)[0],
        ServerMsg::Command { .. }
    ));
    let out = send(&mut h, "c3");
    assert!(
        matches!(sends(&out, 2)[0], ServerMsg::Error { code, .. } if code == "too_many_pending")
    );
}

#[test]
fn a_second_connection_for_a_device_replaces_the_first() {
    let mut h = pair();
    let out = h.join(9, SyncRole::Daemon, daemon_id("a", "mac"), 20);
    assert!(closes(&out).contains(&(1, close::REPLACED)));
    // The old connection's later leave must not mark the computer offline.
    let out = h.leave(1, 21);
    assert!(out.is_empty());
    let out = h.message(
        2,
        ClientMsg::Watch {
            computer_id: "mac".into(),
        },
        22,
    );
    assert!(
        sends(&out, 2).is_empty(),
        "nothing cached for the new connection yet"
    );
}

#[test]
fn kicking_a_device_closes_its_connections() {
    let mut h = pair();
    let out = h.kick_device("mac");
    assert_eq!(closes(&out), vec![(1, close::UNAUTHORIZED)]);
    assert!(h.kick_device("other").is_empty());
}

#[test]
fn a_daemon_without_a_device_is_refused() {
    let mut h = Hub::new(Limits::default());
    let out = h.join(1, SyncRole::Daemon, viewer_id("a"), 1);
    assert_eq!(closes(&out), vec![(1, close::FORBIDDEN)]);
    assert!(h.computers_of("a").is_empty());
}

fn approval(id: &str) -> RemoteApproval {
    RemoteApproval {
        id: id.into(),
        session_id: "s1".into(),
        agent: AgentKind::Claude,
        tool: "Bash".into(),
        action: "rm -rf build".into(),
        risk: Risk::High,
        can_allow: true,
        expires_at: 99,
    }
}

fn approvals(ids: &[&str]) -> ClientMsg {
    ClientMsg::Approvals {
        items: ids.iter().map(|i| approval(i)).collect(),
    }
}

#[test]
fn approvals_reach_watchers_and_a_late_viewer_gets_them_after_the_board() {
    let mut h = pair();
    h.message(1, snap(1, &["s1"]), 11);
    h.message(
        2,
        ClientMsg::Watch {
            computer_id: "mac".into(),
        },
        12,
    );
    let out = h.message(1, approvals(&["s1.a0"]), 13);
    match sends(&out, 2)[0] {
        ServerMsg::Approvals { computer_id, items } => {
            assert_eq!(computer_id, "mac");
            assert_eq!(items[0].id, "s1.a0");
        }
        other => panic!("{other:?}"),
    }
    h.join(3, SyncRole::Viewer, viewer_id("a"), 14);
    let out = h.message(
        3,
        ClientMsg::Watch {
            computer_id: "mac".into(),
        },
        15,
    );
    let msgs = sends(&out, 3);
    assert!(
        matches!(msgs[0], ServerMsg::Snapshot { .. }),
        "the board first"
    );
    assert!(matches!(msgs[1], ServerMsg::Approvals { items, .. } if items.len() == 1));
    // Answering the last one sends an empty list so viewers clear it.
    let out = h.message(1, approvals(&[]), 16);
    assert!(matches!(sends(&out, 2)[0], ServerMsg::Approvals { items, .. } if items.is_empty()));
}

#[test]
fn approvals_are_private_to_the_user_and_cleared_when_the_daemon_leaves() {
    let mut h = pair();
    h.join(5, SyncRole::Viewer, viewer_id("b"), 10);
    h.message(1, approvals(&["s1.a0"]), 11);
    let out = h.message(
        5,
        ClientMsg::Watch {
            computer_id: "mac".into(),
        },
        12,
    );
    assert!(
        sends(&out, 5)
            .iter()
            .all(|m| matches!(m, ServerMsg::Error { .. })),
        "user b sees nothing"
    );
    h.leave(1, 20);
    h.join(6, SyncRole::Daemon, daemon_id("a", "mac"), 30);
    let out = h.message(
        2,
        ClientMsg::Watch {
            computer_id: "mac".into(),
        },
        31,
    );
    assert!(
        sends(&out, 2)
            .iter()
            .all(|m| !matches!(m, ServerMsg::Approvals { .. })),
        "a stale approval would invite answering something that no longer exists"
    );
}

#[test]
fn only_a_daemon_may_report_approvals_and_they_are_clipped() {
    let mut h = pair();
    let out = h.message(2, approvals(&["x"]), 5);
    assert_eq!(closes(&out), vec![(2, close::FORBIDDEN)]);
    h.message(
        2,
        ClientMsg::Watch {
            computer_id: "mac".into(),
        },
        6,
    );
    let mut long = approval("s1.a1");
    long.action = "y".repeat(500);
    let out = h.message(1, ClientMsg::Approvals { items: vec![long] }, 7);
    match sends(&out, 2)[0] {
        ServerMsg::Approvals { items, .. } => {
            assert_eq!(
                items[0].action.chars().count(),
                rook_protocol::MAX_TEXT_CHARS
            );
        }
        other => panic!("{other:?}"),
    }
}

// ---- audit ----

fn audits(out: &[Out]) -> Vec<&AuditRecord> {
    out.iter()
        .filter_map(|o| match o {
            Out::Audit(r) => Some(r),
            _ => None,
        })
        .collect()
}

fn send_stop(h: &mut Hub, viewer: ConnId, id: &str, now: u64) -> Vec<Out> {
    h.message(
        viewer,
        ClientMsg::Command {
            id: id.into(),
            computer_id: "mac".into(),
            command: RemoteCommand::Stop {
                session_id: "s1".into(),
            },
        },
        now,
    )
}

fn answer(h: &mut Hub, id: &str, ok: bool, reason: Option<&str>, now: u64) -> Vec<Out> {
    h.message(
        1,
        ClientMsg::CommandResult {
            id: id.into(),
            ok,
            reason: reason.map(Into::into),
        },
        now,
    )
}

#[test]
fn an_answered_command_is_recorded_with_who_what_target_and_outcome() {
    let mut h = pair();
    let sent = send_stop(&mut h, 2, "c1", 11);
    assert!(
        audits(&sent).is_empty(),
        "nothing to record until it has an outcome"
    );
    let out = answer(&mut h, "c1", false, Some("no such session"), 12);
    assert_eq!(
        audits(&out),
        vec![&AuditRecord {
            user_id: "a".into(),
            computer_id: "mac".into(),
            command_id: "c1".into(),
            kind: "stop",
            target: Some("s1".into()),
            ok: false,
            reason: Some("no such session".into()),
        }]
    );
    // Recorded once: a repeated answer does nothing.
    assert!(answer(&mut h, "c1", true, None, 13).is_empty());
}

#[test]
fn a_command_whose_viewer_left_is_still_recorded_when_the_computer_answers() {
    let mut h = pair();
    send_stop(&mut h, 2, "c1", 11);
    h.leave(2, 12);
    let out = answer(&mut h, "c1", true, None, 13);
    assert!(sends(&out, 2).is_empty(), "nobody is left to tell");
    let rec = audits(&out);
    assert_eq!(rec.len(), 1);
    assert!(rec[0].ok && rec[0].command_id == "c1" && rec[0].user_id == "a");
}

#[test]
fn a_computer_going_offline_records_what_was_in_flight() {
    let mut h = pair();
    send_stop(&mut h, 2, "c1", 11);
    let out = h.leave(1, 12);
    let rec = audits(&out);
    assert_eq!(rec.len(), 1);
    assert!(!rec[0].ok);
    assert_eq!(rec[0].reason.as_deref(), Some("the computer went offline"));
}

#[test]
fn a_command_nobody_answers_expires_into_the_audit_on_the_next_command() {
    let mut h = pair();
    send_stop(&mut h, 2, "c1", 11);
    let out = send_stop(&mut h, 2, "c2", 11 + ANSWER_WITHIN_MS + 1);
    let rec = audits(&out);
    assert_eq!(rec.len(), 1);
    assert_eq!(rec[0].command_id, "c1");
    assert_eq!(
        rec[0].reason.as_deref(),
        Some("no answer from the computer")
    );
    // The expired id can be used again, and c2 is still waiting.
    assert!(sends(&out, 1).len() == 1);
}

#[test]
fn stop_all_is_recorded_without_a_target() {
    let mut h = pair();
    h.message(
        2,
        ClientMsg::Command {
            id: "c9".into(),
            computer_id: "mac".into(),
            command: RemoteCommand::StopAll,
        },
        11,
    );
    let out = answer(&mut h, "c9", true, None, 12);
    assert_eq!(audits(&out)[0].kind, "stop_all");
    assert_eq!(audits(&out)[0].target, None);
}

#[test]
fn connected_devices_lists_each_daemon_once_and_no_viewers() {
    let mut h = pair();
    h.join(3, SyncRole::Daemon, daemon_id("b", "pc"), 10);
    h.join(4, SyncRole::Viewer, viewer_id("b"), 10);
    assert_eq!(
        h.connected_devices(),
        vec!["mac".to_string(), "pc".to_string()]
    );
    h.leave(1, 11);
    assert_eq!(h.connected_devices(), vec!["pc".to_string()]);
}
