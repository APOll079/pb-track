//! Low-overhead performance telemetry for active sessions.
//!
//! Every `sample_secs` (default 2) while something is being played:
//! - system CPU% from `/proc/stat`, the game's process-tree CPU% from
//!   `/proc/<pid>/stat` and its RSS from `/proc/<pid>/status` (`VmRSS`);
//! - GPU utilisation and VRAM from NVML, loaded at runtime from
//!   `libnvidia-ml.so.1` (no NVIDIA driver → those values are NULL);
//! - FPS from, in order: the newest MangoHud CSV log being written, a value
//!   posted to `/api/live/fps` or written to `$XDG_RUNTIME_DIR/pb-track/fps`,
//!   or frame-time lines in Sober's log. No source → FPS is NULL, never guessed.
//!
//! Samples are averaged into 5-second buckets (30-second buckets once a
//! session is older than two hours). Buckets are buffered and written with
//! the 30-second heartbeat, together with a running per-session summary.

use anyhow::Result;
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use crate::db::Db;

pub const BUCKET_SHORT: i64 = 5;
pub const BUCKET_LONG: i64 = 30;
pub const LONG_AFTER: i64 = 2 * 3600;
/// An FPS source counts as live only if it was updated this recently.
const FPS_FRESH: Duration = Duration::from_secs(5);
/// FPS values outside this range are discarded as garbage.
const FPS_MAX: f64 = 2000.0;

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

// ---------------------------------------------------------------- storage

#[derive(Debug, Clone, Default, Serialize)]
pub struct PerfSummary {
    pub avg_fps: Option<f64>,
    pub min_fps: Option<f64>,
    pub max_fps: Option<f64>,
    pub p1_low_fps: Option<f64>,
    pub fps_sample_count: i64,
    pub avg_cpu_pct: Option<f64>,
    pub peak_cpu_pct: Option<f64>,
    pub avg_gpu_pct: Option<f64>,
    pub peak_gpu_pct: Option<f64>,
    pub avg_ram_mb: Option<f64>,
    pub peak_ram_mb: Option<f64>,
    pub peak_vram_mb: Option<f64>,
    pub vram_total_mb: Option<f64>,
    pub sample_count: i64,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Bucket {
    pub offset_sec: i64,
    pub bucket_secs: i64,
    pub fps: Option<f64>,
    pub cpu_pct: Option<f64>,
    pub gpu_pct: Option<f64>,
    pub ram_mb: Option<f64>,
    pub vram_mb: Option<f64>,
}

const SUMMARY_COLS: &str = "avg_fps, min_fps, max_fps, p1_low_fps, fps_sample_count, avg_cpu_pct, peak_cpu_pct,
     avg_gpu_pct, peak_gpu_pct, avg_ram_mb, peak_ram_mb, peak_vram_mb, vram_total_mb, sample_count";

fn summary_row(r: &rusqlite::Row, o: usize) -> rusqlite::Result<PerfSummary> {
    Ok(PerfSummary {
        avg_fps: r.get(o)?,
        min_fps: r.get(o + 1)?,
        max_fps: r.get(o + 2)?,
        p1_low_fps: r.get(o + 3)?,
        fps_sample_count: r.get(o + 4)?,
        avg_cpu_pct: r.get(o + 5)?,
        peak_cpu_pct: r.get(o + 6)?,
        avg_gpu_pct: r.get(o + 7)?,
        peak_gpu_pct: r.get(o + 8)?,
        avg_ram_mb: r.get(o + 9)?,
        peak_ram_mb: r.get(o + 10)?,
        peak_vram_mb: r.get(o + 11)?,
        vram_total_mb: r.get(o + 12)?,
        sample_count: r.get(o + 13)?,
    })
}

pub fn load_summary(db: &Db, sid: &str) -> Result<Option<PerfSummary>> {
    Ok(db
        .conn
        .query_row(&format!("SELECT {SUMMARY_COLS} FROM session_perf WHERE session_id = ?1"), [sid], |r| summary_row(r, 0))
        .optional()?)
}

/// Every summary at once, for reports.
pub fn all_summaries(db: &Db) -> Result<HashMap<String, PerfSummary>> {
    let mut st = db.conn.prepare(&format!("SELECT session_id, {SUMMARY_COLS} FROM session_perf"))?;
    let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, summary_row(r, 1)?)))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

