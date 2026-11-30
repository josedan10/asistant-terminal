//! Measure `rookd` RSS idle and with N idle PTY sessions, gated by `bench/rookd.toml` (R17).

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::Parser;
use rook_bench::daemon::{DaemonBudget, evaluate, median};
use rook_bench::gate::GateResult;
use rook_client::client::Client;
use rook_client::paths::Paths;
use serde_json::json;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

#[derive(Parser, Debug)]
#[command(name = "rookd-bench", version, about)]
struct Cli {
    /// Path to the rookd binary (release build).
    #[arg(long)]
    rookd: PathBuf,
    #[arg(long, default_value = "bench/rookd.toml")]
    budget: String,
    #[arg(long, default_value = "bench/out")]
    out_dir: PathBuf,
    /// Idle PTY sessions to open for the per-session measurement.
    #[arg(long, default_value_t = 10)]
    sessions: u32,
    #[arg(long, default_value_t = 3)]
    settle_secs: u64,
    #[arg(long, default_value_t = 5)]
    sample_secs: u64,
}

/// Stops the daemon (gracefully, so its sessions are cleaned up) and removes the temp home.
struct Daemon {
    child: Child,
    rookd: PathBuf,
    home: PathBuf,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = Command::new(&self.rookd)
            .arg("stop")
            .env("ROOK_HOME", &self.home)
            .stdout(Stdio::null())
            .status();
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// A short private home (macOS sockets must fit in 103 bytes).
fn temp_home() -> Result<PathBuf> {
    let base = if Path::new("/tmp").is_dir() {
        PathBuf::from("/tmp")
    } else {
        std::env::temp_dir()
    };
    let home = base.join(format!("rkb{}", std::process::id()));
    std::fs::create_dir(&home).with_context(|| format!("creating {}", home.display()))?;
    std::fs::write(
        home.join("policy.json"),
        r#"{"rules":[{"command":"sh","decision":"allow"}]}"#,
    )?;
    Ok(home)
}

fn rss(sys: &mut System, pid: u32) -> Result<u64> {
    let pid = Pid::from_u32(pid);
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_memory(),
    );
    Ok(sys.process(pid).context("rookd exited")?.memory())
}

fn sample(sys: &mut System, pid: u32, settle: u64, secs: u64) -> Result<u64> {
    std::thread::sleep(Duration::from_secs(settle));
    let end = Instant::now() + Duration::from_secs(secs);
    let mut v = Vec::new();
    while Instant::now() < end {
        v.push(rss(sys, pid)?);
        std::thread::sleep(Duration::from_millis(250));
    }
    Ok(median(&v))
}

fn run(cli: &Cli) -> Result<GateResult> {
    let budget = DaemonBudget::load(&cli.budget)?;
    let home = temp_home()?;
    let child = Command::new(&cli.rookd)
        .arg("run")
        .env("ROOK_HOME", &home)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("launching {}", cli.rookd.display()))?;
    let pid = child.id();
    let _daemon = Daemon {
        child,
        rookd: cli.rookd.clone(),
        home: home.clone(),
    };

    let socket = Paths::new(&home).socket();
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut client = loop {
        match Client::connect_hello(&socket) {
            Ok(c) => break c,
            Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => bail!("rookd did not become ready: {e}"),
        }
    };
    let mut sys = System::new().context("process table")?;
    let idle = sample(&mut sys, pid, cli.settle_secs, cli.sample_secs)?;
    let cwd = home.canonicalize()?;
    for _ in 0..cli.sessions {
        client
            .call(
                "sessions.start",
                json!({ "agent": "generic", "command": ["sh", "-c", "read x"], "cwd": cwd }),
            )
            .context("starting an idle session")?;
    }
    let with = sample(&mut sys, pid, cli.settle_secs, cli.sample_secs)?;
    let (report, result) = evaluate(idle, with, cli.sessions, &budget);
    std::fs::create_dir_all(&cli.out_dir)?;
    let path = cli.out_dir.join(format!("rookd-{}.json", report.os));
    std::fs::write(&path, serde_json::to_string_pretty(&report)?)?;
    println!(
        "{}: rookd idle {:.1} MB, +{:.2} MB per session ({} sessions) → budget {} MB / {} MB [{}]",
        report.os,
        report.idle_mb,
        report.per_session_mb,
        report.sessions,
        budget.idle_mb,
        budget.per_session_mb,
        report.gate
    );
    Ok(result)
}

fn main() -> ExitCode {
    match run(&Cli::parse()) {
        Ok(GateResult::Pass) => ExitCode::SUCCESS,
        Ok(GateResult::Warn(m)) => {
            eprintln!("! {m} (report-only)");
            ExitCode::SUCCESS
        }
        Ok(GateResult::Fail(m)) => {
            eprintln!("✗ {m}");
            ExitCode::from(1)
        }
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}
