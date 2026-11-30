// from: shop@2d3bf62:app/src/pages/NotFound.tsx, app/src/pages/NotFound.styles.ts, app/src/styles/index.css (.page),
//       app/src/components/Button/Button.styles.ts (variant="white");
//       marketplace@f3956826:webapp/src/components/Routes/Routes.tsx (the `*` redirect)
// Licence of the Marketplace parts: Apache-2.0, Copyright 2020 Metaverse Holdings Ltd.

import { useLinkClickHandler } from "react-router";

import { ShopNotFoundView } from "@dcl/one-ui";
import { t } from "@shop/discovery/intl";
import { useSeo } from "../hooks";

const href = "/shop/items";

export default function NotFound() {
  useSeo({ title: t("seo.notFound.title"), noindex: true });
  return <ShopNotFoundView href={href} onLinkClick={useLinkClickHandler<HTMLAnchorElement>(href)} />;
}
