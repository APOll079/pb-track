//! Artwork cache in ~/.cache/pb-track/media/, served by the dashboard at /media/<file>.
//!
//! File names: `<safe-id>.<icon|banner>.png` for fetched art and
//! `<safe-id>.<icon|banner>-custom.<ext>` for uploads (uploads win).
//! Roblox art comes from the public thumbnails API (square 512x512 icon and a
//! 16:9 768x432 banner); other games use uploads, SteamGridDB when a key is
//! configured, or a generated gradient monogram SVG.

use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::config::Config;
use crate::db::Db;
use crate::roblox_api;

pub fn media_dir() -> PathBuf {
    crate::util::cache_dir().join("pb-track/media")
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Icon,
    Banner,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Icon => "icon",
            Kind::Banner => "banner",
        }
    }
    pub fn parse(s: &str) -> Option<Kind> {
        match s {
            "icon" => Some(Kind::Icon),
            "banner" | "hero" => Some(Kind::Banner),
            _ => None,
        }
    }
}

/// Dashboard game id -> file-name-safe stem.
pub fn safe_id(id: &str) -> String {
    id.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c.to_ascii_lowercase() } else { '_' })
        .collect()
}

const EXTS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif"];

/// Cached file for a game (custom upload first), as (file name, mtime).
pub fn find(id: &str, kind: Kind) -> Option<(String, i64)> {
    let dir = media_dir();
    let stem = safe_id(id);
    let mut names = Vec::new();
    for e in EXTS {
        names.push(format!("{stem}.{}-custom.{e}", kind.as_str()));
    }
    names.push(format!("{stem}.{}.png", kind.as_str()));
    for n in names {
        if let Ok(m) = std::fs::metadata(dir.join(&n)) {
            if m.len() > 0 {
                let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64);
                return Some((n, t.unwrap_or(0)));
            }
        }
    }
    None
}

/// URL the dashboard should use for a game's artwork (falls back to a monogram).
pub fn url_for(id: &str, name: &str, kind: Kind) -> String {
    match find(id, kind) {
        Some((f, t)) => format!("/media/{f}?v={t}"),
        None => format!(
            "/media/mono.svg?n={}&w={}",
            urlencode(name),
            if kind == Kind::Banner { 1 } else { 0 }
        ),
    }
}

pub fn has_real(id: &str, kind: Kind) -> bool {
    find(id, kind).is_some()
}

pub fn urlencode(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

fn write_atomic(name: &str, bytes: &[u8]) -> Result<()> {
    let dir = media_dir();
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!(".{name}.tmp"));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, dir.join(name))?;
    Ok(())
}

/// Sniff an image type from its first bytes.
pub fn image_ext(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG") {
        Some("png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else if bytes.starts_with(b"GIF8") {
        Some("gif")
    } else {
        None
    }
}

/// Save an uploaded custom image for a game.
pub fn save_custom(id: &str, kind: Kind, bytes: &[u8]) -> Result<String> {
    let Some(ext) = image_ext(bytes) else { bail!("not a PNG, JPEG, WebP or GIF image") };
    if bytes.len() > 15 * 1024 * 1024 {
        bail!("image is larger than 15 MB");
    }
    let stem = safe_id(id);
    // Only one custom file per kind.
    for e in EXTS {
        let _ = std::fs::remove_file(media_dir().join(format!("{stem}.{}-custom.{e}", kind.as_str())));
    }
    let name = format!("{stem}.{}-custom.{ext}", kind.as_str());
    write_atomic(&name, bytes)?;
    Ok(name)
}

pub fn cached_count() -> (usize, usize) {
    let (mut icons, mut banners) = (0, 0);
    if let Ok(rd) = std::fs::read_dir(media_dir()) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with('.') {
                continue;
            }
            if n.contains(".icon") {
                icons += 1;
            } else if n.contains(".banner") {
                banners += 1;
            }
        }
    }
    (icons, banners)
}

/// Deterministic gradient monogram SVG (square icon or 16:9 banner).
pub fn monogram_svg(name: &str, wide: bool) -> String {
    let mut h: u32 = 2166136261;
    for b in name.bytes() {
        h = (h ^ b as u32).wrapping_mul(16777619);
    }
    let hue1 = h % 360;
    let hue2 = (hue1 + 40 + (h >> 9) % 60) % 360;
    let initials: String = {
        let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        let mut s: String = words.iter().take(2).filter_map(|w| w.chars().next()).collect();
        if s.is_empty() {
            s = "?".into();
        }
        s.to_uppercase()
    };
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let (w, hgt, fs) = if wide { (768, 432, 150) } else { (512, 512, 210) };
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {hgt}" width="{w}" height="{hgt}">
<defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1">
<stop offset="0" stop-color="hsl({hue1},62%,46%)"/><stop offset="1" stop-color="hsl({hue2},70%,24%)"/></linearGradient>
<radialGradient id="r" cx="0.25" cy="0.2" r="0.9"><stop offset="0" stop-color="#fff" stop-opacity="0.22"/><stop offset="1" stop-color="#fff" stop-opacity="0"/></radialGradient></defs>
<rect width="{w}" height="{hgt}" fill="url(#g)"/><rect width="{w}" height="{hgt}" fill="url(#r)"/>
<text x="50%" y="53%" text-anchor="middle" dominant-baseline="middle" font-family="Inter, system-ui, sans-serif" font-weight="700" font-size="{fs}" fill="#fff" fill-opacity="0.92" letter-spacing="-4">{}</text></svg>"##,
        esc(&initials)
    )
}

