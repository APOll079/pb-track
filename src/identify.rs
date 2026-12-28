//! Game identification and store descriptions.
//!
//! Games pb-track found without a Steam appid (Wine executables, Epic /
//! Heroic / Ubisoft / EA / Battle.net / GOG games, unknown launchers) are
//! matched to a Steam app by name: installed Steam appmanifests first, then,
//! only with `[artwork] remote = true`, Steam's store search. Only confident
//! matches count (same normalised title, or the same title once year /
//! edition suffixes are stripped, or a near-identical title with the same
//! numbers); generic names and ambiguous results are never guessed. The
//! result lives in `meta` as `ident:<game id>`; misses are recorded too and
//! retried after `[artwork] retry_days`. A manual choice (`matched_by:
//! "manual"`, appid or "not on Steam") is never replaced automatically.
//!
//! Descriptions (Steam appdetails, Roblox games API) are cached as
//! `desc:<game id>`. Every request happens here, in the daemon / web process,
//! at most about one per second and a bounded number per pass.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use crate::config::Config;
use crate::db::Db;
use crate::gamelinks::StoreIds;
use crate::report::{Entry, Model};
use crate::util::now;

pub const IDENT_PREFIX: &str = "ident:";
pub const DESC_PREFIX: &str = "desc:";
/// Store searches per pass (the rest follow on the next pass).
pub const SEARCHES_PER_RUN: usize = 25;
/// Description lookups per pass.
pub const DESCRIPTIONS_PER_RUN: usize = 25;
/// Gap between two store requests.
const GAP: Duration = Duration::from_millis(1100);
pub const MAX_DESC: usize = 600;

/// `ident:<id>`: what a game was identified as.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ident {
    /// None: nothing found (`matched_by` "none") or "not on Steam" (manual).
    pub steam_appid: Option<u64>,
    #[serde(default)]
    pub name: Option<String>,
    /// local | search | manual | none
    pub matched_by: String,
    pub at: i64,
}

impl Ident {
    pub fn is_manual(&self) -> bool {
        self.matched_by == "manual"
    }
}

/// `desc:<id>`: a cached store description.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct About {
    /// steam | roblox
    pub source: String,
    #[serde(default)]
    pub appid: Option<u64>,
    /// Steam's name for the app.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub short_description: String,
    #[serde(default)]
    pub developers: Vec<String>,
    #[serde(default)]
    pub publishers: Vec<String>,
    #[serde(default)]
    pub release_date: Option<String>,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub website: Option<String>,
    pub fetched_at: i64,
    /// The store had nothing for this app (retried after retry_days).
    #[serde(default)]
    pub miss: bool,
}

// ------------------------------------------------------------ storage

pub fn load(db: &Db, id: &str) -> Option<Ident> {
    db.meta_get(&format!("{IDENT_PREFIX}{id}")).ok().flatten().and_then(|t| serde_json::from_str(&t).ok())
}

pub fn load_all(db: &Db) -> HashMap<String, Ident> {
    let mut m = HashMap::new();
    if let Ok(mut st) = db.conn.prepare("SELECT k, v FROM meta WHERE k LIKE 'ident:%'") {
        if let Ok(rows) = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))) {
            for (k, v) in rows.flatten() {
                if let (Some(id), Some(i)) = (k.strip_prefix(IDENT_PREFIX), v.and_then(|v| serde_json::from_str::<Ident>(&v).ok())) {
                    m.insert(id.to_string(), i);
                }
            }
        }
    }
    m
}

fn save_ident(db: &Db, id: &str, i: &Ident) -> Result<()> {
    db.meta_set(&format!("{IDENT_PREFIX}{id}"), &serde_json::to_string(i)?)
}

pub fn load_desc(db: &Db, id: &str) -> Option<About> {
    db.meta_get(&format!("{DESC_PREFIX}{id}")).ok().flatten().and_then(|t| serde_json::from_str(&t).ok())
}

fn save_desc(db: &Db, id: &str, a: &About) -> Result<()> {
    db.meta_set(&format!("{DESC_PREFIX}{id}"), &serde_json::to_string(a)?)
}

/// A usable Steam description for this appid is cached (its genres came with it).
pub fn has_desc(db: &Db, id: &str, appid: u64) -> bool {
    load_desc(db, id).is_some_and(|a| !a.miss && a.appid == Some(appid))
}

/// The identified Steam appid of a game, if any.
pub fn ident_appid(db: &Db, id: &str) -> Option<u64> {
    load(db, id).and_then(|i| i.steam_appid)
}

// ------------------------------------------------------------ views

fn minecraft(e: &Entry) -> bool {
    matches!(e.launcher.as_str(), "modrinth" | "prism") || e.id == crate::procscan::MINECRAFT_KEY
}

/// Can this game be (re)identified as a Steam app?
pub fn identifiable(e: &Entry, base: &StoreIds) -> bool {
    e.kind == "app" && !minecraft(e) && base.steam_appid.is_none()
}

/// known | matched | manual | missed | none.
pub fn state(e: &Entry, base: &StoreIds, ident: Option<&Ident>) -> &'static str {
    if e.kind != "app" || minecraft(e) || base.steam_appid.is_some() {
        return "known";
    }
    let other = base.epic_app.is_some() || base.heroic_app.is_some() || base.lutris_slug.is_some();
    match ident {
        Some(i) if i.is_manual() => "manual",
        Some(i) if i.steam_appid.is_some() => "matched",
        _ if other => "known",
        Some(_) => "missed",
        None => "none",
    }
}

/// Counts as identified in Manage (no "Unidentified" filter hit).
pub fn is_identified(state: &str) -> bool {
    matches!(state, "known" | "matched" | "manual")
}

pub fn ident_json(i: &Ident) -> Value {
    json!({
        "steam_appid": i.steam_appid, "name": i.name, "matched_by": i.matched_by,
        "at": i.at, "at_label": crate::util::fmt_ago(i.at),
    })
}

/// The year in a store release date ("18 Apr, 2011", "2011-04-18", "Q3 2025").
pub fn release_year(d: &str) -> Option<i64> {
    d.split(|c: char| !c.is_ascii_digit())
        .filter(|t| t.len() == 4)
        .filter_map(|t| t.parse::<i64>().ok())
        .find(|y| (1970..=2100).contains(y))
}

/// `about` on the game page: the cached description for the game's current
/// Steam appid (or Roblox experience), null when there is none.
pub fn about_json(db: &Db, e: &Entry, appid: Option<u64>) -> Value {
    let Some(a) = load_desc(db, &e.id) else { return Value::Null };
    let fits = match a.source.as_str() {
        "roblox" => e.kind == "roblox",
        "steam" => appid.is_some() && a.appid == appid,
        _ => false,
    };
    if a.miss || !fits {
        return Value::Null;
    }
    json!({
        "source": a.source, "appid": a.appid, "short_description": a.short_description,
        "developers": a.developers, "publishers": a.publishers,
        "release_date": a.release_date, "release_year": a.release_date.as_deref().and_then(release_year),
        "genres": a.genres, "website": a.website, "fetched_at": a.fetched_at,
    })
}

// ------------------------------------------------------------ title matching

