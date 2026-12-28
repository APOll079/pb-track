//! Game page extras: which store ids a game is known under, the launcher /
//! store links that follow from them, and the user's own links.
//!
//! Links are only generated for ids pb-track actually knows (a Steam appid
//! from the detection key or an installed appmanifest, a Heroic / Epic app
//! name, a Lutris slug, a Roblox place). Launchers without a usable deep link
//! (Ubisoft Connect, EA app, Battle.net) get a store search link, labelled as
//! a search: never a made-up launch link. Nothing here is fetched; the
//! dashboard shows them as plain links.

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::db::Db;
use crate::media::urlencode;
use crate::report::Entry;

/// Store / launcher ids of one game (`store` in `GET /api/games/{id}`).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct StoreIds {
    pub steam_appid: Option<u64>,
    /// Where the Steam appid comes from: "launcher" (detection key, installed
    /// appmanifest) or "ident" (matched by name / set by hand; the game is not
    /// run through Steam).
    pub steam_source: Option<&'static str>,
    pub epic_app: Option<String>,
    pub heroic_app: Option<String>,
    pub lutris_slug: Option<String>,
    pub roblox_place: Option<i64>,
}

/// One link on the game page.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Link {
    /// play | store | library | community | launcher | web | custom
    pub kind: &'static str,
    pub label: String,
    pub url: String,
    pub primary: bool,
}

/// A link the user added by hand.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomLink {
    pub label: String,
    pub url: String,
}

pub const MAX_LINKS: usize = 8;
pub const MAX_LABEL: usize = 40;
pub const MAX_URL: usize = 500;
const SCHEMES: &[&str] = &["https", "http", "steam", "heroic", "lutris", "roblox", "com.epicgames.launcher"];

/// A Lutris slug (lowercase words and dashes), not a game UUID.
fn lutris_slug_ok(s: &str) -> bool {
    let uuid = s.len() == 36 && s.bytes().enumerate().all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() });
    !s.is_empty() && s.len() <= 120 && !uuid && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn app_name_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 120 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// Work out a game's store ids. `baseline` holds (source, store id) rows from
/// the Heroic / Lutris import; the two lookups resolve a Steam app by install
/// dir or name, and an Epic app by executable path.
pub fn store_ids_from(
    e: &Entry,
    baseline: &[(String, String)],
    steam_by_dir: impl Fn(&str) -> Option<u64>,
    steam_by_name: impl Fn(&str) -> Option<u64>,
    epic_by_exe: impl Fn(&str) -> Option<String>,
) -> StoreIds {
    let mut s = StoreIds::default();
    if e.kind == "roblox" {
        s.roblox_place = e.place_ids.first().copied();
        return s;
    }
    let (prefix, rest) = e.id.split_once(':').unwrap_or(("", e.id.as_str()));
    match prefix {
        "steam" => s.steam_appid = rest.parse().ok().or_else(|| steam_by_dir(rest)),
        "epic" => s.epic_app = Some(rest.to_string()).filter(|a| app_name_ok(a)),
        "heroic" => s.heroic_app = Some(rest.to_string()).filter(|a| app_name_ok(a)),
        "lutris" => s.lutris_slug = Some(rest.to_string()).filter(|a| lutris_slug_ok(a)),
        _ => {}
    }
    for (src, id) in baseline {
        match src.as_str() {
            "heroic" if s.heroic_app.is_none() && app_name_ok(id) => s.heroic_app = Some(id.clone()),
            "lutris" if s.lutris_slug.is_none() && lutris_slug_ok(id) => s.lutris_slug = Some(id.clone()),
            _ => {}
        }
    }
    let on_steam = e.launcher == "steam" || e.runner.as_deref() == Some("steam");
    if s.steam_appid.is_none() && on_steam {
        s.steam_appid = steam_by_name(&e.name);
    }
    if s.steam_appid.is_some() {
        s.steam_source = Some("launcher");
    }
    if s.epic_app.is_none() && (e.launcher == "epic" || s.heroic_app.is_some()) {
        if let Some(exe) = e.exe_path.as_deref().filter(|x| !x.is_empty()) {
            s.epic_app = epic_by_exe(exe).filter(|a| app_name_ok(a));
        }
    }
    s
}

