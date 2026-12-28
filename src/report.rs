//! One in-memory model of everything played, shared by the dashboard API and the CLI.
//!
//! Games ("entries") are either apps (keyed by detection key, after executable
//! merges) or canonical Roblox experiences (`rbx:<id>`). Sessions are live or
//! backfilled timestamped rows; historical baseline totals (hours played before
//! pb-track, imported from `baseline.json`) are kept apart so they count toward
//! totals but never skew time-of-day or daily analytics.

use anyhow::Result;
use chrono::{Datelike, Duration, NaiveDate};
use chrono_tz::Tz;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

use crate::config::Config;
use crate::db::Db;
use crate::media::{self, Kind};
use crate::state::LiveState;
use crate::tz;

#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub launcher: String,
    pub runner: Option<String>,
    pub roblox_url: Option<String>,
    pub secondary_url: Option<String>,
    pub place_ids: Vec<i64>,
    pub raw_name: Option<String>,
    pub exe_path: Option<String>,
    pub merged_from: Vec<String>,
    pub source: Option<String>,
    pub ignored: bool,
    pub hidden: bool,
    pub icon: String,
    pub banner: String,
    pub cover: String,
    pub has_art: bool,
    pub has_cover: bool,
    pub has_banner: bool,
    /// Wordmark image URL; None when there is no real file (no monogram for logos).
    pub logo: Option<String>,
    pub tags: Vec<String>,
    pub first_seen: i64,
}

#[derive(Debug, Clone)]
pub struct Sess {
    pub id: String,
    pub game: String,
    pub start: i64,
    pub end: i64,
    pub open: bool,
    pub source: String,
}

/// Time on one server / match, inside a game session (never counted twice).
#[derive(Debug, Clone)]
pub struct SrvSess {
    pub id: String,
    pub game: String,
    pub key: String,
    pub label: String,
    pub kind: String,
    pub parent: Option<String>,
    pub start: i64,
    pub end: i64,
    pub open: bool,
}

pub struct Model {
    pub tz: Tz,
    pub now: i64,
    pub entries: Vec<Entry>,
    idx: HashMap<String, usize>,
    /// Newest first.
    pub sessions: Vec<Sess>,
    pub baseline: HashMap<String, i64>,
    pub baseline_rows: Vec<(String, i64, i64)>,
    /// Telemetry summaries by session id.
    pub perf: HashMap<String, crate::telemetry::PerfSummary>,
    /// Driver / kernel / runtime tags by session id.
    pub envs: HashMap<String, crate::telemetry::Env>,
    /// Server sessions, newest first.
    pub servers: Vec<SrvSess>,
    /// Games opted out of server tracking (false).
    pub track_servers: HashMap<String, bool>,
    /// Per-session launcher / instance (recorded since schema v6).
    pub meta: HashMap<String, (Option<String>, Option<String>)>,
}

#[derive(Default, Clone, Debug)]
pub struct Totals {
    pub tracked: i64,
    pub baseline: i64,
    pub sessions: i64,
    pub longest: i64,
    pub last_played: i64,
    pub first_played: i64,
    /// Sum of avg_fps × samples and the sample count, over sessions with FPS.
    pub fps_sum: f64,
    pub fps_n: i64,
}

impl Totals {
    pub fn avg_fps(&self) -> Option<f64> {
        (self.fps_n > 0).then(|| (self.fps_sum / self.fps_n as f64 * 10.0).round() / 10.0)
    }

    pub fn total(&self) -> i64 {
        self.tracked + self.baseline
    }
}

/// The day tracking began. Hours from before it live only in the baseline, so
/// their first play has no timestamp: it is shown as "Before December 12".
pub const TRACKING_SINCE: (i32, u32, u32) = (2026, 12, 12);

/// "Before December 12".
pub fn before_tracking_label() -> String {
    let (y, m, d) = TRACKING_SINCE;
    format!("Before {}", NaiveDate::from_ymd_opt(y, m, d).unwrap().format("%B %-d"))
}

/// When a game was first played, as shown everywhere (API, Library, game page,
/// CLI): the first real session in local time (`Dec 14, 2026`), or "Before
/// December 12" when there is none to go by. That is: no timestamp (missing,
/// zero, not a plausible Unix time), a placeholder exactly at local midnight of
/// the day tracking began, or a game with baseline hours (played before pb-track,
/// so its first session is not its first play).
pub fn first_played_label(tz: Tz, first_played: i64, baseline_secs: i64, now: i64) -> String {
    if !first_played_is_real(tz, first_played, now) || baseline_secs > 0 {
        return before_tracking_label();
    }
    tz::fmt_local(tz, first_played, "%b %-d, %Y")
}

/// A first-played timestamp that came from a real session.
pub fn first_played_is_real(tz: Tz, t: i64, now: i64) -> bool {
    // 2000-01-01: anything older is a default or a unit mix-up, not a session.
    if t < 946_684_800 || t > now + 86_400 {
        return false;
    }
    let (y, m, d) = TRACKING_SINCE;
    let sentinel = NaiveDate::from_ymd_opt(y, m, d)
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .and_then(|n| n.and_local_timezone(tz).earliest())
        .map(|d| d.timestamp());
    sentinel != Some(t)
}

pub fn launcher_label(l: &str) -> &'static str {
    match l {
        "roblox" => "Roblox",
        "ea" => "EA",
        "ubisoft" => "Ubisoft",
        "battlenet" => "Battle.net",
        "steam" => "Steam",
        "epic" => "Epic",
        "gog" => "GOG",
        "native" => "Native",
        "modrinth" => "Modrinth",
        "prism" => "Prism Launcher",
        _ => "Wine",
    }
}

