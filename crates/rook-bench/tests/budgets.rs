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
