use rook_bench::attribute::{ProcInfo, attribute};

fn p(pid: u32, ppid: u32, name: &str, started_at: u64) -> ProcInfo {
    ProcInfo {
        pid,
        ppid,
        responsible_pid: None,
        name: name.into(),
        started_at,
        mem_bytes: 1,
    }
}

#[test]
fn linux_includes_whole_descendant_tree() {
    let procs = vec![
        p(1, 0, "init", 0),
        p(100, 1, "desktop", 10),
        p(101, 100, "WebKitWebProcess", 11),
        p(102, 100, "WebKitNetworkProcess", 11),
        p(103, 101, "helper", 12),
        p(200, 1, "unrelated", 5),
    ];
    assert_eq!(attribute(&procs, 100, 10, false), vec![100, 101, 102, 103]);
}

#[test]
fn macos_includes_processes_whose_responsible_pid_is_the_app() {
    let mut webcontent = p(301, 1, "com.apple.WebKit.WebContent", 11);
    webcontent.responsible_pid = Some(100);
    let mut other = p(302, 1, "com.apple.WebKit.WebContent", 11);
    other.responsible_pid = Some(999); // belongs to Safari
    let procs = vec![p(100, 1, "desktop", 10), webcontent, other];
    assert_eq!(attribute(&procs, 100, 10, true), vec![100, 301]);
}

#[test]
fn macos_heuristic_fallback_when_responsibility_is_unknown() {
    // No responsible pids available: take WebKit XPC processes started at/after the app launch.
    let procs = vec![
        p(100, 1, "desktop", 10),
        p(301, 1, "com.apple.WebKit.WebContent", 12),
        p(302, 1, "com.apple.WebKit.Networking", 11),
        p(303, 1, "com.apple.WebKit.WebContent", 3), // older: another app's
        p(304, 1, "com.apple.Safari", 12),           // not WebKit XPC
    ];
    assert_eq!(attribute(&procs, 100, 10, true), vec![100, 301, 302]);
}

#[test]
fn macos_app_launched_from_a_terminal_shares_its_responsible_pid_with_webkit() {
    // Observed on macOS 26: app (resp=terminal 692) and its WebKit XPCs (resp=692).
    let mut app = p(100, 50, "desktop", 10);
    app.responsible_pid = Some(692);
    let mut ours = p(301, 1, "com.apple.WebKit.WebContent", 11);
    ours.responsible_pid = Some(692);
    let mut older_same_terminal = p(302, 1, "com.apple.WebKit.WebContent", 2);
    older_same_terminal.responsible_pid = Some(692); // another app from the same terminal, started earlier
    let mut other_app = p(303, 1, "com.apple.WebKit.Networking", 12);
    other_app.responsible_pid = Some(7177); // e.g. Safari
    let mut unrelated_same_terminal = p(304, 1, "node", 12);
    unrelated_same_terminal.responsible_pid = Some(692); // not WebKit
    let procs = vec![
        app,
        ours,
        older_same_terminal,
        other_app,
        unrelated_same_terminal,
    ];
    assert_eq!(attribute(&procs, 100, 10, true), vec![100, 301]);
}

#[test]
fn heuristic_is_not_used_when_responsibility_data_exists() {
    let mut owned = p(301, 1, "com.apple.WebKit.WebContent", 12);
    owned.responsible_pid = Some(100);
    let mut foreign = p(302, 1, "com.apple.WebKit.WebContent", 12);
    foreign.responsible_pid = Some(555);
    let procs = vec![p(100, 1, "desktop", 10), owned, foreign];
    assert_eq!(attribute(&procs, 100, 10, true), vec![100, 301]);
}

#[test]
fn missing_app_pid_yields_nothing() {
    assert!(attribute(&[p(1, 0, "init", 0)], 100, 10, false).is_empty());
}
