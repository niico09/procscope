# procscope.dashboard

The procscope dashboard, written in Blood and compiled to WebAssembly. It lists recorded sessions, shows one session in detail, and compares two of them. It replaces the TypeScript and uPlot dashboard in `ui/`.

The package performs no I/O. It asks its host page for resources of the local HTTP API and draws the answers. The HTTP server is a separate package.

## Build

Run every command from the workspace root. `wasm-ld` must be on the `PATH`.

```sh
blood pkg lock     # once, and after changing a dependency
blood check
blood lint
blood build procscope.dashboard --cdylib --target wasm32-unknown-unknown \
  -o packages/dashboard/web/surface.wasm
```

`packages/dashboard/web/` is then a complete static site. Git ignores the Wasm file.

## Run on fixtures

Serve `packages/dashboard/web/` with any static file server and open `demo/`. The page answers every request from `demo/responses.json`, which holds the contract fixtures of `ui/src/fixtures/contract.ts`. `index.html` sends the same requests to `/api` on its own origin.

## Test

```sh
blood test procscope.dashboard
```

On Linux with desktop development headers installed (Wayland, X11, D-Bus), Blood 0.0.22 refuses these tests with `GNU-style inline assembly is disabled`. The C sources of `ui` use inline assembly when they find those headers. This script runs the same tests with a compiler root that lacks them:

```sh
packages/dashboard/tools/test.sh
```

Tests need no browser. View tests lay out the real application on a headless scene, act on it by element identity, and read its text and outgoing messages.

## Structure

| Module | Responsibility |
| --- | --- |
| `format`, `filters`, `markers`, `compare`, `chart_data`, `router` | Pure logic |
| `api`, `contract` | Request URLs, response types, decoding and error mapping |
| `sessions`, `detail`, `comparator` | State of each page; an update returns `command` values |
| `app` | Routing, request bookkeeping, dispatch to the mounted page |
| `chart`, `chart_model`, `chart_view` | Chart geometry and gestures, content, and painting on `ui.canvas` |
| `widgets`, `*_view` | Palette, controls and page layout |
| `host`, `bridge`, `frame` | JSON messages, their byte channel, and the Wasm exports |
| `fixtures`, `testing` | Contract fixtures and the headless screen for tests |

## Host page

`web/boot.js` holds the only JavaScript of this package. It loads the Wasm module, sends requests, reads and writes the location hash, and supplies the time zone. Each message is JSON tagged by `type`:

| Direction | Messages |
| --- | --- |
| Host to dashboard | `hash`, `zone`, `response`, `failure` |
| Dashboard to host | `fetch`, `cancel`, `navigate` |

`boot({ request })` replaces the transport. `request(url, signal)` resolves to `{ status, body }`.

## Vendored files

`web/vendor/blood-ui-web/` holds the browser host of `ui.web`, unmodified, under the MIT license in its `LICENSE` file. The JavaScript comes from upstream commit `c1d2aff183ae94d6973ac76dc04fa130418a2fd3`, because the host shipped with Blood 0.0.22 does not draw canvas strokes. `ui.wgsl` is the shader of the 0.0.22 `ui` package (`linux/shaders.wgsl.inc`). Replace the directory with the files of the first release that contains that commit.

## Charts

- Drag horizontally to zoom, double-click to reset, and click a marker to open it.
- The charts of a session share cursor and zoom. Comparator charts do not.
- A missing sample breaks the line. A sample between two missing ones is drawn as a dot.
- Each pair of pixels keeps its first, lowest, highest and last sample, so spikes stay visible in long sessions.

## Sources

- [Blood language](https://blood-lang.org/)
- Blood UI guide, `docs/guide/ui.md`, and FFI guide, `docs/guide/ffi.md`, in the Blood repository
- `pkg/ui/README.md` and `pkg/ui/web/README.md` in the Blood repository
- Dashboard specification: `odd/tasks/ui-dashboard.md`
- Migration specification: `odd/tasks/blood-migration.md`
- Reference implementation: `ui/`
