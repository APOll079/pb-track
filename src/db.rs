//! SQLite storage at ~/.local/share/pb-track/pb-track.db (WAL, bundled SQLite).
//!
//! Schema v2 adds canonical Roblox games (several place ids -> one game),
//! historical baseline totals, session sources (live / backfill), launcher tags
//! and executable merges. `open()` migrates a v1 database in place.

use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;

/// (launcher, instance) recorded for a session.
pub type SessionMeta = (Option<String>, Option<String>);
/// (motd, version, fetched_at) for a server key.
pub type ServerInfo = (Option<String>, Option<String>, i64);
use std::path::PathBuf;

use crate::util::data_dir;

pub fn db_path() -> PathBuf {
    data_dir().join("pb-track.db")
}

pub const SCHEMA_VERSION: i64 = 7;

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

/// v4: environment tags per session, ingested MangoHud logs, store playtime
/// baselines. Columns are added with ALTER TABLE in `migrate`; nothing is dropped.
/// v5: the server / match a game was on, next to (not instead of) the game's
/// own session. Rows are `s<id>` in telemetry and never count toward totals.
const SCHEMA_V5: &str = r#"
CREATE TABLE IF NOT EXISTS server_sessions (
    id                INTEGER PRIMARY KEY,
    game_key          TEXT NOT NULL,
    server_key        TEXT NOT NULL,
    label             TEXT NOT NULL,
    kind              TEXT NOT NULL,
    address           TEXT,
    parent_session_id INTEGER,
    started_at        INTEGER NOT NULL,
    ended_at          INTEGER,
    last_seen         INTEGER NOT NULL,
    source            TEXT NOT NULL DEFAULT 'live'
);
CREATE INDEX IF NOT EXISTS server_sessions_parent ON server_sessions(parent_session_id);
CREATE INDEX IF NOT EXISTS server_sessions_key ON server_sessions(server_key);
-- MangoHud statistics for the part of a log that falls inside a server session.
CREATE TABLE IF NOT EXISTS mango_slices (
    path       TEXT NOT NULL,
    session_id TEXT NOT NULL,
    stats      TEXT NOT NULL,
    driver     TEXT,
    kernel     TEXT,
    PRIMARY KEY (path, session_id)
);
CREATE TABLE IF NOT EXISTS server_names (
    server_key  TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    resolved_at INTEGER NOT NULL
);
"#;

