import { ShopManaGuidance, type ShopManaGuidanceProps } from "@dcl/one-ui";
import type { CartAddInput } from "../cart/store";
import { stashWalletReturn } from "./returnTo";

export type { GuidanceRevalidation } from "@dcl/one-ui";

export type ManaGuidanceProps = Omit<ShopManaGuidanceProps, "onPreserveReturn"> & {
  returnTo: string;
  carry?: CartAddInput;
};

export default function ManaGuidance({ returnTo, carry, ...props }: ManaGuidanceProps) {
  return <ShopManaGuidance
    {...props}
    onPreserveReturn={() => stashWalletReturn({
      itemName: props.item.name,
      itemHref: props.item.href,
      returnTo,
      fromAccount: props.guidance.account,
      ...(carry ? { carry: [carry] } : {}),
    })}
  />;
}
