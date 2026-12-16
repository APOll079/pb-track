//! MangoHud CSV logs: parsing, live tailing, post-session ingestion into SQLite,
//! safe cleanup and a MangoHud.conf helper.
//!
//! A MangoHud log looks like:
//!
//! ```text
//! os,cpu,gpu,ram,kernel,driver,cpuscheduler
//! Arch Linux,AMD Ryzen 7 …,NVIDIA GeForce …,32 GB,6.12.1-arch1-1,NVIDIA 565.77,
//! fps,frametime,cpu_load,cpu_power,gpu_load,cpu_temp,gpu_temp,gpu_core_clock,…,elapsed
//! 143.2,6.98,21,45.1,97,61,70,2715,10251,6.1,160,14.2,0,5.3,1234567
//! ```
//!
//! plus a `<same name>_summary.csv` written when logging stops. Column order and
//! units differ between MangoHud versions, so everything is found by header name
//! and units are normalised (memory → MB, frame time → ms).

use anyhow::{Context, Result};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use crate::config::{Config, MangohudConfig};
use crate::db::Db;

pub const FPS_MAX: f64 = 2000.0;
/// A log counts as being written if it changed this recently.
pub const ACTIVE_FOR: Duration = Duration::from_secs(5);
/// A log is ingested only once it has been quiet this long.
const QUIET_SECS: i64 = 60;

// ------------------------------------------------------------------ parsing

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cols {
    pub fps: Option<usize>,
    pub frametime: Option<usize>,
    pub cpu_load: Option<usize>,
    pub cpu_mhz: Option<usize>,
    pub cpu_temp: Option<usize>,
    pub cpu_power: Option<usize>,
    pub gpu_load: Option<usize>,
    pub gpu_core_clock: Option<usize>,
    pub gpu_mem_clock: Option<usize>,
    pub gpu_temp: Option<usize>,
    pub gpu_power: Option<usize>,
    pub process_rss: Option<usize>,
    pub ram_used: Option<usize>,
    pub gpu_vram_used: Option<usize>,
    pub elapsed: Option<usize>,
}

/// Column indexes from the data header line. None if this is not that line.
pub fn parse_header(line: &str) -> Option<Cols> {
    let cols: Vec<String> = line.split(',').map(|c| c.trim().to_ascii_lowercase()).collect();
    let pos = |names: &[&str]| cols.iter().position(|c| names.contains(&c.as_str()));
    let c = Cols {
        fps: pos(&["fps"]),
        frametime: pos(&["frametime", "frametime_ms", "frame_time"]),
        cpu_load: pos(&["cpu_load"]),
        cpu_mhz: pos(&["cpu_mhz", "cpu_clock", "cpu_freq"]),
        cpu_temp: pos(&["cpu_temp"]),
        cpu_power: pos(&["cpu_power"]),
        gpu_load: pos(&["gpu_load"]),
        gpu_core_clock: pos(&["gpu_core_clock", "gpu_clock"]),
        gpu_mem_clock: pos(&["gpu_mem_clock"]),
        gpu_temp: pos(&["gpu_temp"]),
        gpu_power: pos(&["gpu_power"]),
        process_rss: pos(&["process_rss", "proc_rss"]),
        ram_used: pos(&["ram_used", "ram"]).filter(|_| cols.iter().any(|c| c == "fps" || c == "frametime")),
        gpu_vram_used: pos(&["gpu_vram_used", "vram_used", "vram"]),
        elapsed: pos(&["elapsed"]),
    };
    (c.fps.is_some() || c.frametime.is_some()).then_some(c)
}

/// One data row, units normalised.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    pub fps: Option<f64>,
    pub ft_ms: Option<f64>,
    pub cpu_pct: Option<f64>,
    pub cpu_mhz: Option<f64>,
    pub cpu_temp: Option<f64>,
    pub cpu_w: Option<f64>,
    pub gpu_pct: Option<f64>,
    pub gpu_mhz: Option<f64>,
    pub gpu_mem_mhz: Option<f64>,
    pub gpu_temp: Option<f64>,
    pub gpu_w: Option<f64>,
    pub rss_mb: Option<f64>,
    pub ram_used_mb: Option<f64>,
    pub vram_mb: Option<f64>,
    /// Raw elapsed value (unit unknown; see `elapsed_unit`).
    pub elapsed: Option<f64>,
}

/// GiB values (MangoHud's unit for memory) become MB; values that already look like MB stay.
fn mem_mb(v: f64) -> f64 {
    if v < 512.0 { v * 1024.0 } else { v }
}

pub fn parse_row(line: &str, c: &Cols) -> Option<Row> {
    let f: Vec<&str> = line.split(',').collect();
    let g = |i: Option<usize>| -> Option<f64> { i.and_then(|i| f.get(i)?.trim().parse::<f64>().ok()).filter(|v| v.is_finite()) };
    let pos = |i: Option<usize>| g(i).filter(|v| *v > 0.0);
    let mut fps = pos(c.fps);
    let mut ft = pos(c.frametime);
    // Frame time unit: ms in current MangoHud, µs / ns in some builds.
    if let (Some(f), Some(t)) = (fps, ft) {
        let ratio = f * t;
        if ratio > 500_000.0 * 1000.0 {
            ft = Some(t / 1e6);
        } else if ratio > 500_000.0 {
            ft = Some(t / 1000.0);
        }
    } else if let Some(t) = ft {
        if t > 100_000.0 {
            ft = Some(t / 1000.0);
        }
    }
    if fps.is_none() {
        fps = ft.map(|ms| 1000.0 / ms);
    }
    if ft.is_none() {
        ft = fps.map(|f| 1000.0 / f);
    }
    let fps = fps.filter(|f| *f < FPS_MAX);
    if fps.is_none() && c.fps.is_some() && c.frametime.is_some() {
        // Not a data row (blank, garbage or another header).
        if g(c.fps).is_none() && g(c.frametime).is_none() {
            return None;
        }
    }
    if g(c.fps).is_none() && g(c.frametime).is_none() {
        return None;
    }
    Some(Row {
        fps,
        ft_ms: ft,
        cpu_pct: g(c.cpu_load).filter(|v| (0.0..=100.0).contains(v)),
        cpu_mhz: pos(c.cpu_mhz),
        cpu_temp: pos(c.cpu_temp).filter(|v| *v < 150.0),
        cpu_w: pos(c.cpu_power).filter(|v| *v < 2000.0),
        gpu_pct: g(c.gpu_load).filter(|v| (0.0..=100.0).contains(v)),
        gpu_mhz: pos(c.gpu_core_clock),
        gpu_mem_mhz: pos(c.gpu_mem_clock),
        gpu_temp: pos(c.gpu_temp).filter(|v| *v < 150.0),
        gpu_w: pos(c.gpu_power).filter(|v| *v < 2000.0),
        rss_mb: pos(c.process_rss).map(mem_mb),
        ram_used_mb: pos(c.ram_used).map(mem_mb),
        vram_mb: pos(c.gpu_vram_used).map(mem_mb),
        elapsed: g(c.elapsed),
    })
}

/// Seconds per raw `elapsed` unit, from the typical step between rows
/// (MangoHud logs every 10 ms … 10 s).
pub fn elapsed_unit(step: f64) -> f64 {
    if step >= 5e6 {
        1e-9
    } else if step >= 5e3 {
        1e-6
    } else if step >= 5.0 {
        1e-3
    } else {
        1.0
    }
}

/// The system line above the header: os, cpu, gpu, ram, kernel, driver.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SysInfo {
    pub cpu: Option<String>,
    pub gpu: Option<String>,
    pub kernel: Option<String>,
    pub driver: Option<String>,
}

pub fn parse_sysinfo(header: &str, values: &str) -> Option<SysInfo> {
    let h: Vec<String> = header.split(',').map(|c| c.trim().to_ascii_lowercase()).collect();
    if !(h.iter().any(|c| c == "os") && h.iter().any(|c| c == "kernel")) {
        return None;
    }
    let v: Vec<&str> = values.split(',').collect();
    let get = |n: &str| {
        h.iter()
            .position(|c| c == n)
            .and_then(|i| v.get(i))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    Some(SysInfo { cpu: get("cpu"), gpu: get("gpu"), kernel: get("kernel"), driver: get("driver") })
}

/// Loading-screen and edge filtering.
#[derive(Debug, Clone, Copy)]
pub struct Filter {
    pub enabled: bool,
    pub min_fps: f64,
    pub max_ft_ms: f64,
    pub trim_secs: f64,
    /// Clamp Roblox / Sober logs to their frame cap (`[mangohud] roblox_fps_clamp`).
    pub clamp_roblox: bool,
}

impl Filter {
    pub fn from(m: &MangohudConfig) -> Filter {
        Filter { enabled: m.filter_loading, min_fps: m.min_fps, max_ft_ms: m.max_frametime_ms, trim_secs: m.trim_secs, clamp_roblox: m.roblox_fps_clamp }
    }
    /// Is this row a loading stall?
    pub fn stall(&self, r: &Row) -> bool {
        self.enabled && (r.fps.is_some_and(|f| f < self.min_fps) || r.ft_ms.is_some_and(|t| t > self.max_ft_ms))
    }
}

/// `<Name>_summary.csv`: (1% low, 0.1% low, avg) as MangoHud computed them.
pub fn parse_summary(text: &str) -> Option<(Option<f64>, Option<f64>, Option<f64>)> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let h: Vec<String> = lines.next()?.split(',').map(|c| c.trim().to_ascii_lowercase()).collect();
    let v: Vec<f64> = lines.next()?.split(',').map(|x| x.trim().parse::<f64>().unwrap_or(f64::NAN)).collect();
    let find = |pred: &dyn Fn(&str) -> bool| {
        h.iter().position(|c| pred(c)).and_then(|i| v.get(i).copied()).filter(|x| x.is_finite() && *x > 0.0)
    };
    let p01 = find(&|c| c.starts_with("0.1%") && c.contains("fps"));
    let p1 = find(&|c| c.starts_with("1%") && c.contains("fps"));
    let avg = find(&|c| (c.starts_with("average") || c.starts_with("avg")) && c.contains("fps"));
    (p01.is_some() || p1.is_some() || avg.is_some()).then_some((p1, p01, avg))
}

