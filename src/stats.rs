//! The Statistics tab (`/api/stats`, `/api/tags`) and the Homepage widget
//! summary (`/api/homepage`). Everything is computed in the configured local
//! time zone, with session seconds split at local hour and day boundaries.
//! Values that have no data are `null`, never invented.

use chrono::{Datelike, Duration, NaiveDate};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::report::{agg_perf, launcher_label, Model, Sess};
use crate::state::LiveState;
use crate::tz;
use crate::util::fmt_hm;

const WEEKS: i64 = 26;
const MONTHS: usize = 12;

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// The part of `s` inside [from, to).
fn clip(s: &Sess, from: i64, to: i64) -> Option<(i64, i64)> {
    let (a, b) = (s.start.max(from), s.end.min(to));
    (b > a).then_some((a, b))
}

fn month_start(d: NaiveDate) -> NaiveDate {
    NaiveDate::from_ymd_opt(d.year(), d.month(), 1).unwrap()
}

fn next_month(d: NaiveDate) -> NaiveDate {
    if d.month() == 12 {
        NaiveDate::from_ymd_opt(d.year() + 1, 1, 1).unwrap()
    } else {
        NaiveDate::from_ymd_opt(d.year(), d.month() + 1, 1).unwrap()
    }
}

/// `GET /api/stats?launcher=&days=`.
pub fn stats(m: &Model, launcher: Option<&str>, days: Option<i64>) -> Value {
    let tz = m.tz;
    let today = tz::local_date(tz, m.now);
    let days = days.filter(|d| *d > 0).map(|d| d.min(36_500));
    let from = days.map(|d| tz::day_start(tz, today - Duration::days(d - 1))).unwrap_or(i64::MIN);
    let all: Vec<&Sess> = m.sessions_filtered(None, launcher, None, None);
    // (session, clipped start, clipped end) inside the range.
    let inr: Vec<(&Sess, i64, i64)> = all.iter().filter_map(|s| clip(s, from, i64::MAX).map(|(a, b)| (*s, a, b))).collect();
    let total: i64 = inr.iter().map(|(_, a, b)| b - a).sum();

    let mut per_game: HashMap<&str, (i64, i64)> = HashMap::new();
    for (s, a, b) in &inr {
        let g = per_game.entry(s.game.as_str()).or_default();
        g.0 += b - a;
        g.1 += 1;
    }

    // Genre / tag rollups.
    let mut tag_rows: BTreeMap<String, (String, i64, usize, i64)> = BTreeMap::new();
    let mut untagged = 0;
    for (id, (secs, n)) in &per_game {
        let tags = m.entry(id).map(|e| e.tags.clone()).unwrap_or_default();
        if tags.is_empty() {
            untagged += secs;
        }
        for t in tags {
            let r = tag_rows.entry(t.to_lowercase()).or_insert_with(|| (t.clone(), 0, 0, 0));
            r.1 += secs;
            r.2 += 1;
            r.3 += n;
        }
    }
    let mut tags: Vec<Value> = tag_rows
        .into_values()
        .map(|(tag, secs, games, sessions)| {
            json!({ "tag": tag, "secs": secs, "games": games, "sessions": sessions,
                    "share": if total > 0 { json!(round1(secs as f64 * 100.0 / total as f64)) } else { Value::Null } })
        })
        .collect();
    tags.sort_by(|a, b| b["secs"].as_i64().cmp(&a["secs"].as_i64()).then(a["tag"].as_str().cmp(&b["tag"].as_str())));

    // Cross-game performance (sessions with telemetry only).
    let mut perf_by: HashMap<&str, Vec<&crate::telemetry::PerfSummary>> = HashMap::new();
    for (s, _, _) in &inr {
        if let Some(p) = m.perf.get(&s.id) {
            perf_by.entry(s.game.as_str()).or_default().push(p);
        }
    }
    let mut perf: Vec<Value> = perf_by
        .iter()
        .filter_map(|(id, ps)| {
            let e = m.entry(id)?;
            let a = agg_perf(ps);
            let secs = per_game.get(id).map(|g| g.0).unwrap_or(0);
            Some(json!({
                "id": e.id, "name": e.name, "launcher": e.launcher, "launcher_label": launcher_label(&e.launcher), "icon": e.icon,
                "hours": round1(secs as f64 / 3600.0), "sessions_with_fps": ps.iter().filter(|p| p.avg_fps.is_some()).count(),
                "avg_fps": a["avg_fps"], "median_fps": a["median_fps"], "p1_low": a["p1_low_fps"], "p01_low": a["p01_low_fps"],
                "frametime_p99_ms": a["frametime_p99_ms"], "avg_cpu_pct": a["avg_cpu_pct"], "avg_gpu_pct": a["avg_gpu_pct"],
                "avg_cpu_temp": a["avg_cpu_temp"], "peak_cpu_temp": a["peak_cpu_temp"],
                "avg_gpu_temp": a["avg_gpu_temp"], "peak_gpu_temp": a["peak_gpu_temp"],
            }))
        })
        .collect();
    perf.sort_by(|a, b| {
        let (x, y) = (a["hours"].as_f64().unwrap_or(0.0), b["hours"].as_f64().unwrap_or(0.0));
        y.total_cmp(&x).then(a["name"].as_str().cmp(&b["name"].as_str()))
    });
    perf.truncate(40);

    // Weekly (26 Monday-start weeks) and monthly (12 months) have their own
    // fixed windows: filtered by launcher, not by `days`.
    let mut per_day: BTreeMap<NaiveDate, i64> = BTreeMap::new();
    for s in &all {
        for (d, secs) in tz::split_days(tz, s.start, s.end) {
            *per_day.entry(d).or_insert(0) += secs;
        }
    }
    let monday = today - Duration::days(today.weekday().num_days_from_monday() as i64);
    let weekly: Vec<Value> = (0..WEEKS)
        .rev()
        .map(|i| {
            let start = monday - Duration::weeks(i);
            let secs: i64 = per_day.range(start..start + Duration::days(7)).map(|(_, s)| s).sum();
            json!({ "label": start.format("%b %-d").to_string(), "start": tz::day_start(tz, start), "secs": secs })
        })
        .collect();
    let mut months = vec![month_start(today)];
    while months.len() < MONTHS {
        let prev = month_start(*months.last().unwrap() - Duration::days(1));
        months.push(prev);
    }
    months.reverse();
    let monthly: Vec<Value> = months
        .iter()
        .map(|&ms| {
            let secs: i64 = per_day.range(ms..next_month(ms)).map(|(_, s)| s).sum();
            json!({ "label": ms.format("%b %Y").to_string(), "secs": secs })
        })
        .collect();

    // Session lengths (whole sessions that touch the range).
    const BUCKETS: &[(&str, i64)] = &[("<15m", 900), ("15–30m", 1800), ("30m–1h", 3600), ("1–2h", 7200), ("2–4h", 14400), ("4h+", i64::MAX)];
    let mut hist = [0i64; 6];
    for (s, _, _) in &inr {
        let d = s.end - s.start;
        hist[BUCKETS.iter().position(|(_, lim)| d < *lim).unwrap_or(5)] += 1;
    }
    let length_hist: Vec<Value> = BUCKETS.iter().zip(hist).map(|((l, _), n)| json!({ "label": l, "count": n })).collect();

    // Weekday × hour heatmap.
    let mut grid = [[0i64; 24]; 7];
    for (_, a, b) in &inr {
        tz::add_week_hours(tz, *a, *b, &mut grid);
    }

    // Cadence: how regularly each game is played.
    let mut by_game: HashMap<&str, Vec<&Sess>> = HashMap::new();
    for (s, _, _) in &inr {
        by_game.entry(s.game.as_str()).or_default().push(s);
    }
    let mut cadence: Vec<Value> = by_game
        .iter()
        .filter_map(|(id, ss)| {
            let e = m.entry(id)?;
            let mut starts: Vec<i64> = ss.iter().map(|s| s.start).collect();
            starts.sort_unstable();
            let mut gaps: Vec<i64> = starts.windows(2).map(|w| w[1] - w[0]).collect();
            gaps.sort_unstable();
            let median = (!gaps.is_empty()).then(|| {
                let n = gaps.len();
                let g = if n % 2 == 1 { gaps[n / 2] as f64 } else { (gaps[n / 2 - 1] + gaps[n / 2]) as f64 / 2.0 };
                round1(g / 86400.0)
            });
            let active: BTreeSet<NaiveDate> =
                ss.iter().flat_map(|s| tz::split_days(tz, s.start, s.end)).filter(|(_, x)| *x > 0).map(|(d, _)| d).collect();
            let last = ss.iter().map(|s| s.end).max().unwrap_or(0);
            Some(json!({
                "id": e.id, "name": e.name, "icon": e.icon, "sessions": ss.len(), "median_gap_days": median,
                "last_label": tz::when_label(tz, last, m.now), "active_days": active.len(),
            }))
        })
        .collect();
    cadence.sort_by(|a, b| b["sessions"].as_u64().cmp(&a["sessions"].as_u64()).then(a["name"].as_str().cmp(&b["name"].as_str())));
    cadence.truncate(25);

    let (cur, best) = m.streaks();
    // Hours from before tracking began: all-time view only, never in charts.
    let baseline: i64 = if days.is_none() {
        m.entries
            .iter()
            .filter(|e| m.visible(e) && launcher.is_none_or(|l| e.launcher == l))
            .map(|e| m.baseline.get(&e.id).copied().unwrap_or(0))
            .sum()
    } else {
        0
    };
    json!({
        "tz": tz.name(),
        "range_label": match days { None => "All time".to_string(), Some(1) => "Today".to_string(), Some(d) => format!("Last {d} days") },
        "total_secs": total, "baseline_secs": baseline, "sessions": inr.len(),
        "tags": tags, "untagged_secs": untagged,
        "perf": perf, "weekly": weekly, "monthly": monthly, "length_hist": length_hist,
        "heatmap": grid.iter().map(|r| r.to_vec()).collect::<Vec<_>>(),
        "cadence": cadence,
        "streaks": { "current": cur, "longest": best },
    })
}

