// Checks a built procscope from recording to screen: it records two runs, serves them and reads the
// dashboard in a headless Chromium, comparing what the screen shows with what the API answers.
//
// Usage: node packages/dashboard/tools/e2e.mjs <procscope binary> [directory for screenshots]
// Needs Node.js 22 or newer and Chromium, named by $CHROMIUM or found as `chromium`.
//
// The binary runs from a copy in an empty directory, so it cannot depend on files beside it. All
// data lives in a new temporary directory.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { copyFile, mkdir, mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { Browser } from './browser.mjs'

const MARK = 'opened the settings'
const EARLY_LOG = 'a: step 0'
const LATE_LOG = 'a: last words'
// Subprocesses that start and end at different times, and a few logs on both streams.
const TARGET_A = `echo "${EARLY_LOG}"; sleep 6 & (sleep 1; echo "a: warning" >&2; exec sleep 2) & ` +
  `for i in 1 2 3; do sleep 0.5; echo "a: step $i"; done; ` +
  `timeout 1 sh -c 'while :; do :; done'; wait; echo "${LATE_LOG}"`
const TARGET_B = `echo "b: start"; sleep 3 & sleep 1; timeout 1 sh -c 'while :; do :; done'; wait`

const [binary, shots] = process.argv.slice(2)
if (!binary) throw Error('usage: node e2e.mjs <procscope binary> [directory for screenshots]')

const root = await mkdtemp(join(tmpdir(), 'procscope-e2e-'))
const program = join(root, 'bin', 'procscope')
const database = join(root, 'sessions.db')
const env = {
  PATH: process.env.PATH, HOME: root, XDG_DATA_HOME: join(root, 'data'), XDG_RUNTIME_DIR: join(root, 'runtime'),
}

function start(args) {
  const child = spawn(program, args, { cwd: root, env, stdio: ['ignore', 'pipe', 'pipe'] })
  child.output = ''
  for (const stream of [child.stdout, child.stderr]) stream.on('data', chunk => { child.output += chunk })
  child.ended = new Promise((resolve, reject) => { child.once('exit', resolve); child.once('error', reject) })
  return child
}

// A mark is refused until the run listens for it.
async function markWhenLive() {
  for (let left = 20; ; left--) {
    await sleep(100)
    const mark = start(['mark', '--db', database, MARK])
    if (await mark.ended === 0) return
    if (left === 0) throw Error(`the mark was refused: ${mark.output}`)
  }
}

async function record() {
  const b = start(['run', '--db', database, '--interval', '500ms', '--tag', 'after', '--', 'sh', '-c', TARGET_B])
  assert.equal(await b.ended, 0, b.output)
  const a = start(['run', '--db', database, '--interval', '200ms', '--tag', 'before', '--', 'sh', '-c', TARGET_A])
  await markWhenLive()
  assert.equal(await a.ended, 0, a.output)
}

