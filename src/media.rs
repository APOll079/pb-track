//! Artwork cache in ~/.cache/pb-track/media/, served by the dashboard at /media/<file>.
//!
//! File names: `<safe-id>.<icon|cover|banner|logo>.png` for fetched art and
//! `<safe-id>.<icon|cover|banner|logo>-custom.<ext>` for uploads (uploads win).
//! A fetched file that gets replaced is moved to `.replaced/<file>.<unix>`
//! first (newest 3 per slot), so a re-pull can be undone.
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
    /// Transparent wordmark (PNG).
    Logo,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Icon, Kind::Cover, Kind::Banner, Kind::Logo];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Icon => "icon",
            Kind::Cover => "cover",
            Kind::Banner => "banner",
            Kind::Logo => "logo",
        }
    }
    pub fn parse(s: &str) -> Option<Kind> {
        match s {
            "icon" => Some(Kind::Icon),
            "cover" | "grid" | "portrait" => Some(Kind::Cover),
            "banner" | "hero" => Some(Kind::Banner),
            "logo" => Some(Kind::Logo),
            _ => None,
        }
    }
    fn index(self) -> usize {
        match self {
            Kind::Icon => 0,
            Kind::Cover => 1,
            Kind::Banner => 2,
            Kind::Logo => 3,
        }
    }

    /// Below this the image looks soft at the size the dashboard shows it.
    pub fn low_res(self, w: u32, h: u32) -> bool {
        match self {
            Kind::Icon => w.min(h) < 256,
            Kind::Cover => w < 600,
            Kind::Banner => w < 1600,
            Kind::Logo => w < 400,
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
                Kind::Banner | Kind::Logo => 1,
                Kind::Cover => 2,
            }
        ),
    }
}

pub fn has_real(id: &str, kind: Kind) -> bool {
    find(id, kind).is_some()
}

/// URL of a real cached file only (no monogram fallback).
pub fn real_url(id: &str, kind: Kind) -> Option<String> {
    find(id, kind).map(|(f, t)| format!("/media/{f}?v={t}"))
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
/// A different image already in that slot is moved to `.replaced/` first.
pub fn save_fetched(id: &str, kind: Kind, bytes: &[u8]) -> Result<String> {
    if image_ext(bytes).is_none() {
        bail!("not a PNG, JPEG, WebP or GIF image");
    }
    let name = fetched_name(id, kind);
    let cur = media_dir().join(&name);
    if std::fs::metadata(&cur).is_ok_and(|m| m.len() > 0) && std::fs::read(&cur).is_ok_and(|b| b != bytes) {
        backup_fetched(&name)?;
    }
    write_atomic(&name, bytes)?;
    Ok(name)
}

// ---------------- replaced-image backups ----------------

/// Backups kept per slot.
pub const REPLACED_KEPT: usize = 3;

pub fn replaced_dir() -> PathBuf {
    media_dir().join(".replaced")
}

/// Backups of one fetched file, newest first: (path, unix time).
fn backups_of(name: &str) -> Vec<(PathBuf, i64)> {
    let prefix = format!("{name}.");
    let mut v: Vec<(PathBuf, i64)> = std::fs::read_dir(replaced_dir())
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let n = e.file_name().to_str()?.to_string();
                    let t: i64 = n.strip_prefix(&prefix)?.parse().ok()?;
                    e.metadata().ok().filter(|m| m.is_file() && m.len() > 0)?;
                    Some((e.path(), t))
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|b| std::cmp::Reverse(b.1));
    v
}

/// Move the current fetched file `name` to `.replaced/<name>.<unix>` and keep
/// the newest `REPLACED_KEPT`. No-op when there is no such file.
fn backup_fetched(name: &str) -> Result<()> {
    let cur = media_dir().join(name);
    if !cur.is_file() {
        return Ok(());
    }
    let dir = replaced_dir();
    std::fs::create_dir_all(&dir)?;
    // Strictly newer than any existing backup, so "newest" stays unambiguous.
    let newest = backups_of(name).first().map(|b| b.1).unwrap_or(0);
    let t = crate::util::now().max(newest + 1);
    std::fs::rename(&cur, dir.join(format!("{name}.{t}")))?;
    for (p, _) in backups_of(name).into_iter().skip(REPLACED_KEPT) {
        let _ = std::fs::remove_file(p);
    }
    Ok(())
}

