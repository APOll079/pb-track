//! Settings exposed to the dashboard: a validated view of config.toml and
//! comment-preserving edits to it. The daemon notices the new mtime on its
//! next poll and reloads; the web API reads the config per request.

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};

use crate::config::{config_path, Config, MetricsConfig, DEFAULT_CONFIG};

pub const POLL_CHOICES: &[u64] = &[250, 500, 1000, 2000, 5000];

#[derive(Clone, Copy)]
enum Ty {
    Bool,
    Int(i64, i64),
    Float(f64, f64),
    Choice(&'static [u64]),
    Str(usize),
    Enum(&'static [&'static str]),
}

pub const SYNC_MODES: &[&str] = &["off", "push", "receive"];

/// (api section, api key, toml table ("" = top level), toml key, type)
const FIELDS: &[(&str, &str, &str, &str, Ty)] = &[
    ("general", "title", "ui", "title", Ty::Str(80)),
    ("polling", "poll_interval_ms", "daemon", "poll_interval_ms", Ty::Choice(POLL_CHOICES)),
    ("polling", "hop_merge_secs", "", "hop_merge_secs", Ty::Int(0, 3600)),
    ("polling", "min_session_secs", "", "min_session_secs", Ty::Int(0, 3600)),
    ("polling", "sample_secs", "telemetry", "sample_secs", Ty::Int(1, 60)),
    ("polling", "filter_loading", "mangohud", "filter_loading", Ty::Bool),
    ("polling", "min_fps", "mangohud", "min_fps", Ty::Float(0.0, 1000.0)),
    ("polling", "max_frametime_ms", "mangohud", "max_frametime_ms", Ty::Float(10.0, 10000.0)),
    ("polling", "trim_secs", "mangohud", "trim_secs", Ty::Float(0.0, 300.0)),
    ("polling", "ingest_interval_secs", "mangohud", "ingest_interval_secs", Ty::Int(5, 3600)),
    ("sources", "steam", "sources", "steam", Ty::Bool),
    ("sources", "wine", "sources", "wine", Ty::Bool),
    ("sources", "epic", "sources", "epic", Ty::Bool),
    ("sources", "heroic_lutris", "sources", "heroic_lutris", Ty::Bool),
    ("sources", "flatpak_sober", "sources", "flatpak_sober", Ty::Bool),
    ("sources", "native", "sources", "native", Ty::Bool),
    ("sources", "track_roblox", "", "track_roblox", Ty::Bool),
    ("telemetry", "enabled", "telemetry", "enabled", Ty::Bool),
    ("mangohud", "folder", "telemetry", "mangohud_log_dir", Ty::Str(1024)),
    ("mangohud", "log_interval_ms", "mangohud", "log_interval_ms", Ty::Int(10, 10000)),
    ("mangohud", "invisible", "mangohud", "invisible", Ty::Bool),
    ("mangohud", "auto_cleanup", "mangohud", "auto_cleanup", Ty::Bool),
    ("mangohud", "retention_hours", "mangohud", "retention_hours", Ty::Int(24, 24 * 365)),
    ("mangohud", "auto_fetch_art", "ui", "auto_fetch_art", Ty::Bool),
    ("servers", "track_servers", "servers", "track_servers", Ty::Bool),
    ("servers", "socket_detection", "servers", "socket_detection", Ty::Bool),
    ("servers", "min_secs", "servers", "min_secs", Ty::Int(5, 600)),
    ("servers", "resolve_names", "servers", "resolve_names", Ty::Bool),
    ("mangohud", "roblox_fps_clamp", "mangohud", "roblox_fps_clamp", Ty::Bool),
    ("ui", "experimental_ui", "ui", "experimental_ui", Ty::Bool),
    ("ui", "poweruser", "ui", "poweruser", Ty::Bool),
    ("ui", "graph_points", "ui", "graph_points", Ty::Int(0, 20_000)),
    ("ui", "top_games", "ui", "top_games", Ty::Int(3, 50)),
    ("ui", "sessions_page", "ui", "sessions_page", Ty::Int(25, 1000)),
    ("artwork", "remote", "artwork", "remote", Ty::Bool),
    ("artwork", "steam_cdn", "artwork", "steam_cdn", Ty::Bool),
    ("artwork", "fetch_genres", "artwork", "fetch_genres", Ty::Bool),
    ("artwork", "retry_days", "artwork", "retry_days", Ty::Int(1, 365)),
    ("sync", "mode", "sync", "mode", Ty::Enum(SYNC_MODES)),
    ("sync", "server_url", "sync", "server_url", Ty::Str(300)),
    // Write-only: set (or cleared with "") here, never returned by view().
    ("sync", "token", "sync", "token", Ty::Str(256)),
    ("sync", "interval_secs", "sync", "interval_secs", Ty::Int(60, 86_400)),
    ("sync", "live_secs", "sync", "live_secs", Ty::Int(2, 300)),
];

