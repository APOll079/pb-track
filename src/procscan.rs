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
    /// Detection source for the [sources] toggles: steam, wine, epic,
    /// heroic_lutris, flatpak_sober, native.
    pub source: &'static str,
    /// Store title (Steam appmanifest, Epic manifest), when known.
    pub title: Option<String>,
    /// Compatibility tool / runtime, e.g. "GE-Proton9-20", "wine-9.0", "native".
    pub runtime: Option<String>,
    /// Processes started for the same launcher game (Lutris/Heroic/Steam/Epic id).
    pub group: Option<String>,
    /// Anti-cheat / bootstrap stub: never a game, never sampled.
    pub stub: bool,
    /// Found only through a launcher's environment (no explicit config).
    pub auto_native: bool,
    /// Server address from a `+connect <addr>` launch argument (Source games).
    pub connect: Option<String>,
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
            source: "native",
            title: None,
            runtime: None,
            group: None,
            stub: false,
            auto_native: false,
            connect: None,
        }
    }
}

pub struct Scanner {
    uid: u32,
    cache: HashMap<u32, (u64, Option<Detected>)>,
    /// Stub processes seen by the last `scan` (excluded from CPU/RAM sampling).
    pub stub_pids: std::collections::HashSet<u32>,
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
        Scanner { uid, cache: HashMap::new(), stub_pids: Default::default() }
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
        let raw = self.raw_scan(cfg);
        self.stub_pids = raw.iter().filter(|d| d.stub).map(|d| d.pid).collect();
        group_detections(raw.into_iter().filter(|d| filter_reason(cfg, d).is_none()).collect())
    }
}

/// One entry per key with every pid; launcher-started native helpers that share
/// a launcher group with a real game fold into it, and several native binaries of
/// one group fold into the lowest pid's key (stable while the game runs).
pub fn group_detections(list: Vec<Detected>) -> Vec<Detected> {
    let mut by_key: HashMap<String, Detected> = HashMap::new();
    let mut list = list;
    list.sort_by_key(|d| (d.auto_native, d.pid));
    let mut group_owner: HashMap<String, String> = HashMap::new();
    for d in list {
        let pid = d.pid;
        let key = match (&d.group, d.auto_native) {
            (Some(g), true) => group_owner.get(g).cloned().unwrap_or_else(|| d.key.clone()),
            _ => d.key.clone(),
        };
        if let Some(g) = &d.group {
            group_owner.entry(g.clone()).or_insert_with(|| key.clone());
        }
        let e = by_key.entry(key).or_insert(d);
        if !e.pids.contains(&pid) {
            e.pids.push(pid);
        }
    }
    let mut v: Vec<Detected> = by_key.into_values().collect();
    for d in &mut v {
        d.pids.sort_unstable();
    }
    v.sort_by(|a, b| a.key.cmp(&b.key));
    v
}