async function serve() {
  const server = start(['ui', '--db', database, '--port', '0'])
  for (let i = 0; i < 200; i++) {
    const url = server.output.match(/http:\S+\//)
    if (url) return { server, url: url[0] }
    await sleep(25)
  }
  throw Error(`procscope ui did not start: ${server.output}`)
}

// The number formats of format.blood, written again so that the screen is checked independently.
const MISSING = '—'
const percent = value => value === null ? MISSING : `${value.toFixed(1)}%`
function bytes(value) {
  if (value === null) return MISSING
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB']
  let unit = 0
  while (value >= 1024 && unit < units.length - 1) { value /= 1024; unit++ }
  return unit ? `${value.toFixed(1)} ${units[unit]}` : `${Math.round(value)} B`
}
function delta(value) {
  if (value === null) return MISSING
  const size = Math.abs(value).toFixed(1)
  return `${size === '0.0' ? '' : value > 0 ? '+' : '-'}${size}%`
}
const FORMATS = { rss_bytes: bytes, pss_bytes: bytes, vram_bytes: bytes, cpu_pct: percent, gpu_pct: percent, peak_count: value => value === null ? MISSING : `${Math.floor(value + 0.5)}` }
const NAMES = { rss_bytes: 'RAM RSS', pss_bytes: 'RAM PSS', vram_bytes: 'VRAM', cpu_pct: 'CPU %', gpu_pct: 'GPU %', peak_count: 'Peaks' }

const has = (shown, text) => shown.some(item => item.text === text)
// The texts of the line that starts with `first`, from left to right; the last such line if several.
function lineOf(shown, first) {
  const start = shown.filter(item => item.text === first).at(-1)
  return start && shown.filter(item => Math.abs(item.y - start.y) < 2 && item.x >= start.x).sort((a, b) => a.x - b.x).map(item => item.text)
}

async function check(browser, url) {
  const api = async path => {
    const response = await fetch(`${url}api/${path}`)
    assert.equal(response.status, 200, path)
    return response.json()
  }
  const shoot = async name => { if (shots) await browser.screenshot(join(resolve(shots), `${name}.png`)) }
  const step = text => console.log(`ok    ${text}`)

  const runs = await api('runs')
  const a = runs.find(run => run.tag === 'before')
  const b = runs.find(run => run.tag === 'after')
  assert.deepEqual([runs.length, a.interval_ms, b.interval_ms], [2, 200, 500])

  await browser.send('Page.navigate', { url })
  const list = await browser.until('both runs', shown => has(shown, '2 runs') && shown)
  for (const caption of ['Max RAM', 'Max CPU', 'Max GPU', 'Alerts']) assert.equal(list.filter(item => item.text === caption).length, 2)
  for (const run of runs) {
    for (const text of [run.tag, bytes(run.max_rss_bytes), percent(run.max_cpu_pct), `run · ${run.interval_ms} ms`]) {
      assert(has(list, text), `the list does not show ${text}`)
    }
  }
  await shoot('list')
  step('the list shows the peaks of both runs')

  await browser.clickControl('Tag')
  await browser.type('bef')
  await browser.until('one run', shown => has(shown, '1 run') && has(shown, 'before') && !has(shown, 'after'))
  step('the tag filter leaves one run')

  await browser.clickControl('sh')
  await browser.waitFor('Memory (RSS / PSS)')
  const { processes } = await api(`runs/${a.id}`)
  const events = await api(`runs/${a.id}/events`)
  const logs = await api(`runs/${a.id}/logs`)
  assert(processes.length >= 4, 'the run has several subprocesses')
  const detail = await browser.texts()
  for (const text of ['Tag: before', 'Interval: 200 ms', 'Exit code: 0', MARK]) assert(has(detail, text), `the detail does not show ${text}`)
  for (const process of processes.slice(0, 4)) assert(has(detail, `${process.pid}`), `the detail does not show process ${process.pid}`)
  for (const line of logs) assert(has(detail, line.line), `the detail does not show the log line ${line.line}`)
  await shoot('detail')
  step('the detail shows the subprocesses, events and logs of the API')

  await browser.clickControl('Per subprocess')
  await browser.waitFor('Memory (PSS per subprocess)')
  const series = (await api(`runs/${a.id}/process-samples`)).processes
  const legend = await browser.texts()
  for (const { name, pid } of series) assert(has(legend, `${name} (#${pid})`), `the legend does not show ${name} (#${pid})`)
  // The canvas squeezes a text that is wider than its box; long command lines must be cut instead.
  const squeezed = legend.filter(item => item.squeeze > 1.5 && item.text.length > 1).map(item => item.text)
  assert(squeezed.length === 0, `squeezed texts: ${squeezed.join(' | ')}`)
  await browser.mouse('mouseMoved', 400, 300)
  await shoot('per-subprocess')
  await browser.mouse('mouseMoved', 5, 5)
  step('every subprocess has a line')

  const mark = events.find(event => event.kind === 'mark')
  const near = logs.filter(line => Math.abs(line.t_ms - mark.t_ms) <= 3000)
  assert(near.some(line => line.line === EARLY_LOG) && !near.some(line => line.line === LATE_LOG))
  const row = await browser.waitFor(MARK)
  await browser.click(row.x + 5, row.y)
  // Each nearby line is now shown twice: next to the marker and in the whole log.
  const times = (shown, text) => shown.filter(item => item.text === text).length
  await browser.until('the logs around the mark', shown =>
    has(shown, 'Logs within ±3 s') && near.every(({ line }) => times(shown, line) === 2) && times(shown, LATE_LOG) < 2)
  step('clicking an event shows only the logs around it')

  await browser.clickControl('Sessions')
  await browser.waitFor(/^\d runs?$/)
  await browser.send('Page.navigate', { url: `${url}#/compare?a=${a.id}&b=${b.id}` })
  const compare = await browser.until('the statistics', shown => has(shown, 'Peaks') && shown)
  const { table } = await api(`compare?a=${a.id}&b=${b.id}`)
  assert.equal(table.length, 6)
  for (const row of table) {
    const format = FORMATS[row.metric]
    const stats = ['p50', 'p95', 'max']
    assert.deepEqual(lineOf(compare, NAMES[row.metric]), [
      NAMES[row.metric], ...stats.map(stat => format(row.a[stat])), ...stats.map(stat => format(row.b[stat])),
      ...stats.map(stat => delta(row.delta_pct[stat])),
    ])
  }
  await shoot('compare')
  step('the comparator shows the statistics of the API')

  assert.deepEqual(browser.problems, [])
  step('no console error, policy violation or failed request')
}

let server, browser
try {
  await mkdir(join(root, 'bin'))
  await mkdir(env.XDG_RUNTIME_DIR, { mode: 0o700 })
  await copyFile(binary, program)
  if (shots) await mkdir(shots, { recursive: true })
  await record()
  const served = await serve()
  server = served.server
  browser = await Browser.open({ height: 1900 })
  await check(browser, served.url)
} finally {
  await browser?.close()
  if (server) { server.kill('SIGINT'); await server.ended }
  await rm(root, { recursive: true, force: true })
}