/// Wider limits that apply while Poweruser mode is on. Only thresholds are
/// relaxed; nothing here can delete data (log retention keeps its 24 h floor).
const POWER_LIMITS: &[(&str, &str, Ty)] = &[
    ("polling", "hop_merge_secs", Ty::Int(0, 86_400)),
    ("polling", "min_session_secs", Ty::Int(0, 86_400)),
    ("polling", "sample_secs", Ty::Int(1, 600)),
    ("polling", "min_fps", Ty::Float(0.0, 2000.0)),
    ("polling", "max_frametime_ms", Ty::Float(1.0, 60_000.0)),
    ("polling", "trim_secs", Ty::Float(0.0, 3600.0)),
    ("polling", "ingest_interval_secs", Ty::Int(1, 86_400)),
    ("mangohud", "log_interval_ms", Ty::Int(1, 60_000)),
    ("servers", "min_secs", Ty::Int(1, 3600)),
    ("ui", "graph_points", Ty::Int(0, 1_000_000)),
    ("ui", "top_games", Ty::Int(1, 500)),
    ("ui", "sessions_page", Ty::Int(10, 20_000)),
];

/// The type (with its limits) of a setting, widened in Poweruser mode.
fn field_ty(section: &str, key: &str, poweruser: bool) -> Option<Ty> {
    let base = FIELDS.iter().find(|f| f.0 == section && f.1 == key).map(|f| f.4)?;
    if poweruser {
        if let Some(p) = POWER_LIMITS.iter().find(|p| p.0 == section && p.1 == key) {
            return Some(p.2);
        }
    }
    Some(base)
}

/// `{"polling.min_fps": [0, 1000], …}`: the numeric limits the dashboard enforces.
fn limits(poweruser: bool) -> Value {
    let mut m = Map::new();
    for f in FIELDS {
        let lim = match field_ty(f.0, f.1, poweruser) {
            Some(Ty::Int(lo, hi)) => json!([lo, hi]),
            Some(Ty::Float(lo, hi)) => json!([lo, hi]),
            _ => continue,
        };
        m.insert(format!("{}.{}", f.0, f.1), lim);
    }
    Value::Object(m)
}

