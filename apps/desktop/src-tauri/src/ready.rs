//! Readiness signal consumed by the memory benchmark (`rook-bench`).

/// Prefix the benchmark waits for on stdout.
pub const READY_PREFIX: &str = "ROOK_READY";

/// The benchmark sets `ROOK_BENCH=1`; nothing is printed otherwise.
pub fn bench_enabled(value: Option<&str>) -> bool {
    matches!(value, Some("1") | Some("true"))
}

/// Prefix of the frame-time line the load benchmark reads.
pub const FRAMES_PREFIX: &str = "ROOK_FRAMES";

/// The load scenario (`ROOK_BENCH_LOAD=1`) is only honoured together with bench mode.
pub fn load_enabled(bench: bool, value: Option<&str>) -> bool {
    bench && bench_enabled(value)
}

pub fn frames_line(frames: u32, p50_ms: f64, p95_ms: f64) -> String {
    format!("{FRAMES_PREFIX} {{\"frames\":{frames},\"p50Ms\":{p50_ms},\"p95Ms\":{p95_ms}}}")
}

pub fn ready_line(ms: u64) -> String {
    format!("{READY_PREFIX} {ms}")
}

/// Diagnostic line (stderr, bench mode only): Tauri finished setup (before the webview loads).
pub fn setup_line(elapsed_ms: u128) -> String {
    format!("rook: setup done after {elapsed_ms} ms")
}

/// Diagnostic line (stderr, bench mode only) so CI shows how far startup got.
pub fn page_load_line(event: &str, url: &str) -> String {
    format!("rook: page load {event}: {url}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_line_has_prefix_and_ms() {
        assert_eq!(ready_line(812), "ROOK_READY 812");
    }

    #[test]
    fn frames_line_is_json_after_the_prefix() {
        let line = frames_line(300, 16.7, 18.2);
        assert_eq!(
            line,
            r#"ROOK_FRAMES {"frames":300,"p50Ms":16.7,"p95Ms":18.2}"#
        );
        let json: serde_json::Value = serde_json::from_str(&line["ROOK_FRAMES ".len()..]).unwrap();
        assert_eq!(json["frames"], 300);
    }

    #[test]
    fn load_needs_bench_mode() {
        assert!(load_enabled(true, Some("1")));
        assert!(!load_enabled(false, Some("1")));
        assert!(!load_enabled(true, None));
    }

    #[test]
    fn page_load_line_names_event_and_url() {
        assert_eq!(
            page_load_line("finished", "tauri://localhost/"),
            "rook: page load finished: tauri://localhost/"
        );
    }

    #[test]
    fn setup_line_reports_elapsed_ms() {
        assert_eq!(setup_line(42), "rook: setup done after 42 ms");
    }

    #[test]
    fn bench_flag_parsing() {
        assert!(bench_enabled(Some("1")));
        assert!(bench_enabled(Some("true")));
        assert!(!bench_enabled(Some("0")));
        assert!(!bench_enabled(Some("")));
        assert!(!bench_enabled(None));
    }
}
