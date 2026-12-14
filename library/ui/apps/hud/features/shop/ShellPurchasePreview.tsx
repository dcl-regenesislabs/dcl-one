// The web shell's purchase dialog's avatar (shop/purchasePreview): the buyer's own avatar, wearing the wearable being
// bought or playing the emote, drawn by the engine on the passport's stage (../profile/PassportAvatar) where the shell's
// dialog leaves its window. Every layer of this page is cut open there (lib/engineWindow, over every popup), and the
// shell hears when the avatar is drawn, or can't be, so it opens its window only then. The buyer's drag and wheel over
// the window come from the shell (its dialog is over this page) and turn and zoom the avatar. While it is up, a passport
// under the dialog shows its picture, and takes the stage back after.

import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { AvatarLook } from '@explorer-core/engine/avatarEquip'
import type { Wearable } from '@explorer-core/engine/protocol'
import { hexToColor3 } from '@explorer-core/lib/color'
import { onShellMessage, postToShell } from '@explorer-core/lib/shell'
import { parsePreviewEvent, parsePreviewInput, SHOP_PREVIEW_EVENT, SHOP_PREVIEW_INPUT, SHOP_PREVIEW_PROTOCOL, SHOP_PREVIEW_STATE, type ShopPreviewOpen } from '../../../shop/purchasePreview'
import { wornTryingOn } from '../../../shop/tryOn'
import { OVER_EVERY_POPUP, setEngineWindow } from '../../lib/engineWindow'
import { newPassportPreviewId, takePassportStage } from '../profile/PassportAvatar'
import { useSession } from '../session/SessionContext'

/** Longer than the engine takes to load a look and say so (passportPreview's LOAD_SECONDS and DRAWN_FRAMES), counted
 *  from the ask: a look the engine never sends, or a scene that never answers, leaves the dialog without its avatar. */
const ANSWER_TIMEOUT_MS = 15000
/** CSS pixels the engine draws, and this page opens, past each edge of the shell's window: the window's own edge
 *  then falls on the avatar's background, never on a seam of the world under it. */
const BLEED = 3
const BODY_SHAPE = 'body_shape'

/** What the Backpack knows of the look, as the engine reported it. */
export interface KnownLook {
  equipped: Wearable[]
  bodyShape?: string
  colors?: { skin?: string; hair?: string; eyes?: string }
  forceRender: string[]
}

/** The buyer's look with the item on (a wearable, as the Shop's TRY ON puts it on); an emote's is the look as it is.
 *  Null until the engine has reported the look. */
export function lookFor(known: KnownLook, open: Pick<ShopPreviewOpen, 'urn' | 'emote' | 'category'>): AvatarLook | null {
  const bodyShape = known.bodyShape ?? known.equipped.find((w) => w.category === BODY_SHAPE)?.urn
  if (!bodyShape) return null
  const worn = known.equipped.filter((w) => w.category !== BODY_SHAPE)
  const color = (hex: string | undefined) => (hex ? hexToColor3(hex) : null)
  return {
    bodyShape,
    eyes: color(known.colors?.eyes),
    hair: color(known.colors?.hair),
    skin: color(known.colors?.skin),
    wearables: open.emote ? worn.map((w) => w.urn) : wornTryingOn(worn, known.forceRender, open.category, open.urn),
    emotes: [],
    forceRender: known.forceRender
  }
}

