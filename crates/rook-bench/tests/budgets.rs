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
