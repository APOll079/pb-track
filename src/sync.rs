//! Desktop agent → server sync.
//!
//! Push (desktop, `[sync] mode = "push"`): a background task, separate from
//! the tracking loop, sends a state bundle every `interval_secs` (artwork only
//! when it changed) and the live state every `live_secs` while a game runs
//! (every 60 s when idle). Errors back off exponentially; tracking never waits
//! on the network. The token is only ever sent in the Authorization header.
//!
//! Receive (server, `mode = "receive"`): `/api/sync/push` replaces the
//! server's database with the pushed one, `/api/sync/live` stores the agent's
//! live state marked `mirrored`. Both need `Authorization: Bearer <token>`.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::config::Config;
use crate::state::{LiveState, MIRROR_STALE_SECS};

/// Persisted sync bookkeeping (both sides), in the data dir.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncState {
    /// Agent: last full push attempt / success.
    pub last_push_at: Option<i64>,
    pub last_push_ok: Option<bool>,
    pub last_error: Option<String>,
    pub media_sig: Option<String>,
    /// Server: when the agent last pushed or sent live state.
    pub agent_seen_at: Option<i64>,
    pub agent_push_at: Option<i64>,
}

fn state_file() -> PathBuf {
    crate::util::data_dir().join("sync-state.json")
}

static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn load_state() -> SyncState {
    std::fs::read(state_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn update_state(f: impl FnOnce(&mut SyncState)) {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = load_state();
    f(&mut s);
    let p = state_file();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let tmp = p.with_extension("json.tmp");
    if std::fs::write(&tmp, serde_json::to_vec(&s).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(tmp, p);
    }
}

/// `GET /api/sync/status` (no secrets).
pub fn status(cfg: &Config) -> Value {
    let s = load_state();
    let now = crate::util::now();
    let tz = cfg.tz();
    let label = |t: Option<i64>| t.map(|t| crate::tz::when_label(tz, t, now));
    let seen = s.agent_seen_at;
    json!({
        "mode": cfg.sync.mode_label(),
        "server_url": cfg.sync.server_url,
        "token_set": !cfg.sync.token.is_empty(),
        "last_push_label": label(if cfg.sync.is_receive() { s.agent_push_at } else { s.last_push_at }),
        "last_push_ok": if cfg.sync.is_receive() { s.agent_push_at.map(|_| true) } else { s.last_push_ok },
        "last_error": s.last_error,
        "agent_seen_label": label(seen),
        "stale": cfg.sync.is_receive() && seen.is_none_or(|t| now - t > MIRROR_STALE_SECS),
    })
}

/// Check `Authorization: Bearer <token>` in constant time. Receive mode only.
pub fn authorized(cfg: &Config, header: Option<&str>) -> bool {
    let want = cfg.sync.token.trim();
    if !cfg.sync.is_receive() || want.is_empty() {
        return false;
    }
    let got = header.and_then(|h| h.strip_prefix("Bearer ")).map(str::trim).unwrap_or("");
    crate::util::ct_eq(got.as_bytes(), want.as_bytes())
}

/// Write a request body to `path`, refusing more than `max` bytes.
pub async fn spool(body: axum::body::Body, path: &Path, max: u64) -> Result<u64> {
    use http_body_util::BodyExt;
    use tokio::io::AsyncWriteExt;
    let mut f = tokio::fs::File::create(path).await?;
    let mut body = body;
    let mut n = 0u64;
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|e| anyhow::anyhow!("reading the upload: {e}"))?;
        if let Some(data) = frame.data_ref() {
            n += data.len() as u64;
            if n > max {
                bail!("upload is larger than {} MB", max >> 20);
            }
            f.write_all(data).await?;
        }
    }
    f.flush().await?;
    Ok(n)
}

