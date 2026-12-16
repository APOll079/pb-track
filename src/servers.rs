//! Which server or match a running game is on.
//!
//! Three probes, tried in this order for a game:
//! 1. **Minecraft** (`native:minecraft`): the client's `logs/latest.log`, found
//!    through `/proc/<pid>/cwd`. Join and leave lines are parsed incrementally.
//! 2. **Source / GoldSrc games**: `console.log` / `qconsole.log` (written with
//!    `-condebug`), plus a `+connect <addr>` launch argument as a first hint.
//! 3. **Any other game**: the game's own connected TCP/UDP sockets. A remote
//!    endpoint that stays up for a while is taken as the game server, after
//!    filtering loopback, broadcast/multicast, DNS and HTTP(S).
//!
//! Every parser here is pure (text in, events out) so it can be tested. The
//! name lookups (reverse DNS, Steam A2S_INFO) block and must run off the
//! daemon's thread.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const MC_DEFAULT_PORT: u16 = 25565;
/// Never game traffic: DNS, HTTP(S), DNS-over-TLS, NTP, mDNS, SSDP.
pub const NON_GAME_PORTS: &[u16] = &[0, 53, 80, 443, 853, 123, 5353, 1900];

/// The server a game is on right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    /// Stable identity within the game, lowercased (host[:port], ip:port, map:<name>).
    pub id: String,
    /// What to show after the game's name.
    pub label: String,
    /// "minecraft", "source" or "socket".
    pub kind: &'static str,
    /// Remote endpoint, when known (used for name lookups).
    pub addr: Option<SocketAddr>,
}

// ------------------------------------------------------------------ Minecraft

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McEvent {
    /// Joined a multiplayer server (`realm`: through Minecraft Realms).
    Join { host: String, port: u16, realm: bool },
    /// A singleplayer world opened (the integrated server); the name once known.
    World(Option<String>),
    Leave,
}

/// One line of a Minecraft client log. Works for the vanilla/Fabric/Quilt
/// layout (`[12:00:01] [Render thread/INFO]: Connecting to host, 25565`) and the
/// Forge/NeoForge one (`[14Dec2026 12:00:01.123] [Render thread/INFO]
/// [net.minecraft.client.gui.screens.ConnectScreen/]: Connecting to host, 25565`).
pub fn mc_line(line: &str) -> Option<McEvent> {
    // Player chat is logged too, and could contain anything.
    if line.contains("[CHAT]") || line.contains("[System] [CHAT]") {
        return None;
    }
    if let Some(i) = line.find("]: Connecting to ") {
        let rest = line[i + "]: Connecting to ".len()..].trim();
        // "host, port" with a numeric port; "Connecting to Essential Connection
        // Manager..." and similar mod lines have none.
        let (host, port) = rest.rsplit_once(',')?;
        let port: u16 = port.trim().parse().ok()?;
        let host = host.trim();
        if host.is_empty() || host.contains(' ') || host.len() > 253 {
            return None;
        }
        // Realms joins are logged from the "Realms-connect-task" thread.
        let realm = line[..i].to_ascii_lowercase().contains("realms");
        return Some(McEvent::Join { host: host.to_string(), port, realm });
    }
    // The integrated server: `Preparing level "New World"` names the world folder.
    if let Some(i) = line.find("]: Preparing level \"") {
        let rest = &line[i + "]: Preparing level \"".len()..];
        let name = rest.rsplit_once('"').map(|(n, _)| n).unwrap_or(rest).trim();
        if !name.is_empty() && name.len() <= 128 {
            return Some(McEvent::World(Some(name.to_string())));
        }
    }
    if line.contains("]: Starting integrated minecraft server") {
        return Some(McEvent::World(None));
    }
    const LEAVE: &[&str] = &[
        "]: Stopping!",
        "]: Lost connection",
        "]: Client disconnected",
        "]: Stopping singleplayer server",
        "]: Stopping server",
    ];
    if LEAVE.iter().any(|m| line.contains(m)) {
        return Some(McEvent::Leave);
    }
    // "]: Disconnecting" from the game itself; mods log things like
    // "[voicechat] Disconnecting voicechat" that say nothing about the server.
    if let Some(i) = line.find("]: Disconnecting") {
        let rest = &line[i + 3..];
        if !line.to_ascii_lowercase().contains("voicechat") && !rest.starts_with('[') {
            return Some(McEvent::Leave);
        }
    }
    None
}

pub fn mc_server(host: &str, port: u16) -> ServerInfo {
    let host_l = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let (id, label) = if port == MC_DEFAULT_PORT {
        (host_l.clone(), host_l.clone())
    } else {
        (format!("{host_l}:{port}"), format!("{host_l}:{port}"))
    };
    let addr = host_l.parse::<IpAddr>().ok().map(|ip| SocketAddr::new(ip, port));
    ServerInfo { id, label, kind: "minecraft", addr }
}

/// A singleplayer world (its save folder name), or one not named yet.
pub fn mc_world(name: Option<&str>) -> ServerInfo {
    match name {
        Some(n) => ServerInfo { id: format!("world:{}", n.to_lowercase()), label: n.to_string(), kind: "world", addr: None },
        None => ServerInfo { id: "world:".into(), label: "Singleplayer world".into(), kind: "world", addr: None },
    }
}

/// Minecraft Realms. The address changes between joins, so all Realms time is
/// kept under one entry; no lookups are sent to it.
pub fn mc_realm() -> ServerInfo {
    ServerInfo { id: "realm".into(), label: "Minecraft Realm".into(), kind: "realm", addr: None }
}

/// The Minecraft host[:port] behind a "mc:" server key, for a status ping.
pub fn mc_status_target(info: &ServerInfo) -> Option<(String, u16)> {
    if info.kind != "minecraft" {
        return None;
    }
    let (h, p) = match info.id.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => (h.to_string(), p.parse().ok()?),
        _ => (info.id.clone(), MC_DEFAULT_PORT),
    };
    Some((h, p))
}