impl Model {
    pub fn load(db: &Db, cfg: &Config) -> Result<Model> {
        let tz = cfg.tz();
        let now = crate::util::now();
        let live = LiveState::read().is_some_and(|s| s.is_live(now));

        let merges: HashMap<String, String> = db.app_merges()?.into_iter().collect();
        let hidden_apps = db.hidden_apps()?;
        let mut tags = db.all_tags()?;
        let mut entries = Vec::new();
        let mut merged_from: HashMap<String, Vec<String>> = HashMap::new();
        for (f, t) in &merges {
            merged_from.entry(t.clone()).or_default().push(f.clone());
        }
        for g in db.app_games()? {
            if g.key == "roblox" || merges.contains_key(&g.key) {
                continue;
            }
            let name = cfg.display_name_t(&g.key, &g.raw_name, g.title.as_deref());
            entries.push(Entry {
                icon: media::url_for(&g.key, &name, Kind::Icon),
                banner: media::url_for(&g.key, &name, Kind::Banner),
                cover: media::url_for(&g.key, &name, Kind::Cover),
                has_art: media::has_real(&g.key, Kind::Icon),
                has_cover: media::has_real(&g.key, Kind::Cover),
                has_banner: media::has_real(&g.key, Kind::Banner),
                logo: media::real_url(&g.key, Kind::Logo),
                tags: tags.remove(&g.key).unwrap_or_default(),
                id: g.key.clone(),
                name,
                kind: "app",
                launcher: g.launcher.clone(),
                runner: g.runner.clone(),
                roblox_url: None,
                secondary_url: None,
                place_ids: vec![],
                raw_name: Some(g.raw_name.clone()),
                exe_path: g.exe_path.clone(),
                merged_from: merged_from.remove(&g.key).unwrap_or_default(),
                source: g.source.clone(),
                ignored: cfg.is_user_ignored(&g.key, &g.raw_name),
                hidden: hidden_apps.contains(&g.key),
                first_seen: g.first_seen,
            });
        }
        let pmap: HashMap<i64, i64> = db.place_map()?.into_iter().collect();
        let mut places_of: HashMap<i64, Vec<i64>> = HashMap::new();
        for (p, g) in &pmap {
            places_of.entry(*g).or_default().push(*p);
        }
        for g in db.roblox_games()? {
            let id = format!("rbx:{}", g.id);
            let name = g.name.clone().unwrap_or_else(|| format!("Place {}", g.primary_place_id));
            let mut places = places_of.remove(&g.id).unwrap_or_default();
            places.sort_by_key(|p| (*p != g.primary_place_id, *p));
            entries.push(Entry {
                icon: media::url_for(&id, &name, Kind::Icon),
                banner: media::url_for(&id, &name, Kind::Banner),
                cover: media::url_for(&id, &name, Kind::Cover),
                has_art: media::has_real(&id, Kind::Icon),
                has_cover: media::has_real(&id, Kind::Cover),
                has_banner: media::has_real(&id, Kind::Banner),
                logo: media::real_url(&id, Kind::Logo),
                tags: tags.remove(&id).unwrap_or_default(),
                id,
                name,
                kind: "roblox",
                launcher: "roblox".into(),
                runner: None,
                roblox_url: Some(g.roblox_url.clone()),
                secondary_url: g.secondary_url.clone(),
                place_ids: places,
                raw_name: None,
                exe_path: None,
                merged_from: vec![],
                source: Some("flatpak_sober".into()),
                ignored: false,
                hidden: g.hidden,
                first_seen: 0,
            });
        }
        let idx: HashMap<String, usize> = entries.iter().enumerate().map(|(i, e)| (e.id.clone(), i)).collect();

        let mut sessions = Vec::new();
        for s in db.all_sessions()? {
            let game = match (&s.app_key, s.place_id) {
                (Some(k), _) if k == "roblox" => continue,
                (Some(k), _) => merges.get(k).cloned().unwrap_or_else(|| k.clone()),
                (None, Some(p)) => match pmap.get(&p) {
                    Some(g) => format!("rbx:{g}"),
                    None => continue,
                },
                _ => continue,
            };
            if !idx.contains_key(&game) {
                continue;
            }
            let open = s.ended_at.is_none();
            let end = match s.ended_at {
                Some(e) => e,
                None if live => now,
                None => s.last_seen,
            };
            if end <= s.started_at {
                continue;
            }
            sessions.push(Sess { id: s.id, game, start: s.started_at, end, open, source: s.source });
        }
        sessions.sort_by(|a, b| b.start.cmp(&a.start));

        let mut baseline = HashMap::new();
        let mut baseline_rows = Vec::new();
        for (p, _src, secs) in db.baseline_rows()? {
            if let Some(g) = pmap.get(&p) {
                let id = format!("rbx:{g}");
                *baseline.entry(id.clone()).or_insert(0) += secs;
                baseline_rows.push((id, p, secs));
            }
        }
        // Heroic / Lutris playtime from before pb-track (net of tracked time).
        for (key, _src, secs) in db.app_baseline_rows()? {
            let id = merges.get(&key).cloned().unwrap_or(key);
            if idx.contains_key(&id) {
                *baseline.entry(id).or_insert(0) += secs;
            }
        }
        let perf = crate::telemetry::all_summaries(db).unwrap_or_default();
        let envs = crate::telemetry::all_envs(db).unwrap_or_default();
        let mut servers = Vec::new();
        for r in db.server_sessions()? {
            let open = r.ended_at.is_none();
            let end = match r.ended_at {
                Some(e) => e,
                None if live => now,
                None => r.last_seen,
            };
            if end <= r.started_at {
                continue;
            }
            servers.push(SrvSess {
                id: format!("s{}", r.id),
                game: merges.get(&r.game_key).cloned().unwrap_or(r.game_key),
                key: r.server_key,
                label: r.label,
                kind: r.kind,
                parent: r.parent_session_id.map(|p| format!("a{p}")),
                start: r.started_at,
                end,
                open,
            });
        }
        servers.sort_by(|a, b| b.start.cmp(&a.start));
        let track_servers = entries
            .iter()
            .map(|e| (e.id.clone(), cfg.servers_for(&e.id, e.raw_name.as_deref().unwrap_or(&e.name))))
            .collect();
        let meta = db.session_meta().unwrap_or_default();
        Ok(Model { tz, now, entries, idx, sessions, baseline, baseline_rows, perf, envs, servers, track_servers, meta })
    }

    pub fn entry(&self, id: &str) -> Option<&Entry> {
        self.idx.get(id).map(|&i| &self.entries[i])
    }

    pub fn visible(&self, e: &Entry) -> bool {
        !e.ignored && !e.hidden
    }

    pub fn visible_id(&self, id: &str) -> bool {
        self.entry(id).is_some_and(|e| self.visible(e))
    }

