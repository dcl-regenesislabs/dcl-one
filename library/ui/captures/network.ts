// The HTTP(S) requests a capture makes, held at the browser target so they include every window the page opens: the
// page's own origin is served, the scenario answers the paths it declares, and no other HTTP(S) request gets out. A page
// (or a window it opens) going elsewhere is a handoff: recorded by origin and path, answered 204 so the app stays as it
// was, and its window closed. Any other HTTP(S) request out is refused, which the page sees as a failed request and the
// run reads in `refused`. WebSocket connections are not held here.
import type { CaptureAnswer } from './flow'
import { handoffOf } from './flow'

type TargetInfo = { targetId: string; type: string; openerId?: string }
type Paused = {
  requestId: string
  request: { url: string; method?: string }
  frameId?: string
  resourceType: string
}
type Message = {
  id?: number
  method?: string
  params?: { targetInfo?: TargetInfo; targetId?: string } & Partial<Paused>
  result?: unknown
  error?: { message: string }
}

export type Network = {
  /** The answers for the flow about to run. */
  answer(answers: readonly CaptureAnswer[]): void
  /** The handoffs since the last call, in order. */
  takeHandoffs(): string[]
  /** Every request refused, with the frame it came from. */
  readonly refused: readonly { url: string; frameId?: string }[]
  /** Every request that could not be answered as held, with what failed: the request itself is failed too. */
  readonly failures: readonly string[]
  /** Once every request paused so far is answered, continued or failed. */
  settled(): Promise<void>
  /** Closes each window the page opened that is still open, once each is gone. */
  closePopups(): Promise<void>
  close(): Promise<void>
}

const CALL_TIMEOUT = 30_000

