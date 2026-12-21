# procscope

`procscope` is a low-overhead Linux profiler for desktop applications in development (Tauri/WebKitGTK, Electron, Godot, native binaries). It records the resource usage of an application's **whole process tree** (RAM RSS/PSS, CPU %, GPU/VRAM, threads, open file descriptors), detects spikes and leaks, correlates them with the application's `stdout`/`stderr` logs, and ships an embedded local web dashboard to explore sessions and compare two runs (`Run A vs. Run B`).

**Status: early development.** The Cargo workspace and the collector core foundation (read-only `/proc` readers, process tree discovery and the `GpuCollector` trait) are implemented. The remaining MVP is planned and implemented through `herdr-orq`.

## Features (MVP)

- `procscope run [--tag <label>] [--interval 250ms] -- <command> [args...]`: launches the target in its own process group and follows its whole process tree, capturing `stdout`/`stderr` with timestamps and auto-detecting `git branch` and `git commit`.
- `procscope attach --pid <pid> | --name <proc> [--tag <label>] [--interval 250ms]`: attaches to an already running application and follows its process tree.
- `procscope mark "<text>"`: injects a manual marker into a live run over a local Unix socket.
- `procscope diff <runA> <runB>`: terminal summary with `p50`, `p95`, `max` and delta % for RAM, CPU and GPU/VRAM, plus detected peaks.
- `procscope ui [--port 4747]`: embedded local web dashboard (session list, synchronized charts, clickable anomaly markers with logs, `Run A vs. Run B` comparator).
- Deterministic anomaly detection: spikes (RAM/CPU/GPU with a +/-3 s log window), suspected memory leaks (slope in MB/min after an initial warmup) and file descriptor / thread leaks.

## Architecture

- Single Rust binary with `axum` + `rust-embed` and SQLite in WAL mode with batched flushes (~1 s).
- Process tree: `setpgid` on launch plus recursive PPID scan in `/proc` to catch re-parented subprocesses.
- GPU/VRAM behind a `GpuCollector` interface: NVIDIA via NVML loaded with `dlopen` (`libnvidia-ml.so.1`, `nvml-wrapper`), fallback for AMD (`amdgpu`) via DRM `fdinfo` and `/sys/class/drm/card*/device/`; degrades cleanly when no supported GPU is found.
- Dashboard: Vite + TypeScript + uPlot, built as static assets and embedded in the binary.
- Storage: `~/.local/share/procscope/sessions.db`.

## Requirements

- Linux with `/proc`
- Rust toolchain
- Node.js and `pnpm` (to build the dashboard)
- Optional: NVIDIA driver with NVML, or an AMD `amdgpu` GPU

## Build

```sh
# Build the workspace and run the deterministic test suite
cargo build --workspace
cargo test --workspace

# Show CLI help
cargo run -p procscope-cli -- --help
```

Workspace layout:

- `crates/procscope-core`: read-only `/proc` readers, process tree discovery, the `GpuCollector` trait and the deterministic anomaly engine today; storage and diff statistics are documented stubs planned for later phases.
- `crates/procscope-cli`: the `procscope` binary (subcommands are added in later phases).
- `ui/`: Vite + TypeScript + uPlot dashboard (later phase).

## Phases

1. Collector core: process tree discovery, CPU/RAM/threads/FD sampling, SQLite storage, `run` and `attach`.
2. GPU/VRAM adapters, log capture, anomaly detection, `mark`, `diff`.
3. Local web dashboard (`ui`) with synchronized charts and the `Run A vs. Run B` comparator, embedded in the binary.

## Plan

See [docs/plan.md](docs/plan.md) for the technical plan, metrics, phases, risks and confirmed decisions.

## Sources

- proc(5): https://man7.org/linux/man-pages/man5/proc.5.html
- NVML: https://docs.nvidia.com/deploy/nvml-api/index.html
- DRM client usage stats (fdinfo): https://docs.kernel.org/gpu/drm-usage-stats.html
