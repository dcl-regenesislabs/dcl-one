// @vitest-environment jsdom
import "../../test-setup";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { CARD_READ_BOUND_MS } from "@shop/credits/credits";
import { reviewAttempt } from "@shop/model/review";
import { createDemo, DemoShell } from "../demo";
import { NoFundsBody } from "./CheckoutDialog";

afterEach(cleanup);

/** The no-funds body over a balance read that answers only when `land` is called, with that card switch. */
function renderPending() {
  let land!: (card: "open" | "paused") => void;
  const card = new Promise<"open" | "paused">((resolve) => (land = resolve));
  const demo = createDemo({
    session: "web3",
    handlers: {
      userCredits: async () => ({
        credits: [],
        totalCredits: 0,
        totals: { expiring: 0, nonExpiring: 0 },
        usd: { balanceCents: 30, credits: 3 },
        cardPurchases: await card,
      }),
    },
  });
  const review = reviewAttempt();
  render(
    <DemoShell demo={demo}>
      <NoFundsBody
        testId="nofunds"
        shortfall={57}
        units={1}
        items={null}
        review={() => review}
        onLeave={() => null}
        onFailed={() => {}}
        onCancel={() => {}}
        onCheckout={() => {}}
      />
    </DemoShell>,
  );
  return { demo, land };
}

describe("the no-funds body while the card switch is still being read", () => {
  it("disables Buy while the switch is pending, so a press creates no order, and takes the packs away once it reads paused", async () => {
    const { demo, land } = renderPending();
    await waitFor(() => expect(screen.getAllByTestId("credit-pack").length).toBeGreaterThan(0));
    const buy = screen.getByTestId("nofunds-topup");
    expect(buy).toBeDisabled();
    fireEvent.click(buy);
    await act(async () => land("paused"));
    await waitFor(() => expect(screen.queryByTestId("nofunds-topup")).toBeNull());
    expect(screen.getByTestId("nofunds-card-closed")).toHaveAttribute("data-card", "paused");
    expect(screen.queryAllByTestId("credit-pack")).toHaveLength(0);
    expect(demo.shop.log.some((r) => r.name === "createPackOrder")).toBe(false);
  });

  it("lets a pack be bought once the switch reads open", async () => {
    const { land } = renderPending();
    await waitFor(() => expect(screen.getByTestId("nofunds-topup")).toBeDisabled());
    await act(async () => land("open"));
    await waitFor(() => expect(screen.getByTestId("nofunds-topup")).toBeEnabled());
  });

  it("lets Buy through once a read that has not answered passes the bound, and takes it away if it answers paused", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true, toFake: ["setTimeout", "clearTimeout"] });
    try {
      const { land } = renderPending();
      await waitFor(() => expect(screen.getByTestId("nofunds-topup")).toBeDisabled());
      await act(() => vi.advanceTimersByTimeAsync(CARD_READ_BOUND_MS));
      await waitFor(() => expect(screen.getByTestId("nofunds-topup")).toBeEnabled());
      await act(async () => land("paused"));
      await waitFor(() => expect(screen.queryByTestId("nofunds-topup")).toBeNull());
      expect(screen.getByTestId("nofunds-card-closed")).toHaveAttribute("data-card", "paused");
    } finally {
      vi.useRealTimers();
    }
  });
});
