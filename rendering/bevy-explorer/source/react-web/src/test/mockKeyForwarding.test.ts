// DOMAIN: the mock bridge's key relay (?mock=1, library/explorer-core/engine/mockBridge.ts) stands in for the
// engine, so it hears keys as the engine page forwards them (deploy/web/engine/boot.js): Tab off the canvas is focus
// navigation, and Space or Enter pressed on a focused control press it, not Jump or Chat. Other keys resolve to the
// engine's default bindings.

import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'vitest'
import { startMockBridge } from '@explorer-core/engine/mockBridge'
import { bridgeChannelName } from '@explorer-core/engine/protocol'

const actions: string[] = []
let stop: () => void
let channel: BroadcastChannel

beforeAll(() => {
  stop = startMockBridge()
  channel = new BroadcastChannel(bridgeChannelName())
  channel.onmessage = (event: MessageEvent<{ to: string; msg: { kind: string; action?: string; pressed?: boolean } }>) => {
    const { msg } = event.data
    if (msg.kind === 'systemAction') actions.push(`${msg.action} ${msg.pressed ? 'down' : 'up'}`)
  }
})

afterAll(() => {
  channel.close()
  stop()
})

beforeEach(() => {
  actions.length = 0
  document.body.innerHTML = '<button type="button">Options</button><div id="world"></div>'
})

/** Presses and releases `code` with the focus on `target`, then waits for the relay's messages. */
async function press(target: Element, code: string) {
  for (const type of ['keydown', 'keyup']) target.dispatchEvent(new KeyboardEvent(type, { code, bubbles: true }))
  await new Promise((resolve) => setTimeout(resolve, 20))
}

describe('the mock bridge key relay', () => {
  it('should leave Tab to focus navigation, off a control and off the page alike', async () => {
    await press(document.querySelector('button')!, 'Tab')
    await press(document.getElementById('world')!, 'Tab')
    expect(actions).toEqual([])
  })

  it('should let Space and Enter press a focused control without reaching Jump or Chat', async () => {
    const button = document.querySelector('button')!
    await press(button, 'Enter')
    await press(button, 'Space')
    expect(actions).toEqual([])
  })

  it('should resolve Enter off a control to Chat, and other keys on a control to their bindings', async () => {
    await press(document.getElementById('world')!, 'Enter')
    await press(document.querySelector('button')!, 'Escape')
    expect(actions).toEqual(['Chat down', 'Chat up', 'Cancel down', 'Cancel up'])
  })
})
