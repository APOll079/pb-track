//! Local-first artwork pipeline: icon (square), cover (2:3 portrait) and banner
//! (wide) per canonical game id, cached in ~/.cache/pb-track/media and served by
//! the dashboard itself (the browser never talks to a CDN).
//!
//! Order per image: a custom upload wins; then files already on disk (Steam's
//! library cache, Lutris cover art / banners / icons, Heroic's image cache,
//! Flatpak icons); then, only with `[artwork] remote = true`, server-side
//! downloads (SteamGridDB with a key, Heroic library URLs, Steam store art,
//! Roblox thumbnails). Every attempt is recorded in the `artwork` table;
//! remote misses are retried after `retry_days` unless forced.
//!
//! HQ mode (`hq`) re-pulls slots that are missing, below their kind's
//! resolution threshold, or not from SteamGridDB: the largest SteamGridDB
//! image first (by Steam appid, else by name), else Steam's higher-resolution
//! store art. A download only replaces a cached image when it is larger, and
//! the replaced file is kept in `media/.replaced/` (see `media`).
//!
//! Parsers and local lookups are plain functions over text / directories so
//! they can be tested without the network.

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use crate::config::Config;
use crate::db::{ArtRow, Db};
use crate::media::{self, Kind};
use crate::roblox_api;
use crate::util::{home_dir, now};

pub const MAX_IMAGE: usize = 15 * 1024 * 1024;
const STEAM_CDN: &str = "https://cdn.cloudflare.steamstatic.com/steam/apps";
const SGDB: &str = "https://www.steamgriddb.com/api/v2";
/// Steam store genre lookups per refresh (the store API rate-limits).
const GENRE_LOOKUPS_PER_RUN: usize = 40;

// ------------------------------------------------------------ local sources

/// Where local artwork lives. `system()` for the real machine, `from_home`
/// for tests (a temp dir laid out like a home directory).
pub struct LocalEnv {
    pub steam_roots: Vec<PathBuf>,
    pub lutris_cover: Vec<PathBuf>,
    pub lutris_banner: Vec<PathBuf>,
    pub lutris_icon: Vec<PathBuf>,
    /// Heroic config dirs (holding store_cache/ and images-cache/).
    pub heroic_dirs: Vec<PathBuf>,
    /// `…/exports/share/icons/hicolor` of user and system Flatpak installs.
    pub flatpak_icons: Vec<PathBuf>,
}

impl LocalEnv {
    pub fn from_home(h: &Path) -> LocalEnv {
        let lutris_data = [h.join(".local/share/lutris"), h.join(".var/app/net.lutris.Lutris/data/lutris")];
        let lutris_cache = [h.join(".cache/lutris"), h.join(".var/app/net.lutris.Lutris/cache/lutris")];
        let both = |sub: &str| -> Vec<PathBuf> { lutris_data.iter().chain(lutris_cache.iter()).map(|d| d.join(sub)).collect() };
        LocalEnv {
            steam_roots: vec![
                h.join(".local/share/Steam"),
                h.join(".steam/steam"),
                h.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
            ],
            lutris_cover: both("coverart"),
            lutris_banner: both("banners"),
            lutris_icon: vec![
                h.join(".local/share/icons/hicolor/128x128/apps"),
                h.join(".var/app/net.lutris.Lutris/data/icons/hicolor/128x128/apps"),
            ],
            heroic_dirs: vec![h.join(".config/heroic"), h.join(".var/app/com.heroicgameslauncher.hgl/config/heroic")],
            flatpak_icons: vec![h.join(".local/share/flatpak/exports/share/icons/hicolor")],
        }
    }

    pub fn system() -> LocalEnv {
        let mut e = LocalEnv::from_home(&home_dir());
        e.steam_roots = crate::stores::steam_roots();
        let x = crate::util::config_home().join("heroic");
        if !e.heroic_dirs.contains(&x) {
            e.heroic_dirs.insert(0, x);
        }
        e.flatpak_icons.push(PathBuf::from("/var/lib/flatpak/exports/share/icons/hicolor"));
        e
    }
}

fn nonempty(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0)
}

