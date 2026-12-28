//! ~/.config/pb-track/config.toml: loading, defaults, alias/ignore logic and
//! comment-preserving edits for the `games --alias/--ignore` CLI.

use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::util::{glob_match, home_dir, stem};

const TELEMETRY_BLOCK: &str = r#"
[telemetry]
# Sample FPS, CPU, RAM, GPU and VRAM while a game runs (all in-process, no subprocesses).
enabled = true
# Seconds between samples. Samples are stored as 5-second buckets
# (30-second buckets once a session passes two hours).
sample_secs = 2
# Where MangoHud writes CSV logs (MangoHud.conf: output_folder=..., autostart_log=1).
# Several directories can be separated with ":". Empty = ~/mangohud, ~/mangohud_logs,
# ~/.local/share/MangoHud and ~/Documents/MangoHud.
mangohud_log_dir = ""
# NVIDIA GPU index for NVML (libnvidia-ml.so.1 is loaded at runtime if present).
gpu_index = 0
"#;
const THEME_BLOCK: &str = r#"
[theme]
# Pywal colors for the dashboard. Empty = $XDG_CACHE_HOME/wal/colors.json
# (or ~/.cache/wal/colors.json). Missing or invalid → the default dark palette.
wal_colors_path = ""
"#;

const DAEMON_BLOCK: &str = r#"
[daemon]
# How often (milliseconds) to scan /proc for running games: 250, 500, 1000, 2000 or 5000.
# Replaces the older top-level poll_interval_secs.
poll_interval_ms = 1000
"#;
const SOURCES_BLOCK: &str = r#"
[sources]
# Which kinds of games are detected. Steam defaults to off when exclude_steam = true.
# steam = false
wine = true           # Wine/Proton games outside Steam (EA, Ubisoft, Battle.net, Bottles, umu…)
epic = true           # Epic titles (-epicapp=…, Heroic/Legendary, EGL manifests)
heroic_lutris = true  # Non-Epic games started by Heroic or Lutris (GOG, sideloaded, native)
flatpak_sober = true  # Flatpak apps and Roblox through Sober
native = true         # Native Linux games (native_games list, launcher-started binaries)
"#;
const METRICS_BLOCK: &str = r#"
[metrics]
# What the dashboard shows. Data is still recorded when a metric is hidden.
live_fps = true
avg_fps = true
median_fps = true
high_fps = true
p1_low = true
p01_low = true
frametime = true
session_chart = true
cpu_pct = true
cpu_mhz = true
cpu_temp = true
cpu_power = true
gpu_pct = true
gpu_mhz = true
gpu_temp = true
gpu_power = true
game_ram = true
sys_ram = true
vram = true
patch_badges = true
"#;
const MANGOHUD_BLOCK: &str = r#"
[mangohud]
# Finished MangoHud CSV logs are ingested into SQLite every this many seconds.
ingest_interval_secs = 30
# Drop loading-screen stalls (FPS below min_fps or frame time above max_frametime_ms)
# and the first/last trim_secs of every log from FPS statistics.
filter_loading = true
min_fps = 10.0
max_frametime_ms = 250.0
trim_secs = 10
# Delete CSV logs once they are ingested into SQLite AND older than retention_hours (minimum 24).
auto_cleanup = false
retention_hours = 24
# Used by the MangoHud.conf helper in Settings.
log_interval_ms = 100
invisible = true
# Clamp Roblox (Sober) FPS to its frame cap so unthrottled menu/loading bursts
# don't inflate averages. false = keep every frame as logged.
roblox_fps_clamp = true
"#;
const SERVERS_BLOCK: &str = r#"
[servers]
# Track which server / match you are on, next to the game's own session
# (Minecraft from logs/latest.log, Source games from console.log with -condebug,
# other games from their network connections).
track_servers = true
# Detect servers from a game's own connected sockets when it has no log to read.
socket_detection = true
# A connection must stay up this long before it counts as a server.
min_secs = 20
# Look up server names: reverse DNS, and Steam's A2S_INFO query sent to the
# server you are already connected to.
resolve_names = true
# Games (keys or names, globs allowed) never tracked for servers, e.g.
# ["steam:some single player game", "Foo.exe"].
ignore = []
# Remote ports that are never a game server for you (DNS/HTTP(S) are always skipped).
ignore_ports = []
"#;

const ARTWORK_BLOCK: &str = r#"
[artwork]
# Covers, banners and icons come from local files first (Steam's library cache,
# Lutris, Heroic, Flatpak icons). remote = false never downloads anything.
remote = true
# Steam store art (cdn.cloudflare.steamstatic.com) for Steam games (needs remote).
steam_cdn = true
# Genre tags from the Roblox games API and the Steam store (needs remote).
fetch_genres = true
# Don't retry an image that wasn't available remotely sooner than this many days.
retry_days = 7
"#;
const SYNC_BLOCK: &str = r#"
[sync]
# off | push (this desktop sends its data to a pb-track server) | receive (this is the server).
# Environment overrides: PB_TRACK_SYNC_MODE, PB_TRACK_SYNC_URL, PB_TRACK_SYNC_TOKEN.
mode = "off"
# push: the server's address, e.g. "http://pb-track.lan:7842".
server_url = ""
# Shared secret, the same on both sides. Never shown in the dashboard.
token = ""
# push: a full data push this often (60–86400 s); live status every live_secs while playing.
interval_secs = 300
live_secs = 5
"#;
const UI_BLOCK: &str = r#"
[ui]
# Custom dashboard title (empty = "pb-track").
title = ""
# Fetch cover art and icons automatically in the background.
auto_fetch_art = true
# The overhauled dashboard (platform tabs, session cards, dual-axis graphs).
# false = the classic layout. Every page works in both.
experimental_ui = true
# Poweruser mode: wider limits for thresholds in Settings, raw / unfiltered
# telemetry views and the tuning knobs below.
poweruser = false
# Most points drawn per performance graph (0 = every stored 5 s bucket).
graph_points = 2000
# Rows in the Overview's Top Games and Recent Games lists.
top_games = 8
# Sessions loaded per page on the Sessions page.
sessions_page = 150
"#;

