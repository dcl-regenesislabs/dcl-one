import { ShopNameCard, ShopCardPrice, ChromeLink } from "@dcl/one-ui";
import { manaText } from "../land/format";

export type NameCardProps = {
  name: string;
  /** Resale price in MANA wei (exact); `price` is the legacy display string EnsCard took. */
  priceWei?: string | null;
  price?: string | number | null;
  href?: string;
  onClick?: () => void;
};

export default function NameCard({ name, priceWei, price, href, onClick }: NameCardProps) {
  const shown = priceWei != null ? manaText(priceWei) : price != null ? String(price) : null;
  return (
    <ShopNameCard
      name={name}
      networkLabel="Ethereum"
      linkLabel={`${name}.dcl.eth${shown === null ? "" : `, ${shown} MANA`}`}
      price={shown === null ? undefined : <ShopCardPrice kind="mana" network="ethereum" amount={shown} />}
      href={href}
      onSelect={onClick}
      linkComponent={ChromeLink}
    />
  );
}