export function ShellPurchasePreview(): null {
  const { passportPreview, backpack } = useSession()
  const [asked, setAsked] = useState<ShopPreviewOpen | null>(null)
  useEffect(
    () =>
      onShellMessage(SHOP_PREVIEW_EVENT, (m) => {
        const event = parsePreviewEvent(m)
        if (event) setAsked(event.open)
      }),
    []
  )

  const send = useRef(passportPreview.send)
  send.current = passportPreview.send
  const shellId = asked?.id ?? null
  const { loadLook } = backpack
  useEffect(() => {
    if (shellId != null) loadLook?.()
  }, [shellId, loadLook])

  // The stage, taken for each dialog's avatar (a new shell id is a new one) and given back when it closes.
  const [stage, setStage] = useState<{ shellId: number; id: number } | null>(null)
  const [onTop, setOnTop] = useState(false)
  useLayoutEffect(() => {
    if (shellId == null) return
    // Back on top once a passport opened over it closes: a new id, so the engine draws the avatar anew (it may have drawn
    // the passport's meanwhile), and no answer from before counts. The last one may still be this stage's own `ready`,
    // if the passport closed before its avatar was drawn.
    let off = false
    const claim = takePassportStage((top) => {
      if (!top) off = true
      else if (off) {
        off = false
        setStage({ shellId, id: newPassportPreviewId() })
      }
      setOnTop(top)
    })
    setOnTop(true)
    setStage({ shellId, id: claim.id })
    return () => {
      setStage(null)
      // A passport opened since holds the stage and the window: closing them would close its avatar.
      if (!claim.leave()) return
      send.current({ kind: 'passportPreview', open: null })
      setEngineWindow(null)
    }
  }, [shellId])

  const look = asked != null ? lookFor(backpack, asked) : null
  const lookKey = look != null ? JSON.stringify(look) : null
  const rectKey = asked != null ? `${asked.rect.x},${asked.rect.y},${asked.rect.width},${asked.rect.height},${asked.dpr},${asked.radius}` : null
  const lookRef = useRef(look)
  lookRef.current = look
  const askedRef = useRef(asked)
  askedRef.current = asked
  const live = stage != null && stage.shellId === shellId && onTop
  useLayoutEffect(() => {
    const a = askedRef.current
    const l = lookRef.current
    if (!live || stage == null || a == null || l == null) return
    const rect = { x: a.rect.x - BLEED, y: a.rect.y - BLEED, width: a.rect.width + 2 * BLEED, height: a.rect.height + 2 * BLEED }
    send.current({ kind: 'passportPreview', open: { id: stage.id, look: l, rect, dpr: a.dpr, background: 'purchase', wave: false } })
    const r = a.radius + BLEED
    setEngineWindow({ popup: OVER_EVERY_POPUP, rect, round: { topLeft: r, topRight: r, bottomRight: r, bottomLeft: r } })
  }, [live, stage, lookKey, rectKey])

  // The engine's answer, told to the shell; none in time is a failure, and so is a passport taking the stage meanwhile
  // (the shell closes its window, so the passport's page doesn't show through it). Only the answer for this dialog's own
  // stage: in the render where a new dialog's id arrives, `stage` is still the last dialog's, whose avatar is drawn.
  const own = stage != null && stage.shellId === shellId
  const state = !own ? null : !onTop ? 'failed' : passportPreview.state?.id === stage.id ? passportPreview.state.state : null
  useEffect(() => {
    if (shellId == null) return
    const tell = (s: 'ready' | 'failed'): void => postToShell({ type: SHOP_PREVIEW_STATE, v: SHOP_PREVIEW_PROTOCOL, id: shellId, state: s })
    if (state != null) {
      tell(state)
      return
    }
    const timer = setTimeout(() => tell('failed'), ANSWER_TIMEOUT_MS)
    return () => clearTimeout(timer)
  }, [shellId, state])

  // The buyer's hand on the window: only this dialog's, and only once its avatar is drawn.
  const handTo = useRef<{ shellId: number; stageId: number; height: number } | null>(null)
  handTo.current = state === 'ready' && stage != null && asked != null ? { shellId: stage.shellId, stageId: stage.id, height: asked.rect.height } : null
  useEffect(
    () =>
      onShellMessage(SHOP_PREVIEW_INPUT, (m) => {
        const input = parsePreviewInput(m)
        const to = handTo.current
        if (input == null || to == null || input.id !== to.shellId) return
        const { hand } = input
        if (hand.kind === 'drag') send.current({ kind: 'passportPreviewDrag', id: to.stageId, dx: hand.dx, seconds: hand.seconds })
        // the height in the window, as a height in the rect the engine draws (BLEED past each of its edges)
        else send.current({ kind: 'passportPreviewZoom', id: to.stageId, zoom: hand.zoom, anchor: (hand.anchor * to.height + BLEED) / (to.height + 2 * BLEED) })
      }),
    []
  )

  // An emote plays once the avatar is drawn, and stops or plays again with the dialog's STOP / PLAY.
  const emote = asked?.emote === true ? asked.urn : null
  const playing = asked?.playing === true
  useEffect(() => {
    if (state !== 'ready' || stage == null || emote == null) return
    send.current({ kind: 'passportPreviewEmote', id: stage.id, urn: playing ? emote : null })
  }, [state, stage, emote, playing])

  return null
}
