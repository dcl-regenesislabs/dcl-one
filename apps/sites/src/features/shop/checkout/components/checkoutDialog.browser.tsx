// The checkout dialogs' shell (CheckoutDialog.tsx), the real one over a page with a control of its own, for
// CheckoutDialog.browser.test.ts: focus, Tab, Escape and the backdrop in a real browser's top layer, which jsdom has
// not. The state the test saves in sessionStorage (`fixture`) picks the case:
//   - `busy=1`: a purchase on its way, with no control at all;
//   - `wallet=above` or `wallet=before`: a wallet's dialog (the shared Modal, not the kit's) opened above the checkout,
//     drawn after it or before it in the page.
// The page writes the state on <html> once drawn, and counts on <html> each time the dialog asks to close.
import "@dcl/one-ui/foundations/colors/colors.css";
import "@dcl/one-ui/foundations/spacing/spacing.css";
import "@dcl/one-ui/foundations/layout/layout.css";
import "@dcl/one-ui/foundations/typography/inter.css";
import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { Modal } from "@dcl/one-ui";
import { DialogShell } from "./CheckoutDialog";

document.body.style.margin = "0";
const state = sessionStorage.getItem("fixture") ?? "";
const options = new URLSearchParams(state);
const busy = options.get("busy") === "1";
const wallet = options.get("wallet");

const closed = () => {
  document.documentElement.dataset.closed = String(Number(document.documentElement.dataset.closed ?? 0) + 1);
};

/** The purchase's own controls: a pack whose press disables it, a network switch whose press removes it, and Cancel. */
function Purchase({ onClose, switched }: { onClose(): void; switched?: boolean }) {
  const [ordering, setOrdering] = useState(false);
  const [gone, setGone] = useState(false);
  if (busy) return <p>Completing your purchase…</p>;
  return (
    <>
      <button type="button" data-testid="pack" disabled={ordering} onClick={() => setOrdering(true)}>
        Buy pack
      </button>
      {gone || switched ? null : (
        <button type="button" data-testid="switch" onClick={() => setGone(true)}>
          Switch network
        </button>
      )}
      <button type="button" data-testid="cancel" onClick={onClose}>
        Cancel
      </button>
    </>
  );
}

/** A wallet's dialog over the purchase: Approve, pressed, goes, and the purchase's own screen changes in the same render. */
function Wallet({ onApprove, approved }: { onApprove(): void; approved: boolean }) {
  return (
    <Modal title="Wallet" closeButton={false} dismissible={false} onClose={() => {}} data-testid="wallet">
      {approved ? (
        <p>Approved</p>
      ) : (
        <button type="button" data-testid="approve" onClick={onApprove}>
          Approve
        </button>
      )}
    </Modal>
  );
}

function Page() {
  const [open, setOpen] = useState(false);
  const [walletOpen, setWalletOpen] = useState(false);
  const [approved, setApproved] = useState(false);
  const close = () => {
    closed();
    if (!busy) setOpen(false);
  };
  useEffect(() => {
    document.documentElement.dataset.fixture = state;
  }, []);
  const walletNode = walletOpen ? <Wallet approved={approved} onApprove={() => setApproved(true)} /> : null;
  return (
    <>
      <button type="button" data-testid="page-action">
        Page action
      </button>
      <button type="button" data-testid="buy-now" onClick={() => setOpen(true)}>
        Buy now
      </button>
      {wallet === "before" ? walletNode : null}
      {open ? (
        <DialogShell title="Buy Item" subject="Nacho Hat" balance={{ credits: 1250 }} testId="checkout" busy={busy} onClose={close}>
          <Purchase onClose={close} switched={approved} />
          {wallet && !walletOpen ? (
            <button type="button" data-testid="open-wallet" onClick={() => setWalletOpen(true)}>
              Pay with wallet
            </button>
          ) : null}
        </DialogShell>
      ) : null}
      {wallet === "above" ? walletNode : null}
    </>
  );
}

createRoot(document.getElementById("root")!).render(<Page />);
