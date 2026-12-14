//! The background watcher: a single-threaded tokio loop that multiplexes the
//! /proc poll timer, inotify events from Sober's logs, Roblox name lookups and
//! shutdown signals. It also hosts the local web dashboard and runs the media
//! fetcher and weekly backups in the background.
//!
//! Every detected executable maps to one canonical game (its `app_merge`
//! target, if any): all processes of a canonical game share one session and
//! one telemetry track, so merged or aliased binaries are never double counted.
//!
//! Reliability rules:
//! - Every open minute counts; there is no idle detection.
//! - Leaving and rejoining the same canonical game within `hop_merge_secs`
//!   reopens the previous session instead of starting a new one.
//! - Heartbeats are written every 30 s. A wall-clock jump that the monotonic
//!   clock didn't see means the machine was suspended: sessions are closed at
//!   their last pre-suspend heartbeat and never merged across the gap.

use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::mpsc;

use crate::config::{config_path, Config};
use crate::db::Db;
use crate::mango;
use crate::procscan::{Detected, Kind, Scanner};
use crate::roblox_api;
use crate::sober::{LogEvent, LogTail};
use crate::state::{LiveExperience, LiveGame, LivePerf, LiveState};
use crate::telemetry::{self, Group, Sampler, Track};
use crate::util::now;

/// Heartbeats go to SQLite this often; a crash loses at most this much time.
const FLUSH_EVERY: i64 = 30;
/// A game must be missing this long (and for at least two polls) before its session ends.
const GRACE_MS: u64 = 3000;
/// Merges (Manage → merge) are re-read this often.
const MERGES_EVERY: i64 = 10;
/// Retry failed Roblox name lookups after this many seconds.
const RESOLVE_RETRY: i64 = 600;
/// Wall clock running this much ahead of the monotonic clock means a suspend.
const SUSPEND_SLACK: i64 = 20;
const MEDIA_EVERY: i64 = 6 * 3600;
const BACKUP_CHECK_EVERY: i64 = 3600;

struct Active {
    session_id: i64,
    raw_name: String,
    kind: Kind,
    launcher: String,
    runner: Option<String>,
    started_at: i64,
    last_seen: i64,
    missed: u32,
    pids: Vec<u32>,
    /// Lowercased executable stems of every binary in this canonical game.
    stems: Vec<String>,
    source: String,
    runtime: Option<String>,
    title: Option<String>,
}

/// Every detection of one canonical game this tick.
struct Canon {
    key: String,
    raw_name: String,
    title: Option<String>,
    kind: Kind,
    launcher: &'static str,
    runner: Option<&'static str>,
    source: &'static str,
    runtime: Option<String>,
    exe_path: String,
    pids: Vec<u32>,
    stems: Vec<String>,
}

struct Experience {
    id: i64,
    game_id: i64,
    place_id: u64,
    universe_id: Option<u64>,
    name: Option<String>,
    url: Option<String>,
    started_at: i64,
    last_seen: i64,
}

type Resolved = (u64, Result<(u64, String, Option<u64>)>);

struct Daemon {
    cfg: Config,
    cfg_mtime: Option<std::time::SystemTime>,
    db: Db,
    scanner: Scanner,
    tail: LogTail,
    active: HashMap<String, Active>,
    exp: Option<Experience>,
    last_flush: i64,
    started_at: i64,
    pending: HashSet<u64>,
    failed: HashMap<u64, i64>,
    resolve_tx: mpsc::UnboundedSender<Resolved>,
    http: Option<reqwest::Client>,
    // suspend detection
    last_wall: i64,
    last_mono: Instant,
    /// Sessions that ended before this instant are never reopened (suspend boundary).
    merge_barrier: i64,
    last_media: i64,
    last_backup_check: i64,
    web_url: Option<String>,
    sampler: Option<Sampler>,
    /// Telemetry per session id ("a<id>" / "r<id>").
    tracks: HashMap<String, Track>,
    /// Latest sample per active game key ("roblox" covers the experience too).
    live_perf: HashMap<String, LivePerf>,
    /// app_merge: detected key → canonical key.
    merges: HashMap<String, String>,
    last_merges: i64,
    /// Raw detection keys already recorded in `games` during this run.
    recorded: HashSet<String>,
    last_ingest: i64,
    last_state: Instant,
    state_dirty: bool,
    /// Env tags written per session id: 1 = system, 2 = with MangoHud's header.
    env_stage: HashMap<String, u8>,
}

