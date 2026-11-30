//! Decide which processes belong to the app under test.

/// A process snapshot. `started_at` is in seconds since the epoch.
#[derive(Clone, Debug, PartialEq)]
pub struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    /// macOS "responsible" process (owner of XPC services such as WebKit's).
    pub responsible_pid: Option<u32>,
    pub name: String,
    pub started_at: u64,
    pub mem_bytes: u64,
}

const WEBKIT_XPC_PREFIX: &str = "com.apple.WebKit.";

/// Returns the sorted pids attributed to `app_pid`:
/// - always the app and all descendants (Linux: WebKitGTK processes are children);
/// - on macOS, WebKit runs as XPC services parented by launchd, so also include
///   processes whose responsible pid is the app; if no responsibility data is
///   available at all, fall back to WebKit XPC processes started at/after launch.
pub fn attribute(procs: &[ProcInfo], app_pid: u32, launched_at: u64, macos: bool) -> Vec<u32> {
    if !procs.iter().any(|p| p.pid == app_pid) {
        return Vec::new();
    }
    let mut owned = vec![app_pid];
    let mut frontier = vec![app_pid];
    while let Some(parent) = frontier.pop() {
        let children: Vec<u32> = procs
            .iter()
            .filter(|p| p.ppid == parent && !owned.contains(&p.pid))
            .map(|p| p.pid)
            .collect();
        owned.extend(&children);
        frontier.extend(children);
    }

    if macos {
        // WebKit runs as XPC services parented by launchd. They are "ours" when started at/after
        // launch and attributed to the app, or to the app's own responsible process (when the
        // app is launched from a terminal, the terminal is responsible for both). If no
        // responsibility data exists at all, fall back to the name + start-time heuristic.
        let app_resp = procs
            .iter()
            .find(|p| p.pid == app_pid)
            .and_then(|p| p.responsible_pid);
        let has_responsibility = procs
            .iter()
            .any(|p| p.responsible_pid.is_some() && p.pid != app_pid);
        let mut extra = Vec::new();
        for p in procs.iter().filter(|p| !owned.contains(&p.pid)) {
            let webkit_since_launch =
                p.name.starts_with(WEBKIT_XPC_PREFIX) && p.started_at >= launched_at;
            let belongs = if p.responsible_pid == Some(app_pid) {
                true
            } else if has_responsibility {
                webkit_since_launch && p.responsible_pid.is_some() && p.responsible_pid == app_resp
            } else {
                webkit_since_launch
            };
            if belongs {
                extra.push(p.pid);
            }
        }
        owned.extend(extra);
    }
    owned.sort_unstable();
    owned
}