/// Lowercase words: "&" is "and", apostrophes and ™ ® © vanish, common Latin
/// accents fold ("é" is "e"), Roman numerals II–XII become digits ("Saga II"
/// is "saga 2"; a lone "x" stays a letter), any other punctuation separates words.
pub fn norm(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        match c {
            '&' => o.push_str(" and "),
            '\'' | '’' | '™' | '®' | '©' => {}
            c if c.is_alphanumeric() => {
                for l in c.to_lowercase() {
                    match fold(l) {
                        Some(f) => o.push_str(f),
                        None => o.push(l),
                    }
                }
            }
            _ => o.push(' '),
        }
    }
    const ROMAN: &[(&str, &str)] = &[
        ("ii", "2"), ("iii", "3"), ("iv", "4"), ("v", "5"), ("vi", "6"), ("vii", "7"), ("viii", "8"), ("ix", "9"), ("xi", "11"), ("xii", "12"),
    ];
    o.split_whitespace()
        .map(|w| ROMAN.iter().find(|(r, _)| *r == w).map_or(w, |(_, d)| d))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A lowercase letter without its accent, for the Latin letters games use.
fn fold(c: char) -> Option<&'static str> {
    Some(match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' => "a",
        'æ' => "ae",
        'ç' | 'č' | 'ć' => "c",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ě' => "e",
        'ì' | 'í' | 'î' | 'ï' | 'ī' => "i",
        'ñ' | 'ń' | 'ň' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' => "o",
        'œ' => "oe",
        'ß' => "ss",
        'ś' | 'š' => "s",
        'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' => "u",
        'ý' | 'ÿ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        'ł' => "l",
        'ř' => "r",
        'ť' => "t",
        'ď' => "d",
        _ => return None,
    })
}

const SUFFIXES: &[&str] = &[
    "game of the year edition", "game of the year", "goty edition", "goty", "digital deluxe edition", "definitive edition",
    "complete edition", "deluxe edition", "ultimate edition", "gold edition", "enhanced edition", "special edition",
    "standard edition", "anniversary edition", "legendary edition", "premium edition", "directors cut", "remastered",
    "steam edition", "pc edition",
];

/// A title without "(2016)"-style years (a bare "2042" may be part of the name).
pub fn unyear(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('(') {
        let tail = &rest[i..];
        let year = tail.get(1..5).filter(|y| y.parse::<u32>().is_ok_and(|y| (1970..=2100).contains(&y))).is_some() && tail.get(5..6) == Some(")");
        o.push_str(&rest[..i]);
        if year {
            rest = &tail[6..];
        } else {
            o.push('(');
            rest = &tail[1..];
        }
    }
    o.push_str(rest);
    o
}

/// The comparison key of a title once edition names are stripped: normalised,
/// no "(year)", no leading "the", no trailing "Game of the Year Edition" etc.
pub fn strip_key(title: &str) -> String {
    let mut s = norm(&unyear(title));
    if let Some(r) = s.strip_prefix("the ") {
        s = r.to_string();
    }
    loop {
        let before = s.clone();
        for suf in SUFFIXES {
            if let Some(r) = s.strip_suffix(suf).and_then(|r| r.strip_suffix(' ')) {
                if !r.is_empty() {
                    s = r.to_string();
                    break;
                }
            }
        }
        if s == before {
            return s;
        }
    }
}

const GENERIC: &[&str] = &[
    "game", "games", "the game", "my game", "new game", "launcher", "play", "client", "app", "application", "test",
    "demo", "setup", "main", "start", "unity", "unreal", "engine", "default", "untitled", "program", "steam", "wine",
    "proton", "server", "editor", "tool", "tools", "update", "updater", "installer", "helper", "config", "settings",
    "run", "launch", "bin", "player", "game launcher", "start game", "online", "beta", "alpha", "remastered",
];
const EXE_NOISE: &[&str] = &["win64", "win32", "shipping", "x64", "x86", "dx11", "dx12", "exe", "launcher", "bin"];

/// Too generic to look up: short, a common word, or an executable-like name.
pub fn generic(n: &str) -> bool {
    let words: Vec<&str> = n.split(' ').filter(|w| !w.is_empty()).collect();
    if words.is_empty() || n.chars().count() < 3 || GENERIC.contains(&n) {
        return true;
    }
    if words.len() == 1 && n.chars().count() <= 3 {
        return true;
    }
    words.iter().any(|w| EXE_NOISE.contains(w))
}

fn numbers(n: &str) -> Vec<&str> {
    const ROMAN: &[&str] = &["ii", "iii", "iv", "v", "vi", "vii", "viii", "ix", "x", "xi", "xii"];
    n.split(' ').filter(|w| w.bytes().all(|b| b.is_ascii_digit()) || ROMAN.contains(w)).collect()
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            cur[j + 1] = (prev[j] + usize::from(ca != *cb)).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        prev = cur;
    }
    prev[b.len()]
}

/// One title is the other plus extra letters ("orbit runners" / "orbit
/// runner"): a different product, not a spelling variant.
fn extends(a: &str, b: &str) -> bool {
    let (a, b): (String, String) = (a.chars().filter(|c| *c != ' ').collect(), b.chars().filter(|c| *c != ' ').collect());
    a != b && (a.starts_with(&b) || b.starts_with(&a) || a.ends_with(&b) || b.ends_with(&a))
}

pub fn similarity(a: &str, b: &str) -> f64 {
    let m = a.chars().count().max(b.chars().count());
    if m == 0 {
        return 1.0;
    }
    1.0 - levenshtein(a, b) as f64 / m as f64
}

/// One app among `hits`: Some(Some) one, Some(None) ambiguous, None no hit.
fn single(hits: Vec<&(u64, String)>) -> Option<Option<(u64, String)>> {
    let mut ids: Vec<u64> = hits.iter().map(|h| h.0).collect();
    ids.sort();
    ids.dedup();
    match ids.len() {
        0 => None,
        1 => Some(Some(hits[0].clone())),
        _ => Some(None),
    }
}

/// The one candidate (appid, name) that confidently is `query`, if any.
/// Exact normalised title first, then the title without year / edition
/// suffixes, then a near-identical title (≥ 0.92, same numbers, ≥ 8
/// characters). More than one app at a step means ambiguous: none.
pub fn match_title(query: &str, cands: &[(u64, String)]) -> Option<(u64, String)> {
    let q = norm(query);
    if generic(&q) {
        return None;
    }
    if let Some(r) = single(cands.iter().filter(|(_, n)| norm(n) == q).collect()) {
        return r;
    }
    let qs = strip_key(query);
    if generic(&qs) {
        return None;
    }
    if let Some(r) = single(cands.iter().filter(|(_, n)| strip_key(n) == qs).collect()) {
        return r;
    }
    if qs.chars().count() < 8 {
        return None;
    }
    let qn = numbers(&qs);
    single(
        cands
            .iter()
            .filter(|(_, n)| {
                let s = strip_key(n);
                numbers(&s) == qn && similarity(&s, &qs) >= 0.92 && !extends(&s, &qs)
            })
            .collect(),
    )
    .flatten()
}

// ------------------------------------------------------------ parsers

