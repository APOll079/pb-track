# Game identification and store descriptions

## Automatic matching

Games with no Steam appid from their launcher (Wine executables; Epic, Heroic, Ubisoft, EA, Battle.net and GOG games; unknown launchers) are matched to a Steam app by name. Installed Steam appmanifests are checked first; then, only with `[artwork] remote = true`, the Steam store search. Only confident matches are accepted:

- the same title once case, punctuation and ™/® are ignored, or
- the same title once "(2016)"-style years, a leading "The" and edition names (GOTY, Definitive, Deluxe, Remastered, …) are dropped, or
- a near-identical title (≥ 92 % similar, at least 8 characters, the same numbers, so "Dark Souls II" never matches "III").

It never guesses on generic or executable-like names ("game", "launcher", "…-Win64-Shipping") or when more than one app fits. Ignored, hidden and helper processes are skipped. Misses are recorded and retried after `[artwork] retry_days`. An identified game gets the Steam store page and community links (not "Play on Steam"), plus Steam and SteamGridDB artwork.

The daemon runs the pass with its artwork refresh (`[ui] auto_fetch_art`). You can also run it from Settings → Artwork (*Identify games now*), from Manage (the *Unidentified* filter and the *Identify* bulk action), or from the CLI:

```
pb-track identify [--force] [--only ID]...
```

It prints each match ("Name (id) -> Steam name (Steam app N, installed Steam app | Steam store search)") and each miss, then fetches artwork for newly matched games. `--force` re-checks automatic matches and recent misses and fetches descriptions again; manual choices stay. `--only` (repeatable, e.g. `wine:witcher3.exe`) limits it to some games.

## Manual choice

On the game page, *Change* takes a Steam appid or store URL, or *Not on Steam*. The automatic pass never overrides a manual choice. The change is logged and can be undone from Manage → Recent operations.

## Descriptions and store button

For games with a Steam appid (from the launcher or from identification), Steam's appdetails is fetched once: short description (plain text, ≤ 600 characters), developers, publishers, release date, genres and website. Roblox experiences get their description from the Roblox games API. Steam genres become tags (source "store"); a user tag with the same name (any case) wins. If Steam has nothing for an app, that is retried after `retry_days`.

The game page shows the description and one store button: the Steam store page, else the Roblox page, else a store search (Epic, GOG, Ubisoft, EA, Battle.net or Steam).

## Network use

Every request comes from the daemon or web process, in the background: about one request per second, at most 25 store searches and 25 descriptions per pass. The dashboard page itself makes no external requests. With `[artwork] remote = false`, only installed Steam apps are matched and no descriptions are fetched.

API routes: see [api.md](api.md#identification).
