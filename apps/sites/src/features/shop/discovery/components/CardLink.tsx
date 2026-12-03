import { createContext, useContext } from "react";
import { Link } from "react-router";
import type { ShopCardLinkProps } from "@dcl/one-ui";
import type { CatalogItem } from "@shop/discovery/lib/catalogItem";

export const DetailItem = createContext<CatalogItem | null>(null);

export function CardLink({ href, ...props }: ShopCardLinkProps) {
  const item = useContext(DetailItem);
  if (!item) return <Link {...props} to={href} />;
  return <Link {...props} to={href} state={{ item }} prefetch="viewport" data-testid={props["aria-hidden"] ? undefined : "card-link"} />;
}
