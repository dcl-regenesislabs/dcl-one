import { ChromeLink, ShopCard, ShopCardPrice, ShopNameCardArt } from "@dcl/one-ui";
import { manaText } from "../land/format";
import "./names.css";

export type NameCardProps = {
  name: string;
  /** Resale price in MANA wei (exact); `price` is the legacy display string EnsCard took. */
  priceWei?: string | null;
  price?: string | number | null;
  href?: string;
  onClick?: () => void;
};

/** A NAME on resale in the web grid: the design system's shop-card with the NAME's art, priced in MANA on Ethereum. */
export default function NameCard({ name, priceWei, price, href, onClick }: NameCardProps) {
  const shown = priceWei != null ? manaText(priceWei) : price != null ? String(price) : null;
  return (
    <ShopCard
      variant="catalogue"
      data-testid="name-card"
      name={`${name}.dcl.eth`}
      artwork={<ShopNameCardArt name={name} />}
      subtitle={<span className="shop-name-card__kind">Decentraland Name</span>}
      price={shown === null ? undefined : <ShopCardPrice kind="mana" network="ethereum" amount={shown} />}
      priceAlign="start"
      href={href}
      linkLabel={`${name}.dcl.eth${shown === null ? "" : `, ${shown} MANA`}`}
      linkComponent={ChromeLink}
      onSelect={href ? undefined : onClick}
    />
  );
}
