//! Data hygiene: bulk game actions (ignore, hide, merge, tag, re-pull art),
//! session delete / reassign / merge, reusable rules, and an operations log
//! whose entries can be undone.
//!
//! Undo works by row capture: before an operation runs, every row it can touch
//! (selected by table + key column + key values) is copied into the log as
//! JSON. Undoing deletes the rows that now match the same selections and puts
//! the captured ones back, so the database returns to exactly what it was.
//! Config edits (the ignore list) are undone by their inverse. Destructive
//! operations also write a full `VACUUM INTO` snapshot to backups/ops/ first.

use anyhow::{bail, Context, Result};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

use crate::config::{self, Config};
use crate::db::Db;
use crate::report::{Entry, Model, Totals};
use crate::tz;
use crate::util::{fmt_duration, now};

/// Tables (and key columns) whose rows an operation may capture and restore.
const CAPTURABLE: &[(&str, &str)] = &[
    ("sessions", "id"),
    ("roblox_sessions", "id"),
    ("server_sessions", "id"),
    ("telemetry", "session_id"),
    ("session_perf", "session_id"),
    ("session_env", "session_id"),
    ("session_meta", "session_id"),
    ("mc_content", "session_id"),
    ("mango_slices", "session_id"),
    ("roblox_games", "id"),
    ("roblox_place_map", "game_id"),
    ("app_merge", "from_key"),
    ("app_merge", "into_key"),
    ("game_hidden", "game_id"),
    ("game_tags", "game_id"),
    // Only `links:<game id>` keys (checked in `restore`).
    ("meta", "k"),
];
const SESSION_TABLES: &[&str] = &["telemetry", "session_perf", "session_env", "session_meta", "mc_content", "mango_slices"];
const SNAPSHOTS_KEPT: usize = 10;

/// Rows selected by `table.col IN (vals)`.
#[derive(Debug, Clone)]
struct Sel {
    table: &'static str,
    col: &'static str,
    vals: Vec<Value>,
}

fn sel(table: &'static str, col: &'static str, vals: Vec<Value>) -> Sel {
    Sel { table, col, vals }
}

fn to_sql(v: &Value) -> rusqlite::types::Value {
    use rusqlite::types::Value as V;
    match v {
        Value::Null => V::Null,
        Value::Bool(b) => V::Integer(*b as i64),
        Value::Number(n) => match n.as_i64() {
            Some(i) => V::Integer(i),
            None => V::Real(n.as_f64().unwrap_or(0.0)),
        },
        Value::String(s) => V::Text(s.clone()),
        // A REAL captured by `from_sql`: kept as text so it round-trips exactly.
        Value::Object(o) if o.len() == 1 && o.get("real").is_some_and(Value::is_string) => {
            match o["real"].as_str().unwrap_or("").parse::<f64>() {
                Ok(f) => V::Real(f),
                Err(_) => V::Null,
            }
        }
        other => V::Text(other.to_string()),
    }
}

fn from_sql(v: rusqlite::types::ValueRef) -> Value {
    use rusqlite::types::ValueRef as R;
    match v {
        R::Null => Value::Null,
        R::Integer(i) => json!(i),
        // serde_json's default float parser is not exact (55.199999999999996
        // would come back as 55.2), so undo data carries REALs as text.
        R::Real(f) => json!({ "real": f.to_string() }),
        R::Text(t) => json!(String::from_utf8_lossy(t)),
        R::Blob(b) => json!(String::from_utf8_lossy(b)),
    }
}

fn placeholders(n: usize) -> String {
    (1..=n).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ")
}

/// Copy every row the selections match.
fn capture(db: &Db, sels: &[Sel]) -> Result<Value> {
    let mut out = Vec::new();
    for s in sels.iter().filter(|s| !s.vals.is_empty()) {
        let sql = format!("SELECT * FROM {} WHERE {} IN ({})", s.table, s.col, placeholders(s.vals.len()));
        let mut st = db.conn.prepare(&sql)?;
        let cols: Vec<String> = st.column_names().map(|c| c.to_string()).collect();
        let n = cols.len();
        let rows = st.query_map(rusqlite::params_from_iter(s.vals.iter().map(to_sql)), |r| {
            (0..n).map(|i| r.get_ref(i).map(from_sql)).collect::<rusqlite::Result<Vec<Value>>>()
        })?;
        let data: Vec<Vec<Value>> = rows.collect::<std::result::Result<_, _>>()?;
        out.push(json!({ "table": s.table, "col": s.col, "vals": s.vals, "cols": cols, "data": data }));
    }
    Ok(Value::Array(out))
}

