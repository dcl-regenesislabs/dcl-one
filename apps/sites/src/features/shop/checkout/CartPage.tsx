// from: shop@2d3bf62:app/src/pages/Cart.tsx (+ Cart.styles.ts, components/EmptyState, the Top band, Panel/PanelHead
//       "Cart: N Items" + Fitting Room, the Purchase Summary card, the "Goes with your cart" / "You might also
//       like" rails); supersedes v2 ui3/src/marketplace/pages/MkCheckout.tsx and the cart/checkout pages of
//       sites (marketplace.cart.tsx, marketplace.checkout.tsx)
import accessibility from "../ShopAccessibility.module.css";

import { useEffect, useMemo, useRef, useState } from "react";
import { Link, useLocation, useNavigate } from "react-router";

import { Button, useShopQuery, ShopGlyph as Icon } from "@dcl/one-ui";
import Rail from "../discovery/components/Rail";
import SuggestedForYouRow, { RAIL_SIZE as CART_RAIL_SIZE, useSuggestedForYou } from "../discovery/components/SuggestedForYouRow";
import { fetchCatalogByIds, fetchListings } from "@shop/discovery/api";
import type { CatalogItem } from "@shop/discovery/lib/catalogItem";
import { suggestedHiddenReason } from "@shop/discovery/lib/suggestionEvents";

import FittingRoom from "../detail/components/FittingRoom";
import { clearTopUpHandoffs } from "../credits/returns";
import { saveReceipt, type SuccessNavState } from "../history/receipt";
import { creditsCeil, creditsFloor, type ManaWei } from "@shop/model/money";
import { manaChainOf } from "@shop/payment/rule";
import { SHOP_BASE } from "@shop/route-aliases";
import type { GuidanceRevalidation } from "../wallet/ManaGuidance";
import { settlementChainId } from "@/data/lib/shop/checkout/chain/config";
import AuthorizeStep from "./components/AuthorizeStep";
import CartCheckoutModal, { type CartCheckoutPhase, type CheckoutLine } from "./components/CartCheckoutModal";
import CartLineRow from "./components/CartLineRow";
import { ShopCartSummary as CartSummary } from "@dcl/one-ui";
import CheckoutGroups from "./components/CheckoutGroups";
import { ShopFlowBanner as FlowBanner } from "@dcl/one-ui";
import { ShopPaymentCtas as PaymentCtas } from "@dcl/one-ui";
import { cartRails } from "@shop/checkout/lib/cart-rails";
import { EnsureQueryClient, useShopServices } from "./services";
import { useMarketplace } from "@dcl/one-ui/apps/shop/capabilities";
import { PRIORITY_LINE_COUNT } from "@shop/cart/pictureConfig";
import { CREDITS_SHORT, useCheckout, type CheckoutView } from "./useCheckout";
import { useRailCheckout } from "./useRailCheckout";
import cartEmptyIllustration from "./assets/cart-empty.svg?url";
import { shopReads } from "@/data/lib/shop/reads";
import "./cartpage.css";
import { listingTypeFor } from "@shop/market/access-rule";

export type CartNavState = { resumeCheckout?: boolean; creditsAdded?: number };

function guidanceRevalidation(co: CheckoutView): GuidanceRevalidation | null {
  switch (co.review.kind) {
    case "checking":
      return { status: "checking", onRetry: co.revalidate };
    case "current":
      return { status: "current", onRetry: co.revalidate };
    case "changed":
      return { status: "changed", onRetry: co.revalidate };
    case "outage":
      return { status: "failed", onRetry: co.revalidate };
    default:
      return null;
  }
}

function lineItemKey(line: { asset: { contract: string; token: { kind: string; itemId?: string } } }): string | null {
  return line.asset.token.kind === "item" && line.asset.token.itemId ? `${line.asset.contract.toLowerCase()}-${line.asset.token.itemId}` : null;
}

