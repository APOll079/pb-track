//! Local dashboard + JSON API (default http://127.0.0.1:7842).
//!
//! All HTML/CSS/JS/SVG is embedded in the binary. Mutating requests must carry
//! `X-PB-Track: 1` (a custom header browsers won't send cross-site without a
//! CORS preflight we never grant), and the Host header must be a loopback name,
//! which blocks DNS-rebinding. When bound to a LAN address (server / Docker),
//! the Host must be an IP literal, a single-label or local-domain name, or one
//! of `[web] allowed_hosts`. In receive (server) mode every write except the
//! token-authenticated `/api/sync/*` is refused: the desktop agent owns the data.

use anyhow::{Context, Result};
use axum::{
    body::Bytes,
    extract::{Path, Query, Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use chrono::{NaiveDate, TimeZone};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::config::{self, Config};
use crate::db::Db;
use crate::media::{self, Kind};
use crate::report::{launcher_label, Model};
use crate::state::LiveState;

const INDEX_HTML: &str = include_str!("../web/index.html");
const APP_CSS: &str = include_str!("../web/app.css");
const GAME_CSS: &str = include_str!("../web/game.css");
const APP_JS: &str = include_str!("../web/app.js");

struct AppState {
    db: Mutex<Db>,
    port: u16,
    loopback: bool,
    allowed_hosts: Vec<String>,
    read_only: bool,
}

type St = Arc<AppState>;

fn err(code: StatusCode, msg: impl std::fmt::Display) -> Response {
    (code, Json(json!({ "error": msg.to_string() }))).into_response()
}

fn bad(e: anyhow::Error) -> Response {
    err(StatusCode::BAD_REQUEST, format!("{e:#}"))
}

fn with_model<F: FnOnce(&Model) -> Value>(st: &St, f: F) -> Response {
    let cfg = match Config::load_or_create() {
        Ok(c) => c,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    };
    let db = st.db.lock().unwrap();
    match Model::load(&db, &cfg) {
        Ok(m) => Json(f(&m)).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

/// Split "name:port" / "[v6]:port" into (name, port).
fn split_host(host: &str) -> (&str, Option<&str>) {
    if let Some(rest) = host.strip_prefix('[') {
        if let Some((h, tail)) = rest.split_once(']') {
            return (h, tail.strip_prefix(':'));
        }
    }
    match host.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => (h, Some(p)),
        _ => (host, None),
    }
}

/// Is `host` (from the Host header) acceptable for this bind?
pub fn host_allowed(host: &str, port: u16, loopback: bool, allowed: &[String]) -> bool {
    let (name, p) = split_host(host.trim());
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    if loopback {
        let port_ok = p.is_none_or(|p| p == port.to_string());
        return port_ok && matches!(name.as_str(), "127.0.0.1" | "localhost" | "::1");
    }
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '_')) {
        return false;
    }
    // Behind a reverse proxy the port may differ from ours, but it must still be a port.
    if p.is_some_and(|p| !p.parse::<u16>().is_ok_and(|n| n > 0)) {
        return false;
    }
    name.parse::<std::net::IpAddr>().is_ok()
        || name == "localhost"
        || !name.contains('.')
        || [".lan", ".local", ".home.arpa", ".internal", ".localdomain", ".home"].iter().any(|s| name.ends_with(s))
        || allowed.iter().any(|a| crate::util::glob_match(&a.trim().to_ascii_lowercase(), &name))
}

fn read_only_err() -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(json!({ "error": "this pb-track is a read-only server (sync receive mode); change data on the desktop", "read_only": true })),
    )
        .into_response()
}

async fn guard(State(st): State<St>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    // Agent endpoints authenticate with the sync token instead.
    let token_route = matches!(path, "/api/sync/push" | "/api/sync/live");
    let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    if !token_route && !host_allowed(host, st.port, st.loopback, &st.allowed_hosts) {
        return err(
            StatusCode::FORBIDDEN,
            if st.loopback { "pb-track only answers on localhost" } else { "unknown Host; add it to [web] allowed_hosts" },
        );
    }
    if req.method() != Method::GET && req.method() != Method::HEAD && !token_route {
        let ok = req.headers().get("x-pb-track").is_some_and(|v| v == "1");
        if !ok {
            return err(StatusCode::FORBIDDEN, "missing X-PB-Track header");
        }
        if st.read_only && !matches!(path, "/api/db/verify" | "/api/db/backup") {
            return read_only_err();
        }
    }
    next.run(req).await
}

fn asset(body: &'static str, ctype: &'static str) -> Response {
    (
        [(header::CONTENT_TYPE, HeaderValue::from_static(ctype)), (header::CACHE_CONTROL, HeaderValue::from_static("no-cache"))],
        body,
    )
        .into_response()
}

pub fn router(db: Db, cfg: &Config) -> Router {
    let st = Arc::new(AppState {
        db: Mutex::new(db),
        port: cfg.web.port,
        loopback: cfg.web.loopback(),
        allowed_hosts: cfg.web.allowed_hosts.clone(),
        read_only: cfg.sync.is_receive(),
    });
    let big = || axum::extract::DefaultBodyLimit::max(BUNDLE_MAX as usize);
    Router::new()
        .route("/", get(|| async { asset(INDEX_HTML, "text/html; charset=utf-8") }))
        .route("/app.css", get(|| async { asset(APP_CSS, "text/css; charset=utf-8") }))
        .route("/game.css", get(|| async { asset(GAME_CSS, "text/css; charset=utf-8") }))
        .route("/app.js", get(|| async { asset(APP_JS, "text/javascript; charset=utf-8") }))
        .route("/api/live", get(api_live))
        .route("/api/live/fps", post(api_live_fps))
        .route("/api/theme", get(api_theme))
        .route("/api/sessions/{id}/telemetry", get(api_telemetry))
        .route("/api/summary", get(|State(st): State<St>| async move { with_model(&st, |m| m.summary()) }))
        .route("/api/games", get(api_games))
        .route("/api/games/alias", post(api_alias))
        .route("/api/games/ignore", post(api_ignore))
        .route("/api/games/merge", post(api_merge))
        .route("/api/games/servers", post(api_game_servers))
        .route("/api/games/{id}", get(api_game))
        .route("/api/games/{id}/perf", get(api_game_perf))
        .route("/api/games/{id}/links", post(api_game_links))
        .route("/api/games/{id}/ident", post(api_game_ident))
        .route("/api/identify", post(api_identify))
        .route("/api/settings", get(api_settings).post(api_settings_set).patch(api_settings_set))
        .route("/api/settings/status", get(api_settings_status))
        .route("/api/settings/export", get(api_settings_export))
        .route("/api/settings/reset", post(api_settings_reset))
        .route("/api/settings/mangohud/apply", post(api_mangohud_apply))
        .route("/api/settings/mangohud/ingest", post(api_mangohud_ingest))
        .route("/api/settings/stores/import", post(api_stores_import))
        .route("/api/games/{id}/media", post(api_upload))
        .route("/api/sessions", get(api_sessions))
        .route("/api/sessions/{id}", axum::routing::delete(api_delete_session))
        .route("/api/sessions/{id}/split", post(api_split))
        .route("/api/insights", get(api_insights))
        .route("/api/platforms", get(|State(st): State<St>| async move { with_model(&st, crate::platform::list) }))
        .route("/api/platform/{p}", get(api_platform))
        .route("/api/manage", get(api_manage))
        .route("/api/media/refresh", post(api_media_refresh))
        .route("/api/export.json", get(api_export_json))
        .route("/api/export.csv", get(api_export_csv))
        .route("/media/{file}", get(api_media))
        .route("/api/artwork/status", get(api_artwork_status))
        .route("/api/artwork/refresh", post(api_artwork_refresh))
        .route("/api/artwork/url", post(api_artwork_url))
        .route("/api/artwork/reset", post(api_artwork_reset))
        .route("/api/artwork/restore", post(api_artwork_restore))
        .route("/api/artwork/{id}", get(api_artwork))
        .route("/api/tags", get(|State(st): State<St>| async move { with_model(&st, crate::stats::tags) }))
        .route("/api/games/tags", post(api_games_tags))
        .route("/api/stats", get(api_stats))
        .route("/api/homepage", get(api_homepage))
        .route("/api/bulk", post(api_bulk))
        .route("/api/sessions/bulk", post(api_sessions_bulk))
        .route("/api/ops", get(api_ops))
        .route("/api/ops/{id}/undo", post(api_undo))
        .route("/api/rules", get(api_rules).post(api_rule_add))
        .route("/api/rules/apply", post(api_rules_apply))
        .route("/api/rules/{id}", post(api_rule_set).delete(api_rule_delete))
        .route("/api/db/status", get(api_db_status))
        .route("/api/db/verify", post(api_db_verify))
        .route("/api/db/backup", post(api_db_backup))
        .route("/api/bundle/export", get(api_bundle_export))
        .route("/api/bundle/import", post(api_bundle_import).layer(big()))
        .route("/api/sync/push", post(api_sync_push).layer(big()))
        .route("/api/sync/live", post(api_sync_live))
        .route("/api/sync/status", get(api_sync_status))
        .layer(middleware::from_fn_with_state(st.clone(), guard))
        .layer(axum::extract::DefaultBodyLimit::max(16 * 1024 * 1024))
        .with_state(st)
}

