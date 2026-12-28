# pb-track

A playtime tracker for Linux that runs as a systemd user service, stores everything in a local SQLite database and serves a dashboard on loopback.

- Tracks Roblox (Sober) per experience, Minecraft from any launcher, and games from Steam, Wine/Proton, Epic, GOG/Heroic, Lutris, Flatpak and native Linux; never the launcher or anti-cheat stub.
- Per-session FPS, frame time, CPU/GPU load, temperatures, power and memory, from MangoHud or system sensors.
- Tracks the multiplayer server or match you are on, as a breakdown of the game session.
- Imports earlier playtime from a baseline file and from Heroic and Lutris, without double counting.
- Identifies games on the Steam store and shows their description and a store button.
- Artwork from local launcher caches first; `[artwork] remote = false` disables all downloads.
- Statistics, tags, and bulk clean-up in Manage with previews and undo.
- Optional home-server mode with one desktop agent per server pushing its data.

## Install

```bash
sudo pacman -S --needed rust     # or rustup
git clone https://github.com/APOll079/pb-track && cd pb-track
./install.sh
```

`install.sh` builds a release binary into `~/.local/bin/pb-track`, installs, enables and restarts the `pb-track.service` user unit, then imports your baseline, backfills Roblox sessions from Sober logs and fetches artwork (skip those with `--no-setup`). Logs: `journalctl --user -u pb-track -f`. Remove with `./uninstall.sh [--purge]`.

## Everyday commands

| Command | |
|---|---|
| `pb-track web` | Open the dashboard. |
| `pb-track status [-w]` | What is being played right now. |
| `pb-track stats [-d DAYS]` | Totals and recent sessions. |
| `pb-track games --alias GAME NAME` | Rename a game (`--ignore GAME` stops tracking it). |
| `pb-track fetch-media [--hq]` | Fetch or upgrade artwork. |
| `pb-track doctor` | Show what the detector sees. |
| `pb-track backup` | Snapshot the database now. |
| `pb-track bundle export` / `import FILE` | Move all data to another machine. |

Full list and flags: [docs/commands.md](docs/commands.md).

## Dashboard

http://127.0.0.1:7842 — Overview, Library, Sessions, Statistics, Manage and Settings, plus a page per game.

## Configuration

`~/.config/pb-track/config.toml`, reloaded automatically. The dashboard's Settings page edits the same file.

## More docs

- [Commands](docs/commands.md): every command and flag
- [Configuration](docs/configuration.md): config keys, baseline file, environment overrides, file locations
- [Tracking](docs/tracking.md): what is detected and how time is counted
- [Dashboard](docs/dashboard.md): pages, game page, Manage, Settings, theme
- [Game identification](docs/identify.md): Steam matching, descriptions, store links, `pb-track identify`
- [Telemetry](docs/telemetry.md): MangoHud setup, FPS sources, Roblox FPS clamping
- [Servers](docs/servers.md): multiplayer server and match tracking
- [Artwork](docs/artwork.md): image sources, HQ re-pull, `remote = false`
- [Sync and deploy](docs/sync-and-deploy.md): bundles, server mode, desktop agent
- [HTTP API](docs/api.md)

## License

MIT