/// The settings the dashboard shows, from an already loaded config.
pub fn view(cfg: &Config) -> Value {
    let m = &cfg.mangohud;
    json!({
        "general": { "title": cfg.ui.title, "effective_title": cfg.title(), "timezone": cfg.timezone },
        "polling": {
            "poll_interval_ms": cfg.poll_ms(),
            "hop_merge_secs": cfg.hop_merge_secs,
            "min_session_secs": cfg.min_session_secs,
            "sample_secs": cfg.telemetry.sample_secs,
            "filter_loading": m.filter_loading,
            "min_fps": m.min_fps,
            "max_frametime_ms": m.max_frametime_ms,
            "trim_secs": m.trim_secs,
            "ingest_interval_secs": m.ingest_interval_secs,
        },
        "sources": {
            "steam": cfg.steam_enabled(),
            "wine": cfg.sources.wine,
            "epic": cfg.sources.epic,
            "heroic_lutris": cfg.sources.heroic_lutris,
            "flatpak_sober": cfg.sources.flatpak_sober,
            "native": cfg.sources.native,
            "track_roblox": cfg.track_roblox,
        },
        "telemetry": { "enabled": cfg.telemetry.enabled },
        "metrics": serde_json::to_value(&cfg.metrics).unwrap_or(Value::Null),
        "mangohud": {
            "folder": cfg.telemetry.mangohud_log_dir,
            "folders": crate::mango::dirs(&cfg.telemetry.mangohud_log_dir).iter().map(|d| d.display().to_string()).collect::<Vec<_>>(),
            "log_interval_ms": m.log_interval_ms,
            "invisible": m.invisible,
            "auto_cleanup": m.auto_cleanup,
            "retention_hours": m.retention_hours,
            "auto_fetch_art": cfg.ui.auto_fetch_art,
            "roblox_fps_clamp": m.roblox_fps_clamp,
        },
        "ui": {
            "experimental_ui": cfg.ui.experimental_ui,
            "poweruser": cfg.ui.poweruser,
            "graph_points": cfg.ui.graph_points,
            "top_games": cfg.ui.top_games,
            "sessions_page": cfg.ui.sessions_page,
        },
        "limits": limits(cfg.ui.poweruser),
        "servers": {
            "track_servers": cfg.servers.track_servers,
            "socket_detection": cfg.servers.socket_detection,
            "min_secs": cfg.servers.min_secs,
            "resolve_names": cfg.servers.resolve_names,
            "ignore": cfg.servers.ignore,
        },
        "artwork": {
            "remote": cfg.artwork.remote,
            "steam_cdn": cfg.artwork.steam_cdn,
            "fetch_genres": cfg.artwork.fetch_genres,
            "retry_days": cfg.artwork.retry_days,
        },
        "sync": {
            "mode": cfg.sync.mode,
            "server_url": cfg.sync.server_url,
            "token_set": !cfg.sync.token.is_empty(),
            "interval_secs": cfg.sync.interval_secs,
            "live_secs": cfg.sync.live_secs,
            "env_overrides": env_overrides(),
        },
        "choices": { "poll_interval_ms": POLL_CHOICES, "sync_mode": SYNC_MODES },
        "config_path": config_path().display().to_string(),
        "config_mtime": config_mtime(),
    })
}

/// Settings currently forced by environment variables (names only, never values).
fn env_overrides() -> Vec<&'static str> {
    ["PB_TRACK_BIND", "PB_TRACK_PORT", "PB_TRACK_SYNC_MODE", "PB_TRACK_SYNC_TOKEN", "PB_TRACK_SYNC_URL"]
        .into_iter()
        .filter(|k| std::env::var(k).is_ok_and(|v| !v.trim().is_empty()))
        .collect()
}

pub fn config_mtime() -> Option<i64> {
    std::fs::metadata(config_path())
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
}

fn coerce(v: &Value, ty: Ty, name: &str) -> Result<toml_edit::Value> {
    Ok(match ty {
        Ty::Bool => v.as_bool().with_context(|| format!("{name} must be true or false"))?.into(),
        Ty::Int(lo, hi) => {
            let n = v.as_f64().with_context(|| format!("{name} must be a number"))?;
            if n.fract() != 0.0 || n < lo as f64 || n > hi as f64 {
                bail!("{name} must be a whole number from {lo} to {hi}");
            }
            (n as i64).into()
        }
        Ty::Float(lo, hi) => {
            let n = v.as_f64().with_context(|| format!("{name} must be a number"))?;
            if !(lo..=hi).contains(&n) {
                bail!("{name} must be between {lo} and {hi}");
            }
            n.into()
        }
        Ty::Choice(list) => {
            let n = v.as_u64().with_context(|| format!("{name} must be one of {list:?}"))?;
            if !list.contains(&n) {
                bail!("{name} must be one of {list:?}");
            }
            (n as i64).into()
        }
        Ty::Enum(list) => {
            let s = v.as_str().with_context(|| format!("{name} must be one of {list:?}"))?.trim();
            if !list.contains(&s) {
                bail!("{name} must be one of {list:?}");
            }
            s.into()
        }
        Ty::Str(max) => {
            let s = v.as_str().with_context(|| format!("{name} must be text"))?.trim();
            if s.chars().count() > max || s.chars().any(|c| c.is_control()) {
                bail!("{name} is too long or contains control characters");
            }
            s.into()
        }
    })
}

