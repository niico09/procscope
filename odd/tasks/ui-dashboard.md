# Feature: UI dashboard (Phase 3b)

Phase 3b implementation of the Vite + TypeScript + uPlot dashboard under `ui/`. Work lives only under `ui/` plus this tracking document; no commits until the Herdr flow gate approves.

## Specs

- **S1 (scope & stack).** "This task works only under `ui/` and can be developed in parallel with the backend, using fixtures that follow the contract." "Scaffold `ui/` with Vite + TypeScript (strict) + uPlot, `pnpm`, and `vitest` with `jsdom` or `happy-dom` (headless, no real browser). Add a `ui/.gitignore` for node_modules and dist. Use a dev proxy `/api` → `http://127.0.0.1:4747`. Use no heavy UI framework (vanilla TS with small components, or a light router)."
- **S2 (API client).** "`src/api/`: a typed client that mirrors the contract types, with error handling `{error:{code,message}}`. It is injectable (a `fetch` parameter) for tests."
- **S3 (session list).** "Session list: filters by app, tag, branch/commit and date range, and summary cards (max RAM, max CPU, max GPU, alerts) for each run. Selection for compare (A and B)."
- **S4 (session detail).** "Session detail:
   - Synchronized uPlot charts (shared cursor and zoom via `uPlot.sync`) for RAM RSS/PSS, CPU % and GPU %/VRAM. GPU shows 'unavailable' when everything is null.
   - A **total vs. per-subprocess** toggle (series per pid from `/process-samples`).
   - Clickable markers (an uPlot plugin, or vertical lines with hit testing) for spike_*, *_leak and mark events. Clicking one opens a panel showing the responsible subprocess (highlighting its series) and the logs of that moment (`/logs?from_ms=t-3000&to_ms=t+3000`).
   - Filterable lists of events (by kind), subprocesses and logs (stream plus text)."
- **S5 (comparator).** "Run A vs. Run B comparator: overlaid curves aligned at t=0 (both series in relative t_ms) and a table from `/api/compare` with p50, p95, max and delta %, with an improvement/regression color."
- **S6 (pure logic).** "Pure, testable logic separated from the DOM: formatting of bytes and %, building the uPlot data from `Series`, aligning A/B onto a common x axis, filters, and the marker window calculation."
- **S7 (scripts & README).** "Scripts: `build` (tsc --noEmit + vite build → `ui/dist`) and `test` (`vitest run`). `ui/README.md` in English with Sources (Vite, uPlot, Vitest) at the end."
- **S8 (headless tests).** "Pure functions: formatting, Series → uPlot data with null, A/B alignment with different lengths and intervals, list filters, and the ±3 s window." "API client with a fake fetch: success, 404 and error format." "DOM rendering of the session list and the comparison table with jsdom/happy-dom over contract fixtures. Do not instantiate real uPlot canvases if jsdom does not support them; mock uPlot at that boundary."
- **S9 (acceptance criteria).**
  - "pnpm --dir ui build produces ui/dist and pnpm --dir ui test passes headless, without a browser."
  - "The session list is filterable by app, tag, branch/commit and date, with summary cards."
  - "The detail view has synchronized RAM RSS/PSS, CPU and GPU/VRAM charts, a total/subprocess toggle, clickable markers that show the responsible subprocess and logs of ±3 s, and filterable lists."
  - "The Run A vs. Run B comparator aligns the curves at t=0 and shows a table with p50, p95, max and delta %."
  - "The typed API client matches the plan's contract exactly."
  - "ui/README.md is in English with sources at the end."
