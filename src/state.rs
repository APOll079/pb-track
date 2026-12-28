//! Live state the daemon publishes to $XDG_RUNTIME_DIR/pb-track/state.json (tmpfs)
//! for `pb-track status`.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::util::runtime_dir;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct LiveState {
    pub pid: u32,
    pub started_at: i64,
    pub updated_at: i64,
    pub poll_interval_secs: u64,
    pub running: bool,
    pub games: Vec<LiveGame>,
    pub roblox: Option<LiveExperience>,
    /// Sober is open with no experience: back in the menu / lobby since then
    /// (unset before the first experience of a Sober run).
    #[serde(default)]
    pub roblox_menu_since: Option<i64>,
    pub sober_log: Option<String>,
    #[serde(default)]
    pub web_url: Option<String>,
    #[serde(default)]
    pub gpu_name: Option<String>,
    #[serde(default)]
    pub poll_interval_ms: u64,
    /// mtime (unix seconds) of the config.toml the daemon has loaded.
    #[serde(default)]
    pub config_mtime: Option<i64>,
    /// Written by a pb-track server from a desktop agent's push: the pid is the
    /// agent's (on another machine), so liveness goes by `mirrored_at` instead.
    #[serde(default)]
    pub mirrored: bool,
    /// When the server received this state (server clock).
    #[serde(default)]
    pub mirrored_at: Option<i64>,
}

/// A mirrored state older than this (agents push at least once a minute) is stale.
pub const MIRROR_STALE_SECS: i64 = 190;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveServer {
    pub key: String,
    pub label: String,
    pub kind: String,
    pub started_at: i64,
    #[serde(default)]
    pub avg_fps: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveGame {
    pub key: String,
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub launcher: String,
    #[serde(default)]
    pub runner: Option<String>,
    pub started_at: i64,
    #[serde(default)]
    pub perf: Option<LivePerf>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub pids: Vec<u32>,
    /// The server / match this game is on right now, when known.
    #[serde(default)]
    pub server: Option<LiveServer>,
}

/// The latest telemetry sample of a running game.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LivePerf {
    pub at: i64,
    pub fps: Option<f64>,
    pub fps_source: Option<String>,
    pub cpu_pct: Option<f64>,
    pub sys_cpu_pct: Option<f64>,
    pub gpu_pct: Option<f64>,
    pub ram_mb: Option<f64>,
    pub vram_mb: Option<f64>,
    pub vram_total_mb: Option<f64>,
    pub avg_fps: Option<f64>,
    #[serde(default)]
    pub p1_low_fps: Option<f64>,
    #[serde(default)]
    pub frametime_ms: Option<f64>,
    #[serde(default)]
    pub loading: bool,
    #[serde(default)]
    pub hw_source: Option<String>,
    #[serde(default)]
    pub cpu_mhz: Option<f64>,
    #[serde(default)]
    pub cpu_temp: Option<f64>,
    #[serde(default)]
    pub cpu_w: Option<f64>,
    #[serde(default)]
    pub gpu_mhz: Option<f64>,
    #[serde(default)]
    pub gpu_mem_mhz: Option<f64>,
    #[serde(default)]
    pub gpu_temp: Option<f64>,
    #[serde(default)]
    pub gpu_w: Option<f64>,
    #[serde(default)]
    pub sys_ram_pct: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveExperience {
    #[serde(default)]
    pub game_id: i64,
    #[serde(default)]
    pub roblox_url: Option<String>,
    pub place_id: u64,
    pub universe_id: Option<u64>,
    pub name: Option<String>,
    pub started_at: i64,
    #[serde(default)]
    pub perf: Option<LivePerf>,
}

pub fn state_path() -> PathBuf {
    runtime_dir().join("state.json")
}

impl LiveState {
    pub fn write(&self) -> std::io::Result<()> {
        let p = state_path();
        std::fs::create_dir_all(p.parent().unwrap())?;
        let tmp = p.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(self).unwrap_or_default())?;
        std::fs::rename(tmp, p)
    }

    pub fn read() -> Option<LiveState> {
        let data = std::fs::read(state_path()).ok()?;
        serde_json::from_slice(&data).ok()
    }

    /// Is the daemon that wrote this still alive and updating?
    pub fn is_live(&self, now: i64) -> bool {
        if self.mirrored {
            return self.running && self.mirrored_at.is_some_and(|t| now - t <= MIRROR_STALE_SECS);
        }
        let fresh = now - self.updated_at <= (self.poll_interval_secs as i64) * 3 + 10;
        let alive = std::fs::read_to_string(format!("/proc/{}/cmdline", self.pid))
            .map(|c| c.contains("pb-track"))
            .unwrap_or(false);
        self.running && fresh && alive
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mirrored_state_skips_the_pid_check() {
        let s = LiveState { pid: u32::MAX - 7, running: true, updated_at: 100, poll_interval_secs: 1, mirrored: true, mirrored_at: Some(1000), ..Default::default() };
        assert!(s.is_live(1100));
        assert!(!s.is_live(1000 + MIRROR_STALE_SECS + 1));
        let local = LiveState { mirrored: false, ..s };
        assert!(!local.is_live(1100));
    }
}
