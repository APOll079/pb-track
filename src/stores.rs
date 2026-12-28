//! Read-only lookups in game stores' local files: Steam appmanifests, Epic
//! (Legendary / Heroic installed.json and EGL `.item` manifests inside Wine
//! prefixes), and Heroic / Lutris playtime for the historical backfill.
//!
//! Everything here is best effort: a missing or malformed file means "unknown".

use anyhow::Result;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::util::{basename, home_dir};

const CACHE_TTL: Duration = Duration::from_secs(300);

/// Turn a Wine path ("Z:\home\u\x" or "C:\…") into a Unix path when it maps
/// straight through Z:. Unix paths are returned unchanged.
pub fn unix_path(p: &str) -> String {
    let s = p.replace('\\', "/");
    let b = s.as_bytes();
    if b.len() >= 2 && b[1] == b':' && (b[0] == b'Z' || b[0] == b'z') {
        return s[2..].to_string();
    }
    s
}

// ------------------------------------------------------------------ Steam

/// `"key"  "value"` pairs from a Valve KeyValues (.acf / .vdf) text, first level only matters.
pub fn vdf_values(text: &str, key: &str) -> Vec<String> {
    let want = format!("\"{}\"", key.to_ascii_lowercase());
    text.lines()
        .filter_map(|l| {
            let t = l.trim();
            if !t.to_ascii_lowercase().starts_with(&want) {
                return None;
            }
            let rest = t[want.len()..].trim();
            let v = rest.strip_prefix('"')?;
            Some(v[..v.rfind('"')?].replace("\\\\", "\\"))
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct SteamApp {
    pub appid: u64,
    pub name: String,
    pub installdir: String,
}

pub fn steam_roots() -> Vec<PathBuf> {
    let h = home_dir();
    vec![
        h.join(".local/share/Steam"),
        h.join(".steam/steam"),
        h.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
    ]
}

/// Every steamapps directory: the roots plus libraryfolders.vdf entries.
fn steam_libraries() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for r in steam_roots() {
        let sa = r.join("steamapps");
        if let Ok(t) = std::fs::read_to_string(sa.join("libraryfolders.vdf")) {
            for p in vdf_values(&t, "path") {
                out.push(PathBuf::from(p).join("steamapps"));
            }
        }
        out.push(sa);
    }
    let mut seen = Vec::new();
    out.retain(|p| {
        let c = std::fs::canonicalize(p).unwrap_or_else(|_| p.clone());
        if !p.is_dir() || seen.contains(&c) {
            return false;
        }
        seen.push(c);
        true
    });
    out
}

fn read_manifests(steamapps: &Path) -> Vec<SteamApp> {
    let mut v = Vec::new();
    let Ok(rd) = std::fs::read_dir(steamapps) else { return v };
    for e in rd.flatten() {
        let n = e.file_name().to_string_lossy().to_string();
        if !(n.starts_with("appmanifest_") && n.ends_with(".acf")) {
            continue;
        }
        let Ok(t) = std::fs::read_to_string(e.path()) else { continue };
        let first = |k: &str| vdf_values(&t, k).into_iter().next();
        if let (Some(id), Some(name), Some(dir)) = (first("appid"), first("name"), first("installdir")) {
            if let Ok(appid) = id.parse() {
                v.push(SteamApp { appid, name, installdir: dir });
            }
        }
    }
    v
}

static STEAM: Mutex<Option<(Instant, Vec<SteamApp>)>> = Mutex::new(None);

fn steam_apps() -> Vec<SteamApp> {
    let mut g = STEAM.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((t, v)) = g.as_ref() {
        if t.elapsed() < CACHE_TTL {
            return v.clone();
        }
    }
    let v: Vec<SteamApp> = steam_libraries().iter().flat_map(|l| read_manifests(l)).collect();
    *g = Some((Instant::now(), v.clone()));
    v
}

/// The Steam app installed in `steamapps/common/<dir>`.
pub fn steam_app_by_dir(dir: &str) -> Option<SteamApp> {
    steam_apps().into_iter().find(|a| a.installdir.eq_ignore_ascii_case(dir))
}

pub fn steam_app_by_id(appid: u64) -> Option<SteamApp> {
    steam_apps().into_iter().find(|a| a.appid == appid)
}

/// Every installed Steam app: (appid, store name).
pub fn steam_installed() -> Vec<(u64, String)> {
    steam_apps().into_iter().map(|a| (a.appid, a.name)).collect()
}

/// An installed Steam app by its store name (case-insensitive).
pub fn steam_app_by_name(name: &str) -> Option<SteamApp> {
    let n = name.trim();
    (!n.is_empty()).then(|| steam_apps().into_iter().find(|a| a.name.trim().eq_ignore_ascii_case(n))).flatten()
}

// ------------------------------------------------------------------ Epic

#[derive(Debug, Clone, Default)]
pub struct EpicGame {
    pub app_name: String,
    pub title: String,
    /// Launch executable, relative to install_path (Windows separators allowed).
    pub executable: String,
    pub install_path: String,
}

fn legendary_files() -> Vec<PathBuf> {
    let h = home_dir();
    let mut v = vec![
        h.join(".config/legendary/installed.json"),
        h.join(".config/heroic/legendaryConfig/legendary/installed.json"),
        h.join(".var/app/com.heroicgameslauncher.hgl/config/heroic/legendaryConfig/legendary/installed.json"),
    ];
    if let Some(x) = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()) {
        v.push(x.join("legendary/installed.json"));
        v.push(x.join("heroic/legendaryConfig/legendary/installed.json"));
    }
    v.dedup();
    v
}

pub fn parse_legendary(text: &str) -> Vec<EpicGame> {
    let Ok(serde_json::Value::Object(m)) = serde_json::from_str::<serde_json::Value>(text) else { return vec![] };
    m.into_iter()
        .map(|(k, v)| EpicGame {
            app_name: v["app_name"].as_str().unwrap_or(&k).to_string(),
            title: v["title"].as_str().unwrap_or("").to_string(),
            executable: v["executable"].as_str().unwrap_or("").to_string(),
            install_path: v["install_path"].as_str().unwrap_or("").to_string(),
        })
        .collect()
}

/// One EGL `.item` manifest (JSON).
pub fn parse_egl_item(text: &str) -> Option<EpicGame> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    Some(EpicGame {
        app_name: v["AppName"].as_str()?.to_string(),
        title: v["DisplayName"].as_str().unwrap_or("").to_string(),
        executable: v["LaunchExecutable"].as_str().unwrap_or("").to_string(),
        install_path: v["InstallLocation"].as_str().unwrap_or("").to_string(),
    })
}

