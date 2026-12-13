//! SQLite storage at ~/.local/share/pb-track/pb-track.db (WAL, bundled SQLite).
//!
//! Schema v2 adds canonical Roblox games (several place ids -> one game),
//! RoPro baseline totals, session sources (live / backfill), launcher tags
//! and executable merges. `open()` migrates a v1 database in place.

use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::PathBuf;

use crate::util::data_dir;

pub fn db_path() -> PathBuf {
    data_dir().join("pb-track.db")
}

pub const SCHEMA_VERSION: i64 = 3;

/// v3: per-session performance summaries and a bucketed timeline.
/// `session_id` is the dashboard id: "a<rowid>" (app) or "r<rowid>" (Roblox).
const SCHEMA_V3: &str = r#"
CREATE TABLE IF NOT EXISTS session_perf (
    session_id       TEXT PRIMARY KEY,
    avg_fps          REAL,
    min_fps          REAL,
    max_fps          REAL,
    p1_low_fps       REAL,
    fps_sample_count INTEGER NOT NULL DEFAULT 0,
    avg_cpu_pct      REAL,
    peak_cpu_pct     REAL,
    avg_gpu_pct      REAL,
    peak_gpu_pct     REAL,
    avg_ram_mb       REAL,
    peak_ram_mb      REAL,
    peak_vram_mb     REAL,
    vram_total_mb    REAL,
    sample_count     INTEGER NOT NULL DEFAULT 0,
    updated_at       INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS telemetry (
    session_id  TEXT NOT NULL,
    offset_sec  INTEGER NOT NULL,
    bucket_secs INTEGER NOT NULL,
    fps         REAL,
    cpu_pct     REAL,
    gpu_pct     REAL,
    ram_mb      REAL,
    vram_mb     REAL,
    PRIMARY KEY (session_id, offset_sec)
) WITHOUT ROWID;
"#;

pub struct Db {
    pub conn: Connection,
}

const SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS games (
    key        TEXT PRIMARY KEY,
    raw_name   TEXT NOT NULL,
    kind       TEXT NOT NULL,
    exe_path   TEXT,
    first_seen INTEGER NOT NULL,
    last_seen  INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
    id         INTEGER PRIMARY KEY,
    game_key   TEXT NOT NULL REFERENCES games(key),
    started_at INTEGER NOT NULL,
    ended_at   INTEGER,
    last_seen  INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS sessions_game ON sessions(game_key);
CREATE INDEX IF NOT EXISTS sessions_start ON sessions(started_at);
CREATE TABLE IF NOT EXISTS roblox_places (
    place_id    INTEGER PRIMARY KEY,
    universe_id INTEGER,
    name        TEXT,
    fetched_at  INTEGER
);
CREATE TABLE IF NOT EXISTS roblox_sessions (
    id          INTEGER PRIMARY KEY,
    place_id    INTEGER NOT NULL,
    universe_id INTEGER,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER,
    last_seen   INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS rsessions_start ON roblox_sessions(started_at);
"#;

const SCHEMA_V2: &str = r#"
CREATE TABLE IF NOT EXISTS roblox_games (
    id               INTEGER PRIMARY KEY,
    name             TEXT,
    name_locked      INTEGER NOT NULL DEFAULT 0,
    primary_place_id INTEGER NOT NULL,
    universe_id      INTEGER,
    roblox_url       TEXT NOT NULL,
    secondary_url    TEXT,
    hidden           INTEGER NOT NULL DEFAULT 0,
    created_at       INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS roblox_place_map (
    place_id INTEGER PRIMARY KEY,
    game_id  INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS place_map_game ON roblox_place_map(game_id);
CREATE TABLE IF NOT EXISTS baseline (
    place_id    INTEGER NOT NULL,
    source      TEXT NOT NULL,
    seconds     INTEGER NOT NULL,
    imported_at INTEGER NOT NULL,
    PRIMARY KEY (place_id, source)
);
CREATE TABLE IF NOT EXISTS app_merge (
    from_key TEXT PRIMARY KEY,
    into_key TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS meta (
    k TEXT PRIMARY KEY,
    v TEXT
);
"#;

pub fn roblox_url(place_id: u64) -> String {
    format!("https://www.roblox.com/games/{place_id}")
}

#[derive(Debug, Clone)]
pub struct RobloxGame {
    pub id: i64,
    pub name: Option<String>,
    pub name_locked: bool,
    pub primary_place_id: i64,
    pub universe_id: Option<i64>,
    pub roblox_url: String,
    pub secondary_url: Option<String>,
    pub hidden: bool,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct AppGame {
    pub key: String,
    pub raw_name: String,
    pub kind: String,
    pub launcher: String,
    pub runner: Option<String>,
    pub exe_path: Option<String>,
    pub first_seen: i64,
    pub last_seen: i64,
}

/// A timestamped session row. `id` is "a<rowid>" (app) or "r<rowid>" (Roblox experience).
#[derive(Debug, Clone)]
pub struct RawSession {
    pub id: String,
    pub app_key: Option<String>,
    pub place_id: Option<i64>,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub last_seen: i64,
    pub source: String,
}

fn has_column(conn: &Connection, table: &str, col: &str) -> Result<bool> {
    let mut st = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let names: Vec<String> = st.query_map([], |r| r.get::<_, String>(1))?.collect::<std::result::Result<_, _>>()?;
    Ok(names.iter().any(|n| n == col))
}

fn add_column(conn: &Connection, table: &str, col: &str, decl: &str) -> Result<()> {
    if !has_column(conn, table, col)? {
        conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {col} {decl}"))?;
    }
    Ok(())
}

impl Db {
    pub fn open() -> Result<Db> {
        std::fs::create_dir_all(data_dir())?;
        let path = db_path();
        let conn = Connection::open(&path).with_context(|| format!("opening {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let db = Db { conn };
        db.migrate()?;
        // Cheap and idempotent: OpenDeck plugin helpers are never games.
        db.purge_opendeck()?;
        Ok(db)
    }

    fn migrate(&self) -> Result<()> {
        let c = &self.conn;
        let version: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let has_tables: i64 = c.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'", [], |r| r.get(0))?;
        if has_tables > 0 && version < SCHEMA_VERSION {
            // Keep an untouched copy of the old schema before changing anything.
            let dir = crate::backup::backup_dir();
            std::fs::create_dir_all(&dir)?;
            let path = dir.join(format!(
                "premigrate-v{version}-{}.db",
                chrono::Utc::now().format("%Y%m%d-%H%M%S")
            ));
            self.vacuum_into(&path).context("pre-migration copy")?;
        }
        c.execute_batch(SCHEMA_V1)?;
        if version < 2 {
            c.execute_batch("BEGIN")?;
            let r = (|| -> Result<()> {
                c.execute_batch(SCHEMA_V2)?;
                add_column(c, "games", "launcher", "TEXT")?;
                add_column(c, "games", "runner", "TEXT")?;
                add_column(c, "sessions", "source", "TEXT NOT NULL DEFAULT 'live'")?;
                add_column(c, "roblox_sessions", "source", "TEXT NOT NULL DEFAULT 'live'")?;
                c.execute_batch(
                    "UPDATE games SET launcher = CASE kind WHEN 'roblox' THEN 'roblox' WHEN 'steam' THEN 'steam'
                                                           WHEN 'native' THEN 'native' ELSE 'wine' END
                     WHERE launcher IS NULL;
                     CREATE INDEX IF NOT EXISTS rsessions_place ON roblox_sessions(place_id);",
                )?;
                // Give every place seen so far a canonical game.
                let places: Vec<(i64, Option<i64>, Option<String>)> = {
                    let mut st = c.prepare(
                        "SELECT p, MAX(u), MAX(n) FROM (
                           SELECT place_id p, universe_id u, NULL n FROM roblox_sessions
                           UNION ALL SELECT place_id, universe_id, name FROM roblox_places) GROUP BY p",
                    )?;
                    let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
                    rows.collect::<std::result::Result<_, _>>()?
                };
                for (p, u, n) in places {
                    self.ensure_game_for_place(p as u64, u.map(|u| u as u64), n.as_deref())?;
                }
                c.execute_batch("PRAGMA user_version = 2")?;
                Ok(())
            })();
            match r {
                Ok(()) => c.execute_batch("COMMIT")?,
                Err(e) => {
                    let _ = c.execute_batch("ROLLBACK");
                    return Err(e.context("migrating database to v2"));
                }
            }
        }
        if version < 3 {
            c.execute_batch(&format!("BEGIN; {SCHEMA_V3} PRAGMA user_version = 3; COMMIT;"))
                .context("migrating database to v3")?;
        }
        Ok(())
    }

    pub fn meta_set(&self, k: &str, v: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta(k, v) VALUES (?1, ?2) ON CONFLICT(k) DO UPDATE SET v = ?2",
            params![k, v],
        )?;
        Ok(())
    }

    /// Close sessions left open by a crash / power loss at their last heartbeat.
    pub fn close_orphans(&self) -> Result<()> {
        self.conn.execute("UPDATE sessions SET ended_at = last_seen WHERE ended_at IS NULL", [])?;
        self.conn.execute("UPDATE roblox_sessions SET ended_at = last_seen WHERE ended_at IS NULL", [])?;
        // A crash before the first heartbeat leaves nothing meaningful behind.
        self.conn.execute("DELETE FROM sessions WHERE ended_at <= started_at", [])?;
        self.conn.execute("DELETE FROM roblox_sessions WHERE ended_at <= started_at", [])?;
        Ok(())
    }

    /// Remove OpenDeck plugin helpers that older versions recorded as games.
    pub fn purge_opendeck(&self) -> Result<usize> {
        let cond = "lower(raw_name) IN ('autoclicker.exe', 'com.barraider.supermacro.exe')
                    OR lower(replace(COALESCE(exe_path, ''), char(92), '/')) LIKE '%/.config/opendeck/plugins/%'";
        let n = self.conn.execute(
            &format!("DELETE FROM sessions WHERE game_key IN (SELECT key FROM games WHERE {cond})"),
            [],
        )?;
        self.conn.execute(&format!("DELETE FROM games WHERE {cond}"), [])?;
        Ok(n)
    }

    // ---------------- apps ----------------

    pub fn upsert_game(&self, key: &str, raw: &str, kind: &str, exe: &str, launcher: &str, runner: Option<&str>, now: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO games(key, raw_name, kind, exe_path, first_seen, last_seen, launcher, runner)
             VALUES (?1,?2,?3,?4,?5,?5,?6,?7)
             ON CONFLICT(key) DO UPDATE SET last_seen = ?5, exe_path = ?4, launcher = ?6,
                                            runner = COALESCE(?7, runner)",
            params![key, raw, kind, exe, now, launcher, runner],
        )?;
        Ok(())
    }

    pub fn start_session(&self, key: &str, now: i64) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO sessions(game_key, started_at, last_seen, source) VALUES (?1, ?2, ?2, 'live')",
            params![key, now],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// End a session; drop it entirely if it was shorter than `min_secs`.
    pub fn end_session(&self, id: i64, end: i64, min_secs: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET ended_at = ?2, last_seen = ?2 WHERE id = ?1",
            params![id, end],
        )?;
        self.conn.execute(
            "DELETE FROM sessions WHERE id = ?1 AND ended_at - started_at < ?2",
            params![id, min_secs],
        )?;
        Ok(())
    }

    /// The latest live session of `key` that ended at or after `since`, with its start.
    pub fn recent_ended_session(&self, key: &str, since: i64) -> Result<Option<(i64, i64)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, started_at FROM sessions WHERE game_key = ?1 AND source = 'live'
                 AND ended_at IS NOT NULL AND ended_at >= ?2 ORDER BY ended_at DESC LIMIT 1",
                params![key, since],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    pub fn reopen_session(&self, id: i64, now: i64) -> Result<()> {
        self.conn.execute("UPDATE sessions SET ended_at = NULL, last_seen = ?2 WHERE id = ?1", params![id, now])?;
        Ok(())
    }

    pub fn heartbeat(&self, id: i64, now: i64) -> Result<()> {
        self.conn.execute("UPDATE sessions SET last_seen = ?2 WHERE id = ?1", params![id, now])?;
        Ok(())
    }

    pub fn touch_game(&self, key: &str, now: i64) -> Result<()> {
        self.conn.execute("UPDATE games SET last_seen = MAX(last_seen, ?2) WHERE key = ?1", params![key, now])?;
        Ok(())
    }

    pub fn app_games(&self) -> Result<Vec<AppGame>> {
        let mut st = self.conn.prepare(
            "SELECT key, raw_name, kind, COALESCE(launcher, 'wine'), runner, exe_path, first_seen, last_seen FROM games",
        )?;
        let rows = st.query_map([], |r| {
            Ok(AppGame {
                key: r.get(0)?,
                raw_name: r.get(1)?,
                kind: r.get(2)?,
                launcher: r.get(3)?,
                runner: r.get(4)?,
                exe_path: r.get(5)?,
                first_seen: r.get(6)?,
                last_seen: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn app_merges(&self) -> Result<Vec<(String, String)>> {
        let mut st = self.conn.prepare("SELECT from_key, into_key FROM app_merge")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn merge_apps(&self, from: &str, into: &str) -> Result<()> {
        if from == into {
            bail!("cannot merge a game into itself");
        }
        // Anything already merged into `from` follows it.
        self.conn.execute("UPDATE app_merge SET into_key = ?2 WHERE into_key = ?1", params![from, into])?;
        self.conn.execute("DELETE FROM app_merge WHERE from_key = ?1", [into])?;
        self.conn.execute(
            "INSERT INTO app_merge(from_key, into_key) VALUES (?1, ?2)
             ON CONFLICT(from_key) DO UPDATE SET into_key = ?2",
            params![from, into],
        )?;
        Ok(())
    }

    pub fn unmerge_app(&self, from: &str) -> Result<()> {
        self.conn.execute("DELETE FROM app_merge WHERE from_key = ?1", [from])?;
        Ok(())
    }

    // ---------------- Roblox canonical games ----------------

    fn row_to_game(r: &rusqlite::Row) -> rusqlite::Result<RobloxGame> {
        Ok(RobloxGame {
            id: r.get(0)?,
            name: r.get(1)?,
            name_locked: r.get::<_, i64>(2)? != 0,
            primary_place_id: r.get(3)?,
            universe_id: r.get(4)?,
            roblox_url: r.get(5)?,
            secondary_url: r.get(6)?,
            hidden: r.get::<_, i64>(7)? != 0,
        })
    }

    const GAME_COLS: &'static str =
        "id, name, name_locked, primary_place_id, universe_id, roblox_url, secondary_url, hidden";

    pub fn roblox_games(&self) -> Result<Vec<RobloxGame>> {
        let mut st = self.conn.prepare(&format!("SELECT {} FROM roblox_games", Self::GAME_COLS))?;
        let rows = st.query_map([], Self::row_to_game)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn roblox_game(&self, id: i64) -> Result<Option<RobloxGame>> {
        Ok(self
            .conn
            .query_row(&format!("SELECT {} FROM roblox_games WHERE id = ?1", Self::GAME_COLS), [id], Self::row_to_game)
            .optional()?)
    }

    pub fn place_map(&self) -> Result<Vec<(i64, i64)>> {
        let mut st = self.conn.prepare("SELECT place_id, game_id FROM roblox_place_map")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn game_for_place(&self, place: u64) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row("SELECT game_id FROM roblox_place_map WHERE place_id = ?1", [place as i64], |r| r.get(0))
            .optional()?)
    }

    fn game_by_universe(&self, universe: u64) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM roblox_games WHERE universe_id = ?1 ORDER BY name_locked DESC, id LIMIT 1",
                [universe as i64],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn map_place(&self, place: u64, game: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO roblox_place_map(place_id, game_id) VALUES (?1, ?2)
             ON CONFLICT(place_id) DO UPDATE SET game_id = ?2",
            params![place as i64, game],
        )?;
        Ok(())
    }

    /// Insert or update a curated game (used by the baseline import). Returns its id.
    pub fn upsert_curated_game(&self, primary_place: u64, name: &str, url: &str, secondary: Option<&str>) -> Result<i64> {
        let now = crate::util::now();
        let id = match self.game_for_place(primary_place)? {
            Some(id) => {
                self.conn.execute(
                    "UPDATE roblox_games SET name = ?2, name_locked = 1, primary_place_id = ?3, roblox_url = ?4,
                            secondary_url = ?5 WHERE id = ?1",
                    params![id, name, primary_place as i64, url, secondary],
                )?;
                id
            }
            None => {
                self.conn.execute(
                    "INSERT INTO roblox_games(name, name_locked, primary_place_id, roblox_url, secondary_url, created_at)
                     VALUES (?1, 1, ?2, ?3, ?4, ?5)",
                    params![name, primary_place as i64, url, secondary, now],
                )?;
                self.conn.last_insert_rowid()
            }
        };
        self.map_place(primary_place, id)?;
        Ok(id)
    }

    /// Canonical game for a place, creating a placeholder entry if it's new.
    pub fn ensure_game_for_place(&self, place: u64, universe: Option<u64>, name: Option<&str>) -> Result<i64> {
        if let Some(id) = self.game_for_place(place)? {
            if let Some(u) = universe {
                self.conn.execute(
                    "UPDATE roblox_games SET universe_id = ?2 WHERE id = ?1 AND universe_id IS NULL",
                    params![id, u as i64],
                )?;
            }
            return Ok(id);
        }
        if let Some(u) = universe {
            if let Some(id) = self.game_by_universe(u)? {
                self.map_place(place, id)?;
                return Ok(id);
            }
        }
        self.conn.execute(
            "INSERT INTO roblox_games(name, primary_place_id, universe_id, roblox_url, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![name, place as i64, universe.map(|u| u as i64), roblox_url(place), crate::util::now()],
        )?;
        let id = self.conn.last_insert_rowid();
        self.map_place(place, id)?;
        Ok(id)
    }

    /// Record what the Roblox API says about a place. Joins the place to the game
    /// that already owns its universe (merging placeholders). Locked names and
    /// curated URLs are never overwritten. Returns the canonical game id.
    pub fn apply_resolution(&self, place: u64, universe: u64, name: &str, root_place: Option<u64>) -> Result<i64> {
        let now = crate::util::now();
        self.conn.execute(
            "INSERT INTO roblox_places(place_id, universe_id, name, fetched_at) VALUES (?1,?2,?3,?4)
             ON CONFLICT(place_id) DO UPDATE SET universe_id = ?2, name = ?3, fetched_at = ?4",
            params![place as i64, universe as i64, name, now],
        )?;
        self.conn.execute(
            "UPDATE roblox_sessions SET universe_id = ?2 WHERE place_id = ?1 AND universe_id IS NULL",
            params![place as i64, universe as i64],
        )?;
        let mut gid = self.ensure_game_for_place(place, Some(universe), None)?;
        if let Some(other) = self.game_by_universe(universe)? {
            if other != gid {
                let a = self.roblox_game(gid)?;
                let keep_current = a.as_ref().is_some_and(|g| g.name_locked);
                let (from, into) = if keep_current { (other, gid) } else { (gid, other) };
                self.merge_roblox_games(from, into)?;
                gid = into;
            }
        }
        if let Some(g) = self.roblox_game(gid)? {
            if g.universe_id.is_none() {
                self.conn.execute("UPDATE roblox_games SET universe_id = ?2 WHERE id = ?1", params![gid, universe as i64])?;
            }
            if !g.name_locked {
                let url = roblox_url(root_place.unwrap_or(g.primary_place_id as u64));
                self.conn.execute(
                    "UPDATE roblox_games SET name = ?2, roblox_url = ?3, primary_place_id = COALESCE(?4, primary_place_id) WHERE id = ?1",
                    params![gid, name, url, root_place.map(|p| p as i64)],
                )?;
            }
        }
        Ok(gid)
    }

    pub fn merge_roblox_games(&self, from: i64, into: i64) -> Result<()> {
        if from == into {
            bail!("cannot merge a game into itself");
        }
        self.conn.execute("UPDATE roblox_place_map SET game_id = ?2 WHERE game_id = ?1", params![from, into])?;
        // Keep the archived link reachable from the merged entry.
        let from_url: Option<String> = self
            .conn
            .query_row("SELECT roblox_url FROM roblox_games WHERE id = ?1", [from], |r| r.get(0))
            .optional()?;
        if let Some(u) = from_url {
            self.conn.execute(
                "UPDATE roblox_games SET secondary_url = COALESCE(secondary_url, ?2) WHERE id = ?1 AND roblox_url != ?2",
                params![into, u],
            )?;
        }
        self.conn.execute("DELETE FROM roblox_games WHERE id = ?1", [from])?;
        Ok(())
    }

    pub fn rename_roblox_game(&self, id: i64, name: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE roblox_games SET name = COALESCE(?2, name), name_locked = ?3 WHERE id = ?1",
            params![id, name, name.is_some() as i64],
        )?;
        Ok(())
    }

    pub fn set_roblox_hidden(&self, id: i64, hidden: bool) -> Result<()> {
        self.conn.execute("UPDATE roblox_games SET hidden = ?2 WHERE id = ?1", params![id, hidden as i64])?;
        Ok(())
    }

    /// Places worth asking the API about: no name known yet, or no universe known.
    pub fn unresolved_places(&self) -> Result<Vec<(u64, Option<u64>)>> {
        let mut st = self.conn.prepare(
            "SELECT m.place_id, g.universe_id FROM roblox_place_map m JOIN roblox_games g ON g.id = m.game_id
             WHERE g.name IS NULL OR (g.universe_id IS NULL AND m.place_id = g.primary_place_id)",
        )?;
        let rows = st.query_map([], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get::<_, Option<i64>>(1)?.map(|u| u as u64)))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // ---------------- Roblox sessions ----------------

    pub fn start_rsession(&self, place: u64, universe: Option<u64>, now: i64) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO roblox_sessions(place_id, universe_id, started_at, last_seen, source) VALUES (?1, ?2, ?3, ?3, 'live')",
            params![place as i64, universe.map(|u| u as i64), now],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn end_rsession(&self, id: i64, end: i64, min_secs: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE roblox_sessions SET ended_at = ?2, last_seen = ?2 WHERE id = ?1",
            params![id, end],
        )?;
        self.conn.execute(
            "DELETE FROM roblox_sessions WHERE id = ?1 AND ended_at - started_at < ?2",
            params![id, min_secs],
        )?;
        Ok(())
    }

    /// Latest live experience session of canonical game `game` that ended at or after `since`.
    pub fn recent_ended_rsession(&self, game: i64, since: i64) -> Result<Option<(i64, i64)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT rs.id, rs.started_at FROM roblox_sessions rs
                 JOIN roblox_place_map m ON m.place_id = rs.place_id
                 WHERE m.game_id = ?1 AND rs.source = 'live' AND rs.ended_at IS NOT NULL AND rs.ended_at >= ?2
                 ORDER BY rs.ended_at DESC LIMIT 1",
                params![game, since],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    pub fn reopen_rsession(&self, id: i64, now: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE roblox_sessions SET ended_at = NULL, last_seen = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        Ok(())
    }

    pub fn heartbeat_rsession(&self, id: i64, now: i64) -> Result<()> {
        self.conn.execute("UPDATE roblox_sessions SET last_seen = ?2 WHERE id = ?1", params![id, now])?;
        Ok(())
    }

    pub fn set_rsession_universe(&self, place: u64, universe: u64) -> Result<()> {
        self.conn.execute(
            "UPDATE roblox_sessions SET universe_id = ?2 WHERE place_id = ?1 AND universe_id IS NULL",
            params![place as i64, universe as i64],
        )?;
        Ok(())
    }

    /// Insert a backfilled session (idempotent per place + start).
    pub fn insert_backfill(&self, place: u64, universe: Option<u64>, start: i64, end: i64) -> Result<bool> {
        let exists: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM roblox_sessions WHERE place_id = ?1 AND started_at = ?2",
                params![place as i64, start],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_some() {
            return Ok(false);
        }
        self.conn.execute(
            "INSERT INTO roblox_sessions(place_id, universe_id, started_at, ended_at, last_seen, source)
             VALUES (?1, ?2, ?3, ?4, ?4, 'backfill')",
            params![place as i64, universe.map(|u| u as i64), start, end],
        )?;
        Ok(true)
    }

    /// Time intervals already covered by recorded Roblox sessions (any source).
    pub fn rsession_intervals(&self) -> Result<Vec<(i64, i64)>> {
        let mut st = self
            .conn
            .prepare("SELECT started_at, COALESCE(ended_at, last_seen) FROM roblox_sessions ORDER BY started_at")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // ---------------- baseline ----------------

    pub fn upsert_baseline(&self, place: u64, source: &str, seconds: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO baseline(place_id, source, seconds, imported_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(place_id, source) DO UPDATE SET seconds = ?3, imported_at = ?4",
            params![place as i64, source, seconds, crate::util::now()],
        )?;
        Ok(())
    }

    pub fn baseline_rows(&self) -> Result<Vec<(i64, String, i64)>> {
        let mut st = self.conn.prepare("SELECT place_id, source, seconds FROM baseline")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // ---------------- all sessions (for reports) ----------------

    pub fn all_sessions(&self) -> Result<Vec<RawSession>> {
        let mut out = Vec::new();
        {
            let mut st = self.conn.prepare(
                "SELECT id, game_key, started_at, ended_at, last_seen, source FROM sessions",
            )?;
            let rows = st.query_map([], |r| {
                Ok(RawSession {
                    id: format!("a{}", r.get::<_, i64>(0)?),
                    app_key: Some(r.get(1)?),
                    place_id: None,
                    started_at: r.get(2)?,
                    ended_at: r.get(3)?,
                    last_seen: r.get(4)?,
                    source: r.get(5)?,
                })
            })?;
            for s in rows {
                out.push(s?);
            }
        }
        let mut st = self.conn.prepare(
            "SELECT id, place_id, started_at, ended_at, last_seen, source FROM roblox_sessions",
        )?;
        let rows = st.query_map([], |r| {
            Ok(RawSession {
                id: format!("r{}", r.get::<_, i64>(0)?),
                app_key: None,
                place_id: Some(r.get(1)?),
                started_at: r.get(2)?,
                ended_at: r.get(3)?,
                last_seen: r.get(4)?,
                source: r.get(5)?,
            })
        })?;
        for s in rows {
            out.push(s?);
        }
        Ok(out)
    }

    fn split_id(id: &str) -> Result<(&'static str, i64)> {
        let (t, n) = id.split_at(1.min(id.len()));
        let n: i64 = n.parse().context("bad session id")?;
        match t {
            "a" => Ok(("sessions", n)),
            "r" => Ok(("roblox_sessions", n)),
            _ => bail!("bad session id"),
        }
    }

    /// (started_at, ended_at) of a session; ended_at is None while it's running.
    pub fn session_bounds(&self, id: &str) -> Result<Option<(i64, Option<i64>)>> {
        let (table, n) = Self::split_id(id)?;
        Ok(self
            .conn
            .query_row(&format!("SELECT started_at, ended_at FROM {table} WHERE id = ?1"), [n], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?)
    }

    pub fn delete_session(&self, id: &str) -> Result<()> {
        let (table, n) = Self::split_id(id)?;
        match self.session_bounds(id)? {
            None => bail!("no such session"),
            Some((_, None)) => bail!("that session is still running"),
            Some(_) => {}
        }
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(&format!("DELETE FROM {table} WHERE id = ?1"), [n])?;
        crate::telemetry::delete(self, id)?;
        tx.commit()?;
        Ok(())
    }

    /// Split a finished session in two at `at`. Returns the new session's id.
    pub fn split_session(&self, id: &str, at: i64) -> Result<String> {
        let (table, n) = Self::split_id(id)?;
        let Some((start, end)) = self.session_bounds(id)? else { bail!("no such session") };
        let Some(end) = end else { bail!("that session is still running") };
        if at <= start || at >= end {
            bail!("the split point must fall inside the session");
        }
        let tx = self.conn.unchecked_transaction()?;
        if table == "sessions" {
            tx.execute(
                "INSERT INTO sessions(game_key, started_at, ended_at, last_seen, source)
                 SELECT game_key, ?2, ended_at, ended_at, source FROM sessions WHERE id = ?1",
                params![n, at],
            )?;
        } else {
            tx.execute(
                "INSERT INTO roblox_sessions(place_id, universe_id, started_at, ended_at, last_seen, source)
                 SELECT place_id, universe_id, ?2, ended_at, ended_at, source FROM roblox_sessions WHERE id = ?1",
                params![n, at],
            )?;
        }
        let new_id = tx.last_insert_rowid();
        tx.execute(&format!("UPDATE {table} SET ended_at = ?2, last_seen = ?2 WHERE id = ?1"), params![n, at])?;
        let new_sid = format!("{}{}", &id[..1], new_id);
        crate::telemetry::split(self, id, &new_sid, at - start, 2)?;
        tx.commit()?;
        Ok(new_sid)
    }

    /// Consistent snapshot of the live database.
    pub fn vacuum_into(&self, path: &std::path::Path) -> Result<()> {
        self.conn.execute("VACUUM INTO ?1", [path.to_string_lossy()])?;
        Ok(())
    }
}

#[cfg(test)]
pub fn test_db() -> Db {
    let conn = Connection::open_in_memory().unwrap();
    let db = Db { conn };
    db.migrate().unwrap();
    db
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_grouping_and_merge() {
        let db = test_db();
        let curated = db
            .upsert_curated_game(5002, "Curated Name", "https://www.roblox.com/games/5002", None)
            .unwrap();
        db.map_place(5001, curated).unwrap();
        assert_eq!(db.ensure_game_for_place(5001, None, None).unwrap(), curated);
        // API says the old place has a different (or no) name: locked name survives.
        let g = db.apply_resolution(5002, 555, "Api Name [NEW]", Some(5002)).unwrap();
        assert_eq!(g, curated);
        assert_eq!(db.roblox_game(curated).unwrap().unwrap().name.as_deref(), Some("Curated Name"));
        // A sub-place from the same universe joins the same game.
        let sub = db.ensure_game_for_place(999, None, None).unwrap();
        assert_ne!(sub, curated);
        let g = db.apply_resolution(999, 555, "Sub Place", Some(5002)).unwrap();
        assert_eq!(g, curated);
        assert_eq!(db.game_for_place(999).unwrap(), Some(curated));
        assert!(db.roblox_game(sub).unwrap().is_none());
    }

    #[test]
    fn split_and_delete() {
        let db = test_db();
        let id = db.start_rsession(1, None, 1000).unwrap();
        db.end_rsession(id, 5000, 0).unwrap();
        let sid = format!("r{id}");
        let new = db.split_session(&sid, 3000).unwrap();
        assert_eq!(db.session_bounds(&sid).unwrap(), Some((1000, Some(3000))));
        assert_eq!(db.session_bounds(&new).unwrap(), Some((3000, Some(5000))));
        db.delete_session(&new).unwrap();
        assert!(db.session_bounds(&new).unwrap().is_none());
        let open = db.start_rsession(1, None, 6000).unwrap();
        assert!(db.delete_session(&format!("r{open}")).is_err());
    }

    #[test]
    fn hop_reopen() {
        let db = test_db();
        let g = db.ensure_game_for_place(42, None, None).unwrap();
        let id = db.start_rsession(42, None, 100).unwrap();
        db.end_rsession(id, 200, 0).unwrap();
        assert_eq!(db.recent_ended_rsession(g, 200 - 90).unwrap(), Some((id, 100)));
        assert_eq!(db.recent_ended_rsession(g, 201).unwrap(), None);
    }
}
