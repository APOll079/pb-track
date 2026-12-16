//! Low-overhead performance telemetry for active sessions.
//!
//! Every `sample_secs` (default 2) while something is being played:
//! - the game's process-tree CPU% from `/proc/<pid>/stat` and its RSS from
//!   `/proc/<pid>/status`, never counting anti-cheat / bootstrap stubs;
//! - FPS, frame time and hardware (CPU %/MHz/°C/W, GPU %/MHz/°C/W, VRAM, RAM)
//!   from the game's MangoHud CSV log when one is being written, with loading
//!   stalls and the first seconds of the log filtered out;
//! - without a MangoHud log: FPS from `/api/live/fps` / the runtime fps file or
//!   Sober's log, and hardware from light system polling (`hw.rs`, NVML).
//!   No source → the value is NULL, never guessed.
//!
//! Samples are averaged into 5-second buckets (30-second buckets once a
//! session is older than two hours). Buckets are buffered and written with
//! the 30-second heartbeat, together with a running per-session summary.
//! After the session, `mango::ingest` replaces the FPS statistics with exact
//! values computed from the whole log.

use anyhow::Result;
use rusqlite::{params, OptionalExtension};
use serde::ser::{Serialize, SerializeMap, Serializer};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::db::{Db, HW_METRICS};
use crate::mango::{self, Filter, Hist, MangoTail, SysInfo};

pub const BUCKET_SHORT: i64 = 5;
pub const BUCKET_LONG: i64 = 30;
pub const LONG_AFTER: i64 = 2 * 3600;
/// An FPS source counts as live only if it was updated this recently.
const FPS_FRESH: Duration = Duration::from_secs(5);
/// FPS values outside this range are discarded as garbage.
const FPS_MAX: f64 = 2000.0;
const NHW: usize = 8;

pub fn fps_file() -> PathBuf {
    crate::util::runtime_dir().join("fps")
}

/// Write an externally measured FPS value for the daemon to pick up.
pub fn write_external_fps(fps: f64, game: Option<&str>) -> Result<()> {
    anyhow::ensure!(fps.is_finite() && fps > 0.0 && fps < FPS_MAX, "fps must be between 0 and {FPS_MAX}");
    let p = fps_file();
    std::fs::create_dir_all(p.parent().unwrap())?;
    let tmp = p.with_extension("tmp");
    let line = match game {
        Some(g) if !g.trim().is_empty() => format!("{fps:.2} {}\n", g.trim().replace(['\n', '\r'], " ")),
        _ => format!("{fps:.2}\n"),
    };
    std::fs::write(&tmp, line)?;
    std::fs::rename(tmp, p)?;
    Ok(())
}

fn r1(v: Option<f64>) -> Option<f64> {
    v.map(|x| (x * 10.0).round() / 10.0)
}

// ---------------------------------------------------------------- storage

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PerfSummary {
    pub avg_fps: Option<f64>,
    pub min_fps: Option<f64>,
    pub max_fps: Option<f64>,
    pub p1_low_fps: Option<f64>,
    pub p01_low_fps: Option<f64>,
    pub median_fps: Option<f64>,
    pub high_fps: Option<f64>,
    pub frametime_avg_ms: Option<f64>,
    pub frametime_p99_ms: Option<f64>,
    pub fps_sample_count: i64,
    pub avg_cpu_pct: Option<f64>,
    pub peak_cpu_pct: Option<f64>,
    pub avg_gpu_pct: Option<f64>,
    pub peak_gpu_pct: Option<f64>,
    pub avg_ram_mb: Option<f64>,
    pub peak_ram_mb: Option<f64>,
    pub avg_vram_mb: Option<f64>,
    pub peak_vram_mb: Option<f64>,
    pub vram_total_mb: Option<f64>,
    /// avg / peak of each `HW_METRICS` entry.
    pub hw_avg: [Option<f64>; NHW],
    pub hw_peak: [Option<f64>; NHW],
    pub sample_count: i64,
    pub fps_source: Option<String>,
    pub mango_ingested: bool,
}

impl Serialize for PerfSummary {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        let mut m = s.serialize_map(None)?;
        m.serialize_entry("avg_fps", &self.avg_fps)?;
        m.serialize_entry("min_fps", &self.min_fps)?;
        m.serialize_entry("max_fps", &self.max_fps)?;
        m.serialize_entry("p1_low_fps", &self.p1_low_fps)?;
        m.serialize_entry("p01_low_fps", &self.p01_low_fps)?;
        m.serialize_entry("median_fps", &self.median_fps)?;
        m.serialize_entry("high_fps", &self.high_fps)?;
        m.serialize_entry("frametime_avg_ms", &self.frametime_avg_ms)?;
        m.serialize_entry("frametime_p99_ms", &self.frametime_p99_ms)?;
        m.serialize_entry("fps_sample_count", &self.fps_sample_count)?;
        m.serialize_entry("avg_cpu_pct", &self.avg_cpu_pct)?;
        m.serialize_entry("peak_cpu_pct", &self.peak_cpu_pct)?;
        m.serialize_entry("avg_gpu_pct", &self.avg_gpu_pct)?;
        m.serialize_entry("peak_gpu_pct", &self.peak_gpu_pct)?;
        m.serialize_entry("avg_ram_mb", &self.avg_ram_mb)?;
        m.serialize_entry("peak_ram_mb", &self.peak_ram_mb)?;
        m.serialize_entry("avg_vram_mb", &self.avg_vram_mb)?;
        m.serialize_entry("peak_vram_mb", &self.peak_vram_mb)?;
        m.serialize_entry("vram_total_mb", &self.vram_total_mb)?;
        for (i, name) in HW_METRICS.iter().enumerate() {
            m.serialize_entry(&format!("avg_{name}"), &self.hw_avg[i])?;
            m.serialize_entry(&format!("peak_{name}"), &self.hw_peak[i])?;
        }
        m.serialize_entry("sample_count", &self.sample_count)?;
        m.serialize_entry("fps_source", &self.fps_source)?;
        m.serialize_entry("mango_ingested", &self.mango_ingested)?;
        m.end()
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Bucket {
    pub offset_sec: i64,
    pub bucket_secs: i64,
    pub fps: Option<f64>,
    pub frametime_ms: Option<f64>,
    pub cpu_pct: Option<f64>,
    pub gpu_pct: Option<f64>,
    pub ram_mb: Option<f64>,
    pub vram_mb: Option<f64>,
    pub hw: [Option<f64>; NHW],
}

impl Serialize for Bucket {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        let mut m = s.serialize_map(None)?;
        m.serialize_entry("offset_sec", &self.offset_sec)?;
        m.serialize_entry("bucket_secs", &self.bucket_secs)?;
        m.serialize_entry("fps", &self.fps)?;
        m.serialize_entry("frametime_ms", &self.frametime_ms)?;
        m.serialize_entry("cpu_pct", &self.cpu_pct)?;
        m.serialize_entry("gpu_pct", &self.gpu_pct)?;
        m.serialize_entry("ram_mb", &self.ram_mb)?;
        m.serialize_entry("vram_mb", &self.vram_mb)?;
        for (i, name) in HW_METRICS.iter().enumerate() {
            m.serialize_entry(*name, &self.hw[i])?;
        }
        m.end()
    }
}