pub fn url(cfg: &Config) -> String {
    let host = if cfg.web.bind == "0.0.0.0" || cfg.web.bind == "::" { "127.0.0.1" } else { cfg.web.bind.as_str() };
    format!("http://{host}:{}", cfg.web.port)
}

/// Bind and serve in the background; returns the dashboard URL.
pub async fn spawn(cfg: &Config) -> Result<String> {
    let addr = format!("{}:{}", cfg.web.bind, cfg.web.port);
    let listener = tokio::net::TcpListener::bind(&addr).await.with_context(|| format!("binding {addr}"))?;
    let app = router(Db::open()?, cfg);
    crate::theme::watch_path(cfg.theme.colors_path());
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            eprintln!("pb-track: web server stopped: {e}");
        }
    });
    Ok(url(cfg))
}

/// Is a dashboard already answering on the configured port?
pub async fn is_up(cfg: &Config) -> bool {
    let addr = format!("127.0.0.1:{}", cfg.web.port);
    tokio::time::timeout(std::time::Duration::from_millis(600), tokio::net::TcpStream::connect(addr))
        .await
        .is_ok_and(|r| r.is_ok())
}

// ---------------- handlers ----------------

async fn api_live(State(st): State<St>) -> Response {
    let now = crate::util::now();
    let cfg = Config::load_or_create().unwrap_or_default();
    let state = LiveState::read();
    let running = state.as_ref().is_some_and(|s| s.is_live(now));
    let mut items = Vec::new();
    if let Some(s) = state.as_ref().filter(|_| running) {
        let db = st.db.lock().unwrap();
        let merges: HashMap<String, String> = db.app_merges().unwrap_or_default().into_iter().collect();
        for g in &s.games {
            if g.key == "roblox" {
                match &s.roblox {
                    Some(e) => {
                        let rg = db.roblox_game(e.game_id).ok().flatten();
                        let id = format!("rbx:{}", e.game_id);
                        let name = rg
                            .as_ref()
                            .and_then(|g| g.name.clone())
                            .or_else(|| e.name.clone())
                            .unwrap_or_else(|| format!("Place {}", e.place_id));
                        items.push(json!({
                            "id": id, "name": name, "launcher": "roblox", "launcher_label": "Roblox",
                            "icon": media::url_for(&id, &name, Kind::Icon),
                            "banner": media::url_for(&id, &name, Kind::Banner),
                            "cover": media::url_for(&id, &name, Kind::Cover),
                            "started_at": e.started_at, "app_started_at": g.started_at,
                            "roblox_url": rg.as_ref().map(|g| g.roblox_url.clone()).or(e.roblox_url.clone()),
                            "secondary_url": rg.as_ref().and_then(|g| g.secondary_url.clone()),
                            "place_id": e.place_id, "in_menus": false,
                            "perf": e.perf,
                        }));
                    }
                    // Back in Sober's menu / lobby: no experience is playing. The timer
                    // counts time in the menu (since the last experience closed), and
                    // session averages from that experience are not shown as live.
                    None => {
                        let perf = g.perf.clone().map(|p| crate::state::LivePerf { avg_fps: None, p1_low_fps: None, ..p });
                        items.push(json!({
                            "id": "roblox", "name": "Roblox", "launcher": "roblox", "launcher_label": "Roblox",
                            "icon": media::url_for("roblox", "Roblox", Kind::Icon),
                            "banner": media::url_for("roblox", "Roblox", Kind::Banner),
                            "started_at": s.roblox_menu_since.unwrap_or(g.started_at), "app_started_at": g.started_at,
                            "menu_since": s.roblox_menu_since,
                            "roblox_url": "https://www.roblox.com/home", "in_menus": true,
                            "perf": perf,
                        }));
                    }
                }
                continue;
            }
            let id = merges.get(&g.key).cloned().unwrap_or_else(|| g.key.clone());
            // The daemon already resolved alias / store title for the canonical game.
            let name = g.name.clone();
            items.push(json!({
                "id": id, "name": name, "launcher": g.launcher,
                "launcher_label": launcher_label(&g.launcher), "runner": g.runner,
                "source": g.source, "runtime": g.runtime,
                "icon": media::url_for(&id, &name, Kind::Icon),
                "banner": media::url_for(&id, &name, Kind::Banner),
                "cover": media::url_for(&id, &name, Kind::Cover),
                "started_at": g.started_at, "roblox_url": null, "in_menus": false,
                "perf": g.perf, "server": g.server,
            }));
        }
    }
    // Stable order: whatever was launched first leads the hero.
    let key = |v: &serde_json::Value| {
        let t = v.get("app_started_at").or_else(|| v.get("started_at")).and_then(|t| t.as_i64()).unwrap_or(0);
        (t, v["name"].as_str().unwrap_or("").to_lowercase())
    };
    items.sort_by_key(key);
    Json(json!({
        "running": running,
        "pid": state.as_ref().map(|s| s.pid),
        "daemon_started_at": state.as_ref().map(|s| s.started_at),
        "updated_at": state.as_ref().map(|s| s.updated_at),
        "now": now,
        "items": items,
        "gpu_name": state.as_ref().and_then(|s| s.gpu_name.clone()),
        "theme_version": crate::theme::version(),
        "poll_interval_ms": state.as_ref().map(|s| s.poll_interval_ms),
        "daemon_config_mtime": state.as_ref().and_then(|s| s.config_mtime),
        "config_mtime": crate::settings::config_mtime(),
        "metrics": cfg.metrics,
        "ui": {
            "poweruser": cfg.ui.poweruser,
            "graph_points": cfg.ui.graph_points, "top_games": cfg.ui.top_games, "sessions_page": cfg.ui.sessions_page,
        },
        "title": cfg.title(),
        "mode": cfg.sync.mode_label(),
        "read_only": cfg.sync.is_receive(),
        "mirror": mirror_json(&cfg, state.as_ref(), now),
    }))
    .into_response()
}

/// What a receiving server knows about the desktop agent's live state.
fn mirror_json(cfg: &Config, s: Option<&LiveState>, now: i64) -> Value {
    let seen = s.filter(|s| s.mirrored).and_then(|s| s.mirrored_at);
    if !cfg.sync.is_receive() && seen.is_none() {
        return Value::Null;
    }
    json!({
        "seen_at": seen,
        "seen_label": seen.map(crate::util::fmt_ago),
        "stale": seen.is_none_or(|t| now - t > crate::state::MIRROR_STALE_SECS),
    })
}

#[derive(Deserialize)]
struct FpsB {
    fps: f64,
    game: Option<String>,
}

/// External FPS feed (e.g. a game-side overlay or script). The value is
/// written to $XDG_RUNTIME_DIR/pb-track/fps, where the daemon's sampler reads
/// it while it is fresh (5 s).
async fn api_live_fps(Json(b): Json<FpsB>) -> Response {
    match crate::telemetry::write_external_fps(b.fps, b.game.as_deref()) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => bad(e),
    }
}

async fn api_theme() -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    let path = cfg.theme.colors_path();
    crate::theme::watch_path(path.clone());
    let mut r = Json(crate::theme::load(&path)).into_response();
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

#[derive(Deserialize)]
struct TelQ {
    mode: Option<String>,
}

