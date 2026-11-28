use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::Parser;
use rook_bench::attribute::attribute;
use rook_bench::budgets::Budgets;
use rook_bench::gate::{GateResult, gate};
use rook_bench::report::summarize;
use rook_bench::sampler::Sampler;

const READY_PREFIX: &str = "ROOK_READY";

/// Measure the idle memory of the Rook desktop app (incl. WebView processes).
#[derive(Parser, Debug)]
#[command(name = "rook-bench", version, about)]
struct Cli {
    /// Path to the app binary to launch.
    #[arg(long)]
    app: PathBuf,
    /// Budgets file (per-OS idle_mb + gate mode).
    #[arg(long, default_value = "bench/budgets.toml")]
    budgets: String,
    /// Where to write report-<os>-<sha>.json.
    #[arg(long, default_value = "bench/out")]
    out_dir: PathBuf,
    /// Wait after the ready signal before sampling.
    #[arg(long, default_value_t = 5)]
    settle_secs: u64,
    /// Sampling duration.
    #[arg(long, default_value_t = 10)]
    sample_secs: u64,
    /// Sampling interval.
    #[arg(long, default_value_t = 250)]
    interval_ms: u64,
    /// Max wait for the app's ROOK_READY line.
    #[arg(long, default_value_t = 30)]
    ready_timeout_secs: u64,
    /// Extra arguments passed to the app (after `--`).
    #[arg(last = true)]
    app_args: Vec<String>,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(GateResult::Fail(msg)) => {
            eprintln!("✗ {msg}");
            ExitCode::from(1)
        }
        Ok(GateResult::Warn(msg)) => {
            eprintln!("! {msg} (report-only on this OS)");
            ExitCode::SUCCESS
        }
        Ok(GateResult::Pass) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn git_sha() -> String {
    if let Ok(sha) = std::env::var("GITHUB_SHA") {
        return sha.chars().take(12).collect();
    }
    Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".into())
}

/// Stops the app and everything in its process group.
struct AppGuard(Child);
impl Drop for AppGuard {
    fn drop(&mut self) {
        let pgid = self.0.id();
        let _ = Command::new("kill")
            .args(["-TERM", &format!("-{pgid}")])
            .status();
        std::thread::sleep(Duration::from_millis(200));
        let _ = Command::new("kill")
            .args(["-KILL", &format!("-{pgid}")])
            .stderr(Stdio::null())
            .status();
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn(cli: &Cli) -> Result<AppGuard> {
    let mut cmd = Command::new(&cli.app);
    cmd.args(&cli.app_args)
        .env("ROOK_BENCH", "1")
        .stdout(Stdio::piped())
        .stdin(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let child = cmd
        .spawn()
        .with_context(|| format!("failed to launch {}", cli.app.display()))?;
    Ok(AppGuard(child))
}

fn wait_ready(app: &mut AppGuard, timeout: Duration) -> Result<()> {
    let stdout = app.0.stdout.take().context("app stdout not captured")?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.starts_with(READY_PREFIX) {
                let _ = tx.send(());
                return;
            }
        }
    });
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if rx.recv_timeout(Duration::from_millis(50)).is_ok() {
            return Ok(());
        }
        if let Some(status) = app.0.try_wait()? {
            bail!("app exited ({status}) before printing {READY_PREFIX}");
        }
    }
    bail!(
        "app did not print {READY_PREFIX} within {}s",
        timeout.as_secs()
    )
}

fn run(cli: Cli) -> Result<GateResult> {
    let os = std::env::consts::OS;
    let budgets = Budgets::load(&cli.budgets)?;
    let budget = budgets.for_os(os)?;
    let mut sampler = Sampler::new()?;

    let launched_at = now_secs().saturating_sub(1);
    let mut app = spawn(&cli)?;
    let app_pid = app.0.id();
    wait_ready(&mut app, Duration::from_secs(cli.ready_timeout_secs))?;
    std::thread::sleep(Duration::from_secs(cli.settle_secs));

    let mut ticks: Vec<BTreeMap<u32, (String, u64)>> = Vec::new();
    let end = Instant::now() + Duration::from_secs(cli.sample_secs);
    loop {
        let procs = sampler.snapshot();
        let owned = attribute(&procs, app_pid, launched_at, cfg!(target_os = "macos"));
        if owned.is_empty() {
            bail!("app process {app_pid} disappeared during sampling");
        }
        ticks.push(
            procs
                .into_iter()
                .filter(|p| owned.contains(&p.pid))
                .map(|p| (p.pid, (p.name, p.mem_bytes)))
                .collect(),
        );
        if Instant::now() >= end {
            break;
        }
        std::thread::sleep(Duration::from_millis(cli.interval_ms));
    }
    drop(app);

    let mut report = summarize(&ticks);
    let result = gate(
        report.total_p50_mb * 1024.0 * 1024.0,
        budget.idle_mb,
        budget.mode(),
    );
    report.os = os.into();
    report.method = Sampler::method().into();
    report.git_sha = git_sha();
    report.budget_mb = budget.idle_mb;
    report.gate = result.label().into();

    std::fs::create_dir_all(&cli.out_dir)?;
    let path = cli
        .out_dir
        .join(format!("report-{os}-{}.json", report.git_sha));
    std::fs::write(&path, serde_json::to_string_pretty(&report)?)?;
    println!(
        "{os}: idle p50 {:.1} MB (max {:.1}) across {} processes, budget {} MB → {} [{}]",
        report.total_p50_mb,
        report.total_max_mb,
        report.processes.len(),
        budget.idle_mb,
        report.gate,
        path.display()
    );
    Ok(result)
}
