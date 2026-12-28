# pb-track

A lightweight playtime tracker for Linux, written in Rust. It runs as a systemd user service, stores everything in a local SQLite database and serves a dashboard at **http://127.0.0.1:7842**.

- **Roblox via Sober** (`org.vinegarhq.Sober`): tracks every experience you join. Several place ids can be grouped into one game.
- **Games from any launcher:** Steam (native and Proton), Wine/Proton, Epic (EGL inside a Wine prefix, Heroic, Legendary), GOG via Heroic, Lutris, Flatpak, and native Linux games. Each source can be switched off in Settings. Steam is off by default.
- **One game, not its launcher.** Bootstrappers and anti-cheat or crash stubs (`FortniteLauncher.exe`, `FortniteBootstrapper.exe`, `*_EAC.exe`, `*_EAC_EOS.exe`, `*_BE.exe`, `CrashReportClient.exe`, `UnityCrashHandler*.exe`) are never treated as the game, and are never sampled while the real binary runs. Sessions recorded against a stub by earlier versions are moved to the real game on upgrade, keeping all playtime.
- **Telemetry** while you play: live and session FPS (average, median, p99 "high", 1% and 0.1% lows), frame time, CPU and GPU load, clocks, temperatures and power, game RAM, system RAM and VRAM. MangoHud's log comes first. Without it, values come from `/proc`, hwmon, RAPL, amdgpu sysfs, or NVML, which is loaded at runtime. Each session is tagged with the GPU driver, kernel and Proton/Wine runtime, so a game's page can compare performance across driver or Proton updates.
- **Minecraft** from any launcher: a Java process running a Minecraft client (vanilla, Fabric, Quilt, Forge/NeoForge) is tracked as one game, tagged with Modrinth or Prism Launcher when it was started by them. Helper JVMs (Crash Assistant, Prism's Java check) and dedicated servers are ignored. Only the program name is stored: Minecraft launchers pass your access token on the command line, so arguments are never stored, logged or printed.
- **Servers and matches:** time on each multiplayer server is tracked alongside the game's session, with its own FPS. See [Servers](#servers).
- **Store playtime import:** playtime that Heroic (`timestamp.json`) and Lutris (`pga.db`) recorded before pb-track ran is added as a baseline, never counted twice.
- **Artwork, local first:** icons, covers, banners and logos come from your own Steam library cache, Lutris, Heroic and Flatpak icons before anything is downloaded. Remote sources (SteamGridDB, Steam store art, Roblox thumbnails) can be switched off, and blurry art can be re-pulled in high resolution. The browser only ever loads images from pb-track itself.
- **Statistics, tags and clean-up:** a Statistics page (genres and tags, cross-game FPS and temperatures, weekly and monthly playtime, cadence), and bulk actions in Manage with previews, undo and safety snapshots.
- Everything is local: no accounts, no CDN, and the dashboard only answers on loopback unless you run it as a [server](#server-proxmox--docker--desktop-agent).

## Install

```bash
sudo pacman -S --needed rust     # or rustup
git clone https://github.com/APOll079/pb-track && cd pb-track
./install.sh
```

The installer does the following:

1. Builds a release binary and installs it to `~/.local/bin/pb-track`.
2. Installs, enables and restarts the `pb-track.service` user unit.
3. Imports your baseline, backfills Sober logs and fetches artwork.
4. Runs the import and backfill a second time to show they add nothing.

Use `./uninstall.sh [--purge]` to remove it.

## Commands

| Command | |
|---|---|
| `pb-track daemon` | The tracker and dashboard server (systemd runs this). |
| `pb-track web [--no-open]` | Opens the dashboard. If no daemon is serving it, starts a standalone server. |
| `pb-track status [-w]` / `stats [-d DAYS] [-n N] [-a]` / `games` | Terminal views. `games --alias GAME NAME`, `--unalias GAME`, `--ignore GAME` and `--unignore GAME` rename or ignore a game. |
| `pb-track import-baseline [path]` | Imports earlier playtime from JSON. Safe to re-run. |
| `pb-track export-baseline [path] [--force]` | Writes the baseline stored in the database back to JSON. |
| `pb-track backfill` | Rebuilds Roblox sessions from old Sober logs. Time already recorded is skipped. |
| `pb-track fetch-media [--force] [--hq] [--only ID]...` / `backup` / `doctor` | Artwork cache (`--hq` replaces missing or low-res art with the largest SteamGridDB image; `--only` limits it to some games), a database snapshot now, and detection diagnostics. |
| `pb-track bundle export [-o FILE] [--no-media] [--include-secrets]` | Everything in one `.tar`: database, config (secrets blanked unless asked), baseline, artwork. |
| `pb-track bundle import FILE [--dry-run] [--merge] [--no-config] [--no-media] [--force]` | Replaces (or with `--merge`, adds to) this machine's data. See [Moving your data](#moving-your-data). |
| `pb-track server` | Dashboard and sync receiver only, no process scanning (sets `[sync] mode = "receive"` unless `PB_TRACK_SYNC_MODE` is set). For a home server or container. |
| `pb-track health` | Exits 0 (silently) when `GET /api/homepage` on `127.0.0.1:<port>` returns 200, 1 otherwise. For container health checks. |

## Baseline file

Hours you played before installing pb-track (your historical baseline) belong in `~/.config/pb-track/baseline.json`. The file is personal data and `.gitignore` keeps it out of the repo. Baseline hours count toward totals (toggle *Include historical baseline* in the Library) but have no timestamps, so they never show up in the time-of-day, weekday or daily charts, and a game's first play shows as *Before December 12*. Existing files with `"source": "ropro_baseline"` keep working unchanged; the field can be left out.

```json
{
  "experiences": [
    { "name": "Some Game", "places": [{ "place_id": 123, "hours": 40 }] },
    { "name": "Republished Game",
      "places": [{ "place_id": 456, "hours": 2 }, { "place_id": 789, "hours": 30.5 }] },
    { "place_ids": [111, 222], "hours": 7 }
  ]
}
```

- **Grouping:** all place ids of one experience become one canonical game.
- **Primary place:** the first place is used for artwork and for the default link, `https://www.roblox.com/games/<place_id>`. Set `roblox_url` and `secondary_url` to override the links.
- **Re-importing:** this replaces rows instead of adding them again, and places removed from the file are dropped.
- **Charts:** baseline hours count toward totals but not toward the habit charts, because they have no timestamps.

## Settings page

**Settings** in the sidebar edits `config.toml` directly. Each change is saved immediately (comments are kept), and the indicator turns to "daemon reloaded" once the daemon has picked it up. The page covers:

- **Interface:** *Experimental UI* (on by default) switches between the overhauled dashboard and the classic layout; every route (`#/`, `#/library`, `#/sessions`, `#/stats`, `#/manage`, `#/settings`, `#/game/<id>`, `#/platform/<id>`) works in both. *Poweruser mode* widens the limits of every threshold on the page (for example a 0 s minimum session, a 1 s timeline bucket or a 2000 FPS floor), adds FPS-min, frame-time-max and power series to the graphs, and shows **Poweruser tuning**: graph resolution (points per graph, 0 = every stored bucket), Top/Recent games rows, sessions per page, and Roblox FPS-cap clamping.
- **Theme:** Pywal or Default Dark (moved here from the sidebar).
- **Export:** sessions as CSV, everything as JSON, `config.toml`, and a state bundle (`.tar`, see [Moving your data](#moving-your-data)).
- **General and branding:** dashboard title, daemon and systemd status, config export, and reset to defaults (aliases, ignores, timezone and theme are kept; the old file is backed up).
- **Polling and filtering:** poll interval (250 ms to 5 s, default 1 s), the 90 s relaunch merge window, minimum session length, MangoHud ingestion interval, and the loading/stall filter. By default the filter drops samples below 10 FPS or above 250 ms frame time, and trims the first and last 10 s of each log.
- **Tracking sources** on/off, and **Servers and matches** (see [Servers](#servers)).
- **Telemetry and metric visibility** for every number on the dashboard.
- **MangoHud:** log folder, `log_interval`, invisible overlay (`alpha=0`), a button that writes those settings into `MangoHud.conf` (backing it up first), auto-cleanup and retention.
- **Artwork:** remote downloads on/off, Steam store art, genre fetching, and the cache (see [Artwork](#artwork)).
- **Sync:** mode, server URL, token and push status (see [Server](#server-proxmox--docker--desktop-agent)).
- **Homepage widget:** the `/api/homepage` URL and a `services.yaml` snippet for gethomepage.dev.

## Experimental UI

- **Sidebar:** search (Ctrl+K), the six pages (Overview, Library, Sessions, Statistics, Manage, Settings), and a **Platforms** list: Minecraft, Roblox, Steam and Epic always, plus any other launcher with sessions. Switching is instant; pages come from a short-lived cache and refresh in the background without closing open graphs or resetting inputs.
- **Overview:** live card, six summary cards (baseline hours are named *baseline*), **Top games** and **Recent games** with launcher badges, Europe/Stockholm times ("Today, 13:42") and a source filter, then habits.
- **Minecraft** (`#/platform/minecraft`): every Minecraft launcher (Modrinth, Prism, native…) combined, with each launcher's share; servers, singleplayer worlds and Realms with the server's own MOTD as the description (the address alone when no MOTD is known); and top mods, resource packs and shaders when they could be read from the instance folder.
- **Roblox:** total time and a per-experience table. No lobby player lists.
- **Graphs:** full width, FPS on the left axis and percentages on the right (temperatures share it when they stay under 100), clock times on the x axis, legend pills per series, and a **Raw | Unfiltered** switch. *Raw* is the stored 5 s buckets; *Unfiltered* re-reads the MangoHud log still on disk with no loading/stall filter (disabled, with the reason, when the log is gone). Short sessions are drawn as steps across the full width.

## MangoHud

MangoHud gives the most accurate numbers. To set it up, press **Apply helper settings** on the Settings page, or add this to `~/.config/MangoHud/MangoHud.conf` yourself:

```
output_folder=/home/<you>/mangohud
log_interval=100
autostart_log=1
alpha=0
background_alpha=0
```

Then start games with `mangohud %command%` (Steam), or enable MangoHud in Heroic or Lutris.

- **Live:** while you play, the newest log is tailed for the live card. Logs are matched to a game by file name (`<ExeBaseName>_*.csv`).
- **After the session:** once a log has been quiet for a minute it is read in full and stored with its session. The 1% and 0.1% lows come from MangoHud's `_summary.csv`. A summary low under the loading floor is a loading-screen artefact, so it is replaced by the low computed from the filtered frames.
- **Cleanup** is off by default. When on, a CSV is deleted only when all of these hold: its session is stored in the database, the file has not changed since it was stored, and it is older than the retention period (at least 24 hours). Logs that never matched a session are never deleted.

Minecraft runs as `java`, so its logs are named `java_*.csv`. They are matched to the Minecraft session that was running when they were written. When a session has server sessions, each server also gets the FPS of its own slice of the log.

## Servers

While a game runs, pb-track looks for the server you are on and records it as a server session under the game session. The game session stays one continuous session across menus and server hops. Server time is a breakdown and never counts toward totals.

- **Minecraft:** read from the instance's `logs/latest.log` (`Connecting to <host>, <port>`). A server ends on disconnect, on `Stopping!`, or when you open a singleplayer world. Simple Voice Chat lines are ignored. The port is shown only when it is not 25565.
- **Source and GoldSrc games** (TF2, CS, HL2 mods…): start them with `-condebug` so they write `console.log`. pb-track reads `Connected to <ip>:<port>` and `Map: <map>` from it. A `+connect <ip>` launch option is also used as a hint.
- **Other games:** from the game's own UDP/TCP connections (`/proc/<pid>/net`, filtered to the game's sockets). Loopback, LAN broadcast, multicast, DNS (53), HTTP/HTTPS (80/443) and a few other service ports are ignored. A connection must stay up for `min_secs` (default 20) before it counts. Games that only use unconnected UDP sockets are not seen this way.
- **Names:** addresses are named by reverse DNS, and Steam games also by a Source query (A2S_INFO) to the server you are on. Minecraft servers get one server-list ping per session (3 s timeout) for their MOTD. Set `resolve_names = false` to turn all of this off.
- **Worlds and Realms:** `Preparing level "<name>"` in `latest.log` records a singleplayer world; Realms connections are recorded as one *Minecraft Realm* entry (the log does not name the realm).
- **Mods and packs:** every 5 minutes while Minecraft runs, the instance folder (the game's working directory) is read for `mods/*.jar`, enabled resource packs in `options.txt`, and the Iris/OptiFine shader pack. Only names are stored, per session.
- **Opt out** per game with the *Track servers* toggle on its page, or turn tracking off entirely in Settings → Servers and matches. Roblox keeps its own per-experience tracking.

```toml
[ui]
experimental_ui = true
poweruser = false
graph_points = 2000   # 0 = every stored bucket
top_games = 8
sessions_page = 150

[servers]
track_servers = true
socket_detection = true
min_secs = 20
resolve_names = true
ignore = []        # game keys, e.g. "native:minecraft"
ignore_ports = []  # extra ports to ignore
```

## FPS sources

FPS is never estimated. Without a source it is stored as `NULL` and shown as `—`. Sources are tried in this order:

1. **MangoHud CSV logs** (see above). Searched in `~/mangohud`, `~/mangohud_logs`, or `[telemetry] mangohud_log_dir`.
2. **An external feed.** `POST /api/live/fps` with `{"fps": 144}` and the header `X-PB-Track: 1`, or write the number to `$XDG_RUNTIME_DIR/pb-track/fps`.
3. **Frame-time lines in Sober's log**, if Sober writes any.

## How time is counted

- **Every open minute counts.** There is no idle detection.
- **Rejoins:** leaving and rejoining the same game within `hop_merge_secs` (default 90) continues the session.
- **Roblox experiences:** leaving an experience (back to Sober's menu) or joining another place closes the experience session at once; the dashboard then shows *in the Sober menu* with its own timer. Rejoining the same canonical experience (any of its grouped places) within `hop_merge_secs` continues its session, but only if no other experience was played in between. Each experience gets its own live telemetry and its own slice of Sober's MangoHud log.
- **Roblox FPS:** Sober renders far past its frame cap in menus and loading screens. For Roblox sessions a cap (e.g. 240) is detected from the frames, and averages, median and "high" never count bursts above it; without a cap, a thin tail of frames faster than 3× the median is ignored (turn this off with `[mangohud] roblox_fps_clamp = false`). A Sober log must really overlap a session (30 s, or a quarter of a short log) to be matched to it.
- **Crashes:** a heartbeat is written every 30 s. After a crash, sessions close at their last heartbeat.
- **Suspend:** wall clock is compared with the monotonic clock, so suspended time is never counted.
- **Midnight:** sessions stay whole in the log (for example "23:40 to 01:15 on December 12–13"). For daily totals, streaks, clock and weekday charts and the heatmap, they are split at local midnight in `timezone` (default `Europe/Stockholm`).
- **Polling:** running games are checked every `poll_interval_ms` (default 1000).
- **Telemetry storage:** samples are taken every 2 s and stored as 5 s buckets, or 30 s buckets after the first two hours of a session. A game's average FPS is weighted by how long FPS was measured.

## Artwork

`[artwork]` in config.toml (also in Settings) controls where images come from. For each game and slot (icon, cover, banner, logo) the order is: your own upload or URL, then local files (Steam `appcache/librarycache` in both the old flat and the new per-game layout, Lutris `coverart`/`banners`/`icons`, Heroic's library and image cache, Flatpak icons), then remote sources (SteamGridDB with `steamgriddb_api_key`, Heroic's library art, Steam store art with `steam_cdn`, Roblox thumbnails) when `remote = true`. Set `[artwork] remote = false` and nothing is ever downloaded; uploads still work. Every attempt is recorded, and a missing image isn't retried remotely for `retry_days` (default 7) unless you force it.

**High-resolution art.** pb-track reads each image's size from its header and marks it low-res below 256 px (icons), 600 px wide (covers), 1600 px wide (banners) or 400 px wide (logos). *Re-pull HQ art* (on a game's page, in Manage for a selection, in Settings for every low-res slot, or `pb-track fetch-media --hq`) replaces missing, low-res or non-SteamGridDB images with the largest SteamGridDB image: matched by Steam appid first, then by name, with NSFW, humor and epilepsy-flagged art filtered out. Without a key it uses Steam's larger store art (`library_600x900_2x.jpg`, `library_hero.jpg`, `logo.png`) for Steam games. A download only replaces an image when it is larger, and never replaces your own upload. The image it replaces is moved to `~/.cache/pb-track/media/.replaced/` (the newest 3 per slot are kept), and *Restore previous* (`POST /api/artwork/restore`) puts it back.

In Manage or on a game's page you can see each image's size and source, upload an image, give a URL (downloaded by pb-track: http/https only, up to 15 MB, no private or loopback addresses), reset to automatic, or re-pull art for many games at once. Genres come from Roblox and the Steam store (`fetch_genres`), and Minecraft is tagged *Sandbox*. You can add your own tags too.

## Game page

Each game has a page (`#/game/<id>`) with its hero art, stats, playtime split (tracked live, rebuilt from logs, and baseline), what it ran on (Proton / Wine builds, GPU drivers, kernels), servers, performance and sessions. Links come from the ids pb-track knows: Steam (play, library, store, community), Heroic or the Epic Games Launcher, Lutris and Roblox (play and the experience page). Ubisoft, EA and Battle.net get a store search link, never a made-up launch link. You can add up to 8 links of your own (https, http, steam, heroic, lutris, roblox or com.epicgames.launcher); changing them is logged and can be undone from Manage.

## Managing data

Manage has filters for zero-time, very short (under 5 min), launcher/helper-looking and art-less entries, and bulk actions: ignore (stop tracking), hide (keep tracking, leave out of views), merge, tag and re-pull art. The Sessions view can delete, move (to another game of the same kind) or merge sessions; merging keeps the telemetry and the server sessions under the first one.

Every action shows a preview first. Applied actions are logged and can be undone from the operations list, and destructive ones (merges, session changes) also write a full database snapshot to `backups/ops/` (the 10 newest are kept). Rules apply ignore, hide, merge or tag automatically by a glob over the game's key, executable or name, to the library now (with a preview) and to new games as they appear. Manage → Database shows the database size, backups, and a read-only integrity check.

## Moving your data

`pb-track bundle export` writes one `.tar`; `pb-track bundle import FILE` on the other machine brings it in. Import checks the bundle first (`--dry-run` shows what would change), refuses bundles from a newer pb-track, takes a `pre-import-*` snapshot and a copy of config.toml, then either replaces the database or, with `--merge`, adds games and sessions that aren't there yet (same game and start time = same session). The receiving machine keeps its own `[web]` and `[sync]` settings. Stop the daemon before a replace import (`systemctl --user stop pb-track`), or it keeps writing to the old database; `--force` skips that check and also allows a replace that has fewer sessions than the current database. The dashboard has the same under Manage → Import and export (`/api/bundle/export`, `/api/bundle/import`).

## Server (Proxmox / Docker) & desktop agent

pb-track can run on a home server (Proxmox LXC, VM or Docker) with the desktop as an agent: the desktop keeps tracking, and every `interval_secs` pushes its data (and its live status every few seconds while you play) to the server, which shows the same dashboard on your LAN, read-only.

```toml
# desktop: ~/.config/pb-track/config.toml          # server (or env PB_TRACK_SYNC_*)
[sync]                                              # [sync]
mode = "push"                                       # mode = "receive"
server_url = "http://pb-track.lan:7842"             # token = "<same secret>"
token = "<shared secret>"                           # [web] bind = "0.0.0.0"
```

Use **one desktop agent per server**: each push replaces the server's database with the agent's, so a second agent would overwrite the first. The first push goes out about 20 s after the daemon starts; pushes never block tracking, back off (15 s up to 30 min) when the server is away, and only send artwork when it changed. On a non-loopback bind the dashboard accepts IP addresses, `localhost`, single-label names and `.lan`/`.local`/`.home.arpa`/`.internal`/`.localdomain`/`.home` names, plus globs in `[web] allowed_hosts`. `PB_TRACK_BIND`, `PB_TRACK_PORT`, `PB_TRACK_SYNC_MODE`, `PB_TRACK_SYNC_TOKEN` and `PB_TRACK_SYNC_URL` override the config, which suits containers.

- Server install (LXC, Docker, volumes): [deploy/proxmox/README.md](deploy/proxmox/README.md)
- Desktop agent and migrating an existing desktop: [deploy/desktop-agent.md](deploy/desktop-agent.md)
- Homepage (gethomepage.dev) widget: [deploy/homepage/services.yaml](deploy/homepage/services.yaml), backed by `GET /api/homepage`

## Theme

The dashboard follows Pywal / Pywalfox. It reads `$XDG_CACHE_HOME/wal/colors.json` (or the path in `[theme] wal_colors_path`), watches it, and restyles open tabs when the file changes. Use Settings → Theme (or the sidebar toggle in the classic layout) to switch between Pywal and the built-in Default Dark palette. A missing or invalid file falls back to Default Dark.

## Files

| | |
|---|---|
| Config | `~/.config/pb-track/config.toml`. Documented, and reloaded automatically. |
| Baseline | `~/.config/pb-track/baseline.json` |
| Database | `~/.local/share/pb-track/pb-track.db`, migrated with `PRAGMA user_version` (schema 7 adds `artwork`, `game_tags`, `game_hidden`, `rules` and `ops_log`; migrations only add tables). A copy is taken before each migration. |
| Backups | `~/.local/share/pb-track/backups/`: weekly `VACUUM INTO` snapshots (the 8 newest kept), `pre-import-*` copies, and `ops/` snapshots before destructive Manage actions. |
| Sync state | `~/.local/share/pb-track/sync-state.json` (last push / agent seen; no secrets) |
| Artwork | `~/.cache/pb-track/media/` |
| Live state | `$XDG_RUNTIME_DIR/pb-track/` (falls back to `~/.cache/pb-track/` when `XDG_RUNTIME_DIR` is unset) |
| Temp files | `~/.cache/pb-track/tmp/` (bundle uploads and exports; cleaned on start and hourly) |

## API

The API serves JSON on loopback (or the LAN in server mode). Requests that change data must send the `X-PB-Track: 1` header; in receive mode they are refused with `403 {"read_only": true}` (except `/api/db/verify` and `/api/db/backup`).

- **Read:** `GET /api/live`, `/api/theme`, `/api/summary`, `/api/games`, `/api/games/:id`, `/api/games/:id/perf` (lifetime stats, groups by driver/runtime, and the baseline-vs-recent `delta`), `/api/sessions`, `/api/sessions/:id/telemetry` (`?mode=unfiltered` for every MangoHud row), `/api/platforms`, `/api/platform/:id`, `/api/manage`, `/api/insights`, `/api/settings`, `/api/settings/status`, `/api/settings/export`, `/api/export.json`, `/api/export.csv`, `/media/:file`. Game detail includes `servers`, `store`, `links`, `links_custom`, `env` and `split`, and sessions, session telemetry and the JSON export include their server sessions.
- **Write:** `POST /api/live/fps`, `/api/games/alias`, `/api/games/ignore`, `/api/games/merge`, `/api/games/servers` (`{"id": …, "track": false}`), `/api/games/:id/media`, `/api/media/refresh`, `/api/sessions/:id/split`, `DELETE /api/sessions/:id`
- **v8:** `GET /api/stats?launcher=&days=`, `/api/tags`, `/api/homepage`, `/api/artwork/:id`, `/api/artwork/status`, `/api/ops`, `/api/rules`, `/api/db/status`, `/api/bundle/export?media=1`, `/api/sync/status`; `POST /api/artwork/refresh` (`{"ids", "force", "hq", "kinds"}`), `/api/artwork/url`, `/api/artwork/reset`, `/api/artwork/restore` (`{"id", "kind"}`), `/api/games/:id/links` (`{"links": [{"label", "url"}]}`), `/api/games/tags`, `/api/bulk`, `/api/sessions/bulk` (both with `"preview": true`), `/api/ops/:id/undo`, `/api/rules`, `/api/rules/:id`, `/api/rules/apply`, `DELETE /api/rules/:id`, `/api/db/verify`, `/api/db/backup`, `/api/bundle/import?dry_run=&mode=replace|merge&config=&media=&force=`, and the token-authenticated `/api/sync/push` and `/api/sync/live`.
- **Settings:** `PATCH` (or `POST`) `/api/settings` with a partial object, for example `{"polling": {"poll_interval_ms": 500}, "metrics": {"vram": false}}`. It is all-or-nothing: if any value is invalid, nothing is saved and the error says why. Also `POST /api/settings/reset`, `/api/settings/mangohud/apply`, `/api/settings/mangohud/ingest` and `/api/settings/stores/import`.

## License

MIT