async fn api_telemetry(State(st): State<St>, Path(id): Path<String>, Query(q): Query<TelQ>) -> Response {
    let tz = Config::load_or_create().unwrap_or_default().tz();
    let unfiltered = q.mode.as_deref() == Some("unfiltered");
    let db = st.db.lock().unwrap();
    let r = (|| -> Result<Value> {
        let (start, end) = db.session_bounds(&id)?.context("no such session")?;
        let summary = crate::telemetry::load_summary(&db, &id)?;
        let mut rows = serde_json::to_value(crate::telemetry::timeline(&db, &id)?)?;
        // "Unfiltered": the session's MangoHud logs read again, every row kept.
        let mut mode = "raw";
        let mut source = json!(null);
        // Cheap check for the normal view; the logs are only read when asked for.
        let mut unfiltered_available = end.is_some()
            && db.mango_paths_for(&id)?.iter().any(|(p, s)| s.is_some() && std::path::Path::new(p).is_file());
        if unfiltered && unfiltered_available {
            let unf = crate::mango::unfiltered_timeline(&db, &id, start, end.unwrap_or(start))?;
            unfiltered_available = unf.is_some();
            if let Some((r, n, files)) = unf {
                rows = json!(r);
                mode = "unfiltered";
                source = json!({ "rows": n, "files": files });
            }
        }
        let env = crate::telemetry::load_env(&db, &id)?;
        // Servers played during a game session, with their own averages.
        let servers: Vec<Value> = match id.strip_prefix('a').and_then(|n| n.parse::<i64>().ok()) {
            Some(n) => db
                .server_sessions()?
                .into_iter()
                .filter(|r| r.parent_session_id == Some(n))
                .map(|r| {
                    let end = r.ended_at.unwrap_or(r.last_seen);
                    let avg = crate::telemetry::load_summary(&db, &format!("s{}", r.id)).ok().flatten().and_then(|p| p.avg_fps);
                    json!({ "id": format!("s{}", r.id), "label": r.label, "kind": r.kind, "start": r.started_at, "end": end,
                            "duration_secs": end - r.started_at, "avg_fps": avg })
                })
                .collect(),
            None => Vec::new(),
        };
        Ok(json!({
            "servers": servers,
            "env": env,
            "id": id, "start": start, "end": end, "open": end.is_none(),
            "duration_secs": end.unwrap_or_else(crate::util::now) - start,
            "perf": summary,
            "timeline": rows,
            "mode": mode,
            "unfiltered_available": unfiltered_available,
            "unfiltered_source": source,
            "timezone": tz.name(),
        }))
    })();
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::NOT_FOUND, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct GamesQ {
    rollup: Option<u8>,
    baseline: Option<u8>,
    hidden: Option<u8>,
}

async fn api_games(State(st): State<St>, Query(q): Query<GamesQ>) -> Response {
    with_model(&st, |m| {
        m.library(q.rollup.unwrap_or(0) == 1, q.baseline.unwrap_or(1) == 1, q.hidden.unwrap_or(0) == 1)
    })
}

async fn api_game(State(st): State<St>, Path(id): Path<String>) -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    let db = st.db.lock().unwrap();
    match Model::load(&db, &cfg) {
        Ok(m) => match (m.game_detail(&id), m.entry(&id)) {
            (Some(mut v), Some(e)) => {
                if let Value::Object(extra) = crate::gamelinks::detail_json(&db, e) {
                    for (k, x) in extra {
                        v[k] = x;
                    }
                }
                Json(v).into_response()
            }
            _ => err(StatusCode::NOT_FOUND, "no such game"),
        },
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct LinksB {
    #[serde(default)]
    links: Vec<crate::gamelinks::CustomLink>,
}

/// Replace a game's manual links (logged; undo from Manage → Recent operations).
async fn api_game_links(State(st): State<St>, Path(id): Path<String>, Json(b): Json<LinksB>) -> Response {
    if let Err(e) = game_id_ok(&id) {
        return bad(e);
    }
    let links = match crate::gamelinks::validate(&b.links) {
        Ok(l) => l,
        Err(e) => return bad(e),
    };
    let cfg = Config::load_or_create().unwrap_or_default();
    let db = st.db.lock().unwrap();
    let name = match Model::load(&db, &cfg) {
        Ok(m) => match m.entry(&id) {
            Some(e) => e.name.clone(),
            None => return err(StatusCode::NOT_FOUND, format!("no such game {id}")),
        },
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    };
    ok_json(crate::ops::set_links(&db, &id, &name, &links).map(|op| json!({ "ok": true, "op_id": op, "links": links })))
}

#[derive(Deserialize)]
struct IdentB {
    /// A Steam appid, numeric string or store URL; null = "not on Steam";
    /// missing = only valid together with `clear`.
    #[serde(default, deserialize_with = "present")]
    steam_appid: Option<Value>,
    /// Remove the manual choice (back to automatic identification).
    #[serde(default)]
    clear: bool,
}

/// A field that is present, even as null, is Some.
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

/// Set what a game is on Steam by hand (logged; undoable). The description
/// and artwork for it follow in the background.
async fn api_game_ident(State(st): State<St>, Path(id): Path<String>, Json(b): Json<IdentB>) -> Response {
    if let Err(e) = game_id_ok(&id) {
        return bad(e);
    }
    let appid = match (&b.steam_appid, b.clear) {
        (_, true) | (Some(Value::Null), _) => None,
        (None, false) => return err(StatusCode::BAD_REQUEST, "send steam_appid (a number, a store URL or null) or clear: true"),
        (Some(v), _) => match crate::identify::parse_appid(v) {
            Some(a) => Some(a),
            None => return err(StatusCode::BAD_REQUEST, "steam_appid must be a Steam appid or a store.steampowered.com/app/… URL"),
        },
    };
    let cfg = Config::load_or_create().unwrap_or_default();
    let r = {
        let db = st.db.lock().unwrap();
        let e = match Model::load(&db, &cfg) {
            Ok(m) => match m.entry(&id) {
                Some(e) => e.clone(),
                None => return err(StatusCode::NOT_FOUND, format!("no such game {id}")),
            },
            Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
        };
        if !crate::identify::identifiable(&e, &crate::gamelinks::base_store_ids(&db, &e)) {
            return err(StatusCode::BAD_REQUEST, "this game's store id is already known from its launcher");
        }
        let ident = (!b.clear).then(|| crate::identify::Ident {
            steam_appid: appid,
            name: appid.and_then(|a| crate::stores::steam_app_by_id(a).map(|s| s.name)),
            matched_by: "manual".into(),
            at: crate::util::now(),
        });
        crate::ops::set_ident(&db, &id, &e.name, ident.as_ref()).map(|op| {
            json!({ "ok": true, "op_id": op, "ident": crate::identify::load(&db, &id).as_ref().map(crate::identify::ident_json) })
        })
    };
    if r.is_ok() && !cfg!(test) {
        crate::identify::spawn(cfg, Some([id].into_iter().collect()), false);
    }
    ok_json(r)
}

#[derive(Deserialize, Default)]
struct IdentifyB {
    ids: Option<Vec<String>>,
    #[serde(default)]
    force: bool,
}

/// Run an identification pass in the background (all games, or `ids`).
async fn api_identify(body: Option<Json<IdentifyB>>) -> Response {
    let b = body.map(|Json(b)| b).unwrap_or_default();
    if let Some(ids) = &b.ids {
        if let Some(e) = ids.iter().find_map(|i| game_id_ok(i).err()) {
            return bad(e);
        }
    }
    let cfg = Config::load_or_create().unwrap_or_default();
    let note = crate::identify::remote_note(&cfg);
    let ids = b.ids.map(|v| v.into_iter().collect());
    Json(json!({ "ok": true, "started": crate::identify::spawn(cfg, ids, b.force), "note": note })).into_response()
}

#[derive(Deserialize)]
struct SessQ {
    game: Option<String>,
    launcher: Option<String>,
    from: Option<String>,
    to: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
}

fn parse_date(s: &Option<String>) -> Option<NaiveDate> {
    s.as_deref().filter(|s| !s.is_empty()).and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
}

async fn api_sessions(State(st): State<St>, Query(q): Query<SessQ>) -> Response {
    with_model(&st, |m| {
        let game = q.game.as_deref().filter(|s| !s.is_empty());
        let launcher = q.launcher.as_deref().filter(|s| !s.is_empty());
        let all = m.sessions_filtered(game, launcher, parse_date(&q.from), parse_date(&q.to));
        let total_secs: i64 = all.iter().map(|s| s.end - s.start).sum();
        let off = q.offset.unwrap_or(0);
        let lim = q.limit.unwrap_or(100).min(20_000);
        let page: Vec<Value> = all.iter().skip(off).take(lim).map(|s| m.session_json(s)).collect();
        json!({ "total": all.len(), "total_secs": total_secs, "offset": off, "sessions": page })
    })
}

#[derive(Deserialize)]
struct InsQ {
    launcher: Option<String>,
}

async fn api_platform(State(st): State<St>, Path(p): Path<String>) -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    let db = st.db.lock().unwrap();
    match Model::load(&db, &cfg) {
        Ok(m) => match crate::platform::view(&m, &db, &p) {
            Some(v) => Json(v).into_response(),
            None => err(StatusCode::NOT_FOUND, "no such platform"),
        },
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

async fn api_insights(State(st): State<St>, Query(q): Query<InsQ>) -> Response {
    with_model(&st, |m| m.insights(q.launcher.as_deref().filter(|s| !s.is_empty()), None))
}

async fn api_manage(State(st): State<St>) -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    let db = st.db.lock().unwrap();
    let r = (|| -> Result<Value> {
        let m = Model::load(&db, &cfg)?;
        let art = db.art_rows()?;
        let t = m.totals();
        let idents = crate::identify::load_all(&db);
        let row = |e: &crate::report::Entry| {
            let tt = t.get(&e.id).cloned().unwrap_or_default();
            let res = crate::artwork::res_of(&e.id);
            let ident = idents.get(&e.id);
            let base = if e.kind == "app" { crate::gamelinks::base_store_ids(&db, e) } else { Default::default() };
            let ident_state = crate::identify::state(e, &base, ident);
            json!({
                "id": e.id, "name": e.name, "kind": e.kind, "launcher": e.launcher,
                "launcher_label": launcher_label(&e.launcher), "runner": e.runner,
                "raw_name": e.raw_name, "exe_path": e.exe_path, "merged_from": e.merged_from,
                "ignored": e.ignored, "hidden": e.hidden, "icon": e.icon, "has_art": e.has_art,
                "cover": e.cover, "has_cover": e.has_cover, "banner": e.banner, "has_banner": e.has_banner, "tags": e.tags,
                "art_sources": crate::artwork::sources_of(&art, &e.id),
                "art_res": res.0, "art_low": res.1,
                "logo": e.logo, "has_logo": e.logo.is_some(),
                "flags": crate::ops::flags(&cfg, e, tt.total()),
                "last_played_label": (tt.last_played > 0).then(|| crate::tz::when_label(m.tz, tt.last_played, m.now)),
                "roblox_url": e.roblox_url, "secondary_url": e.secondary_url, "place_ids": e.place_ids,
                "total_secs": tt.total(), "sessions": tt.sessions,
                "identified": crate::identify::is_identified(ident_state), "ident_state": ident_state,
                "ident_appid": base.steam_appid.or_else(|| ident.and_then(|i| i.steam_appid)),
            })
        };
        let mut apps: Vec<Value> = m.entries.iter().filter(|e| e.kind == "app").map(row).collect();
        let mut rbx: Vec<Value> = m.entries.iter().filter(|e| e.kind == "roblox").map(row).collect();
        let by_total = |a: &Value, b: &Value| b["total_secs"].as_i64().cmp(&a["total_secs"].as_i64());
        apps.sort_by(by_total);
        rbx.sort_by(by_total);
        let c = media::cached_count();
        Ok(json!({
            "apps": apps, "roblox": rbx,
            "media": { "icon": c[0], "cover": c[1], "banner": c[2], "logo": c[3] },
            "rules": crate::ops::rules_json(&db, &m)?,
            "ops": crate::ops::ops_list(&db, m.tz, 20)?,
        }))
    })();
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct AliasB {
    id: String,
    name: Option<String>,
}

fn rbx_id(id: &str) -> Option<i64> {
    id.strip_prefix("rbx:").and_then(|n| n.parse().ok())
}

fn raw_name_of(db: &Db, key: &str) -> Result<String> {
    db.app_games()?
        .into_iter()
        .find(|g| g.key == key)
        .map(|g| g.raw_name)
        .context("no such game")
}

async fn api_alias(State(st): State<St>, Json(b): Json<AliasB>) -> Response {
    let db = st.db.lock().unwrap();
    let name = b.name.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let r = (|| -> Result<()> {
        if let Some(g) = rbx_id(&b.id) {
            return db.rename_roblox_game(g, name);
        }
        let raw = raw_name_of(&db, &b.id)?;
        match name {
            Some(n) => config::set_alias(&raw, n).map(|_| ()),
            None => config::remove_alias(&[raw.clone(), b.id.clone(), crate::util::stem(&raw)]).map(|_| ()),
        }
    })();
    match r {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct IgnoreB {
    id: String,
    ignore: bool,
}

async fn api_ignore(State(st): State<St>, Json(b): Json<IgnoreB>) -> Response {
    let db = st.db.lock().unwrap();
    let r = (|| -> Result<()> {
        if let Some(g) = rbx_id(&b.id) {
            return db.set_roblox_hidden(g, b.ignore);
        }
        let raw = raw_name_of(&db, &b.id)?;
        if b.ignore {
            config::add_ignore(&raw)?;
        } else {
            config::remove_ignore(&[raw.clone(), b.id.clone(), crate::util::stem(&raw)])?;
        }
        Ok(())
    })();
    match r {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct ServersB {
    id: String,
    track: bool,
}

/// Per-game opt-out of server tracking.
async fn api_game_servers(Json(b): Json<ServersB>) -> Response {
    if b.id.is_empty() || b.id.len() > 300 || b.id.contains('\n') {
        return bad(anyhow::anyhow!("bad game id"));
    }
    match config::set_server_tracking(&b.id, b.track) {
        Ok(_) => Json(json!({ "ok": true, "track": b.track })).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct MergeB {
    from: String,
    into: Option<String>,
}

async fn api_merge(State(st): State<St>, Json(b): Json<MergeB>) -> Response {
    let db = st.db.lock().unwrap();
    let r = (|| -> Result<()> {
        match (&b.into, rbx_id(&b.from)) {
            (None, None) => db.unmerge_app(&b.from),
            (None, Some(_)) => anyhow::bail!("Roblox merges can't be undone here"),
            (Some(into), Some(f)) => {
                let t = rbx_id(into).context("both games must be Roblox experiences")?;
                db.merge_roblox_games(f, t)
            }
            (Some(into), None) => {
                if rbx_id(into).is_some() {
                    anyhow::bail!("an executable can't be merged into a Roblox experience");
                }
                raw_name_of(&db, into)?;
                db.merge_apps(&b.from, into)
            }
        }
    })();
    match r {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct MediaQ {
    kind: Option<String>,
}

async fn api_upload(State(st): State<St>, Path(id): Path<String>, Query(q): Query<MediaQ>, body: Bytes) -> Response {
    let Some(kind) = q.kind.as_deref().and_then(Kind::parse) else {
        return err(StatusCode::BAD_REQUEST, "kind must be icon, cover, banner or logo");
    };
    if id.contains('/') || id.contains("..") {
        return err(StatusCode::BAD_REQUEST, "bad id");
    }
    if let Err(e) = known_game(&st, &id) {
        return err(StatusCode::NOT_FOUND, format!("{e:#}"));
    }
    match media::save_custom(&id, kind, &body) {
        Ok(f) => Json(json!({ "ok": true, "file": f, "url": media::url_for(&id, &id, kind) })).into_response(),
        Err(e) => bad(e),
    }
}

async fn api_media_refresh() -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    let started = crate::artwork::spawn_refresh(cfg, None, Default::default());
    Json(json!({ "ok": true, "started": started })).into_response()
}

async fn api_delete_session(State(st): State<St>, Path(id): Path<String>) -> Response {
    let db = st.db.lock().unwrap();
    match db.delete_session(&id) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct SplitB {
    /// "HH:MM" local time, or a unix timestamp.
    at: Value,
}

/// First instant strictly inside (start, end) whose local clock reads HH:MM.
pub fn resolve_split(tz: chrono_tz::Tz, start: i64, end: i64, hhmm: &str) -> Option<i64> {
    let (h, m) = hhmm.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    let mut d = crate::tz::local_date(tz, start);
    let last = crate::tz::local_date(tz, end);
    while d <= last {
        if let Some(t) = d.and_hms_opt(h, m, 0).and_then(|n| tz.from_local_datetime(&n).earliest()) {
            let t = t.timestamp();
            if t > start && t < end {
                return Some(t);
            }
        }
        d = d.succ_opt()?;
    }
    None
}

async fn api_split(State(st): State<St>, Path(id): Path<String>, Json(b): Json<SplitB>) -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    let db = st.db.lock().unwrap();
    let r = (|| -> Result<String> {
        let (start, end) = db.session_bounds(&id)?.context("no such session")?;
        let end = end.context("that session is still running")?;
        let at = match &b.at {
            Value::Number(n) => n.as_i64().context("bad time")?,
            Value::String(s) => resolve_split(cfg.tz(), start, end, s).context("that time isn't inside the session")?,
            _ => anyhow::bail!("give `at` as HH:MM or a unix timestamp"),
        };
        db.split_session(&id, at)
    })();
    match r {
        Ok(new_id) => Json(json!({ "ok": true, "new_id": new_id })).into_response(),
        Err(e) => bad(e),
    }
}

fn download(body: String, ctype: &'static str, name: &str) -> Response {
    let disp = format!("attachment; filename=\"{name}\"");
    let mut h = HeaderMap::new();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(ctype));
    h.insert(header::CONTENT_DISPOSITION, HeaderValue::from_str(&disp).unwrap());
    (h, body).into_response()
}

async fn api_export_json(State(st): State<St>) -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    let db = st.db.lock().unwrap();
    match Model::load(&db, &cfg) {
        Ok(m) => download(
            serde_json::to_string_pretty(&m.export_json()).unwrap_or_default(),
            "application/json",
            "pb-track-export.json",
        ),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

async fn api_export_csv(State(st): State<St>) -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    let db = st.db.lock().unwrap();
    match Model::load(&db, &cfg) {
        Ok(m) => download(m.export_csv(), "text/csv; charset=utf-8", "pb-track-sessions.csv"),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct MonoQ {
    n: Option<String>,
    w: Option<u8>,
}

async fn api_media(Path(file): Path<String>, Query(q): Query<MonoQ>) -> Response {
    if file == "mono.svg" {
        let svg = media::monogram_svg(q.n.as_deref().unwrap_or("?"), q.w.unwrap_or(0).min(2));
        return (
            [(header::CONTENT_TYPE, "image/svg+xml"), (header::CACHE_CONTROL, "public, max-age=86400")],
            svg,
        )
            .into_response();
    }
    if file.contains('/') || file.contains("..") || file.starts_with('.') {
        return err(StatusCode::BAD_REQUEST, "bad file name");
    }
    let path = media::media_dir().join(&file);
    match std::fs::read(&path) {
        Ok(bytes) => {
            let ctype = match media::image_ext(&bytes) {
                Some("png") => "image/png",
                Some("jpg") => "image/jpeg",
                Some("webp") => "image/webp",
                Some("gif") => "image/gif",
                _ => "application/octet-stream",
            };
            ([(header::CONTENT_TYPE, ctype), (header::CACHE_CONTROL, "public, max-age=604800")], bytes).into_response()
        }
        Err(_) => err(StatusCode::NOT_FOUND, "not cached"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono_tz::Europe::Stockholm as STO;

    #[test]
    fn split_time() {
        let s = STO.with_ymd_and_hms(2026, 12, 12, 23, 40, 0).unwrap().timestamp();
        let e = STO.with_ymd_and_hms(2026, 12, 13, 1, 15, 0).unwrap().timestamp();
        let at = resolve_split(STO, s, e, "00:30").unwrap();
        assert_eq!(at, STO.with_ymd_and_hms(2026, 12, 13, 0, 30, 0).unwrap().timestamp());
        assert!(resolve_split(STO, s, e, "12:00").is_none());
    }
}

// ---------------- settings ----------------

async fn api_game_perf(State(st): State<St>, Path(id): Path<String>) -> Response {
    with_model(&st, |m| m.game_perf(&id))
}

fn settings_json() -> Response {
    match Config::load_or_create() {
        Ok(cfg) => {
            let mut r = Json(crate::settings::view(&cfg)).into_response();
            r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            r
        }
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

async fn api_settings() -> Response {
    settings_json()
}

async fn api_settings_set(Json(b): Json<Value>) -> Response {
    match crate::settings::apply(&b) {
        Ok(changed) => match Config::load_or_create() {
            Ok(cfg) => Json(json!({ "ok": true, "changed": changed, "settings": crate::settings::view(&cfg) })).into_response(),
            Err(e) => bad(e),
        },
        Err(e) => bad(e),
    }
}

async fn api_settings_status(State(st): State<St>) -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    let now = crate::util::now();
    let state = LiveState::read();
    let systemd = crate::settings::systemd_status().await;
    let db = st.db.lock().unwrap();
    let db_bytes = std::fs::metadata(crate::db::db_path()).map(|m| m.len()).unwrap_or(0);
    Json(json!({
        "daemon": {
            "running": state.as_ref().is_some_and(|s| s.is_live(now)),
            "pid": state.as_ref().map(|s| s.pid),
            "started_at": state.as_ref().map(|s| s.started_at),
            "updated_at": state.as_ref().map(|s| s.updated_at),
            "poll_interval_ms": state.as_ref().map(|s| s.poll_interval_ms),
            "config_mtime": state.as_ref().and_then(|s| s.config_mtime),
            "gpu_name": state.as_ref().and_then(|s| s.gpu_name.clone()),
            "version": env!("CARGO_PKG_VERSION"),
        },
        "systemd": systemd,
        "mangohud": crate::mango::conf_status(&cfg),
        "storage": crate::settings::mango_storage(&db, &cfg),
        "db_path": crate::db::db_path().display().to_string(),
        "db_bytes": db_bytes,
        "config_mtime": crate::settings::config_mtime(),
    }))
    .into_response()
}

/// config.toml without secrets (sync token, SteamGridDB key).
async fn api_settings_export() -> Response {
    match std::fs::read_to_string(crate::config::config_path()).map_err(anyhow::Error::from).and_then(|t| crate::bundle::strip_secrets(&t)) {
        Ok(t) => download(t, "application/toml; charset=utf-8", "pb-track-config.toml"),
        Err(e) => err(StatusCode::NOT_FOUND, format!("{e:#}")),
    }
}

async fn api_settings_reset() -> Response {
    match crate::settings::reset() {
        Ok(b) => {
            let mut v = match Config::load_or_create() {
                Ok(cfg) => crate::settings::view(&cfg),
                Err(e) => return bad(e),
            };
            v["backup"] = json!(b.display().to_string());
            Json(json!({ "ok": true, "backup": b.display().to_string(), "settings": v })).into_response()
        }
        Err(e) => bad(e),
    }
}

async fn api_mangohud_apply() -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    match crate::mango::apply_conf(&cfg) {
        Ok(b) => Json(json!({ "ok": true, "backup": b.map(|p| p.display().to_string()), "status": crate::mango::conf_status(&cfg) })).into_response(),
        Err(e) => bad(e),
    }
}

async fn api_mangohud_ingest(State(st): State<St>) -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    let db = st.db.lock().unwrap();
    let r = (|| -> Result<Value> {
        let mut rep = crate::mango::ingest(&db, &cfg)?;
        rep.deleted = crate::mango::cleanup(&db, &cfg)?;
        Ok(json!({ "ok": true, "report": rep, "storage": crate::settings::mango_storage(&db, &cfg) }))
    })();
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => bad(e),
    }
}

async fn api_stores_import(State(st): State<St>) -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    let db = st.db.lock().unwrap();
    match crate::stores::import_playtime(&db, &cfg) {
        Ok((n, secs)) => Json(json!({ "ok": true, "games": n, "seconds": secs })).into_response(),
        Err(e) => bad(e),
    }
}

// ---------------- v8: artwork, stats, data management, bundles, sync ----------------

/// Largest bundle accepted by /api/bundle/import and /api/sync/push.
pub const BUNDLE_MAX: u64 = 2 << 30;

fn ok_json(r: Result<Value>) -> Response {
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => bad(e),
    }
}

fn ok_unit(r: Result<()>) -> Response {
    ok_json(r.map(|_| json!({ "ok": true })))
}

fn kind_of(s: &str) -> Result<Kind> {
    Kind::parse(s).context("kind must be icon, cover, banner or logo")
}

/// The id must name a game in the library (no orphaned artwork files).
fn known_game(st: &St, id: &str) -> Result<()> {
    let cfg = Config::load_or_create().unwrap_or_default();
    let db = st.db.lock().unwrap();
    let m = Model::load(&db, &cfg)?;
    m.entry(id).with_context(|| format!("no such game {id}"))?;
    Ok(())
}

fn game_id_ok(id: &str) -> Result<()> {
    if id.is_empty() || id.len() > 300 || id.contains('/') || id.contains("..") || id.chars().any(char::is_control) {
        anyhow::bail!("bad game id");
    }
    Ok(())
}

async fn api_artwork(State(st): State<St>, Path(id): Path<String>) -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    let db = st.db.lock().unwrap();
    ok_json((|| {
        let m = Model::load(&db, &cfg)?;
        let e = m.entry(&id).with_context(|| format!("no such game {id}"))?;
        crate::artwork::game_view(&db, &e.id, &e.name)
    })())
}

async fn api_artwork_status(State(st): State<St>) -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    let db = st.db.lock().unwrap();
    ok_json((|| {
        let m = Model::load(&db, &cfg)?;
        let ids: Vec<String> = m.entries.iter().filter(|e| m.visible(e)).map(|e| e.id.clone()).collect();
        Ok(crate::artwork::status_view(&cfg, &ids))
    })())
}

#[derive(Deserialize, Default)]
struct ArtRefreshB {
    ids: Option<Vec<String>>,
    #[serde(default)]
    force: bool,
    #[serde(default)]
    hq: bool,
    kinds: Option<Vec<String>>,
}

async fn api_artwork_refresh(body: Option<Json<ArtRefreshB>>) -> Response {
    let b = body.map(|Json(b)| b).unwrap_or_default();
    let kinds = match b.kinds {
        Some(ks) if !ks.is_empty() => match ks.iter().map(|k| kind_of(k)).collect::<Result<Vec<Kind>>>() {
            Ok(v) => Some(v),
            Err(e) => return bad(e),
        },
        _ => None,
    };
    if let Some(ids) = &b.ids {
        if let Some(e) = ids.iter().find_map(|i| game_id_ok(i).err()) {
            return bad(e);
        }
    }
    let cfg = Config::load_or_create().unwrap_or_default();
    let note = if b.hq { crate::artwork::hq_note(&cfg) } else { None };
    let ids = b.ids.map(|v| v.into_iter().collect());
    let opts = crate::artwork::RefreshOpts { force: b.force, hq: b.hq, kinds };
    Json(json!({ "ok": true, "started": crate::artwork::spawn_refresh(cfg, ids, opts), "note": note })).into_response()
}

#[derive(Deserialize)]
struct ArtRestoreB {
    id: String,
    kind: String,
}

/// Put the previous automatic image of a slot back (the current one is kept as a backup).
async fn api_artwork_restore(State(st): State<St>, Json(b): Json<ArtRestoreB>) -> Response {
    if let Err(e) = game_id_ok(&b.id) {
        return bad(e);
    }
    let kind = match kind_of(&b.kind) {
        Ok(k) => k,
        Err(e) => return bad(e),
    };
    if let Err(e) = known_game(&st, &b.id) {
        return err(StatusCode::NOT_FOUND, format!("{e:#}"));
    }
    let db = st.db.lock().unwrap();
    match crate::artwork::restore(&db, &b.id, kind) {
        Ok(Some(_)) => Json(json!({ "ok": true, "url": media::url_for(&b.id, &b.id, kind) })).into_response(),
        Ok(None) => err(StatusCode::NOT_FOUND, "no earlier image to restore"),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
struct ArtUrlB {
    id: String,
    kind: String,
    url: String,
}

/// Download an image server-side (SSRF-guarded) and save it as the custom art.
async fn api_artwork_url(State(st): State<St>, Json(b): Json<ArtUrlB>) -> Response {
    if game_id_ok(&b.id).is_ok() {
        if let Err(e) = known_game(&st, &b.id) {
            return err(StatusCode::NOT_FOUND, format!("{e:#}"));
        }
    }
    let r = async {
        game_id_ok(&b.id)?;
        let kind = kind_of(&b.kind)?;
        let bytes = crate::artwork::fetch_public_image(&b.url, 15 * 1024 * 1024, 15).await?;
        media::save_custom(&b.id, kind, &bytes)?;
        let db = st.db.lock().unwrap();
        db.record_art(&crate::db::ArtRow {
            game_id: b.id.clone(),
            kind: kind.as_str().into(),
            source: "custom".into(),
            file: media::find_custom(&b.id, kind).map(|f| f.0),
            origin: crate::artwork::check_url(&b.url).ok().map(|u| u.to_string()),
            status: "ok".into(),
            error: None,
            fetched_at: crate::util::now(),
        })?;
        Ok::<_, anyhow::Error>(json!({ "ok": true, "url": media::url_for(&b.id, &b.id, kind) }))
    }
    .await;
    ok_json(r)
}

#[derive(Deserialize)]
struct ArtResetB {
    id: String,
    kind: Option<String>,
}

/// Drop custom art (one kind or all) and pull the automatic art again.
async fn api_artwork_reset(State(st): State<St>, Json(b): Json<ArtResetB>) -> Response {
    if let Err(e) = game_id_ok(&b.id) {
        return bad(e);
    }
    let kinds: Vec<Kind> = match b.kind.as_deref().filter(|k| !k.is_empty()) {
        Some(k) => match kind_of(k) {
            Ok(k) => vec![k],
            Err(e) => return bad(e),
        },
        None => Kind::ALL.to_vec(),
    };
    if let Err(e) = known_game(&st, &b.id) {
        return err(StatusCode::NOT_FOUND, format!("{e:#}"));
    }
    let r = (|| {
        let db = st.db.lock().unwrap();
        for k in &kinds {
            media::remove_custom(&b.id, *k);
            db.conn.execute("DELETE FROM artwork WHERE game_id = ?1 AND kind = ?2", rusqlite::params![b.id, k.as_str()])?;
        }
        let cfg = Config::load_or_create().unwrap_or_default();
        let opts = crate::artwork::RefreshOpts { force: true, hq: false, kinds: Some(kinds.clone()) };
        crate::artwork::spawn_refresh(cfg, Some([b.id.clone()].into_iter().collect()), opts);
        Ok(())
    })();
    ok_unit(r)
}

#[derive(Deserialize)]
struct TagsB {
    ids: Vec<String>,
    #[serde(default)]
    add: Vec<String>,
    #[serde(default)]
    remove: Vec<String>,
}

async fn api_games_tags(State(st): State<St>, Json(b): Json<TagsB>) -> Response {
    let db = st.db.lock().unwrap();
    ok_unit(crate::ops::edit_tags(&db, &b.ids, &b.add, &b.remove))
}

#[derive(Deserialize)]
struct StatsQ {
    launcher: Option<String>,
    days: Option<String>,
}

async fn api_stats(State(st): State<St>, Query(q): Query<StatsQ>) -> Response {
    let days = q.days.as_deref().and_then(|d| d.trim().parse::<i64>().ok()).filter(|d| *d > 0);
    with_model(&st, |m| crate::stats::stats(m, q.launcher.as_deref().filter(|s| !s.is_empty()), days))
}

/// A Host / X-Forwarded-Host value, normalised, if it passes the router's
/// Host guard and has a numeric port. Only the rebuilt value is ever echoed.
fn clean_link_host(raw: &str, port: u16, loopback: bool, allowed: &[String]) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 255 || !host_allowed(raw, port, loopback, allowed) {
        return None;
    }
    let (name, p) = split_host(raw);
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '_')) {
        return None;
    }
    let name = if name.contains(':') { format!("[{name}]") } else { name };
    match p {
        None => Some(name),
        Some(p) => {
            let p: u16 = p.parse().ok().filter(|p| *p > 0)?;
            Some(format!("{name}:{p}"))
        }
    }
}

/// Base URL for `/api/homepage` links: X-Forwarded-Proto / X-Forwarded-Host
/// (from a reverse proxy) when valid, else the Host header, else `fallback`.
fn link_base(headers: &HeaderMap, port: u16, loopback: bool, allowed: &[String], fallback: &str) -> String {
    let first = |name: &str| {
        headers.get(name).and_then(|h| h.to_str().ok()).and_then(|v| v.split(',').next()).map(str::trim).filter(|v| !v.is_empty())
    };
    let scheme = match first("x-forwarded-proto").map(str::to_ascii_lowercase).as_deref() {
        Some("https") => "https",
        _ => "http",
    };
    let host = first("x-forwarded-host")
        .and_then(|h| clean_link_host(h, port, loopback, allowed))
        .or_else(|| first(header::HOST.as_str()).and_then(|h| clean_link_host(h, port, loopback, allowed)));
    match host {
        Some(h) => format!("{scheme}://{h}"),
        None => fallback.to_string(),
    }
}

async fn api_homepage(State(st): State<St>, headers: HeaderMap) -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    let base = link_base(&headers, st.port, st.loopback, &st.allowed_hosts, &url(&cfg));
    let live = LiveState::read();
    let db = st.db.lock().unwrap();
    ok_json((|| {
        let m = Model::load(&db, &cfg)?;
        let merges: HashMap<String, String> = db.app_merges()?.into_iter().collect();
        Ok(crate::stats::homepage(&m, live.as_ref(), &merges, &base))
    })())
}

async fn api_bulk(State(st): State<St>, Json(b): Json<crate::ops::BulkReq>) -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    let db = st.db.lock().unwrap();
    ok_json(crate::ops::bulk(&db, &cfg, &b))
}

async fn api_sessions_bulk(State(st): State<St>, Json(b): Json<crate::ops::SessionsReq>) -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    let db = st.db.lock().unwrap();
    ok_json(crate::ops::sessions_bulk(&db, &cfg, &b))
}

async fn api_ops(State(st): State<St>) -> Response {
    let tz = Config::load_or_create().unwrap_or_default().tz();
    let db = st.db.lock().unwrap();
    ok_json(crate::ops::ops_list(&db, tz, 50).map(|ops| json!({ "ops": ops })))
}

async fn api_undo(State(st): State<St>, Path(id): Path<i64>) -> Response {
    let db = st.db.lock().unwrap();
    ok_unit(crate::ops::undo(&db, id))
}

async fn api_rules(State(st): State<St>) -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    let db = st.db.lock().unwrap();
    ok_json(Model::load(&db, &cfg).and_then(|m| crate::ops::rules_json(&db, &m)).map(|r| json!({ "rules": r })))
}

#[derive(Deserialize)]
struct RuleB {
    kind: String,
    pattern: String,
    target: Option<String>,
}

async fn api_rule_add(State(st): State<St>, Json(b): Json<RuleB>) -> Response {
    let db = st.db.lock().unwrap();
    ok_json(crate::ops::add_rule(&db, &b.kind, &b.pattern, b.target.as_deref()).map(|id| json!({ "ok": true, "id": id })))
}

#[derive(Deserialize)]
struct RuleSetB {
    enabled: bool,
}

async fn api_rule_set(State(st): State<St>, Path(id): Path<i64>, Json(b): Json<RuleSetB>) -> Response {
    let db = st.db.lock().unwrap();
    ok_unit(crate::ops::set_rule_enabled(&db, id, b.enabled))
}

async fn api_rule_delete(State(st): State<St>, Path(id): Path<i64>) -> Response {
    let db = st.db.lock().unwrap();
    ok_unit(crate::ops::delete_rule(&db, id))
}

#[derive(Deserialize, Default)]
struct PreviewB {
    #[serde(default)]
    preview: bool,
}

async fn api_rules_apply(State(st): State<St>, body: Option<Json<PreviewB>>) -> Response {
    let b = body.map(|Json(b)| b).unwrap_or_default();
    let cfg = Config::load_or_create().unwrap_or_default();
    let db = st.db.lock().unwrap();
    ok_json(crate::ops::apply_rules(&db, &cfg, b.preview))
}

async fn api_db_status(State(st): State<St>) -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    let db = st.db.lock().unwrap();
    ok_json(crate::backup::status(&db, &cfg))
}

async fn api_db_verify(State(st): State<St>) -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    let db = st.db.lock().unwrap();
    ok_json(crate::backup::verify(&db, &cfg))
}

