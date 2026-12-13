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