    pub fn totals(&self) -> HashMap<String, Totals> {
        let mut t: HashMap<String, Totals> = HashMap::new();
        for s in &self.sessions {
            let e = t.entry(s.game.clone()).or_default();
            let d = s.end - s.start;
            e.tracked += d;
            e.sessions += 1;
            e.longest = e.longest.max(d);
            e.last_played = e.last_played.max(s.end);
            if s.start > 0 {
                e.first_played = if e.first_played == 0 { s.start } else { e.first_played.min(s.start) };
            }
            if let Some(p) = self.perf.get(&s.id) {
                if let (Some(f), n) = (p.avg_fps, p.fps_sample_count) {
                    if n > 0 {
                        e.fps_sum += f * n as f64;
                        e.fps_n += n;
                    }
                }
            }
        }
        for (id, secs) in &self.baseline {
            t.entry(id.clone()).or_default().baseline += secs;
        }
        t
    }

    pub fn entry_json(&self, e: &Entry, t: &Totals, grand: i64, include_baseline: bool) -> Value {
        let total = if include_baseline { t.total() } else { t.tracked };
        json!({
            "id": e.id, "name": e.name, "kind": e.kind,
            "launcher": e.launcher, "launcher_label": launcher_label(&e.launcher), "runner": e.runner,
            "icon": e.icon, "banner": e.banner, "has_art": e.has_art,
            "cover": e.cover, "has_cover": e.has_cover, "tags": e.tags,
            "logo": e.logo, "has_logo": e.logo.is_some(),
            "roblox_url": e.roblox_url, "secondary_url": e.secondary_url, "place_ids": e.place_ids,
            "raw_name": e.raw_name, "exe_path": e.exe_path, "merged_from": e.merged_from,
            "source": e.source,
            "ignored": e.ignored, "hidden": e.hidden,
            "total_secs": total, "tracked_secs": t.tracked, "baseline_secs": t.baseline,
            "sessions": t.sessions,
            "avg_secs": if t.sessions > 0 { t.tracked / t.sessions } else { 0 },
            "avg_fps": t.avg_fps(),
            "longest_secs": t.longest,
            "last_played": if t.last_played > 0 { Some(t.last_played) } else { None },
            "last_played_label": if t.last_played > 0 { Some(tz::fmt_local(self.tz, t.last_played, "%b %-d, %Y")) } else { None },
            "first_played": first_played_is_real(self.tz, t.first_played, self.now).then_some(t.first_played),
            "first_played_label": first_played_label(self.tz, t.first_played, t.baseline, self.now),
            "share": if grand > 0 { total as f64 / grand as f64 } else { 0.0 },
        })
    }

    /// Library rows. `rollup` folds every Roblox experience into one "Roblox" row.
    pub fn library(&self, rollup: bool, include_baseline: bool, include_hidden: bool) -> Value {
        let totals = self.totals();
        let shown: Vec<&Entry> = self.entries.iter().filter(|e| include_hidden || self.visible(e)).collect();
        let val = |e: &Entry| {
            let t = totals.get(&e.id).cloned().unwrap_or_default();
            if include_baseline { t.total() } else { t.tracked }
        };
        let grand: i64 = shown.iter().map(|e| val(e)).sum();
        let mut rows: Vec<Value> = Vec::new();
        if rollup {
            let mut agg = Totals::default();
            let mut top: Option<(&Entry, i64)> = None;
            let mut n = 0;
            for e in shown.iter().filter(|e| e.kind == "roblox") {
                let t = totals.get(&e.id).cloned().unwrap_or_default();
                if t.total() == 0 {
                    continue;
                }
                n += 1;
                agg.tracked += t.tracked;
                agg.baseline += t.baseline;
                agg.sessions += t.sessions;
                agg.longest = agg.longest.max(t.longest);
                agg.last_played = agg.last_played.max(t.last_played);
                if first_played_is_real(self.tz, t.first_played, self.now) {
                    agg.first_played = if agg.first_played == 0 { t.first_played } else { agg.first_played.min(t.first_played) };
                }
                agg.fps_sum += t.fps_sum;
                agg.fps_n += t.fps_n;
                if top.is_none_or(|(_, v)| val(e) > v) {
                    top = Some((e, val(e)));
                }
            }
            if n > 0 {
                let total = if include_baseline { agg.total() } else { agg.tracked };
                rows.push(json!({
                    "id": "roblox", "name": "Roblox", "kind": "rollup",
                    "launcher": "roblox", "launcher_label": "Roblox",
                    "icon": media::url_for("roblox", "Roblox", Kind::Icon),
                    "banner": top.map(|(e, _)| e.banner.clone()).unwrap_or_default(),
                    "cover": media::url_for("roblox", "Roblox", Kind::Cover),
                    "has_cover": media::has_real("roblox", Kind::Cover),
                    "tags": [], "hidden": false,
                    "roblox_url": "https://www.roblox.com/discover",
                    "total_secs": total, "tracked_secs": agg.tracked, "baseline_secs": agg.baseline,
                    "sessions": agg.sessions,
                    "avg_secs": if agg.sessions > 0 { agg.tracked / agg.sessions } else { 0 },
                    "avg_fps": agg.avg_fps(),
                    "longest_secs": agg.longest,
                    "last_played": if agg.last_played > 0 { Some(agg.last_played) } else { None },
                    "last_played_label": if agg.last_played > 0 { Some(tz::fmt_local(self.tz, agg.last_played, "%b %-d, %Y")) } else { None },
                    "first_played": first_played_is_real(self.tz, agg.first_played, self.now).then_some(agg.first_played),
                    "first_played_label": first_played_label(self.tz, agg.first_played, agg.baseline, self.now),
                    "share": if grand > 0 { total as f64 / grand as f64 } else { 0.0 },
                    "experiences": n,
                }));
            }
        }
        for e in shown.iter().filter(|e| !(rollup && e.kind == "roblox")) {
            let t = totals.get(&e.id).cloned().unwrap_or_default();
            if t.total() == 0 && t.sessions == 0 {
                continue;
            }
            rows.push(self.entry_json(e, &t, grand, include_baseline));
        }
        rows.sort_by(|a, b| b["total_secs"].as_i64().cmp(&a["total_secs"].as_i64()));
        json!({ "games": rows, "grand_total_secs": grand })
    }

