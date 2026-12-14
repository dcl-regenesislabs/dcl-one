// from: shop@3a322cf9:app/src/components/NavBar/NavBar.tsx (the Shop subnav under the site nav: its section
//       tabs, the search box, Buy Credits, favorites, activity and the cart with its count; the bars deepen
//       once the page scrolls), app/src/components/NavBar/NavBar.styles.ts;
//       shop@2d3bf62:app/src/components/ShopFooter/ShopFooter.tsx;
//       v2 ui3/src/marketplace/frames/MarketplaceChrome.tsx, frames/shop-tabs.ts, new-shop/NewShopTabs.tsx (superseded)
// Plus marketplace@3bf3662f:webapp/src/components/Navigation/Navigation.tsx, Navigation.css and
// components/PageLayout/PageLayout.tsx (the announcement strip, the slim footer) for the pages only
// upstream Marketplace has.

import { useMemo, type ReactNode } from "react";
import { Link, useHref, useLinkClickHandler, useLocation } from "react-router";

import { CreditsButton, ShopChrome, ShopNavigation, ShopCart, ShopCartFilled, GeneralHistory, GeneralFavorites, GeneralFavoritesFilled, HolidayLights, HolidaySnowflake, Snowfall, type ShopNavTab, type ShopNavSet, type ShopSection, ChromeLink } from "@dcl/one-ui";
import { shopCartDrawer } from "@shop/cart/drawer";
import { useCart, useShopWallet } from "@dcl/one-ui/apps/shop/wallet-account";
import CartDrawer from "@/features/shop/checkout/components/CartDrawer";
import { SHOP_BASE } from "@shop/route-aliases";
import { LAND_NETWORKS } from "@shop/land/contracts";
import SearchDropdown from "../search/SearchDropdown";
import { isIapMode } from "@dcl/one-ui/apps/shop/iap";
import { t } from "@shop/discovery/intl";
import { campaignLabel, useActiveCampaign, useCampaignLocale } from "@/features/shop/discovery/campaign";
import { MarketFooter } from "./MarketChrome";
import { useMarketplace, useMyStoreAccess } from "@dcl/one-ui/apps/shop/capabilities";
import { ShopHeldCredits, WhileCardOpen } from "./ShopCreditsChip";
import ShopFooter from "./ShopFooter";
import { setHolidayDecorations, useHolidayDecorations } from "./holidayDecorations";
import "./shoptheme.css";
import "./shopchrome.css";

const COLLECTIBLES = /^\/shop\/(items|item|token|collection|names)(\/|$)/;
const TOKEN_ACTION = /^\/shop\/(token|item)\/[^/]+\/[^/]+\/(transfer|bid|bids|sell|cancel|manage|rent)\/?$/;
const TOKEN = /^\/shop\/token\/([^/]+)\/[^/]+(\/|$)/;
const MARKETPLACE_ONLY = /^\/shop\/(rankings|accounts?)(\/|$)/;

export function isLandTokenPath(pathname: string): boolean {
  const c = TOKEN.exec(pathname)?.[1]?.toLowerCase();
  if (!c) return false;
  return Object.values(LAND_NETWORKS).some((n) => n.land.toLowerCase() === c || n.estate.toLowerCase() === c);
}

export function isLandPath(pathname: string): boolean {
  return /^\/shop\/lands(\/|$)/.test(pathname) || isLandTokenPath(pathname);
}

/** LAND is one of the Shop's own sections (its tab in the Shop's row), its browse and its token pages alike; a token
 *  action (a LAND's included), rankings and accounts keep the Marketplace's row. */
export function navSetFor(pathname: string): ShopNavSet {
  if (TOKEN_ACTION.test(pathname)) return "marketplace";
  if (isLandPath(pathname)) return "shop";
  return MARKETPLACE_ONLY.test(pathname) ? "marketplace" : "shop";
}

export function sectionFor(pathname: string, signedIn = true): ShopSection | undefined {
  if (!signedIn && TOKEN_ACTION.test(pathname)) return undefined;
  if (/^\/shop\/token\/[^/]+\/[^/]+\/transfer\/?$/.test(pathname)) return "my-items";
  if (isLandPath(pathname)) return "lands";
  if (TOKEN_ACTION.test(pathname)) return undefined;
  if (/^\/shop\/rankings(\/|$)/.test(pathname)) return "overview";
  if (COLLECTIBLES.test(pathname)) return "collectibles";
  if (/^\/shop\/overview(\/|$)/.test(pathname) || pathname === SHOP_BASE) return "overview";
  if (/^\/shop\/event(\/|$)/.test(pathname)) return "event";
  if (/^\/shop\/my-items(\/|$)/.test(pathname)) return "my-items";
  if (/^\/shop\/my-store(\/|$)/.test(pathname)) return "my-store";
  if (/^\/shop\/activity(\/|$)/.test(pathname)) return "activity";
  return undefined;
}

