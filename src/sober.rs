//! Sober (Roblox) log parsing and tailing.
//!
//! Sober runs the Roblox client, which writes the usual FLog lines, e.g.
//!   [FLog::Output] ! Joining game '1b2c...' place 2753915549 at 128.116.0.1
//!   [FLog::GameJoinLoadTime] Report game_join_loadtime: placeid:2753915549, ..., universeid:994732206, ...
//!   [FLog::Network] Time to disconnect replication data: 0.01
//!   [FLog::SingleSurfaceApp] leaveUGCGameInternal
//! Matching is by substring, so whatever prefix Sober adds to each line doesn't matter.

use notify::{EventKind, RecursiveMode, Watcher};
use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub enum LogEvent {
    Join { place_id: u64, universe_id: Option<u64> },
    Universe { place_id: Option<u64>, universe_id: u64 },
    Leave,
    /// A frame-rate measurement, if Sober logs any.
    Fps(f64),
}

const LEAVE_MARKERS: &[&str] = &[
    "Time to disconnect replication data",
    "leaveUGCGameInternal",
    "Disconnection Notification",
    "NetworkClient:Remove",
    "[FLog::Network] Client:Disconnect",
    // Back to the app shell (home / menu) without closing Sober.
    "returnToLuaApp",
];

/// Digits following `key` (case-insensitive), skipping up to 4 separator chars like `: ="`.
fn number_after(line: &str, lower: &str, key: &str) -> Option<u64> {
    let mut from = 0;
    while let Some(i) = lower[from..].find(key) {
        let start = from + i + key.len();
        let rest = &line[start..];
        let skipped = rest.chars().take_while(|c| matches!(c, ':' | '=' | ' ' | '"' | '\'')).count();
        if skipped <= 4 {
            let digits: String = rest[skipped..].chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = digits.parse::<u64>() {
                if n > 0 {
                    return Some(n);
                }
            }
        }
        from = start;
    }
    None
}

pub fn parse_line(line: &str) -> Option<LogEvent> {
    let lower = line.to_ascii_lowercase();

    // Strongest signal: "! Joining game '<jobId>' place <placeId> at <ip>"
    if let Some(i) = lower.find("joining game") {
        let tail_l = &lower[i..];
        if let Some(j) = tail_l.find("' place ").or_else(|| tail_l.find(" place ")) {
            let off = i + j;
            if let Some(p) = number_after(&line[off..], &lower[off..], "place") {
                return Some(LogEvent::Join { place_id: p, universe_id: None });
            }
        }
    }
    if lower.contains("game_join_loadtime") || lower.contains("universeid") {
        if let Some(u) = number_after(line, &lower, "universeid") {
            let p = number_after(line, &lower, "placeid");
            return Some(LogEvent::Universe { place_id: p, universe_id: u });
        }
    }
    // Private / reserved server joins log the place id through GameJoinUtil.
    if lower.contains("gamejoinutil") && !lower.contains("teleport") {
        if let Some(p) = number_after(line, &lower, "placeid") {
            return Some(LogEvent::Join { place_id: p, universe_id: None });
        }
    }
    if LEAVE_MARKERS.iter().any(|m| line.contains(m)) {
        return Some(LogEvent::Leave);
    }
    if lower.contains("fps") || lower.contains("frame") {
        return crate::telemetry::parse_sober_fps(line).map(LogEvent::Fps);
    }
    None
}

/// Where the log stream says we are, replaying events in order.
pub fn final_state(events: &[LogEvent]) -> Option<(u64, Option<u64>)> {
    let mut cur: Option<(u64, Option<u64>)> = None;
    for e in events {
        match e {
            LogEvent::Join { place_id, universe_id } => {
                let keep_u = cur.filter(|c| c.0 == *place_id).and_then(|c| c.1);
                cur = Some((*place_id, universe_id.or(keep_u)));
            }
            LogEvent::Universe { place_id, universe_id } => {
                if let Some(c) = cur.as_mut() {
                    if place_id.is_none_or(|p| p == c.0) {
                        c.1 = Some(*universe_id);
                    }
                }
            }
            LogEvent::Leave => cur = None,
            LogEvent::Fps(_) => {}
        }
    }
    cur
}

pub fn is_log_file(p: &Path) -> bool {
    let Some(name) = p.file_name().and_then(|n| n.to_str()) else { return false };
    !name.starts_with('.') && (name.contains(".log") || name.ends_with(".txt"))
}

