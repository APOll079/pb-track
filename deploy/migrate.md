# One-time migration: desktop → server

Moves your existing history (SQLite DB, config + baseline, artwork cache) from the desktop to a
fresh server in one state bundle. Afterwards the desktop agent keeps it in sync
([desktop-agent.md](desktop-agent.md)).

## What the bundle contains

A plain `.tar`: `manifest.json`, `db/pb-track.db` (consistent `VACUUM INTO` snapshot),
`config/config.toml`, `config/baseline.json` (if present), `media/*` (artwork).

- Secrets (sync token, SteamGridDB key) are **stripped** unless you pass `--include-secrets`.
- `--no-media` leaves out artwork (the server can re-fetch it).
- On import the server keeps its own `[web]` and `[sync]` tables.

## 1. Export on the desktop

```sh
pb-track bundle export -o ~/pb-track-bundle.tar
scp ~/pb-track-bundle.tar root@pb-track.lan:/root/
```

(The dashboard's Manage view can download the same bundle: `GET /api/bundle/export`.)

## 2a. Import: native LXC

```sh
systemctl stop pb-track-server
install -m 0640 -o root -g pb-track /root/pb-track-bundle.tar /var/lib/pb-track/
pb-track-admin bundle import --dry-run /var/lib/pb-track/pb-track-bundle.tar   # review counts/warnings
pb-track-admin bundle import /var/lib/pb-track/pb-track-bundle.tar
systemctl start pb-track-server
rm /var/lib/pb-track/pb-track-bundle.tar /root/pb-track-bundle.tar
```

`pb-track-admin` (installed by `install-lxc.sh`) is shorthand for running the CLI as the
service user with the service environment; the manual equivalent (as root) is:

```sh
install -d -m 0700 -o pb-track -g pb-track /run/pb-track   # absent while the service is stopped
env $(grep -v '^#' /etc/pb-track/env | xargs) runuser -u pb-track -- env \
  XDG_CONFIG_HOME=/var/lib/pb-track/config XDG_DATA_HOME=/var/lib/pb-track/data \
  XDG_CACHE_HOME=/var/lib/pb-track/cache XDG_RUNTIME_DIR=/run/pb-track HOME=/var/lib/pb-track \
  pb-track bundle import --dry-run /var/lib/pb-track/pb-track-bundle.tar
```

## 2b. Import: Docker

The `./pb-track/data` directory is `/data` in the container:

```sh
cd /opt/pb-track
cp ~/pb-track-bundle.tar pb-track/data/ && chown 1000:1000 pb-track/data/pb-track-bundle.tar
docker compose stop pb-track
docker compose run --rm pb-track pb-track bundle import --dry-run /data/pb-track-bundle.tar
docker compose run --rm pb-track pb-track bundle import /data/pb-track-bundle.tar
docker compose up -d
rm pb-track/data/pb-track-bundle.tar
```

## Import options

| flag | effect |
|---|---|
| `--dry-run` | show manifest, incoming vs current counts and warnings; change nothing |
| `--merge` | add games/sessions not already present instead of replacing the DB |
| `--no-config` | keep the server's config and baseline |
| `--no-media` | skip artwork |
| `--force` | import even while a local pb-track daemon is running, and replace even when the bundle has fewer sessions than the current DB (read the dry-run warnings first) |

The default is replace: the whole DB is swapped after a snapshot. Stop the service first (as above);
`--dry-run` never needs `--force`.

## Rollback

Every real import first writes a `pre-import` snapshot to
`/var/lib/pb-track/data/pb-track/backups/` (Docker: `./pb-track/data/pb-track/backups/`);
it is also listed in the dashboard's database panel (Manage). To roll back, stop the service, copy the snapshot
over `data/pb-track/pb-track.db` (remove any `pb-track.db-wal`/`-shm` next to it), keep the
ownership (`chown pb-track:pb-track`, Docker `1000:1000`), and start the service again.
