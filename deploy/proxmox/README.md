# pb-track server on Proxmox

The server runs `pb-track server`: the dashboard plus a sync receiver. It does not
scan processes; your gaming desktop keeps running `pb-track daemon` and pushes its
data to the server (see [../desktop-agent.md](../desktop-agent.md)). In receive mode
the server is a read-only mirror: edits happen on the desktop. Use one desktop agent per
server: each push replaces the server's database with the agent's.

The server downloads artwork itself (Roblox thumbnails, Steam store art, SteamGridDB). To keep
it fully offline, set `[artwork] remote = false` in its `config.toml` (`/var/lib/pb-track/config/pb-track/`, Docker
`./pb-track/config/pb-track/`); pushed artwork is still shown.

Pick one path:

- **A. Docker** in a Proxmox VM or LXC (uses `Dockerfile` + `compose.yaml` from the repo root).
- **B. Native** in an unprivileged Debian 12 LXC with [`install-lxc.sh`](install-lxc.sh) (smaller, no Docker).

Placeholders: `<ctid>` container id, `<storage>` storage id (e.g. `local-lvm`),
`<template-storage>` storage holding templates (e.g. `local`), `<bridge>` (e.g. `vmbr0`),
`<pool>` host ZFS pool or directory, `pb-track.lan` the server's LAN name.

## Create the container

```sh
# On the Proxmox host
pveam update
pveam available --section system | grep debian-12      # pick the current template name
pveam download <template-storage> debian-12-standard_<version>_amd64.tar.zst

pct create <ctid> <template-storage>:vztmpl/debian-12-standard_<version>_amd64.tar.zst \
  --hostname pb-track --unprivileged 1 --features nesting=1 \
  --cores 2 --memory 2048 --swap 1024 --rootfs <storage>:8 \
  --net0 name=eth0,bridge=<bridge>,ip=dhcp --onboot 1
```

- Path A (Docker in an unprivileged LXC) also needs `keyctl=1`: use `--features nesting=1,keyctl=1`.
- Path B works without nesting, but `nesting=1` avoids `status=226/NAMESPACE` failures from the
  unit's sandboxing on some setups.
- 2 GiB RAM is for building (release + LTO). After the first build you can drop to 512 MiB
  (`pct set <ctid> --memory 512`), or skip building entirely with a prebuilt binary (`PB_TRACK_BIN`).

### Persistent storage (recommended)

Keep the data outside the root disk so the container can be rebuilt freely:

```sh
mkdir -p /<pool>/pb-track
chown 100000:100000 /<pool>/pb-track          # container root in an unprivileged CT
pct set <ctid> -mp0 /<pool>/pb-track,mp=/var/lib/pb-track     # path B
# path A: mount it where compose.yaml lives, e.g. mp=/opt/pb-track/pb-track
pct start <ctid>
```

**uid mapping:** in an unprivileged container, container uid N is host uid 100000+N. The
service user created inside (path B: system user `pb-track`, see `pct exec <ctid> -- id pb-track`;
path A: uid 1000 by default) therefore owns the files on the host as 100000+uid. The installer
chowns the directories from inside the container; if you pre-populate the host path, run
`chown -R $((100000+<uid>)):$((100000+<gid>)) /<pool>/pb-track/...` on the host.

## A. Docker (VM or LXC)

```sh
# Inside the VM/LXC (Debian): install Docker Engine + compose plugin per docs.docker.com
git clone https://github.com/APOll079/pb-track /opt/pb-track && cd /opt/pb-track
cp .env.example .env && chmod 600 .env
sed -i "s/^PB_TRACK_SYNC_TOKEN=.*/PB_TRACK_SYNC_TOKEN=$(openssl rand -hex 32)/" .env
mkdir -p pb-track/config pb-track/data pb-track/cache
chown -R 1000:1000 pb-track             # PB_TRACK_UID in .env / build arg
docker compose up -d --build
docker compose ps                        # STATUS should become "healthy"
```

Data lands in `./pb-track/{config,data,cache}`; the container root filesystem is read-only.
Weekly DB snapshots: `./pb-track/data/pb-track/backups/`.

## B. Native LXC

