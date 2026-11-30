import { useEffect } from "react";
import { useLinkClickHandler } from "react-router";

import { ShopNotFoundView } from "@dcl/one-ui";
import { t } from "@shop/discovery/intl";
import { shopPath } from "@shop/route-pages";
import { applyShopDocumentMeta } from "@web-core/shop-document";

const href = shopPath("items");

export default function ShopNotFound() {
  const onLinkClick = useLinkClickHandler<HTMLAnchorElement>(href);
  useEffect(() => applyShopDocumentMeta({ title: t("seo.notFound.title"), noindex: true }), []);
  return <ShopNotFoundView href={href} onLinkClick={onLinkClick} />;
}