    pub fn session_json(&self, s: &Sess) -> Value {
        let e = self.entry(&s.game);
        let (range, date) = tz::session_label(self.tz, s.start, s.end, self.now);
        json!({
            "id": s.id, "game_id": s.game,
            "game": e.map(|e| e.name.clone()).unwrap_or_default(),
            "icon": e.map(|e| e.icon.clone()).unwrap_or_default(),
            "cover": e.map(|e| e.cover.clone()).unwrap_or_default(),
            "launcher": e.map(|e| e.launcher.clone()).unwrap_or_default(),
            "launcher_label": e.map(|e| launcher_label(&e.launcher)).unwrap_or("Wine"),
            "roblox_url": e.and_then(|e| e.roblox_url.clone()),
            "source": s.source, "open": s.open,
            "start": s.start, "end": s.end, "duration_secs": s.end - s.start,
            "time_range": range, "date_label": date,
            "when_label": tz::when_label(self.tz, s.start, self.now),
            "end_clock": tz::fmt_local(self.tz, s.end, "%H:%M"),
            "session_launcher": self.meta.get(&s.id).and_then(|m| m.0.clone()),
            "instance": self.meta.get(&s.id).and_then(|m| m.1.clone()),
            "start_local": tz::fmt_local(self.tz, s.start, "%Y-%m-%d %H:%M"),
            "perf": self.perf.get(&s.id),
            "env": self.envs.get(&s.id),
            "servers": self.servers_of(&s.id),
        })
    }

    /// Server sessions inside one game session, in play order.
    pub fn servers_of(&self, sid: &str) -> Vec<Value> {
        let mut v: Vec<&SrvSess> = self.servers.iter().filter(|x| x.parent.as_deref() == Some(sid)).collect();
        v.sort_by_key(|x| x.start);
        v.into_iter()
            .map(|x| {
                json!({
                    "id": x.id, "key": x.key, "label": x.label, "kind": x.kind, "open": x.open,
                    "start": x.start, "end": x.end, "duration_secs": x.end - x.start,
                    "time_range": tz::session_label(self.tz, x.start, x.end, self.now).0,
                    "avg_fps": self.perf.get(&x.id).and_then(|p| p.avg_fps),
                })
            })
            .collect()
    }

