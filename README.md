# pb-track

A lightweight playtime tracker for Linux, written in Rust. It runs as a systemd user service, stores everything in a local SQLite database and serves a dashboard at **http://127.0.0.1:7842**.

- **Roblox via Sober** (`org.vinegarhq.Sober`): tracks every experience you join. Several place ids can be grouped into one game.
- **Wine/Proton games** from the EA App, Ubisoft Connect, Battle.net, Heroic, Lutris and Bottles. Each game is tagged by launcher. Launcher UIs, crash handlers, anti-cheat bootstrappers, Wine helpers and OpenDeck plugins are ignored. Steam games are skipped by default.
- **Telemetry** while you play: FPS, game CPU %, RAM, and GPU % / VRAM on NVIDIA. It is read in-process from `/proc` and from NVML, which is loaded at runtime.
- Everything is local: no accounts, no CDN, and the dashboard only answers on loopback.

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
| `pb-track status [-w]` / `stats` / `games` | Terminal views. `games --alias EXE NAME` and `--ignore EXE` rename or ignore a game. |
| `pb-track import-baseline [path]` | Imports earlier playtime from JSON. Safe to re-run. |
| `pb-track export-baseline [path] [--force]` | Writes the baseline stored in the database back to JSON. |
| `pb-track backfill` | Rebuilds Roblox sessions from old Sober logs. Time already recorded is skipped. |
| `pb-track fetch-media [--force]` / `backup` / `doctor` | Artwork cache, a database snapshot now, and detection diagnostics. |

## Baseline file

Hours you played before installing pb-track (for example from RoPro) belong in `~/.config/pb-track/baseline.json`. The file is personal data and `.gitignore` keeps it out of the repo.

```json
{
  "source": "ropro_baseline",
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

## FPS sources

FPS is never estimated. Without a source it is stored as `NULL` and shown as `—`. Sources are tried in this order:

1. **MangoHud CSV logs.** In `MangoHud.conf`, set `output_folder=~/mangohud_logs` and `autostart_log=1`, or set `[telemetry] mangohud_log_dir`.
2. **An external feed.** `POST /api/live/fps` with `{"fps": 144}` and the header `X-PB-Track: 1`, or write the number to `$XDG_RUNTIME_DIR/pb-track/fps`.
3. **Frame-time lines in Sober's log**, if Sober writes any.

## How time is counted

- **Every open minute counts.** There is no idle detection.
- **Rejoins:** leaving and rejoining the same game within `hop_merge_secs` (default 90) continues the session.
- **Crashes:** a heartbeat is written every 30 s. After a crash, sessions close at their last heartbeat.
- **Suspend:** wall clock is compared with the monotonic clock, so suspended time is never counted.
- **Midnight:** sessions stay whole in the log (for example "23:40 to 01:15 on December 12–13"). For daily totals, streaks, clock and weekday charts and the heatmap, they are split at local midnight in `timezone` (default `Europe/Stockholm`).
- **Telemetry storage:** samples are taken every 2 s and stored as 5 s buckets, or 30 s buckets after the first two hours of a session. A game's average FPS is weighted by how long FPS was measured.

## Theme

The dashboard follows Pywal / Pywalfox. It reads `$XDG_CACHE_HOME/wal/colors.json` (or the path in `[theme] wal_colors_path`), watches it, and restyles open tabs when the file changes. Use the Theme toggle in the sidebar to switch between Pywal and the built-in Default Dark palette. A missing or invalid file falls back to Default Dark.

## Files

| | |
|---|---|
| Config | `~/.config/pb-track/config.toml`. Documented, and reloaded automatically. |
| Baseline | `~/.config/pb-track/baseline.json` |
| Database | `~/.local/share/pb-track/pb-track.db`, migrated with `PRAGMA user_version`. A copy is taken before each migration. |
| Backups | `~/.local/share/pb-track/backups/`: weekly `VACUUM INTO` snapshots, the 8 newest kept. |
| Artwork | `~/.cache/pb-track/media/` |
| Live state | `$XDG_RUNTIME_DIR/pb-track/` |

## API

The API serves JSON on loopback. Requests that change data must send the `X-PB-Track: 1` header.

- **Read:** `GET /api/live`, `/api/theme`, `/api/summary`, `/api/games`, `/api/games/:id`, `/api/sessions`, `/api/sessions/:id/telemetry`, `/api/insights`, `/api/export.json`, `/api/export.csv`, `/media/:file`
- **Write:** `POST /api/live/fps`, `/api/games/alias`, `/api/games/ignore`, `/api/games/merge`, `/api/games/:id/media`, `/api/sessions/:id/split`, and `DELETE /api/sessions/:id`

## License

MIT