async fn api_db_backup(State(st): State<St>) -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    let db = st.db.lock().unwrap();
    ok_json(crate::backup::run_now(&db, cfg.backup.keep.max(1)).map(|p| {
        json!({ "ok": true, "name": p.file_name().and_then(|n| n.to_str()).unwrap_or("") })
    }))
}

#[derive(Deserialize)]
struct ExportQ {
    media: Option<String>,
}

fn flag(v: &Option<String>, default: bool) -> bool {
    match v.as_deref().map(str::trim) {
        None | Some("") => default,
        Some(s) => matches!(s, "1" | "true" | "yes" | "on"),
    }
}

/// Stream a bundle built in a temp file (never held in memory).
async fn api_bundle_export(State(st): State<St>, Query(q): Query<ExportQ>) -> Response {
    let media = flag(&q.media, true);
    let st2 = st.clone();
    let built = tokio::task::spawn_blocking(move || -> Result<(std::fs::File, u64)> {
        let tmp = crate::bundle::TempDir::new("export-http")?;
        let path = tmp.0.join("bundle.tar");
        {
            let db = st2.db.lock().unwrap();
            crate::bundle::export(&db, crate::bundle::ExportOpts { media, include_secrets: false }, &path)?;
        }
        let f = std::fs::File::open(&path)?;
        let len = f.metadata()?.len();
        // `tmp` is removed here; the open handle keeps the data readable.
        Ok((f, len))
    })
    .await;
    let (f, len) = match built {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let stream = tokio_util::io::ReaderStream::with_capacity(tokio::fs::File::from_std(f), 64 * 1024);
    let mut h = HeaderMap::new();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/x-tar"));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    let disp = format!("attachment; filename=\"{}\"", crate::bundle::default_name());
    h.insert(header::CONTENT_DISPOSITION, HeaderValue::from_str(&disp).unwrap());
    (h, axum::body::Body::from_stream(stream)).into_response()
}

