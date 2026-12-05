//! Measure `rookd` RSS idle and with N idle PTY sessions, gated by `bench/rookd.toml` (R17).

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clap::Parser;
use rook_bench::daemon::{DaemonBudget, evaluate_as, median};
use rook_bench::gate::GateResult;
use rook_bench::harness::{Daemon, start_shell};
use rook_bench::relay::BenchRelay;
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
    /// Measure with sync turned on and connected to a relay on this computer (needs a system
    /// keychain; budget from `[rookd_sync]`). The device token is removed from it afterwards.
    #[arg(long)]
    sync: bool,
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

/// Turn sync on against `relay` and wait until the daemon reports it is connected.
fn enable_sync(client: &mut rook_client::client::Client, relay: &BenchRelay) -> Result<()> {
    client
        .call(
            "sync.enable",
            json!({ "relayUrl": relay.url(), "token": relay.token() }),
        )
        .context("turning sync on (this needs the system keychain)")?;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let status = client.call("sync.status", json!({}))?;
        match status["state"].as_str() {
            Some("online") => return Ok(()),
            _ if Instant::now() > deadline => anyhow::bail!(
                "sync did not come online: {}",
                status["lastError"].as_str().unwrap_or("no reason given")
            ),
            _ => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

fn run(cli: &Cli) -> Result<GateResult> {
    let budget = if cli.sync {
        DaemonBudget::load_sync(&cli.budget)?
    } else {
        DaemonBudget::load(&cli.budget)?
    };
    let (daemon, mut client) = Daemon::start(&cli.rookd)?;
    let pid = daemon.pid();
    let home_path = daemon.home().to_path_buf();
    // Kept alive for the whole measurement.
    let relay = if cli.sync {
        let r = BenchRelay::start()?;
        enable_sync(&mut client, &r)?;
        Some(r)
    } else {
        None
    };
    let measured = (|| -> Result<(u64, u64)> {
        let mut sys = System::new().context("process table")?;
        let idle = sample(&mut sys, pid, cli.settle_secs, cli.sample_secs)?;
        for _ in 0..cli.sessions {
            start_shell(&mut client, &home_path, "read x")?;
        }
        let with = sample(&mut sys, pid, cli.settle_secs, cli.sample_secs)?;
        Ok((idle, with))
    })();
    if relay.is_some() {
        // Leave nothing behind in the keychain, whatever happened.
        let _ = client.call("sync.disable", json!({}));
    }
    let (idle, with) = measured?;
    let (report, result) = evaluate_as(idle, with, cli.sessions, &budget, cli.sync);
    std::fs::create_dir_all(&cli.out_dir)?;
    let name = if cli.sync {
        format!("rookd-sync-{}.json", report.os)
    } else {
        format!("rookd-{}.json", report.os)
    };
    std::fs::write(
        cli.out_dir.join(name),
        serde_json::to_string_pretty(&report)?,
    )?;
    println!(
        "{}: rookd{} idle {:.1} MB, +{:.2} MB per session ({} sessions) → budget {} MB / {} MB [{}]",
        report.os,
        if cli.sync { " (sync on)" } else { "" },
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