```sh
pct enter <ctid>
apt-get update && apt-get install -y curl ca-certificates
curl -fsSLO https://raw.githubusercontent.com/APOll079/pb-track/main/deploy/proxmox/install-lxc.sh
less install-lxc.sh                      # read it first
bash install-lxc.sh                      # or: PB_TRACK_REF=<tag> bash install-lxc.sh
# options: --src <git url>  --ref <branch|tag>  --bin /path/to/pb-track  --port 7842  --dry-run
```

It builds as an unprivileged `pb-track-build` user (rustup in `/var/lib/pb-track-build`),
installs `/usr/local/bin/pb-track`, creates the `pb-track` system user and
`/var/lib/pb-track/{config,data,cache}`, writes `/etc/pb-track/env` (0600, with a generated
`PB_TRACK_SYNC_TOKEN`), installs and starts `pb-track-server.service`
(same as [../systemd/pb-track-server.service](../systemd/pb-track-server.service)), and adds
`pb-track-admin` to run CLI commands as the service user with the service environment.

Read the token once with `grep PB_TRACK_SYNC_TOKEN /etc/pb-track/env` and put it on the desktop.

## Backups

- **vzdump** (Datacenter → Backup, or `vzdump <ctid> --mode snapshot --storage <storage>`)
  covers the root disk. Bind mounts (`-mp0 /<pool>/...`) are **not** included in vzdump
  backups; back that host path up separately (ZFS snapshots, borg/restic, PBS client), or use a
  storage-backed mount point instead: `pct set <ctid> -mp0 <storage>:4,mp=/var/lib/pb-track,backup=1`.
- **pb-track's own snapshots**: weekly `VACUUM INTO` copies in
  `/var/lib/pb-track/data/pb-track/backups/` (Docker: `./pb-track/data/pb-track/backups/`),
  plus `pre-import` and `ops` snapshots before destructive changes. Status, verify and a
  manual backup: the database panel in the dashboard's Manage view.
- **Full state bundle** (DB + config + artwork): `pb-track-admin bundle export -o /root/pb-track.tar`
  (Docker: `docker compose exec pb-track pb-track bundle export -o /data/pb-track.tar`).

## Network and security

- LAN only. Do **not** port-forward 7842 to the internet. The dashboard has no login, and
  `/api/homepage` is unauthenticated by design.
- Restrict it with the Proxmox firewall (CT → Firewall: allow TCP 7842 from your LAN subnet
  only, enable the firewall on the CT and its NIC), or bind to one address
  (`PB_TRACK_BIND=192.0.2.10`).
- For remote access use a VPN (WireGuard/Tailscale), or a reverse proxy **with authentication**
  (e.g. Caddy/nginx basic auth, Authelia). Allow `/api/sync/*` from the desktop's address;
  it is protected by the Bearer token, so use HTTPS if it ever leaves the LAN.

## Upgrading

- Docker: `cd /opt/pb-track && git pull && docker compose up -d --build`
- Native: re-run `install-lxc.sh` (same options). It rebuilds, swaps the binary and restarts;
  data, token and port are kept. Schema migrations are additive and take a `premigrate`
  snapshot in `backups/` first.

Upgrade the desktop agent to the same version so the bundle schema matches.

## Troubleshooting

```sh
pb-track-admin health; echo $?                  # 0 = /api/homepage answered 200
systemctl status pb-track-server
journalctl -u pb-track-server -e                # Docker: docker compose logs -f
curl -s http://127.0.0.1:7842/api/sync/status   # last push, agent last seen, stale flag
curl -s http://127.0.0.1:7842/api/homepage
```

- `status=226/NAMESPACE` in the journal: enable `nesting=1` on the CT, or delete the
  `Protect*`/`PrivateTmp` lines in a drop-in (`systemctl edit pb-track-server`).
- `Permission denied` under `/var/lib/pb-track`: fix ownership (see uid mapping above).
- Sync shows 401: token mismatch between desktop and `/etc/pb-track/env` (or `.env`). 404 means
  the server is not in receive mode.
  After editing the env file: `systemctl restart pb-track-server` / `docker compose up -d`.
- `stale: true`: the desktop agent has not pushed recently: check it with
  `journalctl --user -u pb-track` on the desktop.
