//! Grok's plan usage, from its own unified log (`~/.grok/logs/unified.jsonl`).
//!
//! Grok's CLI fetches its billing configuration now and then and logs it as `billing: fetched
//! credits config`. The entry carries the percent of the current billing period already used and
//! when that period ends. That is the subscription reading Rook shows for Grok; `grok usage` can
//! only print it while Grok's background service runs.

use rook_protocol::{PlanUsageSnapshot, PlanWindow, Provider, UsageSource};
use serde_json::Value;

/// The log message that carries the billing configuration.
pub const BILLING_MESSAGE: &str = "billing: fetched credits config";

/// The newest plan reading per window in a chunk of the log (lines in order, oldest first).
/// A period that has already ended describes nothing current and is skipped.
pub fn plans_in_log(text: &str, now: u64) -> Vec<PlanUsageSnapshot> {
    let mut newest: Vec<PlanUsageSnapshot> = Vec::new();
    for line in text.lines().rev() {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if v.get("msg").and_then(Value::as_str) != Some(BILLING_MESSAGE) {
            continue;
        }
        let Some(plan) = plan_of(&v, now) else {
            continue;
        };
        if !newest.iter().any(|p| p.window == plan.window) {
            newest.push(plan);
        }
    }
    newest.sort_by_key(|p| p.window as u8);
    newest
}

fn plan_of(v: &Value, now: u64) -> Option<PlanUsageSnapshot> {
    let config = v.get("ctx")?.get("config")?;
    let pct = config
        .get("creditUsagePercent")?
        .as_f64()?
        .clamp(0.0, 100.0);
    let period = config.get("currentPeriod")?;
    let window = match period.get("type")?.as_str()? {
        "USAGE_PERIOD_TYPE_WEEKLY" => PlanWindow::Weekly,
        "USAGE_PERIOD_TYPE_MONTHLY" => PlanWindow::Monthly,
        "USAGE_PERIOD_TYPE_DAILY" => PlanWindow::Daily,
        _ => return None,
    };
    let resets_at = period
        .get("end")
        .and_then(Value::as_str)
        .and_then(rfc3339_ms)?;
    if resets_at < now {
        return None;
    }
    let observed_at = v.get("ts").and_then(Value::as_str).and_then(rfc3339_ms)?;
    Some(PlanUsageSnapshot {
        provider: Provider::Xai,
        account: "grok".into(),
        plan: None,
        window,
        used_pct: Some(pct as f32),
        used: None,
        limit: None,
        unit: None,
        resets_at: Some(resets_at),
        source: UsageSource::ParsedLog,
        observed_at: observed_at.min(now),
    })
}

