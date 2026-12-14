// The purchase dialog's avatar messages between the web shell and the app (./purchasePreview): what each side accepts.
import { describe, expect, it } from 'vitest'
import { parsePreviewEvent, parsePreviewInput, parsePreviewState, SHOP_PREVIEW_EVENT, SHOP_PREVIEW_INPUT, SHOP_PREVIEW_STATE } from './purchasePreview'

const URN = 'urn:decentraland:matic:collections-v2:0xabc:1'
const open = { id: 4, urn: URN, emote: false, category: 'hat', rect: { x: 10, y: 20, width: 283, height: 456 }, dpr: 2, radius: 12, playing: true }
const event = (o: unknown) => ({ type: SHOP_PREVIEW_EVENT, v: 1, open: o })

describe('the shell’s ask, as the app reads it', () => {
  it('reads a well-formed one, and a close', () => {
    expect(parsePreviewEvent(event(open))).toEqual(event(open))
    expect(parsePreviewEvent(event(null))).toEqual(event(null))
  })

  it('fills what may be left out: no category, a pixel ratio of 1, square corners, not playing', () => {
    const bare = { id: open.id, urn: open.urn, emote: open.emote, rect: open.rect }
    expect(parsePreviewEvent(event(bare))?.open).toEqual({ ...bare, category: null, dpr: 1, radius: 0, playing: false })
  })

  it.each([
    ['another message', { type: 'bevy-shell:url', v: 1, open }],
    ['another version', { type: SHOP_PREVIEW_EVENT, v: 2, open }],
    ['no open', { type: SHOP_PREVIEW_EVENT, v: 1 }],
    ['an id that is no number', event({ ...open, id: '4' })],
    ['a urn that isn’t a Decentraland one', event({ ...open, urn: 'https://evil.test/x.glb' })],
    ['a urn with spaces', event({ ...open, urn: 'urn:decentraland:x y' })],
    ['no emote flag', event({ ...open, emote: 'no' })],
    ['an empty window', event({ ...open, rect: { ...open.rect, width: 0 } })],
    ['a window off the numbers', event({ ...open, rect: { ...open.rect, x: Number.NaN } })],
    ['a category that is no string', event({ ...open, category: 3 })]
  ])('rejects %s', (_what, m) => {
    expect(parsePreviewEvent(m as Record<string, unknown>)).toBeNull()
  })
})

describe('the app’s answer, as the shell reads it', () => {
  it('reads ready and failed', () => {
    for (const state of ['ready', 'failed'] as const) expect(parsePreviewState({ type: SHOP_PREVIEW_STATE, v: 1, id: 4, state })).toEqual({ type: SHOP_PREVIEW_STATE, v: 1, id: 4, state })
  })

  it.each([
    ['another message', { type: SHOP_PREVIEW_EVENT, v: 1, id: 4, state: 'ready' }],
    ['another version', { type: SHOP_PREVIEW_STATE, v: 2, id: 4, state: 'ready' }],
    ['no id', { type: SHOP_PREVIEW_STATE, v: 1, state: 'ready' }],
    ['another state', { type: SHOP_PREVIEW_STATE, v: 1, id: 4, state: 'loading' }]
  ])('rejects %s', (_what, m) => {
    expect(parsePreviewState(m)).toBeNull()
  })
})

describe('the shell’s hand on the window, as the app reads it', () => {
  it('reads a drag', () => {
    expect(parsePreviewInput({ type: SHOP_PREVIEW_INPUT, v: 1, id: 3, hand: { kind: 'drag', dx: -12, seconds: 0.016 } })).toEqual({
      type: SHOP_PREVIEW_INPUT,
      v: 1,
      id: 3,
      hand: { kind: 'drag', dx: -12, seconds: 0.016 }
    })
  })

  it('reads the wheel, its anchor kept inside the window', () => {
    expect(parsePreviewInput({ type: SHOP_PREVIEW_INPUT, v: 1, id: 3, hand: { kind: 'zoom', zoom: 1.8, anchor: 1.4 } })?.hand).toEqual({ kind: 'zoom', zoom: 1.8, anchor: 1 })
  })

  it.each([
    ['another type', { type: SHOP_PREVIEW_EVENT, v: 1, id: 3, hand: { kind: 'drag', dx: 1, seconds: 1 } }],
    ['another protocol', { type: SHOP_PREVIEW_INPUT, v: 2, id: 3, hand: { kind: 'drag', dx: 1, seconds: 1 } }],
    ['no id', { type: SHOP_PREVIEW_INPUT, v: 1, hand: { kind: 'drag', dx: 1, seconds: 1 } }],
    ['no hand', { type: SHOP_PREVIEW_INPUT, v: 1, id: 3 }],
    ['a drag over no time', { type: SHOP_PREVIEW_INPUT, v: 1, id: 3, hand: { kind: 'drag', dx: 1, seconds: 0 } }],
    ['a drag of no length', { type: SHOP_PREVIEW_INPUT, v: 1, id: 3, hand: { kind: 'drag', dx: Number.NaN, seconds: 1 } }],
    ['no zoom', { type: SHOP_PREVIEW_INPUT, v: 1, id: 3, hand: { kind: 'zoom', zoom: 0, anchor: 0.5 } }],
    ['a zoom with no anchor', { type: SHOP_PREVIEW_INPUT, v: 1, id: 3, hand: { kind: 'zoom', zoom: 2 } }],
    ['another hand', { type: SHOP_PREVIEW_INPUT, v: 1, id: 3, hand: { kind: 'pan', dy: 4 } }]
  ])('rejects %s', (_what, m) => {
    expect(parsePreviewInput(m)).toBeNull()
  })
})