fn egl_manifest_dir(prefix: &Path) -> PathBuf {
    prefix.join("drive_c/ProgramData/Epic/EpicGamesLauncher/Data/Manifests")
}

static EPIC: Mutex<Option<(Instant, Option<String>, Vec<EpicGame>)>> = Mutex::new(None);

/// Installed Epic games known to Legendary/Heroic and to EGL in `prefix`.
pub fn epic_games(prefix: Option<&str>) -> Vec<EpicGame> {
    let mut g = EPIC.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((t, p, v)) = g.as_ref() {
        if t.elapsed() < CACHE_TTL && p.as_deref() == prefix {
            return v.clone();
        }
    }
    let mut v = Vec::new();
    for f in legendary_files() {
        if let Ok(t) = std::fs::read_to_string(&f) {
            v.extend(parse_legendary(&t));
        }
    }
    let mut prefixes: Vec<PathBuf> = prefix.map(PathBuf::from).into_iter().collect();
    prefixes.push(home_dir().join(".wine"));
    for p in prefixes {
        if let Ok(rd) = std::fs::read_dir(egl_manifest_dir(&p)) {
            for e in rd.flatten() {
                if e.path().extension().and_then(|x| x.to_str()) == Some("item") {
                    if let Some(gm) = std::fs::read_to_string(e.path()).ok().and_then(|t| parse_egl_item(&t)) {
                        v.push(gm);
                    }
                }
            }
        }
    }
    *g = Some((Instant::now(), prefix.map(str::to_string), v.clone()));
    v
}