/// Apply a partial update, e.g. `{"polling": {"poll_interval_ms": 500}}` or
/// `{"metrics": {"vram": false}}`. All-or-nothing: an invalid value changes nothing.
/// Returns the dotted names that changed.
pub fn apply(patch: &Value) -> Result<Vec<String>> {
    let obj = patch.as_object().context("send a JSON object")?;
    // Poweruser limits apply when the mode is on, or is being turned on in this same patch.
    let poweruser = match patch.pointer("/ui/poweruser").and_then(Value::as_bool) {
        Some(p) => p,
        None => Config::load_or_create().map(|c| c.ui.poweruser).unwrap_or(false),
    };
    let mut edits: Vec<(&str, &str, toml_edit::Value, String)> = Vec::new();
    for (section, inner) in obj {
        let inner = inner.as_object().with_context(|| format!("{section} must be an object"))?;
        for (k, v) in inner {
            let name = format!("{section}.{k}");
            if section == "metrics" {
                if !MetricsConfig::NAMES.contains(&k.as_str()) {
                    bail!("unknown setting {name}");
                }
                let b = v.as_bool().with_context(|| format!("{name} must be true or false"))?;
                let key: &'static str = MetricsConfig::NAMES.iter().find(|n| **n == k.as_str()).unwrap();
                edits.push(("metrics", key, b.into(), name));
                continue;
            }
            let Some(&(_, _, table, key, _)) = FIELDS.iter().find(|f| f.0 == section && f.1 == k) else {
                bail!("unknown setting {name}");
            };
            let ty = field_ty(section, k, poweruser).unwrap();
            let val = coerce(v, ty, &name)?;
            if section == "sync" && k == "server_url" {
                let s = val.as_str().unwrap_or("");
                if !s.is_empty() && !(s.starts_with("http://") || s.starts_with("https://")) {
                    bail!("sync.server_url must start with http:// or https:// (or be empty)");
                }
            }
            if section == "mangohud" && k == "folder" {
                let s = val.as_str().unwrap_or("");
                if !s.is_empty() && s.split(':').any(|p| !(p.starts_with('/') || p.starts_with("~/"))) {
                    bail!("mangohud.folder must be an absolute path (or ~/…)");
                }
            }
            edits.push((table, key, val, name));
        }
    }
    if edits.is_empty() {
        return Ok(vec![]);
    }
    Config::load_or_create()?; // make sure the file exists with every section
    let path = config_path();
    let text = std::fs::read_to_string(&path)?;
    let mut doc: toml_edit::DocumentMut = text.parse().with_context(|| format!("parsing {}", path.display()))?;
    let mut changed = Vec::new();
    for (table, key, val, name) in edits {
        let item = if table.is_empty() {
            doc.as_table_mut()
        } else {
            crate::config::ensure_table(&mut doc, table)
        };
        let old = item.get(key).and_then(|i| i.as_value()).map(|v| v.to_string());
        let decor = item.get(key).and_then(|i| i.as_value()).map(|v| v.decor().clone());
        let mut nv = val.clone();
        if let Some(d) = decor {
            *nv.decor_mut() = d;
        }
        if old.as_deref().map(str::trim) != Some(val.to_string().trim()) {
            changed.push(name.clone());
        }
        item.insert(key, toml_edit::Item::Value(nv));
        // Keep the older switch in step so older builds read the same thing.
        if table == "sources" && key == "steam" {
            let b = val.as_bool().unwrap_or(false);
            let top = doc.as_table_mut();
            if top.contains_key("exclude_steam") {
                let d = top.get("exclude_steam").and_then(|i| i.as_value()).map(|v| v.decor().clone());
                let mut v: toml_edit::Value = (!b).into();
                if let Some(d) = d {
                    *v.decor_mut() = d;
                }
                top.insert("exclude_steam", toml_edit::Item::Value(v));
            }
        }
    }
    if changed.is_empty() {
        return Ok(changed);
    }
    let new = doc.to_string();
    toml::from_str::<Config>(&new).context("the result would not be a valid config")?;
    write_atomic(&path, &new)?;
    Ok(changed)
}

