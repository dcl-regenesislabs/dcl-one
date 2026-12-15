// @vitest-environment jsdom
import "../../test-setup";
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { StrictMode, useState, type ReactNode } from "react";
import { describe, expect, it, vi } from "vitest";

import type { ManaWei } from "@shop/model/money";
import { DialogAsset, DialogBalanceLine, DialogShell, useLeaveHold, type DialogBalance } from "./CheckoutDialog";

// The shell's focus, Tab, Escape and backdrop in a real browser's top layer are CheckoutDialog.browser.test.ts's; jsdom
// has neither. These cover what jsdom can tell: the name, the close button, the status region and the repair of a focus
// a screen loses.

/** A pack whose own press disables it: a state only the pack's component holds, as NoFundsBody's ordering. */
function Pack() {
  const [ordering, setOrdering] = useState(false);
  return (
    <button type="button" disabled={ordering} onClick={() => setOrdering(true)}>
      Buy pack
    </button>
  );
}

function Shell({ busy = false, onClose = () => {}, status, children }: { busy?: boolean; onClose?: () => void; status?: string; children?: ReactNode }) {
  return (
    <DialogShell title="Buy Item" subject="Nacho Hat" balance={{ credits: 1250 }} testId="purchase" busy={busy} onClose={onClose} status={status}>
      {children}
    </DialogShell>
  );
}

describe("the checkout dialog's shell", () => {
  it("is named by its title and what is bought, and draws the title and the balance in its header", () => {
    render(<Shell />);
    const dialog = screen.getByRole("dialog", { name: "Buy Item — Nacho Hat" });
    expect(within(dialog).getByRole("heading", { level: 2 })).toHaveTextContent(/^Buy Item — Nacho Hat$/);
    expect(within(dialog).getByTestId("purchase-balance")).toHaveTextContent(/^My Credits Balance:1,250/);
    expect(document.activeElement).toBe(dialog);
  });

  it("closes from its close button and on Escape, and does neither while a purchase runs, with no close button then", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    const { rerender } = render(<Shell onClose={onClose} />);
    await user.click(screen.getByRole("button", { name: "Close" }));
    expect(onClose).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(2);
    rerender(<Shell busy onClose={onClose} />);
    expect(screen.queryByRole("button", { name: "Close" })).toBeNull();
    fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(2);
  });

  it("keeps its status region, the same node, across the screens it announces", () => {
    const { rerender } = render(<Shell status="" />);
    const status = screen.getByTestId("purchase-status");
    expect(status).toHaveAttribute("role", "status");
    rerender(<Shell status="Approve MANA in your wallet." />);
    rerender(<Shell status="Purchase complete." />);
    expect(screen.getByTestId("purchase-status")).toBe(status);
    expect(status).toHaveTextContent("Purchase complete.");
  });

  it("hands back to the dialog the focus of a control a screen of its own disables, with no render of the shell", async () => {
    const user = userEvent.setup();
    render(
      <Shell>
        <Pack />
      </Shell>,
    );
    await user.click(screen.getByRole("button", { name: "Buy pack" }));
    expect(screen.getByRole("button", { name: "Buy pack" })).toBeDisabled();
    expect(document.activeElement).toBe(screen.getByRole("dialog"));
  });

  it("hands back to the dialog the focus of a control a screen removes", () => {
    const { rerender } = render(
      <Shell>
        <button type="button">Switch network</button>
      </Shell>,
    );
    act(() => screen.getByRole("button", { name: "Switch network" }).focus());
    rerender(<Shell>{null}</Shell>);
    expect(document.activeElement).toBe(screen.getByRole("dialog"));
  });
});

/** A dialog's leave hold. */
function Hold({ busy }: { busy: boolean }) {
  useLeaveHold(busy);
  return null;
}
/** Whether leaving the page now would make the browser ask first. */
const leaving = () => {
  const event = new Event("beforeunload", { cancelable: true });
  window.dispatchEvent(event);
  return event.defaultPrevented;
};

describe("the checkout dialog's leave hold", () => {
  it("makes the browser ask before the page is left only while a purchase runs, and lets go once it ends or the dialog goes", () => {
    const { rerender, unmount } = render(<Hold busy={false} />);
    // Not running: a pack checkout leaves for Stripe without a question.
    expect(leaving()).toBe(false);
    rerender(<Hold busy />);
    expect(leaving()).toBe(true);
    rerender(<Hold busy={false} />);
    expect(leaving()).toBe(false);
    rerender(<Hold busy />);
    unmount();
    expect(leaving()).toBe(false);
  });
});

