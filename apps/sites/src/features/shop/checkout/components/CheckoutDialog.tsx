// from: shop@3a322cf9:app/src/components/BuyModal/modal.styles.ts (the shell both checkout dialogs share),
//       app/src/components/BuyModal/BuyModal.tsx (the head, the item row, the no-funds screen, the failure panel),
//       app/src/components/CartCheckoutModal/CartCheckoutModal.tsx (Processing's counted step, NoFunds' line list),
//       app/src/components/CreditPackPicker/CreditPackPicker.tsx, app/src/components/Icons/WarningTriangleIcon.tsx,
//       app/src/intl/en.json (buyModal, cartCheckout)
// The checkout dialogs' shell, shared as upstream's modal.styles is: Buy now's (detail/components/BuyModal.tsx) and the
// cart's (CartCheckoutModal.tsx). It holds the dialog's behaviour (focus moves in and back, Tab stays inside, Escape
// closes, the browser asks before leaving a purchase being sent) and the screens both draw: the head with the Credits
// balance, an item, the packs that finish a purchase the Credits fall short of, the progress and the failure panel.
import { ReviewEndedError, type ReviewToken } from "@shop/model/review";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type AnchorHTMLAttributes,
  type ButtonHTMLAttributes,
  type CSSProperties,
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
} from "react";

import loaderLogo from "../../credits/assets/loader-logo.svg?url";
import { useBalance, useCreditPacks } from "../../credits/hooks";
import { CARD_CLOSED, cardPurchasesOf, cardRefusal } from "@shop/credits/credits";
import { useCardSwitch } from "../../credits/cardSwitch";
import { useShopWallet } from "@dcl/one-ui/apps/shop/wallet-account";
import { isIapMode } from "@dcl/one-ui/apps/shop/iap";
import { MAX_OFFER_PACKS, offerablePacks } from "@shop/credits/packs";
import { createPackCheckout } from "@dcl/one-ui/apps/shop/credits/payments";
import CategoryFlap from "../../discovery/components/CategoryFlap";
import { CurrencyTip, OverlayLayer, ShopCatalogueCreditsAmount, ShopCatalogueManaAmount, ShopConfetti, ShopManaMark, shopCreditsCoinUrl, useOverlayLayer } from "@dcl/one-ui";
import { formatMana, type ManaWei } from "@shop/model/money";
import { useCreatorName } from "@dcl/one-ui/apps/shop/useShopProfiles";
import { rarityCardPalette } from "@shop/discovery/lib/rarity";
import type { CartLineDisplay } from "@shop/model/purchase";
import { Link } from "react-router";
import { SHOP_BASE } from "@shop/route-aliases";
import buyErrorArt from "../assets/buy-error.png?url";
import packCoin from "../assets/pack-coin.webp?url";
import { friendlyError } from "@shop/checkout/lib/errors";
import { useShopServices } from "@dcl/one-ui/apps/shop/checkout/services";
import styles from "./CheckoutDialog.module.css";


const TEXT = {
  balance: "My Credits Balance:",
  manaBalance: "My MANA Balance:",
  close: "Close",
  insufficient: "Insufficient Funds.",
  needToBuy: "You will need to buy",
  toPurchaseOne: "to purchase this item.",
  toPurchaseMany: "to purchase these items.",
  learnMore: "Learn More",
  cancel: "Cancel",
  buy: "Buy",
  errorHeadline: "We couldn't complete your purchase this time.",
  errorBody: "Don't worry, your Credits are safe. Please try again in a moment.",
  tryAgain: "Try again",
  itemFallback: "Item",
  packsFailed: "Couldn't start the Credits checkout — please try again.",
  inApp: "Get Credits in the Decentraland app, then come back to finish this purchase.",
} as const;

export type DialogHandle = { ref: RefObject<HTMLDivElement | null>; onKeyDown(e: KeyboardEvent): void; focus(): void };

