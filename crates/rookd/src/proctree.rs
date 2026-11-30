//! A session's process tree: stop escalation (R8) and resource sampling (R11).
//!
//! Membership = the root's descendants (by parent pid) ∪ every process in the root's Unix session
//! (the PTY child is a session leader, so orphans re-parented to init are still found). Each
//! member is identified by (pid, start time) so a recycled pid is never signalled.

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use serde::Serialize;
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, Signal, System};

/// (pid, start time)
pub type Member = (u32, u64);

fn refresh_all(sys: &mut System, kind: ProcessRefreshKind) {
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
}

fn live(p: &sysinfo::Process) -> bool {
    p.thread_kind().is_none() && !matches!(p.status(), ProcessStatus::Zombie | ProcessStatus::Dead)
}

/// The members of `root`'s tree in an already refreshed `sys` (never includes this process).
pub fn members(sys: &System, root: u32) -> BTreeSet<Member> {
    let me = std::process::id();
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut out = BTreeSet::new();
    for (pid, p) in sys.processes() {
        if !live(p) || pid.as_u32() == me {
            continue;
        }
        if let Some(parent) = p.parent() {
            children
                .entry(parent.as_u32())
                .or_default()
                .push(pid.as_u32());
        }
        if p.session_id().map(Pid::as_u32) == Some(root) {
            out.insert((pid.as_u32(), p.start_time()));
        }
    }
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        if pid == me {
            continue;
        }
        if let Some(p) = sys.process(Pid::from_u32(pid)).filter(|p| live(p)) {
            out.insert((pid, p.start_time()));
        }
        stack.extend(children.get(&pid).into_iter().flatten());
    }
    out
}

fn alive(sys: &System, set: &BTreeSet<Member>) -> BTreeSet<Member> {
    set.iter()
        .copied()
        .filter(|(pid, start)| {
            sys.process(Pid::from_u32(*pid))
                .is_some_and(|p| live(p) && p.start_time() == *start)
        })
        .collect()
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StopLevel {
    /// Nothing was running any more.
    AlreadyExited,
    Interrupt,
    Terminate,
    Kill,
}

#[derive(Clone, Copy, Debug)]
pub struct Grace {
    pub interrupt: Duration,
    pub terminate: Duration,
    pub kill: Duration,
}

impl Default for Grace {
    fn default() -> Self {
        Self {
            interrupt: Duration::from_secs(2),
            terminate: Duration::from_secs(2),
            kill: Duration::from_secs(2),
        }
    }
}

/// Send `signal` (a `kill -s` name) to the process group led by `root`. Session roots always
/// lead their own group, so this reaches processes that left the descendant tree (double
/// forks) but kept the group. Never targets this daemon's own group or init.
pub fn signal_group(root: u32, signal: &str) {
    if root <= 1 || root == std::process::id() {
        return;
    }
    let _ = std::process::Command::new("kill")
        .args(["-s", signal, "--", &format!("-{root}")])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// SIGINT → SIGTERM → SIGKILL the whole tree (and its process group), waiting `grace` after
/// each step. Blocking. Returns the step that emptied the tree. Anything left in the group
/// afterwards is an orphan of a finished session and gets SIGKILL.
pub fn stop_tree(root: u32, grace: Grace) -> Result<StopLevel, sysinfo::Error> {
    let level = escalate(root, grace);
    signal_group(root, "KILL");
    level
}

fn escalate(root: u32, grace: Grace) -> Result<StopLevel, sysinfo::Error> {
    let kind = ProcessRefreshKind::nothing();
    let mut sys = System::new()?;
    refresh_all(&mut sys, kind);
    let mut known = members(&sys, root);
    if known.is_empty() {
        return Ok(StopLevel::AlreadyExited);
    }
    let steps = [
        (
            Signal::Interrupt,
            "INT",
            grace.interrupt,
            StopLevel::Interrupt,
        ),
        (Signal::Term, "TERM", grace.terminate, StopLevel::Terminate),
        (Signal::Kill, "KILL", grace.kill, StopLevel::Kill),
    ];
    for (signal, group_signal, wait, level) in steps {
        refresh_all(&mut sys, kind);
        known.extend(members(&sys, root)); // pick up processes spawned meanwhile
        let targets = alive(&sys, &known);
        if targets.is_empty() {
            return Ok(level);
        }
        for (pid, _) in &targets {
            if let Some(p) = sys.process(Pid::from_u32(*pid)) {
                let _ = p.kill_with(signal);
            }
        }
        signal_group(root, group_signal);
        let deadline = Instant::now() + wait;
        loop {
            std::thread::sleep(Duration::from_millis(25));
            refresh_all(&mut sys, kind);
            if alive(&sys, &known).is_empty() {
                return Ok(level);
            }
            if Instant::now() >= deadline {
                break;
            }
        }
    }
    tracing::warn!(root, "process tree survived SIGKILL");
    Ok(StopLevel::Kill)
}

#[derive(Serialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TreeUsage {
    pub processes: usize,
    pub rss_bytes: u64,
    pub cpu_pct: f32,
}

/// Samples RSS and CPU per tree. CPU needs two samples, so the first one reports 0.
#[derive(Default)]
pub struct Sampler {
    sys: Option<System>,
}

impl Sampler {
    pub fn sample(&mut self, roots: &[u32]) -> HashMap<u32, TreeUsage> {
        if roots.is_empty() {
            self.sys = None; // free the process table while idle
            return HashMap::new();
        }
        if self.sys.is_none() {
            self.sys = System::new()
                .inspect_err(|e| tracing::warn!(error = %e, "resource sampling unavailable"))
                .ok();
        }
        let Some(sys) = self.sys.as_mut() else {
            return HashMap::new();
        };
        refresh_all(sys, ProcessRefreshKind::nothing().with_memory().with_cpu());
        let sys = &*sys;
        roots
            .iter()
            .map(|&root| {
                let mut u = TreeUsage::default();
                for (pid, _) in members(sys, root) {
                    if let Some(p) = sys.process(Pid::from_u32(pid)) {
                        u.processes += 1;
                        u.rss_bytes += p.memory();
                        u.cpu_pct += p.cpu_usage();
                    }
                }
                (root, u)
            })
            .collect()
    }
}
