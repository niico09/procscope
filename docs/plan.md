# procscope technical plan

Status: approved for implementation of the MVP (phases 1 to 3).

## Goal

Build a local, low-overhead metrics observer (RAM, CPU, GPU/VRAM) for desktop applications in development (Tauri/WebKitGTK, Electron, Godot, native binaries), made of:

1. A **CLI collector** that launches or attaches to a desktop application, measures its **whole process tree** (RAM RSS/PSS, CPU %, GPU/VRAM, threads, file descriptors), records the session and automatically detects spikes and anomalies, correlating them with the application's logs.
2. A **local web dashboard** to explore each session's charts, see which subprocess and which log triggered each spike, and **compare two runs (`before vs. after`)** to validate optimizations or detect regressions.

## Confirmed decisions

1. **Stack:** Rust + Vite/TypeScript + uPlot. Single binary with `axum` + `rust-embed`.
2. **GPU/VRAM:** direct NVML through `dlopen` (`libnvidia-ml.so.1`, `nvml-wrapper`) for NVIDIA (e.g. RTX 3070), plus a fallback adapter using DRM `fdinfo` + `/sys/class/drm/card*/device/` for AMD (`amdgpu`), both behind a `GpuCollector` interface, degrading cleanly when no supported GPU is present.
3. **Storage:** SQLite in WAL mode with batched flushes (~1 s).
4. **Process tree:** in `run`, launch the target in its own process group (`setpgid`) plus a recursive PPID scan of `/proc` to capture re-parented subprocesses.
5. **Leak detection:** memory leak slope in MB/min excluding an initial warmup of 10-15 s.
6. **Repository:** `niico09/procscope` (public).

## Environment (development machine)

- CachyOS (Linux, Hyprland on Wayland).
- GPUs: NVIDIA GeForce RTX 3070 (driver 620.x, `libnvidia-ml.so.1` available) and an AMD Raphael integrated GPU (`amdgpu`).
- Rust `1.99.0`, Node.js `v26.15.0`, `pnpm`.

Constraints:
- Never install system packages without explicit owner approval.
- Never commit recorded sessions or private local paths (public repository).

## CLI

- `procscope run [--tag <label>] [--interval 250ms] -- <command> [args...]`
  - Launches the target application, follows its PID and all dynamic child processes, and captures `stdout`/`stderr` with timestamps to correlate logs with usage spikes.
  - Auto-detects `git branch` and `git commit` when run inside a repository.
- `procscope attach --pid <pid> | --name <proc> [--tag <label>] [--interval 250ms]`
  - Attaches to an already running application and follows its whole process tree.
- `procscope ui [--port 4747]`
  - Starts the local web dashboard (assets embedded in the binary) to inspect sessions and compare runs.
- `procscope diff <runA> <runB>`
  - Quick terminal summary with deltas (`p50`, `p95`, `max` of RAM, CPU, GPU/VRAM and detected peaks).
- `procscope mark "<text>"`
  - Injects a manual marker into a live run over a local Unix socket (e.g. `"opened inventory screen"`) to show it on the charts.
- Export of any run to JSON.

## Metrics and collection

The collector must introduce the lowest possible overhead (< 1% CPU, minimal memory) and measure the **whole process tree** (essential for Tauri/WebKitGTK, Electron or Godot apps that spawn renderer, GPU and worker processes):

- **Process tree:** dynamic discovery of the root PID and its descendants at each interval (200-500 ms configurable), recording subprocess spawn/exit. In `run`, the target starts in its own process group (`setpgid`); a recursive PPID scan of `/proc` also captures subprocesses re-parented elsewhere. Descendants previously seen in the tree stay tracked while alive.
- **CPU:** total % of the tree and per-subprocess breakdown (`/proc/<pid>/stat` deltas relative to system ticks).
- **RAM:**
  - **RSS** and **PSS** (`/proc/<pid>/smaps_rollup` to avoid double counting shared memory between WebKit/Chromium processes).
  - Optional virtual memory / swap.
- **GPU and VRAM:** GPU utilization (%) and VRAM used by the process tree.
  - NVIDIA: NVML loaded dynamically with `dlopen` of `libnvidia-ml.so.1` (per-process memory and utilization), without linking NVML at build time.
  - AMD (`amdgpu`): DRM `fdinfo` of `/proc/<pid>/fdinfo/*` (e.g. `drm-memory-vram`, `drm-engine-*` deltas) and `/sys/class/drm/card*/device/` for device-level values.
  - `GpuCollector` trait selects the available backend(s) and reports GPU metrics as unavailable when none is supported.
- **Process health:** thread count and open file descriptors (`/proc/<pid>/fd`) to catch FD or thread leaks.

## Automatic spike and anomaly detection

At the end of each run (and optionally live), a deterministic engine analyzes the time series and labels events:

- **Spikes** of RAM, CPU or GPU: abrupt jumps relative to a moving window or above configurable thresholds, recording the exact timestamp, the responsible subprocess and the `stdout`/`stderr` log window of +/-3 seconds.
- **Suspected memory leak:** sustained growth trend of PSS/RSS across the session without returning to baseline, measured as slope in MB/min after excluding the initial warmup of 10-15 s.
- **File descriptor / thread leak:** monotonic growth of open FDs or threads.
- **Manual marks:** markers injected with `procscope mark` are stored as events.