/// Steam's library cache: the classic flat layout (`<appid>_library_600x900.jpg`)
/// and the newer per-app folders (`<appid>/library_600x900.jpg`, possibly one
/// level deeper, with the icon stored under its SHA-1 name).
pub fn steam_local(roots: &[PathBuf], appid: u64, kind: Kind) -> Option<PathBuf> {
    for r in roots {
        let lc = r.join("appcache/librarycache");
        let flat: &[&str] = match kind {
            Kind::Cover => &["library_600x900_2x.jpg", "library_600x900.jpg"],
            Kind::Banner => &["library_hero.jpg", "header.jpg"],
            Kind::Icon => &["icon.jpg"],
            Kind::Logo => &["logo.png"],
        };
        for n in flat {
            let p = lc.join(format!("{appid}_{n}"));
            if nonempty(&p) {
                return Some(p);
            }
        }
        let dir = lc.join(appid.to_string());
        let mut dirs = vec![dir.clone()];
        if let Ok(rd) = std::fs::read_dir(&dir) {
            let mut subs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            subs.sort();
            dirs.extend(subs);
        }
        for d in &dirs {
            let named: &[&str] = match kind {
                Kind::Cover => &["library_600x900_2x.jpg", "library_600x900.jpg", "library_capsule.jpg"],
                Kind::Banner => &["library_hero.jpg", "header.jpg"],
                Kind::Icon => &[],
                Kind::Logo => &["logo.png"],
            };
            for n in named {
                let p = d.join(n);
                if nonempty(&p) {
                    return Some(p);
                }
            }
            if kind == Kind::Icon {
                if let Ok(rd) = std::fs::read_dir(d) {
                    let mut icons: Vec<PathBuf> = rd
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| {
                            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                            p.extension().and_then(|x| x.to_str()) == Some("jpg")
                                && stem.len() == 40
                                && stem.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                        .filter(|p| nonempty(p))
                        .collect();
                    icons.sort();
                    if let Some(p) = icons.into_iter().next() {
                        return Some(p);
                    }
                }
            }
        }
    }
    None
}

/// Lutris art by slug: coverart/<slug>.jpg, banners/<slug>.jpg, lutris_<slug>.png.
pub fn lutris_local(env: &LocalEnv, slugs: &[String], kind: Kind) -> Option<PathBuf> {
    for slug in slugs.iter().filter(|s| !s.is_empty() && !s.contains('/')) {
        let found = match kind {
            Kind::Cover => env.lutris_cover.iter().flat_map(|d| ["jpg", "png"].map(|e| d.join(format!("{slug}.{e}")))).find(|p| nonempty(p)),
            Kind::Banner => env.lutris_banner.iter().flat_map(|d| ["jpg", "png"].map(|e| d.join(format!("{slug}.{e}")))).find(|p| nonempty(p)),
            Kind::Icon => env.lutris_icon.iter().map(|d| d.join(format!("lutris_{slug}.png"))).find(|p| nonempty(p)),
            Kind::Logo => None,
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

/// One game from Heroic's store cache (legendary / gog / nile library JSON).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HeroicGame {
    pub app_name: String,
    pub title: String,
    pub cover: Option<String>,
    pub banner: Option<String>,
    pub icon: Option<String>,
    pub logo: Option<String>,
}

impl HeroicGame {
    fn url(&self, kind: Kind) -> Option<&str> {
        match kind {
            Kind::Cover => self.cover.as_deref(),
            Kind::Banner => self.banner.as_deref(),
            Kind::Icon => self.icon.as_deref(),
            Kind::Logo => self.logo.as_deref(),
        }
    }
}

/// Every object with an `app_name` anywhere in a Heroic library file. Heroic
/// calls the tall box art `art_square` and the wide one `art_cover`.
pub fn parse_heroic_library(text: &str) -> Vec<HeroicGame> {
    fn walk(v: &Value, out: &mut Vec<HeroicGame>, depth: usize) {
        if depth > 6 {
            return;
        }
        match v {
            Value::Object(m) => {
                if let Some(app) = m.get("app_name").and_then(Value::as_str) {
                    let s = |k: &str| m.get(k).and_then(Value::as_str).map(str::trim).filter(|u| u.starts_with("http")).map(str::to_string);
                    out.push(HeroicGame {
                        app_name: app.to_string(),
                        title: m.get("title").and_then(Value::as_str).unwrap_or("").to_string(),
                        cover: s("art_square"),
                        banner: s("art_background").or_else(|| s("art_cover")),
                        icon: s("art_icon"),
                        logo: s("art_logo"),
                    });
                    return;
                }
                for x in m.values() {
                    walk(x, out, depth + 1);
                }
            }
            Value::Array(a) => {
                for x in a {
                    walk(x, out, depth + 1);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        walk(&v, &mut out, 0);
    }
    out
}

pub fn load_heroic_library(env: &LocalEnv) -> Vec<HeroicGame> {
    let mut out = Vec::new();
    for d in &env.heroic_dirs {
        let Ok(rd) = std::fs::read_dir(d.join("store_cache")) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let small = e.metadata().is_ok_and(|m| m.len() < 64 * 1024 * 1024);
            if p.extension().and_then(|x| x.to_str()) == Some("json") && small {
                if let Ok(t) = std::fs::read_to_string(&p) {
                    out.extend(parse_heroic_library(&t));
                }
            }
        }
    }
    out
}

/// Heroic caches images as `images-cache/<sha256 hex of the URL>` (no extension).
pub fn heroic_cached(env: &LocalEnv, url: &str) -> Option<PathBuf> {
    let digest = crate::util::hex(&crate::util::sha256(url.as_bytes()));
    env.heroic_dirs.iter().map(|d| d.join("images-cache").join(&digest)).find(|p| nonempty(p))
}

/// A Flatpak app's exported icon whose app id ends in one of `names`
/// (`org.example.SomeGame` for "somegame"), largest size first.
pub fn flatpak_icon(env: &LocalEnv, names: &[String]) -> Option<PathBuf> {
    let names: Vec<String> = names.iter().map(|n| n.to_lowercase()).filter(|n| n.len() >= 3).collect();
    if names.is_empty() {
        return None;
    }
    for size in ["512x512", "256x256", "128x128", "96x96", "64x64"] {
        for base in &env.flatpak_icons {
            let Ok(rd) = std::fs::read_dir(base.join(size).join("apps")) else { continue };
            let mut hits: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("png") && nonempty(p))
                .filter(|p| {
                    let id = p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
                    let last = id.rsplit('.').next().unwrap_or("");
                    id.contains('.') && names.iter().any(|n| n == last)
                })
                .collect();
            hits.sort();
            if let Some(p) = hits.into_iter().next() {
                return Some(p);
            }
        }
    }
    None
}

/// What is known about one game for artwork lookups.
#[derive(Debug, Clone, Default)]
pub struct GameCtx {
    pub id: String,
    pub name: String,
    /// (canonical Roblox game id, primary place, universe).
    pub roblox: Option<(i64, u64, Option<u64>)>,
    pub steam_appid: Option<u64>,
    pub lutris_slugs: Vec<String>,
    /// Lowercased Heroic app names and titles this game may be listed under.
    pub heroic_names: Vec<String>,
    pub titles: Vec<String>,
    pub flatpak_names: Vec<String>,
    /// Remote lookups allowed (not ignored or hidden, or asked for explicitly).
    pub remote_ok: bool,
}

/// A local hit: (source, file, Heroic URL it stands for).
pub type LocalHit = (&'static str, PathBuf, Option<String>);

fn heroic_match<'a>(lib: &'a [HeroicGame], c: &GameCtx) -> Option<&'a HeroicGame> {
    lib.iter()
        .find(|g| c.heroic_names.iter().any(|n| n.eq_ignore_ascii_case(&g.app_name)))
        .or_else(|| lib.iter().find(|g| !g.title.is_empty() && c.titles.iter().any(|t| t.eq_ignore_ascii_case(&g.title))))
}

/// The first local file for one image of a game.
pub fn local_find(env: &LocalEnv, lib: &[HeroicGame], c: &GameCtx, kind: Kind) -> Option<LocalHit> {
    if let Some(appid) = c.steam_appid {
        if let Some(p) = steam_local(&env.steam_roots, appid, kind) {
            return Some(("steam-local", p, None));
        }
    }
    if let Some(p) = lutris_local(env, &c.lutris_slugs, kind) {
        return Some(("lutris", p, None));
    }
    if let Some(url) = heroic_match(lib, c).and_then(|g| g.url(kind)) {
        if let Some(p) = heroic_cached(env, url) {
            return Some(("heroic", p, Some(url.to_string())));
        }
    }
    if kind == Kind::Icon {
        if let Some(p) = flatpak_icon(env, &c.flatpak_names) {
            return Some(("flatpak", p, None));
        }
    }
    None
}

/// Home-relative display of a local path (stored as the artwork's origin).
fn tilde(p: &Path) -> String {
    let h = home_dir();
    match p.strip_prefix(&h) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

fn read_image(p: &Path) -> Result<Vec<u8>> {
    let len = std::fs::metadata(p)?.len() as usize;
    if len > MAX_IMAGE {
        bail!("{} is larger than 15 MB", p.display());
    }
    let b = std::fs::read(p)?;
    if media::image_ext(&b).is_none() {
        bail!("{} is not an image", p.display());
    }
    Ok(b)
}

/// Everything artwork lookups need to know about the library.
pub fn load_contexts(db: &Db, cfg: &Config, only: Option<&HashSet<String>>) -> Result<Vec<GameCtx>> {
    let merges: HashMap<String, String> = db.app_merges()?.into_iter().collect();
    let hidden = db.hidden_apps()?;
    // Store ids recorded by the Heroic / Lutris playtime import, per canonical game.
    let mut store_ids: HashMap<String, Vec<(String, String)>> = HashMap::new();
    {
        let mut st = db.conn.prepare("SELECT game_key, source, store_id FROM app_baseline")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
        for r in rows {
            let (k, src, id) = r?;
            let canon = merges.get(&k).cloned().unwrap_or(k);
            store_ids.entry(canon).or_default().push((src, id));
        }
    }
    let want = |id: &str| only.is_none_or(|s| s.contains(id));
    let mut out = Vec::new();
    for g in db.app_games()? {
        if g.key == "roblox" || merges.contains_key(&g.key) || !want(&g.key) {
            continue;
        }
        let name = cfg.display_name_t(&g.key, &g.raw_name, g.title.as_deref());
        let (prefix, rest) = g.key.split_once(':').unwrap_or(("", g.key.as_str()));
        let mut c = GameCtx { id: g.key.clone(), name: name.clone(), ..Default::default() };
        if prefix == "steam" {
            c.steam_appid = rest.parse().ok().or_else(|| crate::stores::steam_app_by_dir(rest).map(|a| a.appid));
        }
        // An identified Steam app (see `identify`) brings Steam / SteamGridDB art.
        if c.steam_appid.is_none() {
            c.steam_appid = crate::identify::ident_appid(db, &g.key);
        }
        let ids = store_ids.get(&g.key).cloned().unwrap_or_default();
        if prefix == "lutris" {
            c.lutris_slugs.push(rest.to_string());
        }
        for (src, id) in &ids {
            if src == "lutris" {
                c.lutris_slugs.push(id.clone());
            } else if src == "heroic" {
                c.heroic_names.push(id.to_lowercase());
            }
        }
        if prefix == "heroic" || prefix == "epic" {
            c.heroic_names.push(rest.to_string());
        }
        c.lutris_slugs.push(crate::util::slugify(&name));
        if let Some(t) = &g.title {
            c.lutris_slugs.push(crate::util::slugify(t));
            c.titles.push(t.clone());
        }
        c.titles.push(name);
        c.lutris_slugs.dedup();
        if prefix == "native" {
            c.flatpak_names.push(rest.to_string());
        }
        c.flatpak_names.push(crate::util::stem(&g.raw_name));
        let explicit = only.is_some_and(|s| s.contains(&g.key));
        c.remote_ok = explicit || !(cfg.is_user_ignored(&g.key, &g.raw_name) || hidden.contains(&g.key));
        out.push(c);
    }
    for g in db.roblox_games()? {
        let id = format!("rbx:{}", g.id);
        if !want(&id) || (g.hidden && only.is_none()) {
            continue;
        }
        // Artwork always comes from the primary (live) place's universe.
        let primary = g.primary_place_id;
        let universe: Option<i64> = db
            .conn
            .query_row("SELECT universe_id FROM roblox_places WHERE place_id = ?1", [primary], |r| r.get(0))
            .ok()
            .flatten();
        out.push(GameCtx {
            name: g.name.clone().unwrap_or_else(|| format!("Place {primary}")),
            roblox: Some((g.id, primary as u64, universe.map(|u| u as u64))),
            remote_ok: true,
            id,
            ..Default::default()
        });
    }
    Ok(out)
}

// ------------------------------------------------------------ parsers

/// First game id of a SteamGridDB search response.
pub fn parse_sgdb_search(text: &str) -> Option<u64> {
    let v: Value = serde_json::from_str(text).ok()?;
    v["data"].as_array()?.first()?["id"].as_u64()
}

/// Genres from `store.steampowered.com/api/appdetails?appids=X&filters=genres`.
pub fn parse_steam_genres(text: &str, appid: u64) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<Value>(text) else { return vec![] };
    let app = &v[appid.to_string()];
    if app["success"].as_bool() != Some(true) {
        return vec![];
    }
    app["data"]["genres"]
        .as_array()
        .map(|a| a.iter().filter_map(|g| g["description"].as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default()
}

pub fn steam_cdn_urls(appid: u64, kind: Kind) -> Vec<String> {
    match kind {
        Kind::Cover => vec![format!("{STEAM_CDN}/{appid}/library_600x900.jpg")],
        Kind::Banner => vec![format!("{STEAM_CDN}/{appid}/library_hero.jpg"), format!("{STEAM_CDN}/{appid}/header.jpg")],
        Kind::Logo => vec![format!("{STEAM_CDN}/{appid}/logo.png")],
        Kind::Icon => vec![],
    }
}

/// Steam store art at the highest resolution Steam publishes (HQ without a
/// SteamGridDB key): the 2x capsule (1200x1800), the hero (3840x1240), the logo.
pub fn steam_cdn_hq_urls(appid: u64, kind: Kind) -> Vec<String> {
    match kind {
        Kind::Cover => vec![format!("{STEAM_CDN}/{appid}/library_600x900_2x.jpg"), format!("{STEAM_CDN}/{appid}/library_600x900.jpg")],
        Kind::Banner => vec![format!("{STEAM_CDN}/{appid}/library_hero.jpg")],
        Kind::Logo => vec![format!("{STEAM_CDN}/{appid}/logo.png")],
        Kind::Icon => vec![],
    }
}

/// Game id from SteamGridDB's `/games/steam/{appid}` (or `/games/id/{id}`).
pub fn parse_sgdb_game(text: &str) -> Option<u64> {
    let v: Value = serde_json::from_str(text).ok()?;
    if v["success"].as_bool() == Some(false) {
        return None;
    }
    v["data"]["id"].as_u64()
}

/// One image from a SteamGridDB grids / heroes / logos / icons list.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SgdbImage {
    pub url: String,
    pub width: u32,
    pub height: u32,
    pub mime: String,
    pub style: String,
    pub nsfw: bool,
    pub humor: bool,
    pub epilepsy: bool,
}

/// Every usable image of a SteamGridDB image list, in the API's order.
pub fn parse_sgdb_list(text: &str) -> Vec<SgdbImage> {
    let Ok(v) = serde_json::from_str::<Value>(text) else { return vec![] };
    if v["success"].as_bool() == Some(false) {
        return vec![];
    }
    let n = |x: &Value| x.as_u64().unwrap_or(0).min(u32::MAX as u64) as u32;
    let s = |x: &Value| x.as_str().unwrap_or("").to_string();
    v["data"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|i| {
                    let url = i["url"].as_str()?.trim().to_string();
                    url.starts_with("https://").then(|| SgdbImage {
                        url,
                        width: n(&i["width"]),
                        height: n(&i["height"]),
                        mime: s(&i["mime"]),
                        style: s(&i["style"]),
                        nsfw: i["nsfw"].as_bool().unwrap_or(false),
                        humor: i["humor"].as_bool().unwrap_or(false),
                        epilepsy: i["epilepsy"].as_bool().unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The image to use for a slot: no NSFW / humor / epilepsy-flagged art, the
/// right shape, then the largest (logos: PNG and official / white styles
/// first). Ties keep the API's order (its own ranking).
pub fn best_sgdb(list: &[SgdbImage], kind: Kind) -> Option<&SgdbImage> {
    let shape_ok = |i: &SgdbImage| match kind {
        Kind::Cover => i.height > i.width,
        Kind::Banner => i.width > i.height,
        Kind::Icon => i.width == i.height || i.width == 0,
        Kind::Logo => true,
    };
    // (preference, area): logos rank PNG, then official / white styles, before size.
    let score = |i: &SgdbImage| {
        let pref = match kind {
            Kind::Logo => (i.mime == "image/png" || i.url.ends_with(".png")) as u8 * 2 + matches!(i.style.as_str(), "official" | "white") as u8,
            _ => 0,
        };
        (pref, i.width as u64 * i.height as u64)
    };
    let mut best: Option<&SgdbImage> = None;
    for i in list.iter().filter(|i| !i.nsfw && !i.humor && !i.epilepsy && shape_ok(i)) {
        if best.is_none_or(|b| score(i) > score(b)) {
            best = Some(i);
        }
    }
    best
}

/// SteamGridDB list URLs for one slot, tried in order.
pub fn sgdb_urls(game: u64, kind: Kind) -> Vec<String> {
    const SAFE: &str = "nsfw=false&humor=false&epilepsy=false&types=static";
    match kind {
        Kind::Cover => vec![
            format!("{SGDB}/grids/game/{game}?dimensions=600x900,660x930&mimes=image/png,image/jpeg,image/webp&{SAFE}"),
            format!("{SGDB}/grids/game/{game}?dimensions=342x482&mimes=image/png,image/jpeg,image/webp&{SAFE}"),
        ],
        Kind::Banner => vec![format!("{SGDB}/heroes/game/{game}?mimes=image/png,image/jpeg,image/webp&{SAFE}")],
        Kind::Logo => vec![format!("{SGDB}/logos/game/{game}?mimes=image/png,image/webp&{SAFE}")],
        Kind::Icon => vec![
            format!("{SGDB}/icons/game/{game}?mimes=image/png&{SAFE}"),
            format!("{SGDB}/grids/game/{game}?dimensions=512x512,1024x1024&mimes=image/png,image/jpeg&{SAFE}"),
        ],
    }
}

// ------------------------------------------------------------ safe downloads

/// May a URL given by a user (or a third-party API) be fetched from here?
/// Loopback, private, link-local, CGNAT, multicast and reserved ranges are
/// refused, so a LAN-exposed server can't be used to probe its own network.
pub fn ip_allowed(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let o = a.octets();
            !(a.is_loopback()
                || a.is_private()
                || a.is_link_local()
                || a.is_unspecified()
                || a.is_broadcast()
                || a.is_multicast()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
                || o[0] >= 240)
        }
        IpAddr::V6(a) => {
            if let Some(v4) = a.to_ipv4_mapped() {
                return ip_allowed(IpAddr::V4(v4));
            }
            let s = a.segments();
            !(a.is_loopback()
                || a.is_unspecified()
                || a.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00
                || (s[0] & 0xffc0) == 0xfe80
                || (s[0] & 0xffc0) == 0xfec0
                || (s[0] == 0 && s[1] == 0 && s[2] == 0 && s[3] == 0 && s[4] == 0 && s[5] == 0))
        }
    }
}

fn host_ip(u: &reqwest::Url) -> Option<IpAddr> {
    u.host_str()?.trim_start_matches('[').trim_end_matches(']').parse().ok()
}

/// Validate a URL before any request: http(s) only, a host, no credentials,
/// no literal local addresses.
pub fn check_url(raw: &str) -> Result<reqwest::Url> {
    let u = reqwest::Url::parse(raw.trim()).context("not a valid URL")?;
    if !matches!(u.scheme(), "http" | "https") {
        bail!("only http:// and https:// URLs can be fetched");
    }
    let host = u.host_str().filter(|h| !h.is_empty()).context("the URL has no host")?.to_lowercase();
    if !u.username().is_empty() || u.password().is_some() {
        bail!("URLs with credentials are not fetched");
    }
    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") || host.ends_with(".internal") {
        bail!("local host names are not fetched");
    }
    if let Some(ip) = host_ip(&u) {
        if !ip_allowed(ip) {
            bail!("{ip} is a local or private address");
        }
    }
    Ok(u)
}

/// Download an image from an untrusted URL: every hop is checked (redirects
/// are followed by hand, at most 3), the connection is pinned to the checked
/// address, the body is capped at `max` bytes and must sniff as an image.
pub async fn fetch_public_image(raw: &str, max: usize, timeout_secs: u64) -> Result<Vec<u8>> {
    let fut = async {
        let mut url = check_url(raw)?;
        for _ in 0..4 {
            let host = url.host_str().unwrap_or("").to_string();
            let port = url.port_or_known_default().unwrap_or(80);
            let literal = host_ip(&url);
            let addrs: Vec<SocketAddr> = match literal {
                Some(ip) => vec![SocketAddr::new(ip, port)],
                None => tokio::net::lookup_host((host.as_str(), port)).await.with_context(|| format!("resolving {host}"))?.collect(),
            };
            if addrs.is_empty() {
                bail!("{host} does not resolve");
            }
            if addrs.iter().any(|a| !ip_allowed(a.ip())) {
                bail!("{host} resolves to a local or private address");
            }
            let mut b = reqwest::Client::builder()
                .user_agent(concat!("pb-track/", env!("CARGO_PKG_VERSION")))
                .redirect(reqwest::redirect::Policy::none())
                .timeout(std::time::Duration::from_secs(timeout_secs));
            if literal.is_none() {
                b = b.resolve(&host, addrs[0]);
            }
            let client = b.build()?;
            let resp = client.get(url.clone()).send().await?;
            if resp.status().is_redirection() {
                let loc = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .context("redirect without a location")?;
                url = check_url(url.join(loc)?.as_str())?;
                continue;
            }
            let mut resp = resp.error_for_status()?;
            if resp.content_length().is_some_and(|n| n as usize > max) {
                bail!("the image is larger than {} MB", max / (1024 * 1024));
            }
            let mut buf = Vec::new();
            while let Some(chunk) = resp.chunk().await? {
                buf.extend_from_slice(&chunk);
                if buf.len() > max {
                    bail!("the image is larger than {} MB", max / (1024 * 1024));
                }
            }
            if media::image_ext(&buf).is_none() {
                bail!("the URL did not return a PNG, JPEG, WebP or GIF image");
            }
            return Ok(buf);
        }
        bail!("too many redirects")
    };
    tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), fut).await.context("download timed out")?
}

async fn get_text(client: &reqwest::Client, url: &str, auth: Option<&str>) -> Result<String> {
    let mut rq = client.get(url);
    if let Some(a) = auth {
        rq = rq.header("Authorization", a);
    }
    Ok(rq.send().await?.error_for_status()?.text().await?)
}

// ------------------------------------------------------------ refresh

#[derive(Default, Debug, Clone)]
pub struct RefreshReport {
    pub downloaded: usize,
    pub local: usize,
    /// HQ downloads that were not larger than the cached image (kept as is).
    pub kept: usize,
    pub failed: Vec<String>,
}

/// What a refresh should do.
#[derive(Default, Debug, Clone, PartialEq)]
pub struct RefreshOpts {
    /// Re-pull images that are already cached (custom uploads never).
    pub force: bool,
    /// Prefer the highest-resolution remote art (SteamGridDB first).
    pub hq: bool,
    /// Only these slots (None = all).
    pub kinds: Option<Vec<Kind>>,
}

impl RefreshOpts {
    pub fn wants(&self, k: Kind) -> bool {
        self.kinds.as_ref().is_none_or(|ks| ks.contains(&k))
    }

    /// Two queued requests folded into one that does what both asked for.
    fn merge(self, o: RefreshOpts) -> RefreshOpts {
        let kinds = match (self.kinds, o.kinds) {
            (Some(mut a), Some(b)) => {
                for k in b {
                    if !a.contains(&k) {
                        a.push(k);
                    }
                }
                Some(a)
            }
            _ => None,
        };
        RefreshOpts { force: self.force || o.force, hq: self.hq || o.hq, kinds }
    }
}

/// The state of one slot, as far as planning a refresh goes.
#[derive(Default, Debug, Clone, Copy)]
pub struct SlotState {
    pub custom: bool,
    pub has_file: bool,
    pub low_res: bool,
    pub from_sgdb: bool,
    /// A remote attempt failed less than `retry_days` ago.
    pub recent_miss: bool,
}

/// What to do with one slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotPlan {
    /// Nothing (already fine, or not allowed).
    Skip,
    /// A custom upload: only make sure it's recorded.
    Custom,
    /// Local files only (remote downloads are off, not allowed, or retried later).
    LocalOnly,
    /// Local files, then the normal remote sources.
    Normal,
    /// The best remote art first (SteamGridDB, then Steam's 2x art), local files as a fallback.
    Hq,
}

/// Decide what a refresh does with one slot. `remote` is `[artwork] remote`,
/// `remote_ok` whether this game may be looked up remotely, `sgdb` whether a
/// SteamGridDB key is set.
pub fn plan_slot(o: &RefreshOpts, remote: bool, remote_ok: bool, sgdb: bool, s: &SlotState) -> SlotPlan {
    if s.custom {
        return SlotPlan::Custom;
    }
    let can_remote = remote && remote_ok;
    if o.hq {
        let improvable = !s.has_file || s.low_res || (sgdb && !s.from_sgdb);
        return match (improvable, can_remote, s.has_file) {
            (false, _, _) => SlotPlan::Skip,
            (true, true, _) => SlotPlan::Hq,
            (true, false, false) => SlotPlan::LocalOnly,
            (true, false, true) => SlotPlan::Skip,
        };
    }
    if s.has_file && !o.force {
        return SlotPlan::Skip;
    }
    if !can_remote || (s.recent_miss && !o.force) {
        return SlotPlan::LocalOnly;
    }
    SlotPlan::Normal
}

struct LastRun {
    at: i64,
    downloaded: usize,
    local: usize,
    failed: usize,
}

static RUNNING: AtomicBool = AtomicBool::new(false);
static LAST: Mutex<Option<LastRun>> = Mutex::new(None);
/// A request that arrived while a refresh was running: (ids, None = all), options.
type Pending = (Option<HashSet<String>>, RefreshOpts);
static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

pub fn is_running() -> bool {
    RUNNING.load(Ordering::SeqCst)
}

/// Run a refresh in the background; one that arrives while another runs is
/// queued (and merged with any other queued request). Returns true when started or queued.
pub fn spawn_refresh(cfg: Config, ids: Option<HashSet<String>>, opts: RefreshOpts) -> bool {
    if RUNNING.swap(true, Ordering::SeqCst) {
        let mut p = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        *p = Some(match p.take() {
            None => (ids, opts),
            Some((a, o)) => (
                match (a, ids) {
                    (Some(mut a), Some(b)) => {
                        a.extend(b);
                        Some(a)
                    }
                    _ => None,
                },
                o.merge(opts),
            ),
        });
        return true;
    }
    tokio::spawn(async move {
        let (mut ids, mut opts) = (ids, opts);
        loop {
            match refresh(&cfg, ids.as_ref(), &opts).await {
                Ok(r) => {
                    if r.downloaded + r.local > 0 {
                        eprintln!("pb-track: artwork: {} downloaded, {} from local files", r.downloaded, r.local);
                    }
                    *LAST.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(LastRun { at: now(), downloaded: r.downloaded, local: r.local, failed: r.failed.len() });
                }
                Err(e) => eprintln!("pb-track: artwork refresh failed: {e:#}"),
            }
            match PENDING.lock().unwrap_or_else(|e| e.into_inner()).take() {
                Some((i, o)) => {
                    ids = i;
                    opts = o;
                }
                None => break,
            }
        }
        RUNNING.store(false, Ordering::SeqCst);
    });
    true
}

/// Why an HQ request can't do everything it asks for (shown in the dashboard).
pub fn hq_note(cfg: &Config) -> Option<String> {
    if !cfg.artwork.remote {
        Some("Remote downloads are off ([artwork] remote = false): only local launcher files are used".into())
    } else if cfg.steamgriddb_api_key.trim().is_empty() {
        Some("No SteamGridDB key set: using Steam store art where available".into())
    } else {
        None
    }
}

fn art(id: &str, kind: Kind, source: &str, file: Option<String>, origin: Option<String>, status: &str, error: Option<String>) -> ArtRow {
    ArtRow {
        game_id: id.to_string(),
        kind: kind.as_str().to_string(),
        source: source.to_string(),
        file,
        origin,
        status: status.to_string(),
        error,
        fetched_at: now(),
    }
}

fn save_rows(rows: &[ArtRow]) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let db = Db::open()?;
    let tx = db.conn.unchecked_transaction()?;
    for r in rows {
        db.record_art(r)?;
    }
    tx.commit()?;
    Ok(())
}

/// Built-in tags that need no network: Minecraft is a sandbox game.
pub fn ensure_builtin_tags(db: &Db) -> Result<()> {
    db.conn.execute(
        "INSERT OR IGNORE INTO game_tags(game_id, tag, source)
         SELECT key, 'Sandbox', 'builtin' FROM games
         WHERE key NOT IN (SELECT from_key FROM app_merge)
           AND NOT EXISTS (SELECT 1 FROM game_tags t WHERE t.game_id = key AND t.tag = 'Sandbox' COLLATE NOCASE)
           AND (key = ?1 OR launcher IN ('modrinth', 'prism') OR lower(COALESCE(title, raw_name)) LIKE '%minecraft%')",
        [crate::procscan::MINECRAFT_KEY],
    )?;
    Ok(())
}

struct RemoteJob {
    ctx: usize,
    kind: Kind,
    heroic_url: Option<String>,
    had_file: bool,
    hq: bool,
    /// HQ only: a local file to fall back to when nothing remote is found.
    local: Option<LocalHit>,
}

/// May `bytes` replace the slot's current image in HQ mode? Only a larger one does.
fn hq_better(id: &str, kind: Kind, bytes: &[u8]) -> bool {
    let cur = media::find(id, kind).and_then(|(f, _)| media::file_dims(&f));
    match (cur, media::image_dims(bytes)) {
        (Some((cw, ch)), Some((w, h))) => (w as u64 * h as u64) > (cw as u64 * ch as u64),
        (Some(_), None) => false,
        (None, _) => true,
    }
}

/// SteamGridDB game id: by Steam appid first, then by name.
async fn sgdb_game(client: &reqwest::Client, auth: &str, c: &GameCtx) -> Result<Option<u64>> {
    if let Some(appid) = c.steam_appid {
        // An unknown appid is a 404: fall through to the name search.
        if let Ok(t) = get_text(client, &format!("{SGDB}/games/steam/{appid}"), Some(auth)).await {
            if let Some(g) = parse_sgdb_game(&t) {
                return Ok(Some(g));
            }
        }
    }
    let t = get_text(client, &format!("{SGDB}/search/autocomplete/{}", media::urlencode(&c.name)), Some(auth)).await?;
    Ok(parse_sgdb_search(&t))
}

/// The best SteamGridDB image URL for a slot (None: nothing suitable).
async fn sgdb_pick(client: &reqwest::Client, auth: &str, game: u64, kind: Kind) -> Result<Option<String>> {
    let mut last = None;
    for url in sgdb_urls(game, kind) {
        match get_text(client, &url, Some(auth)).await {
            Ok(t) => {
                if let Some(i) = best_sgdb(&parse_sgdb_list(&t), kind) {
                    return Ok(Some(i.url.clone()));
                }
            }
            Err(e) => last = Some(e),
        }
    }
    match last {
        Some(e) => Err(e),
        None => Ok(None),
    }
}

/// Fill missing artwork (all games, or `only`). `force` re-pulls images that
/// are already cached; `hq` replaces missing / low-res / non-SteamGridDB
/// images with larger ones. Custom uploads are never replaced.
pub async fn refresh(cfg: &Config, only: Option<&HashSet<String>>, opts: &RefreshOpts) -> Result<RefreshReport> {
    let mut rep = RefreshReport::default();
    let env = LocalEnv::system();
    let (ctxs, rows) = {
        let db = Db::open()?;
        ensure_builtin_tags(&db)?;
        (load_contexts(&db, cfg, only)?, db.art_rows()?)
    };
    let lib = load_heroic_library(&env);
    let t0 = now();
    let retry = cfg.artwork.retry_days.max(1) * 86_400;
    let key = cfg.steamgriddb_api_key.trim().to_string();
    let mut records = Vec::new();
    let mut jobs: Vec<RemoteJob> = Vec::new();
    for (i, c) in ctxs.iter().enumerate() {
        for kind in Kind::ALL.into_iter().filter(|k| opts.wants(*k)) {
            let row = rows.get(&(c.id.clone(), kind.as_str().to_string()));
            let custom = media::find_custom(&c.id, kind);
            let has_file = media::find(&c.id, kind).is_some();
            let st = SlotState {
                custom: custom.is_some(),
                has_file,
                low_res: media::is_low_res(&c.id, kind),
                from_sgdb: row.is_some_and(|r| r.source == "steamgriddb"),
                recent_miss: row.is_some_and(|r| r.status != "ok" && t0 - r.fetched_at < retry && r.source != "custom"),
            };
            // Roblox has no SteamGridDB art: HQ there means "fill what's missing".
            let o = if opts.hq && c.roblox.is_some() { RefreshOpts { hq: false, ..opts.clone() } } else { opts.clone() };
            let plan = plan_slot(&o, cfg.artwork.remote, c.remote_ok, !key.is_empty(), &st);
            match plan {
                SlotPlan::Skip => continue,
                SlotPlan::Custom => {
                    let f = custom.map(|c| c.0);
                    if row.is_none_or(|r| r.source != "custom" || r.file != f) {
                        records.push(art(&c.id, kind, "custom", f, row.and_then(|r| r.origin.clone()), "ok", None));
                    }
                    continue;
                }
                SlotPlan::Hq => {
                    let heroic_url = heroic_match(&lib, c).and_then(|g| g.url(kind)).map(str::to_string);
                    let local = if has_file { None } else { local_find(&env, &lib, c, kind) };
                    jobs.push(RemoteJob { ctx: i, kind, heroic_url, had_file: has_file, hq: true, local });
                    continue;
                }
                SlotPlan::LocalOnly | SlotPlan::Normal => {}
            }
            if let Some((source, path, url)) = local_find(&env, &lib, c, kind) {
                match read_image(&path).and_then(|b| media::save_fetched(&c.id, kind, &b)) {
                    Ok(f) => {
                        rep.local += 1;
                        records.push(art(&c.id, kind, source, Some(f), Some(url.unwrap_or_else(|| tilde(&path))), "ok", None));
                        continue;
                    }
                    Err(e) => rep.failed.push(format!("{} {}: {e:#}", c.name, kind.as_str())),
                }
            }
            if plan == SlotPlan::LocalOnly {
                if !has_file && !(cfg.artwork.remote && c.remote_ok) {
                    let why = if cfg.artwork.remote { "hidden or ignored" } else { "no local artwork (remote downloads are off)" };
                    records.push(art(&c.id, kind, "none", None, None, "missing", Some(why.into())));
                }
                continue;
            }
            let heroic_url = heroic_match(&lib, c).and_then(|g| g.url(kind)).map(str::to_string);
            jobs.push(RemoteJob { ctx: i, kind, heroic_url, had_file: has_file, hq: false, local: None });
        }
    }
    save_rows(&records)?;
    records.clear();
    if !cfg.artwork.remote {
        return Ok(rep);
    }
    let client = roblox_api::client()?;

    // ---- Roblox: batched thumbnails (no portrait art exists) ----
    let mut universes: HashMap<usize, u64> = HashMap::new();
    for (i, c) in ctxs.iter().enumerate() {
        let Some((gid, place, uni)) = c.roblox else { continue };
        let has_job = jobs.iter().any(|j| j.ctx == i);
        if !has_job && !cfg.artwork.fetch_genres {
            continue;
        }
        let u = match uni {
            Some(u) => u,
            None if has_job => match roblox_api::universe_of(&client, place).await {
                Ok(u) => {
                    let db = Db::open()?;
                    db.conn.execute(
                        "INSERT INTO roblox_places(place_id, universe_id, fetched_at) VALUES (?1, ?2, ?3)
                         ON CONFLICT(place_id) DO UPDATE SET universe_id = ?2",
                        rusqlite::params![place as i64, u as i64, now()],
                    )?;
                    db.conn.execute(
                        "UPDATE roblox_games SET universe_id = ?2 WHERE id = ?1 AND universe_id IS NULL",
                        rusqlite::params![gid, u as i64],
                    )?;
                    u
                }
                Err(e) => {
                    rep.failed.push(format!("place {place}: {e:#}"));
                    continue;
                }
            },
            None => continue,
        };
        universes.insert(i, u);
    }
    let rbx_jobs: Vec<&RemoteJob> = jobs.iter().filter(|j| ctxs[j.ctx].roblox.is_some()).collect();
    let need_unis: Vec<u64> = {
        let mut v: Vec<u64> = rbx_jobs.iter().filter_map(|j| universes.get(&j.ctx).copied()).collect();
        v.sort();
        v.dedup();
        v
    };
    // Names of unnamed (non-curated) games and genres, from the same API.
    let all_unis: Vec<u64> = {
        let mut v: Vec<u64> = universes.values().copied().collect();
        v.sort();
        v.dedup();
        v
    };
    for chunk in all_unis.chunks(50) {
        let Ok(infos) = roblox_api::games_info(&client, chunk).await else { continue };
        let db = Db::open()?;
        for info in infos {
            for (i, u) in &universes {
                if *u != info.id {
                    continue;
                }
                let c = &ctxs[*i];
                let (gid, place, _) = c.roblox.unwrap();
                let named = db.roblox_game(gid)?.is_none_or(|g| g.name_locked || g.name.is_some());
                if !named {
                    let _ = db.apply_resolution(place, info.id, &info.name, info.root_place_id);
                }
                if cfg.artwork.fetch_genres {
                    for g in info.genres() {
                        db.add_tag(&c.id, &g, "roblox")?;
                    }
                }
            }
        }
    }
    for chunk in need_unis.chunks(50) {
        let wants = |k: Kind| rbx_jobs.iter().any(|j| j.kind == k && universes.get(&j.ctx).is_some_and(|u| chunk.contains(u)));
        let icons = if wants(Kind::Icon) {
            roblox_api::icons(&client, chunk).await.unwrap_or_else(|e| {
                rep.failed.push(format!("icons: {e:#}"));
                HashMap::new()
            })
        } else {
            HashMap::new()
        };
        let banners = if wants(Kind::Banner) {
            roblox_api::banners(&client, chunk).await.unwrap_or_else(|e| {
                rep.failed.push(format!("banners: {e:#}"));
                HashMap::new()
            })
        } else {
            HashMap::new()
        };
        for j in rbx_jobs.iter().filter(|j| universes.get(&j.ctx).is_some_and(|u| chunk.contains(u))) {
            let c = &ctxs[j.ctx];
            let u = universes[&j.ctx];
            let map = match j.kind {
                Kind::Icon => &icons,
                Kind::Banner => &banners,
                Kind::Cover | Kind::Logo => {
                    if !j.had_file {
                        let why = if j.kind == Kind::Cover { "Roblox has no portrait art" } else { "Roblox has no logo art" };
                        records.push(art(&c.id, j.kind, "none", None, None, "missing", Some(why.into())));
                    }
                    continue;
                }
            };
            let Some(url) = map.get(&u) else {
                records.push(art(&c.id, j.kind, "roblox", None, None, "missing", Some("not available yet".into())));
                continue;
            };
            match fetch_public_image(url, MAX_IMAGE, 20).await.and_then(|b| media::save_fetched(&c.id, j.kind, &b)) {
                Ok(f) => {
                    rep.downloaded += 1;
                    records.push(art(&c.id, j.kind, "roblox", Some(f), Some(url.clone()), "ok", None));
                }
                Err(e) => {
                    rep.failed.push(format!("{} {}: {e:#}", c.name, j.kind.as_str()));
                    records.push(art(&c.id, j.kind, "roblox", None, Some(url.clone()), "error", Some(format!("{e:#}"))));
                }
            }
        }
    }
    // Roblox jobs whose universe could not be found.
    for j in rbx_jobs.iter().filter(|j| !universes.contains_key(&j.ctx)) {
        records.push(art(&ctxs[j.ctx].id, j.kind, "roblox", None, None, "error", Some("universe unknown".into())));
    }
    save_rows(&records)?;
    records.clear();

    // ---- everything else: SteamGridDB, Heroic URL, Steam store art ----
    let auth = format!("Bearer {key}");
    let mut sgdb_ids: HashMap<usize, Option<u64>> = HashMap::new();
    for j in jobs.iter().filter(|j| ctxs[j.ctx].roblox.is_none()) {
        let c = &ctxs[j.ctx];
        let mut last_err: Option<String> = None;
        let mut done = false;
        let mut tried = false;
        // SteamGridDB first when a key is set (in HQ mode and for missing art alike).
        if !key.is_empty() {
            tried = true;
            let gid = match sgdb_ids.get(&j.ctx) {
                Some(g) => *g,
                None => {
                    let g = match sgdb_game(&client, &auth, c).await {
                        Ok(g) => g,
                        Err(e) => {
                            last_err = Some(format!("steamgriddb: {e:#}"));
                            None
                        }
                    };
                    sgdb_ids.insert(j.ctx, g);
                    g
                }
            };
            match gid {
                Some(g) => match sgdb_pick(&client, &auth, g, j.kind).await {
                    Ok(Some(img)) => match fetch_public_image(&img, MAX_IMAGE, 30).await {
                        Ok(b) if j.hq && j.had_file && !hq_better(&c.id, j.kind, &b) => {
                            rep.kept += 1;
                            done = true;
                        }
                        Ok(b) => match media::save_fetched(&c.id, j.kind, &b) {
                            Ok(f) => {
                                rep.downloaded += 1;
                                records.push(art(&c.id, j.kind, "steamgriddb", Some(f), Some(img), "ok", None));
                                done = true;
                            }
                            Err(e) => last_err = Some(format!("steamgriddb: {e:#}")),
                        },
                        Err(e) => last_err = Some(format!("steamgriddb: {e:#}")),
                    },
                    Ok(None) => last_err = last_err.or(Some("steamgriddb: no image".into())),
                    Err(e) => last_err = Some(format!("steamgriddb: {e:#}")),
                },
                None => last_err = last_err.or(Some("steamgriddb: no match".into())),
            }
        }
        if !done {
            let mut cands: Vec<(&'static str, String)> = Vec::new();
            if let (Some(appid), true) = (c.steam_appid, cfg.artwork.steam_cdn) {
                let urls = if j.hq { steam_cdn_hq_urls(appid, j.kind) } else { steam_cdn_urls(appid, j.kind) };
                cands.extend(urls.into_iter().map(|u| ("steam-cdn", u)));
            }
            // Heroic's library art is store-sized: a fallback, and in HQ mode only for missing slots.
            if let Some(u) = j.heroic_url.as_ref().filter(|_| !j.hq || !j.had_file) {
                if j.hq {
                    cands.push(("heroic", u.clone()));
                } else {
                    cands.insert(0, ("heroic", u.clone()));
                }
            }
            tried |= !cands.is_empty();
            for (src, url) in &cands {
                match fetch_public_image(url, MAX_IMAGE, 20).await {
                    Ok(b) if j.hq && j.had_file && !hq_better(&c.id, j.kind, &b) => {
                        rep.kept += 1;
                        done = true;
                        break;
                    }
                    Ok(b) => match media::save_fetched(&c.id, j.kind, &b) {
                        Ok(f) => {
                            rep.downloaded += 1;
                            records.push(art(&c.id, j.kind, src, Some(f), Some(url.clone()), "ok", None));
                            done = true;
                            break;
                        }
                        Err(e) => last_err = Some(format!("{src}: {e:#}")),
                    },
                    Err(e) => last_err = Some(format!("{src}: {e:#}")),
                }
            }
        }
        if !done {
            if let Some((source, path, url)) = &j.local {
                if let Ok(f) = read_image(path).and_then(|b| media::save_fetched(&c.id, j.kind, &b)) {
                    rep.local += 1;
                    records.push(art(&c.id, j.kind, source, Some(f), Some(url.clone().unwrap_or_else(|| tilde(path))), "ok", None));
                    continue;
                }
            }
            let src = if !key.is_empty() { "steamgriddb" } else if c.steam_appid.is_some() && cfg.artwork.steam_cdn { "steam-cdn" } else if j.heroic_url.is_some() { "heroic" } else { "none" };
            let status = if tried && last_err.as_deref().is_some_and(|e| !e.contains("404") && !e.contains("no ")) { "error" } else { "missing" };
            if let Some(e) = &last_err {
                rep.failed.push(format!("{} {}: {e}", c.name, j.kind.as_str()));
            }
            if !j.had_file {
                records.push(art(&c.id, j.kind, src, None, None, status, last_err.or(Some("no source has this image".into()))));
            }
        }
    }
    save_rows(&records)?;

    // ---- Steam store genres ----
    if cfg.artwork.fetch_genres {
        let todo: Vec<(String, u64)> = {
            let db = Db::open()?;
            let mut v = Vec::new();
            for c in ctxs.iter().filter(|c| c.remote_ok) {
                let Some(appid) = c.steam_appid else { continue };
                // The cached store description already brought its genres.
                if crate::identify::has_desc(&db, &c.id, appid) && !opts.force {
                    continue;
                }
                let has = db
                    .conn
                    .query_row("SELECT COUNT(*) FROM game_tags WHERE game_id = ?1 AND source = 'steam'", [&c.id], |r| r.get::<_, i64>(0))?
                    > 0;
                let checked: i64 = db.meta_get(&format!("genres:{}", c.id))?.and_then(|v| v.parse().ok()).unwrap_or(0);
                if (has && !opts.force) || (!opts.force && t0 - checked < retry) {
                    continue;
                }
                v.push((c.id.clone(), appid));
            }
            v.truncate(GENRE_LOOKUPS_PER_RUN);
            v
        };
        for (id, appid) in todo {
            let url = format!("https://store.steampowered.com/api/appdetails?appids={appid}&filters=genres");
            let genres = match get_text(&client, &url, None).await {
                Ok(t) => parse_steam_genres(&t, appid),
                Err(e) => {
                    rep.failed.push(format!("{id} genres: {e:#}"));
                    continue;
                }
            };
            let db = Db::open()?;
            for g in &genres {
                db.add_tag(&id, g, "steam")?;
            }
            db.meta_set(&format!("genres:{id}"), &now().to_string())?;
        }
    }
    Ok(rep)
}

// ------------------------------------------------------------ dashboard views

fn slot(id: &str, name: &str, kind: Kind, row: Option<&ArtRow>) -> Value {
    let custom = media::find_custom(id, kind).is_some();
    let real = media::has_real(id, kind);
    let dims = if real { media::dims(id, kind) } else { None };
    json!({
        // Logos have no monogram: null when there is none.
        "url": if kind == Kind::Logo { media::real_url(id, kind).map(Value::String).unwrap_or(Value::Null) } else { json!(media::url_for(id, name, kind)) },
        "real": real,
        "custom": custom,
        "source": if custom { Some("custom".to_string()) } else { row.map(|r| r.source.clone()) },
        "status": if real { Some("ok".to_string()) } else { row.map(|r| r.status.clone()) },
        "error": if real { None } else { row.and_then(|r| r.error.clone()) },
        "fetched_label": row.map(|r| crate::util::fmt_ago(r.fetched_at)),
        "width": dims.map(|d| d.0),
        "height": dims.map(|d| d.1),
        "low_res": dims.is_some_and(|(w, h)| kind.low_res(w, h)),
        "can_restore": media::can_restore(id, kind),
    })
}

/// `GET /api/artwork/{id}`.
pub fn game_view(db: &Db, id: &str, name: &str) -> Result<Value> {
    let rows = db.art_rows()?;
    let mut slots = serde_json::Map::new();
    for k in Kind::ALL {
        slots.insert(k.as_str().into(), slot(id, name, k, rows.get(&(id.to_string(), k.as_str().to_string()))));
    }
    Ok(json!({ "id": id, "name": name, "slots": slots }))
}

/// Where each of a game's images came from (custom, steam-local, …) or null.
pub fn sources_of(rows: &HashMap<(String, String), ArtRow>, id: &str) -> Value {
    let mut m = serde_json::Map::new();
    for k in Kind::ALL {
        let v = if media::find_custom(id, k).is_some() {
            json!("custom")
        } else if media::has_real(id, k) {
            rows.get(&(id.to_string(), k.as_str().to_string())).map(|r| json!(r.source)).unwrap_or(json!("cache"))
        } else {
            Value::Null
        };
        m.insert(k.as_str().into(), v);
    }
    Value::Object(m)
}

/// `/api/manage` resolution hints: ({kind: [w, h] | null}, any present slot low-res).
pub fn res_of(id: &str) -> (Value, bool) {
    let mut m = serde_json::Map::new();
    let mut low = false;
    for k in Kind::ALL {
        let d = media::dims(id, k);
        low |= d.is_some_and(|(w, h)| k.low_res(w, h));
        m.insert(k.as_str().into(), d.map(|(w, h)| json!([w, h])).unwrap_or(Value::Null));
    }
    (Value::Object(m), low)
}

/// `POST /api/artwork/restore`: the newest replaced copy goes back in place.
pub fn restore(db: &Db, id: &str, kind: Kind) -> Result<Option<String>> {
    let Some(f) = media::restore_replaced(id, kind)? else { return Ok(None) };
    db.record_art(&art(id, kind, "restored", Some(f.clone()), None, "ok", None))?;
    Ok(Some(f))
}

/// `GET /api/artwork/status`.
pub fn status_view(cfg: &Config, ids: &[String]) -> Value {
    let c = media::cached_count();
    // Logos are optional (most games have none locally): not counted as missing.
    let missing = ids
        .iter()
        .filter(|id| [Kind::Icon, Kind::Cover, Kind::Banner].iter().any(|k| !media::has_real(id, *k)))
        .count();
    let low_res: usize = ids.iter().map(|id| Kind::ALL.iter().filter(|k| media::is_low_res(id, **k)).count()).sum();
    let last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    json!({
        "running": is_running(),
        "last": last.as_ref().map(|l| json!({
            "at_label": crate::util::fmt_ago(l.at), "downloaded": l.downloaded, "local": l.local, "failed": l.failed,
        })),
        "counts": { "icon": c[0], "cover": c[1], "banner": c[2], "logo": c[3] },
        "missing": missing,
        "low_res": low_res,
        "remote": cfg.artwork.remote,
        // Whether a key is configured; never the key itself.
        "sgdb": !cfg.steamgriddb_api_key.trim().is_empty(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(p: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }
    const JPG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0, 0x10];
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0000";

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pb-track-art-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn steam_library_cache_layouts() {
        let h = tmp("steam");
        let env = LocalEnv::from_home(&h);
        let lc = h.join(".local/share/Steam/appcache/librarycache");
        touch(&lc.join("100_library_600x900.jpg"), JPG);
        touch(&lc.join("100_library_hero.jpg"), JPG);
        touch(&lc.join("100_icon.jpg"), JPG);
        // Newer layout, one level deeper for the cover, hashed icon name.
        touch(&lc.join("200/header.jpg"), JPG);
        touch(&lc.join("200/abc/library_600x900.jpg"), JPG);
        touch(&lc.join(format!("200/{}.jpg", "0123456789abcdef0123456789abcdef01234567")), JPG);
        touch(&lc.join("200/notanicon.jpg"), JPG);
        let r = &env.steam_roots;
        assert!(steam_local(r, 100, Kind::Cover).unwrap().ends_with("100_library_600x900.jpg"));
        assert!(steam_local(r, 100, Kind::Banner).unwrap().ends_with("100_library_hero.jpg"));
        assert!(steam_local(r, 100, Kind::Icon).unwrap().ends_with("100_icon.jpg"));
        assert!(steam_local(r, 200, Kind::Banner).unwrap().ends_with("200/header.jpg"));
        assert!(steam_local(r, 200, Kind::Cover).unwrap().ends_with("abc/library_600x900.jpg"));
        assert!(steam_local(r, 200, Kind::Icon).unwrap().to_string_lossy().contains("0123456789abcdef"));
        assert!(steam_local(r, 300, Kind::Cover).is_none());
        // Empty files don't count.
        touch(&lc.join("400_library_600x900.jpg"), b"");
        assert!(steam_local(r, 400, Kind::Cover).is_none());
    }

    #[test]
    fn lutris_heroic_and_flatpak_lookups() {
        let h = tmp("others");
        let env = LocalEnv::from_home(&h);
        touch(&h.join(".local/share/lutris/coverart/some-game.jpg"), JPG);
        touch(&h.join(".cache/lutris/banners/some-game.jpg"), JPG);
        touch(&h.join(".local/share/icons/hicolor/128x128/apps/lutris_some-game.png"), PNG);
        let slugs = vec![crate::util::slugify("Some Game")];
        assert!(lutris_local(&env, &slugs, Kind::Cover).unwrap().ends_with("coverart/some-game.jpg"));
        assert!(lutris_local(&env, &slugs, Kind::Banner).unwrap().ends_with("banners/some-game.jpg"));
        assert!(lutris_local(&env, &slugs, Kind::Icon).is_some());
        assert!(lutris_local(&env, &["other".into()], Kind::Cover).is_none());

        let lib = r#"{"library":[{"app_name":"Alpha","title":"Alpha Game","art_square":"https://images.example.org/a-tall.jpg","art_cover":"https://images.example.org/a-wide.jpg","art_logo":"x"}],"__timestamp":{}}"#;
        let games = parse_heroic_library(lib);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].cover.as_deref(), Some("https://images.example.org/a-tall.jpg"));
        assert_eq!(games[0].banner.as_deref(), Some("https://images.example.org/a-wide.jpg"));
        touch(&h.join(".config/heroic/store_cache/legendary_library.json"), lib.as_bytes());
        let digest = crate::util::hex(&crate::util::sha256(b"https://images.example.org/a-tall.jpg"));
        touch(&h.join(".config/heroic/images-cache").join(digest), JPG);
        let loaded = load_heroic_library(&env);
        assert_eq!(loaded, games);
        let c = GameCtx { id: "wine:alpha.exe".into(), name: "Alpha Game".into(), titles: vec!["alpha game".into()], ..Default::default() };
        let (src, p, url) = local_find(&env, &loaded, &c, Kind::Cover).unwrap();
        assert_eq!(src, "heroic");
        assert!(p.to_string_lossy().contains("images-cache"));
        assert_eq!(url.as_deref(), Some("https://images.example.org/a-tall.jpg"));
        // The wide image isn't cached locally: no local hit (a remote fetch would follow).
        assert!(local_find(&env, &loaded, &c, Kind::Banner).is_none());

        touch(&h.join(".local/share/flatpak/exports/share/icons/hicolor/256x256/apps/org.example.Somegame.png"), PNG);
        touch(&h.join(".local/share/flatpak/exports/share/icons/hicolor/64x64/apps/org.example.Somegame.png"), PNG);
        let p = flatpak_icon(&env, &["somegame".into()]).unwrap();
        assert!(p.to_string_lossy().contains("256x256"));
        assert!(flatpak_icon(&env, &["game".into()]).is_none());
    }

    #[test]
    fn remote_parsers() {
        assert_eq!(parse_sgdb_search(r#"{"success":true,"data":[{"id":4242,"name":"X"}]}"#), Some(4242));
        assert_eq!(parse_sgdb_search(r#"{"success":true,"data":[]}"#), None);
        assert_eq!(parse_sgdb_list(r#"{"success":true,"data":[{"id":1,"url":"https://cdn.example.net/g.png"}]}"#)[0].url, "https://cdn.example.net/g.png");
        assert!(parse_sgdb_list(r#"{"success":false,"errors":["x"]}"#).is_empty());
        let st = r#"{"10":{"success":true,"data":{"genres":[{"id":"1","description":"Action"},{"id":"37","description":"Free to Play"}]}}}"#;
        assert_eq!(parse_steam_genres(st, 10), vec!["Action", "Free to Play"]);
        assert!(parse_steam_genres(r#"{"10":{"success":false}}"#, 10).is_empty());
        assert!(parse_steam_genres("not json", 10).is_empty());
        assert_eq!(steam_cdn_urls(10, Kind::Banner).len(), 2);
        assert!(steam_cdn_urls(10, Kind::Cover)[0].ends_with("/10/library_600x900.jpg"));
    }

    #[test]
    fn sgdb_parsing_and_best_pick() {
        assert_eq!(parse_sgdb_game(r#"{"success":true,"data":{"id":5250,"name":"Some Game","verified":true}}"#), Some(5250));
        assert_eq!(parse_sgdb_game(r#"{"success":false,"errors":["Game not found"]}"#), None);
        let heroes = r#"{"success":true,"page":0,"total":4,"limit":50,"data":[
            {"id":1,"score":5,"style":"alternate","width":1920,"height":620,"nsfw":false,"humor":false,"epilepsy":false,"mime":"image/png","url":"https://cdn.example.net/h1.png"},
            {"id":2,"score":3,"style":"alternate","width":3840,"height":1240,"nsfw":true,"humor":false,"mime":"image/png","url":"https://cdn.example.net/nsfw.png"},
            {"id":3,"score":2,"style":"blurred","width":3840,"height":1240,"nsfw":false,"humor":false,"epilepsy":false,"mime":"image/jpeg","url":"https://cdn.example.net/h3.jpg"},
            {"id":4,"score":1,"style":"material","width":3840,"height":1240,"nsfw":false,"humor":true,"mime":"image/png","url":"https://cdn.example.net/funny.png"},
            {"id":5,"width":4000,"height":1300,"url":"http://cdn.example.net/plain-http.png"}]}"#;
        let list = parse_sgdb_list(heroes);
        assert_eq!(list.len(), 4, "non-https URLs are dropped");
        assert!(list[1].nsfw);
        assert_eq!(best_sgdb(&list, Kind::Banner).unwrap().url, "https://cdn.example.net/h3.jpg");
        // Portrait covers only for the cover slot.
        let grids = r#"{"success":true,"data":[
            {"width":920,"height":430,"url":"https://cdn.example.net/wide.png"},
            {"width":600,"height":900,"url":"https://cdn.example.net/g600.png"},
            {"width":660,"height":930,"url":"https://cdn.example.net/g660.png"},
            {"width":600,"height":900,"url":"https://cdn.example.net/g600b.png"}]}"#;
        assert_eq!(best_sgdb(&parse_sgdb_list(grids), Kind::Cover).unwrap().url, "https://cdn.example.net/g660.png");
        // Equal size: the API's own order (score) wins.
        let tie = r#"{"data":[{"width":600,"height":900,"url":"https://cdn.example.net/a.png"},{"width":600,"height":900,"url":"https://cdn.example.net/b.png"}]}"#;
        assert_eq!(best_sgdb(&parse_sgdb_list(tie), Kind::Cover).unwrap().url, "https://cdn.example.net/a.png");
        // Logos: PNG and official / white style before size.
        let logos = r#"{"data":[
            {"width":2000,"height":600,"mime":"image/webp","style":"official","url":"https://cdn.example.net/l.webp"},
            {"width":1200,"height":400,"mime":"image/png","style":"black","url":"https://cdn.example.net/black.png"},
            {"width":800,"height":300,"mime":"image/png","style":"official","url":"https://cdn.example.net/official.png"}]}"#;
        assert_eq!(best_sgdb(&parse_sgdb_list(logos), Kind::Logo).unwrap().url, "https://cdn.example.net/official.png");
        let icons = r#"{"data":[{"width":256,"height":256,"url":"https://cdn.example.net/i256.png"},{"width":1024,"height":1024,"url":"https://cdn.example.net/i1k.png"},{"width":32,"height":64,"url":"https://cdn.example.net/odd.png"}]}"#;
        assert_eq!(best_sgdb(&parse_sgdb_list(icons), Kind::Icon).unwrap().url, "https://cdn.example.net/i1k.png");
        assert!(best_sgdb(&parse_sgdb_list("not json"), Kind::Icon).is_none());
        // Filters are sent to the API as well.
        for k in Kind::ALL {
            assert!(sgdb_urls(9, k).iter().all(|u| u.contains("nsfw=false&humor=false&epilepsy=false")));
        }
        assert!(sgdb_urls(9, Kind::Cover)[0].contains("/grids/game/9?dimensions=600x900"));
        assert!(sgdb_urls(9, Kind::Cover)[1].contains("342x482"));
        assert!(sgdb_urls(9, Kind::Banner)[0].contains("/heroes/game/9"));
        assert!(sgdb_urls(9, Kind::Logo)[0].contains("/logos/game/9"));
        assert!(sgdb_urls(9, Kind::Icon)[0].contains("/icons/game/9"));
        assert!(steam_cdn_hq_urls(10, Kind::Cover)[0].ends_with("/10/library_600x900_2x.jpg"));
        assert!(steam_cdn_hq_urls(10, Kind::Banner)[0].ends_with("/10/library_hero.jpg"));
        assert!(steam_cdn_hq_urls(10, Kind::Logo)[0].ends_with("/10/logo.png"));
        assert!(steam_cdn_hq_urls(10, Kind::Icon).is_empty());
    }

    #[test]
    fn refresh_planning() {
        let normal = RefreshOpts::default();
        let force = RefreshOpts { force: true, ..Default::default() };
        let hq = RefreshOpts { hq: true, ..Default::default() };
        let missing = SlotState::default();
        let cached = SlotState { has_file: true, ..Default::default() };
        let low = SlotState { has_file: true, low_res: true, ..Default::default() };
        let sgdb = SlotState { has_file: true, from_sgdb: true, ..Default::default() };
        let custom = SlotState { custom: true, has_file: true, low_res: true, ..Default::default() };
        // A custom upload is never replaced, whatever is asked.
        for o in [&normal, &force, &hq] {
            for remote in [true, false] {
                assert_eq!(plan_slot(o, remote, true, true, &custom), SlotPlan::Custom);
            }
        }
        // remote = false: no remote plan at all, not even in HQ mode.
        for o in [&normal, &force, &hq] {
            for s in [&missing, &cached, &low, &sgdb] {
                let p = plan_slot(o, false, true, true, s);
                assert!(matches!(p, SlotPlan::Skip | SlotPlan::LocalOnly), "{o:?} {s:?} -> {p:?}");
            }
        }
        assert_eq!(plan_slot(&normal, true, true, false, &missing), SlotPlan::Normal);
        assert_eq!(plan_slot(&normal, true, true, false, &cached), SlotPlan::Skip);
        assert_eq!(plan_slot(&normal, true, false, false, &missing), SlotPlan::LocalOnly, "hidden / ignored games stay local");
        // retry_days: a recent miss is only retried locally, unless forced or HQ.
        let miss = SlotState { recent_miss: true, ..Default::default() };
        assert_eq!(plan_slot(&normal, true, true, false, &miss), SlotPlan::LocalOnly);
        assert_eq!(plan_slot(&force, true, true, false, &miss), SlotPlan::Normal);
        assert_eq!(plan_slot(&hq, true, true, false, &miss), SlotPlan::Hq);
        // HQ: missing, low-res, or (with a key) not from SteamGridDB.
        assert_eq!(plan_slot(&hq, true, true, true, &low), SlotPlan::Hq);
        assert_eq!(plan_slot(&hq, true, true, true, &cached), SlotPlan::Hq);
        assert_eq!(plan_slot(&hq, true, true, false, &cached), SlotPlan::Skip, "no key: a sharp image stays");
        assert_eq!(plan_slot(&hq, true, true, true, &sgdb), SlotPlan::Skip);
        assert_eq!(plan_slot(&hq, false, true, true, &missing), SlotPlan::LocalOnly);
        // Kinds filter and merging of queued requests.
        let only_cover = RefreshOpts { kinds: Some(vec![Kind::Cover]), ..Default::default() };
        assert!(only_cover.wants(Kind::Cover) && !only_cover.wants(Kind::Logo));
        let m = only_cover.clone().merge(RefreshOpts { hq: true, kinds: Some(vec![Kind::Logo]), ..Default::default() });
        assert!(m.hq && !m.force && m.wants(Kind::Cover) && m.wants(Kind::Logo) && !m.wants(Kind::Icon));
        assert_eq!(only_cover.merge(RefreshOpts::default()).kinds, None);
    }

    #[test]
    fn hq_only_replaces_with_larger() {
        let (_g, _root) = crate::util::test_env();
        let id = "wine:a.exe";
        let big = crate::media::tests::png(1920, 620);
        assert!(hq_better(id, Kind::Banner, &big), "empty slot");
        media::save_fetched(id, Kind::Banner, &crate::media::tests::png(920, 430)).unwrap();
        assert!(hq_better(id, Kind::Banner, &big));
        assert!(!hq_better(id, Kind::Banner, &crate::media::tests::png(920, 430)));
        assert!(!hq_better(id, Kind::Banner, &crate::media::tests::png(460, 215)));
        assert!(!hq_better(id, Kind::Banner, JPG), "unreadable size never replaces");
    }

    #[test]
    fn restore_records_source() {
        let (_g, _root) = crate::util::test_env();
        let db = crate::db::test_db();
        let id = "wine:a.exe";
        assert_eq!(restore(&db, id, Kind::Logo).unwrap(), None);
        media::save_fetched(id, Kind::Logo, &crate::media::tests::png(200, 80)).unwrap();
        media::save_fetched(id, Kind::Logo, &crate::media::tests::png(800, 300)).unwrap();
        let v = game_view(&db, id, "A").unwrap();
        assert_eq!(v["slots"]["logo"]["width"], json!(800));
        assert_eq!(v["slots"]["logo"]["low_res"], json!(false));
        assert_eq!(v["slots"]["logo"]["can_restore"], json!(true));
        assert!(v["slots"]["cover"]["url"].as_str().unwrap().starts_with("/media/mono.svg"));
        assert!(restore(&db, id, Kind::Logo).unwrap().is_some());
        let v = game_view(&db, id, "A").unwrap();
        assert_eq!(v["slots"]["logo"]["width"], json!(200));
        assert_eq!(v["slots"]["logo"]["low_res"], json!(true));
        assert_eq!(v["slots"]["logo"]["source"], json!("restored"));
        let (res, low) = res_of(id);
        assert_eq!(res["logo"], json!([200, 80]));
        assert_eq!(res["icon"], Value::Null);
        assert!(low);
        let v = game_view(&db, "wine:none.exe", "N").unwrap();
        assert_eq!(v["slots"]["logo"]["url"], Value::Null, "no monogram for logos");
    }

    #[test]
    fn url_override_validation() {
        for bad in [
            "file:///etc/passwd",
            "ftp://example.org/a.png",
            "gopher://example.org/",
            "http://127.0.0.1/x.png",
            "http://localhost:7842/api/live",
            "http://10.0.0.5/a.png",
            "http://192.168.1.2/a.png",
            "http://172.16.0.1/a.png",
            "http://169.254.169.254/latest/meta-data",
            "http://[::1]/a.png",
            "http://[fe80::1]/a.png",
            "http://[fd00::1]/a.png",
            "http://[::ffff:127.0.0.1]/a.png",
            "http://0.0.0.0/a.png",
            "http://100.64.1.1/a.png",
            "http://user:pw@example.org/a.png",
            "http://printer.local/a.png",
            "not a url",
        ] {
            assert!(check_url(bad).is_err(), "{bad} should be refused");
        }
        for good in ["https://images.example.org/cover.jpg", "http://198.51.100.7:8080/a.png", "https://[2001:db8::1]/a.png"] {
            assert!(check_url(good).is_ok(), "{good} should be allowed");
        }
        assert!(ip_allowed("203.0.113.9".parse().unwrap()));
        assert!(!ip_allowed("127.10.0.1".parse().unwrap()));
    }

    #[test]
    fn builtin_sandbox_tag() {
        let db = crate::db::test_db();
        db.upsert_game(crate::procscan::MINECRAFT_KEY, "Minecraft", "native", "/usr/bin/java", "native", None, 1).unwrap();
        db.upsert_game("wine:other.exe", "Other.exe", "wine", "x", "wine", None, 1).unwrap();
        ensure_builtin_tags(&db).unwrap();
        ensure_builtin_tags(&db).unwrap();
        let t = db.all_tags().unwrap();
        assert_eq!(t.get(crate::procscan::MINECRAFT_KEY).unwrap(), &vec!["Sandbox".to_string()]);
        assert!(!t.contains_key("wine:other.exe"));
    }
}