/// Apps of a `store.steampowered.com/api/storesearch` response: (appid, name).
pub fn parse_storesearch(text: &str) -> Vec<(u64, String)> {
    let Ok(v) = serde_json::from_str::<Value>(text) else { return vec![] };
    v["items"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|i| i["type"].as_str().is_none_or(|t| t == "app"))
                .filter_map(|i| Some((i["id"].as_u64()?, i["name"].as_str()?.trim().to_string())))
                .filter(|(_, n)| !n.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// HTML entities in store text (common named ones and numeric).
pub fn decode_entities(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        o.push_str(&rest[..i]);
        let tail = &rest[i..];
        let end = tail.char_indices().take(12).find(|(_, c)| *c == ';').map(|(j, _)| j);
        let decoded = end.and_then(|j| {
            let ent = &tail[1..j];
            let c = match ent {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" | "rdquo" | "ldquo" => '"',
                "apos" | "rsquo" | "lsquo" => '\'',
                "nbsp" => ' ',
                "ndash" => '–',
                "mdash" => '—',
                "hellip" => '…',
                "trade" => '™',
                "reg" => '®',
                "copy" => '©',
                _ => {
                    let n = ent.strip_prefix('#')?;
                    let code = match n.strip_prefix('x').or_else(|| n.strip_prefix('X')) {
                        Some(h) => u32::from_str_radix(h, 16).ok(),
                        None => n.parse().ok(),
                    }?;
                    char::from_u32(code).filter(|c| !c.is_control() || c.is_whitespace())?
                }
            };
            Some((c, j + 1))
        });
        match decoded {
            Some((c, len)) => {
                o.push(c);
                rest = &tail[len..];
            }
            None => {
                o.push('&');
                rest = &tail[1..];
            }
        }
    }
    o.push_str(rest);
    o
}

/// Collapse whitespace, drop control characters, cut at `max` characters on a word.
pub fn tidy(s: &str, max: usize) -> String {
    let flat: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let t = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= max {
        return t;
    }
    let cut: String = t.chars().take(max - 1).collect();
    let cut = match cut.rfind(' ') {
        Some(i) if i > cut.len() / 2 => cut[..i].to_string(),
        _ => cut,
    };
    format!("{}…", cut.trim_end_matches([',', ';', ':', '.', ' ']))
}

/// Plain text of a store HTML snippet: tags removed (each becomes a space),
/// entities decoded, whitespace collapsed, at most 600 characters.
pub fn strip_html(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    let lower = s.to_ascii_lowercase();
    let mut i = 0;
    while i < s.len() {
        let rest = &lower[i..];
        // <script> and <style> contents are not text.
        if let Some(t) = ["<script", "<style"].iter().find(|t| rest.starts_with(**t)) {
            let close = if *t == "<script" { "</script>" } else { "</style>" };
            i += rest.find(close).map_or(rest.len(), |j| j + close.len());
            o.push(' ');
            continue;
        }
        if rest.starts_with('<') {
            i += rest.find('>').map_or(rest.len(), |j| j + 1);
            o.push(' ');
            continue;
        }
        let c = s[i..].chars().next().unwrap();
        o.push(c);
        i += c.len_utf8();
    }
    let t = tidy(&decode_entities(&o), MAX_DESC);
    // "word !" left by a removed tag before punctuation.
    t.replace(" !", "!").replace(" ,", ",").replace(" .", ".")
}

fn str_list(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().filter_map(Value::as_str).map(|s| tidy(&decode_entities(s), 80)).filter(|s| !s.is_empty()).take(6).collect())
        .unwrap_or_default()
}

