//! Platform tabs of the dashboard: one view per launcher family.
//!
//! * `minecraft`: every Minecraft entry (Modrinth, Prism, the native launcher)
//!   as one game, with its servers / singleplayer worlds / Realms (and server
//!   MOTDs), and the mods, resource packs and shaders recorded per session.
//! * `roblox`: every Roblox experience with its own time.
//! * anything else (`steam`, `epic`, `wine`, …): the games of that launcher.
//!
//! Nothing here is estimated: totals are the same sessions and baseline the
//! Library uses, and content usage counts only sessions where it was recorded.

use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

use crate::db::Db;
use crate::report::{launcher_label, Entry, Model, Sess, Totals};
use crate::tz;

/// Launchers that only ever run Minecraft: folded into the Minecraft tab.
const MC_LAUNCHERS: &[&str] = &["modrinth", "prism"];
/// Shown in the sidebar even before anything was played on them.
const ALWAYS: &[&str] = &["minecraft", "roblox", "steam", "epic"];

pub fn is_minecraft(e: &Entry) -> bool {
    e.id == crate::procscan::MINECRAFT_KEY
        || MC_LAUNCHERS.contains(&e.launcher.as_str())
        || e.name.to_lowercase().contains("minecraft")
}

/// Which platform tab an entry belongs to.
pub fn platform_of(e: &Entry) -> String {
    if is_minecraft(e) {
        "minecraft".into()
    } else if e.kind == "roblox" {
        "roblox".into()
    } else {
        e.launcher.clone()
    }
}

pub fn platform_label(p: &str) -> &'static str {
    match p {
        "minecraft" => "Minecraft",
        other => launcher_label(other),
    }
}

fn add(t: &mut Totals, x: &Totals) {
    t.tracked += x.tracked;
    t.baseline += x.baseline;
    t.sessions += x.sessions;
    t.longest = t.longest.max(x.longest);
    t.last_played = t.last_played.max(x.last_played);
    if x.first_played > 0 {
        t.first_played = if t.first_played == 0 { x.first_played } else { t.first_played.min(x.first_played) };
    }
    t.fps_sum += x.fps_sum;
    t.fps_n += x.fps_n;
}

/// Sidebar list: every platform with time on it, plus the usual four.
pub fn list(m: &Model) -> Value {
    let totals = m.totals();
    let mut by: BTreeMap<String, (Totals, usize)> = BTreeMap::new();
    for e in m.entries.iter().filter(|e| m.visible(e)) {
        let t = totals.get(&e.id).cloned().unwrap_or_default();
        if t.total() == 0 && t.sessions == 0 {
            continue;
        }
        let slot = by.entry(platform_of(e)).or_default();
        add(&mut slot.0, &t);
        slot.1 += 1;
    }
    for p in ALWAYS {
        by.entry(p.to_string()).or_default();
    }
    let mut v: Vec<(String, Totals, usize)> = by.into_iter().map(|(k, (t, n))| (k, t, n)).collect();
    // The usual four first (in that order), then the rest by time.
    v.sort_by(|a, b| {
        let ia = ALWAYS.iter().position(|p| *p == a.0).unwrap_or(99);
        let ib = ALWAYS.iter().position(|p| *p == b.0).unwrap_or(99);
        ia.cmp(&ib).then(b.1.total().cmp(&a.1.total())).then(a.0.cmp(&b.0))
    });
    json!(v
        .into_iter()
        .map(|(id, t, n)| json!({
            "id": id, "label": platform_label(&id), "total_secs": t.total(), "games": n,
            "sessions": t.sessions, "has_data": t.total() > 0 || t.sessions > 0,
        }))
        .collect::<Vec<_>>())
}

/// Session-weighted FPS of a set of sessions: (avg, 1% low).
fn fps_of(m: &Model, sess: &[&Sess]) -> (Option<f64>, Option<f64>, i64) {
    let (mut a, mut an, mut l, mut ln, mut k) = (0.0, 0i64, 0.0, 0i64, 0i64);
    for s in sess {
        let Some(p) = m.perf.get(&s.id) else { continue };
        let n = p.fps_sample_count.max(1);
        if let Some(f) = p.avg_fps {
            a += f * n as f64;
            an += n;
            k += 1;
        }
        if let Some(f) = p.p1_low_fps {
            l += f * n as f64;
            ln += n;
        }
    }
    let r = |s: f64, n: i64| (n > 0).then(|| (s / n as f64).round());
    (r(a, an), r(l, ln), k)
}

