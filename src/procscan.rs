//! Low-overhead game detection straight from /proc.
//!
//! Each tick reads /proc/<pid>/cmdline for processes owned by the current user.
//! Classification (string parsing, environ reads) is cached per (pid, cmdline hash),
//! so a steady state costs one small read per process.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::os::unix::fs::MetadataExt;

use crate::config::Config;
use crate::util::basename;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Roblox,
    Wine,
    Steam,
    Native,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Roblox => "roblox",
            Kind::Wine => "wine",
            Kind::Steam => "steam",
            Kind::Native => "native",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Detected {
    pub key: String,
    pub raw_name: String,
    pub kind: Kind,
    pub exe_path: String,
    /// Steam (or Proton-under-Steam) already tracks this game.
    pub is_steam: bool,
    pub pid: u32,
    /// Every process of this game (filled in by `scan`).
    pub pids: Vec<u32>,
    /// Where the game came from: ea, ubisoft, battlenet, steam, wine, native, roblox.
    pub launcher: &'static str,
    /// How it was started, when known: lutris, heroic, bottles, umu, steam.
    pub runner: Option<&'static str>,
    /// Never tracked, whatever the config says (e.g. OpenDeck plugin helpers).
    pub forced_ignore: Option<&'static str>,
}

impl Default for Detected {
    fn default() -> Self {
        Detected {
            key: String::new(),
            raw_name: String::new(),
            kind: Kind::Native,
            exe_path: String::new(),
            is_steam: false,
            pid: 0,
            pids: Vec::new(),
            launcher: "native",
            runner: None,
            forced_ignore: None,
        }
    }
}

pub struct Scanner {
    uid: u32,
    cache: HashMap<u32, (u64, Option<Detected>)>,
}

impl Default for Scanner {
    fn default() -> Self {
        Self::new()
    }
}

const WINE_LOADERS: &[&str] = &["wine", "wine64", "wine-preloader", "wine64-preloader"];
const STEAM_RUNTIME_DIRS: &[&str] =
    &["proton", "steamlinuxruntime", "steam linux runtime", "steamworks shared", "steamvr"];

impl Scanner {
    pub fn new() -> Self {
        let uid = std::fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(0);
        Scanner { uid, cache: HashMap::new() }
    }

    /// Drop cached classifications (call after the config changes).
    pub fn invalidate(&mut self) {
        self.cache.clear();
    }

    /// Every process of ours that classifies as a game candidate, before filtering.
    pub fn raw_scan(&mut self, cfg: &Config) -> Vec<Detected> {
        let mut out = Vec::new();
        let mut alive = Vec::new();
        let self_pid = std::process::id();
        let Ok(dir) = std::fs::read_dir("/proc") else { return out };
        for entry in dir.flatten() {
            let name = entry.file_name();
            let Some(pid) = name.to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
            if pid == self_pid {
                continue;
            }
            match entry.metadata() {
                Ok(m) if m.uid() == self.uid => {}
                _ => continue,
            }
            let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else { continue };
            if cmdline.is_empty() {
                continue;
            }
            alive.push(pid);
            let mut h = DefaultHasher::new();
            cmdline.hash(&mut h);
            let hash = h.finish();
            let det = match self.cache.get(&pid) {
                Some((hh, d)) if *hh == hash => d.clone(),
                _ => {
                    let d = classify(pid, &cmdline, cfg);
                    self.cache.insert(pid, (hash, d.clone()));
                    d
                }
            };
            if let Some(d) = det {
                out.push(d);
            }
        }
        if self.cache.len() > alive.len() {
            let alive: std::collections::HashSet<u32> = alive.into_iter().collect();
            self.cache.retain(|pid, _| alive.contains(pid));
        }
        out
    }

    /// Games to track right now, filtered by the config and de-duplicated by key.
    pub fn scan(&mut self, cfg: &Config) -> Vec<Detected> {
        let mut by_key: HashMap<String, Detected> = HashMap::new();
        for d in self.raw_scan(cfg) {
            if filter_reason(cfg, &d).is_some() {
                continue;
            }
            let pid = d.pid;
            by_key.entry(d.key.clone()).or_insert(d).pids.push(pid);
        }
        let mut v: Vec<Detected> = by_key.into_values().collect();
        v.sort_by(|a, b| a.key.cmp(&b.key));
        v
    }
}

