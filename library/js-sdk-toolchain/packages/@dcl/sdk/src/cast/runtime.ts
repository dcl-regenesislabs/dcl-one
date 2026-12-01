import type { Command, Effect, Event, Packet, Role, State, Track } from './machine'
import { contain, init, step } from './machine'

/** Everything the reducer's effects need from an explorer. */
export type Io = {
  now(): number
  frame(fn: () => void): (() => void) | void
  realm(): Promise<{ baseUrl: string; preview: boolean; address: string }>
  tracks(): Promise<readonly Track[]>
  packets(): Promise<readonly Packet[]>
  fetch(method: string, url: string, body?: string): Promise<{ status: number; body: string }>
  topic(on: boolean): void | Promise<unknown>
  publish(data: string): void | Promise<unknown>
  screen(entity: number, src: string): void
  video(entity: number): { stamp: number; state: number } | undefined
  /** The entity's width and height; `to` sets them. */
  box(entity: number, to?: readonly [number, number]): readonly [number, number]
}

/** The role decides what the handle can send: a viewer nothing, an admin Cast commands, the owner key commands too. */
export type Cast<R extends Role> = {
  readonly state: State
  onChange(fn: (state: State) => void): () => void
  /**
   * Shows the stream on this entity's VideoPlayer; the first one reports the video state. The screen
   * keeps the shape of the picture inside the size it has now; `fit: false` leaves its size alone.
   */
  show(screen: number, fit?: boolean): void
  close(): void
} & (R extends 'viewer' ? unknown : { send(cmd: Command<R>): void })

// The clock and the reads' bookkeeping move every second: a scene is told of everything else.
const QUIET = ['now', 'seq', 'stamp', 'sync']
const shown = (state: State) => JSON.stringify(state, (key, value) => (QUIET.includes(key) ? undefined : value))

export function open<R extends Role>(role: R, io: Io): Cast<R> {
  let [state, effects] = init(role, io.now())
  let last = shown(state)
  let wake = 0
  let src = ''
  let ratio = 0
  let closed = false
  let stopFrame: (() => void) | void
  const screens: number[] = []
  const boxes = new Map<number, readonly [number, number]>()
  const listeners: ((state: State) => void)[] = []
  // A runtime read that fails is a lost answer: the reducer reads again on its own schedule.
  const lost = () => undefined
  const failed = () => ({ status: 0, body: '' })

  function settle(fn: () => unknown) {
    try {
      const out = fn()
      if (out && typeof (out as PromiseLike<unknown>).then === 'function') Promise.resolve(out).catch(lost)
    } catch {
      // Effect failures must not break the reducer loop or frame update.
    }
  }

  function run(f: Effect): unknown {
    switch (f.tag) {
      case 'realm':
        return io
          .realm()
          .then((r) => send({ tag: 'realm', ...r }))
          .catch(lost)
      case 'tracks':
        return io
          .tracks()
          .then((tracks) => send({ tag: 'tracks', seq: f.seq, tracks: Array.isArray(tracks) ? tracks : [] }))
          .catch(lost)
      case 'packets':
        return io
          .packets()
          .then((packets) => send({ tag: 'packets', seq: f.seq, packets: Array.isArray(packets) ? packets : [] }))
          .catch(lost)
      case 'fetch':
        return io
          .fetch(f.method, f.url, f.body)
          .catch(failed)
          .then((r) => send({ tag: 'answer', seq: f.seq, of: f.of, status: r?.status ?? 0, body: r?.body ?? '' }))
          .catch(lost)
      case 'topic':
        return settle(() => io.topic(f.on))
      case 'publish':
        return settle(() => io.publish(f.data))
      case 'screen':
        src = f.src
        return screens.forEach((screen) => settle(() => io.screen(screen, src)))
      case 'fit':
        ratio = f.ratio
        return boxes.forEach((box, screen) => settle(() => io.box(screen, contain(box, ratio))))
      case 'wake':
        wake = f.at
    }
  }

  function send(e: Event) {
    const before = state
    ;[state, effects] = step(state, e)
    effects.forEach(run)
    if (state === before || last === (last = shown(state))) return
    for (const fn of [...listeners]) {
      try {
        fn(state)
      } catch {
        // Isolate listener errors so other listeners, pending promises and the frame loop keep running.
      }
    }
  }

  effects.forEach(run)
  stopFrame = io.frame(() => {
    if (closed) return
    try {
      const v = screens.length ? io.video(screens[0]) : undefined
      if (v) send({ tag: 'video', ...v })
      if (io.now() >= wake) send({ tag: 'tick', now: io.now() })
    } catch {
      // Never propagate frame-tick errors into the engine update loop.
    }
  })
  const cast: Cast<'owner'> = {
    get state() {
      return state
    },
    onChange(fn) {
      if (closed) return () => undefined
      listeners.push(fn)
      return () => {
        const i = listeners.indexOf(fn)
        if (i >= 0) listeners.splice(i, 1)
      }
    },
    show(screen, fit = true) {
      if (closed) return
      if (!screens.includes(screen)) {
        screens.push(screen)
        if (src) settle(() => io.screen(screen, src))
      }
      if (fit) {
        if (!boxes.has(screen)) boxes.set(screen, io.box(screen))
        if (ratio) settle(() => io.box(screen, contain(boxes.get(screen)!, ratio)))
      } else if (boxes.has(screen)) {
        const original = boxes.get(screen)!
        boxes.delete(screen)
        if (ratio) settle(() => io.box(screen, original))
      }
    },
    close() {
      if (closed) return
      closed = true
      send({ tag: 'close' })
      settle(() => stopFrame?.())
      stopFrame = undefined
      if (src) screens.forEach((screen) => settle(() => io.screen(screen, '')))
      if (ratio) boxes.forEach((box, screen) => settle(() => io.box(screen, box)))
      screens.length = 0
      boxes.clear()
      listeners.length = 0
    },
    send: (cmd) => send({ tag: 'command', cmd })
  }
  // One object serves every role: the type withholds `send`, and the reducer refuses a command above the role.
  return cast as unknown as Cast<R>
}
