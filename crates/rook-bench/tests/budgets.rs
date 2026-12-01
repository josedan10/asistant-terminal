use rook_bench::budgets::Budgets;
use rook_bench::gate::GateMode;

#[test]
fn parses_repo_budgets_file() {
    let b = Budgets::load(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../bench/budgets.toml"
    ))
    .unwrap();
    let linux = b.for_os("linux").unwrap();
    assert_eq!(linux.mode(), GateMode::Enforce);
    let mac = b.for_os("macos").unwrap();
    assert_eq!(mac.mode(), GateMode::ReportOnly);
    assert!(linux.idle_mb > 0.0);
}

#[test]
fn unknown_os_is_an_error() {
    let b: Budgets = toml::from_str("[linux]\nidle_mb = 120\ngate = true\nreason = \"x\"").unwrap();
    assert!(b.for_os("plan9").is_err());
}

#[test]
fn every_budget_documents_its_reason() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../bench/budgets.toml"
    ))
    .unwrap();
    let raw: toml::Table = toml::from_str(&text).unwrap();
    for (os, entry) in raw {
        let reason = entry.get("reason").and_then(|r| r.as_str()).unwrap_or("");
        assert!(reason.len() >= 20, "budget for {os} needs a real reason");
    }
}

#[test]
fn loaded_budget_is_optional() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("b.toml");
    std::fs::write(
        &path,
        "[linux]\nidle_mb = 1\ngate = true\nreason = \"r\"\n[macos]\nidle_mb = 2\nloaded_mb = 9\ngate = false\nreason = \"r\"\n",
    )
    .unwrap();
    let b = rook_bench::budgets::Budgets::load(path.to_str().unwrap()).unwrap();
    assert_eq!(b.for_os("linux").unwrap().loaded_mb, None);
    assert_eq!(b.for_os("macos").unwrap().loaded_mb, Some(9.0));
}
