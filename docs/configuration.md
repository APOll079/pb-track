# Configuration

Everything lives in `~/.config/pb-track/config.toml`. The file is created with comments on first run and reloaded automatically when it changes. The dashboard's Settings page edits the same file (see [dashboard.md](dashboard.md#settings)).

## Main keys

| Key | Default | Meaning |
|---|---|---|
| `exclude_steam` | `true` | Skip games Steam already tracks. Steam is off by default because of this. |
| `track_roblox` | `true` | Track Roblox (Sober) and each experience you join. |
| `resolve_roblox_names` | `true` | Look up experience names through the public Roblox API. |
| `min_session_secs` | `10` | Shorter sessions are discarded. |
| `use_builtin_ignores` | `true` | Built-in ignore list (launchers, Wine helpers, crash reporters, installers). |
| `ignore` | `[]` | Extra ignores, matched case-insensitively against the executable (`BF2042.exe`), its stem or the game key (`wine:bf2042.exe`). `*` globs work. |
| `native_games` | `[]` | Native Linux games to track by process name, e.g. `["factorio", "hl2_linux"]`. |
| `timezone` | `Europe/Stockholm` | Used for daily totals, streaks, clock charts and the session log. |
| `hop_merge_secs` | `90` | Rejoining the same game within this window continues the session. |
| `steamgriddb_api_key` | `""` | Enables SteamGridDB artwork. |
| `[aliases]` | | `"BF2042.exe" = "Battlefield 2042"` renames a game. |
| `[daemon] poll_interval_ms` | `1000` | Process scan interval: 250, 500, 1000, 2000 or 5000. Replaces the older `poll_interval_secs`. |
| `[sources]` | all on | `steam`, `wine`, `epic`, `heroic_lutris`, `flatpak_sober`, `native`. |
| `[sober] log_dirs` | `[]` | Sober log folders. Empty = auto-detect. |
| `[web]` | | `enabled`, `bind = "127.0.0.1"`, `port = 7842`, `allowed_hosts`. |
| `[backup]` | | `enabled`, `interval_days = 7`, `keep = 8`. |
| `[ui]` | | `title`, `auto_fetch_art`, `poweruser = false`, `graph_points = 2000` (0 = every bucket), `top_games = 8`, `sessions_page = 150`. |

Other sections are described where they matter: `[telemetry]`, `[mangohud]` and `[metrics]` in [telemetry.md](telemetry.md), `[servers]` in [servers.md](servers.md), `[artwork]` in [artwork.md](artwork.md), `[sync]` in [sync-and-deploy.md](sync-and-deploy.md), `[theme]` in [dashboard.md](dashboard.md#theme).

## Environment overrides

`PB_TRACK_BIND`, `PB_TRACK_PORT`, `PB_TRACK_SYNC_MODE`, `PB_TRACK_SYNC_TOKEN` and `PB_TRACK_SYNC_URL` override the config. This suits containers.

## Baseline file

Hours played before installing pb-track go in `~/.config/pb-track/baseline.json`. It is personal data; `.gitignore` keeps it out of the repo.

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
- **Primary place:** the first place is used for artwork and the default link, `https://www.roblox.com/games/<place_id>`. `roblox_url` and `secondary_url` override the links.
- **Re-importing** replaces rows instead of adding them again; places removed from the file are dropped.
- **Totals vs. charts:** baseline hours count toward totals (toggle *Include historical baseline* in the Library) but have no timestamps, so they never appear in the time-of-day, weekday or daily charts. A game's first play shows as *Before December 12*.
- Files with `"source": "ropro_baseline"` keep working; the field can be left out.

Playtime that Heroic (`timestamp.json`) and Lutris (`pga.db`) recorded before pb-track ran is also imported as a baseline, never counted twice.

## Files

| | |
|---|---|
| Config | `~/.config/pb-track/config.toml` |
| Baseline | `~/.config/pb-track/baseline.json` |
| Database | `~/.local/share/pb-track/pb-track.db`, migrated with `PRAGMA user_version` (schema 7 adds `artwork`, `game_tags`, `game_hidden`, `rules` and `ops_log`; migrations only add tables). A copy is taken before each migration. |
| Backups | `~/.local/share/pb-track/backups/`: weekly `VACUUM INTO` snapshots (the 8 newest kept), `pre-import-*` copies, and `ops/` snapshots before destructive Manage actions. |
| Sync state | `~/.local/share/pb-track/sync-state.json` (last push / agent seen; no secrets) |
| Artwork | `~/.cache/pb-track/media/` |
| Live state | `$XDG_RUNTIME_DIR/pb-track/` (falls back to `~/.cache/pb-track/` when `XDG_RUNTIME_DIR` is unset) |
| Temp files | `~/.cache/pb-track/tmp/` (bundle uploads and exports; cleaned on start and hourly) |