/// Unix epoch milliseconds of an RFC 3339 time (`2026-12-08T16:59:34.494+00:00`, `…Z`).
pub fn rfc3339_ms(text: &str) -> Option<u64> {
    let b = text.as_bytes();
    let num = |from: usize, len: usize| -> Option<i64> {
        let part = text.get(from..from + len)?;
        if part.bytes().all(|c| c.is_ascii_digit()) {
            part.parse().ok()
        } else {
            None
        }
    };
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let (year, month, day) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let (hour, minute, second) = (num(11, 2)?, num(14, 2)?, num(17, 2)?);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    // Fraction of a second, then the offset.
    let mut at = 19;
    let mut millis = 0i64;
    if b.get(at) == Some(&b'.') {
        let digits = text[at + 1..]
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
        if digits == 0 {
            return None;
        }
        let frac = &text[at + 1..at + 1 + digits.min(3)];
        millis = format!("{frac:0<3}").parse().ok()?;
        at += 1 + digits;
    }
    let offset_minutes = match b.get(at)? {
        b'Z' | b'z' if at + 1 == b.len() => 0,
        sign @ (b'+' | b'-') if at + 6 == b.len() && b[at + 3] == b':' => {
            let (h, m) = (num(at + 1, 2)?, num(at + 4, 2)?);
            let total = h * 60 + m;
            if *sign == b'+' { total } else { -total }
        }
        _ => return None,
    };
    // Days since 1970-01-01 (proleptic Gregorian; Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second - offset_minutes * 60;
    u64::try_from(seconds * 1_000 + millis).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Synthetic lines in the log's shape (no real account data). Before the weekly period below
    // ends (2026-12-08), and after the lines it reads (2026-12-06).
    const NOW: u64 = 1_796_600_000_000;
    const ENDED: u64 = 1_796_749_175_000; // just after that weekly period ends

    fn line(ts: &str, pct: f64, period: &str, end: &str) -> String {
        format!(
            r#"{{"ts":"{ts}","src":"shell","lvl":"info","msg":"billing: fetched credits config","ctx":{{"config":{{"creditUsagePercent":{pct},"currentPeriod":{{"type":"{period}","start":"2026-12-01T16:59:34.494+00:00","end":"{end}"}},"prepaidBalance":{{"val":0}}}}}}}}"#
        )
    }

    #[test]
    fn rfc3339_reads_utc_offsets_and_fractions() {
        assert_eq!(rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(rfc3339_ms("2026-12-08T16:59:34Z"), Some(1_796_749_174_000));
        assert_eq!(
            rfc3339_ms("2026-12-08T16:59:34.494+00:00"),
            Some(1_796_749_174_494)
        );
        assert_eq!(
            rfc3339_ms("2026-12-08T17:59:34+01:00"),
            Some(1_796_749_174_000)
        );
        assert_eq!(
            rfc3339_ms("2026-12-06T01:42:43.575Z"),
            Some(1_796_521_363_575)
        );
        assert_eq!(rfc3339_ms("not a time"), None);
        assert_eq!(rfc3339_ms("2026-13-08T16:59:34Z"), None);
        assert_eq!(rfc3339_ms("2026-12-08T16:59:34.Z"), None);
    }

    #[test]
    fn the_newest_weekly_reading_wins_and_reads_as_a_percent() {
        let text = [
            line(
                "2026-12-05T22:48:53.745Z",
                26.0,
                "USAGE_PERIOD_TYPE_WEEKLY",
                "2026-12-08T16:59:34.494+00:00",
            ),
            r#"{"ts":"2026-12-05T23:00:00Z","msg":"something else"}"#.to_string(),
            line(
                "2026-12-06T01:42:43.575Z",
                37.0,
                "USAGE_PERIOD_TYPE_WEEKLY",
                "2026-12-08T16:59:34.494+00:00",
            ),
            "not json at all".to_string(),
        ]
        .join("\n");
        let plans = plans_in_log(&text, NOW);
        assert_eq!(plans.len(), 1);
        let p = &plans[0];
        assert_eq!(p.provider, Provider::Xai);
        assert_eq!(p.window, PlanWindow::Weekly);
        assert_eq!(p.used_pct, Some(37.0));
        assert_eq!(p.resets_at, Some(1_796_749_174_494));
        assert_eq!(p.observed_at, 1_796_521_363_575);
        assert_eq!(p.source, UsageSource::ParsedLog);
    }

    #[test]
    fn an_ended_period_and_an_unknown_one_are_not_readings() {
        let weekly = line(
            "2026-12-05T22:48:53Z",
            90.0,
            "USAGE_PERIOD_TYPE_WEEKLY",
            "2026-12-08T16:59:34Z",
        );
        assert_eq!(plans_in_log(&weekly, NOW).len(), 1);
        assert!(plans_in_log(&weekly, ENDED).is_empty());
        let yearly = line(
            "2026-12-06T01:42:43Z",
            12.0,
            "USAGE_PERIOD_TYPE_YEARLY",
            "2027-12-08T16:59:34Z",
        );
        assert!(plans_in_log(&yearly, NOW).is_empty());
    }

    #[test]
    fn monthly_and_weekly_come_out_as_separate_windows() {
        let text = [
            line(
                "2026-12-06T01:00:00Z",
                5.0,
                "USAGE_PERIOD_TYPE_MONTHLY",
                "2027-01-01T00:00:00Z",
            ),
            line(
                "2026-12-06T01:00:00Z",
                37.0,
                "USAGE_PERIOD_TYPE_WEEKLY",
                "2026-12-08T16:59:34Z",
            ),
        ]
        .join("\n");
        let windows: Vec<PlanWindow> = plans_in_log(&text, NOW).iter().map(|p| p.window).collect();
        assert_eq!(windows, [PlanWindow::Weekly, PlanWindow::Monthly]);
    }
}