pub const DEFAULT_CONFIG: &str = r#"# pb-track configuration. The daemon reloads this file automatically.

# Older setting, used only when there is no [daemon] poll_interval_ms.
poll_interval_secs = 5

# Skip games that Steam already tracks (Steam games, Proton games launched by Steam).
# Set to false to track everything.
exclude_steam = true

# Track Roblox (Sober) and the individual experiences you join.
track_roblox = true

# Look up Roblox experience names via the public Roblox web API.
resolve_roblox_names = true

# Sessions shorter than this many seconds are discarded (launcher flickers, crashes).
min_session_secs = 10

# Apply the built-in ignore list (launchers, Wine helpers, crash reporters, installers).
use_builtin_ignores = true

# Extra things to ignore. Matched case-insensitively against the executable name
# (e.g. "BF2042.exe"), its stem ("BF2042") or the game key ("wine:bf2042.exe").
# "*" wildcards work: "*Launcher*.exe".
ignore = []

# Native Linux games to track, matched against the process name / executable basename.
# Example: native_games = ["factorio", "hl2_linux", "java"]
native_games = []

# Time zone for daily totals, streaks, clock buckets and the session log.
timezone = "Europe/Stockholm"

# Leaving and rejoining the same game within this many seconds (Roblox server
# hops, a quick relaunch) continues the previous session instead of starting a new one.
hop_merge_secs = 90

# Optional: SteamGridDB API key (https://www.steamgriddb.com/profile/preferences/api)
# to fetch icons and banners for non-Roblox games automatically.
steamgriddb_api_key = ""

# Rename raw executables. Keys match like `ignore` above.
[aliases]
# "BF2042.exe" = "Battlefield 2042"

[sober]
# Directories holding Sober's log files. Empty = auto-detect.
log_dirs = []

[web]
# Local dashboard served by `pb-track daemon` (and `pb-track web`).
# Environment overrides: PB_TRACK_BIND, PB_TRACK_PORT.
enabled = true
bind = "127.0.0.1"
port = 7842
# With a non-loopback bind: extra host names the dashboard answers to (globs
# allowed). IP addresses, single-label names and .lan/.local/.home.arpa/.internal
# names are always accepted.
allowed_hosts = []

[backup]
# Weekly consistent SQLite snapshots in ~/.local/share/pb-track/backups/
enabled = true
interval_days = 7
keep = 8

[telemetry]
# Sample FPS, CPU, RAM, GPU and VRAM while a game runs (all in-process, no subprocesses).
enabled = true
# Seconds between samples. Samples are stored as 5-second buckets
# (30-second buckets once a session passes two hours).
sample_secs = 2
# Where MangoHud writes CSV logs (MangoHud.conf: output_folder=..., autostart_log=1).
# Several directories can be separated with ":". Empty = ~/mangohud, ~/mangohud_logs,
# ~/.local/share/MangoHud and ~/Documents/MangoHud.
mangohud_log_dir = ""
# NVIDIA GPU index for NVML (libnvidia-ml.so.1 is loaded at runtime if present).
gpu_index = 0

[theme]
# Pywal colors for the dashboard. Empty = $XDG_CACHE_HOME/wal/colors.json
# (or ~/.cache/wal/colors.json). Missing or invalid → the default dark palette.
wal_colors_path = ""

[daemon]
# How often (milliseconds) to scan /proc for running games: 250, 500, 1000, 2000 or 5000.
poll_interval_ms = 1000

[sources]
# Which kinds of games are detected. Steam defaults to off when exclude_steam = true.
# steam = false
wine = true           # Wine/Proton games outside Steam (EA, Ubisoft, Battle.net, Bottles, umu…)
epic = true           # Epic titles (-epicapp=…, Heroic/Legendary, EGL manifests)
heroic_lutris = true  # Non-Epic games started by Heroic or Lutris (GOG, sideloaded, native)
flatpak_sober = true  # Flatpak apps and Roblox through Sober
native = true         # Native Linux games (native_games list, launcher-started binaries)

[metrics]
# What the dashboard shows. Data is still recorded when a metric is hidden.
live_fps = true
avg_fps = true
median_fps = true
high_fps = true
p1_low = true
p01_low = true
frametime = true
session_chart = true
cpu_pct = true
cpu_mhz = true
cpu_temp = true
cpu_power = true
gpu_pct = true
gpu_mhz = true
gpu_temp = true
gpu_power = true
game_ram = true
sys_ram = true
vram = true
patch_badges = true