static RUNNING: AtomicBool = AtomicBool::new(false);

/// Run a refresh in the background unless one is already going.
pub fn spawn_refresh(cfg: Config) {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::spawn(async move {
        match refresh(&cfg).await {
            Ok(r) if r.downloaded > 0 => eprintln!("pb-track: cached {} new artwork images", r.downloaded),
            Ok(_) => {}
            Err(e) => eprintln!("pb-track: artwork refresh failed: {e:#}"),
        }
        RUNNING.store(false, Ordering::SeqCst);
    });
}

#[derive(Default, Debug)]
pub struct RefreshReport {
    pub downloaded: usize,
    pub failed: Vec<String>,
}

struct RbxJob {
    id: String,
    game_id: i64,
    primary_place: u64,
    universe: Option<u64>,
    need_icon: bool,
    need_banner: bool,
}

fn plan_roblox(force: bool) -> Result<Vec<RbxJob>> {
    let db = Db::open()?;
    let mut jobs = Vec::new();
    for g in db.roblox_games()? {
        if g.hidden {
            continue;
        }
        let id = format!("rbx:{}", g.id);
        let need_icon = force || !has_real(&id, Kind::Icon);
        let need_banner = force || !has_real(&id, Kind::Banner);
        if !need_icon && !need_banner {
            continue;
        }
        // Artwork always comes from the primary (live) place's universe.
        let primary = g.primary_place_id as u64;
        let universe: Option<i64> = db
            .conn
            .query_row("SELECT universe_id FROM roblox_places WHERE place_id = ?1", [primary as i64], |r| r.get(0))
            .ok()
            .flatten();
        jobs.push(RbxJob {
            id,
            game_id: g.id,
            primary_place: primary,
            universe: universe.map(|u| u as u64),
            need_icon,
            need_banner,
        });
    }
    Ok(jobs)
}

async fn download(client: &reqwest::Client, url: &str) -> Result<Vec<u8>> {
    let r = client.get(url).send().await?.error_for_status()?;
    let b = r.bytes().await?.to_vec();
    if image_ext(&b).is_none() {
        bail!("{url} did not return an image");
    }
    Ok(b)
}

/// Fetch missing artwork for every game. `force` re-downloads everything.
pub async fn refresh(cfg: &Config) -> Result<RefreshReport> {
    refresh_with(cfg, false).await
}

