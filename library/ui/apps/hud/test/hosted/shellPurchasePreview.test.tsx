// The web shell's purchase dialog's avatar, on the app's side (features/shop/ShellPurchasePreview): what it has the
// engine draw and where, what it tells the shell, and how it shares the passport's stage.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, render, screen } from '@testing-library/react'
import type { PassportPreviewMessage, Wearable } from '@explorer-core/engine/protocol'
import { SHOP_PREVIEW_EVENT, SHOP_PREVIEW_INPUT, SHOP_PREVIEW_STATE, type ShopPreviewHand, type ShopPreviewOpen } from '../../../shop/purchasePreview'
import type { EngineSession } from '../../features/session/useEngineSession'
import { SessionProvider } from '../../features/session/SessionContext'
import { lookFor, ShellPurchasePreview } from '../../features/shop/ShellPurchasePreview'
import { takePassportStage } from '../../features/profile/PassportAvatar'
import { OVER_EVERY_POPUP, setEngineWindow, useEngineWindow } from '../../lib/engineWindow'
import { fakeSession } from '../harness'

const BODY = 'urn:decentraland:off-chain:base-avatars:BaseFemale'
const wearable = (urn: string, category: string, hides?: string[]): Wearable => ({ urn, name: urn, rarity: 'base', category, equipped: true, ...(hides ? { hides } : {}) }) as Wearable
const EQUIPPED = [wearable(BODY, 'body_shape'), wearable('urn:old-hat', 'hat'), wearable('urn:sweater', 'upper_body')]
const HAT = 'urn:decentraland:matic:collections-v2:0xabc:1'
const EMOTE = 'urn:decentraland:matic:collections-v2:0xdef:0'
const WINDOW = { x: 100, y: 200, width: 283, height: 456 }
const ask = (open: Partial<ShopPreviewOpen> | null): ShopPreviewOpen | null =>
  open == null ? null : { id: 1, urn: HAT, emote: false, category: 'hat', rect: WINDOW, dpr: 2, radius: 12, playing: true, ...open }

type Sent = PassportPreviewMessage
const opens = (sent: Sent[]) => sent.flatMap((m) => (m.kind === 'passportPreview' ? [m.open] : []))

function Window(): React.JSX.Element {
  const w = useEngineWindow()
  return <div data-testid="window">{w == null ? 'none' : JSON.stringify(w)}</div>
}

function setup(backpack: Partial<EngineSession['backpack']> = {}) {
  const sent: Sent[] = []
  const loadLook = vi.fn()
  const base = fakeSession()
  let session = { ...base, backpack: { ...base.backpack, equipped: EQUIPPED, forceRender: [], colors: { skin: '#cc9966' }, loadLook, ...backpack }, passportPreview: { send: (m: Sent) => void sent.push(m), state: null } } as EngineSession
  let answered: EngineSession['passportPreview']['state'] = null
  const tree = (state: EngineSession['passportPreview']['state']): React.JSX.Element => (
    <SessionProvider value={{ ...session, passportPreview: { ...session.passportPreview, state } }}>
      <ShellPurchasePreview />
      <Window />
    </SessionProvider>
  )
  const view = render(tree(null))
  const told = vi.spyOn(window, 'postMessage').mockImplementation(() => {})
  return {
    sent,
    loadLook,
    /** What the app told the shell, in order. */
    told: () => told.mock.calls.map(([m]) => m as { type: string; id: number; state: string }).filter((m) => m.type === SHOP_PREVIEW_STATE),
    /** The shell's ask, as it posts it to the app's frame. */
    shell: (open: Partial<ShopPreviewOpen> | null) =>
      act(() => void window.dispatchEvent(new MessageEvent('message', { data: { type: SHOP_PREVIEW_EVENT, v: 1, open: ask(open) }, origin: location.origin, source: window }))),
    /** The buyer's hand on the window, as the shell passes it on. */
    hand: (id: number, hand: ShopPreviewHand) =>
      act(() => void window.dispatchEvent(new MessageEvent('message', { data: { type: SHOP_PREVIEW_INPUT, v: 1, id, hand }, origin: location.origin, source: window }))),
    /** The engine's answer about its stage. */
    engine: (state: EngineSession['passportPreview']['state']) => view.rerender(tree((answered = state))),
    /** The look the engine reports now (the Backpack's), the engine's last answer unchanged. */
    look: (now: Partial<EngineSession['backpack']>) => {
      session = { ...session, backpack: { ...session.backpack, ...now } }
      view.rerender(tree(answered))
    },
    stageId: () => (opens(sent).at(-1) as { id: number }).id
  }
}

