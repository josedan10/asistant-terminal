//! End-to-end runs of the bench binary against tiny shell "apps".
use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;

use assert_cmd::Command;

/// A securely created, uniquely named temp dir (removed on drop).
struct Tmp(PathBuf, #[allow(dead_code)] tempfile::TempDir);
impl Tmp {
    fn new(tag: &str) -> Self {
        let dir = tempfile::Builder::new()
            .prefix(&format!("rook-bench-{tag}-"))
            .tempdir()
            .unwrap();
        Tmp(dir.path().to_path_buf(), dir)
    }
    fn budgets(&self, idle_mb: f64, gate: bool) -> PathBuf {
        let path = self.0.join("budgets.toml");
        let os = std::env::consts::OS;
        std::fs::write(
            &path,
            format!("[{os}]\nidle_mb = {idle_mb}\ngate = {gate}\nreason = \"test\"\n"),
        )
        .unwrap();
        path
    }
    fn reports(&self) -> Vec<PathBuf> {
        let out = self.0.join("out");
        std::fs::read_dir(&out)
            .map(|d| d.map(|e| e.unwrap().path()).collect())
            .unwrap_or_default()
    }
}

fn bench(tmp: &Tmp, budgets: &Path, script: &str, extra: &[&str]) -> assert_cmd::assert::Assert {
    let mut cmd = Command::cargo_bin("rook-bench").unwrap();
    cmd.args(["--app", "/bin/sh", "--budgets"])
        .arg(budgets)
        .arg("--out-dir")
        .arg(tmp.0.join("out"))
        .args([
            "--settle-secs",
            "0",
            "--sample-secs",
            "1",
            "--interval-ms",
            "100",
        ])
        .args(if extra.contains(&"--ready-timeout-secs") {
            &[][..]
        } else {
            &["--ready-timeout-secs", "5"][..]
        })
        .args(extra)
        .args(["--", "-c", script])
        .timeout(std::time::Duration::from_secs(30));
    cmd.assert()
}

/// A `sleep` command unique to this test process, so leftover processes from other
/// runs can never satisfy (or break) the liveness checks.
fn unique_sleep(base: u32) -> String {
    format!("sleep {base}.{:06}", std::process::id() % 1_000_000)
}

fn alive(pattern: &str) -> bool {
    StdCommand::new("pgrep")
        .args(["-f", pattern])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[test]
fn report_produced_including_child_processes_and_tree_cleaned_up() {
    let tmp = Tmp::new("ok");
    let budgets = tmp.budgets(100_000.0, true);
    // The child `sleep` stands in for a WebView process.
    let child = unique_sleep(41);
    bench(
        &tmp,
        &budgets,
        &format!("{child} & sleep 0.3; echo ROOK_READY 5; wait"),
        &[],
    )
    .success();

    let reports = tmp.reports();
    assert_eq!(reports.len(), 1, "exactly one report");
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&reports[0]).unwrap()).unwrap();
    assert!(json["totalP50Mb"].as_f64().unwrap() > 0.0);
    assert!(json["samples"].as_u64().unwrap() >= 1);
    assert_eq!(json["gate"], "pass");
    let names: Vec<&str> = json["processes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert!(
        names.iter().any(|n| n.contains("sleep")),
        "child process counted: {names:?}"
    );
    assert!(json["processes"].as_array().unwrap().len() >= 2);
    assert!(
        !alive(&child),
        "app process tree must be stopped after the run"
    );
}

#[test]
fn over_budget_in_enforce_mode_exits_1_and_still_writes_report() {
    let tmp = Tmp::new("fail");
    let budgets = tmp.budgets(0.001, true);
    bench(&tmp, &budgets, "echo ROOK_READY 1; sleep 41.5", &[]).code(1);
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&tmp.reports()[0]).unwrap()).unwrap();
    assert_eq!(json["gate"], "fail");
}

#[test]
fn over_budget_in_report_only_mode_warns_and_succeeds() {
    let tmp = Tmp::new("warn");
    let budgets = tmp.budgets(0.001, false);
    bench(&tmp, &budgets, "echo ROOK_READY 1; sleep 41.75", &[]).success();
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&tmp.reports()[0]).unwrap()).unwrap();
    assert_eq!(json["gate"], "warn");
}