/// Fold log lines into the current server (None = menus).
pub fn mc_apply(cur: &mut Option<ServerInfo>, text: &str) {
    for line in text.lines() {
        match mc_line(line) {
            Some(McEvent::Join { host, port, realm }) => *cur = Some(if realm { mc_realm() } else { mc_server(&host, port) }),
            Some(McEvent::World(Some(n))) => *cur = Some(mc_world(Some(&n))),
            // Already in a named world: the "Starting" line adds nothing.
            Some(McEvent::World(None)) => {
                if cur.as_ref().is_none_or(|c| c.kind != "world") {
                    *cur = Some(mc_world(None));
                }
            }
            Some(McEvent::Leave) => *cur = None,
            None => {}
        }
    }
}

// ------------------------------------------------------------------ Minecraft server status (MOTD)

/// What a Minecraft server says about itself in the server list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McStatus {
    pub motd: Option<String>,
    pub version: Option<String>,
    pub players: Option<String>,
}

fn put_varint(out: &mut Vec<u8>, v: i32) {
    let mut u = v as u32;
    loop {
        if u & !0x7f == 0 {
            out.push(u as u8);
            return;
        }
        out.push((u as u8 & 0x7f) | 0x80);
        u >>= 7;
    }
}

fn read_varint(r: &mut impl Read) -> Option<i32> {
    let mut v: u32 = 0;
    for i in 0..5 {
        let mut b = [0u8; 1];
        r.read_exact(&mut b).ok()?;
        v |= ((b[0] & 0x7f) as u32) << (7 * i);
        if b[0] & 0x80 == 0 {
            return Some(v as i32);
        }
    }
    None
}

/// Handshake (next state: status) followed by a status request.
pub fn mc_status_request(host: &str, port: u16) -> Vec<u8> {
    let mut body = Vec::new();
    put_varint(&mut body, 0x00); // handshake
    put_varint(&mut body, -1); // protocol: "any" for a status ping
    put_varint(&mut body, host.len() as i32);
    body.extend_from_slice(host.as_bytes());
    body.extend_from_slice(&port.to_be_bytes());
    put_varint(&mut body, 1); // next state: status
    let mut out = Vec::new();
    put_varint(&mut out, body.len() as i32);
    out.extend(body);
    out.extend_from_slice(&[0x01, 0x00]); // status request
    out
}

/// Flatten a chat component (string, {"text", "extra"} or a list) to plain text.
fn chat_text(v: &serde_json::Value, out: &mut String) {
    match v {
        serde_json::Value::String(s) => out.push_str(s),
        serde_json::Value::Array(a) => a.iter().for_each(|x| chat_text(x, out)),
        serde_json::Value::Object(o) => {
            if let Some(t) = o.get("text") {
                chat_text(t, out);
            }
            if let Some(e) = o.get("extra") {
                chat_text(e, out);
            }
        }
        _ => {}
    }
}

/// Legacy `§x` formatting codes out; lines trimmed and joined with " · ".
pub fn clean_motd(s: &str) -> String {
    let mut plain = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '§' {
            it.next();
        } else if !c.is_control() || c == '\n' {
            plain.push(c);
        }
    }
    let lines: Vec<String> = plain.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|l| !l.is_empty()).collect();
    let joined = lines.join(" · ");
    joined.chars().take(200).collect()
}

/// The JSON status response of a server list ping.
pub fn parse_mc_status(json: &str) -> Option<McStatus> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let mut raw = String::new();
    if let Some(d) = v.get("description") {
        chat_text(d, &mut raw);
    }
    let motd = Some(clean_motd(&raw)).filter(|m| !m.is_empty());
    let version = v.pointer("/version/name").and_then(|x| x.as_str()).map(clean_motd).filter(|s| !s.is_empty());
    let players = match (v.pointer("/players/online").and_then(|x| x.as_i64()), v.pointer("/players/max").and_then(|x| x.as_i64())) {
        (Some(o), Some(m)) => Some(format!("{o}/{m}")),
        _ => None,
    };
    Some(McStatus { motd, version, players })
}

/// Ask a Minecraft server for its status (the server list ping). Blocking: run
/// it off the daemon's thread. Only the host and port are sent.
pub fn mc_status(host: &str, port: u16, timeout: Duration) -> Option<McStatus> {
    use std::io::Write;
    use std::net::{TcpStream, ToSocketAddrs};
    let addr = (host, port).to_socket_addrs().ok()?.next()?;
    let mut s = TcpStream::connect_timeout(&addr, timeout).ok()?;
    s.set_read_timeout(Some(timeout)).ok()?;
    s.set_write_timeout(Some(timeout)).ok()?;
    s.write_all(&mc_status_request(host, port)).ok()?;
    let len = read_varint(&mut s)?;
    if !(1..=1 << 20).contains(&len) {
        return None;
    }
    let mut pkt = vec![0u8; len as usize];
    s.read_exact(&mut pkt).ok()?;
    let mut r = &pkt[..];
    if read_varint(&mut r)? != 0 {
        return None;
    }
    let n = read_varint(&mut r)?;
    if n < 0 || n as usize > r.len() {
        return None;
    }
    parse_mc_status(std::str::from_utf8(&r[..n as usize]).ok()?)
}

// ------------------------------------------------------------------ Minecraft instance content

/// "sodium-fabric-0.5.11+mc1.21" → "Sodium"; "Xaeros_Minimap_24.2.0_Fabric_1.20.4" → "Xaeros Minimap".
pub fn mod_name(file_stem: &str) -> String {
    const LOADERS: &[&str] = &["fabric", "forge", "neoforge", "quilt", "mc", "mod"];
    let toks: Vec<&str> = file_stem.split(['-', '_', '+', ' ']).filter(|t| !t.is_empty()).collect();
    let mut keep: Vec<String> = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        let l = t.to_ascii_lowercase();
        let versiony = l.starts_with(|c: char| c.is_ascii_digit())
            || (l.starts_with('v') && l[1..].starts_with(|c: char| c.is_ascii_digit()))
            || (l.starts_with("mc") && l[2..].starts_with(|c: char| c.is_ascii_digit()))
            || (i > 0 && LOADERS.contains(&l.as_str()));
        if versiony {
            break;
        }
        keep.push(match l.as_str() {
            "api" | "ui" | "hud" | "fps" | "lib" => l.to_uppercase(),
            _ => {
                let mut c = t.chars();
                c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
            }
        });
    }
    if keep.is_empty() {
        file_stem.to_string()
    } else {
        keep.join(" ")
    }
}