[mangohud]
# Finished MangoHud CSV logs are ingested into SQLite every this many seconds.
ingest_interval_secs = 30
# Drop loading-screen stalls (FPS below min_fps or frame time above max_frametime_ms)
# and the first/last trim_secs of every log from FPS statistics.
filter_loading = true
min_fps = 10.0
max_frametime_ms = 250.0
trim_secs = 10
# Delete CSV logs once they are ingested into SQLite AND older than retention_hours (minimum 24).
auto_cleanup = false
retention_hours = 24
# Used by the MangoHud.conf helper in Settings.
log_interval_ms = 100
invisible = true
# Clamp Roblox (Sober) FPS to its frame cap so unthrottled menu/loading bursts
# don't inflate averages. false = keep every frame as logged.
roblox_fps_clamp = true

[ui]
# Custom dashboard title (empty = "pb-track").
title = ""
# Fetch cover art and icons automatically in the background.
auto_fetch_art = true
# The overhauled dashboard (platform tabs, session cards, dual-axis graphs).
# false = the classic layout. Every page works in both.
experimental_ui = true
# Poweruser mode: wider limits for thresholds in Settings, raw / unfiltered
# telemetry views and the tuning knobs below.
poweruser = false
# Most points drawn per performance graph (0 = every stored 5 s bucket).
graph_points = 2000
# Rows in the Overview's Top Games and Recent Games lists.
top_games = 8
# Sessions loaded per page on the Sessions page.
sessions_page = 150

[servers]
# Track which server / match you are on, next to the game's own session
# (Minecraft from logs/latest.log, Source games from console.log with -condebug,
# other games from their network connections).
track_servers = true
# Detect servers from a game's own connected sockets when it has no log to read.
socket_detection = true
# A connection must stay up this long before it counts as a server.
min_secs = 20
# Look up server names: reverse DNS, and Steam's A2S_INFO query sent to the
# server you are already connected to.
resolve_names = true
# Games (keys or names, globs allowed) never tracked for servers, e.g.
# ["steam:some single player game", "Foo.exe"].
ignore = []
# Remote ports that are never a game server for you (DNS/HTTP(S) are always skipped).
ignore_ports = []

[artwork]
# Covers, banners and icons come from local files first (Steam's library cache,
# Lutris, Heroic, Flatpak icons). remote = false never downloads anything.
remote = true
# Steam store art (cdn.cloudflare.steamstatic.com) for Steam games (needs remote).
steam_cdn = true
# Genre tags from the Roblox games API and the Steam store (needs remote).
fetch_genres = true
# Don't retry an image that wasn't available remotely sooner than this many days.
retry_days = 7

[sync]
# off | push (this desktop sends its data to a pb-track server) | receive (this is the server).
# Environment overrides: PB_TRACK_SYNC_MODE, PB_TRACK_SYNC_URL, PB_TRACK_SYNC_TOKEN.
mode = "off"
# push: the server's address, e.g. "http://pb-track.lan:7842".
server_url = ""
# Shared secret, the same on both sides. Never shown in the dashboard.
token = ""
# push: a full data push this often (60–86400 s); live status every live_secs while playing.
interval_secs = 300
live_secs = 5
"#;

/// Anti-cheat wrappers, bootstrappers and crash reporters that start or sit next
/// to the real game binary. Never tracked as a game, never sampled for CPU/RAM.
pub const STUB_PATTERNS: &[&str] = &[
    "FortniteLauncher.exe", "FortniteBootstrapper.exe", "*_EAC_EOS.exe", "*_EAC.exe", "*_BE.exe",
    "CrashReportClient.exe", "UnityCrashHandler*.exe", "EOSBootstrapper*.exe", "start_protected_game.exe",
];

/// Is this executable an anti-cheat / bootstrap stub?
pub fn is_stub(raw: &str) -> bool {
    let l = raw.to_lowercase();
    STUB_PATTERNS.iter().any(|p| glob_match(&p.to_lowercase(), &l))
}

/// The real game binary a stub stands in for, when it can be worked out from the name.
pub fn stub_target(raw: &str) -> Option<String> {
    let l = raw.to_lowercase();
    if l == "fortnitelauncher.exe" || l == "fortnitebootstrapper.exe" {
        return Some("FortniteClient-Win64-Shipping.exe".into());
    }
    for suf in ["_eac_eos.exe", "_eac.exe", "_be.exe"] {
        if l.ends_with(suf) && l.len() > suf.len() {
            return Some(format!("{}.exe", &raw[..raw.len() - suf.len()]));
        }
    }
    None
}

/// Friendly names for well-known binaries that have no store title.
const KNOWN_NAMES: &[(&str, &str)] = &[("fortniteclient-win64-shipping.exe", "Fortnite")];