/// `GET /api/tags`: every tag with its game count and total time (baseline included).
pub fn tags(m: &Model) -> Value {
    let totals = m.totals();
    let mut rows: BTreeMap<String, (String, usize, i64)> = BTreeMap::new();
    for e in m.entries.iter().filter(|e| m.visible(e)) {
        for t in &e.tags {
            let r = rows.entry(t.to_lowercase()).or_insert_with(|| (t.clone(), 0, 0));
            r.1 += 1;
            r.2 += totals.get(&e.id).map(|t| t.total()).unwrap_or(0);
        }
    }
    let mut v: Vec<Value> = rows.into_values().map(|(tag, games, secs)| json!({ "tag": tag, "games": games, "secs": secs })).collect();
    v.sort_by(|a, b| b["secs"].as_i64().cmp(&a["secs"].as_i64()).then(a["tag"].as_str().cmp(&b["tag"].as_str())));
    json!({ "tags": v })
}

/// What a live state is playing: (display name, started at). First launched wins.
fn live_game(m: &Model, s: &LiveState, merges: &HashMap<String, String>) -> Option<(String, i64)> {
    let g = s.games.iter().min_by_key(|g| g.started_at)?;
    if g.key == "roblox" {
        return Some(match &s.roblox {
            Some(e) => {
                let name = m
                    .entry(&format!("rbx:{}", e.game_id))
                    .map(|x| x.name.clone())
                    .or_else(|| e.name.clone())
                    .unwrap_or_else(|| "Roblox".into());
                (name, e.started_at)
            }
            None => ("Roblox".into(), s.roblox_menu_since.unwrap_or(g.started_at)),
        });
    }
    let id = merges.get(&g.key).unwrap_or(&g.key);
    Some((m.entry(id).map(|e| e.name.clone()).unwrap_or_else(|| g.name.clone()), g.started_at))
}