fn pack_name(entry: &str) -> Option<String> {
    let e = entry.trim().trim_matches('"');
    let n = e.strip_prefix("file/")?;
    let n = n.strip_suffix(".zip").unwrap_or(n).trim();
    (!n.is_empty()).then(|| n.to_string())
}

/// Enabled resource packs from options.txt (`resourcePacks:["vanilla","file/Faithful.zip"]`).
/// Built-in packs (vanilla, mod resources) are left out.
pub fn resource_packs(options_txt: &str) -> Vec<String> {
    let Some(line) = options_txt.lines().find(|l| l.starts_with("resourcePacks:")) else { return vec![] };
    let list = &line["resourcePacks:".len()..];
    match serde_json::from_str::<Vec<String>>(list) {
        Ok(v) => v.iter().filter_map(|e| pack_name(e)).collect(),
        Err(_) => list.trim_matches(['[', ']']).split(',').filter_map(pack_name).collect(),
    }
}

/// The shader pack in use (Iris `config/iris.properties`, OptiFine `optionsshaders.txt`).
pub fn shader_pack(iris: Option<&str>, optifine: Option<&str>) -> Option<String> {
    let get = |text: &str, key: &str| {
        text.lines().find_map(|l| l.strip_prefix(key).map(|v| v.trim().replace("\\:", ":").replace("\\ ", " ")))
    };
    let clean = |v: String| {
        let v = v.strip_suffix(".zip").map(str::to_string).unwrap_or(v);
        (!v.is_empty() && v != "OFF" && v != "(internal)").then_some(v)
    };
    if let Some(t) = iris {
        let on = get(t, "enableShaders=").is_none_or(|v| v == "true");
        if on {
            if let Some(v) = get(t, "shaderPack=").and_then(clean) {
                return Some(v);
            }
        }
    }
    optifine.and_then(|t| get(t, "shaderPack=")).and_then(clean)
}

/// Mods, resource packs and the shader pack of a Minecraft instance folder.
pub fn mc_content(dir: &Path) -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = Vec::new();
    let mut seen = HashSet::new();
    if let Ok(rd) = std::fs::read_dir(dir.join("mods")) {
        let mut names: Vec<String> = rd
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                (p.extension().and_then(|x| x.to_str()) == Some("jar")).then(|| p.file_stem()?.to_str().map(mod_name))?
            })
            .collect();
        names.sort();
        for n in names.into_iter().take(1000) {
            if seen.insert(("mod", n.to_lowercase())) {
                out.push(("mod", n));
            }
        }
    }
    if let Ok(t) = std::fs::read_to_string(dir.join("options.txt")) {
        for n in resource_packs(&t) {
            if seen.insert(("resourcepack", n.to_lowercase())) {
                out.push(("resourcepack", n));
            }
        }
    }
    let iris = std::fs::read_to_string(dir.join("config").join("iris.properties")).ok();
    let of = std::fs::read_to_string(dir.join("optionsshaders.txt")).ok();
    if let Some(n) = shader_pack(iris.as_deref(), of.as_deref()) {
        out.push(("shader", n));
    }
    out
}

/// Instance / profile folder name (Modrinth and Prism name it after the profile).
pub fn instance_name(dir: &Path) -> Option<String> {
    let mut d = dir;
    // Prism: <instance>/.minecraft or <instance>/minecraft.
    if matches!(d.file_name().and_then(|n| n.to_str()), Some(".minecraft" | "minecraft")) {
        d = d.parent()?;
    }
    let n = d.file_name()?.to_str()?;
    (!n.starts_with('.') && !n.is_empty()).then(|| n.to_string())
}

// ------------------------------------------------------------------ Source / GoldSrc

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SrcEvent {
    Connected(String),
    Map(String),
    Leave,
}

fn unquote(s: &str) -> &str {
    s.trim().trim_matches(|c| c == '"' || c == '\'').trim()
}

/// One console line from a Source or GoldSrc game.
pub fn source_line(line: &str) -> Option<SrcEvent> {
    let l = line.trim();
    if let Some(i) = l.find("Connected to ") {
        let tok = unquote(l[i + "Connected to ".len()..].split_whitespace().next().unwrap_or(""));
        if !tok.is_empty() && tok.len() < 100 {
            return Some(SrcEvent::Connected(tok.to_string()));
        }
    }
    if let Some(i) = l.find("Map: ") {
        // "Map: de_dust2" (status / connect banner); not "Map: changing..." chatter.
        let tok = unquote(l[i + 5..].split_whitespace().next().unwrap_or(""));
        if !tok.is_empty() && tok.len() < 64 && tok.chars().all(|c| c.is_ascii_alphanumeric() || "_-./".contains(c)) {
            return Some(SrcEvent::Map(tok.trim_end_matches(".bsp").to_string()));
        }
    }
    const LEAVE: &[&str] = &["Disconnect: ", "Disconnecting from server", "Disconnected from server", "Dropped from server", "Server shutting down"];
    if LEAVE.iter().any(|m| l.contains(m)) {
        return Some(SrcEvent::Leave);
    }
    None
}

/// What a Source game's console has told us so far.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SrcState {
    pub addr: Option<String>,
    pub map: Option<String>,
}

impl SrcState {
    pub fn apply(&mut self, text: &str) {
        for line in text.lines() {
            match source_line(line) {
                Some(SrcEvent::Connected(a)) => {
                    self.addr = Some(a);
                    self.map = None;
                }
                Some(SrcEvent::Map(m)) => self.map = Some(m),
                Some(SrcEvent::Leave) => *self = SrcState::default(),
                None => {}
            }
        }
    }

