// captures/act.ts against a scripted protocol session: a target the page replaces while it is looked up is looked up
// again, and the input is sent once.
import { describe, expect, it } from 'vitest'
import { act } from '../captures/act'

/** A protocol error as the capture browser's session raises it. */
const protocolError = (message: string) =>
  Object.assign(new Error(JSON.stringify({ code: -32000, message })), {
    cdp: { code: -32000, message }
  })

/**
 * A page with one button "Buy", whose lookup answers as `fail` says on each call of a method (its nth call failing
 * with the error given), and records every call.
 */
function page(
  fail: Record<string, (call: number) => Error | null> = {},
  /** Whether nothing is drawn pressed, on the nth look after a tap. */
  releasedOn: (call: number) => boolean = () => true
) {
  const calls: string[] = []
  const counts = new Map<string, number>()
  const session = {
    send: async (method: string) => {
      calls.push(method)
      const call = (counts.get(method) ?? 0) + 1
      counts.set(method, call)
      const error = fail[method]?.(call)
      if (error) throw error
      switch (method) {
        case 'DOM.getDocument':
          return { root: { nodeId: 1 } }
        case 'Accessibility.queryAXTree':
          return {
            nodes: [
              {
                ignored: false,
                role: { value: 'button' },
                name: { value: 'Buy' },
                backendDOMNodeId: 7
              }
            ]
          }
        case 'DOM.getBoxModel':
          return { model: { border: [0, 0, 10, 0, 10, 10, 0, 10] } }
        case 'DOM.resolveNode':
          return { object: { objectId: 'buy' } }
        case 'Runtime.callFunctionOn':
          return { result: { value: null } }
        case 'Runtime.evaluate':
          return { result: { value: releasedOn(call) } }
        default:
          return {}
      }
    }
  }
  const presses = () => calls.filter((method) => method === 'Input.dispatchMouseEvent').length
  const touches = () => calls.filter((method) => method === 'Input.dispatchTouchEvent').length
  return { session, calls, presses, touches }
}

const BUY = { click: { role: 'button', name: 'Buy' } }
const at = { touch: false, timeout: 2_000, viewport: 'desktop' }

describe('when the target is replaced while it is looked up', () => {
  it.each([
    ['scrolled to', 'DOM.scrollIntoViewIfNeeded', 'No node with given id found'],
    ['resolved', 'DOM.resolveNode', 'No node found for given backend id'],
    ['looked in', 'Accessibility.queryAXTree', 'Could not find node with given id'],
    ['detached', 'DOM.scrollIntoViewIfNeeded', 'Node is detached from document']
  ])('should look it up again once it is %s, and press it once', async (_, method, message) => {
    const { session, presses, calls } = page({
      [method]: (call) => (call === 1 ? protocolError(message) : null)
    })
    await act(session, BUY, at)
    expect(calls.filter((called) => called === 'DOM.getDocument')).toHaveLength(2)
    // A move, a press and a release: one click.
    expect(presses()).toBe(3)
  })

  it('should name it once the time runs out with it replaced on every lookup, having pressed nothing', async () => {
    const { session, presses } = page({
      'DOM.resolveNode': () => protocolError('No node with given id found')
    })
    await expect(act(session, BUY, { ...at, timeout: 300 })).rejects.toThrow(
      'button "Buy" was replaced while it was looked up'
    )
    expect(presses()).toBe(0)
  })
})

describe('when the lookup or the input fails otherwise', () => {
  it('should fail at once on another protocol error, having pressed nothing', async () => {
    const { session, presses, calls } = page({
      'DOM.resolveNode': () => protocolError('Internal error')
    })
    await expect(act(session, BUY, at)).rejects.toThrow('Internal error')
    expect(calls.filter((called) => called === 'DOM.getDocument')).toHaveLength(1)
    expect(presses()).toBe(0)
  })

  it('should not send the input again when the input itself fails on a replaced node', async () => {
    const { session, presses } = page({
      'Input.dispatchMouseEvent': (call) =>
        call === 2 ? protocolError('No node with given id found') : null
    })
    await expect(act(session, BUY, at)).rejects.toThrow('No node with given id found')
    // The move, then the press that failed: nothing after it, and no second click.
    expect(presses()).toBe(2)
  })
})

describe('when a tap leaves its target drawn pressed for a moment', () => {
  const tap = { ...at, touch: true, viewport: 'mobile' }

  it('should wait until nothing is drawn pressed, touching and moving nothing else', async () => {
    const { session, calls, touches, presses } = page({}, (call) => call >= 3)
    await act(session, BUY, tap)
    expect(calls.filter((called) => called === 'Runtime.evaluate')).toHaveLength(3)
    // One touch start and one touch end: no second touch, and no mouse.
    expect(touches()).toBe(2)
    expect(presses()).toBe(0)
    expect(calls.at(-1)).toBe('Runtime.evaluate')
  })

  it('should name the target once it stays drawn pressed past the wait', async () => {
    const { session, touches } = page({}, () => false)
    await expect(act(session, BUY, tap)).rejects.toThrow(
      'button "Buy" stayed drawn pressed (:active) 2000 ms after the tap'
    )
    expect(touches()).toBe(2)
  })

  it('should not wait after a click: the mouse is released at once', async () => {
    const { session, calls } = page({}, () => false)
    await act(session, BUY, at)
    expect(calls).not.toContain('Runtime.evaluate')
  })
})