/// Newest log file across the given directories.
pub fn newest_log(dirs: &[PathBuf]) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if !is_log_file(&p) {
                continue;
            }
            let Ok(m) = e.metadata() else { continue };
            if !m.is_file() {
                continue;
            }
            let t = m.modified().unwrap_or(std::time::UNIX_EPOCH);
            if best.as_ref().is_none_or(|(bt, _)| t > *bt) {
                best = Some((t, p));
            }
        }
    }
    best.map(|(_, p)| p)
}

pub type NotifyTx = tokio::sync::mpsc::UnboundedSender<notify::Result<notify::Event>>;

/// Follows the newest Sober log file. inotify (via `notify`) gives instant
/// updates; `poll()` on every daemon tick is a cheap safety net.
pub struct LogTail {
    dirs: Vec<PathBuf>,
    watcher: Option<notify::RecommendedWatcher>,
    watched: HashSet<PathBuf>,
    tx: NotifyTx,
    current: Option<PathBuf>,
    offset: u64,
    partial: String,
    /// Files last modified before this are history; newer ones are read from the start.
    started: std::time::SystemTime,
}

const MAX_READ: u64 = 8 * 1024 * 1024;

impl LogTail {
    pub fn new(dirs: Vec<PathBuf>, tx: NotifyTx) -> Self {
        let mut t = LogTail {
            dirs,
            watcher: None,
            watched: HashSet::new(),
            tx,
            current: None,
            offset: 0,
            partial: String::new(),
            started: std::time::SystemTime::now() - std::time::Duration::from_secs(2),
        };
        t.ensure_watches();
        t
    }

    pub fn set_dirs(&mut self, dirs: Vec<PathBuf>) {
        if dirs != self.dirs {
            self.dirs = dirs;
            self.watcher = None;
            self.watched.clear();
            self.current = None;
            self.ensure_watches();
        }
    }

    pub fn current(&self) -> Option<&Path> {
        self.current.as_deref()
    }

    /// Start watching log dirs that exist (they may appear after Sober's first run).
    pub fn ensure_watches(&mut self) {
        if self.watched.len() == self.dirs.iter().filter(|d| d.is_dir()).count() {
            return;
        }
        if self.watcher.is_none() {
            let tx = self.tx.clone();
            match notify::recommended_watcher(move |res| {
                let _ = tx.send(res);
            }) {
                Ok(w) => self.watcher = Some(w),
                Err(e) => {
                    eprintln!("pb-track: inotify unavailable ({e}); falling back to polling");
                    return;
                }
            }
        }
        let w = self.watcher.as_mut().unwrap();
        for d in &self.dirs {
            if d.is_dir() && !self.watched.contains(d) {
                match w.watch(d, RecursiveMode::NonRecursive) {
                    Ok(()) => {
                        eprintln!("pb-track: watching Sober logs in {}", d.display());
                        self.watched.insert(d.clone());
                    }
                    Err(e) => eprintln!("pb-track: cannot watch {}: {e}", d.display()),
                }
            }
        }
    }

    /// Open the newest log, parse all of it and return where it says we are.
    /// Later reads continue from the end of the file.
    pub fn init_replay(&mut self) -> Option<(u64, Option<u64>)> {
        let p = newest_log(&self.dirs)?;
        self.current = Some(p);
        self.offset = 0;
        self.partial.clear();
        let evs = self.read_new();
        final_state(&evs)
    }

    fn switch_to(&mut self, p: PathBuf) {
        self.current = Some(p);
        self.offset = 0;
        self.partial.clear();
    }

    pub fn handle_event(&mut self, ev: notify::Event) -> Vec<LogEvent> {
        // Only writes matter. Our own reads raise open/access/close events,
        // and reacting to those would loop forever.
        let relevant = matches!(
            ev.kind,
            EventKind::Create(_)
                | EventKind::Modify(notify::event::ModifyKind::Data(_))
                | EventKind::Modify(notify::event::ModifyKind::Name(_))
                | EventKind::Modify(notify::event::ModifyKind::Any)
                | EventKind::Access(notify::event::AccessKind::Close(notify::event::AccessMode::Write))
        );
        if !relevant {
            return vec![];
        }
        {
            for p in ev.paths.iter().filter(|p| is_log_file(p)) {
                if self.current.as_deref() == Some(p.as_path()) {
                    continue;
                }
                // A new log file means a new Sober launch: follow it.
                let newer = match (&self.current, std::fs::metadata(p).and_then(|m| m.modified())) {
                    (None, _) => true,
                    (Some(cur), Ok(t)) => std::fs::metadata(cur)
                        .and_then(|m| m.modified())
                        .map(|ct| t >= ct)
                        .unwrap_or(true),
                    _ => false,
                };
                if newer && p.is_file() {
                    self.switch_to(p.clone());
                }
            }
        }
        self.read_new()
    }