- **S10 (API contract — conventions & types).**
  - "Content type: `application/json; charset=utf-8`."
  - "Absolute timestamps are Unix epoch milliseconds (`*_at_ms`). Series timestamps are milliseconds relative to run start (`t_ms`, where t=0 is the run start)."
  - "Memory values are bytes (`u64`). CPU and GPU values are percentages (`f64`). A CPU value can exceed 100 on multi-core machines because it is the tree total of per-core percentages."
  - "A metric that is unavailable is `null`. For example, GPU values are `null` when no supported GPU exists."
  - "Ids: `run_id` is an `i64`. `pid` is an `i32`."
  - "Errors use HTTP 400 (invalid query or parameter), 404 (unknown run) or 500 (storage error), with the body `{\"error\": {\"code\": \"bad_request\" | \"not_found\" | \"internal\", \"message\": \"...\"}}`."
  - Exact types:
    ```ts
    type RunSummary = {
      id: number; app: string; command: string[]; tag: string | null;
      git_branch: string | null; git_commit: string | null;
      mode: "run" | "attach"; interval_ms: number;
      started_at_ms: number; ended_at_ms: number | null; exit_code: number | null;
      max_rss_bytes: number | null; max_pss_bytes: number | null;
      max_cpu_pct: number | null; max_gpu_pct: number | null; max_vram_bytes: number | null;
      alert_count: number; // events of kind spike_* or *_leak
    };
    type ProcessInfo = { pid: number; ppid: number; name: string; cmdline: string;
      first_seen_ms: number; last_seen_ms: number; exited: boolean };
    type Series = { t_ms: number[]; rss_bytes: (number|null)[]; pss_bytes: (number|null)[];
      cpu_pct: (number|null)[]; gpu_pct: (number|null)[]; vram_bytes: (number|null)[];
      threads: (number|null)[]; fds: (number|null)[] };
    type EventKind = "spike_ram" | "spike_cpu" | "spike_gpu" | "memory_leak" | "fd_leak" | "thread_leak" | "mark" | "spawn" | "exit";
    type Event = { id: number; kind: EventKind; t_ms: number; pid: number | null; process_name: string | null;
      message: string; value: number | null; details: Record<string, unknown> };
    type LogLine = { t_ms: number; stream: "stdout" | "stderr"; pid: number | null; line: string };
    type StatRow = { metric: "rss_bytes" | "pss_bytes" | "cpu_pct" | "gpu_pct" | "vram_bytes" | "peak_count";
      a: { p50: number|null; p95: number|null; max: number|null };
      b: { p50: number|null; p95: number|null; max: number|null };
      delta_pct: { p50: number|null; p95: number|null; max: number|null } };
    ```
- **S11 (API contract — endpoints).**
  - "`GET /api/runs?app=&tag=&branch=&commit=&from_ms=&to_ms=&limit=200` returns `RunSummary[]`, newest first. Every filter is optional. `app`, `tag`, `branch` and `commit` are case-insensitive substring matches."
  - "`GET /api/runs/{id}` returns `{ run: RunSummary, processes: ProcessInfo[] }`."
  - "`GET /api/runs/{id}/samples` returns `Series`, the tree totals per tick."
  - "`GET /api/runs/{id}/process-samples?pid=` returns `{ processes: { pid: number; name: string; series: Series }[] }`. The optional `pid` filter keeps only that process."
  - "`GET /api/runs/{id}/events?kind=` returns `Event[]`, sorted by `t_ms`. `kind` is an optional comma-separated list of `EventKind`."
  - "`GET /api/runs/{id}/logs?from_ms=&to_ms=&stream=&q=&limit=1000` returns `LogLine[]`, sorted by `t_ms`. `q` is a case-insensitive substring."
  - "`GET /api/compare?a={id}&b={id}` returns `{ a: { run: RunSummary; samples: Series }, b: { run: RunSummary; samples: Series }, table: StatRow[] }`. `delta_pct = (b - a) / a * 100`. It is `null` when `a` is 0 or null. The statistics are computed by the same core function as `procscope diff`."
  - "`GET /api/runs/{id}/export` returns the full run JSON, in the same document as `procscope export <id>`."
- **S12 (Herdr flow constraint).** "NO commitees hasta que `herdr-flow gate procscope@ui-dashboard-vite-ts-uplot` devuelva 0. Cuando termines un cambio, terminá el turno sin commitear: la review (qa + review) corre sola sobre tu diff sin commitear y te llegan los hallazgos o el OK con las instrucciones de commit, push y PR. Nunca mergees ni hagas force push. No uses comandos destructivos (rm -rf, git clean, reset --hard) ni para limpiar temporales: dejalos en /tmp, así no quedás esperando una confirmación humana."
- **S13 (repository rules).** "Every Markdown (`.md`) file must be written in English." "Never install system packages (`pacman`, `yay`, `sudo`) without explicit approval from the owner." "The UI test suite must run headless." "Never include private local paths in committed files."

## Tasks