/// Is there an earlier fetched image of this slot to go back to?
pub fn can_restore(id: &str, kind: Kind) -> bool {
    !backups_of(&fetched_name(id, kind)).is_empty()
}

/// Put the newest backup of a slot back; the current fetched file (if any)
/// becomes a backup itself. Returns the restored file name, None when there
/// is nothing to restore.
pub fn restore_replaced(id: &str, kind: Kind) -> Result<Option<String>> {
    let name = fetched_name(id, kind);
    let Some((src, _)) = backups_of(&name).into_iter().next() else { return Ok(None) };
    // Read it first: the rotation below may not delete it, but be safe.
    let bytes = std::fs::read(&src)?;
    if image_ext(&bytes).is_none() {
        bail!("the saved copy is not an image");
    }
    let _ = std::fs::remove_file(&src);
    backup_fetched(&name)?;
    write_atomic(&name, &bytes)?;
    Ok(Some(name))
}

// ---------------- image dimensions ----------------

fn be16(b: &[u8], i: usize) -> Option<u32> {
    Some(u16::from_be_bytes([*b.get(i)?, *b.get(i + 1)?]) as u32)
}

fn le16(b: &[u8], i: usize) -> Option<u32> {
    Some(u16::from_le_bytes([*b.get(i)?, *b.get(i + 1)?]) as u32)
}

fn le24(b: &[u8], i: usize) -> Option<u32> {
    Some(*b.get(i)? as u32 | (*b.get(i + 1)? as u32) << 8 | (*b.get(i + 2)? as u32) << 16)
}

/// Width × height from an image's header (PNG IHDR, JPEG SOFn, WebP
/// VP8 / VP8L / VP8X, GIF). Only the first bytes are needed (JPEG: up to the
/// first frame header).
pub fn image_dims(b: &[u8]) -> Option<(u32, u32)> {
    let ok = |w: u32, h: u32| (w > 0 && h > 0).then_some((w, h));
    match image_ext(b)? {
        "png" => {
            if b.get(12..16)? != b"IHDR" {
                return None;
            }
            let w = u32::from_be_bytes(b.get(16..20)?.try_into().ok()?);
            let h = u32::from_be_bytes(b.get(20..24)?.try_into().ok()?);
            ok(w, h)
        }
        "gif" => ok(le16(b, 6)?, le16(b, 8)?),
        "webp" => match b.get(12..16)? {
            b"VP8 " => {
                if b.get(23..26)? != [0x9d, 0x01, 0x2a] {
                    return None;
                }
                ok(le16(b, 26)? & 0x3fff, le16(b, 28)? & 0x3fff)
            }
            b"VP8L" => {
                if *b.get(20)? != 0x2f {
                    return None;
                }
                let bits = u32::from_le_bytes(b.get(21..25)?.try_into().ok()?);
                ok((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1)
            }
            b"VP8X" => ok(le24(b, 24)? + 1, le24(b, 27)? + 1),
            _ => None,
        },
        "jpg" => {
            let mut i = 2;
            loop {
                // Markers may be padded with any number of 0xFF fill bytes.
                if *b.get(i)? != 0xFF {
                    return None;
                }
                while *b.get(i)? == 0xFF {
                    i += 1;
                }
                let m = *b.get(i)?;
                i += 1;
                match m {
                    0xD8 | 0x01 | 0xD0..=0xD7 => continue,
                    0xD9 | 0xDA => return None,
                    0xC0..=0xCF if !matches!(m, 0xC4 | 0xC8 | 0xCC) => {
                        return ok(be16(b, i + 5)?, be16(b, i + 3)?);
                    }
                    _ => i += be16(b, i)? as usize,
                }
            }
        }
        _ => None,
    }
}

type DimCache = std::collections::HashMap<String, (i64, u64, Option<(u32, u32)>)>;
static DIMS: std::sync::Mutex<Option<DimCache>> = std::sync::Mutex::new(None);

/// Dimensions of a cached media file, remembered per (file, mtime, size).
pub fn file_dims(name: &str) -> Option<(u32, u32)> {
    let p = media_dir().join(name);
    let md = std::fs::metadata(&p).ok()?;
    let mt = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos() as i64).unwrap_or(0);
    let len = md.len();
    {
        let g = DIMS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((m, l, d)) = g.as_ref().and_then(|c| c.get(name)) {
            if *m == mt && *l == len {
                return *d;
            }
        }
    }
    let d = read_head_dims(&p, len);
    DIMS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Default::default).insert(name.to_string(), (mt, len, d));
    d
}