    /// Every server a game was played on: total time, visits, last visit, FPS.
    pub fn game_servers(&self, id: &str) -> Vec<Value> {
        struct Agg<'a> {
            label: &'a str,
            kind: &'a str,
            secs: i64,
            visits: i64,
            last: i64,
            fps_sum: f64,
            fps_n: i64,
        }
        let mut by: HashMap<&str, Agg> = HashMap::new();
        // Newest first, so the label is the latest one.
        for x in self.servers.iter().filter(|x| x.game == id) {
            let a = by.entry(&x.key).or_insert(Agg { label: &x.label, kind: &x.kind, secs: 0, visits: 0, last: 0, fps_sum: 0.0, fps_n: 0 });
            a.secs += x.end - x.start;
            a.visits += 1;
            a.last = a.last.max(x.end);
            if let Some(p) = self.perf.get(&x.id) {
                if let (Some(f), n) = (p.avg_fps, p.fps_sample_count) {
                    if n > 0 {
                        a.fps_sum += f * n as f64;
                        a.fps_n += n;
                    }
                }
            }
        }
        let mut v: Vec<(&str, Agg)> = by.into_iter().collect();
        v.sort_by(|a, b| b.1.secs.cmp(&a.1.secs).then(a.0.cmp(b.0)));
        v.into_iter()
            .map(|(k, a)| {
                json!({
                    "key": k, "label": a.label, "kind": a.kind, "total_secs": a.secs, "visits": a.visits,
                    "last_played": a.last, "last_played_label": tz::fmt_local(self.tz, a.last, "%b %-d, %Y"),
                    "avg_fps": (a.fps_n > 0).then(|| (a.fps_sum / a.fps_n as f64 * 10.0).round() / 10.0),
                })
            })
            .collect()
    }

    /// Lifetime performance of a game, its driver/runtime groups and a
    /// baseline-vs-recent comparison.
    pub fn game_perf(&self, id: &str) -> Value {
        use crate::telemetry::{Env, PerfSummary};
        // Oldest first, only sessions with FPS data.
        let mut rows: Vec<(&Sess, &PerfSummary, Option<&Env>)> = self
            .sessions
            .iter()
            .filter(|s| s.game == id || (id == "roblox" && s.game.starts_with("rbx:")))
            .filter_map(|s| self.perf.get(&s.id).map(|p| (s, p, self.envs.get(&s.id))))
            .collect();
        rows.sort_by_key(|(s, _, _)| s.start);
        let all: Vec<&PerfSummary> = rows.iter().map(|r| r.1).collect();
        let lifetime = agg_perf(&all);
        let env_key = |e: Option<&Env>| -> (String, String) {
            (
                e.and_then(|e| e.gpu_driver.clone()).unwrap_or_else(|| "unknown driver".into()),
                e.and_then(|e| e.runtime.clone()).unwrap_or_else(|| "unknown runtime".into()),
            )
        };
        // Driver / runtime groups, in the order they were first used.
        let mut groups: Vec<((String, String), Vec<usize>)> = Vec::new();
        for (i, (_, p, e)) in rows.iter().enumerate() {
            if p.avg_fps.is_none() {
                continue;
            }
            let k = env_key(*e);
            match groups.iter_mut().find(|g| g.0 == k) {
                Some(g) => g.1.push(i),
                None => groups.push((k, vec![i])),
            }
        }
        let group_json: Vec<Value> = groups
            .iter()
            .map(|((drv, rt), idx)| {
                let ps: Vec<&PerfSummary> = idx.iter().map(|&i| rows[i].1).collect();
                let a = agg_perf(&ps);
                json!({
                    "driver": drv, "runtime": rt, "sessions": idx.len(),
                    "kernel": idx.last().and_then(|&i| rows[i].2.and_then(|e| e.kernel.clone())),
                    "avg_fps": a["avg_fps"], "p1_low_fps": a["p1_low_fps"], "frametime_avg_ms": a["frametime_avg_ms"],
                    "first": tz::fmt_local(self.tz, rows[idx[0]].0.start, "%b %-d, %Y"),
                    "last": tz::fmt_local(self.tz, rows[*idx.last().unwrap()].0.start, "%b %-d, %Y"),
                })
            })
            .collect();
        // Baseline vs recent: the current driver/runtime against the previous one;
        // with a single setup, the latest sessions against the earlier ones.
        let fps_idx: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].1.avg_fps.is_some()).collect();
        let mut delta = Value::Null;
        if fps_idx.len() >= 2 {
            let cur_key = env_key(rows[*fps_idx.last().unwrap()].2);
            let cur: Vec<usize> = fps_idx.iter().copied().filter(|&i| env_key(rows[i].2) == cur_key).collect();
            let prev_group = groups.iter().rev().find(|g| g.0 != cur_key);
            let (base, recent, changed): (Vec<usize>, Vec<usize>, Vec<String>) = match prev_group {
                Some((pk, pidx)) => {
                    let mut ch = Vec::new();
                    if pk.0 != cur_key.0 {
                        ch.push(format!("Driver {} → {}", pk.0, cur_key.0));
                    }
                    if pk.1 != cur_key.1 {
                        ch.push(format!("Runtime {} → {}", pk.1, cur_key.1));
                    }
                    (pidx.iter().rev().take(10).copied().collect(), cur.iter().rev().take(10).copied().collect(), ch)
                }
                None => {
                    let n_recent = (fps_idx.len() / 2).clamp(1, 5);
                    let (b, r) = fps_idx.split_at(fps_idx.len() - n_recent);
                    (b.iter().rev().take(20).copied().collect(), r.to_vec(), vec![])
                }
            };
            let pa = agg_perf(&base.iter().map(|&i| rows[i].1).collect::<Vec<_>>());
            let pr = agg_perf(&recent.iter().map(|&i| rows[i].1).collect::<Vec<_>>());
            let pct = |k: &str| -> Value {
                match (pa[k].as_f64(), pr[k].as_f64()) {
                    (Some(a), Some(b)) if a > 0.0 => json!(((b - a) / a * 1000.0).round() / 10.0),
                    _ => Value::Null,
                }
            };
            delta = json!({
                "baseline": { "sessions": base.len(), "avg_fps": pa["avg_fps"], "p1_low_fps": pa["p1_low_fps"],
                              "frametime_avg_ms": pa["frametime_avg_ms"], "driver": prev_group.map(|g| g.0.0.clone()),
                              "runtime": prev_group.map(|g| g.0.1.clone()) },
                "recent": { "sessions": recent.len(), "avg_fps": pr["avg_fps"], "p1_low_fps": pr["p1_low_fps"],
                            "frametime_avg_ms": pr["frametime_avg_ms"], "driver": cur_key.0, "runtime": cur_key.1 },
                "delta_pct": { "avg_fps": pct("avg_fps"), "p1_low_fps": pct("p1_low_fps"), "frametime_avg_ms": pct("frametime_avg_ms") },
                "changed": changed,
                "by_env": prev_group.is_some(),
            });
        }
        json!({ "lifetime": lifetime, "env_groups": group_json, "delta": delta, "sessions_with_perf": rows.len() })
    }

    pub fn sessions_filtered(&self, game: Option<&str>, launcher: Option<&str>, from: Option<NaiveDate>, to: Option<NaiveDate>) -> Vec<&Sess> {
        self.sessions
            .iter()
            .filter(|s| self.visible_id(&s.game) || game == Some(s.game.as_str()))
            .filter(|s| match game {
                Some("roblox") => s.game.starts_with("rbx:"),
                Some(g) => s.game == g,
                None => true,
            })
            .filter(|s| {
                launcher.is_none_or(|l| {
                    self.entry(&s.game).is_some_and(|e| {
                        // "minecraft" is a platform: every Minecraft launcher; other
                        // launchers leave out the Minecraft entries they run.
                        let mc = crate::platform::is_minecraft(e);
                        if l == "minecraft" { mc } else { e.launcher == l }
                    })
                })
            })
            .filter(|s| from.is_none_or(|d| tz::local_date(self.tz, s.end) >= d))
            .filter(|s| to.is_none_or(|d| tz::local_date(self.tz, s.start) <= d))
            .collect()
    }

    /// Seconds per local day, split at midnight.
    fn day_totals<'a>(&self, it: impl Iterator<Item = &'a Sess>) -> BTreeMap<NaiveDate, i64> {
        let mut m = BTreeMap::new();
        for s in it {
            for (d, secs) in tz::split_days(self.tz, s.start, s.end) {
                *m.entry(d).or_insert(0) += secs;
            }
        }
        m
    }

    pub fn streaks(&self) -> (i64, i64) {
        let days = self.day_totals(self.sessions.iter().filter(|s| self.visible_id(&s.game)));
        let played: Vec<NaiveDate> = days.iter().filter(|(_, s)| **s >= 60).map(|(d, _)| *d).collect();
        let mut longest = 0;
        let mut run = 0;
        let mut prev: Option<NaiveDate> = None;
        for d in &played {
            run = if prev.is_some_and(|p| p.succ_opt() == Some(*d)) { run + 1 } else { 1 };
            longest = longest.max(run);
            prev = Some(*d);
        }
        let today = tz::local_date(self.tz, self.now);
        let set: std::collections::HashSet<NaiveDate> = played.iter().copied().collect();
        let mut cur = 0;
        let mut d = if set.contains(&today) { today } else { today.pred_opt().unwrap() };
        while set.contains(&d) {
            cur += 1;
            d = d.pred_opt().unwrap();
        }
        (cur, longest)
    }

    pub fn summary(&self) -> Value {
        let totals = self.totals();
        let vis: Vec<&Entry> = self.entries.iter().filter(|e| self.visible(e)).collect();
        let tracked: i64 = vis.iter().map(|e| totals.get(&e.id).map(|t| t.tracked).unwrap_or(0)).sum();
        let baseline: i64 = vis.iter().map(|e| totals.get(&e.id).map(|t| t.baseline).unwrap_or(0)).sum();
        let sess: Vec<&Sess> = self.sessions.iter().filter(|s| self.visible_id(&s.game)).collect();
        let longest = sess.iter().max_by_key(|s| s.end - s.start);
        let (cur, best) = self.streaks();
        let most = vis
            .iter()
            .map(|e| (e, totals.get(&e.id).map(|t| t.total()).unwrap_or(0)))
            .filter(|(_, v)| *v > 0)
            .max_by_key(|(_, v)| *v);
        let today = tz::local_date(self.tz, self.now);
        let week_start = today - Duration::days(today.weekday().num_days_from_monday() as i64);
        let days = self.day_totals(sess.iter().copied());
        let today_secs = days.get(&today).copied().unwrap_or(0);
        let week_secs: i64 = days.range(week_start..).map(|(_, s)| s).sum();
        let backfill: i64 = sess.iter().filter(|s| s.source == "backfill").map(|s| s.end - s.start).sum();
        json!({
            "total_secs": tracked + baseline,
            "tracked_secs": tracked,
            "live_secs": tracked - backfill,
            "backfill_secs": backfill,
            "baseline_secs": baseline,
            "sessions": sess.len(),
            "avg_secs": if sess.is_empty() { 0 } else { tracked / sess.len() as i64 },
            "longest": longest.map(|s| json!({
                "secs": s.end - s.start, "game_id": s.game,
                "game": self.entry(&s.game).map(|e| e.name.clone()),
                "date": tz::fmt_local(self.tz, s.start, "%b %-d, %Y"),
            })),
            "streak_current": cur, "streak_longest": best,
            "most_played": most.map(|(e, v)| json!({
                "id": e.id, "name": e.name, "icon": e.icon, "banner": e.banner, "cover": e.cover,
                "roblox_url": e.roblox_url, "secs": v, "launcher": e.launcher,
            })),
            "games": vis.iter().filter(|e| totals.get(&e.id).is_some_and(|t| t.total() > 0)).count(),
            "today_secs": today_secs, "week_secs": week_secs,
            "timezone": self.tz.name(),
        })
    }

    /// Habit analytics from timestamped sessions only (never the baseline).
    pub fn insights(&self, launcher: Option<&str>, game: Option<&str>) -> Value {
        let sess: Vec<&Sess> = self
            .sessions
            .iter()
            .filter(|s| self.visible_id(&s.game) || game == Some(s.game.as_str()))
            .filter(|s| game.is_none_or(|g| s.game == g))
            .filter(|s| {
                launcher.is_none_or(|l| {
                    self.entry(&s.game).is_some_and(|e| {
                        // "minecraft" is a platform: every Minecraft launcher; other
                        // launchers leave out the Minecraft entries they run.
                        let mc = crate::platform::is_minecraft(e);
                        if l == "minecraft" { mc } else { e.launcher == l }
                    })
                })
            })
            .collect();
        let mut hours = [0i64; 24];
        for s in &sess {
            tz::add_hours(self.tz, s.start, s.end, &mut hours);
        }
        // Per (day, launcher), split at local midnight.
        let mut per_day: BTreeMap<NaiveDate, BTreeMap<String, i64>> = BTreeMap::new();
        for s in &sess {
            let l = self.entry(&s.game).map(|e| e.launcher.clone()).unwrap_or_default();
            for (d, secs) in tz::split_days(self.tz, s.start, s.end) {
                *per_day.entry(d).or_default().entry(l.clone()).or_insert(0) += secs;
            }
        }
        let day_total = |d: &NaiveDate| per_day.get(d).map(|m| m.values().sum::<i64>()).unwrap_or(0);
        let mut dow = [0i64; 7];
        for d in per_day.keys() {
            dow[d.weekday().num_days_from_monday() as usize] += day_total(d);
        }
        let today = tz::local_date(self.tz, self.now);
        // Heatmap: 53 full weeks ending this week (Monday-first columns).
        let end_week = today + Duration::days(6 - today.weekday().num_days_from_monday() as i64);
        let start = end_week - Duration::days(53 * 7 - 1);
        let mut heat = Vec::new();
        let mut d = start;
        while d <= end_week {
            heat.push(json!({ "date": d.to_string(), "secs": if d > today { -1 } else { day_total(&d) } }));
            d = d.succ_opt().unwrap();
        }
        let launchers: Vec<String> = {
            let mut v: Vec<String> = per_day.values().flat_map(|m| m.keys().cloned()).collect();
            v.sort();
            v.dedup();
            v
        };
        let bucket = |from: NaiveDate, to: NaiveDate| -> Value {
            let mut m: BTreeMap<String, i64> = BTreeMap::new();
            for (_, ls) in per_day.range(from..=to) {
                for (l, s) in ls {
                    *m.entry(l.clone()).or_insert(0) += s;
                }
            }
            json!(m)
        };
        let mut daily = Vec::new();
        for i in (0..30).rev() {
            let d = today - Duration::days(i);
            daily.push(json!({ "label": d.format("%b %-d").to_string(), "key": d.to_string(), "by": bucket(d, d) }));
        }
        let mut weekly = Vec::new();
        let this_monday = today - Duration::days(today.weekday().num_days_from_monday() as i64);
        for i in (0..26).rev() {
            let s = this_monday - Duration::days(7 * i);
            weekly.push(json!({ "label": format!("W{}", s.iso_week().week()), "key": s.to_string(), "by": bucket(s, s + Duration::days(6)) }));
        }
        let mut monthly = Vec::new();
        let (mut y, mut mo) = (today.year(), today.month());
        let mut months = Vec::new();
        for _ in 0..12 {
            months.push((y, mo));
            if mo == 1 {
                y -= 1;
                mo = 12;
            } else {
                mo -= 1;
            }
        }
        for (y, m) in months.into_iter().rev() {
            let s = NaiveDate::from_ymd_opt(y, m, 1).unwrap();
            let e = if m == 12 { NaiveDate::from_ymd_opt(y + 1, 1, 1) } else { NaiveDate::from_ymd_opt(y, m + 1, 1) }
                .unwrap()
                .pred_opt()
                .unwrap();
            monthly.push(json!({ "label": s.format("%b %Y").to_string(), "key": s.to_string(), "by": bucket(s, e) }));
        }
        let peak = hours.iter().enumerate().max_by_key(|(_, v)| **v).map(|(h, _)| h).unwrap_or(0);
        let tracked: i64 = hours.iter().sum();
        json!({
            "hours": hours, "dow": dow, "heatmap": heat,
            "peak_hour": if tracked > 0 { Some(peak) } else { None },
            "archetype": if tracked > 0 { Some(archetype(&hours)) } else { None },
            "launchers": launchers,
            "stacked": { "daily": daily, "weekly": weekly, "monthly": monthly },
            "tracked_secs": tracked,
            "timezone": self.tz.name(),
        })
    }

    pub fn game_detail(&self, id: &str) -> Option<Value> {
        let e = self.entry(id)?;
        let totals = self.totals();
        let t = totals.get(id).cloned().unwrap_or_default();
        let mut v = self.entry_json(e, &t, 0, true);
        let sess: Vec<Value> = self.sessions.iter().filter(|s| s.game == id).map(|s| self.session_json(s)).collect();
        v["session_list"] = json!(sess);
        v["insights"] = self.insights(None, Some(id));
        v["perf"] = self.game_perf(id);
        v["servers"] = json!(self.game_servers(id));
        v["track_servers"] = json!(self.track_servers.get(id).copied().unwrap_or(true));
        v["env"] = self.game_env(id);
        let backfill: i64 = self.sessions.iter().filter(|s| s.game == id && s.source == "backfill").map(|s| s.end - s.start).sum();
        v["split"] = json!({
            "tracked_secs": t.tracked, "baseline_secs": t.baseline,
            "live_secs": t.tracked - backfill, "backfill_secs": backfill,
        });
        Some(v)
    }

    /// What a game ran on: runtimes (Proton / Wine builds), GPU drivers and
    /// kernels with how many sessions each, and the newest session's GPU.
    pub fn game_env(&self, id: &str) -> Value {
        let mut runtimes: BTreeMap<String, i64> = BTreeMap::new();
        let mut drivers: BTreeMap<String, i64> = BTreeMap::new();
        let mut kernels: BTreeMap<String, i64> = BTreeMap::new();
        let mut gpu: Option<String> = None;
        // Sessions are newest first.
        for s in self.sessions.iter().filter(|s| s.game == id) {
            let Some(e) = self.envs.get(&s.id) else { continue };
            let add = |m: &mut BTreeMap<String, i64>, v: &Option<String>| {
                if let Some(v) = v.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                    *m.entry(v.to_string()).or_insert(0) += 1;
                }
            };
            add(&mut runtimes, &e.runtime);
            add(&mut drivers, &e.gpu_driver);
            add(&mut kernels, &e.kernel);
            if gpu.is_none() {
                gpu = e.gpu_name.clone().filter(|g| !g.trim().is_empty());
            }
        }
        let list = |m: BTreeMap<String, i64>| {
            let mut v: Vec<(String, i64)> = m.into_iter().collect();
            v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            v.into_iter().map(|(name, n)| json!({ "name": name, "sessions": n })).collect::<Vec<_>>()
        };
        json!({ "runtimes": list(runtimes), "drivers": list(drivers), "kernels": list(kernels), "gpu": gpu })
    }

    pub fn export_json(&self) -> Value {
        let totals = self.totals();
        json!({
            "exported_at": tz::iso(self.tz, self.now),
            "timezone": self.tz.name(),
            "games": self.entries.iter().map(|e| {
                let t = totals.get(&e.id).cloned().unwrap_or_default();
                json!({
                    "id": e.id, "name": e.name, "launcher": e.launcher, "runner": e.runner,
                    "roblox_url": e.roblox_url, "secondary_url": e.secondary_url, "place_ids": e.place_ids,
                    "raw_name": e.raw_name, "ignored": e.ignored, "hidden": e.hidden, "tags": e.tags,
                    "tracked_secs": t.tracked, "baseline_secs": t.baseline, "sessions": t.sessions,
                    "avg_fps": t.avg_fps(),
                    "first_played": first_played_is_real(self.tz, t.first_played, self.now).then_some(tz::iso(self.tz, t.first_played)),
                    "first_played_label": first_played_label(self.tz, t.first_played, t.baseline, self.now),
                })
            }).collect::<Vec<_>>(),
            "sessions": self.sessions.iter().map(|s| json!({
                "id": s.id, "game_id": s.game,
                "game": self.entry(&s.game).map(|e| e.name.clone()),
                "source": s.source, "start": tz::iso(self.tz, s.start), "end": tz::iso(self.tz, s.end),
                "duration_secs": s.end - s.start, "open": s.open,
                "perf": self.perf.get(&s.id),
                "env": self.envs.get(&s.id),
            })).collect::<Vec<_>>(),
            "server_sessions": self.servers.iter().map(|x| json!({
                "id": x.id, "game_id": x.game, "server_key": x.key, "server": x.label, "kind": x.kind,
                "session_id": x.parent, "start": tz::iso(self.tz, x.start), "end": tz::iso(self.tz, x.end),
                "duration_secs": x.end - x.start, "perf": self.perf.get(&x.id),
            })).collect::<Vec<_>>(),
            "baseline": self.baseline_rows.iter().map(|(g, p, secs)| json!({
                "game_id": g, "game": self.entry(g).map(|e| e.name.clone()),
                "place_id": p, "seconds": secs, "source": crate::catalog::BASELINE_SOURCE,
            })).collect::<Vec<_>>(),
        })
    }

    pub fn export_csv(&self) -> String {
        fn q(s: &str) -> String {
            if s.contains([',', '"', '\n']) {
                format!("\"{}\"", s.replace('"', "\"\""))
            } else {
                s.to_string()
            }
        }
        let mut o = String::from(
            "id,game_id,game,launcher,source,start,end,duration_secs,avg_fps,min_fps,max_fps,p1_low_fps,avg_cpu_pct,avg_gpu_pct,peak_ram_mb,peak_vram_mb,median_fps,high_fps,p01_low_fps,frametime_avg_ms,frametime_p99_ms,gpu_driver,kernel,runtime\n",
        );
        let f = |v: Option<f64>| v.map(|x| x.to_string()).unwrap_or_default();
        for s in &self.sessions {
            let e = self.entry(&s.game);
            let p = self.perf.get(&s.id);
            let env = self.envs.get(&s.id);
            o += &format!(
                "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
                s.id,
                q(&s.game),
                q(&e.map(|e| e.name.clone()).unwrap_or_default()),
                e.map(|e| e.launcher.as_str()).unwrap_or(""),
                s.source,
                tz::iso(self.tz, s.start),
                tz::iso(self.tz, s.end),
                s.end - s.start,
                f(p.and_then(|p| p.avg_fps)),
                f(p.and_then(|p| p.min_fps)),
                f(p.and_then(|p| p.max_fps)),
                f(p.and_then(|p| p.p1_low_fps)),
                f(p.and_then(|p| p.avg_cpu_pct)),
                f(p.and_then(|p| p.avg_gpu_pct)),
                f(p.and_then(|p| p.peak_ram_mb)),
                f(p.and_then(|p| p.peak_vram_mb)),
                f(p.and_then(|p| p.median_fps)),
                f(p.and_then(|p| p.high_fps)),
                f(p.and_then(|p| p.p01_low_fps)),
                f(p.and_then(|p| p.frametime_avg_ms)),
                f(p.and_then(|p| p.frametime_p99_ms)),
                q(env.and_then(|e| e.gpu_driver.as_deref()).unwrap_or("")),
                q(env.and_then(|e| e.kernel.as_deref()).unwrap_or("")),
                q(env.and_then(|e| e.runtime.as_deref()).unwrap_or("")),
            );
        }
        for (g, p, secs) in &self.baseline_rows {
            let name = self.entry(g).map(|e| e.name.clone()).unwrap_or_default();
            o += &format!("baseline-{p},{},{},roblox,{},,,{},,,,,,,,,,,,,,,,\n", q(g), q(&name), crate::catalog::BASELINE_SOURCE, secs);
        }
        o
    }
}

