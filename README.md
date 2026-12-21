# procscope

`procscope` is a low-overhead Linux profiler for desktop applications in development (Tauri/WebKitGTK, Electron, Godot, native binaries). It records the resource usage of an application's **whole process tree** (RAM RSS/PSS, CPU %, GPU/VRAM, threads, open file descriptors), detects spikes and leaks, correlates them with the application's `stdout`/`stderr` logs, and ships an embedded local web dashboard to explore sessions and compare two runs (`Run A vs. Run B`).

**Status: early development.** The collector core (`/proc` readers, process tree discovery, SQLite storage, the deterministic anomaly engine, GPU backends and diff statistics), the `run`/`attach`/`mark`/`diff`/`export` CLI and the embedded `ui` dashboard are implemented, including timestamped `stdout`/`stderr` capture, git detection and the local Unix-socket control channel.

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

- `crates/procscope-core`: read-only `/proc` readers, process tree discovery, the `GpuCollector` trait (NVML and AMD backends), SQLite storage, the deterministic anomaly engine and reusable diff statistics.
- `crates/procscope-cli`: the `procscope` binary (`run`, `attach`, `mark`, `diff` and `export`).
- `ui/`: Vite + TypeScript + uPlot dashboard.

## Usage

`--db <path>` is a global option selecting the SQLite database. When omitted, `procscope` uses `~/.local/share/procscope/sessions.db`.

### Record a run

```sh
procscope run [--tag <label>] [--interval 250ms] [--db <path>] -- <command> [args...]
```

`run` launches the target in its own process group (`setpgid`), samples its whole process tree (GPU/VRAM through the detected backend, or `null` without a supported GPU), records `stdout`/`stderr` lines with a relative timestamp and stream while passing them through to the terminal, and exits with the target's exit code. When the run finishes, the deterministic anomaly engine analyzes the persisted series and logs, stores any spike/leak events and writes the run maxima and alert count into `runs.summary`. The sampling interval defaults to `250ms` and accepts values between `200ms` and `500ms` (parsed with `humantime`, for example `250ms` or `0.25s`). The git branch and commit are read from the repository containing the current directory and stored as `null` outside a repository.

```sh
procscope run --tag baseline --interval 250ms -- sh -c 'echo hello'
```

### Attach to a running process

```sh
procscope attach --pid <pid> [--tag <label>] [--interval 250ms] [--db <path>]
procscope attach --name <proc> [--tag <label>] [--interval 250ms] [--db <path>]
```

`attach` follows an existing process tree until its root process exits, runs the same GPU sampling and end-of-run anomaly analysis as `run`, and serves the same local control socket for marks. `--name` matches `/proc/<pid>/comm` or a `cmdline` argument/basename; if several processes match, they resolve to their shared matching root when one exists, otherwise the error lists the candidates. Attach mode does not capture `stdout`/`stderr` logs because the target was not launched with pipes owned by `procscope`.

### Inject a manual mark

```sh
procscope mark "opened inventory screen"
procscope mark "filter applied" --run 42 --db /tmp/procscope-test.db
```

While a `run` or `attach` session is live, it listens on a local Unix socket at `$XDG_RUNTIME_DIR/procscope/<run_id>-<db_id>.sock`, where `db_id` is a stable hash of the canonical SQLite `--db` path (falling back to `std::env::temp_dir()/procscope-<uid>/` when `XDG_RUNTIME_DIR` is unset). The database identifier keeps concurrent sessions on different `--db` files from colliding even when both databases assign run id `1`. The runtime directory is created as a real `0700` directory owned by the current uid (symlinked or foreign-owned paths are rejected), and the socket plus current links are removed when the session exits, including on Ctrl-C; an existing live socket is never overwritten.

The runtime directory also publishes `current.sock` (newest live run globally) and `current-<db_id>.sock` (newest live run for that database). `procscope mark` resolves the same `--db`, sends one JSON line (`{"type":"mark","text":"..."}`) to the per-database current socket or to `--run <id>` when given, and prints the recorded relative time. The server replies `{"ok":true,"t_ms":...}` and stores an event of kind `mark` at that timestamp; with no live run the command exits non-zero with a clear `no live run` error.

```sh
# Terminal 1: profile an app
procscope run --tag baseline -- sh -c 'sleep 5'

# Terminal 2: mark an interaction while it is live
procscope mark "opened inventory screen"
```

### Compare two runs

```sh
procscope diff <runA> <runB> [--db <path>]
```

`diff` prints an aligned comparison table for RAM RSS/PSS, CPU %, GPU %, VRAM and peak count with `p50`, `p95`, `max` statistics for both runs and the percentage delta `(B - A) / A * 100` (shown as `n/a` when the baseline is zero or missing). Byte values are formatted in MB, percentages with `%`, and GPU/VRAM cells show `n/a` when no supported GPU recorded data. A final section lists the number of detected peaks per alert kind (`spike_ram`, `spike_cpu`, `spike_gpu`, `memory_leak`, `fd_leak`, `thread_leak`) in both runs.

```sh
procscope diff 1 2
procscope diff 1 2 --db /tmp/procscope-test.db
```

### Export a run

```sh
procscope export <run_id> [--out file.json] [--db <path>]
```

Writes the complete run document (metadata, processes, samples, process samples, events and logs) as JSON to stdout, or to `--out` when given.

## Phases

1. Collector core: process tree discovery, CPU/RAM/threads/FD sampling, SQLite storage, `run`, `attach`, `export`, timestamped log capture and git detection.
2. GPU/VRAM adapters, anomaly detection, `mark`, `diff`.
3. Local web dashboard (`ui`) with synchronized charts and the `Run A vs. Run B` comparator, embedded in the binary.

## Plan

See [docs/plan.md](docs/plan.md) for the technical plan, metrics, phases, risks and confirmed decisions.

## Sources

- proc(5): https://man7.org/linux/man-pages/man5/proc.5.html
- NVML: https://docs.nvidia.com/deploy/nvml-api/index.html
- DRM client usage stats (fdinfo): https://docs.kernel.org/gpu/drm-usage-stats.html
- humantime: https://docs.rs/humantime/
- clap: https://docs.rs/clap/
- gitrepository-layout: https://git-scm.com/docs/gitrepository-layout
- setpgid(2): https://man7.org/linux/man-pages/man2/setpgid.2.html
- unix(7) local sockets: https://man7.org/linux/man-pages/man7/unix.7.html
- XDG Base Directory: https://specifications.freedesktop.org/basedir-spec/latest/