/// Launcher store ids with an identified Steam appid (`ident:<id>`, see
/// `identify`) filling in when launcher data has none.
pub fn with_ident(mut s: StoreIds, ident: Option<&crate::identify::Ident>) -> StoreIds {
    if s.steam_appid.is_none() {
        if let Some(a) = ident.and_then(|i| i.steam_appid) {
            s.steam_appid = Some(a);
            s.steam_source = Some("ident");
        }
    }
    s
}

/// Store ids from launcher data only (no identification).
pub fn base_store_ids(db: &Db, e: &Entry) -> StoreIds {
    let mut keys = vec![e.id.clone()];
    keys.extend(e.merged_from.iter().cloned());
    let mut baseline = Vec::new();
    if let Ok(mut st) = db.conn.prepare("SELECT source, store_id FROM app_baseline WHERE game_key = ?1") {
        for k in &keys {
            if let Ok(rows) = st.query_map([k], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
                baseline.extend(rows.flatten());
            }
        }
    }
    store_ids_from(
        e,
        &baseline,
        |dir| crate::stores::steam_app_by_dir(dir).map(|a| a.appid),
        |name| crate::stores::steam_app_by_name(name).map(|a| a.appid),
        |exe| crate::stores::epic_match(&crate::stores::epic_games(None), None, exe).map(|g| g.app_name.clone()),
    )
}

fn link(kind: &'static str, label: &str, url: String) -> Link {
    Link { kind, label: label.to_string(), url, primary: false }
}

/// Every link for the game page: the user's own first, then launcher / store
/// links for the ids that are known. Exactly one play / launcher link (the
/// first) is `primary`.
pub fn links(e: &Entry, ids: &StoreIds, custom: &[CustomLink]) -> Vec<Link> {
    let mut v: Vec<Link> = custom.iter().map(|c| link("custom", &c.label, c.url.clone())).collect();
    let q = urlencode(&e.name);
    if let Some(a) = ids.steam_appid {
        // An identified game isn't run through Steam: no play / library links.
        if ids.steam_source != Some("ident") {
            v.push(link("play", "Play on Steam", format!("steam://rungameid/{a}")));
            v.push(link("library", "Open in Steam library", format!("steam://nav/games/details/{a}")));
        }
        v.push(link("store", "Steam store page", format!("https://store.steampowered.com/app/{a}/")));
        v.push(link("community", "Steam community hub", format!("https://steamcommunity.com/app/{a}")));
    }
    if let Some(p) = ids.roblox_place {
        v.push(link("play", "Play in Roblox", format!("roblox://placeId={p}")));
        v.push(link("web", "Roblox page", format!("https://www.roblox.com/games/{p}")));
    }
    if let Some(a) = &ids.heroic_app {
        v.push(link("launcher", "Launch in Heroic", format!("heroic://launch/{}", urlencode(a))));
    }
    if let Some(a) = &ids.epic_app {
        if ids.heroic_app.is_none() {
            v.push(link("launcher", "Launch in Epic Games Launcher", format!("com.epicgames.launcher://apps/{}?action=launch", urlencode(a))));
        }
    }
    if ids.epic_app.is_some() || e.launcher == "epic" {
        v.push(link("store", "Search Epic Games Store", format!("https://store.epicgames.com/browse?q={q}")));
    }
    if let Some(slug) = &ids.lutris_slug {
        v.push(link("launcher", "Launch in Lutris", format!("lutris:rungame/{slug}")));
    }
    let known = v.iter().any(|l| l.kind != "custom");
    match e.launcher.as_str() {
        "ubisoft" => v.push(link("web", "Search Ubisoft Store", format!("https://store.ubisoft.com/search?q={q}"))),
        "ea" => v.push(link("web", "Search EA", format!("https://www.ea.com/search?q={q}"))),
        "battlenet" => v.push(link("web", "Search Battle.net shop", "https://shop.battle.net/".into())),
        "gog" => v.push(link("web", "Search GOG", format!("https://www.gog.com/en/games?query={q}"))),
        // Minecraft launchers: no store to search.
        "modrinth" | "prism" | "roblox" => {}
        _ if !known => v.push(link("web", "Search Steam store", format!("https://store.steampowered.com/search/?term={q}"))),
        _ => {}
    }
    if let Some(l) = v.iter_mut().find(|l| matches!(l.kind, "play" | "launcher")) {
        l.primary = true;
    }
    v
}

