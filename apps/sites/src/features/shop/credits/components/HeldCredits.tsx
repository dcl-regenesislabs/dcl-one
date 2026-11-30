import { ShopHeldCredits, ShopCreditsAmount, ShopGlyph } from "@dcl/one-ui";
import type { HeldCredits as Held } from "@shop/credits/credits";


export default function HeldCredits({ held, now }: { held: Held | undefined; now?: number }) {
  if (!held || held.credits <= 0) return null;
  return (
    <ShopHeldCredits credits={held.credits} purchaseCount={held.purchases.length} releasesAtSeconds={held.releasesAtSeconds ?? null} now={now}>
      <ShopGlyph name="clock" size={14} />
      <ShopCreditsAmount credits={held.credits} size={12} />
    </ShopHeldCredits>
  );
}
