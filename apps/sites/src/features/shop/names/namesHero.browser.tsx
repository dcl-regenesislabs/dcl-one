// The NAMEs page's hero in each state of its NAME field, with the page's own texts, for NamesHero.browser.test.ts.
// `showState(name)` switches it.
import "@dcl/one-ui/foundations/colors/colors.css";
import "@dcl/one-ui/foundations/spacing/spacing.css";
import "@dcl/one-ui/foundations/layout/layout.css";
import "@dcl/one-ui/foundations/typography/inter.css";
import { useState } from "react";
import { createRoot } from "react-dom/client";
import { MemoryRouter } from "react-router";
import { ShopNamesHero } from "@dcl/one-ui";
import { NAME_TAKEN_TEXT, nameClaimLine, type NameClaimStatus } from "./claimLine";
import { NAME_INVALID_TEXT, NAME_MAX_LENGTH } from "./names";
import "./names.css";

type State = { value: string; status: NameClaimStatus; marketplace?: boolean };

const STATES: Record<string, State> = {
  idle: { value: "", status: { kind: "idle" } },
  typing: { value: "Nacho", status: { kind: "idle" } },
  checking: { value: "Nacho", status: { kind: "checking" } },
  available: { value: "Nacho", status: { kind: "available" } },
  invalid: { value: "N", status: { kind: "invalid", text: NAME_INVALID_TEXT["too-short"] } },
  shortIdle: { value: "N", status: { kind: "idle" } },
  taken: { value: "Nacho", status: { kind: "taken" }, marketplace: true },
  takenWithoutMarketplace: { value: "Nacho", status: { kind: "taken" } },
  banned: { value: "banned", status: { kind: "banned" } },
  error: { value: "Nacho", status: { kind: "error" } },
};

declare global {
  interface Window {
    showState: (name: string) => void;
  }
}

document.body.style.margin = "0";
document.body.style.background = "#160b24";

function Fixture() {
  const [name, setName] = useState("idle");
  window.showState = (next) => {
    if (!STATES[next]) throw new Error(`no state ${next}`);
    setName(next);
  };
  const { value, status, marketplace = false } = STATES[name]!;
  return (
    <div className="shop-names" data-state={name}>
      <div className="shop-names__body">
        <div className="shop-names__claim">
          <ShopNamesHero
            value={value}
            onChange={() => undefined}
            maxLength={NAME_MAX_LENGTH}
            price={100}
            canClaim={status.kind === "available"}
            onClaim={() => undefined}
            claimLabel="Claim name for 100 Credits"
            {...nameClaimLine(status, value, { marketplace, resaleHref: "/shop/names?section=resale", retry: () => undefined })}
            reserve={NAME_TAKEN_TEXT}
          />
        </div>
      </div>
    </div>
  );
}

createRoot(document.getElementById("root")!).render(
  <MemoryRouter initialEntries={["/shop/names"]}>
    <Fixture />
  </MemoryRouter>,
);