/** A page whose Buy opens a dialog, and whose dialog closes itself: the opener a closed dialog hands the focus back to. */
function Opener() {
  const [open, setOpen] = useState(false);
  return (
    <>
      <button type="button" onClick={() => setOpen(true)}>
        Buy
      </button>
      {open ? (
        <Shell onClose={() => setOpen(false)}>
          <button type="button" onClick={() => setOpen(false)}>
            Cancel
          </button>
        </Shell>
      ) : null}
    </>
  );
}

describe("the checkout dialog's opener", () => {
  it("gets the focus back when the dialog closes, under StrictMode's second mount too", async () => {
    const user = userEvent.setup();
    render(
      <StrictMode>
        <Opener />
      </StrictMode>,
    );
    const buy = screen.getByRole("button", { name: "Buy" });
    await user.click(buy);
    expect(document.activeElement).toBe(screen.getByRole("dialog"));
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(buy).toHaveFocus();
  });
});

const head = (balance: DialogBalance) => render(<DialogBalanceLine balance={balance} testId="kit" />).getByTestId("kit-balance");
const COIN = /credits-coin/;
const MANA = 10n ** 18n;
const display = { name: "Genesis Boots", category: "wearable", rarity: "epic" };

describe("the checkout dialog's amounts", () => {
  it.each([
    [1250, "1,250", "1,250 Credits"],
    [0, "0", "0 Credits"],
    [1, "1", "1 Credit"],
  ])("a Credits balance of %i is drawn as the orange coin and %s, and read once, as %s", (credits, figure, read) => {
    const balance = head({ credits });
    expect(within(balance).getByText(figure, { selector: "[aria-hidden]" })).toBeTruthy();
    const unit = balance.querySelectorAll(".shop-sr");
    expect(unit).toHaveLength(1);
    expect(unit[0]).toHaveTextContent(new RegExp(`^${read}$`));
    expect((balance.querySelector("img") as HTMLImageElement).src).toMatch(COIN);
  });

  it("a Credits balance that can't be read is the coin and a dash, and no amount is read out", () => {
    const balance = head({ credits: null });
    expect(balance).toHaveTextContent(/^My Credits Balance:—$/);
    expect(balance.querySelector(".shop-sr")).toBeNull();
    expect((balance.querySelector("img") as HTMLImageElement).src).toMatch(COIN);
  });

  it("a MANA balance is its network's mark and the grouped figure; one that can't be read, a dash", () => {
    const read = head({ mana: (1234n * MANA) as ManaWei, network: "ethereum" });
    expect(read).toHaveTextContent(/^My MANA Balance:1,234$/);
    expect(read.querySelector('[data-network="ethereum"]')).toBeTruthy();
    const unread = render(<DialogBalanceLine balance={{ mana: null, network: "polygon" }} testId="unread" />).getByTestId("unread-balance");
    expect(unread).toHaveTextContent(/^My MANA Balance:—$/);
    expect(unread.querySelector('[data-network="polygon"]')).toBeTruthy();
  });

  it("an item's Credits price is the units' total, drawn as the orange coin and read once with its unit", () => {
    const { container } = render(<DialogAsset display={display} priceCredits={250} quantity={3} />);
    expect(screen.getByText("× 3")).toBeTruthy();
    expect(within(container).getByText("750", { selector: "[aria-hidden]" })).toBeTruthy();
    const unit = container.querySelectorAll(".shop-sr");
    expect(unit).toHaveLength(1);
    expect(unit[0]).toHaveTextContent(/^750 Credits$/);
    expect([...container.querySelectorAll("img")].some((img) => COIN.test(img.src))).toBe(true);
  });

  it.each(["ethereum", "polygon"] as const)("an item's MANA price on %s carries that network's mark, the exact figure and its unit", (network) => {
    render(<DialogAsset display={display} priceCredits={0} priceMana={{ network, wei: ((1234n * MANA) / 100n) as ManaWei }} priceTestId="kit-price" />);
    const price = screen.getByTestId("kit-price");
    expect(price).toHaveTextContent(/^12\.34 MANA$/);
    expect(price.querySelectorAll(".shop-sr")).toHaveLength(1);
    expect(price.querySelector(`[data-network="${network}"]`)).toBeTruthy();
  });
});