fn write_atomic(path: &std::path::Path, text: &str) -> Result<()> {
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Back up config.toml and write the defaults, keeping what isn't a "setting":
/// aliases, ignores, native games, time zone, API key, web, Sober and theme.
pub fn reset() -> Result<std::path::PathBuf> {
    let path = config_path();
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let backup = path.with_file_name(format!("config.toml.bak-{}", chrono::Local::now().format("%Y%m%d-%H%M%S")));
    std::fs::write(&backup, &old)?;
    let olddoc: toml_edit::DocumentMut = old.parse().unwrap_or_default();
    let mut doc: toml_edit::DocumentMut = DEFAULT_CONFIG.parse().context("default config")?;
    for k in ["ignore", "native_games", "timezone", "steamgriddb_api_key"] {
        if let Some(v) = olddoc.get(k).and_then(|i| i.as_value()) {
            doc.as_table_mut().insert(k, toml_edit::Item::Value(v.clone()));
        }
    }
    for t in ["aliases", "web", "sober", "theme", "backup", "sync"] {
        if let Some(tab) = olddoc.get(t).and_then(|i| i.as_table()) {
            doc.as_table_mut().insert(t, toml_edit::Item::Table(tab.clone()));
        }
    }
    // Per-game opt-outs are choices about games, not settings: keep them.
    if let (Some(old), Some(new)) = (olddoc.get("servers").and_then(|i| i.as_table()), doc.get_mut("servers").and_then(|i| i.as_table_mut())) {
        for k in ["ignore", "ignore_ports"] {
            if let Some(v) = old.get(k) {
                new.insert(k, v.clone());
            }
        }
    }
    let new = doc.to_string();
    toml::from_str::<Config>(&new).context("reset config would not parse")?;
    write_atomic(&path, &new)?;
    Ok(backup)
}

/// The systemd user unit's state, asked once per request (never in a loop).
pub async fn systemd_status() -> Value {
    let fut = tokio::process::Command::new("systemctl")
        .args([
            "--user",
            "show",
            "pb-track.service",
            "--property=LoadState,ActiveState,SubState,UnitFileState,MainPID,ActiveEnterTimestamp,NRestarts",
        ])
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(std::time::Duration::from_secs(2), fut).await {
        Ok(Ok(out)) if out.status.success() => {
            let mut m = Map::new();
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                if let Some((k, v)) = line.split_once('=') {
                    m.insert(k.to_string(), json!(v));
                }
            }
            m.insert("available".into(), json!(true));
            Value::Object(m)
        }
        Ok(Ok(out)) => json!({ "available": false, "error": String::from_utf8_lossy(&out.stderr).trim().to_string() }),
        Ok(Err(e)) => json!({ "available": false, "error": e.to_string() }),
        Err(_) => json!({ "available": false, "error": "systemctl did not answer" }),
    }
}