/// Check and tidy a user's link list (`POST /api/games/{id}/links`).
pub fn validate(links: &[CustomLink]) -> Result<Vec<CustomLink>> {
    if links.len() > MAX_LINKS {
        bail!("at most {MAX_LINKS} links");
    }
    let mut out = Vec::new();
    for l in links {
        let label = l.label.trim();
        let url = l.url.trim();
        if label.is_empty() || label.chars().count() > MAX_LABEL {
            bail!("a link label must be 1–{MAX_LABEL} characters");
        }
        if label.chars().any(char::is_control) {
            bail!("a link label can't contain control characters");
        }
        if url.is_empty() || url.len() > MAX_URL {
            bail!("a link URL must be 1–{MAX_URL} characters");
        }
        if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
            bail!("a link URL can't contain spaces or control characters");
        }
        let Ok(u) = reqwest::Url::parse(url) else { bail!("{url} is not a valid URL") };
        if !SCHEMES.contains(&u.scheme()) {
            bail!("{}: links can be {}", u.scheme(), SCHEMES.join(", "));
        }
        if matches!(u.scheme(), "http" | "https") && u.host_str().is_none_or(str::is_empty) {
            bail!("{url} has no host");
        }
        out.push(CustomLink { label: label.to_string(), url: url.to_string() });
    }
    Ok(out)
}

/// The user's links for a game (an unreadable value counts as none).
pub fn load_custom(db: &Db, id: &str) -> Vec<CustomLink> {
    db.meta_get(&format!("{}{id}", crate::ops::LINKS_PREFIX))
        .ok()
        .flatten()
        .and_then(|t| serde_json::from_str::<Vec<CustomLink>>(&t).ok())
        .and_then(|v| validate(&v).ok())
        .unwrap_or_default()
}

/// The link behind the game page's store button: the game's own store page
/// (Steam, Roblox) first, else a store search. (link, is a search)
pub fn store_link(links: &[Link]) -> Option<(&Link, bool)> {
    let search = |l: &Link| l.label.starts_with("Search");
    links
        .iter()
        .find(|l| l.kind == "store" && !search(l))
        .or_else(|| links.iter().find(|l| l.kind == "web" && l.url.starts_with("https://www.roblox.com/games/")))
        .map(|l| (l, false))
        .or_else(|| links.iter().find(|l| matches!(l.kind, "store" | "web") && search(l)).map(|l| (l, true)))
}