## Persistence

- Local storage: SQLite at `~/.local/share/procscope/sessions.db`, WAL mode, batched flushes about every 1 s.
- Tables: `runs` (command, tag, interval, git branch/commit, start/end, summary), `samples` (tree totals per tick), `process_samples` (per-subprocess metrics), `events` (spikes, leaks, manual marks) and `logs` (timestamped `stdout`/`stderr`).
- JSON export of any run.

## Local web dashboard

Vite + TypeScript + uPlot, served by `procscope ui [--port 4747]` from assets embedded in the binary with `rust-embed`, bound to localhost.

- **Session list:** filterable by app, tag, branch/commit and date, with summary cards (`max RAM`, `max CPU`, `max GPU`, alerts).
- **Session detail view:**
  - Synchronized time-series charts (RAM RSS/PSS, CPU %, GPU/VRAM) with a toggle between total and per-subprocess breakdown.
  - Clickable markers on each spike/anomaly/manual mark that highlight the responsible subprocess and show the exact logs of that instant.
  - Filterable lists of events, subprocesses and logs.
- **`Run A vs. Run B` comparator:**
  - Overlay of curves aligned by relative time (`t=0`) and a comparison table of `p50`, `p95`, `max` and percentage delta to verify improvements or regressions after a code change.

## Proposed layout

```
procscope/
  Cargo.toml                # workspace (or single crate) for the Rust binary
  crates/procscope-core/    # /proc sampling, process tree, GpuCollector backends, SQLite, anomaly engine, diff statistics
  crates/procscope-cli/     # procscope binary: run, attach, mark, diff, ui, export; axum server + rust-embed
  ui/                       # Vite + TypeScript + uPlot dashboard
  docs/plan.md
```

The exact layout may be adjusted during implementation as long as the core stays testable without a GPU, without a browser and without real applications.

## Implementation phases

| Phase | Scope | Verification |
| --- | --- | --- |
| 1 | Collector core: Cargo project, `/proc` readers (CPU, RSS/PSS, threads, FDs), process tree discovery (`setpgid` + recursive PPID scan), sampling loop with configurable interval, SQLite schema in WAL mode with batched flush, `procscope run` and `procscope attach`, git branch/commit auto-detection, JSON export | `cargo fmt --all --check`, `cargo clippy --workspace --all-targets`, `cargo test --workspace` pass; a `run` of a small test program that spawns children records samples for the whole tree |
| 2 | GPU/VRAM (`GpuCollector`: NVML `dlopen`, AMD `fdinfo`/sysfs fallback, no-op), timestamped `stdout`/`stderr` capture, deterministic anomaly engine (spikes with +/-3 s log window, memory leak slope after 10-15 s warmup, FD/thread leaks), `procscope mark` over a local Unix socket, `procscope diff <runA> <runB>` (`p50`, `p95`, `max`, delta %) | Tests with synthetic series detect spikes and leaks deterministically; GPU backends degrade cleanly without a GPU; `diff` output verified on two recorded runs |
| 3 | Local web dashboard: `axum` JSON API, `procscope ui [--port 4747]`, Vite + TypeScript + uPlot UI (filterable session list, synchronized charts with total/subprocess toggle, clickable markers with logs, `Run A vs. Run B` comparator aligned at `t=0`), assets embedded with `rust-embed`, build wiring so the binary embeds `ui/dist` | `pnpm --dir ui build` and `pnpm --dir ui test` pass; `cargo test --workspace` passes; `procscope ui` serves the dashboard from the single binary |

## Risks and mitigations

| Risk | Mitigation |
| --- | --- |
| Collector overhead distorts measurements | Read `/proc` directly, no external processes on the sampling path, batch SQLite writes, configurable interval |
| Subprocesses escape the tree (re-parenting, double fork) | Own process group plus recursive PPID scan and tracking of previously seen descendants |
| RSS double counts shared memory in WebKit/Chromium trees | Use PSS from `smaps_rollup` as the primary memory metric |
| NVML missing or version differences | `dlopen` at runtime and clean degradation to unavailable GPU metrics |
| `fdinfo` keys differ across DRM drivers | Parse known `drm-*` keys defensively; treat missing keys as unavailable |
| Permission denied reading other users' `/proc` entries | Profile processes of the same user; skip unreadable entries with a warning |
| False positives in leak/spike detection | Warmup exclusion, configurable thresholds, deterministic tests with synthetic series |
| Public repository leaks private data | Ignore databases, logs and session exports; no private paths in committed files |

## Sources

- proc(5): https://man7.org/linux/man-pages/man5/proc.5.html
- smaps_rollup: https://docs.kernel.org/filesystems/proc.html
- NVML: https://docs.nvidia.com/deploy/nvml-api/index.html
- nvml-wrapper: https://docs.rs/nvml-wrapper/
- DRM client usage stats (fdinfo): https://docs.kernel.org/gpu/drm-usage-stats.html
- SQLite WAL: https://www.sqlite.org/wal.html
- axum: https://docs.rs/axum/
- rust-embed: https://docs.rs/rust-embed/
- uPlot: https://github.com/leeoniya/uPlot
- setpgid(2): https://man7.org/linux/man-pages/man2/setpgid.2.html