/// Launchers, Wine/Proton plumbing and helpers that are never games.
pub const BUILTIN_IGNORES: &[&str] = &[
    // EA App / Origin
    "EADesktop.exe", "EABackgroundService.exe", "EALocalHostSvc.exe", "EAConnect_microsoft.exe",
    "EACefSubProcess.exe", "EALauncher.exe", "Link2EA.exe", "EAAntiCheat.GameServiceLauncher.exe",
    "EAAntiCheat.Installer.exe", "EACrashReporter.exe", "ErrorReporter.exe", "Origin.exe",
    "OriginWebHelperService.exe", "OriginThinSetupInternal.exe", "IGOProxy*.exe",
    // Ubisoft Connect
    "upc.exe", "UbisoftConnect.exe", "UbisoftGameLauncher.exe", "UbisoftGameLauncher64.exe",
    "UplayWebCore.exe", "UplayService.exe", "UplayCrashReporter.exe", "uplay*.exe",
    // Battle.net
    "Battle.net.exe", "Battle.net Launcher.exe", "Battle.net Helper.exe", "Agent.exe",
    "BlizzardError.exe", "Blizzard Battle.net*.exe",
    // Epic / GOG / Rockstar / Riot / misc launchers
    "EpicGamesLauncher.exe", "EpicWebHelper.exe", "EpicOnlineServices*.exe", "EOSOverlayRenderer*.exe",
    "GalaxyClient*.exe", "GalaxyCommunication.exe", "GOG Galaxy*.exe", "RockstarService.exe",
    "Launcher.exe", "LauncherPatcher.exe", "SocialClubHelper.exe", "RockstarErrorHandler.exe",
    "RiotClientServices.exe", "RiotClientUx*.exe", "RiotClientCrashHandler.exe",
    "steam.exe", "steamwebhelper.exe", "steamerrorreporter*.exe", "gameoverlayui*.exe",
    "Overwolf*.exe", "msedgewebview2.exe", "QtWebEngineProcess.exe", "CefSharp*.exe",
    "*WebHelper*.exe", "UnrealCEFSubProcess.exe", "PnkBstr*.exe", "BEService*.exe",
    "EasyAntiCheat*.exe", "start_protected_game.exe", "*AntiCheat*.exe", "EOSBootstrapper*.exe",
    "BattlEye*.exe", "BELauncher*.exe", "vgc.exe", "vgtray.exe", "xigncode*.exe", "nProtect*.exe",
    "GameGuard*.exe", "EADM*.exe", "EAUninstall*.exe", "EAInstaller*.exe", "Ubisoft*Helper*.exe",
    "UbisoftExtension*.exe", "BlizzardBrowser.exe", "Blizzard Update Agent*.exe", "BlizzardUpdateAgent*.exe",
    "*CefSubProcess*.exe", "*Overlay*.exe", "*Helper.exe",
    // Wine / Proton plumbing
    "wine", "wine64", "wine-preloader", "wine64-preloader", "wineserver", "winedevice.exe",
    "services.exe", "explorer.exe", "plugplay.exe", "svchost.exe", "rpcss.exe",
    "winemenubuilder.exe", "conhost.exe", "start.exe", "cmd.exe", "rundll32.exe",
    "regedit.exe", "msiexec.exe", "tabtip.exe", "mscorsvw.exe", "iexplore.exe", "winecfg.exe",
    "wineboot.exe", "xalia.exe", "control.exe", "dllhost.exe", "taskmgr.exe", "powershell.exe",
    // crash handlers, installers, updaters
    "*CrashHandler*.exe", "*CrashReport*.exe", "*crashpad*.exe", "*ErrorReporter*.exe",
    "unins*.exe", "*setup*.exe", "*installer*.exe", "*redist*.exe", "vc_redist*.exe",
    "dxsetup.exe", "dotNetFx*.exe", "*updater*.exe", "*Bootstrapper*.exe",
];

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    pub poll_interval_secs: u64,
    pub exclude_steam: bool,
    pub track_roblox: bool,
    pub resolve_roblox_names: bool,
    pub min_session_secs: i64,
    pub use_builtin_ignores: bool,
    pub ignore: Vec<String>,
    pub native_games: Vec<String>,
    pub timezone: String,
    pub hop_merge_secs: i64,
    pub steamgriddb_api_key: String,
    pub aliases: BTreeMap<String, String>,
    pub sober: SoberConfig,
    pub web: WebConfig,
    pub backup: BackupConfig,
    pub telemetry: TelemetryConfig,
    pub theme: ThemeConfig,
    pub daemon: DaemonConfig,
    pub sources: SourcesConfig,
    pub metrics: MetricsConfig,
    pub mangohud: MangohudConfig,
    pub ui: UiConfig,
    pub servers: ServersConfig,
    pub artwork: ArtworkConfig,
    pub sync: SyncConfig,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ArtworkConfig {
    pub remote: bool,
    pub steam_cdn: bool,
    pub fetch_genres: bool,
    pub retry_days: i64,
}

impl Default for ArtworkConfig {
    fn default() -> Self {
        ArtworkConfig { remote: true, steam_cdn: true, fetch_genres: true, retry_days: 7 }
    }
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct SyncConfig {
    pub mode: String,
    pub server_url: String,
    pub token: String,
    pub interval_secs: u64,
    pub live_secs: u64,
}

impl Default for SyncConfig {
    fn default() -> Self {
        SyncConfig { mode: "off".into(), server_url: String::new(), token: String::new(), interval_secs: 300, live_secs: 5 }
    }
}

// Hand-written so the token never ends up in a log line via {:?}.
impl std::fmt::Debug for SyncConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncConfig")
            .field("mode", &self.mode)
            .field("server_url", &self.server_url)
            .field("token_set", &!self.token.is_empty())
            .field("interval_secs", &self.interval_secs)
            .field("live_secs", &self.live_secs)
            .finish()
    }
}

