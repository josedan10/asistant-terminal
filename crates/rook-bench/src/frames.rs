//! Frame-time stats the desktop app prints in bench mode: `ROOK_FRAMES {json}`.

use serde::{Deserialize, Serialize};

pub const FRAMES_PREFIX: &str = "ROOK_FRAMES";

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FrameStats {
    pub frames: u32,
    pub p50_ms: f64,
    pub p95_ms: f64,
}

/// Parse one stdout line; `None` for anything that is not a well-formed frames line.
pub fn parse_line(line: &str) -> Option<FrameStats> {
    let json = line.strip_prefix(FRAMES_PREFIX)?.trim_start();
    serde_json::from_str(json).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_frames_line() {
        let s = parse_line(r#"ROOK_FRAMES {"frames":300,"p50Ms":16.7,"p95Ms":18.2}"#).unwrap();
        assert_eq!(s.frames, 300);
        assert_eq!(s.p95_ms, 18.2);
    }

    #[test]
    fn ignores_other_and_malformed_lines() {
        assert!(parse_line("ROOK_READY 812").is_none());
        assert!(parse_line("ROOK_FRAMES nope").is_none());
        assert!(parse_line("").is_none());
    }
}
