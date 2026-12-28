# Artwork

Icons, covers, banners and logos are taken from local files before anything is downloaded. The browser only ever loads images from pb-track itself.

## Where images come from

For each game and slot the order is:

1. Your own upload or URL.
2. Local files: Steam `appcache/librarycache` (old flat and new per-game layout), Lutris `coverart`/`banners`/`icons`, Heroic's library and image cache, Flatpak icons.
3. Remote sources, only when `[artwork] remote = true`: SteamGridDB (with `steamgriddb_api_key`), Heroic's library art, Steam store art (`steam_cdn`), Roblox thumbnails.

Set `[artwork] remote = false` and nothing is ever downloaded; uploads still work. Every attempt is recorded, and a missing image isn't retried remotely for `retry_days` (default 7) unless forced. `[ui] auto_fetch_art` fetches art in the background.

```toml
[artwork]
remote = true
steam_cdn = true
fetch_genres = true
retry_days = 7
```

## High-resolution art

Each image's size is read from its header; it is marked low-res below 256 px (icons), 600 px wide (covers), 1600 px wide (banners) or 400 px wide (logos).

*Re-pull HQ art* (a game's page, Manage for a selection, Settings for every low-res slot, or `pb-track fetch-media --hq`) replaces missing, low-res or non-SteamGridDB images with the largest SteamGridDB image, matched by Steam appid first, then by name, with NSFW, humor and epilepsy-flagged art filtered out. Without a key it uses Steam's larger store art (`library_600x900_2x.jpg`, `library_hero.jpg`, `logo.png`) for Steam games. A download only replaces an image when it is larger, and never replaces your own upload. The replaced image moves to `~/.cache/pb-track/media/.replaced/` (newest 3 per slot kept); *Restore previous* (`POST /api/artwork/restore`) puts it back.

## Editing art and tags

In Manage or on a game's page you can see each image's size and source, upload an image, give a URL (downloaded by pb-track: http/https only, up to 15 MB, no private or loopback addresses), reset to automatic, or re-pull art for many games at once.

Genres come from Roblox and the Steam store (`fetch_genres`); Minecraft is tagged *Sandbox*. Identified games also get store genres as tags ([identify.md](identify.md)). You can add your own tags.
