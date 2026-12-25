# Feature: migrate procscope to Blood

Objective: replace the Rust implementation with Blood (https://blood-lang.org/) at behavior parity.
Branch: `feat/blood-migration`. Delivery: `single-pr` to `main`, authorized by the owner once every task is done (L8); merge stays with the owner.
Toolchain: Blood 0.0.22, pinned in `workspace.blood`. Runner: `blood check`, `blood lint`, `blood test`.

## Specs

- **S1 (request).** "migra todo a blood https://blood-lang.org/"
- **S2 (parity, derived).** The Rust code and its tests are the behavior reference: CLI commands, options, messages, exit codes, JSON export and SQLite schema stay the same. Databases written by the Rust binary must open in the Blood binary, and real `sqlite3` must read databases written by Blood.
- **S3 (tests, derived).** Every Rust test is ported with its assertions, or listed in the Log with the reason it cannot be.
- **S4 (repository rules, from `CLAUDE.md`).** `/proc` access is read-only; the profiled application is never signalled or modified; no external processes on the sampling path; GPU tests need no GPU; tests use temporary directories and databases.
- **S5 (removal, owner).** "si hay paridad, borrá Rust y actualizá los docs": T8 is authorized only if T7 shows parity. Parity means all of:
  - every Rust test is ported and passes, or its exception is recorded in the Log;
  - the side-by-side run of all five commands shows no difference beyond those recorded in the Log;
  - both binaries report equivalent metrics for the same application;
  - Blood stays under the 1% CPU target of `CLAUDE.md`, or does not exceed Rust's measured overhead.
  Otherwise nothing is deleted and the results go to the owner. `ui/` is removed only once T11 works end to end.
- **S6 (dashboard, owner).** "todo en blood, estoy testeandolo": the `ui/` dashboard is ported to Blood too, keeping the views, API contract and test coverage described in `odd/tasks/ui-dashboard.md`.
- **S7 (server, owner).** "después de la CLI seguí con el servidor en Blood": build Phase 3a of `docs/plan.md` in Blood, meaning the local JSON API and `procscope ui [--port 4747]`, following the contract in `odd/tasks/ui-dashboard.md` (S10, S11) and serving the embedded dashboard from the single binary.

## Tasks

- [x] T1 (S1, S2) Workspace and `model`. Route: inline.
- [x] T2 (S2-S4) `procfs` and `tree`. Route: delegated (parallel).
- [x] T3 (S2-S4) `gpu` (NVML shim, amdgpu, no-op, composite). Route: delegated (parallel).
- [x] T4 (S2, S3) `anomaly` and `stats`. Route: delegated (parallel).
- [x] T5 (S2, S3) `store` on `bsqlite`. Route: delegated (parallel).
- [x] T6 (S2-S4) CLI: run, attach, mark, diff, export. Depends on T2-T5. Route: delegated (parent context backstop).
- [x] T9 (S3, S6) Dashboard in Blood compiled to Wasm on `pkg/ui/web`, replacing `ui/`. Only the JavaScript a browser needs to load Wasm and call `fetch` remains. Route: delegated (parallel), feasibility gate first.
- [x] T10 (S4, S7) HTTP server and `ui` command. Depends on T5 and T6. Route: delegated (parent context backstop).
- [x] T11 (S6, S7) Route: delegated (parent context backstop). Integrate the dashboard: embed its Wasm assets in the `procscope` binary, serve them from `procscope ui`, and check it end to end against the real API. Depends on T9 and T10. Also fix the comparator gaps recorded in the Log.
- [x] T7 (S2) Parity check between the Rust and Blood binaries, with overhead measured.
- [x] T8 (S5) Remove Rust, update README, `CLAUDE.md` and `docs/plan.md`.
- [x] T12 (S1) Independent verification of the whole branch, then push `feat/blood-migration` and open one PR to `main`. Depends on every other task.
- [x] T13 (S2, L9) Bring sampling overhead under 1% of a core. Route: inline. Branch `perf/sampling-cpu`, on top of `feat/blood-migration`.

## Log

- L1 (2026-12-24, owner, verbatim): "migra todo a blood https://blood-lang.org/"
- Feasibility spike (Blood 0.0.22): read `/proc/self/stat` and `smaps_rollup`; NVML via `dlopen` in a C shim reported 1 device; the V1 schema was created in WAL mode through `bsqlite`; `sqlite3` returned `integrity_check` = ok and the same run-summary row.
- Baseline before the port: `cargo test --workspace` passes 101 tests.
- Risk: Blood is early pre-alpha with no backward compatibility before 1.0; the pinned toolchain contains it.
- `gentle-ai` is not installed on this machine, so native review is unavailable; an independent verifier runs at the end instead.
- T1: `blood check` ok, `blood test` 6 passed.
- L2 (2026-12-24, owner, verbatim): "todo en blood, estoy testeandolo". Answers whether `ui/` stays in TypeScript; adds S6 and T9.
- Finding: neither the Rust code nor `ui/` includes the HTTP API or the `procscope ui` command (Phase 3a in `docs/plan.md`), so the dashboard runs on contract fixtures until that is built.
- T2: 10 Rust tests ported plus 5 new. The worker measured about 2.2 ms per full scan with 446 processes (about 0.9% of one core at 250 ms, before per-process samples), so T7 must measure total overhead. Differences: EPERM reads as EACCES; the log target is `procscope.proc.procfs`; the CLI must provide a `std.Log` layer that shows errors only by default.
- T4: 22 Rust tests ported plus 2 new. The worker compared 600 generated cases (about 10,600 events) and reported byte-identical output. `analyze` returns `NewEvent` directly; `details` structs keep alphabetical fields to match `serde_json`.
- T3: 14 Rust tests ported plus 4 new. NVML is reached through a C shim behind the `Nvml` service; backends are a closed enum because Blood traits cannot declare `needs`. The live NVML path and the shim have only a manual smoke check (real driver, fake library, missing library), not an automated test.
- L3 (2026-12-24, owner, verbatim): "seguí con la CLI cuando termine el store".
- L4 (2026-12-24, owner, verbatim): "después de la CLI seguí con el servidor en Blood". Adds S7 and T10.
- T5: 14 Rust tests ported plus 13 new; full workspace suite 90 passed. Parent checks: the export of a database recorded by the Rust binary is byte-identical (12,638 bytes); 7,500 events, 5,000 of them from two concurrent processes with open `sqlite3` readers and forced checkpoints, were stored exactly once, with `integrity_check` ok.
- T5 differences: read-only database files do not open (Rust reads them); `file:` URIs and non-UTF-8 paths are unsupported; some SQLite, JSON and UTF-8 error wording differs. `bsqlite` refuses an `ORDER BY` above 128 MiB, so rows are sorted in Blood.
- L5 (2026-12-24, owner, verbatim): "después del servidor integrá el dashboard". Adds T11.
- L6 (2026-12-24, owner, verbatim): "después del dashboard hacé la comparación con Rustnp". Confirms T7 after T11.
- L7 (2026-12-24, owner, verbatim): "si hay paridad, borrá Rust y actualizá los docs". Authorizes T8 under the condition in S5.
- T9: ported on branch `blood-port/dashboard`; merged in T11. Parent checks: 129 tests pass through `packages/dashboard/tools/test.sh`, the wasm32 build works (1.7 MB), and the three views render on fixtures in headless Chromium. Plain `blood test` refuses these tests on machines with desktop development headers (`GNU-style inline assembly is disabled`).
- T9 vendored code: the browser host JavaScript is byte-identical to upstream commit `c1d2aff` (MIT), needed because the 0.0.22 host does not draw canvas strokes; the shader is identical to the 0.0.22 one. Only the Canvas 2D path was exercised, not WebGPU.
- T9 defect inherited from `ui/`: `alignSeriesColumns` fills timestamps a run did not sample with nulls, which draw as gaps. Two real runs rarely share timestamps, so comparator (and per-subprocess) curves break into dots. Fix in T11: distinguish "not sampled at this tick" from "metric unavailable" and join across the former.
- T9 slow path: the worker measured about 200 ms per pointer move in per-subprocess mode on a synthetic one-hour run.
- T6: 37 Rust tests ported (48 in Blood); full workspace suite 138 passed. Build: `blood build procscope.cli.main --release -o <path>`. Parent checks: `packages/cli/binary_check.sh` gives 23 ok on both the Rust and the Blood release binaries.
- T6 worker measurements, to be repeated in T7: CPU 3.5% (Blood) vs 3.9% (Rust) over 15 s, both above the 1% target; RSS 42 MB vs 36 MB; 600,000 log lines in 3.5 s vs 1.1 s, with identical stored output.
- T6 differences: a non-UTF-8 `--db` exits with 2; malformed control messages carry Blood's JSON wording; `RUST_LOG` supports levels, `off` and `target=level` only, and lower-layer targets are named `procscope.proc...`; over-long socket paths fail with other wording; one task serves all control connections, so a mark waiting on a locked database delays the others.
- Blood limit: `std.sys.Signals.open` must run before `PoolTasks` is provided, or SIGINT kills the process.
- L8 (2026-12-24, owner, verbatim): "cuando termines todo, abrí el PR". Authorizes pushing the branch and opening the PR after T1-T11; adds T12.
- T10: `procscope.server` and `procscope ui [--port 4747]`. Full suite 154 passed; `binary_check.sh` passes. Parent checks with curl on the release binary: the 8 endpoints answer, the API export is byte-identical to the CLI export, a foreign `Host`, a cross-site request and path traversal are refused, the socket listens on 127.0.0.1 only, SIGINT exits with 130, and the database content is unchanged.
- T10 deviations: 403 (foreign `Host`, cross-site) and 405 reuse the code `bad_request`; requests the `http` package cannot parse get its plain-text refusal; unknown or repeated query parameters are 400; `ui` refuses a missing database.
- T10 worker measurements: 142 MB export from a 62 MB database in 1.0 s, peaking near 480 MB of memory per export; binary 6.76 to 7.43 MB; start-up unchanged at about 0.5 ms.
- T10 limitation: `Store.open` has no read-only mode, so closing the last connection may checkpoint the WAL and an older schema would be migrated.
- T11: the dashboard is embedded with C23 `#embed` (package `procscope.dashboard.web`); build with `packages/dashboard/tools/build.sh <output>` (Clang 19+). Any other `blood build` has the placeholder page. Whole suite: `packages/dashboard/tools/test.sh`, 292 passed, 0 refused; plain `blood test` refuses 136 of them where desktop headers are installed. `node packages/dashboard/tools/e2e.mjs <binary>` checks the views in headless Chromium against the real API, with no console error or policy violation.
- T11 fixes: comparator curves join across ticks a run did not sample (RED observed); long command lines are cut instead of squeezed (RED observed in `e2e.mjs`). Pointer moves on a synthetic one-hour run went from 99 to 76 ms; the rest is the vendored canvas host.
- T7 metrics: both release binaries attached to the same mixed workload (NVENC encode, growing memory and descriptors, short-lived children), 4 rounds. Same sample count, events, threads and descriptors; RSS, PSS and CPU means within 0.3%; per-process VRAM equal on an RTX 3070. GPU % differs in single samples because each binary polls at its own instant.
- T7 overhead, deciding measurement: one profiler at a time on that workload, alternating order, 6 rounds each at 250 ms: Rust 5.52% of a core (sd 0.08), Blood 5.15% (sd 0.08). Blood does not exceed Rust. Both miss the 1% target of `CLAUDE.md`; most of the time is kernel time reading `/proc`.
- T7 overhead, contrary measurement: with both started together, Blood used more in all 4 rounds (5.22% against 4.90%; 2.8% against 2.7% at 500 ms). Both then sample at the same instant and compete for the same kernel locks, so it does not represent normal use. With several staggered pairs, Blood used less in all 7 workloads tried.
- T7 memory and size: RSS 41 against 34 MB; binary 9.3 MB with the dashboard against 6.7 MB without one.
- T7 commands: 19 invocations compared by the parent on one database, output and exit codes identical. The 101 Rust tests still passed.
- Independent verification (before the removal) found two functional blockers and two minor ones. Fixed, RED observed: with a standard stream closed, captured lines were lost and the target could block (`main.blood` now opens `/dev/null` on closed streams; `binary_check.sh`); after a full disk the run was never finalized (the engine ends the connection, `Store` now reconnects; `writer_tests.blood`, and equal rows to Rust on 300k, 600k and 1000k filesystems); malformed dates in the session filter were ignored silently (now marked). Recorded instead: unknown paths answer a JSON 404, not `index.html`, because the dashboard routes on the hash; the contract was updated.
- Verification evidence: 75 CLI invocations, 250 exports and 250 diffs over fuzzed databases matched; the server held against malformed requests and 200 half-open connections; no private data found. The four ported tests it could not compare line by line keep every assertion (parent check).
- Test exceptions: `tracing_dispatcher_is_installed` became `log_tests.blood` plus a check in `binary_check.sh`. From `ui/tests`, `rethrows transport failures unchanged`, the four `dom.test.ts` cases and `renders the route shell rows` have no counterpart, because the DOM code they covered does not exist.
- Accepted differences: under extreme output (a target that runs `yes`) Ctrl-C took 95 s against 5 s, with no line lost, because Blood stores lines about three times slower; at 150,000 lines/s it took fewer samples (10 against 18). Under a mixed stress load, 5 of 150 marks were refused with `database is locked`, against none. A version 0 database that already has a `runs` table gives another error text. Long command lines have no tooltip with the full text.
- Not checked: AMD hardware, NVML failures on a live driver, and the WebGPU path of the dashboard.
- T8: Rust and `ui/` removed after the conditions of S5 were met; README, `CLAUDE.md` and `docs/plan.md` updated.
- L9 (2026-12-25, owner, verbatim): "seguí con la CPU, bajala a menos de 1%".
- T13 cause, CPU per tick after a 250 ms sleep: `smaps_rollup` of one 526 MB process 4.5 ms, `stat` of all 490 processes 4.1 ms, NVML about 2 ms, and 5.9 ms with an idle GPU. The budget for 1% is 2.5 ms.
- T13 changes: `ProcessTree.advance` reads the tracked processes and the ids assigned since the last ticks, with a full scan every 10 s; `MemoryTracker` keeps a rollup for 2 to 10 s and shifts it by the change in `VmRSS`; NVML is queried once per second, and utilization only when the tree uses the device. `VmRSS` cannot replace the rollup: with NVENC it was 54% higher.
- T13 result, one profiler at a time at 250 ms: mixed workload 0.89% (0.86, 0.87, 0.93) against 5.27% before; twelve processes of 150 MB 0.74% against 4.75% (one round); an idle target 0.39% against 2.89% with only the first change.
- T13 fidelity: both binaries attached to the same applications recorded the same spawn and exit events (20 and 54) and the same anomalies, with RSS and PSS means within 0.6%. Fixed during the work: after a fork the parent kept its old PSS and the tree counted shared pages twice, so a large process that starts, shrinks or exits discards every rollup.
- T13 tradeoffs: GPU peaks under one second can be missed (maximum 5% against 10% in one run), and PSS between rollups is an estimate. A process that joins the group without being new is found up to 10 s later. Trees with many large processes that start and exit constantly fall back to the old cost of a rollup per tick.
- T13 checks: 304 tests, `binary_check.sh`, `e2e.mjs` and `blood lint` passed; six deliberate faults each made a test fail.

Sources: https://blood-lang.org/, https://github.com/anomalyco/blood/tree/v0.0.22