/// Combine session summaries: FPS metrics weighted by FPS samples, hardware
/// averages by samples, peaks as the maximum.
pub fn agg_perf(list: &[&crate::telemetry::PerfSummary]) -> Value {
    use crate::telemetry::PerfSummary;
    let wavg = |f: &dyn Fn(&PerfSummary) -> Option<f64>, w: &dyn Fn(&PerfSummary) -> i64| -> Value {
        let (mut a, mut n) = (0.0, 0.0);
        for p in list {
            if let Some(v) = f(p) {
                let w = w(p).max(1) as f64;
                a += v * w;
                n += w;
            }
        }
        if n > 0.0 { json!((a / n * 10.0).round() / 10.0) } else { Value::Null }
    };
    let max = |f: &dyn Fn(&PerfSummary) -> Option<f64>| -> Value {
        list.iter().filter_map(|p| f(p)).reduce(f64::max).map(|v| json!(v)).unwrap_or(Value::Null)
    };
    let fw = |p: &PerfSummary| p.fps_sample_count;
    let sw = |p: &PerfSummary| p.sample_count;
    let mut v = json!({
        "sessions": list.len(),
        "avg_fps": wavg(&|p| p.avg_fps, &fw),
        "median_fps": wavg(&|p| p.median_fps, &fw),
        "high_fps": wavg(&|p| p.high_fps, &fw),
        "p1_low_fps": wavg(&|p| p.p1_low_fps, &fw),
        "p01_low_fps": wavg(&|p| p.p01_low_fps, &fw),
        "frametime_avg_ms": wavg(&|p| p.frametime_avg_ms, &fw),
        "frametime_p99_ms": wavg(&|p| p.frametime_p99_ms, &fw),
        "avg_cpu_pct": wavg(&|p| p.avg_cpu_pct, &sw), "peak_cpu_pct": max(&|p| p.peak_cpu_pct),
        "avg_gpu_pct": wavg(&|p| p.avg_gpu_pct, &sw), "peak_gpu_pct": max(&|p| p.peak_gpu_pct),
        "avg_ram_mb": wavg(&|p| p.avg_ram_mb, &sw), "peak_ram_mb": max(&|p| p.peak_ram_mb),
        "avg_vram_mb": wavg(&|p| p.avg_vram_mb, &sw), "peak_vram_mb": max(&|p| p.peak_vram_mb),
    });
    for (i, m) in crate::db::HW_METRICS.iter().enumerate() {
        v[format!("avg_{m}")] = wavg(&|p| p.hw_avg[i], &sw);
        v[format!("peak_{m}")] = max(&|p| p.hw_peak[i]);
    }
    v
}