pub async fn refresh_with(cfg: &Config, force: bool) -> Result<RefreshReport> {
    let mut rep = RefreshReport::default();
    let client = roblox_api::client()?;

    // ---- Roblox ----
    let mut jobs = plan_roblox(force)?;
    for j in jobs.iter_mut().filter(|j| j.universe.is_none()) {
        match roblox_api::universe_of(&client, j.primary_place).await {
            Ok(u) => {
                j.universe = Some(u);
                let db = Db::open()?;
                db.conn.execute(
                    "INSERT INTO roblox_places(place_id, universe_id, fetched_at) VALUES (?1, ?2, ?3)
                     ON CONFLICT(place_id) DO UPDATE SET universe_id = ?2",
                    rusqlite::params![j.primary_place as i64, u as i64, crate::util::now()],
                )?;
                db.conn.execute(
                    "UPDATE roblox_games SET universe_id = ?2 WHERE id = ?1 AND universe_id IS NULL",
                    rusqlite::params![j.game_id, u as i64],
                )?;
            }
            Err(e) => rep.failed.push(format!("place {}: {e:#}", j.primary_place)),
        }
    }
    let ready: Vec<&RbxJob> = jobs.iter().filter(|j| j.universe.is_some()).collect();
    // Fill names of unnamed (non-curated) games while we're at it.
    let unis: Vec<u64> = ready.iter().filter_map(|j| j.universe).collect();
    for chunk in unis.chunks(50) {
        if let Ok(infos) = roblox_api::games_info(&client, chunk).await {
            let db = Db::open()?;
            for info in infos {
                if let Some(j) = ready.iter().find(|j| j.universe == Some(info.id)) {
                    let locked_or_named = db.roblox_game(j.game_id)?.is_none_or(|g| g.name_locked || g.name.is_some());
                    if !locked_or_named {
                        let _ = db.apply_resolution(j.primary_place, info.id, &info.name, info.root_place_id);
                    }
                }
            }
        }
    }
    for chunk in ready.chunks(50) {
        let ids: Vec<u64> = chunk.iter().filter_map(|j| j.universe).collect();
        let icons = if chunk.iter().any(|j| j.need_icon) {
            roblox_api::icons(&client, &ids).await.unwrap_or_else(|e| {
                rep.failed.push(format!("icons: {e:#}"));
                HashMap::new()
            })
        } else {
            HashMap::new()
        };
        let banners = if chunk.iter().any(|j| j.need_banner) {
            roblox_api::banners(&client, &ids).await.unwrap_or_else(|e| {
                rep.failed.push(format!("banners: {e:#}"));
                HashMap::new()
            })
        } else {
            HashMap::new()
        };
        for j in chunk {
            let u = j.universe.unwrap();
            for (need, map, kind) in [(j.need_icon, &icons, Kind::Icon), (j.need_banner, &banners, Kind::Banner)] {
                if !need {
                    continue;
                }
                let Some(url) = map.get(&u) else {
                    rep.failed.push(format!("{} {}: not available yet", j.id, kind.as_str()));
                    continue;
                };
                match download(&client, url).await {
                    Ok(b) => {
                        write_atomic(&format!("{}.{}.png", safe_id(&j.id), kind.as_str()), &b)?;
                        rep.downloaded += 1;
                    }
                    Err(e) => rep.failed.push(format!("{} {}: {e:#}", j.id, kind.as_str())),
                }
            }
        }
    }

    // ---- other games via SteamGridDB ----
    let key = cfg.steamgriddb_api_key.trim().to_string();
    if !key.is_empty() {
        let apps: Vec<(String, String)> = {
            let db = Db::open()?;
            let merged: HashMap<String, String> = db.app_merges()?.into_iter().collect();
            db.app_games()?
                .into_iter()
                .filter(|g| g.key != "roblox" && !merged.contains_key(&g.key))
                .filter(|g| !cfg.is_user_ignored(&g.key, &g.raw_name))
                .map(|g| (g.key.clone(), cfg.display_name(&g.key, &g.raw_name)))
                .collect()
        };
        for (id, name) in apps {
            let need_icon = force || !has_real(&id, Kind::Icon);
            let need_banner = force || !has_real(&id, Kind::Banner);
            if !need_icon && !need_banner {
                continue;
            }
            match steamgriddb(&client, &key, &name, need_icon, need_banner).await {
                Ok(found) => {
                    for (kind, bytes) in found {
                        write_atomic(&format!("{}.{}.png", safe_id(&id), kind.as_str()), &bytes)?;
                        rep.downloaded += 1;
                    }
                }
                Err(e) => rep.failed.push(format!("{name}: {e:#}")),
            }
        }
    }
    Ok(rep)
}

#[derive(serde::Deserialize)]
struct SgdbList<T> {
    success: bool,
    #[serde(default = "Vec::new")]
    data: Vec<T>,
}

#[derive(serde::Deserialize)]
struct SgdbGame {
    id: u64,
}

#[derive(serde::Deserialize)]
struct SgdbImage {
    url: String,
}

async fn steamgriddb(client: &reqwest::Client, key: &str, name: &str, icon: bool, banner: bool) -> Result<Vec<(Kind, Vec<u8>)>> {
    let base = "https://www.steamgriddb.com/api/v2";
    let auth = format!("Bearer {key}");
    let search: SgdbList<SgdbGame> = client
        .get(format!("{base}/search/autocomplete/{}", urlencode(name)))
        .header("Authorization", &auth)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let game = search.data.first().context("no SteamGridDB match")?;
    let mut out = Vec::new();
    let want: Vec<(Kind, String)> = [
        (icon, Kind::Icon, format!("{base}/grids/game/{}?dimensions=512x512,1024x1024&mimes=image/png,image/jpeg", game.id)),
        (banner, Kind::Banner, format!("{base}/heroes/game/{}?mimes=image/png,image/jpeg", game.id)),
    ]
    .into_iter()
    .filter(|(w, _, _)| *w)
    .map(|(_, k, u)| (k, u))
    .collect();
    for (kind, url) in want {
        let list: SgdbList<SgdbImage> =
            client.get(url).header("Authorization", &auth).send().await?.error_for_status()?.json().await?;
        if !list.success {
            continue;
        }
        if let Some(img) = list.data.first() {
            out.push((kind, download(client, &img.url).await?));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids_and_svg() {
        assert_eq!(safe_id("wine:BF2042.exe"), "wine_bf2042_exe");
        assert_eq!(safe_id("rbx:12"), "rbx_12");
        let s = monogram_svg("Battlefield 2042", false);
        assert!(s.contains(">B2<"));
        assert!(monogram_svg("<x>", true).contains("viewBox=\"0 0 768 432\""));
        assert_eq!(image_ext(b"\x89PNG\r\n"), Some("png"));
        assert_eq!(image_ext(b"<html>"), None);
    }
}