    /// A remote server by address; a local (listen) server by its map.
    pub fn server(&self) -> Option<ServerInfo> {
        let a = self.addr.as_deref()?;
        let local = a == "loopback" || a.starts_with("localhost") || a.starts_with("127.");
        if local {
            let m = self.map.as_deref()?;
            return Some(ServerInfo { id: format!("map:{}", m.to_ascii_lowercase()), label: format!("{m} (local)"), kind: "source", addr: None });
        }
        let addr = a.parse::<SocketAddr>().ok();
        if let Some(sa) = addr {
            if !is_game_endpoint(&sa, &[]) {
                return None;
            }
        }
        let label = match &self.map {
            Some(m) => format!("{a} · {m}"),
            None => a.to_string(),
        };
        Some(ServerInfo { id: a.to_ascii_lowercase(), label, kind: "source", addr })
    }
}

/// The console log a Source/GoldSrc game writes with -condebug, searched a few
/// levels below the game's Steam library directory (e.g. `tf/console.log`,
/// `game/csgo/console.log`, `qconsole.log`). Only files written since `since`.
pub fn find_console_log(exe_path: &str, since: i64) -> Option<PathBuf> {
    let norm = exe_path.replace('\\', "/");
    let lower = norm.to_ascii_lowercase();
    let i = lower.find("/steamapps/common/")?;
    let rest = &norm[i + "/steamapps/common/".len()..];
    let dir = rest.split('/').next().filter(|d| !d.is_empty())?;
    let root = PathBuf::from(&norm[..i + "/steamapps/common/".len()]).join(dir);
    let mut best: Option<(i64, PathBuf)> = None;
    walk_console(&root, 0, since, &mut best);
    best.map(|b| b.1)
}

fn walk_console(dir: &Path, depth: usize, since: i64, best: &mut Option<(i64, PathBuf)>) {
    if depth > 3 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten().take(400) {
        let p = e.path();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            // Skip the big asset trees.
            if !matches!(n.as_str(), "maps" | "materials" | "models" | "sound" | "resource" | "bin" | "download" | "custom") {
                walk_console(&p, depth + 1, since, best);
            }
        } else if ft.is_file() {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            if n == "console.log" || n == "qconsole.log" {
                let mt = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
                let mt = mt.map(|d| d.as_secs() as i64).unwrap_or(0);
                if mt >= since && best.as_ref().is_none_or(|b| mt > b.0) {
                    *best = Some((mt, p));
                }
            }
        }
    }
}

// ------------------------------------------------------------------ log tailing

/// Incremental reader for a log that grows (and is replaced on the next launch).
#[derive(Debug, Default)]
pub struct LogFollow {
    pub path: Option<PathBuf>,
    ino: u64,
    off: u64,
    partial: String,
}

impl LogFollow {
    /// New complete lines since the last call. `replay` reads an unseen file
    /// from its start (at most the last 4 MiB); otherwise reading starts at its end.
    pub fn read(&mut self, path: &Path, replay: bool) -> Option<String> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).ok()?;
        let fresh = self.path.as_deref() != Some(path) || meta.ino() != self.ino || meta.len() < self.off;
        if fresh {
            self.path = Some(path.to_path_buf());
            self.ino = meta.ino();
            self.partial.clear();
            self.off = if replay { meta.len().saturating_sub(4 << 20) } else { meta.len() };
        }
        if meta.len() == self.off {
            return Some(String::new());
        }
        let mut f = std::fs::File::open(path).ok()?;
        f.seek(SeekFrom::Start(self.off)).ok()?;
        let mut buf = Vec::new();
        f.take((meta.len() - self.off).min(8 << 20)).read_to_end(&mut buf).ok()?;
        self.off += buf.len() as u64;
        let mut text = std::mem::take(&mut self.partial);
        text.push_str(&String::from_utf8_lossy(&buf));
        match text.rfind('\n') {
            Some(i) => {
                self.partial = text[i + 1..].to_string();
                text.truncate(i + 1);
                Some(text)
            }
            None => {
                self.partial = text;
                Some(String::new())
            }
        }
    }
}

/// The game directory (cwd) of a Minecraft JVM.
pub fn mc_instance_dir(pid: u32) -> Option<PathBuf> {
    let cwd = std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
    ["options.txt", "logs", "mods"].iter().any(|f| cwd.join(f).exists()).then_some(cwd)
}

/// `<cwd>/logs/latest.log` of a Minecraft JVM.
pub fn mc_log_path(pid: u32) -> Option<PathBuf> {
    let cwd = std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
    let p = cwd.join("logs").join("latest.log");
    p.is_file().then_some(p)
}

// ------------------------------------------------------------------ sockets

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Proto {
    Udp,
    Tcp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sock {
    pub proto: Proto,
    pub local: SocketAddr,
    pub remote: SocketAddr,
    /// Kernel socket state (1 = established / connected).
    pub state: u8,
    pub inode: u64,
}

fn hex_v4(h: &str) -> Option<Ipv4Addr> {
    let n = u32::from_str_radix(h, 16).ok()?;
    // /proc prints the address as a host-order (little-endian) u32.
    Some(Ipv4Addr::from(n.to_le_bytes()))
}

fn hex_v6(h: &str) -> Option<Ipv6Addr> {
    if h.len() != 32 {
        return None;
    }
    let mut b = [0u8; 16];
    for w in 0..4 {
        let n = u32::from_str_radix(&h[w * 8..w * 8 + 8], 16).ok()?;
        b[w * 4..w * 4 + 4].copy_from_slice(&n.to_le_bytes());
    }
    Some(Ipv6Addr::from(b))
}

fn hex_addr(s: &str) -> Option<SocketAddr> {
    let (a, p) = s.split_once(':')?;
    let port = u16::from_str_radix(p, 16).ok()?;
    let ip = if a.len() == 8 { IpAddr::V4(hex_v4(a)?) } else { IpAddr::V6(hex_v6(a)?) };
    // IPv4-mapped IPv6 (::ffff:a.b.c.d) reads as plain IPv4.
    let ip = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(v6)),
        v4 => v4,
    };
    Some(SocketAddr::new(ip, port))
}