/// The Epic game an executable belongs to: by `-epicapp=` name first, then by
/// install directory, then by launch executable name.
pub fn epic_match<'a>(games: &'a [EpicGame], app: Option<&str>, exe: &str) -> Option<&'a EpicGame> {
    if let Some(a) = app {
        if let Some(g) = games.iter().find(|g| g.app_name.eq_ignore_ascii_case(a)) {
            return Some(g);
        }
    }
    let exe_u = unix_path(exe).to_lowercase();
    if let Some(g) = games.iter().filter(|g| !g.install_path.is_empty()).find(|g| {
        let ip = unix_path(&g.install_path).to_lowercase();
        let ip = ip.trim_end_matches('/');
        exe_u.starts_with(&format!("{ip}/"))
    }) {
        return Some(g);
    }
    let b = basename(&exe_u).to_string();
    games.iter().find(|g| !g.executable.is_empty() && basename(&unix_path(&g.executable).to_lowercase()) == b)
}

/// `-epicapp=Name` from a command line.
pub fn epic_app_arg(args: &[String]) -> Option<String> {
    args.iter().find_map(|a| {
        let l = a.to_ascii_lowercase();
        let i = l.find("-epicapp=")?;
        let v = &a[i + 9..];
        let v = v.split([' ', '"']).next().unwrap_or("");
        (!v.is_empty()).then(|| v.to_string())
    })
}

// ------------------------------------------------------------------ playtime backfill

/// Playtime a store recorded before (or besides) pb-track.
#[derive(Debug, Clone)]
pub struct StorePlaytime {
    /// "heroic" or "lutris".
    pub source: &'static str,
    /// Store id (Heroic appName / Lutris slug).
    pub id: String,
    pub title: String,
    /// Executable path, when the store knows it.
    pub exe: Option<String>,
    pub seconds: i64,
    pub last_played: Option<i64>,
    /// Epic (Legendary) title rather than GOG / sideloaded.
    pub epic: bool,
}

fn heroic_dirs() -> Vec<PathBuf> {
    let h = home_dir();
    vec![h.join(".config/heroic"), h.join(".var/app/com.heroicgameslauncher.hgl/config/heroic")]
}

/// Heroic's `store/timestamp.json`: { appName: { totalPlayed (minutes), lastPlayed, … } }.
pub fn parse_heroic_timestamps(text: &str) -> Vec<(String, i64, Option<i64>)> {
    let Ok(serde_json::Value::Object(m)) = serde_json::from_str::<serde_json::Value>(text) else { return vec![] };
    m.into_iter()
        .filter_map(|(k, v)| {
            let mins = v["totalPlayed"].as_f64()?;
            let last = v["lastPlayed"]
                .as_str()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.timestamp());
            (mins > 0.0).then(|| (k, (mins * 60.0).round() as i64, last))
        })
        .collect()
}

pub fn heroic_playtime() -> Vec<StorePlaytime> {
    let epic = epic_games(None);
    let mut out = Vec::new();
    for d in heroic_dirs() {
        let Ok(t) = std::fs::read_to_string(d.join("store/timestamp.json")) else { continue };
        for (id, secs, last) in parse_heroic_timestamps(&t) {
            let g = epic.iter().find(|g| g.app_name == id);
            let exe = g.filter(|g| !g.executable.is_empty()).map(|g| {
                format!("{}/{}", unix_path(&g.install_path).trim_end_matches('/'), unix_path(&g.executable))
            });
            out.push(StorePlaytime {
                source: "heroic",
                title: g.map(|g| g.title.clone()).filter(|t| !t.is_empty()).unwrap_or_else(|| id.clone()),
                id,
                exe,
                seconds: secs,
                last_played: last,
                epic: g.is_some(),
            });
        }
    }
    out
}

fn lutris_dirs() -> Vec<(PathBuf, Vec<PathBuf>)> {
    let h = home_dir();
    vec![
        (h.join(".local/share/lutris/pga.db"), vec![h.join(".local/share/lutris/games"), h.join(".config/lutris/games")]),
        (
            h.join(".var/app/net.lutris.Lutris/data/lutris/pga.db"),
            vec![h.join(".var/app/net.lutris.Lutris/data/lutris/games"), h.join(".var/app/net.lutris.Lutris/config/lutris/games")],
        ),
    ]
}

