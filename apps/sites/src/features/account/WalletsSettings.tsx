import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";

import { Button, SHOP_MANA_ON_ITS_WAY, ShopManaNotice, WalletBalance, WalletsPanel, shopManaNoticeActionClass, type WalletNetworkDisplay } from "@dcl/one-ui";
import { GeneralEthereum, GeneralPolygonMatic } from "@dcl/one-ui";

import type { AuthIdentity } from "@/data/lib/auth/types";
import { formatManaAmount, type WalletNetwork } from "@/data/lib/account/wallet";

import BuyManaModal from "../shop/mana/BuyManaModal";
import { manaLandedOn } from "../shop/mana/followTransakOrder";
import { readPendingManaOrder, usePendingManaOrder, type PendingManaOrder } from "../shop/mana/pendingManaOrder";
import { useBuyManaByCard } from "../shop/mana/useBuyManaByCard";
import { useBuyManaPending, type BuyManaPace } from "../shop/mana/useBuyManaPending";
import { ACCOUNT_COPY } from "./copy";
import { useManaBalance } from "./useWallet";
import { WalletTransactions } from "./WalletTransactions";

const NETWORK_DISPLAY = {
  ethereum: { label: "Ethereum MANA", Icon: GeneralEthereum, network: "ethereum", tone: "blue", accent: true },
  polygon: { label: "Polygon MANA", Icon: GeneralPolygonMatic, network: "polygon", tone: "purple", accent: false },
} as const satisfies Record<WalletNetwork, WalletNetworkDisplay>;

const NETWORKS = Object.keys(NETWORK_DISPLAY) as WalletNetwork[];

function WalletBalanceCard({
  identity,
  network,
  onBuy,
  buyRef,
}: {
  identity: AuthIdentity;
  network: WalletNetwork;
  onBuy?: () => void;
  buyRef?: RefObject<HTMLButtonElement | null>;
}) {
  const balance = useManaBalance(identity, network);
  const display = NETWORK_DISPLAY[network];

  return (
    <WalletBalance
      display={display}
      amount={balance.data === undefined ? undefined : formatManaAmount(balance.data)}
      pending={balance.isPending}
      unavailable={balance.isError}
      fetching={balance.isFetching}
      onRetry={() => void balance.refetch()}
      action={
        onBuy ? (
          // The network is in the visible name, so what a voice-control user reads is what the button is called.
          <Button ref={buyRef} size="sm" variant="secondary" onClick={onBuy}>
            Buy {display.label}
          </Button>
        ) : undefined
      }
    >
      <WalletTransactions account={identity.signer} network={network} display={display} />
    </WalletBalance>
  );
}

/**
 * The wallets' balances; while this node sells MANA by card, each card can buy its network's MANA. While a card order
 * is on its way, the processing notice (Figma `mana-notice` state=processing, placed above the cards) says so, offers
 * View status and follows the order, and the cards offer no second purchase: one order on its way per wallet.
 */
