#!/usr/bin/env bash
# Install or upgrade the pb-track server inside a Debian 12 LXC (or VM). Run as root.
# Idempotent: re-run it to upgrade (it rebuilds, reinstalls and restarts).
#
# Options (flags override environment variables):
#   --src URL    PB_TRACK_SRC   git repository   (default: https://github.com/APOll079/pb-track)
#   --ref REF    PB_TRACK_REF   branch/tag/commit (default: the repository's default branch)
#   --bin PATH   PB_TRACK_BIN   prebuilt pb-track binary; skips git, rustup and the build
#   --port N     PB_TRACK_PORT  dashboard port   (default: 7842, or the value already in /etc/pb-track/env)
#   --dry-run                   print what would be done, change nothing
set -euo pipefail

SRC="${PB_TRACK_SRC:-https://github.com/APOll079/pb-track}"
REF="${PB_TRACK_REF:-}"
BIN="${PB_TRACK_BIN:-}"
PORT="${PB_TRACK_PORT:-}"
DRY=0

SVC_USER=pb-track
BUILD_USER=pb-track-build
BUILD_HOME=/var/lib/pb-track-build
STATE=/var/lib/pb-track
ENV_DIR=/etc/pb-track
ENV_FILE=$ENV_DIR/env
UNIT=/etc/systemd/system/pb-track-server.service
ADMIN=/usr/local/sbin/pb-track-admin
TARGET=/usr/local/bin/pb-track

usage() { awk 'NR>1 && /^#/ {sub(/^# ?/, ""); print; next} NR>1 {exit}' "$0"; }
die() { echo "error: $*" >&2; exit 1; }
say() { echo ":: $*"; }

while [[ $# -gt 0 ]]; do
    case "$1" in
        --src) SRC="${2:?--src needs a value}"; shift 2 ;;
        --ref) REF="${2:?--ref needs a value}"; shift 2 ;;
        --bin) BIN="${2:?--bin needs a value}"; shift 2 ;;
        --port) PORT="${2:?--port needs a value}"; shift 2 ;;
        --dry-run) DRY=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) die "unknown option: $1 (see --help)" ;;
    esac
done

[[ -z "$PORT" || "$PORT" =~ ^[0-9]+$ && "$PORT" -ge 1 && "$PORT" -le 65535 ]] || die "invalid port: $PORT"
[[ -z "$BIN" || -f "$BIN" ]] || die "PB_TRACK_BIN not found: $BIN"
if [[ $DRY -eq 0 ]]; then
    [[ $EUID -eq 0 ]] || die "run as root (inside the container)"
    command -v systemctl >/dev/null || die "systemd is required"
fi

# run CMD...: execute, or print it in dry-run mode.
run() {
    if [[ $DRY -eq 1 ]]; then printf '   would run:'; printf ' %q' "$@"; echo; else "$@"; fi
}
# put_file PATH MODE OWNER: write stdin to PATH atomically (only if it changed).
put_file() {
    local path=$1 mode=$2 owner=$3 tmp
    tmp=$(mktemp)
    cat >"$tmp"
    if [[ $DRY -eq 1 ]]; then
        echo "   would write $path ($mode $owner)"
        rm -f "$tmp"; return 0
    fi
    if [[ -f "$path" ]] && cmp -s "$tmp" "$path"; then
        rm -f "$tmp"
    else
        install -m "$mode" -o "${owner%%:*}" -g "${owner##*:}" "$tmp" "$path.new"
        mv -f "$path.new" "$path"
        rm -f "$tmp"
    fi
    chmod "$mode" "$path"; chown "$owner" "$path"
}
gen_token() {
    if command -v openssl >/dev/null; then openssl rand -hex 32
    else head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n'; echo; fi
}

# ---- 1. binary ---------------------------------------------------------------
if [[ -n "$BIN" ]]; then
    say "Using prebuilt binary $BIN"
    NEW_BIN=$BIN
