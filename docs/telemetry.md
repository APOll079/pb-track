# Telemetry, MangoHud and FPS

While you play, pb-track records live and session FPS (average, median, p99 "high", 1% and 0.1% lows), frame time, CPU and GPU load, clocks, temperatures and power, game RAM, system RAM and VRAM. MangoHud's log is used first. Without it, values come from `/proc`, hwmon, RAPL, amdgpu sysfs, or NVML (`libnvidia-ml.so.1`, loaded at runtime; `[telemetry] gpu_index` picks the GPU). Each session is tagged with the GPU driver, kernel and Proton/Wine runtime, so a game's page can compare performance across driver or Proton updates.

## Storage

Samples are taken every `[telemetry] sample_secs` (default 2) and stored as 5 s buckets, or 30 s buckets after the first two hours of a session. A game's average FPS is weighted by how long FPS was measured. `[metrics]` hides individual numbers on the dashboard; data is still recorded.

## MangoHud setup

Press **Apply helper settings** in Settings (it backs up `MangoHud.conf` first), or add this to `~/.config/MangoHud/MangoHud.conf`:

```
output_folder=/home/<you>/mangohud
log_interval=100
autostart_log=1
alpha=0
background_alpha=0
```

Then start games with `mangohud %command%` (Steam), or enable MangoHud in Heroic or Lutris.

- **Live:** the newest log is tailed for the live card. Logs are matched to a game by file name (`<ExeBaseName>_*.csv`).
- **After the session:** once a log has been quiet for a minute it is read in full and stored with its session (checked every `[mangohud] ingest_interval_secs`, default 30). The 1% and 0.1% lows come from MangoHud's `_summary.csv`; a summary low under the loading floor is a loading-screen artefact, so it is replaced by the low computed from the filtered frames.
- **Loading/stall filter** (`filter_loading = true`): drops samples below `min_fps` (10) or above `max_frametime_ms` (250), and trims the first and last `trim_secs` (10) of each log.
- **Cleanup** (`auto_cleanup`, off by default): a CSV is deleted only when its session is stored, the file has not changed since, and it is older than `retention_hours` (at least 24). Logs that never matched a session are never deleted.
- **Minecraft** runs as `java`, so its logs are `java_*.csv`, matched to the Minecraft session running when they were written. When a session has server sessions, each server also gets the FPS of its own slice of the log.

## FPS sources

FPS is never estimated. Without a source it is stored as `NULL` and shown as `—`. Sources, in order:

1. **MangoHud CSV logs**, searched in `[telemetry] mangohud_log_dir` (several dirs separated by `:`), or by default `~/mangohud`, `~/mangohud_logs`, `~/.local/share/MangoHud` and `~/Documents/MangoHud`.
2. **An external feed:** `POST /api/live/fps` with `{"fps": 144}` and the header `X-PB-Track: 1`, or write the number to `$XDG_RUNTIME_DIR/pb-track/fps`.
3. **Frame-time lines in Sober's log**, if Sober writes any.

## Roblox FPS

Sober renders far past its frame cap in menus and loading screens. For Roblox sessions a cap (e.g. 240) is detected from the frames, and averages, median and "high" never count bursts above it. Without a cap, a thin tail of frames faster than 3× the median is ignored. Turn this off with `[mangohud] roblox_fps_clamp = false`. A Sober log must really overlap a session (30 s, or a quarter of a short log) to be matched to it.
