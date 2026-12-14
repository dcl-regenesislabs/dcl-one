import {
  type CSSProperties,
  type ReactNode,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useLocation } from "react-router";
import {
  SitesNotificationsDialog,
  notificationMedia,
  dclLogoUrl as logo,
  useScrolledMark,
  SitesLocaleContext,
  type ChromeTopBarProps,
  useChromeAuth,
  ChromeLink,
  useSiteLayout,
  decentralandPublicNavSections,
  NavBar,
  NavManaBalance,
  GeneralMarketplace,
  GeneralPlayers,
  MenusLeave,
  GeneralWallet,
  GeneralSecondaryBarSettingsOutline,
  GeneralSecondaryBarWearables,
  type NavBarLinkProps,
  WebSelect,
} from "@dcl/one-ui";
import type { AvatarStatus } from "../../wearable-preview/avatar";
import WearablePreview from "../../wearable-preview/WearablePreview";
import { chainLabel } from "@shop/model/chain";
import { browserProvider, web3Usable } from "@/data/lib/auth/shop-wallet";
import { selectEthereumChain, selectSettlementChain } from "@shop/checkout/chain/selection";
import { shopChainEnvironment } from "@web-core/shop-chain-env";
import { manaWeiToNumber } from "@shop/checkout/lib/mana-format";
import { useQuery } from "@tanstack/react-query";
import { manaBalanceKey, readManaBalanceWei } from "@shop/credits/mana-balance-query";
import { shopChainReader, type ChainReader } from "@/data/lib/shop/checkout/chain/rpc";
import { useWalletAccount, useWalletChain } from "@dcl/one-ui/apps/shop/wallet-account";
import type { Eip1193Provider } from "@web-core/auth/eip1193";
import {
  categoryForType,
  notificationBody,
  notificationImage,
  notificationLink,
  notificationTitle,
  relativeTime,
  unreadCount,
} from "@web-core/notifications/notificationsView";
import { useMarketplaceHere } from "@/data/lib/shop/marketplace-access";
import { sitesNavigationLabel } from "./sites-navigation-copy";
import { navProfileCopy } from "./nav-profile-copy";
import { useChromeNotifications } from "./useChromeNotifications";
import styles from "./SitesTopBar.module.css";

function AccountPortrait({ address, snapshot }: { address: string; snapshot: ReactNode }) {
  const [status, setStatus] = useState<AvatarStatus>("loading");
  if (status === "error" || status === "empty") return snapshot;
  const ready = status === "ready";
  return (
    <>
      {ready ? null : snapshot}
      <div className={styles.portraitViewer} aria-hidden="true" data-ready={ready || undefined}>
        <WearablePreview
          profile={address}
          spin={false}
          onStatus={setStatus}
        />
      </div>
    </>
  );
}

/** decentraland.org's marks in the NavBar's slots. */
const SITE_ICONS = {
  logo: <img src={logo} width={40} height={40} alt="" />,
  menu: (
    <svg
      className={styles.menuIcon}
      width="24"
      height="24"
      viewBox="0 0 24 24"
      fill="none"
      aria-hidden="true"
    >
      <path
        d="M3 6H21"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinecap="round"
      />
      <path
        d="M3 12H21"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinecap="round"
      />
      <path
        d="M3 18H21"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinecap="round"
      />
    </svg>
  ),
  notifications: (
    <svg
      width="24"
      height="24"
      viewBox="0 0 24 24"
      fill="none"
      aria-hidden="true"
    >
      <path
        d="M12 21.75C13.1 21.75 14 20.85 14 19.75H10C10 20.85 10.89 21.75 12 21.75ZM18 15.75V10.75C18 7.68 16.36 5.11 13.5 4.43V3.75C13.5 2.92 12.83 2.25 12 2.25C11.17 2.25 10.5 2.92 10.5 3.75V4.43C7.63 5.11 6 7.67 6 10.75V15.75L4 17.75V18.75H20V17.75L18 15.75Z"
        fill="currentColor"
      />
    </svg>
  ),
};

function ProfileNetwork({ provider, label, ethereum, polygon }: { provider: Eip1193Provider; label: string; ethereum: number; polygon: number }) {
  const { chainId, pendingChainId, switchTo } = useWalletChain(provider);
  if (chainId === null) return null;
  return (
    <WebSelect
      aria-label={label}
      value={pendingChainId ?? chainId}
      disabled={pendingChainId !== null}
      onChange={(event) => void switchTo(Number(event.currentTarget.value))}
    >
      {chainId !== ethereum && chainId !== polygon ? (
        <option value={chainId} disabled>{chainLabel(chainId)}</option>
      ) : null}
      <option value={ethereum}>{chainLabel(ethereum)}</option>
      <option value={polygon}>{chainLabel(polygon)}</option>
    </WebSelect>
  );
}