/// MangoHud log statistics for the settings page.
pub fn mango_storage(db: &crate::db::Db, cfg: &Config) -> Value {
    let mut files = 0u64;
    let mut bytes = 0u64;
    for d in crate::mango::dirs(&cfg.telemetry.mangohud_log_dir) {
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd.flatten() {
                if e.path().extension().and_then(|x| x.to_str()) == Some("csv") {
                    files += 1;
                    bytes += e.metadata().map(|m| m.len()).unwrap_or(0);
                }
            }
        }
    }
    let count = |status: &str| -> i64 {
        db.conn
            .query_row("SELECT COUNT(*) FROM mango_files WHERE status = ?1", [status], |r| r.get(0))
            .unwrap_or(0)
    };
    json!({
        "csv_files": files, "csv_bytes": bytes,
        "ingested": count("ingested"), "unmatched": count("unmatched"), "deleted": count("deleted"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coercion() {
        assert!(coerce(&json!(500), Ty::Choice(POLL_CHOICES), "p").is_ok());
        assert!(coerce(&json!(700), Ty::Choice(POLL_CHOICES), "p").is_err());
        assert!(coerce(&json!(1.5), Ty::Int(0, 10), "x").is_err());
        assert!(coerce(&json!("a\nb"), Ty::Str(10), "t").is_err());
        assert!(coerce(&json!(true), Ty::Bool, "b").unwrap().as_bool().unwrap());
        // Every field maps to something the config understands.
        let doc: toml_edit::DocumentMut = DEFAULT_CONFIG.parse().unwrap();
        for (_, _, table, key, _) in FIELDS {
            let t = if table.is_empty() { doc.as_table() } else { doc[table].as_table().unwrap() };
            assert!(t.contains_key(key) || *key == "steam", "{table}.{key} missing from DEFAULT_CONFIG");
        }
        for n in MetricsConfig::NAMES {
            assert!(doc["metrics"].as_table().unwrap().contains_key(n));
        }
    }

    #[test]
    fn poweruser_widens_only_thresholds() {
        assert!(matches!(field_ty("polling", "min_session_secs", false), Some(Ty::Int(0, 3600))));
        assert!(matches!(field_ty("polling", "min_session_secs", true), Some(Ty::Int(0, 86_400))));
        // Retention keeps its 24 h floor either way.
        assert!(matches!(field_ty("mangohud", "retention_hours", true), Some(Ty::Int(24, _))));
        assert!(field_ty("nope", "x", true).is_none());
        assert!(coerce(&json!("push"), Ty::Enum(SYNC_MODES), "m").is_ok());
        assert!(coerce(&json!("pull"), Ty::Enum(SYNC_MODES), "m").is_err());
        let l = limits(true);
        assert_eq!(l["polling.max_frametime_ms"], json!([1.0, 60000.0]));
        assert_eq!(limits(false)["ui.graph_points"], json!([0, 20000]));
    }

    #[test]
    fn sync_token_is_write_only() {
        let (_g, _root) = crate::util::test_env();
        let changed = apply(&json!({ "sync": { "token": "s3cr3t-value", "mode": "push", "server_url": "http://192.0.2.10:7842" } })).unwrap();
        assert!(changed.contains(&"sync.token".to_string()));
        let cfg = Config::load_or_create().unwrap();
        assert_eq!(cfg.sync.token, "s3cr3t-value");
        let v = view(&cfg);
        assert_eq!(v["sync"]["token_set"], json!(true));
        assert!(!v.to_string().contains("s3cr3t-value"));
        assert!(apply(&json!({ "sync": { "server_url": "file:///etc/passwd" } })).is_err());
        assert!(apply(&json!({ "artwork": { "retry_days": 0 } })).is_err());
        apply(&json!({ "sync": { "token": "" }, "artwork": { "remote": false } })).unwrap();
        let cfg = Config::load_or_create().unwrap();
        assert!(cfg.sync.token.is_empty() && !cfg.artwork.remote);
        assert_eq!(view(&cfg)["sync"]["token_set"], json!(false));
    }
}