fn mtime(p: &std::path::Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

fn log_err<T>(r: Result<T>, what: &str) -> Option<T> {
    match r {
        Ok(v) => Some(v),
        Err(e) => {
            eprintln!("pb-track: {what}: {e:#}");
            None
        }
    }
}

impl Daemon {
    fn reload_config_if_changed(&mut self) -> bool {
        let m = mtime(&config_path());
        if m == self.cfg_mtime {
            return false;
        }
        self.cfg_mtime = m;
        match Config::load_or_create() {
            Ok(c) => {
                eprintln!("pb-track: config reloaded");
                self.cfg = c;
                self.scanner.invalidate();
                self.tail.set_dirs(self.cfg.sober_log_dirs());
                let (gi, dirs) = (self.cfg.telemetry.gpu_index, mango::dirs(&self.cfg.telemetry.mangohud_log_dir));
                let filter = mango::Filter::from(&self.cfg.mangohud);
                if let Some(s) = self.sampler.as_mut() {
                    s.set_config(gi, dirs, filter);
                }
                // Sources may have been switched off: end what no longer qualifies.
                self.recorded.clear();
                self.state_dirty = true;
                true
            }
            Err(e) => {
                eprintln!("pb-track: keeping previous config, new one is invalid: {e:#}");
                false
            }
        }
    }

    /// Detect a suspend/resume and close everything at its pre-suspend heartbeat.
    fn check_suspend(&mut self) {
        let wall = now();
        let mono = Instant::now();
        let wall_d = wall - self.last_wall;
        let mono_d = mono.duration_since(self.last_mono).as_secs() as i64;
        self.last_wall = wall;
        self.last_mono = mono;
        if wall_d - mono_d > SUSPEND_SLACK {
            eprintln!("pb-track: system was suspended for ~{}s; closing sessions at their last heartbeat", wall_d - mono_d);
            let keys: Vec<String> = self.active.keys().cloned().collect();
            for k in keys {
                self.end_game(&k, None);
            }
            self.end_experience(None);
            self.merge_barrier = wall;
        }
    }

    fn grace_polls(&self) -> u32 {
        (GRACE_MS.div_ceil(self.cfg.poll_ms()) as u32).max(2)
    }

    fn refresh_merges(&mut self, now: i64) {
        if now - self.last_merges >= MERGES_EVERY {
            self.last_merges = now;
            if let Some(m) = log_err(self.db.app_merges(), "read merges") {
                self.merges = m.into_iter().collect();
            }
        }
    }

    /// Fold this tick's detections into canonical games.
    fn canonicalize(&mut self, detected: &[Detected], now: i64) -> Vec<Canon> {
        let mut out: Vec<Canon> = Vec::new();
        for d in detected {
            if self.recorded.insert(d.key.clone()) {
                let r = self.db.upsert_game(&d.key, &d.raw_name, d.kind.as_str(), &d.exe_path, d.launcher, d.runner, now);
                log_err(r, "record game");
                log_err(self.db.set_game_meta(&d.key, d.title.as_deref(), Some(d.source)), "record game title");
            }
            let canon = self.merges.get(&d.key).cloned().unwrap_or_else(|| d.key.clone());
            let stem = crate::util::stem(&d.raw_name).to_lowercase();
            if let Some(c) = out.iter_mut().find(|c| c.key == canon) {
                for p in &d.pids {
                    if !c.pids.contains(p) {
                        c.pids.push(*p);
                    }
                }
                if !c.stems.contains(&stem) {
                    c.stems.push(stem);
                }
                if d.key == canon {
                    // The canonical binary itself describes the game best.
                    c.raw_name = d.raw_name.clone();
                    c.title = d.title.clone().or(c.title.take());
                    c.exe_path = d.exe_path.clone();
                }
                c.runtime = c.runtime.take().or(d.runtime.clone());
                continue;
            }
            let (raw_name, title) = if canon == d.key {
                (d.raw_name.clone(), d.title.clone())
            } else {
                match self.db.game_names(&canon) {
                    Ok(Some((r, t))) => (r, t.or(d.title.clone())),
                    _ => (d.raw_name.clone(), d.title.clone()),
                }
            };
            let mut stems = vec![stem];
            if canon != d.key {
                for x in self.db.exe_stems(&canon).unwrap_or_default() {
                    if !stems.contains(&x) {
                        stems.push(x);
                    }
                }
            }
            out.push(Canon {
                key: canon,
                raw_name,
                title,
                kind: d.kind,
                launcher: d.launcher,
                runner: d.runner,
                source: d.source,
                runtime: d.runtime.clone(),
                exe_path: d.exe_path.clone(),
                pids: d.pids.clone(),
                stems,
            });
        }
        out
    }

    fn tick(&mut self) {
        self.check_suspend();
        let now = now();
        if self.reload_config_if_changed() {
            self.last_merges = 0;
        }
        self.refresh_merges(now);
        let detected = self.scanner.scan(&self.cfg);
        let canon = self.canonicalize(&detected, now);
        let mut seen: HashSet<String> = HashSet::new();

        for c in &canon {
            seen.insert(c.key.clone());
            if let Some(a) = self.active.get_mut(&c.key) {
                a.last_seen = now;
                a.missed = 0;
                a.pids = c.pids.clone();
                for st in &c.stems {
                    if !a.stems.contains(st) {
                        a.stems.push(st.clone());
                    }
                }
                if a.runtime.is_none() {
                    a.runtime = c.runtime.clone();
                }
                continue;
            }
            self.start_game(c, now);
        }
        // Detected keys that disappeared may be recorded again next time (title/source refresh).
        let live_raw: HashSet<&String> = detected.iter().map(|d| &d.key).collect();
        self.recorded.retain(|k| live_raw.contains(k));

        let grace = self.grace_polls();
        let mut ended = Vec::new();
        for (key, a) in self.active.iter_mut() {
            if !seen.contains(key) {
                a.missed += 1;
                if a.missed > grace {
                    ended.push(key.clone());
                }
            }
        }
        for key in ended {
            self.end_game(&key, None);
        }

        // The Roblox experience follows the Sober process.
        if self.active.contains_key("roblox") {
            if let Some(e) = self.exp.as_mut() {
                e.last_seen = now;
            }
        } else if self.exp.is_some() {
            self.end_experience(None);
        }

        self.tail.ensure_watches();
        let evs = self.tail.poll();
        self.handle_log_events(evs);

        if now - self.last_flush >= FLUSH_EVERY {
            self.flush(now);
        }
        if now - self.last_ingest >= self.cfg.mangohud.ingest_interval_secs as i64 {
            self.last_ingest = now;
            self.ingest_mangohud();
        }
        if now - self.last_backup_check >= BACKUP_CHECK_EVERY {
            self.last_backup_check = now;
            if let Some(Some(p)) = log_err(crate::backup::maybe_run(&self.db, &self.cfg), "backup") {
                eprintln!("pb-track: backup written to {}", p.display());
            }
        }
        if now - self.last_media >= MEDIA_EVERY {
            self.last_media = now;
            if self.cfg.ui.auto_fetch_art {
                crate::media::spawn_refresh(self.cfg.clone());
            }
        }
        // Fast polling must not mean constant state-file writes.
        if self.state_dirty || self.last_state.elapsed() >= Duration::from_millis(1000) {
            self.write_state(true);
        }
    }

    /// Fold finished MangoHud logs into their sessions, then tidy old ones.
    fn ingest_mangohud(&mut self) {
        if !self.cfg.telemetry.enabled {
            return;
        }
        if let Some(r) = log_err(mango::ingest(&self.db, &self.cfg), "MangoHud ingestion") {
            if r.ingested > 0 {
                eprintln!("pb-track: ingested {} MangoHud log(s)", r.ingested);
            }
        }
        if let Some(n) = log_err(mango::cleanup(&self.db, &self.cfg), "MangoHud cleanup") {
            if n > 0 {
                eprintln!("pb-track: removed {n} MangoHud log(s) already stored in the database");
            }
        }
    }

    fn merge_since(&self, now: i64) -> i64 {
        (now - self.cfg.hop_merge_secs).max(self.merge_barrier)
    }

    fn start_game(&mut self, c: &Canon, now: i64) {
        if self.db.game_names(&c.key).ok().flatten().is_none() {
            let r = self.db.upsert_game(&c.key, &c.raw_name, c.kind.as_str(), &c.exe_path, c.launcher, c.runner, now);
            if log_err(r, "record game").is_none() {
                return;
            }
        }
        self.open_app_session(&c.key, &c.raw_name, c.kind, c.launcher, c.runner, now);
        if let Some(a) = self.active.get_mut(&c.key) {
            a.pids = c.pids.clone();
            a.stems = c.stems.clone();
            a.source = c.source.to_string();
            a.runtime = c.runtime.clone();
            a.title = c.title.clone();
        }
        self.state_dirty = true;
    }

    fn open_app_session(&mut self, key: &str, raw: &str, kind: Kind, launcher: &str, runner: Option<&str>, now: i64) {
        let since = self.merge_since(now);
        let (id, started_at) = match self.db.recent_ended_session(key, since) {
            Ok(Some((id, start))) if self.cfg.hop_merge_secs > 0 => {
                log_err(self.db.reopen_session(id, now), "reopen session");
                eprintln!("pb-track: resumed {} (back within {}s)", self.cfg.display_name(key, raw), self.cfg.hop_merge_secs);
                (id, start)
            }
            _ => match log_err(self.db.start_session(key, now), "start session") {
                Some(id) => {
                    eprintln!("pb-track: started {} ({key}, {launcher})", self.cfg.display_name(key, raw));
                    (id, now)
                }
                None => return,
            },
        };
        self.active.insert(
            key.to_string(),
            Active {
                session_id: id,
                raw_name: raw.to_string(),
                kind,
                launcher: launcher.to_string(),
                runner: runner.map(str::to_string),
                started_at,
                last_seen: now,
                missed: 0,
                pids: Vec::new(),
                stems: vec![crate::util::stem(raw).to_lowercase()],
                source: String::new(),
                runtime: None,
                title: None,
            },
        );
    }

    fn end_game(&mut self, key: &str, at: Option<i64>) {
        if let Some(a) = self.active.remove(key) {
            self.state_dirty = true;
            let end = at.unwrap_or(a.last_seen);
            self.live_perf.remove(key);
            self.finish_track(&format!("a{}", a.session_id));
            log_err(self.db.end_session(a.session_id, end, self.cfg.min_session_secs), "end session");
            self.drop_track_if_gone(&format!("a{}", a.session_id));
            self.env_stage.remove(&format!("a{}", a.session_id));
            log_err(self.db.touch_game(key, end), "touch game");
            eprintln!(
                "pb-track: stopped {} after {}",
                self.cfg.display_name_t(key, &a.raw_name, a.title.as_deref()),
                crate::util::fmt_duration(end - a.started_at)
            );
            if key == "roblox" {
                self.end_experience(Some(end));
            }
        }
    }

    fn end_experience(&mut self, at: Option<i64>) {
        if let Some(e) = self.exp.take() {
            let end = at.unwrap_or(e.last_seen);
            self.state_dirty = true;
            self.finish_track(&format!("r{}", e.id));
            log_err(self.db.end_rsession(e.id, end, self.cfg.min_session_secs), "end roblox session");
            self.drop_track_if_gone(&format!("r{}", e.id));
            eprintln!(
                "pb-track: left Roblox experience {} after {}",
                e.name.as_deref().unwrap_or(&format!("place {}", e.place_id)),
                crate::util::fmt_duration(end - e.started_at)
            );
        }
    }

    fn finish_track(&mut self, sid: &str) {
        if let Some(mut t) = self.tracks.remove(sid) {
            log_err(t.flush(&self.db, true), "telemetry");
        }
    }

    /// A session discarded as too short takes its telemetry with it.
    fn drop_track_if_gone(&self, sid: &str) {
        if matches!(self.db.session_bounds(sid), Ok(None)) {
            log_err(telemetry::delete(&self.db, sid), "telemetry cleanup");
        }
    }

    /// One telemetry sample for everything that is running.
    fn sample(&mut self) {
        if !self.cfg.telemetry.enabled || self.active.is_empty() {
            return;
        }
        let at = now();
        let sample_secs = self.cfg.telemetry.sample_secs as i64;
        let sampler = self.sampler.get_or_insert_with(|| {
            Sampler::new(
                self.cfg.telemetry.gpu_index,
                mango::dirs(&self.cfg.telemetry.mangohud_log_dir),
                mango::Filter::from(&self.cfg.mangohud),
            )
        });
        // One group per canonical game; Roblox's group feeds the app and the experience session.
        let mut keys: Vec<&String> = self.active.keys().collect();
        keys.sort();
        let mut groups = Vec::new();
        let mut sids: Vec<(String, Vec<(String, i64)>, Option<String>)> = Vec::new();
        for k in keys {
            let a = &self.active[k];
            let shown = self.cfg.display_name_t(k, &a.raw_name, a.title.as_deref()).to_lowercase();
            let mut names = vec![shown.replace(' ', ""), shown];
            let mut stems = a.stems.clone();
            let mut ids = vec![(format!("a{}", a.session_id), a.started_at)];
            let roblox = k == "roblox";
            if roblox {
                names = vec!["roblox".into()];
                stems = vec!["sober".into(), "roblox".into()];
                if let Some(e) = &self.exp {
                    ids.push((format!("r{}", e.id), e.started_at));
                }
            }
            groups.push(Group { pids: &a.pids, exclude: &self.scanner.stub_pids, stems, names, roblox, started_at: a.started_at });
            sids.push((k.clone(), ids, a.runtime.clone()));
        }
        let samples = sampler.sample(&groups);
        drop(groups);
        let mango_sys = std::mem::take(&mut sampler.last_sys);
        for (gi, ((key, ids, runtime), s)) in sids.into_iter().zip(samples).enumerate() {
            let mut avg = None;
            let mut p1 = None;
            for (sid, started) in &ids {
                let t = self
                    .tracks
                    .entry(sid.clone())
                    .or_insert_with(|| Track::open(&self.db, sid.clone(), *started, sample_secs));
                t.add(at, &s);
                if sid.starts_with('a') || avg.is_none() {
                    let sum = t.summary();
                    avg = sum.avg_fps;
                    p1 = sum.p1_low_fps;
                }
                // Patch tags: driver, kernel and runtime, once per session (again when
                // MangoHud's log header adds a driver NVML could not give).
                let stage = self.env_stage.get(sid).copied().unwrap_or(0);
                let msys = mango_sys.get(&gi);
                let want = if msys.is_some() { 2 } else { 1 };
                if stage < want {
                    let mut env = self.sampler.as_mut().map(|x| x.env()).unwrap_or_default();
                    env.runtime = runtime.clone();
                    if let Some(m) = msys {
                        env.gpu_driver = env.gpu_driver.or(m.driver.clone());
                        env.gpu_name = env.gpu_name.or(m.gpu.clone());
                        env.kernel = env.kernel.or(m.kernel.clone());
                    }
                    log_err(telemetry::record_env(&self.db, sid, &env), "record session environment");
                    self.env_stage.insert(sid.clone(), want);
                }
            }
            let h = s.hw;
            self.live_perf.insert(
                key,
                LivePerf {
                    at,
                    fps: s.fps.map(|f| (f * 10.0).round() / 10.0),
                    fps_source: s.fps_source.map(str::to_string),
                    cpu_pct: s.cpu_pct,
                    sys_cpu_pct: s.sys_cpu_pct,
                    gpu_pct: s.gpu_pct,
                    ram_mb: s.ram_mb,
                    vram_mb: s.vram_mb,
                    vram_total_mb: s.vram_total_mb,
                    avg_fps: avg,
                    p1_low_fps: p1,
                    frametime_ms: s.frametime_ms,
                    loading: s.loading,
                    hw_source: s.hw_source.map(str::to_string),
                    cpu_mhz: h[0],
                    cpu_temp: h[1],
                    cpu_w: h[2],
                    gpu_mhz: h[3],
                    gpu_mem_mhz: h[4],
                    gpu_temp: h[5],
                    gpu_w: h[6],
                    sys_ram_pct: h[7],
                },
            );
        }
        self.write_state(true);
    }

    fn refresh_exp_meta(&mut self) {
        let Some(e) = self.exp.as_mut() else { return };
        if let Ok(Some(g)) = self.db.roblox_game(e.game_id) {
            e.name = g.name.clone();
            e.url = Some(g.roblox_url.clone());
        }
    }

    fn start_experience(&mut self, place_id: u64, universe_id: Option<u64>, now: i64) {
        if !self.cfg.track_roblox {
            return;
        }
        let Some(gid) = log_err(self.db.ensure_game_for_place(place_id, universe_id, None), "map place") else {
            return;
        };
        if let Some(e) = self.exp.as_mut() {
            if e.game_id == gid {
                // Teleport inside the same game: one continuous session.
                e.last_seen = now;
                if e.universe_id.is_none() {
                    e.universe_id = universe_id;
                }
                return;
            }
        }
        self.end_experience(Some(now));
        // A join implies Sober is running even if the next /proc poll hasn't seen it yet.
        if !self.active.contains_key("roblox") {
            log_err(self.db.upsert_game("roblox", "Roblox (Sober)", "roblox", "sober", "roblox", None, now), "record roblox");
            self.open_app_session("roblox", "Roblox (Sober)", Kind::Roblox, "roblox", None, now);
        }
        let since = self.merge_since(now);
        let (id, started_at, resumed) = match self.db.recent_ended_rsession(gid, since) {
            Ok(Some((id, start))) if self.cfg.hop_merge_secs > 0 => {
                log_err(self.db.reopen_rsession(id, now), "reopen roblox session");
                (id, start, true)
            }
            _ => match log_err(self.db.start_rsession(place_id, universe_id, now), "start roblox session") {
                Some(id) => (id, now, false),
                None => return,
            },
        };
        self.exp = Some(Experience {
            id,
            game_id: gid,
            place_id,
            universe_id,
            name: None,
            url: None,
            started_at,
            last_seen: now,
        });
        self.refresh_exp_meta();
        let e = self.exp.as_ref().unwrap();
        eprintln!(
            "pb-track: {} Roblox experience {}",
            if resumed { "server hop, continuing" } else { "joined" },
            e.name.as_deref().unwrap_or(&format!("place {place_id}"))
        );
        let need = self.db.roblox_game(gid).ok().flatten().is_none_or(|g| g.name.is_none() || g.universe_id.is_none());
        if need {
            self.request_resolve(place_id, universe_id);
        }
    }

    fn handle_log_events(&mut self, evs: Vec<LogEvent>) {
        if evs.is_empty() {
            return;
        }
        self.check_suspend();
        let now = now();
        let mut changed = false;
        for ev in evs {
            match ev {
                LogEvent::Join { place_id, universe_id } => {
                    if self.exp.as_ref().is_some_and(|e| e.place_id == place_id) {
                        continue; // duplicate join line for the same server
                    }
                    self.start_experience(place_id, universe_id, now);
                }
                LogEvent::Universe { place_id, universe_id } => {
                    let Some(e) = self.exp.as_mut() else { continue };
                    let matches = match place_id {
                        Some(p) => p == e.place_id,
                        None => e.universe_id.is_none(),
                    };
                    if matches && e.universe_id != Some(universe_id) {
                        e.universe_id = Some(universe_id);
                        let p = e.place_id;
                        log_err(self.db.set_rsession_universe(p, universe_id), "set universe");
                        if let Some(g) = log_err(self.db.ensure_game_for_place(p, Some(universe_id), None), "map universe") {
                            if let Some(e) = self.exp.as_mut() {
                                e.game_id = g;
                            }
                        }
                    }
                }
                LogEvent::Leave => self.end_experience(Some(now)),
                LogEvent::Fps(f) => {
                    if let Some(s) = self.sampler.as_mut() {
                        s.note_sober_fps(f);
                    }
                    continue;
                }
            }
            changed = true;
        }
        if changed {
            self.write_state(true);
        }
    }

    fn request_resolve(&mut self, place_id: u64, universe_id: Option<u64>) {
        if !self.cfg.resolve_roblox_names || self.pending.contains(&place_id) {
            return;
        }
        if self.failed.get(&place_id).is_some_and(|t| now() - t < RESOLVE_RETRY) {
            return;
        }
        let Some(client) = self.http.clone() else { return };
        self.pending.insert(place_id);
        let tx = self.resolve_tx.clone();
        tokio::spawn(async move {
            let r = roblox_api::resolve(&client, place_id, universe_id).await;
            let _ = tx.send((place_id, r));
        });
    }

    fn on_resolved(&mut self, place_id: u64, r: Result<(u64, String, Option<u64>)>) {
        self.pending.remove(&place_id);
        match r {
            Ok((universe, name, root)) => {
                if let Some(gid) = log_err(self.db.apply_resolution(place_id, universe, &name, root), "store resolution") {
                    if let Some(e) = self.exp.as_mut().filter(|e| e.place_id == place_id) {
                        e.universe_id = Some(universe);
                        e.game_id = gid;
                    }
                    self.refresh_exp_meta();
                    eprintln!("pb-track: place {place_id} is \"{name}\"");
                    // New game: fetch its artwork soon.
                    if self.cfg.ui.auto_fetch_art {
                        crate::media::spawn_refresh(self.cfg.clone());
                    }
                }
                self.write_state(true);
            }
            Err(e) => {
                eprintln!("pb-track: could not resolve Roblox place {place_id}: {e:#}");
                self.failed.insert(place_id, now());
            }
        }
    }

    fn flush(&mut self, now: i64) {
        self.last_flush = now;
        for (key, a) in &self.active {
            log_err(self.db.heartbeat(a.session_id, a.last_seen), "heartbeat");
            log_err(self.db.touch_game(key, a.last_seen), "touch game");
        }
        if let Some(e) = &self.exp {
            log_err(self.db.heartbeat_rsession(e.id, e.last_seen), "heartbeat roblox");
        }
        for t in self.tracks.values_mut() {
            log_err(t.flush(&self.db, false), "telemetry");
        }
    }

    fn write_state(&mut self, running: bool) {
        self.state_dirty = false;
        self.last_state = Instant::now();
        let mut games: Vec<LiveGame> = self
            .active
            .iter()
            .map(|(k, a)| LiveGame {
                key: k.clone(),
                name: self.cfg.display_name_t(k, &a.raw_name, a.title.as_deref()),
                kind: a.kind.as_str().to_string(),
                launcher: a.launcher.clone(),
                runner: a.runner.clone(),
                started_at: a.started_at,
                perf: self.live_perf.get(k).cloned(),
                source: (!a.source.is_empty()).then(|| a.source.clone()),
                runtime: a.runtime.clone(),
                pids: a.pids.clone(),
            })
            .collect();
        games.sort_by_key(|g| g.started_at);
        let st = LiveState {
            pid: std::process::id(),
            started_at: self.started_at,
            updated_at: now(),
            poll_interval_secs: self.cfg.poll_ms().div_ceil(1000).max(1),
            poll_interval_ms: self.cfg.poll_ms(),
            config_mtime: self
                .cfg_mtime
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64),
            running,
            games,
            roblox: self.exp.as_ref().map(|e| LiveExperience {
                game_id: e.game_id,
                roblox_url: e.url.clone(),
                place_id: e.place_id,
                universe_id: e.universe_id,
                name: e.name.clone(),
                started_at: e.started_at,
                perf: self.live_perf.get("roblox").map(|p| LivePerf {
                    avg_fps: self.tracks.get(&format!("r{}", e.id)).and_then(|t| t.summary().avg_fps),
                    ..p.clone()
                }),
            }),
            sober_log: self.tail.current().map(|p| p.display().to_string()),
            web_url: self.web_url.clone(),
            gpu_name: self.sampler.as_ref().and_then(|s| s.gpu_name()),
        };
        if let Err(e) = st.write() {
            eprintln!("pb-track: cannot write state file: {e}");
        }
    }

    fn shutdown(&mut self) {
        let now = now();
        self.flush(now);
        let keys: Vec<String> = self.active.keys().cloned().collect();
        self.end_experience(Some(now));
        for k in keys {
            self.end_game(&k, Some(now));
        }
        self.write_state(false);
    }
}

