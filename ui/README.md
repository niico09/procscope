# procscope dashboard (`ui/`)

Local web dashboard for `procscope`, built with Vite, strict TypeScript, uPlot and vanilla DOM components (no UI framework). It talks only to the local HTTP API v1 described in [`docs/plan.md`](../docs/plan.md) and mirrored by [`src/api/types.ts`](src/api/types.ts).

## Features

- **Session list** (`src/views/sessionList.ts`): filters by app, tag, branch, commit and date range, summary cards (`max RAM`, `max CPU`, `max GPU`, alerts) for every run, and A/B selection to open the comparator.
- **Session detail** (`src/views/sessionDetail.ts`): synchronized uPlot charts for RAM RSS/PSS, CPU %, GPU % and VRAM (shared cursor/zoom through `uPlot.sync`), total vs. per-subprocess toggle (series per pid from `/process-samples`), clickable marker lines for `spike_*`, `*_leak` and `mark` events that open a panel with the responsible subprocess and the logs of `t ± 3 s`, and filterable lists of events (by kind), subprocesses (text search) and logs (stream + text). GPU/VRAM show `unavailable` when every sample is `null`.
- **Run A vs. Run B comparator** (`src/views/comparator.ts`): overlaid curves aligned on relative `t_ms` (both runs start at `t=0`) and the `/api/compare` table with `p50`, `p95`, `max` and `delta_pct` colored as improvement (negative) or regression (positive).

## Getting started

Requirements: Node.js and `pnpm`. The backend serves the API at `http://127.0.0.1:4747`; in development Vite proxies `/api` to that address.

```sh
pnpm --dir ui install
pnpm --dir ui dev        # Vite dev server with /api proxy to 127.0.0.1:4747
pnpm --dir ui build      # tsc --noEmit + vite build -> ui/dist
pnpm --dir ui test       # vitest run, headless jsdom, no browser
pnpm --dir ui preview    # serve the production build locally
```

The embedded binary build copies `ui/dist` through `rust-embed` in phase 3a; this package only produces the static assets and runs the headless tests.

## Layout

```text
ui/
  index.html              SPA entry
  vite.config.ts          /api proxy, dist output, vitest jsdom config
  src/
    api/
      types.ts            contract types (mirrors docs/plan.md, API v1)
      client.ts           typed client with injectable fetch and ApiError
      index.ts            API barrel
    lib/                  pure, DOM-free logic
      format.ts           bytes, percent, delta percent, UTC datetime, duration
      align.ts            shared timestamp-union alignment for series columns
      uplotData.ts        Series -> uPlot data, per-process merge, GPU availability
      compare.ts          A/B alignment on a common x axis, delta classification
      filters.ts          run/event/log/process filters, date range conversion
      markers.ts          marker kinds, ±3 s log window, nearest marker hit test
      dom.ts              shared node() builder and renderErrorBanner()
    charts/
      chartKit.ts         shared uPlot lifecycle, axes, resize and teardown
      sessionCharts.ts    session chart factory + marker plugin (sync key)
      comparatorCharts.ts overlay A/B chart factory built on chartKit
    views/
      sessionList.ts      filter bar, run cards, summary cards, A/B selection
      sessionDetail.ts    charts, mode toggle, marker panel, filterable lists
      comparator.ts       run selectors, comparison table, aligned charts
    fixtures/
      contract.ts         contract fixtures used by tests and local demos
    router.ts             hash router parsing/serialization (#/, #/runs/:id, #/compare?a=&b=)
    appContext.ts         shared API client + navigate context
    app.ts                app shell, route mounting, per-route cancellation
    main.ts               browser entry point (styles, API client, createApp)
    styles.css            dark dashboard theme
  tests/                  vitest tests (pure logic, API client, DOM rendering)
```

## API contract and fixtures

`src/api/types.ts` mirrors the v1 contract exactly: `RunSummary`, `ProcessInfo`, `Series`, `EventKind`, `Event`, `LogLine`, `StatRow`, plus response wrappers (`RunDetail`, `ProcessSamplesResponse`, `CompareResponse`) and error shape `{ error: { code: "bad_request" | "not_found" | "internal", message } }`.

`src/api/client.ts` exposes `createApiClient({ fetch?, baseUrl? })` with one method per endpoint (`listRuns`, `getRun`, `getSamples`, `getProcessSamples`, `getEvents`, `getLogs`, `compare`, `exportRun`). Non-2xx responses become `ApiError` with the HTTP status, the contract error code (or `unknown` for malformed bodies), and the server message.

Because the backend can be developed in parallel, `src/fixtures/contract.ts` provides contract-faithful fixtures for runs, series (including all-null GPU data and different intervals), process samples, events, logs and a compare table. Tests render these fixtures headlessly; no live backend is required.

## Testing

The test suite runs with Vitest in a `jsdom` environment (`pnpm --dir ui test`), without a real browser:

- **Pure logic**: formatting, Series → uPlot data with `null` preservation, A/B alignment with different lengths/intervals, list filters, marker classification, ±3 s window and hit testing.
- **API client**: fake `fetch` covering success URLs/query serialization, 404 `not_found`, other error formats and malformed responses.
- **DOM rendering**: session list filters/cards/selection and the comparison table over contract fixtures; session detail lists, marker panel and chart interactions with the uPlot module mocked at the boundary so no canvas is instantiated.

## Design notes

- Chart x axes use relative `t_ms` directly (not Unix time), formatted as `+N.Ns`; A/B alignment takes the sorted union of both runs' timestamps, keeping missing samples as `null` instead of interpolating. Shared alignment lives in `lib/align.ts` and shared uPlot lifecycle/axes in `charts/chartKit.ts`; metric value formatting has a single source in `lib/compare.ts` (`formatMetricValue`).
- GPU % and VRAM use separate synchronized charts so percentages and bytes never share a y axis. When all GPU/VRAM samples are `null`, the view renders an `unavailable` placeholder (detected by `isMetricUnavailable`/`isGpuUnavailable` in `lib/uplotData.ts`).
- The comparator's `delta_pct = (b - a) / a * 100`; lower is better for every metric, so negative deltas are styled as improvements and positive deltas as regressions.
- Session list and marker-window filtering reuse the same pure helpers as the API query semantics (case-insensitive substring matches, inclusive date bounds). The marker log window is `[max(0, t - 3000), t + 3000]` ms.
- Route mounts receive a per-route `AbortSignal` and render into their own host element; a superseded slow mount can never overwrite the newer route's DOM.

## Sources

- Vite: https://vite.dev/guide/
- uPlot: https://github.com/leeoniya/uPlot
- Vitest: https://vitest.dev/guide/
- TypeScript: https://www.typescriptlang.org/tsconfig/
- jsdom: https://github.com/jsdom/jsdom
- procscope technical plan (API contract): [`docs/plan.md`](../docs/plan.md)