/// Why a candidate is not tracked, if it isn't.
pub fn filter_reason(cfg: &Config, d: &Detected) -> Option<&'static str> {
    if let Some(r) = d.forced_ignore {
        return Some(r);
    }
    if d.kind == Kind::Roblox {
        return (!cfg.track_roblox).then_some("track_roblox = false");
    }
    if d.is_steam && cfg.exclude_steam {
        return Some("Steam game (exclude_steam = true)");
    }
    if cfg.is_user_ignored(&d.key, &d.raw_name) {
        return Some("ignored in config");
    }
    if cfg.is_builtin_ignored(&d.raw_name) {
        return Some("built-in ignore (launcher/helper)");
    }
    None
}

fn split_args(cmdline: &[u8]) -> Vec<String> {
    cmdline
        .split(|b| *b == 0)
        .filter(|a| !a.is_empty())
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect()
}

/// Extract the "...\Game.exe" path from one argument (Wine may store the whole
/// Windows command line, quotes and arguments included, in argv[0]).
fn exe_in_arg(arg: &str) -> Option<String> {
    let lower = arg.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(".exe") {
        let end = from + i + 4;
        let next = lower.as_bytes().get(end).copied();
        if matches!(next, None | Some(b' ') | Some(b'"') | Some(b'\'')) {
            let path = arg[..end].trim_start_matches(['"', '\'']);
            // If there was an opening quote, keep only what's inside it.
            let path = path.rsplit('"').next().unwrap_or(path).trim();
            if !path.is_empty() {
                return Some(path.to_string());
            }
        }
        from = end;
    }
    None
}

fn wine_exe(args: &[String]) -> Option<String> {
    let argv0 = args.first()?;
    let base0 = basename(argv0).to_ascii_lowercase();
    if WINE_LOADERS.contains(&base0.as_str()) {
        return args[1..]
            .iter()
            .filter(|a| !WINE_LOADERS.contains(&basename(a).to_ascii_lowercase().as_str()))
            .find_map(|a| exe_in_arg(a));
    }
    // Wine rewrites argv[0] to the Windows path of the running .exe.
    let looks_windows = argv0.contains('\\') || argv0.as_bytes().get(1) == Some(&b':');
    if looks_windows || base0.ends_with(".exe") || base0.contains(".exe ") {
        return exe_in_arg(argv0);
    }
    None
}

fn is_windows_system_path(norm: &str) -> bool {
    norm.starts_with("c:/windows/") || norm.contains("/drive_c/windows/")
}

/// Steam library game directory name from a path containing ".../steamapps/common/<Dir>/...".
fn steam_common_dir(norm_lower: &str, original: &str) -> Option<String> {
    let marker = "/steamapps/common/";
    let i = norm_lower.find(marker)? + marker.len();
    let rest = &original[i..];
    let dir = rest.split(['/', '\\']).next()?;
    if dir.is_empty() {
        return None;
    }
    let dl = dir.to_ascii_lowercase();
    if STEAM_RUNTIME_DIRS.iter().any(|r| dl.starts_with(r)) {
        return None;
    }
    Some(dir.to_string())
}

fn read_environ(pid: u32) -> Vec<(String, String)> {
    let Ok(raw) = std::fs::read(format!("/proc/{pid}/environ")) else { return vec![] };
    raw.split(|b| *b == 0)
        .filter_map(|kv| {
            let s = String::from_utf8_lossy(kv);
            let (k, v) = s.split_once('=')?;
            Some((k.to_string(), v.to_string()))
        })
        .collect()
}

/// Steam sets SteamAppId for games it launches. Non-Steam shortcuts get 0 or a
/// high-bit id, and umu (Lutris/Heroic) reuses these vars for non-Steam copies.
fn env_says_steam(env: &[(String, String)]) -> bool {
    let wrapped = env.iter().any(|(k, _)| {
        k.starts_with("UMU_") || k == "GAMEID" || k.starts_with("LUTRIS_")
            || k.starts_with("HEROIC") || k.starts_with("BOTTLES")
    });
    if wrapped {
        return false;
    }
    env.iter().any(|(k, v)| {
        (k == "SteamAppId" || k == "STEAM_COMPAT_APP_ID")
            && v.parse::<u64>().is_ok_and(|id| id > 0 && id < 0x8000_0000)
    })
}

