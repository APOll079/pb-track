# Desktop agent: push to the pb-track server

The desktop keeps tracking games with `pb-track daemon` (systemd user service
`pb-track.service`) and pushes to the server: the full bundle (DB, config, artwork) every
`interval_secs`, live status every `live_secs` while a game runs. The server
(`mode = "receive"`) is a read-only mirror.

You need the server URL (e.g. `http://pb-track.lan:7842`) and its sync token
(native: `grep PB_TRACK_SYNC_TOKEN /etc/pb-track/env`; Docker: `.env`).

## 1. Configure

`~/.config/pb-track/config.toml`:

```toml
[sync]
mode = "push"
server_url = "http://pb-track.lan:7842"
interval_secs = 300   # full push (60..86400)
live_secs = 5         # live status while playing (2..300)
# token = ""          # better: keep it out of config.toml, see below
```

The token can go in `config.toml` (`token = "..."`, then `chmod 600` the file), but the
recommended place is a systemd user drop-in, so config exports and backups never carry it:

```sh
mkdir -p ~/.config/systemd/user/pb-track.service.d
cat > ~/.config/systemd/user/pb-track.service.d/sync.conf <<'CONF'
[Service]
Environment=PB_TRACK_SYNC_TOKEN=<token>
CONF
chmod 600 ~/.config/systemd/user/pb-track.service.d/sync.conf
```

(`PB_TRACK_SYNC_MODE=push` and `PB_TRACK_SYNC_URL=...` can live in the same drop-in instead of
`config.toml`; environment overrides win.) Settings → Sync in the local dashboard can also set
these; the token is write-only there.

## 2. Restart

```sh
systemctl --user daemon-reload && systemctl --user restart pb-track
```

## 3. Verify

- Local dashboard (http://127.0.0.1:7842) → Settings → Sync: last push time and result.
- Server: `curl -s http://pb-track.lan:7842/api/sync/status` should show a recent
  `last_push_label`, `agent_seen_label` and `"stale": false`.
- Logs: `journalctl --user -u pb-track -f`.

Notes:

- One desktop agent per server: every full push replaces the server's database with this
  desktop's, so a second agent pushing to the same server would overwrite the first.
- The first full push goes out about 20 s after the daemon starts; failed pushes back off
  from 15 s up to 30 min. The agent honours `HTTP(S)_PROXY` / `NO_PROXY`.
- Do the one-time history import first if the server should start from your existing data:
  [migrate.md](migrate.md). After that, regular pushes keep it current.
- The bundled user unit caps memory (`MemoryMax=64M`). If pushes with a large artwork cache
  get the daemon OOM-killed, raise it in the same drop-in (`MemoryMax=256M`).
- To stop syncing: set `mode = "off"` (or remove the drop-in) and restart.