pub fn view(m: &Model, db: &Db, p: &str) -> Option<Value> {
    let p = p.to_ascii_lowercase();
    let totals = m.totals();
    let entries: Vec<&Entry> = m.entries.iter().filter(|e| m.visible(e) && platform_of(e) == p).collect();
    if entries.is_empty() && !ALWAYS.contains(&p.as_str()) && !m.entries.iter().any(|e| platform_of(e) == p) {
        return None;
    }
    let ids: HashSet<&str> = entries.iter().map(|e| e.id.as_str()).collect();
    let sess: Vec<&Sess> = m.sessions.iter().filter(|s| ids.contains(s.game.as_str())).collect();
    let mut agg = Totals::default();
    for e in &entries {
        add(&mut agg, &totals.get(&e.id).cloned().unwrap_or_default());
    }
    let grand = agg.total();
    let mut games: Vec<Value> = entries
        .iter()
        .filter_map(|e| {
            let t = totals.get(&e.id).cloned().unwrap_or_default();
            (t.total() > 0 || t.sessions > 0).then(|| m.entry_json(e, &t, grand, true))
        })
        .collect();
    games.sort_by(|a, b| b["total_secs"].as_i64().cmp(&a["total_secs"].as_i64()));
    let (avg_fps, p1_low, fps_sessions) = fps_of(m, &sess);

    // Launcher of every session: recorded per session since v7, else the game's.
    let launcher_of = |s: &Sess| -> String {
        m.meta.get(&s.id)
            .and_then(|(l, _)| l.clone())
            .or_else(|| m.entry(&s.game).map(|e| e.launcher.clone()))
            .unwrap_or_default()
    };
    let mut lby: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    for s in &sess {
        let v = lby.entry(launcher_of(s)).or_default();
        v.0 += s.end - s.start;
        v.1 += 1;
    }
    // Baseline time (store imports) counts toward the game's own launcher.
    for e in &entries {
        let b = totals.get(&e.id).map(|t| t.baseline).unwrap_or(0);
        if b > 0 {
            lby.entry(e.launcher.clone()).or_default().0 += b;
        }
    }
    let lsum: i64 = lby.values().map(|v| v.0).sum();
    let mut launchers: Vec<Value> = lby
        .into_iter()
        .map(|(l, (secs, n))| json!({ "launcher": l, "label": launcher_label(&l), "secs": secs, "sessions": n,
                                       "share": if lsum > 0 { secs as f64 / lsum as f64 } else { 0.0 } }))
        .collect();
    launchers.sort_by(|a, b| b["secs"].as_i64().cmp(&a["secs"].as_i64()));

    let recent: Vec<Value> = sess.iter().take(12).map(|s| {
        let mut v = m.session_json(s);
        v["when_label"] = json!(tz::when_label(m.tz, s.start, m.now));
        v["session_launcher"] = json!(launcher_of(s));
        v
    }).collect();

    let mut out = json!({
        "id": p, "label": platform_label(&p), "timezone": m.tz.name(),
        "total_secs": agg.total(), "tracked_secs": agg.tracked, "baseline_secs": agg.baseline,
        "sessions": agg.sessions,
        "avg_secs": if agg.sessions > 0 { agg.tracked / agg.sessions } else { 0 },
        "longest_secs": agg.longest,
        "last_played": (agg.last_played > 0).then_some(agg.last_played),
        "last_played_label": (agg.last_played > 0).then(|| tz::when_label(m.tz, agg.last_played, m.now)),
        "avg_fps": avg_fps, "p1_low_fps": p1_low, "fps_sessions": fps_sessions,
        "games": games, "launchers": launchers, "recent": recent,
    });
    if p == "minecraft" {
        minecraft(m, db, &ids, &sess, &launcher_of, &mut out);
    }
    Some(out)
}

