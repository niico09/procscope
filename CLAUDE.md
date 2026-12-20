# CLAUDE.md

Conventions for the `procscope` repository.

## Project

`procscope` is a low-overhead Linux profiler for desktop applications in development. It follows the whole process tree of a target application (RAM RSS/PSS, CPU %, GPU/VRAM, threads, file descriptors), detects spikes and leaks, correlates them with logs, and serves an embedded local web dashboard with a `Run A vs. Run B` comparator. See `README.md` and `docs/plan.md`.

## Architecture

- Single Rust binary (Cargo workspace is fine) built from:
  - Collector core: process tree discovery (`setpgid` on launch + recursive PPID scan of `/proc`), sampling of `/proc/<pid>/stat`, `/proc/<pid>/smaps_rollup`, `/proc/<pid>/fd`, threads, and spawn/exit tracking.
  - `GpuCollector` trait with an NVIDIA NVML backend (dynamic `dlopen` of `libnvidia-ml.so.1`, e.g. via `nvml-wrapper`), an AMD `amdgpu` backend (DRM `fdinfo` + `/sys/class/drm/card*/device/`), and a no-op backend when no supported GPU exists.
  - Persistence: SQLite in WAL mode with batched flushes (~1 s); tables for `runs`, `samples`, `process_samples`, `events`, `logs`.
  - Anomaly engine: deterministic spike, memory leak and FD/thread leak detection.
  - CLI: `run`, `attach`, `mark`, `diff`, `ui`, export.
  - HTTP server: `axum` serving a JSON API and the embedded dashboard (`rust-embed`).
- `ui/`: Vite + TypeScript + uPlot dashboard. Built static assets are embedded in the binary.

## Rules

- Keep the collector overhead low (target < 1% CPU, minimal memory). Avoid spawning external processes such as `nvidia-smi` on the sampling path.
- Never kill, signal or modify the profiled application beyond launching it in `run`; reading `/proc` must be read-only.
- Tests must be deterministic and use temporary directories and temporary databases (never the real `~/.local/share`). GPU tests must not require a GPU.
- The UI test suite must run headless.
- Never install system packages (`pacman`, `yay`, `sudo`) without explicit approval from the owner.

## Documentation

- Every Markdown (`.md`) file must be written in English.
- Cite sources (links, docs, files) at the end of documentation and in PR descriptions.

## Data and privacy (public repository)

- This repository is public. Never commit client names, confidential third-party data, recorded sessions, secrets or `.env` files.
- Never include private local paths in committed files.

## Checks

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets
cargo test --workspace
pnpm --dir ui install
pnpm --dir ui build
pnpm --dir ui test
```
