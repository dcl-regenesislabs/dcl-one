import "@dcl/one-ui/foundations/colors/colors.css";
import "@dcl/one-ui/foundations/spacing/spacing.css";
import "@dcl/one-ui/foundations/layout/layout.css";
import "@dcl/one-ui/apps/sites/inter.css";
import { createRoot } from "react-dom/client";
import { NavBar, NavCreditsBalance, NavManaBalance, decentralandPublicNavSections } from "@dcl/one-ui";
import styles from "./SitesTopBar.module.css";

document.body.style.margin = "0";
const { desktop, mobile } = decentralandPublicNavSections("explore", "/events", { search: "", marketplaceEligible: true });

// The signed-in bar as SitesTopBar composes it on /events, in the Sites foundations and Inter, with the three balances
// a web3 wallet shows (Credits, then MANA on Ethereum and on Polygon) at five-digit amounts.
createRoot(document.getElementById("root")!).render(
  <header aria-label="Decentraland" className={styles.root}>
    <NavBar
      sections={desktop}
      mobileSections={mobile}
      account={{ address: "0x0000000000000000000000000000000000000001", name: "Fixture" }}
      notifications={{ count: 3, onSelect() {} }}
      balanceAction={
        <div className={styles.balances} data-testid="balances">
          <NavCreditsBalance href="/shop/credits" label="1,250.5" data-balance="credits" />
          <div className={styles.mana}>
            <NavManaBalance href="/account/wallets" network="ethereum" label="12,345.67" data-balance="ethereum" />
            <NavManaBalance href="/account/wallets" network="polygon" label="8,901.23" data-balance="polygon" />
          </div>
        </div>
      }
    />
  </header>,
);
