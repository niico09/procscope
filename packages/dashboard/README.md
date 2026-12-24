# procscope.dashboard

The procscope dashboard, written in Blood and compiled to WebAssembly. It lists recorded sessions, shows one session in detail, and compares two of them. It replaced a TypeScript and uPlot dashboard that lived in `ui/` up to commit `aac1c6d`; comments that name files in `ui/` refer to it.

The package performs no I/O. It asks its host page for resources of the local HTTP API and draws the answers. The HTTP server is a separate package.

## Build

Run every command from the workspace root. This one builds `procscope` with the dashboard inside, as a single program that needs no other file:

```sh
packages/dashboard/tools/build.sh ./procscope
./procscope ui
```

It needs `wasm-ld` and Clang 19 or newer, whose `#embed` puts the files into the program. A fresh checkout must also have its packages: `blood pkg lock` once, and after changing a dependency.

The script compiles the WebAssembly module to `web/embed/surface.wasm`, builds the program, and removes the module again. Any other build, such as `blood build procscope.cli.main`, therefore has no dashboard, and `procscope ui` shows a page that says so. It can never serve an outdated one. If the script is killed, it leaves `web/embed/` behind and refuses to run until that directory is removed.

A new file of the page goes into `web/`, and into both lists in `web/embed.c`.

## Run on fixtures

```sh
blood build procscope.dashboard --cdylib --target wasm32-unknown-unknown \
  -o packages/dashboard/web/surface.wasm
```

`packages/dashboard/web/` is then a complete static site. Git ignores the Wasm file, and `procscope` never embeds this copy. Serve the directory with any static file server and open `demo/`. The page answers every request from `demo/responses.json`, which holds the contract fixtures of `fixtures.blood`. `index.html` sends the same requests to `/api` on its own origin.

## Test

This command runs every test of the workspace. Arguments go to `blood test`, for example `procscope.dashboard` for this package only:

```sh
packages/dashboard/tools/test.sh
```

On Linux with desktop development headers installed (Wayland, X11, D-Bus), plain `blood test` runs the other packages but refuses every test that reaches `ui`. It prints `GNU-style inline assembly is disabled` for each C source and ends with a count such as `passed=156 failed=0 skipped=0 refused=136`. The C sources of `ui` use inline assembly when they find those headers, which Blood 0.0.22 does not allow. The script runs the same tests with a compiler root that lacks them. On other machines both commands do the same.

Tests need no browser. View tests lay out the real application on a headless scene, act on it by element identity, and read its text and outgoing messages.

The end-to-end check does need one. It records two real runs with a built program, serves them, and compares the screen of a headless Chromium with the API. Any console error, policy violation or failed request fails it. It needs Node.js 22 or newer, no package, and takes about ten seconds:

```sh
node packages/dashboard/tools/e2e.mjs ./procscope [directory for screenshots]
```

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
| `web/web`, `web/embed.c` | The package `procscope.dashboard.web`: the files of the page, embedded in the program |
| `fixtures`, `testing` | Contract fixtures and the headless screen for tests |

## Host page

`web/boot.js` holds the JavaScript of this package. `web/main.js` only starts it, because the content security policy of the server refuses inline scripts. `boot.js` loads the Wasm module, sends requests, reads and writes the location hash, and supplies the time zone. Each message is JSON tagged by `type`:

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
- A sample without a value breaks the line, and a value between two such samples is drawn as a dot.
- Two runs, or two subprocesses, are rarely sampled at the same times. A line goes straight on where only others were sampled, and never reaches beyond its own first and last sample.
- The pointer moves a cursor line, which shows no values.
- Each pair of pixels keeps its lowest and highest sample, so spikes stay visible in long sessions. Level stretches are one stroke.
- The Canvas 2D fallback of the browser host paints every stroke again on each pointer move, so its cost grows with the number of strokes.

## Sources

- [Blood language](https://blood-lang.org/)
- [C23 `#embed`](https://en.cppreference.com/w/c/preprocessor/embed)
- [Chrome DevTools Protocol](https://chromedevtools.github.io/devtools-protocol/)
- Blood UI guide, `docs/guide/ui.md`, and FFI guide, `docs/guide/ffi.md`, in the Blood repository
- `pkg/ui/README.md` and `pkg/ui/web/README.md` in the Blood repository
- Dashboard specification: `odd/tasks/ui-dashboard.md`
- Migration specification: `odd/tasks/blood-migration.md`
- [Original dashboard](https://github.com/niico09/procscope/tree/aac1c6d/ui)