pub async fn run() -> Result<()> {
    let cfg = Config::load_or_create()?;
    let db = Db::open()?;
    db.close_orphans()?;
    log_err(telemetry::prune_orphans(&db), "telemetry cleanup");
    carry_stub_aliases(&db, &cfg);
    if let Some((n, secs)) = log_err(crate::stores::import_playtime(&db, &cfg), "store playtime import") {
        if n > 0 {
            eprintln!("pb-track: {n} Heroic/Lutris game(s) with {} of earlier playtime", crate::util::fmt_duration(secs));
        }
    }
    let cfg = Config::load_or_create().unwrap_or(cfg);

    let web_url = if cfg.web.enabled {
        match crate::web::spawn(&cfg).await {
            Ok(url) => {
                eprintln!("pb-track: dashboard at {url}");
                Some(url)
            }
            Err(e) => {
                eprintln!("pb-track: dashboard disabled: {e:#}");
                None
            }
        }
    } else {
        None
    };

    let (ntx, mut nrx) = mpsc::unbounded_channel();
    let (rtx, mut rrx) = mpsc::unbounded_channel::<Resolved>();
    let tail = LogTail::new(cfg.sober_log_dirs(), ntx);
    let http = match roblox_api::client() {
        Ok(c) => Some(c),
        Err(e) => {
            eprintln!("pb-track: HTTP client unavailable, Roblox names won't resolve: {e:#}");
            None
        }
    };

    let start = now();
    let mut d = Daemon {
        cfg_mtime: mtime(&config_path()),
        cfg,
        db,
        scanner: Scanner::new(),
        tail,
        active: HashMap::new(),
        exp: None,
        last_flush: start,
        started_at: start,
        pending: HashSet::new(),
        failed: HashMap::new(),
        resolve_tx: rtx,
        http,
        last_wall: start,
        last_mono: Instant::now(),
        merge_barrier: 0,
        // First media pass ~1 minute after start, first backup check right away.
        last_media: start - MEDIA_EVERY + 60,
        last_backup_check: 0,
        web_url,
        sampler: None,
        tracks: HashMap::new(),
        live_perf: HashMap::new(),
        merges: HashMap::new(),
        last_merges: 0,
        recorded: HashSet::new(),
        // First ingestion pass shortly after start.
        last_ingest: start - 3600 + 15,
        last_state: Instant::now(),
        state_dirty: true,
        env_stage: HashMap::new(),
    };
    eprintln!(
        "pb-track {} daemon started (poll {} ms, steam {}, hop merge {}s, tz {})",
        env!("CARGO_PKG_VERSION"),
        d.cfg.poll_ms(),
        if d.cfg.steam_enabled() { "on" } else { "off" },
        d.cfg.hop_merge_secs,
        d.cfg.timezone
    );

    // Recover the in-game state from the current Sober log (so a restart
    // mid-game keeps tracking the experience), then do the first scan.
    let replayed = d.tail.init_replay();
    d.tick();
    if let Some((place, universe)) = replayed {
        if d.active.contains_key("roblox") && d.exp.is_none() {
            d.start_experience(place, universe, now());
        }
    }
    // Backfill names for anything played while offline.
    if let Ok(list) = d.db.unresolved_places() {
        for (p, u) in list.into_iter().take(50) {
            d.request_resolve(p, u);
        }
    }
    d.write_state(true);

    let mut period = d.cfg.poll_ms();
    let mut interval = tokio::time::interval(Duration::from_millis(period));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    interval.tick().await; // first tick fires immediately; we already ticked
    let mut sample_period = d.cfg.telemetry.sample_secs;
    let mut sampling = tokio::time::interval(Duration::from_secs(sample_period));
    sampling.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut sigterm = signal(SignalKind::terminate())?;
    let mut sigint = signal(SignalKind::interrupt())?;
    let mut sighup = signal(SignalKind::hangup())?;

    loop {
        tokio::select! {
            _ = interval.tick() => {
                d.tick();
                if d.cfg.poll_ms() != period {
                    period = d.cfg.poll_ms();
                    eprintln!("pb-track: polling every {period} ms");
                    interval = tokio::time::interval_at(
                        tokio::time::Instant::now() + Duration::from_millis(period),
                        Duration::from_millis(period),
                    );
                    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                }
            }
            Some(ev) = nrx.recv() => {
                match ev {
                    Ok(ev) => {
                        let evs = d.tail.handle_event(ev);
                        d.handle_log_events(evs);
                    }
                    Err(e) => eprintln!("pb-track: watch error: {e}"),
                }
            }
            _ = sampling.tick() => {
                d.sample();
                if d.cfg.telemetry.sample_secs != sample_period {
                    sample_period = d.cfg.telemetry.sample_secs;
                    sampling = tokio::time::interval(Duration::from_secs(sample_period));
                    sampling.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                }
            }
            Some((place, r)) = rrx.recv() => d.on_resolved(place, r),
            _ = sighup.recv() => { d.cfg_mtime = None; d.tick(); }
            _ = sigterm.recv() => break,
            _ = sigint.recv() => break,
        }
    }
    eprintln!("pb-track: shutting down, closing open sessions");
    d.shutdown();
    Ok(())
}

/// An alias set for a stub (e.g. "FortniteLauncher.exe" = "Fortnite") now also
/// names the real binary its history moved to.
fn carry_stub_aliases(db: &Db, cfg: &Config) {
    let Ok(merges) = db.app_merges() else { return };
    for (from, to) in merges {
        let (Ok(Some((fr, _))), Ok(Some((tr, _)))) = (db.game_names(&from), db.game_names(&to)) else { continue };
        if !crate::config::is_stub(&fr) || crate::config::is_stub(&tr) {
            continue;
        }
        if let (Some(a), None) = (cfg.alias(&from, &fr), cfg.alias(&to, &tr)) {
            if log_err(crate::config::set_alias(&tr, a), "copy alias").is_some() {
                eprintln!("pb-track: {tr} is now also called \"{a}\"");
            }
        }
    }
}