function CartUpsell({ exclude }: { exclude: string[] }) {
  const personal = useSuggestedForYou(CART_RAIL_SIZE, { exclude });
  const personalHidden = suggestedHiddenReason({
    enabled: personal.enabled,
    hasSignal: personal.hasSignal,
    isLoading: personal.isLoading,
    isError: personal.isError,
    personalized: personal.result?.personalized,
    rowCount: personal.result?.data?.length ?? 0,
  });
  // Without the Marketplace (market/access.tsx) the upsell is creators' primary sales only, never a resale.
  const marketplace = useMarketplace("mana");
  const generic = useShopQuery(
    personalHidden !== null ? ["upsell-listings", marketplace ? "all" : "primary"] : null,
    (signal) => fetchListings({ first: 40, listingType: listingTypeFor(marketplace) }, shopReads(signal)),
    { staleMs: 60_000 },
  );
  const skip = new Set(exclude);
  const upsell = (generic.data?.items ?? []).filter((i) => !(i.itemId && skip.has(`${i.contractAddress.toLowerCase()}-${i.itemId}`))).slice(0, CART_RAIL_SIZE);
  if (personalHidden === null) {
    return (
      <div className="shop-cart__upsell" data-testid="cart-personal-upsell">
        <SuggestedForYouRow exclude={exclude} title="Goes with your cart" first={CART_RAIL_SIZE} />
      </div>
    );
  }
  if (upsell.length === 0) return null;
  return (
    <div className="shop-cart__upsell">
      <Rail title="You might also like" items={upsell} source="related" testId="carousel" variant="collection" />
    </div>
  );
}

/** Upstream's "← Cart" over the band (Cart.styles.ts Crumbs, Back); hidden at 880px and below. */
function CartCrumbs({ onBack }: { onBack: () => void }) {
  return (
    <div className="shop-cart__crumbs">
      <button type="button" className="shop-cart__back" onClick={onBack} aria-label="Back from the Cart">
        <Icon name="arrow-left" size={18} />
        Cart
      </button>
    </div>
  );
}