/// Store the agent's live state as this server's (marked mirrored).
pub fn receive_live(bytes: &[u8]) -> Result<()> {
    let mut s: LiveState = serde_json::from_slice(bytes).context("live state is not valid JSON")?;
    let now = crate::util::now();
    s.mirrored = true;
    s.mirrored_at = Some(now);
    // The agent's dashboard URL means nothing here.
    s.web_url = None;
    s.write()?;
    update_state(|st| st.agent_seen_at = Some(now));
    Ok(())
}

// ------------------------------------------------------------ push agent

static AGENT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Start the push agent (once) if `[sync] mode = "push"`.
pub fn spawn_agent(cfg: &Config) {
    if !cfg.sync.is_push() || AGENT.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    if cfg.sync.server_url.trim().is_empty() || cfg.sync.token.trim().is_empty() {
        eprintln!("pb-track: sync push needs [sync] server_url and token; not pushing");
        AGENT.store(false, std::sync::atomic::Ordering::SeqCst);
        return;
    }
    eprintln!("pb-track: pushing to {} every {} s", base_url(&cfg.sync.server_url), cfg.sync.interval_secs);
    tokio::spawn(agent_loop());
}

fn base_url(u: &str) -> String {
    u.trim().trim_end_matches('/').to_string()
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .user_agent(concat!("pb-track/", env!("CARGO_PKG_VERSION")))
        .build()?)
}

/// Error text safe to log and store: no token, no URLs with credentials.
fn clean_err(e: &anyhow::Error, token: &str) -> String {
    let mut s = format!("{e:#}");
    if !token.is_empty() {
        s = s.replace(token, "***");
    }
    s.chars().take(300).collect()
}

pub fn backoff(fails: u32) -> u64 {
    (15u64 << fails.min(7)).min(1800)
}

async fn agent_loop() {
    let http = match client() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("pb-track: sync disabled: {e:#}");
            return;
        }
    };
    let mut next_push = tokio::time::Instant::now() + Duration::from_secs(20);
    let mut next_live = tokio::time::Instant::now() + Duration::from_secs(3);
    let (mut push_fails, mut live_fails) = (0u32, 0u32);
    loop {
        tokio::time::sleep_until(next_push.min(next_live)).await;
        let cfg = match Config::load_or_create() {
            Ok(c) => c,
            Err(_) => continue,
        };
        if !cfg.sync.is_push() {
            // Turned off in Settings: idle until it's on again.
            next_push = tokio::time::Instant::now() + Duration::from_secs(60);
            next_live = next_push;
            continue;
        }
        let url = base_url(&cfg.sync.server_url);
        let token = cfg.sync.token.trim().to_string();
        let now = tokio::time::Instant::now();
        if now >= next_live {
            let playing = LiveState::read().is_some_and(|s| !s.games.is_empty());
            match push_live(&http, &url, &token).await {
                Ok(()) => {
                    live_fails = 0;
                    next_live = now + Duration::from_secs(if playing { cfg.sync.live_secs } else { 60 });
                }
                Err(_) => {
                    live_fails += 1;
                    next_live = now + Duration::from_secs(backoff(live_fails).max(cfg.sync.live_secs));
                }
            }
        }
        if now >= next_push {
            let t = crate::util::now();
            match push_bundle(&http, &url, &token).await {
                Ok(sig) => {
                    push_fails = 0;
                    update_state(|s| {
                        s.last_push_at = Some(t);
                        s.last_push_ok = Some(true);
                        s.last_error = None;
                        if sig.is_some() {
                            s.media_sig = sig;
                        }
                    });
                    next_push = now + Duration::from_secs(cfg.sync.interval_secs);
                }
                Err(e) => {
                    push_fails += 1;
                    let msg = clean_err(&e, &token);
                    if push_fails <= 3 || push_fails % 10 == 0 {
                        eprintln!("pb-track: sync push failed ({push_fails}×): {msg}");
                    }
                    update_state(|s| {
                        s.last_push_at = Some(t);
                        s.last_push_ok = Some(false);
                        s.last_error = Some(msg);
                    });
                    next_push = now + Duration::from_secs(backoff(push_fails).min(cfg.sync.interval_secs.max(60)));
                }
            }
        }
    }
}

