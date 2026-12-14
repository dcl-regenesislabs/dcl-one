import {
  useCallback,
  useLayoutEffect,
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type ReactNode,
  type RefObject,
  type ComponentType
} from 'react'
import { createPortal } from 'react-dom'
import { OverlayLayer, useOverlayLayer } from '../../components/Tooltip/ModalPortalContext'
import { rarityCardPalette } from '../../../shop/discovery/lib/rarity'
import styles from './ShopCartDrawer.module.css'

export type ShopCartDrawerLinkProps = {
  to: string
  children: ReactNode
  className: string | undefined
  'data-variant': string
  prefetch?: 'render' | 'none'
  onClick?: () => void
}

export type ShopCartDrawerLine = {
  id: string
  name: string
  thumbnail?: string | null
  rarity?: string | null
  flap: ReactNode
  creator?: (className: string | undefined) => ReactNode
  price: number | null
  quantity: number
  stepper?: { atStockCap: boolean; increase: () => void; decrease: () => void }
  remove: () => void
}

export type ShopCartDrawerProps = {
  open: boolean
  justAdded: number
  getContents: () => { count: number; lines: ShopCartDrawerLine[]; total: number | null }
  credits: (
    amount: number,
    className: string | undefined,
    coinClassName: string | undefined,
    testId?: string
  ) => ReactNode
  cartHref: string
  itemsHref: string
  onCartPage: boolean
  Link: ComponentType<ShopCartDrawerLinkProps>
  icons: { close: ReactNode; remove: ReactNode }
  emptyArt: string
  close: () => void
}
const Minus = () => (
  <svg width="16" height="16" viewBox="0 0 16 16" fill="none" aria-hidden>
    <path d="M3.5 8h9" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
  </svg>
)

const Plus = () => (
  <svg width="16" height="16" viewBox="0 0 16 16" fill="none" aria-hidden>
    <path d="M8 3.5v9M3.5 8h9" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
  </svg>
)

const CheckCircle = () => (
  <svg viewBox="0 0 20 20" fill="none" aria-hidden focusable="false">
    <circle cx="10" cy="10" r="10" fill="#1ea672" />
    <path
      d="M5.8 10.3l2.7 2.7 5.7-6"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
    />
  </svg>
)

// A single cart line: thumbnail, name, creator, quantity stepper, price, delete. A primary mint holds
// several copies (minus floored at 1, plus up to the remaining stock) and shows the line subtotal; an
// existing token is unique, so it has no stepper.
function DrawerLine({
  line,
  credits,
  removeIcon
}: {
  line: ShopCartDrawerLine
  removeIcon: ReactNode
  credits: ShopCartDrawerProps['credits']
}) {
  const { quantity, stepper } = line
  const palette = rarityCardPalette(line.rarity)
  return (
    <li className={styles.card} data-testid="cart-drawer-line" data-line-id={line.id}>
      <div
        className={styles.thumb}
        data-thumb
        style={
          { '--tile-bg': palette.background, '--tile-stroke': palette.stroke } as CSSProperties
        }
      >
        {line.thumbnail ? <img src={line.thumbnail} alt={line.name} /> : null}
        {line.flap}
      </div>
      <div className={styles.info}>
        <div data-desc>
          <div className={styles.name} title={line.name}>
            {line.name}
          </div>
          {line.creator?.(styles.by)}
        </div>
        <div className={styles.bottom}>
          {stepper ? (
            <div className={styles.stepper}>
              <button
                type="button"
                className={styles.step}
                onClick={stepper.decrease}
                disabled={quantity <= 1}
                aria-label={`Decrease quantity of ${line.name}`}
                data-line-step
              >
                <Minus />
              </button>
              <span className={styles.qty}>{quantity}</span>
              <button
                type="button"
                className={styles.step}
                onClick={stepper.increase}
                disabled={stepper.atStockCap}
                aria-label={`Increase quantity of ${line.name}`}
                data-line-step
              >
                <Plus />
              </button>
            </div>
          ) : null}
          {line.price !== null ? credits(line.price, styles.price, styles.coin) : null}
        </div>
      </div>
      <button
        type="button"
        className={styles.del}
        onClick={line.remove}
        aria-label={`Remove ${line.name}`}
        title="Remove"
        data-line-remove
      >
        {removeIcon}
      </button>
    </li>
  )
}

function lineIds(dialog: HTMLDialogElement): string[] {
  return [...dialog.querySelectorAll<HTMLElement>('[data-line-id]')].map((li) => li.dataset.lineId ?? '')
}

function removeButton(dialog: HTMLDialogElement, id: string): HTMLElement | null {
  const li = [...dialog.querySelectorAll<HTMLElement>('[data-line-id]')].find((el) => el.dataset.lineId === id)
  return li?.querySelector<HTMLElement>('[data-line-remove]') ?? null
}

