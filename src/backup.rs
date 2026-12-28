//! Weekly consistent snapshots (`VACUUM INTO`) in ~/.local/share/pb-track/backups/.

use anyhow::Result;
use std::path::PathBuf;

use crate::config::Config;
use crate::db::Db;

pub fn backup_dir() -> PathBuf {
    crate::util::data_dir().join("backups")
}

fn snapshots() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(backup_dir())
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("pb-track-") && n.ends_with(".db"))
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort(); // names embed a sortable timestamp
    v
}

/// Write a snapshot now and prune to the newest `keep`.
pub fn run_now(db: &Db, keep: usize) -> Result<PathBuf> {
    std::fs::create_dir_all(backup_dir())?;
    let name = format!("pb-track-{}.db", chrono::Utc::now().format("%Y%m%d-%H%M%S"));
    let path = backup_dir().join(name);
    db.vacuum_into(&path)?;
    let snaps = snapshots();
    if snaps.len() > keep {
        for old in &snaps[..snaps.len() - keep] {
            let _ = std::fs::remove_file(old);
        }
    }
    Ok(path)
}

/// Back up if the newest snapshot is older than the configured interval.
pub fn maybe_run(db: &Db, cfg: &Config) -> Result<Option<PathBuf>> {
    if !cfg.backup.enabled {
        return Ok(None);
    }
    let newest = snapshots()
        .last()
        .and_then(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
    let due = match newest {
        None => true,
        Some(t) => t.elapsed().map(|e| e.as_secs() as i64 >= cfg.backup.interval_days.max(1) * 86400).unwrap_or(true),
    };
    if !due {
        return Ok(None);
    }
    Ok(Some(run_now(db, cfg.backup.keep.max(1))?))
}

/// Every snapshot pb-track keeps: (kind, path), newest first.
/// Kinds: weekly (`pb-track-*`), premigrate, pre-import, ops (in backups/ops/).
pub fn all_backups() -> Vec<(&'static str, PathBuf)> {
    let list = |dir: PathBuf| -> Vec<PathBuf> {
        std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect()).unwrap_or_default()
    };
    let mut out: Vec<(&'static str, PathBuf, std::time::SystemTime)> = Vec::new();
    for p in list(backup_dir()).into_iter().chain(list(crate::ops::ops_backup_dir())) {
        let Some(n) = p.file_name().and_then(|n| n.to_str()) else { continue };
        if !n.ends_with(".db") {
            continue;
        }
        let kind = if n.starts_with("pb-track-") {
            "weekly"
        } else if n.starts_with("premigrate-") {
            "premigrate"
        } else if n.starts_with("pre-import-") {
            "pre-import"
        } else if n.starts_with("ops-") {
            "ops"
        } else {
            continue;
        };
        let t = std::fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        out.push((kind, p, t));
    }
    out.sort_by_key(|x| std::cmp::Reverse(x.2));
    out.into_iter().map(|(k, p, _)| (k, p)).collect()
}

fn mtime(p: &std::path::Path) -> Option<i64> {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
}

/// Copy taken right before an import replaces or merges data.
pub fn pre_import(db: &Db) -> Result<String> {
    std::fs::create_dir_all(backup_dir())?;
    let name = format!("pre-import-{}.db", chrono::Utc::now().format("%Y%m%d-%H%M%S%3f"));
    db.vacuum_into(&backup_dir().join(&name))?;
    // Keep the newest 5 of these.
    let mut v: Vec<PathBuf> = all_backups().into_iter().filter(|(k, _)| *k == "pre-import").map(|(_, p)| p).collect();
    if v.len() > 5 {
        for old in v.split_off(5) {
            let _ = std::fs::remove_file(old);
        }
    }
    Ok(name)
}

/// `GET /api/db/status`.
pub fn status(db: &Db, cfg: &Config) -> Result<serde_json::Value> {
    use serde_json::json;
    let tz = cfg.tz();
    let now = crate::util::now();
    let path = db.conn.path().map(PathBuf::from).unwrap_or_else(crate::db::db_path);
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let mut wal = path.clone().into_os_string();
    wal.push("-wal");
    let wal_size = std::fs::metadata(PathBuf::from(wal)).map(|m| m.len()).unwrap_or(0);
    let schema: i64 = db.conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let sqlite_version: String = db.conn.query_row("SELECT sqlite_version()", [], |r| r.get(0))?;
    let n = |t: &str| -> Result<i64> { Ok(db.conn.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))?) };
    let backups: Vec<_> = all_backups()
        .into_iter()
        .map(|(kind, p)| {
            json!({
                "name": p.file_name().and_then(|n| n.to_str()).unwrap_or(""),
                "size": std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0),
                "at_label": mtime(&p).map(|t| crate::tz::when_label(tz, t, now)),
                "kind": kind,
            })
        })
        .collect();
    let last = snapshots().last().and_then(|p| mtime(p)).map(|t| crate::tz::when_label(tz, t, now));
    Ok(json!({
        "path": path.display().to_string(), "size": size, "wal_size": wal_size,
        "schema": schema, "sqlite_version": sqlite_version,
        "counts": {
            "games": n("games")? + n("roblox_games")?, "sessions": n("sessions")?, "roblox_sessions": n("roblox_sessions")?,
            "server_sessions": n("server_sessions")?, "telemetry_rows": n("telemetry")?,
        },
        "backups": backups, "last_backup_label": last,
        "backup_enabled": cfg.backup.enabled, "interval_days": cfg.backup.interval_days, "keep": cfg.backup.keep,
    }))
}

