use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::Parser;
use rook_bench::attribute::attribute;
use rook_bench::budgets::Budgets;
use rook_bench::frames::{self, FrameStats};
use rook_bench::gate::{GateMode, GateResult, gate, gate_named};
use rook_bench::harness::{Daemon, start_shell};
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
    /// Load scenario (R11): launch a private rookd from this binary, run `--sessions` streaming
    /// sessions, open one terminal in the app, and gate against the OS's `loaded_mb`.
    #[arg(long)]
    rookd: Option<PathBuf>,
    /// Streaming sessions for the load scenario.
    #[arg(long, default_value_t = 10)]
    sessions: u32,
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

fn spawn(cli: &Cli, load_home: Option<&std::path::Path>) -> Result<AppGuard> {
    let mut cmd = Command::new(&cli.app);
    cmd.args(&cli.app_args).env("ROOK_BENCH", "1");
    if let Some(home) = load_home {
        cmd.env("ROOK_HOME", home).env("ROOK_BENCH_LOAD", "1");
    }
    cmd.stdout(Stdio::piped()).stdin(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let child = cmd
        .spawn()
        .with_context(|| format!("failed to launch {}", cli.app.display()))?;
    Ok(AppGuard(child))
}

type Frames = Arc<Mutex<Option<FrameStats>>>;

fn wait_ready(app: &mut AppGuard, timeout: Duration, frames: Frames) -> Result<()> {
    let stdout = app.0.stdout.take().context("app stdout not captured")?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.starts_with(READY_PREFIX) {
                let _ = tx.send(());
            } else if let Some(stats) = frames::parse_line(&line) {
                *frames.lock().unwrap_or_else(|e| e.into_inner()) = Some(stats);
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

type Ticks = Vec<BTreeMap<u32, (String, u64)>>;

/// Sample the app's process tree for `secs`.
fn sample_phase(
    sampler: &mut Sampler,
    app_pid: u32,
    launched_at: u64,
    secs: u64,
    interval_ms: u64,
) -> Result<Ticks> {
    let mut ticks: Ticks = Vec::new();
    let end = Instant::now() + Duration::from_secs(secs);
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
            return Ok(ticks);
        }
        std::thread::sleep(Duration::from_millis(interval_ms));
    }
}

/// Opens streaming sessions that print a line every 50 ms until stopped with the daemon.
const STREAM: &str = "i=0; while :; do printf 'streaming line %s ................................\\n' \"$i\"; i=$((i+1)); sleep 0.05; done";

fn run(cli: Cli) -> Result<GateResult> {
    let os = std::env::consts::OS;
    let budgets = Budgets::load(&cli.budgets)?;
    let budget = budgets.for_os(os)?;
    let loaded_budget = match (&cli.rookd, budget.loaded_mb) {
        (Some(_), None) => bail!("no loaded_mb for \"{os}\" in {}", cli.budgets),
        (_, mb) => mb,
    };
    let mut sampler = Sampler::new()?;

    // The load scenario runs the app against its own rookd, so the board has real sessions.
    let mut daemon = None;
    if let Some(rookd) = &cli.rookd {
        daemon = Some(Daemon::start(rookd)?);
    }
    let launched_at = now_secs().saturating_sub(1);
    let mut app = spawn(&cli, daemon.as_ref().map(|(d, _)| d.home()))?;
    let app_pid = app.0.id();
    let frames: Frames = Arc::default();
    wait_ready(
        &mut app,
        Duration::from_secs(cli.ready_timeout_secs),
        frames.clone(),
    )?;
    std::thread::sleep(Duration::from_secs(cli.settle_secs));

    let idle = sample_phase(
        &mut sampler,
        app_pid,
        launched_at,
        cli.sample_secs,
        cli.interval_ms,
    )?;
    let mut report = summarize(&idle);
    let mut result = gate(
        report.total_p50_mb * 1024.0 * 1024.0,
        budget.idle_mb,
        budget.mode(),
    );
    report.budget_mb = budget.idle_mb;

    if let (Some((d, client)), Some(loaded_mb)) = (daemon.as_mut(), loaded_budget) {
        let home = d.home().to_path_buf();
        for _ in 0..cli.sessions {
            start_shell(client, &home, STREAM)?;
        }
        // Let the board fill, the terminal open and the streams reach a steady state.
        std::thread::sleep(Duration::from_secs(cli.settle_secs));
        *frames.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let loaded = sample_phase(
            &mut sampler,
            app_pid,
            launched_at,
            cli.sample_secs,
            cli.interval_ms,
        )?;
        let idle_mb = report.total_p50_mb;
        report = summarize(&loaded);
        report.scenario = "loaded".into();
        report.sessions = cli.sessions;
        report.budget_mb = loaded_mb;
        report.per_session_mb = Some(
            (((report.total_p50_mb - idle_mb).max(0.0) / f64::from(cli.sessions.max(1))) * 100.0)
                .round()
                / 100.0,
        );
        let stats = *frames.lock().unwrap_or_else(|e| e.into_inner());
        report.frame_p50_ms = stats.map(|s| s.p50_ms);
        report.frame_p95_ms = stats.map(|s| s.p95_ms);
        let mode = if budget.gate {
            GateMode::Enforce
        } else {
            GateMode::ReportOnly
        };
        result = gate_named(
            "loaded",
            report.total_p50_mb * 1024.0 * 1024.0,
            loaded_mb,
            mode,
        );
    }
    drop(app);
    drop(daemon);

    report.os = os.into();
    report.method = Sampler::method().into();
    report.git_sha = git_sha();
    report.gate = result.label().into();

    std::fs::create_dir_all(&cli.out_dir)?;
    let name = if report.scenario == "loaded" {
        format!("report-{os}-{}-loaded.json", report.git_sha)
    } else {
        format!("report-{os}-{}.json", report.git_sha)
    };
    let path = cli.out_dir.join(name);
    std::fs::write(&path, serde_json::to_string_pretty(&report)?)?;
    println!(
        "{os}: {} p50 {:.1} MB (max {:.1}) across {} processes, budget {} MB → {} [{}]",
        report.scenario,
        report.total_p50_mb,
        report.total_max_mb,
        report.processes.len(),
        report.budget_mb,
        report.gate,
        path.display()
    );
    if report.scenario == "loaded" {
        println!(
            "{} sessions: +{:.2} MB per session; frame p50 {} ms, p95 {} ms (target < 16 ms, report-only)",
            report.sessions,
            report.per_session_mb.unwrap_or(0.0),
            report.frame_p50_ms.map_or("n/a".into(), |v| v.to_string()),
            report.frame_p95_ms.map_or("n/a".into(), |v| v.to_string()),
        );
    }
    Ok(result)
}