function CartScreen() {
  const navigate = useNavigate();
  const location = useLocation();
  // Back as upstream's, except a cart opened first (a link, a new tab, the Explorer's memory router) goes to the
  // Shop rather than nowhere. The "default" key marks a router's first entry in both browser and memory routers.
  const goBack = () => (location.key !== "default" ? navigate(-1) : navigate(`${SHOP_BASE}/items`));
  const services = useShopServices();
  const nav = (location.state ?? {}) as CartNavState;
  const [topUpOpen, setTopUpOpen] = useState(false);
  const [fitting, setFitting] = useState<CatalogItem[] | null>(null);
  const [fittingBusy, setFittingBusy] = useState(false);

  const co = useCheckout({
    autoConfirm: !!nav.resumeCheckout,
    onComplete: (purchased, results, groups) => {
      const txs = groups.flatMap((g) => {
        const r = results[g.keyId];
        return r?.status === "confirmed" && r.txHash ? [{ hash: r.txHash, chainId: g.key.chainId, method: g.key.method }] : [];
      });
      const state: SuccessNavState = {
        items: purchased.map((p) => ({
          name: p.name,
          thumbnail: p.thumbnail,
          href: p.href,
          quantity: p.quantity,
          method: p.method,
          creator: p.creator,
          category: p.category,
          urn: p.urn,
          contractAddress: p.contractAddress,
          itemId: p.itemId,
          ...(p.method === "credits" && p.credits !== undefined ? { credits: p.credits } : {}),
        })),
        txs,
        settled: true,
        ...(nav.creditsAdded ? { creditsAdded: nav.creditsAdded } : {}),
      };
      saveReceipt(state);
      navigate("/shop/success", { state, replace: true });
    },
  });

  const executorTopUp = Object.values(co.results).some((r) => r.status === "failed" && !!r.topUp);
  // A purchase that stopped on a failure (not a short balance, which opens the packs): upstream's failure panel, once.
  const [failure, setFailure] = useState<{ message: string | null } | null>(null);
  const wasRunning = useRef(false);
  useEffect(() => {
    if (wasRunning.current && !co.running) {
      const failed = Object.values(co.results).find((r) => r.status === "failed" && !r.topUp);
      if (failed?.status === "failed") setFailure({ message: failed.failure.message });
    }
    wasRunning.current = co.running;
  }, [co.running, co.results]);
  const host = co.wallet.host;
  const guidanceProps = useMemo(
    () => ({
      returnTo: "/shop/cart",
      wallet: { account: co.wallet.walletAccount, chainId: co.wallet.chainId, pendingChainId: co.wallet.pendingChainId, manaBalance: null },
      onSignIn: host?.onSignIn,
      onConnectWallet: host?.onConnectWallet,
      onSwitchAccount: host?.onSwitchAccount,
      onSwitchNetwork: (chainId: number) => void co.wallet.switchTo(chainId),
      setupUrl: services.walletSetupUrl,
      revalidation: guidanceRevalidation(co),
    }),
    [co, host, services.walletSetupUrl],
  );

  const inFlight = !!co.checkout && !!co.summary && !co.summary.complete;
  const broadcasting = !!co.checkout?.groups.some((g) => g.status === "submitted" || g.status === "pending");
  const lineUnitsOf = (l: (typeof co.lines)[number]) => (l.asset.token.kind === "item" ? l.quantity : 1);
  const units = co.lines.reduce((n, l) => n + lineUnitsOf(l), 0);
  const isGone = (id: string) => co.offMarket.includes(id) || (co.changesByLine[id] ?? []).some((c) => c.kind === "unavailable" || (c.kind === "insufficientStock" && c.available === 0));
  // The count is what the total prices: a line held back while access is pending counts in neither.
  const buyableUnits = co.lines.reduce((n, l) => n + (isGone(l.id) || co.heldBack.includes(l.id) ? 0 : lineUnitsOf(l)), 0);
  const allUnavailable = co.lines.length > 0 && co.lines.every((l) => isGone(l.id));
  const signedOut = co.session.kind === "signedOut";
  // One CTA per rail the balances support (upstream's PaymentCtas), priced off the lines' own offers.
  const buyable = co.lines.filter((l) => !isGone(l.id));
  const summaryRails = cartRails({
    lines: buyable,
    views: co.views,
    creditsBalance: co.balance?.balanceCents ?? null,
    manaBalance: (co.railManaBalance ?? null) as ManaWei | null,
    manaChain: settlementChainId(),
    manaChainOf: (l) => {
      const offer = co.offers[l.id];
      return offer ? manaChainOf(offer) : l.asset.chainId;
    },
  });
  const rails = useRailCheckout(co, buyable, () => setTopUpOpen(true));
  const reviewing = co.review.kind === "changed" && co.reviewChanges.length > 0;
  const exclude = useMemo(() => co.lines.map(lineItemKey).filter((k): k is string => !!k), [co.lines]);
  const wearableKeys = co.lines.filter((l) => l.display.category === "wearable").map(lineItemKey).filter((k): k is string => !!k);

  async function openFitting() {
    if (wearableKeys.length === 0) return;
    setFittingBusy(true);
    try {
      const items = await fetchCatalogByIds(wearableKeys, shopReads());
      if (items.length > 0) setFitting(items);
    } catch {
    } finally {
      setFittingBusy(false);
    }
  }

  if (co.lines.length === 0 && !inFlight) {
    return (
      <main className="shop-cart" aria-labelledby="shop-cart-title">
        <div className="shop-cart__band">
          <CartCrumbs onBack={goBack} />
          <div className="shop-cart__inner">
            <h1 id="shop-cart-title" className={accessibility.visuallyHidden}>
              Cart
            </h1>
            <div className="shop-cart__empty" data-testid="cart-empty">
              <img className="shop-cart__empty-art" src={cartEmptyIllustration} alt="" aria-hidden />
              <div className="shop-cart__empty-text">
                <p className="shop-cart__empty-title">Nothing here... yet!</p>
                <p className="shop-cart__empty-body">Explore the Shop and discover your next favorite item.</p>
              </div>
              <Link to="/shop/items" className="shop-cart__empty-cta">
                Start shopping
              </Link>
            </div>
          </div>
        </div>
      </main>
    );
  }

  const working = co.running || rails.paying;
  const ctaLabel = working ? "Working…" : "Checkout";
  // A balance that could not be read prices no credits rail; the fallback would only guess, so it waits.
  const balanceUnknown = !signedOut && co.balanceError;
  const shownBlockers = co.blockers.filter((b) => b !== CREDITS_SHORT);
  // What holds every rail: a short Credits balance doesn't (its button opens the top-up), nor MANA a web2 account can't
  // pay now (the Credits rail moves its lines to Credits; the MANA rail can't confirm until the MANA is covered).
  const railBlockers = co.blocks.filter((b) => b.kind !== "creditsShort" && b.kind !== "manaHeld");
  // MANA held where the generic Checkout can change nothing: it puts each line back on its default way to pay, so it
  // waits when every default is MANA (a bundle, a resale), or when every line is already on its default and no Credits
  // shortfall would open their top-up. A line saved off its Credits default keeps it, for the Credits or their top-up.
  const onDefaults = co.lines.every((l) => l.method == null || l.method === co.views[l.id]?.primary);
  const manaOnlyHeld =
    co.blocks.some((b) => b.kind === "manaHeld") &&
    (co.lines.every((l) => (co.views[l.id]?.primary ?? "mana") === "mana") || (onDefaults && !co.blocks.some((b) => b.kind === "creditsShort")));

  // The cart's checkout dialog (upstream's CartCheckoutModal): the progress while the purchase runs (its approval draws
  // its own step), the failure once it stops, the packs when the Credits fall short.
  const sent = !!co.checkout?.groups.some((g) => g.status === "submitted" || g.status === "pending");
  const dialogPhase: CartCheckoutPhase | null =
    co.running && !co.approval
      ? { kind: "processing", stage: sent ? "completing" : "preparing" }
      : failure
        ? { kind: "error", message: failure.message }
        : co.topUp && (topUpOpen || executorTopUp)
          ? { kind: "nofunds", shortfall: Math.max(1, creditsCeil(co.topUp.shortCents)) }
          : null;
  // The lines the Credits pay, which are what the packs top up: a line paid in MANA (a LAND resale) is not short of them.
  const checkoutLines: CheckoutLine[] = buyable.flatMap((l) => {
    const view = co.views[l.id];
    const credits = view?.options.find((o) => o.method === "credits");
    if (!view || (l.method ?? view.primary) !== "credits" || credits?.charge == null) return [];
    return [{ id: l.id, display: l.display, priceCredits: creditsFloor(credits.charge), quantity: lineUnitsOf(l) }];
  });

  return (
    <main className="shop-cart" aria-labelledby="shop-cart-title">
      <div className="shop-cart__band">
        <CartCrumbs onBack={goBack} />
        <div className="shop-cart__inner">
          <div className="shop-cart__notices">
            {co.wallet.accountMismatch ? (
              <FlowBanner
                tone="error"
                title="Your wallet switched accounts"
                action={host?.onSwitchAccount ? <Button size="sm" variant="secondary" onClick={host.onSwitchAccount}>Sign in with this wallet</Button> : undefined}
              >
                You're signed in as {co.account}, but your wallet is on {co.wallet.walletAccount}. Items go to the signed-in account, so sign in again with the wallet's account or switch the wallet back.
              </FlowBanner>
            ) : null}
            {reviewing ? (
              <FlowBanner tone="warning" title="Something changed since you added it" action={<Button size="sm" variant="secondary" onClick={co.acceptChanges}>Accept the changes</Button>}>
                Review the items marked below. New prices are only charged after you accept them.
              </FlowBanner>
            ) : null}
            {co.review.kind === "outage" ? (
              <FlowBanner tone="outage" title="Prices can't be checked right now" action={co.review.reason === "failed" ? <Button size="sm" variant="secondary" onClick={co.revalidate}>Try again</Button> : undefined}>
                Your cart and each item's way to pay are kept. Nothing can be bought until prices and availability are confirmed{co.review.reason === "no-quote-route" ? " by the Shop" : ""}.
              </FlowBanner>
            ) : null}
            {co.review.kind !== "outage" && co.quoteOutage.length > 0 ? (
              <FlowBanner tone="outage" title={co.quoteOutage.includes("credits") ? "The Credits price is unavailable right now" : "The MANA price is unavailable right now"} action={<Button size="sm" variant="secondary" onClick={co.revalidate}>Try again</Button>}>
                Each item keeps its way to pay. Items priced right now can't be bought until the price is back; nothing moves to another way to pay.
              </FlowBanner>
            ) : null}
            {inFlight && !co.running ? (
              <FlowBanner
                tone="warning"
                title={broadcasting ? "A purchase from this cart is still being confirmed" : "A purchase from this cart didn't finish"}
                action={
                  <span className="shop-cart__actions">
                    <Button size="sm" onClick={() => void (broadcasting ? co.checkAgain() : co.resume())} disabled={!co.account || (!broadcasting && !co.canResume)} data-testid="resume-checkout">
                      {broadcasting ? "Check again" : "Resume"}
                    </Button>
                    {!broadcasting ? (
                      <Button size="sm" variant="outline" onClick={() => void co.discardCheckout()}>
                        Start over
                      </Button>
                    ) : null}
                  </span>
                }
              >
                {broadcasting
                  ? "Payments that were sent are only watched, never sent twice. Those that didn't go out can be retried."
                  : "Only the payments that didn't complete will run again."}
              </FlowBanner>
            ) : null}
            {co.settlementIssues?.unsupported.length ? (
              <FlowBanner tone="info" title="Some items finish on their own page">
                NAME registrations, rentals and older listings are bought from the item's page. The rest of the cart can be bought here.
              </FlowBanner>
            ) : null}
          </div>

          <div className="shop-cart__body">
            <div className="shop-cart__left">
              <section className="shop-cart__panel" aria-labelledby="shop-cart-title">
                <div className="shop-cart__panelhead">
                  <button type="button" className="shop-cart__panelback" onClick={goBack} aria-label="Go back">
                    <Icon name="arrow-left" size={20} />
                  </button>
                  <h1 id="shop-cart-title" className="shop-cart__title">
                    Cart: {units} {units === 1 ? "Item" : "Items"}
                  </h1>
                  {wearableKeys.length > 0 ? (
                    <button type="button" className="shop-cart__fitting" onClick={() => void openFitting()} disabled={co.running || fittingBusy}>
                      <Icon name="fitting-room" size={20} />
                      Fitting Room
                    </button>
                  ) : null}
                </div>

                <div className="shop-cart__lines" aria-label="Items in your cart">
                  {co.lines.map((line, i) => (
                    <CartLineRow
                      key={line.id}
                      line={line}
                      priority={i < PRIORITY_LINE_COUNT}
                      offer={co.offers[line.id] ?? null}
                      view={co.views[line.id] ?? null}
                      changes={co.changesByLine[line.id] ?? []}
                      refusal={co.refusedByLine[line.id]}
                      disabled={co.running || rails.paying}
                      onMethod={(m) => co.setMethod(line.id, m)}
                      onQuantity={(q) => co.setQuantity(line.id, q)}
                      onRemove={() => co.remove(line.id)}
                      onRetry={co.revalidate}
                      guidance={guidanceProps}
                    />
                  ))}
                </div>

                <div className="shop-cart__utils">
                  <button type="button" className="shop-cart__clear" onClick={co.clear} disabled={co.running || rails.paying}>
                    Clear cart
                  </button>
                </div>
              </section>
            </div>

            <aside className="shop-cart__side" aria-label="Purchase summary">
              <h2 className="shop-cart__subtitle">Purchase Summary</h2>
              <div className="shop-cart__sidebody">
                <CartSummary partition={co.partition} units={buyableUnits} />
                {/* Upstream shows no group until checkout: a running or interrupted one shows its progress, and a
                    group this session cannot pay (MANA without a web3 wallet) says so before. */}
                {signedOut || (!co.checkout && Object.keys(co.results).length === 0 && co.walletNeededKeys.length === 0) ? null : (
                  <CheckoutGroups
                    groups={co.partition?.groups ?? []}
                    lines={co.lines}
                    progress={co.checkout?.groups ?? []}
                    results={co.results}
                    walletNeededKeys={co.walletNeededKeys}
                  />
                )}
                <PaymentCtas
                  rails={signedOut ? [] : summaryRails.rails}
                  creditsLabel={summaryRails.rails.length > 1 ? (working ? "Working…" : "Buy with Credits") : ctaLabel}
                  // Signed out it asks for sign-in first; otherwise each line goes back on its default way to pay.
                  creditsFallback={balanceUnknown ? null : { label: ctaLabel, onClick: () => (signedOut ? void co.confirm() : rails.fallback()) }}
                  manaShortfall={signedOut ? null : summaryRails.manaShortfall}
                  // dcl-one keeps its guards: a price change to accept, an outage, a gone line or a wallet on
                  // another account holds every rail. A short balance does not: its button opens the top-up.
                  busy={working || allUnavailable || (!signedOut && (railBlockers.length > 0 || manaOnlyHeld))}
                  working={working}
                  onPay={rails.pay}
                />
                {rails.notice ? (
                  <p className="shop-cart__msg" role="status" data-testid="cart-repriced">
                    {rails.notice}
                  </p>
                ) : null}
                {balanceUnknown ? (
                  <p className="shop-cart__msg" role="status" data-testid="cart-balance-unknown">
                    Your Credits balance can't be loaded right now. Try again in a moment.
                  </p>
                ) : null}
                {allUnavailable ? <p className="shop-cart__msg">None of these items are available anymore. Remove them to keep shopping.</p> : null}
                {signedOut ? <p className="shop-cart__msg">You'll be asked to sign in first.</p> : null}
                {shownBlockers.length > 0 && !signedOut ? (
                  <ul className="shop-cart__blockers" aria-label="Why you can't confirm yet">
                    {shownBlockers.map((b) => (
                      <li key={b} className="shop-cart__msg">
                        {b}
                      </li>
                    ))}
                  </ul>
                ) : null}
              </div>
            </aside>
          </div>
        </div>
      </div>

      <CartUpsell exclude={exclude} />

      {fitting ? <FittingRoom items={fitting} onClose={() => setFitting(null)} /> : null}

      {dialogPhase ? (
        <CartCheckoutModal
          phase={dialogPhase}
          lines={checkoutLines}
          balance={co.balanceError ? null : (co.balance?.credits ?? 0)}
          onClose={() => {
            if (dialogPhase.kind === "error") setFailure(null);
            else {
              setTopUpOpen(false);
              co.dismissTopUp();
            }
          }}
          // Nothing to run again while something else holds the cart (a wallet, a price to accept): no Try again then.
          onRetry={
            co.canResume
              ? () => {
                  setFailure(null);
                  void co.resume();
                }
              : undefined
          }
          onLeave={co.stashForTopUp}
          onLeaveFailed={clearTopUpHandoffs}
          onCheckout={(s) => {
            // The hand-off stashed before is this order's: another order's grant never pays this cart.
            co.bindTopUp(s.orderId);
            if (s.url) services.openExternal(s.url);
            else navigate(`/shop/credits?order=${encodeURIComponent(s.orderId)}`);
          }}
        />
      ) : null}

      {co.approval ? (
        <AuthorizeStep
          auth={co.approval.request.auth}
          step={{ index: co.approval.request.index, total: co.approval.request.total }}
          requiredWei={co.approval.request.requiredWei}
          direct={co.approval.request.direct}
          grant={co.approval.grant}
          onAuthorized={() => co.approval?.resolve(true)}
          onCancel={() => co.approval?.resolve(false)}
        />
      ) : null}
    </main>
  );
}

export default function CartPage() {
  return (
    <EnsureQueryClient>
      <CartScreen />
    </EnsureQueryClient>
  );
}