async fn push_live(http: &reqwest::Client, url: &str, token: &str) -> Result<()> {
    let body = std::fs::read(crate::state::state_path()).context("no live state yet")?;
    let r = http
        .post(format!("{url}/api/sync/live"))
        .bearer_auth(token)
        .header("X-PB-Track", "1")
        .header("Content-Type", "application/json")
        .timeout(Duration::from_secs(10))
        .body(body)
        .send()
        .await?;
    if !r.status().is_success() {
        bail!("server answered {}", r.status());
    }
    Ok(())
}

/// Build a bundle in a temp file (off the async thread) and stream it up.
/// Returns the media signature that was sent, if media was included.
async fn push_bundle(http: &reqwest::Client, url: &str, token: &str) -> Result<Option<String>> {
    let last_sig = load_state().media_sig;
    let built = tokio::task::spawn_blocking(move || -> Result<(crate::bundle::TempDir, PathBuf, Option<String>)> {
        let sig = crate::bundle::media_signature();
        let with_media = last_sig.as_deref() != Some(sig.as_str());
        let db = crate::db::Db::open()?;
        let tmp = crate::bundle::TempDir::new("push")?;
        let path = tmp.0.join("push.tar");
        crate::bundle::export(&db, crate::bundle::ExportOpts { media: with_media, include_secrets: false }, &path)?;
        Ok((tmp, path, with_media.then_some(sig)))
    })
    .await
    .context("bundle task")??;
    let (_tmp, path, sig) = built;
    let file = tokio::fs::File::open(&path).await?;
    let len = file.metadata().await?.len();
    let body = reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::with_capacity(file, 64 * 1024));
    let r = http
        .post(format!("{url}/api/sync/push?media={}", sig.is_some() as u8))
        .bearer_auth(token)
        .header("X-PB-Track", "1")
        .header("Content-Type", "application/x-tar")
        .header("Content-Length", len)
        .timeout(Duration::from_secs(600))
        .body(body)
        .send()
        .await?;
    let status = r.status();
    if !status.is_success() {
        let text: String = r.text().await.unwrap_or_default().chars().take(200).collect();
        bail!("server answered {status}: {text}");
    }
    Ok(sig)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_and_live_mirror() {
        let (_g, _root) = crate::util::test_env();
        let mut cfg = Config::default();
        cfg.sync.token = "tok-example".into();
        assert!(!authorized(&cfg, Some("Bearer tok-example")), "not in receive mode");
        cfg.sync.mode = "receive".into();
        assert!(authorized(&cfg, Some("Bearer tok-example")));
        assert!(!authorized(&cfg, Some("Bearer tok-exampl")));
        assert!(!authorized(&cfg, Some("tok-example")));
        assert!(!authorized(&cfg, None));
        cfg.sync.token = String::new();
        assert!(!authorized(&cfg, Some("Bearer ")), "an empty token never authorizes");

        let live = LiveState { running: true, pid: 4242, web_url: Some("http://127.0.0.1:7842".into()), ..Default::default() };
        receive_live(&serde_json::to_vec(&live).unwrap()).unwrap();
        let got = LiveState::read().unwrap();
        assert!(got.mirrored && got.mirrored_at.is_some() && got.web_url.is_none());
        assert!(got.is_live(crate::util::now()));
        cfg.sync.token = "tok-example".into();
        let st = status(&cfg);
        assert_eq!(st["mode"], json!("receive"));
        assert_eq!(st["stale"], json!(false));
        assert!(!st.to_string().contains("tok-example"));
        assert!(receive_live(b"nope").is_err());
        assert_eq!(backoff(0), 15);
        assert_eq!(backoff(20), 1800);
        assert_eq!(clean_err(&anyhow::anyhow!("bad tok-example"), "tok-example"), "bad ***");
    }
}
