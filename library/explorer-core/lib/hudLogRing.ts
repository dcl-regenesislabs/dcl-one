/**
 * Bounded in-memory ring buffer of HUD JS console output and uncaught errors for the `/debug`
 * diagnostic bundle (web only; on native CEF `on_console_message` already forwards HUD logs into
 * engine tracing).
 *
 * Hot-path design:
 * - O(1) circular ring storing numeric `Date.now()` timestamps (ISO formatting deferred to read).
 * - Skips engine `tracing-wasm` `console.log('%cINFO%c ...')` calls on web so engine logs are not
 *   duplicated or scanned on the page thread.
 * - Zero-allocation fast path for single-string calls; lazy ancestor tracking and incremental
 *   `MAX_LINE_CHARS` bounding (slicing nested strings/keys before `JSON.stringify`, short-circuiting
 *   typed arrays and `ArrayBuffer`, iterating plain objects via `for...in`) with a re-entrancy guard.
 * - Defers credential scrubbing and single-pass control/bidi sanitization until `readHudLogs()`.
 */

const MAX_LINES = 500
const MAX_LINE_CHARS = 4096
const MAX_DEPTH = 6
const REDACTED = 'REDACTED'

type HudLogLevel = 'debug' | 'log' | 'info' | 'warn' | 'error'

interface HudLogEntry {
  time: number
  level: HudLogLevel
  text: string
}

const LEVELS: readonly HudLogLevel[] = ['debug', 'log', 'info', 'warn', 'error']

// Matches tracing-wasm output on web (deploy/web/engine/boot.js:245-256).
const ENGINE_WASM_LOG_RE = /^%c(?:TRACE|DEBUG|INFO|WARN|ERROR)%c/