/// `GET /api/homepage`: a flat summary for gethomepage.dev's customapi widget.
pub fn homepage(m: &Model, live: Option<&LiveState>, merges: &HashMap<String, String>, base_url: &str) -> Value {
    let tz = m.tz;
    let now = m.now;
    let up = live.filter(|s| s.is_live(now));
    let playing = up.and_then(|s| live_game(m, s, merges));
    let mirror_fresh = live.is_some_and(|s| s.mirrored && s.mirrored_at.is_some_and(|t| now - t <= crate::state::MIRROR_STALE_SECS));
    let status = match (up.is_some(), &playing) {
        (true, Some(_)) => "Playing",
        (true, None) => "Idle",
        // The desktop agent still reports in, with nothing running.
        (false, _) if mirror_fresh => "Idle",
        _ => "Offline",
    };
    let today = tz::local_date(tz, now);
    let monday = today - Duration::days(today.weekday().num_days_from_monday() as i64);
    let (today0, week0) = (tz::day_start(tz, today), tz::day_start(tz, monday));
    let (mut today_secs, mut week_secs, mut sessions_today) = (0, 0, 0);
    let mut per_game: HashMap<&str, i64> = HashMap::new();
    for s in m.sessions.iter().filter(|s| m.visible_id(&s.game)) {
        if let Some((a, b)) = clip(s, today0, i64::MAX) {
            today_secs += b - a;
            sessions_today += 1;
            *per_game.entry(s.game.as_str()).or_insert(0) += b - a;
        }
        if let Some((a, b)) = clip(s, week0, i64::MAX) {
            week_secs += b - a;
        }
    }
    let top = per_game
        .iter()
        .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
        .and_then(|(id, _)| m.entry(id))
        .map(|e| e.name.clone());
    let (streak, _) = m.streaks();
    let playing_for = playing.as_ref().map(|(_, t)| (now - t).max(0));
    let base = base_url.trim_end_matches('/');
    json!({
        "status": status,
        "game": playing.as_ref().map(|(n, _)| n.clone()),
        "playing_for": playing_for.map(fmt_hm), "playing_for_secs": playing_for,
        "today": fmt_hm(today_secs), "today_secs": today_secs,
        "week": fmt_hm(week_secs), "week_secs": week_secs,
        "streak_days": streak, "sessions_today": sessions_today, "top_today": top,
        "updated_label": tz::fmt_local(tz, now, "%H:%M"),
        "url": format!("{base}/"),
        "links": { "dashboard": format!("{base}/"), "stats": format!("{base}/#/stats"), "sessions": format!("{base}/#/sessions") },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::state::LiveGame;

    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> i64 {
        use chrono::TimeZone;
        chrono_tz::Europe::Stockholm.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap().timestamp()
    }

    fn model() -> (crate::db::Db, Model) {
        let db = crate::db::test_db();
        db.upsert_game("wine:alpha.exe", "Alpha.exe", "wine", "/g/Alpha.exe", "wine", None, 1).unwrap();
        db.upsert_game("wine:beta.exe", "Beta.exe", "wine", "/g/Beta.exe", "wine", None, 1).unwrap();
        db.add_tag("wine:alpha.exe", "Shooter", "user").unwrap();
        // Monday Dec 21 2026, 23:30 → Tuesday 00:45 (crosses midnight and two hour marks).
        let s = db.start_session("wine:alpha.exe", at(2026, 12, 21, 23, 30)).unwrap();
        db.end_session(s, at(2026, 12, 22, 0, 45), 0).unwrap();
        // Wednesday Dec 23, 10:00 → 10:10.
        let s = db.start_session("wine:beta.exe", at(2026, 12, 23, 10, 0)).unwrap();
        db.end_session(s, at(2026, 12, 23, 10, 10), 0).unwrap();
        let mut m = Model::load(&db, &Config::default()).unwrap();
        m.now = at(2026, 12, 23, 12, 0);
        (db, m)
    }

    #[test]
    fn stats_split_hours_days_and_weeks() {
        let (_g, _r) = crate::util::test_env();
        let (_db, m) = model();
        let v = stats(&m, None, None);
        assert_eq!(v["tz"], json!("Europe/Stockholm"));
        assert_eq!(v["total_secs"], json!(4500 + 600));
        assert_eq!(v["sessions"], json!(2));
        let hm = &v["heatmap"];
        assert_eq!(hm[0][23], json!(1800), "Monday 23:00–24:00");
        assert_eq!(hm[1][0], json!(2700), "Tuesday 00:00–00:45");
        assert_eq!(hm[2][10], json!(600));
        let weekly = v["weekly"].as_array().unwrap();
        assert_eq!(weekly.len(), 26);
        assert_eq!(weekly[25]["label"], json!("Dec 21"));
        assert_eq!(weekly[25]["secs"], json!(4500 + 600));
        assert_eq!(weekly[24]["secs"], json!(0));
        assert_eq!(v["monthly"].as_array().unwrap().len(), 12);
        assert_eq!(v["monthly"][11]["label"], json!("Dec 2026"));
        assert_eq!(v["monthly"][0]["label"], json!("Jan 2026"));
        assert_eq!(v["tags"][0]["tag"], json!("Shooter"));
        assert_eq!(v["tags"][0]["secs"], json!(4500));
        assert_eq!(v["untagged_secs"], json!(600));
        assert_eq!(v["length_hist"][0]["count"], json!(1));
        assert_eq!(v["length_hist"][3]["count"], json!(1));
        assert!(v["perf"].as_array().unwrap().is_empty(), "no telemetry, no FPS rows");
        let alpha = v["cadence"].as_array().unwrap().iter().find(|c| c["id"] == "wine:alpha.exe").unwrap().clone();
        assert_eq!(alpha["median_gap_days"], Value::Null);
        assert_eq!(alpha["active_days"], json!(2));
        // Today only: just Wednesday's session.
        let v = stats(&m, None, Some(1));
        assert_eq!(v["total_secs"], json!(600));
        assert_eq!(v["range_label"], json!("Today"));
        // Last 2 days: Tuesday's part of the midnight session is clipped in.
        let v = stats(&m, None, Some(2));
        assert_eq!(v["total_secs"], json!(2700 + 600));
        assert_eq!(tags(&m)["tags"][0]["games"], json!(1));
    }

    #[test]
    fn homepage_summary_json() {
        let (_g, _r) = crate::util::test_env();
        let (_db, m) = model();
        let none = HashMap::new();
        let v = homepage(&m, None, &none, "http://192.0.2.10:7842/");
        assert_eq!(v["status"], json!("Offline"));
        assert_eq!(v["game"], Value::Null);
        assert_eq!(v["today_secs"], json!(600));
        assert_eq!(v["today"], json!("10m"));
        assert_eq!(v["week_secs"], json!(4500 + 600));
        assert_eq!(v["week"], json!("1h 25m"));
        assert_eq!(v["sessions_today"], json!(1));
        let beta = m.entry("wine:beta.exe").unwrap().name.clone();
        assert_eq!(v["top_today"], json!(beta));
        assert_eq!(v["links"]["stats"], json!("http://192.0.2.10:7842/#/stats"));
        // A fresh mirrored state from a desktop agent: playing.
        let live = LiveState {
            running: true,
            mirrored: true,
            mirrored_at: Some(m.now - 5),
            games: vec![LiveGame {
                key: "wine:alpha.exe".into(),
                name: "Alpha.exe".into(),
                kind: "wine".into(),
                launcher: "wine".into(),
                runner: None,
                started_at: m.now - 4320,
                perf: None,
                source: None,
                runtime: None,
                pids: vec![],
                server: None,
            }],
            ..Default::default()
        };
        let v = homepage(&m, Some(&live), &none, "http://192.0.2.10:7842");
        assert_eq!(v["status"], json!("Playing"));
        assert_eq!(v["game"], json!(m.entry("wine:alpha.exe").unwrap().name.clone()));
        assert_eq!(v["playing_for"], json!("1h 12m"));
        assert_eq!(v["playing_for_secs"], json!(4320));
        let stale = LiveState { mirrored_at: Some(m.now - 1000), ..live };
        assert_eq!(homepage(&m, Some(&stale), &none, "")["status"], json!("Offline"));
    }
}