function manaBalanceQuery(account: string | null, chainId: number, reader: Pick<ChainReader, "call">) {
  return {
    queryKey: manaBalanceKey(account, chainId),
    enabled: account !== null,
    // The header reads it on every page, so a read stays fresh for five minutes, a focus included. A Shop purchase, a
    // creator publish and an accepted bid invalidate the key at once; MANA that moves anywhere else (a NAME claim, a
    // rental, a transfer from outside the app) shows on the first focus after those five minutes.
    staleTime: 5 * 60_000,
    queryFn: () => readManaBalanceWei(account!, chainId, reader),
  };
}

/** The Sites host adapts real chrome state; the shared component owns navigation UI. */
export default function SitesTopBar({
  active,
  signedIn,
  account,
  transparent,
  shadeOnScroll = false,
  onSignIn,
  onSignOut,
  signInHref = "/shop/my-items",
  fetchNotifications,
  mobileNavigation,
  accountControl,
  balances,
  onNavigate,
  manaReader = shopChainReader(),
}: ChromeTopBarProps & { shadeOnScroll?: boolean; manaReader?: Pick<ChainReader, "call"> }) {
  const NavigationLink = useMemo(
    () =>
      function NavigationLink(props: NavBarLinkProps) {
        return <ChromeLink {...props} onNavigate={onNavigate} />;
      },
    [onNavigate],
  );
  const auth = useChromeAuth();
  const layout = useSiteLayout();
  const { pathname, search } = useLocation();
  const landing = pathname === "/";
  const headerRef = useRef<HTMLElement>(null);
  useScrolledMark(headerRef, shadeOnScroll);
  const locale = useContext(SitesLocaleContext)?.locale ?? "en";
  const { labels, actions: actionLabels, walletNetwork, manaTips } = navProfileCopy[locale];
  const [profileOpen, setProfileOpen] = useState(false);
  const isIn = signedIn ?? auth.signedIn;
  const address = account ?? auth.account;
  const signIn = onSignIn ?? auth.onSignIn;
  const signOut = onSignOut ?? auth.onSignOut;
  const switchAccount = auth.onSwitchAccount;
  const [notificationOwner, setNotificationOwner] = useState<{
    account: string;
    pathname: string;
  } | null>(null);
  const identity = isIn && address ? address.toLowerCase() : null;
  const marketplaceAvailable = useMarketplaceHere(identity);
  const profileWalletAvailable = identity !== null && web3Usable({ signer: identity });
  const provider = profileWalletAvailable ? browserProvider() : null;
  const walletAccount = useWalletAccount(provider);
  const matchingWallet = provider !== null && identity !== null && walletAccount === identity;
  // LAND, the nav's Marketplace link, is for anyone signed in (market/access-rule.ts `everyone`), whatever wallet.
  const marketplaceEligible = marketplaceAvailable;
  const notificationsOpen =
    identity !== null &&
    notificationOwner?.account === identity &&
    notificationOwner.pathname === pathname;
  const load = fetchNotifications ?? auth.fetchNotifications;
  useEffect(() => {
    setNotificationOwner(null);
  }, [identity, pathname]);

  const notifications = useChromeNotifications(
    identity,
    notificationsOpen,
    load,
    landing && auth.notificationsReady !== false,
  );
  const rows = notifications.data;
  const headerManaAccount = matchingWallet ? identity : null;
  const chainEnvironment = shopChainEnvironment();
  const ethereum = selectEthereumChain(chainEnvironment);
  const polygon = selectSettlementChain(chainEnvironment);
  const { data: mana } = useQuery(manaBalanceQuery(headerManaAccount, ethereum, manaReader));
  const { data: polygonMana } = useQuery(manaBalanceQuery(headerManaAccount, polygon, manaReader));
  const manaFormat = useMemo(() => {
    try {
      return new Intl.NumberFormat(locale, { maximumFractionDigits: 2 });
    } catch {
      return new Intl.NumberFormat("en-US", { maximumFractionDigits: 2 });
    }
  }, [locale]);
  const headerMana = headerManaAccount
    ? ([
        ["ethereum", mana, manaTips.ethereum],
        ["polygon", polygonMana, manaTips.polygon],
      ] as const).map(([network, wei, tip]) => {
        if (wei === undefined) return null;
        const shown = manaFormat.format(manaWeiToNumber(wei));
        return (
          <NavManaBalance
            key={network}
            as={NavigationLink}
            href="/account/wallets"
            network={network}
            label={shown}
            tooltip={tip}
            aria-label={`${shown} ${tip}`}
            data-testid={`navbar-mana-${network}`}
          />
        );
      })
    : null;
  const actions = useMemo(
    () => [
      {
        label: actionLabels.viewProfile,
        icon: <GeneralPlayers size={20} aria-hidden="true" />,
        href: `/profile/${encodeURIComponent(address.toLowerCase())}`,
      },
      {
        label: actionLabels.myAssets,
        href: "/shop/my-items",
        icon: <GeneralSecondaryBarWearables size={20} aria-hidden="true" />,
      },
      {
        label: actionLabels.accountSettings,
        href: "/account",
        icon: <GeneralSecondaryBarSettingsOutline size={20} aria-hidden="true" />,
      },
      {
        label: actionLabels.shopAuthorizations,
        href: "/shop/settings",
        icon: <GeneralMarketplace size={20} aria-hidden="true" />,
      },
      ...(signOut
        ? [
            {
              label: actionLabels.logout,
              onSelect: signOut,
              icon: <MenusLeave size={20} aria-hidden="true" />,
              separated: true,
            },
          ]
        : switchAccount
          ? [
              {
              label: actionLabels.switchAccount,
                onSelect: switchAccount,
                icon: <GeneralWallet size={20} aria-hidden="true" />,
                separated: true,
              },
            ]
          : []),
    ],
    [address, actionLabels, switchAccount, signOut],
  );
  const panel = notificationsOpen ? (
    <SitesNotificationsDialog
      presentation={landing ? "popover" : "modal"}
      onClose={() => setNotificationOwner(null)}
      state={
        notifications.isPending
          ? "loading"
          : notifications.isError
            ? "error"
            : "ready"
      }
      rows={(rows ?? []).slice(0, 10).map((row) => {
        const image = notificationImage(row);
        return {
          id: row.id,
          type: row.type,
          title: notificationTitle(row),
          description: notificationBody(row),
          category: categoryForType(row.type),
          ...notificationMedia(row.type, row.metadata, image),
          eventImage: image && /^https:\/\//i.test(image) ? image : undefined,
          href: notificationLink(row) ?? undefined,
          time: relativeTime(row.timestamp, Date.now()),
          unread: !row.read,
        };
      })}
      Link={NavigationLink}
    />
  ) : null;
  const sections = mobileNavigation ?? layout?.sections;
  const profileMatches =
    identity !== null && auth.account.toLowerCase() === identity;
  const { desktop, mobile } = decentralandPublicNavSections(active, pathname, {
    search,
    marketplaceEligible,
    translateLabel: (label) => sitesNavigationLabel(locale, label),
  });
  const avatarColor = profileMatches ? auth.avatarColor : undefined;
  return (
    <>
      <header
        aria-label="Decentraland"
        className={styles.root}
        ref={headerRef}
        data-shade-on-scroll={shadeOnScroll || undefined}
        data-transparent={(transparent && !shadeOnScroll) || undefined}
        style={
          avatarColor
            ? ({
                "--dcl-navbar-avatar-background": avatarColor,
              } as CSSProperties)
            : undefined
        }
      >
        <NavBar
          sections={desktop}
          mobileSections={mobile}
          icons={SITE_ICONS}
          linkComponent={NavigationLink}
          {...(identity
            ? {
                account: {
                  address,
                  ...(profileMatches && auth.bodyUrl ? { bodyUrl: auth.bodyUrl } : {}),
                  renderPortrait: (snapshot: ReactNode) => (
                    <AccountPortrait key={identity} address={identity} snapshot={snapshot} />
                  ),
                  ...(profileMatches && auth.name ? { name: auth.name } : {}),
                  ...(profileMatches && auth.avatarUrl
                    ? { avatarUrl: auth.avatarUrl }
                    : {}),
                },
              }
            : { signIn: signIn ? { onSelect: signIn } : { href: signInHref } })}
          balanceAction={
            isIn ? (
              <div className={styles.balances}>
                {balances}
                {headerMana?.some(Boolean) ? <div className={styles.mana}>{headerMana}</div> : null}
              </div>
            ) : undefined
          }
          accountControl={accountControl}
          accountActions={actions}
          accountMenuAppearance="profile"
          accountMenuNetwork={profileOpen && matchingWallet && provider ? (
            <ProfileNetwork provider={provider} label={walletNetwork} ethereum={ethereum} polygon={polygon} />
          ) : undefined}
          onAccountMenuOpenChange={setProfileOpen}
          labels={labels}
          locale={locale}
          mobileSecondaryNavigation={
            sections ? ({ closeDrawer }) => sections(closeDrawer) : undefined
          }
          notifications={
            identity
              ? {
                  count: unreadCount(rows),
                  ...(landing ? { expanded: notificationsOpen } : {}),
                  panel: landing ? panel : null,
                  onSelect: () => {
                    if (notificationsOpen) {
                      setNotificationOwner(null);
                      return;
                    }
                    setNotificationOwner({ account: identity, pathname });
                    if (
                      landing &&
                      notifications.isStale &&
                      !notifications.isFetching
                    ) {
                      void notifications.refetch();
                    }
                  },
                }
              : undefined
          }
        />
      </header>
      {landing ? null : panel}
    </>
  );
}
