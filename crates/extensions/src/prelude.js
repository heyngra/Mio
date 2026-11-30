(() => {
  const H = globalThis.__host
  const g = globalThis
  delete g.__host
  const def = (name, value) => Object.defineProperty(g, name, { value, writable: true, configurable: true, enumerable: false })
  const lock = (name, value) => Object.defineProperty(g, name, { value, writable: false, configurable: false, enumerable: false })

  def('self', g)
  def('window', g)

  const fmt = a => {
    if (typeof a === 'string') return a
    if (a instanceof Error) return a.stack || a.message || String(a)
    try { return typeof a === 'object' && a !== null ? JSON.stringify(a) : String(a) } catch { return String(a) }
  }
  const log = level => (...args) => H.log(level, args.map(fmt).join(' '))
  def('console', {
    log: log('log'), info: log('info'), debug: log('debug'), warn: log('warn'), error: log('error'), trace: log('trace'),
    table: log('log'), dir: log('log'), group() {}, groupEnd() {}, time() {}, timeEnd() {}, assert() {},
  })

  def('queueMicrotask', fn => { Promise.resolve().then(fn) })
  def('structuredClone', v => (v === undefined ? v : JSON.parse(JSON.stringify(v))))
  def('performance', { now: () => Date.now() - start, timeOrigin: Date.now() })
  const start = Date.now()

  const B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/'
  def('btoa', input => {
    const s = String(input)
    let out = ''
    for (let i = 0; i < s.length; i += 3) {
      const a = s.charCodeAt(i), b = s.charCodeAt(i + 1), c = s.charCodeAt(i + 2)
      if (a > 255 || b > 255 || c > 255) throw new DOMException('The string to be encoded contains characters outside of the Latin1 range.', 'InvalidCharacterError')
      const n = (a << 16) | ((b || 0) << 8) | (c || 0)
      out += B64[(n >> 18) & 63] + B64[(n >> 12) & 63]
      out += i + 1 < s.length ? B64[(n >> 6) & 63] : '='
      out += i + 2 < s.length ? B64[n & 63] : '='
    }
    return out
  })
  def('atob', input => {
    const s = String(input).replace(/[\t\n\f\r ]+/g, '').replace(/=+$/, '')
    if (s.length % 4 === 1 || /[^A-Za-z0-9+/]/.test(s)) throw new DOMException('The string to be decoded is not correctly encoded.', 'InvalidCharacterError')
    let out = ''
    let bits = 0, acc = 0
    for (let i = 0; i < s.length; i++) {
      acc = (acc << 6) | B64.indexOf(s[i])
      bits += 6
      if (bits >= 8) { bits -= 8; out += String.fromCharCode((acc >> bits) & 255) }
    }
    return out
  })

  class DOMException extends Error {
    constructor(message = '', name = 'Error') { super(message); Object.defineProperty(this, 'name', { value: name, configurable: true }) }
    get code() { return { AbortError: 20, TimeoutError: 23, InvalidCharacterError: 5 }[this.name] || 0 }
  }
  def('DOMException', DOMException)

  class Event {
    constructor(type, init = {}) { this.type = String(type); this.defaultPrevented = false; this.cancelable = !!init.cancelable; this.target = null }
    preventDefault() { if (this.cancelable) this.defaultPrevented = true }
  }
  class EventTarget {
    #listeners = new Map()
    addEventListener(type, fn, opts) {
      if (typeof fn !== 'function' && !(fn && typeof fn.handleEvent === 'function')) return
      const list = this.#listeners.get(type) || []
      if (!list.some(l => l.fn === fn)) list.push({ fn, once: !!(opts && typeof opts === 'object' && opts.once) })
      this.#listeners.set(type, list)
    }
    removeEventListener(type, fn) {
      const list = this.#listeners.get(type)
      if (list) this.#listeners.set(type, list.filter(l => l.fn !== fn))
    }
    dispatchEvent(event) {
      event.target = this
      for (const l of [...(this.#listeners.get(event.type) || [])]) {
        if (l.once) this.removeEventListener(event.type, l.fn)
        if (typeof l.fn === 'function') l.fn.call(this, event); else l.fn.handleEvent(event)
      }
      const on = this['on' + event.type]
      if (typeof on === 'function') on.call(this, event)
      return !event.defaultPrevented
    }
  }
  def('Event', Event)
  def('EventTarget', EventTarget)

  class AbortSignal extends EventTarget {
    aborted = false
    reason = undefined
    onabort = null
    throwIfAborted() { if (this.aborted) throw this.reason }
    static abort(reason) { const s = new AbortSignal(); s.#abort(reason); return s }
    static timeout(ms) { const s = new AbortSignal(); setTimeout(() => s.#abort(new DOMException('The operation timed out.', 'TimeoutError')), ms); return s }
    #abort(reason) {
      if (this.aborted) return
      this.aborted = true
      this.reason = reason === undefined ? new DOMException('This operation was aborted', 'AbortError') : reason
      this.dispatchEvent(new Event('abort'))
    }
    _abort(reason) { this.#abort(reason) }
  }
  class AbortController {
    signal = new AbortSignal()
    abort(reason) { this.signal._abort(reason) }
  }
  def('AbortSignal', AbortSignal)
  def('AbortController', AbortController)

  const timers = new Map()
  let timerId = 0
  def('setTimeout', (fn, ms = 0, ...args) => {
    const id = ++timerId
    timers.set(id, { fn, args, every: null })
    H.setTimer(id, Math.max(0, Number(ms) || 0))
    return id
  })
  def('setInterval', (fn, ms = 0, ...args) => {
    const id = ++timerId
    const every = Math.max(10, Number(ms) || 0)
    timers.set(id, { fn, args, every })
    H.setTimer(id, every)
    return id
  })
  const clear = id => { if (timers.delete(id)) H.clearTimer(id) }
  def('clearTimeout', clear)
  def('clearInterval', clear)
  def('setImmediate', (fn, ...args) => g.setTimeout(fn, 0, ...args))
  def('clearImmediate', clear)
  lock('__timerFire', id => {
    const t = timers.get(id)
    if (!t) return
    if (t.every === null) timers.delete(id); else H.setTimer(id, t.every)
    t.fn(...t.args)
  })

  const toBuffer = input => {
    if (input instanceof ArrayBuffer) return input
    if (ArrayBuffer.isView(input)) return input.buffer.slice(input.byteOffset, input.byteOffset + input.byteLength)
    throw new TypeError('The provided value is not an ArrayBuffer or view')
  }
  class TextEncoder {
    get encoding() { return 'utf-8' }
    encode(s = '') { return new Uint8Array(H.utf8Encode(String(s))) }
    encodeInto(s, dest) {
      const bytes = this.encode(s)
      const n = Math.min(bytes.length, dest.length)
      dest.set(bytes.subarray(0, n))
      return { read: s.length, written: n }
    }
  }
  class TextDecoder {
    constructor(label = 'utf-8', options = {}) {
      const l = String(label).toLowerCase()
      if (l !== 'utf-8' && l !== 'utf8' && l !== 'unicode-1-1-utf-8') throw new RangeError(`The "${label}" encoding is not supported`)
      this.fatal = !!options.fatal
    }
    get encoding() { return 'utf-8' }
    decode(input) { return input === undefined ? '' : H.utf8Decode(toBuffer(input), this.fatal) }
  }
  def('TextEncoder', TextEncoder)
  def('TextDecoder', TextDecoder)

  const formEncode = s => encodeURIComponent(s).replace(/%20/g, '+').replace(/[!'()~]/g, c => '%' + c.charCodeAt(0).toString(16).toUpperCase())
  const formDecode = s => {
    const t = s.replace(/\+/g, ' ')
    try { return decodeURIComponent(t) } catch { return t.replace(/%([0-9a-f]{2})/gi, (_, h) => String.fromCharCode(parseInt(h, 16))) }
  }
  class URLSearchParams {
    #list = []
    #url = null
    constructor(init = '') {
      if (init instanceof URLSearchParams) this.#list = init.#list.map(p => [...p])
      else if (typeof init === 'string') this.#parse(init)
      else if (init && typeof init[Symbol.iterator] === 'function') for (const [k, v] of init) this.#list.push([String(k), String(v)])
      else if (init && typeof init === 'object') for (const k of Object.keys(init)) this.#list.push([k, String(init[k])])
    }
    #parse(s) {
      this.#list = []
      for (const part of s.replace(/^\?/, '').split('&')) {
        if (!part) continue
        const i = part.indexOf('=')
        this.#list.push(i < 0 ? [formDecode(part), ''] : [formDecode(part.slice(0, i)), formDecode(part.slice(i + 1))])
      }
    }
    _attach(url, search) { this.#url = url; this.#parse(search) }
    #changed() { if (this.#url) this.#url._searchFromParams(this.toString()) }
    get size() { return this.#list.length }
    append(k, v) { this.#list.push([String(k), String(v)]); this.#changed() }
    delete(k, v) { this.#list = this.#list.filter(p => !(p[0] === String(k) && (v === undefined || p[1] === String(v)))); this.#changed() }
    get(k) { const p = this.#list.find(p => p[0] === String(k)); return p ? p[1] : null }
    getAll(k) { return this.#list.filter(p => p[0] === String(k)).map(p => p[1]) }
    has(k, v) { return this.#list.some(p => p[0] === String(k) && (v === undefined || p[1] === String(v))) }
    set(k, v) {
      k = String(k); v = String(v)
      const i = this.#list.findIndex(p => p[0] === k)
      if (i < 0) this.#list.push([k, v])
      else { this.#list[i][1] = v; this.#list = this.#list.filter((p, j) => j <= i || p[0] !== k) }
      this.#changed()
    }
    sort() { this.#list.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0)); this.#changed() }
    forEach(fn, thisArg) { for (const [k, v] of this.#list) fn.call(thisArg, v, k, this) }
    *keys() { for (const p of this.#list) yield p[0] }
    *values() { for (const p of this.#list) yield p[1] }
    *entries() { for (const p of this.#list) yield [p[0], p[1]] }
    [Symbol.iterator]() { return this.entries() }
    toString() { return this.#list.map(([k, v]) => formEncode(k) + '=' + formEncode(v)).join('&') }
  }
  def('URLSearchParams', URLSearchParams)

  const parseUrl = (url, base) => {
    const json = H.urlParse(String(url), base === undefined || base === null ? null : String(base))
    if (json === null) throw new TypeError(`Invalid URL: ${url}`)
    return JSON.parse(json)
  }
  class URL {
    #p
    #params
    constructor(url, base) {
      this.#p = parseUrl(url, base)
      this.#params = new URLSearchParams()
      this.#params._attach(this, this.#p.search)
    }
    static canParse(url, base) { try { parseUrl(url, base); return true } catch { return false } }
    static parse(url, base) { try { return new URL(url, base) } catch { return null } }
    _searchFromParams(s) { this.#set({ search: s ? '?' + s : '' }, false) }
    #set(change, resync = true) {
      const p = { ...this.#p, ...change }
      const auth = p.username ? p.username + (p.password ? ':' + p.password : '') + '@' : ''
      const host = p.hostname + (p.port ? ':' + p.port : '')
      const search = p.search && p.search !== '?' ? (p.search[0] === '?' ? p.search : '?' + p.search) : ''
      const hash = p.hash && p.hash !== '#' ? (p.hash[0] === '#' ? p.hash : '#' + p.hash) : ''
      this.#p = parseUrl(`${p.protocol}//${auth}${host}${p.pathname}${search}${hash}`)
      if (resync) this.#params._attach(this, this.#p.search)
    }
    get href() { return this.#p.href }
    set href(v) { this.#p = parseUrl(v); this.#params._attach(this, this.#p.search) }
    get origin() { return this.#p.origin }
    get protocol() { return this.#p.protocol }
    set protocol(v) { v = String(v); this.#set({ protocol: v.endsWith(':') ? v : v + ':' }) }
    get username() { return this.#p.username }
    set username(v) { this.#set({ username: String(v) }) }
    get password() { return this.#p.password }
    set password(v) { this.#set({ password: String(v) }) }
    get host() { return this.#p.host }
    set host(v) { const [hostname, port = ''] = String(v).split(':'); this.#set({ hostname, port }) }
    get hostname() { return this.#p.hostname }
    set hostname(v) { this.#set({ hostname: String(v) }) }
    get port() { return this.#p.port }
    set port(v) { this.#set({ port: String(v) }) }
    get pathname() { return this.#p.pathname }
    set pathname(v) { v = String(v); this.#set({ pathname: v[0] === '/' ? v : '/' + v }) }
    get search() { return this.#p.search }
    set search(v) { this.#set({ search: String(v) }) }
    get hash() { return this.#p.hash }
    set hash(v) { this.#set({ hash: String(v) }) }
    get searchParams() { return this.#params }
    toString() { return this.#p.href }
    toJSON() { return this.#p.href }
  }
  def('URL', URL)

  class Headers {
    #map = new Map()
    constructor(init) {
      if (init instanceof Headers) init.forEach((v, k) => this.append(k, v))
      else if (Array.isArray(init)) for (const [k, v] of init) this.append(k, v)
      else if (init && typeof init === 'object') for (const k of Object.keys(init)) this.append(k, init[k])
    }
    append(k, v) { k = String(k).toLowerCase(); const list = this.#map.get(k) || []; list.push(String(v)); this.#map.set(k, list) }
    delete(k) { this.#map.delete(String(k).toLowerCase()) }
    get(k) { const l = this.#map.get(String(k).toLowerCase()); return l ? l.join(', ') : null }
    getSetCookie() { return [...(this.#map.get('set-cookie') || [])] }
    has(k) { return this.#map.has(String(k).toLowerCase()) }
    set(k, v) { this.#map.set(String(k).toLowerCase(), [String(v)]) }
    forEach(fn, thisArg) { for (const [k, v] of this.entries()) fn.call(thisArg, v, k, this) }
    *keys() { for (const [k] of this.entries()) yield k }
    *values() { for (const [, v] of this.entries()) yield v }
    *entries() { for (const k of [...this.#map.keys()].sort()) yield [k, this.get(k)] }
    [Symbol.iterator]() { return this.entries() }
  }
  def('Headers', Headers)

  const bodyBytes = body => {
    if (body === undefined || body === null) return null
    if (typeof body === 'string') return H.utf8Encode(body)
    if (body instanceof URLSearchParams) return H.utf8Encode(body.toString())
    if (body instanceof ArrayBuffer || ArrayBuffer.isView(body)) return toBuffer(body).slice(0)
    return H.utf8Encode(String(body))
  }

  class Body {
    #bytes
    #used = false
    constructor(body) { this.#bytes = bodyBytes(body) }
    get body() { return this.#bytes === null ? null : {} }
    get bodyUsed() { return this.#used }
    _take() {
      if (this.#used) throw new TypeError('Body has already been consumed')
      this.#used = true
      return this.#bytes || new ArrayBuffer(0)
    }
    _peek() { return this.#bytes }
    async arrayBuffer() { return this._take().slice(0) }
    async bytes() { return new Uint8Array(this._take().slice(0)) }
    async text() { return H.utf8Decode(this._take(), false) }
    async json() { return JSON.parse(await this.text()) }
    async formData() { throw new TypeError('formData() is not supported') }
    async blob() { throw new TypeError('blob() is not supported') }
  }

  class Request extends Body {
    constructor(input, init = {}) {
      const from = input instanceof Request ? input : null
      super(init.body !== undefined ? init.body : from ? from._peek() : null)
      this.url = from ? from.url : String(input)
      this.method = String(init.method || (from && from.method) || 'GET').toUpperCase()
      this.headers = new Headers(init.headers || (from && from.headers))
      this.signal = init.signal || (from && from.signal) || undefined
      if (typeof init.body === 'string' && !this.headers.has('content-type')) this.headers.set('content-type', 'text/plain;charset=UTF-8')
      if (init.body instanceof URLSearchParams && !this.headers.has('content-type')) this.headers.set('content-type', 'application/x-www-form-urlencoded;charset=UTF-8')
    }
    clone() { return new Request(this) }
  }
  def('Request', Request)

  const MAKE = Symbol('response')
  class Response extends Body {
    constructor(body = null, init = {}) {
      super(body)
      const status = init.status === undefined ? 200 : Number(init.status)
      if (init[MAKE] !== true && (status < 200 || status > 599)) throw new RangeError('The status provided is outside the range [200, 599]')
      this.status = status
      this.statusText = init.statusText === undefined ? '' : String(init.statusText)
      this.headers = new Headers(init.headers)
      this.url = init.url || ''
      this.redirected = false
      this.type = 'basic'
    }
    get ok() { return this.status >= 200 && this.status < 300 }
    clone() { const peek = this._peek(); return new Response(peek === null ? null : peek.slice(0), { status: this.status, statusText: this.statusText, headers: this.headers, url: this.url, [MAKE]: true }) }
    static json(data, init = {}) {
      const headers = new Headers(init.headers)
      if (!headers.has('content-type')) headers.set('content-type', 'application/json')
      return new Response(JSON.stringify(data), { ...init, headers })
    }
    static error() { return new Response(null, { status: 0, [MAKE]: true }) }
  }
  def('Response', Response)

  const pending = new Map()
  let fetchId = 0
  def('fetch', (input, init = {}) => new Promise((resolve, reject) => {
    let req
    try { req = new Request(input, init) } catch (e) { return reject(e) }
    const signal = req.signal
    if (signal && signal.aborted) return reject(signal.reason)
    let url
    try { url = new URL(req.url).href } catch { return reject(new TypeError(`Failed to parse URL from ${req.url}`)) }
    const id = ++fetchId
    const entry = { resolve, reject, signal, onabort: null }
    if (signal) {
      entry.onabort = () => { pending.delete(id); reject(signal.reason) }
      signal.addEventListener('abort', entry.onabort)
    }
    pending.set(id, entry)
    const headers = [...req.headers.entries()]
    try {
      H.fetch(id, url, req.method, JSON.stringify(headers), req._peek())
    } catch (e) {
      pending.delete(id)
      if (signal && entry.onabort) signal.removeEventListener('abort', entry.onabort)
      reject(e)
    }
  }))
  lock('__fetchDone', (id, ok, meta, buffer) => {
    const entry = pending.get(id)
    if (!entry) return
    pending.delete(id)
    if (entry.signal) entry.signal.removeEventListener('abort', entry.onabort)
    if (!ok) return entry.reject(new TypeError(meta))
    const m = JSON.parse(meta)
    const headers = new Headers()
    for (const [k, v] of m.headers) headers.append(k, v)
    entry.resolve(new Response(buffer, { status: m.status, statusText: m.statusText, headers, url: m.url, [MAKE]: true }))
  })

  const databases = new Map()
  const idbRequest = (work) => {
    const request = { result: undefined, error: null, onsuccess: null, onerror: null, readyState: 'pending', _l: {} }
    request.addEventListener = (type, fn) => { (request._l[type] ||= []).push(fn) }
    request.removeEventListener = (type, fn) => { request._l[type] = (request._l[type] || []).filter(f => f !== fn) }
    const fire = (type) => {
      const event = { type, target: request }
      if (typeof request['on' + type] === 'function') request['on' + type](event)
      for (const fn of request._l[type] || []) fn(event)
    }
    request._fire = fire
    Promise.resolve().then(() => {
      try { request.result = work(request); request.readyState = 'done'; request._fire('success') } catch (e) { request.error = e; request.readyState = 'done'; request._fire('error') }
    })
    return request
  }
  const copy = v => (v === undefined ? v : JSON.parse(JSON.stringify(v)))
  class IDBObjectStore {
    constructor(name, data) { this.name = name; this._data = data }
    get(key) { return idbRequest(() => copy(this._data.get(key))) }
    getAll() { return idbRequest(() => [...this._data.values()].map(copy)) }
    getAllKeys() { return idbRequest(() => [...this._data.keys()]) }
    count() { return idbRequest(() => this._data.size) }
    put(value, key) { return idbRequest(() => { this._data.set(key, copy(value)); return key }) }
    add(value, key) { return idbRequest(() => { if (this._data.has(key)) throw new DOMException('Key already exists', 'ConstraintError'); this._data.set(key, copy(value)); return key }) }
    delete(key) { return idbRequest(() => { this._data.delete(key) }) }
    clear() { return idbRequest(() => { this._data.clear() }) }
  }
  class IDBDatabase {
    constructor(name, record) { this.name = name; this._record = record; this.version = record.version }
    get objectStoreNames() { return [...this._record.stores.keys()] }
    createObjectStore(name) { const data = new Map(); this._record.stores.set(name, data); return new IDBObjectStore(name, data) }
    transaction(names, mode = 'readonly') {
      const list = Array.isArray(names) ? names : [names]
      const tx = { mode, oncomplete: null, onerror: null, abort() {} }
      tx.objectStore = name => {
        const data = this._record.stores.get(name)
        if (!data) throw new DOMException(`No object store named ${name}`, 'NotFoundError')
        return new IDBObjectStore(name, data)
      }
      tx.objectStoreNames = list
      return tx
    }
    close() {}
  }
  def('indexedDB', {
    open(name, version = 1) {
      let record = databases.get(name)
      const upgrade = !record || record.version < version
      if (!record) { record = { version, stores: new Map() }; databases.set(name, record) } else if (upgrade) record.version = version
      const database = new IDBDatabase(name, record)
      const request = idbRequest(() => database)
      if (upgrade) {
        const fire = request._fire
        request._fire = type => { if (type === 'success' && typeof request.onupgradeneeded === 'function') request.onupgradeneeded({ type: 'upgradeneeded', target: request }); fire(type) }
      }
      return request
    },
    deleteDatabase(name) { return idbRequest(() => { databases.delete(name) }) },
  })

  const anitomy = async input => {
    const many = Array.isArray(input)
    const parsed = JSON.parse(H.anitomy(JSON.stringify(many ? input.map(String) : [String(input)])))
    return many ? parsed : parsed[0]
  }
  lock('__anitomyscript', anitomy)

  let source = null
  let loading = null
  const load = async (entry, settingsJson) => {
    const module = await import(entry)
    let candidate = module.default
    if (candidate === undefined) throw new Error('the module has no default export')
    if (typeof candidate === 'function') candidate = new candidate()
    if (candidate === null || typeof candidate !== 'object') throw new Error('the default export is not an object or a class')
    candidate.anitomyscript = anitomy
    const settings = JSON.parse(settingsJson)
    if (Object.keys(settings).length) candidate.settings = settings
    source = candidate
    return ''
  }
  lock('__init', (entry, settingsJson) => {
    loading = load(entry, settingsJson)
    return loading
  })
  lock('__setSettings', settingsJson => { if (source) source.settings = JSON.parse(settingsJson) })
  lock('__call', async (method, queryJson) => {
    if (!source && loading) await loading.catch(() => {})
    if (!source) throw new Error('the source is not loaded')
    if (method === 'validate') {
      const check = source.validate || source.test
      if (typeof check !== 'function') throw new Error("the source has neither 'validate' nor 'test'")
      return JSON.stringify(!!(await check.call(source)))
    }
    if (typeof source[method] !== 'function') throw new Error(`the source has no '${method}'`)
    const result = await source[method](JSON.parse(queryJson))
    return JSON.stringify(result === undefined ? [] : result)
  })
  lock('__run', (callId, fn, a, b) => {
    const finish = (ok, text) => H.done(callId, ok, text)
    const message = e => (e && e.message ? String(e.message) : String(e))
    let promise
    try { promise = Promise.resolve(g[fn](a, b)) } catch (e) { promise = Promise.reject(e) }
    promise.then(v => finish(true, String(v)), e => finish(false, message(e)))
  })
})()
