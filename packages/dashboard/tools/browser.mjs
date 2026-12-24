// A headless Chromium with a fresh profile, driven over the DevTools protocol without any package.
// Every painted text is recorded, because the dashboard draws on a canvas.
import { spawn } from 'node:child_process'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'

// Runs in the page before its own scripts. The text layer is cleared at once and written later in
// one go, so what was written since the last clear is what the screen shows.
const RECORD_TEXT = `(() => {
  const shown = new Map(), proto = CanvasRenderingContext2D.prototype
  const { fillText, clearRect } = proto
  proto.clearRect = function (...args) { shown.set(this.canvas.id, []); return clearRect.apply(this, args) }
  proto.fillText = function (text, x, y, ...rest) {
    const squeeze = rest.length ? this.measureText(text).width / rest[0] : 1
    if (!shown.has(this.canvas.id)) shown.set(this.canvas.id, [])
    shown.get(this.canvas.id).push({ text, x, y, squeeze })
    return fillText.call(this, text, x, y, ...rest)
  }
  globalThis.shownTexts = () => [...shown.values()].flat()
})()`

export class Browser {
  #process
  #profile
  #socket
  #replies = new Map()
  #listeners = []
  #lastId = 0
  // Console errors, policy violations, exceptions and failed requests, in order.
  problems = []

  static async open({ width = 1400, height = 1500, executable = process.env.CHROMIUM ?? 'chromium' } = {}) {
    const browser = new Browser()
    browser.#profile = await mkdtemp(join(tmpdir(), 'procscope-chromium-'))
    browser.#process = spawn(executable, [
      '--headless=new', '--remote-debugging-port=0', `--user-data-dir=${browser.#profile}`, '--no-first-run',
      '--disable-background-networking', '--disable-component-update', '--disable-sync', 'about:blank',
    ], { stdio: ['ignore', 'ignore', 'pipe'] })
    try {
      const address = await browser.#debuggerAddress()
      const pages = await (await fetch(`http://${new URL(address).host}/json/list`)).json()
      await browser.#connect(pages.find(page => page.type === 'page').webSocketDebuggerUrl)
      browser.#watch()
      for (const domain of ['Page', 'Runtime', 'Log', 'Network']) await browser.send(`${domain}.enable`)
      await browser.send('Page.addScriptToEvaluateOnNewDocument', { source: RECORD_TEXT })
      await browser.send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: false })
    } catch (error) {
      await browser.close()
      throw error
    }
    return browser
  }

  async close() {
    this.#socket?.close()
    if (this.#process.exitCode === null) {
      const ended = new Promise(resolve => this.#process.once('exit', resolve))
      this.#process.kill()
      await ended
    }
    await rm(this.#profile, { recursive: true, force: true, maxRetries: 10 })
  }

  send(method, params = {}) {
    const id = ++this.#lastId
    this.#socket.send(JSON.stringify({ id, method, params }))
    return new Promise((resolve, reject) => this.#replies.set(id, { resolve, reject, method }))
  }

  async evaluate(expression) {
    const { result, exceptionDetails } = await this.send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true })
    if (exceptionDetails) throw Error(`${expression}: ${exceptionDetails.exception?.description ?? exceptionDetails.text}`)
    return result.value
  }

  // Everything the screen shows, as { text, x, y }.
  texts() { return this.evaluate('shownTexts()') }

  // Waits until `check`, given the texts on the screen, returns something, and returns that.
  async until(what, check) {
    const deadline = Date.now() + 10_000
    for (;;) {
      const found = check(await this.texts())
      if (found) return found
      if (Date.now() > deadline) {
        const shown = (await this.texts()).map(item => item.text).join(' | ')
        throw Error(`timed out waiting for ${what}; the screen shows: ${shown}; problems: ${this.problems.join('; ')}`)
      }
      await sleep(30)
    }
  }

  // Waits for a text that equals `wanted` or matches it.
  waitFor(wanted) {
    return this.until(String(wanted), shown =>
      shown.find(({ text }) => wanted instanceof RegExp ? wanted.test(text) : text === wanted))
  }

  async mouse(type, x, y, clickCount = 0) {
    await this.send('Input.dispatchMouseEvent', { type, x, y, button: clickCount ? 'left' : 'none', clickCount })
  }

  async click(x, y) {
    await this.mouse('mouseMoved', x, y)
    await this.mouse('mousePressed', x, y, 1)
    await this.mouse('mouseReleased', x, y, 1)
  }

  // Clicks the control whose accessible name is `name`; `nth` picks one of several.
  async clickControl(name, nth = 0) {
    const at = await this.evaluate(`(() => {
      const named = [...document.querySelectorAll('#access [aria-label]')].filter(c => c.getAttribute('aria-label') === ${JSON.stringify(name)})
      const box = named[${nth}]?.getBoundingClientRect()
      return box && { x: box.x + box.width / 2, y: box.y + box.height / 2 }
    })()`)
    if (!at) throw Error(`there is no control ${nth} named ${name}`)
    await this.click(at.x, at.y)
  }

  async type(text) { await this.send('Input.insertText', { text }) }

  async screenshot(path) {
    await sleep(100)
    const { data } = await this.send('Page.captureScreenshot', { format: 'png' })
    await writeFile(path, Buffer.from(data, 'base64'))
  }

  #debuggerAddress() {
    return new Promise((resolve, reject) => {
      let output = ''
      this.#process.once('error', reject)
      this.#process.once('exit', code => reject(Error(`Chromium ended with ${code}: ${output}`)))
      this.#process.stderr.on('data', chunk => {
        output += chunk
        const address = output.match(/DevTools listening on (ws:\S+)/)
        if (address) resolve(address[1])
      })
    })
  }

  #connect(url) {
    this.#socket = new WebSocket(url)
    this.#socket.onmessage = ({ data }) => {
      const message = JSON.parse(data)
      if (message.id === undefined) return this.#listeners.forEach(listener => listener(message))
      const { resolve, reject, method } = this.#replies.get(message.id)
      this.#replies.delete(message.id)
      if (message.error) reject(Error(`${method}: ${message.error.message}`))
      else resolve(message.result)
    }
    return new Promise((resolve, reject) => { this.#socket.onopen = resolve; this.#socket.onerror = reject })
  }

  #watch() {
    this.#listeners.push(({ method, params }) => {
      if (method === 'Runtime.exceptionThrown') {
        this.problems.push(`exception: ${params.exceptionDetails.exception?.description ?? params.exceptionDetails.text}`)
      } else if (method === 'Runtime.consoleAPICalled' && ['error', 'assert'].includes(params.type)) {
        this.problems.push(`console: ${params.args.map(arg => arg.value ?? arg.description).join(' ')}`)
      } else if (method === 'Log.entryAdded' && params.entry.level === 'error') {
        // Policy violations arrive here.
        this.problems.push(`${params.entry.source}: ${params.entry.text} ${params.entry.url ?? ''}`)
      } else if (method === 'Network.loadingFailed') {
        this.problems.push(`request failed: ${params.errorText} ${params.blockedReason ?? ''}`)
      } else if (method === 'Network.responseReceived' && params.response.status >= 400) {
        this.problems.push(`request answered ${params.response.status}: ${params.response.url}`)
      }
    })
  }
}