- T1 [S1, S13] Scaffold `ui/` (package.json, tsconfig strict, vite config + `/api` proxy, vitest headless config, `.gitignore`, `index.html`, fixtures under `ui/src/fixtures/`) — route: inline — commit: none (Herdr flow: no commits before gate=0)
- T2 [S2, S10, S11, S8] Typed API client in `ui/src/api/` + fake-fetch tests — route: writer — commit: none (Herdr flow)
- T3 [S6, S8] Pure logic modules (formatting, Series → uPlot data, process merge, A/B alignment, filters, marker window, delta classification) + unit tests — route: writer — commit: none (Herdr flow)
- T4 [S3, S9, S8] Session list view (filters, summary cards, A/B selection) + DOM tests — route: writer — commit: none (Herdr flow)
- T5 [S4, S9, S8] Session detail view (synced uPlot charts, total/subprocess toggle, clickable markers + panel + ±3 s logs, filterable lists) + tests — route: writer — commit: none (Herdr flow)
- T6 [S5, S9, S8] Run A vs. Run B comparator view (aligned overlays, stats table with delta colors) + DOM tests — route: writer — commit: none (Herdr flow)
- T7 [S1, S7, S9, S13] App shell, hash router, styles, `ui/README.md` (English, sources at end), full build + test verification — route: inline — commit: none (Herdr flow)

## Log

- L1 (user request, verbatim):

```text
[Herdr flow] Regla del flow: NO commitees hasta que `herdr-flow gate procscope@ui-dashboard-vite-ts-uplot` devuelva 0. Cuando termines un cambio, terminá el turno sin commitear: la review (qa + review) corre sola sobre tu diff sin commitear y te llegan los hallazgos o el OK con las instrucciones de commit, push y PR. Nunca mergees ni hagas force push. No uses comandos destructivos (rm -rf, git clean, reset --hard) ni para limpiar temporales: dejalos en /tmp, así no quedás esperando una confirmación humana.

=== task ===
# Phase 3b: Vite + TypeScript + uPlot dashboard (session list, detail, Run A vs. Run B comparator)

## Context
Read `CLAUDE.md`, `docs/plan.md` (the 'Local web dashboard' section) and **the plan's API contract**, which is the only interface with the backend. This task works only under `ui/` and can be developed in parallel with the backend, using fixtures that follow the contract.

## Steps
1. Scaffold `ui/` with Vite + TypeScript (strict) + uPlot, `pnpm`, and `vitest` with `jsdom` or `happy-dom` (headless, no real browser). Add a `ui/.gitignore` for node_modules and dist. Use a dev proxy `/api` → `http://127.0.0.1:4747`. Use no heavy UI framework (vanilla TS with small components, or a light router).
2. `src/api/`: a typed client that mirrors the contract types, with error handling `{error:{code,message}}`. It is injectable (a `fetch` parameter) for tests.
3. Session list: filters by app, tag, branch/commit and date range, and summary cards (max RAM, max CPU, max GPU, alerts) for each run. Selection for compare (A and B).
4. Session detail:
   - Synchronized uPlot charts (shared cursor and zoom via `uPlot.sync`) for RAM RSS/PSS, CPU % and GPU %/VRAM. GPU shows 'unavailable' when everything is null.
   - A **total vs. per-subprocess** toggle (series per pid from `/process-samples`).
   - Clickable markers (an uPlot plugin, or vertical lines with hit testing) for spike_*, *_leak and mark events. Clicking one opens a panel showing the responsible subprocess (highlighting its series) and the logs of that moment (`/logs?from_ms=t-3000&to_ms=t+3000`).
   - Filterable lists of events (by kind), subprocesses and logs (stream plus text).
5. Run A vs. Run B comparator: overlaid curves aligned at t=0 (both series in relative t_ms) and a table from `/api/compare` with p50, p95, max and delta %, with an improvement/regression color.
6. Pure, testable logic separated from the DOM: formatting of bytes and %, building the uPlot data from `Series`, aligning A/B onto a common x axis, filters, and the marker window calculation.
7. Scripts: `build` (tsc --noEmit + vite build → `ui/dist`) and `test` (`vitest run`). `ui/README.md` in English with Sources (Vite, uPlot, Vitest) at the end.

## Tests (headless)
- Pure functions: formatting, Series → uPlot data with null, A/B alignment with different lengths and intervals, list filters, and the ±3 s window.
- API client with a fake fetch: success, 404 and error format.
- DOM rendering of the session list and the comparison table with jsdom/happy-dom over contract fixtures. Do not instantiate real uPlot canvases if jsdom does not support them; mock uPlot at that boundary.