/// A `store.steampowered.com/api/appdetails?appids=X` response. None when
/// Steam has no data for the app.
pub fn parse_appdetails(text: &str, appid: u64, at: i64) -> Option<About> {
    let v: Value = serde_json::from_str(text).ok()?;
    let app = &v[appid.to_string()];
    if app["success"].as_bool() != Some(true) {
        return None;
    }
    let d = &app["data"];
    let website = d["website"]
        .as_str()
        .map(str::trim)
        .filter(|w| w.len() <= 500)
        .and_then(|w| reqwest::Url::parse(w).ok())
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
        .map(|u| u.to_string());
    let genres = d["genres"]
        .as_array()
        .map(|a| a.iter().filter_map(|g| g["description"].as_str()).map(|s| tidy(&decode_entities(s), 40)).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();
    Some(About {
        source: "steam".into(),
        appid: Some(appid),
        name: d["name"].as_str().map(|s| tidy(&decode_entities(s), 200)).filter(|s| !s.is_empty()),
        short_description: strip_html(d["short_description"].as_str().unwrap_or("")),
        developers: str_list(&d["developers"]),
        publishers: str_list(&d["publishers"]),
        release_date: d["release_date"]["date"].as_str().map(|s| tidy(s, 40)).filter(|s| !s.is_empty()),
        genres,
        website,
        fetched_at: at,
        miss: false,
    })
}

/// A Roblox experience's description from the games API (plain text, trimmed).
pub fn roblox_about(info: &crate::roblox_api::GameInfo, at: i64) -> About {
    About {
        source: "roblox".into(),
        short_description: tidy(info.description.as_deref().unwrap_or(""), MAX_DESC),
        developers: info.creator.as_ref().and_then(|c| c.name.as_deref()).map(|n| tidy(n, 80)).filter(|n| !n.is_empty()).into_iter().collect(),
        release_date: info.created.as_deref().and_then(|c| c.get(..10)).map(str::to_string),
        fetched_at: at,
        ..Default::default()
    }
}

/// A Steam appid from a number, a numeric string or a Steam store / community URL.
pub fn parse_appid(v: &Value) -> Option<u64> {
    let ok = |n: u64| (n > 0 && n < 100_000_000).then_some(n);
    if let Some(n) = v.as_u64() {
        return ok(n);
    }
    let s = v.as_str()?.trim();
    if let Ok(n) = s.parse::<u64>() {
        return ok(n);
    }
    let bare = ["store.steampowered.com/", "steamcommunity.com/", "www.steamcommunity.com/"].iter().any(|h| s.starts_with(h));
    let s = if bare { format!("https://{s}") } else { s.to_string() };
    let u = reqwest::Url::parse(&s).ok()?;
    if !matches!(u.scheme(), "http" | "https") || !matches!(u.host_str()?, "store.steampowered.com" | "steamcommunity.com" | "www.steamcommunity.com") {
        return None;
    }
    let mut seg = u.path_segments()?;
    while let Some(p) = seg.next() {
        if p == "app" {
            return seg.next()?.parse().ok().and_then(ok);
        }
    }
    None
}

// ------------------------------------------------------------ the pass

#[derive(Debug, Default, Clone)]
pub struct Report {
    /// (game id, game name, appid, Steam name, local | search)
    pub matched: Vec<(String, String, u64, String, &'static str)>,
    /// (game id, game name) the store search found nothing confident for.
    pub missed: Vec<(String, String)>,
    pub described: usize,
    pub failed: Vec<String>,
    /// Games left for a later pass (per-pass caps).
    pub deferred: usize,
}

/// What a pass will do (all decided from local data).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Plan {
    /// Matched against installed Steam apps: (id, name, appid, Steam name).
    pub local: Vec<(String, String, u64, String)>,
    /// Store searches: (id, names to try).
    pub search: Vec<(String, Vec<String>)>,
    /// Steam descriptions: (id, appid).
    pub steam_desc: Vec<(String, u64)>,
    /// Roblox descriptions: (id, universe).
    pub roblox_desc: Vec<(String, u64)>,
    pub deferred: usize,
}

/// Why a pass can't do everything (remote lookups off).
pub fn remote_note(cfg: &Config) -> Option<String> {
    (!cfg.artwork.remote).then(|| {
        "Remote lookups are off ([artwork] remote = false): only installed Steam apps are matched and no descriptions are fetched".to_string()
    })
}

/// Decide what to look up. `installed` is the list of installed Steam apps.
pub fn plan(db: &Db, cfg: &Config, only: Option<&HashSet<String>>, force: bool, installed: &[(u64, String)], t: i64) -> Result<Plan> {
    let m = Model::load(db, cfg)?;
    let idents = load_all(db);
    let retry = cfg.artwork.retry_days.max(1) * 86_400;
    let remote = cfg.artwork.remote;
    let mut p = Plan::default();
    for e in &m.entries {
        let explicit = only.is_some_and(|s| s.contains(&e.id));
        if (only.is_some() && !explicit) || (!explicit && (e.ignored || e.hidden)) {
            continue;
        }
        if e.kind == "roblox" {
            if !remote {
                continue;
            }
            let fresh = load_desc(db, &e.id).is_some_and(|a| a.source == "roblox" && (!a.miss || t - a.fetched_at < retry));
            if fresh && !force {
                continue;
            }
            let gid: Option<i64> = e.id.strip_prefix("rbx:").and_then(|n| n.parse().ok());
            if let Some(u) = gid.and_then(|g| db.roblox_game(g).ok().flatten()).and_then(|g| g.universe_id) {
                p.roblox_desc.push((e.id.clone(), u as u64));
            }
            continue;
        }
        if !explicit && crate::ops::looks_like_helper(cfg, e.raw_name.as_deref().unwrap_or(""), &e.name, e.exe_path.as_deref()) {
            continue;
        }
        let base = crate::gamelinks::base_store_ids(db, e);
        let mut appid = base.steam_appid;
        if identifiable(e, &base) {
            let cur = idents.get(&e.id);
            let cur_appid = cur.and_then(|i| i.steam_appid);
            appid = cur_appid;
            let skip = match cur {
                Some(i) if i.is_manual() => true,
                Some(i) if i.steam_appid.is_some() => !force,
                Some(i) => !force && t - i.at < retry,
                None => false,
            };
            if !skip {
                let mut names = vec![e.name.clone()];
                if let Ok(Some((_, Some(title)))) = db.game_names(&e.id) {
                    if !names.iter().any(|n| norm(n) == norm(&title)) {
                        names.push(title);
                    }
                }
                if let Some((a, n)) = names.iter().find_map(|q| match_title(q, installed)) {
                    if cur_appid != Some(a) {
                        p.local.push((e.id.clone(), e.name.clone(), a, n));
                    }
                    appid = Some(a);
                } else if remote && names.iter().any(|n| !generic(&norm(n))) {
                    if p.search.len() < SEARCHES_PER_RUN {
                        p.search.push((e.id.clone(), names));
                    } else {
                        p.deferred += 1;
                    }
                }
            }
        }
        if !remote {
            continue;
        }
        let Some(appid) = appid else { continue };
        let fresh = load_desc(db, &e.id).is_some_and(|a| a.source == "steam" && a.appid == Some(appid) && (!a.miss || t - a.fetched_at < retry));
        if fresh && !force {
            continue;
        }
        if p.steam_desc.len() < DESCRIPTIONS_PER_RUN {
            p.steam_desc.push((e.id.clone(), appid));
        } else {
            p.deferred += 1;
        }
    }
    Ok(p)
}

/// Record a local or search match (never over a manual choice).
pub fn record_match(db: &Db, id: &str, appid: u64, name: &str, by: &str, t: i64) -> Result<bool> {
    if load(db, id).is_some_and(|i| i.is_manual()) {
        return Ok(false);
    }
    save_ident(db, id, &Ident { steam_appid: Some(appid), name: Some(name.to_string()), matched_by: by.into(), at: t })?;
    Ok(true)
}

/// Record that the search found nothing (an earlier match or manual choice stays).
pub fn record_miss(db: &Db, id: &str, t: i64) -> Result<()> {
    match load(db, id) {
        Some(i) if i.is_manual() || i.steam_appid.is_some() => Ok(()),
        _ => save_ident(db, id, &Ident { steam_appid: None, name: None, matched_by: "none".into(), at: t }),
    }
}

/// Store a fetched Steam description (None: Steam had nothing). Its genres
/// become "store" tags; a user tag of the same name (any case) wins.
pub fn record_steam_desc(db: &Db, cfg: &Config, id: &str, appid: u64, about: Option<About>, t: i64) -> Result<()> {
    let Some(a) = about else {
        return save_desc(db, id, &About { source: "steam".into(), appid: Some(appid), fetched_at: t, miss: true, ..Default::default() });
    };
    save_desc(db, id, &a)?;
    if cfg.artwork.fetch_genres {
        for g in &a.genres {
            db.add_tag(id, g, "store")?;
        }
    }
    // A manual appid gets Steam's name once it is known.
    if let (Some(mut i), Some(n)) = (load(db, id), a.name.clone()) {
        if i.steam_appid == Some(appid) && i.name.is_none() {
            i.name = Some(n);
            save_ident(db, id, &i)?;
        }
    }
    Ok(())
}

async fn get_text(client: &reqwest::Client, url: &str) -> Result<String> {
    Ok(client.get(url).send().await?.error_for_status()?.text().await?)
}

/// One identification pass (all games, or `only`). `force` re-checks
/// automatic matches and recent misses and re-fetches descriptions; manual
/// choices are kept.
pub async fn run(cfg: &Config, only: Option<&HashSet<String>>, force: bool) -> Result<Report> {
    let t0 = now();
    let installed = crate::stores::steam_installed();
    let p = {
        let db = Db::open()?;
        plan(&db, cfg, only, force, &installed, t0)?
    };
    let mut rep = Report { deferred: p.deferred, ..Default::default() };
    {
        let db = Db::open()?;
        for (id, name, appid, sname) in &p.local {
            if record_match(&db, id, *appid, sname, "local", t0)? {
                rep.matched.push((id.clone(), name.clone(), *appid, sname.clone(), "local"));
            }
        }
    }
    if !cfg.artwork.remote {
        return Ok(rep);
    }
    let client = crate::roblox_api::client()?;
    let mut steam_desc = p.steam_desc.clone();
    let mut first = true;
    for (id, names) in &p.search {
        let mut found = None;
        let mut failed = false;
        for q in names.iter().filter(|n| !generic(&norm(n))) {
            if !first {
                tokio::time::sleep(GAP).await;
            }
            first = false;
            let url = format!("https://store.steampowered.com/api/storesearch/?term={}&l=english&cc=US", crate::media::urlencode(q));
            match get_text(&client, &url).await {
                Ok(text) => {
                    if let Some(hit) = match_title(q, &parse_storesearch(&text)) {
                        found = Some(hit);
                        break;
                    }
                }
                Err(e) => {
                    rep.failed.push(format!("{id} search: {e:#}"));
                    failed = true;
                    break;
                }
            }
        }
        let db = Db::open()?;
        let name = names.first().cloned().unwrap_or_default();
        match found {
            Some((appid, sname)) => {
                if record_match(&db, id, appid, &sname, "search", now())? {
                    rep.matched.push((id.clone(), name, appid, sname, "search"));
                    if steam_desc.len() < DESCRIPTIONS_PER_RUN * 2 && !has_desc(&db, id, appid) && !steam_desc.iter().any(|(i, _)| i == id) {
                        steam_desc.push((id.clone(), appid));
                    }
                }
            }
            None if !failed => {
                record_miss(&db, id, now())?;
                rep.missed.push((id.clone(), name));
            }
            None => {}
        }
    }
    for (id, appid) in &steam_desc {
        if !first {
            tokio::time::sleep(GAP).await;
        }
        first = false;
        let url = format!("https://store.steampowered.com/api/appdetails?appids={appid}&l=english");
        match get_text(&client, &url).await {
            Ok(text) => {
                let db = Db::open()?;
                let a = parse_appdetails(&text, *appid, now());
                rep.described += usize::from(a.is_some());
                record_steam_desc(&db, cfg, id, *appid, a, now())?;
            }
            Err(e) => rep.failed.push(format!("{id} description: {e:#}")),
        }
    }
    for chunk in p.roblox_desc.chunks(50) {
        if !first {
            tokio::time::sleep(GAP).await;
        }
        first = false;
        let unis: Vec<u64> = chunk.iter().map(|(_, u)| *u).collect();
        match crate::roblox_api::games_info(&client, &unis).await {
            Ok(infos) => {
                let db = Db::open()?;
                for (id, u) in chunk {
                    let a = match infos.iter().find(|i| i.id == *u) {
                        Some(info) => roblox_about(info, now()),
                        None => About { source: "roblox".into(), fetched_at: now(), miss: true, ..Default::default() },
                    };
                    rep.described += usize::from(!a.miss);
                    save_desc(&db, id, &a)?;
                }
            }
            Err(e) => rep.failed.push(format!("roblox descriptions: {e:#}")),
        }
    }
    Ok(rep)
}

static RUNNING: AtomicBool = AtomicBool::new(false);
type Pending = (Option<HashSet<String>>, bool);
static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

/// Run a pass in the background (queued and merged when one is running).
/// Newly identified games (and the ones asked for) get an artwork refresh after.
pub fn spawn(cfg: Config, ids: Option<HashSet<String>>, force: bool) -> bool {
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
            match run(&cfg, ids.as_ref(), force).await {
                Ok(r) => {
                    if !r.matched.is_empty() || r.described > 0 {
                        eprintln!("pb-track: identify: {} matched, {} descriptions", r.matched.len(), r.described);
                    }
                    let mut art: HashSet<String> = r.matched.iter().map(|m| m.0.clone()).collect();
                    if let Some(i) = &ids {
                        art.extend(i.iter().cloned());
                    }
                    if !art.is_empty() {
                        crate::artwork::spawn_refresh(cfg.clone(), Some(art), Default::default());
                    }
                }
                Err(e) => eprintln!("pb-track: identify failed: {e:#}"),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn c(v: &[(u64, &str)]) -> Vec<(u64, String)> {
        v.iter().map(|(a, n)| (*a, n.to_string())).collect()
    }

    const SEARCH: &str = r#"{"total":4,"items":[
        {"type":"app","name":"The Witcher® 3: Wild Hunt","id":292030,"price":{"final":999}},
        {"type":"app","name":"The Witcher 3: Wild Hunt - Blood and Wine","id":378648},
        {"type":"app","name":"The Witcher 3: Wild Hunt - Game of the Year Edition Soundtrack","id":999},
        {"type":"sub","name":"bundle","id":5}
    ]}"#;

    #[test]
    fn storesearch_parsing_and_matching() {
        let r = parse_storesearch(SEARCH);
        assert_eq!(r.len(), 3, "non-app items are dropped");
        assert_eq!(r[0], (292030, "The Witcher® 3: Wild Hunt".into()));
        assert!(parse_storesearch("not json").is_empty());
        assert!(parse_storesearch(r#"{"total":0}"#).is_empty());
        // Normalised equality (punctuation, ®, case).
        assert_eq!(match_title("The Witcher 3 - Wild Hunt", &r).map(|m| m.0), Some(292030));
        // Year / edition suffixes stripped.
        assert_eq!(match_title("The Witcher 3: Wild Hunt Game of the Year Edition", &r).map(|m| m.0), Some(292030));
        assert_eq!(match_title("Witcher 3: Wild Hunt (2015)", &r).map(|m| m.0), Some(292030));
        let r2 = c(&[(1, "DOOM"), (2, "DOOM Eternal"), (3, "DOOM 64")]);
        assert_eq!(match_title("Doom (2016)", &r2).map(|m| m.0), Some(1));
        assert_eq!(match_title("Grand Theft Auto V: Premium Edition", &c(&[(271590, "Grand Theft Auto V")])).map(|m| m.0), Some(271590));
        // Near-identical spelling.
        assert_eq!(match_title("Hollow Knigt Silksong", &c(&[(1030300, "Hollow Knight: Silksong")])).map(|m| m.0), Some(1030300));
        // Different numbers are different games, however similar.
        assert_eq!(match_title("Dark Souls II", &c(&[(374320, "DARK SOULS III")])), None);
        assert_eq!(match_title("Battlefield 2042", &c(&[(1, "Battlefield 2041")])), None);
        // A DLC name is not the game.
        assert_eq!(match_title("Blood and Wine", &r), None);
    }

    #[test]
    fn refuses_generic_and_ambiguous_names() {
        let any = c(&[(1, "Game"), (2, "Launcher"), (3, "Test"), (4, "Ape"), (5, "Game Win64 Shipping")]);
        for q in ["game", "Game.exe", "launcher", "Test", "ape", "Game-Win64-Shipping", "  ", "UnrealGame Win64 Shipping"] {
            assert_eq!(match_title(q, &any), None, "{q}");
        }
        // Two different apps with the same normalised title: ambiguous.
        assert_eq!(match_title("Portal", &c(&[(10, "Portal"), (11, "PORTAL")])), None);
        // The same app listed twice is fine.
        assert_eq!(match_title("Portal", &c(&[(10, "Portal"), (10, "Portal")])).map(|m| m.0), Some(10));
        // Two editions that strip to the same title: ambiguous.
        assert_eq!(match_title("Skyrim", &c(&[(20, "Skyrim Special Edition"), (21, "Skyrim Legendary Edition")])), None);
        // Short names get no fuzzy matching.
        assert_eq!(match_title("Celest", &c(&[(504230, "Celeste")])), None);
    }

    #[test]
    fn appdetails_parsing_strips_html() {
        let text = r#"{"620":{"success":true,"data":{"type":"game","name":"Portal 2",
            "short_description":"The &quot;Perpetual Testing Initiative&quot; has been expanded<br>to allow you to design co-op puzzles &amp; more. <b>Bold</b>&#33; &#x2014; caf&eacute;",
            "developers":["Valve"],"publishers":["Valve"],
            "release_date":{"coming_soon":false,"date":"18 Apr, 2011"},
            "genres":[{"id":"1","description":"Action"},{"id":"25","description":"Adventure"}],
            "website":"http://www.thinkwithportals.com/"}}}"#;
        let a = parse_appdetails(text, 620, 5).unwrap();
        assert_eq!(a.name.as_deref(), Some("Portal 2"));
        assert_eq!(
            a.short_description,
            "The \"Perpetual Testing Initiative\" has been expanded to allow you to design co-op puzzles & more. Bold! — caf&eacute;"
        );
        assert_eq!(a.developers, vec!["Valve"]);
        assert_eq!(a.genres, vec!["Action", "Adventure"]);
        assert_eq!(a.release_date.as_deref(), Some("18 Apr, 2011"));
        assert_eq!(release_year("18 Apr, 2011"), Some(2011));
        assert_eq!(release_year("Coming soon"), None);
        assert_eq!(a.website.as_deref(), Some("http://www.thinkwithportals.com/"));
        assert_eq!(a.fetched_at, 5);
        assert!(parse_appdetails(r#"{"620":{"success":false}}"#, 620, 0).is_none());
        assert!(parse_appdetails(text, 621, 0).is_none(), "another app's response");
        let bad = r#"{"1":{"success":true,"data":{"website":"javascript:alert(1)","short_description":"<script>x</script>y"}}}"#;
        let a = parse_appdetails(bad, 1, 0).unwrap();
        assert_eq!(a.website, None);
        assert_eq!(a.short_description, "y", "script contents are not text");
        let long = format!(r#"{{"1":{{"success":true,"data":{{"short_description":"{}"}}}}}}"#, "word ".repeat(300));
        let a = parse_appdetails(&long, 1, 0).unwrap();
        assert!(a.short_description.chars().count() <= MAX_DESC && a.short_description.ends_with('…'));
        assert_eq!(decode_entities("a &amp b &#65;&#x42; &bogus; &"), "a &amp b AB &bogus; &");
    }

    #[test]
    fn appid_from_input() {
        assert_eq!(parse_appid(&json!(620)), Some(620));
        assert_eq!(parse_appid(&json!(" 620 ")), Some(620));
        assert_eq!(parse_appid(&json!("https://store.steampowered.com/app/620/Portal_2/")), Some(620));
        assert_eq!(parse_appid(&json!("https://steamcommunity.com/app/620")), Some(620));
        assert_eq!(parse_appid(&json!("https://example.org/app/620")), None);
        assert_eq!(parse_appid(&json!(0)), None);
        assert_eq!(parse_appid(&json!("x")), None);
        assert_eq!(parse_appid(&json!(-3)), None);
    }

    fn setup() -> (Db, Config) {
        let db = crate::db::test_db();
        db.upsert_game("wine:portal2.exe", "portal2.exe", "wine", "/g/portal2.exe", "wine", None, 1).unwrap();
        db.set_game_meta("wine:portal2.exe", Some("Portal 2"), None).unwrap();
        db.upsert_game("wine:witcher3.exe", "witcher3.exe", "wine", "/g/witcher3.exe", "wine", None, 1).unwrap();
        db.set_game_meta("wine:witcher3.exe", Some("The Witcher 3: Wild Hunt"), None).unwrap();
        db.upsert_game("wine:game.exe", "game.exe", "wine", "/g/game.exe", "wine", None, 1).unwrap();
        db.upsert_game("steam:620", "portal2_linux", "steam", "/s/portal2_linux", "steam", None, 1).unwrap();
        (db, Config::default())
    }

    #[test]
    fn remote_off_matches_locally_only() {
        let (_g, _root) = crate::util::test_env();
        let (db, mut cfg) = setup();
        cfg.artwork.remote = false;
        let installed = c(&[(620, "Portal 2")]);
        let p = plan(&db, &cfg, None, false, &installed, 1000).unwrap();
        assert_eq!(p.local, vec![("wine:portal2.exe".to_string(), "Portal 2".to_string(), 620, "Portal 2".to_string())]);
        assert!(p.search.is_empty() && p.steam_desc.is_empty() && p.roblox_desc.is_empty(), "{p:?}");
        // remote on: the Witcher is searched, the generic "game" never, descriptions for both Portal 2s.
        cfg.artwork.remote = true;
        let p = plan(&db, &cfg, None, false, &installed, 1000).unwrap();
        let searched: Vec<&str> = p.search.iter().map(|s| s.0.as_str()).collect();
        assert_eq!(searched, vec!["wine:witcher3.exe"]);
        assert!(p.steam_desc.contains(&("steam:620".to_string(), 620)));
        assert!(p.steam_desc.contains(&("wine:portal2.exe".to_string(), 620)));
        // --only limits the pass.
        let only: HashSet<String> = ["wine:game.exe".to_string()].into_iter().collect();
        let p = plan(&db, &cfg, Some(&only), false, &installed, 1000).unwrap();
        assert_eq!(p, Plan::default());
    }

    #[test]
    fn retry_days_and_manual_choices() {
        let (_g, _root) = crate::util::test_env();
        let (db, mut cfg) = setup();
        cfg.artwork.retry_days = 7;
        let day = 86_400;
        record_miss(&db, "wine:witcher3.exe", 1000).unwrap();
        let w3 = |p: &Plan| p.search.iter().any(|s| s.0 == "wine:witcher3.exe");
        assert!(!w3(&plan(&db, &cfg, None, false, &[], 1000 + day).unwrap()), "a recent miss waits");
        assert!(w3(&plan(&db, &cfg, None, true, &[], 1000 + day).unwrap()), "force retries");
        assert!(w3(&plan(&db, &cfg, None, false, &[], 1000 + 8 * day).unwrap()), "retried after retry_days");
        // A miss never replaces a match; a match never replaces a manual choice.
        record_match(&db, "wine:witcher3.exe", 292030, "The Witcher 3: Wild Hunt", "search", 2000).unwrap();
        record_miss(&db, "wine:witcher3.exe", 3000).unwrap();
        assert_eq!(ident_appid(&db, "wine:witcher3.exe"), Some(292030));
        let manual = Ident { steam_appid: None, name: None, matched_by: "manual".into(), at: 1 };
        crate::ops::set_ident(&db, "wine:witcher3.exe", "W3", Some(&manual)).unwrap();
        assert!(!record_match(&db, "wine:witcher3.exe", 1, "x", "search", 4000).unwrap());
        let p = plan(&db, &cfg, None, true, &c(&[(292030, "The Witcher 3: Wild Hunt")]), 5000).unwrap();
        assert!(!p.search.iter().any(|s| s.0 == "wine:witcher3.exe") && !p.local.iter().any(|s| s.0 == "wine:witcher3.exe"));
        // A fetched description is not fetched again (until forced); a store miss waits retry_days.
        let ok = About { source: "steam".into(), appid: Some(620), fetched_at: 10, ..Default::default() };
        record_steam_desc(&db, &cfg, "steam:620", 620, Some(ok), 10).unwrap();
        record_steam_desc(&db, &cfg, "wine:portal2.exe", 620, None, 1000).unwrap();
        let p = plan(&db, &cfg, None, false, &c(&[(620, "Portal 2")]), 1000 + day).unwrap();
        assert!(p.steam_desc.is_empty(), "{:?}", p.steam_desc);
        let p = plan(&db, &cfg, None, false, &c(&[(620, "Portal 2")]), 1000 + 8 * day).unwrap();
        assert_eq!(p.steam_desc, vec![("wine:portal2.exe".to_string(), 620)]);
        let p = plan(&db, &cfg, None, true, &c(&[(620, "Portal 2")]), 1000 + day).unwrap();
        assert_eq!(p.steam_desc.len(), 2);
    }

    #[test]
    fn manual_override_undo_and_detail() {
        let (_g, _root) = crate::util::test_env();
        let (db, cfg) = setup();
        record_match(&db, "wine:portal2.exe", 620, "Portal 2", "local", 5).unwrap();
        let m = Ident { steam_appid: Some(400), name: None, matched_by: "manual".into(), at: 6 };
        let op = crate::ops::set_ident(&db, "wine:portal2.exe", "Portal 2", Some(&m)).unwrap().unwrap();
        assert_eq!(ident_appid(&db, "wine:portal2.exe"), Some(400));
        assert_eq!(crate::ops::set_ident(&db, "wine:portal2.exe", "Portal 2", Some(&m)).unwrap(), None, "no change, no op");
        let none = Ident { steam_appid: None, name: None, matched_by: "manual".into(), at: 7 };
        let op2 = crate::ops::set_ident(&db, "wine:portal2.exe", "Portal 2", Some(&none)).unwrap().unwrap();
        assert_eq!(ident_appid(&db, "wine:portal2.exe"), None);
        crate::ops::undo(&db, op2).unwrap();
        assert_eq!(ident_appid(&db, "wine:portal2.exe"), Some(400));
        crate::ops::undo(&db, op).unwrap();
        let back = load(&db, "wine:portal2.exe").unwrap();
        assert_eq!((back.steam_appid, back.matched_by.as_str()), (Some(620), "local"));
        // Clearing is logged too.
        let op3 = crate::ops::set_ident(&db, "wine:portal2.exe", "Portal 2", None).unwrap().unwrap();
        assert!(load(&db, "wine:portal2.exe").is_none());
        crate::ops::undo(&db, op3).unwrap();
        assert_eq!(ident_appid(&db, "wine:portal2.exe"), Some(620));
        // The identified appid feeds the store links (store page, no "Play on Steam").
        let model = Model::load(&db, &cfg).unwrap();
        let e = model.entry("wine:portal2.exe").unwrap();
        let v = crate::gamelinks::detail_json(&db, e);
        assert_eq!((v["store"]["steam_appid"].clone(), v["store"]["steam_source"].clone()), (json!(620), json!("ident")));
        let urls: Vec<&str> = v["links"].as_array().unwrap().iter().filter_map(|l| l["url"].as_str()).collect();
        assert_eq!(urls, vec!["https://store.steampowered.com/app/620/", "https://steamcommunity.com/app/620"]);
        assert_eq!(v["store_link"]["url"], json!("https://store.steampowered.com/app/620/"));
        assert_eq!(v["store_link"]["search"], json!(false));
        assert_eq!(v["ident_state"], json!("matched"));
        assert_eq!(v["ident"]["matched_by"], json!("local"));
        assert_eq!(v["identifiable"], json!(true));
        assert_eq!(v["about"], Value::Null);
        let details = r#"{"620":{"success":true,"data":{"short_description":"Hi","release_date":{"date":"18 Apr, 2011"}}}}"#;
        record_steam_desc(&db, &cfg, "wine:portal2.exe", 620, parse_appdetails(details, 620, 9), 9).unwrap();
        let v = crate::gamelinks::detail_json(&db, e);
        assert_eq!(v["about"]["short_description"], json!("Hi"));
        assert_eq!(v["about"]["release_year"], json!(2011));
        // A description cached for another appid is not shown.
        record_match(&db, "wine:portal2.exe", 400, "Portal", "local", 10).unwrap();
        assert_eq!(crate::gamelinks::detail_json(&db, e)["about"], Value::Null);
        // The generic game keeps a store search; a Steam game is known.
        let v = crate::gamelinks::detail_json(&db, model.entry("wine:game.exe").unwrap());
        assert_eq!(v["store_link"]["search"], json!(true));
        assert_eq!(v["ident_state"], json!("none"));
        assert_eq!(v["ident"], Value::Null);
        let v = crate::gamelinks::detail_json(&db, model.entry("steam:620").unwrap());
        assert_eq!((v["ident_state"].clone(), v["identifiable"].clone()), (json!("known"), json!(false)));
    }

    #[test]
    fn store_genres_lose_to_user_tags() {
        let (_g, _root) = crate::util::test_env();
        let (db, cfg) = setup();
        db.add_tag("steam:620", "action", "user").unwrap();
        let a = About { source: "steam".into(), appid: Some(620), genres: vec!["Action".into(), "Puzzle".into()], fetched_at: 1, ..Default::default() };
        record_steam_desc(&db, &cfg, "steam:620", 620, Some(a), 1).unwrap();
        let rows = |db: &Db| -> Vec<(String, String)> {
            let mut st = db.conn.prepare("SELECT tag, source FROM game_tags WHERE game_id = 'steam:620' ORDER BY lower(tag)").unwrap();
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect()
        };
        assert_eq!(rows(&db), vec![("action".into(), "user".into()), ("Puzzle".into(), "store".into())]);
        // A later user tag takes over the store one.
        db.add_tag("steam:620", "puzzle", "user").unwrap();
        assert_eq!(rows(&db), vec![("action".into(), "user".into()), ("puzzle".into(), "user".into())]);
    }
}

// ---- v10 QA corpus (added by QA; generated from a 66-case name-matching corpus) ----
#[cfg(test)]
mod corpus_tests {
    use super::*;

    type Case = (&'static str, &'static str, &'static [(u64, &'static str)], Option<u64>, bool, bool, &'static str);
    // (raw exe, display title, candidates, expected appid, helper, nice-to-have, why)
    const CASES: &[Case] = &[
        ("ExampleQuest.exe", "Example Quest", &[(910001, "Example Quest")], Some(910001), false, false, "exact"),
        ("examplequest.exe", "example quest", &[(910001, "Example Quest")], Some(910001), false, false, "case-insensitive"),
        ("SampleRally.exe", "Sample Rally", &[(910002, "Sample Rally")], Some(910002), false, false, "exact lutris"),
        ("DemoArena-Win64-Shipping.exe", "Demo Arena", &[(910003, "Demo Arena")], Some(910003), false, false, "UE shipping exe, title exact"),
        ("Placeholder.exe", "Placeholder Legends", &[(910010, "Placeholder Legends™")], Some(910010), false, false, "™ in store name"),
        ("Fabrikam.exe", "Fabrikam Racing", &[(910011, "Fabrikam® Racing")], Some(910011), false, false, "® in store name"),
        ("Contoso.exe", "Contoso: Rising Tide", &[(910012, "Contoso - Rising Tide")], Some(910012), false, false, "colon vs dash"),
        ("Contoso2.exe", "Contoso Rising Tide", &[(910012, "Contoso: Rising Tide")], Some(910012), false, false, "colon dropped"),
        ("NorthwindTales.exe", "Northwind's Tales", &[(910013, "Northwind’s Tales")], Some(910013), false, false, "curly vs straight apostrophe"),
        ("Tailspin.exe", "Tailspin & Friends", &[(910014, "Tailspin and Friends")], Some(910014), false, true, "& vs and (nice-to-have)"),
        ("Wingtip.exe", "WINGTIP TOYS", &[(910015, "Wingtip Toys")], Some(910015), false, false, "all caps"),
        ("Adventure.exe", "Adventure  Works", &[(910016, "Adventure Works")], Some(910016), false, false, "double space"),
        ("Litware.exe", "Litware Racing 2019", &[(910020, "Litware Racing 2019"), (910021, "Litware Racing 2021")], Some(910020), false, false, "year picks right one"),
        ("Litware.exe", "Litware Racing 2021", &[(910020, "Litware Racing 2019"), (910021, "Litware Racing 2021")], Some(910021), false, false, "year picks right one 2"),
        ("Litware.exe", "Litware Racing", &[(910020, "Litware Racing 2019"), (910021, "Litware Racing 2021")], None, false, false, "ambiguous years -> no match"),
        ("Proseware.exe", "Proseware Chronicles", &[(910030, "Proseware Chronicles: Definitive Edition")], Some(910030), false, false, "Definitive Edition suffix"),
        ("Proseware.exe", "Proseware Chronicles Definitive Edition", &[(910030, "Proseware Chronicles: Definitive Edition")], Some(910030), false, false, "edition both sides"),
        ("Trey.exe", "Trey Hollow", &[(910031, "Trey Hollow - Game of the Year Edition")], Some(910031), false, false, "GOTY long form"),
        ("Trey.exe", "Trey Hollow GOTY", &[(910031, "Trey Hollow - Game of the Year Edition")], Some(910031), false, false, "GOTY abbrev"),
        ("Lucerne.exe", "Lucerne Keep", &[(910032, "Lucerne Keep Remastered")], Some(910032), false, false, "Remastered suffix"),
        ("Lucerne.exe", "Lucerne Keep", &[(910033, "Lucerne Keep"), (910032, "Lucerne Keep Remastered")], Some(910033), false, false, "prefer exact original over remaster"),
        ("Lucerne.exe", "Lucerne Keep Remastered", &[(910033, "Lucerne Keep"), (910032, "Lucerne Keep Remastered")], Some(910032), false, false, "remaster when asked"),
        ("Margie.exe", "Margie's Travel", &[(910034, "Margie's Travel: Complete Edition")], Some(910034), false, false, "Complete Edition"),
        ("Margie.exe", "Margie's Travel", &[(910034, "Margie's Travel Soundtrack")], None, false, false, "soundtrack is not the game"),
        ("Margie.exe", "Margie's Travel", &[(910035, "Margie's Travel - Season Pass"), (910036, "Margie's Travel Demo")], None, false, false, "DLC / demo only"),
        ("ExampleSaga2.exe", "Example Saga 2", &[(910040, "Example Saga")], None, false, false, "sequel must not match original"),
        ("ExampleSaga.exe", "Example Saga", &[(910041, "Example Saga 2")], None, false, false, "original must not match sequel"),
        ("ExampleSaga.exe", "Example Saga", &[(910041, "Example Saga 2"), (910040, "Example Saga")], Some(910040), false, false, "original among both"),
        ("ExampleSaga2.exe", "Example Saga 2", &[(910040, "Example Saga"), (910041, "Example Saga 2")], Some(910041), false, false, "sequel among both"),
        ("ExampleSagaII.exe", "Example Saga II", &[(910041, "Example Saga 2")], Some(910041), false, true, "roman II == 2 (nice-to-have)"),
        ("ExampleSaga3.exe", "Example Saga 3", &[(910042, "Example Saga III")], Some(910042), false, true, "3 == III (nice-to-have)"),
        ("ExampleSaga.exe", "Example Saga IV", &[(910043, "Example Saga II")], None, false, false, "IV vs II"),
        ("Gamma.exe", "Gamma Station: Episode 2", &[(910044, "Gamma Station: Episode 1")], None, false, false, "episode number differs"),
        ("Delta.exe", "Delta Force Ten", &[(910045, "Delta Force")], None, false, false, "extra word on ours"),
        ("Echo.exe", "Echo Valley", &[(910046, "Echo Valley Online")], None, false, false, "different product suffix"),
        ("Foxtrot.exe", "Foxtrot", &[(910047, "Foxtrot Origins"), (910048, "Foxtrot Unleashed")], None, false, false, "short name, only longer candidates"),
        ("Launcher.exe", "Launcher", &[(910136, "Launcher"), (910236, "Launcher Simulator")], None, false, false, "generic name 'Launcher' never matched"),
        ("Game.exe", "Game", &[(910137, "Game"), (910237, "Game Simulator")], None, false, false, "generic name 'Game' never matched"),
        ("Setup.exe", "Setup", &[(910138, "Setup"), (910238, "Setup Simulator")], None, false, false, "generic name 'Setup' never matched"),
        ("Client.exe", "Client", &[(910139, "Client"), (910239, "Client Simulator")], None, false, false, "generic name 'Client' never matched"),
        ("Demo.exe", "Demo", &[(910140, "Demo"), (910240, "Demo Simulator")], None, false, false, "generic name 'Demo' never matched"),
        ("Test.exe", "Test", &[(910141, "Test"), (910241, "Test Simulator")], None, false, false, "generic name 'Test' never matched"),
        ("game.exe", "", &[(910060, "Game")], None, false, false, "no title, generic exe"),
        ("Main.exe", "Main", &[(910061, "Main")], None, false, false, "generic 'Main'"),
        ("Unknown.exe", "", &[], None, false, false, "empty title"),
        ("UnityCrashHandler64.exe", "", &[(910345, "UnityCrashHandler64")], None, true, false, "helper skipped"),
        ("EpicWebHelper.exe", "", &[(910346, "EpicWebHelper")], None, true, false, "helper skipped"),
        ("CefSharp.BrowserSubprocess.exe", "", &[(910347, "CefSharp.BrowserSubprocess")], None, true, false, "helper skipped"),
        ("QtWebEngineProcess.exe", "", &[(910348, "QtWebEngineProcess")], None, true, false, "helper skipped"),
        ("CrashReportClient.exe", "", &[(910349, "CrashReportClient")], None, true, false, "helper skipped"),
        ("EasyAntiCheat_EOS_Setup.exe", "", &[(910350, "EasyAntiCheat_EOS_Setup")], None, true, false, "helper skipped"),
        ("Kaze.exe", "風の旅人", &[(910070, "風の旅人")], Some(910070), false, false, "Japanese exact"),
        ("Kaze.exe", "風の旅人", &[(910071, "風の旅人 2")], None, false, false, "Japanese sequel"),
        ("Zvezda.exe", "Звёздный путь", &[(910072, "Звёздный Путь")], Some(910072), false, false, "Cyrillic case-fold"),
        ("Haneul.exe", "하늘 정원", &[(910073, "하늘 정원")], Some(910073), false, false, "Korean exact"),
        ("Cafe.exe", "Café Société", &[(910074, "Cafe Societe")], Some(910074), false, true, "accents folded (nice-to-have)"),
        ("Lianhua.exe", "莲花", &[(910075, "莲花剑")], None, false, false, "CJK prefix is not a match"),
        ("Orbit.exe", "Orbit Runner", &[(910080, "Orbit Runner"), (910081, "Orbit Runner")], None, false, false, "two identical names -> ambiguous (or pick first; flag)"),
        ("Orbit.exe", "Orbit Runner", &[(910082, "Orbit Runners"), (910083, "Orbit Runner VR")], None, false, true, "plural / VR only (disputed: fuzzy >= 0.92 accepts the plural; reported, not enforced)"),
        ("Pulse.exe", "Pulse", &[(910084, "Pulse"), (910085, "Pulse: Remix")], Some(910084), false, false, "exact beats near"),
        ("StarlightHarbor.exe", "", &[(910090, "Starlight Harbor")], Some(910090), false, true, "CamelCase exe split (nice-to-have)"),
        ("starlight_harbor.exe", "", &[(910090, "Starlight Harbor")], Some(910090), false, false, "underscores exe"),
        ("StarlightHarbor-Win64-Shipping.exe", "", &[(910090, "Starlight Harbor")], Some(910090), false, false, "shipping suffix stripped"),
    ];

    #[test]
    fn qa_name_corpus() {
        let cfg = Config::default();
        let mut hard = Vec::new();
        let mut soft = Vec::new();
        for (raw, title, cands, expect, helper, nice, why) in CASES {
            let key = format!("wine:{}", raw.to_lowercase());
            let name = cfg.display_name_t(&key, raw, Some(title));
            if *helper {
                let skipped = cfg.is_ignored(&key, raw) || crate::ops::looks_like_helper(&cfg, raw, &name, Some(raw));
                if !skipped {
                    hard.push(format!("helper not skipped: {raw}"));
                }
                continue;
            }
            let cands: Vec<(u64, String)> = cands.iter().map(|(a, n)| (*a, n.to_string())).collect();
            let got = match_title(&name, &cands).map(|m| m.0);
            if got != *expect {
                let msg = format!("{why}: {name:?} -> {got:?}, expected {expect:?}");
                // A wrong or unexpected match is always a failure; a missed match only for must-match cases.
                if (got.is_some() && !why.contains("disputed")) || !*nice { hard.push(msg) } else { soft.push(msg) }
            }
        }
        for s in &soft {
            eprintln!("corpus (nice-to-have miss): {s}");
        }
        assert!(hard.is_empty(), "corpus mismatches:\n{}", hard.join("\n"));
    }
}

#[cfg(test)]
mod qa_followup_tests {
    use super::*;

    #[test]
    fn numerals_accents_and_plural_extensions() {
        let c = |v: &[(u64, &str)]| v.iter().map(|(a, n)| (*a, n.to_string())).collect::<Vec<_>>();
        assert_eq!(match_title("Example Saga II", &c(&[(1, "Example Saga 2"), (2, "Example Saga")])).map(|m| m.0), Some(1));
        assert_eq!(match_title("Example Saga 3", &c(&[(3, "Example Saga III"), (2, "Example Saga II")])).map(|m| m.0), Some(3));
        assert_eq!(match_title("Café Société", &c(&[(4, "Cafe Societe")])).map(|m| m.0), Some(4));
        assert_eq!(match_title("Orbit Runner", &c(&[(5, "Orbit Runners")])), None, "a plural is another product");
        assert_eq!(norm("Mega Man X"), "mega man x", "a lone x stays a letter");
    }

    #[test]
    fn style_and_bare_store_urls() {
        assert_eq!(strip_html("<style>p{color:red}</style>Fast <b>cars</b>"), "Fast cars");
        assert_eq!(parse_appid(&serde_json::json!("store.steampowered.com/app/620/Portal_2/")), Some(620));
        assert_eq!(parse_appid(&serde_json::json!("evil.example.org/app/620")), None);
    }
}