// Anchored on the keyword (no leading wildcard prefix) to avoid quadratic backtracking on long
// backslash runs, and never matches across newlines so an unclosed quote stays single-line.
const FIELD_RE =
  /(\b(?:access_token|accesstoken|privatekey|private_key|signature)(?:\\*")?\s*[:=]\s*)((?:\\*"))(?:\\[^\r\n]|[^"\\\r\n])*?(?:\2|(?=\r|\n|$))/gi
const QUERY_RE = /(\b(?:access_token|accesstoken)=)([^\s&#"'`\\<>)\]},;]+)/gi
const BEARER_RE = /(\bBearer\s+)([^\s"'`\\<>)\]},;]+)/gi
const BASE64_RE = /[A-Za-z0-9+/_-]{24,}={0,2}/g

// Single-pass match for \r\n, lone \r, C0/C1 controls (except \t and \n), line/paragraph
// separators, and Unicode Bidi_Control characters (ALM, LRM, RLM, overrides, isolates).
// eslint-disable-next-line no-control-regex
const SANITIZE_RE = /\r\n|[\r\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\u200e\u200f\u2028\u2029\u202a-\u202e\u2066-\u2069\u061c]/g

function decodesPrivateKey(blob: string): boolean {
  const normalized = blob.replace(/-/g, '+').replace(/_/g, '/').replace(/=+$/, '')
  const trimmed = normalized.slice(0, normalized.length - (normalized.length % 4))
  if (trimmed.length < 24 || typeof atob !== 'function') return false
  try {
    const decoded = atob(trimmed).toLowerCase()
    return decoded.includes('privatekey') || decoded.includes('private_key')
  } catch {
    return false
  }
}

/** Replaces known credential values (tokens, private keys, signatures, identity blobs) with `REDACTED`. */
export function scrubCredentials(text: string): string {
  if (!text) return text
  let out = text.replace(FIELD_RE, (match, prefix: string, quote: string) => {
    const endsWithQuote = match.endsWith(quote) && match.length >= prefix.length + quote.length * 2
    const inner = match.slice(prefix.length + quote.length, endsWithQuote ? match.length - quote.length : match.length)
    return inner.length === 0 ? match : `${prefix}${quote}${REDACTED}${endsWithQuote ? quote : ''}`
  })
  out = out.replace(QUERY_RE, `$1${REDACTED}`)
  out = out.replace(BEARER_RE, `$1${REDACTED}`)
  out = out.replace(BASE64_RE, (blob) => (decodesPrivateKey(blob) ? REDACTED : blob))
  return out
}

/** Escapes control, line-separator, and bidi characters while normalizing `\r\n` to `\n`. */
export function sanitizeControlChars(text: string): string {
  if (!text) return text
  return text.replace(SANITIZE_RE, (m) => {
    if (m === '\r\n') return '\n'
    if (m === '\r') return '\\r'
    return `\\u{${m.codePointAt(0)!.toString(16)}}`
  })
}

function sanitizeRenderLine(text: string): string {
  return sanitizeControlChars(text.trimEnd()).replace(/\n/g, '\n    ')
}

interface BoundedWriter {
  out: string
  truncated: boolean
  readonly limit: number
  ancestors: Set<object> | null
}

function appendBounded(writer: BoundedWriter, text: string): void {
  if (writer.truncated) return
  const remaining = writer.limit - writer.out.length
  if (text.length <= remaining) {
    writer.out += text
  } else {
    writer.out += text.slice(0, remaining)
    writer.truncated = true
  }
}

function appendJsonString(writer: BoundedWriter, text: string): void {
  if (writer.truncated) return
  const remaining = writer.limit - writer.out.length
  if (text.length > remaining) {
    // Slice before JSON.stringify so megabyte nested strings/keys never allocate full copies.
    appendBounded(writer, JSON.stringify(text.slice(0, remaining)))
    writer.truncated = true
  } else {
    appendBounded(writer, JSON.stringify(text))
  }
}

function writeValue(writer: BoundedWriter, value: unknown, depth: number): void {
  if (writer.truncated) return
  try {
    if (typeof value === 'string') {
      if (depth === 0) appendBounded(writer, value)
      else appendJsonString(writer, value)
      return
    }
    if (value === null || value === undefined || typeof value !== 'object') {
      appendBounded(writer, typeof value === 'bigint' ? value.toString() : String(value))
      return
    }
    if (value instanceof Error) {
      appendBounded(writer, value.stack || `${value.name}: ${value.message}`)
      return
    }
    if (ArrayBuffer.isView(value)) {
      const name = value.constructor?.name || 'TypedArray'
      const count = 'length' in value && typeof value.length === 'number' ? value.length : value.byteLength
      appendBounded(writer, `${name}(${count})`)
      return
    }
    if (value instanceof ArrayBuffer) {
      appendBounded(writer, `ArrayBuffer(${value.byteLength})`)
      return
    }
    if (value instanceof Date) {
      appendBounded(writer, Number.isNaN(value.getTime()) ? 'Invalid Date' : value.toISOString())
      return
    }
    if (value instanceof URL) {
      appendBounded(writer, value.href)
      return
    }
    if (value instanceof RegExp) {
      appendBounded(writer, value.toString())
      return
    }
    if (writer.ancestors?.has(value)) {
      appendBounded(writer, '"[Circular]"')
      return
    }
    if (depth >= MAX_DEPTH) {
      appendBounded(writer, Array.isArray(value) ? '"[Array]"' : '"[Object]"')
      return
    }
    const ancestors = writer.ancestors ?? (writer.ancestors = new Set<object>())
    ancestors.add(value)
    try {
      if (Array.isArray(value)) {
        appendBounded(writer, '[')
        for (let i = 0; i < value.length && !writer.truncated; i += 1) {
          if (i > 0) appendBounded(writer, ',')
          writeValue(writer, value[i], depth + 1)
        }
        appendBounded(writer, ']')
        return
      }
      if (value instanceof Set) {
        appendBounded(writer, `Set(${value.size})[`)
        let first = true
        for (const item of value) {
          if (writer.truncated) break
          if (!first) appendBounded(writer, ',')
          first = false
          writeValue(writer, item, depth + 1)
        }
        appendBounded(writer, ']')
        return
      }
      if (value instanceof Map) {
        appendBounded(writer, `Map(${value.size}){`)
        let first = true
        for (const [k, v] of value) {
          if (writer.truncated) break
          if (!first) appendBounded(writer, ',')
          first = false
          writeValue(writer, k, depth + 1)
          appendBounded(writer, '=>')
          writeValue(writer, v, depth + 1)
        }
        appendBounded(writer, '}')
        return
      }
      appendBounded(writer, '{')
      let first = true
      for (const key in value) {
        if (writer.truncated) break
        if (!Object.prototype.hasOwnProperty.call(value, key)) continue
        let prop: unknown
        try {
          prop = (value as Record<string, unknown>)[key]
        } catch {
          prop = '[Unreadable]'
        }
        if (prop === undefined || typeof prop === 'function' || typeof prop === 'symbol') continue
        if (!first) appendBounded(writer, ',')
        first = false
        appendJsonString(writer, key)
        appendBounded(writer, ':')
        writeValue(writer, prop, depth + 1)
      }
      appendBounded(writer, '}')
    } finally {
      ancestors.delete(value)
    }
  } catch {
    appendBounded(writer, '[Unreadable]')
  }
}

function formatArgsBounded(args: readonly unknown[]): string {
  if (args.length === 1 && typeof args[0] === 'string') {
    const s = args[0]
    return s.length > MAX_LINE_CHARS ? `${s.slice(0, MAX_LINE_CHARS)}…` : s
  }
  const writer: BoundedWriter = { out: '', truncated: false, limit: MAX_LINE_CHARS, ancestors: null }
  for (let i = 0; i < args.length && !writer.truncated; i += 1) {
    if (i > 0) appendBounded(writer, ' ')
    writeValue(writer, args[i], 0)
  }
  return writer.truncated ? `${writer.out}…` : writer.out
}

const ring: (HudLogEntry | undefined)[] = new Array<HudLogEntry | undefined>(MAX_LINES)
let ringHead = 0
let ringCount = 0
let dropped = 0
let installed = false
let recording = false
let originals: Partial<Record<HudLogLevel, (...args: unknown[]) => void>> = {}
let onError: ((event: ErrorEvent) => void) | null = null
let onRejection: ((event: PromiseRejectionEvent) => void) | null = null

function record(level: HudLogLevel, args: readonly unknown[]): void {
  if (recording) return
  recording = true
  try {
    const entry: HudLogEntry = { time: Date.now(), level, text: formatArgsBounded(args) }
    if (ringCount < MAX_LINES) {
      ring[(ringHead + ringCount) % MAX_LINES] = entry
      ringCount += 1
    } else {
      ring[ringHead] = entry
      ringHead = (ringHead + 1) % MAX_LINES
      dropped += 1
    }
  } finally {
    recording = false
  }
}

/** Wraps `console.*` and window error events once per page load so `/debug` can copy HUD logs. */
export function installHudLogRing(): void {
  if (installed) return
  installed = true
  for (const level of LEVELS) {
    const orig = console[level].bind(console)
    originals[level] = console[level]
    console[level] = (...args: unknown[]) => {
      orig(...args)
      // Skip engine tracing-wasm console.log lines on web: /scene_logs --all-scenes already holds them.
      if (level === 'log' && typeof args[0] === 'string' && args[0].startsWith('%c') && ENGINE_WASM_LOG_RE.test(args[0])) {
        return
      }
      try {
        record(level, args)
      } catch {
        /* never break caller logging */
      }
    }
  }
  if (typeof window !== 'undefined') {
    onError = (event: ErrorEvent) => {
      try {
        record('error', ['[window.error]', event.error ?? event.message])
      } catch {
        /* never break global error dispatch */
      }
    }
    onRejection = (event: PromiseRejectionEvent) => {
      try {
        record('error', ['[unhandledrejection]', event.reason])
      } catch {
        /* never break global rejection dispatch */
      }
    }
    window.addEventListener('error', onError)
    window.addEventListener('unhandledrejection', onRejection)
  }
}

/** Renders all buffered HUD console lines, oldest first, scrubbing credentials on read. */
export function readHudLogs(): string {
  const header = `lines=${ringCount} dropped=${dropped}`
  if (ringCount === 0) return header
  const out = new Array<string>(ringCount + 1)
  out[0] = header
  for (let i = 0; i < ringCount; i += 1) {
    const entry = ring[(ringHead + i) % MAX_LINES]!
    const scrubbed = scrubCredentials(entry.text)
    const cut = scrubbed.length > MAX_LINE_CHARS ? `${scrubbed.slice(0, MAX_LINE_CHARS)}…` : scrubbed
    out[i + 1] = `${new Date(entry.time).toISOString()} [hud] ${entry.level} ${sanitizeRenderLine(cut)}`
  }
  return out.join('\n')
}

/** Restores the original console methods and clears buffered entries (for tests). */
export function resetHudLogRing(): void {
  if (installed) {
    for (const level of LEVELS) {
      const orig = originals[level]
      if (orig) console[level] = orig
    }
    if (typeof window !== 'undefined') {
      if (onError) window.removeEventListener('error', onError)
      if (onRejection) window.removeEventListener('unhandledrejection', onRejection)
    }
    originals = {}
    onError = null
    onRejection = null
    installed = false
  }
  recording = false
  ring.fill(undefined)
  ringHead = 0
  ringCount = 0
  dropped = 0
}
