//! Pywal / Pywalfox colors for the dashboard.
//!
//! Reads `colors.json` (`special.{background,foreground,cursor}` and
//! `colors.color0..color15`) and derives the dashboard's CSS custom
//! properties. The file is watched with inotify; every change bumps a version
//! number that `/api/live` reports, so open tabs refetch `/api/theme` and
//! restyle without a reload. Anything missing or invalid falls back to the
//! built-in dark palette.

use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

static VERSION: AtomicU64 = AtomicU64::new(1);
static WATCHER: OnceLock<Mutex<Option<(PathBuf, bool, notify::RecommendedWatcher)>>> = OnceLock::new();

pub fn version() -> u64 {
    VERSION.load(Ordering::Relaxed)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgb(pub f64, pub f64, pub f64);

impl Rgb {
    pub fn parse(s: &str) -> Option<Rgb> {
        let h = s.trim().trim_start_matches('#');
        let h = match h.len() {
            3 => h.chars().flat_map(|c| [c, c]).collect::<String>(),
            6 => h.to_string(),
            8 => h[..6].to_string(),
            _ => return None,
        };
        let v = u32::from_str_radix(&h, 16).ok()?;
        Some(Rgb(((v >> 16) & 255) as f64, ((v >> 8) & 255) as f64, (v & 255) as f64))
    }
    pub fn hex(&self) -> String {
        let c = |x: f64| x.round().clamp(0.0, 255.0) as u8;
        format!("#{:02x}{:02x}{:02x}", c(self.0), c(self.1), c(self.2))
    }
    pub fn rgba(&self, a: f64) -> String {
        let c = |x: f64| x.round().clamp(0.0, 255.0) as u8;
        format!("rgba({}, {}, {}, {a})", c(self.0), c(self.1), c(self.2))
    }
    pub fn mix(&self, o: &Rgb, t: f64) -> Rgb {
        Rgb(self.0 + (o.0 - self.0) * t, self.1 + (o.1 - self.1) * t, self.2 + (o.2 - self.2) * t)
    }
    pub fn luminance(&self) -> f64 {
        let ch = |x: f64| {
            let c = x / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(self.0) + 0.7152 * ch(self.1) + 0.0722 * ch(self.2)
    }
    pub fn contrast(&self, o: &Rgb) -> f64 {
        let (a, b) = (self.luminance(), o.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
    pub fn saturation(&self) -> f64 {
        let mx = self.0.max(self.1).max(self.2);
        let mn = self.0.min(self.1).min(self.2);
        if mx <= 0.0 {
            0.0
        } else {
            (mx - mn) / mx
        }
    }
    /// Move toward `toward` until the contrast against `bg` reaches `min`.
    pub fn ensure_contrast(&self, bg: &Rgb, toward: &Rgb, min: f64) -> Rgb {
        let mut c = *self;
        let mut t = 0.0;
        while c.contrast(bg) < min && t < 1.0 {
            t += 0.05;
            c = self.mix(toward, t);
        }
        c
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Theme {
    /// "pywal" when colors.json was used, "default" otherwise.
    pub source: &'static str,
    pub available: bool,
    pub path: String,
    pub version: u64,
    pub error: Option<String>,
    pub wallpaper: Option<String>,
    /// CSS custom properties, e.g. "--bg" → "#0d0f14".
    pub vars: BTreeMap<String, String>,
}

pub const DEFAULT_BG: &str = "#0d0f14";
pub const DEFAULT_SURFACE: &str = "#141821";
pub const DEFAULT_ELEVATED: &str = "#1b202c";

/// The default dark palette (also what app.css declares).
pub fn default_vars() -> BTreeMap<String, String> {
    let pairs = [
        ("--bg", DEFAULT_BG),
        ("--surface", DEFAULT_SURFACE),
        ("--surface-elevated", DEFAULT_ELEVATED),
        ("--raised", DEFAULT_ELEVATED),
        ("--raised-2", "#222837"),
        ("--fg", "#e7e9ef"),
        ("--text", "#e7e9ef"),
        ("--muted", "#8d95a8"),
        ("--faint", "#5d6579"),
        ("--line", "rgba(255, 255, 255, 0.06)"),
        ("--line-2", "rgba(255, 255, 255, 0.1)"),
        ("--accent", "#7c8cff"),
        ("--accent-2", "#a5b0ff"),
        ("--series-fps", "#3ddc97"),
        ("--series-gpu", "#7c8cff"),
        ("--series-cpu", "#ff8a3d"),
        ("--series-ram", "#38c4f5"),
        ("--series-vram", "#a98bfa"),
        ("--series-ft", "#ffd166"),
        ("--series-gtemp", "#ff6b6b"),
        ("--series-ctemp", "#f78fb3"),
        ("--series-sysram", "#5ec8c8"),
        ("--c-epic", "#d6d9e0"),
        ("--c-gog", "#b57bff"),
        ("--c-modrinth", "#1bd96a"),
        ("--c-prism", "#8ea6ff"),
        ("--c-roblox", "#f2546b"),
        ("--c-ea", "#ff8a3d"),
        ("--c-ubisoft", "#4c8dff"),
        ("--c-battlenet", "#38c4f5"),
        ("--c-wine", "#a98bfa"),
        ("--c-native", "#3ddc97"),
        ("--c-steam", "#8aa0bf"),
        ("--heat-0", "#191e29"),
        ("--heat-1", "#26306b"),
        ("--heat-2", "#3a4ab6"),
        ("--heat-3", "#5d6ff5"),
        ("--heat-4", "#a5b0ff"),
    ];
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

/// Derive the dashboard palette from a pywal colors.json document.
pub fn from_wal_json(text: &str) -> Result<(BTreeMap<String, String>, Option<String>), String> {
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("invalid JSON: {e}"))?;
    let get = |path: &[&str]| -> Option<Rgb> {
        let mut cur = &v;
        for p in path {
            cur = cur.get(*p)?;
        }
        Rgb::parse(cur.as_str()?)
    };
    let colors: Vec<Option<Rgb>> = (0..16).map(|i| get(&["colors", &format!("color{i}")])).collect();
    let bg = get(&["special", "background"]).or(colors[0]).ok_or("no special.background or colors.color0")?;
    let fg = get(&["special", "foreground"]).or(colors[15]).or(colors[7]).ok_or("no special.foreground")?;
    if colors.iter().filter(|c| c.is_some()).count() < 8 {
        return Err("fewer than 8 of colors.color0..color15".into());
    }
    let cursor = get(&["special", "cursor"]);
    // Keep text readable even with a low-contrast wallpaper palette.
    let fg = fg.ensure_contrast(&bg, &if bg.luminance() < 0.5 { Rgb(255.0, 255.0, 255.0) } else { Rgb(0.0, 0.0, 0.0) }, 7.0);
    let dark = bg.luminance() < 0.5;
    let away = if dark { Rgb(255.0, 255.0, 255.0) } else { Rgb(0.0, 0.0, 0.0) };
    let pick = |i: usize| -> Rgb {
        let c = colors[i].or(colors[i + 8]).unwrap_or(fg);
        c.ensure_contrast(&bg, &away, 3.0)
    };

    // Accent: the most saturated of color1..color6 (cursor as a tiebreaker).
    let mut cands: Vec<Rgb> = (1..7).filter_map(|i| colors[i]).collect();
    if let Some(c) = cursor {
        cands.push(c);
    }
    cands.sort_by(|a, b| b.saturation().partial_cmp(&a.saturation()).unwrap_or(std::cmp::Ordering::Equal));
    // Pywal's color4 is conventionally the "blue" slot most themes accent with.
    let preferred = colors[4].filter(|c| c.saturation() >= 0.2);
    let accent = preferred.or(cands.first().copied()).unwrap_or(fg).ensure_contrast(&bg, &away, 3.0);
    let accent2 = accent.mix(&fg, 0.35);

    let surface = bg.mix(&fg, 0.045);
    let elevated = bg.mix(&fg, 0.085);
    let mut m = default_vars();
    let mut set = |k: &str, v: String| {
        m.insert(k.to_string(), v);
    };
    set("--bg", bg.hex());
    set("--surface", surface.hex());
    set("--surface-elevated", elevated.hex());
    set("--raised", elevated.hex());
    set("--raised-2", bg.mix(&fg, 0.12).hex());
    set("--fg", fg.hex());
    set("--text", fg.hex());
    set("--muted", fg.mix(&bg, 0.38).hex());
    set("--faint", fg.mix(&bg, 0.58).hex());
    set("--line", fg.rgba(0.07));
    set("--line-2", fg.rgba(0.12));
    set("--accent", accent.hex());
    set("--accent-2", accent2.hex());
    set("--series-fps", pick(2).hex());
    set("--series-gpu", accent.hex());
    set("--series-cpu", pick(3).hex());
    set("--series-ram", pick(6).hex());
    set("--series-vram", pick(5).hex());
    set("--series-ft", pick(3).mix(&fg, 0.35).hex());
    set("--series-gtemp", pick(1).hex());
    set("--series-ctemp", pick(1).mix(&fg, 0.35).hex());
    set("--series-sysram", pick(6).mix(&fg, 0.3).hex());
    set("--c-epic", fg.mix(&bg, 0.15).hex());
    set("--c-gog", pick(5).mix(&fg, 0.25).hex());
    set("--c-modrinth", pick(2).mix(&fg, 0.15).hex());
    set("--c-prism", pick(4).mix(&fg, 0.25).hex());
    set("--c-roblox", pick(1).hex());
    set("--c-ea", pick(3).hex());
    set("--c-ubisoft", pick(4).hex());
    set("--c-battlenet", pick(6).hex());
    set("--c-wine", pick(5).hex());
    set("--c-native", pick(2).hex());
    set("--c-steam", fg.mix(&bg, 0.3).hex());
    let heat0 = bg.mix(&fg, 0.07);
    for (i, t) in [0.0, 0.3, 0.55, 0.8, 1.0].iter().enumerate() {
        let c = if i == 0 { heat0 } else { heat0.mix(&accent, *t).mix(&fg, if i == 4 { 0.25 } else { 0.0 }) };
        set(&format!("--heat-{i}"), c.hex());
    }
    let wallpaper = v.get("wallpaper").and_then(|w| w.as_str()).map(str::to_string);
    Ok((m, wallpaper))
}

pub fn load(path: &Path) -> Theme {
    let base = |error: Option<String>| Theme {
        source: "default",
        available: false,
        path: path.display().to_string(),
        version: version(),
        error,
        wallpaper: None,
        vars: default_vars(),
    };
    match std::fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => base(None),
        Err(e) => base(Some(e.to_string())),
        Ok(text) => match from_wal_json(&text) {
            Ok((vars, wallpaper)) => Theme {
                source: "pywal",
                available: true,
                path: path.display().to_string(),
                version: version(),
                error: None,
                wallpaper,
                vars,
            },
            Err(e) => base(Some(e)),
        },
    }
}

/// Watch the colors file's directory (pywal replaces the file rather than
/// writing in place) and bump the version on every change. Cheap to call
/// repeatedly: only a new path replaces the watcher.
pub fn watch_path(path: PathBuf) {
    use notify::{RecursiveMode, Watcher};
    let slot = WATCHER.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock().unwrap();
    let Some(dir) = path.parent().map(Path::to_path_buf) else { return };
    // Same path, and either watched directly or its directory still missing.
    if guard.as_ref().is_some_and(|(p, direct, _)| *p == path && (*direct || !dir.is_dir())) {
        return;
    }
    let name = path.file_name().map(|n| n.to_os_string());
    let handler = move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res {
            if ev.paths.iter().any(|p| p.file_name().map(|n| n.to_os_string()) == name || p.ends_with("wal")) {
                VERSION.fetch_add(1, Ordering::Relaxed);
            }
        }
    };
    let mut w = match notify::recommended_watcher(handler) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("pb-track: theme watcher unavailable: {e}");
            return;
        }
    };
    // Before pywal's first run the directory doesn't exist: watch its parent
    // so the directory's creation is noticed too.
    let direct = w.watch(&dir, RecursiveMode::NonRecursive).is_ok();
    let parent_ok = direct || dir.parent().is_some_and(|p| w.watch(p, RecursiveMode::NonRecursive).is_ok());
    if !parent_ok && dir.parent().is_some_and(|p| p.is_dir()) {
        eprintln!("pb-track: cannot watch {} for theme changes", dir.display());
    }
    *guard = Some((path, direct, w));
    VERSION.fetch_add(1, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAL: &str = r##"{
      "wallpaper": "/tmp/wall.jpg",
      "special": { "background": "#0f1318", "foreground": "#c3c6cb", "cursor": "#c3c6cb" },
      "colors": {
        "color0": "#0f1318", "color1": "#4E5A6C", "color2": "#5B6477", "color3": "#667186",
        "color4": "#7C7F8E", "color5": "#8B8E9C", "color6": "#9AA0AF", "color7": "#c3c6cb",
        "color8": "#888a8e", "color9": "#4E5A6C", "color10": "#5B6477", "color11": "#667186",
        "color12": "#7C7F8E", "color13": "#8B8E9C", "color14": "#9AA0AF", "color15": "#c3c6cb"
      }
    }"##;

    #[test]
    fn derives_readable_palette() {
        let (m, wp) = from_wal_json(WAL).unwrap();
        assert_eq!(m["--bg"], "#0f1318");
        assert_eq!(wp.as_deref(), Some("/tmp/wall.jpg"));
        let bg = Rgb::parse(&m["--bg"]).unwrap();
        for k in ["--accent", "--series-fps", "--series-cpu", "--c-roblox", "--c-ea"] {
            let c = Rgb::parse(&m[k]).unwrap();
            assert!(c.contrast(&bg) >= 3.0, "{k} {} too dim", m[k]);
        }
        assert!(Rgb::parse(&m["--fg"]).unwrap().contrast(&bg) >= 7.0);
        for k in ["--surface", "--surface-elevated", "--muted", "--accent-2", "--heat-4"] {
            assert!(m.contains_key(k));
        }
    }

    #[test]
    fn invalid_falls_back() {
        assert!(from_wal_json("{").is_err());
        assert!(from_wal_json(r##"{"special":{"background":"#000"}}"##).is_err());
        let p = std::env::temp_dir().join("pbt-no-such-colors.json");
        let t = load(&p);
        assert_eq!(t.source, "default");
        assert_eq!(t.vars["--bg"], DEFAULT_BG);
        assert_eq!(t.vars["--surface"], DEFAULT_SURFACE);
        assert_eq!(t.vars["--surface-elevated"], DEFAULT_ELEVATED);
    }

    #[test]
    fn hex_parsing() {
        assert_eq!(Rgb::parse("#fff").unwrap().hex(), "#ffffff");
        assert_eq!(Rgb::parse("0d0f14").unwrap().hex(), "#0d0f14");
        assert!(Rgb::parse("#12").is_none());
    }
}