// A browser without modal dialogs still shows and hides the drawer; only the inert page is lost.
function show(dialog: HTMLDialogElement) {
  if (dialog.open) return
  if (typeof dialog.showModal === 'function') dialog.showModal()
  else dialog.setAttribute('open', '')
}

function hide(dialog: HTMLDialogElement) {
  if (!dialog.open) return
  if (typeof dialog.close === 'function') dialog.close()
  else dialog.removeAttribute('open')
}

// Deferring prefetch keeps route loading off the opening animation. On the cart page the link only closes the drawer.
function DrawerCtas({
  panel,
  onClose,
  Link,
  cartHref,
  onCartPage
}: { panel: RefObject<HTMLElement | null>; onClose: () => void } & Pick<
  ShopCartDrawerProps,
  'Link' | 'cartHref' | 'onCartPage'
>) {
  const [slid, setSlid] = useState(false)
  useEffect(() => {
    const settle = () => setSlid(true)
    void Promise.all((panel.current?.getAnimations?.() ?? []).map((a) => a.finished)).then(
      settle,
      settle
    )
  }, [panel])
  return (
    <div className={styles.ctas}>
      <button type="button" className={styles.cta} data-variant="glass" onClick={onClose}>
        Continue shopping
      </button>
      <Link
        to={cartHref}
        prefetch={slid ? 'render' : 'none'}
        className={styles.cta}
        data-variant="primary"
        onClick={onCartPage ? onClose : undefined}
      >
        Go to cart
      </Link>
    </div>
  )
}