/// A label for when someone mostly plays, from the busiest 3-hour window.
pub fn archetype(hours: &[i64; 24]) -> &'static str {
    let win = |h: usize| hours[h] + hours[(h + 1) % 24] + hours[(h + 2) % 24];
    let peak = (0..24).max_by_key(|&h| win(h)).unwrap_or(0);
    let mid = (peak + 1) % 24;
    match mid {
        5..=8 => "mostly early mornings",
        9..=11 => "mostly mornings",
        12..=16 => "mostly afternoons",
        17..=20 => "mostly evenings",
        21..=23 => "mostly late evenings",
        _ => "mostly after midnight",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_played_before_tracking() {
        let tz: Tz = "Europe/Stockholm".parse().unwrap();
        let now = 1_797_400_000; // Dec 16, 2026
        assert_eq!(before_tracking_label(), "Before December 12");
        // Missing, zero, negative, implausible or in the future: no real timestamp.
        for t in [0, -5, 12_345, now + 10 * 86_400] {
            assert_eq!(first_played_label(tz, t, 0, now), "Before December 12", "{t}");
        }
        // Placeholder at local midnight of the rollout day.
        let midnight = NaiveDate::from_ymd_opt(2026, 12, 12).unwrap().and_hms_opt(0, 0, 0).unwrap();
        let sentinel = midnight.and_local_timezone(tz).unwrap().timestamp();
        assert_eq!(first_played_label(tz, sentinel, 0, now), "Before December 12");
        // Baseline hours were played before tracking, whatever the first session says.
        let real = sentinel + 3600 * 50; // Dec 14, 02:00 local
        assert_eq!(first_played_label(tz, real, 7200, now), "Before December 12");
        // A real session: local date.
        assert_eq!(first_played_label(tz, real, 0, now), "Dec 14, 2026");
        assert!(first_played_is_real(tz, real, now));
        assert!(!first_played_is_real(tz, sentinel, now));
        // 23:30 UTC on Dec 12 is already Dec 13 in Stockholm.
        let late = sentinel + 3600 * 24 + 1800;
        assert_eq!(first_played_label(tz, late, 0, now), "Dec 13, 2026");
    }
}