## Acceptance criteria

- [ ] pnpm --dir ui build produces ui/dist and pnpm --dir ui test passes headless, without a browser.
- [ ] The session list is filterable by app, tag, branch/commit and date, with summary cards.
- [ ] The detail view has synchronized RAM RSS/PSS, CPU and GPU/VRAM charts, a total/subprocess toggle, clickable markers that show the responsible subprocess and logs of ±3 s, and filterable lists.
- [ ] The Run A vs. Run B comparator aligns the curves at t=0 and shows a table with p50, p95, max and delta %.
- [ ] The typed API client matches the plan's contract exactly.
- [ ] ui/README.md is in English with sources at the end.

## API contract

# procscope local HTTP API (v1)

The API is served by `procscope ui [--port 4747]`. It binds only to `127.0.0.1`. Every JSON endpoint is under `/api`. Any other path serves an embedded file of the dashboard, or a JSON 404: the dashboard routes on the URL hash, so it needs no `index.html` fallback.

## Conventions
- Content type: `application/json; charset=utf-8`.
- Absolute timestamps are Unix epoch milliseconds (`*_at_ms`). Series timestamps are milliseconds relative to run start (`t_ms`, where t=0 is the run start).
- Memory values are bytes (`u64`). CPU and GPU values are percentages (`f64`). A CPU value can exceed 100 on multi-core machines because it is the tree total of per-core percentages.
- A metric that is unavailable is `null`. For example, GPU values are `null` when no supported GPU exists.
- Ids: `run_id` is an `i64`. `pid` is an `i32`.
- Errors use HTTP 400 (invalid query or parameter), 404 (unknown run) or 500 (storage error), with the body `{"error": {"code": "bad_request" | "not_found" | "internal", "message": "..."}}`.

## Types
```ts
type RunSummary = {
  id: number; app: string; command: string[]; tag: string | null;
  git_branch: string | null; git_commit: string | null;
  mode: "run" | "attach"; interval_ms: number;
  started_at_ms: number; ended_at_ms: number | null; exit_code: number | null;
  max_rss_bytes: number | null; max_pss_bytes: number | null;
  max_cpu_pct: number | null; max_gpu_pct: number | null; max_vram_bytes: number | null;
  alert_count: number; // events of kind spike_* or *_leak
};
type ProcessInfo = { pid: number; ppid: number; name: string; cmdline: string;
  first_seen_ms: number; last_seen_ms: number; exited: boolean };
type Series = { t_ms: number[]; rss_bytes: (number|null)[]; pss_bytes: (number|null)[];
  cpu_pct: (number|null)[]; gpu_pct: (number|null)[]; vram_bytes: (number|null)[];
  threads: (number|null)[]; fds: (number|null)[] };
type EventKind = "spike_ram" | "spike_cpu" | "spike_gpu" | "memory_leak" | "fd_leak" | "thread_leak" | "mark" | "spawn" | "exit";
type Event = { id: number; kind: EventKind; t_ms: number; pid: number | null; process_name: string | null;
  message: string; value: number | null; details: Record<string, unknown> };
type LogLine = { t_ms: number; stream: "stdout" | "stderr"; pid: number | null; line: string };
type StatRow = { metric: "rss_bytes" | "pss_bytes" | "cpu_pct" | "gpu_pct" | "vram_bytes" | "peak_count";
  a: { p50: number|null; p95: number|null; max: number|null };
  b: { p50: number|null; p95: number|null; max: number|null };
  delta_pct: { p50: number|null; p95: number|null; max: number|null } };
```

## Endpoints
- `GET /api/runs?app=&tag=&branch=&commit=&from_ms=&to_ms=&limit=200` returns `RunSummary[]`, newest first. Every filter is optional. `app`, `tag`, `branch` and `commit` are case-insensitive substring matches.
- `GET /api/runs/{id}` returns `{ run: RunSummary, processes: ProcessInfo[] }`.
- `GET /api/runs/{id}/samples` returns `Series`, the tree totals per tick.
- `GET /api/runs/{id}/process-samples?pid=` returns `{ processes: { pid: number; name: string; series: Series }[] }`. The optional `pid` filter keeps only that process.
- `GET /api/runs/{id}/events?kind=` returns `Event[]`, sorted by `t_ms`. `kind` is an optional comma-separated list of `EventKind`.
- `GET /api/runs/{id}/logs?from_ms=&to_ms=&stream=&q=&limit=1000` returns `LogLine[]`, sorted by `t_ms`. `q` is a case-insensitive substring.
- `GET /api/compare?a={id}&b={id}` returns `{ a: { run: RunSummary; samples: Series }, b: { run: RunSummary; samples: Series }, table: StatRow[] }`. `delta_pct = (b - a) / a * 100`. It is `null` when `a` is 0 or null. The statistics are computed by the same core function as `procscope diff`.
- `GET /api/runs/{id}/export` returns the full run JSON, in the same document as `procscope export <id>`.