/// v6 (additive): per-session launcher / instance, Minecraft mods, resource
/// packs and shaders seen in a session, and server status (MOTD) lookups.
const SCHEMA_V6: &str = r#"
CREATE TABLE IF NOT EXISTS session_meta (
    session_id TEXT PRIMARY KEY,
    launcher   TEXT,
    instance   TEXT
);
CREATE TABLE IF NOT EXISTS mc_content (
    session_id TEXT NOT NULL,
    kind       TEXT NOT NULL,
    name       TEXT NOT NULL,
    PRIMARY KEY (session_id, kind, name)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS server_info (
    server_key TEXT PRIMARY KEY,
    motd       TEXT,
    version    TEXT,
    players    TEXT,
    fetched_at INTEGER NOT NULL
);
"#;

/// v7 (additive): artwork attempts, game tags, hidden apps, reusable rules and
/// an operations log with undo data.
const SCHEMA_V7: &str = r#"
CREATE TABLE IF NOT EXISTS artwork (
    game_id    TEXT NOT NULL,
    kind       TEXT NOT NULL,
    source     TEXT NOT NULL,
    file       TEXT,
    origin     TEXT,
    status     TEXT NOT NULL,
    error      TEXT,
    fetched_at INTEGER NOT NULL,
    PRIMARY KEY (game_id, kind)
);
CREATE TABLE IF NOT EXISTS game_tags (
    game_id TEXT NOT NULL,
    tag     TEXT NOT NULL,
    source  TEXT NOT NULL,
    PRIMARY KEY (game_id, tag)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS game_hidden (
    game_id   TEXT PRIMARY KEY,
    hidden_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS rules (
    id         INTEGER PRIMARY KEY,
    kind       TEXT NOT NULL,
    pattern    TEXT NOT NULL,
    target     TEXT,
    enabled    INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL,
    applied_at INTEGER,
    hits       INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS ops_log (
    id        INTEGER PRIMARY KEY,
    at        INTEGER NOT NULL,
    action    TEXT NOT NULL,
    summary   TEXT NOT NULL,
    undo      TEXT,
    snapshot  TEXT,
    undone_at INTEGER
);
"#;

/// One recorded artwork attempt (`artwork` table).
#[derive(Debug, Clone)]
pub struct ArtRow {
    pub game_id: String,
    pub kind: String,
    pub source: String,
    pub file: Option<String>,
    pub origin: Option<String>,
    pub status: String,
    pub error: Option<String>,
    pub fetched_at: i64,
}

const SCHEMA_V4: &str = r#"
CREATE TABLE IF NOT EXISTS session_env (
    session_id  TEXT PRIMARY KEY,
    gpu_name    TEXT,
    gpu_driver  TEXT,
    kernel      TEXT,
    runtime     TEXT,
    recorded_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS mango_files (
    path        TEXT PRIMARY KEY,
    session_id  TEXT,
    status      TEXT NOT NULL,
    size        INTEGER NOT NULL DEFAULT 0,
    mtime       INTEGER NOT NULL DEFAULT 0,
    rows        INTEGER NOT NULL DEFAULT 0,
    started_at  INTEGER,
    ended_at    INTEGER,
    driver      TEXT,
    kernel      TEXT,
    stats       TEXT,
    checked_at  INTEGER NOT NULL DEFAULT 0,
    ingested_at INTEGER,
    deleted_at  INTEGER
);
CREATE INDEX IF NOT EXISTS mango_files_session ON mango_files(session_id);
CREATE TABLE IF NOT EXISTS app_baseline (
    game_key      TEXT NOT NULL,
    source        TEXT NOT NULL,
    store_id      TEXT NOT NULL,
    title         TEXT,
    seconds       INTEGER NOT NULL,
    store_seconds INTEGER NOT NULL,
    last_played   INTEGER,
    imported_at   INTEGER NOT NULL,
    PRIMARY KEY (game_key, source, store_id)
);
"#;

/// Hardware metrics kept as avg_<name> / peak_<name> in session_perf and as
/// <name> in telemetry buckets.
pub const HW_METRICS: &[&str] = &["cpu_mhz", "cpu_temp", "cpu_w", "gpu_mhz", "gpu_mem_mhz", "gpu_temp", "gpu_w", "sys_ram_pct"];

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
    pub title: Option<String>,
    pub source: Option<String>,
}

/// A timestamped session row. `id` is "a<rowid>" (app) or "r<rowid>" (Roblox experience).
#[derive(Debug, Clone)]
pub struct ServerSession {
    pub id: i64,
    pub game_key: String,
    pub server_key: String,
    pub label: String,
    pub kind: String,
    pub parent_session_id: Option<i64>,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub last_seen: i64,
}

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
        Self::open_path(&db_path())
    }

    pub fn open_path(path: &std::path::Path) -> Result<Db> {
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let db = Db { conn };
        db.migrate()?;
        // Cheap and idempotent: OpenDeck plugin helpers are never games.
        db.purge_opendeck()?;
        Ok(db)
    }

    /// Bring the schema up to date (after an import replaced the database).
    pub fn migrate_now(&self) -> Result<()> {
        self.conn.pragma_update(None, "journal_mode", "WAL")?;
        self.migrate()
    }

    /// Open a scratch copy (bundle import) and bring it up to date without the
    /// pre-migration backup a real database gets.
    pub fn open_scratch(path: &std::path::Path) -> Result<Db> {
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let db = Db { conn };
        db.migrate_inner(false)?;
        Ok(db)
    }

    fn migrate(&self) -> Result<()> {
        self.migrate_inner(true)
    }

    fn migrate_inner(&self, keep_copy: bool) -> Result<()> {
        let c = &self.conn;
        let version: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let has_tables: i64 = c.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'", [], |r| r.get(0))?;
        let on_disk = c.path().is_some_and(|p| !p.is_empty());
        if keep_copy && on_disk && has_tables > 0 && version < SCHEMA_VERSION {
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
        if version < 4 {
            c.execute_batch("BEGIN")?;
            let r = (|| -> Result<()> {
                c.execute_batch(SCHEMA_V4)?;
                add_column(c, "sessions", "merged_into", "INTEGER")?;
                add_column(c, "games", "title", "TEXT")?;
                add_column(c, "games", "source", "TEXT")?;
                for col in ["p01_low_fps", "median_fps", "high_fps", "frametime_avg_ms", "frametime_p99_ms", "avg_vram_mb"] {
                    add_column(c, "session_perf", col, "REAL")?;
                }
                for m in HW_METRICS {
                    add_column(c, "session_perf", &format!("avg_{m}"), "REAL")?;
                    add_column(c, "session_perf", &format!("peak_{m}"), "REAL")?;
                }
                add_column(c, "session_perf", "fps_source", "TEXT")?;
                add_column(c, "session_perf", "mango_ingested", "INTEGER NOT NULL DEFAULT 0")?;
                add_column(c, "telemetry", "frametime_ms", "REAL")?;
                for m in HW_METRICS {
                    add_column(c, "telemetry", m, "REAL")?;
                }
                c.execute_batch("PRAGMA user_version = 4")?;
                Ok(())
            })();
            match r {
                Ok(()) => c.execute_batch("COMMIT")?,
                Err(e) => {
                    let _ = c.execute_batch("ROLLBACK");
                    return Err(e.context("migrating database to v4"));
                }
            }
        }
        if version < 5 {
            c.execute_batch(&format!("BEGIN; {SCHEMA_V5} PRAGMA user_version = 5; COMMIT;"))
                .context("migrating database to v5")?;
        }
        if version < 6 {
            c.execute_batch(&format!("BEGIN; {SCHEMA_V6} PRAGMA user_version = 6; COMMIT;"))
                .context("migrating database to v6")?;
        }
        if version < 7 {
            c.execute_batch(&format!("BEGIN; {SCHEMA_V7} PRAGMA user_version = 7; COMMIT;"))
                .context("migrating database to v7")?;
        }
        // Idempotent: re-key history recorded under anti-cheat / bootstrap stubs.
        self.canonicalize_stubs().context("moving stub sessions to the real game")?;
        Ok(())
    }

    /// Sessions that older versions recorded under a stub (FortniteLauncher.exe,
    /// Foo_EAC.exe, …) move to the real game binary. Overlapping sessions of the
    /// two keys are combined into one so no minute counts twice; the absorbed rows
    /// stay in the table, marked `merged_into`, and are left out of reports.
    pub fn canonicalize_stubs(&self) -> Result<usize> {
        let games: Vec<(String, String, String, Option<String>, Option<String>, i64, i64)> = {
            let mut st = self.conn.prepare(
                "SELECT key, raw_name, kind, launcher, runner, first_seen, last_seen FROM games WHERE kind = 'wine'",
            )?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        let merges: std::collections::HashMap<String, String> = self.app_merges()?.into_iter().collect();
        let mut moved = 0;
        for (key, raw, kind, launcher, runner, first, last) in games {
            if !crate::config::is_stub(&raw) {
                continue;
            }
            // Target: a non-stub game it was merged with (either direction), else the name rule.
            let partner = merges
                .get(&key)
                .cloned()
                .or_else(|| merges.iter().find(|(_, t)| **t == key).map(|(f, _)| f.clone()))
                .filter(|k| {
                    self.conn
                        .query_row("SELECT raw_name FROM games WHERE key = ?1", [k], |r| r.get::<_, String>(0))
                        .optional()
                        .ok()
                        .flatten()
                        .is_some_and(|rn| !crate::config::is_stub(&rn))
                });
            let (target, target_raw) = match partner {
                Some(k) => {
                    let rn: String = self.conn.query_row("SELECT raw_name FROM games WHERE key = ?1", [&k], |r| r.get(0))?;
                    (k, rn)
                }
                None => match crate::config::stub_target(&raw) {
                    Some(t) => (format!("wine:{}", t.to_lowercase()), t),
                    None => continue,
                },
            };
            let pending: i64 = self.conn.query_row(
                "SELECT COUNT(*) FROM sessions WHERE game_key = ?1 AND merged_into IS NULL",
                [&key],
                |r| r.get(0),
            )?;
            let merge_ok = merges.get(&key) == Some(&target) && !merges.contains_key(&target);
            if pending == 0 && merge_ok {
                continue;
            }
            let tx = self.conn.unchecked_transaction()?;
            tx.execute(
                "INSERT INTO games(key, raw_name, kind, exe_path, first_seen, last_seen, launcher, runner)
                 VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, ?7)
                 ON CONFLICT(key) DO UPDATE SET first_seen = MIN(first_seen, ?4), last_seen = MAX(last_seen, ?5)",
                params![target, target_raw, kind, first, last, launcher, runner],
            )?;
            // Sessions of both keys, ordered, combined where they overlap.
            let rows: Vec<(i64, i64, Option<i64>, i64, String)> = {
                let mut st = tx.prepare(
                    "SELECT id, started_at, ended_at, last_seen, game_key FROM sessions
                     WHERE game_key IN (?1, ?2) AND merged_into IS NULL ORDER BY started_at, id",
                )?;
                let r = st.query_map(params![key, target], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?;
                r.collect::<std::result::Result<_, _>>()?
            };
            let mut cur: Option<(i64, i64, Option<i64>, i64)> = None; // keeper id, start, end, last_seen
            let mut absorbed: Vec<(i64, i64)> = Vec::new();
            let mut keepers: Vec<(i64, i64, Option<i64>, i64)> = Vec::new();
            for (id, start, end, ls, _) in rows {
                let end_v = end.unwrap_or(ls);
                match cur.as_mut() {
                    Some(c) if start < c.2.unwrap_or(c.3).max(c.3) => {
                        // Overlaps the running cluster.
                        c.2 = match (c.2, end) {
                            (Some(a), Some(b)) => Some(a.max(b)),
                            _ => None,
                        };
                        c.3 = c.3.max(ls).max(end_v);
                        absorbed.push((id, c.0));
                    }
                    _ => {
                        if let Some(c) = cur.take() {
                            keepers.push(c);
                        }
                        cur = Some((id, start, end, ls.max(end_v)));
                    }
                }
            }
            if let Some(c) = cur.take() {
                keepers.push(c);
            }
            for (id, _start, end, ls) in &keepers {
                tx.execute(
                    "UPDATE sessions SET game_key = ?2, ended_at = ?3, last_seen = ?4 WHERE id = ?1",
                    params![id, target, end, ls],
                )?;
            }
            for (id, into) in &absorbed {
                tx.execute("UPDATE sessions SET merged_into = ?2 WHERE id = ?1", params![id, into])?;
            }
            moved += keepers.len() + absorbed.len();
            // The stub now points at the real game, never the other way round.
            tx.execute("DELETE FROM app_merge WHERE from_key = ?1", [&target])?;
            tx.execute("UPDATE app_merge SET into_key = ?2 WHERE into_key = ?1", params![key, target])?;
            tx.execute(
                "INSERT INTO app_merge(from_key, into_key) VALUES (?1, ?2) ON CONFLICT(from_key) DO UPDATE SET into_key = ?2",
                params![key, target],
            )?;
            tx.commit()?;
            eprintln!("pb-track: moved {} session(s) of {raw} to {target_raw}", keepers.len() + absorbed.len());
        }
        Ok(moved)
    }

    pub fn meta_set(&self, k: &str, v: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta(k, v) VALUES (?1, ?2) ON CONFLICT(k) DO UPDATE SET v = ?2",
            params![k, v],
        )?;
        Ok(())
    }

    pub fn meta_get(&self, k: &str) -> Result<Option<String>> {
        Ok(self.conn.query_row("SELECT v FROM meta WHERE k = ?1", [k], |r| r.get(0)).optional()?.flatten())
    }

    // ---------------- v7: hidden apps, tags, artwork ----------------

    pub fn hidden_apps(&self) -> Result<std::collections::HashSet<String>> {
        let mut st = self.conn.prepare("SELECT game_id FROM game_hidden")?;
        let rows = st.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn set_app_hidden(&self, id: &str, hidden: bool) -> Result<()> {
        if hidden {
            self.conn.execute(
                "INSERT INTO game_hidden(game_id, hidden_at) VALUES (?1, ?2) ON CONFLICT(game_id) DO NOTHING",
                params![id, crate::util::now()],
            )?;
        } else {
            self.conn.execute("DELETE FROM game_hidden WHERE game_id = ?1", [id])?;
        }
        Ok(())
    }

    /// game id → tags (sorted).
    pub fn all_tags(&self) -> Result<HashMap<String, Vec<String>>> {
        let mut st = self.conn.prepare("SELECT game_id, tag FROM game_tags ORDER BY lower(tag)")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut m: HashMap<String, Vec<String>> = HashMap::new();
        for r in rows {
            let (g, t) = r?;
            let v = m.entry(g).or_default();
            // Older rows may hold "Racing" and "racing" for one game: show one.
            if !v.iter().any(|x| x.to_lowercase() == t.to_lowercase()) {
                v.push(t);
            }
        }
        Ok(m)
    }

    /// Add a tag. A user tag replaces an automatic one of the same name.
    pub fn add_tag(&self, id: &str, tag: &str, source: &str) -> Result<bool> {
        // Tags are case-insensitive: "racing" must not sit next to "Racing".
        let existing: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT tag, source FROM game_tags WHERE game_id = ?1 AND tag = ?2 COLLATE NOCASE",
                params![id, tag],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((old, old_src)) = existing {
            if source != "user" || (old_src == "user" && old == tag) {
                return Ok(false);
            }
            // A user tag takes over an automatic one (or re-spells their own).
            self.conn.execute("DELETE FROM game_tags WHERE game_id = ?1 AND tag = ?2", params![id, old])?;
        }
        let n = if source == "user" {
            self.conn.execute(
                "INSERT INTO game_tags(game_id, tag, source) VALUES (?1, ?2, ?3)
                 ON CONFLICT(game_id, tag) DO UPDATE SET source = excluded.source WHERE source != 'user'",
                params![id, tag, source],
            )?
        } else {
            self.conn.execute("INSERT OR IGNORE INTO game_tags(game_id, tag, source) VALUES (?1, ?2, ?3)", params![id, tag, source])?
        };
        Ok(n > 0)
    }

    pub fn remove_tag(&self, id: &str, tag: &str) -> Result<bool> {
        Ok(self.conn.execute("DELETE FROM game_tags WHERE game_id = ?1 AND tag = ?2 COLLATE NOCASE", params![id, tag])? > 0)
    }

    pub fn record_art(&self, a: &ArtRow) -> Result<()> {
        self.conn.execute(
            "INSERT INTO artwork(game_id, kind, source, file, origin, status, error, fetched_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(game_id, kind) DO UPDATE SET source = ?3, file = ?4, origin = ?5, status = ?6, error = ?7, fetched_at = ?8",
            params![a.game_id, a.kind, a.source, a.file, a.origin, a.status, a.error, a.fetched_at],
        )?;
        Ok(())
    }

    pub fn art_rows(&self) -> Result<HashMap<(String, String), ArtRow>> {
        let mut st = self.conn.prepare("SELECT game_id, kind, source, file, origin, status, error, fetched_at FROM artwork")?;
        let rows = st.query_map([], |r| {
            Ok(ArtRow {
                game_id: r.get(0)?,
                kind: r.get(1)?,
                source: r.get(2)?,
                file: r.get(3)?,
                origin: r.get(4)?,
                status: r.get(5)?,
                error: r.get(6)?,
                fetched_at: r.get(7)?,
            })
        })?;
        let mut m = HashMap::new();
        for r in rows {
            let a = r?;
            m.insert((a.game_id.clone(), a.kind.clone()), a);
        }
        Ok(m)
    }

    /// Close sessions left open by a crash / power loss at their last heartbeat.
    pub fn close_orphans(&self) -> Result<()> {
        self.conn.execute("UPDATE sessions SET ended_at = last_seen WHERE ended_at IS NULL", [])?;
        self.conn.execute("UPDATE roblox_sessions SET ended_at = last_seen WHERE ended_at IS NULL", [])?;
        self.conn.execute("UPDATE server_sessions SET ended_at = last_seen WHERE ended_at IS NULL", [])?;
        self.conn.execute("DELETE FROM server_sessions WHERE ended_at <= started_at", [])?;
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

    /// Store title and detection source learned at runtime (kept when unknown).
    pub fn set_game_meta(&self, key: &str, title: Option<&str>, source: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE games SET title = COALESCE(?2, title), source = COALESCE(?3, source) WHERE key = ?1",
            params![key, title, source],
        )?;
        Ok(())
    }

    /// (raw_name, title) of a game.
    pub fn game_names(&self, key: &str) -> Result<Option<(String, Option<String>)>> {
        Ok(self
            .conn
            .query_row("SELECT raw_name, title FROM games WHERE key = ?1", [key], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?)
    }

    /// Lowercased executable stems of a game and of everything merged into it
    /// (for matching MangoHud log names).
    pub fn exe_stems(&self, key: &str) -> Result<Vec<String>> {
        let mut st = self.conn.prepare(
            "SELECT raw_name FROM games WHERE key = ?1 OR key IN (SELECT from_key FROM app_merge WHERE into_key = ?1)",
        )?;
        let rows = st.query_map([key], |r| r.get::<_, String>(0))?;
        let mut v: Vec<String> = rows
            .filter_map(|r| r.ok())
            .filter(|n| !crate::config::is_stub(n))
            .map(|n| crate::util::stem(&n).to_lowercase())
            .filter(|n| !n.is_empty())
            .collect();
        v.sort();
        v.dedup();
        Ok(v)
    }

    // ---------------- store playtime (Heroic / Lutris) ----------------

    pub fn upsert_app_baseline(&self, key: &str, source: &str, store_id: &str, title: &str, seconds: i64, store_seconds: i64, last: Option<i64>) -> Result<()> {
        self.conn.execute(
            "INSERT INTO app_baseline(game_key, source, store_id, title, seconds, store_seconds, last_played, imported_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(game_key, source, store_id) DO UPDATE SET title = ?4, seconds = ?5, store_seconds = ?6,
                 last_played = ?7, imported_at = ?8",
            params![key, source, store_id, title, seconds, store_seconds, last, crate::util::now()],
        )?;
        Ok(())
    }

    pub fn app_baseline_rows(&self) -> Result<Vec<(String, String, i64)>> {
        let mut st = self.conn.prepare("SELECT game_key, source, seconds FROM app_baseline WHERE seconds > 0")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Live-tracked seconds of a game (and of keys merged into it).
    pub fn tracked_secs(&self, key: &str) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COALESCE(SUM(COALESCE(ended_at, last_seen) - started_at), 0) FROM sessions
             WHERE merged_into IS NULL AND (game_key = ?1 OR game_key IN (SELECT from_key FROM app_merge WHERE into_key = ?1))",
            [key],
            |r| r.get(0),
        )?)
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
        // A game session dropped as too short takes its server sessions along.
        self.conn.execute(
            "DELETE FROM server_sessions WHERE parent_session_id = ?1 AND NOT EXISTS (SELECT 1 FROM sessions WHERE id = ?1)",
            [id],
        )?;
        Ok(())
    }

    // ---------------------------------------------------------------- servers

    #[allow(clippy::too_many_arguments)]
    pub fn start_server_session(&self, game: &str, server_key: &str, label: &str, kind: &str, address: Option<&str>, parent: i64, now: i64) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO server_sessions(game_key, server_key, label, kind, address, parent_session_id, started_at, last_seen)
             VALUES (?1, ?2, COALESCE((SELECT name FROM server_names WHERE server_key = ?2), ?3), ?4, ?5, ?6, ?7, ?7)",
            params![game, server_key, label, kind, address, parent, now],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn end_server_session(&self, id: i64, end: i64, min_secs: i64) -> Result<()> {
        self.conn.execute("UPDATE server_sessions SET ended_at = ?2, last_seen = ?2 WHERE id = ?1", params![id, end])?;
        self.conn.execute("DELETE FROM server_sessions WHERE id = ?1 AND ended_at - started_at < ?2", params![id, min_secs])?;
        Ok(())
    }

    /// The same server, left within `since`, under the same game session.
    pub fn recent_ended_server_session(&self, server_key: &str, parent: i64, since: i64) -> Result<Option<(i64, i64)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, started_at FROM server_sessions WHERE server_key = ?1 AND parent_session_id = ?2
                 AND ended_at IS NOT NULL AND ended_at >= ?3 ORDER BY ended_at DESC LIMIT 1",
                params![server_key, parent, since],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    pub fn reopen_server_session(&self, id: i64, now: i64) -> Result<()> {
        self.conn.execute("UPDATE server_sessions SET ended_at = NULL, last_seen = ?2 WHERE id = ?1", params![id, now])?;
        Ok(())
    }

    pub fn heartbeat_server_session(&self, id: i64, now: i64) -> Result<()> {
        self.conn.execute("UPDATE server_sessions SET last_seen = ?2 WHERE id = ?1", params![id, now])?;
        Ok(())
    }

    /// A resolved name (A2S / reverse DNS) for a server, applied to its sessions.
    pub fn set_server_name(&self, server_key: &str, name: &str, now: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO server_names(server_key, name, resolved_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(server_key) DO UPDATE SET name = ?2, resolved_at = ?3",
            params![server_key, name, now],
        )?;
        self.conn.execute("UPDATE server_sessions SET label = ?2 WHERE server_key = ?1", params![server_key, name])?;
        Ok(())
    }

    pub fn set_server_session_label(&self, id: i64, label: &str) -> Result<()> {
        self.conn.execute("UPDATE server_sessions SET label = ?2 WHERE id = ?1", params![id, label])?;
        Ok(())
    }

    pub fn server_name(&self, server_key: &str) -> Result<Option<String>> {
        Ok(self.conn.query_row("SELECT name FROM server_names WHERE server_key = ?1", [server_key], |r| r.get(0)).optional()?)
    }

    /// Launcher (and instance / profile folder name) of one session, e.g. ("modrinth", "Fabulously Optimized").
    pub fn set_session_meta(&self, sid: &str, launcher: Option<&str>, instance: Option<&str>) -> Result<()> {
        self.conn.execute(
            "INSERT INTO session_meta (session_id, launcher, instance) VALUES (?1, ?2, ?3)
             ON CONFLICT(session_id) DO UPDATE SET launcher = COALESCE(excluded.launcher, launcher),
                                                   instance = COALESCE(excluded.instance, instance)",
            params![sid, launcher, instance],
        )?;
        Ok(())
    }

    pub fn session_meta(&self) -> Result<HashMap<String, SessionMeta>> {
        let mut st = self.conn.prepare("SELECT session_id, launcher, instance FROM session_meta")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?))))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Record mods / resource packs / shaders in use during a session (idempotent).
    pub fn add_mc_content(&self, sid: &str, items: &[(&str, String)]) -> Result<usize> {
        let mut n = 0;
        let mut st = self.conn.prepare("INSERT OR IGNORE INTO mc_content (session_id, kind, name) VALUES (?1, ?2, ?3)")?;
        for (kind, name) in items {
            n += st.execute(params![sid, kind, name])?;
        }
        Ok(n)
    }

    /// (session id, kind, name) for every recorded session.
    pub fn mc_content(&self) -> Result<Vec<(String, String, String)>> {
        let mut st = self.conn.prepare("SELECT session_id, kind, name FROM mc_content")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn set_server_info(&self, server_key: &str, motd: Option<&str>, version: Option<&str>, players: Option<&str>, now: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO server_info (server_key, motd, version, players, fetched_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(server_key) DO UPDATE SET motd = COALESCE(excluded.motd, motd),
                 version = COALESCE(excluded.version, version), players = COALESCE(excluded.players, players),
                 fetched_at = excluded.fetched_at",
            params![server_key, motd, version, players, now],
        )?;
        Ok(())
    }

    /// server_key → (motd, version, fetched_at).
    pub fn server_infos(&self) -> Result<HashMap<String, ServerInfo>> {
        let mut st = self.conn.prepare("SELECT server_key, motd, version, fetched_at FROM server_info")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?, r.get(3)?))))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Mango log paths that cover a session: its own logs, and logs it has a slice of.
    pub fn mango_paths_for(&self, sid: &str) -> Result<Vec<(String, Option<i64>)>> {
        let mut st = self.conn.prepare(
            "SELECT path, started_at FROM mango_files WHERE session_id = ?1 AND deleted_at IS NULL
             UNION SELECT f.path, f.started_at FROM mango_slices s JOIN mango_files f ON f.path = s.path
             WHERE s.session_id = ?1 AND f.deleted_at IS NULL",
        )?;
        let rows = st.query_map([sid], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn server_sessions(&self) -> Result<Vec<ServerSession>> {
        let mut st = self.conn.prepare(
            "SELECT id, game_key, server_key, label, kind, parent_session_id, started_at, ended_at, last_seen FROM server_sessions",
        )?;
        let rows = st.query_map([], |r| {
            Ok(ServerSession {
                id: r.get(0)?,
                game_key: r.get(1)?,
                server_key: r.get(2)?,
                label: r.get(3)?,
                kind: r.get(4)?,
                parent_session_id: r.get(5)?,
                started_at: r.get(6)?,
                ended_at: r.get(7)?,
                last_seen: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// The latest live session of `key` that ended at or after `since`, with its start.
    pub fn recent_ended_session(&self, key: &str, since: i64) -> Result<Option<(i64, i64)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, started_at FROM sessions WHERE game_key = ?1 AND source = 'live' AND merged_into IS NULL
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
            "SELECT key, raw_name, kind, COALESCE(launcher, 'wine'), runner, exe_path, first_seen, last_seen, title, source FROM games",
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
                title: r.get(8)?,
                source: r.get(9)?,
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

    /// A place's universe became known from the log. If another game already owns
    /// that universe (e.g. a grouped experience like "LGBTQ+ Vibe" and one of its
    /// sub-places) and this place only had an unnamed placeholder, the placeholder
    /// joins that game. Returns the place's canonical game.
    pub fn adopt_universe(&self, place: u64, universe: u64) -> Result<i64> {
        if let (Some(owner), Some(cur)) = (self.game_by_universe(universe)?, self.game_for_place(place)?) {
            if owner != cur {
                let placeholder = self.roblox_game(cur)?.is_some_and(|g| g.name.is_none() && !g.name_locked);
                if placeholder {
                    self.merge_roblox_games(cur, owner)?;
                    return Ok(owner);
                }
            }
        }
        self.ensure_game_for_place(place, Some(universe), None)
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

    /// The live experience session that ended last (any game), if it ended at or
    /// after `since`: (session id, canonical game id, started_at). A hop merge may
    /// only reopen this one, so time spent in another experience in between is
    /// never folded into an earlier session.
    pub fn last_ended_rsession(&self, since: i64) -> Result<Option<(i64, i64, i64)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT rs.id, m.game_id, rs.started_at FROM roblox_sessions rs
                 JOIN roblox_place_map m ON m.place_id = rs.place_id
                 WHERE rs.source = 'live' AND rs.ended_at IS NOT NULL AND rs.ended_at >= ?1
                 ORDER BY rs.ended_at DESC, rs.id DESC LIMIT 1",
                params![since],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?)
    }

    /// Remove an experience session that turned out to continue an earlier one.
    pub fn discard_rsession(&self, id: i64) -> Result<()> {
        self.conn.execute("DELETE FROM roblox_sessions WHERE id = ?1", [id])?;
        Ok(())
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
                "SELECT id, game_key, started_at, ended_at, last_seen, source FROM sessions WHERE merged_into IS NULL",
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

    pub fn split_id(id: &str) -> Result<(&'static str, i64)> {
        let (t, n) = id.split_at(1.min(id.len()));
        let n: i64 = n.parse().context("bad session id")?;
        match t {
            "a" => Ok(("sessions", n)),
            "r" => Ok(("roblox_sessions", n)),
            "s" => Ok(("server_sessions", n)),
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
        // Callers that batch several changes (ops.rs) already hold a transaction.
        let tx = if self.conn.is_autocommit() { Some(self.conn.unchecked_transaction()?) } else { None };
        self.conn.execute(&format!("DELETE FROM {table} WHERE id = ?1"), [n])?;
        crate::telemetry::delete(self, id)?;
        if table == "sessions" {
            let children: Vec<i64> = {
                let mut st = self.conn.prepare("SELECT id FROM server_sessions WHERE parent_session_id = ?1")?;
                let r = st.query_map([n], |r| r.get(0))?;
                r.collect::<std::result::Result<_, _>>()?
            };
            for c in children {
                self.conn.execute("DELETE FROM server_sessions WHERE id = ?1", [c])?;
                crate::telemetry::delete(self, &format!("s{c}"))?;
            }
        }
        if let Some(tx) = tx {
            tx.commit()?;
        }
        Ok(())
    }

    /// Split a finished session in two at `at`. Returns the new session's id.
    pub fn split_session(&self, id: &str, at: i64) -> Result<String> {
        let tx = self.conn.unchecked_transaction()?;
        let new_sid = self.split_rows(id, at)?;
        tx.commit()?;
        Ok(new_sid)
    }

    /// The work of `split_session`, inside the caller's transaction.
    fn split_rows(&self, id: &str, at: i64) -> Result<String> {
        let (table, n) = Self::split_id(id)?;
        let Some((start, end)) = self.session_bounds(id)? else { bail!("no such session") };
        let Some(end) = end else { bail!("that session is still running") };
        if at <= start || at >= end {
            bail!("the split point must fall inside the session");
        }
        let tx = &self.conn;
        if table == "sessions" {
            tx.execute(
                "INSERT INTO sessions(game_key, started_at, ended_at, last_seen, source)
                 SELECT game_key, ?2, ended_at, ended_at, source FROM sessions WHERE id = ?1",
                params![n, at],
            )?;
        } else if table == "server_sessions" {
            tx.execute(
                "INSERT INTO server_sessions(game_key, server_key, label, kind, address, parent_session_id, started_at, ended_at, last_seen, source)
                 SELECT game_key, server_key, label, kind, address, parent_session_id, ?2, ended_at, ended_at, source FROM server_sessions WHERE id = ?1",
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
        if table == "sessions" {
            // Server sessions follow the half they belong to; one that spans the
            // split point is split as well.
            let kids: Vec<(i64, i64, i64)> = {
                let mut st = tx.prepare("SELECT id, started_at, COALESCE(ended_at, last_seen) FROM server_sessions WHERE parent_session_id = ?1")?;
                let r = st.query_map([n], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
                r.collect::<std::result::Result<_, _>>()?
            };
            for (k, s0, s1) in kids {
                if s0 >= at {
                    tx.execute("UPDATE server_sessions SET parent_session_id = ?2 WHERE id = ?1", params![k, new_id])?;
                } else if s1 > at {
                    let ks = self.split_rows(&format!("s{k}"), at)?;
                    tx.execute("UPDATE server_sessions SET parent_session_id = ?2 WHERE id = ?1", params![&ks[1..], new_id])?;
                }
            }
        }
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
    fn tags_are_case_insensitive() {
        let db = test_db();
        let tags = |db: &Db| {
            let mut v: Vec<(String, String)> = db
                .conn
                .prepare("SELECT tag, source FROM game_tags WHERE game_id = 'rbx:1' ORDER BY tag")
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            v.sort();
            v
        };
        assert!(db.add_tag("rbx:1", "Racing", "user").unwrap());
        assert!(!db.add_tag("rbx:1", "racing", "steam").unwrap());
        assert!(!db.add_tag("rbx:1", "Racing", "user").unwrap());
        assert!(db.add_tag("rbx:1", "racing", "user").unwrap());
        assert_eq!(tags(&db), vec![("racing".to_string(), "user".to_string())]);
        assert!(db.add_tag("rbx:1", "Obby", "roblox").unwrap());
        assert!(db.add_tag("rbx:1", "OBBY", "user").unwrap());
        assert_eq!(tags(&db), vec![("OBBY".into(), "user".into()), ("racing".into(), "user".into())]);
    }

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
        assert_eq!(db.last_ended_rsession(200 - 90).unwrap(), Some((id, g, 100)));
        assert_eq!(db.last_ended_rsession(201).unwrap(), None);
        // Another experience ending later is now the last one: no hop back to 42.
        let other = db.ensure_game_for_place(77, None, None).unwrap();
        let o = db.start_rsession(77, None, 210).unwrap();
        db.end_rsession(o, 260, 0).unwrap();
        assert_eq!(db.last_ended_rsession(200 - 90).unwrap(), Some((o, other, 210)));
        db.discard_rsession(o).unwrap();
        assert_eq!(db.last_ended_rsession(200 - 90).unwrap(), Some((id, g, 100)));
    }

    #[test]
    fn stub_sessions_move_without_double_counting() {
        let db = test_db();
        let launcher = "wine:fortnitelauncher.exe";
        let ship = "wine:fortniteclient-win64-shipping.exe";
        db.upsert_game(launcher, "FortniteLauncher.exe", "wine", "x", "epic", Some("heroic"), 100).unwrap();
        db.upsert_game(ship, "FortniteClient-Win64-Shipping.exe", "wine", "y", "epic", Some("heroic"), 100).unwrap();
        // An old merge in the wrong direction.
        db.merge_apps(ship, launcher).unwrap();
        let s = |k: &str, a: i64, b: i64| {
            let id = db.start_session(k, a).unwrap();
            db.end_session(id, b, 0).unwrap();
            id
        };
        let l1 = s(launcher, 1000, 2000);
        let _s1 = s(ship, 1010, 2100); // overlaps l1
        let l2 = s(launcher, 5000, 6000); // alone
        let total_before = 2100 - 1000 + 1000;
        db.canonicalize_stubs().unwrap();
        let rows = db.all_sessions().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r.app_key.as_deref() == Some(ship)));
        let total: i64 = rows.iter().map(|r| r.ended_at.unwrap() - r.started_at).sum();
        assert_eq!(total, total_before);
        assert!(rows.iter().any(|r| r.id == format!("a{l1}") && r.started_at == 1000 && r.ended_at == Some(2100)));
        assert!(rows.iter().any(|r| r.id == format!("a{l2}")));
        // Nothing deleted: the absorbed row is still there.
        let n: i64 = db.conn.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 3);
        let merges = db.app_merges().unwrap();
        assert_eq!(merges, vec![(launcher.to_string(), ship.to_string())]);
        // Idempotent.
        assert_eq!(db.canonicalize_stubs().unwrap(), 0);
        assert_eq!(db.all_sessions().unwrap().len(), 2);
        assert_eq!(db.exe_stems(ship).unwrap(), vec!["fortniteclient-win64-shipping".to_string()]);
    }

    #[test]
    fn v3_database_upgrades_in_place() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA_V1).unwrap();
        let db = Db { conn };
        // Pretend v3: create v2/v3 tables, a session with telemetry, and set the version.
        db.conn.execute_batch(SCHEMA_V2).unwrap();
        add_column(&db.conn, "games", "launcher", "TEXT").unwrap();
        add_column(&db.conn, "games", "runner", "TEXT").unwrap();
        add_column(&db.conn, "sessions", "source", "TEXT NOT NULL DEFAULT 'live'").unwrap();
        add_column(&db.conn, "roblox_sessions", "source", "TEXT NOT NULL DEFAULT 'live'").unwrap();
        db.conn.execute_batch(SCHEMA_V3).unwrap();
        db.conn.execute_batch("PRAGMA user_version = 3").unwrap();
        db.upsert_game("wine:a.exe", "A.exe", "wine", "a", "wine", None, 1).unwrap();
        let id = db.start_session("wine:a.exe", 10).unwrap();
        db.conn.execute("UPDATE sessions SET ended_at = 100, last_seen = 100 WHERE id = ?1", [id]).unwrap();
        db.conn.execute("INSERT INTO session_perf(session_id, avg_fps, updated_at) VALUES ('a1', 60, 1)", []).unwrap();
        db.migrate().unwrap();
        db.migrate().unwrap();
        let v: i64 = db.conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, SCHEMA_VERSION);
        assert_eq!(db.all_sessions().unwrap().len(), 1);
        assert!(db.server_sessions().unwrap().is_empty());
        assert!(has_column(&db.conn, "mango_slices", "stats").unwrap());
        let f: f64 = db.conn.query_row("SELECT avg_fps FROM session_perf WHERE session_id = 'a1'", [], |r| r.get(0)).unwrap();
        assert_eq!(f, 60.0);
        assert!(has_column(&db.conn, "telemetry", "gpu_temp").unwrap());
        assert!(has_column(&db.conn, "session_perf", "mango_ingested").unwrap());
    }

    #[test]
    fn server_sessions_follow_their_game() {
        let db = test_db();
        let v: i64 = db.conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, SCHEMA_VERSION);
        db.upsert_game("native:minecraft", "Minecraft", "native", "/usr/bin/java", "native", None, 0).unwrap();
        // Game session 1000..2000 with two servers.
        let g = db.start_session("native:minecraft", 1000).unwrap();
        let s1 = db.start_server_session("native:minecraft", "mc:play.example.org", "play.example.org", "minecraft", None, g, 1100).unwrap();
        db.end_server_session(s1, 1500, 60).unwrap();
        let s2 = db.start_server_session("native:minecraft", "mc:other.example.net", "other.example.net", "minecraft", None, g, 1600).unwrap();
        db.end_server_session(s2, 1900, 60).unwrap();
        // Too short: dropped like any session.
        let s3 = db.start_server_session("native:minecraft", "mc:x", "x", "minecraft", None, g, 1950).unwrap();
        db.end_server_session(s3, 1960, 60).unwrap();
        db.end_session(g, 2000, 60).unwrap();
        assert_eq!(db.server_sessions().unwrap().len(), 2);
        // Rejoining within the merge window finds the same row.
        assert_eq!(db.recent_ended_server_session("mc:other.example.net", g, 1850).unwrap().map(|r| r.0), Some(s2));
        // A resolved name applies to past and future sessions of that server.
        db.set_server_name("mc:play.example.org", "Example Network", 1).unwrap();
        let l: String = db.conn.query_row("SELECT label FROM server_sessions WHERE id = ?1", [s1], |r| r.get(0)).unwrap();
        assert_eq!(l, "Example Network");
        // Telemetry of server sessions survives orphan pruning while the row exists.
        db.conn.execute("INSERT INTO session_perf(session_id, updated_at, sample_count) VALUES (?1, 0, 1)", [format!("s{s1}")]).unwrap();
        crate::telemetry::prune_orphans(&db).unwrap();
        let n: i64 = db.conn.query_row("SELECT COUNT(*) FROM session_perf", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);

        // Splitting the game at 1300 splits the server that spans it and moves the later one.
        let new = db.split_session(&format!("a{g}"), 1300).unwrap();
        let new_id: i64 = new[1..].parse().unwrap();
        let rows = db.server_sessions().unwrap();
        let under = |p: i64| rows.iter().filter(|r| r.parent_session_id == Some(p)).map(|r| (r.started_at, r.ended_at.unwrap())).collect::<Vec<_>>();
        assert_eq!(under(g), vec![(1100, 1300)]);
        let mut later = under(new_id);
        later.sort();
        assert_eq!(later, vec![(1300, 1500), (1600, 1900)]);
        // Deleting a game session deletes its server sessions.
        db.delete_session(&new).unwrap();
        assert_eq!(db.server_sessions().unwrap().len(), 1);

        // A game session dropped as too short takes its servers along.
        let g2 = db.start_session("native:minecraft", 5000).unwrap();
        let k = db.start_server_session("native:minecraft", "mc:y", "y", "minecraft", None, g2, 5001).unwrap();
        db.end_server_session(k, 5030, 0).unwrap();
        db.end_session(g2, 5030, 60).unwrap();
        assert!(db.server_sessions().unwrap().iter().all(|r| r.id != k));
    }
}
