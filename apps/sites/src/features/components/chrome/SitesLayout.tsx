import { useContext, useId, type ReactNode } from "react";
import { Link } from "react-router";
import { useQuery } from "@tanstack/react-query";
import {
  SitesFooter,
  SitesLocaleContext,
  sitesFooterCopy,
  type FooterCopy,
  SitesSectionNavigation,
  type SitesSectionItem,
  ProfileNavigationContext,
  SITES_NAV_AREAS,
  type SitesNavId,
  useChromeAuth,
  SiteLayout,
  NavCreditsBalance,
} from "@dcl/one-ui";
import { creditsBalanceKey, formatCreditsBalance, nextBalancePoll } from "@shop/credits/balance-query";
import { getUsdBalance, type UsdBalance } from "@shop/credits/credits";
import { docsUrl } from "@web-core/docs";
import { subscribeSiteNewsletter } from "@web-core/newsletter";

import { sitesShopClient } from "@/data/lib/auth/shop-client";

import SitesTopBar from "./SitesTopBar";
import { navProfileCopy } from "./nav-profile-copy";
import { sitesNavigationLabel } from "./sites-navigation-copy";
import styles from "./SitesLayout.module.css";

type SitesLayoutProps = {
  children?: ReactNode;
  active?: SitesNavId;
  signedIn?: boolean;
  account?: string;
  onSignIn?: () => void;
  overlayNav?: boolean | "mobile";
  shadeOnScroll?: boolean;
  headerSurface?: "solid" | "overlay";
  hideNav?: boolean;
  footerCopy?: FooterCopy;
  secondaryNavigation?: { title: string; active?: string; items: readonly SitesSectionItem[] };
};

function SitesCreditsChip({ account }: { account: string }) {
  const locale = useContext(SitesLocaleContext)?.locale ?? "en";
  const currency = navProfileCopy[locale].labels.credits;
  const { data, isLoading, isError } = useQuery<UsdBalance>({
    queryKey: creditsBalanceKey(account),
    staleTime: 30_000,
    refetchOnWindowFocus: (query) => !!query.state.data?.held,
    refetchInterval: (query) => nextBalancePoll(query.state.data),
    queryFn: ({ signal }) => getUsdBalance(account, sitesShopClient(), signal),
  });
  if (isLoading || isError) return null;
  const shown = formatCreditsBalance(data?.credits ?? 0);
  return <NavCreditsBalance as={Link} to="/shop/credits" label={shown} tooltip={currency} data-testid="navbar-credits" />;
}

export default function SitesLayout({
  children,
  active = "whatson",
  signedIn,
  account,
  onSignIn,
  overlayNav = false,
  shadeOnScroll,
  headerSurface = "solid",
  hideNav = false,
  footerCopy,
  secondaryNavigation,
}: SitesLayoutProps) {
  const pageId = useId();
  const auth = useChromeAuth();
  const profile = useContext(ProfileNavigationContext);
  const locale = useContext(SitesLocaleContext)?.locale ?? "en";
  const isIn = signedIn ?? auth.signedIn;
  const address = account ?? auth.account;
  const layoutClass = overlayNav === "mobile" ? styles.mobileOverlay : overlayNav ? styles.overlay : undefined;
  const section = profile
    ? { title: "Profile", items: profile.tabs, active: profile.active, onSelect: profile.onTab }
    : secondaryNavigation;

  return (
    <SiteLayout
      className={layoutClass ? `${styles.root} ${layoutClass}` : styles.root}
      overlayNavigation={headerSurface === "overlay"}
      navigation={hideNav ? undefined : (
        <SitesTopBar
          variant="sites"
          shadeOnScroll={shadeOnScroll}
          transparent={headerSurface === "overlay"}
          active={SITES_NAV_AREAS[active]}
          signedIn={isIn}
          account={address}
          onSignIn={onSignIn ?? auth.onSignIn}
          fetchNotifications={auth.fetchNotifications}
          balances={isIn && address ? <SitesCreditsChip account={address} /> : undefined}
        />
      )}
      sections={section ? (closeMenu) => <SitesSectionNavigation {...section} closeMenu={closeMenu} /> : undefined}
    >
      <div className={styles.body}>
        <a className={styles.skip} href={`#${pageId}`}>{sitesNavigationLabel(locale, "Skip to content")}</a>
        <div className={styles.page} id={pageId} tabIndex={-1}>{children}</div>
        <SitesFooter footerCopy={footerCopy ?? sitesFooterCopy[locale]} docsUrl={docsUrl} onSubscribe={subscribeSiteNewsletter} />
      </div>
    </SiteLayout>
  );
}

export function SitesLayoutMaybe({ chrome = true, children, ...rest }: SitesLayoutProps & { chrome?: boolean }) {
  return chrome ? <SitesLayout {...rest}>{children}</SitesLayout> : <>{children}</>;
}
