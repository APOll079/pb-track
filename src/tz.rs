//! Local-time math (default Europe/Stockholm): sessions stay whole in the log,
//! but their seconds are split at local midnight / hour boundaries for every
//! daily, hourly and weekday aggregate.

use chrono::{Datelike, NaiveDate, TimeZone, Timelike};
use chrono_tz::Tz;

pub fn local_date(tz: Tz, ts: i64) -> NaiveDate {
    tz.timestamp_opt(ts, 0).single().map(|d| d.date_naive()).unwrap_or_default()
}

/// Unix time of local 00:00 on `date` (DST-safe).
pub fn day_start(tz: Tz, date: NaiveDate) -> i64 {
    let mut naive = date.and_hms_opt(0, 0, 0).unwrap();
    for _ in 0..3 {
        if let Some(t) = tz.from_local_datetime(&naive).earliest() {
            return t.timestamp();
        }
        // Midnight skipped by a DST jump: use the first valid local time.
        naive += chrono::Duration::hours(1);
    }
    naive.and_utc().timestamp()
}

/// Seconds of [start, end) on each local calendar day.
pub fn split_days(tz: Tz, start: i64, end: i64) -> Vec<(NaiveDate, i64)> {
    let mut out = Vec::new();
    let mut t = start;
    while t < end {
        let d = local_date(tz, t);
        let next = day_start(tz, d.succ_opt().unwrap_or(d));
        let seg_end = if next > t { next.min(end) } else { end };
        out.push((d, seg_end - t));
        t = seg_end;
    }
    out
}

/// Add the seconds of [start, end) to 24 local clock-hour buckets.
pub fn add_hours(tz: Tz, start: i64, end: i64, buckets: &mut [i64; 24]) {
    let mut t = start;
    while t < end {
        let Some(l) = tz.timestamp_opt(t, 0).single() else { break };
        let into_hour = (l.minute() * 60 + l.second()) as i64;
        let next = t - into_hour + 3600;
        let seg_end = next.min(end);
        buckets[l.hour() as usize] += seg_end - t;
        t = seg_end;
    }
}

/// Add the seconds of [start, end) to a weekday × clock-hour grid (row 0 = Monday).
pub fn add_week_hours(tz: Tz, start: i64, end: i64, grid: &mut [[i64; 24]; 7]) {
    let mut t = start;
    while t < end {
        let Some(l) = tz.timestamp_opt(t, 0).single() else { break };
        let into_hour = (l.minute() * 60 + l.second()) as i64;
        let seg_end = (t - into_hour + 3600).min(end);
        grid[l.weekday().num_days_from_monday() as usize][l.hour() as usize] += seg_end - t;
        t = seg_end;
    }
}

/// ("23:40 to 01:15", "December 12–13") for a session.
pub fn session_label(tz: Tz, start: i64, end: i64, now: i64) -> (String, String) {
    let s = tz.timestamp_opt(start, 0).single().unwrap();
    let e = tz.timestamp_opt(end, 0).single().unwrap();
    let this_year = tz.timestamp_opt(now, 0).single().map(|n| n.year()).unwrap_or(s.year());
    let range = format!("{} to {}", s.format("%H:%M"), e.format("%H:%M"));
    let yr = |y: i32| if y != this_year { format!(", {y}") } else { String::new() };
    let (sd, ed) = (s.date_naive(), e.date_naive());
    let date = if sd == ed {
        format!("{}{}", s.format("%B %-d"), yr(s.year()))
    } else if s.year() == e.year() && s.month() == e.month() {
        format!("{}–{}{}", s.format("%B %-d"), e.format("%-d"), yr(s.year()))
    } else if s.year() == e.year() {
        format!("{} – {}{}", s.format("%B %-d"), e.format("%B %-d"), yr(s.year()))
    } else {
        format!("{}, {} – {}, {}", s.format("%B %-d"), s.year(), e.format("%B %-d"), e.year())
    };
    (range, date)
}

pub fn fmt_local(tz: Tz, ts: i64, f: &str) -> String {
    tz.timestamp_opt(ts, 0).single().map(|d| d.format(f).to_string()).unwrap_or_default()
}

/// "Today, 13:42", "Yesterday, 22:17", "Dec 15, 22:17" (year added when not this year).
pub fn when_label(tz: Tz, ts: i64, now: i64) -> String {
    let (d, n) = (local_date(tz, ts), local_date(tz, now));
    let hm = fmt_local(tz, ts, "%H:%M");
    if d == n {
        format!("Today, {hm}")
    } else if n.pred_opt() == Some(d) {
        format!("Yesterday, {hm}")
    } else if d.year() == n.year() {
        format!("{}, {hm}", fmt_local(tz, ts, "%b %-d"))
    } else {
        format!("{}, {hm}", fmt_local(tz, ts, "%b %-d %Y"))
    }
}

pub fn iso(tz: Tz, ts: i64) -> String {
    tz.timestamp_opt(ts, 0).single().map(|d| d.to_rfc3339()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono_tz::Europe::Stockholm as STO;

    fn ts(y: i32, m: u32, d: u32, h: u32, mi: u32) -> i64 {
        STO.with_ymd_and_hms(y, m, d, h, mi, 0).unwrap().timestamp()
    }

    #[test]
    fn midnight_split() {
        let (a, b) = (ts(2026, 12, 12, 23, 40), ts(2026, 12, 13, 1, 15));
        let days = split_days(STO, a, b);
        assert_eq!(days.len(), 2);
        assert_eq!(days[0], (NaiveDate::from_ymd_opt(2026, 12, 12).unwrap(), 20 * 60));
        assert_eq!(days[1], (NaiveDate::from_ymd_opt(2026, 12, 13).unwrap(), 75 * 60));
        let mut h = [0i64; 24];
        add_hours(STO, a, b, &mut h);
        assert_eq!(h[23], 20 * 60);
        assert_eq!(h[0], 60 * 60);
        assert_eq!(h[1], 15 * 60);
    }

    #[test]
    fn week_grid_splits_at_hours_and_midnight() {
        // Sunday 2026-12-13 23:40 → Monday 00:30.
        let mut g = [[0i64; 24]; 7];
        add_week_hours(STO, ts(2026, 12, 13, 23, 40), ts(2026, 12, 14, 0, 30), &mut g);
        assert_eq!(g[6][23], 20 * 60);
        assert_eq!(g[0][0], 30 * 60);
        assert_eq!(g.iter().flatten().sum::<i64>(), 50 * 60);
    }

    #[test]
    fn labels() {
        let now = ts(2026, 12, 13, 12, 0);
        assert_eq!(
            session_label(STO, ts(2026, 12, 12, 23, 40), ts(2026, 12, 13, 1, 15), now),
            ("23:40 to 01:15".into(), "December 12–13".into())
        );
        assert_eq!(
            session_label(STO, ts(2026, 12, 12, 12, 30), ts(2026, 12, 12, 13, 0), now),
            ("12:30 to 13:00".into(), "December 12".into())
        );
        assert_eq!(
            session_label(STO, ts(2025, 12, 31, 23, 0), ts(2026, 1, 1, 0, 30), now).1,
            "December 31, 2025 – January 1, 2026"
        );
    }

    #[test]
    fn dst_day_is_23h() {
        // Clocks go forward on 2026-03-29 in Stockholm.
        let d = NaiveDate::from_ymd_opt(2026, 3, 29).unwrap();
        let len = day_start(STO, d.succ_opt().unwrap()) - day_start(STO, d);
        assert_eq!(len, 23 * 3600);
    }
}