fn summary_cols() -> String {
    let mut c = String::from(
        "avg_fps, min_fps, max_fps, p1_low_fps, p01_low_fps, median_fps, high_fps, frametime_avg_ms, frametime_p99_ms,
         fps_sample_count, avg_cpu_pct, peak_cpu_pct, avg_gpu_pct, peak_gpu_pct, avg_ram_mb, peak_ram_mb, avg_vram_mb,
         peak_vram_mb, vram_total_mb, sample_count, fps_source, mango_ingested",
    );
    for m in HW_METRICS {
        c += &format!(", avg_{m}, peak_{m}");
    }
    c
}

fn summary_row(r: &rusqlite::Row, o: usize) -> rusqlite::Result<PerfSummary> {
    let mut s = PerfSummary {
        avg_fps: r.get(o)?,
        min_fps: r.get(o + 1)?,
        max_fps: r.get(o + 2)?,
        p1_low_fps: r.get(o + 3)?,
        p01_low_fps: r.get(o + 4)?,
        median_fps: r.get(o + 5)?,
        high_fps: r.get(o + 6)?,
        frametime_avg_ms: r.get(o + 7)?,
        frametime_p99_ms: r.get(o + 8)?,
        fps_sample_count: r.get(o + 9)?,
        avg_cpu_pct: r.get(o + 10)?,
        peak_cpu_pct: r.get(o + 11)?,
        avg_gpu_pct: r.get(o + 12)?,
        peak_gpu_pct: r.get(o + 13)?,
        avg_ram_mb: r.get(o + 14)?,
        peak_ram_mb: r.get(o + 15)?,
        avg_vram_mb: r.get(o + 16)?,
        peak_vram_mb: r.get(o + 17)?,
        vram_total_mb: r.get(o + 18)?,
        sample_count: r.get(o + 19)?,
        fps_source: r.get(o + 20)?,
        mango_ingested: r.get::<_, i64>(o + 21)? != 0,
        ..Default::default()
    };
    for i in 0..NHW {
        s.hw_avg[i] = r.get(o + 22 + 2 * i)?;
        s.hw_peak[i] = r.get(o + 23 + 2 * i)?;
    }
    Ok(s)
}

pub fn load_summary(db: &Db, sid: &str) -> Result<Option<PerfSummary>> {
    Ok(db
        .conn
        .query_row(&format!("SELECT {} FROM session_perf WHERE session_id = ?1", summary_cols()), [sid], |r| summary_row(r, 0))
        .optional()?)
}