#[derive(Deserialize)]
struct ImportQ {
    dry_run: Option<String>,
    mode: Option<String>,
    config: Option<String>,
    media: Option<String>,
    force: Option<String>,
}

/// Spool the upload to a temp file, then import it off the async thread.
async fn import_upload(st: St, body: axum::body::Body, opts: crate::bundle::ImportOpts) -> Result<Value> {
    let tmp = crate::bundle::TempDir::new("upload")?;
    let path = tmp.0.join("upload.tar");
    crate::sync::spool(body, &path, BUNDLE_MAX).await?;
    tokio::task::spawn_blocking(move || {
        let _tmp = tmp;
        let mut db = st.db.lock().unwrap();
        crate::bundle::import(&mut db, &path, opts)
    })
    .await
    .context("import task")?
}

async fn api_bundle_import(State(st): State<St>, Query(q): Query<ImportQ>, body: axum::body::Body) -> Response {
    let mode = q.mode.as_deref().unwrap_or("replace");
    if !matches!(mode, "replace" | "merge") {
        return bad(anyhow::anyhow!("mode must be replace or merge"));
    }
    let opts = crate::bundle::ImportOpts {
        dry_run: flag(&q.dry_run, false),
        merge: mode == "merge",
        config: flag(&q.config, true),
        media: flag(&q.media, true),
        force: flag(&q.force, true),
        snapshot: true,
    };
    ok_json(import_upload(st, body, opts).await)
}