/// Parse `/proc/<pid>/net/{tcp,udp,tcp6,udp6}`.
pub fn parse_proc_net(text: &str, proto: Proto) -> Vec<Sock> {
    let mut out = Vec::new();
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 10 {
            continue;
        }
        let (Some(local), Some(remote)) = (hex_addr(f[1]), hex_addr(f[2])) else { continue };
        let Ok(state) = u8::from_str_radix(f[3], 16) else { continue };
        let Ok(inode) = f[9].parse::<u64>() else { continue };
        out.push(Sock { proto, local, remote, state, inode });
    }
    out
}

/// A remote address that could be a game server.
pub fn is_game_endpoint(remote: &SocketAddr, ignore_ports: &[u16]) -> bool {
    let port = remote.port();
    if NON_GAME_PORTS.contains(&port) || ignore_ports.contains(&port) {
        return false;
    }
    match remote.ip() {
        IpAddr::V4(ip) => {
            let o = ip.octets();
            !(ip.is_loopback() || ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast() || ip.is_link_local()
                // Directed LAN broadcast (x.x.x.255 on a private network).
                || (ip.is_private() && o[3] == 255))
        }
        IpAddr::V6(ip) => {
            let seg = ip.segments();
            !(ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || (seg[0] & 0xffc0) == 0xfe80)
        }
    }
}

/// Socket inodes held open by these processes.
pub fn socket_inodes(pids: &[u32]) -> HashSet<u64> {
    let mut out = HashSet::new();
    for pid in pids {
        let Ok(rd) = std::fs::read_dir(format!("/proc/{pid}/fd")) else { continue };
        for e in rd.flatten() {
            if let Ok(t) = std::fs::read_link(e.path()) {
                let t = t.to_string_lossy();
                if let Some(n) = t.strip_prefix("socket:[").and_then(|r| r.strip_suffix(']')) {
                    if let Ok(n) = n.parse() {
                        out.insert(n);
                    }
                }
            }
        }
    }
    out
}

/// Connected remote endpoints of these processes that could be a game server.
/// `/proc/<pid>/net/*` lists the whole network namespace, so sockets are
/// matched to the game through the inodes of its own file descriptors.
pub fn game_endpoints(pids: &[u32], ignore_ports: &[u16]) -> Vec<(Proto, SocketAddr)> {
    let Some(&pid) = pids.first() else { return Vec::new() };
    let inodes = socket_inodes(pids);
    if inodes.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (file, proto) in [("udp", Proto::Udp), ("udp6", Proto::Udp), ("tcp", Proto::Tcp), ("tcp6", Proto::Tcp)] {
        let Ok(text) = std::fs::read_to_string(format!("/proc/{pid}/net/{file}")) else { continue };
        for s in parse_proc_net(&text, proto) {
            if s.state == 1 && inodes.contains(&s.inode) && is_game_endpoint(&s.remote, ignore_ports) && !out.contains(&(proto, s.remote)) {
                out.push((proto, s.remote));
            }
        }
    }
    out
}

/// Picks one sustained endpoint out of a game's sockets, tick after tick.
#[derive(Debug, Default)]
pub struct SocketTracker {
    /// endpoint → (protocol, first seen, last seen)
    seen: HashMap<SocketAddr, (Proto, i64, i64)>,
    pub current: Option<SocketAddr>,
}

impl SocketTracker {
    /// `min_secs`: how long an endpoint must stay up before it counts;
    /// `grace`: how long it may vanish before the server is considered left.
    pub fn update(&mut self, now: i64, endpoints: &[(Proto, SocketAddr)], min_secs: i64, grace: i64) -> Option<SocketAddr> {
        for (p, a) in endpoints {
            let e = self.seen.entry(*a).or_insert((*p, now, now));
            e.2 = now;
        }
        self.seen.retain(|_, v| now - v.2 <= grace);
        if let Some(c) = self.current {
            if self.seen.contains_key(&c) {
                return Some(c);
            }
            self.current = None;
        }
        let present: HashSet<&SocketAddr> = endpoints.iter().map(|(_, a)| a).collect();
        self.current = self
            .seen
            .iter()
            .filter(|(a, v)| present.contains(a) && now - v.1 >= min_secs)
            // Games talk to their servers over UDP far more often than TCP;
            // then the endpoint that has been up the longest.
            .min_by_key(|(a, v)| (v.0, v.1, a.to_string()))
            .map(|(a, _)| *a);
        self.current
    }
}

pub fn socket_server(addr: SocketAddr) -> ServerInfo {
    ServerInfo { id: addr.to_string(), label: addr.to_string(), kind: "socket", addr: Some(addr) }
}

// ------------------------------------------------------------------ names (blocking)

/// Reverse DNS for an address (PTR), or None.
pub fn reverse_dns(ip: IpAddr) -> Option<String> {
    let sa: SocketAddr = SocketAddr::new(ip, 0);
    let (storage, len) = to_sockaddr(&sa);
    let mut host = [0 as libc::c_char; 1025];
    // SAFETY: storage/len describe a valid sockaddr; host is a writable buffer.
    let r = unsafe {
        libc::getnameinfo(
            &storage as *const libc::sockaddr_storage as *const libc::sockaddr,
            len,
            host.as_mut_ptr(),
            host.len() as libc::socklen_t,
            std::ptr::null_mut(),
            0,
            libc::NI_NAMEREQD,
        )
    };
    if r != 0 {
        return None;
    }
    // SAFETY: getnameinfo wrote a NUL-terminated string into host.
    let s = unsafe { std::ffi::CStr::from_ptr(host.as_ptr()) }.to_string_lossy().trim_end_matches('.').to_string();
    (!s.is_empty() && s.parse::<IpAddr>().is_err()).then_some(s)
}