/**
 * A modal dialog's behaviour: focus moves in when it opens and back to what had it (the button that opened it) when it
 * goes, Tab and Shift+Tab stay inside, Escape asks to close (the caller refuses while a purchase runs), and while
 * `busy` the browser asks before the page is left, which would leave a purchase being sent unwatched.
 */
export function useDialog(busy: boolean, onClose: () => void): DialogHandle {
  const ref = useRef<HTMLDivElement>(null);
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  useEffect(() => {
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape" && !e.defaultPrevented && ref.current) closeRef.current();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
  useEffect(() => {
    if (!busy) return;
    const hold = (e: BeforeUnloadEvent) => {
      e.preventDefault();
      // Older Chromium and some web views prompt only when this is set.
      e.returnValue = "";
    };
    window.addEventListener("beforeunload", hold);
    return () => window.removeEventListener("beforeunload", hold);
  }, [busy]);
  // What had the focus as the dialog opened (the button that opened it, or the page itself where a click focuses no
  // button, as in Safari) is read before anything below can move it, and is where it goes back when the dialog does.
  useLayoutEffect(() => {
    const before = typeof document !== "undefined" ? (document.activeElement as HTMLElement | null) : null;
    ref.current?.focus();
    return () => before?.focus?.();
  }, []);
  // A screen that replaces the focused action (Buy, as the wallet is asked; Try again) takes the focus with it, to the page
  // behind; one that disables it (the network switch while the wallet asks) leaves the focus on a control no key reaches,
  // with no event to say so. Either way it comes back to the dialog before the screen is drawn, unless a dialog over this
  // one holds it.
  useLayoutEffect(() => {
    const root = ref.current;
    if (!root) return;
    const active = document.activeElement as (HTMLElement & { disabled?: boolean }) | null;
    const lost = active === null || active === document.body || (active !== root && root.contains(active) && active.disabled === true);
    if (!lost) return;
    const modals = document.querySelectorAll('[aria-modal="true"]');
    if (modals[modals.length - 1] === root) root.focus();
  });
  // One handle for the dialog's life: what it holds reads the ref, so an effect depending on it runs only when it should.
  return useMemo(() => ({ ref, onKeyDown: (e: KeyboardEvent) => trapTab(ref.current, e), focus: () => ref.current?.focus() }), []);
}

/**
 * A modal dialog keeps Tab and Shift+Tab inside it: from its last control to its first and back, from the dialog itself to
 * its first or last, and with no control at all (a purchase on its way) on the dialog.
 */
function trapTab(root: HTMLDivElement | null, e: KeyboardEvent) {
  if (e.key !== "Tab" || !root) return;
  const focusable = [...root.querySelectorAll<HTMLElement>('a[href], button:not([disabled]), input:not([disabled]), [tabindex]:not([tabindex="-1"])')];
  if (focusable.length === 0) {
    e.preventDefault();
    root.focus();
    return;
  }
  const first = focusable[0]!;
  const last = focusable[focusable.length - 1]!;
  const at = focusable.indexOf(document.activeElement as HTMLElement);
  if (at === -1) {
    e.preventDefault();
    (e.shiftKey ? last : first).focus();
  } else if (e.shiftKey && at === 0) {
    e.preventDefault();
    last.focus();
  } else if (!e.shiftKey && at === focusable.length - 1) {
    e.preventDefault();
    first.focus();
  }
}

/** The scrim and the card. A click on the scrim closes, except while a purchase runs. */
export function DialogShell(props: {
  dialog: DialogHandle;
  label: string;
  testId: string;
  busy: boolean;
  onClose(): void;
  /** The processing and loading screens keep the card's full height. */
  tall?: boolean;
  phase?: string;
  method?: boolean;
  /**
   * What the purchase is doing, announced as it changes: a status region kept mounted for the dialog's life, so each
   * step (the wallet asked, an approval or a sale still confirming, the purchase complete) is read out. Given by the
   * dialogs that announce through it.
   */
  status?: string;
  children: ReactNode;
}) {
  // The tips inside draw into the shell, above the page and outside the card's opening animation.
  const [root, setRoot] = useState<HTMLDivElement | null>(null);
  const { layer, dismissTop } = useOverlayLayer(root);
  const { ref: dialogRef } = props.dialog;
  const ref = useCallback(
    (element: HTMLDivElement | null) => {
      dialogRef.current = element;
      setRoot(element);
    },
    [dialogRef],
  );
  useEffect(() => {
    // Ahead of the dialog's own Escape (useDialog's, on the window): an open tip closes alone and the press stops there.
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape" && dismissTop()) e.preventDefault();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [dismissTop]);
  return (
    <div className={styles.root} data-shop-tokens role="dialog" aria-modal="true" aria-label={props.label} data-testid={props.testId} ref={ref} tabIndex={-1} onKeyDown={props.dialog.onKeyDown}>
      <OverlayLayer layer={layer}>
        {props.status !== undefined ? (
          <p className={styles.sr} role="status" aria-atomic="true" data-testid={`${props.testId}-status`}>
            {props.status}
          </p>
        ) : null}
        <div className={styles.scrim} onClick={props.busy ? undefined : props.onClose} aria-hidden="true" data-testid={`${props.testId}-scrim`} />
        <div className={styles.card} data-tall={props.tall || undefined} data-phase={props.phase} data-method={props.method || undefined}>
          {props.children}
        </div>
      </OverlayLayer>
    </div>
  );
}

/** A MANA purchase's network: its balance and its prices carry that network's MANA mark. */
export type DialogMana = { network: "ethereum" | "polygon" };

/**
 * The head's balance: the buyer's Credits, or their MANA on a MANA-only purchase's network. `null` when it can't be
 * read: a dash, never an amount.
 */
export type DialogBalance = { credits: number | null } | ({ mana: ManaWei | null } & DialogMana);

/**
 * The title, the close button (gone while a purchase runs) and the balance: the Credits, or the MANA on `mana`'s network
 * for a purchase paid only in MANA.
 */
export function DialogHead(props: { title: string; balance: DialogBalance; busy: boolean; onClose(): void; testId: string; children?: ReactNode }) {
  const balance = props.balance;
  return (
    <div className={styles.head}>
      <div className={styles.headrow}>
        <h2 className={styles.title}>{props.title}</h2>
        {!props.busy ? (
          <button type="button" className={styles.x} onClick={props.onClose} aria-label={TEXT.close} data-testid={`${props.testId}-close`}>
            <svg viewBox="0 0 18 18" width="18" height="18" aria-hidden="true">
              <path d="M4 4l10 10M14 4L4 14" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />
            </svg>
          </button>
        ) : null}
      </div>
      <div className={styles.balance} data-testid={`${props.testId}-balance`}>
        <span className={styles.balanceLabel}>{"mana" in balance ? TEXT.manaBalance : TEXT.balance}</span>
        {"mana" in balance ? (
          <>
            <ShopManaMark network={balance.network} size={14} className={styles.balanceIco} />
            <span className={styles.balanceValue}>{balance.mana === null ? "—" : formatMana(balance.mana, { group: true })}</span>
          </>
        ) : balance.credits === null ? (
          // A balance that can't be read: the coin and a dash, and no amount for a screen reader to announce.
          <>
            <CurrencyTip currency="credits">
              {(ref) => <img ref={ref} src={shopCreditsCoinUrl} alt="" aria-hidden="true" className={styles.balanceIco} />}
            </CurrencyTip>
            <span className={styles.balanceValue}>—</span>
          </>
        ) : (
          <ShopCatalogueCreditsAmount credits={balance.credits} colour full className={`${styles.balanceValue} ${styles.balanceAmount}`} coinClassName={styles.balanceIco} />
        )}
      </div>
      {props.children}
    </div>
  );
}

const WarningIcon = () => (
  <svg viewBox="0 0 20 20" width="24" height="24" aria-hidden="true">
    <path
      className={styles.warningMark}
      d="M10 0a10 10 0 1 1 0 20 10 10 0 0 1 0-20Zm0 2a8 8 0 1 0 0 16 8 8 0 0 0 0-16Zm0 11a1 1 0 1 1 0 2 1 1 0 0 1 0-2Zm0-8a1 1 0 0 1 1 1v5a1 1 0 1 1-2 0V6a1 1 0 0 1 1-1Z"
    />
  </svg>
);

/** The warm banner with the warning glyph: a `status`, or an `alert` for what the buyer must act on (a price that moved). */
export function DialogWarning({ testId, status, alert, children }: { testId?: string; status?: boolean; alert?: boolean; children: ReactNode }) {
  return (
    <div className={styles.warning} role={alert ? "alert" : status ? "status" : undefined} data-testid={testId}>
      <WarningIcon />
      <p className={styles.warningText}>{children}</p>
    </div>
  );
}

/** A link-styled button inside a banner (the way back for a wallet). */
export function DialogTextButton({ onClick, children }: { onClick(): void; children: ReactNode }) {
  return (
    <button type="button" className={styles.warningLink} onClick={onClick}>
      {children}
    </button>
  );
}

/** Whether an item's tile carries the rarity flap: a wearable's or an emote's. */
function flapped(category: string | undefined): boolean {
  return category === undefined || category === "wearable" || category === "emote";
}

/**
 * An item: its artwork on its rarity's tile with the category flap, its name (and units), its creator and its price, in
 * Credits, or in MANA on its network (`priceMana`) for a purchase paid only in MANA.
 */

export function DialogAsset({
  display,
  priceCredits,
  priceMana,
  quantity = 1,
  testId,
  priceTestId,
  flapTestId = "dialog-flap",
}: {
  display: CartLineDisplay;
  priceCredits: number;
  priceMana?: DialogMana & { wei: ManaWei };
  quantity?: number;
  /** The price's test id, where a dialog reads it. */
  priceTestId?: string;
  testId?: string;
  /** The category flap's test id: each dialog names its own. */
  flapTestId?: string;
}) {
  const creator = useCreatorName(display.creator);
  const tile = { "--buy-tile": rarityCardPalette(display.rarity).background } as CSSProperties;
  return (
    <div className={styles.asset} data-testid={testId}>
      <div className={styles.thumb} style={tile}>
        {/* The rarity flap is a wearable's or an emote's: a LAND or a NAME has no rarity to show. */}
        {flapped(display.category) ? <CategoryFlap item={{ category: display.category ?? "wearable", wearableCategory: display.wearableCategory, rarity: display.rarity ?? "" }} size="sm" testId={flapTestId} /> : null}
        {display.thumbnail ? <img src={display.thumbnail} alt="" /> : null}
      </div>
      <div className={styles.info}>
        <div>
          <div className={styles.name} title={display.name}>
            {display.name || TEXT.itemFallback}
            {quantity > 1 ? <span className={styles.qty}>{`× ${quantity}`}</span> : null}
          </div>
          {display.creator ? <div className={styles.creator}>{creator ? `By ${creator}` : " "}</div> : null}
        </div>
        {priceMana ? (
          <div className={styles.price}>
            <ShopCatalogueManaAmount wei={priceMana.wei} network={priceMana.network} markSize="lg" testId={priceTestId} />
          </div>
        ) : (
          <div className={styles.price}>
            <ShopCatalogueCreditsAmount credits={priceCredits * quantity} colour full coinClassName={styles.priceIco} />
          </div>
        )}
      </div>
    </div>
  );
}

/** Several items, in a list that scrolls before the packs and buttons below it leave the screen. */
export function DialogAssetList({ children }: { children: ReactNode }) {
  return (
    <div className={styles.scroll} data-testid="dialog-lines">
      {children}
    </div>
  );
}

/**
 * Not enough Credits and no MANA that can pay: what the buyer is short, the items, and the packs that finish the
 * purchase (all of them when none does), the cheapest of those picked. Buy leaves for the pack checkout through the
 * caller's hand-off (`onLeave`, then `onCheckout` with the order it created); a dialog closed while the checkout is
 * being created never leaves.
 */
export function NoFundsBody(props: {
  /** The whole Credits the buyer must add. */
  shortfall: number;
  /** How many units the purchase holds: "this item" or "these items". */
  units: number;
  /** The items, as `DialogAsset`s (several in a `DialogAssetList`). */
  items: ReactNode;
  /** The cart's banner puts Learn More on a line of its own, as upstream's. */
  learnMoreBelow?: boolean;
  /**
   * The price is still being checked: the shortfall is the shown offer's, which the check may change (a lower price, an
   * item gone), so no pack can be bought until the check confirms the Credits still fall short.
   */
  checking?: boolean;
  /** A status line above the buttons (why the purchase waits). */
  notice?: ReactNode;
  testId: string;
  /**
   * The buyer's confirmation the pack checkout is for (`@shop/model/review`), begun at the click: read before the order is
   * created and again once it is. Ended by then, nothing leaves and the hand-off is dropped.
   */
  review(): ReviewToken;
  /** Leaves the hand-off; returns its attempt, which a failure drops. */
  onLeave(): string | null;
  onFailed(attempt: string | null): void;
  onCancel(): void;
  onCheckout(session: { orderId: string; url?: string }): void;
}) {
  const { client } = useShopServices();
  const { packs } = useCreditPacks();
  const offer = useMemo(() => offerablePacks(packs.slice(0, MAX_OFFER_PACKS), props.shortfall), [packs, props.shortfall]);
  const cover = offer.packs.find((p) => p.credits >= props.shortfall) ?? offer.packs[offer.packs.length - 1];
  const [picked, setPicked] = useState<string | null>(null);
  const selectedId = picked ?? cover?.id ?? null;
  // Only a pack the offer still holds can be bought: when a new shortfall drops the buyer's pick, nothing is selected
  // until they pick again, rather than another pack they did not choose.
  const selected = offer.packs.find((p) => p.id === selectedId) ?? null;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Back from Stripe through the browser's page cache, the page comes back as it was left: Buy pressed.
  useEffect(() => {
    const onShow = (e: PageTransitionEvent) => {
      if (e.persisted) setBusy(false);
    };
    window.addEventListener("pageshow", onShow);
    return () => window.removeEventListener("pageshow", onShow);
  }, []);
  const mounted = useRef(true);
  useEffect(() => {
    // Set here too: StrictMode runs this effect's cleanup and then the effect again.
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  const iap = isIapMode();
  // The node's card switch (`cardPurchases` on the buyer's balance read): off, the packs and Buy give way to a
  // line saying so, as in the app. A balance that can't be read leaves the node's own refusal to say so; one still
  // being read lets no pack be bought until it lands or `CARD_READ_BOUND_MS` passes, whichever is first.
  const { account } = useShopWallet();
  const balance = useBalance(account);
  const card = useCardSwitch(!account || balance.isError ? "open" : cardPurchasesOf(balance.data), account);
  const closed = card === "paused" ? card : null;
  const noPacks = iap || closed != null;
  const cardPending = card === undefined;

  async function buy() {
    // The Buy button's `disabled` is what stops a press; this only guards a call from anywhere else.
    if (!selected || props.checking || cardPending) return;
    setBusy(true);
    setError(null);
    const review = props.review();
    const leaving = props.onLeave();
    try {
      const session = await createPackCheckout(selected.id, review, client);
      // The order's answer may come late: a dialog gone, or a review ended meanwhile, leaves for no checkout.
      if (!mounted.current || !review.live()) {
        props.onFailed(leaving);
        if (mounted.current) setBusy(false);
        return;
      }
      props.onCheckout(session);
    } catch (e) {
      props.onFailed(leaving);
      if (!mounted.current) return;
      // Ended while the order was created: the dialog already says why, and nothing is to be tried again here.
      if (e instanceof ReviewEndedError) {
        setBusy(false);
        return;
      }
      const refused = cardRefusal(e);
      setError(refused ? CARD_CLOSED[refused] : friendlyError(e, TEXT.packsFailed));
      setBusy(false);
    }
  }

  return (
    <DialogBody>
      <div className={styles.warning} data-testid={`${props.testId}-insufficient`}>
        <WarningIcon />
        <p className={styles.warningText}>
          <b>{TEXT.insufficient}</b> {TEXT.needToBuy} <b>{`${props.shortfall.toLocaleString("en-US")} Credits`}</b> {props.units > 1 ? TEXT.toPurchaseMany : TEXT.toPurchaseOne}
          {iap ? (
            // Credits are sold in the app there: the way forward, since this dialog offers no packs.
            <>
              {props.learnMoreBelow ? <br /> : " "}
              {TEXT.inApp}
            </>
          ) : closed ? (
            <>
              {props.learnMoreBelow ? <br /> : " "}
              <span data-testid={`${props.testId}-card-closed`} data-card={closed}>
                {CARD_CLOSED[closed]}
              </span>
            </>
          ) : (
            <>
              {props.learnMoreBelow ? <br /> : " "}
              <a className={styles.warningLink} href={`${SHOP_BASE}/credits`} target="_blank" rel="noopener noreferrer">
                {TEXT.learnMore}
              </a>
            </>
          )}
        </p>
      </div>
      {props.items}
      {noPacks ? null : (
        <>
          <div className={styles.packs} data-testid="credit-packs">
            {offer.packs.map((p) => (
              <button
                key={p.id}
                type="button"
                className={styles.pack}
                data-testid="credit-pack"
                data-on={p.id === selectedId || undefined}
                aria-pressed={p.id === selectedId}
                aria-label={`${p.credits.toLocaleString("en-US")} Credits for $${p.usd.toFixed(2)}`}
                onClick={() => setPicked(p.id)}
              >
                <img className={styles.packIco} src={packCoin} alt="" />
                <span className={styles.packAmount}>{p.credits.toLocaleString("en-US")}</span>
                <span className={styles.packUsd}>(${p.usd.toFixed(2)})</span>
              </button>
            ))}
          </div>
          <div className={styles.total}>
            <ShopCatalogueCreditsAmount credits={selected?.credits ?? 0} colour full className={styles.totalCredits} coinClassName={styles.totalIco} testId="topup-total-credits" />
            <span className={styles.totalUsd}>${(selected?.usd ?? 0).toFixed(2)}</span>
          </div>
        </>
      )}
      {error ? (
        <p className={styles.warningText} role="alert">
          {error}
        </p>
      ) : null}
      {props.notice}
      <DialogCtas>
        <DialogButton variant="outline" onClick={props.onCancel}>
          {TEXT.cancel}
        </DialogButton>
        {noPacks ? null : (
          <DialogButton variant="gradient" onClick={() => void buy()} disabled={busy || !selected || !!props.checking || cardPending} data-testid={`${props.testId}-topup`}>
            {TEXT.buy}
          </DialogButton>
        )}
      </DialogCtas>
    </DialogBody>
  );
}

/** A screen's body; `processing` centres it in the card's full height, as the loading and progress screens are. */
export function DialogBody({ processing, testId, children }: { processing?: boolean; testId?: string; children: ReactNode }) {
  return (
    <div className={styles.body} data-processing={processing || undefined} data-testid={testId}>
      {children}
    </div>
  );
}

/** A line under the item, centred, in the design's body text: how the purchase is paid, say. */
export function DialogNote({ testId, children }: { testId?: string; children: ReactNode }) {
  return (
    <p className={styles.note} data-testid={testId}>
      {children}
    </p>
  );
}

/** The screen's buttons, side by side, or stacked (`stack`). */
export function DialogCtas({ stack, children }: { stack?: boolean; children: ReactNode }) {
  return (
    <div className={styles.ctas} data-stack={stack || undefined}>
      {children}
    </div>
  );
}

type Variant = "gradient" | "outline" | "ruby";

/** A dialog button: the gradient Buy, the outline Cancel, the ruby retry. `full` takes the row's width. */
export function DialogButton({ variant, full, ...rest }: { variant: Variant; full?: boolean } & ButtonHTMLAttributes<HTMLButtonElement>) {
  return <button type="button" {...rest} className={styles.btn} data-variant={variant} data-full={full || undefined} />;
}

/** A link drawn as a dialog button (Try in world, Go to backpack). */
export function DialogLinkButton({ variant, ...rest }: { variant: Variant } & AnchorHTMLAttributes<HTMLAnchorElement>) {
  return <a {...rest} className={styles.btn} data-variant={variant} />;
}

/** The first price check: a spinner in the card's full height. */
export function LoadingBody() {
  return (
    <DialogBody processing>
      <span className={styles.spinner} aria-hidden="true" />
    </DialogBody>
  );
}

/** A purchase sent and not confirmed yet: the loader, what to expect, and the screen's buttons. */
export function PendingBody({ text, testId, children }: { text: string; testId?: string; children: ReactNode }) {
  return (
    <DialogBody testId={testId}>
      <div className={styles.success}>
        <img className={styles.logo} src={loaderLogo} alt="" width={61} height={61} />
        <p className={styles.processing}>{text}</p>
      </div>
      {children}
    </DialogBody>
  );
}

/** A purchase on its way: the loader, what is happening, and a sliding bar that claims no progress it has not made. */
export function ProcessingBody({ text }: { text: string }) {
  return (
    <DialogBody processing>
      <img className={styles.logo} src={loaderLogo} alt="" width={61} height={61} />
      <div className={styles.processing}>{text}</div>
      <div className={styles.progress} aria-hidden="true">
        <span className={styles.progressFill} />
      </div>
    </DialogBody>
  );
}

/**
 * "Purchase complete!": the celebration over the whole viewport, the check, what was bought (`children`, the line in bold
 * first) and the screen's buttons (`ctas`).
 */
export function CompleteBody({ testId, children, ctas }: { testId?: string; children: ReactNode; ctas: ReactNode }) {
  return (
    <DialogBody>
      <ShopConfetti className={styles.confetti} />
      <div className={styles.complete} data-testid={testId}>
        <svg viewBox="0 0 64 64" width="64" height="64" aria-hidden="true">
          <circle cx="32" cy="32" r="32" className={styles.completeMark} />
          <path d="M20 33l8 8 16-18" fill="none" stroke="#fff" strokeWidth="5" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
        <p className={styles.completeText}>{children}</p>
      </div>
      {ctas}
    </DialogBody>
  );
}

/** The failure panel: the reason (or that the Credits are safe), and a retry when there is one to make. */
/** The failure panel; `link`, a page that can clear it (another item whose purchase holds this one, say). */
export function ErrorBody({ message, onClose, onRetry, link }: { message: string | null; onClose(): void; onRetry?: () => void; link?: { href: string; label: string } }) {
  return (
    <DialogBody>
      <div className={styles.error} data-testid="buy-error">
        <img className={styles.errorArt} src={buyErrorArt} alt="" width={64} height={80} />
        <p className={styles.errorText} role="alert">
          <b>{TEXT.errorHeadline}</b> {message ?? TEXT.errorBody}
        </p>
        {link ? (
          <Link className={styles.errorLink} to={link.href} data-testid="buy-error-link">
            {link.label}
          </Link>
        ) : null}
      </div>
      <DialogCtas>
        <DialogButton variant="outline" full={!onRetry} onClick={onClose}>
          {TEXT.cancel}
        </DialogButton>
        {onRetry ? (
          <DialogButton variant="ruby" onClick={onRetry}>
            {TEXT.tryAgain}
          </DialogButton>
        ) : null}
      </DialogCtas>
    </DialogBody>
  );
}