/// `exe:` from a Lutris game YAML.
pub fn lutris_yaml_exe(text: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let t = l.trim();
        let v = t.strip_prefix("exe:")?.trim().trim_matches(['\'', '"']);
        (!v.is_empty()).then(|| v.to_string())
    })
}

pub fn lutris_playtime() -> Vec<StorePlaytime> {
    let mut out = Vec::new();
    for (db, yml_dirs) in lutris_dirs() {
        if !db.is_file() {
            continue;
        }
        let r = (|| -> Result<Vec<StorePlaytime>> {
            let c = rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let cols: Vec<String> = {
                let mut st = c.prepare("PRAGMA table_info(games)")?;
                let v = st.query_map([], |r| r.get::<_, String>(1))?.collect::<std::result::Result<_, _>>()?;
                v
            };
            let has = |n: &str| cols.iter().any(|c| c == n);
            if !has("playtime") || !has("slug") {
                return Ok(vec![]);
            }
            let cfgp = if has("configpath") { "configpath" } else { "NULL" };
            let last = if has("lastplayed") { "lastplayed" } else { "NULL" };
            let mut st = c.prepare(&format!(
                "SELECT slug, COALESCE(name, slug), playtime, {cfgp}, {last} FROM games WHERE playtime > 0"
            ))?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, f64>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                ))
            })?;
            let mut v = Vec::new();
            for row in rows {
                let (slug, name, hours, cfg, last) = row?;
                let exe = cfg.and_then(|c| {
                    yml_dirs.iter().find_map(|d| std::fs::read_to_string(d.join(format!("{c}.yml"))).ok().and_then(|t| lutris_yaml_exe(&t)))
                });
                v.push(StorePlaytime {
                    source: "lutris",
                    id: slug,
                    title: name,
                    exe,
                    seconds: (hours * 3600.0).round() as i64,
                    last_played: last.filter(|t| *t > 0),
                    epic: false,
                });
            }
            Ok(v)
        })();
        match r {
            Ok(v) => out.extend(v),
            Err(e) => eprintln!("pb-track: cannot read {}: {e:#}", db.display()),
        }
    }
    out
}

/// The game key a store entry maps to, as live detection would produce it.
pub fn store_key(p: &StorePlaytime) -> (String, String, &'static str) {
    if let Some(exe) = &p.exe {
        let b = basename(&unix_path(exe)).to_string();
        if b.to_ascii_lowercase().ends_with(".exe") {
            let real = crate::config::stub_target(&b).unwrap_or(b);
            return (format!("wine:{}", real.to_lowercase()), real, "wine");
        }
        if !b.is_empty() {
            return (format!("native:{}", b.to_lowercase()), b, "native");
        }
    }
    (format!("{}:{}", p.source, p.id.to_lowercase()), p.title.clone(), "store")
}

/// Import Heroic / Lutris playtime as per-game baselines (idempotent). Time
/// pb-track has tracked for the same game is subtracted, since the stores
/// counted those sessions too. Returns (games, seconds).
pub fn import_playtime(db: &crate::db::Db, cfg: &crate::config::Config) -> Result<(usize, i64)> {
    let mut list: Vec<StorePlaytime> = heroic_playtime()
        .into_iter()
        .filter(|p| if p.epic { cfg.sources.epic } else { cfg.sources.heroic_lutris })
        .collect();
    if cfg.sources.heroic_lutris {
        list.extend(lutris_playtime());
    }
    let merges: HashMap<String, String> = db.app_merges()?.into_iter().collect();
    let (mut n, mut total) = (0usize, 0i64);
    for p in &list {
        let (key, raw, kind) = store_key(p);
        if db.game_names(&key)?.is_none() {
            let t = p.last_played.unwrap_or_else(crate::util::now);
            let launcher = if p.epic { "epic" } else if kind == "wine" { "wine" } else { "native" };
            db.upsert_game(&key, &raw, kind, p.exe.as_deref().unwrap_or(""), launcher, Some(p.source), t)?;
        }
        db.set_game_meta(&key, Some(&p.title), Some(if p.epic { "epic" } else { "heroic_lutris" }))?;
        let canon = merges.get(&key).cloned().unwrap_or_else(|| key.clone());
        let net = (p.seconds - db.tracked_secs(&canon)?).max(0);
        db.upsert_app_baseline(&key, p.source, &p.id, &p.title, net, p.seconds, p.last_played)?;
        if net > 0 {
            n += 1;
            total += net;
        }
    }
    Ok((n, total))
}