else
    say "Installing build dependencies"
    run apt-get update -qq
    run env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
        build-essential pkg-config git curl ca-certificates

    if ! id -u "$BUILD_USER" >/dev/null 2>&1; then
        say "Creating build user $BUILD_USER"
        run useradd --system --create-home --home-dir "$BUILD_HOME" --shell /bin/bash "$BUILD_USER"
    fi

    say "Building pb-track (${REF:-default branch} of $SRC) as $BUILD_USER"
    # Everything below runs unprivileged; the toolchain lives in $BUILD_HOME/.cargo.
    BUILD_ENV=(HOME="$BUILD_HOME" PATH="$BUILD_HOME/.cargo/bin:/usr/local/bin:/usr/bin:/bin" SRC="$SRC" REF="$REF")
    for v in http_proxy https_proxy no_proxy HTTP_PROXY HTTPS_PROXY NO_PROXY; do
        if [[ -n "${!v:-}" ]]; then BUILD_ENV+=("$v=${!v}"); fi
    done
    # shellcheck disable=SC2016  # expanded by the inner shell
    run runuser -u "$BUILD_USER" -- env -i "${BUILD_ENV[@]}" bash -euo pipefail -c '
        cd "$HOME"
        if ! command -v cargo >/dev/null; then
            curl --proto "=https" --tlsv1.2 -sSf https://sh.rustup.rs \
                | sh -s -- -y --profile minimal --default-toolchain stable --no-modify-path
        fi
        rustup update stable --no-self-update >/dev/null
        if [ -d src/.git ]; then
            git -C src remote set-url origin "$SRC"
            git -C src fetch --quiet --tags --force --prune origin
            git -C src remote set-head origin --auto >/dev/null
        else
            git clone --quiet "$SRC" src
        fi
        cd src
        ref=${REF:-$(git symbolic-ref --short refs/remotes/origin/HEAD | sed "s#^origin/##")}
        if git rev-parse -q --verify "refs/remotes/origin/$ref" >/dev/null; then
            git checkout --quiet --force -B "$ref" "origin/$ref"
        else
            git checkout --quiet --force --detach "$ref"
        fi
        echo "   building $(git describe --tags --always --dirty)"
        cargo build --release --locked
    '
    NEW_BIN=$BUILD_HOME/src/target/release/pb-track
fi

say "Installing $TARGET"
run install -m 0755 "$NEW_BIN" "$TARGET.new"
run mv -f "$TARGET.new" "$TARGET"

# ---- 2. user and directories -------------------------------------------------
if ! id -u "$SVC_USER" >/dev/null 2>&1; then
    say "Creating system user $SVC_USER"
    run useradd --system --user-group --home-dir "$STATE" --no-create-home --shell /usr/sbin/nologin "$SVC_USER"
fi
say "Preparing $STATE/{config,data,cache}"
run install -d -m 0750 -o "$SVC_USER" -g "$SVC_USER" "$STATE" "$STATE/config" "$STATE/data" "$STATE/cache"
run install -d -m 0755 "$ENV_DIR"

# ---- 3. /etc/pb-track/env (secrets; 0600 root) --------------------------------
OLD_TOKEN="" OLD_PORT="" OTHER=""
if [[ -f "$ENV_FILE" ]]; then
    OLD_TOKEN=$(sed -n 's/^PB_TRACK_SYNC_TOKEN=//p' "$ENV_FILE" | tail -n 1)
    OLD_PORT=$(sed -n 's/^PB_TRACK_PORT=//p' "$ENV_FILE" | tail -n 1)
    OTHER=$(grep -vE '^(PB_TRACK_SYNC_TOKEN|PB_TRACK_PORT)=|^#' "$ENV_FILE" || true)
fi
NEW_TOKEN=0
TOKEN=$OLD_TOKEN
if [[ -z "$TOKEN" ]]; then TOKEN=$(gen_token); NEW_TOKEN=1; fi
PORT=${PORT:-${OLD_PORT:-7842}}
umask 077
{
    echo "# pb-track server environment (read by pb-track-server.service and pb-track-admin)."
    echo "# Keep this file 0600. The desktop agent needs the same PB_TRACK_SYNC_TOKEN."
    echo "PB_TRACK_SYNC_TOKEN=$TOKEN"
    echo "PB_TRACK_PORT=$PORT"
    if [[ -n "$OTHER" ]]; then printf '%s\n' "$OTHER"; fi
} | put_file "$ENV_FILE" 0600 root:root
umask 022
unset TOKEN OLD_TOKEN

