//! `pb-track backfill`: rebuild past Roblox experience sessions from Sober's logs.
//!
//! Each log line's timestamp (ISO-8601, as the Roblox client writes it) dates the
//! join/leave events. A session closes on leave, the next join, or the file's last
//! timestamped line. Rejoins of the same game within `hop_merge_secs` merge into
//! one session, and time already covered by recorded sessions is skipped, so
//! re-running is safe.

use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::config::Config;
use crate::db::Db;
use crate::sober::{self, LogEvent};

/// Parse the first ISO-8601 timestamp in a line (`2026-12-12T21:40:05.123Z`,
/// with optional fraction and `Z` / `±hh:mm`; no offset means UTC like Roblox logs).
pub fn line_timestamp(line: &str) -> Option<i64> {
    let b = line.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let digit = |i: usize| b.get(i).is_some_and(|c| c.is_ascii_digit());
    for i in 0..=b.len() - 19 {
        let ok = (0..4).all(|k| digit(i + k))
            && b[i + 4] == b'-'
            && digit(i + 5)
            && digit(i + 6)
            && b[i + 7] == b'-'
            && digit(i + 8)
            && digit(i + 9)
            && (b[i + 10] == b'T' || b[i + 10] == b' ')
            && digit(i + 11)
            && digit(i + 12)
            && b[i + 13] == b':'
            && digit(i + 14)
            && digit(i + 15)
            && b[i + 16] == b':'
            && digit(i + 17)
            && digit(i + 18);
        if !ok {
            continue;
        }
        let num = |a: usize, n: usize| line[a..a + n].parse::<u32>().ok();
        let date = chrono::NaiveDate::from_ymd_opt(num(i, 4)? as i32, num(i + 5, 2)?, num(i + 8, 2)?)?;
        let t = date.and_hms_opt(num(i + 11, 2)?, num(i + 14, 2)?, num(i + 17, 2)?)?;
        let mut j = i + 19;
        if b.get(j) == Some(&b'.') || b.get(j) == Some(&b',') && digit(j + 1) {
            j += 1;
            while digit(j) {
                j += 1;
            }
        }
        let mut offset = 0i64;
        match b.get(j) {
            Some(b'+') | Some(b'-') if digit(j + 1) && digit(j + 2) => {
                let sign = if b[j] == b'-' { -1 } else { 1 };
                let hh = num(j + 1, 2)? as i64;
                let mm = if b.get(j + 3) == Some(&b':') { num(j + 4, 2).unwrap_or(0) } else { num(j + 3, 2).unwrap_or(0) } as i64;
                offset = sign * (hh * 3600 + mm * 60);
            }
            _ => {}
        }
        return Some(t.and_utc().timestamp() - offset);
    }
    None
}

#[derive(Debug, Clone)]
pub struct Found {
    pub place_id: u64,
    pub universe_id: Option<u64>,
    pub start: i64,
    pub end: i64,
}

/// Sessions described by one log file's text.
pub fn sessions_in_text(text: &str) -> (Vec<Found>, usize) {
    let mut out = Vec::new();
    let mut cur: Option<Found> = None;
    let mut last_ts: Option<i64> = None;
    let mut stamped = 0;
    for line in text.lines() {
        if let Some(t) = line_timestamp(line) {
            last_ts = Some(t);
            stamped += 1;
            if let Some(c) = cur.as_mut() {
                c.end = c.end.max(t);
            }
        }
        let Some(ev) = sober::parse_line(line) else { continue };
        let Some(ts) = last_ts else { continue };
        match ev {
            LogEvent::Join { place_id, universe_id } => {
                if cur.as_ref().is_some_and(|c| c.place_id == place_id) {
                    continue;
                }
                if let Some(mut c) = cur.take() {
                    c.end = ts;
                    out.push(c);
                }
                cur = Some(Found { place_id, universe_id, start: ts, end: ts });
            }
            LogEvent::Universe { place_id, universe_id } => {
                if let Some(c) = cur.as_mut() {
                    if place_id.is_none_or(|p| p == c.place_id) {
                        c.universe_id = Some(universe_id);
                    }
                }
            }
            LogEvent::Leave => {
                if let Some(mut c) = cur.take() {
                    c.end = ts;
                    out.push(c);
                }
            }
            LogEvent::Fps(_) => {}
        }
    }
    if let Some(c) = cur.take() {
        out.push(c); // closes at the last timestamped line
    }
    (out, stamped)
}

/// Remove already-covered time from [s, e). `covered` must be sorted by start.
pub fn subtract(s: i64, e: i64, covered: &[(i64, i64)]) -> Vec<(i64, i64)> {
    let mut pieces = vec![(s, e)];
    for &(cs, ce) in covered {
        if ce <= s || cs >= e {
            continue;
        }
        let mut next = Vec::new();
        for (ps, pe) in pieces {
            if ce <= ps || cs >= pe {
                next.push((ps, pe));
                continue;
            }
            if cs > ps {
                next.push((ps, cs));
            }
            if ce < pe {
                next.push((ce, pe));
            }
        }
        pieces = next;
    }
    pieces
}

/// Merge consecutive sessions of the same game separated by at most `gap` seconds.
pub fn merge_hops(mut v: Vec<(i64, Found)>, gap: i64) -> Vec<(i64, Found)> {
    v.sort_by_key(|(_, f)| f.start);
    let mut out: Vec<(i64, Found)> = Vec::new();
    for (g, f) in v {
        if let Some((pg, pf)) = out.last_mut() {
            if *pg == g && f.start - pf.end <= gap {
                pf.end = pf.end.max(f.end);
                if pf.universe_id.is_none() {
                    pf.universe_id = f.universe_id;
                }
                continue;
            }
        }
        out.push((g, f));
    }
    out
}

