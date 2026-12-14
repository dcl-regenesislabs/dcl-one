// A currency mark's name on hover: "MANA on Ethereum", "MANA on Polygon", "Credits". Off unless a host turns it on with
// CurrencyTips (the web Sites do; the Explorer HUD, the gallery and other hosts draw none), and off again below
// `<CurrencyTips on={false}>` (the item cards). The tip is anchored to the mark itself, with no wrapper, so the mark keeps
// its box and its baseline. The mark stays decorative (aria-hidden): its amount names the currency for assistive
// technology, and the tip only repeats it for the pointer.

import { createContext, useContext, useEffect, useMemo, useState, type ReactNode } from 'react'
import { Tooltip } from '../Tooltip/Tooltip'

/** The chains a host's MANA is on, so a mark that knows only its network names the host's (Sepolia, Polygon Amoy). */
export type CurrencyTipChains = { ethereum?: number; polygon?: number }

type Tips = { on: boolean; chains: CurrencyTipChains }

const TipsContext = createContext<Tips>({ on: false, chains: {} })

/**
 * Turns the currency name on hover on for every currency mark below it, or off with `on={false}`. `chains` names the
 * host's networks; a nested provider keeps the outer one's unless it gives its own.
 */
export function CurrencyTips({ on = true, chains, children }: { on?: boolean; chains?: CurrencyTipChains; children?: ReactNode }) {
  const outer = useContext(TipsContext)
  const { ethereum, polygon } = chains ?? outer.chains
  // One value while the switch and the chain ids stay: a host re-rendering (each navigation, for the Sites root) with
  // the same ones re-renders no mark below it.
  const value = useMemo(() => ({ on, chains: { ethereum, polygon } }), [on, ethereum, polygon])
  return <TipsContext.Provider value={value}>{children}</TipsContext.Provider>
}

/** Whether currency marks here name their currency on hover. */
export function useCurrencyTipsOn(): boolean {
  return useContext(TipsContext).on
}

/**
 * The name a mark's tip gives its currency, on this host's chains, with or without the tips: for an amount's own text
 * and title, so they name the same MANA as its mark ("MANA on Sepolia" on a test build, "MANA on Ethereum" with no host).
 */
export function useCurrencyName(currency: TipCurrency): string {
  return currencyTipLabel(currency, useContext(TipsContext).chains)
}

/** The currency a mark draws: Credits, or MANA on a network (its chain, when the mark knows it). */
export type TipCurrency = 'credits' | { network: 'ethereum' | 'polygon' | 'matic' | undefined; chainId?: number | null }

// The networks a MANA mark can be on, by chain id, as the Shop names them (shop/model/chain.ts `chainLabel`).
const NETWORKS: Record<number, string> = {
  1: 'Ethereum',
  11155111: 'Sepolia',
  137: 'Polygon',
  80002: 'Polygon Amoy'
}

/**
 * A mark's name. Credits with its capital C. MANA on its chain: the mark's own when it knows it, else the host's chain
 * for the network its art shows, else that network. `matic` is Polygon.
 */
export function currencyTipLabel(currency: TipCurrency, chains: CurrencyTipChains = {}): string {
  if (currency === 'credits') return 'Credits'
  const polygon = currency.network === 'polygon' || currency.network === 'matic'
  const chainId = currency.chainId ?? (polygon ? chains.polygon : chains.ethereum)
  const named = chainId != null ? NETWORKS[chainId] : undefined
  if (named) return `MANA on ${named}`
  return polygon ? 'MANA on Polygon' : 'MANA on Ethereum'
}

/** The ref a mark takes so its tip can find it: unset while tips are off. */
export type CurrencyTipRef = ((element: Element | null) => void) | undefined

/**
 * A mark's tip: `ref` goes on the mark itself, `tip` is drawn beside it (it renders into a portal, not around the mark).
 * Only a mouse pointer opens it (never a finger or a pen), and Escape, a press elsewhere or leaving the window close it. Focus does not: a focus
 * listener makes an svg focusable in Chromium, which would put a tab stop on every amount, and the amount's own text
 * already names its currency for the keyboard.
 */
export function useCurrencyTip(currency: TipCurrency | null): { ref: CurrencyTipRef; tip: ReactNode } {
  const { on, chains } = useContext(TipsContext)
  const [anchor, setAnchor] = useState<Element | null>(null)
  const [open, setOpen] = useState(false)
  const active = on && currency != null
  useEffect(() => {
    if (!active || !anchor) return
    // A mouse only: a tap fires the compatibility mouse events too, and nothing on a touch screen ever leaves, so a tip
    // opened by a finger would stay over the row it just picked. Each pointer is asked, so a hybrid device keeps hover.
    const enter = (event: PointerEvent) => {
      if (event.pointerType === 'mouse') setOpen(true)
    }
    const leave = () => setOpen(false)
    anchor.addEventListener('pointerenter', enter as EventListener)
    anchor.addEventListener('pointerleave', leave)
    return () => {
      anchor.removeEventListener('pointerenter', enter as EventListener)
      anchor.removeEventListener('pointerleave', leave)
      setOpen(false)
    }
  }, [active, anchor])
  if (!active) return { ref: undefined, tip: null }
  return {
    ref: setAnchor,
    tip: (
      <Tooltip
        anchor={anchor}
        label={currencyTipLabel(currency, chains)}
        side="top"
        keepInViewport
        trigger="manual"
        open={open}
        onOpenChange={setOpen}
      />
    )
  }
}

/** The same, for a mark drawn by the caller (an image, an icon in a list): `children(ref)` draws it with `ref` on it. */
export function CurrencyTip({
  currency,
  children
}: {
  currency: TipCurrency | null
  children: (ref: CurrencyTipRef) => ReactNode
}) {
  const { ref, tip } = useCurrencyTip(currency)
  return (
    <>
      {children(ref)}
      {tip}
    </>
  )
}
