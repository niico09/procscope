// Connects the dashboard to what only a page can provide: requests, location and time zone.
// It holds no application logic; it moves JSON messages between the Wasm module and the browser.

const encoder = new TextEncoder()
const decoder = new TextDecoder()

// Sends one GET request. Replaceable, so that the dashboard can run on fixtures.
async function httpRequest(url, signal) {
  const response = await fetch(url, { signal, headers: { accept: 'application/json' } })
  return { status: response.status, body: await response.text() }
}

export async function boot({ request = httpRequest } = {}) {
  const surface = mountSurface()
  const channel = new Channel(surface, request)
  // The ui.web host starts when it is imported and keeps the module instance to itself, so its
  // exports are wrapped on the way in.
  const instantiate = WebAssembly.instantiate
  WebAssembly.instantiate = async (bytes, imports) => {
    WebAssembly.instantiate = instantiate
    const { module, instance } = await instantiate.call(WebAssembly, bytes, imports)
    return { module, instance: { exports: channel.attach(instance.exports) } }
  }
  await import('./vendor/blood-ui-web/host.js')
}

function mountSurface() {
  document.body.insertAdjacentHTML('afterbegin', `
    <div id="surface" data-height="auto" data-capture-scroll="true" role="application" aria-label="procscope dashboard">
      <canvas id="back"></canvas>
      <canvas id="labels"></canvas>
      <div id="access"></div>
    </div>
    <p id="error" role="alert" hidden></p>`)
  return document.getElementById('surface')
}

class Channel {
  #surface
  #request
  #exports = null
  #handle = 0n
  #inFlight = new Map()
  #pointer = { clientX: -1, clientY: -1, isPrimary: true }

  constructor(surface, request) {
    this.#surface = surface
    this.#request = request
    surface.addEventListener('pointermove', event => { if (event.isTrusted) this.#pointer = event })
  }

  attach(exports) {
    this.#exports = exports
    return {
      ...exports,
      open_surface: (...args) => {
        this.#handle = exports.open_surface(...args)
        this.#send({ type: 'zone', changes: zoneChanges() })
        this.#send({ type: 'hash', hash: location.hash })
        addEventListener('hashchange', () => this.#deliver({ type: 'hash', hash: location.hash }))
        return this.#handle
      },
      step_surface: (...args) => {
        const stepped = exports.step_surface(...args)
        queueMicrotask(() => this.#drain())
        return stepped
      },
    }
  }

  #deliver(message) {
    this.#send(message)
    // An idle host only paints after input, so repeat the last pointer position.
    this.#surface.dispatchEvent(new PointerEvent('pointermove', this.#pointer))
  }

  #send(message) {
    const { blood_alloc, blood_free, memory, deliver_message } = this.#exports
    const data = encoder.encode(JSON.stringify(message))
    const at = blood_alloc(data.length, 16) >>> 0
    if (!at) throw Error('Out of memory delivering a message')
    new Uint8Array(memory.buffer, at, data.length).set(data)
    const accepted = deliver_message(this.#handle, at, data.length)
    blood_free(at, data.length)
    if (!accepted) throw Error(`The dashboard rejected a ${message.type} message`)
  }

  #drain() {
    for (const message of this.#receive()) {
      if (message.type === 'navigate') location.hash = message.hash
      else if (message.type === 'cancel') this.#cancel(message.id)
      else if (message.type === 'fetch') this.#fetch(message.id, message.url)
    }
  }

  #receive() {
    const { blood_alloc, blood_free, memory, drain_messages } = this.#exports
    let capacity = 4096
    for (;;) {
      const at = blood_alloc(capacity, 16) >>> 0
      if (!at) throw Error('Out of memory collecting messages')
      const length = drain_messages(this.#handle, at, capacity) >>> 0
      const text = length <= capacity ? decoder.decode(new Uint8Array(memory.buffer, at, length)) : null
      blood_free(at, capacity)
      if (text !== null) return length === 0 ? [] : JSON.parse(text)
      capacity = length
    }
  }

  #cancel(id) {
    this.#inFlight.get(id)?.abort()
    this.#inFlight.delete(id)
  }

  async #fetch(id, url) {
    const controller = new AbortController()
    this.#inFlight.set(id, controller)
    let message
    try {
      message = { type: 'response', id, ...await this.#request(url, controller.signal) }
    } catch (error) {
      message = { type: 'failure', id, message: error instanceof Error ? error.message : String(error) }
    }
    if (this.#inFlight.delete(id)) this.#deliver(message)
  }
}

// UTC offsets of the viewer's zone, as the days on which they change.
function zoneChanges() {
  const changes = []
  const last = new Date().getFullYear() + 10
  const dayMs = 86_400_000
  for (let day = 0; ; day++) {
    const utc = new Date(day * dayMs)
    if (utc.getUTCFullYear() > last) return changes
    const midnight = new Date(utc.getUTCFullYear(), utc.getUTCMonth(), utc.getUTCDate())
    const offset = -midnight.getTimezoneOffset()
    if (changes.at(-1)?.offset_min !== offset) changes.push({ day, offset_min: offset })
  }
}