fn to_sockaddr(sa: &SocketAddr) -> (libc::sockaddr_storage, libc::socklen_t) {
    // SAFETY: all-zero is a valid sockaddr_storage.
    let mut st: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let len = match sa {
        SocketAddr::V4(a) => {
            let sin = libc::sockaddr_in {
                sin_family: libc::AF_INET as libc::sa_family_t,
                sin_port: a.port().to_be(),
                sin_addr: libc::in_addr { s_addr: u32::from_ne_bytes(a.ip().octets()) },
                sin_zero: [0; 8],
            };
            // SAFETY: sockaddr_in fits in sockaddr_storage.
            unsafe { std::ptr::write(&mut st as *mut _ as *mut libc::sockaddr_in, sin) };
            std::mem::size_of::<libc::sockaddr_in>()
        }
        SocketAddr::V6(a) => {
            let sin6 = libc::sockaddr_in6 {
                sin6_family: libc::AF_INET6 as libc::sa_family_t,
                sin6_port: a.port().to_be(),
                sin6_flowinfo: 0,
                sin6_addr: libc::in6_addr { s6_addr: a.ip().octets() },
                sin6_scope_id: 0,
            };
            // SAFETY: sockaddr_in6 fits in sockaddr_storage.
            unsafe { std::ptr::write(&mut st as *mut _ as *mut libc::sockaddr_in6, sin6) };
            std::mem::size_of::<libc::sockaddr_in6>()
        }
    };
    (st, len as libc::socklen_t)
}

const A2S_INFO: &[u8] = b"\xFF\xFF\xFF\xFFTSource Engine Query\0";

/// Server name from a Steam A2S_INFO reply (Source `I` or GoldSrc `m`).
pub fn parse_a2s_info(buf: &[u8]) -> Option<String> {
    let b = buf.strip_prefix(b"\xFF\xFF\xFF\xFF")?;
    let cstr = |s: &[u8]| -> Option<(String, usize)> {
        let n = s.iter().position(|c| *c == 0)?;
        Some((String::from_utf8_lossy(&s[..n]).trim().to_string(), n + 1))
    };
    let name = match b.first()? {
        b'I' => cstr(b.get(2..)?)?.0,
        b'm' => {
            let (_, n) = cstr(b.get(1..)?)?;
            cstr(b.get(1 + n..)?)?.0
        }
        _ => return None,
    };
    let name: String = name.chars().filter(|c| !c.is_control()).take(80).collect();
    (!name.is_empty()).then_some(name)
}