    /// Read whatever was appended since last time.
    pub fn poll(&mut self) -> Vec<LogEvent> {
        if self.current.as_ref().is_none_or(|c| !c.exists()) {
            if let Some(p) = newest_log(&self.dirs) {
                if self.current.as_ref() != Some(&p) {
                    // A file written since we started is read in full; an old one
                    // (e.g. after the current log was deleted) is skipped to its end.
                    let meta = std::fs::metadata(&p).ok();
                    let fresh = meta
                        .as_ref()
                        .and_then(|m| m.modified().ok())
                        .is_some_and(|t| t >= self.started);
                    let len = meta.map(|m| m.len()).unwrap_or(0);
                    self.switch_to(p);
                    if !fresh {
                        self.offset = len;
                    }
                }
            }
        }
        self.read_new()
    }

    fn read_new(&mut self) -> Vec<LogEvent> {
        let Some(path) = self.current.clone() else { return vec![] };
        let Ok(mut f) = std::fs::File::open(&path) else { return vec![] };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if len < self.offset {
            // Truncated / rotated in place.
            self.offset = 0;
            self.partial.clear();
        }
        if len == self.offset {
            return vec![];
        }
        if len - self.offset > MAX_READ {
            self.offset = len - MAX_READ;
        }
        if f.seek(SeekFrom::Start(self.offset)).is_err() {
            return vec![];
        }
        let mut buf = Vec::with_capacity((len - self.offset) as usize);
        if f.take(len - self.offset).read_to_end(&mut buf).is_err() {
            return vec![];
        }
        self.offset += buf.len() as u64;
        self.partial.push_str(&String::from_utf8_lossy(&buf));
        let mut events = Vec::new();
        let complete_upto = self.partial.rfind('\n').map(|i| i + 1).unwrap_or(0);
        for line in self.partial[..complete_upto].lines() {
            if let Some(e) = parse_line(line) {
                events.push(e);
            }
        }
        self.partial.drain(..complete_upto);
        if self.partial.len() > 64 * 1024 {
            self.partial.clear();
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_join() {
        let l = "2024-05-01T10:00:00.000Z,12.3,abc,6 [FLog::Output] ! Joining game '1b2c3d4e-0000-1111-2222-333344445555' place 2753915549 at 128.116.1.2";
        assert_eq!(parse_line(l), Some(LogEvent::Join { place_id: 2753915549, universe_id: None }));
        let l = "[  12.5] I/Roblox: [FLog::Output] ! Joining game 'abc' place 1234567890 at 10.0.0.1";
        assert_eq!(parse_line(l), Some(LogEvent::Join { place_id: 1234567890, universe_id: None }));
    }

    #[test]
    fn parses_universe() {
        let l = "[FLog::GameJoinLoadTime] Report game_join_loadtime: placeid:2753915549, sessionid:x, universeid:994732206, joinTime:3.1";
        assert_eq!(
            parse_line(l),
            Some(LogEvent::Universe { place_id: Some(2753915549), universe_id: 994732206 })
        );
    }

    #[test]
    fn parses_leave() {
        assert_eq!(parse_line("[FLog::Network] Time to disconnect replication data: 0.0123"), Some(LogEvent::Leave));
        assert_eq!(parse_line("[FLog::SingleSurfaceApp] leaveUGCGameInternal"), Some(LogEvent::Leave));
        assert_eq!(parse_line("[FLog::Graphics] something else"), None);
    }

    #[test]
    fn replay_state() {
        let ev = vec![
            LogEvent::Join { place_id: 1, universe_id: None },
            LogEvent::Universe { place_id: Some(1), universe_id: 10 },
            LogEvent::Leave,
            LogEvent::Join { place_id: 2, universe_id: None },
        ];
        assert_eq!(final_state(&ev), Some((2, None)));
        assert_eq!(final_state(&ev[..3]), None);
    }

    #[test]
    fn tail_follows_appends() {
        let dir = std::env::temp_dir().join(format!("pbt-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("sober_1.log");
        std::fs::write(&f, "[FLog::Output] ! Joining game 'x' place 42 at 1.2.3.4\n").unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut t = LogTail::new(vec![dir.clone()], tx);
        assert_eq!(t.init_replay(), Some((42, None)));
        use std::io::Write;
        let mut h = std::fs::OpenOptions::new().append(true).open(&f).unwrap();
        write!(h, "[FLog::SingleSurfaceApp] leaveUG").unwrap();
        assert!(t.poll().is_empty()); // partial line buffered
        writeln!(h, "CGameInternal").unwrap();
        assert_eq!(t.poll(), vec![LogEvent::Leave]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