/**
 * The Shop's sections, as the design's tabs bar: Overview, the running event, Collectibles, LAND (for a visitor with
 * the Marketplace, whose page it is), My Items and My Store (signed in, while the store dashboard's rollout is on).
 * `set: "marketplace"` is the Marketplace pages' own row.
 */
export function shopTabs({
  iap,
  eventLabel,
  eventAccent,
  set = "shop",
  marketplace = false,
  myStore = false,
}: {
  iap: boolean;
  eventLabel: string | null;
  /** The campaign's own two colours for its tab's gradient. */
  eventAccent?: readonly [string, string];
  set?: ShopNavSet;
  marketplace?: boolean;
  /** The store dashboard: signed in, with its rollout on. */
  myStore?: boolean;
}): ShopNavTab[] {
  const store: ShopNavTab[] = myStore && !iap ? [{ id: "my-store", label: t("nav.myStore"), href: `${SHOP_BASE}/my-store` }] : [];
  const tabs: ShopNavTab[] = [];
  if (set === "shop" || !iap) tabs.push({ id: "overview", label: t("nav.overview"), href: `${SHOP_BASE}/overview` });
  const label = eventLabel?.trim();
  if (label && (set === "shop" || !iap))
    tabs.push({ id: "event", label, accent: "campaign", ...(eventAccent ? { accentColors: eventAccent } : {}), href: `${SHOP_BASE}/event` });
  tabs.push({ id: "collectibles", label: t("nav.collectibles"), href: `${SHOP_BASE}/items` });
  if (set === "marketplace") {
    if (!iap) {
      tabs.push(
        { id: "lands", label: t("nav.lands"), href: `${SHOP_BASE}/lands` },
        { id: "names", label: t("nav.names"), href: `${SHOP_BASE}/names` },
        { id: "my-items", label: t("nav.myAssets"), href: `${SHOP_BASE}/my-items` },
        ...store,
        { id: "activity", label: t("nav.activity"), href: `${SHOP_BASE}/activity`, mobileOnly: true },
      );
    }
    return tabs;
  }
  if (marketplace && !iap) tabs.push({ id: "lands", label: t("nav.lands"), href: `${SHOP_BASE}/lands` });
  if (!iap) tabs.push({ id: "my-items", label: t("nav.myAssets"), href: `${SHOP_BASE}/my-items` });
  tabs.push(...store);
  return tabs;
}

function ShopSubnav({ tabs, active, iap, signedIn, set, decor, decorSwitch }: { tabs: ShopNavTab[]; active: ShopSection | undefined; iap: boolean; signedIn: boolean; set: ShopNavSet; decor?: ReactNode; decorSwitch?: ReactNode }) {
  const count = useCart((s) => s.lines.reduce((n, l) => n + l.quantity, 0));
  const { pathname } = useLocation();
  const hidesSearch = /^\/shop\/my-items(\/|$)/.test(pathname);
  const favActive = /^\/shop\/my-favorites(\/|$)/.test(pathname);
  const market = set === "marketplace";
  const FavoriteIcon = favActive ? GeneralFavoritesFilled : GeneralFavorites;
  const CartIcon = count > 0 ? ShopCartFilled : ShopCart;
  // The Shop row's Buy Credits link, LAND's included: a way to the Credits page, while LAND itself is paid in MANA.
  const creditsCta = !iap && !market;
  // The design system's credits button, as a link the router follows without reloading the page.
  const creditsHref = useHref(`${SHOP_BASE}/credits`);
  const openCredits = useLinkClickHandler<HTMLAnchorElement>(`${SHOP_BASE}/credits`);
  return (
    <ShopNavigation
      tabs={tabs}
      active={active}
      iap={iap}
      set={set}
      label={t("nav.sections")}
      Link={ChromeLink}
      search={hidesSearch || market ? null : <SearchDropdown />}
    >
      {signedIn ? <ShopHeldCredits /> : null}
      {!creditsCta ? null : (
        <WhileCardOpen>
          <CreditsButton className="shop-subnav__credits" href={creditsHref} onClick={openCredits} label={t("nav.getCredits")} />
        </WhileCardOpen>
      )}
      {decorSwitch}
      <Link className="shop-subnav__icon" data-kind="fav" data-active={favActive || undefined} to={`${SHOP_BASE}/my-favorites`} aria-label={t("nav.myFavorites")}>
        <FavoriteIcon aria-hidden size={28} />
      </Link>
      {signedIn && !market ? (
        <Link className="shop-subnav__icon" data-kind="activity" to={`${SHOP_BASE}/activity`} aria-label={t("nav.activity")} data-testid="subnav-activity">
          <GeneralHistory aria-hidden size={28} />
        </Link>
      ) : null}
      {market ? null : (
        // As upstream's NavBar: the cart icon opens the cart drawer over the page (no banner); the
        // drawer's Go to cart is the way to the cart page.
        <button
          type="button"
          className="shop-subnav__icon"
          data-kind="cart"
          onClick={() => shopCartDrawer.open()}
          aria-label={count > 0 ? t("nav.cartCount", { count }) : t("nav.cart")}
          aria-haspopup="dialog"
          data-testid="subnav-cart"
        >
          <CartIcon aria-hidden size={28} />
          {count > 0 ? (
            <span className="shop-subnav__badge" data-testid="subnav-cart-badge">
              {count}
            </span>
          ) : null}
        </button>
      )}
      {/* Mounted for every nav set: a card adds to the cart (and opens it) on a marketplace page too. */}
      <CartDrawer />
      {decor}
    </ShopNavigation>
  );
}