fn sync_auth(headers: &HeaderMap) -> std::result::Result<Config, Response> {
    let cfg = Config::load_or_create().unwrap_or_default();
    if !cfg.sync.is_receive() {
        return Err(err(StatusCode::NOT_FOUND, "sync receive is off on this pb-track"));
    }
    let h = headers.get(header::AUTHORIZATION).and_then(|h| h.to_str().ok());
    if !crate::sync::authorized(&cfg, h) {
        return Err(err(StatusCode::UNAUTHORIZED, "bad or missing sync token"));
    }
    Ok(cfg)
}

#[derive(Deserialize)]
struct PushQ {
    media: Option<String>,
}

/// Desktop agent push: the bundle replaces this server's database.
async fn api_sync_push(State(st): State<St>, headers: HeaderMap, Query(q): Query<PushQ>, body: axum::body::Body) -> Response {
    if let Err(r) = sync_auth(&headers) {
        return r;
    }
    let opts = crate::bundle::ImportOpts {
        dry_run: false,
        merge: false,
        config: false,
        media: flag(&q.media, true),
        force: true,
        snapshot: false,
    };
    let r = import_upload(st, body, opts).await;
    if r.is_ok() {
        let t = crate::util::now();
        crate::sync::update_state(|s| {
            s.agent_push_at = Some(t);
            s.agent_seen_at = Some(t);
            s.last_error = None;
        });
    } else if let Err(e) = &r {
        let msg = format!("{e:#}");
        crate::sync::update_state(|s| s.last_error = Some(msg.chars().take(300).collect()));
    }
    ok_json(r.map(|v| json!({ "ok": true, "applied": v["applied"], "incoming": v["incoming"] })))
}

