use rook_bench::sampler::parse_smaps_rollup;

const SAMPLE: &str =
    "55d0c8a00000-7ffd5a3fe000 ---p 00000000 00:00 0                          [rollup]
Rss:              102400 kB
Pss:               61440 kB
Pss_Anon:          40960 kB
Shared_Clean:      20480 kB
";

#[test]
fn reads_pss_in_bytes() {
    assert_eq!(parse_smaps_rollup(SAMPLE), Some(61440 * 1024));
}

#[test]
fn missing_pss_returns_none() {
    assert_eq!(parse_smaps_rollup("Rss: 10 kB\n"), None);
}

#[test]
fn garbage_returns_none() {
    assert_eq!(parse_smaps_rollup("Pss: lots kB\n"), None);
}
