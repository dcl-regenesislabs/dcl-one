import { useRef, useState } from "react";
import { useNavigate } from "react-router";

import { Button, GeneralMana, SHOP_MANA_ON_ITS_WAY, ShopManaNotice, shopManaNoticeActionClass } from "@dcl/one-ui";
import { useShopWallet } from "@dcl/one-ui/apps/shop/wallet-account";
import BuyManaModal from "../mana/BuyManaModal";
import { useBuyManaByCard } from "../mana/useBuyManaByCard";
import { useBuyManaPending, type BuyManaPace } from "../mana/useBuyManaPending";

/** Where Buy MANA leads when the card dialog can't open (signed out, or a node that doesn't sell MANA by card). */
export const BUY_MANA_HREF = "/account/wallets";

/**
 * Figma `mana-notice` (LAND, Design System | Web 3742:474): LAND is paid in MANA, with a way to get some. Above the
 * LAND results, on the list and the map. Buy MANA opens the card dialog on Ethereum, where LAND is priced; without it,
 * the account's wallets. While a card order is on its way (B4, state=processing) the notice says so and offers View
 * status, and follows the order; when it ends, the dialog opens on that end.
 *
 * The notice is one element in both states (its words are a live region, its button keeps focus), and its one dialog
 * sits outside what the states swap, so a change of state never closes it.
 */
export default function LandManaNotice({ className, pace = {} }: { className?: string; pace?: BuyManaPace }) {
  const navigate = useNavigate();
  const { account } = useShopWallet();
  const byCard = useBuyManaByCard();
  // The wallet the buying dialog was opened for: another wallet closes it.
  const [buying, setBuying] = useState<string | null>(null);
  if (buying && buying !== account) setBuying(null);
  const { pending, dialog, viewStatus, closeDialog } = useBuyManaPending(account ?? null, { pollMs: pace.noticePollMs, followMs: pace.followMs });
  const action = useRef<HTMLButtonElement>(null);
  const toWallets = () => navigate(BUY_MANA_HREF);

  let modal = null;
  if (dialog && account) {
    modal = (
      <BuyManaModal
        key={`${account}:${dialog.orderId}:${dialog.end?.outcome ?? "follow"}`}
        account={account}
        network={dialog.network}
        resume={dialog}
        pollMs={pace.dialogPollMs}
        followMs={pace.followMs}
        returnFocusRef={action}
        onClose={closeDialog}
        onViewBalance={toWallets}
      />
    );
  } else if (buying && buying === account) {
    modal = (
      <BuyManaModal
        key="buy"
        account={account}
        network="ethereum"
        pollMs={pace.dialogPollMs}
        followMs={pace.followMs}
        returnFocusRef={action}
        onClose={() => setBuying(null)}
        onViewBalance={toWallets}
      />
    );
  }

  // The dialog sits beside the notice, not in its `note`; the notice stays at the same place in both states, so the
  // dialog stays mounted through them.
  return (
    <>
      <ShopManaNotice
        className={className}
        processing={pending !== null}
        live
        lead={pending ? SHOP_MANA_ON_ITS_WAY.lead : "LAND purchases require MANA."}
        rest={pending ? SHOP_MANA_ON_ITS_WAY.rest : "Don't have any? You can buy MANA with a credit or debit card."}
        action={
          <Button
            ref={action}
            size="md"
            variant="secondary"
            className={shopManaNoticeActionClass}
            startIcon={pending ? undefined : <GeneralMana size={20} aria-hidden="true" />}
            onClick={pending ? viewStatus : () => (account && byCard === "on" ? setBuying(account) : toWallets())}
          >
            {pending ? "View status" : "Buy MANA"}
          </Button>
        }
      />
      {modal}
    </>
  );
}
