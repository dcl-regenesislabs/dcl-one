// @vitest-environment jsdom
import "../../test-setup";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { StrictMode, useState, type ReactNode } from "react";
import { describe, expect, it, vi } from "vitest";

import type { ManaWei } from "@shop/model/money";
import { DialogAsset, DialogHead, DialogShell, useDialog, type DialogBalance } from "./CheckoutDialog";

/** A purchase dialog with one action, which a screen can disable (the network switch while the wallet asks) or remove. */
function Purchase({ action }: { action: "enabled" | "disabled" | "gone" }) {
  const dialog = useDialog(false, () => {});
  return (
    <DialogShell dialog={dialog} label="Buy Item" testId="purchase" busy={false} onClose={() => {}}>
      <button type="button">Cancel</button>
      {action === "gone" ? null : (
        <button type="button" disabled={action === "disabled"}>
          Switch network
        </button>
      )}
    </DialogShell>
  );
}

/** The dialog over a page that has a control of its own, which Tab must never reach while the dialog is open. */
function Page({ action }: { action: "enabled" | "disabled" | "gone" }) {
  return (
    <>
      <button type="button">Page action</button>
      <Purchase action={action} />
    </>
  );
}

describe("the checkout dialog's focus", () => {
  it("a focused control a screen disables hands the focus to the dialog, and Tab goes on to the dialog's own controls", async () => {
    const user = userEvent.setup();
    const { rerender } = render(<Page action="enabled" />);
    const dialog = screen.getByRole("dialog", { name: "Buy Item" });
    act(() => screen.getByRole("button", { name: "Switch network" }).focus());
    // Disabled while the wallet asks: no key reaches it, and nothing says the focus is stuck there.
    rerender(<Page action="disabled" />);
    expect(document.activeElement).toBe(dialog);
    await user.tab();
    expect(screen.getByRole("button", { name: "Cancel" })).toHaveFocus();
  });

  it("Tab and Shift+Tab from the dialog itself go to its first and last controls, never the page's", async () => {
    const user = userEvent.setup();
    render(<Page action="enabled" />);
    const dialog = screen.getByRole("dialog", { name: "Buy Item" });
    expect(document.activeElement).toBe(dialog);
    await user.tab({ shift: true });
    expect(screen.getByRole("button", { name: "Switch network" })).toHaveFocus();
    act(() => dialog.focus());
    await user.tab();
    expect(screen.getByRole("button", { name: "Cancel" })).toHaveFocus();
    expect(screen.getByRole("button", { name: "Page action" })).not.toHaveFocus();
  });

  it("a focused control that a screen removes leaves the focus on the dialog", () => {
    const { rerender } = render(<Page action="enabled" />);
    const dialog = screen.getByRole("dialog", { name: "Buy Item" });
    act(() => screen.getByRole("button", { name: "Switch network" }).focus());
    rerender(<Page action="gone" />);
    expect(document.activeElement).toBe(dialog);
  });

  it("leaves a focus lost in a dialog opened over it to that dialog", () => {
    /** A wallet's dialog over the purchase, whose own control a screen of its own removes. */
    const Above = ({ approve }: { approve: boolean }) => (
      <div role="dialog" aria-modal="true" aria-label="Wallet">
        {approve ? <button type="button">Approve</button> : <p>Approved</p>}
      </div>
    );
    const { rerender } = render(
      <>
        <Page action="enabled" />
        <Above approve />
      </>,
    );
    act(() => screen.getByRole("button", { name: "Approve" }).focus());
    // The purchase's screen changes in the same render: the focus the wallet's dialog lost is not the purchase's to take.
    rerender(
      <>
        <Page action="gone" />
        <Above approve={false} />
      </>,
    );
    expect(document.activeElement).not.toBe(screen.getByRole("dialog", { name: "Buy Item" }));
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
      {open ? <Closing onClose={() => setOpen(false)} /> : null}
    </>
  );
}
function Closing({ onClose }: { onClose(): void }) {
  const dialog = useDialog(false, onClose);
  return (
    <DialogShell dialog={dialog} label="Buy Item" testId="purchase" busy={false} onClose={onClose}>
      <button type="button" onClick={onClose}>
        Cancel
      </button>
    </DialogShell>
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
    expect(document.activeElement).toBe(screen.getByRole("dialog", { name: "Buy Item" }));
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(buy).toHaveFocus();
  });

  it("opened with the page focused (a click that focuses no button, as in Safari), never focuses itself as it goes", () => {
    act(() => (document.activeElement as HTMLElement | null)?.blur());
    expect(document.activeElement).toBe(document.body);
    const { unmount } = render(<Closing onClose={() => {}} />);
    const dialog = screen.getByRole("dialog", { name: "Buy Item" });
    expect(document.activeElement).toBe(dialog);
    // What the dialog hands the focus back to as it goes: read before its own focus could make it the dialog.
    const focused: Element[] = [];
    const focus = HTMLElement.prototype.focus;
    const spy = vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement, options?: FocusOptions) {
      focused.push(this);
      focus.call(this, options);
    });
    try {
      unmount();
    } finally {
      spy.mockRestore();
    }
    expect(focused).not.toContain(dialog);
    expect(document.activeElement).toBe(document.body);
  });
});

/** The kit's head and item, over the page's queries (the item reads its creator's name). */
function Kit({ children }: { children: ReactNode }) {
  return <QueryClientProvider client={new QueryClient()}>{children}</QueryClientProvider>;
}
const head = (balance: DialogBalance) =>
  render(
    <Kit>
      <DialogHead title="Buy Item" balance={balance} busy={false} onClose={() => {}} testId="kit" />
    </Kit>,
  ).getByTestId("kit-balance");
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
    const unread = render(
      <Kit>
        <DialogHead title="Buy Item" balance={{ mana: null, network: "polygon" }} busy={false} onClose={() => {}} testId="unread" />
      </Kit>,
    ).getByTestId("unread-balance");
    expect(unread).toHaveTextContent(/^My MANA Balance:—$/);
    expect(unread.querySelector('[data-network="polygon"]')).toBeTruthy();
  });

  it("an item's Credits price is the units' total, drawn as the orange coin and read once with its unit", () => {
    const { container } = render(
      <Kit>
        <DialogAsset display={display} priceCredits={250} quantity={3} />
      </Kit>,
    );
    expect(screen.getByText("× 3")).toBeTruthy();
    expect(within(container).getByText("750", { selector: "[aria-hidden]" })).toBeTruthy();
    const unit = container.querySelectorAll(".shop-sr");
    expect(unit).toHaveLength(1);
    expect(unit[0]).toHaveTextContent(/^750 Credits$/);
    expect([...container.querySelectorAll("img")].some((img) => COIN.test(img.src))).toBe(true);
  });

  it.each(["ethereum", "polygon"] as const)("an item's MANA price on %s carries that network's mark, the exact figure and its unit", (network) => {
    render(
      <Kit>
        <DialogAsset display={display} priceCredits={0} priceMana={{ network, wei: ((1234n * MANA) / 100n) as ManaWei }} priceTestId="kit-price" />
      </Kit>,
    );
    const price = screen.getByTestId("kit-price");
    expect(price).toHaveTextContent(/^12\.34 MANA$/);
    expect(price.querySelectorAll(".shop-sr")).toHaveLength(1);
    expect(price.querySelector(`[data-network="${network}"]`)).toBeTruthy();
  });
});
