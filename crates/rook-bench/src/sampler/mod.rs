//! Platform memory samplers.

use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, RefreshKind, System};

use crate::attribute::ProcInfo;

#[cfg(target_os = "macos")]
mod macos;

/// Parse the `Pss:` line (kB) of `/proc/<pid>/smaps_rollup`, in bytes.
pub fn parse_smaps_rollup(text: &str) -> Option<u64> {
    let line = text.lines().find(|l| l.starts_with("Pss:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

/// Snapshots all processes with the best per-process memory metric available.
pub struct Sampler {
    sys: System,
}

impl Sampler {
    pub fn new() -> anyhow::Result<Self> {
        let sys = System::new_with_specifics(
            RefreshKind::nothing().with_processes(ProcessRefreshKind::nothing().with_memory()),
        )?;
        Ok(Sampler { sys })
    }

    /// Name of the measurement method used on this OS.
    pub fn method() -> &'static str {
        if cfg!(target_os = "linux") {
            "pss (smaps_rollup), rss fallback"
        } else if cfg!(target_os = "macos") {
            "phys_footprint + responsible-pid attribution"
        } else {
            "rss"
        }
    }

    pub fn snapshot(&mut self) -> Vec<ProcInfo> {
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_memory(),
        );
        self.sys
            .processes()
            .values()
            // Linux exposes threads as tasks with the process's memory; count processes only.
            .filter(|p| p.thread_kind().is_none())
            .map(|p| {
                let pid = p.pid().as_u32();
                ProcInfo {
                    pid,
                    ppid: p.parent().map(|pp| pp.as_u32()).unwrap_or(0),
                    responsible_pid: responsible_pid(pid),
                    name: p.name().to_string_lossy().into_owned(),
                    started_at: p.start_time(),
                    mem_bytes: memory_bytes(pid).unwrap_or_else(|| p.memory()),
                }
            })
            .collect()
    }
}

#[cfg(target_os = "linux")]
fn memory_bytes(pid: u32) -> Option<u64> {
    std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup"))
        .ok()
        .and_then(|t| parse_smaps_rollup(&t))
}

#[cfg(target_os = "macos")]
fn memory_bytes(pid: u32) -> Option<u64> {
    macos::phys_footprint(pid)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn memory_bytes(_pid: u32) -> Option<u64> {
    None
}

#[cfg(target_os = "macos")]
fn responsible_pid(pid: u32) -> Option<u32> {
    macos::responsible_pid(pid)
}

#[cfg(not(target_os = "macos"))]
fn responsible_pid(_pid: u32) -> Option<u32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Linux lists threads as tasks; each reports the whole process's memory,
    /// so counting them would multiply the total (found: 13.9 GB "across 105 processes").
    #[cfg(target_os = "linux")]
    #[test]
    fn snapshot_excludes_threads() {
        let me = std::process::id();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let threads: Vec<_> = (0..3)
            .map(|_| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                })
            })
            .collect();
        let procs = Sampler::new().unwrap().snapshot();
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        threads.into_iter().for_each(|t| t.join().unwrap());
        let mine: Vec<_> = procs
            .iter()
            .filter(|p| p.ppid == me)
            .map(|p| p.pid)
            .collect();
        assert!(
            mine.is_empty(),
            "threads were listed as child processes: {mine:?}"
        );
    }

    #[test]
    fn snapshot_contains_current_process_with_memory() {
        let me = std::process::id();
        let procs = Sampler::new().unwrap().snapshot();
        let p = procs
            .iter()
            .find(|p| p.pid == me)
            .expect("current process listed");
        assert!(p.mem_bytes > 0);
    }
}
