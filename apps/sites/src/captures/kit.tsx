// The checkout kit's states no buy flow reaches (features/shop/checkout/components/CheckoutDialog.tsx): the head's balance
// and an item's price, each drawn alone in the kit's own dialog as a static view. The page mounts them with `?kit`, apart
// from the buy flows. Each view's `shows` are texts only its own state draws, read inside the dialog. The runner matches
// them as substrings of its innerText with case and whitespace normalized, screen-reader text included: an amount's
// currency comes from its unit for screen readers, so a view proves the currency but not visible casing or lettering.
import type { ReactNode } from "react";
import type { CaptureFlowInfo } from "../../../../library/ui/captures/flow.ts";
import { manaFromWhole, type ManaWei } from "@shop/model/money";
import type { CartLineDisplay } from "@shop/model/purchase";
import { DialogAsset, DialogBody, DialogShell, type DialogBalance } from "@/features/shop/checkout/components/CheckoutDialog";
import { PRIMARY_WEARABLE } from "@/features/shop/discovery/fixtures";

// The kit's dialog is `Modal`'s native <dialog>, which has the dialog role with no attribute to select.
const DIALOG = "dialog";
/** The dialog, only while it draws a MANA mark of `network`: the one thing a MANA amount's network changes. */
const withMark = (network: "ethereum" | "polygon") => `${DIALOG}:has([data-network="${network}"])`;
const close = () => undefined;

/** An epic hat, as a cart line draws it; no creator, so no profile is read. */
const HAT: CartLineDisplay = {
  name: PRIMARY_WEARABLE.name,
  thumbnail: PRIMARY_WEARABLE.thumbnail,
  rarity: PRIMARY_WEARABLE.rarity,
  category: PRIMARY_WEARABLE.category,
  wearableCategory: PRIMARY_WEARABLE.wearableCategory ?? undefined,
};

/** The kit's dialog: the header with `balance` under the title (none for an item's view), and the view's body. */
function Shell({ balance, children }: { balance?: DialogBalance; children: ReactNode }) {
  return (
    <DialogShell title="Buy Item" subject="Nacho Hat" balance={balance} testId="kit" busy={false} onClose={close}>
      {children}
    </DialogShell>
  );
}

const head = (balance: DialogBalance) => ({ balance, node: () => null });
const asset = (props: Omit<Parameters<typeof DialogAsset>[0], "display">) => () => (
  <DialogBody>
    <DialogAsset display={HAT} priceTestId="kit-price" {...props} />
  </DialogBody>
);

const VIEWS: readonly { id: string; title: string; shows: readonly string[]; within?: string; balance?: DialogBalance; node: () => ReactNode }[] = [
  { id: "head-credits", title: "The head with a Credits balance", shows: ["My Credits Balance: 1,250"], ...head({ credits: 1250 }) },
  { id: "head-zero", title: "The head with no Credits", shows: ["My Credits Balance: 0"], ...head({ credits: 0 }) },
  { id: "head-unavailable", title: "The head when the Credits balance can't be read", shows: ["My Credits Balance: —"], ...head({ credits: null }) },
  {
    id: "head-mana-ethereum",
    title: "The head with a MANA balance on Ethereum",
    shows: ["My MANA Balance: 12.5"],
    within: withMark("ethereum"),
    ...head({ mana: ((125n * 10n ** 18n) / 10n) as ManaWei, network: "ethereum" }),
  },
  {
    id: "head-mana-polygon",
    title: "The head with a MANA balance on Polygon",
    shows: ["My MANA Balance: 12.5"],
    within: withMark("polygon"),
    ...head({ mana: ((125n * 10n ** 18n) / 10n) as ManaWei, network: "polygon" }),
  },
  {
    id: "head-mana-unavailable",
    title: "The head when the MANA balance can't be read",
    shows: ["My MANA Balance: —"],
    within: withMark("ethereum"),
    ...head({ mana: null, network: "ethereum" }),
  },
  { id: "asset-credits", title: "An item priced in Credits", shows: ["Nacho Hat", "1,250 Credits"], node: asset({ priceCredits: 1250 }) },
  {
    id: "asset-quantity",
    title: "Three of an item priced in Credits",
    shows: ["Nacho Hat", "× 3", "750 Credits"],
    node: asset({ priceCredits: 250, quantity: 3 }),
  },
  {
    id: "asset-mana-ethereum",
    title: "An item priced in MANA on Ethereum",
    shows: ["Nacho Hat", "12 MANA"],
    within: withMark("ethereum"),
    node: asset({ priceCredits: 0, priceMana: { network: "ethereum", wei: manaFromWhole(12) } }),
  },
  {
    id: "asset-mana-polygon",
    title: "An item priced in MANA on Polygon",
    shows: ["Nacho Hat", "12.34 MANA"],
    within: withMark("polygon"),
    node: asset({ priceCredits: 0, priceMana: { network: "polygon", wei: ((1234n * 10n ** 18n) / 100n) as ManaWei } }),
  },
];

export const KIT: CaptureFlowInfo[] = VIEWS.map(({ id, title, shows, within = DIALOG }) => ({
  id: `shop/kit/${id}`,
  title,
  view: true,
  steps: [{ id: "view", title, shows, within }],
}));

/** The kit view `id` in the kit's dialog; throws for an unknown one. */
export function kitNode(id: string): ReactNode {
  const view = VIEWS.find((candidate) => `shop/kit/${candidate.id}` === id);
  if (!view) throw new Error(`No kit view ${id}`);
  return <Shell balance={view.balance}>{view.node()}</Shell>;
}
