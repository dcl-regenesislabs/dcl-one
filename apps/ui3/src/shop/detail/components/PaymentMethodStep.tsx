import { ShopPaymentMethodStep, type ShopPaymentMethodStepProps } from "@dcl/one-ui";
import type { CartLineDisplay } from "@shop/model/purchase";
import CategoryFlap from "../../discovery/components/CategoryFlap";
import { useCreatorName } from "@dcl/one-ui/apps/shop/useShopProfiles";

export type { StepRail, StepRails } from "@dcl/one-ui";

type PaymentMethodStepProps = Omit<ShopPaymentMethodStepProps, "display" | "creator" | "categoryFlap"> & {
  display: CartLineDisplay;
};

export default function PaymentMethodStep({ display, ...props }: PaymentMethodStepProps) {
  return (
    <ShopPaymentMethodStep
      {...props}
      display={display}
      categoryFlap={<CategoryFlap
        item={{ category: display.category ?? "wearable", wearableCategory: display.wearableCategory, rarity: display.rarity ?? "" }}
        size="sm"
        testId="payment-flap"
      />}
      creator={display.creator ? <Creator address={display.creator} /> : null}
    />
  );
}

function Creator({ address }: { address: string }) {
  const creator = useCreatorName(address);
  return <div>{creator ? `By ${creator}` : " "}</div>;
}