pub fn store_summary(db: &Db, sid: &str, s: &PerfSummary) -> Result<()> {
    db.conn.execute(
        "INSERT INTO session_perf(session_id, avg_fps, min_fps, max_fps, p1_low_fps, fps_sample_count,
             avg_cpu_pct, peak_cpu_pct, avg_gpu_pct, peak_gpu_pct, avg_ram_mb, peak_ram_mb, peak_vram_mb,
             vram_total_mb, sample_count, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
         ON CONFLICT(session_id) DO UPDATE SET avg_fps = ?2, min_fps = ?3, max_fps = ?4, p1_low_fps = ?5,
             fps_sample_count = ?6, avg_cpu_pct = ?7, peak_cpu_pct = ?8, avg_gpu_pct = ?9, peak_gpu_pct = ?10,
             avg_ram_mb = ?11, peak_ram_mb = ?12, peak_vram_mb = ?13, vram_total_mb = ?14, sample_count = ?15,
             updated_at = ?16",
        params![
            sid,
            s.avg_fps,
            s.min_fps,
            s.max_fps,
            s.p1_low_fps,
            s.fps_sample_count,
            s.avg_cpu_pct,
            s.peak_cpu_pct,
            s.avg_gpu_pct,
            s.peak_gpu_pct,
            s.avg_ram_mb,
            s.peak_ram_mb,
            s.peak_vram_mb,
            s.vram_total_mb,
            s.sample_count,
            crate::util::now()
        ],
    )?;
    Ok(())
}

pub fn store_buckets(db: &Db, sid: &str, rows: &[Bucket]) -> Result<()> {
    let mut st = db.conn.prepare_cached(
        "INSERT OR REPLACE INTO telemetry(session_id, offset_sec, bucket_secs, fps, cpu_pct, gpu_pct, ram_mb, vram_mb)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    for b in rows {
        st.execute(params![sid, b.offset_sec, b.bucket_secs, b.fps, b.cpu_pct, b.gpu_pct, b.ram_mb, b.vram_mb])?;
    }
    Ok(())
}

