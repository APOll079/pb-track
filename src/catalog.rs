//! Historical baseline: hours played before pb-track was installed, read from a
//! local JSON file that never lives in the repo. Baseline hours count toward
//! totals but carry no timestamps, so they never appear in habit charts.
//!
//! Default location: `$XDG_CONFIG_HOME/pb-track/baseline.json`
//! (`~/.config/pb-track/baseline.json`). Format:
//!
//! ```json
//! {
//!   "version": 1,
//!   "experiences": [
//!     { "name": "Some Game", "places": [{ "place_id": 123, "hours": 10 }] },
//!     { "name": "Republished Game",
//!       "roblox_url": "https://www.roblox.com/games/456",
//!       "secondary_url": "https://www.roblox.com/games/789",
//!       "places": [{ "place_id": 456, "hours": 2 }, { "place_id": 789, "hours": 40.5 }] },
//!     { "place_ids": [111, 222], "hours": 7 }
//!   ]
//! }
//! ```
//!
//! Every place id of one experience maps to a single canonical game, so a
//! republished experience merges automatically. The first place is the
//! primary (live) one and is used for artwork and the default link
//! `https://www.roblox.com/games/<place_id>`. `hours` with `place_ids` is
//! credited to the first place. Rows are stored under `source`, so
//! re-importing overwrites them instead of double-counting.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::db::Db;

/// Source id stored with baseline rows. The value is historical and kept as is:
/// rows already imported under it, and files that name it, must keep matching
/// (a re-import replaces them instead of adding them twice).
pub const BASELINE_SOURCE: &str = "ropro_baseline";

pub fn default_path() -> PathBuf {
    crate::config::config_dir().join("baseline.json")
}

