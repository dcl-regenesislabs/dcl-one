import { readHudLogs, sanitizeControlChars, scrubCredentials } from '@explorer-core/lib/hudLogRing'
import { isNativeHud } from '@hud-host'
import type { DebugSection } from './DebugPanel'

type RunCommand = (line: string) => Promise<string>

export const ENGINE_LOGS_COMMAND = '/scene_logs --all-scenes --client --severity info 1000'
const QUERY_TIMEOUT_MS = 5000

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

async function withTimeout<T>(promise: Promise<T>, label: string): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined
  try {
    return await Promise.race([
      promise,
      new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject(new Error(`${label} timed out after ${QUERY_TIMEOUT_MS}ms`)), QUERY_TIMEOUT_MS)
      })
    ])
  } finally {
    if (timer !== undefined) clearTimeout(timer)
  }
}

function formatJsonReply(raw: string): string {
  try {
    return JSON.stringify(JSON.parse(raw), null, 2)
  } catch {
    return raw
  }
}

function sanitizeSectionReply(raw: string): string {
  const clean = sanitizeControlChars(scrubCredentials(formatJsonReply(raw)))
  // Guard non-JSON replies against forging top-level `=== ... ===` bundle headers.
  return clean.replace(/^(===\s)/gm, '  $1')
}

function parseDebugSections(raw: string): { ok: true; sections: DebugSection[] } | { ok: false; error: string } {
  try {
    const parsed: unknown = JSON.parse(raw)
    if (!Array.isArray(parsed)) return { ok: false, error: 'Unexpected non-array /debug_panel reply' }
    return { ok: true, sections: parsed as DebugSection[] }
  } catch (error) {
    return { ok: false, error: errorMessage(error) }
  }
}

/** Collects a full diagnostic bundle: metadata, all `/debug` section snapshots, engine + scene logs, and (on web) HUD console logs. */
export async function buildDiagnosticLogs(run: RunCommand, existingSections?: DebugSection[]): Promise<string> {
  // Start engine + scene log collection immediately so it runs in parallel with /debug_panel.
  // Engine and scene logs are already credential-scrubbed and control-sanitized in Rust.
  const engineLogsPromise = withTimeout(run(ENGINE_LOGS_COMMAND), '/scene_logs').then(
    (raw) => raw,
    (error: unknown) => `Could not read engine logs: ${sanitizeControlChars(scrubCredentials(errorMessage(error)))}`
  )

  const sectionsResult = existingSections
    ? { ok: true as const, sections: existingSections }
    : await withTimeout(run('/debug_panel'), '/debug_panel').then(
        parseDebugSections,
        (error: unknown) => ({ ok: false as const, error: errorMessage(error) })
      )

  let sectionText: string
  if (!sectionsResult.ok) {
    sectionText = `Could not load debug sections: ${sanitizeControlChars(scrubCredentials(sectionsResult.error))}`
  } else {
    const uniqueQueries = [...new Set(sectionsResult.sections.map((s) => s.query))]
    const replies = new Map<string, string>()
    await Promise.all(
      uniqueQueries.map(async (query) => {
        try {
          const raw = await withTimeout(run(query), query)
          replies.set(query, sanitizeSectionReply(raw))
        } catch (error) {
          replies.set(query, `Error: ${sanitizeControlChars(scrubCredentials(errorMessage(error)))}`)
        }
      })
    )
    sectionText = sectionsResult.sections.length === 0
      ? '(no debug sections)'
      : sectionsResult.sections
          .map((section) => `--- ${section.title} (${section.query}) ---\n${replies.get(section.query) ?? ''}`)
          .join('\n\n')
  }

  const engineLogs = await engineLogsPromise
  const native = isNativeHud()
  const url = typeof location !== 'undefined' ? scrubCredentials(location.href) : ''
  const userAgent = typeof navigator !== 'undefined' ? navigator.userAgent : ''

  const parts = [
    '=== Decentraland Explorer Diagnostics ===',
    `timestamp: ${new Date().toISOString()}`,
    `host: ${native ? 'native' : 'web'}`,
    `url: ${url}`,
    `userAgent: ${userAgent}`,
    '',
    '=== Debug sections ===',
    sectionText,
    '',
    '=== Engine & scene logs ===',
    engineLogs
  ]
  // On native CEF, HUD console messages are already forwarded into the engine logs above.
  if (!native) {
    parts.push('', '=== HUD console logs ===', readHudLogs())
  }
  return parts.join('\n')
}

function execCommandCopy(text: string): boolean {
  if (typeof document === 'undefined' || typeof document.execCommand !== 'function') return false
  const area = document.createElement('textarea')
  area.value = text
  area.setAttribute('readonly', '')
  area.style.cssText = 'position:fixed;top:0;left:0;width:1px;height:1px;opacity:0;'
  document.body.appendChild(area)
  try {
    area.focus()
    area.select()
    return document.execCommand('copy')
  } catch {
    return false
  } finally {
    area.remove()
  }
}

async function writeTextWithFallback(text: string, priorError?: unknown): Promise<void> {
  let lastError = priorError
  if (typeof navigator !== 'undefined' && typeof navigator.clipboard?.writeText === 'function') {
    try {
      await navigator.clipboard.writeText(text)
      return
    } catch (error) {
      lastError = error
    }
  }
  if (execCommandCopy(text)) return
  throw lastError ?? new Error('Clipboard is unavailable')
}

/**
 * Copies text (or a Promise resolving to text) to the clipboard.
 *
 * When given a Promise and `ClipboardItem` + `navigator.clipboard.write` are available, the write
 * starts synchronously inside the caller's click gesture so Safari and Firefox keep user activation
 * intact across async command round-trips. Falls back to `writeText` and `execCommand('copy')`.
 */
export async function copyTextToClipboard(textOrPromise: string | Promise<string>): Promise<void> {
  if (
    typeof textOrPromise !== 'string' &&
    typeof navigator !== 'undefined' &&
    typeof navigator.clipboard?.write === 'function' &&
    typeof ClipboardItem === 'function'
  ) {
    const blobPromise = textOrPromise.then((text) => new Blob([text], { type: 'text/plain' }))
    void blobPromise.catch(() => {})
    try {
      await navigator.clipboard.write([new ClipboardItem({ 'text/plain': blobPromise })])
      return
    } catch (writeError) {
      const text = await textOrPromise
      return writeTextWithFallback(text, writeError)
    }
  }
  const text = await textOrPromise
  return writeTextWithFallback(text)
}