#[derive(Default, Debug)]
pub struct BackfillReport {
    pub files: usize,
    pub stamped_lines: usize,
    pub found: usize,
    pub inserted: usize,
    pub inserted_secs: i64,
    pub skipped_overlap_secs: i64,
    pub resolved: usize,
    pub unresolved: Vec<u64>,
}

pub fn log_files(cfg: &Config) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = cfg
        .sober_log_dirs()
        .iter()
        .flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()))
        .filter(|p| p.is_file() && sober::is_log_file(p))
        .collect();
    v.sort();
    v
}

pub async fn run(cfg: &Config) -> Result<BackfillReport> {
    let mut rep = BackfillReport::default();
    let mut found = Vec::new();
    for f in log_files(cfg) {
        rep.files += 1;
        let text = String::from_utf8_lossy(&std::fs::read(&f)?).into_owned();
        let (s, n) = sessions_in_text(&text);
        rep.stamped_lines += n;
        found.extend(s);
    }
    rep.found = found.len();

    // Name / universe lookups first, so sub-places fold into their games.
    let places: HashSet<(u64, Option<u64>)> = found.iter().map(|f| (f.place_id, f.universe_id)).collect();
    let todo: Vec<(u64, Option<u64>)> = {
        let db = Db::open()?;
        let mut v = Vec::new();
        for &(p, u) in &places {
            let gid = db.ensure_game_for_place(p, u, None)?;
            let g = db.roblox_game(gid)?;
            if g.is_none_or(|g| g.name.is_none()) {
                v.push((p, u));
            }
        }
        v
    };
    if cfg.resolve_roblox_names && !todo.is_empty() {
        let client = crate::roblox_api::client()?;
        for (p, u) in todo {
            match crate::roblox_api::resolve(&client, p, u).await {
                Ok((uni, name, root)) => {
                    Db::open()?.apply_resolution(p, uni, &name, root)?;
                    rep.resolved += 1;
                }
                Err(_) => rep.unresolved.push(p),
            }
        }
    }

    let db = Db::open()?;
    let mut tagged = Vec::new();
    let mut gid_cache: HashMap<u64, i64> = HashMap::new();
    for f in found {
        let g = match gid_cache.get(&f.place_id) {
            Some(g) => *g,
            None => {
                let g = db.ensure_game_for_place(f.place_id, f.universe_id, None)?;
                gid_cache.insert(f.place_id, g);
                g
            }
        };
        tagged.push((g, f));
    }
    let merged = merge_hops(tagged, cfg.hop_merge_secs);
    let covered = db.rsession_intervals()?;
    let min = cfg.min_session_secs.max(1);
    let tx = db.conn.unchecked_transaction()?;
    for (_, f) in merged {
        if f.end <= f.start {
            continue;
        }
        let pieces = subtract(f.start, f.end, &covered);
        let kept: i64 = pieces.iter().map(|(a, b)| b - a).sum();
        rep.skipped_overlap_secs += (f.end - f.start) - kept;
        for (a, b) in pieces {
            if b - a < min {
                continue;
            }
            if db.insert_backfill(f.place_id, f.universe_id, a, b)? {
                rep.inserted += 1;
                rep.inserted_secs += b - a;
            }
        }
    }
    tx.commit()?;
    db.meta_set("backfill_at", &crate::util::now().to_string())?;
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps() {
        assert_eq!(line_timestamp("2026-12-12T21:40:05.123Z,0.1,abc,6 [FLog::Output] x"), Some(1797111605));
        assert_eq!(line_timestamp("[I] 2026-12-12 22:40:05+01:00 hello"), Some(1797111605));
        assert_eq!(line_timestamp("no time here"), None);
    }

    #[test]
    fn parse_sessions() {
        let log = "\
2026-12-12T10:00:00.000Z,1,a,6 [FLog::Output] ! Joining game 'x' place 100 at 1.1.1.1
2026-12-12T10:00:05.000Z,1,a,6 [FLog::GameJoinLoadTime] Report game_join_loadtime: placeid:100, universeid:7, x
2026-12-12T10:30:00.000Z,1,a,6 [FLog::SingleSurfaceApp] leaveUGCGameInternal
2026-12-12T10:31:00.000Z,1,a,6 [FLog::Output] ! Joining game 'y' place 200 at 1.1.1.1
2026-12-12T11:00:00.000Z,1,a,6 [FLog::Output] ! Joining game 'z' place 300 at 1.1.1.1
2026-12-12T11:20:00.000Z,1,a,6 [FLog::Graphics] last line
";
        let (s, n) = sessions_in_text(log);
        assert_eq!(n, 6);
        assert_eq!(s.len(), 3);
        assert_eq!((s[0].place_id, s[0].universe_id, s[0].end - s[0].start), (100, Some(7), 1800));
        assert_eq!(s[1].end - s[1].start, 29 * 60); // closed by next join
        assert_eq!(s[2].end - s[2].start, 20 * 60); // closed by final line
    }

    #[test]
    fn overlap_and_hops() {
        assert_eq!(subtract(0, 100, &[(20, 30), (50, 200)]), vec![(0, 20), (30, 50)]);
        assert_eq!(subtract(0, 100, &[]), vec![(0, 100)]);
        let f = |s, e| Found { place_id: 1, universe_id: None, start: s, end: e };
        let m = merge_hops(vec![(1, f(0, 100)), (1, f(150, 300)), (2, f(310, 400)), (1, f(1000, 1100))], 90);
        assert_eq!(m.len(), 3);
        assert_eq!((m[0].1.start, m[0].1.end), (0, 300));
    }
}
