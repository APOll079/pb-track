# Commands

| Command | What it does |
|---|---|
| `pb-track daemon` | Tracker and dashboard server. The systemd user service runs this. |
| `pb-track web [--no-open]` | Opens the dashboard. If no daemon is serving it, starts a standalone server. |
| `pb-track status [-w]` | Whether the daemon runs and what is being played. `-w` refreshes every second. |
| `pb-track stats [-d DAYS] [-n N] [-a]` | Totals, recent sessions (`-n`, default 15) and Roblox breakdown. `-d` limits to the last N days, `-a` includes ignored games. |
| `pb-track games` | Lists discovered games. `--alias GAME NAME`, `--unalias GAME`, `--ignore GAME`, `--unignore GAME` rename or ignore one. |
| `pb-track import-baseline [path]` | Imports earlier playtime from JSON (default `~/.config/pb-track/baseline.json`). Safe to re-run. See [configuration.md](configuration.md#baseline-file). |
| `pb-track export-baseline [path] [--force]` | Writes the baseline stored in the database back to JSON. `--force` overwrites. |
| `pb-track backfill` | Rebuilds Roblox sessions from old Sober logs. Time already recorded is skipped. |
| `pb-track fetch-media [--force] [--hq] [--only ID]...` | Fills the artwork cache. `--force` re-downloads, `--hq` replaces missing or low-res art with the largest SteamGridDB image, `--only` (repeatable, e.g. `steam:620`) limits it to some games. See [artwork.md](artwork.md). |
| `pb-track identify [--force] [--only ID]...` | Matches games to their Steam app and fetches store descriptions. `--force` re-checks automatic matches and misses; manual choices stay. See [identify.md](identify.md). |
| `pb-track backup` | Writes a database snapshot to `~/.local/share/pb-track/backups/` now. |
| `pb-track doctor` | Detection diagnostics: Sober log paths and parsed lines, running game candidates. |
| `pb-track bundle export [-o FILE] [--no-media] [--include-secrets]` | Everything in one `.tar`: database, config (secrets blanked unless asked), baseline, artwork. |
| `pb-track bundle import FILE [--dry-run] [--merge] [--no-config] [--no-media] [--force]` | Replaces (or with `--merge`, adds to) this machine's data. See [sync-and-deploy.md](sync-and-deploy.md#moving-your-data). |
| `pb-track server` | Dashboard and sync receiver only, no process scanning. Sets `[sync] mode = "receive"` unless `PB_TRACK_SYNC_MODE` is set. For a home server or container. |
| `pb-track health` | Exits 0 (silently) when `GET /api/homepage` on `127.0.0.1:<port>` returns 200, 1 otherwise. For container health checks. |

`./install.sh --no-setup` installs and restarts the service without the baseline import, backfill and artwork steps. `./uninstall.sh [--purge]` removes pb-track.
