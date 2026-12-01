//! Measure `rookd` RSS idle and with N idle PTY sessions, gated by `bench/rookd.toml` (R17).

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clap::Parser;
use rook_bench::daemon::{DaemonBudget, evaluate, median};
use rook_bench::gate::GateResult;
use rook_bench::harness::{Daemon, start_shell};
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
    let (daemon, mut client) = Daemon::start(&cli.rookd)?;
    let pid = daemon.pid();
    let home_path = daemon.home().to_path_buf();
    let mut sys = System::new().context("process table")?;
    let idle = sample(&mut sys, pid, cli.settle_secs, cli.sample_secs)?;
    for _ in 0..cli.sessions {
        start_shell(&mut client, &home_path, "read x")?;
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
