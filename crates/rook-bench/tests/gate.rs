use rook_bench::gate::{GateMode, GateResult, gate};

const MB: f64 = 1024.0 * 1024.0;

#[test]
fn over_budget_fails_with_actual_and_budget() {
    match gate(130.0 * MB, 120.0, GateMode::Enforce) {
        GateResult::Fail(msg) => {
            assert!(msg.contains("130.0"), "{msg}");
            assert!(msg.contains("120"), "{msg}");
        }
        other => panic!("expected fail, got {other:?}"),
    }
}

#[test]
fn within_budget_passes() {
    assert_eq!(gate(110.0 * MB, 120.0, GateMode::Enforce), GateResult::Pass);
}

#[test]
fn exactly_at_budget_passes() {
    assert_eq!(gate(120.0 * MB, 120.0, GateMode::Enforce), GateResult::Pass);
}

#[test]
fn report_only_mode_warns_instead_of_failing() {
    assert!(matches!(
        gate(500.0 * MB, 120.0, GateMode::ReportOnly),
        GateResult::Warn(_)
    ));
    assert_eq!(
        gate(10.0 * MB, 120.0, GateMode::ReportOnly),
        GateResult::Pass
    );
}

#[test]
fn the_scenario_name_appears_in_the_failure() {
    use rook_bench::gate::{GateMode, GateResult, gate_named};
    let r = gate_named("loaded", 300.0 * 1024.0 * 1024.0, 250.0, GateMode::Enforce);
    assert!(matches!(r, GateResult::Fail(m) if m.starts_with("loaded memory 300.0 MB")));
}
