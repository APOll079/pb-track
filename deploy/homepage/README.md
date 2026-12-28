# Homepage (gethomepage.dev) widget

pb-track serves `GET /api/homepage`: a small flat JSON summary for Homepage's
[`customapi`](https://gethomepage.dev/widgets/services/customapi/) widget.

```json
{"status":"Playing","game":"Example Game","playing_for":"1h 12m","today":"2h 5m",
 "week":"9h","streak_days":4,"sessions_today":2,"top_today":"Example Game","updated_label":"3 s ago", ...}
```

Fields: `status` (`Playing` | `Idle` | `Offline`), `game` (null when idle), `playing_for`,
`today`, `week`, `streak_days`, `sessions_today`, `top_today`, `updated_label`, plus raw
seconds (`playing_for_secs`, `today_secs`, `week_secs`), `url` and `links.{dashboard,stats,sessions}`.

## Setup

1. Merge [services.yaml](services.yaml) into Homepage's `config/services.yaml` and
   [bookmarks.yaml](bookmarks.yaml) into `config/bookmarks.yaml`.
2. Replace `pb-track.lan` with the server's LAN name or IP. Port 7842 is the default
   (`PB_TRACK_PORT`).
3. The URL is fetched by the Homepage **server** (not your browser), so it must resolve and be
   reachable from the Homepage container. Test from there:
   `curl -s http://pb-track.lan:7842/api/homepage`.

To show seconds-based values with Homepage's own formatting, map `today_secs` with
`format: duration` instead of `today`. Add `sessions_today` or `top_today` the same way.

## Security

`/api/homepage` is read-only and unauthenticated by design (Homepage cannot send the sync
token), and it reveals what you are playing. Keep pb-track LAN-only, or behind a reverse proxy
with authentication; never expose it to the internet directly.