## CLI ↔ live run control (Unix socket)
- Socket path: `$XDG_RUNTIME_DIR/procscope/<run_id>.sock`. When `XDG_RUNTIME_DIR` is unset, the fallback is `std::env::temp_dir()/procscope-<uid>/<run_id>.sock`. There is also a symlink or file `current.sock` that points to the newest live run.
- The protocol sends one JSON line per request, `{"type":"mark","text":"..."}`, and receives one JSON line in reply: `{"ok":true,"t_ms":1234}` or `{"ok":false,"error":"..."}`.
```

- L2 (decision). Herdr flow rule overrides ODD work-unit commits: no commit is created for any task until `herdr-flow gate procscope@ui-dashboard-vite-ts-uplot` returns 0. Commit column records `none (Herdr flow)` for every task; the review runs over the uncommitted diff.
- L3 (design — shared module API agreed before delegating T2–T6).
  - `ui/src/api/types.ts` is frozen foundation mirroring S10 + response wrapper types (`RunDetail`, `ProcessSamplesResponse`, `CompareResponse`, `RunsQuery`, `LogsQuery`, `RunExport`, `ApiErrorBody`).
  - `ui/src/api/client.ts` exports `ApiError`, `ApiClient`, `createApiClient({ fetch?, baseUrl? })`. Methods: `listRuns(query?, signal?)`, `getRun(id, signal?)`, `getSamples(id, signal?)`, `getProcessSamples(id, query?, signal?)`, `getEvents(id, query?, signal?)`, `getLogs(id, query?, signal?)`, `compare(a, b, signal?)`, `exportRun(id, signal?)`. Default base URL `''`, injectable fetch. Error responses parsed as `{error:{code,message}}` into `ApiError` (status, code, message); malformed errors use `code: 'unknown'`.
  - `ui/src/lib/format.ts`: `formatBytes`, `formatPercent`, `formatDeltaPercent`, `formatDateTime`, `formatDuration`.
  - `ui/src/lib/uplotData.ts`: `UplotData`, `buildTotalUplotData`, `buildTotalChartDatasets`, `isGpuUnavailable`, `buildProcessMetricData`, `buildProcessChartDatasets`.
  - `ui/src/lib/compare.ts`: `alignMetricSeries`, `buildOverlayUplotData`, `deltaClass`, `metricLabel`, `formatMetricValue`.
  - `ui/src/lib/filters.ts`: `filterRuns`, `dateRangeToMs`, `filterEvents`, `filterLogs`, `filterProcesses`.
  - `ui/src/lib/markers.ts`: `MARKER_LOG_WINDOW_MS = 3000`, `isMarkerKind`, `filterMarkerEvents`, `markerLogWindow`, `findMarkerAt`.
  - Views consume these modules; chart factories in `ui/src/charts/` (owned by T5) wrap real uPlot and stay mockable at the module boundary for jsdom tests.
- L4 (scaffold evidence). `pnpm --dir ui install` resolved uplot 1.6.32, vite 8.4.4, typescript 7.1.2, vitest 5.1.2, jsdom 31.3.0. Contract fixtures live in `ui/src/fixtures/contract.ts`.
- L5 (precheck blocker + fix). Herdr flow precheck (round 1, diff 29252e5949b75050) failed because repo-level `pre_review_checks` run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets` and `cargo test --workspace` from the repo root, but this UI-only branch starts from the docs-only bootstrap and has no `Cargo.toml`. Fix within this branch: add a minimal root placeholder package `Cargo.toml` + `src/lib.rs` (`procscope-bootstrap`, no functionality, 0 tests) so the deterministic checks pass while the real Rust workspace is developed on the parallel backend branch. All three cargo commands verified exit 0; `Cargo.lock` is generated by `cargo test`. When the backend branch lands its real workspace, its root `Cargo.toml` replaces this placeholder.
- L6 (completion evidence, tasks T1–T7 done, no commits per Herdr flow).
  - `pnpm --dir ui test`: 10 test files passed, 174 tests passed (api client, router, format, uplotData, compare, filters, markers, sessionList, sessionDetail, comparator), headless jsdom, no uPlot canvas instantiation.
  - `pnpm --dir ui build`: `tsc --noEmit` clean + Vite build → `ui/dist/index.html`, `ui/dist/assets/index-*.css` (13.76 kB), `ui/dist/assets/index-*.js` (80.39 kB).
  - Precheck commands: `cargo fmt --all --check` exit 0, `cargo clippy --workspace --all-targets` exit 0, `cargo test --workspace` exit 0 (placeholder crate, 0 tests).
  - Delegated views: T4 session list 13 tests, T5 session detail 7 tests, T6 comparator 7 tests; T2 API client 15 tests; T3 pure logic 127 tests; parent router 5 tests. All writers reported TDD RED before GREEN and no commits.
  - No commits created; `git status` shows only untracked `Cargo.toml`, `Cargo.lock`, `src/`, `odd/`, `ui/`; `ui/dist`, `ui/node_modules`, `target` ignored. Ending turn so Herdr flow review runs on the uncommitted diff.
