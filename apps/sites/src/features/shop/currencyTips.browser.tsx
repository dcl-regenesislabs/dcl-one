import "@dcl/one-ui/foundations/colors/colors.css";
import "@dcl/one-ui/foundations/spacing/spacing.css";
import "@dcl/one-ui/foundations/layout/layout.css";
import "@dcl/one-ui/apps/sites/inter.css";
import { useEffect, useState, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import {
  CurrencyTips,
  Modal,
  PaymentOption,
  ShopCard,
  ShopCatalogueCreditsAmount,
  ShopCatalogueManaAmount,
} from "@dcl/one-ui";
import type { ManaWei } from "@shop/model/money";

// The currency marks as the Sites draw them, on a test build's chains (Sepolia and Polygon Amoy): loose amounts, a
// catalogue card whose link covers it, and (with `dialog=1`) a dialog with a full-colour coin and a disabled option. The
// state the test saves in sessionStorage (`fixture`) picks the host: `tips=on` mounts the Sites' provider, `tips=off`
// the same tree with tips off (for the layout comparison), `tips=none` no provider at all, as the Explorer HUD draws
// them. The page writes that state on <html> once
// drawn, so the test knows which load it is reading.
document.body.style.margin = "0";
const state = sessionStorage.getItem("fixture") ?? "";
const options = new URLSearchParams(state);
const mode = options.get("tips") ?? "on";
const dialog = options.get("dialog") === "1";
const MANA = (3n * 10n ** 18n) as ManaWei;

function Host({ children }: { children: ReactNode }) {
  if (mode === "none") return <>{children}</>;
  return (
    <CurrencyTips on={mode === "on"} chains={{ ethereum: 11155111, polygon: 80002 }}>
      {children}
    </CurrencyTips>
  );
}

function Fixture() {
  const [method, setMethod] = useState("credits");
  const [paid, setPaid] = useState(0);
  useEffect(() => {
    document.documentElement.dataset.fixture = state;
  }, []);
  return (
    <Host>
      <main style={{ padding: 24, display: "flex", gap: 24, alignItems: "flex-start" }}>
        <p data-testid="loose" style={{ display: "flex", flexDirection: "column", gap: 8, margin: 0 }}>
          <ShopCatalogueManaAmount wei={MANA} network="ethereum" size="md" testId="loose-ethereum" />
          <ShopCatalogueManaAmount wei={MANA} network="polygon" size="md" testId="loose-polygon" />
          <ShopCatalogueCreditsAmount credits={1250} size="md" testId="loose-credits" />
        </p>
        <div style={{ width: 220 }} data-testid="card">
          <ShopCard
            name="Hat"
            aria-label="Hat"
            rarity="common"
            href="#card-link"
            price={<ShopCatalogueCreditsAmount credits={100} colour testId="card-price" />}
          />
        </div>
      </main>
      <Modal open={dialog} title="Pay" onClose={() => {}}>
        <div data-testid="dialog" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <button type="button" data-testid="dialog-pay" data-paid={paid} onClick={() => setPaid((n) => n + 1)}>
            Pay <ShopCatalogueCreditsAmount credits={1250} colour full size="lg" testId="dialog-coin" />
          </button>
          <PaymentOption
            name="method"
            value="credits"
            currency="credits"
            label="Credits"
            balanceLabel="Balance"
            balance="1,250"
            price="100"
            checked={method === "credits"}
            onSelect={setMethod}
          />
          <PaymentOption
            name="method"
            value="mana"
            currency="mana"
            label="MANA"
            balanceLabel="Balance"
            balance="40"
            price="12"
            checked={method === "mana"}
            onSelect={setMethod}
          />
          <PaymentOption
            name="method"
            value="spent"
            currency="mana"
            label="MANA"
            balanceLabel="Balance"
            balance="0"
            price="12"
            checked={method === "spent"}
            onSelect={setMethod}
            disabled
            unavailableText="Not enough MANA"
          />
          <output data-testid="method">{method}</output>
        </div>
      </Modal>
    </Host>
  );
}

createRoot(document.getElementById("root")!).render(<Fixture />);