fn read_head_dims(p: &std::path::Path, len: u64) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut f = std::fs::File::open(p).ok()?;
    let mut buf = Vec::new();
    f.by_ref().take(256 * 1024).read_to_end(&mut buf).ok()?;
    if let Some(d) = image_dims(&buf) {
        return Some(d);
    }
    // A JPEG with a big EXIF / ICC block before its frame header.
    if len > buf.len() as u64 && len <= 15 * 1024 * 1024 {
        f.read_to_end(&mut buf).ok()?;
        return image_dims(&buf);
    }
    None
}

/// Dimensions of a game's current image in a slot (custom first).
pub fn dims(id: &str, kind: Kind) -> Option<(u32, u32)> {
    find(id, kind).and_then(|(f, _)| file_dims(&f))
}

/// The current image of a slot exists and is below its kind's threshold.
pub fn is_low_res(id: &str, kind: Kind) -> bool {
    dims(id, kind).is_some_and(|(w, h)| kind.low_res(w, h))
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

/// Cached images per kind: [icons, covers, banners, logos].
pub fn cached_count() -> [usize; 4] {
    let mut c = [0; 4];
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
pub(crate) mod tests {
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
        assert_eq!(kind_of_file("wine_a_exe.logo.png"), Some(Kind::Logo));
        assert_eq!(Kind::parse("logo"), Some(Kind::Logo));
    }

    pub(crate) fn png(w: u32, h: u32) -> Vec<u8> {
        let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        b.extend_from_slice(&w.to_be_bytes());
        b.extend_from_slice(&h.to_be_bytes());
        b.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        b
    }

    fn jpeg(w: u16, h: u16) -> Vec<u8> {
        let mut b = vec![0xFF, 0xD8];
        // APP0 (JFIF) segment, then fill bytes, a DHT, then SOF2 (progressive).
        b.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x10]);
        b.extend_from_slice(b"JFIF\0\x01\x02\0\0\x01\0\x01\0\0");
        b.extend_from_slice(&[0xFF, 0xFF, 0xC4, 0x00, 0x04, 0x00, 0x00]);
        b.extend_from_slice(&[0xFF, 0xC2, 0x00, 0x11, 0x08]);
        b.extend_from_slice(&h.to_be_bytes());
        b.extend_from_slice(&w.to_be_bytes());
        b.extend_from_slice(&[0x03, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
        b
    }

    fn riff(chunk: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut b = b"RIFF\0\0\0\0WEBP".to_vec();
        b.extend_from_slice(chunk);
        b.extend_from_slice(&(body.len() as u32).to_le_bytes());
        b.extend_from_slice(body);
        b
    }

    #[test]
    fn dimensions_from_headers() {
        assert_eq!(image_dims(&png(1920, 620)), Some((1920, 620)));
        assert_eq!(image_dims(&jpeg(600, 900)), Some((600, 900)));
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&[0x40, 0x01, 0xF0, 0x00, 0, 0, 0]);
        assert_eq!(image_dims(&gif), Some((320, 240)));
        // Lossy VP8: frame tag, start code, 14-bit sizes.
        let mut vp8 = vec![0x30, 0x01, 0x00, 0x9d, 0x01, 0x2a];
        vp8.extend_from_slice(&3840u16.to_le_bytes());
        vp8.extend_from_slice(&1240u16.to_le_bytes());
        assert_eq!(image_dims(&riff(b"VP8 ", &vp8)), Some((3840, 1240)));
        // Lossless VP8L: 0x2f, then (w-1) | (h-1) << 14.
        let bits: u32 = (512 - 1) | ((256 - 1) << 14);
        let mut vp8l = vec![0x2f];
        vp8l.extend_from_slice(&bits.to_le_bytes());
        assert_eq!(image_dims(&riff(b"VP8L", &vp8l)), Some((512, 256)));
        // Extended VP8X: flags, then 24-bit (w-1), (h-1).
        let mut vp8x = vec![0x10, 0, 0, 0];
        vp8x.extend_from_slice(&(1000u32 - 1).to_le_bytes()[..3]);
        vp8x.extend_from_slice(&(400u32 - 1).to_le_bytes()[..3]);
        assert_eq!(image_dims(&riff(b"VP8X", &vp8x)), Some((1000, 400)));
        // Truncated / not images.
        assert_eq!(image_dims(&png(10, 10)[..20]), None);
        assert_eq!(image_dims(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00]), None);
        assert_eq!(image_dims(b"<svg/>"), None);
        assert_eq!(image_dims(&png(0, 10)), None);
    }

    #[test]
    fn low_res_thresholds() {
        assert!(Kind::Icon.low_res(128, 128));
        assert!(!Kind::Icon.low_res(256, 256));
        assert!(Kind::Cover.low_res(300, 450));
        assert!(!Kind::Cover.low_res(600, 900));
        assert!(Kind::Banner.low_res(920, 430));
        assert!(!Kind::Banner.low_res(1920, 620));
        assert!(Kind::Logo.low_res(320, 120));
        assert!(!Kind::Logo.low_res(800, 300));
    }

    #[test]
    fn replaced_backups_restore_and_rotate() {
        let (_g, _root) = crate::util::test_env();
        let id = "steam:620";
        assert!(!can_restore(id, Kind::Cover));
        assert_eq!(restore_replaced(id, Kind::Cover).unwrap(), None);
        save_fetched(id, Kind::Cover, &png(300, 450)).unwrap();
        assert_eq!(dims(id, Kind::Cover), Some((300, 450)));
        assert!(is_low_res(id, Kind::Cover));
        // The same bytes again: nothing to back up.
        save_fetched(id, Kind::Cover, &png(300, 450)).unwrap();
        assert!(!can_restore(id, Kind::Cover));
        save_fetched(id, Kind::Cover, &png(600, 900)).unwrap();
        assert!(can_restore(id, Kind::Cover));
        assert_eq!(dims(id, Kind::Cover), Some((600, 900)), "dims cache follows the file");
        assert!(!is_low_res(id, Kind::Cover));
        // Restore swaps: the old one is back, the new one becomes the backup.
        restore_replaced(id, Kind::Cover).unwrap().unwrap();
        assert_eq!(dims(id, Kind::Cover), Some((300, 450)));
        restore_replaced(id, Kind::Cover).unwrap().unwrap();
        assert_eq!(dims(id, Kind::Cover), Some((600, 900)));
        // Only the newest REPLACED_KEPT backups stay.
        for w in [700, 800, 900, 1000, 1100] {
            save_fetched(id, Kind::Cover, &png(w, w * 3 / 2)).unwrap();
        }
        let b = backups_of(&fetched_name(id, Kind::Cover));
        assert_eq!(b.len(), REPLACED_KEPT);
        let newest = std::fs::read(&b[0].0).unwrap();
        assert_eq!(image_dims(&newest), Some((1000, 1500)));
        // Backups are not counted or served as cached art.
        assert_eq!(cached_count()[1], 1);
        // Custom uploads win over fetched art and are untouched by backups.
        save_custom(id, Kind::Cover, &png(64, 96)).unwrap();
        assert_eq!(dims(id, Kind::Cover), Some((64, 96)));
        restore_replaced(id, Kind::Cover).unwrap().unwrap();
        assert!(find_custom(id, Kind::Cover).is_some());
        assert!(real_url(id, Kind::Logo).is_none());
    }
}
