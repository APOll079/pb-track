//! Local-first artwork pipeline: icon (square), cover (2:3 portrait) and banner
//! (wide) per canonical game id, cached in ~/.cache/pb-track/media and served by
//! the dashboard itself (the browser never talks to a CDN).
//!
//! Order per image: a custom upload wins; then files already on disk (Steam's
//! library cache, Lutris cover art / banners / icons, Heroic's image cache,
//! Flatpak icons); then, only with `[artwork] remote = true`, server-side
//! downloads (Roblox thumbnails, Steam store art, Heroic library URLs,
//! SteamGridDB with a key). Every attempt is recorded in the `artwork` table;
//! remote misses are retried after `retry_days` unless forced.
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
}

impl HeroicGame {
    fn url(&self, kind: Kind) -> Option<&str> {
        match kind {
            Kind::Cover => self.cover.as_deref(),
            Kind::Banner => self.banner.as_deref(),
            Kind::Icon => self.icon.as_deref(),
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

/// First image URL of a SteamGridDB grids / heroes / icons response.
pub fn parse_sgdb_images(text: &str) -> Option<String> {
    let v: Value = serde_json::from_str(text).ok()?;
    if v["success"].as_bool() == Some(false) {
        return None;
    }
    v["data"].as_array()?.iter().find_map(|i| i["url"].as_str().map(str::to_string))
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
        Kind::Icon => vec![],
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
    pub failed: Vec<String>,
}

struct LastRun {
    at: i64,
    downloaded: usize,
    local: usize,
    failed: usize,
}

static RUNNING: AtomicBool = AtomicBool::new(false);
static LAST: Mutex<Option<LastRun>> = Mutex::new(None);
/// A request that arrived while a refresh was running: (ids, None = all), force.
static PENDING: Mutex<Option<(Option<HashSet<String>>, bool)>> = Mutex::new(None);

pub fn is_running() -> bool {
    RUNNING.load(Ordering::SeqCst)
}

/// Run a refresh in the background; one that arrives while another runs is
/// queued (and merged with any other queued request). Returns true when started or queued.
pub fn spawn_refresh(cfg: Config, ids: Option<HashSet<String>>, force: bool) -> bool {
    if RUNNING.swap(true, Ordering::SeqCst) {
        let mut p = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        *p = Some(match p.take() {
            None => (ids, force),
            Some((a, f)) => (
                match (a, ids) {
                    (Some(mut a), Some(b)) => {
                        a.extend(b);
                        Some(a)
                    }
                    _ => None,
                },
                f || force,
            ),
        });
        return true;
    }
    tokio::spawn(async move {
        let (mut ids, mut force) = (ids, force);
        loop {
            match refresh(&cfg, ids.as_ref(), force).await {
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
                Some((i, f)) => {
                    ids = i;
                    force = f;
                }
                None => break,
            }
        }
        RUNNING.store(false, Ordering::SeqCst);
    });
    true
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
}

/// Fill missing artwork (all games, or `only`). `force` re-pulls images that
/// are already cached (custom uploads are never replaced).
pub async fn refresh(cfg: &Config, only: Option<&HashSet<String>>, force: bool) -> Result<RefreshReport> {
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
    let mut records = Vec::new();
    let mut jobs: Vec<RemoteJob> = Vec::new();
    for (i, c) in ctxs.iter().enumerate() {
        for kind in Kind::ALL {
            let row = rows.get(&(c.id.clone(), kind.as_str().to_string()));
            if let Some((f, _)) = media::find_custom(&c.id, kind) {
                if row.is_none_or(|r| r.source != "custom" || r.file.as_deref() != Some(f.as_str())) {
                    records.push(art(&c.id, kind, "custom", Some(f), row.and_then(|r| r.origin.clone()), "ok", None));
                }
                continue;
            }
            let had_file = media::find(&c.id, kind).is_some();
            if had_file && !force {
                continue;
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
            if !cfg.artwork.remote || !c.remote_ok {
                if !had_file {
                    let why = if cfg.artwork.remote { "hidden or ignored" } else { "no local artwork (remote downloads are off)" };
                    records.push(art(&c.id, kind, "none", None, None, "missing", Some(why.into())));
                }
                continue;
            }
            let recent_miss = row.is_some_and(|r| r.status != "ok" && t0 - r.fetched_at < retry && r.source != "custom");
            if recent_miss && !force {
                continue;
            }
            let heroic_url = heroic_match(&lib, c).and_then(|g| g.url(kind)).map(str::to_string);
            jobs.push(RemoteJob { ctx: i, kind, heroic_url, had_file });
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
                Kind::Cover => {
                    if !j.had_file {
                        records.push(art(&c.id, j.kind, "none", None, None, "missing", Some("Roblox has no portrait art".into())));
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

    // ---- everything else: Heroic URL, Steam store art, SteamGridDB ----
    let key = cfg.steamgriddb_api_key.trim().to_string();
    let auth = format!("Bearer {key}");
    let mut sgdb_ids: HashMap<usize, Option<u64>> = HashMap::new();
    for j in jobs.iter().filter(|j| ctxs[j.ctx].roblox.is_none()) {
        let c = &ctxs[j.ctx];
        let mut cands: Vec<(&'static str, String)> = Vec::new();
        if let Some(u) = &j.heroic_url {
            cands.push(("heroic", u.clone()));
        }
        if let (Some(appid), true) = (c.steam_appid, cfg.artwork.steam_cdn) {
            cands.extend(steam_cdn_urls(appid, j.kind).into_iter().map(|u| ("steam-cdn", u)));
        }
        let mut last_err: Option<String> = None;
        let mut done = false;
        for (src, url) in &cands {
            match fetch_public_image(url, MAX_IMAGE, 20).await.and_then(|b| media::save_fetched(&c.id, j.kind, &b)) {
                Ok(f) => {
                    rep.downloaded += 1;
                    records.push(art(&c.id, j.kind, src, Some(f), Some(url.clone()), "ok", None));
                    done = true;
                    break;
                }
                Err(e) => last_err = Some(format!("{src}: {e:#}")),
            }
        }
        if !done && !key.is_empty() {
            let gid = match sgdb_ids.get(&j.ctx) {
                Some(g) => *g,
                None => {
                    let r = get_text(&client, &format!("{SGDB}/search/autocomplete/{}", media::urlencode(&c.name)), Some(&auth)).await;
                    let g = match r {
                        Ok(t) => parse_sgdb_search(&t),
                        Err(e) => {
                            last_err = Some(format!("steamgriddb: {e:#}"));
                            None
                        }
                    };
                    sgdb_ids.insert(j.ctx, g);
                    g
                }
            };
            if let Some(g) = gid {
                let url = match j.kind {
                    Kind::Icon => format!("{SGDB}/grids/game/{g}?dimensions=512x512,1024x1024&mimes=image/png,image/jpeg"),
                    Kind::Cover => format!("{SGDB}/grids/game/{g}?dimensions=600x900&mimes=image/png,image/jpeg"),
                    Kind::Banner => format!("{SGDB}/heroes/game/{g}?mimes=image/png,image/jpeg"),
                };
                match get_text(&client, &url, Some(&auth)).await.map(|t| parse_sgdb_images(&t)) {
                    Ok(Some(img)) => match fetch_public_image(&img, MAX_IMAGE, 20).await.and_then(|b| media::save_fetched(&c.id, j.kind, &b)) {
                        Ok(f) => {
                            rep.downloaded += 1;
                            records.push(art(&c.id, j.kind, "steamgriddb", Some(f), Some(img), "ok", None));
                            done = true;
                        }
                        Err(e) => last_err = Some(format!("steamgriddb: {e:#}")),
                    },
                    Ok(None) => last_err = last_err.or(Some("steamgriddb: no image".into())),
                    Err(e) => last_err = Some(format!("steamgriddb: {e:#}")),
                }
            } else if last_err.is_none() {
                last_err = Some("steamgriddb: no match".into());
            }
        }
        if !done {
            let tried = !cands.is_empty() || !key.is_empty();
            let (status, src) = if tried && last_err.as_deref().is_some_and(|e| !e.contains("404") && !e.contains("no ")) {
                ("error", cands.first().map(|c| c.0).unwrap_or("steamgriddb"))
            } else {
                ("missing", if tried { cands.first().map(|c| c.0).unwrap_or("steamgriddb") } else { "none" })
            };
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
                let has = db
                    .conn
                    .query_row("SELECT COUNT(*) FROM game_tags WHERE game_id = ?1 AND source = 'steam'", [&c.id], |r| r.get::<_, i64>(0))?
                    > 0;
                let checked: i64 = db.meta_get(&format!("genres:{}", c.id))?.and_then(|v| v.parse().ok()).unwrap_or(0);
                if (has && !force) || (!force && t0 - checked < retry) {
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
    json!({
        "url": media::url_for(id, name, kind),
        "real": real,
        "custom": custom,
        "source": if custom { Some("custom".to_string()) } else { row.map(|r| r.source.clone()) },
        "status": if real { Some("ok".to_string()) } else { row.map(|r| r.status.clone()) },
        "error": if real { None } else { row.and_then(|r| r.error.clone()) },
        "fetched_label": row.map(|r| crate::util::fmt_ago(r.fetched_at)),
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

/// `GET /api/artwork/status`.
pub fn status_view(cfg: &Config, ids: &[String]) -> Value {
    let c = media::cached_count();
    let missing = ids
        .iter()
        .filter(|id| Kind::ALL.iter().any(|k| !media::has_real(id, *k)))
        .count();
    let last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    json!({
        "running": is_running(),
        "last": last.as_ref().map(|l| json!({
            "at_label": crate::util::fmt_ago(l.at), "downloaded": l.downloaded, "local": l.local, "failed": l.failed,
        })),
        "counts": { "icon": c[0], "cover": c[1], "banner": c[2] },
        "missing": missing,
        "remote": cfg.artwork.remote,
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
        assert_eq!(parse_sgdb_images(r#"{"success":true,"data":[{"id":1,"url":"https://cdn.example.net/g.png"}]}"#).as_deref(), Some("https://cdn.example.net/g.png"));
        assert_eq!(parse_sgdb_images(r#"{"success":false,"errors":["x"]}"#), None);
        let st = r#"{"10":{"success":true,"data":{"genres":[{"id":"1","description":"Action"},{"id":"37","description":"Free to Play"}]}}}"#;
        assert_eq!(parse_steam_genres(st, 10), vec!["Action", "Free to Play"]);
        assert!(parse_steam_genres(r#"{"10":{"success":false}}"#, 10).is_empty());
        assert!(parse_steam_genres("not json", 10).is_empty());
        assert_eq!(steam_cdn_urls(10, Kind::Banner).len(), 2);
        assert!(steam_cdn_urls(10, Kind::Cover)[0].ends_with("/10/library_600x900.jpg"));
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