fn ident_ok(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Put captured rows back (inside the caller's transaction).
fn restore(db: &Db, rows: &Value) -> Result<()> {
    let list = rows.as_array().context("bad undo data")?;
    // Validate everything before touching anything: undo data lives in the
    // database, which may have come from an imported bundle.
    for r in list {
        let (t, c) = (r["table"].as_str().unwrap_or(""), r["col"].as_str().unwrap_or(""));
        if !CAPTURABLE.contains(&(t, c)) {
            bail!("undo data names an unexpected table");
        }
        if !r["cols"].as_array().is_some_and(|cs| cs.iter().all(|c| c.as_str().is_some_and(ident_ok))) {
            bail!("undo data has bad column names");
        }
        if t == "meta" {
            let links_key = |v: &Value| v.as_str().is_some_and(|k| k.starts_with(LINKS_PREFIX) || k.starts_with(crate::identify::IDENT_PREFIX));
            let vals_ok = r["vals"].as_array().is_some_and(|vs| vs.iter().all(links_key));
            let k_col = r["cols"].as_array().and_then(|cs| cs.iter().position(|c| c == "k"));
            let rows_ok = r["data"].as_array().is_none_or(|rows| {
                rows.iter().all(|row| k_col.is_some_and(|i| row.get(i).is_some_and(links_key)))
            });
            if !vals_ok || !rows_ok {
                bail!("undo data touches settings it must not");
            }
        }
    }
    for r in list {
        let vals = r["vals"].as_array().cloned().unwrap_or_default();
        if vals.is_empty() {
            continue;
        }
        let sql = format!("DELETE FROM {} WHERE {} IN ({})", r["table"].as_str().unwrap(), r["col"].as_str().unwrap(), placeholders(vals.len()));
        db.conn.execute(&sql, rusqlite::params_from_iter(vals.iter().map(to_sql)))?;
    }
    for r in list {
        let cols: Vec<&str> = r["cols"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        let sql = format!("INSERT OR REPLACE INTO {} ({}) VALUES ({})", r["table"].as_str().unwrap(), cols.join(", "), placeholders(cols.len()));
        let mut st = db.conn.prepare(&sql)?;
        for row in r["data"].as_array().cloned().unwrap_or_default() {
            let row = row.as_array().cloned().unwrap_or_default();
            if row.len() != cols.len() {
                bail!("undo data row has the wrong width");
            }
            st.execute(rusqlite::params_from_iter(row.iter().map(to_sql)))?;
        }
    }
    Ok(())
}

// ------------------------------------------------------------ snapshots

pub fn ops_backup_dir() -> std::path::PathBuf {
    crate::backup::backup_dir().join("ops")
}

/// Full database copy before a destructive change; keeps the newest 10.
pub fn snapshot(db: &Db, action: &str) -> Result<String> {
    let dir = ops_backup_dir();
    std::fs::create_dir_all(&dir)?;
    let tag: String = action.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let name = format!("ops-{}-{tag}.db", chrono::Utc::now().format("%Y%m%d-%H%M%S%3f"));
    db.vacuum_into(&dir.join(&name))?;
    let mut all: Vec<String> = std::fs::read_dir(&dir)?
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .filter(|n| n.starts_with("ops-") && n.ends_with(".db"))
        .collect();
    all.sort();
    if all.len() > SNAPSHOTS_KEPT {
        for old in &all[..all.len() - SNAPSHOTS_KEPT] {
            let _ = std::fs::remove_file(dir.join(old));
        }
    }
    Ok(name)
}

// ------------------------------------------------------------ plans

#[derive(Debug, Clone)]
enum Step {
    Ignore(String),
    Unignore(Vec<String>),
    RbxHidden(i64, bool),
    AppHidden(String, bool),
    MergeApp(String, String),
    MergeRbx(i64, i64),
    /// game, tag, source ("user" for bulk edits, "rule" for tag rules).
    Tag(String, String, &'static str),
    Untag(String, String),
    DeleteSession(String),
    Reassign(String, String),
    MergeSessions(String, Vec<String>),
    RuleHit(i64, i64),
    /// meta key, new value (None deletes).
    SetMeta(String, Option<String>),
}

/// What an operation will do, before it does it.
#[derive(Default)]
struct Plan {
    changes: Vec<Value>,
    warnings: Vec<String>,
    sels: Vec<Sel>,
    steps: Vec<Step>,
    destructive: bool,
    games: HashSet<String>,
    secs: i64,
    sessions: i64,
    art: Vec<String>,
}

impl Plan {
    fn change(&mut self, id: &str, name: &str, effect: String) {
        self.changes.push(json!({ "id": id, "name": name, "effect": effect }));
    }
    fn preview(&self) -> Value {
        json!({
            "ok": true, "preview": true, "changes": self.changes,
            "totals": { "games": self.games.len(), "secs": self.secs, "sessions": self.sessions },
            "warnings": self.warnings,
        })
    }
    fn real(&self) -> bool {
        self.steps.iter().any(|s| !matches!(s, Step::RuleHit(..)))
    }
}

fn rbx_id(id: &str) -> Option<i64> {
    id.strip_prefix("rbx:").and_then(|n| n.parse().ok())
}

fn ignore_list() -> Vec<String> {
    Config::load_or_create().map(|c| c.ignore).unwrap_or_default()
}

/// A merged game's tags carry over to the game it was merged into (the
/// caller captured both games' tag rows for undo).
fn copy_tags(db: &Db, from: &str, into: &str) -> Result<()> {
    let rows: Vec<(String, String)> = db
        .conn
        .prepare("SELECT tag, source FROM game_tags WHERE game_id = ?1")?
        .query_map([from], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    for (tag, source) in rows {
        db.add_tag(into, &tag, &source)?;
    }
    Ok(())
}

/// Run a plan: snapshot (destructive only), capture, apply, log. Returns the op id.
fn execute(db: &Db, plan: &Plan, action: &str, summary: &str) -> Result<Option<i64>> {
    if !plan.real() {
        return Ok(None);
    }
    let snap = if plan.destructive { Some(snapshot(db, action)?) } else { None };
    let rows = capture(db, &plan.sels)?;
    let has_config = plan.steps.iter().any(|s| matches!(s, Step::Ignore(_) | Step::Unignore(_)));
    let before = if has_config { ignore_list() } else { vec![] };
    let tx = db.conn.unchecked_transaction()?;
    for s in &plan.steps {
        match s {
            Step::RbxHidden(g, h) => db.set_roblox_hidden(*g, *h)?,
            Step::AppHidden(g, h) => db.set_app_hidden(g, *h)?,
            Step::MergeApp(f, t) => {
                db.merge_apps(f, t)?;
                copy_tags(db, f, t)?;
            }
            Step::MergeRbx(f, t) => {
                db.merge_roblox_games(*f, *t)?;
                copy_tags(db, &format!("rbx:{f}"), &format!("rbx:{t}"))?;
            }
            Step::Tag(g, t, src) => {
                db.add_tag(g, t, src)?;
            }
            Step::Untag(g, t) => {
                db.remove_tag(g, t)?;
            }
            Step::DeleteSession(sid) => {
                if db.session_bounds(sid)?.is_some() {
                    db.delete_session(sid)?;
                }
            }
            Step::Reassign(sid, into) => reassign_session(db, sid, into)?,
            Step::MergeSessions(keeper, others) => merge_sessions(db, keeper, others)?,
            Step::RuleHit(id, n) => {
                db.conn.execute("UPDATE rules SET hits = hits + ?2, applied_at = ?3 WHERE id = ?1", params![id, n, now()])?;
            }
            Step::SetMeta(k, v) => match v {
                Some(v) => db.meta_set(k, v)?,
                None => {
                    db.conn.execute("DELETE FROM meta WHERE k = ?1", [k])?;
                }
            },
            Step::Ignore(_) | Step::Unignore(_) => {}
        }
    }
    tx.commit()?;
    // Config edits last: the database part is already safe on disk.
    for s in &plan.steps {
        match s {
            Step::Ignore(raw) => {
                config::add_ignore(raw)?;
            }
            Step::Unignore(c) => {
                config::remove_ignore(c)?;
            }
            _ => {}
        }
    }
    let after = if has_config { ignore_list() } else { vec![] };
    let added: Vec<&String> = after.iter().filter(|a| !before.contains(a)).collect();
    let removed: Vec<&String> = before.iter().filter(|b| !after.contains(b)).collect();
    let undo = json!({ "rows": rows, "config": { "ignore_added": added, "ignore_removed": removed } });
    db.conn.execute(
        "INSERT INTO ops_log(at, action, summary, undo, snapshot) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![now(), action, summary, undo.to_string(), snap],
    )?;
    Ok(Some(db.conn.last_insert_rowid()))
}

/// Undo a logged operation.
pub fn undo(db: &Db, id: i64) -> Result<()> {
    let (undo, undone): (Option<String>, Option<i64>) = db
        .conn
        .query_row("SELECT undo, undone_at FROM ops_log WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .context("no such operation")?;
    if undone.is_some() {
        bail!("that operation was already undone");
    }
    let u: Value = serde_json::from_str(undo.as_deref().context("that operation can't be undone")?)?;
    let tx = db.conn.unchecked_transaction()?;
    restore(db, &u["rows"])?;
    db.conn.execute("UPDATE ops_log SET undone_at = ?2 WHERE id = ?1", params![id, now()])?;
    tx.commit()?;
    let strs = |v: &Value| -> Vec<String> { v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default() };
    let added = strs(&u["config"]["ignore_added"]);
    if !added.is_empty() {
        config::remove_ignore(&added)?;
    }
    for r in strs(&u["config"]["ignore_removed"]) {
        config::add_ignore(&r)?;
    }
    Ok(())
}

pub fn ops_list(db: &Db, tz: chrono_tz::Tz, limit: usize) -> Result<Vec<Value>> {
    let mut st = db.conn.prepare(
        "SELECT id, at, action, summary, undo IS NOT NULL, snapshot, undone_at FROM ops_log ORDER BY id DESC LIMIT ?1",
    )?;
    let t = now();
    let rows = st.query_map([limit as i64], |r| {
        let at: i64 = r.get(1)?;
        let undone: Option<i64> = r.get(6)?;
        let has_undo: bool = r.get(4)?;
        Ok(json!({
            "id": r.get::<_, i64>(0)?, "at": at, "at_label": tz::when_label(tz, at, t),
            "action": r.get::<_, String>(2)?, "summary": r.get::<_, String>(3)?,
            "can_undo": has_undo && undone.is_none(),
            "undone_at_label": undone.map(|u| tz::when_label(tz, u, t)),
            "snapshot": r.get::<_, Option<String>>(5)?,
        }))
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

// ------------------------------------------------------------ game links

/// `meta` key prefix of a game's manual links.
pub const LINKS_PREFIX: &str = "links:";

/// Replace a game's manual links (empty list removes them), logged so it can
/// be undone. Returns the op id (None when nothing changed).
pub fn set_links(db: &Db, id: &str, name: &str, links: &[crate::gamelinks::CustomLink]) -> Result<Option<i64>> {
    let k = format!("{LINKS_PREFIX}{id}");
    let new = (!links.is_empty()).then(|| serde_json::to_string(links)).transpose()?;
    if db.meta_get(&k)? == new {
        return Ok(None);
    }
    let plan = Plan {
        sels: vec![sel("meta", "k", vec![json!(k)])],
        steps: vec![Step::SetMeta(k.clone(), new)],
        ..Default::default()
    };
    let summary = if links.is_empty() { format!("remove links of {name}") } else { format!("set {} link(s) on {name}", links.len()) };
    execute(db, &plan, "links", &summary)
}

/// Set (Some) or clear (None) a game's identification row (`ident:<id>`),
/// logged so it can be undone. Returns the op id (None when nothing changed).
pub fn set_ident(db: &Db, id: &str, name: &str, ident: Option<&crate::identify::Ident>) -> Result<Option<i64>> {
    let k = format!("{}{id}", crate::identify::IDENT_PREFIX);
    let old = db.meta_get(&k)?.and_then(|t| serde_json::from_str::<crate::identify::Ident>(&t).ok());
    let same = match (&old, ident) {
        (None, None) => true,
        (Some(a), Some(b)) => a.steam_appid == b.steam_appid && a.matched_by == b.matched_by,
        _ => false,
    };
    if same {
        return Ok(None);
    }
    let new = ident.map(serde_json::to_string).transpose()?;
    let plan = Plan {
        sels: vec![sel("meta", "k", vec![json!(k)])],
        steps: vec![Step::SetMeta(k.clone(), new)],
        ..Default::default()
    };
    let summary = match ident {
        None => format!("clear identification of {name}"),
        Some(i) => match i.steam_appid {
            Some(a) => format!("identify {name} as Steam app {a}"),
            None => format!("mark {name} as not on Steam"),
        },
    };
    execute(db, &plan, "identify", &summary)
}

// ------------------------------------------------------------ bulk game actions

#[derive(Deserialize, Default)]
pub struct BulkReq {
    pub action: String,
    #[serde(default)]
    pub ids: Vec<String>,
    pub into: Option<String>,
    pub tag: Option<String>,
    #[serde(default)]
    pub preview: bool,
    /// `art`: re-pull in HQ (SteamGridDB first) instead of a plain re-pull.
    #[serde(default)]
    pub hq: bool,
}

pub fn clean_tag(t: &str) -> Result<String> {
    let t = t.trim();
    if t.is_empty() || t.chars().count() > 40 || t.chars().any(char::is_control) {
        bail!("a tag must be 1–40 characters");
    }
    Ok(t.to_string())
}

/// Add one game's steps for `action` to the plan.
fn plan_game(plan: &mut Plan, t: &HashMap<String, Totals>, e: &Entry, action: &str, into: Option<&Entry>, tag: Option<&str>) -> Result<()> {
    let tt = t.get(&e.id).cloned().unwrap_or_default();
    let mut count = true;
    match (action, rbx_id(&e.id)) {
        ("ignore" | "hide", Some(g)) => {
            if e.hidden {
                count = false;
            } else {
                plan.sels.push(sel("roblox_games", "id", vec![json!(g)]));
                plan.steps.push(Step::RbxHidden(g, true));
                plan.change(&e.id, &e.name, "hidden from stats".into());
            }
        }
        ("unignore" | "unhide", Some(g)) => {
            if !e.hidden {
                count = false;
            } else {
                plan.sels.push(sel("roblox_games", "id", vec![json!(g)]));
                plan.steps.push(Step::RbxHidden(g, false));
                plan.change(&e.id, &e.name, "shown again".into());
            }
        }
        ("ignore", None) => {
            if e.ignored {
                count = false;
            } else {
                plan.steps.push(Step::Ignore(e.raw_name.clone().unwrap_or_else(|| e.id.clone())));
                plan.change(&e.id, &e.name, "stop tracking (added to the ignore list)".into());
            }
        }
        ("unignore", None) => {
            if !e.ignored {
                count = false;
            } else {
                let raw = e.raw_name.clone().unwrap_or_default();
                plan.steps.push(Step::Unignore(vec![raw.clone(), e.id.clone(), crate::util::stem(&raw)]));
                plan.change(&e.id, &e.name, "track again".into());
            }
        }
        ("hide" | "unhide", None) => {
            let hide = action == "hide";
            if e.hidden == hide {
                count = false;
            } else {
                plan.sels.push(sel("game_hidden", "game_id", vec![json!(e.id)]));
                plan.steps.push(Step::AppHidden(e.id.clone(), hide));
                plan.change(&e.id, &e.name, if hide { "hidden (still tracked)".into() } else { "shown again".into() });
            }
        }
        ("merge", _) => {
            let into = into.context("merge needs `into`")?;
            if into.id == e.id {
                count = false;
            } else {
                match (rbx_id(&e.id), rbx_id(&into.id)) {
                    (Some(f), Some(g)) => {
                        plan.sels.push(sel("game_tags", "game_id", vec![json!(e.id), json!(into.id)]));
                        plan.sels.push(sel("roblox_games", "id", vec![json!(f), json!(g)]));
                        plan.sels.push(sel("roblox_place_map", "game_id", vec![json!(f), json!(g)]));
                        plan.steps.push(Step::MergeRbx(f, g));
                    }
                    (None, None) => {
                        let keys = vec![json!(e.id), json!(into.id)];
                        plan.sels.push(sel("game_tags", "game_id", keys.clone()));
                        plan.sels.push(sel("app_merge", "from_key", keys.clone()));
                        plan.sels.push(sel("app_merge", "into_key", keys));
                        plan.steps.push(Step::MergeApp(e.id.clone(), into.id.clone()));
                    }
                    _ => bail!("{} and {} can't be merged: an executable can't be merged with a Roblox experience", e.name, into.name),
                }
                plan.destructive = true;
                plan.change(&e.id, &e.name, format!("merged into {} ({}, {} sessions)", into.name, fmt_duration(tt.total()), tt.sessions));
            }
        }
        ("tag" | "untag", _) => {
            let tag = tag.context("give a tag")?;
            let has = e.tags.iter().any(|x| x.eq_ignore_ascii_case(tag));
            if (action == "tag") == has {
                count = false;
            } else {
                plan.sels.push(sel("game_tags", "game_id", vec![json!(e.id)]));
                if action == "tag" {
                    plan.steps.push(Step::Tag(e.id.clone(), tag.to_string(), "user"));
                    plan.change(&e.id, &e.name, format!("tag “{tag}” added"));
                } else {
                    plan.steps.push(Step::Untag(e.id.clone(), tag.to_string()));
                    plan.change(&e.id, &e.name, format!("tag “{tag}” removed"));
                }
            }
        }
        ("art", _) => {
            plan.art.push(e.id.clone());
            plan.change(&e.id, &e.name, "re-pull artwork".into());
        }
        (a, _) => bail!("unknown action {a}"),
    }
    if count {
        plan.games.insert(e.id.clone());
        plan.secs += tt.total();
        plan.sessions += tt.sessions;
    }
    Ok(())
}

/// `POST /api/bulk`.
pub fn bulk(db: &Db, cfg: &Config, req: &BulkReq) -> Result<Value> {
    if req.ids.is_empty() {
        bail!("select at least one game");
    }
    let m = Model::load(db, cfg)?;
    let t = m.totals();
    let into = match &req.into {
        Some(i) if req.action == "merge" => Some(m.entry(i).with_context(|| format!("no such game {i}"))?),
        None if req.action == "merge" => bail!("merge needs `into`"),
        _ => None,
    };
    let tag = match (&req.tag, req.action.as_str()) {
        (Some(t), "tag" | "untag") => Some(clean_tag(t)?),
        (None, "tag" | "untag") => bail!("give a tag"),
        _ => None,
    };
    let mut plan = Plan::default();
    let mut seen = HashSet::new();
    for id in &req.ids {
        if !seen.insert(id.clone()) {
            continue;
        }
        let e = m.entry(id).with_context(|| format!("no such game {id}"))?;
        plan_game(&mut plan, &t, e, &req.action, into, tag.as_deref())?;
    }
    if let Some(i) = into {
        if i.hidden || i.ignored {
            plan.warnings.push(format!("{} is hidden or ignored: the merged time will be hidden too", i.name));
        }
    }
    if plan.changes.is_empty() {
        plan.warnings.push("nothing to change".into());
    }
    if req.preview {
        return Ok(plan.preview());
    }
    if !plan.art.is_empty() {
        crate::artwork::spawn_refresh(
            cfg.clone(),
            Some(plan.art.iter().cloned().collect()),
            crate::artwork::RefreshOpts { force: true, hq: req.hq, kinds: None },
        );
    }
    let summary = format!("{} {} game(s){}", req.action, plan.games.len(), into.map(|i| format!(" into {}", i.name)).unwrap_or_default());
    let op = execute(db, &plan, &format!("bulk:{}", req.action), &summary)?;
    Ok(json!({ "ok": true, "op_id": op, "changes": plan.changes, "warnings": plan.warnings }))
}

/// `POST /api/games/tags`: user tags on many games (not logged).
pub fn edit_tags(db: &Db, ids: &[String], add: &[String], remove: &[String]) -> Result<()> {
    let add: Vec<String> = add.iter().map(|t| clean_tag(t)).collect::<Result<_>>()?;
    let remove: Vec<String> = remove.iter().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
    if ids.is_empty() || ids.iter().any(|i| i.is_empty() || i.len() > 300) {
        bail!("give game ids");
    }
    let tx = db.conn.unchecked_transaction()?;
    for id in ids {
        for t in &add {
            db.add_tag(id, t, "user")?;
        }
        for t in &remove {
            db.remove_tag(id, t)?;
        }
    }
    tx.commit()?;
    Ok(())
}

// ------------------------------------------------------------ session operations

#[derive(Deserialize, Default)]
pub struct SessionsReq {
    pub action: String,
    #[serde(default)]
    pub ids: Vec<String>,
    pub into_game: Option<String>,
    #[serde(default)]
    pub preview: bool,
}

struct SessRow {
    sid: String,
    table: &'static str,
    n: i64,
    start: i64,
    end: i64,
    game: Option<String>,
}

fn load_session(db: &Db, m: &Model, sid: &str) -> Result<SessRow> {
    let (table, n) = Db::split_id(sid)?;
    let (start, end) = db.session_bounds(sid)?.with_context(|| format!("no such session {sid}"))?;
    let end = end.with_context(|| format!("session {sid} is still running"))?;
    let game = m
        .sessions
        .iter()
        .find(|s| s.id == sid)
        .map(|s| s.game.clone())
        .or_else(|| m.servers.iter().find(|s| s.id == sid).map(|s| s.game.clone()));
    Ok(SessRow { sid: sid.to_string(), table, n, start, end, game })
}

fn children(db: &Db, parent: i64) -> Result<Vec<i64>> {
    let mut st = db.conn.prepare("SELECT id FROM server_sessions WHERE parent_session_id = ?1")?;
    let r = st.query_map([parent], |r| r.get(0))?;
    Ok(r.collect::<std::result::Result<_, _>>()?)
}

/// Selections covering sessions and everything hanging off them.
fn session_sels(db: &Db, rows: &[&SessRow]) -> Result<Vec<Sel>> {
    let mut by: Vec<(&'static str, Vec<Value>)> = Vec::new();
    let mut push = |t: &'static str, v: Value| match by.iter_mut().find(|x| x.0 == t) {
        Some(x) => x.1.push(v),
        None => by.push((t, vec![v])),
    };
    let mut sids: Vec<Value> = Vec::new();
    for r in rows {
        push(r.table, json!(r.n));
        sids.push(json!(r.sid));
        if r.table == "sessions" {
            for c in children(db, r.n)? {
                push("server_sessions", json!(c));
                sids.push(json!(format!("s{c}")));
            }
        }
    }
    let mut out: Vec<Sel> = by.into_iter().map(|(t, v)| sel(t, "id", v)).collect();
    for t in SESSION_TABLES {
        out.push(sel(t, "session_id", sids.clone()));
    }
    Ok(out)
}

fn reassign_session(db: &Db, sid: &str, into: &str) -> Result<()> {
    let (table, n) = Db::split_id(sid)?;
    match (table, rbx_id(into)) {
        ("sessions", None) => {
            db.conn.execute("UPDATE sessions SET game_key = ?2 WHERE id = ?1", params![n, into])?;
            db.conn.execute("UPDATE server_sessions SET game_key = ?2 WHERE parent_session_id = ?1", params![n, into])?;
        }
        ("roblox_sessions", Some(g)) => {
            let rg = db.roblox_game(g)?.context("no such Roblox experience")?;
            db.conn.execute(
                "UPDATE roblox_sessions SET place_id = ?2, universe_id = ?3 WHERE id = ?1",
                params![n, rg.primary_place_id, rg.universe_id],
            )?;
        }
        _ => bail!("sessions move app → app or Roblox → Roblox only"),
    }
    Ok(())
}

/// Combine sessions into `keeper`: earliest start, latest end, telemetry
/// re-pointed with its offsets shifted, server sessions re-parented.
fn merge_sessions(db: &Db, keeper: &str, others: &[String]) -> Result<()> {
    use crate::telemetry::{self, Bucket};
    let (table, kn) = Db::split_id(keeper)?;
    let (kstart, _) = db.session_bounds(keeper)?.context("no such session")?;
    let all: Vec<String> = std::iter::once(keeper.to_string()).chain(others.iter().cloned()).collect();
    let (mut end, mut last) = (0i64, 0i64);
    for s in &all {
        let (_, n) = Db::split_id(s)?;
        let (e, l): (Option<i64>, i64) =
            db.conn.query_row(&format!("SELECT ended_at, last_seen FROM {table} WHERE id = ?1"), [n], |r| Ok((r.get(0)?, r.get(1)?)))?;
        end = end.max(e.unwrap_or(l));
        last = last.max(l);
    }
    let vram_total = all.iter().find_map(|s| telemetry::load_summary(db, s).ok().flatten().and_then(|p| p.vram_total_mb));
    let mut moved = false;
    for o in others {
        let (_, on) = Db::split_id(o)?;
        let (ostart, _) = db.session_bounds(o)?.context("no such session")?;
        let shift = ostart - kstart;
        let have: HashSet<i64> = telemetry::timeline(db, keeper)?.iter().map(|b| b.offset_sec).collect();
        let rows: Vec<Bucket> = telemetry::timeline(db, o)?
            .into_iter()
            .map(|b| Bucket { offset_sec: b.offset_sec + shift, ..b })
            .filter(|b| !have.contains(&b.offset_sec))
            .collect();
        moved |= !rows.is_empty();
        telemetry::store_buckets(db, keeper, &rows)?;
        db.conn.execute(
            "INSERT OR IGNORE INTO mc_content(session_id, kind, name) SELECT ?2, kind, name FROM mc_content WHERE session_id = ?1",
            params![o, keeper],
        )?;
        db.conn.execute(
            "INSERT OR IGNORE INTO mango_slices(path, session_id, stats, driver, kernel)
             SELECT path, ?2, stats, driver, kernel FROM mango_slices WHERE session_id = ?1",
            params![o, keeper],
        )?;
        for t in ["session_env", "session_meta", "session_perf"] {
            db.conn.execute(
                &format!("UPDATE {t} SET session_id = ?2 WHERE session_id = ?1 AND NOT EXISTS (SELECT 1 FROM {t} WHERE session_id = ?2)"),
                params![o, keeper],
            )?;
        }
        if table == "sessions" {
            db.conn.execute("UPDATE server_sessions SET parent_session_id = ?2 WHERE parent_session_id = ?1", params![on, kn])?;
        }
        for t in SESSION_TABLES {
            db.conn.execute(&format!("DELETE FROM {t} WHERE session_id = ?1"), [o])?;
        }
        db.conn.execute(&format!("DELETE FROM {table} WHERE id = ?1"), [on])?;
    }
    db.conn.execute(&format!("UPDATE {table} SET ended_at = ?2, last_seen = ?3 WHERE id = ?1"), params![kn, end, last.max(end)])?;
    if moved {
        // The combined timeline describes the merged session; exact MangoHud
        // statistics described only one part of it.
        let rows = telemetry::timeline(db, keeper)?;
        let mut s = telemetry::summary_from_buckets(&rows, 2);
        s.vram_total_mb = vram_total;
        db.conn.execute("UPDATE session_perf SET mango_ingested = 0 WHERE session_id = ?1", [keeper])?;
        telemetry::store_summary(db, keeper, &s)?;
    }
    Ok(())
}

/// `POST /api/sessions/bulk`.
pub fn sessions_bulk(db: &Db, cfg: &Config, req: &SessionsReq) -> Result<Value> {
    if req.ids.is_empty() {
        bail!("select at least one session");
    }
    let m = Model::load(db, cfg)?;
    let mut ids: Vec<String> = Vec::new();
    for i in &req.ids {
        if !ids.contains(i) {
            ids.push(i.clone());
        }
    }
    let rows: Vec<SessRow> = ids.iter().map(|s| load_session(db, &m, s)).collect::<Result<_>>()?;
    let name_of = |g: &Option<String>| g.as_deref().and_then(|g| m.entry(g)).map(|e| e.name.clone()).unwrap_or_else(|| "unknown game".into());
    let when = |r: &SessRow| format!("{} ({})", tz::when_label(m.tz, r.start, m.now), fmt_duration(r.end - r.start));
    let mut plan = Plan { destructive: true, ..Default::default() };
    for r in &rows {
        plan.sessions += 1;
        plan.secs += r.end - r.start;
        if let Some(g) = &r.game {
            plan.games.insert(g.clone());
        }
    }
    let refs: Vec<&SessRow> = rows.iter().collect();
    let action = req.action.as_str();
    match action {
        "delete" => {
            // Server sessions under a game session deleted in the same batch go with it.
            let parents: HashSet<i64> = rows.iter().filter(|r| r.table == "sessions").map(|r| r.n).collect();
            plan.sels = session_sels(db, &refs)?;
            for r in &rows {
                let under_deleted = r.table == "server_sessions"
                    && db
                        .conn
                        .query_row("SELECT parent_session_id FROM server_sessions WHERE id = ?1", [r.n], |x| x.get::<_, Option<i64>>(0))?
                        .is_some_and(|p| parents.contains(&p));
                plan.change(&r.sid, &name_of(&r.game), format!("delete {}", when(r)));
                if !under_deleted {
                    plan.steps.push(Step::DeleteSession(r.sid.clone()));
                }
                if r.table == "sessions" && !children(db, r.n)?.is_empty() {
                    plan.warnings.push(format!("{}: its server sessions are deleted too", when(r)));
                }
            }
        }
        "reassign" => {
            let into = req.into_game.as_deref().context("reassign needs `into_game`")?;
            let target = m.entry(into).with_context(|| format!("no such game {into}"))?;
            plan.sels = session_sels(db, &refs)?;
            for r in &rows {
                if !matches!((r.table, rbx_id(into)), ("sessions", None) | ("roblox_sessions", Some(_))) {
                    bail!("{} can't move to {}: sessions move app → app or Roblox → Roblox", r.sid, target.name);
                }
                if r.game.as_deref() == Some(into) {
                    plan.warnings.push(format!("{} already belongs to {}", when(r), target.name));
                    continue;
                }
                plan.change(&r.sid, &name_of(&r.game), format!("move {} to {}", when(r), target.name));
                plan.steps.push(Step::Reassign(r.sid.clone(), into.to_string()));
            }
            plan.games.insert(into.to_string());
        }
        "merge" => {
            if rows.len() < 2 {
                bail!("select at least two sessions to merge");
            }
            let t0 = rows[0].table;
            if t0 == "server_sessions" || rows.iter().any(|r| r.table != t0) {
                bail!("merge game sessions of one kind (apps or Roblox), not server sessions");
            }
            let g0 = rows[0].game.clone();
            if g0.is_none() || rows.iter().any(|r| r.game != g0) {
                bail!("all sessions must belong to the same game");
            }
            let mut sorted: Vec<&SessRow> = rows.iter().collect();
            sorted.sort_by_key(|r| (r.start, r.n));
            let keeper = sorted[0];
            let end = sorted.iter().map(|r| r.end).max().unwrap_or(keeper.end);
            // Time actually covered (overlaps counted once).
            let mut covered = 0;
            let mut cur: Option<(i64, i64)> = None;
            for r in &sorted {
                cur = match cur {
                    Some((a, b)) if r.start <= b => Some((a, b.max(r.end))),
                    Some((a, b)) => {
                        covered += b - a;
                        Some((r.start, r.end))
                    }
                    None => Some((r.start, r.end)),
                };
            }
            covered += cur.map(|(a, b)| b - a).unwrap_or(0);
            let gap = (end - keeper.start) - covered;
            if gap > 0 {
                plan.warnings.push(format!("the {} between these sessions will count as playtime", fmt_duration(gap)));
            }
            plan.sels = session_sels(db, &sorted)?;
            plan.change(
                &keeper.sid,
                &name_of(&keeper.game),
                format!(
                    "{} sessions become one: {} ({})",
                    sorted.len(),
                    tz::session_label(m.tz, keeper.start, end, m.now).0,
                    fmt_duration(end - keeper.start)
                ),
            );
            plan.steps.push(Step::MergeSessions(keeper.sid.clone(), sorted[1..].iter().map(|r| r.sid.clone()).collect()));
        }
        a => bail!("unknown action {a}"),
    }
    if req.preview {
        return Ok(plan.preview());
    }
    let summary = format!("{action} {} session(s)", rows.len());
    let op = execute(db, &plan, &format!("sessions:{action}"), &summary)?;
    Ok(json!({ "ok": true, "op_id": op, "changes": plan.changes, "warnings": plan.warnings }))
}

// ------------------------------------------------------------ rules

pub const RULE_KINDS: &[&str] = &["merge", "ignore", "hide", "tag"];

/// Case-insensitive glob over a game's key, raw name and display name.
pub fn rule_matches(pattern: &str, e: &Entry) -> bool {
    let p = pattern.trim().to_lowercase();
    if p.is_empty() {
        return false;
    }
    [Some(e.id.as_str()), e.raw_name.as_deref(), Some(e.name.as_str())]
        .into_iter()
        .flatten()
        .any(|t| crate::util::glob_match(&p, &t.to_lowercase()))
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub id: i64,
    pub kind: String,
    pub pattern: String,
    pub target: Option<String>,
    pub enabled: bool,
    pub hits: i64,
    pub applied_at: Option<i64>,
}

pub fn rules(db: &Db) -> Result<Vec<Rule>> {
    let mut st = db.conn.prepare("SELECT id, kind, pattern, target, enabled, hits, applied_at FROM rules ORDER BY id")?;
    let rows = st.query_map([], |r| {
        Ok(Rule {
            id: r.get(0)?,
            kind: r.get(1)?,
            pattern: r.get(2)?,
            target: r.get(3)?,
            enabled: r.get::<_, i64>(4)? != 0,
            hits: r.get(5)?,
            applied_at: r.get(6)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

pub fn rules_json(db: &Db, m: &Model) -> Result<Vec<Value>> {
    Ok(rules(db)?
        .into_iter()
        .map(|r| {
            let target_name = match r.kind.as_str() {
                "merge" => r.target.as_deref().and_then(|t| m.entry(t)).map(|e| e.name.clone()),
                _ => None,
            };
            json!({
                "id": r.id, "kind": r.kind, "pattern": r.pattern, "target": r.target, "target_name": target_name,
                "enabled": r.enabled, "hits": r.hits,
                "applied_label": r.applied_at.map(|t| tz::when_label(m.tz, t, m.now)),
            })
        })
        .collect())
}

pub fn add_rule(db: &Db, kind: &str, pattern: &str, target: Option<&str>) -> Result<i64> {
    if !RULE_KINDS.contains(&kind) {
        bail!("rule kind must be one of {RULE_KINDS:?}");
    }
    let pattern = pattern.trim();
    if pattern.is_empty() || pattern.len() > 200 || pattern.chars().any(char::is_control) {
        bail!("give a pattern (up to 200 characters)");
    }
    if pattern.chars().all(|c| c == '*') {
        bail!("a pattern of only * would match every game");
    }
    let target = target.map(str::trim).filter(|t| !t.is_empty());
    let target = match kind {
        "merge" => {
            let t = target.context("a merge rule needs a target game")?;
            let exists = match rbx_id(t) {
                Some(g) => db.roblox_game(g)?.is_some(),
                None => db.game_names(t)?.is_some(),
            };
            if !exists {
                bail!("no such game {t}");
            }
            Some(t.to_string())
        }
        "tag" => Some(clean_tag(target.context("a tag rule needs a tag")?)?),
        _ => None,
    };
    db.conn.execute(
        "INSERT INTO rules(kind, pattern, target, enabled, created_at) VALUES (?1, ?2, ?3, 1, ?4)",
        params![kind, pattern, target, now()],
    )?;
    Ok(db.conn.last_insert_rowid())
}

pub fn set_rule_enabled(db: &Db, id: i64, enabled: bool) -> Result<()> {
    if db.conn.execute("UPDATE rules SET enabled = ?2 WHERE id = ?1", params![id, enabled as i64])? == 0 {
        bail!("no such rule");
    }
    Ok(())
}

pub fn delete_rule(db: &Db, id: i64) -> Result<()> {
    if db.conn.execute("DELETE FROM rules WHERE id = ?1", [id])? == 0 {
        bail!("no such rule");
    }
    Ok(())
}

/// Plan every enabled rule against the library (or only `only` game ids).
fn plan_rules(db: &Db, m: &Model, only: Option<&HashSet<String>>) -> Result<Plan> {
    let t = m.totals();
    let mut plan = Plan::default();
    let mut merged: HashSet<String> = HashSet::new();
    for r in rules(db)?.into_iter().filter(|r| r.enabled) {
        let into = match r.kind.as_str() {
            "merge" => match r.target.as_deref().and_then(|x| m.entry(x)) {
                Some(e) => Some(e),
                None => {
                    plan.warnings.push(format!("rule #{}: its target game no longer exists", r.id));
                    continue;
                }
            },
            _ => None,
        };
        let mut hits = 0;
        for e in m.entries.iter().filter(|e| only.is_none_or(|s| s.contains(&e.id))) {
            if !rule_matches(&r.pattern, e) || into.is_some_and(|i| i.id == e.id) {
                continue;
            }
            if into.is_some_and(|i| rbx_id(&i.id).is_some() != rbx_id(&e.id).is_some()) {
                continue;
            }
            // One merge per game, even if several rules match it.
            if r.kind == "merge" && !merged.insert(e.id.clone()) {
                continue;
            }
            let before = plan.changes.len();
            let steps_before = plan.steps.len();
            plan_game(&mut plan, &t, e, &r.kind, into, r.target.as_deref())?;
            // Tags a rule adds are stored as "rule" tags, so a user tag still wins.
            for s in &mut plan.steps[steps_before..] {
                if let Step::Tag(_, _, src) = s {
                    *src = "rule";
                }
            }
            if plan.changes.len() > before {
                hits += 1;
                if let Some(c) = plan.changes.last_mut() {
                    c["effect"] = json!(format!("rule #{}: {}", r.id, c["effect"].as_str().unwrap_or("")));
                }
            }
        }
        if hits > 0 {
            plan.steps.push(Step::RuleHit(r.id, hits));
        }
    }
    Ok(plan)
}

/// `POST /api/rules/apply`.
pub fn apply_rules(db: &Db, cfg: &Config, preview: bool) -> Result<Value> {
    let m = Model::load(db, cfg)?;
    let plan = plan_rules(db, &m, None)?;
    if preview {
        return Ok(plan.preview());
    }
    let op = execute(db, &plan, "rules:apply", &format!("rules changed {} game(s)", plan.games.len()))?;
    Ok(json!({ "ok": true, "op_id": op, "changes": plan.changes, "warnings": plan.warnings }))
}

/// Daemon hook (every 60 s): apply rules to games discovered since the last run.
pub fn auto_apply(db: &Db, cfg: &Config) -> Result<usize> {
    let t = now();
    let since: i64 = match db.meta_get("rules_since")? {
        Some(v) => v.parse().unwrap_or(t),
        None => {
            db.meta_set("rules_since", &t.to_string())?;
            return Ok(0);
        }
    };
    let enabled: i64 = db.conn.query_row("SELECT COUNT(*) FROM rules WHERE enabled = 1", [], |r| r.get(0))?;
    let fresh: Vec<String> = {
        let mut st = db
            .conn
            .prepare("SELECT key FROM games WHERE first_seen > ?1 UNION ALL SELECT 'rbx:' || id FROM roblox_games WHERE created_at > ?1")?;
        let r = st.query_map([since], |r| r.get::<_, String>(0))?;
        r.collect::<std::result::Result<_, _>>()?
    };
    db.meta_set("rules_since", &t.to_string())?;
    if enabled == 0 || fresh.is_empty() {
        return Ok(0);
    }
    let m = Model::load(db, cfg)?;
    let only: HashSet<String> = fresh.into_iter().collect();
    let plan = plan_rules(db, &m, Some(&only))?;
    if !plan.real() {
        return Ok(0);
    }
    execute(db, &plan, "rules:auto", &format!("rules applied to {} new game(s)", plan.games.len()))?;
    Ok(plan.changes.len())
}

// ------------------------------------------------------------ manage flags

/// Launchers, helpers, crash handlers, anti-cheat, updaters, redistributables.
pub fn looks_like_helper(cfg: &Config, raw: &str, name: &str, exe: Option<&str>) -> bool {
    const WORDS: &[&str] = &[
        "launcher", "helper", "crash", "reporter", "anticheat", "anti-cheat", "battleye", "updater", "redist", "setup",
        "install", "bootstrap", "webhelper", "cefprocess", "service", "overlay", "directx", "dotnet",
    ];
    if cfg.is_builtin_ignored(raw) || crate::config::is_stub(raw) {
        return true;
    }
    let base = exe.map(crate::util::basename).unwrap_or("");
    [raw, name, base].iter().any(|s| {
        let l = s.to_lowercase();
        WORDS.iter().any(|w| l.contains(w)) || l.ends_with("_eac.exe") || l.ends_with("_be.exe")
    })
}

/// Manage-page filters for one game.
pub fn flags(cfg: &Config, e: &Entry, total: i64) -> Value {
    json!({
        "zero": total == 0,
        "short": total < 300,
        "helper": e.kind == "app" && looks_like_helper(cfg, e.raw_name.as_deref().unwrap_or(""), &e.name, e.exe_path.as_deref()),
        "no_art": !(e.has_art || e.has_cover || e.has_banner),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(db: &Db, sql: &str) -> i64 {
        db.conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// Every row of every table operations touch, for exact before/after comparisons.
    fn dump(db: &Db) -> String {
        let mut s = String::new();
        for t in [
            "sessions", "roblox_sessions", "server_sessions", "telemetry", "session_perf", "session_env", "session_meta", "mc_content",
            "mango_slices", "roblox_games", "roblox_place_map", "app_merge", "game_hidden", "game_tags",
        ] {
            let mut st = db.conn.prepare(&format!("SELECT * FROM {t}")).unwrap();
            let n = st.column_count();
            let mut rows: Vec<String> = st
                .query_map([], |r| Ok((0..n).map(|i| format!("{:?}", r.get_ref(i).unwrap())).collect::<Vec<_>>().join("|")))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            rows.sort();
            s += &format!("{t}:{}\n", rows.join(";"));
        }
        s
    }

    fn app_session(db: &Db, key: &str, a: i64, b: i64) -> i64 {
        let id = db.start_session(key, a).unwrap();
        db.end_session(id, b, 0).unwrap();
        id
    }

    fn bucket(o: i64, f: f64) -> crate::telemetry::Bucket {
        crate::telemetry::Bucket {
            offset_sec: o,
            bucket_secs: 5,
            fps: Some(f),
            frametime_ms: None,
            cpu_pct: Some(10.0),
            gpu_pct: None,
            ram_mb: None,
            vram_mb: None,
            hw: Default::default(),
        }
    }

    fn fixture(db: &Db) -> (i64, i64, i64) {
        db.upsert_game("wine:alpha.exe", "Alpha.exe", "wine", "/g/Alpha.exe", "wine", None, 1).unwrap();
        db.upsert_game("wine:beta.exe", "Beta.exe", "wine", "/g/Beta.exe", "wine", None, 1).unwrap();
        let a1 = app_session(db, "wine:alpha.exe", 10_000, 11_000);
        let a2 = app_session(db, "wine:alpha.exe", 12_000, 12_600);
        let b1 = app_session(db, "wine:beta.exe", 20_000, 21_000);
        crate::telemetry::store_buckets(db, &format!("a{a1}"), &[bucket(0, 60.0), bucket(5, 61.0)]).unwrap();
        crate::telemetry::store_buckets(db, &format!("a{a2}"), &[bucket(0, 90.0), bucket(5, 91.5)]).unwrap();
        db.conn
            .execute("INSERT INTO session_perf(session_id, avg_fps, sample_count, updated_at) VALUES (?1, 55.199999999999996, 4, 1)", [format!("a{a2}")])
            .unwrap();
        db.conn.execute("INSERT INTO session_env(session_id, kernel, recorded_at) VALUES (?1, '6.1', 1)", [format!("a{a2}")]).unwrap();
        db.set_session_meta(&format!("a{a2}"), Some("wine"), Some("inst")).unwrap();
        db.add_mc_content(&format!("a{a2}"), &[("mod", "x".into())]).unwrap();
        db.conn.execute("INSERT INTO mango_slices(path, session_id, stats) VALUES ('/l.csv', ?1, '{}')", [format!("a{a2}")]).unwrap();
        let s = db.start_server_session("wine:alpha.exe", "srv:x", "x.example.org", "source", None, a2, 12_100).unwrap();
        db.end_server_session(s, 12_500, 0).unwrap();
        crate::telemetry::store_buckets(db, &format!("s{s}"), &[bucket(0, 88.0)]).unwrap();
        (a1, a2, b1)
    }

    #[test]
    fn session_delete_merge_reassign_undo_exactly() {
        let (_g, _root) = crate::util::test_env();
        let db = crate::db::test_db();
        let cfg = Config::default();
        let (a1, a2, b1) = fixture(&db);
        let original = dump(&db);

        // Delete a2 (with its server session and telemetry), then undo.
        let ids = vec![format!("a{a2}")];
        let p = sessions_bulk(&db, &cfg, &SessionsReq { action: "delete".into(), ids: ids.clone(), preview: true, ..Default::default() }).unwrap();
        assert_eq!(p["totals"]["sessions"], json!(1));
        assert_eq!(dump(&db), original, "preview changes nothing");
        let r = sessions_bulk(&db, &cfg, &SessionsReq { action: "delete".into(), ids, ..Default::default() }).unwrap();
        let op = r["op_id"].as_i64().unwrap();
        assert_eq!(count(&db, "SELECT COUNT(*) FROM server_sessions"), 0);
        assert_eq!(count(&db, &format!("SELECT COUNT(*) FROM telemetry WHERE session_id = 'a{a2}'")), 0);
        undo(&db, op).unwrap();
        assert_eq!(dump(&db), original);
        assert!(undo(&db, op).is_err(), "undo twice");
        assert_eq!(std::fs::read_dir(ops_backup_dir()).unwrap().count(), 1, "safety snapshot written");

        // Merge a1 + a2: one session 10000..12600, a2's telemetry shifted by 2000 s.
        let ids = vec![format!("a{a2}"), format!("a{a1}")];
        let p = sessions_bulk(&db, &cfg, &SessionsReq { action: "merge".into(), ids: ids.clone(), preview: true, ..Default::default() }).unwrap();
        assert!(p["warnings"][0].as_str().unwrap().contains("count as playtime"));
        let r = sessions_bulk(&db, &cfg, &SessionsReq { action: "merge".into(), ids, ..Default::default() }).unwrap();
        assert_eq!(db.session_bounds(&format!("a{a1}")).unwrap(), Some((10_000, Some(12_600))));
        assert!(db.session_bounds(&format!("a{a2}")).unwrap().is_none());
        let offs: Vec<i64> = crate::telemetry::timeline(&db, &format!("a{a1}")).unwrap().iter().map(|b| b.offset_sec).collect();
        assert_eq!(offs, vec![0, 5, 2000, 2005]);
        assert_eq!(count(&db, "SELECT parent_session_id FROM server_sessions"), a1, "server session follows the keeper");
        assert_eq!(count(&db, &format!("SELECT COUNT(*) FROM session_env WHERE session_id = 'a{a1}'")), 1);
        assert!(crate::telemetry::load_summary(&db, &format!("a{a1}")).unwrap().unwrap().avg_fps.is_some());
        undo(&db, r["op_id"].as_i64().unwrap()).unwrap();
        assert_eq!(dump(&db), original);

        // Reassign b1 to alpha, then undo.
        let req = SessionsReq { action: "reassign".into(), ids: vec![format!("a{b1}")], into_game: Some("wine:alpha.exe".into()), ..Default::default() };
        let r = sessions_bulk(&db, &cfg, &req).unwrap();
        assert_eq!(count(&db, "SELECT COUNT(*) FROM sessions WHERE game_key = 'wine:beta.exe'"), 0);
        undo(&db, r["op_id"].as_i64().unwrap()).unwrap();
        assert_eq!(dump(&db), original);
        let bad = SessionsReq { action: "reassign".into(), ids: vec![format!("a{b1}")], into_game: Some("rbx:1".into()), ..Default::default() };
        assert!(sessions_bulk(&db, &cfg, &bad).is_err());
    }

    #[test]
    fn game_merges_hide_tag_ignore_and_undo() {
        let (_g, _root) = crate::util::test_env();
        let db = crate::db::test_db();
        let cfg = Config::default();
        fixture(&db);
        let g1 = db.ensure_game_for_place(500, Some(50), Some("Exp One")).unwrap();
        let g2 = db.ensure_game_for_place(600, Some(60), Some("Exp Two")).unwrap();
        let r = db.start_rsession(600, Some(60), 30_000).unwrap();
        db.end_rsession(r, 31_000, 0).unwrap();
        db.add_tag("wine:beta.exe", "Racing", "user").unwrap();
        db.add_tag(&format!("rbx:{g2}"), "Obby", "roblox").unwrap();
        let original = dump(&db);
        let req = |action: &str, ids: Vec<String>, into: Option<String>, tag: Option<&str>| BulkReq {
            action: action.into(),
            ids,
            into,
            tag: tag.map(str::to_string),
            preview: false,
            hq: false,
        };

        let r = bulk(&db, &cfg, &req("merge", vec!["wine:beta.exe".into()], Some("wine:alpha.exe".into()), None)).unwrap();
        assert_eq!(db.app_merges().unwrap(), vec![("wine:beta.exe".to_string(), "wine:alpha.exe".to_string())]);
        assert_eq!(db.all_tags().unwrap()["wine:alpha.exe"], vec!["Racing".to_string()], "tags follow a merge");
        undo(&db, r["op_id"].as_i64().unwrap()).unwrap();
        assert_eq!(dump(&db), original);

        let r = bulk(&db, &cfg, &req("merge", vec![format!("rbx:{g2}")], Some(format!("rbx:{g1}")), None)).unwrap();
        assert!(db.roblox_game(g2).unwrap().is_none());
        assert_eq!(db.game_for_place(600).unwrap(), Some(g1));
        assert_eq!(db.all_tags().unwrap()[&format!("rbx:{g1}")], vec!["Obby".to_string()]);
        undo(&db, r["op_id"].as_i64().unwrap()).unwrap();
        assert_eq!(dump(&db), original);
        assert!(bulk(&db, &cfg, &req("merge", vec![format!("rbx:{g2}")], Some("wine:alpha.exe".into()), None)).is_err());

        let r = bulk(&db, &cfg, &req("hide", vec!["wine:alpha.exe".into(), format!("rbx:{g1}")], None, None)).unwrap();
        let m = Model::load(&db, &cfg).unwrap();
        assert!(m.entry("wine:alpha.exe").unwrap().hidden && m.entry(&format!("rbx:{g1}")).unwrap().hidden);
        undo(&db, r["op_id"].as_i64().unwrap()).unwrap();
        let r = bulk(&db, &cfg, &req("tag", vec!["wine:alpha.exe".into()], None, Some(" Shooter "))).unwrap();
        assert_eq!(db.all_tags().unwrap()["wine:alpha.exe"], vec!["Shooter".to_string()]);
        undo(&db, r["op_id"].as_i64().unwrap()).unwrap();
        assert_eq!(dump(&db), original);

        // Ignore goes to config.toml (in the test env) and back.
        let r = bulk(&db, &cfg, &req("ignore", vec!["wine:beta.exe".into()], None, None)).unwrap();
        assert!(Config::load_or_create().unwrap().ignore.contains(&"Beta.exe".to_string()));
        undo(&db, r["op_id"].as_i64().unwrap()).unwrap();
        assert!(Config::load_or_create().unwrap().ignore.is_empty());
        assert_eq!(ops_list(&db, cfg.tz(), 20).unwrap().len(), 5);
    }

    #[test]
    fn rules_match_and_apply() {
        let (_g, _root) = crate::util::test_env();
        let db = crate::db::test_db();
        let cfg = Config::default();
        fixture(&db);
        db.upsert_game("wine:gamelauncher.exe", "GameLauncher.exe", "wine", "x", "wine", None, 1).unwrap();
        app_session(&db, "wine:gamelauncher.exe", 40_000, 40_100);
        let m = Model::load(&db, &cfg).unwrap();
        let e = m.entry("wine:gamelauncher.exe").unwrap();
        assert!(rule_matches("*launcher*", e));
        assert!(rule_matches("WINE:GAME*", e));
        assert!(!rule_matches("beta*", e));
        assert!(add_rule(&db, "merge", "x*", Some("wine:nope.exe")).is_err());
        assert!(add_rule(&db, "zap", "x*", None).is_err());
        assert!(add_rule(&db, "hide", "**", None).is_err());
        let hide = add_rule(&db, "hide", "*launcher*", None).unwrap();
        add_rule(&db, "tag", "alpha*", Some("Favourite")).unwrap();
        add_rule(&db, "merge", "beta*", Some("wine:alpha.exe")).unwrap();
        let p = apply_rules(&db, &cfg, true).unwrap();
        assert_eq!(p["changes"].as_array().unwrap().len(), 3);
        assert!(db.hidden_apps().unwrap().is_empty());
        let r = apply_rules(&db, &cfg, false).unwrap();
        assert!(db.hidden_apps().unwrap().contains("wine:gamelauncher.exe"));
        assert_eq!(db.app_merges().unwrap().len(), 1);
        assert_eq!(rules(&db).unwrap().iter().find(|r| r.id == hide).unwrap().hits, 1);
        undo(&db, r["op_id"].as_i64().unwrap()).unwrap();
        assert!(db.app_merges().unwrap().is_empty() && db.hidden_apps().unwrap().is_empty());
        // Auto-apply only touches games discovered after its first run.
        assert_eq!(auto_apply(&db, &cfg).unwrap(), 0);
        db.conn.execute("UPDATE meta SET v = '0' WHERE k = 'rules_since'", []).unwrap();
        assert!(auto_apply(&db, &cfg).unwrap() > 0);
        set_rule_enabled(&db, hide, false).unwrap();
        delete_rule(&db, hide).unwrap();
        assert!(delete_rule(&db, hide).is_err());
        assert!(looks_like_helper(&cfg, "GameLauncher.exe", "GameLauncher", None));
        assert!(looks_like_helper(&cfg, "Foo_EAC.exe", "Foo", None));
        assert!(!looks_like_helper(&cfg, "Alpha.exe", "Alpha", Some("/g/Alpha.exe")));
    }

    #[test]
    fn rule_tags_are_rule_source_and_user_tags_win() {
        let (_g, _root) = crate::util::test_env();
        let db = crate::db::test_db();
        let cfg = Config::default();
        fixture(&db);
        db.add_tag("wine:beta.exe", "FAVOURITE", "user").unwrap();
        add_rule(&db, "tag", "alpha*", Some("Favourite")).unwrap();
        add_rule(&db, "tag", "beta*", Some("Favourite")).unwrap();
        let tag_rows = |db: &Db| -> Vec<(String, String, String)> {
            db.conn
                .prepare("SELECT game_id, tag, source FROM game_tags ORDER BY game_id, tag")
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        };
        let before = dump(&db);
        let r = apply_rules(&db, &cfg, false).unwrap();
        assert_eq!(
            tag_rows(&db),
            vec![
                ("wine:alpha.exe".into(), "Favourite".into(), "rule".into()),
                ("wine:beta.exe".into(), "FAVOURITE".into(), "user".into()),
            ],
            "rule tags are stored as rule; the user's spelling and source are kept"
        );
        // A rule tag never overwrites a user tag; a user tag takes over a rule tag.
        assert!(!db.add_tag("wine:beta.exe", "favourite", "rule").unwrap());
        assert!(db.add_tag("wine:alpha.exe", "favourite", "user").unwrap());
        assert_eq!(tag_rows(&db)[0], ("wine:alpha.exe".into(), "favourite".into(), "user".into()));
        db.remove_tag("wine:alpha.exe", "favourite").unwrap();
        db.add_tag("wine:alpha.exe", "Favourite", "rule").unwrap();
        undo(&db, r["op_id"].as_i64().unwrap()).unwrap();
        assert_eq!(dump(&db), before, "undo restores tags exactly");
    }
}