/// Cached per-process lookups are cheap; this resets them (tests, config reloads).
#[allow(dead_code)]
pub fn clear_caches() {
    *STEAM.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *EPIC.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

#[allow(dead_code)]
pub fn steam_title_map() -> HashMap<String, String> {
    steam_apps().into_iter().map(|a| (a.installdir.to_lowercase(), a.name)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acf_and_paths() {
        let acf = "\"AppState\"\n{\n\t\"appid\"\t\t\"1245620\"\n\t\"name\"\t\t\"ELDEN RING\"\n\t\"installdir\"\t\t\"ELDEN RING\"\n}";
        assert_eq!(vdf_values(acf, "name"), vec!["ELDEN RING"]);
        assert_eq!(vdf_values(acf, "appid"), vec!["1245620"]);
        assert_eq!(unix_path(r"Z:\home\u\Games\x.exe"), "/home/u/Games/x.exe");
        assert_eq!(unix_path(r"C:\Games\x.exe"), "C:/Games/x.exe");
    }

    #[test]
    fn epic_lookup() {
        let leg = r#"{"Fortnite":{"app_name":"Fortnite","title":"Fortnite","executable":"FortniteGame/Binaries/Win64/FortniteLauncher.exe","install_path":"/home/u/Games/Heroic/Fortnite"}}"#;
        let games = parse_legendary(leg);
        let shipping = "Z:\\home\\u\\Games\\Heroic\\Fortnite\\FortniteGame\\Binaries\\Win64\\FortniteClient-Win64-Shipping.exe";
        assert_eq!(epic_match(&games, None, shipping).unwrap().title, "Fortnite");
        assert_eq!(epic_match(&games, Some("fortnite"), "x.exe").unwrap().app_name, "Fortnite");
        let item = r#"{"AppName":"Sugar","DisplayName":"Rocket League","LaunchExecutable":"Binaries/Win64/RocketLeague.exe","InstallLocation":"C:\\Program Files\\Epic Games\\rocketleague"}"#;
        let g = parse_egl_item(item).unwrap();
        assert_eq!(epic_match(&[g], None, r"C:\Program Files\Epic Games\rocketleague\Binaries\Win64\RocketLeague.exe").unwrap().title, "Rocket League");
        let args = vec!["x.exe".to_string(), "-AUTH_TYPE=exchangecode".into(), "-epicapp=Fortnite".into()];
        assert_eq!(epic_app_arg(&args).as_deref(), Some("Fortnite"));
    }

    #[test]
    fn store_files() {
        let ts = r#"{"Fortnite":{"firstPlayed":"2026-01-01T10:00:00.000Z","lastPlayed":"2026-02-01T10:00:00.000Z","totalPlayed":90},"x":{"totalPlayed":0}}"#;
        let v = parse_heroic_timestamps(ts);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].1, 5400);
        assert!(v[0].2.is_some());
        assert_eq!(lutris_yaml_exe("game:\n  exe: /games/foo/Foo.exe\n  prefix: /p\n").as_deref(), Some("/games/foo/Foo.exe"));
        let p = StorePlaytime { source: "heroic", id: "Fortnite".into(), title: "Fortnite".into(), exe: Some("/g/FortniteGame/Binaries/Win64/FortniteLauncher.exe".into()), seconds: 1, last_played: None, epic: true };
        assert_eq!(store_key(&p).0, "wine:fortniteclient-win64-shipping.exe");
        let p = StorePlaytime { exe: None, ..p };
        assert_eq!(store_key(&p).0, "heroic:fortnite");
    }
}
