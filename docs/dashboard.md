# Dashboard

Served at `http://127.0.0.1:7842` by the daemon (`pb-track web` opens it). It answers only on loopback unless you run it as a [server](sync-and-deploy.md#server-and-desktop-agent).

## Layout

- **Sidebar:** search (Ctrl+K), the six pages (Overview, Library, Sessions, Statistics, Manage, Settings), and a **Platforms** list: Minecraft, Roblox, Steam and Epic always, plus any other launcher with sessions. Switching is instant; pages come from a short-lived cache and refresh in the background without closing open graphs or resetting inputs.
- **Overview:** live card, six summary cards (baseline hours are labelled *baseline*), **Top games** and **Recent games** with launcher badges, times in `timezone` ("Today, 13:42") and a source filter, then habits.
- **Statistics:** genres and tags, cross-game FPS and temperatures, weekly and monthly playtime, cadence.
- **Minecraft** (`#/platform/minecraft`): every Minecraft launcher (Modrinth, Prism, native…) combined, with each launcher's share; servers, singleplayer worlds and Realms with the server's MOTD as description (the address alone when no MOTD is known); top mods, resource packs and shaders when they could be read from the instance folder.
- **Roblox:** total time and a per-experience table. No lobby player lists.
- **Graphs:** full width, FPS on the left axis and percentages on the right (temperatures share it when they stay under 100), clock times on the x axis, legend pills per series, and a **Raw | Unfiltered** switch. *Raw* is the stored 5 s buckets; *Unfiltered* re-reads the MangoHud log still on disk without the loading/stall filter (disabled, with the reason, when the log is gone). Short sessions are drawn as steps across the full width.

## Game page

Each game has a page (`#/game/<id>`): hero art, stats, playtime split (tracked live, rebuilt from logs, baseline), what it ran on (Proton/Wine builds, GPU drivers, kernels), servers, performance and sessions. Identified games also show a store description (developer, publisher, year) and one store button; *Change* sets the Steam app by hand ([identify.md](identify.md)).

Links come from the ids pb-track knows: Steam (play, library, store, community), Heroic or the Epic Games Launcher, Lutris and Roblox (play and the experience page). Ubisoft, EA and Battle.net get a store search link, never a made-up launch link. You can add up to 8 links of your own (https, http, steam, heroic, lutris, roblox or com.epicgames.launcher); changes are logged and can be undone from Manage.

## Manage

- **Filters:** zero-time, very short (under 5 min), launcher/helper-looking, art-less, low-res art and unidentified entries.
- **Bulk actions:** ignore (stop tracking), hide (keep tracking, leave out of views), merge, tag, re-pull art, identify.
- **Sessions:** delete, move (to another game of the same kind) or merge; merging keeps the telemetry and server sessions under the first one.
- **Safety:** every action shows a preview first. Applied actions are logged and can be undone from the operations list. Destructive ones (merges, session changes) also write a full database snapshot to `backups/ops/` (10 newest kept).
- **Rules** apply ignore, hide, merge or tag by a glob over the game's key, executable or name, to the library now (with a preview) and to new games as they appear.
- **Database:** size, backups and a read-only integrity check.
- **Import and export:** state bundles, see [sync-and-deploy.md](sync-and-deploy.md#moving-your-data).

## Settings

**Settings** edits `config.toml` directly. Each change is saved immediately (comments are kept), and the indicator turns to "daemon reloaded" once the daemon has picked it up. Sections:

- **Interface:** *Poweruser mode* widens the limits of every threshold (for example a 0 s minimum session, a 1 s timeline bucket or a 2000 FPS floor), adds FPS-min, frame-time-max and power series to the graphs, and shows **Poweruser tuning**: graph resolution (points per graph, 0 = every stored bucket), Top/Recent games rows, sessions per page, and Roblox FPS-cap clamping.
- **Theme:** Pywal or Default Dark.
- **Export:** sessions as CSV, everything as JSON, `config.toml`, and a state bundle.
- **General and branding:** dashboard title, daemon and systemd status, config export, reset to defaults (aliases, ignores, timezone and theme are kept; the old file is backed up).
- **Polling and filtering:** poll interval (250 ms to 5 s, default 1 s), the 90 s relaunch merge window, minimum session length, MangoHud ingestion interval, and the loading/stall filter ([telemetry.md](telemetry.md)).
- **Tracking sources** on/off, and **Servers and matches** ([servers.md](servers.md)).
- **Telemetry and metric visibility** for every number on the dashboard.
- **MangoHud:** log folder, `log_interval`, invisible overlay (`alpha=0`), a button that writes those into `MangoHud.conf` (backing it up first), auto-cleanup and retention.
- **Artwork:** remote downloads on/off, Steam store art, genre fetching, the cache ([artwork.md](artwork.md)), and *Identify games now* ([identify.md](identify.md)).
- **Sync:** mode, server URL, token and push status ([sync-and-deploy.md](sync-and-deploy.md)).
- **Homepage widget:** the `/api/homepage` URL and a `services.yaml` snippet for gethomepage.dev.

## Theme

The dashboard follows Pywal / Pywalfox. It reads `$XDG_CACHE_HOME/wal/colors.json` (or `[theme] wal_colors_path`), watches it, and restyles open tabs when it changes. Settings → Theme switches between Pywal and the built-in Default Dark palette. A missing or invalid file falls back to Default Dark.