beforeEach(() => setEngineWindow(null))
afterEach(() => {
  vi.restoreAllMocks()
  vi.useRealTimers()
})

describe('the purchase dialog’s avatar, on the app’s side', () => {
  it('has the engine draw the buyer wearing the item on the dialog’s colour, past the window, every layer of the page cut over it', () => {
    const s = setup()
    s.shell({})
    expect(s.loadLook).toHaveBeenCalled()
    expect(opens(s.sent).at(-1)).toMatchObject({
      look: { bodyShape: BODY, wearables: ['urn:sweater', HAT], skin: { r: 0.8, g: 0.6, b: 0.4 } },
      rect: { x: 97, y: 197, width: 289, height: 462 },
      dpr: 2,
      background: 'purchase',
      wave: false
    })
    expect(JSON.parse(screen.getByTestId('window').textContent!)).toEqual({ popup: OVER_EVERY_POPUP, rect: { x: 97, y: 197, width: 289, height: 462 }, round: { topLeft: 15, topRight: 15, bottomRight: 15, bottomLeft: 15 } })
  })

  it('waits for the look before asking: the engine reports it once asked', () => {
    const s = setup({ equipped: [] })
    s.shell({})
    expect(s.loadLook).toHaveBeenCalled()
    expect(opens(s.sent)).toEqual([])
  })

  it('tells the shell once the engine has drawn this stage’s avatar, and not for another', () => {
    const s = setup()
    s.shell({ id: 7 })
    s.engine({ id: s.stageId() + 100, state: 'ready' })
    expect(s.told()).toEqual([])
    s.engine({ id: s.stageId(), state: 'ready' })
    expect(s.told()).toEqual([{ type: SHOP_PREVIEW_STATE, v: 1, id: 7, state: 'ready' }])
  })

  it('tells the shell it failed when the engine never answers', () => {
    vi.useFakeTimers()
    const s = setup()
    s.shell({ id: 7 })
    act(() => void vi.advanceTimersByTime(14999))
    expect(s.told()).toEqual([])
    act(() => void vi.advanceTimersByTime(1))
    expect(s.told()).toEqual([{ type: SHOP_PREVIEW_STATE, v: 1, id: 7, state: 'failed' }])
  })

  it('draws an avatar whose look comes after the 15 s failure, and tells the shell ready for that same dialog', () => {
    vi.useFakeTimers()
    // No body shape yet (the engine answers an empty look until the player has loaded, and sends it again once it has).
    const s = setup({ equipped: [] })
    s.shell({ id: 7 })
    act(() => void vi.advanceTimersByTime(15000))
    expect(s.told()).toEqual([{ type: SHOP_PREVIEW_STATE, v: 1, id: 7, state: 'failed' }])
    expect(opens(s.sent)).toEqual([])
    expect(screen.getByTestId('window').textContent).toBe('none')
    s.look({ equipped: EQUIPPED })
    expect(opens(s.sent).at(-1)).toMatchObject({ look: { bodyShape: BODY }, background: 'purchase' })
    expect(screen.getByTestId('window').textContent).not.toBe('none')
    // Still only its own stage's answer: one for another is dropped, late or not.
    s.engine({ id: s.stageId() + 100, state: 'ready' })
    expect(s.told()).toHaveLength(1)
    s.engine({ id: s.stageId(), state: 'ready' })
    expect(s.told()).toEqual([
      { type: SHOP_PREVIEW_STATE, v: 1, id: 7, state: 'failed' },
      { type: SHOP_PREVIEW_STATE, v: 1, id: 7, state: 'ready' }
    ])
  })

  it('takes a late ready for its own stage after the 15 s failure, the look in place all along', () => {
    vi.useFakeTimers()
    const s = setup()
    s.shell({ id: 7 })
    const asked = s.stageId()
    act(() => void vi.advanceTimersByTime(15000))
    expect(s.told()).toEqual([{ type: SHOP_PREVIEW_STATE, v: 1, id: 7, state: 'failed' }])
    // The engine was slow, not gone: its answer for this stage still opens the avatar, and nothing asks it again.
    s.engine({ id: asked, state: 'ready' })
    expect(s.told().at(-1)).toEqual({ type: SHOP_PREVIEW_STATE, v: 1, id: 7, state: 'ready' })
    expect(opens(s.sent)).toHaveLength(1)
  })

  it('never passes the last dialog’s answer to a new one: it waits for its own avatar', () => {
    const s = setup()
    s.shell({ id: 1 })
    const first = s.stageId()
    s.engine({ id: first, state: 'ready' })
    s.shell({ id: 2, urn: 'urn:decentraland:matic:collections-v2:0xabc:2' })
    expect(s.stageId()).not.toBe(first)
    expect(s.told().filter((m) => m.id === 2)).toEqual([])
    s.engine({ id: s.stageId(), state: 'ready' })
    expect(s.told().filter((m) => m.id === 2)).toEqual([{ type: SHOP_PREVIEW_STATE, v: 1, id: 2, state: 'ready' }])
  })

  it('plays an emote on the look as it is once drawn, stops it and plays it again', () => {
    const s = setup()
    s.shell({ urn: EMOTE, emote: true, category: null })
    expect(opens(s.sent).at(-1)).toMatchObject({ look: { wearables: ['urn:old-hat', 'urn:sweater'] } })
    expect(s.sent.filter((m) => m.kind === 'passportPreviewEmote')).toEqual([])
    s.engine({ id: s.stageId(), state: 'ready' })
    expect(s.sent.at(-1)).toEqual({ kind: 'passportPreviewEmote', id: s.stageId(), urn: EMOTE })
    s.shell({ urn: EMOTE, emote: true, category: null, playing: false })
    expect(s.sent.at(-1)).toEqual({ kind: 'passportPreviewEmote', id: s.stageId(), urn: null })
    s.shell({ urn: EMOTE, emote: true, category: null, playing: true })
    expect(s.sent.at(-1)).toEqual({ kind: 'passportPreviewEmote', id: s.stageId(), urn: EMOTE })
  })

  it('turns and zooms the avatar with the buyer’s hand once it is drawn, the wheel’s height counted in the rect the engine draws', () => {
    const s = setup()
    s.shell({ id: 7 })
    const before = s.sent.length
    s.hand(7, { kind: 'drag', dx: 24, seconds: 0.016 })
    expect(s.sent.length).toBe(before)
    s.engine({ id: s.stageId(), state: 'ready' })
    s.hand(7, { kind: 'drag', dx: 24, seconds: 0.016 })
    expect(s.sent.at(-1)).toEqual({ kind: 'passportPreviewDrag', id: s.stageId(), dx: 24, seconds: 0.016 })
    s.hand(7, { kind: 'zoom', zoom: 1.6, anchor: 0 })
    expect(s.sent.at(-1)).toEqual({ kind: 'passportPreviewZoom', id: s.stageId(), zoom: 1.6, anchor: 3 / 462 })
    s.hand(7, { kind: 'zoom', zoom: 1.6, anchor: 1 })
    expect(s.sent.at(-1)).toEqual({ kind: 'passportPreviewZoom', id: s.stageId(), zoom: 1.6, anchor: 459 / 462 })
  })

  it('drops a hand meant for another dialog’s avatar', () => {
    const s = setup()
    s.shell({ id: 7 })
    s.engine({ id: s.stageId(), state: 'ready' })
    const before = s.sent.length
    s.hand(6, { kind: 'drag', dx: 24, seconds: 0.016 })
    s.hand(8, { kind: 'zoom', zoom: 2, anchor: 0.5 })
    expect(s.sent.length).toBe(before)
  })

  it('moves the avatar with the window', () => {
    const s = setup()
    s.shell({})
    s.shell({ rect: { ...WINDOW, y: 150 } })
    expect(opens(s.sent).at(-1)).toMatchObject({ rect: { y: 147 } })
    expect(screen.getByTestId('window')).toHaveTextContent('"y":147')
  })

  it('closes the stage and the window with the dialog', () => {
    const s = setup()
    s.shell({})
    s.shell(null)
    expect(opens(s.sent).at(-1)).toBeNull()
    expect(screen.getByTestId('window')).toHaveTextContent('none')
  })

  describe('and a passport', () => {
    it('takes the stage from a passport under it, and gives it back on close', () => {
      const passport = vi.fn()
      const under = takePassportStage(passport)
      const s = setup()
      s.shell({})
      expect(passport).toHaveBeenLastCalledWith(false)
      s.shell(null)
      expect(passport).toHaveBeenLastCalledWith(true)
      under.leave()
    })

    it('leaves the stage and the window to a passport opened over it, and tells the shell its avatar is gone', () => {
      const s = setup()
      s.shell({ id: 7 })
      s.engine({ id: s.stageId(), state: 'ready' })
      const over = takePassportStage(vi.fn())
      act(() => setEngineWindow({ popup: 3, rect: { x: 0, y: 0, width: 500, height: 900 }, round: {} }))
      expect(s.told().at(-1)).toEqual({ type: SHOP_PREVIEW_STATE, v: 1, id: 7, state: 'failed' })
      const asked = s.sent.length
      // the passport's avatar is not the dialog's to turn
      s.hand(7, { kind: 'drag', dx: 24, seconds: 0.016 })
      expect(s.sent.length).toBe(asked)
      s.shell(null)
      expect(s.sent.length).toBe(asked)
      expect(JSON.parse(screen.getByTestId('window').textContent!)).toMatchObject({ popup: 3 })
      over.leave()
    })

    it('keeps its avatar as drawn when a passport under it closes', () => {
      const under = takePassportStage(vi.fn())
      const s = setup()
      s.shell({ id: 7 })
      const first = s.stageId()
      s.engine({ id: first, state: 'ready' })
      const asked = s.sent.length
      act(() => void under.leave())
      expect(s.sent.length).toBe(asked)
      expect(s.told().at(-1)).toEqual({ type: SHOP_PREVIEW_STATE, v: 1, id: 7, state: 'ready' })
      s.shell(null)
    })

    it('draws its avatar anew under a new id once a passport opened over it closes, and waits for that one’s answer', () => {
      const s = setup()
      s.shell({ id: 7 })
      const first = s.stageId()
      s.engine({ id: first, state: 'ready' })
      expect(s.told().at(-1)).toEqual({ type: SHOP_PREVIEW_STATE, v: 1, id: 7, state: 'ready' })
      let over: ReturnType<typeof takePassportStage> | null = null
      act(() => void (over = takePassportStage(vi.fn())))
      expect(s.told().at(-1)).toMatchObject({ id: 7, state: 'failed' })
      // The passport closes before the engine drew its avatar: the engine's last answer is still the dialog's first ready.
      act(() => void over!.leave())
      const again = s.stageId()
      expect(again).not.toBe(first)
      expect(opens(s.sent).at(-1)).toMatchObject({ id: again, background: 'purchase', rect: { x: WINDOW.x - 3, y: WINDOW.y - 3 } })
      expect(s.told().at(-1)).toMatchObject({ id: 7, state: 'failed' })
      // and the hand waits for the avatar drawn anew
      const asked = s.sent.length
      s.hand(7, { kind: 'zoom', zoom: 1.5, anchor: 0.5 })
      expect(s.sent.length).toBe(asked)
      s.engine({ id: again, state: 'ready' })
      expect(s.told().at(-1)).toEqual({ type: SHOP_PREVIEW_STATE, v: 1, id: 7, state: 'ready' })
      s.hand(7, { kind: 'zoom', zoom: 1.5, anchor: 0.5 })
      expect(s.sent.at(-1)).toMatchObject({ kind: 'passportPreviewZoom', id: again, zoom: 1.5 })
      s.shell(null)
    })
  })
})

describe('the look the dialog shows', () => {
  const known = { equipped: EQUIPPED, forceRender: ['hair'], colors: { hair: '#000000', eyes: '#ffffff' } }

  it('puts a wearable on as TRY ON does, keeping the body shape, the colours and what the look forces', () => {
    expect(lookFor(known, { urn: HAT, emote: false, category: 'hat' })).toEqual({
      bodyShape: BODY,
      eyes: { r: 1, g: 1, b: 1 },
      hair: { r: 0, g: 0, b: 0 },
      skin: null,
      wearables: ['urn:sweater', HAT],
      emotes: [],
      forceRender: ['hair']
    })
  })

  it('takes the Backpack’s body shape over the equipped one, and is nothing without either', () => {
    expect(lookFor({ ...known, bodyShape: 'urn:body:other' }, { urn: HAT, emote: false, category: 'hat' })?.bodyShape).toBe('urn:body:other')
    expect(lookFor({ ...known, equipped: EQUIPPED.slice(1) }, { urn: HAT, emote: false, category: 'hat' })).toBeNull()
  })
})