/// Ask a game server for its name (one small UDP exchange, short timeout).
pub fn a2s_name(addr: SocketAddr) -> Option<String> {
    let bind: SocketAddr = if addr.is_ipv4() { "0.0.0.0:0".parse().ok()? } else { "[::]:0".parse().ok()? };
    let s = UdpSocket::bind(bind).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(1200))).ok()?;
    s.connect(addr).ok()?;
    s.send(A2S_INFO).ok()?;
    let mut buf = [0u8; 1400];
    for _ in 0..2 {
        let n = s.recv(&mut buf).ok()?;
        let r = &buf[..n];
        // Challenge: repeat the query with the 4 challenge bytes appended.
        if r.len() >= 9 && r.starts_with(b"\xFF\xFF\xFF\xFFA") {
            let mut q = A2S_INFO.to_vec();
            q.extend_from_slice(&r[5..9]);
            s.send(&q).ok()?;
            continue;
        }
        return parse_a2s_info(r);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minecraft_log_lines() {
        // Fabric / vanilla layout.
        let fabric = "[18:01:02] [Render thread/INFO]: Connecting to Play.Example.org, 25565";
        assert_eq!(mc_line(fabric), Some(McEvent::Join { host: "Play.Example.org".into(), port: 25565, realm: false }));
        // NeoForge layout.
        let neo = "[14Dec2026 18:01:02.345] [Render thread/INFO] [net.minecraft.client.gui.screens.ConnectScreen/]: Connecting to mc.example.net, 25570";
        assert_eq!(mc_line(neo), Some(McEvent::Join { host: "mc.example.net".into(), port: 25570, realm: false }));
        // Not joins: a mod's connection manager, chat.
        assert_eq!(mc_line("[18:00:00] [Essential/INFO]: Connecting to Essential Connection Manager..."), None);
        assert_eq!(mc_line("[18:05:00] [Render thread/INFO]: [System] [CHAT] <Bob> ]: Connecting to evil, 1"), None);
        // Leaves.
        for l in [
            "[18:30:00] [Render thread/INFO]: Stopping!",
            "[18:30:00] [Render thread/INFO]: Lost connection to server",
            "[18:30:00] [Render thread/INFO]: Disconnecting from server",
            "[18:40:00] [Server thread/INFO]: Stopping singleplayer server as player logged out",
        ] {
            assert_eq!(mc_line(l), Some(McEvent::Leave), "{l}");
        }
        // Simple Voice Chat's own disconnects don't end the server session.
        assert_eq!(mc_line("[18:10:00] [Render thread/INFO]: [voicechat] Disconnecting voicechat"), None);
        assert_eq!(mc_line("[14Dec2026 18:10:00.000] [VoiceChatClientThread/INFO] [voicechat/]: Disconnecting voicechat"), None);

        let mut cur = None;
        mc_apply(&mut cur, &format!("{fabric}\n[18:10:00] [Render thread/INFO]: [voicechat] Disconnecting voicechat\n"));
        let s = cur.clone().unwrap();
        assert_eq!((s.id.as_str(), s.label.as_str()), ("play.example.org", "play.example.org"));
        mc_apply(&mut cur, neo);
        assert_eq!(cur.as_ref().unwrap().label, "mc.example.net:25570");
        mc_apply(&mut cur, "[18:30:00] [Render thread/INFO]: Stopping!");
        assert_eq!(cur, None);
        assert_eq!(mc_server("203.0.113.9", 25565).addr, Some("203.0.113.9:25565".parse().unwrap()));
    }

    #[test]
    fn minecraft_worlds_and_realms() {
        let mut cur = None;
        mc_apply(&mut cur, "[19:00:00] [Server thread/INFO]: Starting integrated minecraft server version 1.21.1\n");
        assert_eq!(cur.as_ref().unwrap().label, "Singleplayer world");
        mc_apply(&mut cur, "[19:00:01] [Server thread/INFO]: Preparing level \"Survival Island\"\n[19:00:02] [Server thread/INFO]: Starting integrated minecraft server version 1.21.1\n");
        let w = cur.clone().unwrap();
        assert_eq!((w.id.as_str(), w.label.as_str(), w.kind), ("world:survival island", "Survival Island", "world"));
        mc_apply(&mut cur, "[19:30:00] [Server thread/INFO]: Stopping singleplayer server as player logged out\n");
        assert_eq!(cur, None);
        // Forge layout of the same world line.
        assert_eq!(
            mc_line("[14Dec2026 19:00:01.000] [Server thread/INFO] [net.minecraft.server.MinecraftServer/]: Preparing level \"World 2\""),
            Some(McEvent::World(Some("World 2".into())))
        );
        // Realms.
        let realm = "[20:00:00] [Realms-connect-task/INFO]: Connecting to 203.0.113.50, 25565";
        assert_eq!(mc_line(realm), Some(McEvent::Join { host: "203.0.113.50".into(), port: 25565, realm: true }));
        mc_apply(&mut cur, realm);
        assert_eq!(cur.as_ref().unwrap().kind, "realm");
        assert_eq!(cur.as_ref().unwrap().addr, None);
        // Status targets: only real servers.
        assert_eq!(mc_status_target(&mc_server("play.example.org", 25565)), Some(("play.example.org".into(), 25565)));
        assert_eq!(mc_status_target(&mc_server("mc.example.net", 25570)), Some(("mc.example.net".into(), 25570)));
        assert_eq!(mc_status_target(&mc_realm()), None);
        assert_eq!(mc_status_target(&mc_world(Some("x"))), None);
    }

    #[test]
    fn minecraft_status_ping() {
        use std::io::Write;
        let json = r#"{"version":{"name":"Paper 1.21.1","protocol":767},"players":{"max":100,"online":7},
            "description":{"text":"","extra":[{"text":"§aExample","bold":true},{"text":" Network\n"},{"text":"  §7Survival  ·  Skyblock "}]}}"#;
        assert_eq!(
            parse_mc_status(json),
            Some(McStatus { motd: Some("Example Network · Survival · Skyblock".into()), version: Some("Paper 1.21.1".into()), players: Some("7/100".into()) })
        );
        assert_eq!(parse_mc_status(r#"{"description":"§6Plain §lstring"}"#).unwrap().motd.as_deref(), Some("Plain string"));
        assert_eq!(parse_mc_status(r#"{"description":""}"#).unwrap().motd, None);
        assert_eq!(parse_mc_status("not json"), None);

        // A fake server on loopback answers one ping.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let srv = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let want = mc_status_request("127.0.0.1", port);
            let mut got = vec![0u8; want.len()];
            c.read_exact(&mut got).unwrap();
            assert_eq!(got, want);
            let body = r#"{"description":{"text":"Hello §cworld"}}"#.as_bytes();
            let mut pkt = vec![0x00];
            put_varint(&mut pkt, body.len() as i32);
            pkt.extend_from_slice(body);
            let mut out = Vec::new();
            put_varint(&mut out, pkt.len() as i32);
            out.extend(pkt);
            c.write_all(&out).unwrap();
        });
        let st = mc_status("127.0.0.1", port, Duration::from_secs(2)).unwrap();
        srv.join().unwrap();
        assert_eq!(st.motd.as_deref(), Some("Hello world"));
        // Nothing listening: no status, no hang.
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert_eq!(mc_status("127.0.0.1", closed, Duration::from_millis(500)), None);
    }

    #[test]
    fn minecraft_content() {
        assert_eq!(mod_name("sodium-fabric-0.5.11+mc1.21"), "Sodium");
        assert_eq!(mod_name("fabric-api-0.92.0+1.20.1"), "Fabric API");
        assert_eq!(mod_name("Xaeros_Minimap_24.2.0_Fabric_1.20.4"), "Xaeros Minimap");
        assert_eq!(mod_name("iris-mc1.20.1-1.6.4"), "Iris");
        assert_eq!(mod_name("modmenu-7.2.2"), "Modmenu");
        assert_eq!(mod_name("1.20.1"), "1.20.1");
        let opts = "version:3700\nresourcePacks:[\"vanilla\",\"fabric\",\"file/Faithful 32x.zip\",\"file/Fresh Animations\"]\nlang:en_us\n";
        assert_eq!(resource_packs(opts), vec!["Faithful 32x".to_string(), "Fresh Animations".to_string()]);
        assert!(resource_packs("lang:en_us").is_empty());
        assert_eq!(shader_pack(Some("enableShaders=true\nshaderPack=ComplementaryReimagined_r5.zip\n"), None).as_deref(), Some("ComplementaryReimagined_r5"));
        assert_eq!(shader_pack(Some("enableShaders=false\nshaderPack=X.zip\n"), None), None);
        assert_eq!(shader_pack(None, Some("shaderPack=OFF\n")), None);
        assert_eq!(shader_pack(None, Some("shaderPack=BSL_v8.zip\n")).as_deref(), Some("BSL_v8"));

        let dir = std::env::temp_dir().join(format!("pbt-mcc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let inst = dir.join("profiles").join("Example Pack");
        std::fs::create_dir_all(inst.join("mods")).unwrap();
        std::fs::create_dir_all(inst.join("config")).unwrap();
        std::fs::write(inst.join("mods").join("sodium-fabric-0.5.11+mc1.21.jar"), b"").unwrap();
        std::fs::write(inst.join("mods").join("lithium-fabric-0.12.jar.disabled"), b"").unwrap();
        std::fs::write(inst.join("options.txt"), opts).unwrap();
        std::fs::write(inst.join("config").join("iris.properties"), "shaderPack=BSL_v8.zip\n").unwrap();
        let got = mc_content(&inst);
        assert_eq!(
            got,
            vec![
                ("mod", "Sodium".to_string()),
                ("resourcepack", "Faithful 32x".to_string()),
                ("resourcepack", "Fresh Animations".to_string()),
                ("shader", "BSL_v8".to_string()),
            ]
        );
        assert_eq!(instance_name(&inst).as_deref(), Some("Example Pack"));
        assert_eq!(instance_name(&dir.join("x").join(".minecraft")).as_deref(), Some("x"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn source_console() {
        let mut st = SrcState::default();
        st.apply("Connected to 203.0.113.7:27015\nMap: cp_badlands\n");
        let s = st.server().unwrap();
        assert_eq!(s.id, "203.0.113.7:27015");
        assert_eq!(s.label, "203.0.113.7:27015 · cp_badlands");
        st.apply("Disconnect: Server shutting down.\n");
        assert_eq!(st.server(), None);
        // Listen server: tracked by map.
        st.apply("Connected to loopback\nMap: \"de_dust2\"\n");
        assert_eq!(st.server().unwrap().id, "map:de_dust2");
        // Loopback without a map, and a 127.x address, are not servers.
        let mut l = SrcState::default();
        l.apply("Connected to 127.0.0.1:27015\n");
        assert_eq!(l.server(), None);
        assert_eq!(source_line("Dropped from server (Kicked)"), Some(SrcEvent::Leave));
        assert_eq!(source_line("some unrelated line"), None);
    }

    #[test]
    fn proc_net_and_filters() {
        let tcp = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 11111 1\n\
   1: 0201A8C0:C350 0771CBCB:63DD 01 00000000:00000000 00:00000000 00000000  1000        0 22222 1\n\
   2: 0201A8C0:C351 0771CBCB:01BB 01 00000000:00000000 00:00000000 00000000  1000        0 33333 1\n";
        let s = parse_proc_net(tcp, Proto::Tcp);
        assert_eq!(s.len(), 3);
        assert_eq!(s[1].local, "192.168.1.2:50000".parse().unwrap());
        assert_eq!(s[1].remote, "203.203.113.7:25565".parse().unwrap());
        assert_eq!((s[1].state, s[1].inode), (1, 22222));
        let v6 = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 00000000000000000000000001000000:A000 0000000000000000FFFF00000771CBCB:6987 01 00000000:00000000 00:00000000 00000000  1000        0 44444 2\n";
        let s6 = parse_proc_net(v6, Proto::Udp);
        assert_eq!(s6[0].remote, "203.203.113.7:27015".parse().unwrap(), "IPv4-mapped reads as IPv4");
        assert_eq!(s6[0].local, "[::1]:40960".parse().unwrap());

        let ok = |a: &str| is_game_endpoint(&a.parse().unwrap(), &[]);
        assert!(ok("203.0.113.7:27015"));
        assert!(ok("192.168.1.20:25565"), "LAN servers count");
        for bad in ["127.0.0.1:25565", "203.0.113.7:443", "203.0.113.7:80", "1.1.1.1:53", "255.255.255.255:27015",
            "192.168.1.255:27015", "239.255.255.250:1900", "224.0.0.251:5353", "169.254.1.1:27015", "0.0.0.0:0",
            "[::1]:27015", "[fe80::1]:27015", "[ff02::1]:27015"] {
            assert!(!ok(bad), "{bad}");
        }
        assert!(!is_game_endpoint(&"203.0.113.7:5222".parse().unwrap(), &[5222]));
    }

    #[test]
    fn socket_tracker_needs_sustained_endpoint() {
        let srv: SocketAddr = "203.0.113.7:27015".parse().unwrap();
        let tcp: SocketAddr = "203.0.113.8:6000".parse().unwrap();
        let mut t = SocketTracker::default();
        assert_eq!(t.update(0, &[(Proto::Tcp, tcp), (Proto::Udp, srv)], 20, 10), None);
        assert_eq!(t.update(10, &[(Proto::Tcp, tcp), (Proto::Udp, srv)], 20, 10), None);
        // Both sustained: UDP wins.
        assert_eq!(t.update(20, &[(Proto::Tcp, tcp), (Proto::Udp, srv)], 20, 10), Some(srv));
        // Short gaps are tolerated, then the server is left.
        assert_eq!(t.update(25, &[(Proto::Tcp, tcp)], 20, 10), Some(srv));
        assert_eq!(t.update(40, &[(Proto::Tcp, tcp)], 20, 10), Some(tcp));
        assert_eq!(t.update(60, &[], 20, 10), None);
        // A brief telemetry blip never becomes a server.
        assert_eq!(t.update(61, &[(Proto::Udp, srv)], 20, 10), None);
        assert_eq!(t.update(62, &[], 20, 10), None);
    }

    #[test]
    fn a2s_replies() {
        let mut src = b"\xFF\xFF\xFF\xFFI\x11My Test Server\0cp_badlands\0".to_vec();
        src.extend_from_slice(b"tf\0Team Fortress\0");
        assert_eq!(parse_a2s_info(&src).as_deref(), Some("My Test Server"));
        let gold = b"\xFF\xFF\xFF\xFFm203.0.113.7:27015\0Old Server\0crossfire\0";
        assert_eq!(parse_a2s_info(gold).as_deref(), Some("Old Server"));
        assert_eq!(parse_a2s_info(b"\xFF\xFF\xFF\xFFA1234"), None);
        assert_eq!(parse_a2s_info(b"garbage"), None);
    }

    #[test]
    fn log_follow_reads_incrementally() {
        let dir = std::env::temp_dir().join(format!("pbt-follow-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("latest.log");
        std::fs::write(&p, "a\nb\npart").unwrap();
        let mut f = LogFollow::default();
        assert_eq!(f.read(&p, true).unwrap(), "a\nb\n");
        use std::io::Write;
        std::fs::OpenOptions::new().append(true).open(&p).unwrap().write_all(b"ial\nc\n").unwrap();
        assert_eq!(f.read(&p, true).unwrap(), "partial\nc\n");
        // Without replay a new file is read from its end.
        let mut g = LogFollow::default();
        assert_eq!(g.read(&p, false).unwrap(), "");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