export function ShopCartDrawer({
  open,
  justAdded,
  getContents,
  credits,
  itemsHref,
  cartHref,
  onCartPage,
  Link,
  icons,
  emptyArt,
  close
}: ShopCartDrawerProps) {
  const dialogRef = useRef<HTMLDialogElement>(null)
  const panelRef = useRef<HTMLElement>(null)
  // The tips inside draw into the dialog, in the top layer with it and outside the panel's slide; Escape closes an
  // open one before the drawer.
  const [dialog, setDialog] = useState<HTMLDialogElement | null>(null)
  const { layer, dismissTop } = useOverlayLayer(dialog)
  const dialogElement = useCallback((element: HTMLDialogElement | null) => {
    dialogRef.current = element
    setDialog(element)
  }, [])

  // The line holding focus and the control in it (null once focus moves anywhere else: Close, another overlay), and the
  // lines shown at the last commit, in order. A focused element that leaves the document, or turns disabled, fires no
  // focusin, so the record outlives it.
  const focusedLine = useRef<string | null>(null)
  const focusedControl = useRef<HTMLElement | null>(null)
  const shownLines = useRef<string[]>([])
  // The control focus was just moved to, while the key that pressed the one before may still be held. That key's
  // repeats are not presses on it: a held Enter would otherwise reverse the change, or press a Remove or Close. Only
  // repeats are dropped, and the next fresh Enter ends it, so no press is ever swallowed and no release is awaited.
  const handedTo = useRef<HTMLElement | null>(null)
  // A line that leaves while it holds focus, or a stepper that reaches its limit while focused, takes focus with it to
  // the page, where a keyboard user is lost and Escape reaches the dialog only as a cancel the browser may not let it
  // refuse. Focus goes to the line's other stepper, else its Remove; for a line that left, to the next line's Remove,
  // else the previous one's, else Close.
  useLayoutEffect(() => {
    const dialog = dialogRef.current
    const previous = shownLines.current
    const shown = dialog ? lineIds(dialog) : []
    shownLines.current = shown
    const gone = focusedLine.current
    if (!dialog || gone === null) return
    if (shown.includes(gone)) {
      const control = focusedControl.current as HTMLButtonElement | null
      if (!control?.disabled || !control.hasAttribute('data-line-step')) return
      const li = control.closest<HTMLElement>('[data-line-id]')
      const other = [...(li?.querySelectorAll<HTMLButtonElement>('[data-line-step]') ?? [])].find(
        (step) => step !== control && !step.disabled
      )
      handedTo.current = other ?? li?.querySelector<HTMLElement>('[data-line-remove]') ?? null
      handedTo.current?.focus()
      return
    }
    focusedLine.current = null
    const at = previous.indexOf(gone)
    const survivor =
      previous.slice(at + 1).find((id) => shown.includes(id)) ??
      previous
        .slice(0, Math.max(at, 0))
        .reverse()
        .find((id) => shown.includes(id))
    handedTo.current =
      (survivor !== undefined ? removeButton(dialog, survivor) : null) ??
      dialog.querySelector<HTMLElement>('[data-drawer-close]')
    handedTo.current?.focus()
  })

  // The dialog leaves the document only after its own close() has given focus back.
  const [mounted, setMounted] = useState(false)
  if (open && !mounted) setMounted(true)

  useEffect(() => {
    if (!mounted) return
    const track = (event: FocusEvent) => {
      const target = event.target as HTMLElement | null
      focusedLine.current = target?.closest<HTMLElement>('[data-line-id]')?.dataset.lineId ?? null
      focusedControl.current = focusedLine.current === null ? null : target
    }
    document.addEventListener('focusin', track)
    return () => document.removeEventListener('focusin', track)
  }, [mounted])

  // A modal <dialog>: the browser moves focus into it, keeps Tab inside, makes the page inert, closes it on Escape,
  // and on close gives focus back where it was without a scroll of the page. No auto-dismiss: it stays until
  // dismissed. A layout effect, so the panel's slide has started before DrawerCtas looks for it.
  useLayoutEffect(() => {
    const dialog = dialogRef.current
    if (!dialog) return
    if (open) {
      show(dialog)
    } else {
      hide(dialog)
      setMounted(false)
    }
  }, [open, mounted])

  if (!mounted || typeof document === 'undefined') return null
  const { count, lines, total } = getContents()
  const isEmpty = lines.length === 0
  // Portalled to <body>, outside the page's stacking contexts. The close event follows a close the browser makes
  // itself; a dialog already shown again by then stays open.
  return createPortal(
    <dialog
      ref={dialogElement}
      className={styles.root}
      aria-label="Shopping cart"
      data-testid="cart-drawer"
      onKeyDown={(event) => {
        if (event.repeat && event.key === 'Enter' && event.target === handedTo.current) {
          event.preventDefault()
          return
        }
        // Only a fresh Enter ends it: another key pressed meanwhile (a Shift) leaves the held Enter held.
        if (!event.repeat && event.key === 'Enter') handedTo.current = null
        // Taken here, the press never becomes the dialog's cancel: the drawer stays open.
        if (event.key === 'Escape' && dismissTop()) event.preventDefault()
      }}
      onCancel={(event) => {
        // A press whose keydown missed the dialog, as when focus fell to the page after a removed line's button left,
        // reaches it only as this cancel: an open tip still closes first, and the drawer stays.
        if (dismissTop()) event.preventDefault()
      }}
      onClose={() => {
        if (!dialogRef.current?.open) close()
      }}
    >
      <OverlayLayer layer={layer}>
      <div className={styles.scrim} onClick={close} />
      <aside className={styles.panel} ref={panelRef}>
        <header className={styles.head}>
          <h2 className={styles.title}>{`Shopping Cart (${count})`}</h2>
          <button
            type="button"
            className={styles.close}
            onClick={close}
            aria-label="Close"
            data-drawer-close
          >
            {icons.close}
          </button>
        </header>

        <div className={styles.body}>
          {isEmpty ? (
            <div className={styles.empty} data-testid="cart-drawer-empty">
              <img className={styles.emptyArt} src={emptyArt} alt="" aria-hidden />
              <p className={styles.emptyTitle}>Nothing here... yet!</p>
              <p className={styles.emptyBody}>
                Explore the Shop and discover your next favorite item.
              </p>
              <Link to={itemsHref} className={styles.cta} data-variant="glass" onClick={close}>
                Start shopping
              </Link>
            </div>
          ) : null}

          {justAdded > 0 ? (
            <div className={styles.banner} data-testid="cart-drawer-banner">
              <span className={styles.bannerCheck}>
                <CheckCircle />
              </span>
              <p>
                <strong>{justAdded === 1 ? '1 Item' : `${justAdded} Items`}</strong> successfully
                added to cart!
              </p>
            </div>
          ) : null}

          <ul className={styles.list}>
            {lines.map((line) => (
              <DrawerLine key={line.id} line={line} credits={credits} removeIcon={icons.remove} />
            ))}
          </ul>
        </div>

        {/* No total and nothing to check out on an empty cart: the empty state carries its own CTA. */}
        {isEmpty ? null : (
          <footer className={styles.foot}>
            <div className={styles.total}>
              <span className={styles.totalLabel}>
                Total: {count === 1 ? '1 item' : `${count} items`}
              </span>
              {total !== null
                ? credits(total, styles.totalVal, styles.coin, 'cart-drawer-total')
                : null}
            </div>
            {/* Dismiss on the left, advance on the right, and advancing stops at the cart. */}
            <DrawerCtas
              Link={Link}
              cartHref={cartHref}
              onCartPage={onCartPage}
              panel={panelRef}
              onClose={close}
            />
          </footer>
        )}
      </aside>
      </OverlayLayer>
    </dialog>,
    document.body
  )
}
