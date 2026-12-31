# pb-track handoff

State as of 2026-12-31. Read this first if you are picking up the project.

## What it is

pb-track is a Rust playtime tracker for one Linux desktop (CachyOS, systemd user service). It has:

- A daemon that detects games (Steam, Wine/Proton, Epic/Heroic, Lutris, Roblox via Sober, Minecraft launchers…), records sessions, telemetry (CPU/GPU/RAM, MangoHud FPS) and multiplayer servers into SQLite.
- A dashboard: vanilla JS/CSS embedded in the binary with `include_str!`, served by axum on `127.0.0.1:7842`.
- An optional read-only server mode (Docker / Proxmox LXC) fed by the desktop over sync.

Repo: github.com/APOll079/pb-track, public. `main` is at `b9e66d7` (v10). It was always fast-forwarded, so there are no merge commits.

## Version history (all on main)

| Version | Commit | Contents |
|---|---|---|
| v4 | 8c39b11 | Multi-launcher tracking, MangoHud telemetry, Settings page |
| v5 | e1dbaf3 | Minecraft detection, server/match tracking |
| v6 | 7c04a1d | Roblox experience switching, baseline wording |
| v7 | e8fde2b | UI overhaul and Poweruser mode. The "Experimental UI" switch it added was later removed in 7a636a6 |
| v8 | 3ffbf6b | Artwork pipeline, Statistics page, Manage (bulk ops, undo, rules), state bundles, server sync, Docker/LXC, Homepage widget |
| v9 | cd6dd1f | Storefront game page (full-bleed hero), SteamGridDB HQ art, logo kind, `.replaced/` restore, store/launcher links, custom links |
| UI | acfa7cb … 7a636a6 | De-slop passes: no dots, gradients, pulses or filler text, one layout, neutral bars |
| v10 | b9e66d7 | Game identification (match to Steam appid), store descriptions, "View in store", `pb-track identify`; README cut to 62 lines with details in `docs/` |

The old `claude/v*` branches on origin are all merged into main and can be deleted if the user wants.

## Layout

- `src/` (Rust 2021, about 29k lines with web/):
  - `daemon.rs` main loop. `web.rs` routes plus the Host/read-only guard.
  - `db.rs` schema. `report.rs` game and overview JSON. `stats.rs` Statistics page.
  - `ops.rs` bulk ops and undo log. `artwork.rs` + `media.rs` images.
  - `gamelinks.rs` store links. `identify.rs` v10 matching. `sync.rs` / `bundle.rs` / `tar.rs` migration and server.
- `web/`:
  - `index.html`, `app.js` (one file, about 3.3k lines), `app.css` (whole dashboard), `game.css` (game page hero and sections).
  - Assets are compiled into the binary, so run `cargo build` before testing UI changes against the real binary.
- `docs/`: one page per topic (commands, configuration, dashboard, telemetry, servers, artwork, identify, sync-and-deploy, api, tracking).
- `deploy/`: Proxmox LXC installer, systemd unit, desktop agent, migration, Homepage examples. `Dockerfile` and `compose.yaml` are at the root.
- `install.sh` / `uninstall.sh`: build a release binary, install it to `~/.local/bin`, restart `pb-track.service`, import the baseline, backfill, fetch artwork.

## Rules the user has set (keep them)

- **Do not build, install or restart anything on the user's machine.** They pull and test locally. Building and testing in your own sandbox is fine.
- **Data safety:**
  - Additive migrations only: `ALTER TABLE` / `CREATE TABLE IF NOT EXISTS`, never drop or reset.
  - Schema is **7**, and v9 and v10 added no tables. Small per-game data goes in `meta(k, v)`, keys such as `links:<id>`, `ident:<id>`, `desc:<id>`.
  - Keep `source = "ropro_baseline"` / `baseline.json` support.
  - Never commit personal baseline data (`*baseline*.json` is gitignored).
- **Privacy and secrets:**
  - Never store, log or print full process cmdlines; only argv0 (Modrinth passes `--accessToken`).
  - Never log secrets (sync token, `steamgriddb_api_key`).
  - Test fixtures stay generic: example.org, TEST-NET IPs, invented game names, no real home paths.
  - Never put the user's name or email in commits, files or requests to outside services.
