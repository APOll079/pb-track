//! A minimal POSIX ustar writer and reader for state bundles: regular files
//! and directories only, streamed (bounded memory), with strict path checks
//! on the way in. Nothing else (links, devices, GNU/PAX extensions) is
//! written, and reading refuses it.

use anyhow::{bail, Context, Result};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const BLOCK: usize = 512;

/// Limits applied while reading an archive.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_entries: usize,
    pub max_file: u64,
    pub max_total: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { max_entries: 50_000, max_file: 2 << 30, max_total: 3 << 30 }
    }
}

/// Is `name` a safe relative archive path? (`a/b.txt`; no `..`, no absolute
/// paths, no empty or dot components, no backslashes or control characters.)
pub fn valid_path(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('/')
        && !name.chars().any(|c| c.is_control() || c == '\\')
        && name.split('/').all(|p| !p.is_empty() && p != "." && p != "..")
}

fn octal(field: &mut [u8], v: u64) {
    let s = format!("{:0w$o}", v, w = field.len() - 1);
    field[..s.len()].copy_from_slice(s.as_bytes());
    field[field.len() - 1] = 0;
}

fn header(name: &str, size: u64, mtime: i64, dir: bool) -> Result<[u8; BLOCK]> {
    if !valid_path(name.trim_end_matches('/')) {
        bail!("bad archive path {name:?}");
    }
    let mut h = [0u8; BLOCK];
    let (prefix, base) = if name.len() <= 100 {
        ("", name)
    } else {
        // Split at a '/' so that prefix ≤ 155 and name ≤ 100.
        let b = name.as_bytes();
        let cut = b[..b.len().min(156)].iter().rposition(|&c| c == b'/').filter(|&i| b.len() - i - 1 <= 100).context("archive path too long")?;
        (&name[..cut], &name[cut + 1..])
    };
    h[..base.len()].copy_from_slice(base.as_bytes());
    octal(&mut h[100..108], if dir { 0o755 } else { 0o644 });
    octal(&mut h[108..116], 0);
    octal(&mut h[116..124], 0);
    octal(&mut h[124..136], size);
    octal(&mut h[136..148], mtime.max(0) as u64);
    h[156] = if dir { b'5' } else { b'0' };
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    h[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
    h[148..156].fill(b' ');
    let sum: u32 = h.iter().map(|&b| b as u32).sum();
    let s = format!("{sum:06o}\0 ");
    h[148..156].copy_from_slice(s.as_bytes());
    Ok(h)
}

pub struct Writer<W: Write> {
    out: W,
    mtime: i64,
}

impl<W: Write> Writer<W> {
    pub fn new(out: W) -> Self {
        Writer { out, mtime: crate::util::now() }
    }

    fn pad(&mut self, size: u64) -> Result<()> {
        let rem = (size % BLOCK as u64) as usize;
        if rem != 0 {
            self.out.write_all(&[0u8; BLOCK][..BLOCK - rem])?;
        }
        Ok(())
    }

    pub fn add_bytes(&mut self, name: &str, data: &[u8]) -> Result<()> {
        self.out.write_all(&header(name, data.len() as u64, self.mtime, false)?)?;
        self.out.write_all(data)?;
        self.pad(data.len() as u64)
    }

    /// Stream a file from disk into the archive.
    pub fn add_file(&mut self, name: &str, path: &Path) -> Result<()> {
        let f = std::fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
        let size = f.metadata()?.len();
        self.out.write_all(&header(name, size, self.mtime, false)?)?;
        let n = std::io::copy(&mut f.take(size), &mut self.out)?;
        if n != size {
            bail!("{} changed while it was archived", path.display());
        }
        self.pad(size)
    }

    pub fn finish(mut self) -> Result<W> {
        self.out.write_all(&[0u8; BLOCK * 2])?;
        self.out.flush()?;
        Ok(self.out)
    }
}

fn parse_octal(f: &[u8]) -> Result<u64> {
    let s: String = f.iter().take_while(|&&b| b != 0).map(|&b| b as char).collect();
    let s = s.trim();
    if s.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(s, 8).context("bad number in archive header")
}

fn cstr(f: &[u8]) -> Result<String> {
    let end = f.iter().position(|&b| b == 0).unwrap_or(f.len());
    String::from_utf8(f[..end].to_vec()).context("archive path is not UTF-8")
}

/// Extract every regular file of a ustar stream under `dest` (which must
/// exist). Returns (path, size) of the files written.
pub fn extract(input: impl Read, dest: &Path, lim: Limits) -> Result<Vec<(String, u64)>> {
    let mut input = std::io::BufReader::with_capacity(64 * 1024, input);
    let mut out = Vec::new();
    let mut total = 0u64;
    let mut h = [0u8; BLOCK];
    loop {
        if read_block(&mut input, &mut h)?.is_none() || h.iter().all(|&b| b == 0) {
            break; // end of archive (one or two zero blocks, or plain EOF)
        }
        let stored = parse_octal(&h[148..156])? as u32;
        let mut tmp = h;
        tmp[148..156].fill(b' ');
        if tmp.iter().map(|&b| b as u32).sum::<u32>() != stored {
            bail!("archive header checksum mismatch");
        }
        if &h[257..262] != b"ustar" {
            bail!("not a ustar archive");
        }
        let prefix = cstr(&h[345..500])?;
        let base = cstr(&h[..100])?;
        let name = if prefix.is_empty() { base } else { format!("{prefix}/{base}") };
        let size = parse_octal(&h[124..136])?;
        let kind = h[156];
        let name = name.trim_end_matches('/').to_string();
        if !valid_path(&name) {
            bail!("archive contains an unsafe path {name:?}");
        }
        match kind {
            b'5' => {
                std::fs::create_dir_all(dest.join(&name))?;
                continue;
            }
            b'0' | 0 => {}
            _ => bail!("archive entry {name:?} is not a regular file"),
        }
        if out.len() >= lim.max_entries {
            bail!("archive has too many files");
        }
        if size > lim.max_file {
            bail!("{name} is too large");
        }
        total += size;
        if total > lim.max_total {
            bail!("archive is too large");
        }
        let path: PathBuf = dest.join(&name);
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p)?;
        }
        if path.exists() {
            bail!("archive contains {name} twice");
        }
        let mut f = std::fs::File::create(&path)?;
        let n = std::io::copy(&mut (&mut input).take(size), &mut f)?;
        if n != size {
            bail!("archive is truncated");
        }
        let rem = (size % BLOCK as u64) as usize;
        if rem != 0 {
            let mut pad = [0u8; BLOCK];
            input.read_exact(&mut pad[..BLOCK - rem]).context("archive is truncated")?;
        }
        out.push((name, size));
    }
    Ok(out)
}

