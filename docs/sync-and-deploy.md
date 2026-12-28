# Moving data, server mode and desktop agent

## Moving your data

`pb-track bundle export` writes one `.tar` (database, config, baseline, artwork). Secrets (sync token, SteamGridDB key) are blanked unless you pass `--include-secrets`; `--no-media` leaves artwork out.

`pb-track bundle import FILE` on the other machine:

- checks the bundle first (`--dry-run` shows what would change) and refuses bundles from a newer pb-track;
- takes a `pre-import-*` snapshot and a copy of config.toml;
- replaces the database, or with `--merge` adds games and sessions that aren't there yet (same game and start time = same session);
- keeps the receiving machine's own `[web]` and `[sync]` settings; `--no-config` and `--no-media` skip those parts.

Stop the daemon before a replace import (`systemctl --user stop pb-track`), or it keeps writing to the old database. `--force` skips that check and also allows a replace with fewer sessions than the current database. The dashboard has the same under Manage → Import and export (`/api/bundle/export`, `/api/bundle/import`).

Step-by-step desktop-to-server migration: [deploy/migrate.md](../deploy/migrate.md).

## Server and desktop agent

pb-track can run on a home server (Proxmox LXC, VM or Docker) with the desktop as an agent. The desktop keeps tracking and pushes its data every `interval_secs` (and its live status every `live_secs` while you play); the server shows the same dashboard on your LAN, read-only.

```toml
# desktop: ~/.config/pb-track/config.toml          # server (or env PB_TRACK_SYNC_*)
[sync]                                              # [sync]
mode = "push"                                       # mode = "receive"
server_url = "http://pb-track.lan:7842"             # token = "<same secret>"
token = "<shared secret>"                           # [web] bind = "0.0.0.0"
```

- **Use one desktop agent per server.** Each push replaces the server's database with the agent's, so a second agent would overwrite the first.
- The first push goes out about 20 s after the daemon starts. Pushes never block tracking, back off (15 s up to 30 min) when the server is away, and only send artwork when it changed.
- On a non-loopback bind the dashboard accepts IP addresses, `localhost`, single-label names and `.lan`/`.local`/`.home.arpa`/`.internal`/`.localdomain`/`.home` names, plus globs in `[web] allowed_hosts`.
- `PB_TRACK_BIND`, `PB_TRACK_PORT`, `PB_TRACK_SYNC_MODE`, `PB_TRACK_SYNC_TOKEN` and `PB_TRACK_SYNC_URL` override the config.
- In receive mode, write requests are refused (see [api.md](api.md)).

Guides:

- Server install (LXC, Docker, volumes): [deploy/proxmox/README.md](../deploy/proxmox/README.md)
- Desktop agent and migrating an existing desktop: [deploy/desktop-agent.md](../deploy/desktop-agent.md)
- Homepage (gethomepage.dev) widget: [deploy/homepage/README.md](../deploy/homepage/README.md), backed by `GET /api/homepage`