- **Telemetry:** never shell out to `nvidia-smi` in the polling loop, and never fabricate FPS.
- **Network:** the browser loads nothing from external hosts; images only come from `/media/...`. Store pages and `steam://` links are plain `<a href>` links. All remote fetches are server-side and gated by `[artwork] remote` and `retry_days`.
- **Themes and read-only:** keep the Pywal and Default Dark themes (CSS variables only). Read-only server mode must 403 every write route; the UI hides write controls with `body.ro` / `data-w`.
- **Commits:**
  - Commit message trailers, verbatim:
    ```
    Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
    Claude-Session: https://claude.ai/code/session_01Mejr7vv5XGSZZfwExsdYRj
    ```
  - No model names in commits or files. No PR unless asked.
  - Work on a `claude/<topic>` branch. Push to main when the user says so; they usually do, and want it fast-forwarded.
  - **"Commit with the rest" means one commit, not several small ones.** The repo's stop hook asks for uncommitted changes to be committed; follow it by committing to the work branch, not main, then squash before main.
- **Editing app.js:** use the Edit tool or node scripts. A safety check blocked a python heredoc that edited it.

## UI taste (important; the user is strict about this)

The user hates "AI-looking" design. That means no:

- glowing, pulsing or status dots, including coloured launcher dots;
- decorative gradients, including the gradient monogram tiles, which are now flat;
- emojis, personality labels ("Night Owl"), or filler subtitles that repeat the heading;
- hover lifts, blur, pill overload, all-caps micro labels or boxes inside boxes.

Accent colour only marks the one primary action, selection, the focus ring and chart data. State is said in words, and problems are coloured text. Keep spacing at 4/8/12/16/24/32 and radii at 6/10/12; the conventions are documented in the header comment of `app.css`. When unsure, make it quieter.

The user also likes work split across parallel agents with clear file ownership: backend `src/**`, frontend `web/**`, QA, docs. They ask for "agents" often.

## How to test (sandbox)

```bash
cargo test                    # 139 pass at b9e66d7
cargo clippy --all-targets    # 9 old warnings; add none
node --check web/app.js
```

Real binary with a scratch environment, never the real HOME:

```bash
S=$(mktemp -d); export HOME=$S XDG_DATA_HOME=$S/data XDG_CONFIG_HOME=$S/config XDG_CACHE_HOME=$S/cache XDG_RUNTIME_DIR=$S/run
mkdir -p $S/config/pb-track && printf '[web]\nport = 17893\n[artwork]\nremote = false\n' > $S/config/pb-track/config.toml
target/debug/pb-track web --no-open &     # creates the DB; seed it, then restart
```

- **Browser checks:** use Playwright (`require('playwright')`, Chromium preinstalled; never run `playwright install`). Record page errors and any non-localhost request; there must be none.
- **Network:** the sandbox cannot reach store.steampowered.com, SteamGridDB or Roblox. Those paths are tested only with fixture JSON.

## Not verified yet (needs the user's machine)

- Live Steam store search, appdetails descriptions and the Roblox description fetch (v10).
- Live SteamGridDB and Steam CDN HQ downloads, plus Restore previous with real images (v9).
- The Docker image build, and the Proxmox LXC installer outside `--dry-run`.
- Text contrast over very bright banners in a light Pywal theme.
- The live "now playing" overview card and Live badge after the dot removal. No game ran in the sandbox.

## Known limitations

- **Sync:** one desktop agent per server, because each push replaces the server DB. Stop the daemon before a replace import.
- **Matching:**
  - the fuzzy step (similarity ≥ 0.92) is the loosest rule;
  - Roman numerals II–XII and common Latin accents are folded, but a lone "X" is not;
  - installed appmanifests are cached for 5 minutes, so a dashboard Identify right after installing a Steam game won't see it.
- **Artwork:** HQ replaces an image only with a strictly larger one, and never replaces a custom upload.
- **Merge-import** skips `mango_files`, `meta` and `ops_log`.
- **Host guard:** trusts local names. Exposing it to the internet needs a reverse proxy and `[web] allowed_hosts`.
- **Small QA notes, not fixed:**
  - `identify --only <unknown id>` silently reports 0;
  - the Settings "Game info" count needs `/api/manage` rows to carry `identified`, so older servers hide it.

## Ideas the user has not decided on

- Shift the Default Dark accent hue away from indigo.
- Use a system font stack instead of the Inter-like font.
- Delete the merged `claude/v*` branches on origin.
