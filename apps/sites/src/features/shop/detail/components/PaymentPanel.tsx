// from: shop@2d3bf62:app/src/pages/ItemDetail.tsx (the price block and CTAs), app/src/components/PaymentCtas/PaymentCtas.tsx,
//       app/src/components/PaymentMethodStep/PaymentMethodStep.tsx (the rails), app/src/components/ManaPricingBanner/ManaPricingBanner.tsx

import { useEffect, useId, useState } from "react";
import { useHref, useLinkClickHandler } from "react-router";

import { Button, ShopBuyGuideDialog, ShopOfferStock, ShopSaleTimer, Tooltip } from "@dcl/one-ui";
import Icon from "../../discovery/components/Icon";
import { useCreditsManaSplit } from "@dcl/one-ui/apps/shop/flags";
import { pdpText } from "@shop/detail/lib/copy";
import { chainLabel } from "@shop/model/chain";
import { creditsCeil, formatMana, type ManaWei, type UsdCents } from "@shop/model/money";
import type { PurchaseOffer } from "@shop/model/purchase";
import type { Eligibility, PaymentMethod, Reason, Session } from "@shop/model/settlement";
import { optionStateText, outageText } from "@shop/payment/copy";
import { presentPayment, type MixedPayment, type OptionState, type PaymentOptionView } from "@shop/payment/present";
import { SHOP_BASE } from "@shop/route-aliases";
import ManaGuidance, { type GuidanceRevalidation } from "../../wallet/ManaGuidance";
import { CreditsAmount, ManaAmount } from "../../discovery/components/PriceTag";
import { t } from "@shop/discovery/intl";
import { CARD_CLOSED, type CardPurchases } from "@shop/credits/credits";
import type { OffersStatus } from "@shop/checkout/offer-source";
import accessibility from "../../ShopAccessibility.module.css";
import "./paymentpanel.css";

export type ListingPrice = {
  eligibility: Eligibility;
  credits: number | null;
  mana: ManaWei | null;
  chainId: number;
};

export type WalletView = {
  account: string | null;
  walletAccount: string | null;
  chainId: number | null;
  pendingChainId: number | null;
  accountMismatch: boolean;
  onSignIn?(): void;
  onConnectWallet?(): void;
  onSwitchAccount?(): void;
  onSwitchNetwork?(chainId: number): void;
};

export type PaymentPanelProps = {
  offer: PurchaseOffer | null;
  status: OffersStatus;
  listing: ListingPrice | null;
  session: Session;
  wallet: WalletView;
  item: { name: string; href: string };
  creditsBalance?: UsdCents | null;
  /** The node's card switch, from the buyer's credits read: off, a short purse gets no top-up link, and a note says why. */
  cardPurchases?: CardPurchases;
  manaBalance?: ManaWei | null;
  inCart?: boolean;
  atStockCap?: boolean;
  /** False while the page has no line to add: what it sells isn't known yet, or its read failed. */
  canAdd?: boolean;
  stock?: { supply: number; max: number } | null;
  /**
   * A creator's running sale on the Credits price (Figma pdp-buy-section, type=offer): the price before it, struck next
   * to the current one with the time left as a tag, then the coupon's scale when it limits the offer, or the few units
   * left at that price. Drawn only while Credits is the price shown.
   */
  sale?: { was: number; until?: number; offerStock: { claimed: number; total: number } | null; unitsLeft: number | null } | null;
  /**
   * Figma pdp-buy-section, type=secondary: the item sold out at its creator's price and is bought here from a reseller
   * (MANA only). "Sold out" over the resale price, and View all resellers under the buttons.
   */
  resale?: { soldOut: boolean; onViewAll(): void } | null;
  setupUrl?: string;
  revalidation?: GuidanceRevalidation | null;
  onRetry(): void;
  onBuy(method: PaymentMethod, offer: PurchaseOffer, mixed?: MixedPayment): void;
  onAddToCart(method: PaymentMethod | null): void;
  /**
   * Buy now opens the purchase over the page (upstream's BuyModal, signed in): the panel then shows the price, the stock
   * and the two CTAs only, as upstream's detail page does; how to pay, a top-up and the wallet's state are the dialog's.
   */
  onBuyNow?(): void;
};

