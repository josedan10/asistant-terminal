use rook_bench::report::{Report, summarize};
use std::collections::BTreeMap;

const MB: u64 = 1024 * 1024;

#[test]
fn summarizes_per_process_and_total_percentiles() {
    // 3 ticks, two processes (pid -> bytes)
    let ticks: Vec<BTreeMap<u32, (String, u64)>> = vec![
        BTreeMap::from([(1, ("app".into(), 50 * MB)), (2, ("web".into(), 30 * MB))]),
        BTreeMap::from([(1, ("app".into(), 52 * MB)), (2, ("web".into(), 40 * MB))]),
        BTreeMap::from([(1, ("app".into(), 51 * MB)), (2, ("web".into(), 35 * MB))]),
    ];
    let r = summarize(&ticks);
    assert_eq!(r.samples, 3);
    assert_eq!(r.total_p50_mb, 86.0);
    assert_eq!(r.total_max_mb, 92.0);
    let app = r.processes.iter().find(|p| p.pid == 1).unwrap();
    assert_eq!((app.p50_bytes, app.max_bytes), (51 * MB, 52 * MB));
}

#[test]
fn report_json_has_every_schema_required_key() {
    let schema: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../bench/report.schema.json"
        ))
        .unwrap(),
    )
    .unwrap();
    let report = Report::example();
    let json = serde_json::to_value(&report).unwrap();
    for key in schema["required"].as_array().unwrap() {
        assert!(json.get(key.as_str().unwrap()).is_some(), "missing {key}");
    }
    let back: Report = serde_json::from_value(json).unwrap();
    assert_eq!(back, report);
}

#[test]
fn idle_reports_omit_frame_fields_and_loaded_ones_carry_them() {
    let idle = summarize(&[BTreeMap::from([(1, ("app".into(), MB))])]);
    let json = serde_json::to_value(&idle).unwrap();
    assert_eq!(json["scenario"], "idle");
    assert!(json.get("frameP95Ms").is_none());
    let loaded = serde_json::to_value(Report::example()).unwrap();
    assert_eq!(loaded["scenario"], "loaded");
    assert_eq!(loaded["frameP95Ms"], 18.2);
}
