# Servers and matches

While a game runs, pb-track looks for the server you are on and records a server session under the game session. The game session stays one continuous session across menus and server hops. Server time is a breakdown and never counts toward totals.

- **Minecraft:** read from the instance's `logs/latest.log` (`Connecting to <host>, <port>`). A server ends on disconnect, on `Stopping!`, or when you open a singleplayer world. Simple Voice Chat lines are ignored. The port is shown only when it is not 25565.
- **Worlds and Realms:** `Preparing level "<name>"` records a singleplayer world. Realms connections are one *Minecraft Realm* entry (the log does not name the realm).
- **Mods and packs:** every 5 minutes while Minecraft runs, the instance folder (the game's working directory) is read for `mods/*.jar`, enabled resource packs in `options.txt`, and the Iris/OptiFine shader pack. Only names are stored, per session.
- **Source and GoldSrc games** (TF2, CS, HL2 mods…): start them with `-condebug` so they write `console.log`; pb-track reads `Connected to <ip>:<port>` and `Map: <map>`. A `+connect <ip>` launch option is also used as a hint.
- **Other games:** from the game's own UDP/TCP connections (`/proc/<pid>/net`, filtered to the game's sockets). Loopback, LAN broadcast, multicast, DNS (53), HTTP/HTTPS (80/443) and a few other service ports are ignored. A connection must stay up for `min_secs` (default 20) to count. Games that only use unconnected UDP sockets are not seen.
- **Names:** reverse DNS, plus a Source query (A2S_INFO) to the server you are on for Steam games. Minecraft servers get one server-list ping per session (3 s timeout) for their MOTD. `resolve_names = false` turns all of this off.
- **Opt out** per game with the *Track servers* toggle on its page, or entirely in Settings → Servers and matches. Roblox keeps its own per-experience tracking.

```toml
[servers]
track_servers = true
socket_detection = true
min_secs = 20
resolve_names = true
ignore = []        # game keys or names, globs allowed, e.g. "native:minecraft"
ignore_ports = []  # extra ports to ignore
```