/// Why a candidate is not tracked, if it isn't.
pub fn filter_reason(cfg: &Config, d: &Detected) -> Option<&'static str> {
    if let Some(r) = d.forced_ignore {
        return Some(r);
    }
    if d.kind == Kind::Roblox {
        return (!cfg.track_roblox).then_some("track_roblox = false");
    }
    if d.is_steam && !cfg.steam_enabled() {
        return Some("Steam game (Steam source off / exclude_steam = true)");
    }
    if !cfg.source_enabled(d.source) {
        return Some(match d.source {
            "wine" => "Wine/Proton source off",
            "epic" => "Epic source off",
            "heroic_lutris" => "Heroic/Lutris source off",
            "flatpak_sober" => "Flatpak/Sober source off",
            "native" => "Native source off",
            _ => "source off",
        });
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
/// Just the path out of an argument that mentions a Steam library, e.g.
/// `--game=/x/steamapps/common/Foo/foo.bin` → `/x/steamapps/common/Foo/foo.bin`.
/// Never more of the argument than the path itself (arguments can hold secrets).
fn steam_path_in_arg(arg: &str) -> String {
    let lower = arg.to_ascii_lowercase();
    let Some(i) = lower.find("/steamapps/common/") else { return String::new() };
    const STOP: &[char] = &['"', '\'', '=', ';', '&', '|', '\n', '\t', '(', ')', '`', '$', '<', '>', ','];
    let start = arg[..i].rfind(STOP).map(|j| j + 1).unwrap_or(0);
    let end = arg[i..].find(STOP).map(|j| i + j).unwrap_or(arg.len());
    // A path never continues past " -flag" / " +cmd".
    let mut path = &arg[start..end];
    for pat in [" -", " +"] {
        if let Some(k) = path[i - start..].find(pat) {
            path = &path[..i - start + k];
        }
    }
    path.trim().to_string()
}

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

/// Classify a process and tag it with its launcher / runner / source.
pub fn classify(pid: u32, cmdline: &[u8], cfg: &Config) -> Option<Detected> {
    let mut d = classify_inner(pid, cmdline, cfg)?;
    let args = split_args(cmdline);
    let joined = String::from_utf8_lossy(cmdline).replace('\\', "/").to_ascii_lowercase();
    if joined.contains("/.config/opendeck/plugins/") || d.exe_path.replace('\\', "/").to_ascii_lowercase().contains("/.config/opendeck/plugins/") {
        d.forced_ignore = Some("OpenDeck plugin helper");
    }
    if d.kind != Kind::Roblox && crate::config::is_stub(&d.raw_name) {
        d.stub = true;
        d.forced_ignore = Some("anti-cheat / bootstrap stub");
    }
    if d.kind == Kind::Roblox {
        d.launcher = "roblox";
        d.source = "flatpak_sober";
        d.runtime = Some("sober".into());
        return Some(d);
    }
    let env = read_environ(pid);
    let anc = ancestor_args(pid);
    let names = ancestor_names_of(&anc);
    // A Minecraft JVM runs inside its launcher's instance directory
    // (…/PrismLauncher/instances/<name>/minecraft, …/ModrinthApp/profiles/<name>).
    let hint_path = if d.key == MINECRAFT_KEY {
        let cwd = std::fs::read_link(format!("/proc/{pid}/cwd")).map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
        format!("{} {cwd}", d.exe_path)
    } else {
        d.exe_path.clone()
    };
    let (launcher, runner) = detect_launcher(&hint_path, &env, &names);
    let steam_id = steam_app_id(&env, &anc);
    d.group = env_group(&env, steam_id, &args);
    d.runtime = detect_runtime(&env, &anc, d.kind);
    let epic_app = crate::stores::epic_app_arg(&args).or_else(|| anc.iter().find_map(|a| crate::stores::epic_app_arg(a)));
    let epic = d.kind == Kind::Wine
        && (epic_app.is_some()
            || names.iter().any(|n| n.starts_with("epicgameslauncher"))
            || env.iter().any(|(k, _)| k.starts_with("LEGENDARY_"))
            || env_val(&env, "HEROIC_APP_SOURCE").is_some_and(|v| v == "epic" || v == "legendary")
            || d.exe_path.replace('\\', "/").to_ascii_lowercase().contains("/epic games/"));
    let gog = env_val(&env, "HEROIC_APP_SOURCE").is_some_and(|v| v == "gog");
    d.connect = connect_arg(&args);
    match d.kind {
        Kind::Roblox => {}
        Kind::Steam => {
            d.launcher = "steam";
            d.runner = Some("steam");
            d.source = "steam";
            d.title = crate::stores::steam_app_by_dir(&d.raw_name)
                .or_else(|| steam_id.and_then(crate::stores::steam_app_by_id))
                .map(|a| a.name);
        }
        Kind::Native | Kind::Wine => {
            if d.kind == Kind::Wine {
                d.is_steam = d.is_steam || steam_id.is_some();
            } else if steam_id.is_some() {
                d.is_steam = true;
            }
            d.runner = if d.is_steam { Some("steam") } else { runner };
            d.launcher = if d.is_steam {
                "steam"
            } else if epic {
                "epic"
            } else if gog {
                "gog"
            } else if d.kind == Kind::Wine || matches!(launcher, "modrinth" | "prism") {
                launcher
            } else {
                "native"
            };
            d.source = if d.is_steam {
                "steam"
            } else if epic {
                "epic"
            } else if matches!(d.runner, Some("heroic") | Some("lutris")) {
                "heroic_lutris"
            } else if d.kind == Kind::Native && is_flatpak(pid, &env) {
                "flatpak_sober"
            } else if d.kind == Kind::Wine {
                "wine"
            } else {
                "native"
            };
            if d.is_steam {
                d.title = steam_id.and_then(crate::stores::steam_app_by_id).map(|a| a.name);
            } else if epic {
                let prefix = env_val(&env, "WINEPREFIX");
                let games = crate::stores::epic_games(prefix.as_deref());
                d.title = crate::stores::epic_match(&games, epic_app.as_deref(), &d.exe_path)
                    .map(|g| g.title.clone())
                    .filter(|t| !t.is_empty());
                if d.group.is_none() {
                    d.group = epic_app.map(|a| format!("epic:{}", a.to_lowercase()));
                }
            }
        }
    }
    Some(d)
}

fn env_val(env: &[(String, String)], k: &str) -> Option<String> {
    env.iter().find(|(ek, _)| ek == k).map(|(_, v)| v.clone()).filter(|v| !v.is_empty())
}

fn is_flatpak(pid: u32, env: &[(String, String)]) -> bool {
    env_val(env, "FLATPAK_ID").is_some() || std::path::Path::new(&format!("/proc/{pid}/root/.flatpak-info")).exists()
}

/// A real Steam app id from SteamAppId or a `reaper SteamLaunch AppId=N` ancestor.
fn steam_app_id(env: &[(String, String)], anc: &[Vec<String>]) -> Option<u64> {
    let ok = |id: u64| id > 0 && id < 0x8000_0000;
    if env_says_steam(env) {
        for k in ["SteamAppId", "STEAM_COMPAT_APP_ID"] {
            if let Some(id) = env_val(env, k).and_then(|v| v.parse::<u64>().ok()).filter(|i| ok(*i)) {
                return Some(id);
            }
        }
    }
    let wrapped = env.iter().any(|(k, _)| k.starts_with("UMU_") || k.starts_with("LUTRIS_") || k.starts_with("HEROIC"));
    if wrapped {
        return None;
    }
    anc.iter()
        .filter(|a| a.iter().any(|x| x == "SteamLaunch"))
        .find_map(|a| a.iter().find_map(|x| x.strip_prefix("AppId=")?.parse::<u64>().ok()))
        .filter(|i| ok(*i))
}

/// A launcher's id for the game this process belongs to.
fn env_group(env: &[(String, String)], steam: Option<u64>, args: &[String]) -> Option<String> {
    if let Some(v) = env_val(env, "LUTRIS_GAME_UUID") {
        return Some(format!("lutris:{v}"));
    }
    if let Some(v) = env_val(env, "HEROIC_APP_NAME") {
        return Some(format!("heroic:{}", v.to_lowercase()));
    }
    if let Some(id) = steam {
        return Some(format!("steam:{id}"));
    }
    crate::stores::epic_app_arg(args).map(|a| format!("epic:{}", a.to_lowercase()))
}

/// Proton / Wine build the game runs on, from its environment and parents.
pub fn detect_runtime(env: &[(String, String)], anc: &[Vec<String>], kind: Kind) -> Option<String> {
    let from_dir = |p: &str| -> Option<String> {
        let p = p.trim_end_matches('/');
        let dir = std::path::Path::new(p);
        // "Proton - Experimental" and friends: the version file says more.
        if let Ok(v) = std::fs::read_to_string(dir.join("version")) {
            if let Some(tok) = v.split_whitespace().nth(1) {
                if !tok.is_empty() {
                    return Some(tok.to_string());
                }
            }
        }
        dir.file_name().map(|n| n.to_string_lossy().to_string()).filter(|n| !n.is_empty())
    };
    if let Some(p) = env_val(env, "PROTONPATH") {
        if p.contains('/') {
            return from_dir(&p);
        }
        return Some(p); // umu: PROTONPATH=GE-Proton
    }
    if let Some(p) = env_val(env, "STEAM_COMPAT_TOOL_PATHS") {
        let first = p.split(':').find(|x| {
            let l = x.to_ascii_lowercase();
            l.contains("proton") || l.contains("compatibilitytools.d")
        });
        if let Some(f) = first {
            return from_dir(f);
        }
    }
    if let Some(w) = env_val(env, "WINELOADER") {
        // .../wine-ge-8-26-x86_64/bin/wine → wine-ge-8-26-x86_64
        let parts: Vec<&str> = w.split('/').collect();
        if let Some(i) = parts.iter().rposition(|p| *p == "bin") {
            if i > 0 {
                let name = parts[i - 1];
                if name == "files" || name == "dist" {
                    if i > 1 {
                        return from_dir(&parts[..i - 1].join("/"));
                    }
                } else if name != "usr" {
                    return Some(name.to_string());
                }
            }
        }
    }
    for a in anc {
        for x in a {
            let l = x.replace('\\', "/");
            for marker in ["/compatibilitytools.d/", "/steamapps/common/"] {
                if let Some(i) = l.find(marker) {
                    let rest = &l[i + marker.len()..];
                    let name = rest.split('/').next().unwrap_or("");
                    if name.to_ascii_lowercase().contains("proton") {
                        return from_dir(&l[..i + marker.len() + name.len()]);
                    }
                }
            }
            if let Some(i) = l.find("/runners/wine/") {
                let name = l[i + 14..].split('/').next().unwrap_or("");
                if !name.is_empty() {
                    return Some(name.to_string());
                }
            }
        }
    }
    match kind {
        Kind::Wine => Some("wine".into()),
        Kind::Native | Kind::Steam => Some("native".into()),
        Kind::Roblox => Some("sober".into()),
    }
}

/// Full argument lists of the parent chain (closest first).
pub fn ancestor_args(pid: u32) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = pid;
    for _ in 0..24 {
        let Some(pp) = parent_pid(cur) else { break };
        if pp <= 1 {
            break;
        }
        if let Ok(c) = std::fs::read(format!("/proc/{pp}/cmdline")) {
            out.push(split_args(&c));
        }
        cur = pp;
    }
    out
}