/// Servers / worlds / Realms and recorded content of the Minecraft tab.
fn minecraft(m: &Model, db: &Db, ids: &HashSet<&str>, sess: &[&Sess], launcher_of: &dyn Fn(&Sess) -> String, out: &mut Value) {
    let infos = db.server_infos().unwrap_or_default();
    let by_id: HashMap<&str, &Sess> = sess.iter().map(|s| (s.id.as_str(), *s)).collect();
    struct Place<'a> {
        label: &'a str,
        kind: &'a str,
        secs: i64,
        visits: i64,
        last: i64,
        launcher: String,
        fps_sum: f64,
        fps_n: i64,
    }
    let mut places: HashMap<&str, Place> = HashMap::new();
    // Newest first: label and launcher are the latest ones.
    for x in m.servers.iter().filter(|x| ids.contains(x.game.as_str())) {
        let launcher = x.parent.as_deref().and_then(|p| by_id.get(p)).map(|s| launcher_of(s)).unwrap_or_default();
        let pl = places.entry(&x.key).or_insert(Place { label: &x.label, kind: &x.kind, secs: 0, visits: 0, last: 0, launcher, fps_sum: 0.0, fps_n: 0 });
        pl.secs += x.end - x.start;
        pl.visits += 1;
        pl.last = pl.last.max(x.end);
        if let Some(p) = m.perf.get(&x.id) {
            if let (Some(f), n) = (p.avg_fps, p.fps_sample_count) {
                if n > 0 {
                    pl.fps_sum += f * n as f64;
                    pl.fps_n += n;
                }
            }
        }
    }
    let mut counts: BTreeMap<&str, i64> = BTreeMap::new();
    let mut rows: Vec<(&str, Place)> = places.into_iter().collect();
    rows.sort_by(|a, b| b.1.last.cmp(&a.1.last).then(a.0.cmp(b.0)));
    let places: Vec<Value> = rows
        .into_iter()
        .map(|(key, p)| {
            let kind = match p.kind {
                "world" => "world",
                "realm" => "realm",
                _ => "server",
            };
            *counts.entry(kind).or_default() += 1;
            let info = infos.get(key);
            let address = (kind == "server").then(|| key.strip_prefix("mc:").unwrap_or(key).to_string());
            json!({
                "key": key, "kind": kind, "label": p.label, "address": address,
                "motd": info.and_then(|i| i.0.clone()), "version": info.and_then(|i| i.1.clone()),
                "launcher": p.launcher, "launcher_label": launcher_label(&p.launcher),
                "total_secs": p.secs, "sessions": p.visits,
                "last_visited": p.last, "last_visited_label": tz::when_label(m.tz, p.last, m.now),
                "avg_fps": (p.fps_n > 0).then(|| (p.fps_sum / p.fps_n as f64).round()),
            })
        })
        .collect();
    out["places"] = json!(places);
    out["place_counts"] = json!({
        "server": counts.get("server").copied().unwrap_or(0),
        "world": counts.get("world").copied().unwrap_or(0),
        "realm": counts.get("realm").copied().unwrap_or(0),
    });

    // Content: counted over the sessions it was recorded for.
    let rows = db.mc_content().unwrap_or_default();
    let mut scanned: HashSet<&str> = HashSet::new();
    let mut by: HashMap<(&str, &str), (i64, i64)> = HashMap::new();
    for (sid, kind, name) in &rows {
        let Some(s) = by_id.get(sid.as_str()) else { continue };
        scanned.insert(sid.as_str());
        let v = by.entry((kind.as_str(), name.as_str())).or_default();
        v.0 += 1;
        v.1 += s.end - s.start;
    }
    let mut content: Vec<(&str, &str, i64, i64)> = by.into_iter().map(|((k, n), (c, secs))| (k, n, c, secs)).collect();
    content.sort_by(|a, b| b.2.cmp(&a.2).then(b.3.cmp(&a.3)).then(a.1.to_lowercase().cmp(&b.1.to_lowercase())));
    out["content_sessions"] = json!(scanned.len());
    out["content"] = json!(content
        .into_iter()
        .map(|(kind, name, n, secs)| json!({ "kind": kind, "name": name, "sessions": n, "secs": secs }))
        .collect::<Vec<_>>());
    out["instances"] = {
        let mut by: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        for s in sess {
            if let Some((_, Some(i))) = m.meta.get(&s.id) {
                let v = by.entry(i.clone()).or_default();
                v.0 += s.end - s.start;
                v.1 += 1;
            }
        }
        json!(by.into_iter().map(|(n, (secs, c))| json!({ "name": n, "secs": secs, "sessions": c })).collect::<Vec<_>>())
    };
    out["edition"] = json!("Java Edition");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn minecraft_platform_view() {
        let db = crate::db::test_db();
        let mc = crate::procscan::MINECRAFT_KEY;
        db.upsert_game(mc, "Minecraft", "native", "java", "modrinth", None, 1000).unwrap();
        let now = crate::util::now();
        let s = |a: i64, b: i64, l: &str| {
            let id = db.start_session(mc, a).unwrap();
            db.end_session(id, b, 0).unwrap();
            db.set_session_meta(&format!("a{id}"), Some(l), Some("Example Pack")).unwrap();
            id
        };
        let a = s(now - 10_000, now - 7_000, "modrinth");
        let b = s(now - 5_000, now - 4_000, "native");
        let srv = db.start_server_session(mc, "mc:play.example.org", "play.example.org", "minecraft", None, a, now - 9_900).unwrap();
        db.end_server_session(srv, now - 8_000, 0).unwrap();
        let w = db.start_server_session(mc, "mc:world:island", "Island", "world", None, b, now - 4_900).unwrap();
        db.end_server_session(w, now - 4_100, 0).unwrap();
        db.set_server_info("mc:play.example.org", Some("Example Network · Survival"), Some("Paper 1.21.1"), None, now).unwrap();
        db.add_mc_content(&format!("a{a}"), &[("mod", "Sodium".into()), ("resourcepack", "Faithful".into())]).unwrap();
        db.add_mc_content(&format!("a{b}"), &[("mod", "Sodium".into())]).unwrap();

        let m = Model::load(&db, &Config::default()).unwrap();
        let v = view(&m, &db, "minecraft").unwrap();
        assert_eq!(v["total_secs"], 4000);
        assert_eq!(v["sessions"], 2);
        let ls = v["launchers"].as_array().unwrap();
        assert_eq!((ls[0]["launcher"].as_str(), ls[0]["secs"].as_i64()), (Some("modrinth"), Some(3000)));
        assert_eq!((ls[1]["launcher"].as_str(), ls[1]["secs"].as_i64()), (Some("native"), Some(1000)));
        let places = v["places"].as_array().unwrap();
        assert_eq!(places.len(), 2);
        // Newest first: the world, then the server with its MOTD.
        assert_eq!(places[0]["kind"], "world");
        assert_eq!(places[0]["launcher"], "native");
        assert_eq!(places[1]["motd"], "Example Network · Survival");
        assert_eq!(places[1]["address"], "play.example.org");
        assert_eq!(v["place_counts"]["server"], 1);
        assert_eq!(v["place_counts"]["world"], 1);
        assert_eq!(v["content_sessions"], 2);
        let c = v["content"].as_array().unwrap();
        assert_eq!((c[0]["name"].as_str(), c[0]["sessions"].as_i64(), c[0]["secs"].as_i64()), (Some("Sodium"), Some(2), Some(4000)));
        assert_eq!((c[1]["kind"].as_str(), c[1]["sessions"].as_i64()), (Some("resourcepack"), Some(1)));
        assert_eq!(v["instances"][0]["name"], "Example Pack");

        // Sidebar: Minecraft carries the time; Modrinth is not a tab of its own.
        let l = list(&m);
        let ids: Vec<&str> = l.as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect();
        assert_eq!(&ids[..4], &["minecraft", "roblox", "steam", "epic"]);
        assert!(!ids.contains(&"modrinth"));
        assert_eq!(l[0]["total_secs"], 4000);
        assert!(view(&m, &db, "nope").is_none());
        assert_eq!(view(&m, &db, "steam").unwrap()["total_secs"], 0);
    }
}