impl SyncConfig {
    pub fn is_push(&self) -> bool {
        self.mode == "push"
    }
    pub fn is_receive(&self) -> bool {
        self.mode == "receive"
    }
    /// "standalone", "push" or "receive" (what /api/live reports).
    pub fn mode_label(&self) -> &'static str {
        match self.mode.as_str() {
            "push" => "push",
            "receive" => "receive",
            _ => "standalone",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct DaemonConfig {
    /// None in configs written before v4: poll_interval_secs applies then.
    pub poll_interval_ms: Option<u64>,
}


#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SourcesConfig {
    pub steam: Option<bool>,
    pub wine: bool,
    pub epic: bool,
    pub heroic_lutris: bool,
    pub flatpak_sober: bool,
    pub native: bool,
}

impl Default for SourcesConfig {
    fn default() -> Self {
        SourcesConfig { steam: None, wine: true, epic: true, heroic_lutris: true, flatpak_sober: true, native: true }
    }
}

macro_rules! metrics {
    ($($f:ident),* $(,)?) => {
        #[derive(Debug, Clone, Deserialize, serde::Serialize)]
        #[serde(default)]
        pub struct MetricsConfig { $(pub $f: bool,)* }
        impl Default for MetricsConfig {
            fn default() -> Self { MetricsConfig { $($f: true,)* } }
        }
        impl MetricsConfig {
            pub const NAMES: &'static [&'static str] = &[$(stringify!($f),)*];
        }
    };
}
metrics!(
    live_fps, avg_fps, median_fps, high_fps, p1_low, p01_low, frametime, session_chart, cpu_pct, cpu_mhz,
    cpu_temp, cpu_power, gpu_pct, gpu_mhz, gpu_temp, gpu_power, game_ram, sys_ram, vram, patch_badges,
);

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct MangohudConfig {
    pub ingest_interval_secs: u64,
    pub filter_loading: bool,
    pub min_fps: f64,
    pub max_frametime_ms: f64,
    pub trim_secs: f64,
    pub auto_cleanup: bool,
    pub retention_hours: u64,
    pub log_interval_ms: u64,
    pub invisible: bool,
    /// Clamp Roblox (Sober) FPS to the detected frame cap, dropping unthrottled
    /// menu / loading bursts from averages.
    pub roblox_fps_clamp: bool,
}