// ------------------------------------------------------------------ histograms

/// Fixed-bin histogram for percentiles in O(1) memory per session.
#[derive(Debug, Clone)]
pub struct Hist {
    bins: Vec<u32>,
    step: f64,
    n: u64,
}

impl Hist {
    pub fn new(max: f64, step: f64) -> Hist {
        Hist { bins: vec![0; (max / step) as usize + 1], step, n: 0 }
    }
    pub fn add(&mut self, v: f64, w: u32) {
        if !v.is_finite() || v < 0.0 || w == 0 {
            return;
        }
        let i = ((v / self.step).round() as usize).min(self.bins.len() - 1);
        self.bins[i] = self.bins[i].saturating_add(w);
        self.n += w as u64;
    }
    pub fn count(&self) -> u64 {
        self.n
    }
    fn val(&self, i: usize) -> f64 {
        i as f64 * self.step
    }

    /// A frame-rate limiter (Roblox's 60/144/240 cap, VSync) shows up as a tall
    /// peak at the top of the distribution. Returns that cap when at least 35% of
    /// frames sit within ±2% of one value in the upper half and fewer than 10%
    /// run more than 5% faster. Needs a few dozen frames to say anything.
    pub fn detect_cap(&self) -> Option<f64> {
        if self.n < 30 {
            return None;
        }
        let med = self.q(0.5)?;
        let top = self.q(0.999)?;
        let mut cum = Vec::with_capacity(self.bins.len() + 1);
        cum.push(0u64);
        for &c in &self.bins {
            cum.push(cum.last().unwrap() + c as u64);
        }
        let idx = |v: f64| ((v / self.step).round().max(0.0) as usize).min(self.bins.len());
        let between = |lo: f64, hi: f64| cum[idx(hi).min(self.bins.len() - 1) + 1] - cum[idx(lo)];
        let mut best = (0u64, 0.0f64);
        let mut c = (med * 0.98).floor().max(1.0);
        while c <= top * 1.02 + 1.0 {
            let n = between(c * 0.98, c * 1.02);
            if n > best.0 {
                best = (n, c);
            }
            c += 1.0;
        }
        let (near, c) = best;
        if c < 20.0 || (near as f64) < self.n as f64 * 0.35 {
            return None;
        }
        // The cap is the most common value of the peak (to 0.1 FPS).
        let (lo, hi) = (idx(c * 0.98), idx(c * 1.02).min(self.bins.len() - 1));
        let peak = (lo..=hi).max_by_key(|&i| self.bins[i]).map(|i| self.val(i)).unwrap_or(c);
        let above = self.n - cum[idx(peak * 1.05).min(self.bins.len() - 1) + 1].min(self.n);
        ((above as f64) < self.n as f64 * 0.10).then_some((peak * 10.0).round() / 10.0)
    }

    /// Mean with every value above `cap` counted as `cap`.
    pub fn mean_clamped(&self, cap: f64) -> Option<f64> {
        (self.n > 0).then(|| {
            let s: f64 = self.bins.iter().enumerate().map(|(i, &c)| self.val(i).min(cap) * c as f64).sum();
            s / self.n as f64
        })
    }

    /// Mean and quantile of the values at or below `limit` only.
    fn below(&self, limit: f64) -> Hist {
        let mut h = Hist { bins: vec![0; self.bins.len()], step: self.step, n: 0 };
        for (i, &c) in self.bins.iter().enumerate() {
            if self.val(i) <= limit && c > 0 {
                h.bins[i] = c;
                h.n += c as u64;
            }
        }
        h
    }

    /// FPS statistics that brief unthrottled bursts cannot inflate (used for
    /// Roblox / Sober, which renders far past its cap in menus and while loading):
    /// - with a frame cap, values above it count as the cap;
    /// - without one, a thin tail (< 5% of frames) faster than 3× the median is dropped.
    ///
    /// Returns (avg, median, high = p99, max), or None when nothing needs correcting.
    pub fn robust_fps(&self) -> Option<(f64, f64, f64, f64)> {
        if let Some(cap) = self.detect_cap() {
            let max = self.q(1.0)?;
            if max <= cap * 1.02 {
                return None; // no bursts
            }
            return Some((
                r1(self.mean_clamped(cap)?),
                r1(self.q(0.5)?.min(cap)),
                r1(self.q(0.99)?.min(cap)),
                r1(cap),
            ));
        }
        if self.n < 30 {
            return None;
        }
        let limit = self.q(0.5)? * 3.0;
        let kept = self.below(limit);
        let dropped = self.n - kept.n;
        if dropped == 0 || (dropped as f64) >= self.n as f64 * 0.05 {
            return None;
        }
        Some((r1(kept.mean_clamped(f64::MAX)?), r1(kept.q(0.5)?), r1(kept.q(0.99)?), r1(kept.q(1.0)?)))
    }

