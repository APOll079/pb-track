# What is tracked and how time is counted

## Detected games

- **Roblox via Sober** (`org.vinegarhq.Sober`): every experience you join. Several place ids can be grouped into one game (see the [baseline file](configuration.md#baseline-file)).
- **Other launchers:** Steam (native and Proton), Wine/Proton, Epic (EGL inside a Wine prefix, Heroic, Legendary), GOG via Heroic, Lutris, Flatpak, and native Linux games. Each source can be switched off under `[sources]` or in Settings. Steam is off by default (`exclude_steam = true`).
- **The game, not its launcher.** Bootstrappers and anti-cheat or crash stubs (`FortniteLauncher.exe`, `FortniteBootstrapper.exe`, `*_EAC.exe`, `*_EAC_EOS.exe`, `*_BE.exe`, `CrashReportClient.exe`, `UnityCrashHandler*.exe`) are never treated as the game and never sampled while the real binary runs. Sessions that earlier versions recorded against a stub are moved to the real game on upgrade, keeping all playtime.
- **Minecraft** from any launcher: a Java process running a Minecraft client (vanilla, Fabric, Quilt, Forge/NeoForge) is one game, tagged with Modrinth or Prism Launcher when started by them. Helper JVMs (Crash Assistant, Prism's Java check) and dedicated servers are ignored. Only the program name is stored: Minecraft launchers pass your access token on the command line, so arguments are never stored, logged or printed.

`pb-track doctor` shows what the detector sees.

## How time is counted

- **Every open minute counts.** There is no idle detection.
- **Polling:** running games are checked every `[daemon] poll_interval_ms` (default 1000).
- **Rejoins:** leaving and rejoining the same game within `hop_merge_secs` (default 90) continues the session.
- **Roblox experiences:** leaving an experience (back to Sober's menu) or joining another place closes the experience session at once; the dashboard then shows *in the Sober menu* with its own timer. Rejoining the same canonical experience (any of its grouped places) within `hop_merge_secs` continues its session, but only if no other experience was played in between. Each experience gets its own live telemetry and its own slice of Sober's MangoHud log.
- **Crashes:** a heartbeat is written every 30 s. After a crash, sessions close at their last heartbeat.
- **Suspend:** wall clock is compared with the monotonic clock, so suspended time is never counted.
- **Midnight:** sessions stay whole in the log (for example "23:40 to 01:15 on December 12–13"). For daily totals, streaks, clock and weekday charts and the heatmap they are split at local midnight in `timezone` (default `Europe/Stockholm`).
- **Short sessions** under `min_session_secs` (default 10) are discarded.
- **Baseline hours** count toward totals only; see [configuration.md](configuration.md#baseline-file).
