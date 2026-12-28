//! Artwork cache in ~/.cache/pb-track/media/, served by the dashboard at /media/<file>.
//!
//! File names: `<safe-id>.<icon|cover|banner>.png` for fetched art and
//! `<safe-id>.<icon|cover|banner>-custom.<ext>` for uploads (uploads win).
//! Ids are canonical game ids (after executable merges). Where the art comes
//! from is decided in `artwork`; this module only knows about files, and draws
//! a gradient monogram SVG when nothing is cached.

use anyhow::{bail, Result};
use std::path::PathBuf;

pub fn media_dir() -> PathBuf {
    crate::util::cache_dir().join("pb-track/media")
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Square icon.
    Icon,
    /// Portrait 2:3 cover (Steam's 600x900 library capsule).
    Cover,
    /// Wide 16:9-ish banner / hero.
    Banner,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Icon, Kind::Cover, Kind::Banner];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Icon => "icon",
            Kind::Cover => "cover",
            Kind::Banner => "banner",
        }
    }
    pub fn parse(s: &str) -> Option<Kind> {
        match s {
            "icon" => Some(Kind::Icon),
            "cover" | "grid" | "portrait" => Some(Kind::Cover),
            "banner" | "hero" => Some(Kind::Banner),
            _ => None,
        }
    }
    fn index(self) -> usize {
        match self {
            Kind::Icon => 0,
            Kind::Cover => 1,
            Kind::Banner => 2,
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

/// Name of the fetched (non-custom) file of a game's artwork.
pub fn fetched_name(id: &str, kind: Kind) -> String {
    format!("{}.{}.png", safe_id(id), kind.as_str())
}

fn existing(names: Vec<String>) -> Option<(String, i64)> {
    let dir = media_dir();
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

/// The custom upload for a game, if any.
pub fn find_custom(id: &str, kind: Kind) -> Option<(String, i64)> {
    let stem = safe_id(id);
    existing(EXTS.iter().map(|e| format!("{stem}.{}-custom.{e}", kind.as_str())).collect())
}

/// Cached file for a game (custom upload first), as (file name, mtime).
pub fn find(id: &str, kind: Kind) -> Option<(String, i64)> {
    find_custom(id, kind).or_else(|| existing(vec![fetched_name(id, kind)]))
}

/// URL the dashboard should use for a game's artwork (falls back to a monogram).
pub fn url_for(id: &str, name: &str, kind: Kind) -> String {
    match find(id, kind) {
        Some((f, t)) => format!("/media/{f}?v={t}"),
        None => format!(
            "/media/mono.svg?n={}&w={}",
            urlencode(name),
            match kind {
                Kind::Icon => 0,
                Kind::Banner => 1,
                Kind::Cover => 2,
            }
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

pub fn write_atomic(name: &str, bytes: &[u8]) -> Result<()> {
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

/// Store a downloaded / locally found image as the fetched file of a game.
pub fn save_fetched(id: &str, kind: Kind, bytes: &[u8]) -> Result<String> {
    if image_ext(bytes).is_none() {
        bail!("not a PNG, JPEG, WebP or GIF image");
    }
    let name = fetched_name(id, kind);
    write_atomic(&name, bytes)?;
    Ok(name)
}

/// Remove a game's custom upload(s). Returns how many files went.
pub fn remove_custom(id: &str, kind: Kind) -> usize {
    let stem = safe_id(id);
    EXTS.iter()
        .filter(|e| std::fs::remove_file(media_dir().join(format!("{stem}.{}-custom.{e}", kind.as_str()))).is_ok())
        .count()
}

/// Kind of a cached file from its name ("x.cover-custom.jpg" → Cover).
pub fn kind_of_file(name: &str) -> Option<Kind> {
    let rest = name.split_once('.')?.1;
    let k = rest.split(['.', '-']).next()?;
    Kind::parse(k).filter(|_| k != "hero" && k != "grid" && k != "portrait")
}

/// Cached images per kind: [icons, covers, banners].
pub fn cached_count() -> [usize; 3] {
    let mut c = [0; 3];
    if let Ok(rd) = std::fs::read_dir(media_dir()) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with('.') {
                continue;
            }
            if let Some(k) = kind_of_file(&n) {
                c[k.index()] += 1;
            }
        }
    }
    c
}

/// Deterministic gradient monogram SVG: shape 0 = square icon, 1 = 16:9
/// banner, 2 = 2:3 portrait cover.
pub fn monogram_svg(name: &str, shape: u8) -> String {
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
    let (w, hgt, fs) = match shape {
        1 => (768, 432, 150),
        2 => (600, 900, 220),
        _ => (512, 512, 210),
    };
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids_and_svg() {
        assert_eq!(safe_id("wine:BF2042.exe"), "wine_bf2042_exe");
        assert_eq!(safe_id("rbx:12"), "rbx_12");
        let s = monogram_svg("Battlefield 2042", 0);
        assert!(s.contains(">B2<"));
        assert!(monogram_svg("<x>", 1).contains("viewBox=\"0 0 768 432\""));
        assert!(monogram_svg("x", 2).contains("viewBox=\"0 0 600 900\""));
        assert_eq!(kind_of_file("rbx_1.cover-custom.jpg"), Some(Kind::Cover));
        assert_eq!(kind_of_file("wine_a_exe.banner.png"), Some(Kind::Banner));
        assert_eq!(kind_of_file("wine_a_exe.icon.png"), Some(Kind::Icon));
        assert_eq!(image_ext(b"\x89PNG\r\n"), Some("png"));
        assert_eq!(image_ext(b"<html>"), None);
    }
}