type OptionRow = { method: PaymentMethod; view: PaymentOptionView | null; state: OptionState };

function manaChainOf(offer: PurchaseOffer | null, listing: ListingPrice | null): number {
  return offer?.settlement.find((s) => s.method === "mana")?.key.chainId ?? offer?.asset.chainId ?? listing?.chainId ?? 137;
}

// `size` draws Figma's price at that size (the price row's is lg); without it the amount keeps the caller's styles.
function OptionPrice({ row, listing, network, testId = `price-${row.method}`, size }: { row: OptionRow; listing: ListingPrice | null; network: "polygon" | "ethereum"; testId?: string; size?: "lg" }) {
  const quote = row.view?.quote;
  if (quote?.method === "credits") return <CreditsAmount credits={creditsCeil(quote.quoted)} testId={testId} colour size={size} />;
  if (quote?.method === "mana") return <ManaAmount wei={quote.amount} network={network} testId={testId} size={size} />;
  if (row.method === "credits" && listing?.credits) return <CreditsAmount credits={listing.credits} testId={testId} colour size={size} />;
  if (row.method === "mana" && listing?.mana) return <ManaAmount wei={listing.mana} network={network} testId={testId} size={size} />;
  return (
    <span className="shop-pay__noprice" data-testid={testId}>
      {"—"}
    </span>
  );
}

/** Top up keeps the page a single-page app: the link opens the credits page through the router. */
function TopUpButton({ to, bar = false }: { to: string; bar?: boolean }) {
  const href = useHref(to);
  const onClick = useLinkClickHandler<HTMLAnchorElement>(to);
  return (
    <Button variant="primary" size="lg" className={bar ? "shop-pay__barbuy" : "shop-pay__buy"} href={href} onClick={onClick} data-testid={bar ? "bar-top-up" : "cta-top-up"}>
      {t("itemDetail.topUp")}
    </Button>
  );
}