impl Default for MangohudConfig {
    fn default() -> Self {
        MangohudConfig {
            ingest_interval_secs: 30,
            filter_loading: true,
            min_fps: 10.0,
            max_frametime_ms: 250.0,
            trim_secs: 10.0,
            auto_cleanup: false,
            retention_hours: 24,
            log_interval_ms: 100,
            invisible: true,
            roblox_fps_clamp: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    pub title: String,
    pub auto_fetch_art: bool,
    pub experimental_ui: bool,
    pub poweruser: bool,
    pub graph_points: u32,
    pub top_games: u32,
    pub sessions_page: u32,
}

impl Default for UiConfig {
    fn default() -> Self {
        UiConfig {
            title: String::new(),
            auto_fetch_art: true,
            experimental_ui: true,
            poweruser: false,
            graph_points: 2000,
            top_games: 8,
            sessions_page: 150,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ServersConfig {
    pub track_servers: bool,
    pub socket_detection: bool,
    pub min_secs: i64,
    pub resolve_names: bool,
    pub ignore: Vec<String>,
    pub ignore_ports: Vec<u16>,
}

impl Default for ServersConfig {
    fn default() -> Self {
        ServersConfig { track_servers: true, socket_detection: true, min_secs: 20, resolve_names: true, ignore: Vec::new(), ignore_ports: Vec::new() }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct TelemetryConfig {
    pub enabled: bool,
    pub sample_secs: u64,
    pub mangohud_log_dir: String,
    pub gpu_index: u32,
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        TelemetryConfig { enabled: true, sample_secs: 2, mangohud_log_dir: String::new(), gpu_index: 0 }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ThemeConfig {
    pub wal_colors_path: String,
}

impl ThemeConfig {
    pub fn colors_path(&self) -> PathBuf {
        if !self.wal_colors_path.trim().is_empty() {
            return crate::util::expand_tilde(self.wal_colors_path.trim());
        }
        crate::util::cache_dir().join("wal/colors.json")
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct WebConfig {
    pub enabled: bool,
    pub bind: String,
    pub port: u16,
    pub allowed_hosts: Vec<String>,
}

impl Default for WebConfig {
    fn default() -> Self {
        WebConfig { enabled: true, bind: "127.0.0.1".into(), port: 7842, allowed_hosts: Vec::new() }
    }
}

impl WebConfig {
    /// Bound to loopback only (the default): the dashboard is private to this machine.
    pub fn loopback(&self) -> bool {
        matches!(self.bind.trim(), "127.0.0.1" | "localhost" | "::1" | "[::1]") || self.bind.starts_with("127.")
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct BackupConfig {
    pub enabled: bool,
    pub interval_days: i64,
    pub keep: usize,
}

impl Default for BackupConfig {
    fn default() -> Self {
        BackupConfig { enabled: true, interval_days: 7, keep: 8 }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SoberConfig {
    pub log_dirs: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            poll_interval_secs: 5,
            exclude_steam: true,
            track_roblox: true,
            resolve_roblox_names: true,
            min_session_secs: 10,
            use_builtin_ignores: true,
            ignore: vec![],
            native_games: vec![],
            timezone: "Europe/Stockholm".into(),
            hop_merge_secs: 90,
            steamgriddb_api_key: String::new(),
            aliases: BTreeMap::new(),
            sober: SoberConfig::default(),
            web: WebConfig::default(),
            backup: BackupConfig::default(),
            telemetry: TelemetryConfig::default(),
            theme: ThemeConfig::default(),
            daemon: DaemonConfig::default(),
            sources: SourcesConfig::default(),
            metrics: MetricsConfig::default(),
            mangohud: MangohudConfig::default(),
            ui: UiConfig::default(),
            servers: ServersConfig::default(),
            artwork: ArtworkConfig::default(),
            sync: SyncConfig::default(),
        }
    }
}

pub fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home_dir().join(".config"))
        .join("pb-track")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

impl Config {
    /// Load the config, writing the commented default file if none exists.
    pub fn load_or_create() -> Result<Config> {
        let path = config_path();
        if !path.exists() {
            std::fs::create_dir_all(config_dir())?;
            std::fs::write(&path, DEFAULT_CONFIG)
                .with_context(|| format!("writing {}", path.display()))?;
        } else {
            add_missing_sections(&path);
        }
        Self::load_from(&path)
    }

    pub fn load_from(path: &Path) -> Result<Config> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))?;
        let mut cfg: Config =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        cfg.poll_interval_secs = cfg.poll_interval_secs.clamp(1, 300);
        cfg.hop_merge_secs = cfg.hop_merge_secs.clamp(0, 3600);
        cfg.telemetry.sample_secs = cfg.telemetry.sample_secs.clamp(1, 60);
        cfg.daemon.poll_interval_ms = cfg.daemon.poll_interval_ms.map(|v| v.clamp(250, 5000));
        cfg.min_session_secs = cfg.min_session_secs.clamp(0, 3600);
        let m = &mut cfg.mangohud;
        m.ingest_interval_secs = m.ingest_interval_secs.clamp(5, 3600);
        m.retention_hours = m.retention_hours.max(24);
        m.trim_secs = m.trim_secs.clamp(0.0, 300.0);
        m.min_fps = m.min_fps.clamp(0.0, 1000.0);
        m.max_frametime_ms = m.max_frametime_ms.clamp(10.0, 10_000.0);
        m.log_interval_ms = m.log_interval_ms.clamp(10, 10_000);
        cfg.servers.min_secs = cfg.servers.min_secs.clamp(5, 600);
        cfg.artwork.retry_days = cfg.artwork.retry_days.clamp(1, 365);
        cfg.apply_env();
        let s = &mut cfg.sync;
        s.interval_secs = s.interval_secs.clamp(60, 86_400);
        s.live_secs = s.live_secs.clamp(2, 300);
        if !matches!(s.mode.as_str(), "off" | "push" | "receive") {
            s.mode = "off".into();
        }
        Ok(cfg)
    }

    /// Deployment overrides from the environment (containers, systemd drop-ins).
    pub fn apply_env(&mut self) {
        let var = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        if let Some(b) = var("PB_TRACK_BIND") {
            self.web.bind = b;
        }
        if let Some(p) = var("PB_TRACK_PORT").and_then(|p| p.parse().ok()) {
            self.web.port = p;
        }
        if let Some(m) = var("PB_TRACK_SYNC_MODE") {
            self.sync.mode = m.to_lowercase();
        }
        if let Some(t) = var("PB_TRACK_SYNC_TOKEN") {
            self.sync.token = t;
        }
        if let Some(u) = var("PB_TRACK_SYNC_URL") {
            self.sync.server_url = u;
        }
    }

    /// Effective /proc poll interval in milliseconds.
    pub fn poll_ms(&self) -> u64 {
        self.daemon.poll_interval_ms.unwrap_or(self.poll_interval_secs * 1000).clamp(250, 300_000)
    }

    /// Steam games are tracked (sources.steam, else !exclude_steam).
    pub fn steam_enabled(&self) -> bool {
        self.sources.steam.unwrap_or(!self.exclude_steam)
    }

    /// Is a detection source turned on?
    pub fn source_enabled(&self, source: &str) -> bool {
        match source {
            "steam" => self.steam_enabled(),
            "wine" => self.sources.wine,
            "epic" => self.sources.epic,
            "heroic_lutris" => self.sources.heroic_lutris,
            "flatpak_sober" => self.sources.flatpak_sober,
            "native" => self.sources.native,
            _ => true,
        }
    }

    pub fn title(&self) -> &str {
        let t = self.ui.title.trim();
        if t.is_empty() { "pb-track" } else { t }
    }

    /// The configured time zone (falls back to Europe/Stockholm if the name is unknown).
    pub fn tz(&self) -> chrono_tz::Tz {
        self.timezone.parse().unwrap_or(chrono_tz::Europe::Stockholm)
    }

    fn matches(pattern: &str, key: &str, raw: &str) -> bool {
        let p = pattern.to_lowercase();
        let raw_l = raw.to_lowercase();
        glob_match(&p, &raw_l)
            || glob_match(&p, &stem(&raw_l))
            || glob_match(&p, &key.to_lowercase())
    }

    pub fn is_builtin_ignored(&self, raw: &str) -> bool {
        self.use_builtin_ignores
            && BUILTIN_IGNORES.iter().any(|p| Self::matches(p, "", raw))
    }

    /// Server tracking is on for this game (not opted out in [servers] ignore).
    pub fn servers_for(&self, key: &str, raw: &str) -> bool {
        self.servers.track_servers && !self.servers.ignore.iter().any(|p| Self::matches(p, key, raw))
    }

    pub fn is_user_ignored(&self, key: &str, raw: &str) -> bool {
        self.ignore.iter().any(|p| Self::matches(p, key, raw))
    }

    #[cfg(test)]
    pub fn is_ignored(&self, key: &str, raw: &str) -> bool {
        self.is_user_ignored(key, raw) || self.is_builtin_ignored(raw)
    }

    pub fn alias(&self, key: &str, raw: &str) -> Option<&str> {
        self.aliases
            .iter()
            .find(|(k, _)| Self::matches(k, key, raw))
            .map(|(_, v)| v.as_str())
    }

    /// Human-friendly name for a game: alias, else a cleaned-up raw name.
    pub fn display_name(&self, key: &str, raw: &str) -> String {
        self.display_name_t(key, raw, None)
    }

    /// Alias, else a store title (Steam/Epic/Heroic/Lutris), else a cleaned-up raw name.
    pub fn display_name_t(&self, key: &str, raw: &str, title: Option<&str>) -> String {
        if let Some(a) = self.alias(key, raw) {
            return a.to_string();
        }
        if key == "roblox" {
            return "Roblox".to_string();
        }
        if let Some(t) = title.map(str::trim).filter(|t| !t.is_empty()) {
            return t.to_string();
        }
        let rl = raw.to_lowercase();
        if let Some((_, n)) = KNOWN_NAMES.iter().find(|(k, _)| *k == rl) {
            return n.to_string();
        }
        if rl.ends_with(".exe") {
            let st = stem(raw);
            // Unreal Engine: "Game-Win64-Shipping" → "Game".
            for suf in ["-Win64-Shipping", "-WinGDK-Shipping", "-Shipping"] {
                if st.len() > suf.len() && st.to_lowercase().ends_with(&suf.to_lowercase()) {
                    return st[..st.len() - suf.len()].to_string();
                }
            }
            return st;
        }
        raw.to_string()
    }

    /// Sober log directories: configured ones, or the known locations.
    pub fn sober_log_dirs(&self) -> Vec<PathBuf> {
        if !self.sober.log_dirs.is_empty() {
            return self.sober.log_dirs.iter().map(|d| crate::util::expand_tilde(d)).collect();
        }
        let base = home_dir().join(".var/app/org.vinegarhq.Sober");
        let mut dirs = Vec::new();
        // A non-flatpak Sober (or a custom XDG_DATA_HOME) keeps logs here.
        if let Some(x) = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute()) {
            dirs.push(x.join("sober/sober_logs"));
        }
        dirs.extend([
            base.join("data/sober/sober_logs"),
            base.join("data/sober/appData/logs"),
            base.join("data/sober/logs"),
            home_dir().join(".local/share/sober/sober_logs"),
        ]);
        dirs.dedup();
        dirs
    }
}

/// Append documented sections that older config files don't have yet.
fn add_missing_sections(path: &Path) {
    let Ok(text) = std::fs::read_to_string(path) else { return };
    let has = |name: &str| text.lines().any(|l| l.trim() == name);
    let mut extra = String::new();
    if !has("[telemetry]") {
        extra.push_str(TELEMETRY_BLOCK);
    }
    if !has("[theme]") {
        extra.push_str(THEME_BLOCK);
    }
    for (name, block) in [
        ("[daemon]", DAEMON_BLOCK),
        ("[sources]", SOURCES_BLOCK),
        ("[metrics]", METRICS_BLOCK),
        ("[mangohud]", MANGOHUD_BLOCK),
        ("[ui]", UI_BLOCK),
        ("[servers]", SERVERS_BLOCK),
        ("[artwork]", ARTWORK_BLOCK),
        ("[sync]", SYNC_BLOCK),
    ] {
        if !has(name) {
            extra.push_str(block);
        }
    }
    if extra.is_empty() {
        return;
    }
    // Only if the result still parses (never break a hand-edited file).
    let new = format!("{}{}{}", text, if text.ends_with('\n') { "" } else { "\n" }, extra);
    if toml::from_str::<Config>(&new).is_ok() {
        let tmp = path.with_extension("toml.tmp");
        if std::fs::write(&tmp, &new).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

// ---------- comment-preserving edits ----------

pub fn edit_doc(f: impl FnOnce(&mut toml_edit::DocumentMut) -> bool) -> Result<bool> {
    // Make sure the file exists with defaults first.
    Config::load_or_create()?;
    let path = config_path();
    let text = std::fs::read_to_string(&path)?;
    let mut doc: toml_edit::DocumentMut =
        text.parse().with_context(|| format!("parsing {}", path.display()))?;
    let changed = f(&mut doc);
    if changed {
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, doc.to_string())?;
        std::fs::rename(&tmp, &path)?;
    }
    Ok(changed)
}

pub fn ensure_table<'a>(doc: &'a mut toml_edit::DocumentMut, name: &str) -> &'a mut toml_edit::Table {
    if !doc.contains_table(name) {
        doc[name] = toml_edit::table();
    }
    doc[name].as_table_mut().expect("table")
}

fn ensure_array<'a>(doc: &'a mut toml_edit::DocumentMut, name: &str) -> &'a mut toml_edit::Array {
    if doc.get(name).and_then(|v| v.as_array()).is_none() {
        doc[name] = toml_edit::value(toml_edit::Array::new());
    }
    doc[name].as_array_mut().expect("array")
}

/// Turn server tracking on or off for one game (`[servers] ignore`, by game key).
pub fn set_server_tracking(key: &str, track: bool) -> Result<bool> {
    edit_doc(|doc| {
        let t = ensure_table(doc, "servers");
        if t.get("ignore").and_then(|v| v.as_array()).is_none() {
            t.insert("ignore", toml_edit::value(toml_edit::Array::new()));
        }
        let arr = t["ignore"].as_array_mut().expect("array");
        let pos = arr.iter().position(|v| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case(key)));
        match (track, pos) {
            (true, Some(i)) => {
                arr.remove(i);
                true
            }
            (false, None) => {
                arr.push(key);
                true
            }
            _ => false,
        }
    })
}

pub fn set_alias(raw: &str, name: &str) -> Result<bool> {
    edit_doc(|doc| {
        let t = ensure_table(doc, "aliases");
        // Replace any existing alias for the same raw name, whatever its case.
        let existing: Vec<String> = t
            .iter()
            .map(|(k, _)| k.to_string())
            .filter(|k| k.eq_ignore_ascii_case(raw))
            .collect();
        for k in existing {
            t.remove(&k);
        }
        t.insert(raw, toml_edit::value(name));
        true
    })
}

pub fn remove_alias(candidates: &[String]) -> Result<bool> {
    edit_doc(|doc| {
        let Some(t) = doc.get_mut("aliases").and_then(|v| v.as_table_mut()) else {
            return false;
        };
        let keys: Vec<String> = t
            .iter()
            .map(|(k, _)| k.to_string())
            .filter(|k| candidates.iter().any(|c| c.eq_ignore_ascii_case(k)))
            .collect();
        for k in &keys {
            t.remove(k);
        }
        !keys.is_empty()
    })
}

pub fn add_ignore(raw: &str) -> Result<bool> {
    edit_doc(|doc| {
        let arr = ensure_array(doc, "ignore");
        if arr.iter().any(|v| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case(raw))) {
            return false;
        }
        arr.push(raw);
        true
    })
}

pub fn remove_ignore(candidates: &[String]) -> Result<bool> {
    edit_doc(|doc| {
        let Some(arr) = doc.get_mut("ignore").and_then(|v| v.as_array_mut()) else {
            return false;
        };
        let before = arr.len();
        arr.retain(|v| {
            !v.as_str()
                .is_some_and(|s| candidates.iter().any(|c| c.eq_ignore_ascii_case(s)))
        });
        arr.len() != before
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_parses() {
        let c: Config = toml::from_str(DEFAULT_CONFIG).unwrap();
        assert!(c.exclude_steam);
        assert_eq!(c.poll_interval_secs, 5);
    }

    #[test]
    fn env_overrides_and_sync_defaults() {
        let (_g, root) = crate::util::test_env();
        let path = root.join("config/c.toml");
        std::fs::write(&path, DEFAULT_CONFIG).unwrap();
        let c = Config::load_from(&path).unwrap();
        assert_eq!(c.sync.mode_label(), "standalone");
        assert!(c.web.loopback());
        std::env::set_var("PB_TRACK_BIND", "0.0.0.0");
        std::env::set_var("PB_TRACK_SYNC_MODE", "receive");
        std::env::set_var("PB_TRACK_SYNC_TOKEN", "t0k3n");
        let c = Config::load_from(&path).unwrap();
        for k in ["PB_TRACK_BIND", "PB_TRACK_SYNC_MODE", "PB_TRACK_SYNC_TOKEN"] {
            std::env::remove_var(k);
        }
        assert!(!c.web.loopback());
        assert!(c.sync.is_receive());
        assert_eq!(c.sync.token, "t0k3n");
        assert!(!format!("{:?}", c.sync).contains("t0k3n"));
    }

    #[test]
    fn ignores_and_aliases() {
        let mut c = Config::default();
        assert!(c.is_ignored("wine:eadesktop.exe", "EADesktop.exe"));
        assert!(c.is_ignored("wine:upc.exe", "upc.exe"));
        assert!(c.is_ignored("x", "UnityCrashHandler64.exe"));
        assert!(c.is_ignored("x", "Battle.net.exe"));
        assert!(!c.is_ignored("wine:bf2042.exe", "BF2042.exe"));
        c.aliases.insert("bf2042.EXE".into(), "Battlefield 2042".into());
        assert_eq!(c.display_name("wine:bf2042.exe", "BF2042.exe"), "Battlefield 2042");
        assert_eq!(c.display_name("wine:foo.exe", "Foo.exe"), "Foo");
        c.ignore.push("foo".into());
        assert!(c.is_ignored("wine:foo.exe", "Foo.exe"));
    }
}