/// Classify a process and tag it with its launcher / runner.
pub fn classify(pid: u32, cmdline: &[u8], cfg: &Config) -> Option<Detected> {
    let mut d = classify_inner(pid, cmdline, cfg)?;
    let joined = String::from_utf8_lossy(cmdline).replace('\\', "/").to_ascii_lowercase();
    if joined.contains("/.config/opendeck/plugins/") || d.exe_path.replace('\\', "/").to_ascii_lowercase().contains("/.config/opendeck/plugins/") {
        d.forced_ignore = Some("OpenDeck plugin helper");
    }
    match d.kind {
        Kind::Roblox => d.launcher = "roblox",
        Kind::Steam => {
            d.launcher = "steam";
            d.runner = Some("steam");
        }
        Kind::Native => d.launcher = "native",
        Kind::Wine => {
            let env = read_environ(pid);
            let ancestors = ancestor_names(pid);
            let (launcher, runner) = detect_launcher(&d.exe_path, &env, &ancestors);
            d.launcher = if d.is_steam { "steam" } else { launcher };
            d.runner = if d.is_steam { Some("steam") } else { runner };
        }
    }
    Some(d)
}

/// argv[0] basenames of the parent chain (closest first), lowercased.
pub fn ancestor_names(pid: u32) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = pid;
    for _ in 0..24 {
        let Some(pp) = parent_pid(cur) else { break };
        if pp <= 1 {
            break;
        }
        if let Ok(c) = std::fs::read(format!("/proc/{pp}/cmdline")) {
            let args = split_args(&c);
            if let Some(a0) = args.first() {
                out.push(basename(a0).to_ascii_lowercase());
            }
            // Wrappers such as `python3 /usr/bin/lutris` hide behind an interpreter.
            if let Some(a1) = args.get(1) {
                out.push(basename(a1).to_ascii_lowercase());
            }
        }
        cur = pp;
    }
    out
}

fn parent_pid(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Field 4, after the parenthesised comm (which may contain spaces).
    let rest = &stat[stat.rfind(')')? + 2..];
    rest.split_whitespace().nth(1)?.parse().ok()
}

const EA_NAMES: &[&str] = &["eadesktop.exe", "eabackgroundservice.exe", "link2ea.exe", "ealauncher.exe", "origin.exe"];
const UBI_NAMES: &[&str] = &["upc.exe", "ubisoftconnect.exe", "uplaywebcore.exe", "ubisoftgamelauncher.exe", "ubisoftgamelauncher64.exe", "uplay.exe"];
const BNET_NAMES: &[&str] = &["battle.net.exe", "agent.exe", "blizzarderror.exe", "battle.net launcher.exe"];

/// Work out which store launched a Wine game, from its parents, path and environment.
pub fn detect_launcher(exe: &str, env: &[(String, String)], ancestors: &[String]) -> (&'static str, Option<&'static str>) {
    let has = |names: &[&str]| ancestors.iter().any(|a| names.contains(&a.as_str()));
    let path = exe.replace('\\', "/").to_ascii_lowercase();
    let prefix = env
        .iter()
        .find(|(k, _)| k == "WINEPREFIX")
        .map(|(_, v)| v.to_ascii_lowercase())
        .unwrap_or_default();
    let hay = format!("{path} {prefix}");
    let any = |toks: &[&str]| toks.iter().any(|t| hay.contains(t));

    let launcher = if has(EA_NAMES) || any(&["/ea games/", "/electronic arts/", "/origin games/", "ea-app", "ea_app", "eaapp", "/ea app", "electronic-arts"]) {
        "ea"
    } else if has(UBI_NAMES) || any(&["/ubisoft/", "ubisoft-connect", "ubisoft_connect", "ubisoftconnect", "uplay"]) {
        "ubisoft"
    } else if has(BNET_NAMES) || any(&["/battle.net/", "battlenet", "battle-net", "battle_net", "/blizzard"]) {
        "battlenet"
    } else {
        "wine"
    };

    let key = |k: &str| env.iter().any(|(ek, _)| ek == k || ek.starts_with(k));
    let anc = |n: &str| ancestors.iter().any(|a| a.contains(n));
    let runner = if key("LUTRIS_") || anc("lutris") {
        Some("lutris")
    } else if key("HEROIC") || anc("heroic") {
        Some("heroic")
    } else if key("BOTTLES") || anc("bottles") || prefix.contains("/bottles/") {
        Some("bottles")
    } else if key("UMU_") || anc("umu-run") {
        Some("umu")
    } else {
        None
    };
    (launcher, runner)
}