    /// Value at quantile q (0..1).
    pub fn q(&self, q: f64) -> Option<f64> {
        if self.n == 0 {
            return None;
        }
        let want = ((self.n as f64) * q).ceil().max(1.0) as u64;
        let mut acc = 0u64;
        for (i, &c) in self.bins.iter().enumerate() {
            acc += c as u64;
            if acc >= want {
                return Some((i as f64 * self.step * 100.0).round() / 100.0);
            }
        }
        None
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Stat {
    pub sum: f64,
    pub n: f64,
    pub max: Option<f64>,
}

impl Stat {
    pub fn add(&mut self, v: Option<f64>) {
        if let Some(v) = v {
            self.sum += v;
            self.n += 1.0;
            self.max = Some(self.max.map_or(v, |m| m.max(v)));
        }
    }
    pub fn avg(&self) -> Option<f64> {
        (self.n > 0.0).then(|| r1(self.sum / self.n))
    }
}

pub fn r1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

// ------------------------------------------------------------------ whole-file statistics

/// Statistics of one finished log (stored as JSON in `mango_files.stats`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FileStats {
    pub rows: u64,
    pub used_rows: u64,
    pub stall_rows: u64,
    pub duration_secs: f64,
    pub avg_fps: Option<f64>,
    pub median_fps: Option<f64>,
    pub high_fps: Option<f64>,
    pub min_fps: Option<f64>,
    pub max_fps: Option<f64>,
    pub p1_low_fps: Option<f64>,
    pub p01_low_fps: Option<f64>,
    pub lows_from_summary: bool,
    pub frametime_avg_ms: Option<f64>,
    pub frametime_p99_ms: Option<f64>,
    /// name → (avg, peak) for cpu_pct, cpu_mhz, cpu_temp, cpu_w, gpu_pct, gpu_mhz,
    /// gpu_mem_mhz, gpu_temp, gpu_w, ram_mb (game RSS), sys_ram_mb, vram_mb.
    pub hw: std::collections::BTreeMap<String, (f64, f64)>,
    pub sys: Option<SysInfo>,
}

const HW_ROW: &[&str] = &[
    "cpu_pct", "cpu_mhz", "cpu_temp", "cpu_w", "gpu_pct", "gpu_mhz", "gpu_mem_mhz", "gpu_temp", "gpu_w", "ram_mb", "sys_ram_mb",
    "vram_mb",
];

fn row_hw(r: &Row) -> [Option<f64>; 12] {
    [
        r.cpu_pct, r.cpu_mhz, r.cpu_temp, r.cpu_w, r.gpu_pct, r.gpu_mhz, r.gpu_mem_mhz, r.gpu_temp, r.gpu_w, r.rss_mb, r.ram_used_mb,
        r.vram_mb,
    ]
}

/// Read a whole log: filter stalls and trim the edges, then compute statistics.
/// Rows are streamed; memory use does not depend on the log's length.
#[cfg(test)]
pub fn analyze(text_reader: impl BufRead, f: &Filter) -> FileStats {
    analyze_window(text_reader, f, None)
}

/// Like `analyze`, restricted to rows whose time since the log's first row is
/// inside `window` (seconds), e.g. the part of a log played on one server.
/// Edge trimming still applies to the log's own start and end only.
#[cfg(test)]
pub fn analyze_window(text_reader: impl BufRead, f: &Filter, window: Option<(f64, f64)>) -> FileStats {
    analyze_opts(text_reader, f, window, false)
}

/// `analyze_window`, optionally with frame-cap / burst clamping (`Hist::robust_fps`)
/// for games like Roblox whose logs contain unthrottled menu and loading bursts.
pub fn analyze_opts(text_reader: impl BufRead, f: &Filter, window: Option<(f64, f64)>, clamp: bool) -> FileStats {
    // Pass 1 needs the log's total duration to trim the end, so rows are kept
    // as compact (t, fps, ft) triples plus running hardware sums (hardware is not trimmed).
    let mut cols: Option<Cols> = None;
    let mut prev_line: Option<String> = None;
    let mut sys = None;
    let mut frames: Vec<(f32, f32, f32)> = Vec::new();
    let mut hw = [Stat::default(); 12];
    // With a window, hardware is kept per row and summed once times are known.
    let mut hw_rows: Vec<[f32; 12]> = Vec::new();
    let mut el: Vec<f64> = Vec::new();
    let mut rows = 0u64;
    let mut t_ft = 0.0f64;
    for line in text_reader.lines().map_while(|l| l.ok()) {
        if let Some(c) = parse_header(&line) {
            cols = Some(c);
            continue;
        }
        let Some(c) = cols.as_ref() else {
            if let Some(p) = &prev_line {
                if sys.is_none() {
                    sys = parse_sysinfo(p, &line);
                }
            }
            prev_line = Some(line);
            continue;
        };
        let Some(r) = parse_row(&line, c) else { continue };
        rows += 1;
        if window.is_some() {
            hw_rows.push(row_hw(&r).map(|v| v.map(|x| x as f32).unwrap_or(f32::NAN)));
        } else {
            for (i, v) in row_hw(&r).into_iter().enumerate() {
                hw[i].add(v);
            }
        }
        if let Some(e) = r.elapsed {
            el.push(e);
        }
        t_ft += r.ft_ms.unwrap_or(0.0) / 1000.0;
        frames.push((r.elapsed.map(|e| e as f32).unwrap_or(f32::NAN), r.fps.unwrap_or(0.0) as f32, r.ft_ms.unwrap_or(0.0) as f32));
    }
    // Time of each row in seconds since the first one.
    let times: Vec<f64> = if el.len() == frames.len() && el.len() >= 2 {
        let mut steps: Vec<f64> = el.windows(2).map(|w| w[1] - w[0]).filter(|d| *d > 0.0).collect();
        steps.sort_by(|a, b| a.total_cmp(b));
        let unit = elapsed_unit(steps.get(steps.len() / 2).copied().unwrap_or(1.0));
        el.iter().map(|e| (e - el[0]) * unit).collect()
    } else {
        // No elapsed column: rows are evenly spaced over the summed frame times.
        let n = frames.len().max(1) as f64;
        let per = if rows > 0 { (t_ft / n).max(0.0) } else { 0.0 };
        (0..frames.len()).map(|i| i as f64 * per).collect()
    };
    let dur = times.last().copied().unwrap_or(0.0);
    let in_window = |t: f64| window.is_none_or(|(a, b)| t >= a && t <= b);
    let mut win_rows = 0u64;
    if window.is_some() {
        for (i, h) in hw_rows.iter().enumerate() {
            if in_window(times[i]) {
                win_rows += 1;
                for (j, v) in h.iter().enumerate() {
                    hw[j].add((!v.is_nan()).then_some(*v as f64));
                }
            }
        }
    }
    let mut fps_h = Hist::new(FPS_MAX, 0.1);
    let mut ft_h = Hist::new(1000.0, 0.05);
    let mut fps = Stat::default();
    let mut ft = Stat::default();
    let mut min: Option<f64> = None;
    let mut stalls = 0;
    for (i, (_, fp, fm)) in frames.iter().enumerate() {
        let t = times[i];
        if t < f.trim_secs || t > dur - f.trim_secs || !in_window(t) {
            continue;
        }
        let r = Row { fps: (*fp > 0.0).then_some(*fp as f64), ft_ms: (*fm > 0.0).then_some(*fm as f64), ..Default::default() };
        if f.stall(&r) {
            stalls += 1;
            continue;
        }
        if let Some(v) = r.fps {
            fps.add(Some(v));
            fps_h.add(v, 1);
            min = Some(min.map_or(v, |m| m.min(v)));
        }
        if let Some(v) = r.ft_ms {
            ft.add(Some(v));
            ft_h.add(v, 1);
        }
    }
    let span = match window {
        Some((a, b)) => (b.min(dur) - a.max(0.0)).max(0.0),
        None => dur,
    };
    let mut out = FileStats {
        rows: if window.is_some() { win_rows } else { rows },
        used_rows: fps_h.count(),
        stall_rows: stalls,
        duration_secs: r1(span),
        avg_fps: fps.avg(),
        median_fps: fps_h.q(0.5).map(r1),
        high_fps: fps_h.q(0.99).map(r1),
        min_fps: min.map(r1),
        max_fps: fps.max.map(r1),
        p1_low_fps: fps_h.q(0.01).map(r1),
        p01_low_fps: fps_h.q(0.001).map(r1),
        lows_from_summary: false,
        frametime_avg_ms: ft.avg().map(|v| (v * 100.0).round() / 100.0),
        frametime_p99_ms: ft_h.q(0.99),
        hw: Default::default(),
        sys,
    };
    for (i, name) in HW_ROW.iter().enumerate() {
        if let (Some(a), Some(m)) = (hw[i].avg(), hw[i].max) {
            out.hw.insert(name.to_string(), (a, r1(m)));
        }
    }
    if clamp {
        clamp_stats(&mut out, &fps_h);
    }
    out
}

/// Frames a Roblox log needs before its averages are trusted over live sampling.
/// Every data row of a log with its time in seconds since the first row: no
/// stall filter, no edge trim, no clamping (the dashboard's "Unfiltered" view).
pub fn raw_rows(text_reader: impl BufRead) -> Vec<(f64, Row)> {
    let mut cols: Option<Cols> = None;
    let mut rows: Vec<Row> = Vec::new();
    for line in text_reader.lines().map_while(|l| l.ok()) {
        if let Some(c) = parse_header(&line) {
            cols = Some(c);
            continue;
        }
        if let Some(r) = cols.as_ref().and_then(|c| parse_row(&line, c)) {
            rows.push(r);
        }
    }
    let el: Vec<f64> = rows.iter().filter_map(|r| r.elapsed).collect();
    let times: Vec<f64> = if el.len() == rows.len() && el.len() >= 2 {
        let mut steps: Vec<f64> = el.windows(2).map(|w| w[1] - w[0]).filter(|d| *d > 0.0).collect();
        steps.sort_by(|a, b| a.total_cmp(b));
        let unit = elapsed_unit(steps.get(steps.len() / 2).copied().unwrap_or(1.0));
        el.iter().map(|e| (e - el[0]) * unit).collect()
    } else {
        // No elapsed column: rows follow each other by their frame times.
        let mut t = 0.0;
        rows.iter().map(|r| { let at = t; t += r.ft_ms.unwrap_or(0.0) / 1000.0; at }).collect()
    };
    times.into_iter().zip(rows).collect()
}

/// Most points an unfiltered timeline returns (buckets widen past this).
pub const UNFILTERED_POINTS: i64 = 4000;

/// A session's timeline straight from its MangoHud logs still on disk, in
/// 1 s buckets (wider for long sessions): every row, loading stalls and menu
/// bursts included. Adds per-bucket `fps_min` and `frametime_max_ms`.
/// None when no log of the session is left.
pub fn unfiltered_timeline(db: &Db, sid: &str, start: i64, end: i64) -> Result<Option<(Vec<serde_json::Value>, u64, usize)>> {
    let files: Vec<(PathBuf, i64)> = db
        .mango_paths_for(sid)?
        .into_iter()
        .filter_map(|(p, s)| Some((PathBuf::from(p), s?)))
        .filter(|(p, _)| p.is_file())
        .collect();
    if files.is_empty() || end <= start {
        return Ok(None);
    }
    let bucket = ((end - start) as f64 / UNFILTERED_POINTS as f64).ceil().max(1.0) as i64;
    const N: usize = 13; // fps, ft, cpu, gpu, rss, vram, cpu_mhz, cpu_temp, cpu_w, gpu_mhz, gpu_mem_mhz, gpu_temp, gpu_w
    let mut acc: BTreeMap<i64, ([f64; N], [u32; N], f64, f64)> = BTreeMap::new();
    let mut rows = 0u64;
    for (path, file_start) in &files {
        let Ok(f) = std::fs::File::open(path) else { continue };
        for (t, r) in raw_rows(std::io::BufReader::new(f)) {
            let at = *file_start as f64 + t;
            if at < start as f64 || at > end as f64 {
                continue;
            }
            rows += 1;
            let b = ((at - start as f64) as i64 / bucket) * bucket;
            let e = acc.entry(b).or_insert(([0.0; N], [0; N], f64::INFINITY, 0.0));
            let vals = [r.fps, r.ft_ms, r.cpu_pct, r.gpu_pct, r.rss_mb, r.vram_mb, r.cpu_mhz, r.cpu_temp, r.cpu_w, r.gpu_mhz, r.gpu_mem_mhz, r.gpu_temp, r.gpu_w];
            for (i, v) in vals.iter().enumerate() {
                if let Some(v) = v {
                    e.0[i] += v;
                    e.1[i] += 1;
                }
            }
            if let Some(f) = r.fps {
                e.2 = e.2.min(f);
            }
            if let Some(ft) = r.ft_ms {
                e.3 = e.3.max(ft);
            }
        }
    }
    if rows == 0 {
        return Ok(None);
    }
    let out = acc
        .into_iter()
        .map(|(off, (sum, n, fmin, ftmax))| {
            let avg = |i: usize| (n[i] > 0).then(|| r1(sum[i] / n[i] as f64));
            serde_json::json!({
                "offset_sec": off, "bucket_secs": bucket,
                "fps": avg(0), "frametime_ms": avg(1), "cpu_pct": avg(2), "gpu_pct": avg(3),
                "ram_mb": avg(4), "vram_mb": avg(5), "cpu_mhz": avg(6), "cpu_temp": avg(7), "cpu_w": avg(8),
                "gpu_mhz": avg(9), "gpu_mem_mhz": avg(10), "gpu_temp": avg(11), "gpu_w": avg(12),
                "fps_min": fmin.is_finite().then(|| r1(fmin)), "frametime_max_ms": (ftmax > 0.0).then(|| r1(ftmax)),
            })
        })
        .collect();
    Ok(Some((out, rows, files.len())))
}

pub const MIN_CLAMPED_ROWS: u64 = 50;

/// Apply `Hist::robust_fps` to a log's statistics. Too few frames to judge
/// (a log that barely overlaps, or a few loading seconds) keep no FPS averages,
/// so live sampling's values are not overwritten by a handful of rows.
fn clamp_stats(out: &mut FileStats, fps_h: &Hist) {
    if fps_h.count() < MIN_CLAMPED_ROWS {
        out.avg_fps = None;
        out.median_fps = None;
        out.high_fps = None;
        out.max_fps = None;
        return;
    }
    if let Some((avg, med, high, max)) = fps_h.robust_fps() {
        out.avg_fps = Some(avg);
        out.median_fps = Some(med);
        out.high_fps = Some(high);
        out.max_fps = Some(max);
    }
}

/// Logs written by Sober / Roblox get frame-cap clamping.
pub fn is_roblox_log(file_stem: &str) -> bool {
    extra_stems("roblox").iter().any(|s| stem_matches(file_stem, s))
}

pub fn analyze_file(path: &Path, f: &Filter) -> Result<FileStats> {
    let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
    let mut st = analyze_opts(std::io::BufReader::new(file), f, None, f.clamp_roblox && is_roblox_log(&stem));
    if let Some(sp) = summary_path(path) {
        if let Some((p1, p01, _)) = std::fs::read_to_string(&sp).ok().and_then(|t| parse_summary(&t)) {
            let (a, from_a) = pick_low(p1, st.p1_low_fps, f);
            let (b, from_b) = pick_low(p01, st.p01_low_fps, f);
            st.p1_low_fps = a;
            st.p01_low_fps = b;
            st.lows_from_summary = from_a || from_b;
        }
    }
    Ok(st)
}

/// MangoHud's summary lows are computed over every frame, loading screens
/// included. With the loading filter on, a summary low below the FPS floor is a
/// loading artefact, so the low computed from the filtered rows is used instead.
fn pick_low(summary: Option<f64>, computed: Option<f64>, f: &Filter) -> (Option<f64>, bool) {
    match summary {
        Some(v) if !(f.enabled && v < f.min_fps && computed.is_some()) => (Some(r1(v)), true),
        _ => (computed, false),
    }
}

/// Log-name stems a game's MangoHud logs use besides its executable's own:
/// MangoHud names logs after the process, so Minecraft's are `java_*.csv`.
pub fn extra_stems(key: &str) -> &'static [&'static str] {
    if key == "roblox" {
        &["sober", "roblox"]
    } else if key == crate::procscan::MINECRAFT_KEY || key.starts_with("mc:") {
        &["java", "minecraft"]
    } else {
        &[]
    }
}