/// Every summary at once, for reports.
pub fn all_summaries(db: &Db) -> Result<HashMap<String, PerfSummary>> {
    let mut st = db.conn.prepare(&format!("SELECT session_id, {} FROM session_perf", summary_cols()))?;
    let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, summary_row(r, 1)?)))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Write the live summary. Columns owned by MangoHud ingestion (exact lows,
/// median, high, frame-time percentiles) are left alone once a log is ingested.
pub fn store_summary(db: &Db, sid: &str, s: &PerfSummary) -> Result<()> {
    let tx = &db.conn;
    tx.execute(
        "INSERT INTO session_perf(session_id, updated_at, sample_count) VALUES (?1, ?2, 0) ON CONFLICT(session_id) DO NOTHING",
        params![sid, crate::util::now()],
    )?;
    tx.execute(
        "UPDATE session_perf SET avg_fps = ?2, min_fps = ?3, max_fps = ?4, fps_sample_count = ?5,
             avg_cpu_pct = ?6, peak_cpu_pct = ?7, avg_gpu_pct = ?8, peak_gpu_pct = ?9, avg_ram_mb = ?10, peak_ram_mb = ?11,
             avg_vram_mb = ?12, peak_vram_mb = ?13, vram_total_mb = ?14, sample_count = ?15, fps_source = ?16, updated_at = ?17
         WHERE session_id = ?1",
        params![
            sid,
            s.avg_fps,
            s.min_fps,
            s.max_fps,
            s.fps_sample_count,
            s.avg_cpu_pct,
            s.peak_cpu_pct,
            s.avg_gpu_pct,
            s.peak_gpu_pct,
            s.avg_ram_mb,
            s.peak_ram_mb,
            s.avg_vram_mb,
            s.peak_vram_mb,
            s.vram_total_mb,
            s.sample_count,
            s.fps_source,
            crate::util::now()
        ],
    )?;
    tx.execute(
        "UPDATE session_perf SET p1_low_fps = ?2, p01_low_fps = ?3, median_fps = ?4, high_fps = ?5,
             frametime_avg_ms = ?6, frametime_p99_ms = ?7 WHERE session_id = ?1 AND mango_ingested = 0",
        params![sid, s.p1_low_fps, s.p01_low_fps, s.median_fps, s.high_fps, s.frametime_avg_ms, s.frametime_p99_ms],
    )?;
    let mut sets = Vec::new();
    for m in HW_METRICS {
        sets.push(format!("avg_{m} = ?, peak_{m} = ?"));
    }
    let sql = format!("UPDATE session_perf SET {} WHERE session_id = ?", sets.join(", "));
    let mut vals: Vec<Option<f64>> = Vec::new();
    for i in 0..NHW {
        vals.push(s.hw_avg[i]);
        vals.push(s.hw_peak[i]);
    }
    let mut p: Vec<&dyn rusqlite::ToSql> = vals.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
    p.push(&sid);
    tx.execute(&sql, p.as_slice())?;
    Ok(())
}

fn bucket_cols() -> String {
    let mut c = String::from("offset_sec, bucket_secs, fps, frametime_ms, cpu_pct, gpu_pct, ram_mb, vram_mb");
    for m in HW_METRICS {
        c += &format!(", {m}");
    }
    c
}

pub fn store_buckets(db: &Db, sid: &str, rows: &[Bucket]) -> Result<()> {
    let ph: Vec<String> = (0..(9 + NHW)).map(|i| format!("?{}", i + 1)).collect();
    let mut st = db.conn.prepare_cached(&format!(
        "INSERT OR REPLACE INTO telemetry(session_id, {}) VALUES ({})",
        bucket_cols(),
        ph.join(", ")
    ))?;
    for b in rows {
        let mut v: Vec<Box<dyn rusqlite::ToSql>> = vec![
            Box::new(sid.to_string()),
            Box::new(b.offset_sec),
            Box::new(b.bucket_secs),
            Box::new(b.fps),
            Box::new(b.frametime_ms),
            Box::new(b.cpu_pct),
            Box::new(b.gpu_pct),
            Box::new(b.ram_mb),
            Box::new(b.vram_mb),
        ];
        for h in b.hw {
            v.push(Box::new(h));
        }
        st.execute(rusqlite::params_from_iter(v.iter().map(|b| b.as_ref())))?;
    }
    Ok(())
}

pub fn timeline(db: &Db, sid: &str) -> Result<Vec<Bucket>> {
    let mut st = db.conn.prepare(&format!("SELECT {} FROM telemetry WHERE session_id = ?1 ORDER BY offset_sec", bucket_cols()))?;
    let rows = st.query_map([sid], |r| {
        let mut b = Bucket {
            offset_sec: r.get(0)?,
            bucket_secs: r.get(1)?,
            fps: r.get(2)?,
            frametime_ms: r.get(3)?,
            cpu_pct: r.get(4)?,
            gpu_pct: r.get(5)?,
            ram_mb: r.get(6)?,
            vram_mb: r.get(7)?,
            hw: [None; NHW],
        };
        for i in 0..NHW {
            b.hw[i] = r.get(8 + i)?;
        }
        Ok(b)
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

pub fn delete(db: &Db, sid: &str) -> Result<()> {
    db.conn.execute("DELETE FROM telemetry WHERE session_id = ?1", [sid])?;
    db.conn.execute("DELETE FROM session_perf WHERE session_id = ?1", [sid])?;
    db.conn.execute("DELETE FROM session_env WHERE session_id = ?1", [sid])?;
    db.conn.execute("DELETE FROM mango_slices WHERE session_id = ?1", [sid])?;
    db.conn.execute("DELETE FROM session_meta WHERE session_id = ?1", [sid])?;
    db.conn.execute("DELETE FROM mc_content WHERE session_id = ?1", [sid])?;
    Ok(())
}

/// Drop telemetry whose session no longer exists (deleted, too short, purged).
pub fn prune_orphans(db: &Db) -> Result<usize> {
    let mut n = 0;
    for t in ["telemetry", "session_perf", "session_env", "session_meta", "mc_content"] {
        n += db.conn.execute(
            &format!(
                "DELETE FROM {t} WHERE
                   (substr(session_id, 1, 1) = 'a' AND CAST(substr(session_id, 2) AS INTEGER) NOT IN (SELECT id FROM sessions))
                OR (substr(session_id, 1, 1) = 'r' AND CAST(substr(session_id, 2) AS INTEGER) NOT IN (SELECT id FROM roblox_sessions))
                OR (substr(session_id, 1, 1) = 's' AND CAST(substr(session_id, 2) AS INTEGER) NOT IN (SELECT id FROM server_sessions))"
            ),
            [],
        )?;
    }
    Ok(n)
}

/// Environment tags of a session (driver, kernel, Proton/runtime).
#[derive(Debug, Clone, Default, serde::Serialize, PartialEq)]
pub struct Env {
    pub gpu_name: Option<String>,
    pub gpu_driver: Option<String>,
    pub kernel: Option<String>,
    pub runtime: Option<String>,
}

pub fn record_env(db: &Db, sid: &str, e: &Env) -> Result<()> {
    db.conn.execute(
        "INSERT INTO session_env(session_id, gpu_name, gpu_driver, kernel, runtime, recorded_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(session_id) DO UPDATE SET gpu_name = COALESCE(?2, gpu_name), gpu_driver = COALESCE(?3, gpu_driver),
             kernel = COALESCE(?4, kernel), runtime = COALESCE(?5, runtime)",
        params![sid, e.gpu_name, e.gpu_driver, e.kernel, e.runtime, crate::util::now()],
    )?;
    Ok(())
}

pub fn load_env(db: &Db, sid: &str) -> Result<Option<Env>> {
    use rusqlite::OptionalExtension;
    Ok(db
        .conn
        .query_row("SELECT gpu_name, gpu_driver, kernel, runtime FROM session_env WHERE session_id = ?1", [sid], |r| {
            Ok(Env { gpu_name: r.get(0)?, gpu_driver: r.get(1)?, kernel: r.get(2)?, runtime: r.get(3)? })
        })
        .optional()?)
}

pub fn all_envs(db: &Db) -> Result<HashMap<String, Env>> {
    let mut st = db.conn.prepare("SELECT session_id, gpu_name, gpu_driver, kernel, runtime FROM session_env")?;
    let rows = st.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, Env { gpu_name: r.get(1)?, gpu_driver: r.get(2)?, kernel: r.get(3)?, runtime: r.get(4)? }))
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Summary rebuilt from stored buckets (used after a split). Bucket averages
/// stand in for raw samples, so peaks and percentiles are approximations.
pub fn summary_from_buckets(rows: &[Bucket], sample_secs: i64) -> PerfSummary {
    let mut a = Accum::new(true);
    let per = sample_secs.max(1) as f64;
    for b in rows {
        let w = (b.bucket_secs as f64 / per).max(1.0);
        a.add_bucket(b, w);
    }
    let mut s = a.summary();
    s.vram_total_mb = None;
    s
}

/// Move the timeline at/after `cut` seconds into the session `to`, rebasing
/// offsets, and rebuild both summaries.
pub fn split(db: &Db, from: &str, to: &str, cut: i64, sample_secs: i64) -> Result<()> {
    let vram_total = load_summary(db, from)?.and_then(|s| s.vram_total_mb);
    if let Some(env) = all_envs(db)?.remove(from) {
        record_env(db, to, &env)?;
    }
    let rows = timeline(db, from)?;
    if rows.is_empty() {
        return Ok(());
    }
    let (before, after): (Vec<Bucket>, Vec<Bucket>) = rows.into_iter().partition(|b| b.offset_sec < cut);
    let after: Vec<Bucket> = after.into_iter().map(|b| Bucket { offset_sec: b.offset_sec - cut, ..b }).collect();
    db.conn.execute("DELETE FROM telemetry WHERE session_id = ?1 AND offset_sec >= ?2", params![from, cut])?;
    store_buckets(db, to, &after)?;
    for (sid, part) in [(from, &before), (to, &after)] {
        if part.is_empty() {
            db.conn.execute("DELETE FROM session_perf WHERE session_id = ?1", [sid])?;
        } else {
            let mut s = summary_from_buckets(part, sample_secs);
            s.vram_total_mb = vram_total;
            // The exact (ingested) statistics described the whole session.
            db.conn.execute("UPDATE session_perf SET mango_ingested = 0 WHERE session_id = ?1", [sid])?;
            store_summary(db, sid, &s)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- accumulation

#[derive(Default, Clone, Copy)]
struct Stat {
    sum: f64,
    w: f64,
    min: Option<f64>,
    max: Option<f64>,
}

impl Stat {
    fn add(&mut self, v: f64, w: f64) {
        self.sum += v * w;
        self.w += w;
        self.min = Some(self.min.map_or(v, |m| m.min(v)));
        self.max = Some(self.max.map_or(v, |m| m.max(v)));
    }
    fn opt(&mut self, v: Option<f64>, w: f64) {
        if let Some(v) = v {
            self.add(v, w);
        }
    }
    fn avg(&self) -> Option<f64> {
        (self.w > 0.0).then(|| self.sum / self.w)
    }
    fn seed(avg: Option<f64>, min: Option<f64>, max: Option<f64>, w: f64) -> Stat {
        match avg {
            Some(a) if w > 0.0 => Stat { sum: a * w, w, min: min.or(Some(a)), max: max.or(Some(a)) },
            _ => Stat::default(),
        }
    }
}

#[derive(Clone)]
struct Accum {
    fps: Stat,
    fps_n: i64,
    /// Percentile histograms (only for whole-session totals).
    hists: Option<(Hist, Hist)>,
    ft: Stat,
    cpu: Stat,
    gpu: Stat,
    ram: Stat,
    vram: Stat,
    hw: [Stat; NHW],
    vram_total: Option<f64>,
    source: Option<&'static str>,
    n: i64,
    /// Frame-cap / burst clamping of FPS statistics (Roblox, see `Hist::robust_fps`).
    clamp: bool,
}

impl Accum {
    fn new(with_hist: bool) -> Accum {
        Accum {
            fps: Stat::default(),
            fps_n: 0,
            hists: with_hist.then(|| (Hist::new(FPS_MAX, 0.1), Hist::new(1000.0, 0.05))),
            ft: Stat::default(),
            cpu: Stat::default(),
            gpu: Stat::default(),
            ram: Stat::default(),
            vram: Stat::default(),
            hw: [Stat::default(); NHW],
            vram_total: None,
            source: None,
            n: 0,
            clamp: false,
        }
    }

    fn add(&mut self, s: &Sample) {
        self.n += 1;
        if let Some(f) = s.fps {
            self.fps.add(f, 1.0);
            self.fps_n += 1;
        }
        if let Some((fh, th)) = self.hists.as_mut() {
            if s.frame_fps.is_empty() {
                if let Some(f) = s.fps {
                    fh.add(f, 1);
                }
            }
            for f in &s.frame_fps {
                fh.add(*f, 1);
            }
            if s.frame_ft.is_empty() {
                if let Some(t) = s.frametime_ms {
                    th.add(t, 1);
                }
            }
            for t in &s.frame_ft {
                th.add(*t, 1);
            }
        }
        self.ft.opt(s.frametime_ms, 1.0);
        self.cpu.opt(s.cpu_pct, 1.0);
        self.gpu.opt(s.gpu_pct, 1.0);
        self.ram.opt(s.ram_mb, 1.0);
        self.vram.opt(s.vram_mb, 1.0);
        for i in 0..NHW {
            self.hw[i].opt(s.hw[i], 1.0);
        }
        if s.vram_total_mb.is_some() {
            self.vram_total = s.vram_total_mb;
        }
        if s.fps_source.is_some() {
            self.source = s.fps_source;
        }
    }

    fn add_bucket(&mut self, b: &Bucket, w: f64) {
        self.n += w.round() as i64;
        if let Some(f) = b.fps {
            self.fps.add(f, w);
            self.fps_n += w.round() as i64;
        }
        if let Some((fh, th)) = self.hists.as_mut() {
            let c = w.round().max(1.0) as u32;
            if let Some(f) = b.fps {
                fh.add(f, c);
            }
            if let Some(t) = b.frametime_ms {
                th.add(t, c);
            }
        }
        self.ft.opt(b.frametime_ms, w);
        self.cpu.opt(b.cpu_pct, w);
        self.gpu.opt(b.gpu_pct, w);
        self.ram.opt(b.ram_mb, w);
        self.vram.opt(b.vram_mb, w);
        for i in 0..NHW {
            self.hw[i].opt(b.hw[i], w);
        }
    }

    fn summary(&self) -> PerfSummary {
        let (fh, th) = match &self.hists {
            Some((f, t)) => (Some(f), Some(t)),
            None => (None, None),
        };
        let mut s = PerfSummary {
            avg_fps: r1(self.fps.avg()),
            min_fps: r1(self.fps.min),
            max_fps: r1(self.fps.max),
            p1_low_fps: r1(fh.and_then(|h| h.q(0.01))),
            p01_low_fps: r1(fh.and_then(|h| h.q(0.001))),
            median_fps: r1(fh.and_then(|h| h.q(0.5))),
            high_fps: r1(fh.and_then(|h| h.q(0.99))),
            frametime_avg_ms: self.ft.avg().map(|v| (v * 100.0).round() / 100.0),
            frametime_p99_ms: th.and_then(|h| h.q(0.99)),
            fps_sample_count: self.fps_n,
            avg_cpu_pct: r1(self.cpu.avg()),
            peak_cpu_pct: r1(self.cpu.max),
            avg_gpu_pct: r1(self.gpu.avg()),
            peak_gpu_pct: r1(self.gpu.max),
            avg_ram_mb: r1(self.ram.avg()),
            peak_ram_mb: r1(self.ram.max),
            avg_vram_mb: r1(self.vram.avg()),
            peak_vram_mb: r1(self.vram.max),
            vram_total_mb: self.vram_total,
            sample_count: self.n,
            fps_source: self.source.map(str::to_string),
            ..Default::default()
        };
        for i in 0..NHW {
            s.hw_avg[i] = r1(self.hw[i].avg());
            s.hw_peak[i] = r1(self.hw[i].max);
        }
        if self.clamp {
            // Too few frames to find a cap yet (a just-joined experience): the
            // median, which one unthrottled burst cannot move, stands in for the mean.
            if let Some(h) = fh.filter(|h| h.count() > 0 && h.count() < 30) {
                s.avg_fps = r1(h.q(0.5));
                s.high_fps = r1(h.q(0.9));
            }
            if let Some((avg, med, high, max)) = fh.and_then(|h| h.robust_fps()) {
                s.avg_fps = Some(avg);
                s.median_fps = Some(med);
                s.high_fps = Some(high);
                s.max_fps = Some(max);
            }
        }
        s
    }

    /// The detected frame cap, when clamping is on.
    fn cap(&self) -> Option<f64> {
        self.clamp.then(|| self.hists.as_ref().and_then(|(f, _)| f.detect_cap())).flatten()
    }

    fn bucket(&self, offset_sec: i64, bucket_secs: i64) -> Bucket {
        let mut b = Bucket {
            offset_sec,
            bucket_secs,
            fps: r1(self.fps.avg()),
            frametime_ms: self.ft.avg().map(|v| (v * 100.0).round() / 100.0),
            cpu_pct: r1(self.cpu.avg()),
            gpu_pct: r1(self.gpu.avg()),
            ram_mb: r1(self.ram.avg()),
            vram_mb: r1(self.vram.max),
            hw: [None; NHW],
        };
        for i in 0..NHW {
            b.hw[i] = r1(self.hw[i].avg());
        }
        b
    }
}

/// One tracked session's telemetry state.
pub struct Track {
    pub sid: String,
    started_at: i64,
    total: Accum,
    cur: Accum,
    cur_offset: Option<i64>,
    pending: Vec<Bucket>,
    dirty: bool,
}

impl Track {
    /// Start (or continue, after a relaunch / server hop) a session's telemetry.
    pub fn open(db: &Db, sid: String, started_at: i64, sample_secs: i64) -> Track {
        let mut total = Accum::new(true);
        if let Ok(Some(s)) = load_summary(db, &sid) {
            let n = s.sample_count as f64;
            total.n = s.sample_count;
            total.fps = Stat::seed(s.avg_fps, s.min_fps, s.max_fps, s.fps_sample_count as f64);
            total.fps_n = s.fps_sample_count;
            total.ft = Stat::seed(s.frametime_avg_ms, None, None, s.fps_sample_count as f64);
            total.cpu = Stat::seed(s.avg_cpu_pct, None, s.peak_cpu_pct, n);
            total.gpu = Stat::seed(s.avg_gpu_pct, None, s.peak_gpu_pct, n);
            total.ram = Stat::seed(s.avg_ram_mb, None, s.peak_ram_mb, n);
            total.vram = Stat::seed(s.avg_vram_mb.or(s.peak_vram_mb), None, s.peak_vram_mb, n);
            for i in 0..NHW {
                total.hw[i] = Stat::seed(s.hw_avg[i], None, s.hw_peak[i], n);
            }
            total.vram_total = s.vram_total_mb;
            // Rebuild the distributions from the stored buckets.
            if let (Ok(rows), Some((fh, th))) = (timeline(db, &sid), total.hists.as_mut()) {
                let per = sample_secs.max(1) as f64;
                for b in rows {
                    let c = (b.bucket_secs as f64 / per).round().max(1.0) as u32;
                    if let Some(f) = b.fps {
                        fh.add(f, c);
                    }
                    if let Some(t) = b.frametime_ms {
                        th.add(t, c);
                    }
                }
            }
            // A reopened session gets new frames: its exact statistics are recomputed
            // when the new log is ingested, and its old logs stay until then.
            if s.mango_ingested {
                let _ = db.conn.execute("UPDATE session_perf SET mango_ingested = 0 WHERE session_id = ?1", [&sid]);
            }
        }
        Track {
            sid,
            started_at,
            total,
            cur: Accum::new(false),
            cur_offset: None,
            pending: Vec::new(),
            dirty: false,
        }
    }

    fn bucket_len(&self, offset: i64) -> i64 {
        if offset >= LONG_AFTER {
            BUCKET_LONG
        } else {
            BUCKET_SHORT
        }
    }

    pub fn add(&mut self, at: i64, s: &Sample) {
        let offset = (at - self.started_at).max(0);
        let len = self.bucket_len(offset);
        let slot = offset - offset % len;
        match self.cur_offset {
            Some(o) if o == slot => {}
            Some(o) => {
                self.close_bucket(o);
                self.cur_offset = Some(slot);
            }
            None => self.cur_offset = Some(slot),
        }
        self.cur.add(s);
        self.total.add(s);
        self.dirty = true;
    }

    /// Clamp FPS statistics to the session's frame cap and drop unthrottled
    /// bursts (Roblox: menus and loading screens render far past the cap).
    pub fn set_clamp(&mut self, on: bool) {
        self.total.clamp = on;
    }

    fn close_bucket(&mut self, offset: i64) {
        if self.cur.n > 0 {
            let len = self.bucket_len(offset);
            let mut b = self.cur.bucket(offset, len);
            // A burst inside one bucket must not draw a spike past the cap.
            if let (Some(cap), Some(f)) = (self.total.cap(), b.fps) {
                if f > cap * 1.02 {
                    b.fps = Some(cap);
                    b.frametime_ms = Some((100_000.0 / cap).round() / 100.0);
                }
            }
            self.pending.push(b);
        }
        self.cur = Accum::new(false);
    }

    /// Write finished buckets and the running summary.
    pub fn flush(&mut self, db: &Db, finishing: bool) -> Result<()> {
        if finishing {
            if let Some(o) = self.cur_offset.take() {
                self.close_bucket(o);
            }
        }
        if !self.dirty && self.pending.is_empty() {
            return Ok(());
        }
        let tx = db.conn.unchecked_transaction()?;
        store_buckets(db, &self.sid, &self.pending)?;
        store_summary(db, &self.sid, &self.total.summary())?;
        tx.commit()?;
        self.pending.clear();
        self.dirty = false;
        Ok(())
    }

    pub fn summary(&self) -> PerfSummary {
        self.total.summary()
    }
}

// ---------------------------------------------------------------- sampling

/// What one sample measured for one session.
#[derive(Debug, Clone, Default)]
pub struct Sample {
    pub fps: Option<f64>,
    /// Individual MangoHud rows' FPS / frame times (for percentiles).
    pub frame_fps: Vec<f64>,
    pub frame_ft: Vec<f64>,
    pub frametime_ms: Option<f64>,
    pub fps_source: Option<&'static str>,
    /// A MangoHud log is being written but every row was a loading stall.
    pub loading: bool,
    pub cpu_pct: Option<f64>,
    pub sys_cpu_pct: Option<f64>,
    pub gpu_pct: Option<f64>,
    pub ram_mb: Option<f64>,
    pub vram_mb: Option<f64>,
    pub vram_total_mb: Option<f64>,
    /// `HW_METRICS`: cpu_mhz, cpu_temp, cpu_w, gpu_mhz, gpu_mem_mhz, gpu_temp, gpu_w, sys_ram_pct.
    pub hw: [Option<f64>; NHW],
    /// Where the hardware values came from: "mangohud" or "system".
    pub hw_source: Option<&'static str>,
}

/// The processes of one game (or of Sober plus the Roblox experience in it).
pub struct Group<'a> {
    pub pids: &'a [u32],
    /// Anti-cheat / bootstrap stubs: never sampled.
    pub exclude: &'a HashSet<u32>,
    /// Lowercased executable stems: MangoHud names its logs `<ExeBaseName>_*.csv`.
    pub stems: Vec<String>,
    /// Lowercased display names (for the external fps file and loose log names).
    pub names: Vec<String>,
    /// Sober frame-time lines apply to this group.
    pub roblox: bool,
    pub started_at: i64,
}

struct Gpu {
    nvml: nvml_wrapper::Nvml,
    index: u32,
}

pub struct Sampler {
    gpu: Option<Gpu>,
    gpu_tried: Option<Instant>,
    gpu_index: u32,
    clk_tck: f64,
    ncpu: f64,
    last_stat: Option<(u64, u64, Instant)>,
    last_proc: HashMap<u32, u64>,
    last_proc_at: Option<Instant>,
    mango: MangoTail,
    sober_fps: Option<(f64, Instant)>,
    hw: crate::hw::Hw,
    filter: Filter,
    mem_total: Option<f64>,
    /// The last MangoHud system line seen per group index (driver / kernel).
    pub last_sys: HashMap<usize, SysInfo>,
}

impl Sampler {
    pub fn new(gpu_index: u32, mango_dirs: Vec<PathBuf>, filter: Filter) -> Sampler {
        let clk = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        let ncpu = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
        Sampler {
            gpu: None,
            gpu_tried: None,
            gpu_index,
            clk_tck: if clk > 0 { clk as f64 } else { 100.0 },
            ncpu: ncpu as f64,
            last_stat: None,
            last_proc: HashMap::new(),
            last_proc_at: None,
            mango: MangoTail::new(mango_dirs),
            sober_fps: None,
            hw: crate::hw::Hw::new(),
            filter,
            mem_total: crate::hw::mem_total_mb(),
            last_sys: HashMap::new(),
        }
    }

    pub fn set_config(&mut self, gpu_index: u32, mango_dirs: Vec<PathBuf>, filter: Filter) {
        if gpu_index != self.gpu_index {
            self.gpu_index = gpu_index;
            self.gpu = None;
            self.gpu_tried = None;
        }
        self.mango.set_dirs(mango_dirs);
        self.filter = filter;
    }

    pub fn note_sober_fps(&mut self, fps: f64) {
        if fps.is_finite() && fps > 0.0 && fps < FPS_MAX {
            self.sober_fps = Some((fps, Instant::now()));
        }
    }

    pub fn gpu_name(&self) -> Option<String> {
        let g = self.gpu.as_ref()?;
        g.nvml.device_by_index(g.index).ok()?.name().ok()
    }

    /// GPU name, driver and kernel of this machine right now.
    pub fn env(&mut self) -> Env {
        self.gpu();
        Env {
            gpu_name: self.gpu_name(),
            gpu_driver: crate::hw::Hw::driver_version(self.gpu.as_ref().map(|g| &g.nvml)),
            kernel: crate::hw::kernel(),
            runtime: None,
        }
    }

    fn gpu(&mut self) -> Option<&Gpu> {
        if self.gpu.is_none() && self.gpu_tried.is_none_or(|t| t.elapsed() > Duration::from_secs(600)) {
            self.gpu_tried = Some(Instant::now());
            let r = nvml_wrapper::Nvml::builder().lib_path(std::ffi::OsStr::new("libnvidia-ml.so.1")).init();
            match r {
                Ok(nvml) => {
                    if nvml.device_by_index(self.gpu_index).is_ok() {
                        self.gpu = Some(Gpu { nvml, index: self.gpu_index });
                        if let Some(n) = self.gpu_name() {
                            eprintln!("pb-track: GPU telemetry via NVML ({n})");
                        }
                    }
                }
                Err(e) => eprintln!("pb-track: no NVML ({e}); GPU values come from MangoHud or amdgpu sysfs"),
            }
        }
        self.gpu.as_ref()
    }

    fn system_hw(&mut self) -> crate::hw::HwSample {
        self.gpu();
        let dev = self.gpu.as_ref().and_then(|g| g.nvml.device_by_index(g.index).ok());
        self.hw.poll(dev.as_ref())
    }

    fn sys_cpu(&mut self) -> Option<f64> {
        let text = std::fs::read_to_string("/proc/stat").ok()?;
        let (busy, total) = parse_proc_stat(&text)?;
        let prev = self.last_stat.replace((busy, total, Instant::now()));
        let (pb, pt, _) = prev?;
        let dt = total.saturating_sub(pt);
        (dt > 0).then(|| (busy.saturating_sub(pb) as f64 / dt as f64 * 100.0).clamp(0.0, 100.0))
    }

    /// Take one sample for every group. Returns one `Sample` per group.
    pub fn sample(&mut self, groups: &[Group]) -> Vec<Sample> {
        let sys = self.sys_cpu();

        // Process trees: one /proc pass for parent links and CPU ticks.
        let procs = read_procs();
        let now = Instant::now();
        let dt = self.last_proc_at.map(|t| now.duration_since(t).as_secs_f64());
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for (pid, p) in &procs {
            children.entry(p.ppid).or_default().push(*pid);
        }

        // MangoHud logs: each goes to the game whose executable names it.
        let readings = self.mango.poll();
        let mut by_group: HashMap<usize, &mango::LiveReading> = HashMap::new();
        let newest = groups.iter().enumerate().max_by_key(|(_, g)| g.started_at).map(|(i, _)| i);
        for r in &readings {
            let named = groups
                .iter()
                .position(|g| g.stems.iter().any(|s| mango::stem_matches(&r.file_stem, s)))
                .or_else(|| groups.iter().position(|g| g.names.iter().any(|n| n.len() > 2 && r.file_stem.contains(n.as_str()))));
            let gi = match named {
                Some(i) => Some(i),
                // An unnamed log ("glxgears_…", a wrapper's name) goes to the only / newest game.
                None if groups.len() == 1 => newest,
                None => None,
            };
            if let Some(gi) = gi {
                let better = by_group.get(&gi).is_none_or(|o| r.rows.len() > o.rows.len());
                if better {
                    by_group.insert(gi, r);
                }
            }
        }
        let ext = read_external_fps();
        let sober = self.sober_fps.filter(|(_, t)| t.elapsed() < FPS_FRESH).map(|(f, _)| f);
        let need_sys = (0..groups.len()).any(|i| !by_group.contains_key(&i));
        let syshw = if need_sys { Some(self.system_hw()) } else { None };
        let vram_total = syshw.as_ref().and_then(|h| h.vram_total_mb).or_else(|| {
            self.gpu.as_ref().and_then(|g| g.nvml.device_by_index(g.index).ok()?.memory_info().ok()).map(|m| (m.total as f64 / 1048576.0).round())
        });

        let mut out = Vec::with_capacity(groups.len());
        for (gi, g) in groups.iter().enumerate() {
            let tree = descendants(g.pids, &children, g.exclude);
            let mut ticks = 0u64;
            let mut prev_ticks = 0u64;
            let mut have_prev = false;
            let mut rss_kb = 0u64;
            for pid in &tree {
                if let Some(p) = procs.get(pid) {
                    ticks += p.ticks;
                    if let Some(&old) = self.last_proc.get(pid) {
                        prev_ticks += old.min(p.ticks);
                        have_prev = true;
                    } else {
                        prev_ticks += p.ticks;
                    }
                    rss_kb += read_vmrss_kb(*pid).unwrap_or(0);
                }
            }
            let cpu = match (dt, have_prev) {
                (Some(dt), true) if dt > 0.2 => {
                    let used = ticks.saturating_sub(prev_ticks) as f64 / self.clk_tck;
                    Some((used / dt / self.ncpu * 100.0).clamp(0.0, 100.0))
                }
                _ => None,
            };
            let mut s = Sample {
                cpu_pct: r1(cpu),
                sys_cpu_pct: r1(sys),
                ram_mb: (!tree.is_empty() && rss_kb > 0).then(|| (rss_kb as f64 / 1024.0).round()),
                vram_total_mb: vram_total,
                ..Default::default()
            };
            if let Some(r) = by_group.get(&gi) {
                self.apply_mango(&mut s, r);
                if let Some(si) = &r.sys {
                    self.last_sys.insert(gi, si.clone());
                }
            } else {
                if let Some(h) = &syshw {
                    s.gpu_pct = h.gpu_pct;
                    s.vram_mb = h.vram_mb;
                    s.hw = [h.cpu_mhz, h.cpu_temp, h.cpu_w, h.gpu_mhz, h.gpu_mem_mhz, h.gpu_temp, h.gpu_w, h.sys_ram_pct];
                    s.hw_source = Some("system");
                }
                let ext_hit = ext.as_ref().filter(|(_, game)| match game {
                    Some(name) => g.names.iter().chain(&g.stems).any(|n| !n.is_empty() && name.contains(n.as_str())),
                    None => Some(gi) == newest,
                });
                if let Some((f, _)) = ext_hit {
                    s.fps = Some(*f);
                    s.fps_source = Some("external");
                } else if g.roblox {
                    if let Some(f) = sober {
                        s.fps = Some(f);
                        s.fps_source = Some("sober");
                    }
                }
                s.frametime_ms = s.fps.map(|f| (100_000.0 / f).round() / 100.0);
            }
            out.push(s);
        }

        self.last_proc = procs.into_iter().map(|(pid, p)| (pid, p.ticks)).collect();
        self.last_proc_at = Some(now);
        out
    }

    /// FPS, frame time and hardware from the rows MangoHud logged since the last sample.
    fn apply_mango(&self, s: &mut Sample, r: &mango::LiveReading) {
        let f = self.filter;
        // Inside the leading trim window the game is usually still loading.
        let in_trim = f.enabled && r.log_age_secs < f.trim_secs;
        let kept: Vec<&mango::Row> = r.rows.iter().filter(|x| !in_trim && !f.stall(x)).collect();
        s.fps_source = Some("mangohud");
        s.hw_source = Some("mangohud");
        if kept.is_empty() {
            s.loading = true;
        } else {
            s.frame_fps = kept.iter().filter_map(|x| x.fps).collect();
            s.frame_ft = kept.iter().filter_map(|x| x.ft_ms).collect();
            if !s.frame_fps.is_empty() {
                s.fps = Some(s.frame_fps.iter().sum::<f64>() / s.frame_fps.len() as f64);
            }
            if !s.frame_ft.is_empty() {
                s.frametime_ms = Some((s.frame_ft.iter().sum::<f64>() / s.frame_ft.len() as f64 * 100.0).round() / 100.0);
            }
        }
        let avg = |g: &dyn Fn(&mango::Row) -> Option<f64>| {
            let v: Vec<f64> = r.rows.iter().filter_map(g).collect();
            (!v.is_empty()).then(|| ((v.iter().sum::<f64>() / v.len() as f64) * 10.0).round() / 10.0)
        };
        s.gpu_pct = avg(&|x| x.gpu_pct);
        s.vram_mb = avg(&|x| x.vram_mb).map(f64::round);
        if let Some(rss) = avg(&|x| x.rss_mb) {
            s.ram_mb = Some(rss.round());
        }
        if let Some(c) = avg(&|x| x.cpu_pct) {
            s.sys_cpu_pct = Some(c);
        }
        let sys_ram = avg(&|x| x.ram_used_mb).zip(self.mem_total).map(|(u, t)| (u / t * 1000.0).round() / 10.0);
        s.hw = [
            avg(&|x| x.cpu_mhz),
            avg(&|x| x.cpu_temp),
            avg(&|x| x.cpu_w),
            avg(&|x| x.gpu_mhz),
            avg(&|x| x.gpu_mem_mhz),
            avg(&|x| x.gpu_temp),
            avg(&|x| x.gpu_w),
            sys_ram,
        ];
    }
}

/// (busy, total) jiffies from the aggregate "cpu" line of /proc/stat.
pub fn parse_proc_stat(text: &str) -> Option<(u64, u64)> {
    let line = text.lines().find(|l| l.starts_with("cpu "))?;
    let v: Vec<u64> = line.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
    if v.len() < 4 {
        return None;
    }
    // user nice system idle iowait irq softirq steal (guest is already in user)
    let total: u64 = v.iter().take(8).sum();
    let idle = v[3] + v.get(4).copied().unwrap_or(0);
    Some((total - idle, total))
}

struct ProcInfo {
    ppid: u32,
    ticks: u64,
}

/// ppid and utime+stime of every process, from /proc/<pid>/stat.
fn read_procs() -> HashMap<u32, ProcInfo> {
    let mut out = HashMap::new();
    let Ok(rd) = std::fs::read_dir("/proc") else { return out };
    for e in rd.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        if let Ok(text) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            if let Some((ppid, ticks)) = parse_pid_stat(&text) {
                out.insert(pid, ProcInfo { ppid, ticks });
            }
        }
    }
    out
}

/// (ppid, utime + stime) from one /proc/<pid>/stat line.
pub fn parse_pid_stat(text: &str) -> Option<(u32, u64)> {
    // The command name may contain spaces and parentheses: split after the last ')'.
    let rest = &text[text.rfind(')')? + 2..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    // rest starts at field 3 (state): ppid = field 4, utime = 14, stime = 15.
    let ppid = f.get(1)?.parse().ok()?;
    let utime: u64 = f.get(11)?.parse().ok()?;
    let stime: u64 = f.get(12)?.parse().ok()?;
    Some((ppid, utime + stime))
}

fn read_vmrss_kb(pid: u32) -> Option<u64> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    parse_vmrss_kb(&text)
}

pub fn parse_vmrss_kb(status: &str) -> Option<u64> {
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// The processes under `roots`, leaving out stubs and everything below them.
fn descendants(roots: &[u32], children: &HashMap<u32, Vec<u32>>, exclude: &HashSet<u32>) -> Vec<u32> {
    let mut seen: HashSet<u32> = HashSet::new();
    let mut stack: Vec<u32> = roots.to_vec();
    while let Some(p) = stack.pop() {
        if p == 0 || exclude.contains(&p) || !seen.insert(p) {
            continue;
        }
        if let Some(c) = children.get(&p) {
            stack.extend(c);
        }
    }
    let mut v: Vec<u32> = seen.into_iter().collect();
    v.sort_unstable();
    v
}

/// A fresh value from the runtime fps file: "<fps> [game name]".
fn read_external_fps() -> Option<(f64, Option<String>)> {
    let p = fps_file();
    let age = std::fs::metadata(&p).and_then(|m| m.modified()).ok()?.elapsed().ok()?;
    if age > FPS_FRESH {
        return None;
    }
    let text = std::fs::read_to_string(&p).ok()?;
    let mut it = text.trim().splitn(2, char::is_whitespace);
    let fps: f64 = it.next()?.parse().ok()?;
    let game = it.next().map(|g| g.trim().to_lowercase()).filter(|g| !g.is_empty());
    (fps.is_finite() && fps > 0.0 && fps < FPS_MAX).then_some((fps, game))
}

/// Frame-time / FPS lines in Sober's log, if it writes any. Deliberately
/// strict: cap, limit and target values are configuration, not measurements.
pub fn parse_sober_fps(line: &str) -> Option<f64> {
    let l = line.to_ascii_lowercase();
    if ["cap", "limit", "target", "max", "unlock", "setting"].iter().any(|w| l.contains(w)) {
        return None;
    }
    let num_after = |key: &str| -> Option<f64> {
        let i = l.find(key)? + key.len();
        let rest = l[i..].trim_start_matches([':', '=', ' ', '(', ')']);
        let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(rest.len());
        rest[..end].parse().ok()
    };
    for key in ["frametime", "frame time", "frame_time"] {
        if let Some(ms) = num_after(key) {
            if l[l.find(key).unwrap()..].contains("ms") && ms > 0.0 {
                let f = 1000.0 / ms;
                return (f < FPS_MAX).then_some(f);
            }
        }
    }
    for key in ["current fps", "avg fps", "fps"] {
        // Only "fps: N" / "fps=N": a bare "fps 60" is too often a setting.
        let Some(i) = l.find(key) else { continue };
        if !l[i + key.len()..].trim_start().starts_with([':', '=']) {
            continue;
        }
        if let Some(f) = num_after(key) {
            if f > 0.0 && f < FPS_MAX {
                return Some(f);
            }
        }
    }
    None
}


#[cfg(test)]
mod tests {
    use super::*;

    fn sample(fps: Option<f64>, cpu: f64) -> Sample {
        let mut s = Sample { fps, cpu_pct: Some(cpu), gpu_pct: Some(50.0), ram_mb: Some(1000.0), vram_mb: Some(4000.0), vram_total_mb: Some(8188.0), ..Default::default() };
        s.frametime_ms = fps.map(|f| 1000.0 / f);
        s.hw[5] = Some(65.0); // gpu_temp
        s
    }

    #[test]
    fn proc_parsing() {
        let stat = "cpu  100 0 50 800 50 0 0 0 0 0\ncpu0 1 2 3 4\n";
        assert_eq!(parse_proc_stat(stat), Some((150, 1000)));
        let pid = "1234 (Game (x) name) S 77 1 1 0 -1 4194560 100 0 0 0 250 50 0 0 20 0 4 0 100 0 0";
        assert_eq!(parse_pid_stat(pid), Some((77, 300)));
        assert_eq!(parse_vmrss_kb("Name:\tx\nVmRSS:\t  204800 kB\n"), Some(204800));
        // Stubs and their children are not part of a game's tree.
        let mut ch: HashMap<u32, Vec<u32>> = HashMap::new();
        ch.insert(10, vec![11, 12]);
        ch.insert(12, vec![13]);
        let ex: HashSet<u32> = [12].into_iter().collect();
        assert_eq!(descendants(&[10], &ch, &ex), vec![10, 11]);
    }

    #[test]
    fn sober_lines() {
        assert_eq!(parse_sober_fps("[FLog::Graphics] FPS: 144.0"), Some(144.0));
        let f = parse_sober_fps("render frametime 8.0 ms").unwrap();
        assert!((f - 125.0).abs() < 1e-9);
        assert_eq!(parse_sober_fps("Setting FPS cap to 240"), None);
        assert_eq!(parse_sober_fps("Joining game place 1"), None);
        assert_eq!(parse_sober_fps("TaskScheduler fps 60"), None);
    }

    #[test]
    fn buckets_summary_and_reopen() {
        let db = crate::db::test_db();
        let mut t = Track::open(&db, "a1".into(), 1000, 2);
        for (i, at) in [1000, 1002, 1004, 1006, 1008].iter().enumerate() {
            t.add(*at, &sample(Some(100.0 + i as f64 * 10.0), 10.0));
        }
        t.add(1009, &sample(None, 30.0));
        t.flush(&db, true).unwrap();
        let rows = timeline(&db, "a1").unwrap();
        assert_eq!(rows.iter().map(|r| r.offset_sec).collect::<Vec<_>>(), vec![0, 5]);
        assert_eq!(rows[0].bucket_secs, 5);
        assert_eq!(rows[0].fps, Some(110.0));
        assert_eq!(rows[0].hw[5], Some(65.0));
        let s = load_summary(&db, "a1").unwrap().unwrap();
        assert_eq!(s.fps_sample_count, 5);
        assert_eq!(s.avg_fps, Some(120.0));
        assert_eq!((s.min_fps, s.max_fps), (Some(100.0), Some(140.0)));
        assert_eq!(s.p1_low_fps, Some(100.0));
        assert_eq!(s.median_fps, Some(120.0));
        assert_eq!(s.high_fps, Some(140.0));
        assert_eq!(s.sample_count, 6);
        assert_eq!(s.peak_cpu_pct, Some(30.0));
        assert_eq!(s.vram_total_mb, Some(8188.0));
        assert_eq!(s.hw_peak[5], Some(65.0));
        let j = serde_json::to_value(&s).unwrap();
        assert_eq!(j["avg_gpu_temp"], 65.0);

        let mut t2 = Track::open(&db, "a1".into(), 1000, 2);
        t2.add(1000 + LONG_AFTER + 7, &sample(Some(60.0), 10.0));
        t2.flush(&db, true).unwrap();
        let last = timeline(&db, "a1").unwrap().pop().unwrap();
        assert_eq!((last.offset_sec, last.bucket_secs), (LONG_AFTER, 30));
        let s = load_summary(&db, "a1").unwrap().unwrap();
        assert_eq!(s.fps_sample_count, 6);
        assert_eq!(s.min_fps, Some(60.0));
    }

    #[test]
    fn ingested_stats_survive_live_flushes() {
        let db = crate::db::test_db();
        let mut t = Track::open(&db, "a7".into(), 0, 2);
        t.add(0, &sample(Some(100.0), 5.0));
        t.flush(&db, false).unwrap();
        db.conn.execute("UPDATE session_perf SET p01_low_fps = 33, mango_ingested = 1 WHERE session_id = 'a7'", []).unwrap();
        t.add(2, &sample(Some(100.0), 5.0));
        t.flush(&db, true).unwrap();
        let s = load_summary(&db, "a7").unwrap().unwrap();
        assert_eq!(s.p01_low_fps, Some(33.0));
        assert!(s.mango_ingested);
    }

    #[test]
    fn split_moves_timeline() {
        let db = crate::db::test_db();
        let mut t = Track::open(&db, "r1".into(), 0, 2);
        for at in (0..20).step_by(2) {
            t.add(at, &sample(Some(if at < 10 { 60.0 } else { 120.0 }), 5.0));
        }
        t.flush(&db, true).unwrap();
        split(&db, "r1", "r2", 10, 2).unwrap();
        let a = timeline(&db, "r1").unwrap();
        let b = timeline(&db, "r2").unwrap();
        assert_eq!(a.iter().map(|r| r.offset_sec).collect::<Vec<_>>(), vec![0, 5]);
        assert_eq!(b.iter().map(|r| r.offset_sec).collect::<Vec<_>>(), vec![0, 5]);
        assert_eq!(load_summary(&db, "r1").unwrap().unwrap().avg_fps, Some(60.0));
        assert_eq!(load_summary(&db, "r2").unwrap().unwrap().avg_fps, Some(120.0));
    }
}