/// `POST /api/db/verify`: read-only consistency checks.
pub fn verify(db: &Db, cfg: &Config) -> Result<serde_json::Value> {
    use serde_json::json;
    let integrity: Vec<String> = {
        let mut st = db.conn.prepare("PRAGMA integrity_check")?;
        let r = st.query_map([], |r| r.get::<_, String>(0))?;
        r.collect::<std::result::Result<_, _>>()?
    };
    let fks: Vec<String> = {
        let mut st = db.conn.prepare("PRAGMA foreign_key_check")?;
        let r = st.query_map([], |r| Ok(format!("{} row {} → {}", r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0), r.get::<_, String>(2)?)))?;
        r.collect::<std::result::Result<_, _>>()?
    };
    let orphan = |t: &str| -> Result<i64> {
        Ok(db.conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM {t} WHERE
                   (substr(session_id, 1, 1) = 'a' AND CAST(substr(session_id, 2) AS INTEGER) NOT IN (SELECT id FROM sessions))
                OR (substr(session_id, 1, 1) = 'r' AND CAST(substr(session_id, 2) AS INTEGER) NOT IN (SELECT id FROM roblox_sessions))
                OR (substr(session_id, 1, 1) = 's' AND CAST(substr(session_id, 2) AS INTEGER) NOT IN (SELECT id FROM server_sessions))"
            ),
            [],
            |r| r.get(0),
        )?)
    };
    let mut orphans = serde_json::Map::new();
    for t in ["telemetry", "session_perf", "session_env", "session_meta", "mc_content"] {
        orphans.insert(t.into(), json!(orphan(t)?));
    }
    let q = |sql: &str| -> Result<i64> { Ok(db.conn.query_row(sql, [], |r| r.get(0))?) };
    orphans.insert("sessions_without_game".into(), json!(q("SELECT COUNT(*) FROM sessions WHERE game_key NOT IN (SELECT key FROM games)")?));
    orphans.insert(
        "server_sessions_without_parent".into(),
        json!(q("SELECT COUNT(*) FROM server_sessions WHERE parent_session_id IS NOT NULL AND parent_session_id NOT IN (SELECT id FROM sessions)")?),
    );
    let ok_integrity = integrity.len() == 1 && integrity[0] == "ok";
    Ok(json!({
        "ok": ok_integrity && fks.is_empty(),
        "integrity": if ok_integrity { json!("ok") } else { json!(integrity) },
        "foreign_keys": fks,
        "orphans": orphans,
        "checked_label": crate::tz::fmt_local(cfg.tz(), crate::util::now(), "%H:%M:%S"),
    }))
}
