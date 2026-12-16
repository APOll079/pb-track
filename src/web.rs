//! Local dashboard + JSON API (default http://127.0.0.1:7842).
//!
//! All HTML/CSS/JS/SVG is embedded in the binary. Mutating requests must carry
//! `X-PB-Track: 1` (a custom header browsers won't send cross-site without a
//! CORS preflight we never grant), and the Host header must be a loopback name,
//! which blocks DNS-rebinding.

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
const APP_JS: &str = include_str!("../web/app.js");

struct AppState {
    db: Mutex<Db>,
    port: u16,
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

async fn guard(State(st): State<St>, req: Request, next: Next) -> Response {
    let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    let host_name = host.rsplit_once(':').map(|(h, _)| h).unwrap_or(host);
    let port_ok = host.rsplit_once(':').map(|(_, p)| p == st.port.to_string()).unwrap_or(true);
    if !(matches!(host_name, "127.0.0.1" | "localhost" | "[::1]") && port_ok) {
        return err(StatusCode::FORBIDDEN, "pb-track only answers on localhost");
    }
    if req.method() != Method::GET && req.method() != Method::HEAD {
        let ok = req.headers().get("x-pb-track").is_some_and(|v| v == "1");
        if !ok {
            return err(StatusCode::FORBIDDEN, "missing X-PB-Track header");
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

pub fn router(db: Db, port: u16) -> Router {
    let st = Arc::new(AppState { db: Mutex::new(db), port });
    Router::new()
        .route("/", get(|| async { asset(INDEX_HTML, "text/html; charset=utf-8") }))
        .route("/app.css", get(|| async { asset(APP_CSS, "text/css; charset=utf-8") }))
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
    let app = router(Db::open()?, cfg.web.port);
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
            "experimental_ui": cfg.ui.experimental_ui, "poweruser": cfg.ui.poweruser,
            "graph_points": cfg.ui.graph_points, "top_games": cfg.ui.top_games, "sessions_page": cfg.ui.sessions_page,
        },
        "title": cfg.title(),
    }))
    .into_response()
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
        Ok(m) => match m.game_detail(&id) {
            Some(v) => Json(v).into_response(),
            None => err(StatusCode::NOT_FOUND, "no such game"),
        },
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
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
    with_model(&st, |m| {
        let t = m.totals();
        let row = |e: &crate::report::Entry| {
            let tt = t.get(&e.id).cloned().unwrap_or_default();
            json!({
                "id": e.id, "name": e.name, "kind": e.kind, "launcher": e.launcher,
                "launcher_label": launcher_label(&e.launcher), "runner": e.runner,
                "raw_name": e.raw_name, "exe_path": e.exe_path, "merged_from": e.merged_from,
                "ignored": e.ignored, "hidden": e.hidden, "icon": e.icon, "has_art": e.has_art,
                "roblox_url": e.roblox_url, "secondary_url": e.secondary_url, "place_ids": e.place_ids,
                "total_secs": tt.total(), "sessions": tt.sessions,
            })
        };
        let mut apps: Vec<Value> = m.entries.iter().filter(|e| e.kind == "app").map(row).collect();
        let mut rbx: Vec<Value> = m.entries.iter().filter(|e| e.kind == "roblox").map(row).collect();
        let by_total = |a: &Value, b: &Value| b["total_secs"].as_i64().cmp(&a["total_secs"].as_i64());
        apps.sort_by(by_total);
        rbx.sort_by(by_total);
        json!({ "apps": apps, "roblox": rbx, "media": media::cached_count() })
    })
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

async fn api_upload(Path(id): Path<String>, Query(q): Query<MediaQ>, body: Bytes) -> Response {
    let Some(kind) = q.kind.as_deref().and_then(Kind::parse) else {
        return err(StatusCode::BAD_REQUEST, "kind must be icon or banner");
    };
    if id.contains('/') || id.contains("..") {
        return err(StatusCode::BAD_REQUEST, "bad id");
    }
    match media::save_custom(&id, kind, &body) {
        Ok(f) => Json(json!({ "ok": true, "file": f, "url": media::url_for(&id, &id, kind) })).into_response(),
        Err(e) => bad(e),
    }
}

async fn api_media_refresh() -> Response {
    let cfg = Config::load_or_create().unwrap_or_default();
    media::spawn_refresh(cfg);
    Json(json!({ "ok": true, "started": true })).into_response()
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
        let svg = media::monogram_svg(q.n.as_deref().unwrap_or("?"), q.w.unwrap_or(0) == 1);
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

async fn api_settings_export() -> Response {
    match std::fs::read_to_string(crate::config::config_path()) {
        Ok(t) => download(t, "application/toml; charset=utf-8", "pb-track-config.toml"),
        Err(e) => err(StatusCode::NOT_FOUND, e),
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