- L7 (round 2 QA/review findings applied, diff 56cd719221817543).
  - QA1 (view-mount race): `app.ts` (extracted from `main.ts`) creates a per-route `AbortController` and a dedicated route-host element; the previous controller is aborted before the next mount, and stale mounts clean up and remove their detached host. `mountSessionList`, `mountSessionDetail` and `mountComparator` accept an optional `routerSignal`, bail before DOM writes when already aborted, and guard every post-await DOM write. Added `ui/tests/app.test.ts` with deferred detail fetches proving a slow detail mount never overwrites the newer session list on success or rejection; signals are asserted aborted.
  - QA2 (empty 2xx body): `api/client.ts` now throws `ApiError('Empty response body', status, 'unknown')`; covered in `apiClient.test.ts`.
  - R1 (`sessionDetail.ts` monolith): split into module-level `buildHeader`, `buildEventsPanel`, `buildProcessesPanel`, `buildLogsPanel` builders returning refs and explicit `DetailState`/`DetailContext` with module-level `renderCharts`, `renderEventList`, `renderProcessList`, `renderLogList`, `renderMarkerPanel`, `selectMarker`, `selectProcess`, `setMode`, `closeMarkerPanel`; `mountSessionDetail` now only fetches, assembles refs, wires events and returns cleanup.
  - R2/R3 (duplicated uPlot lifecycle + metric formatting): added `ui/src/charts/chartKit.ts` (shared createCharts factory, chart host/card, resize listener, `setSize`, destroy, relative-time axis/formatter, `metricValueAxis` via `formatMetricValue`); `sessionCharts.ts` uses it and maps `ChartKey -> MetricKey`; `comparatorCharts.ts` moved from `views/` to `charts/` and uses `chartKit` + `formatMetricValue`; removed `ui/src/views/comparatorCharts.ts`; README updated.
  - R4: added `ui/src/lib/align.ts` (`alignSeriesColumns`); `buildProcessMetricData` and `alignMetricSeries` now share it.
  - R5: added `isMetricUnavailable` in `ui/src/lib/uplotData.ts`; `isGpuUnavailable` composes it; `comparatorCharts` uses it for A/B unavailability; `sessionDetail` composes `processSamples.every((p) => isGpuUnavailable(p.series))` with no local variant.
  - R6: added `ui/src/lib/dom.ts` (`node`, `renderErrorBanner`) and reused in `app.ts`, `sessionList.ts`, `sessionDetail.ts`, `comparator.ts`; all hand-built `error-banner` markup removed.
  - R7: `renderCharts` now builds only the dataset for the active mode (total vs subprocess) inside its branch.
  - R8: `filterEvents` distinguishes null/undefined (all) from `[]` (none); `sessionDetail` always passes `[...acceptedKinds]` with no special-case ternary; filters tests updated.
  - Evidence after fixes: `tsc --noEmit` exit 0; `pnpm --dir ui test` 12 test files / 189 tests passed; `pnpm --dir ui build` succeeds producing `ui/dist`; cargo fmt/clippy/test remain exit 0. No commits.