export default function PaymentPanel(props: PaymentPanelProps) {
  const { offer, status, listing, session, wallet, item } = props;
  // The phone's pinned bar shows while the panel's own buttons are out of view (Figma pdp-buy-bar); with no observer (a
  // server render, a test) the buttons count as in view and the bar stays hidden.
  const [ctas, ctasRef] = useState<HTMLDivElement | null>(null);
  const [manaTipAnchor, setManaTipAnchor] = useState<HTMLSpanElement | null>(null);
  // "What do I need to buy this?" (ShopBuyGuideDialog), for a session that can't pay this MANA itself.
  const [guideOpen, setGuideOpen] = useState(false);
  const [ctasOut, setCtasOut] = useState(false);
  useEffect(() => {
    if (!ctas || typeof IntersectionObserver === "undefined") return;
    // One callback can carry several crossings of the same target, oldest first: the last one is where the buttons are now.
    const io = new IntersectionObserver((entries) => setCtasOut(!entries[entries.length - 1]!.isIntersecting));
    io.observe(ctas);
    return () => {
      io.disconnect();
      setCtasOut(false);
    };
  }, [ctas]);
  const cardClosed = props.cardPurchases === "paused" ? props.cardPurchases : null;
  const groupName = useId();
  const split = useCreditsManaSplit();
  const presentation = offer ? presentPayment(offer, session, { creditsBalance: props.creditsBalance, manaBalance: props.manaBalance, split }) : null;
  const quoteFailed = !offer && (status === "routeMissing" || status === "failed");
  const deferToSignIn = quoteFailed && session.kind === "signedOut" && !!wallet.onSignIn;
  const outage = quoteFailed && !deferToSignIn;
  const eligibility = presentation ? null : (listing?.eligibility ?? null);

  const rows: OptionRow[] = presentation
    ? presentation.options.map((view) => ({ method: view.method, view, state: view.state }))
    : (eligibility?.allowed ?? []).map((method) => ({ method, view: null, state: { kind: "unavailable" as const, missing: null } }));
  const primary: PaymentMethod | null = presentation?.primary ?? eligibility?.default ?? null;
  const manaOnly = presentation ? presentation.manaOnly : !!eligibility && !eligibility.allowed.includes("credits");
  const reasons: Reason[] = presentation?.reasons ?? eligibility?.reasons ?? [];
  const guidance = presentation?.guidance ?? eligibility?.guidance ?? null;
  const chainId = manaChainOf(offer, listing);
  const network = chainId === 1 || chainId === 11_155_111 ? "ethereum" : "polygon";

  const [selected, setSelected] = useState<PaymentMethod | null>(primary);
  const [useMixed, setUseMixed] = useState(false);
  useEffect(() => {
    setSelected((current) => (current && rows.some((r) => r.method === current) ? current : primary));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [primary, rows.map((r) => r.method).join(",")]);

  if (status === "loading" && !offer) {
    return (
      <div className="shop-pay" aria-busy="true" data-testid="payment-loading">
        <div className="shop-pay__skeleton" />
        <div className="shop-pay__skeleton shop-pay__skeleton--cta" />
        <div className="shop-pay__skeleton shop-pay__skeleton--cta" />
      </div>
    );
  }
  // A read that failed says so, with its retry, even when nothing is known yet to price: it is no "Not for sale".
  if (rows.length === 0 && quoteFailed) {
    return (
      <div className="shop-pay">
        <div className="shop-pay__outage" role="status" data-testid="payment-outage">
          <p>{status === "routeMissing" ? t("itemDetail.quoteRouteMissing") : t("itemDetail.quoteFailed")}</p>
          <Button variant="secondary" size="sm" onClick={props.onRetry}>
            {t("itemDetail.retryPrice")}
          </Button>
        </div>
      </div>
    );
  }
  if (rows.length === 0) {
    return (
      <div className="shop-pay" data-testid="payment-none">
        <p className="shop-pay__none">{t("itemDetail.notForSale")}</p>
      </div>
    );
  }

  const current = rows.find((r) => r.method === selected) ?? rows[0]!;
  const mixed = current.method === "mana" ? (rows.find((r) => r.method === "mana")?.view?.mixed ?? null) : null;
  const splitting = !!mixed && useMixed;
  const manaQuote = presentation?.options.find((o) => o.method === "mana")?.quote;
  const requiredMana = manaQuote?.method === "mana" ? manaQuote.amount : (listing?.mana ?? null);
  const ready = !!offer && current.state.kind === "ready" && !(current.method === "mana" && wallet.accountMismatch);
  const buyLabel = current.method === "credits" ? t("itemDetail.buyWithCredits") : splitting ? t("itemDetail.buyWithMixed") : t("itemDetail.buyWithMana");

  const stock = props.stock ?? null;
  const inDialog = !!props.onBuyNow;
  const sale = current.method === "credits" ? (props.sale ?? null) : null;
  const resale = props.resale ?? null;
  const manaHint = pdpText("itemDetail.resaleManaHint", { network: chainLabel(chainId) });
  const cartLabel = props.atStockCap ? t("itemDetail.maxInCart") : props.inCart ? t("itemDetail.inCart") : t("itemDetail.addToCart");
  // An email account (web2) can't pay this MANA from its session (an Ethereum line, or Polygon without the relay): the
  // panel stays as ever, and Buy, like "What do I need to buy this?", opens what it takes instead of a dead button.
  const needsWallet = session.kind === "web2" && current.method === "mana" && current.state.kind === "walletRequired";
  const cartDisabled = props.inCart || props.atStockCap || props.canAdd === false || needsWallet;
  const addToCart = () => props.onAddToCart(current.method === primary ? null : current.method);
  // The page's buy action, in the panel and in the phone's pinned bar (`bar`), which takes its own test ids.
  const primaryCta = (bar: boolean) => {
    const className = bar ? "shop-pay__barbuy" : "shop-pay__buy";
    const id = (name: string) => (bar ? `bar-${name}` : `cta-${name}`);
    if (inDialog)
      return (
        <Button variant="primary" size="lg" className={className} onClick={props.onBuyNow} data-testid={id("buy-now")}>
          {pdpText("assetCard.buyNow")}
        </Button>
      );
    if ((current.state.kind === "signInRequired" || deferToSignIn) && wallet.onSignIn)
      return (
        <Button variant="primary" size="lg" className={className} onClick={wallet.onSignIn} data-testid={id("sign-in")}>
          {pdpText("assetCard.buyNow")}
        </Button>
      );
    if (needsWallet)
      return (
        <Button variant="primary" size="lg" className={className} onClick={() => setGuideOpen(true)} data-testid={id("buy-guide")}>
          {buyLabel}
        </Button>
      );
    if (current.state.kind === "topUpRequired" && !cardClosed) return <TopUpButton to={`${SHOP_BASE}/credits?returnTo=${encodeURIComponent(item.href)}`} bar={bar} />;
    if (current.state.kind === "walletRequired" && !guidance && wallet.onConnectWallet)
      return (
        <Button variant="primary" size="lg" className={className} onClick={wallet.onConnectWallet} data-testid={id("connect")}>
          {t("itemDetail.connectWallet")}
        </Button>
      );
    return (
      <Button variant="primary" size="lg" className={className} onClick={() => offer && props.onBuy(current.method, offer, splitting ? mixed! : undefined)} disabled={!ready} data-testid={id("buy")}>
        {buyLabel}
      </Button>
    );
  };
  return (
    <div className="shop-pay" data-testid="payment-panel" data-mana-only={manaOnly || undefined}>
      <div className="shop-pay__block">
        {resale ? (
          <div className="shop-pay__row" data-testid="resale-status">
            <span className="shop-pay__nfs">{t("itemDetail.notForSale")}</span>
            {resale.soldOut ? <span className="shop-pay__caption">{t("itemDetail.soldOut")}</span> : null}
          </div>
        ) : null}
        <div className="shop-pay__row" data-resale={resale ? "" : undefined}>
          <div className="shop-pay__pricecol" data-method={current.method}>
            <span className="shop-pay__caption">{resale ? pdpText("itemDetail.resalePrice") : t("itemDetail.price")}</span>
            <div className="shop-pay__price" data-testid="item-price">
              {current.method === "mana" ? (
                // Which MANA, on hover and on focus, as the site's top bar names its balances.
                <Tooltip label={`MANA on ${chainLabel(chainId)}`} side="right" keepInViewport>
                  <span className="shop-pay__manaprice" tabIndex={0} data-testid="price-network" data-network={network}>
                    <OptionPrice row={current} listing={listing} network={network} testId={rows.length > 1 ? "price-current" : undefined} size="lg" />
                  </span>
                </Tooltip>
              ) : (
                <OptionPrice row={current} listing={listing} network={network} testId={rows.length > 1 ? "price-current" : undefined} size="lg" />
              )}
              {resale ? (
                // A resale is paid in MANA only: the info mark after its price says so, on hover and on focus, as the
                // page's "Not for Sale" mark does.
                <Tooltip anchor={manaTipAnchor} label={manaHint} side="top" keepInViewport maxWidth={240} arrow tipClassName="shop-pdp__tip">
                  <span ref={setManaTipAnchor} className="shop-pay__info" tabIndex={0} role="img" aria-label={pdpText("itemDetail.resaleManaInfo")} aria-description={manaHint} data-testid="resale-mana">
                    <Icon name="info" size={16} />
                  </span>
                </Tooltip>
              ) : null}
              {sale ? (
                <>
                  <s className="shop-pay__was" data-testid="detail-price-was">
                    <span aria-hidden="true">{sale.was.toLocaleString("en-US")}</span>
                    <span className={accessibility.visuallyHidden}>{t("itemDetail.wasPrice", { price: t("assetCard.credits", { count: sale.was }) })}</span>
                  </s>
                  <ShopSaleTimer until={sale.until} appearance="tag" testId="detail-countdown" />
                </>
              ) : null}
            </div>
          </div>
          {stock ? (
            <div className="shop-pay__stockcol" data-testid="detail-stock">
              <span className="shop-pay__caption">{t("itemDetail.stock")}</span>{" "}
              <span className="shop-pay__stock">
                {stock.supply.toLocaleString("en-US")}/{stock.max.toLocaleString("en-US")}
              </span>
            </div>
          ) : null}
        </div>
        {sale?.offerStock ? (
          <ShopOfferStock claimed={sale.offerStock.claimed} total={sale.offerStock.total} testId="detail-offer-stock" />
        ) : sale?.unitsLeft != null ? (
          <p className="shop-pay__units" data-testid="detail-units-left">
            {t("assetCard.unitsLeftAtThisPrice", { count: sale.unitsLeft })}
          </p>
        ) : null}
        {rows.length > 1 && !inDialog ? (
          <fieldset className="shop-pay__options">
            <legend>{t("itemDetail.payWith")}</legend>
            {rows.map((row) => (
              <label key={row.method} className="shop-pay__option" data-method={row.method} data-selected={row.method === current.method || undefined}>
                <input type="radio" name={groupName} value={row.method} checked={row.method === current.method} onChange={() => setSelected(row.method)} data-testid={`pay-${row.method}`} />
                <span className="shop-pay__label">{row.method === "credits" ? t("itemDetail.creditsOption") : t("itemDetail.manaOption")}</span>
                <OptionPrice row={row} listing={listing} network={network} />
              </label>
            ))}
          </fieldset>
        ) : null}
      </div>

      {inDialog ? null : (
        <>
          {current.method === "mana" && mixed ? (
            <label className="shop-pay__mixed" data-testid="mixed-payment">
              <input type="checkbox" checked={useMixed} onChange={(e) => setUseMixed(e.target.checked)} data-testid="pay-mixed" />
              {t("itemDetail.mixedOption", { credits: t("assetCard.credits", { count: mixed.credits }), mana: formatMana(mixed.manaWei, { group: true }) })}
            </label>
          ) : null}


          {outage ? (
            <div className="shop-pay__outage" role="status" data-testid="payment-outage">
              <p>{status === "routeMissing" ? t("itemDetail.quoteRouteMissing") : t("itemDetail.quoteFailed")}</p>
              <Button variant="secondary" size="sm" onClick={props.onRetry}>
                {t("itemDetail.retryPrice")}
              </Button>
            </div>
          ) : current.state.kind === "unavailable" && !deferToSignIn ? (
            <div className="shop-pay__outage" role="status" data-testid="payment-outage">
              <p>{outageText(current.method, current.state.missing, current.state.withheld)}</p>
              <Button variant="secondary" size="sm" onClick={props.onRetry}>
                {t("itemDetail.retryPrice")}
              </Button>
            </div>
          ) : current.state.kind !== "ready" && current.state.kind !== "walletRequired" && !(current.state.kind === "signInRequired" && wallet.onSignIn) && !deferToSignIn ? (
            <p className="shop-pay__state" role="status" data-testid={`state-${current.state.kind}`}>
              {optionStateText(current.method, current.state)}
              {current.state.kind === "topUpRequired" ? ` ${t("itemDetail.topUpShort", { credits: t("assetCard.credits", { count: creditsCeil(current.state.short) }) })}` : ""}
            </p>
          ) : null}

          {current.state.kind === "topUpRequired" && cardClosed && !deferToSignIn ? (
            <p className="shop-pay__state" role="status" data-testid="card-closed" data-card={cardClosed}>
              {CARD_CLOSED[cardClosed]}
            </p>
          ) : null}

          {wallet.accountMismatch && current.method === "mana" ? (
            <div className="shop-pay__mismatch" role="alert" data-testid="account-mismatch">
              <p>{t("itemDetail.accountMismatch", { wallet: wallet.walletAccount ?? "", account: wallet.account ?? "" })}</p>
              {wallet.onSwitchAccount ? (
                <Button variant="secondary" size="sm" onClick={wallet.onSwitchAccount}>
                  {t("itemDetail.switchAccount")}
                </Button>
              ) : null}
            </div>
          ) : null}

          {guidance && current.method === "mana" && !needsWallet ? (
            <ManaGuidance
              guidance={guidance}
              required={requiredMana}
              reasons={reasons}
              item={item}
              returnTo={item.href}
              wallet={wallet.walletAccount ? { account: wallet.walletAccount, chainId: wallet.chainId, manaBalance: props.manaBalance ?? null, pendingChainId: wallet.pendingChainId } : undefined}
              onSignIn={wallet.onSignIn}
              onConnectWallet={wallet.onConnectWallet}
              onSwitchAccount={wallet.onSwitchAccount}
              onSwitchNetwork={wallet.onSwitchNetwork}
              setupUrl={props.setupUrl}
              revalidation={quoteFailed ? null : props.revalidation}
            />
          ) : null}
        </>
      )}

      {/* Figma's pdp-buy-section: Button primary and secondary, lg and full width. The price inside Buy shows only in
          the pinned mobile bar (paymentpanel.css), which keeps its own layout until the redesigned bar lands. */}
      <div className="shop-pay__ctas" ref={ctasRef}>
        {primaryCta(false)}
        <Button
          variant="secondary"
          size="lg"
          className="shop-pay__cart"
          startIcon={<Icon name="cart" size={24} />}
          onClick={addToCart}
          disabled={cartDisabled}
          aria-label={cartLabel}
          data-testid="cta-add-to-cart"
        >
          <span className="shop-pay__cartlabel">{cartLabel}</span>
        </Button>
        {needsWallet ? (
          <Button variant="text" size="lg" className="shop-pay__resellers" onClick={() => setGuideOpen(true)} data-testid="what-you-need">
            {pdpText("itemDetail.whatYouNeed")}
          </Button>
        ) : null}
        {resale ? (
          <Button variant="text" size="lg" className="shop-pay__resellers" onClick={resale.onViewAll} data-testid="view-resellers">
            {pdpText("itemDetail.viewAllResellers")}
          </Button>
        ) : null}
      </div>
      {guideOpen ? (
        <ShopBuyGuideDialog
          network={network}
          price={requiredMana !== null ? formatMana(requiredMana, { group: true }) : null}
          onClose={() => setGuideOpen(false)}
          onUseWallet={wallet.onSwitchAccount}
          setupUrl={props.setupUrl}
        />
      ) : null}
      {/* Figma pdp-buy-bar, on a phone only: the price, Buy now and the cart, pinned to the bottom of the screen while the
          buttons above are out of view. Hidden, it is out of the page and its reading order. */}
      <div className="shop-pay__bar" hidden={!ctasOut} data-testid="buy-bar">
        <span className="shop-pay__barprice">
          <OptionPrice row={current} listing={listing} network={network} testId="" size="lg" />
        </span>
        {primaryCta(true)}
        <Button variant="dark" iconOnly size="lg" viewport="mobile" className="shop-pay__barcart" onClick={addToCart} disabled={cartDisabled} aria-label={cartLabel} data-testid="bar-add-to-cart">
          <Icon name="cart" size={36} />
        </Button>
      </div>
    </div>
  );
}