fn read_block(r: &mut impl Read, buf: &mut [u8; BLOCK]) -> Result<Option<()>> {
    let mut got = 0;
    while got < BLOCK {
        let n = r.read(&mut buf[got..])?;
        if n == 0 {
            if got == 0 {
                return Ok(None);
            }
            bail!("archive is truncated");
        }
        got += n;
    }
    Ok(Some(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pb-track-tar-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn round_trip() {
        let d = scratch("rt");
        let src = d.join("big.bin");
        let big: Vec<u8> = (0..70_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&src, &big).unwrap();
        let long = format!("media/{}/{}.cover.png", "d".repeat(120), "x".repeat(80));
        assert!(header(&format!("media/{}.png", "x".repeat(120)), 0, 0, false).is_err(), "a base name over 100 bytes");
        let mut w = Writer::new(Vec::new());
        w.add_bytes("manifest.json", b"{\"a\":1}").unwrap();
        w.add_file("db/pb-track.db", &src).unwrap();
        w.add_bytes(&long, b"").unwrap();
        w.add_bytes("exact", &[7u8; 512]).unwrap();
        let bytes = w.finish().unwrap();
        assert_eq!(bytes.len() % 512, 0);
        let out = d.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let files = extract(&bytes[..], &out, Limits::default()).unwrap();
        assert_eq!(files.len(), 4);
        assert_eq!(std::fs::read(out.join("db/pb-track.db")).unwrap(), big);
        assert_eq!(std::fs::read(out.join("manifest.json")).unwrap(), b"{\"a\":1}");
        assert_eq!(std::fs::read(out.join(&long)).unwrap(), b"");
        assert_eq!(std::fs::read(out.join("exact")).unwrap(), vec![7u8; 512]);
        // Limits.
        let out2 = d.join("out2");
        std::fs::create_dir_all(&out2).unwrap();
        assert!(extract(&bytes[..], &out2, Limits { max_file: 1000, ..Default::default() }).is_err());
        // Truncated and corrupted archives.
        let out3 = d.join("out3");
        std::fs::create_dir_all(&out3).unwrap();
        assert!(extract(&bytes[..2000], &out3, Limits::default()).is_err());
        let mut bad = bytes.clone();
        bad[0] ^= 1;
        let out4 = d.join("out4");
        std::fs::create_dir_all(&out4).unwrap();
        assert!(extract(&bad[..], &out4, Limits::default()).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn path_validation() {
        for ok in ["manifest.json", "media/a.png", "a/b/c"] {
            assert!(valid_path(ok), "{ok}");
        }
        for bad in ["", "/etc/passwd", "../x", "a/../b", "a//b", "./a", "a\\b", "a\nb", "a/."] {
            assert!(!valid_path(bad), "{bad:?}");
        }
        assert!(header("../evil", 0, 0, false).is_err());
        // A hand-made header with a traversal path is refused on extract.
        let mut h = header("okay", 0, 0, false).unwrap();
        h[..100].fill(0);
        h[..7].copy_from_slice(b"../evil");
        h[148..156].fill(b' ');
        let sum: u32 = h.iter().map(|&b| b as u32).sum();
        h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        let mut data = h.to_vec();
        data.extend_from_slice(&[0u8; 1024]);
        let d = scratch("pv");
        let e = extract(&data[..], &d, Limits::default()).unwrap_err();
        assert!(e.to_string().contains("unsafe path"));
        assert!(!d.parent().unwrap().join("evil").exists());
        // Symlinks are refused.
        let mut l = header("link", 0, 0, false).unwrap();
        l[156] = b'2';
        l[148..156].fill(b' ');
        let sum: u32 = l.iter().map(|&b| b as u32).sum();
        l[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        assert!(extract(&l[..], &d, Limits::default()).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