/// `store`, `links`, `links_custom`, `store_link` and the identification /
/// description fields (`ident`, `ident_state`, `identifiable`, `about`) for the game page.
pub fn detail_json(db: &Db, e: &Entry) -> Value {
    let base = base_store_ids(db, e);
    let ident = crate::identify::load(db, &e.id);
    let ids = with_ident(base.clone(), ident.as_ref());
    let custom = load_custom(db, &e.id);
    let all = links(e, &ids, &custom);
    let sl = store_link(&all).map(|(l, search)| json!({ "label": l.label, "url": l.url, "search": search }));
    json!({
        "store": ids,
        "links": all,
        "links_custom": custom,
        "store_link": sl,
        "identifiable": crate::identify::identifiable(e, &base),
        "ident_state": crate::identify::state(e, &base, ident.as_ref()),
        "ident": ident.as_ref().map(crate::identify::ident_json),
        "about": crate::identify::about_json(db, e, ids.steam_appid),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, launcher: &str) -> Entry {
        Entry {
            id: id.into(),
            name: "Some Game".into(),
            kind: if id.starts_with("rbx:") { "roblox" } else { "app" },
            launcher: launcher.into(),
            runner: None,
            roblox_url: None,
            secondary_url: None,
            place_ids: vec![],
            raw_name: Some("game.exe".into()),
            exe_path: None,
            merged_from: vec![],
            source: None,
            ignored: false,
            hidden: false,
            icon: String::new(),
            banner: String::new(),
            cover: String::new(),
            has_art: false,
            has_cover: false,
            has_banner: false,
            logo: None,
            tags: vec![],
            first_seen: 0,
        }
    }

    fn ids(e: &Entry, baseline: &[(String, String)]) -> StoreIds {
        store_ids_from(e, baseline, |d| (d == "some game").then_some(4000), |n| (n == "Some Game").then_some(4000), |_| Some("Alpha".into()))
    }

    fn urls(v: &[Link]) -> Vec<&str> {
        v.iter().map(|l| l.url.as_str()).collect()
    }

    #[test]
    fn steam_links() {
        let e = entry("steam:some game", "steam");
        let s = ids(&e, &[]);
        assert_eq!(s.steam_appid, Some(4000));
        let l = links(&e, &s, &[]);
        assert_eq!(
            urls(&l),
            vec![
                "steam://rungameid/4000",
                "steam://nav/games/details/4000",
                "https://store.steampowered.com/app/4000/",
                "https://steamcommunity.com/app/4000",
            ]
        );
        assert!(l[0].primary && l.iter().filter(|l| l.primary).count() == 1);
        assert_eq!(ids(&entry("steam:620", "steam"), &[]).steam_appid, Some(620));
        // A Wine game run through Steam is found by its store name.
        let mut w = entry("wine:game.exe", "wine");
        w.runner = Some("steam".into());
        assert_eq!(ids(&w, &[]).steam_appid, Some(4000));
    }

    #[test]
    fn heroic_epic_lutris_roblox_links() {
        let e = entry("heroic:alpha", "epic");
        let s = ids(&e, &[]);
        assert_eq!(s.heroic_app.as_deref(), Some("alpha"));
        let l = links(&e, &s, &[]);
        assert_eq!(l[0].url, "heroic://launch/alpha");
        assert!(l[0].primary);
        assert!(urls(&l).contains(&"https://store.epicgames.com/browse?q=Some%20Game"));
        assert!(!urls(&l).iter().any(|u| u.starts_with("com.epicgames")), "Heroic wins over EGL");

        let mut e = entry("epic:fortnite", "epic");
        e.exe_path = Some("/g/x.exe".into());
        let l = links(&e, &ids(&e, &[]), &[]);
        assert_eq!(l[0].url, "com.epicgames.launcher://apps/fortnite?action=launch");

        let e = entry("wine:foo.exe", "wine");
        let s = ids(&e, &[("lutris".into(), "foo-game".into())]);
        assert_eq!(s.lutris_slug.as_deref(), Some("foo-game"));
        assert_eq!(links(&e, &s, &[])[0].url, "lutris:rungame/foo-game");
        // A Lutris game UUID is not a slug.
        let e = entry("lutris:0123abcd-0000-1111-2222-333344445555", "wine");
        assert_eq!(ids(&e, &[]).lutris_slug, None);

        let mut r = entry("rbx:7", "roblox");
        r.place_ids = vec![1818, 99];
        let s = ids(&r, &[]);
        assert_eq!(s.roblox_place, Some(1818));
        let l = links(&r, &s, &[]);
        assert_eq!(urls(&l), vec!["roblox://placeId=1818", "https://www.roblox.com/games/1818"]);
        assert!(l[0].primary);
    }

    #[test]
    fn search_fallbacks_never_fake_a_launch() {
        let e = entry("wine:game.exe", "ubisoft");
        let l = links(&e, &ids(&e, &[]), &[]);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].kind, "web");
        assert!(l[0].label.starts_with("Search"));
        assert_eq!(l[0].url, "https://store.ubisoft.com/search?q=Some%20Game");
        assert!(!l[0].primary);
        let e = entry("wine:game.exe", "ea");
        assert!(links(&e, &ids(&e, &[]), &[])[0].url.starts_with("https://www.ea.com/search?q="));
        let e = entry("wine:game.exe", "battlenet");
        assert_eq!(links(&e, &ids(&e, &[]), &[])[0].url, "https://shop.battle.net/");
        let e = entry("wine:game.exe", "wine");
        let l = links(&e, &ids(&e, &[]), &[]);
        assert_eq!(l.len(), 1);
        assert!(l[0].label.starts_with("Search") && !l[0].primary);
        let e = entry("native:prismlauncher", "prism");
        assert!(links(&e, &ids(&e, &[]), &[]).is_empty());
    }

    #[test]
    fn custom_links_first_and_validated() {
        let e = entry("steam:620", "steam");
        let c = vec![CustomLink { label: "Wiki".into(), url: "https://wiki.example.org/game".into() }];
        let l = links(&e, &ids(&e, &[]), &c);
        assert_eq!(l[0].kind, "custom");
        assert!(!l[0].primary && l[1].primary);

        let ok = |u: &str| validate(&[CustomLink { label: "x".into(), url: u.into() }]).is_ok();
        for good in ["https://example.org/a", "http://198.51.100.7/x", "steam://rungameid/1", "heroic://launch/x", "lutris:rungame/x", "roblox://placeId=1", "com.epicgames.launcher://apps/a?action=launch"] {
            assert!(ok(good), "{good}");
        }
        for bad in ["javascript:alert(1)", "file:///etc/passwd", "data:text/html,x", "ftp://example.org/", "https://", "not a url", "https://example.org/a b"] {
            assert!(!ok(bad), "{bad}");
        }
        let long = format!("https://example.org/{}", "a".repeat(500));
        assert!(!ok(&long));
        assert!(validate(&[CustomLink { label: "".into(), url: "https://example.org".into() }]).is_err());
        assert!(validate(&[CustomLink { label: "x".repeat(41), url: "https://example.org".into() }]).is_err());
        let nine: Vec<CustomLink> = (0..9).map(|i| CustomLink { label: format!("l{i}"), url: "https://example.org".into() }).collect();
        assert!(validate(&nine).is_err());
        let v = validate(&[CustomLink { label: "  Wiki ".into(), url: " https://example.org ".into() }]).unwrap();
        assert_eq!(v[0], CustomLink { label: "Wiki".into(), url: "https://example.org".into() });
    }

    #[test]
    fn custom_links_saved_and_undone() {
        let db = crate::db::test_db();
        assert!(load_custom(&db, "steam:620").is_empty());
        let a = vec![CustomLink { label: "Wiki".into(), url: "https://wiki.example.org".into() }];
        let op1 = crate::ops::set_links(&db, "steam:620", "Some Game", &a).unwrap().unwrap();
        assert_eq!(load_custom(&db, "steam:620"), a);
        assert_eq!(crate::ops::set_links(&db, "steam:620", "Some Game", &a).unwrap(), None, "no change, no op");
        let b = vec![CustomLink { label: "Mods".into(), url: "https://mods.example.org".into() }];
        let op2 = crate::ops::set_links(&db, "steam:620", "Some Game", &b).unwrap().unwrap();
        assert_eq!(load_custom(&db, "steam:620"), b);
        crate::ops::undo(&db, op2).unwrap();
        assert_eq!(load_custom(&db, "steam:620"), a);
        crate::ops::undo(&db, op1).unwrap();
        assert!(load_custom(&db, "steam:620").is_empty());
        assert!(db.meta_get("links:steam:620").unwrap().is_none());
        // Removing them is logged too.
        crate::ops::set_links(&db, "steam:620", "Some Game", &a).unwrap();
        let op = crate::ops::set_links(&db, "steam:620", "Some Game", &[]).unwrap().unwrap();
        assert!(load_custom(&db, "steam:620").is_empty());
        crate::ops::undo(&db, op).unwrap();
        assert_eq!(load_custom(&db, "steam:620"), a);
    }
}