pub fn place_url(place_id: u64) -> String {
    format!("https://www.roblox.com/games/{place_id}")
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BaselineFile {
    #[serde(default = "one")]
    pub version: u32,
    #[serde(default = "default_source")]
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub experiences: Vec<Experience>,
}

fn one() -> u32 {
    1
}
fn default_source() -> String {
    BASELINE_SOURCE.to_string()
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Experience {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roblox_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary_url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub places: Vec<Place>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub place_ids: Vec<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hours: Option<f64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Place {
    pub place_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hours: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<i64>,
}

impl Experience {
    /// (place_id, seconds) in order; the first entry is the primary place.
    fn place_seconds(&self) -> Vec<(u64, i64)> {
        let mut out: Vec<(u64, i64)> = Vec::new();
        for p in &self.places {
            let secs = p.seconds.unwrap_or_else(|| (p.hours.unwrap_or(0.0) * 3600.0).round() as i64);
            out.push((p.place_id, secs.max(0)));
        }
        let extra = (self.hours.unwrap_or(0.0) * 3600.0).round() as i64;
        for (i, id) in self.place_ids.iter().enumerate() {
            if let Some(e) = out.iter_mut().find(|e| e.0 == *id) {
                if i == 0 {
                    e.1 += extra.max(0);
                }
            } else {
                out.push((*id, if i == 0 { extra.max(0) } else { 0 }));
            }
        }
        if self.place_ids.is_empty() && self.hours.is_some() {
            if let Some(first) = out.first_mut() {
                first.1 += extra.max(0);
            }
        }
        out
    }
}

pub fn load(path: &Path) -> Result<BaselineFile> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let f: BaselineFile = serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    for (i, e) in f.experiences.iter().enumerate() {
        if e.place_seconds().is_empty() {
            bail!("experience #{} in {} has no place ids", i + 1, path.display());
        }
    }
    Ok(f)
}

pub struct ImportReport {
    pub experiences: usize,
    pub places: usize,
    pub seconds: i64,
    pub source: String,
}

/// Idempotent: upserts the games, place mappings and baseline rows. Rows of
/// the same source whose place is no longer listed are removed, so the
/// database always mirrors the file.
pub fn import(db: &Db, f: &BaselineFile) -> Result<ImportReport> {
    let tx = db.conn.unchecked_transaction()?;
    let source = if f.source.trim().is_empty() { BASELINE_SOURCE } else { f.source.trim() };
    let mut places = 0;
    let mut seconds = 0;
    let mut listed: Vec<i64> = Vec::new();
    for e in &f.experiences {
        let ps = e.place_seconds();
        let primary = ps[0].0;
        let mut existing: Vec<i64> = Vec::new();
        for (p, _) in &ps {
            if let Some(id) = db.game_for_place(*p)? {
                existing.push(id);
            }
        }
        let url = e.roblox_url.clone().unwrap_or_else(|| place_url(primary));
        let gid = match e.name.as_deref().filter(|n| !n.trim().is_empty()) {
            Some(name) => db.upsert_curated_game(primary, name.trim(), &url, e.secondary_url.as_deref())?,
            None => {
                let id = db.ensure_game_for_place(primary, None, None)?;
                db.conn.execute("UPDATE roblox_games SET roblox_url = ?2 WHERE id = ?1", rusqlite::params![id, url])?;
                id
            }
        };
        for other in existing.into_iter().filter(|&id| id != gid) {
            if db.roblox_game(other)?.is_some() {
                db.merge_roblox_games(other, gid)?;
            }
        }
        let secondary = e.secondary_url.clone().or_else(|| ps.get(1).map(|p| place_url(p.0)));
        db.conn.execute(
            "UPDATE roblox_games SET secondary_url = ?2 WHERE id = ?1",
            rusqlite::params![gid, secondary],
        )?;
        for (p, s) in &ps {
            db.map_place(*p, gid)?;
            db.upsert_baseline(*p, source, *s)?;
            listed.push(*p as i64);
            places += 1;
            seconds += s;
        }
    }
    for (place, src, _) in db.baseline_rows()? {
        if src == source && !listed.contains(&place) {
            db.conn.execute(
                "DELETE FROM baseline WHERE place_id = ?1 AND source = ?2",
                rusqlite::params![place, source],
            )?;
        }
    }
    tx.commit()?;
    db.meta_set("baseline_imported_at", &crate::util::now().to_string())?;
    Ok(ImportReport { experiences: f.experiences.len(), places, seconds, source: source.to_string() })
}

/// Rebuild a baseline file from what is already in the database, grouped by
/// canonical game with the primary place first.
pub fn export(db: &Db, source: &str) -> Result<BaselineFile> {
    let mut by_game: BTreeMap<i64, Vec<(i64, i64)>> = BTreeMap::new();
    for (place, src, secs) in db.baseline_rows()? {
        if src != source {
            continue;
        }
        let gid = db.game_for_place(place as u64)?.unwrap_or(-place);
        by_game.entry(gid).or_default().push((place, secs));
    }
    let mut out = Vec::new();
    for (gid, mut places) in by_game {
        let g = if gid > 0 { db.roblox_game(gid)? } else { None };
        if let Some(g) = &g {
            places.sort_by_key(|(p, _)| (*p != g.primary_place_id, *p));
        }
        let total: i64 = places.iter().map(|p| p.1).sum();
        out.push((
            total,
            Experience {
                name: g.as_ref().and_then(|g| g.name.clone()),
                roblox_url: g.as_ref().map(|g| g.roblox_url.clone()),
                secondary_url: g.as_ref().and_then(|g| g.secondary_url.clone()),
                places: places
                    .into_iter()
                    .map(|(p, s)| Place {
                        place_id: p as u64,
                        hours: (s % 3600 == 0).then_some((s / 3600) as f64),
                        seconds: (s % 3600 != 0).then_some(s),
                    })
                    .collect(),
                place_ids: Vec::new(),
                hours: None,
            },
        ));
    }
    out.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(BaselineFile {
        version: 1,
        source: source.to_string(),
        note: Some("Personal playtime baseline. Keep it out of Git.".into()),
        experiences: out.into_iter().map(|e| e.1).collect(),
    })
}

/// Write atomically with owner-only permissions.
pub fn write(path: &Path, f: &BaselineFile) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(serde_json::to_string_pretty(f)?.as_bytes())?;
        file.write_all(b"\n")?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
      "experiences": [
        { "name": "Alpha", "places": [{ "place_id": 1001, "hours": 10 }] },
        { "name": "Beta Reborn", "secondary_url": "https://www.roblox.com/games/2002/Old",
          "places": [{ "place_id": 2001, "hours": 3 }, { "place_id": 2002, "hours": 4.5 }] },
        { "place_ids": [3001, 3002], "hours": 2 }
      ]
    }"#;

    #[test]
    fn import_is_idempotent_and_merges_places() {
        let f: BaselineFile = serde_json::from_str(SAMPLE).unwrap();
        assert_eq!(f.source, BASELINE_SOURCE);
        let db = crate::db::test_db();
        // Live play on the old place before the import creates a placeholder.
        db.ensure_game_for_place(2002, None, None).unwrap();
        let r1 = import(&db, &f).unwrap();
        let r2 = import(&db, &f).unwrap();
        let want = (10 * 3600) + (3 * 3600) + (4 * 3600 + 1800) + (2 * 3600);
        assert_eq!((r1.seconds, r2.seconds), (want, want));
        assert_eq!((r1.experiences, r1.places), (3, 5));
        let rows = db.baseline_rows().unwrap();
        assert_eq!(rows.len(), 5);
        assert_eq!(rows.iter().map(|r| r.2).sum::<i64>(), want);
        let a = db.game_for_place(2001).unwrap();
        assert_eq!(a, db.game_for_place(2002).unwrap());
        let g = db.roblox_game(a.unwrap()).unwrap().unwrap();
        assert_eq!(g.name.as_deref(), Some("Beta Reborn"));
        assert!(g.name_locked);
        assert_eq!(g.roblox_url, "https://www.roblox.com/games/2001");
        assert_eq!(g.secondary_url.as_deref(), Some("https://www.roblox.com/games/2002/Old"));
        assert_eq!(db.game_for_place(3001).unwrap(), db.game_for_place(3002).unwrap());
        assert_eq!(db.roblox_games().unwrap().len(), 3);

        // Round trip through export keeps every place and second.
        let out = export(&db, BASELINE_SOURCE).unwrap();
        let db2 = crate::db::test_db();
        let r3 = import(&db2, &out).unwrap();
        assert_eq!((r3.experiences, r3.places, r3.seconds), (3, 5, want));
        assert_eq!(out.experiences[0].name.as_deref(), Some("Alpha"));
    }

    #[test]
    fn removed_places_are_dropped() {
        let db = crate::db::test_db();
        import(&db, &serde_json::from_str(SAMPLE).unwrap()).unwrap();
        let smaller: BaselineFile =
            serde_json::from_str(r#"{"experiences":[{"name":"Alpha","places":[{"place_id":1001,"hours":10}]}]}"#).unwrap();
        import(&db, &smaller).unwrap();
        assert_eq!(db.baseline_rows().unwrap().len(), 1);
    }

    #[test]
    fn rejects_empty_experience() {
        let dir = std::env::temp_dir().join(format!("pbt-bl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("b.json");
        std::fs::write(&p, r#"{"experiences":[{"name":"x"}]}"#).unwrap();
        assert!(load(&p).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