async fn api_sync_live(headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = sync_auth(&headers) {
        return r;
    }
    if body.len() > 1024 * 1024 {
        return bad(anyhow::anyhow!("live state too large"));
    }
    ok_unit(crate::sync::receive_live(&body))
}

async fn api_sync_status() -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    Json(crate::sync::status(&cfg)).into_response()
}

#[cfg(test)]
mod guard_tests {
    use super::*;

    #[test]
    fn hosts_for_loopback_and_lan_binds() {
        assert!(host_allowed("127.0.0.1:7842", 7842, true, &[]));
        assert!(host_allowed("localhost:7842", 7842, true, &[]));
        assert!(host_allowed("[::1]:7842", 7842, true, &[]));
        assert!(!host_allowed("127.0.0.1:9999", 7842, true, &[]));
        assert!(!host_allowed("192.0.2.5:7842", 7842, true, &[]), "LAN names refused on a loopback bind");
        assert!(host_allowed("192.0.2.5:7842", 7842, false, &[]));
        assert!(host_allowed("[2001:db8::1]:7842", 7842, false, &[]));
        assert!(host_allowed("pb-track:7842", 7842, false, &[]));
        assert!(host_allowed("pb-track.lan", 7842, false, &[]));
        assert!(host_allowed("pb-track.lan:443", 7842, false, &[]), "a proxy may use another port");
        assert!(!host_allowed("192.0.2.5:x", 7842, false, &[]));
        assert!(!host_allowed("192.0.2.5:0", 7842, false, &[]));
        assert!(!host_allowed("192.0.2.5:70000", 7842, false, &[]));
        assert!(host_allowed("box.home.arpa:80", 7842, false, &[]));
        assert!(!host_allowed("evil.example.org", 7842, false, &[]), "DNS-rebinding names refused");
        assert!(host_allowed("games.example.net", 7842, false, &["*.example.net".into()]));
        assert!(!host_allowed("", 7842, false, &[]));
        assert!(!host_allowed("a b", 7842, false, &[]));
    }