export function WalletsSettings({ identity, pace = {} }: { identity: AuthIdentity; pace?: BuyManaPace }) {
  const account = identity.signer;
  const byCard = useBuyManaByCard();
  // The card whose dialog is open, and the wallet it was opened for: another wallet closes it.
  const [buying, setBuying] = useState<{ account: string; network: WalletNetwork } | null>(null);
  if (buying && buying.account !== account) setBuying(null);
  const { pending, dialog, viewStatus, closeDialog } = useBuyManaPending(account, { pollMs: pace.noticePollMs, followMs: pace.followMs });
  // A live order hides the cards' Buy MANA from the moment it is kept, so no second purchase can start.
  const kept = usePendingManaOrder(account);
  const buyRefs = { ethereum: useRef<HTMLButtonElement>(null), polygon: useRef<HTMLButtonElement>(null) };
  const viewStatusRef = useRef<HTMLButtonElement>(null);

  // A card's dialog closed on an order on its way: its Buy MANA left the page with the purchase, so focus goes to the
  // notice's View status once the notice shows. The dialog may keep its order only as it goes away (an order its
  // widget created), so the check waits for that: by the time this effect runs, the dialog's own cleanup has run.
  const [focusStatus, setFocusStatus] = useState(false);
  useEffect(() => {
    if (!focusStatus) return;
    if (pending) {
      viewStatusRef.current?.focus();
      setFocusStatus(false);
    } else if (readPendingManaOrder(account) === null) {
      setFocusStatus(false);
    }
  }, [focusStatus, pending, account]);
  // The notice leaves with focus on its View status (an order dropped as never paid, one another tab ended): focus goes
  // to the Buy MANA of that order's network, back with the notice gone, rather than to the page. Only then: a notice
  // that leaves while nothing on it was focused leaves focus where it was.
  const shown = useRef<PendingManaOrder | null>(null);
  const leftWithFocus = useRef(false);
  useEffect(() => {
    const before = shown.current;
    shown.current = pending;
    if (!before || pending) return;
    const had = leftWithFocus.current;
    leftWithFocus.current = false;
    if (had && (document.activeElement === null || document.activeElement === document.body)) buyRefs[before.network].current?.focus();
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `buyRefs` holds refs
  }, [pending]);

  // What the panel's live region says. The notice comes and goes with the order, so its own words can't announce
  // either change: an order that shows up from a reload or another window, or one that ends with no dialog here.
  // Its words whenever an order shows, including when the wallet switches to one with its own order on its way; that it
  // ended when the notice leaves with no dialog on that end, whether another window ended it or this page's notice
  // dropped an order that was never paid. A dialog on the end speaks for itself, and switching to a wallet with no order
  // says nothing.
  const [announcement, setAnnouncement] = useState("");
  const announced = useRef<{ account: string; orderId: string | null }>({ account, orderId: null });
  useEffect(() => {
    const before = announced.current;
    announced.current = { account, orderId: pending?.orderId ?? null };
    if (pending && (before.account !== account || before.orderId !== pending.orderId)) {
      setAnnouncement(`${SHOP_MANA_ON_ITS_WAY.lead} ${SHOP_MANA_ON_ITS_WAY.rest}`);
    } else if (!pending && (before.account !== account || before.orderId !== null)) {
      setAnnouncement(before.account === account && !dialog ? ACCOUNT_COPY.manaOrderEnded : "");
    }
  }, [account, pending, dialog]);

  let modal = null;
  if (dialog) {
    // After an end the notice is gone and the cards offer Buy MANA again: focus goes to the one for where the MANA went.
    const landed = manaLandedOn(dialog.end?.read ?? {}, dialog.network);
    modal = (
      <BuyManaModal
        key={`${account}:${dialog.orderId}:${dialog.end?.outcome ?? "follow"}`}
        account={account}
        network={dialog.network}
        resume={dialog}
        pollMs={pace.dialogPollMs}
        followMs={pace.followMs}
        returnFocusRef={dialog.end ? buyRefs[landed] : viewStatusRef}
        // View status leaves the page when the order ends: the dialog may see that end itself, and knows best where
        // the MANA went.
        returnFocusLanded={buyRefs}
        onClose={closeDialog}
        onViewBalance={closeDialog}
      />
    );
  } else if (buying && buying.account === account) {
    modal = (
      // The balance is on this page already: "View balance" closes the dialog onto it.
      <BuyManaModal
        key="buy"
        account={account}
        network={buying.network}
        pollMs={pace.dialogPollMs}
        followMs={pace.followMs}
        // Its Buy MANA, by name (a click doesn't focus a button in every browser). Hidden while the order is kept, it
        // comes back as a new element after an end: the fallback finds that one.
        returnFocusRef={buyRefs[buying.network]}
        returnFocusFallbackRef={buyRefs[buying.network]}
        onClose={() => {
          setBuying(null);
          setFocusStatus(true);
        }}
        onViewBalance={() => setBuying(null)}
      />
    );
  }

  return (
    <WalletsPanel label={ACCOUNT_COPY.sections.wallets} announcement={announcement}>
      {pending ? <OnItsWayNotice viewStatusRef={viewStatusRef} onViewStatus={viewStatus} leftWithFocus={leftWithFocus} /> : null}
      {NETWORKS.map((network) => (
        <WalletBalanceCard
          key={network}
          identity={identity}
          network={network}
          buyRef={buyRefs[network]}
          onBuy={byCard === "on" && !kept ? () => setBuying({ account, network }) : undefined}
        />
      ))}
      {modal}
    </WalletsPanel>
  );
}

/**
 * The notice while an order is on its way. As it leaves the page it records whether focus was on its View status: its
 * layout cleanup runs before React removes its elements, while the browser still says where focus is.
 */
function OnItsWayNotice({
  viewStatusRef,
  onViewStatus,
  leftWithFocus,
}: {
  viewStatusRef: RefObject<HTMLButtonElement | null>;
  onViewStatus: () => void;
  leftWithFocus: RefObject<boolean>;
}) {
  useLayoutEffect(
    () => () => {
      leftWithFocus.current = viewStatusRef.current !== null && document.activeElement === viewStatusRef.current;
    },
    [leftWithFocus, viewStatusRef],
  );
  return (
    <ShopManaNotice
      processing
      lead={SHOP_MANA_ON_ITS_WAY.lead}
      rest={SHOP_MANA_ON_ITS_WAY.rest}
      action={
        <Button ref={viewStatusRef} size="md" variant="secondary" className={shopManaNoticeActionClass} onClick={onViewStatus}>
          View status
        </Button>
      }
    />
  );
}