pub fn timeline(db: &Db, sid: &str) -> Result<Vec<Bucket>> {
    let mut st = db.conn.prepare(
        "SELECT offset_sec, bucket_secs, fps, cpu_pct, gpu_pct, ram_mb, vram_mb FROM telemetry
         WHERE session_id = ?1 ORDER BY offset_sec",
    )?;
    let rows = st.query_map([sid], |r| {
        Ok(Bucket {
            offset_sec: r.get(0)?,
            bucket_secs: r.get(1)?,
            fps: r.get(2)?,
            cpu_pct: r.get(3)?,
            gpu_pct: r.get(4)?,
            ram_mb: r.get(5)?,
            vram_mb: r.get(6)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

pub fn delete(db: &Db, sid: &str) -> Result<()> {
    db.conn.execute("DELETE FROM telemetry WHERE session_id = ?1", [sid])?;
    db.conn.execute("DELETE FROM session_perf WHERE session_id = ?1", [sid])?;
    Ok(())
}

/// Drop telemetry whose session no longer exists (deleted, too short, purged).
pub fn prune_orphans(db: &Db) -> Result<usize> {
    let mut n = 0;
    for t in ["telemetry", "session_perf"] {
        n += db.conn.execute(
            &format!(
                "DELETE FROM {t} WHERE
                   (substr(session_id, 1, 1) = 'a' AND CAST(substr(session_id, 2) AS INTEGER) NOT IN (SELECT id FROM sessions))
                OR (substr(session_id, 1, 1) = 'r' AND CAST(substr(session_id, 2) AS INTEGER) NOT IN (SELECT id FROM roblox_sessions))"
            ),
            [],
        )?;
    }
    Ok(n)
}

/// Summary rebuilt from stored buckets (used after a split). Bucket averages
/// stand in for raw samples, so peaks and the 1% low are approximations.
pub fn summary_from_buckets(rows: &[Bucket], sample_secs: i64) -> PerfSummary {
    let mut a = Accum::default();
    let per = sample_secs.max(1) as f64;
    for b in rows {
        let w = (b.bucket_secs as f64 / per).max(1.0);
        a.add_weighted(b, w);
    }
    let mut s = a.summary();
    s.vram_total_mb = None;
    s
}

/// Move the timeline at/after `cut` seconds into the session `to`, rebasing
/// offsets, and rebuild both summaries.
pub fn split(db: &Db, from: &str, to: &str, cut: i64, sample_secs: i64) -> Result<()> {
    let vram_total = load_summary(db, from)?.and_then(|s| s.vram_total_mb);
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

/// FPS distribution in 1-FPS bins (0..=FPS_MAX) for the 1% low.
#[derive(Clone)]
#[derive(Default)]
struct Hist(Vec<u32>);


impl Hist {
    fn add(&mut self, fps: f64, n: u32) {
        if self.0.is_empty() {
            self.0 = vec![0; FPS_MAX as usize + 1];
        }
        let i = (fps.round() as usize).min(self.0.len() - 1);
        self.0[i] = self.0[i].saturating_add(n);
    }
    /// Value below which 1% of the samples fall.
    fn p1(&self) -> Option<f64> {
        let total: u64 = self.0.iter().map(|&c| c as u64).sum();
        if total == 0 {
            return None;
        }
        let want = (total as f64 * 0.01).ceil().max(1.0) as u64;
        let mut acc = 0u64;
        for (i, &c) in self.0.iter().enumerate() {
            acc += c as u64;
            if acc >= want {
                return Some(i as f64);
            }
        }
        None
    }
}

#[derive(Default, Clone)]
struct Accum {
    fps: Stat,
    fps_n: i64,
    hist: Hist,
    cpu: Stat,
    gpu: Stat,
    ram: Stat,
    vram_peak: Option<f64>,
    vram_total: Option<f64>,
    n: i64,
}

impl Accum {
    fn add(&mut self, s: &Sample) {
        self.n += 1;
        if let Some(f) = s.fps {
            self.fps.add(f, 1.0);
            self.fps_n += 1;
            if s.frame_fps.is_empty() {
                self.hist.add(f, 1);
            }
        }
        for f in &s.frame_fps {
            self.hist.add(*f, 1);
        }
        if let Some(v) = s.cpu_pct {
            self.cpu.add(v, 1.0);
        }
        if let Some(v) = s.gpu_pct {
            self.gpu.add(v, 1.0);
        }
        if let Some(v) = s.ram_mb {
            self.ram.add(v, 1.0);
        }
        if let Some(v) = s.vram_mb {
            self.vram_peak = Some(self.vram_peak.map_or(v, |p: f64| p.max(v)));
        }
        if s.vram_total_mb.is_some() {
            self.vram_total = s.vram_total_mb;
        }
    }

    fn add_weighted(&mut self, b: &Bucket, w: f64) {
        self.n += w.round() as i64;
        if let Some(f) = b.fps {
            self.fps.add(f, w);
            self.fps_n += w.round() as i64;
            self.hist.add(f, w.round().max(1.0) as u32);
        }
        if let Some(v) = b.cpu_pct {
            self.cpu.add(v, w);
        }
        if let Some(v) = b.gpu_pct {
            self.gpu.add(v, w);
        }
        if let Some(v) = b.ram_mb {
            self.ram.add(v, w);
        }
        if let Some(v) = b.vram_mb {
            self.vram_peak = Some(self.vram_peak.map_or(v, |p: f64| p.max(v)));
        }
    }

    fn summary(&self) -> PerfSummary {
        let r1 = |v: Option<f64>| v.map(|x| (x * 10.0).round() / 10.0);
        PerfSummary {
            avg_fps: r1(self.fps.avg()),
            min_fps: r1(self.fps.min),
            max_fps: r1(self.fps.max),
            p1_low_fps: self.hist.p1(),
            fps_sample_count: self.fps_n,
            avg_cpu_pct: r1(self.cpu.avg()),
            peak_cpu_pct: r1(self.cpu.max),
            avg_gpu_pct: r1(self.gpu.avg()),
            peak_gpu_pct: r1(self.gpu.max),
            avg_ram_mb: r1(self.ram.avg()),
            peak_ram_mb: r1(self.ram.max),
            peak_vram_mb: r1(self.vram_peak),
            vram_total_mb: self.vram_total,
            sample_count: self.n,
        }
    }

    fn bucket(&self, offset_sec: i64, bucket_secs: i64) -> Bucket {
        let r1 = |v: Option<f64>| v.map(|x| (x * 10.0).round() / 10.0);
        Bucket {
            offset_sec,
            bucket_secs,
            fps: r1(self.fps.avg()),
            cpu_pct: r1(self.cpu.avg()),
            gpu_pct: r1(self.gpu.avg()),
            ram_mb: r1(self.ram.avg()),
            vram_mb: r1(self.vram_peak),
        }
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
    /// Start (or continue, after a server hop) a session's telemetry.
    pub fn open(db: &Db, sid: String, started_at: i64, sample_secs: i64) -> Track {
        let mut total = Accum::default();
        if let Ok(Some(s)) = load_summary(db, &sid) {
            let n = s.sample_count as f64;
            total.n = s.sample_count;
            total.fps = Stat::seed(s.avg_fps, s.min_fps, s.max_fps, s.fps_sample_count as f64);
            total.fps_n = s.fps_sample_count;
            total.cpu = Stat::seed(s.avg_cpu_pct, None, s.peak_cpu_pct, n);
            total.gpu = Stat::seed(s.avg_gpu_pct, None, s.peak_gpu_pct, n);
            total.ram = Stat::seed(s.avg_ram_mb, None, s.peak_ram_mb, n);
            total.vram_peak = s.peak_vram_mb;
            total.vram_total = s.vram_total_mb;
            // Rebuild the FPS distribution from the stored buckets.
            if let Ok(rows) = timeline(db, &sid) {
                let per = sample_secs.max(1) as f64;
                for b in rows {
                    if let Some(f) = b.fps {
                        total.hist.add(f, (b.bucket_secs as f64 / per).round().max(1.0) as u32);
                    }
                }
            }
        }
        Track { sid, started_at, total, cur: Accum::default(), cur_offset: None, pending: Vec::new(), dirty: false }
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

    fn close_bucket(&mut self, offset: i64) {
        if self.cur.n > 0 {
            let len = self.bucket_len(offset);
            self.pending.push(self.cur.bucket(offset, len));
        }
        self.cur = Accum::default();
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
#[derive(Debug, Clone, Default, Serialize)]
pub struct Sample {
    pub fps: Option<f64>,
    #[serde(skip)]
    pub frame_fps: Vec<f64>,
    pub fps_source: Option<&'static str>,
    pub cpu_pct: Option<f64>,
    pub sys_cpu_pct: Option<f64>,
    pub gpu_pct: Option<f64>,
    pub ram_mb: Option<f64>,
    pub vram_mb: Option<f64>,
    pub vram_total_mb: Option<f64>,
}

/// A group of sessions that share processes (e.g. the Sober app session
/// and the Roblox experience inside it).
pub struct Group<'a> {
    pub pids: &'a [u32],
    /// Lowercased names that identify this game's MangoHud log file.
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
}

impl Sampler {
    pub fn new(gpu_index: u32, mango_dirs: Vec<PathBuf>) -> Sampler {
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
        }
    }

    pub fn set_config(&mut self, gpu_index: u32, mango_dirs: Vec<PathBuf>) {
        if gpu_index != self.gpu_index {
            self.gpu_index = gpu_index;
            self.gpu = None;
            self.gpu_tried = None;
        }
        self.mango.set_dirs(mango_dirs);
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
                Err(e) => eprintln!("pb-track: no NVML ({e}); GPU/VRAM telemetry disabled"),
            }
        }
        self.gpu.as_ref()
    }

    /// GPU busy %, VRAM used MB, VRAM total MB.
    fn gpu_sample(&mut self) -> (Option<f64>, Option<f64>, Option<f64>) {
        let Some(g) = self.gpu() else { return (None, None, None) };
        let Ok(dev) = g.nvml.device_by_index(g.index) else { return (None, None, None) };
        let util = dev.utilization_rates().ok().map(|u| u.gpu as f64);
        let mem = dev.memory_info().ok();
        let mb = |b: u64| (b as f64 / (1024.0 * 1024.0)).round();
        (util, mem.as_ref().map(|m| mb(m.used)), mem.as_ref().map(|m| mb(m.total)))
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
        let (gpu, vram, vram_total) = self.gpu_sample();

        // Process trees: one /proc pass for parent links and CPU ticks.
        let procs = read_procs();
        let now = Instant::now();
        let dt = self.last_proc_at.map(|t| now.duration_since(t).as_secs_f64());
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for (pid, p) in &procs {
            children.entry(p.ppid).or_default().push(*pid);
        }

        // FPS sources.
        let mango = self.mango.poll();
        let ext = read_external_fps();
        let sober = self.sober_fps.filter(|(_, t)| t.elapsed() < FPS_FRESH).map(|(f, _)| f);
        let newest_group = groups.iter().enumerate().max_by_key(|(_, g)| g.started_at).map(|(i, _)| i);

        let mut out = Vec::with_capacity(groups.len());
        for (gi, g) in groups.iter().enumerate() {
            let tree = descendants(g.pids, &children);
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
                        // New process: count from zero only if it appeared since the last sample.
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

            // FPS: a MangoHud log named after this game, else the only/newest game.
            let mut s = Sample {
                cpu_pct: cpu.map(|v| (v * 10.0).round() / 10.0),
                sys_cpu_pct: sys.map(|v| (v * 10.0).round() / 10.0),
                gpu_pct: gpu,
                ram_mb: (!tree.is_empty() && rss_kb > 0).then(|| (rss_kb as f64 / 1024.0).round()),
                vram_mb: vram,
                vram_total_mb: vram_total,
                ..Default::default()
            };
            let mango_hit = mango.as_ref().filter(|m| {
                let named = g.names.iter().any(|n| !n.is_empty() && m.file_stem.contains(n.as_str()));
                let anyone_named = groups.iter().any(|o| o.names.iter().any(|n| !n.is_empty() && m.file_stem.contains(n.as_str())));
                named || (!anyone_named && Some(gi) == newest_group)
            });
            if let Some(m) = mango_hit {
                s.fps = Some(m.fps);
                s.frame_fps = m.frames.clone();
                s.fps_source = Some("mangohud");
            } else if let Some((f, game)) = ext.as_ref().filter(|(_, game)| match game {
                Some(name) => g.names.iter().any(|n| !n.is_empty() && name.contains(n.as_str())),
                None => Some(gi) == newest_group,
            }) {
                let _ = game;
                s.fps = Some(*f);
                s.fps_source = Some("external");
            } else if g.roblox {
                if let Some(f) = sober {
                    s.fps = Some(f);
                    s.fps_source = Some("sober");
                }
            }
            out.push(s);
        }

        self.last_proc = procs.into_iter().map(|(pid, p)| (pid, p.ticks)).collect();
        self.last_proc_at = Some(now);
        out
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

fn descendants(roots: &[u32], children: &HashMap<u32, Vec<u32>>) -> Vec<u32> {
    let mut seen: HashSet<u32> = HashSet::new();
    let mut stack: Vec<u32> = roots.to_vec();
    while let Some(p) = stack.pop() {
        if p == 0 || !seen.insert(p) {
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

// ---------------------------------------------------------------- MangoHud

pub struct MangoReading {
    pub fps: f64,
    pub frames: Vec<f64>,
    pub file_stem: String,
}

struct MangoFile {
    path: PathBuf,
    offset: u64,
    fps_col: Option<usize>,
    ft_col: Option<usize>,
    header_done: bool,
    partial: String,
}

pub struct MangoTail {
    dirs: Vec<PathBuf>,
    file: Option<MangoFile>,
    last_scan: Option<Instant>,
}

impl MangoTail {
    pub fn new(dirs: Vec<PathBuf>) -> MangoTail {
        MangoTail { dirs, file: None, last_scan: None }
    }

    fn set_dirs(&mut self, dirs: Vec<PathBuf>) {
        if dirs != self.dirs {
            self.dirs = dirs;
            self.file = None;
            self.last_scan = None;
        }
    }

    /// Newest *.csv being written right now, if any.
    fn newest_active(&self) -> Option<PathBuf> {
        let mut best: Option<(SystemTime, PathBuf)> = None;
        for d in &self.dirs {
            let Ok(rd) = std::fs::read_dir(d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().and_then(|x| x.to_str()) != Some("csv") {
                    continue;
                }
                let Ok(m) = e.metadata().and_then(|m| m.modified()) else { continue };
                if m.elapsed().map(|a| a > FPS_FRESH).unwrap_or(true) {
                    continue;
                }
                if best.as_ref().is_none_or(|(t, _)| m > *t) {
                    best = Some((m, p));
                }
            }
        }
        best.map(|b| b.1)
    }

    pub fn poll(&mut self) -> Option<MangoReading> {
        if self.dirs.is_empty() {
            return None;
        }
        let rescan = self.last_scan.is_none_or(|t| t.elapsed() > Duration::from_secs(10)) || self.file.is_none();
        if rescan {
            self.last_scan = Some(Instant::now());
            match self.newest_active() {
                Some(p) if self.file.as_ref().is_none_or(|f| f.path != p) => {
                    let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                    let mut f = MangoFile {
                        path: p,
                        offset: 0,
                        fps_col: None,
                        ft_col: None,
                        header_done: false,
                        partial: String::new(),
                    };
                    // Find the column header, then start at the end: old frames don't count.
                    read_mango_header(&mut f);
                    f.offset = size;
                    self.file = Some(f);
                }
                Some(_) => {}
                None => self.file = None,
            }
        }
        let f = self.file.as_mut()?;
        let fresh = std::fs::metadata(&f.path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|a| a <= FPS_FRESH);
        let frames = read_mango_rows(f);
        if !fresh || frames.is_empty() {
            return None;
        }
        let fps = frames.iter().sum::<f64>() / frames.len() as f64;
        let stem = f.path.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
        Some(MangoReading { fps, frames, file_stem: stem })
    }
}

/// Column indexes of "fps" / "frametime" from a MangoHud CSV header line.
pub fn mango_columns(line: &str) -> Option<(Option<usize>, Option<usize>)> {
    let cols: Vec<String> = line.split(',').map(|c| c.trim().to_ascii_lowercase()).collect();
    let fps = cols.iter().position(|c| c == "fps");
    let ft = cols.iter().position(|c| c == "frametime" || c == "frametime_ms");
    (fps.is_some() || ft.is_some()).then_some((fps, ft))
}

/// FPS of one MangoHud data row.
pub fn mango_row_fps(line: &str, fps_col: Option<usize>, ft_col: Option<usize>) -> Option<f64> {
    let cols: Vec<&str> = line.split(',').collect();
    let from_fps = fps_col.and_then(|i| cols.get(i)?.trim().parse::<f64>().ok()).filter(|f| *f > 0.0);
    let from_ft = || {
        ft_col
            .and_then(|i| cols.get(i)?.trim().parse::<f64>().ok())
            .filter(|ms| *ms > 0.0)
            .map(|ms| 1000.0 / ms)
    };
    from_fps.or_else(from_ft).filter(|f| f.is_finite() && *f < FPS_MAX)
}

fn read_mango_header(f: &mut MangoFile) {
    let Ok(file) = std::fs::File::open(&f.path) else { return };
    for line in std::io::BufReader::new(file).lines().take(64).map_while(|l| l.ok()) {
        if let Some((a, b)) = mango_columns(&line) {
            f.fps_col = a;
            f.ft_col = b;
            f.header_done = true;
            return;
        }
    }
}

fn read_mango_rows(f: &mut MangoFile) -> Vec<f64> {
    let Ok(mut file) = std::fs::File::open(&f.path) else { return Vec::new() };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if len < f.offset {
        f.offset = 0; // truncated / rewritten
        f.partial.clear();
    }
    if file.seek(SeekFrom::Start(f.offset)).is_err() {
        return Vec::new();
    }
    // Never read more than 4 MB per sample.
    let mut buf = Vec::new();
    let n = file.take(4 << 20).read_to_end(&mut buf).unwrap_or(0);
    f.offset += n as u64;
    let mut text = std::mem::take(&mut f.partial);
    text.push_str(&String::from_utf8_lossy(&buf));
    let mut out = Vec::new();
    let complete = text.ends_with('\n');
    let mut lines: Vec<&str> = text.lines().collect();
    if !complete {
        f.partial = lines.pop().unwrap_or("").to_string();
    }
    for line in lines {
        if !f.header_done {
            if let Some((a, b)) = mango_columns(line) {
                f.fps_col = a;
                f.ft_col = b;
                f.header_done = true;
            }
            continue;
        }
        if let Some((a, b)) = mango_columns(line) {
            // A new header (MangoHud restarted logging into the same file).
            f.fps_col = a;
            f.ft_col = b;
            continue;
        }
        if let Some(v) = mango_row_fps(line, f.fps_col, f.ft_col) {
            out.push(v);
        }
    }
    out
}

/// Directories to look for MangoHud CSV logs in.
pub fn mango_dirs(configured: &str) -> Vec<PathBuf> {
    if !configured.trim().is_empty() {
        return configured
            .split(':')
            .filter(|s| !s.trim().is_empty())
            .map(|s| crate::util::expand_tilde(s.trim()))
            .collect();
    }
    let h = crate::util::home_dir();
    vec![h.join("mangohud_logs"), h.join(".local/share/MangoHud"), h.join("Documents/MangoHud")]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(fps: Option<f64>, cpu: f64) -> Sample {
        Sample { fps, cpu_pct: Some(cpu), gpu_pct: Some(50.0), ram_mb: Some(1000.0), vram_mb: Some(4000.0), vram_total_mb: Some(8188.0), ..Default::default() }
    }

    #[test]
    fn proc_parsing() {
        let stat = "cpu  100 0 50 800 50 0 0 0 0 0\ncpu0 1 2 3 4\n";
        assert_eq!(parse_proc_stat(stat), Some((150, 1000)));
        let pid = "1234 (Game (x) name) S 77 1 1 0 -1 4194560 100 0 0 0 250 50 0 0 20 0 4 0 100 0 0";
        assert_eq!(parse_pid_stat(pid), Some((77, 300)));
        assert_eq!(parse_vmrss_kb("Name:\tx\nVmRSS:\t  204800 kB\n"), Some(204800));
    }

    #[test]
    fn mango_csv() {
        let (fps, ft) = mango_columns("fps,frametime,cpu_load,gpu_load").unwrap();
        assert_eq!((fps, ft), (Some(0), Some(1)));
        assert_eq!(mango_row_fps("143.2,6.98,20,90", fps, ft), Some(143.2));
        // Only frame time present: derive it.
        let (fps, ft) = mango_columns("frametime,cpu_load").unwrap();
        let v = mango_row_fps("10,20", fps, ft).unwrap();
        assert!((v - 100.0).abs() < 1e-9);
        assert!(mango_columns("os,cpu,gpu,ram,kernel").is_none());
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
        // 0..10 s: two 5-second buckets.
        for (i, at) in [1000, 1002, 1004, 1006, 1008].iter().enumerate() {
            t.add(*at, &sample(Some(100.0 + i as f64 * 10.0), 10.0));
        }
        t.add(1009, &sample(None, 30.0));
        t.flush(&db, true).unwrap();
        let rows = timeline(&db, "a1").unwrap();
        assert_eq!(rows.iter().map(|r| r.offset_sec).collect::<Vec<_>>(), vec![0, 5]);
        assert_eq!(rows[0].bucket_secs, 5);
        assert_eq!(rows[0].fps, Some(110.0)); // 100,110,120
        let s = load_summary(&db, "a1").unwrap().unwrap();
        assert_eq!(s.fps_sample_count, 5);
        assert_eq!(s.avg_fps, Some(120.0));
        assert_eq!((s.min_fps, s.max_fps), (Some(100.0), Some(140.0)));
        assert_eq!(s.p1_low_fps, Some(100.0));
        assert_eq!(s.sample_count, 6);
        assert_eq!(s.peak_cpu_pct, Some(30.0));
        assert_eq!(s.vram_total_mb, Some(8188.0));

        // Long sessions use 30-second buckets.
        let mut t2 = Track::open(&db, "a1".into(), 1000, 2);
        t2.add(1000 + LONG_AFTER + 7, &sample(Some(60.0), 10.0));
        t2.flush(&db, true).unwrap();
        let last = timeline(&db, "a1").unwrap().pop().unwrap();
        assert_eq!((last.offset_sec, last.bucket_secs), (LONG_AFTER, 30));
        // Reopen continued the running summary.
        let s = load_summary(&db, "a1").unwrap().unwrap();
        assert_eq!(s.fps_sample_count, 6);
        assert_eq!(s.min_fps, Some(60.0));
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
