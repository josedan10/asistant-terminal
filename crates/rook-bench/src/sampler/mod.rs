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