export default function ShopChromeHost({ children, topbar, footer, decorations = true }: { children?: ReactNode; topbar?: ReactNode; footer?: ReactNode | false; decorations?: boolean }) {
  const { pathname } = useLocation();
  const wallet = useShopWallet();
  const iap = isIapMode();
  const { data: campaign } = useActiveCampaign();
  const eventLabel = campaignLabel(campaign, useCampaignLocale());
  const eventAccent = useMemo(() => (campaign?.accent ? ([campaign.accent.from, campaign.accent.to] as const) : undefined), [campaign?.accent]);
  // The Marketplace's tabs (LAND, ...) only for a visitor who has it (market/access.tsx): anyone else stays on the
  // Shop's, and its pages send them to the overview anyway.
  const signedIn = wallet.session.kind !== "signedOut";
  // As the site's top bar: the Marketplace's pages are open to anyone, each gating its own actions, for a signed-in visitor.
  const marketplace = useMarketplace("everyone") && signedIn;
  const set = marketplace ? navSetFor(pathname) : "shop";
  // The store dashboard's way in is its tab, as the design's tabs bar draws it: signed in, behind its rollout.
  const storeAccess = useMyStoreAccess(wallet.account, wallet.resolving);
  const myStore = signedIn && storeAccess === "on";
  const tabs = useMemo(() => shopTabs({ iap, eventLabel, eventAccent, set, marketplace, myStore }), [iap, eventLabel, eventAccent, set, marketplace, myStore]);
  // The holiday campaign's decorations: lights under the bar, snow behind and over the page. The store dashboard is a
  // working page, so it keeps a plain field. The Explorer's native Shop turns them off: its snow would animate beside the
  // engine's own rendering.
  const holidayCampaign = decorations && campaign?.theme === "holidays" && !/^\/shop\/my-store(\/|$)/.test(pathname);
  // A visitor who would rather not have them turns them off from the bar (a cookie, so the server renders it too).
  const decorationsOn = useHolidayDecorations();
  const holidays = holidayCampaign && decorationsOn;
  const decorSwitch = holidayCampaign ? (
    <button
      type="button"
      className="shop-subnav__icon"
      data-kind="holiday"
      data-active={decorationsOn || undefined}
      onClick={() => setHolidayDecorations(!decorationsOn)}
      aria-label={t(decorationsOn ? "nav.holidayDecorationsOff" : "nav.holidayDecorationsOn")}
      title={t(decorationsOn ? "nav.holidayDecorationsOff" : "nav.holidayDecorationsOn")}
      data-testid="subnav-holiday-decorations"
    >
      <HolidaySnowflake aria-hidden size={26} off={!decorationsOn} />
    </button>
  ) : null;

  return (
    <ShopChrome
      topbar={topbar}
      tools={
        <>
          <ShopSubnav tabs={tabs} active={sectionFor(pathname, signedIn)} iap={iap} signedIn={signedIn} set={set} decor={holidays ? <HolidayLights /> : null} decorSwitch={decorSwitch} />
        </>
      }
      footer={footer === undefined ? set === "marketplace" ? <MarketFooter /> : <ShopFooter /> : footer}
    >
      {holidays ? (
        <>
          <Snowfall depth="back" />
          <Snowfall depth="front" />
        </>
      ) : null}
      {children}
    </ShopChrome>
  );
}