# ---- 4. systemd unit + admin helper -------------------------------------------
put_file "$UNIT" 0644 root:root <<'EOF'
# pb-track server: dashboard + sync receiver (no process scanning).
# Installed by deploy/proxmox/install-lxc.sh; standalone copy for manual installs:
#   install -m 644 pb-track-server.service /etc/systemd/system/
#   systemctl daemon-reload && systemctl enable --now pb-track-server
# Secrets and overrides (PB_TRACK_SYNC_TOKEN, PB_TRACK_PORT) live in /etc/pb-track/env (0600).
[Unit]
Description=pb-track server (dashboard + sync receiver)
Documentation=https://github.com/APOll079/pb-track
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=pb-track
Group=pb-track
Environment=XDG_CONFIG_HOME=/var/lib/pb-track/config
Environment=XDG_DATA_HOME=/var/lib/pb-track/data
Environment=XDG_CACHE_HOME=/var/lib/pb-track/cache
Environment=XDG_RUNTIME_DIR=/run/pb-track
Environment=HOME=/var/lib/pb-track
Environment=PB_TRACK_BIND=0.0.0.0
Environment=PB_TRACK_SYNC_MODE=receive
EnvironmentFile=-/etc/pb-track/env
RuntimeDirectory=pb-track
RuntimeDirectoryMode=0700
ExecStart=/usr/local/bin/pb-track server
Restart=on-failure
RestartSec=5
UMask=0027

# Hardening
NoNewPrivileges=yes
ProtectSystem=strict
ReadWritePaths=/var/lib/pb-track
ProtectHome=yes
PrivateTmp=yes
RestrictSUIDSGID=yes
LockPersonality=yes

[Install]
WantedBy=multi-user.target
EOF

# pb-track-admin ARGS...: run the CLI as the service user with the service's
# environment, e.g. `pb-track-admin health` or `pb-track-admin bundle import --dry-run FILE`.
put_file "$ADMIN" 0755 root:root <<'EOF'
#!/bin/sh
# Run pb-track as the pb-track user with the server's environment (root only).
set -eu
[ "$(id -u)" -eq 0 ] || { echo "pb-track-admin: run as root" >&2; exit 1; }
set -a
# shellcheck source=/dev/null
. /etc/pb-track/env
set +a
install -d -m 0700 -o pb-track -g pb-track /run/pb-track
exec runuser -u pb-track -- env \
    XDG_CONFIG_HOME=/var/lib/pb-track/config \
    XDG_DATA_HOME=/var/lib/pb-track/data \
    XDG_CACHE_HOME=/var/lib/pb-track/cache \
    XDG_RUNTIME_DIR=/run/pb-track \
    HOME=/var/lib/pb-track \
    PB_TRACK_BIND=0.0.0.0 \
    PB_TRACK_SYNC_MODE=receive \
    /usr/local/bin/pb-track "$@"
EOF

# ---- 5. start -----------------------------------------------------------------
say "Starting pb-track-server.service"
run systemctl daemon-reload
run systemctl enable --quiet pb-track-server.service
run systemctl restart pb-track-server.service

HEALTHY=unknown
if [[ $DRY -eq 0 ]]; then
    HEALTHY=no
    for _ in $(seq 1 15); do
        if "$ADMIN" health >/dev/null 2>&1; then HEALTHY=yes; break; fi
        sleep 1
    done
fi

IP=$(hostname -I 2>/dev/null | awk '{print $1}')
cat <<EOF

pb-track server installed (healthy: $HEALTHY).
  Dashboard:        http://${IP:-<container-ip>}:$PORT/
  Homepage widget:  http://${IP:-<container-ip>}:$PORT/api/homepage
  Data:             $STATE/{config,data,cache}
  Logs:             journalctl -u pb-track-server -f
  CLI as service:   pb-track-admin <command>   (e.g. pb-track-admin health)
EOF
if [[ $NEW_TOKEN -eq 1 ]]; then
    cat <<EOF

A new sync token was generated. Read it once with:
  grep PB_TRACK_SYNC_TOKEN $ENV_FILE
and give it to the desktop agent (deploy/desktop-agent.md). Do not paste it anywhere public.
EOF
fi
cat <<EOF

Next steps:
  1. Optional one-time history import: deploy/migrate.md
  2. Point the desktop agent at http://${IP:-<container-ip>}:$PORT  (deploy/desktop-agent.md)
  3. Keep this LAN-only; never port-forward it to the internet.
EOF