    fn hdrs(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, HeaderValue::from_str(v).unwrap());
        }
        h
    }

    #[test]
    fn homepage_link_base_from_host_and_forwarded_headers() {
        let fb = "http://127.0.0.1:7842";
        let lan = |h: &HeaderMap| link_base(h, 7842, false, &["*.example.net".into()], fb);
        // Plain Host header: http.
        assert_eq!(lan(&hdrs(&[("host", "192.0.2.10:7842")])), "http://192.0.2.10:7842");
        assert_eq!(lan(&hdrs(&[("host", "[2001:DB8::1]:7842")])), "http://[2001:db8::1]:7842");
        // Behind a TLS reverse proxy.
        let h = hdrs(&[("host", "192.0.2.10:7842"), ("x-forwarded-proto", "HTTPS"), ("x-forwarded-host", "games.example.net, 10.0.0.1")]);
        assert_eq!(lan(&h), "https://games.example.net");
        let h = hdrs(&[("host", "192.0.2.10:7842"), ("x-forwarded-proto", "https")]);
        assert_eq!(lan(&h), "https://192.0.2.10:7842");
        // Invalid proto is ignored (never reflected).
        let h = hdrs(&[("host", "192.0.2.10:7842"), ("x-forwarded-proto", "javascript")]);
        assert_eq!(lan(&h), "http://192.0.2.10:7842");
        let h = hdrs(&[("host", "192.0.2.10:7842"), ("x-forwarded-proto", "https\"><script>")]);
        assert_eq!(lan(&h), "http://192.0.2.10:7842");
        // A forwarded host the Host guard would refuse falls back to Host.
        let h = hdrs(&[("host", "192.0.2.10:7842"), ("x-forwarded-host", "evil.example.org")]);
        assert_eq!(lan(&h), "http://192.0.2.10:7842");
        // Non-numeric ports are refused; then the configured URL is used.
        assert_eq!(lan(&hdrs(&[("host", "192.0.2.10:<b>")])), fb);
        assert_eq!(lan(&hdrs(&[("host", "192.0.2.10:99999")])), fb);
        assert_eq!(lan(&HeaderMap::new()), fb);
        // Loopback bind: only loopback names (same rules as the guard).
        let lo = |h: &HeaderMap| link_base(h, 7842, true, &[], fb);
        assert_eq!(lo(&hdrs(&[("host", "LOCALHOST:7842")])), "http://localhost:7842");
        assert_eq!(lo(&hdrs(&[("host", "localhost:7842"), ("x-forwarded-host", "192.0.2.10:7842")])), "http://localhost:7842");
    }

    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
    }

    fn test_state() -> St {
        Arc::new(AppState { db: Mutex::new(crate::db::test_db()), port: 7842, loopback: true, allowed_hosts: vec![], read_only: false })
    }

    #[test]
    fn artwork_reset_unknown_game_is_404() {
        let (_g, _root) = crate::util::test_env();
        block_on(async {
            let st = test_state();
            let r = api_artwork_reset(State(st.clone()), Json(ArtResetB { id: "wine:nope.exe".into(), kind: None })).await;
            assert_eq!(r.status(), StatusCode::NOT_FOUND);
            let r = api_artwork_reset(State(st.clone()), Json(ArtResetB { id: "a/../b".into(), kind: None })).await;
            assert_eq!(r.status(), StatusCode::BAD_REQUEST);
            let r = api_artwork_url(State(st), Json(ArtUrlB { id: "wine:nope.exe".into(), kind: "cover".into(), url: "https://example.org/a.png".into() })).await;
            assert_eq!(r.status(), StatusCode::NOT_FOUND);
            // (The known-game path starts a background artwork refresh, so it isn't driven here.)
        });
    }

    /// POST to a router served on a free loopback port; returns the status.
    async fn post_status(app: Router, port: u16, listener: tokio::net::TcpListener, path: &str, body: Value) -> StatusCode {
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let c = reqwest::Client::builder().no_proxy().build().unwrap();
        let r = c.post(format!("http://127.0.0.1:{port}{path}")).header("X-PB-Track", "1").json(&body).send().await.unwrap();
        StatusCode::from_u16(r.status().as_u16()).unwrap()
    }

    #[test]
    fn read_only_server_refuses_new_writes() {
        let (_g, _root) = crate::util::test_env();
        block_on(async {
            for (path, body) in [
                ("/api/games/steam:620/links", json!({ "links": [{ "label": "Wiki", "url": "https://wiki.example.org" }] })),
                ("/api/artwork/restore", json!({ "id": "steam:620", "kind": "cover" })),
                ("/api/artwork/refresh", json!({ "hq": true, "kinds": ["logo"] })),
                ("/api/games/wine:a.exe/ident", json!({ "steam_appid": 620 })),
                ("/api/identify", json!({ "ids": null, "force": false })),
            ] {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let port = listener.local_addr().unwrap().port();
                let mut cfg = Config::default();
                cfg.web.port = port;
                cfg.sync.mode = "receive".into();
                let app = router(crate::db::test_db(), &cfg);
                let st = post_status(app, port, listener, path, body).await;
                assert_eq!(st, StatusCode::FORBIDDEN, "{path}");
            }
        });
    }

    #[test]
    fn links_and_restore_endpoints() {
        let (_g, _root) = crate::util::test_env();
        block_on(async {
            let st = test_state();
            let bad_link = LinksB { links: vec![crate::gamelinks::CustomLink { label: "x".into(), url: "javascript:alert(1)".into() }] };
            let r = api_game_links(State(st.clone()), Path("wine:nope.exe".into()), Json(bad_link)).await;
            assert_eq!(r.status(), StatusCode::BAD_REQUEST);
            let r = api_game_links(State(st.clone()), Path("wine:nope.exe".into()), Json(LinksB { links: vec![] })).await;
            assert_eq!(r.status(), StatusCode::NOT_FOUND);
            {
                let db = st.db.lock().unwrap();
                db.upsert_game("wine:a.exe", "a.exe", "wine", "/g/a.exe", "wine", None, 1).unwrap();
            }
            let good = LinksB { links: vec![crate::gamelinks::CustomLink { label: "Wiki".into(), url: "https://wiki.example.org".into() }] };
            let r = api_game_links(State(st.clone()), Path("wine:a.exe".into()), Json(good)).await;
            assert_eq!(r.status(), StatusCode::OK);
            let r = api_game(State(st.clone()), Path("wine:a.exe".into())).await;
            let v: Value = serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap();
            assert_eq!(v["links_custom"][0]["url"], json!("https://wiki.example.org"));
            assert_eq!(v["links"][0]["kind"], json!("custom"));
            assert!(v["store"].is_object() && v["env"]["runtimes"].is_array());
            assert_eq!(v["split"]["tracked_secs"], json!(0));
            assert_eq!(v["has_logo"], json!(false));
            assert_eq!(v["logo"], Value::Null);
            let r = api_artwork_restore(State(st.clone()), Json(ArtRestoreB { id: "wine:a.exe".into(), kind: "cover".into() })).await;
            assert_eq!(r.status(), StatusCode::NOT_FOUND, "nothing to restore");
            let r = api_artwork_restore(State(st.clone()), Json(ArtRestoreB { id: "wine:a.exe".into(), kind: "poster".into() })).await;
            assert_eq!(r.status(), StatusCode::BAD_REQUEST);
            media::save_fetched("wine:a.exe", Kind::Cover, b"\x89PNG\r\n\x1a\n1").unwrap();
            media::save_fetched("wine:a.exe", Kind::Cover, b"\x89PNG\r\n\x1a\n2").unwrap();
            let r = api_artwork_restore(State(st.clone()), Json(ArtRestoreB { id: "wine:a.exe".into(), kind: "cover".into() })).await;
            assert_eq!(r.status(), StatusCode::OK);
            let (f, _) = media::find("wine:a.exe", Kind::Cover).unwrap();
            assert_eq!(std::fs::read(media::media_dir().join(f)).unwrap(), b"\x89PNG\r\n\x1a\n1");
        });
    }

    #[test]
    fn ident_endpoint() {
        let (_g, _root) = crate::util::test_env();
        block_on(async {
            let st = test_state();
            let body = |v: Value| IdentB { steam_appid: Some(v), clear: false };
            let r = api_game_ident(State(st.clone()), Path("wine:a.exe".into()), Json(body(json!(620)))).await;
            assert_eq!(r.status(), StatusCode::NOT_FOUND);
            {
                let db = st.db.lock().unwrap();
                db.upsert_game("wine:a.exe", "a.exe", "wine", "/g/a.exe", "wine", None, 1).unwrap();
                db.upsert_game("steam:620", "portal2", "steam", "/s/portal2", "steam", None, 1).unwrap();
            }
            let r = api_game_ident(State(st.clone()), Path("wine:a.exe".into()), Json(body(json!("https://example.org/app/1")))).await;
            assert_eq!(r.status(), StatusCode::BAD_REQUEST);
            let r = api_game_ident(State(st.clone()), Path("steam:620".into()), Json(body(json!(1)))).await;
            assert_eq!(r.status(), StatusCode::BAD_REQUEST, "launcher appid is known");
            let r = api_game_ident(State(st.clone()), Path("wine:a.exe".into()), Json(body(json!("https://store.steampowered.com/app/620/Portal_2/")))).await;
            assert_eq!(r.status(), StatusCode::OK);
            let v: Value = serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap();
            assert_eq!(v["ident"]["steam_appid"], json!(620));
            assert_eq!(v["ident"]["matched_by"], json!("manual"));
            let op = v["op_id"].as_i64().unwrap();
            let r = api_game(State(st.clone()), Path("wine:a.exe".into())).await;
            let g: Value = serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap();
            assert_eq!(g["ident_state"], json!("manual"));
            assert_eq!(g["store_link"]["url"], json!("https://store.steampowered.com/app/620/"));
            assert_eq!(g["about"], Value::Null);
            let r = api_manage(State(st.clone())).await;
            let m: Value = serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1 << 22).await.unwrap()).unwrap();
            let row = m["apps"].as_array().unwrap().iter().find(|r| r["id"] == json!("wine:a.exe")).unwrap().clone();
            assert_eq!((row["identified"].clone(), row["ident_state"].clone(), row["ident_appid"].clone()), (json!(true), json!("manual"), json!(620)));
            // "Not on Steam", then undo back to the appid.
            let r = api_game_ident(State(st.clone()), Path("wine:a.exe".into()), Json(body(Value::Null))).await;
            let v: Value = serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap();
            assert_eq!(v["ident"]["steam_appid"], Value::Null);
            {
                let db = st.db.lock().unwrap();
                crate::ops::undo(&db, v["op_id"].as_i64().unwrap()).unwrap();
                assert_eq!(crate::identify::ident_appid(&db, "wine:a.exe"), Some(620));
                crate::ops::undo(&db, op).unwrap();
                assert!(crate::identify::load(&db, "wine:a.exe").is_none());
            }
        });
    }

    #[test]
    fn homepage_links_follow_forwarded_proto() {
        let (_g, _root) = crate::util::test_env();
        block_on(async {
            let h = hdrs(&[("host", "localhost:7842"), ("x-forwarded-proto", "https")]);
            let r = api_homepage(State(test_state()), h).await;
            assert_eq!(r.status(), StatusCode::OK);
            let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
            let v: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(v["links"]["stats"], json!("https://localhost:7842/#/stats"));
            let r = api_homepage(State(test_state()), hdrs(&[("host", "localhost:7842"), ("x-forwarded-proto", "ftp")])).await;
            let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
            let v: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(v["url"], json!("http://localhost:7842/"));
        });
    }
}