#[test]
fn ready_timeout_fails_without_a_report() {
    let tmp = Tmp::new("timeout");
    let budgets = tmp.budgets(100_000.0, true);
    let app = unique_sleep(42);
    bench(&tmp, &budgets, &app, &["--ready-timeout-secs", "1"])
        .code(2)
        .stderr(predicates::str::contains("ROOK_READY"));
    assert!(tmp.reports().is_empty());
    assert!(!alive(&app), "timed-out app must be stopped");
}

#[test]
fn app_exiting_before_ready_fails_fast() {
    let tmp = Tmp::new("exit");
    let budgets = tmp.budgets(100_000.0, true);
    bench(&tmp, &budgets, "exit 3", &[])
        .code(2)
        .stderr(predicates::str::contains("exited"));
    assert!(tmp.reports().is_empty());
}

#[test]
fn missing_binary_fails_without_a_report() {
    let tmp = Tmp::new("missing");
    let budgets = tmp.budgets(100_000.0, true);
    Command::cargo_bin("rook-bench")
        .unwrap()
        .args(["--app", "/nonexistent/rook-desktop", "--budgets"])
        .arg(&budgets)
        .arg("--out-dir")
        .arg(tmp.0.join("out"))
        .assert()
        .code(2)
        .stderr(predicates::str::contains("/nonexistent/rook-desktop"));
    assert!(tmp.reports().is_empty());
}

#[test]
fn ready_failure_includes_the_apps_stderr_tail() {
    let tmp = Tmp::new("stderr");
    let budgets = tmp.budgets(100_000.0, true);
    let app = unique_sleep(43);
    bench(
        &tmp,
        &budgets,
        &format!("echo 'webkit: renderer stalled' >&2; {app}"),
        &["--ready-timeout-secs", "1"],
    )
    .code(2)
    .stderr(predicates::str::contains("webkit: renderer stalled"));
}

fn rookd_binary() -> Option<PathBuf> {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"));
    ["debug", "release"]
        .iter()
        .map(|p| target.join(p).join("rookd"))
        .find(|p| p.is_file())
}

fn loaded_budgets(tmp: &Tmp, loaded: Option<f64>) -> PathBuf {
    let path = tmp.0.join("loaded.toml");
    let os = std::env::consts::OS;
    let loaded = loaded.map_or(String::new(), |mb| format!("loaded_mb = {mb}\n"));
    std::fs::write(
        &path,
        format!("[{os}]\nidle_mb = 100000\n{loaded}gate = true\nreason = \"test\"\n"),
    )
    .unwrap();
    path
}

#[test]
fn load_scenario_needs_a_loaded_budget() {
    let tmp = Tmp::new("noloaded");
    let budgets = loaded_budgets(&tmp, None);
    bench(
        &tmp,
        &budgets,
        "echo ROOK_READY 1; sleep 5",
        &["--rookd", "/nonexistent/rookd"],
    )
    .code(2)
    .stderr(predicates::str::contains("no loaded_mb"));
}

#[test]
fn load_scenario_reports_sessions_and_frames_against_a_real_rookd() {
    let Some(rookd) = rookd_binary() else {
        eprintln!("skipping: build rookd first (cargo build -p rookd)");
        return;
    };
    let tmp = Tmp::new("loaded");
    let budgets = loaded_budgets(&tmp, Some(100_000.0));
    let script = r#"echo ROOK_READY 1; while :; do echo 'ROOK_FRAMES {"frames":300,"p50Ms":16.7,"p95Ms":18.2}'; sleep 0.2; done"#;
    bench(
        &tmp,
        &budgets,
        script,
        &["--rookd", rookd.to_str().unwrap(), "--sessions", "2"],
    )
    .success()
    .stdout(predicates::str::contains("2 sessions"));
    let reports = tmp.reports();
    assert_eq!(reports.len(), 1);
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&reports[0]).unwrap()).unwrap();
    assert_eq!(json["scenario"], "loaded");
    assert_eq!(json["sessions"], 2);
    assert_eq!(json["frameP95Ms"], 18.2);
    assert!(json["perSessionMb"].as_f64().is_some());
    assert_eq!(json["gate"], "pass");
}
