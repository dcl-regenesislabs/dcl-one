// The approval step that first clears an earlier approval, inside a size container as wide as the page, as the Shop's body
// is one (shoptheme.css, `.shop-chrome > .cs__body`): for AuthorizeStep.browser.test.ts.
import "@dcl/one-ui/foundations/colors/colors.css";
import "@dcl/one-ui/foundations/spacing/spacing.css";
import "@dcl/one-ui/foundations/layout/layout.css";
import "@dcl/one-ui/foundations/typography/inter.css";
import { createRoot } from "react-dom/client";
import { AuthorizationKind, type ShopAuthorization } from "@dcl/one-ui/apps/shop/checkout/lib/authorizations";
import AuthorizeStep from "./AuthorizeStep";

document.body.style.margin = "0";

const auth: ShopAuthorization = {
  kind: AuthorizationKind.Allowance,
  contractAddress: "0x0f5d2fb29fb7d3cfee444a200298f468908cc942",
  spenderAddress: "0x0f11d0d1671519683bd48abf3dbe779e300941cd",
  chainId: 1,
};

createRoot(document.getElementById("root")!).render(
  <div style={{ containerType: "inline-size", width: "100%" }}>
    <AuthorizeStep
      auth={auth}
      requiredWei={2_040_000_000_000_000_000n}
      direct={{ usdPegged: false, replaces: 240_000_000_000_000_000n }}
      grant={async () => {}}
      onAuthorized={() => {}}
      onCancel={() => {}}
    />
  </div>,
);
