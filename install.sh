#!/usr/bin/env bash
# Build pb-track, install it to ~/.local/bin, (re)start the systemd user service,
# then run the one-time setup steps. Safe to re-run: every step is idempotent.
set -euo pipefail
cd "$(dirname "$0")"
BIN="$HOME/.local/bin/pb-track"

if ! command -v cargo >/dev/null; then
    echo "cargo not found. On CachyOS/Arch:  sudo pacman -S --needed rust   (or install rustup)" >&2
    exit 1
fi

echo ":: Building release binary"
cargo build --release --locked 2>/dev/null || cargo build --release

echo ":: Installing to $BIN"
mkdir -p "$HOME/.local/bin"
# Replace atomically so a running daemon's binary isn't overwritten in place.
install -m 755 target/release/pb-track "$BIN.new"
mv -f "$BIN.new" "$BIN"

echo ":: Installing systemd user service"
mkdir -p "$HOME/.config/systemd/user"
install -m 644 systemd/pb-track.service "$HOME/.config/systemd/user/pb-track.service"
systemctl --user daemon-reload
systemctl --user enable pb-track.service >/dev/null
systemctl --user restart pb-track.service
sleep 2

case ":$PATH:" in *":$HOME/.local/bin:"*) ;; *)
    echo "!! ~/.local/bin is not on your PATH; add it to your shell config." ;;
esac

if [[ "${1:-}" != "--no-setup" ]]; then
    BASELINE="${XDG_CONFIG_HOME:-$HOME/.config}/pb-track/baseline.json"
    echo
    echo ":: Playtime baseline ($BASELINE)"
    if [[ ! -f "$BASELINE" ]]; then
        # Keep a baseline that an earlier version already imported.
        "$BIN" export-baseline || true
    fi
    "$BIN" import-baseline
    echo
    echo ":: Backfilling past Roblox sessions from Sober logs"
    "$BIN" backfill
    echo
    echo ":: Fetching artwork"
    "$BIN" fetch-media
    echo
    echo ":: Idempotency check (a second run must not add anything)"
    "$BIN" import-baseline | tail -n 1
    "$BIN" backfill | tail -n 1
fi

echo
"$BIN" status
echo
"$BIN" stats -n 5 | tail -n 3
echo
echo "Dashboard: http://127.0.0.1:$(grep -E '^\s*port\s*=' "$HOME/.config/pb-track/config.toml" 2>/dev/null | head -1 | grep -oE '[0-9]+' || echo 7842)   (or run: pb-track web)"
echo "Logs:      journalctl --user -u pb-track -f"
