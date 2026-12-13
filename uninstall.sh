#!/usr/bin/env bash
# Stop and remove pb-track. Your database and config are kept unless you pass --purge.
set -euo pipefail
systemctl --user disable --now pb-track.service 2>/dev/null || true
rm -f "$HOME/.config/systemd/user/pb-track.service" "$HOME/.local/bin/pb-track"
systemctl --user daemon-reload
if [[ "${1:-}" == "--purge" ]]; then
    rm -rf "$HOME/.local/share/pb-track" "$HOME/.config/pb-track" "${XDG_CACHE_HOME:-$HOME/.cache}/pb-track"
    echo "Removed pb-track, its database (and backups), config, baseline.json and artwork cache."
else
    echo "Removed pb-track. Data kept in ~/.local/share/pb-track and ~/.config/pb-track (use --purge to delete)."
fi
