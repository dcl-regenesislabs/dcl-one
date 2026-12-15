// from: shop@3a322cf9:app/src/components/BuyModal/modal.styles.ts (the shell both checkout dialogs share),
//       app/src/components/BuyModal/BuyModal.tsx (the head, the item row, the no-funds screen, the failure panel),
//       app/src/components/CartCheckoutModal/CartCheckoutModal.tsx (Processing's counted step, NoFunds' line list),
//       app/src/components/CreditPackPicker/CreditPackPicker.tsx, app/src/components/Icons/WarningTriangleIcon.tsx,
//       app/src/intl/en.json (buyModal, cartCheckout)
// The checkout dialogs' shell, shared as upstream's modal.styles is: Buy now's (detail/components/BuyModal.tsx), the
// cart's (CartCheckoutModal.tsx) and the resale ones (LegacyOrderBuy.tsx, LandTradeBuy.tsx). The shell is `Modal`'s
// purchase layout, which holds the dialog's behaviour (focus moves in and back, Tab stays inside, Escape closes); the
// kit adds the browser asking before a purchase being sent is left, and the screens the dialogs draw: the balance line,
// an item, the packs that finish a purchase the Credits fall short of, the progress and the failure panel.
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
import { CurrencyTip, Modal, ShopCatalogueCreditsAmount, ShopCatalogueManaAmount, ShopConfetti, ShopManaMark, shopCreditsCoinUrl } from "@dcl/one-ui";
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

/**
 * While `busy`, the browser asks before the page is left, which would leave a purchase being sent unwatched. Called by
 * the dialog itself, not its shell, so it holds through an approval step drawn in the shell's place.
 */
export function useLeaveHold(busy: boolean) {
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
}

/** Whether the focus was lost from `dialog`: to the page (a focused control removed) or onto one of its own controls disabled. */
function focusLost(dialog: HTMLElement): boolean {
  const active = document.activeElement as (HTMLElement & { disabled?: boolean }) | null;
  return active === null || active === document.body || (active !== dialog && dialog.contains(active) && active.disabled === true);
}

/**
 * Tab and Shift+Tab stay on the dialog's own controls: from its last to its first and back, from the dialog itself to its
 * first or last, and with no control at all (a purchase on its way) on the dialog. A native modal dialog lets Tab leave
 * for the browser's own controls past its last one, where a reader in the middle of a purchase would lose it.
 */
function trapTab(dialog: HTMLElement, e: KeyboardEvent<HTMLElement>) {
  if (e.key !== "Tab") return;
  const focusable = [...dialog.querySelectorAll<HTMLElement>('a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])')];
  if (focusable.length === 0) {
    e.preventDefault();
    dialog.focus({ preventScroll: true });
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

/**
 * The checkout dialogs' shell: `Modal`'s purchase layout (Figma `shop-purchase-modal` with its `shop-modal-header`),
 * holding the title, the close button (gone while a purchase runs, when Escape and the backdrop do nothing either), the
 * balance line and one body per phase. `Modal` moves the focus in and back, makes the page inert and closes an open tip
 * on Escape before the dialog; the shell keeps Tab on the dialog's controls. The dialog itself takes the first focus, as
 * it did before this shell, so a reader starts at its name.
 */
export function DialogShell(props: {
  /** The title the design draws: "Buy Item", "Purchase complete!". */
  title: string;
  /** What is bought, read after the title in the dialog's name ("Buy Item — Nacho Hat") and not drawn. */
  subject?: string;
  /** The balance line under the title. Without it the header holds the title alone. */
  balance?: DialogBalance;
  testId: string;
  busy: boolean;
  onClose(): void;
  /** The processing and loading screens keep the card's full height. */
  tall?: boolean;
  /** The packs that finish a purchase need the design's wider card (791px). */
  wide?: boolean;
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
  // The dialog element, read from the content: `Modal` keeps its own ref. It is the first focus, and where a lost focus
  // comes back to.
  const dialogRef = useRef<HTMLElement | null>(null);
  const contentRef = useRef<HTMLDivElement | null>(null);
  const setContent = useCallback((element: HTMLDivElement | null) => {
    contentRef.current = element;
    if (element) dialogRef.current = element.closest("dialog");
  }, []);
  // A screen that replaces the focused action (Buy, as the wallet is asked; Try again) takes the focus with it, to the
  // page; one that disables it (a pack being ordered, the network switch while the wallet asks) leaves the focus on a
  // control no key reaches. Either way it comes back to the dialog before the next key, whichever component's update
  // caused it, so the dialog watches its own content rather than its own renders. A dialog with another one open above
  // it is inert, so its focus() does nothing there and the dialog on top keeps the focus.
  const repair = useCallback(() => {
    const dialog = dialogRef.current;
    if (dialog && focusLost(dialog)) dialog.focus({ preventScroll: true });
  }, []);
  // On each of the shell's own renders, before the screen is drawn…
  useLayoutEffect(repair);
  // …and on any change to its content, whichever component made it, before the next key.
  useLayoutEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;
    const observer = new MutationObserver(repair);
    observer.observe(dialog, { subtree: true, childList: true, attributes: true, attributeFilter: ["disabled", "hidden", "inert"] });
    return () => observer.disconnect();
  }, [repair]);
  return (
    <Modal
      layout="purchase"
      title={
        <>
          {props.title}
          {props.subject ? (
            <>
              {" "}
              <span className={styles.sr}>{`— ${props.subject}`}</span>
            </>
          ) : null}
        </>
      }
      subtitle={props.balance ? <DialogBalanceLine balance={props.balance} testId={props.testId} /> : undefined}
      className={props.wide ? styles.wide : undefined}
      dismissible={!props.busy}
      closeButton={!props.busy}
      initialFocusRef={dialogRef}
      onClose={props.onClose}
      onKeyDown={(e) => trapTab(e.currentTarget, e)}
      tabIndex={-1}
      data-shop-tokens=""
      data-testid={props.testId}
    >
      <div ref={setContent} className={styles.content} data-tall={props.tall || undefined} data-phase={props.phase} data-method={props.method || undefined}>
        {props.status !== undefined ? (
          <p className={styles.sr} role="status" aria-atomic="true" data-testid={`${props.testId}-status`}>
            {props.status}
          </p>
        ) : null}
        {props.children}
      </div>
    </Modal>
  );
}

/** A MANA purchase's network: its balance and its prices carry that network's MANA mark. */
export type DialogMana = { network: "ethereum" | "polygon" };

/**
 * The head's balance: the buyer's Credits, or their MANA on a MANA-only purchase's network. `null` when it can't be
 * read: a dash, never an amount.
 */
export type DialogBalance = { credits: number | null } | ({ mana: ManaWei | null } & DialogMana);

/** The balance line under the title: the Credits, or the MANA on `mana`'s network for a purchase paid only in MANA. */
export function DialogBalanceLine({ balance, testId }: { balance: DialogBalance; testId: string }) {
  return (
    <span className={styles.balance} data-testid={`${testId}-balance`}>
      <span>{"mana" in balance ? TEXT.manaBalance : TEXT.balance}</span>
      {"mana" in balance ? (
        <>
          <ShopManaMark network={balance.network} size={12} className={styles.balanceIco} />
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
    </span>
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
  /** The price's test id, where a dialog reads it: on the MANA or the Credits amount, whichever the row draws. */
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
            <ShopCatalogueCreditsAmount credits={priceCredits * quantity} colour full coinClassName={styles.priceIco} testId={priceTestId} />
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