/** Holds the browser behind `socketUrl` to `origin` (the page's), for the page target `page` and the windows it opens. */
export async function holdNetwork(
  socketUrl: string,
  origin: string,
  page: string
): Promise<Network> {
  const socket = new WebSocket(socketUrl)
  await new Promise<void>((resolve, reject) => {
    socket.addEventListener('open', () => resolve(), { once: true })
    socket.addEventListener(
      'error',
      () => reject(new Error('Could not reach the capture browser target')),
      {
        once: true
      }
    )
  })
  let serial = 0
  const pending = new Map<number, (message: Message) => void>()
  const send = <T = unknown>(method: string, params: Record<string, unknown> = {}) =>
    new Promise<T>((resolve, reject) => {
      if (socket.readyState !== WebSocket.OPEN)
        return reject(new Error(`${method}: the browser target closed`))
      const id = ++serial
      const timer = setTimeout(() => {
        pending.delete(id)
        reject(new Error(`${method}: no answer in ${CALL_TIMEOUT / 1000} s`))
      }, CALL_TIMEOUT)
      pending.set(id, (message) => {
        clearTimeout(timer)
        pending.delete(id)
        if (message.error) reject(new Error(`${method}: ${message.error.message}`))
        else resolve(message.result as T)
      })
      socket.send(JSON.stringify({ id, method, params }))
    })

  let answers: readonly CaptureAnswer[] = []
  let handoffs: string[] = []
  const refused: { url: string; frameId?: string }[] = []
  const failures: string[] = []
  // Windows the page opened: their top frame's id is their target's. `open` is those not closed yet, and `closing` what
  // waits for one to go.
  const opened = new Set<string>()
  const open = new Set<string>()
  const closing = new Map<string, () => void>()
  const addOpened = (targetId: string) => {
    opened.add(targetId)
    open.add(targetId)
  }
  const gone = (targetId: string) => {
    open.delete(targetId)
    closing.get(targetId)?.()
    closing.delete(targetId)
  }
  const isOpened = async (frameId: string) => {
    if (opened.has(frameId)) return true
    // The window's first request can come before its creation is reported: ask.
    const info = await send<{ targetInfo: TargetInfo }>('Target.getTargetInfo', {
      targetId: frameId
    }).catch(() => null)
    if (info?.targetInfo?.type === 'page' && info.targetInfo.openerId === page) addOpened(frameId)
    return opened.has(frameId)
  }
  // Requests paused and not answered yet, and what waits for there to be none.
  let inFlight = 0
  let idle: (() => void)[] = []

  const paused = async ({ requestId, request, frameId, resourceType }: Paused) => {
    const url = new URL(request.url)
    if (url.origin === origin) {
      const answer = answers.find((candidate) =>
        candidate.path.endsWith('*')
          ? url.pathname.startsWith(candidate.path.slice(0, -1))
          : url.pathname === candidate.path
      )
      if (!answer) return send('Fetch.continueRequest', { requestId })
      // An answer with no body (a 204) is empty; null, false and 0 are bodies of their own.
      const body = answer.body === undefined ? '' : JSON.stringify(answer.body)
      return send('Fetch.fulfillRequest', {
        requestId,
        responseCode: answer.status ?? 200,
        responseHeaders: [{ name: 'content-type', value: 'application/json' }],
        body: Buffer.from(body).toString('base64')
      })
    }
    if (url.protocol === 'data:' || url.protocol === 'blob:')
      return send('Fetch.continueRequest', { requestId })
    const leaving = resourceType === 'Document' && frameId !== undefined
    const fromOpened = leaving && frameId !== page && (await isOpened(frameId!))
    if (leaving && (frameId === page || fromOpened)) {
      handoffs.push(handoffOf(request.url))
      // No content: the page that asked stays as it is.
      await send('Fetch.fulfillRequest', { requestId, responseCode: 204, responseHeaders: [] })
      if (fromOpened) await send('Target.closeTarget', { targetId: frameId }).catch(() => undefined)
      return
    }
    refused.push({ url: request.url, frameId })
    return send('Fetch.failRequest', { requestId, errorReason: 'BlockedByClient' })
  }

  socket.addEventListener('message', (event) => {
    const message = JSON.parse(String(event.data)) as Message
    if (message.id) return pending.get(message.id)?.(message)
    if (message.method === 'Target.targetCreated') {
      const info = message.params?.targetInfo
      if (info?.type === 'page' && info.openerId === page) addOpened(info.targetId)
    } else if (message.method === 'Target.targetDestroyed') {
      if (message.params?.targetId) gone(message.params.targetId)
    } else if (message.method === 'Fetch.requestPaused') {
      const request = message.params as Paused
      inFlight++
      paused(request)
        .catch(async (error: unknown) => {
          // Recorded with the request it was for, and the request failed rather than left paused, so the step that made
          // it fails on what went wrong, not on a page that never settles.
          failures.push(
            `${request.request.method ?? 'GET'} ${request.request.url}: ${error instanceof Error ? error.message : String(error)}`
          )
          await send('Fetch.failRequest', {
            requestId: request.requestId,
            errorReason: 'Failed'
          }).catch(() => undefined)
        })
        .finally(() => {
          inFlight--
          if (inFlight) return
          const waiting = idle
          idle = []
          for (const resolve of waiting) resolve()
        })
    }
  })
  await send('Target.setDiscoverTargets', { discover: true })
  // The browser opens a tab of its own as it starts (its new-tab page, which asks Google's servers for its bar). It is
  // closed before anything is held, so every request held is the capture page's or a window's it opened.
  const { targetInfos } = await send<{ targetInfos: TargetInfo[] }>('Target.getTargets')
  for (const info of targetInfos)
    if (info.type === 'page' && info.targetId !== page && info.openerId !== page)
      await send('Target.closeTarget', { targetId: info.targetId }).catch(() => undefined)
  await send('Fetch.enable', { patterns: [{ urlPattern: '*' }] })

  return {
    answer: (next) => {
      answers = next
    },
    takeHandoffs: () => {
      const taken = handoffs
      handoffs = []
      return taken
    },
    refused,
    failures,
    settled: () =>
      inFlight ? new Promise<void>((resolve) => void idle.push(resolve)) : Promise.resolve(),
    closePopups: async () => {
      await Promise.all(
        [...open].map(
          (targetId) =>
            new Promise<void>((resolve) => {
              closing.set(targetId, resolve)
              // One already gone answers with an error, and was or will be reported destroyed.
              send('Target.closeTarget', { targetId }).catch(() => gone(targetId))
            })
        )
      )
    },
    close: async () => {
      for (const resolve of pending.values()) resolve({ error: { message: 'closed' } })
      pending.clear()
      if (socket.readyState === WebSocket.OPEN) {
        socket.close()
        await new Promise((resolve) => socket.addEventListener('close', resolve, { once: true }))
      }
    }
  }
}