/// The `_summary.csv` that belongs to a log, if it exists.
pub fn summary_path(log: &Path) -> Option<PathBuf> {
    let stem = log.file_stem()?.to_str()?;
    let p = log.with_file_name(format!("{stem}_summary.csv"));
    p.is_file().then_some(p)
}

pub fn is_summary(p: &Path) -> bool {
    p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.to_ascii_lowercase().ends_with("_summary"))
}

/// Does a log named `file_stem` (lowercase) belong to an executable stem?
/// MangoHud names logs `<ExeBaseName>_<date>_<time>.csv`.
pub fn stem_matches(file_stem: &str, exe_stem: &str) -> bool {
    !exe_stem.is_empty()
        && file_stem.starts_with(exe_stem)
        && matches!(file_stem.as_bytes().get(exe_stem.len()), None | Some(b'_') | Some(b'-') | Some(b' ') | Some(b'.'))
}

/// Start time encoded in a log name ("…_2026-12-14_10-00-00"), local time.
pub fn name_time(file_stem: &str) -> Option<i64> {
    use chrono::TimeZone;
    let s = file_stem.trim_end_matches("_summary");
    if s.len() < 19 {
        return None;
    }
    let tail = &s[s.len() - 19..];
    let dt = chrono::NaiveDateTime::parse_from_str(tail, "%Y-%m-%d_%H-%M-%S").ok()?;
    chrono::Local.from_local_datetime(&dt).earliest().map(|d| d.timestamp())
}

// ------------------------------------------------------------------ live tail

/// Rows read from one log since the previous poll.
pub struct LiveReading {
    pub file_stem: String,
    pub rows: Vec<Row>,
    /// Seconds of log before the first of `rows` (for the leading trim).
    pub log_age_secs: f64,
    pub sys: Option<SysInfo>,
}

struct TailFile {
    offset: u64,
    cols: Option<Cols>,
    prev_line: Option<String>,
    sys: Option<SysInfo>,
    partial: String,
    first_elapsed: Option<f64>,
    unit: Option<f64>,
    last_elapsed: Option<f64>,
    opened: Instant,
    new_file: bool,
}

pub struct MangoTail {
    dirs: Vec<PathBuf>,
    files: HashMap<PathBuf, TailFile>,
    last_scan: Option<Instant>,
}

impl MangoTail {
    pub fn new(dirs: Vec<PathBuf>) -> MangoTail {
        MangoTail { dirs, files: HashMap::new(), last_scan: None }
    }

    pub fn set_dirs(&mut self, dirs: Vec<PathBuf>) {
        if dirs != self.dirs {
            self.dirs = dirs;
            self.files.clear();
            self.last_scan = None;
        }
    }

    fn active(&self) -> Vec<(PathBuf, u64)> {
        let mut v = Vec::new();
        for d in &self.dirs {
            let Ok(rd) = std::fs::read_dir(d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().and_then(|x| x.to_str()) != Some("csv") || is_summary(&p) {
                    continue;
                }
                let Ok(m) = e.metadata() else { continue };
                let fresh = m.modified().ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a <= ACTIVE_FOR);
                if fresh {
                    v.push((p, m.len()));
                }
            }
        }
        v
    }

    /// New rows from every log being written right now.
    pub fn poll(&mut self) -> Vec<LiveReading> {
        if self.dirs.is_empty() {
            return Vec::new();
        }
        let rescan = self.last_scan.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) || self.files.is_empty();
        if rescan {
            self.last_scan = Some(Instant::now());
            let act = self.active();
            self.files.retain(|p, _| act.iter().any(|(a, _)| a == p));
            for (p, size) in act {
                self.files.entry(p.clone()).or_insert_with(|| {
                    // Read the headers, then start at the end: old rows don't count live.
                    let mut t = TailFile {
                        offset: 0,
                        cols: None,
                        prev_line: None,
                        sys: None,
                        partial: String::new(),
                        first_elapsed: None,
                        unit: None,
                        last_elapsed: None,
                        opened: Instant::now(),
                        new_file: size < 64 * 1024,
                    };
                    read_headers(&p, &mut t);
                    if !t.new_file {
                        t.offset = size;
                    }
                    t
                });
            }
        }
        let mut out = Vec::new();
        for (p, t) in self.files.iter_mut() {
            let fresh = std::fs::metadata(p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|m| m.elapsed().ok())
                .is_some_and(|a| a <= ACTIVE_FOR);
            let rows = read_new_rows(p, t);
            if !fresh || rows.is_empty() {
                continue;
            }
            let age = match (t.first_elapsed, t.unit, rows[0].elapsed) {
                (Some(f), Some(u), Some(e)) => (e - f) * u,
                _ if t.new_file => t.opened.elapsed().as_secs_f64(),
                _ => 1e9, // joined an old log: well past the leading trim
            };
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
            out.push(LiveReading { file_stem: stem, rows, log_age_secs: age, sys: t.sys.clone() });
        }
        out
    }
}

fn read_headers(p: &Path, t: &mut TailFile) {
    let Ok(file) = std::fs::File::open(p) else { return };
    let mut prev: Option<String> = None;
    for line in std::io::BufReader::new(file).lines().take(16).map_while(|l| l.ok()) {
        if let Some(c) = parse_header(&line) {
            t.cols = Some(c);
            continue;
        }
        if t.cols.is_some() {
            if let Some(r) = parse_row(&line, t.cols.as_ref().unwrap()) {
                t.first_elapsed = t.first_elapsed.or(r.elapsed);
            }
        } else if let Some(pl) = &prev {
            t.sys = t.sys.take().or_else(|| parse_sysinfo(pl, &line));
        }
        prev = Some(line);
    }
}