fn ancestor_names_of(anc: &[Vec<String>]) -> Vec<String> {
    let mut out = Vec::new();
    for args in anc {
        if let Some(a0) = args.first() {
            out.push(basename(a0).to_ascii_lowercase());
        }
        // Wrappers such as `python3 /usr/bin/lutris` hide behind an interpreter.
        if let Some(a1) = args.get(1) {
            out.push(basename(a1).to_ascii_lowercase());
        }
    }
    out
}

/// argv[0] basenames of the parent chain (closest first), lowercased.
#[allow(dead_code)]
pub fn ancestor_names(pid: u32) -> Vec<String> {
    ancestor_names_of(&ancestor_args(pid))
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

    let key = |k: &str| env.iter().any(|(ek, _)| ek == k || ek.starts_with(k));
    let anc = |n: &str| ancestors.iter().any(|a| a.contains(n));
    let launcher = if any(&["modrinthapp", "com.modrinth.", "/theseus/"]) || anc("modrinth") || anc("theseus") {
        "modrinth"
    } else if any(&["prismlauncher"]) || anc("prismlauncher") {
        "prism"
    } else if has(EA_NAMES) || any(&["/ea games/", "/electronic arts/", "/origin games/", "ea-app", "ea_app", "eaapp", "/ea app", "electronic-arts"]) {
        "ea"
    } else if has(UBI_NAMES) || any(&["/ubisoft/", "ubisoft-connect", "ubisoft_connect", "ubisoftconnect", "uplay"]) {
        "ubisoft"
    } else if has(BNET_NAMES) || any(&["/battle.net/", "battlenet", "battle-net", "battle_net", "/blizzard"]) {
        "battlenet"
    } else {
        "wine"
    };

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

    // --- Minecraft: Java Edition, from any launcher ---
    // One key for the game JVM, so playtime stays continuous across menus,
    // singleplayer and server hops. Only argv[0] is kept: launchers put the
    // account's access token in the arguments.
    if (base0_l == "java" || base0_l == "javaw") && is_minecraft_jvm(&args) {
        return Some(Detected {
            key: MINECRAFT_KEY.into(),
            raw_name: "Minecraft".into(),
            kind: Kind::Native,
            exe_path: argv0.clone(),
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

    // --- Native games from a Steam library (filtered by the Steam source toggle) ---
    // Shells, editors and file tools only count when they *are* the game
    // (argv[0] inside the library): `vim …/steamapps/common/Foo/cfg.txt` is not Foo.
    let tb = base0_l.trim_start_matches('-');
    let tool = NOT_GAMES.contains(&tb) || ARG_TOOLS.contains(&tb);
    if base0_l != "steam" && base0_l != "steamwebhelper" && base0_l != "reaper" {
        for a in args.iter().take(if tool { 1 } else { args.len() }) {
            let norm = a.replace('\\', "/");
            if let Some(dir) = steam_common_dir(&norm.to_ascii_lowercase(), &norm) {
                return Some(Detected {
                    key: format!("steam:{}", dir.to_lowercase()),
                    raw_name: dir,
                    kind: Kind::Steam,
                    exe_path: steam_path_in_arg(&norm),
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

    // --- Native binaries started by Lutris / Heroic (their environment says so) ---
    auto_native(pid, &args)
}

pub const MINECRAFT_KEY: &str = "native:minecraft";

/// Main classes / JVM flags that only a Minecraft client's JVM carries.
const MC_CLIENT_MARKERS: &[&str] = &[
    "net.minecraft.client.main.Main",
    "net.fabricmc.loader.impl.launch.knot.KnotClient",
    "org.quiltmc.loader.impl.launch.knot.KnotClient",
    "cpw.mods.bootstraplauncher.BootstrapLauncher",
];
/// Helper JVMs that mods and launchers start next to the game.
const MC_HELPER_MARKERS: &[&str] = &["dev.kostromdan.mods.crash_assistant", "org.prismlauncher.JavaCheck", "JavaCheck.jar"];

/// A Minecraft client JVM (not a dedicated server, not a helper JVM).
pub fn is_minecraft_jvm(args: &[String]) -> bool {
    if args.iter().any(|a| MC_HELPER_MARKERS.iter().any(|m| a.contains(m))) {
        return false;
    }
    // Dedicated servers: vanilla/Fabric/Quilt server mains, Forge/NeoForge server targets.
    let server = args.iter().enumerate().any(|(i, a)| {
        a == "net.minecraft.server.Main"
            || a.ends_with("KnotServer")
            || a == "nogui"
            || a == "--nogui"
            || (a == "--launchTarget" && args.get(i + 1).is_some_and(|t| t.to_ascii_lowercase().contains("server")))
    });
    if server {
        return false;
    }
    args.iter().skip(1).any(|a| {
        a.starts_with("-Dminecraft.") || MC_CLIENT_MARKERS.contains(&a.as_str()) || a.starts_with("net.minecraft.client.")
    })
}

/// `+connect host:port` from a Source game's arguments (steam://connect launches).
fn connect_arg(args: &[String]) -> Option<String> {
    let i = args.iter().position(|a| a == "+connect")?;
    let v = args.get(i + 1)?.trim();
    (!v.is_empty() && v.len() < 100 && !v.starts_with('+') && !v.starts_with('-')).then(|| v.to_string())
}

/// For printing: never show anything that looks like command-line arguments
/// with credentials (some launchers pass `--accessToken` in argv).
pub fn redact(path: &str) -> String {
    let l = path.to_ascii_lowercase();
    if l.contains("token") || l.contains("--uuid") || l.contains("--username") {
        let cut = path.find(" -").unwrap_or(path.len()).min(path.find("--").unwrap_or(path.len()));
        return format!("{} [arguments hidden]", path[..cut].trim_end());
    }
    path.to_string()
}

/// Programs that take paths as arguments without being the game.
const ARG_TOOLS: &[&str] = &[
    "vim", "nvim", "vi", "nano", "emacs", "code", "codium", "kate", "gedit", "less", "more", "tail", "head", "ls", "cp",
    "mv", "rm", "rsync", "find", "du", "file", "stat", "touch", "mkdir", "chmod", "tar", "xdg-open", "dolphin", "nautilus",
    "thunar", "nemo", "kdialog", "gio", "fd", "rg", "inotifywait",
];

/// Interpreters, wrappers and launcher plumbing that are never the game itself.
const NOT_GAMES: &[&str] = &[
    "sh", "bash", "dash", "zsh", "fish", "env", "python", "python3", "perl", "lua", "timeout", "nohup",
    "gamemoderun", "gamemoded", "gamescope", "gamescope-wl", "mangohud", "mangoapp", "mangohud-dlsym",
    "obs-gamecapture", "strace", "gdb", "xdg-open", "xdg-desktop-portal", "dbus-daemon", "dbus-launch",
    "bwrap", "flatpak", "flatpak-spawn", "steam", "reaper", "pressure-vessel-wrap", "pressure-vessel-adverb",
    "srt-bwrap", "steam-runtime-launcher-service", "umu-run", "umu", "legendary", "gogdl", "nile", "comet",
    "heroic", "lutris", "lutris-wrapper", "electron", "chrome_crashpad_handler", "winetricks", "zenity",
    "cabextract", "7z", "unzip", "wineserver", "wine", "wine64", "wine-preloader", "wine64-preloader",
    "xrandr", "pulseaudio", "pipewire", "sleep", "cat", "tee", "grep", "sed", "awk", "ps", "pgrep",
];

fn auto_native(pid: u32, args: &[String]) -> Option<Detected> {
    let env = read_environ(pid);
    let group = env_val(&env, "LUTRIS_GAME_UUID")
        .map(|v| format!("lutris:{v}"))
        .or_else(|| env_val(&env, "HEROIC_APP_NAME").map(|v| format!("heroic:{}", v.to_lowercase())))?;
    let exe = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let exe_s = exe.to_string_lossy().to_string();
    let b = basename(&exe_s).to_string();
    let bl = b.to_ascii_lowercase();
    let a0 = args.first().map(|a| basename(a).to_ascii_lowercase()).unwrap_or_default();
    if NOT_GAMES.contains(&bl.as_str()) || NOT_GAMES.contains(&a0.as_str()) || bl.starts_with("python") || bl.ends_with(".so") {
        return None;
    }
    let el = exe_s.to_ascii_lowercase();
    let system = ["/usr/", "/bin/", "/sbin/", "/lib", "/opt/heroic", "/app/bin/heroic", "/nix/store/"];
    let plumbing = ["/runners/", "/compatibilitytools.d/", "/steam-runtime", "pressure-vessel", "/umu/", "/proton", "/tools/"];
    if system.iter().any(|p| el.starts_with(p)) || plumbing.iter().any(|p| el.contains(p)) || el.contains(" (deleted)") {
        return None;
    }
    Some(Detected {
        key: format!("native:{bl}"),
        raw_name: b,
        kind: Kind::Native,
        exe_path: exe_s,
        is_steam: false,
        pid,
        group: Some(group),
        auto_native: true,
        ..Default::default()
    })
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
    fn minecraft_jvms() {
        let java = "/home/u/.local/share/ModrinthApp/meta/java_versions/zulu21/bin/java";
        // Fabric (Modrinth passes the access token in argv).
        let fabric = c(&[java, "-Xmx4G", "-Dminecraft.launcher.brand=modrinth", "-cp", "a.jar:b.jar",
            "net.fabricmc.loader.impl.launch.knot.KnotClient", "--username", "Player", "--accessToken", "SECRET", "--version", "1.21.4"]).unwrap();
        assert_eq!((fabric.key.as_str(), fabric.raw_name.as_str()), ("native:minecraft", "Minecraft"));
        assert_eq!(fabric.exe_path, java, "only argv[0] is stored");
        assert!(!format!("{fabric:?}").contains("SECRET"));
        assert_eq!(fabric.launcher, "modrinth");
        // NeoForge (BootstrapLauncher with a client launch target).
        let neo = c(&["/usr/lib/jvm/java-21-openjdk/bin/java", "-p", "libs", "cpw.mods.bootstraplauncher.BootstrapLauncher",
            "--launchTarget", "forgeclient", "--fml.neoForgeVersion", "21.1.77"]).unwrap();
        assert_eq!(neo.key, "native:minecraft");
        // Vanilla.
        let van = c(&["/opt/jre/bin/javaw", "-Djava.library.path=natives", "net.minecraft.client.main.Main", "--version", "1.20.1"]).unwrap();
        assert_eq!(van.key, "native:minecraft");
        assert_eq!(c(&["java", "-cp", "x.jar", "org.quiltmc.loader.impl.launch.knot.KnotClient"]).unwrap().key, "native:minecraft");
        // Crash Assistant's watchdog JVM, Prism's Java check and servers are not the game.
        assert!(c(&["java", "-Dminecraft.launcher.brand=x", "-cp", "ca.jar", "dev.kostromdan.mods.crash_assistant.app.class_loading.Boot"]).is_none());
        assert!(c(&["java", "-jar", "/tmp/JavaCheck.jar"]).is_none());
        assert!(c(&["java", "-Xmx8G", "-jar", "server.jar", "nogui"]).is_none());
        assert!(c(&["java", "-cp", "x", "net.fabricmc.loader.impl.launch.knot.KnotServer"]).is_none());
        assert!(c(&["java", "@libraries/unix_args.txt", "cpw.mods.bootstraplauncher.BootstrapLauncher", "--launchTarget", "forgeserver"]).is_none());
        assert!(c(&["java", "-jar", "some-other-app.jar"]).is_none());
        // Prism Launcher, by path.
        let prism = c(&["/home/u/.local/share/PrismLauncher/java/bin/java", "net.minecraft.client.main.Main"]).unwrap();
        assert_eq!(prism.launcher, "prism");
        assert_eq!(redact("/x/java --accessToken abc"), "/x/java [arguments hidden]");
        assert_eq!(redact("/games/Foo.exe"), "/games/Foo.exe");
    }

    #[test]
    fn steam_paths_in_tool_arguments_are_not_games() {
        let lib = "/home/u/.local/share/Steam/steamapps/common/Some Game";
        assert!(c(&["bash", "-c", &format!("mkdir -p \"{lib}/cfg\"")]).is_none());
        assert!(c(&["/usr/bin/nvim", &format!("{lib}/cfg/autoexec.cfg")]).is_none());
        assert!(c(&["tail", "-f", &format!("{lib}/console.log")]).is_none());
        let shell = format!("source /tmp/x.sh && eval 'sleep 1; true \"{lib}/x\" --token SECRET'");
        assert!(c(&["/bin/bash", "-c", &shell]).is_none());
        assert!(c(&["-bash", "-c", &shell]).is_none());
        assert_eq!(steam_path_in_arg(&shell), format!("{lib}/x"));
        // The game binary itself, or a runtime given the game's files, still counts.
        assert_eq!(c(&[&format!("{lib}/game_linux64")]).unwrap().key, "steam:some game");
        assert_eq!(c(&["/usr/bin/java", "-jar", &format!("{lib}/game.jar")]).unwrap().key, "steam:some game");
    }

    #[test]
    fn steam_paths_keep_only_the_path() {
        assert_eq!(steam_path_in_arg("/mnt/My Games/SteamLibrary/steamapps/common/Foo Bar/foo.x86_64"), "/mnt/My Games/SteamLibrary/steamapps/common/Foo Bar/foo.x86_64");
        assert_eq!(steam_path_in_arg("--game=/h/steamapps/common/Foo/foo.bin"), "/h/steamapps/common/Foo/foo.bin");
        assert_eq!(steam_path_in_arg("cd \"/h/steamapps/common/Foo\"; run --token SECRET"), "/h/steamapps/common/Foo");
        assert_eq!(steam_path_in_arg("/h/steamapps/common/Foo/run.sh -token SECRET"), "/h/steamapps/common/Foo/run.sh");
        let d = c(&["/usr/bin/java", "-Dsecret=abc", "-jar", "/h/steamapps/common/Foo/game.jar;--token=SECRET"]).unwrap();
        assert!(!d.exe_path.contains("SECRET"), "{}", d.exe_path);
    }

    #[test]
    fn connect_argument() {
        let a: Vec<String> = ["hl2_linux", "-game", "tf", "+connect", "203.0.113.7:27015"].iter().map(|s| s.to_string()).collect();
        assert_eq!(connect_arg(&a).as_deref(), Some("203.0.113.7:27015"));
        let b: Vec<String> = ["cs2", "+connect", "+map"].iter().map(|s| s.to_string()).collect();
        assert_eq!(connect_arg(&b), None);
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

    #[test]
    fn stubs_and_sources() {
        let cfg = Config::default();
        let base = r"C:\Program Files\Epic Games\Fortnite\FortniteGame\Binaries\Win64\";
        for stub in ["FortniteLauncher.exe", "FortniteClient-Win64-Shipping_EAC_EOS.exe", "Game_BE.exe", "CrashReportClient.exe", "UnityCrashHandler64.exe"] {
            let d = c(&[&format!("{base}{stub}")]).unwrap();
            assert!(d.stub, "{stub} should be a stub");
            assert!(filter_reason(&cfg, &d).is_some());
        }
        let d = c(&[&format!("{base}FortniteClient-Win64-Shipping.exe"), "-epicapp=Fortnite"]).unwrap();
        assert!(!d.stub);
        assert_eq!(d.key, "wine:fortniteclient-win64-shipping.exe");
        assert_eq!((d.launcher, d.source), ("epic", "epic"));
        assert_eq!(d.group.as_deref(), Some("epic:fortnite"));
        assert!(filter_reason(&cfg, &d).is_none());
        assert_eq!(cfg.display_name(&d.key, &d.raw_name), "Fortnite");
        // Source toggles.
        let mut off = Config::default();
        off.sources.epic = false;
        assert!(filter_reason(&off, &d).is_some());
        let w = c(&[r"C:\Games\Foo\Foo.exe"]).unwrap();
        assert_eq!(w.source, "wine");
        off.sources.wine = false;
        assert!(filter_reason(&off, &w).is_some());
        let mut on = Config::default();
        on.sources.steam = Some(true);
        let s = c(&[r"Z:\home\u\.local\share\Steam\steamapps\common\Elden Ring\Game\eldenring.exe"]).unwrap();
        assert_eq!(s.source, "steam");
        assert!(filter_reason(&on, &s).is_none());
    }

    #[test]
    fn grouping() {
        let mk = |key: &str, pid: u32, group: Option<&str>, auto: bool| Detected {
            key: key.into(),
            pid,
            group: group.map(str::to_string),
            auto_native: auto,
            ..Default::default()
        };
        let v = group_detections(vec![
            mk("native:helper", 30, Some("lutris:1"), true),
            mk("wine:game.exe", 20, Some("lutris:1"), false),
            mk("wine:game.exe", 21, Some("lutris:1"), false),
            mk("native:a", 50, Some("heroic:x"), true),
            mk("native:b", 40, Some("heroic:x"), true),
        ]);
        assert_eq!(v.len(), 2);
        let g = v.iter().find(|d| d.key == "wine:game.exe").unwrap();
        assert_eq!(g.pids, vec![20, 21, 30]);
        let n = v.iter().find(|d| d.key == "native:b").unwrap();
        assert_eq!(n.pids, vec![40, 50]);
    }

    #[test]
    fn runtimes() {
        let e = |k: &str, v: &str| vec![(k.to_string(), v.to_string())];
        assert_eq!(detect_runtime(&e("PROTONPATH", "/home/u/.local/share/Steam/compatibilitytools.d/GE-Proton9-20"), &[], Kind::Wine).as_deref(), Some("GE-Proton9-20"));
        assert_eq!(detect_runtime(&e("PROTONPATH", "GE-Proton"), &[], Kind::Wine).as_deref(), Some("GE-Proton"));
        assert_eq!(detect_runtime(&e("WINELOADER", "/home/u/.local/share/lutris/runners/wine/wine-ge-8-26-x86_64/bin/wine"), &[], Kind::Wine).as_deref(), Some("wine-ge-8-26-x86_64"));
        let anc = vec![vec!["/x/steamapps/common/Proton 9.0 (Beta)/proton".to_string(), "waitforexitandrun".into()]];
        assert_eq!(detect_runtime(&[], &anc, Kind::Wine).as_deref(), Some("Proton 9.0 (Beta)"));
        assert_eq!(detect_runtime(&[], &[], Kind::Native).as_deref(), Some("native"));
        let anc = vec![vec!["reaper".to_string(), "SteamLaunch".into(), "AppId=730".into(), "--".into()]];
        assert_eq!(steam_app_id(&[], &anc), Some(730));
        assert_eq!(steam_app_id(&e("UMU_ID", "x"), &anc), None);
    }
}
