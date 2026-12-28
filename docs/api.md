# HTTP API

JSON on loopback (or the LAN in server mode). Requests that change data must send the header `X-PB-Track: 1`. In receive mode they are refused with `403 {"read_only": true}`, except `/api/db/verify` and `/api/db/backup`.

## Read

- `GET /api/live`, `/api/theme`, `/api/summary`, `/api/platforms`, `/api/platform/:id`, `/api/manage`, `/api/insights`
- `GET /api/games`, `/api/games/:id` (includes `servers`, `store`, `links`, `links_custom`, `env` and `split`), `/api/games/:id/perf` (lifetime stats, groups by driver/runtime, and the baseline-vs-recent `delta`)
- `GET /api/sessions`, `/api/sessions/:id/telemetry` (`?mode=unfiltered` for every MangoHud row). Sessions, session telemetry and the JSON export include their server sessions.
- `GET /api/stats?launcher=&days=`, `/api/tags`, `/api/homepage`
- `GET /api/artwork/:id`, `/api/artwork/status`, `/media/:file`
- `GET /api/ops`, `/api/rules`, `/api/db/status`, `/api/sync/status`
- `GET /api/settings`, `/api/settings/status`, `/api/settings/export`
- `GET /api/export.json`, `/api/export.csv`, `/api/bundle/export?media=1`

## Write

- Live: `POST /api/live/fps` (`{"fps": 144}`)
- Games: `POST /api/games/alias`, `/api/games/ignore`, `/api/games/merge`, `/api/games/servers` (`{"id": …, "track": false}`), `/api/games/:id/media`, `/api/games/:id/links` (`{"links": [{"label", "url"}]}`), `/api/games/tags`
- Sessions: `POST /api/sessions/:id/split`, `DELETE /api/sessions/:id`
- Artwork: `POST /api/media/refresh`, `/api/artwork/refresh` (`{"ids", "force", "hq", "kinds"}`), `/api/artwork/url`, `/api/artwork/reset`, `/api/artwork/restore` (`{"id", "kind"}`)
- Bulk and undo: `POST /api/bulk`, `/api/sessions/bulk` (both accept `"preview": true`), `/api/ops/:id/undo`
- Rules: `POST /api/rules`, `/api/rules/:id`, `/api/rules/apply`, `DELETE /api/rules/:id`
- Database: `POST /api/db/verify`, `/api/db/backup`
- Bundles: `POST /api/bundle/import?dry_run=&mode=replace|merge&config=&media=&force=`
- Sync (token-authenticated): `POST /api/sync/push`, `/api/sync/live`

## Identification

- `POST /api/games/:id/ident` with `{"steam_appid": 620 | "620" | "https://store.steampowered.com/app/620/" | null}` (null = "Not on Steam"), or `{"clear": true}` to go back to automatic. Returns `{"ok", "op_id", "ident"}`; undo with `/api/ops/:id/undo`. 400 for a bad appid or a game whose launcher already gives the appid (Roblox, Minecraft, Steam).
- `POST /api/identify` with `{"ids": [...] | null, "force": false}` (null = all games). Runs in the background; `note` explains when remote lookups are off.
- `GET /api/games/:id` adds `ident`, `ident_state`, `identifiable`, `about` (description, developers, publishers, release date, genres, website) and `store_link`. `/api/manage` rows add `identified`, `ident_state` (`known`, `matched`, `manual`, `missed`, `none`) and `ident_appid`.
- On a read-only (sync receive) server both write routes return 403.

## Settings

`PATCH` (or `POST`) `/api/settings` with a partial object, e.g. `{"polling": {"poll_interval_ms": 500}, "metrics": {"vram": false}}`. All-or-nothing: if any value is invalid, nothing is saved and the error says why. Also `POST /api/settings/reset`, `/api/settings/mangohud/apply`, `/api/settings/mangohud/ingest` and `/api/settings/stores/import`.
