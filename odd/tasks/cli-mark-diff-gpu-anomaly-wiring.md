# Phase 2c: mark, diff, statistics, GPU and anomaly wiring

Track the focused port onto `origin/main` and the round-2 findings; the final implementation remains uncommitted in the working tree.

## Specs

- S1 — "`stats` module of `procscope-core`: `percentile` (deterministic linear interpolation, documented), `SeriesStats { p50, p95, max }` and `compare_runs(a: &Series, b: &Series, peaks_a, peaks_b) -> Vec<StatRow>` for rss, pss, cpu, gpu, vram and peak_count, with `delta_pct = (b-a)/a*100` (None when a is 0 or None). It is reused by the `diff` command and by the `/api/compare` endpoint."
- S2 — "GPU wiring: the sampler uses `detect_gpu_collector()` and fills gpu_pct/vram_bytes per process and totals. Without a GPU the values stay null."
- S3 — "Anomaly wiring: when a run or attach finishes, load the series and logs from the store, run the engine and persist the events (`insert_events`). Update `runs.summary` with the maxima and alert_count."
- S4 — "Control socket in `run` and `attach`: a Unix socket listener at the path of the contract (`$XDG_RUNTIME_DIR/procscope/<run_id>.sock` with a fallback, plus `current.sock`). It accepts `{"type":"mark","text":...}` and records an event of kind `mark` with the current t_ms. It cleans up the socket on exit (including Ctrl-C). Directory permissions are 0700."
- S5 — "`procscope mark "<text>" [--run <id>]`: connects to the socket of the given run or to `current.sock`, and reports a clear error if there is no live run."
- S6 — "`procscope diff <runA> <runB> [--db]`: an aligned table on the terminal (metric, p50/p95/max of A and B, delta %, with readable units MB/%) plus the number of detected peaks per kind. Without a GPU the GPU rows show `n/a`."
- S7 — "The README documents mark and diff with examples, and Sources at the end."

## Tasks

- T1 | S1 | `crates/procscope-core/src/{model,stats}.rs`, `crates/procscope-core/tests/diff_stats.rs` | working tree
- T2 | S2, review GPU findings | `crates/procscope-core/src/gpu/`, `crates/procscope-cli/src/sampler.rs` | working tree
- T3 | S3 | `crates/procscope-core/src/{anomaly,store}.rs`, `crates/procscope-cli/src/analysis.rs` | working tree
- T4 | S4, socket findings | `crates/procscope-cli/src/{control.rs,control/}`, `crates/procscope-cli/src/session.rs` | working tree
- T5 | S5, default-path finding | `crates/procscope-cli/src/{main,mark,storage}.rs`, `crates/procscope-core/src/store.rs` | working tree
- T6 | S6, diff findings | `crates/procscope-cli/src/diff.rs` | working tree
- T7 | S2–S4, session findings | `crates/procscope-cli/src/{run,attach,sampler,session}.rs` | working tree
- T8 | S7 | `README.md` | working tree
- T9 | Tests and deterministic-test finding | `crates/procscope-cli/tests/cli.rs`, focused unit tests | working tree
- T10 | All findings and regressions | `crates/procscope-core/src/tree.rs`, validation and cleanup | working tree

## Sources

- Phase 2c task specification and API contract supplied with this work unit.
- Round-2 QA and review findings supplied with this work unit.

## Log

- L1 — "Phase 2c: procscope mark (Unix socket), procscope diff, diff statistics, and GPU and anomaly wiring into run/attach"