fn read_new_rows(p: &Path, t: &mut TailFile) -> Vec<Row> {
    let Ok(mut file) = std::fs::File::open(p) else { return Vec::new() };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if len < t.offset {
        t.offset = 0; // rewritten
        t.partial.clear();
        t.cols = None;
    }
    if file.seek(SeekFrom::Start(t.offset)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    let n = file.take(4 << 20).read_to_end(&mut buf).unwrap_or(0);
    t.offset += n as u64;
    let mut text = std::mem::take(&mut t.partial);
    text.push_str(&String::from_utf8_lossy(&buf));
    let complete = text.ends_with('\n');
    let mut lines: Vec<&str> = text.lines().collect();
    if !complete {
        t.partial = lines.pop().unwrap_or("").to_string();
    }
    let mut out = Vec::new();
    for line in lines {
        if let Some(c) = parse_header(line) {
            t.cols = Some(c);
            continue;
        }
        let Some(c) = t.cols.as_ref() else {
            if let Some(pl) = &t.prev_line {
                t.sys = t.sys.take().or_else(|| parse_sysinfo(pl, line));
            }
            t.prev_line = Some(line.to_string());
            continue;
        };
        if let Some(r) = parse_row(line, c) {
            if let Some(e) = r.elapsed {
                if t.first_elapsed.is_none() {
                    t.first_elapsed = Some(e);
                }
                if let (Some(prev), None) = (t.last_elapsed, t.unit) {
                    if e > prev {
                        t.unit = Some(elapsed_unit(e - prev));
                    }
                }
                t.last_elapsed = Some(e);
            }
            out.push(r);
        }
    }
    out
}

/// Directories to look for MangoHud CSV logs in.
pub fn dirs(configured: &str) -> Vec<PathBuf> {
    if !configured.trim().is_empty() {
        return configured
            .split(':')
            .filter(|s| !s.trim().is_empty())
            .map(|s| crate::util::expand_tilde(s.trim()))
            .collect();
    }
    let h = crate::util::home_dir();
    vec![h.join("mangohud"), h.join("mangohud_logs"), h.join(".local/share/MangoHud"), h.join("Documents/MangoHud")]
}

// ------------------------------------------------------------------ ingestion

#[derive(Debug, Default, Serialize)]
pub struct IngestReport {
    pub ingested: usize,
    pub unmatched: usize,
    pub waiting: usize,
    pub deleted: usize,
}

fn mtime_secs(m: &std::fs::Metadata) -> i64 {
    m.modified().ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Candidate sessions: (sid, game_key, start, end-or-None, exe stems).
fn candidate_sessions(db: &Db, from: i64, to: i64) -> Result<Vec<(i64, String, i64, Option<i64>)>> {
    let mut st = db.conn.prepare(
        "SELECT id, game_key, started_at, ended_at FROM sessions
         WHERE merged_into IS NULL AND started_at <= ?2 AND COALESCE(ended_at, last_seen) >= ?1",
    )?;
    let rows = st.query_map(params![from, to], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Ingest finished logs: match each to the session it belongs to, store its
/// statistics, and fold every log of a session into that session's summary.
pub fn ingest(db: &Db, cfg: &Config) -> Result<IngestReport> {
    let mut rep = IngestReport::default();
    let filter = Filter::from(&cfg.mangohud);
    let now = crate::util::now();
    let merges: HashMap<String, String> = db.app_merges()?.into_iter().collect();
    let mut stems_cache: HashMap<String, Vec<String>> = HashMap::new();
    let mut touched: Vec<String> = Vec::new();
    for d in dirs(&cfg.telemetry.mangohud_log_dir) {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("csv") || is_summary(&p) {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(&p) else { continue };
            if !meta.is_file() {
                continue;
            }
            let mtime = mtime_secs(&meta);
            if now - mtime < QUIET_SECS {
                rep.waiting += 1;
                continue; // still being written (or just finished)
            }
            let ps = p.to_string_lossy().to_string();
            let known: Option<(String, i64, i64, i64)> = db
                .conn
                .query_row("SELECT status, size, mtime, checked_at FROM mango_files WHERE path = ?1", [&ps], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .optional()?;
            match &known {
                Some((s, size, mt, _)) if (s == "ingested" || s == "deleted") && *size == meta.len() as i64 && *mt == mtime => continue,
                // Unmatched logs are retried for two days (the session may still be open), hourly.
                Some((s, size, mt, checked)) if s == "unmatched" && *size == meta.len() as i64 && *mt == mtime
                    && (now - mtime > 2 * 86400 || now - checked < 3600) => {
                        continue;
                    }
                _ => {}
            }
            let st = match analyze_file(&p, &filter) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("pb-track: {e:#}");
                    continue;
                }
            };
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
            let end = mtime;
            let start = name_time(&stem).filter(|s| *s <= end).unwrap_or(end - st.duration_secs.round() as i64);
            // The session of a game whose executable names this log, overlapping it the most.
            let mut best: Option<(i64, i64, bool, String)> = None; // id, overlap, open, game
            let roblox_log = is_roblox_log(&stem);
            for (id, key, s0, s1) in candidate_sessions(db, start - 120, end + 120)? {
                let canon = merges.get(&key).cloned().unwrap_or(key.clone());
                let stems = match stems_cache.get(&canon) {
                    Some(v) => v.clone(),
                    None => {
                        let mut v = db.exe_stems(&canon)?;
                        for x in extra_stems(&canon) {
                            if !v.iter().any(|y| y == x) {
                                v.push(x.to_string());
                            }
                        }
                        stems_cache.insert(canon.clone(), v.clone());
                        v
                    }
                };
                if !stems.iter().any(|x| stem_matches(&stem, x)) {
                    continue;
                }
                let e1 = s1.unwrap_or(now);
                let real = e1.min(end) - s0.max(start);
                // A Sober log must really overlap its Roblox session (at least 30 s,
                // or a quarter of a short log): a log from an earlier Sober run that
                // ended just before this session began is not this session's.
                if roblox_log && real < 30.min(((end - start) / 4).max(1)) {
                    continue;
                }
                let overlap = real.max(0) + 1;
                if best.as_ref().is_none_or(|b| overlap > b.1) {
                    best = Some((id, overlap, s1.is_none(), canon.clone()));
                }
            }
            let stats_json = serde_json::to_string(&st)?;
            match best {
                Some((_, _, true, _)) => {
                    rep.waiting += 1; // session still running: ingest once it ends
                }
                Some((id, _, false, game)) => {
                    let sid = format!("a{id}");
                    db.conn.execute(
                        "INSERT INTO mango_files(path, session_id, status, size, mtime, rows, started_at, ended_at, driver, kernel, stats, checked_at, ingested_at)
                         VALUES (?1, ?2, 'ingested', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)
                         ON CONFLICT(path) DO UPDATE SET session_id = ?2, status = 'ingested', size = ?3, mtime = ?4, rows = ?5,
                             started_at = ?6, ended_at = ?7, driver = ?8, kernel = ?9, stats = ?10, checked_at = ?11, ingested_at = ?11",
                        params![
                            ps,
                            sid,
                            meta.len() as i64,
                            mtime,
                            st.rows as i64,
                            start,
                            end,
                            st.sys.as_ref().and_then(|s| s.driver.clone()),
                            st.sys.as_ref().and_then(|s| s.kernel.clone()),
                            stats_json,
                            now
                        ],
                    )?;
                    // The part of the log played on each server of this session, and
                    // in each Roblox experience joined while Sober ran.
                    for (ksid, k0, k1) in children(db, id, &game)? {
                        let (w0, w1) = ((k0 - start) as f64, (k1.min(end) - start) as f64);
                        if w1 - w0.max(0.0) < 10.0 {
                            continue;
                        }
                        let file = std::fs::File::open(&p)?;
                        let ss = analyze_opts(std::io::BufReader::new(file), &filter, Some((w0, w1)), roblox_log && filter.clamp_roblox);
                        if ss.rows == 0 {
                            continue;
                        }
                        db.conn.execute(
                            "INSERT INTO mango_slices(path, session_id, stats, driver, kernel) VALUES (?1, ?2, ?3, ?4, ?5)
                             ON CONFLICT(path, session_id) DO UPDATE SET stats = ?3, driver = ?4, kernel = ?5",
                            params![
                                ps,
                                ksid,
                                serde_json::to_string(&ss)?,
                                st.sys.as_ref().and_then(|s| s.driver.clone()),
                                st.sys.as_ref().and_then(|s| s.kernel.clone())
                            ],
                        )?;
                        if !touched.contains(&ksid) {
                            touched.push(ksid);
                        }
                    }
                    if !touched.contains(&sid) {
                        touched.push(sid);
                    }
                    rep.ingested += 1;
                }
                None => {
                    db.conn.execute(
                        "INSERT INTO mango_files(path, status, size, mtime, rows, started_at, ended_at, stats, checked_at)
                         VALUES (?1, 'unmatched', ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                         ON CONFLICT(path) DO UPDATE SET status = 'unmatched', size = ?2, mtime = ?3, rows = ?4,
                             started_at = ?5, ended_at = ?6, stats = ?7, checked_at = ?8",
                        params![ps, meta.len() as i64, mtime, st.rows as i64, start, end, stats_json, now],
                    )?;
                    rep.unmatched += 1;
                }
            }
        }
    }
    for sid in touched {
        fold_session(db, &sid)?;
    }
    Ok(rep)
}

/// Sessions inside a game session, as (session id, start, end): its ended server
/// sessions (`s<id>`) and, for Sober, the ended Roblox experiences (`r<id>`)
/// played while it ran. Each gets its own slice of the game's MangoHud log.
fn children(db: &Db, parent: i64, game: &str) -> Result<Vec<(String, i64, i64)>> {
    let mut out: Vec<(String, i64, i64)> = Vec::new();
    let mut st = db.conn.prepare(
        "SELECT id, started_at, COALESCE(ended_at, last_seen) FROM server_sessions WHERE parent_session_id = ?1 AND ended_at IS NOT NULL",
    )?;
    let r = st.query_map([parent], |r| Ok((format!("s{}", r.get::<_, i64>(0)?), r.get(1)?, r.get(2)?)))?;
    out.extend(r.collect::<std::result::Result<Vec<_>, _>>()?);
    if game == "roblox" {
        let mut st = db.conn.prepare(
            "SELECT rs.id, MAX(rs.started_at, s.started_at), MIN(rs.ended_at, COALESCE(s.ended_at, s.last_seen))
             FROM roblox_sessions rs JOIN sessions s ON s.id = ?1
             WHERE rs.source = 'live' AND rs.ended_at IS NOT NULL
               AND rs.started_at < COALESCE(s.ended_at, s.last_seen) AND rs.ended_at > s.started_at",
        )?;
        let r = st.query_map([parent], |r| Ok((format!("r{}", r.get::<_, i64>(0)?), r.get(1)?, r.get(2)?)))?;
        out.extend(r.collect::<std::result::Result<Vec<_>, _>>()?);
    }
    Ok(out)
}

/// Combine every ingested log of a session (row-weighted) into its summary and
/// mark it `mango_ingested = 1`. Server sessions (`s<id>`) and Roblox
/// experience sessions (`r<id>`) use their slices of the parent's logs.
pub fn fold_session(db: &Db, sid: &str) -> Result<()> {
    let list: Vec<(String, Option<String>, Option<String>)> = {
        let q = if sid.starts_with('s') || sid.starts_with('r') {
            "SELECT stats, driver, kernel FROM mango_slices WHERE session_id = ?1"
        } else {
            "SELECT stats, driver, kernel FROM mango_files WHERE session_id = ?1 AND status IN ('ingested', 'deleted')"
        };
        let mut st = db.conn.prepare(q)?;
        let r = st.query_map([sid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        r.collect::<std::result::Result<_, _>>()?
    };
    let stats: Vec<FileStats> = list.iter().filter_map(|(s, _, _)| serde_json::from_str(s).ok()).collect();
    if stats.is_empty() {
        return Ok(());
    }
    let w = |s: &FileStats| s.used_rows.max(1) as f64;
    let wavg = |f: &dyn Fn(&FileStats) -> Option<f64>| -> Option<f64> {
        let (mut a, mut n) = (0.0, 0.0);
        for s in &stats {
            if let Some(v) = f(s) {
                a += v * w(s);
                n += w(s);
            }
        }
        (n > 0.0).then(|| r1(a / n))
    };
    let fmax = |f: &dyn Fn(&FileStats) -> Option<f64>| stats.iter().filter_map(f).reduce(f64::max);
    let fmin = |f: &dyn Fn(&FileStats) -> Option<f64>| stats.iter().filter_map(f).reduce(f64::min);
    let hw = |name: &str| -> (Option<f64>, Option<f64>) {
        (wavg(&|s| s.hw.get(name).map(|v| v.0)), fmax(&|s| s.hw.get(name).map(|v| v.1)))
    };
    let used: i64 = stats.iter().map(|s| s.used_rows as i64).sum();
    db.conn.execute(
        "INSERT INTO session_perf(session_id, updated_at, sample_count) VALUES (?1, ?2, 0) ON CONFLICT(session_id) DO NOTHING",
        params![sid, crate::util::now()],
    )?;
    let ft_avg = wavg(&|s| s.frametime_avg_ms).map(|v| (v * 100.0).round() / 100.0);
    db.conn.execute(
        "UPDATE session_perf SET avg_fps = COALESCE(?2, avg_fps), median_fps = COALESCE(?3, median_fps), high_fps = COALESCE(?4, high_fps),
             min_fps = COALESCE(?5, min_fps), max_fps = COALESCE(?6, max_fps), p1_low_fps = COALESCE(?7, p1_low_fps),
             p01_low_fps = ?8, frametime_avg_ms = ?9, frametime_p99_ms = ?10,
             fps_sample_count = MAX(fps_sample_count, ?11), fps_source = 'mangohud', mango_ingested = 1, updated_at = ?12
         WHERE session_id = ?1",
        params![
            sid,
            wavg(&|s| s.avg_fps),
            wavg(&|s| s.median_fps),
            wavg(&|s| s.high_fps),
            fmin(&|s| s.min_fps),
            fmax(&|s| s.max_fps),
            wavg(&|s| s.p1_low_fps),
            wavg(&|s| s.p01_low_fps),
            ft_avg,
            fmax(&|s| s.frametime_p99_ms),
            used,
            crate::util::now()
        ],
    )?;
    // Hardware: the log's values win over system polling where both exist.
    let set = |col: &str, v: Option<f64>| -> Result<()> {
        if v.is_some() {
            db.conn.execute(&format!("UPDATE session_perf SET {col} = ?2 WHERE session_id = ?1"), params![sid, v])?;
        }
        Ok(())
    };
    for m in ["cpu_mhz", "cpu_temp", "cpu_w", "gpu_mhz", "gpu_mem_mhz", "gpu_temp", "gpu_w"] {
        let (a, p) = hw(m);
        set(&format!("avg_{m}"), a)?;
        set(&format!("peak_{m}"), p)?;
    }
    let (a, p) = hw("gpu_pct");
    set("avg_gpu_pct", a)?;
    set("peak_gpu_pct", p)?;
    let (a, p) = hw("ram_mb");
    set("avg_ram_mb", a)?;
    set("peak_ram_mb", p)?;
    let (a, p) = hw("vram_mb");
    set("avg_vram_mb", a)?;
    set("peak_vram_mb", p)?;
    // System RAM %: MangoHud logs used GB, the total comes from this machine.
    if let Some(total) = crate::hw::mem_total_mb() {
        let (a, p) = hw("sys_ram_mb");
        set("avg_sys_ram_pct", a.map(|v| r1(v / total * 100.0)))?;
        set("peak_sys_ram_pct", p.map(|v| r1(v / total * 100.0)))?;
    }
    // Driver / kernel from the log header fill gaps in the session's env tags.
    if let Some((_, drv, ker)) = list.iter().find(|(_, d, k)| d.is_some() || k.is_some()) {
        let gpu = stats.iter().find_map(|s| s.sys.as_ref().and_then(|x| x.gpu.clone()));
        db.conn.execute(
            "INSERT INTO session_env(session_id, gpu_name, gpu_driver, kernel, recorded_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(session_id) DO UPDATE SET gpu_name = COALESCE(gpu_name, ?2), gpu_driver = COALESCE(gpu_driver, ?3),
                 kernel = COALESCE(kernel, ?4)",
            params![sid, gpu, drv, ker, crate::util::now()],
        )?;
    }
    Ok(())
}

// ------------------------------------------------------------------ cleanup

/// Delete CSV logs that are safely in SQLite: ingested into a session that has
/// ended and is marked `mango_ingested = 1`, and older than the retention
/// (never under 24 hours). Unmatched, still-open or unknown files are kept.
pub fn cleanup(db: &Db, cfg: &Config) -> Result<usize> {
    if !cfg.mangohud.auto_cleanup {
        return Ok(0);
    }
    let keep = cfg.mangohud.retention_hours.max(24) as i64 * 3600;
    let now = crate::util::now();
    let allowed: Vec<PathBuf> = dirs(&cfg.telemetry.mangohud_log_dir)
        .into_iter()
        .filter_map(|d| std::fs::canonicalize(d).ok())
        .collect();
    let rows: Vec<(String, String)> = {
        let mut st = db.conn.prepare(
            "SELECT f.path, f.session_id FROM mango_files f
             JOIN session_perf p ON p.session_id = f.session_id
             JOIN sessions s ON 'a' || s.id = f.session_id
             WHERE f.status = 'ingested' AND p.mango_ingested = 1 AND s.ended_at IS NOT NULL",
        )?;
        let r = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        r.collect::<std::result::Result<_, _>>()?
    };
    let mut n = 0;
    for (path, _sid) in rows {
        let p = PathBuf::from(&path);
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            // Already gone (deleted by hand): remember that.
            db.conn.execute("UPDATE mango_files SET status = 'deleted', deleted_at = ?2 WHERE path = ?1", params![path, now])?;
            continue;
        };
        if !meta.is_file() || p.extension().and_then(|x| x.to_str()) != Some("csv") {
            continue;
        }
        let in_dir = p.parent().and_then(|d| std::fs::canonicalize(d).ok()).is_some_and(|d| allowed.contains(&d));
        let (size, mt): (i64, i64) = db.conn.query_row("SELECT size, mtime FROM mango_files WHERE path = ?1", [&path], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let unchanged = size == meta.len() as i64 && mt == mtime_secs(&meta);
        if !in_dir || !unchanged || now - mtime_secs(&meta) < keep {
            continue;
        }
        if std::fs::remove_file(&p).is_ok() {
            if let Some(sp) = summary_path(&p) {
                let _ = std::fs::remove_file(sp);
            }
            db.conn.execute("UPDATE mango_files SET status = 'deleted', deleted_at = ?2 WHERE path = ?1", params![path, now])?;
            n += 1;
        }
    }
    Ok(n)
}

// ------------------------------------------------------------------ MangoHud.conf helper

pub fn conf_path() -> PathBuf {
    crate::util::config_home().join("MangoHud/MangoHud.conf")
}

/// `key=value` settings of a MangoHud.conf (comments ignored; bare keys → "").
pub fn parse_conf(text: &str) -> HashMap<String, String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| match l.split_once('=') {
            Some((k, v)) => (k.trim().to_string(), v.trim().to_string()),
            None => (l.to_string(), String::new()),
        })
        .collect()
}

/// What the helper would set, given the config.
pub fn wanted(cfg: &Config) -> Vec<(String, String)> {
    let folder = dirs(&cfg.telemetry.mangohud_log_dir).into_iter().next().unwrap_or_default();
    let mut v = vec![
        ("output_folder".to_string(), folder.to_string_lossy().to_string()),
        ("log_interval".to_string(), cfg.mangohud.log_interval_ms.to_string()),
        ("autostart_log".to_string(), "1".to_string()),
    ];
    if cfg.mangohud.invisible {
        v.push(("alpha".into(), "0".into()));
        v.push(("background_alpha".into(), "0".into()));
    }
    v
}

pub fn conf_status(cfg: &Config) -> serde_json::Value {
    let p = conf_path();
    let text = std::fs::read_to_string(&p).ok();
    let kv = text.as_deref().map(parse_conf).unwrap_or_default();
    let folder_ok = kv.get("output_folder").is_some_and(|f| {
        let f = crate::util::expand_tilde(f);
        dirs(&cfg.telemetry.mangohud_log_dir).contains(&f)
    });
    let want = wanted(cfg);
    let ok = want.iter().all(|(k, v)| match k.as_str() {
        "output_folder" => folder_ok,
        _ => kv.get(k) == Some(v),
    });
    serde_json::json!({
        "path": p.display().to_string(),
        "exists": text.is_some(),
        "output_folder": kv.get("output_folder"),
        "output_folder_ok": folder_ok,
        "log_interval": kv.get("log_interval"),
        "autostart_log": kv.get("autostart_log"),
        "alpha": kv.get("alpha"),
        "invisible": kv.get("alpha").is_some_and(|a| a.parse::<f64>().ok() == Some(0.0)),
        "configured": ok,
        "wanted": want.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>(),
        "dirs": dirs(&cfg.telemetry.mangohud_log_dir).iter().map(|d| serde_json::json!({
            "path": d.display().to_string(), "exists": d.is_dir(),
        })).collect::<Vec<_>>(),
    })
}

/// Set the logging keys in MangoHud.conf, keeping every other line. The old
/// file is copied to MangoHud.conf.bak-<time> first. Returns the backup path.
pub fn apply_conf(cfg: &Config) -> Result<Option<PathBuf>> {
    let p = conf_path();
    let old = std::fs::read_to_string(&p).ok();
    let want = wanted(cfg);
    let mut lines: Vec<String> = old.as_deref().unwrap_or("").lines().map(str::to_string).collect();
    for (k, v) in &want {
        let line = format!("{k}={v}");
        let pos = lines.iter().position(|l| {
            let t = l.trim();
            !t.starts_with('#') && t.split('=').next().map(str::trim) == Some(k.as_str())
        });
        match pos {
            Some(i) => lines[i] = line,
            None => lines.push(line),
        }
    }
    if !cfg.mangohud.invisible {
        // Turning "invisible" off removes only the exact lines the helper adds.
        lines.retain(|l| !matches!(l.trim(), "alpha=0" | "background_alpha=0"));
    }
    std::fs::create_dir_all(p.parent().unwrap())?;
    for (k, v) in &want {
        if k == "output_folder" {
            std::fs::create_dir_all(v)?;
        }
    }
    let backup = match &old {
        Some(t) => {
            let b = p.with_file_name(format!("MangoHud.conf.bak-{}", chrono::Local::now().format("%Y%m%d-%H%M%S")));
            std::fs::write(&b, t)?;
            Some(b)
        }
        None => None,
    };
    let tmp = p.with_extension("conf.tmp");
    std::fs::write(&tmp, lines.join("\n") + "\n")?;
    std::fs::rename(tmp, &p)?;
    Ok(backup)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "os,cpu,gpu,ram,kernel,driver,cpuscheduler
Arch Linux,AMD Ryzen 7 7800X3D,NVIDIA GeForce RTX 4060 Ti,32 GB,6.12.1-arch1-1,NVIDIA 565.77,
fps,frametime,cpu_load,cpu_power,gpu_load,cpu_temp,gpu_temp,gpu_core_clock,gpu_mem_clock,gpu_vram_used,gpu_power,ram_used,swap_used,process_rss,elapsed
";

    fn log(rows: &[(f64, f64)]) -> String {
        let mut s = LOG.to_string();
        for (i, (fps, ft)) in rows.iter().enumerate() {
            s += &format!("{fps},{ft},20,45.5,95,60,70,2700,9000,6.0,150,14.5,0,5.25,{}\n", i as u64 * 100_000_000);
        }
        s
    }

    #[test]
    fn summary_lows_respect_loading_filter() {
        let on = Filter { enabled: true, min_fps: 10.0, max_ft_ms: 250.0, trim_secs: 0.0, clamp_roblox: true };
        let off = Filter { enabled: false, ..on };
        assert_eq!(pick_low(Some(5.0), Some(98.0), &on), (Some(98.0), false));
        assert_eq!(pick_low(Some(91.24), Some(98.0), &on), (Some(91.2), true));
        assert_eq!(pick_low(Some(5.0), Some(98.0), &off), (Some(5.0), true));
        assert_eq!(pick_low(Some(5.0), None, &on), (Some(5.0), true));
        assert_eq!(pick_low(None, Some(98.0), &on), (Some(98.0), false));
    }

    #[test]
    fn header_row_units() {
        let c = parse_header("fps,frametime,cpu_load,gpu_load,process_rss,gpu_vram_used,elapsed").unwrap();
        assert_eq!((c.fps, c.frametime, c.process_rss), (Some(0), Some(1), Some(4)));
        let r = parse_row("100,10,20,90,5.5,6.25,100000000", &c).unwrap();
        assert_eq!(r.fps, Some(100.0));
        assert_eq!(r.ft_ms, Some(10.0));
        assert_eq!(r.rss_mb, Some(5.5 * 1024.0));
        assert_eq!(r.vram_mb, Some(6400.0));
        // Frame time in microseconds.
        let r = parse_row("100,10000,20,90,5.5,6.25,1", &c).unwrap();
        assert!((r.ft_ms.unwrap() - 10.0).abs() < 1e-9);
        // Only frame time.
        let c2 = parse_header("frametime,cpu_load").unwrap();
        assert_eq!(parse_row("8,10", &c2).unwrap().fps, Some(125.0));
        assert!(parse_header("os,cpu,gpu,ram,kernel,driver").is_none());
        assert_eq!(elapsed_unit(1e8), 1e-9);
        assert_eq!(elapsed_unit(100.0), 1e-3);
        let si = parse_sysinfo("os,cpu,gpu,ram,kernel,driver", "Arch,R7,RTX,32 GB,6.12.1,NVIDIA 565.77").unwrap();
        assert_eq!(si.driver.as_deref(), Some("NVIDIA 565.77"));
        assert_eq!(si.kernel.as_deref(), Some("6.12.1"));
    }

    #[test]
    fn stats_filter_and_trim() {
        // 40 s at 10 rows/s: 5 s loading (5 fps) then steady 100..199 fps.
        let mut rows = Vec::new();
        for i in 0..400 {
            let fps = if i < 50 { 5.0 } else { 100.0 + (i % 100) as f64 };
            rows.push((fps, 1000.0 / fps));
        }
        let f = Filter { enabled: true, min_fps: 10.0, max_ft_ms: 250.0, trim_secs: 10.0, clamp_roblox: true };
        let st = analyze(std::io::Cursor::new(log(&rows)), &f);
        assert_eq!(st.rows, 400);
        assert!((st.duration_secs - 39.9).abs() < 0.01);
        // Rows from 10 s to 29.9 s survive the trim; none is a stall.
        assert_eq!(st.stall_rows, 0);
        assert_eq!(st.used_rows, 200);
        assert_eq!(st.min_fps, Some(100.0));
        assert_eq!(st.median_fps, Some(149.0));
        assert_eq!(st.high_fps, Some(198.0));
        assert_eq!(st.p1_low_fps, Some(100.0));
        assert!(st.frametime_p99_ms.unwrap() > 9.0);
        assert_eq!(st.hw["gpu_temp"], (70.0, 70.0));
        assert_eq!(st.hw["ram_mb"].0, 5376.0);
        assert_eq!(st.sys.as_ref().unwrap().driver.as_deref(), Some("NVIDIA 565.77"));
        // Without trimming the loading rows are filtered as stalls.
        let f0 = Filter { trim_secs: 0.0, ..f };
        let st0 = analyze(std::io::Cursor::new(log(&rows)), &f0);
        assert_eq!(st0.stall_rows, 50);
        assert_eq!(st0.used_rows, 350);
        // Filter off: everything counts.
        let off = Filter { enabled: false, trim_secs: 0.0, ..f };
        assert_eq!(analyze(std::io::Cursor::new(log(&rows)), &off).used_rows, 400);
    }

    #[test]
    fn summary_and_names() {
        let s = "0.1% Min FPS,1% Min FPS,97% Percentile FPS,Average FPS,GPU Load,CPU Load\n41.2,63.5,140,121.7,95,20\n";
        assert_eq!(parse_summary(s), Some((Some(63.5), Some(41.2), Some(121.7))));
        assert!(stem_matches("fortniteclient-win64-shipping_2026-12-14_10-00-00", "fortniteclient-win64-shipping"));
        assert!(!stem_matches("fortniteclient-win64-shipping_2026", "fortnite"));
        assert!(stem_matches("sober_2026-01-01_00-00-00", "sober"));
        assert!(name_time("game_2026-12-14_10-00-00").is_some());
        assert!(name_time("game").is_none());
        assert!(is_summary(Path::new("/x/Game_2026-12-14_10-00-00_summary.csv")));
    }

    #[test]
    fn ingest_java_logs_into_minecraft_and_server_slices() {
        use chrono::TimeZone;
        let db = crate::db::test_db();
        let now = crate::util::now();
        let t0 = now - 7200;
        db.upsert_game("native:minecraft", "Minecraft", "native", "/usr/bin/java", "native", None, t0).unwrap();
        let g = db.start_session("native:minecraft", t0).unwrap();
        let s = db.start_server_session("native:minecraft", "mc:play.example.org", "play.example.org", "minecraft", None, g, t0 + 100).unwrap();
        db.end_server_session(s, t0 + 400, 60).unwrap();
        db.end_session(g, t0 + 600, 60).unwrap();

        let dir = std::env::temp_dir().join(format!("pbt-mc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let name = chrono::Local.timestamp_opt(t0, 0).unwrap().format("java_%Y-%m-%d_%H-%M-%S.csv").to_string();
        let p = dir.join(name);
        let mut text = String::from("fps,frametime,cpu_load,gpu_load,elapsed\n");
        for i in 0..6000 {
            let t = i as f64 / 10.0;
            let fps = if (100.0..=400.0).contains(&t) { 144.0 } else { 60.0 };
            text.push_str(&format!("{fps},{},30,90,{}\n", 1000.0 / fps, (t * 1e9) as i64));
        }
        std::fs::write(&p, text).unwrap();
        let f = std::fs::File::options().write(true).open(&p).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs((t0 + 600) as u64)).unwrap();
        drop(f);

        let mut cfg = Config::default();
        cfg.telemetry.mangohud_log_dir = dir.to_string_lossy().to_string();
        let rep = ingest(&db, &cfg).unwrap();
        assert_eq!(rep.ingested, 1, "java_*.csv matched to the Minecraft session");
        let fps = |sid: String| -> f64 { db.conn.query_row("SELECT avg_fps FROM session_perf WHERE session_id = ?1", [sid], |r| r.get(0)).unwrap() };
        let game = fps(format!("a{g}"));
        let server = fps(format!("s{s}"));
        assert!(game > 80.0 && game < 120.0, "whole session mixes menus and server: {game}");
        assert!((server - 144.0).abs() < 1.0, "server slice only: {server}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn hist(vals: &[(f64, u32)]) -> Hist {
        let mut h = Hist::new(FPS_MAX, 0.1);
        for (v, n) in vals {
            h.add(*v, *n);
        }
        h
    }

    #[test]
    fn roblox_fps_cap_clamps_bursts() {
        // 240 FPS cap, a few unthrottled menu / loading bursts at 900-1400 FPS.
        let h = hist(&[(240.0, 900), (238.0, 60), (180.0, 30), (900.0, 6), (1400.0, 4)]);
        assert_eq!(h.detect_cap(), Some(240.0));
        let (avg, med, high, max) = h.robust_fps().unwrap();
        assert!(avg <= 240.0 && avg > 230.0, "avg clamped to the cap: {avg}");
        assert_eq!(med, 240.0);
        assert_eq!(high, 240.0, "p99 is not a burst");
        assert_eq!(max, 240.0);
        // The plain statistics would have been inflated.
        assert!(h.mean_clamped(f64::MAX).unwrap() > 245.0);
        // Capped and nothing faster: nothing to correct.
        assert_eq!(hist(&[(240.0, 500), (200.0, 50)]).robust_fps(), None);
        // A 60 FPS cap is found too.
        assert_eq!(hist(&[(60.0, 400), (59.5, 100), (45.0, 50)]).detect_cap(), Some(60.0));
    }

    #[test]
    fn roblox_fps_without_cap_drops_thin_burst_tail() {
        // Uncapped, ~100 FPS, a 2% tail of 1000 FPS bursts.
        let mut v: Vec<(f64, u32)> = (80..=120).map(|f| (f as f64, 12)).collect();
        v.push((1000.0, 10));
        let h = hist(&v);
        assert_eq!(h.detect_cap(), None);
        let (avg, _, high, max) = h.robust_fps().unwrap();
        assert!((avg - 100.0).abs() < 1.0, "{avg}");
        assert!(high <= 120.0 && max <= 120.0, "{high} {max}");
        // A wide real distribution (no thin tail) is left alone.
        let wide: Vec<(f64, u32)> = (50..=400).map(|f| (f as f64, 2)).collect();
        assert_eq!(hist(&wide).robust_fps(), None);
        // Too few frames to say anything.
        assert_eq!(hist(&[(240.0, 10), (900.0, 2)]).robust_fps(), None);
    }

    #[test]
    fn clamped_log_stats_need_enough_frames() {
        let f = Filter { enabled: true, min_fps: 10.0, max_ft_ms: 250.0, trim_secs: 0.0, clamp_roblox: true };
        let few = "fps,frametime,elapsed\n900,1.1,0\n240,4.2,100000000\n240,4.2,200000000\n";
        let st = analyze_opts(std::io::Cursor::new(few), &f, None, true);
        assert_eq!(st.avg_fps, None, "a handful of rows never overrides live sampling");
        assert_eq!(st.high_fps, None);
        let plain = analyze_opts(std::io::Cursor::new(few), &f, None, false);
        assert!(plain.avg_fps.is_some());
        assert!(is_roblox_log("sober_2026-12-12_20-00-00"));
        assert!(!is_roblox_log("java_2026-12-12_20-00-00"));
    }

    #[test]
    fn ingest_sober_log_into_each_experience() {
        use chrono::TimeZone;
        let db = crate::db::test_db();
        let now = crate::util::now();
        let t0 = now - 7200;
        db.upsert_game("roblox", "Roblox (Sober)", "roblox", "sober", "roblox", None, t0).unwrap();
        let app = db.start_session("roblox", t0).unwrap();
        // Experience A 100-300 s, menu, experience B 360-560 s.
        let a = db.start_rsession(111, None, t0 + 100).unwrap();
        db.end_rsession(a, t0 + 300, 10).unwrap();
        let b = db.start_rsession(222, None, t0 + 360).unwrap();
        db.end_rsession(b, t0 + 560, 10).unwrap();
        db.ensure_game_for_place(111, None, None).unwrap();
        db.ensure_game_for_place(222, None, None).unwrap();
        db.end_session(app, t0 + 600, 10).unwrap();

        let dir = std::env::temp_dir().join(format!("pbt-sober-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let name = chrono::Local.timestamp_opt(t0, 0).unwrap().format("sober_%Y-%m-%d_%H-%M-%S.csv").to_string();
        let p = dir.join(name);
        let mut text = String::from("fps,frametime,cpu_load,gpu_load,elapsed\n");
        for i in 0..6000 {
            let t = i as f64 / 10.0;
            // A: capped at 240 with short loading bursts; B: capped at 144; menus burst freely.
            let fps = if (100.0..300.0).contains(&t) {
                if i % 50 == 0 { 1200.0 } else { 240.0 }
            } else if (360.0..560.0).contains(&t) {
                if i % 50 == 0 { 1100.0 } else { 144.0 }
            } else {
                60.0
            };
            text.push_str(&format!("{fps},{},30,90,{}\n", 1000.0 / fps, (t * 1e9) as i64));
        }
        std::fs::write(&p, text).unwrap();
        let f = std::fs::File::options().write(true).open(&p).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs((t0 + 600) as u64)).unwrap();
        drop(f);

        let mut cfg = Config::default();
        cfg.telemetry.mangohud_log_dir = dir.to_string_lossy().to_string();
        let rep = ingest(&db, &cfg).unwrap();
        assert_eq!(rep.ingested, 1);
        let get = |sid: String| -> (f64, f64) {
            db.conn
                .query_row("SELECT avg_fps, high_fps FROM session_perf WHERE session_id = ?1", [sid], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
        };
        let (fa, ha) = get(format!("r{a}"));
        let (fb, hb) = get(format!("r{b}"));
        assert!(fa <= 240.0 && fa > 235.0, "experience A, clamped to its cap: {fa}");
        assert_eq!(ha, 240.0);
        assert!(fb <= 144.0 && fb > 140.0, "experience B has its own numbers: {fb}");
        assert_eq!(hb, 144.0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sober_log_needs_real_overlap() {
        use chrono::TimeZone;
        let db = crate::db::test_db();
        let now = crate::util::now();
        let t0 = now - 7200;
        db.upsert_game("roblox", "Roblox (Sober)", "roblox", "sober", "roblox", None, t0).unwrap();
        // The session starts 60 s after an earlier Sober run's log ended.
        let s = db.start_session("roblox", t0 + 660).unwrap();
        db.end_session(s, t0 + 1200, 10).unwrap();
        let dir = std::env::temp_dir().join(format!("pbt-sober2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let name = chrono::Local.timestamp_opt(t0, 0).unwrap().format("sober_%Y-%m-%d_%H-%M-%S.csv").to_string();
        let p = dir.join(name);
        let mut text = String::from("fps,frametime,elapsed\n");
        for i in 0..6000 {
            text.push_str(&format!("240,4.17,{}\n", (i as f64 / 10.0 * 1e9) as i64));
        }
        std::fs::write(&p, text).unwrap();
        let f = std::fs::File::options().write(true).open(&p).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs((t0 + 600) as u64)).unwrap();
        drop(f);
        let mut cfg = Config::default();
        cfg.telemetry.mangohud_log_dir = dir.to_string_lossy().to_string();
        let rep = ingest(&db, &cfg).unwrap();
        assert_eq!((rep.ingested, rep.unmatched), (0, 1), "no overlap: not this session's log");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn conf_helper_autostarts_logging() {
        let w = wanted(&Config::default());
        assert!(w.contains(&("autostart_log".to_string(), "1".to_string())));
    }

    #[test]
    fn conf_editing() {
        let kv = parse_conf("# c\nfps\nlog_interval=100\noutput_folder = /home/u/mangohud\n");
        assert_eq!(kv.get("log_interval").map(String::as_str), Some("100"));
        assert_eq!(kv.get("output_folder").map(String::as_str), Some("/home/u/mangohud"));
        assert!(kv.contains_key("fps"));
    }

    #[test]
    fn unfiltered_timeline_keeps_every_row() {
        let db = crate::db::test_db();
        let dir = std::env::temp_dir().join(format!("pbt-unf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("game_2026-12-12_20-00-00.csv");
        // 10 rows a second for 4 s: a loading stall (5 FPS) in second 2.
        let mut csv = String::from("fps,frametime,gpu_load,elapsed\n");
        for i in 0..40 {
            let fps = if (20..30).contains(&i) { 5.0 } else { 120.0 };
            csv += &format!("{fps},{},50,{}\n", 1000.0 / fps, i * 100_000_000i64);
        }
        std::fs::write(&p, csv).unwrap();
        db.conn
            .execute(
                "INSERT INTO mango_files(path, session_id, status, started_at, ended_at) VALUES (?1, 'a1', 'ingested', 1000, 1004)",
                [p.to_string_lossy()],
            )
            .unwrap();
        let (rows, n, files) = unfiltered_timeline(&db, "a1", 1000, 1010).unwrap().unwrap();
        assert_eq!((n, files), (40, 1));
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[2]["fps"], 5.0, "the stall is kept");
        assert_eq!(rows[2]["frametime_max_ms"], 200.0);
        assert_eq!(rows[0]["fps"], 120.0);
        assert_eq!(rows[0]["bucket_secs"], 1);
        // Outside the session window: nothing.
        assert!(unfiltered_timeline(&db, "a1", 2000, 3000).unwrap().is_none());
        // Log gone: nothing.
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(unfiltered_timeline(&db, "a1", 1000, 1010).unwrap().is_none());
    }

}
