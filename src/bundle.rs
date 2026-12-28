//! State bundles: one `.tar` holding everything pb-track knows, for moving
//! from a desktop to a server (or back) and for the desktop agent's pushes.
//!
//! Layout: `manifest.json`, `db/pb-track.db` (a `VACUUM INTO` snapshot),
//! `config/config.toml` (secrets stripped unless asked), `config/baseline.json`
//! (if present) and `media/<file>` (artwork cache, optional).
//!
//! Bundles are built in, and read from, temporary files under the cache dir,
//! so neither side holds a whole bundle in memory.

use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OpenFlags};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::db::{Db, SCHEMA_VERSION};
use crate::tar;

pub const FORMAT: &str = "pb-track-bundle";
const MAX_MEDIA_FILE: u64 = 16 << 20;

/// Scratch space for bundles (removed on drop).
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Result<TempDir> {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = tmp_root().join(format!("{tag}-{}-{}-{n}", std::process::id(), crate::util::now()));
        std::fs::create_dir_all(&p)?;
        Ok(TempDir(p))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn tmp_root() -> PathBuf {
    crate::util::cache_dir().join("pb-track/tmp")
}

/// Remove scratch files left behind by a crash (older than a day).
pub fn clean_tmp() {
    if let Ok(rd) = std::fs::read_dir(tmp_root()) {
        for e in rd.flatten() {
            let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d.as_secs() > 86400);
            if old {
                let p = e.path();
                let _ = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ExportOpts {
    pub media: bool,
    pub include_secrets: bool,
}

/// config.toml with the sync token and SteamGridDB key blanked.
pub fn strip_secrets(text: &str) -> Result<String> {
    let mut doc: toml_edit::DocumentMut = text.parse().context("config.toml does not parse")?;
    if doc.get("steamgriddb_api_key").is_some() {
        doc["steamgriddb_api_key"] = toml_edit::value("");
    }
    if let Some(t) = doc.get_mut("sync").and_then(|s| s.as_table_like_mut()) {
        if t.get("token").is_some() {
            t.insert("token", toml_edit::value(""));
        }
    }
    Ok(doc.to_string())
}

/// Media files worth bundling: flat, regular, sane names and sizes.
pub fn media_files() -> Vec<(String, PathBuf, u64, i64)> {
    let mut v: Vec<(String, PathBuf, u64, i64)> = std::fs::read_dir(crate::media::media_dir())
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_str()?.to_string();
                    let md = e.metadata().ok()?;
                    let ok = md.is_file() && !name.starts_with('.') && name.len() <= 100 && tar::valid_path(&name) && md.len() <= MAX_MEDIA_FILE;
                    let mtime = md.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
                    ok.then(|| (name, e.path(), md.len(), mtime))
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// A cheap fingerprint of the media cache (names, sizes, mtimes).
pub fn media_signature() -> String {
    let mut s = String::new();
    for (n, _, size, mt) in media_files() {
        s += &format!("{n}:{size}:{mt}\n");
    }
    crate::util::hex(&crate::util::sha256(s.as_bytes()))
}

/// Write a bundle to `out`. Returns the manifest.
pub fn export(db: &Db, opts: ExportOpts, out: &Path) -> Result<Value> {
    let tmp = TempDir::new("export")?;
    let snap = tmp.0.join("pb-track.db");
    db.vacuum_into(&snap)?;
    let schema: i64 = db.conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let config = std::fs::read_to_string(crate::config::config_path()).ok();
    let config = match config {
        Some(c) if !opts.include_secrets => Some(strip_secrets(&c)?),
        c => c,
    };
    let baseline = crate::catalog::default_path();
    let media = if opts.media { media_files() } else { vec![] };
    let files = 2 + config.is_some() as usize + baseline.is_file() as usize + media.len();
    let manifest = json!({
        "format": FORMAT, "version": 1,
        "created_at": crate::util::now(), "schema": schema, "app_version": env!("CARGO_PKG_VERSION"),
        "files": files, "media_files": media.len(), "secrets": opts.include_secrets,
    });
    if let Some(p) = out.parent() {
        std::fs::create_dir_all(p)?;
    }
    let part = out.with_extension("tar.part");
    let f = std::io::BufWriter::with_capacity(64 * 1024, std::fs::File::create(&part).with_context(|| format!("creating {}", part.display()))?);
    let mut w = tar::Writer::new(f);
    w.add_bytes("manifest.json", serde_json::to_string_pretty(&manifest)?.as_bytes())?;
    w.add_file("db/pb-track.db", &snap)?;
    if let Some(c) = &config {
        w.add_bytes("config/config.toml", c.as_bytes())?;
    }
    if baseline.is_file() {
        w.add_file("config/baseline.json", &baseline)?;
    }
    for (name, path, _, _) in &media {
        // A file removed meanwhile (cache refresh) is simply left out.
        if path.is_file() {
            w.add_file(&format!("media/{name}"), path)?;
        }
    }
    w.finish()?;
    std::fs::rename(&part, out)?;
    Ok(manifest)
}

pub fn default_name() -> String {
    format!("pb-track-bundle-{}.tar", chrono::Local::now().format("%Y%m%d-%H%M%S"))
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ImportOpts {
    pub dry_run: bool,
    pub merge: bool,
    pub config: bool,
    pub media: bool,
    /// Allow a replace that would lose sessions (and, in the CLI, importing
    /// while a daemon is running).
    pub force: bool,
    /// Take a pre-import snapshot (sync pushes skip it).
    pub snapshot: bool,
}

fn counts(c: &Connection, schema: &str) -> Result<Value> {
    let q = |sql: String| -> Result<i64> { Ok(c.query_row(&sql, [], |r| r.get(0))?) };
    let has = |t: &str| -> Result<bool> {
        Ok(q(format!("SELECT COUNT(*) FROM {schema}.sqlite_master WHERE type = 'table' AND name = '{t}'"))? > 0)
    };
    let games = q(format!("SELECT COUNT(*) FROM {schema}.games"))? + if has("roblox_games")? { q(format!("SELECT COUNT(*) FROM {schema}.roblox_games"))? } else { 0 };
    let mut sessions = q(format!("SELECT COUNT(*) FROM {schema}.sessions"))? + q(format!("SELECT COUNT(*) FROM {schema}.roblox_sessions"))?;
    let mut secs = 0i64;
    for t in ["sessions", "roblox_sessions"] {
        secs += q(format!("SELECT COALESCE(SUM(COALESCE(ended_at, last_seen) - started_at), 0) FROM {schema}.{t}"))?;
    }
    if sessions < 0 {
        sessions = 0;
    }
    Ok(json!({ "games": games, "sessions": sessions, "hours": (secs as f64 / 360.0).round() / 10.0 }))
}

/// Read and check a bundle file; extracts into `tmp`. Returns the manifest.
fn unpack(file: &Path, tmp: &Path) -> Result<Value> {
    let f = std::fs::File::open(file).with_context(|| format!("opening {}", file.display()))?;
    let lim = tar::Limits { max_entries: 50_000, max_file: 2 << 30, max_total: (2u64 << 30) + (512 << 20) };
    let files = tar::extract(f, tmp, lim)?;
    for (name, size) in &files {
        let ok = matches!(name.as_str(), "manifest.json" | "db/pb-track.db" | "config/config.toml" | "config/baseline.json")
            || name.strip_prefix("media/").is_some_and(|n| !n.contains('/') && *size <= MAX_MEDIA_FILE);
        if !ok {
            bail!("unexpected file in bundle: {name}");
        }
    }
    let m: Value = serde_json::from_slice(&std::fs::read(tmp.join("manifest.json")).context("bundle has no manifest.json")?)
        .context("manifest.json is not valid JSON")?;
    if m["format"] != FORMAT {
        bail!("not a pb-track bundle");
    }
    if !tmp.join("db/pb-track.db").is_file() {
        bail!("bundle has no database");
    }
    Ok(m)
}

/// Import a bundle file. `db` is the live database (replaced or merged into).
pub fn import(db: &mut Db, file: &Path, opts: ImportOpts) -> Result<Value> {
    let tmp = TempDir::new("import")?;
    let manifest = unpack(file, &tmp.0)?;
    let incoming_path = tmp.0.join("db/pb-track.db");
    // Check the incoming database read-only before anything else.
    let (schema, incoming) = {
        let c = Connection::open_with_flags(&incoming_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
            .context("the bundle's database does not open")?;
        let ic: String = c.query_row("PRAGMA integrity_check", [], |r| r.get(0)).context("the bundle's database is not SQLite")?;
        if ic != "ok" {
            bail!("the bundle's database is damaged: {ic}");
        }
        let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if v > SCHEMA_VERSION {
            bail!("the bundle is from a newer pb-track (schema {v}, this build reads up to {SCHEMA_VERSION}); update first");
        }
        (v, counts(&c, "main").context("the bundle's database has no pb-track data")?)
    };
    let current = counts(&db.conn, "main")?;
    let mode = if opts.merge { "merge" } else { "replace" };
    let mut warnings: Vec<String> = Vec::new();
    if schema < SCHEMA_VERSION {
        warnings.push(format!("the bundle uses schema {schema}; it is upgraded to {SCHEMA_VERSION} on import"));
    }
    let fewer = incoming["sessions"].as_i64() < current["sessions"].as_i64();
    if !opts.merge && fewer {
        warnings.push(format!(
            "replace: the bundle has {} sessions, this database has {}; sessions only here are lost",
            incoming["sessions"], current["sessions"]
        ));
    }
    let has_config = tmp.0.join("config/config.toml").is_file();
    if opts.config && has_config && manifest["secrets"] != json!(true) {
        warnings.push("the bundle's config has no secrets; this machine keeps its own SteamGridDB key, [web] and [sync]".into());
    }
    let media_dir_in = tmp.0.join("media");
    let n_media = std::fs::read_dir(&media_dir_in).map(|r| r.count()).unwrap_or(0);
    let created = manifest["created_at"].as_i64();
    let tz = crate::config::Config::load_or_create().map(|c| c.tz()).unwrap_or(chrono_tz::Europe::Stockholm);
    let mut out = json!({
        "ok": true, "dry_run": opts.dry_run, "mode": mode,
        "manifest": {
            "created_label": created.map(|t| crate::tz::when_label(tz, t, crate::util::now())),
            "schema": schema, "app_version": manifest["app_version"],
            "files": manifest["files"], "media_files": manifest["media_files"],
        },
        "incoming": incoming, "current": current, "warnings": warnings, "applied": [], "backup": null,
    });
    if opts.dry_run {
        return Ok(out);
    }
    if !opts.merge && fewer && !opts.force {
        bail!("the bundle has fewer sessions than this database; nothing was changed (force to replace anyway)");
    }
    let mut applied: Vec<String> = Vec::new();
    if opts.snapshot {
        out["backup"] = json!(crate::backup::pre_import(db)?);
    }
    // Bring the incoming copy to this build's schema (scratch: no backup copy).
    let scratch = Db::open_scratch(&incoming_path)?;
    let mut rbx_map: HashMap<i64, i64> = HashMap::new();
    if opts.merge {
        drop(scratch);
        let n = merge_db(db, &incoming_path, &mut rbx_map)?;
        applied.push(format!("merged {} new sessions and {} new games", n.0, n.1));
    } else {
        {
            let b = rusqlite::backup::Backup::new(&scratch.conn, &mut db.conn)?;
            b.run_to_completion(1024, std::time::Duration::from_millis(0), None)?;
        }
        drop(scratch);
        db.migrate_now()?;
        applied.push(format!("database replaced ({} sessions)", incoming["sessions"]));
    }
    if opts.config && has_config {
        import_config(&std::fs::read_to_string(tmp.0.join("config/config.toml"))?)?;
        applied.push("config.toml imported (kept this machine's [web] and [sync])".into());
    }
    let bl = tmp.0.join("config/baseline.json");
    if opts.config && bl.is_file() {
        let dst = crate::catalog::default_path();
        if !opts.merge || !dst.exists() {
            if let Some(p) = dst.parent() {
                std::fs::create_dir_all(p)?;
            }
            std::fs::copy(&bl, &dst)?;
            applied.push("baseline.json imported".into());
        }
    }
    if opts.media && n_media > 0 {
        let n = import_media(&media_dir_in, opts.merge, &rbx_map)?;
        applied.push(format!("{n} artwork files imported"));
    }
    out["applied"] = json!(applied);
    Ok(out)
}

/// Replace this machine's config with an imported one, keeping the local
/// [web] and [sync] tables (and the SteamGridDB key when the bundle has none).
pub fn import_config(text: &str) -> Result<()> {
    let mut inc: toml_edit::DocumentMut = text.parse().context("the bundle's config.toml does not parse")?;
    toml::from_str::<crate::config::Config>(text).context("the bundle's config.toml is not a valid pb-track config")?;
    let path = crate::config::config_path();
    let local_text = std::fs::read_to_string(&path).unwrap_or_default();
    let local: toml_edit::DocumentMut = local_text.parse().unwrap_or_default();
    for t in ["web", "sync"] {
        match local.get(t) {
            Some(item) => {
                inc[t] = item.clone();
            }
            None => {
                inc.remove(t);
            }
        }
    }
    let inc_key = inc.get("steamgriddb_api_key").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let local_key = local.get("steamgriddb_api_key").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if inc_key.is_empty() && !local_key.is_empty() {
        inc["steamgriddb_api_key"] = toml_edit::value(local_key);
    }
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    if !local_text.is_empty() {
        let bak = path.with_file_name(format!("config.toml.pre-import-{}", chrono::Utc::now().format("%Y%m%d-%H%M%S")));
        std::fs::write(bak, &local_text)?;
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, inc.to_string())?;
    std::fs::rename(tmp, &path)?;
    Ok(())
}

/// `rbx_<old>.` → `rbx_<new>.` for merged Roblox ids.
fn remap_media_name(name: &str, map: &HashMap<i64, i64>) -> String {
    if let Some(rest) = name.strip_prefix("rbx_") {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let (Ok(old), true) = (digits.parse::<i64>(), rest[digits.len()..].starts_with('.')) {
            if let Some(new) = map.get(&old) {
                return format!("rbx_{new}{}", &rest[digits.len()..]);
            }
        }
    }
    name.to_string()
}

fn import_media(src: &Path, merge: bool, map: &HashMap<i64, i64>) -> Result<usize> {
    let dst = crate::media::media_dir();
    std::fs::create_dir_all(&dst)?;
    let mut n = 0;
    for e in std::fs::read_dir(src)?.flatten() {
        let Some(name) = e.file_name().to_str().map(str::to_string) else { continue };
        if !e.path().is_file() || !tar::valid_path(&name) {
            continue;
        }
        let target = dst.join(remap_media_name(&name, map));
        if merge && target.exists() {
            continue;
        }
        std::fs::copy(e.path(), &target)?;
        n += 1;
    }
    Ok(n)
}

fn columns(c: &Connection, schema: &str, table: &str) -> Result<Vec<String>> {
    let mut st = c.prepare(&format!("PRAGMA {schema}.table_info({table})"))?;
    let r = st.query_map([], |r| r.get::<_, String>(1))?;
    Ok(r.collect::<std::result::Result<_, _>>()?)
}

/// Copy rows of a per-session table from inc (old id) to main (new id).
fn copy_session_rows(c: &Connection, table: &str, old: &str, new: &str) -> Result<()> {
    let cols = columns(c, "inc", table)?;
    let exprs: Vec<String> = cols.iter().map(|k| if k == "session_id" { "?2".to_string() } else { k.clone() }).collect();
    c.execute(
        &format!("INSERT OR IGNORE INTO main.{table} ({}) SELECT {} FROM inc.{table} WHERE session_id = ?1", cols.join(", "), exprs.join(", ")),
        params![old, new],
    )?;
    Ok(())
}

/// Insert one row of `table` from inc (selected by rowid `id`) without its id; returns the new id.
fn copy_row_new_id(c: &Connection, table: &str, id: i64, overrides: &[(&str, rusqlite::types::Value)]) -> Result<i64> {
    let cols: Vec<String> = columns(c, "inc", table)?.into_iter().filter(|k| k != "id").collect();
    let mut binds: Vec<rusqlite::types::Value> = vec![rusqlite::types::Value::Integer(id)];
    let exprs: Vec<String> = cols
        .iter()
        .map(|k| match overrides.iter().find(|(o, _)| o == k) {
            Some((_, v)) => {
                binds.push(v.clone());
                format!("?{}", binds.len())
            }
            None => k.clone(),
        })
        .collect();
    c.execute(
        &format!("INSERT INTO main.{table} ({}) SELECT {} FROM inc.{table} WHERE id = ?1", cols.join(", "), exprs.join(", ")),
        rusqlite::params_from_iter(binds),
    )?;
    Ok(c.last_insert_rowid())
}

const SESSION_TABLES: &[&str] = &["telemetry", "session_perf", "session_env", "session_meta", "mc_content", "mango_slices"];

/// Add what the incoming database has and this one lacks. Sessions are the
/// same when they belong to the same game and start at the same second.
/// Returns (new sessions, new games).
fn merge_db(db: &Db, incoming: &Path, rbx_map: &mut HashMap<i64, i64>) -> Result<(usize, usize)> {
    let c = &db.conn;
    c.execute("ATTACH DATABASE ?1 AS inc", [incoming.to_string_lossy()])?;
    let r = (|| -> Result<(usize, usize)> {
        let tx = c.unchecked_transaction()?;
        let mut new_games = 0usize;
        let mut new_sessions = 0usize;
        let simple = |t: &str| -> Result<usize> {
            let cols = columns(c, "inc", t)?.join(", ");
            Ok(c.execute(&format!("INSERT OR IGNORE INTO main.{t} ({cols}) SELECT {cols} FROM inc.{t}"), [])?)
        };
        new_games += simple("games")?;
        for t in ["app_merge", "roblox_places", "baseline", "app_baseline", "server_names", "server_info"] {
            simple(t)?;
        }
        // Roblox experiences: same primary place or universe = same game.
        let inc_games: Vec<(i64, i64, Option<i64>)> = {
            let mut st = c.prepare("SELECT id, primary_place_id, universe_id FROM inc.roblox_games ORDER BY id")?;
            let r = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            r.collect::<std::result::Result<_, _>>()?
        };
        for (gid, place, uni) in inc_games {
            let local: Option<i64> = c
                .query_row("SELECT game_id FROM main.roblox_place_map WHERE place_id = ?1", [place], |r| r.get(0))
                .ok()
                .or_else(|| uni.and_then(|u| c.query_row("SELECT id FROM main.roblox_games WHERE universe_id = ?1", [u], |r| r.get(0)).ok()));
            let local = match local {
                Some(l) => l,
                None => {
                    new_games += 1;
                    copy_row_new_id(c, "roblox_games", gid, &[])?
                }
            };
            rbx_map.insert(gid, local);
        }
        {
            let mut st = c.prepare("SELECT place_id, game_id FROM inc.roblox_place_map")?;
            let rows: Vec<(i64, i64)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<std::result::Result<_, _>>()?;
            for (p, g) in rows {
                if let Some(l) = rbx_map.get(&g) {
                    c.execute("INSERT OR IGNORE INTO main.roblox_place_map(place_id, game_id) VALUES (?1, ?2)", params![p, l])?;
                }
            }
        }
        // App sessions.
        let mut app_map: HashMap<i64, i64> = HashMap::new();
        let rows: Vec<(i64, String, i64)> = {
            let mut st = c.prepare("SELECT id, game_key, started_at FROM inc.sessions ORDER BY id")?;
            let r = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            r.collect::<std::result::Result<_, _>>()?
        };
        for (id, key, start) in rows {
            let existing: Option<i64> =
                c.query_row("SELECT id FROM main.sessions WHERE game_key = ?1 AND started_at = ?2", params![key, start], |r| r.get(0)).ok();
            match existing {
                Some(e) => {
                    app_map.insert(id, e);
                }
                None => {
                    let n = copy_row_new_id(c, "sessions", id, &[])?;
                    for t in SESSION_TABLES {
                        copy_session_rows(c, t, &format!("a{id}"), &format!("a{n}"))?;
                    }
                    app_map.insert(id, n);
                    new_sessions += 1;
                }
            }
        }
        let rows: Vec<(i64, i64, i64)> = {
            let mut st = c.prepare("SELECT id, place_id, started_at FROM inc.roblox_sessions ORDER BY id")?;
            let r = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            r.collect::<std::result::Result<_, _>>()?
        };
        for (id, place, start) in rows {
            let exists: bool = c
                .query_row("SELECT 1 FROM main.roblox_sessions WHERE place_id = ?1 AND started_at = ?2", params![place, start], |_| Ok(()))
                .is_ok();
            if !exists {
                let n = copy_row_new_id(c, "roblox_sessions", id, &[])?;
                for t in SESSION_TABLES {
                    copy_session_rows(c, t, &format!("r{id}"), &format!("r{n}"))?;
                }
                new_sessions += 1;
            }
        }
        let rows: Vec<(i64, String, i64, Option<i64>)> = {
            let mut st = c.prepare("SELECT id, server_key, started_at, parent_session_id FROM inc.server_sessions ORDER BY id")?;
            let r = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            r.collect::<std::result::Result<_, _>>()?
        };
        for (id, key, start, parent) in rows {
            let exists: bool = c
                .query_row("SELECT 1 FROM main.server_sessions WHERE server_key = ?1 AND started_at = ?2", params![key, start], |_| Ok(()))
                .is_ok();
            if !exists {
                let p = parent.and_then(|p| app_map.get(&p).copied());
                let n = copy_row_new_id(c, "server_sessions", id, &[("parent_session_id", p.map(rusqlite::types::Value::Integer).unwrap_or(rusqlite::types::Value::Null))])?;
                for t in SESSION_TABLES {
                    copy_session_rows(c, t, &format!("s{id}"), &format!("s{n}"))?;
                }
            }
        }
        // Per-game rows keyed by game id: Roblox ids are remapped.
        let remap = |id: String| -> String {
            match id.strip_prefix("rbx:").and_then(|n| n.parse::<i64>().ok()).and_then(|n| rbx_map.get(&n)) {
                Some(l) => format!("rbx:{l}"),
                None => id,
            }
        };
        for t in ["game_tags", "game_hidden", "artwork"] {
            let cols = columns(c, "inc", t)?;
            let gi = cols.iter().position(|k| k == "game_id").context("game_id")?;
            let mut st = c.prepare(&format!("SELECT {} FROM inc.{t}", cols.join(", ")))?;
            let n = cols.len();
            let rows: Vec<Vec<rusqlite::types::Value>> = st
                .query_map([], |r| (0..n).map(|i| r.get::<_, rusqlite::types::Value>(i)).collect::<rusqlite::Result<Vec<_>>>())?
                .collect::<std::result::Result<_, _>>()?;
            let ph: Vec<String> = (1..=n).map(|i| format!("?{i}")).collect();
            let mut ins = c.prepare(&format!("INSERT OR IGNORE INTO main.{t} ({}) VALUES ({})", cols.join(", "), ph.join(", ")))?;
            for mut row in rows {
                if let rusqlite::types::Value::Text(s) = &row[gi] {
                    row[gi] = rusqlite::types::Value::Text(remap(s.clone()));
                }
                if t == "artwork" {
                    if let Some(fi) = cols.iter().position(|k| k == "file") {
                        if let rusqlite::types::Value::Text(s) = &row[fi] {
                            row[fi] = rusqlite::types::Value::Text(remap_media_name(s, rbx_map));
                        }
                    }
                }
                ins.execute(rusqlite::params_from_iter(row))?;
            }
        }
        // Rules not already present.
        let rules: Vec<(i64, String, String, Option<String>)> = {
            let mut st = c.prepare("SELECT id, kind, pattern, target FROM inc.rules")?;
            let r = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            r.collect::<std::result::Result<_, _>>()?
        };
        for (id, kind, pattern, target) in rules {
            let target = target.map(remap);
            let exists = c
                .query_row(
                    "SELECT 1 FROM main.rules WHERE kind = ?1 AND pattern = ?2 AND target IS ?3",
                    params![kind, pattern, target],
                    |_| Ok(()),
                )
                .is_ok();
            if !exists {
                copy_row_new_id(c, "rules", id, &[("target", target.map(rusqlite::types::Value::Text).unwrap_or(rusqlite::types::Value::Null))])?;
            }
        }
        tx.commit()?;
        Ok((new_sessions, new_games))
    })();
    c.execute("DETACH DATABASE inc", []).ok();
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(db: &Db, offset: i64) {
        db.upsert_game("wine:alpha.exe", "Alpha.exe", "wine", "/g/Alpha.exe", "wine", None, 1).unwrap();
        let s = db.start_session("wine:alpha.exe", 10_000 + offset).unwrap();
        db.end_session(s, 11_000 + offset, 0).unwrap();
        crate::telemetry::store_buckets(
            db,
            &format!("a{s}"),
            &[crate::telemetry::Bucket { offset_sec: 0, bucket_secs: 5, fps: Some(60.0), frametime_ms: None, cpu_pct: None, gpu_pct: None, ram_mb: None, vram_mb: None, hw: Default::default() }],
        )
        .unwrap();
        let g = db.ensure_game_for_place(700 + offset as u64, Some(70 + offset as u64), Some("Exp")).unwrap();
        let r = db.start_rsession(700 + offset as u64, Some(70 + offset as u64), 20_000 + offset).unwrap();
        db.end_rsession(r, 21_000 + offset, 0).unwrap();
        db.add_tag(&format!("rbx:{g}"), "Obby", "user").unwrap();
    }

    fn n(db: &Db, sql: &str) -> i64 {
        db.conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn export_import_replace_and_merge() {
        let (_g, root) = crate::util::test_env();
        // "Desktop": data, a config with secrets, artwork.
        let src = crate::db::test_db();
        fill(&src, 0);
        let cfg_path = crate::config::config_path();
        std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        std::fs::write(&cfg_path, "steamgriddb_api_key = \"k-secret\"\ntimezone = \"UTC\"\n[web]\nport = 7001\n[sync]\nmode = \"push\"\ntoken = \"t-secret\"\n").unwrap();
        let rbx: i64 = n(&src, "SELECT id FROM roblox_games");
        crate::media::write_atomic(&format!("rbx_{rbx}.icon.png"), b"\x89PNG fake").unwrap();
        let out = root.join("b.tar");
        let man = export(&src, ExportOpts { media: true, include_secrets: false }, &out).unwrap();
        assert_eq!(man["media_files"], json!(1));
        // Secrets never leave without --include-secrets.
        let tmp = TempDir::new("t").unwrap();
        unpack(&out, &tmp.0).unwrap();
        let c = std::fs::read_to_string(tmp.0.join("config/config.toml")).unwrap();
        assert!(!c.contains("secret") && c.contains("UTC"));

        // "Server": its own config and a different history.
        std::fs::write(&cfg_path, "[web]\nbind = \"0.0.0.0\"\nport = 7842\n[sync]\nmode = \"receive\"\ntoken = \"server-token\"\n").unwrap();
        std::fs::remove_dir_all(crate::media::media_dir()).unwrap();
        let mut dst = crate::db::test_db();
        fill(&dst, 50_000);
        dst.upsert_game("wine:other.exe", "Other.exe", "wine", "/g/Other.exe", "wine", None, 1).unwrap();
        for i in 0..3 {
            let s = dst.start_session("wine:other.exe", 90_000 + i * 100).unwrap();
            dst.end_session(s, 90_050 + i * 100, 0).unwrap();
        }
        let before = n(&dst, "SELECT COUNT(*) FROM sessions");

        // Dry run changes nothing.
        let opts = ImportOpts { dry_run: true, config: true, media: true, snapshot: true, ..Default::default() };
        let r = import(&mut dst, &out, opts).unwrap();
        assert_eq!(r["incoming"]["sessions"], json!(2));
        assert_eq!(n(&dst, "SELECT COUNT(*) FROM sessions"), before);

        // Merge: adds the desktop's sessions next to the server's.
        let r = import(&mut dst, &out, ImportOpts { dry_run: false, merge: true, ..opts }).unwrap();
        assert_eq!(n(&dst, "SELECT COUNT(*) FROM sessions"), before + 1, "{r}");
        assert_eq!(n(&dst, "SELECT COUNT(*) FROM roblox_sessions"), 2);
        assert_eq!(n(&dst, "SELECT COUNT(*) FROM roblox_games"), 2);
        assert_eq!(n(&dst, "SELECT COUNT(*) FROM telemetry"), 2);
        assert_eq!(n(&dst, "SELECT COUNT(*) FROM game_tags"), 2);
        let merged_rbx = rbx_map_of(&dst, 700);
        assert!(crate::media::media_dir().join(format!("rbx_{merged_rbx}.icon.png")).is_file());
        // Merging twice adds nothing.
        import(&mut dst, &out, ImportOpts { dry_run: false, merge: true, ..opts }).unwrap();
        assert_eq!(n(&dst, "SELECT COUNT(*) FROM sessions"), before + 1);
        // The server kept its own [web] and [sync] (and token).
        let c = std::fs::read_to_string(&cfg_path).unwrap();
        assert!(c.contains("server-token") && c.contains("0.0.0.0") && c.contains("UTC"), "{c}");

        // Replace refuses to lose sessions unless forced, then takes the bundle as is.
        assert!(import(&mut dst, &out, ImportOpts { dry_run: false, ..opts }).is_err());
        let r = import(&mut dst, &out, ImportOpts { dry_run: false, force: true, ..opts }).unwrap();
        assert!(r["backup"].as_str().unwrap().starts_with("pre-import-"));
        assert_eq!(n(&dst, "SELECT COUNT(*) FROM sessions"), 1);
        assert_eq!(n(&dst, "SELECT COUNT(*) FROM roblox_sessions"), 1);
        assert_eq!(n(&dst, "PRAGMA user_version"), SCHEMA_VERSION);
        assert!(crate::backup::all_backups().iter().any(|(k, _)| *k == "pre-import"));
        let _ = root;
    }

    fn rbx_map_of(db: &Db, place: i64) -> i64 {
        db.conn.query_row("SELECT game_id FROM roblox_place_map WHERE place_id = ?1", [place], |r| r.get(0)).unwrap()
    }

    #[test]
    fn refuses_bad_bundles() {
        let (_g, root) = crate::util::test_env();
        let mut db = crate::db::test_db();
        let bad = root.join("bad.tar");
        // Unknown files.
        let mut w = tar::Writer::new(std::fs::File::create(&bad).unwrap());
        w.add_bytes("manifest.json", br#"{"format":"pb-track-bundle"}"#).unwrap();
        w.add_bytes("db/pb-track.db", b"not sqlite").unwrap();
        w.add_bytes("etc/evil", b"x").unwrap();
        w.finish().unwrap();
        assert!(import(&mut db, &bad, ImportOpts::default()).unwrap_err().to_string().contains("unexpected file"));
        // Not a database.
        let mut w = tar::Writer::new(std::fs::File::create(&bad).unwrap());
        w.add_bytes("manifest.json", br#"{"format":"pb-track-bundle"}"#).unwrap();
        w.add_bytes("db/pb-track.db", b"not sqlite at all, just some text padding it out").unwrap();
        w.finish().unwrap();
        assert!(import(&mut db, &bad, ImportOpts::default()).is_err());
        // Newer schema.
        let p = root.join("newer.db");
        let c = Connection::open(&p).unwrap();
        c.execute_batch("CREATE TABLE games(key TEXT); PRAGMA user_version = 99;").unwrap();
        drop(c);
        let mut w = tar::Writer::new(std::fs::File::create(&bad).unwrap());
        w.add_bytes("manifest.json", br#"{"format":"pb-track-bundle"}"#).unwrap();
        w.add_file("db/pb-track.db", &p).unwrap();
        w.finish().unwrap();
        assert!(import(&mut db, &bad, ImportOpts::default()).unwrap_err().to_string().contains("newer"));
        assert_eq!(remap_media_name("rbx_12.icon.png", &HashMap::from([(12, 40)])), "rbx_40.icon.png");
        assert_eq!(remap_media_name("rbx_123.icon.png", &HashMap::from([(12, 40)])), "rbx_123.icon.png");
    }
}