fn classify_inner(pid: u32, cmdline: &[u8], cfg: &Config) -> Option<Detected> {
    let args = split_args(cmdline);
    let argv0 = args.first()?;
    let base0 = basename(argv0);
    let base0_l = base0.to_ascii_lowercase();

    // --- Roblox via Sober (flatpak org.vinegarhq.Sober) ---
    // The Sober binary itself, or the flatpak/bwrap process that launched it.
    // A bare mention of the app id in a path (ls, editors, tail -f on its logs) doesn't count.
    let app_id_arg = args.iter().skip(1).any(|a| {
        a == "org.vinegarhq.Sober" || a.ends_with("=org.vinegarhq.Sober") || a.starts_with("org.vinegarhq.Sober/")
    });
    let launcher = base0_l == "bwrap" || (base0_l == "flatpak" && args.get(1).is_some_and(|a| a == "run"));
    let mut is_sober = (base0_l.starts_with("sober") && !base0_l.ends_with(".exe")) || (launcher && app_id_arg);
    if !is_sober && !argv0.contains('\\') && !base0_l.ends_with(".exe") {
        // Fallback: the kernel's process name (covers argv[0] being rewritten).
        let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
        is_sober = comm.trim().eq_ignore_ascii_case("sober");
    }
    if is_sober {
        return Some(Detected {
            key: "roblox".into(),
            raw_name: "Roblox (Sober)".into(),
            kind: Kind::Roblox,
            exe_path: argv0.clone(),
            is_steam: false,
            pid,
            ..Default::default()
        });
    }

    // --- Windows games under Wine / Proton ---
    if let Some(exe) = wine_exe(&args) {
        let norm = exe.replace('\\', "/").to_ascii_lowercase();
        if is_windows_system_path(&norm) {
            return None;
        }
        let name = basename(&exe).to_string();
        if let Some(dir) = steam_common_dir(&norm, &exe.replace('\\', "/")) {
            // Proton game from a Steam library: one key per Steam game, which
            // also lines up with the native Steam detection below.
            return Some(Detected {
                key: format!("steam:{}", dir.to_lowercase()),
                raw_name: dir,
                kind: Kind::Steam,
                exe_path: exe,
                is_steam: true,
                pid,
                ..Default::default()
            });
        }
        let is_steam = norm.contains("/steamapps/") || env_says_steam(&read_environ(pid));
        return Some(Detected {
            key: format!("wine:{}", name.to_lowercase()),
            raw_name: name,
            kind: Kind::Wine,
            exe_path: exe,
            is_steam,
            pid,
            ..Default::default()
        });
    }

    // --- Native games from a Steam library (only matters if exclude_steam = false) ---
    if !cfg.exclude_steam && base0_l != "steam" && base0_l != "steamwebhelper" {
        for a in &args {
            let norm = a.replace('\\', "/");
            if let Some(dir) = steam_common_dir(&norm.to_ascii_lowercase(), &norm) {
                return Some(Detected {
                    key: format!("steam:{}", dir.to_lowercase()),
                    raw_name: dir,
                    kind: Kind::Steam,
                    exe_path: a.clone(),
                    is_steam: true,
                    pid,
                    ..Default::default()
                });
            }
        }
    }

    // --- User-listed native Linux games ---
    if !cfg.native_games.is_empty() {
        let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
        let comm = comm.trim().to_ascii_lowercase();
        let hit = cfg.native_games.iter().find(|g| {
            let g = g.to_ascii_lowercase();
            crate::util::glob_match(&g, &base0_l) || crate::util::glob_match(&g, &comm)
        });
        if let Some(g) = hit {
            return Some(Detected {
                key: format!("native:{}", g.to_lowercase()),
                raw_name: g.clone(),
                kind: Kind::Native,
                exe_path: argv0.clone(),
                is_steam: false,
                pid,
                ..Default::default()
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cl(args: &[&str]) -> Vec<u8> {
        let mut v = Vec::new();
        for a in args {
            v.extend_from_slice(a.as_bytes());
            v.push(0);
        }
        v
    }

    fn c(args: &[&str]) -> Option<Detected> {
        classify(999_999_999, &cl(args), &Config::default())
    }

    #[test]
    fn wine_game_argv0() {
        let d = c(&[r"C:\Program Files\EA Games\Battlefield 2042\BF2042.exe"]).unwrap();
        assert_eq!(d.key, "wine:bf2042.exe");
        assert_eq!(d.raw_name, "BF2042.exe");
        assert!(!d.is_steam);
    }

    #[test]
    fn wine_loader_form() {
        let d = c(&["/usr/bin/wine64-preloader", "/usr/bin/wine64", "/games/foo/Foo.exe", "-dx12"]).unwrap();
        assert_eq!(d.raw_name, "Foo.exe");
        let d = c(&["wine", r#""C:\Games\Bar Game\Bar.exe" -windowed"#]).unwrap();
        assert_eq!(d.raw_name, "Bar.exe");
    }

    #[test]
    fn windows_system_ignored() {
        assert!(c(&[r"C:\windows\system32\services.exe"]).is_none());
        assert!(c(&[r"C:\windows\explorer.exe", "/desktop"]).is_none());
        assert!(c(&["/home/u/.wine/drive_c/windows/system32/winedevice.exe"]).is_none());
    }

    #[test]
    fn launcher_filtered() {
        let cfg = Config::default();
        let d = c(&[r"C:\Program Files\Electronic Arts\EA Desktop\EA Desktop\EADesktop.exe"]).unwrap();
        assert!(filter_reason(&cfg, &d).is_some());
        let d = c(&[r"C:\Program Files (x86)\Ubisoft\Ubisoft Game Launcher\upc.exe"]).unwrap();
        assert!(filter_reason(&cfg, &d).is_some());
        let d = c(&[r"C:\Program Files (x86)\Battle.net\Battle.net.exe", "--from-launcher"]).unwrap();
        assert!(filter_reason(&cfg, &d).is_some());
    }

    #[test]
    fn steam_proton() {
        let d = c(&[r"Z:\home\u\.local\share\Steam\steamapps\common\Elden Ring\Game\eldenring.exe"]).unwrap();
        assert_eq!(d.key, "steam:elden ring");
        assert!(d.is_steam);
        assert!(filter_reason(&Config::default(), &d).is_some());
    }

    #[test]
    fn non_exe_ignored() {
        assert!(c(&["/usr/bin/vim", "notes.txt"]).is_none());
        assert!(c(&["/usr/bin/python3", "/usr/bin/lutris"]).is_none());
    }

    #[test]
    fn opendeck_ignored() {
        let d = c(&[r"Z:\home\alice\.config\opendeck\plugins\com.barraider.supermacro.sdPlugin\com.barraider.supermacro.exe"]).unwrap();
        assert_eq!(d.forced_ignore, Some("OpenDeck plugin helper"));
        assert!(filter_reason(&Config::default(), &d).is_some());
        let d = c(&["/usr/bin/wine", "/home/alice/.config/opendeck/plugins/x/Autoclicker.exe"]).unwrap();
        assert!(d.forced_ignore.is_some());
    }

    #[test]
    fn launchers() {
        let none: Vec<(String, String)> = vec![];
        let anc = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(detect_launcher(r"C:\Games\BF\BF2042.exe", &none, &anc(&["eadesktop.exe", "wineserver"])).0, "ea");
        assert_eq!(detect_launcher(r"C:\Program Files (x86)\Ubisoft\Ubisoft Game Launcher\games\AC\ac.exe", &none, &[]).0, "ubisoft");
        assert_eq!(detect_launcher(r"C:\Games\Overwatch\Overwatch.exe", &none, &anc(&["battle.net.exe"])).0, "battlenet");
        let env = vec![("WINEPREFIX".to_string(), "/home/u/Games/ea-app".to_string()), ("LUTRIS_GAME_UUID".to_string(), "x".to_string())];
        assert_eq!(detect_launcher(r"C:\Games\Foo\foo.exe", &env, &[]), ("ea", Some("lutris")));
        assert_eq!(detect_launcher(r"C:\Games\Foo\foo.exe", &none, &anc(&["python3", "heroic"])), ("wine", Some("heroic")));
    }

    #[test]
    fn sober() {
        assert_eq!(c(&["/app/bin/sober"]).unwrap().key, "roblox");
        assert_eq!(c(&["bwrap", "--args", "40", "org.vinegarhq.Sober"]).unwrap().key, "roblox");
        assert_eq!(c(&["/usr/bin/flatpak", "run", "--branch=stable", "org.vinegarhq.Sober"]).unwrap().key, "roblox");
        assert!(c(&["flatpak", "update", "org.vinegarhq.Sober"]).is_none());
        assert!(c(&["ls", "/home/u/.var/app/org.vinegarhq.Sober/data"]).is_none());
        assert!(c(&["bash", "-c", "tail -f ~/.var/app/org.vinegarhq.Sober/x.log"]).is_none());
    }
}
