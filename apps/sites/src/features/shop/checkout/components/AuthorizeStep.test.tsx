// @vitest-environment jsdom
import "../../test-setup";
// The approval step waits on the wallet: what follows the grant is the step's callback as it is then, and nothing once the
// step is gone.

import { act, fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import AuthorizeStep from "./AuthorizeStep";
import {
  AllowanceUnreadError,
  AuthorizationKind,
  DirectGrantInFlightError,
  DirectGrantRecordError,
  DirectGrantUnsettledError,
  type ShopAuthorization,
} from "@dcl/one-ui/apps/shop/checkout/lib/authorizations";
import { TxRevertedError } from "@dcl/one-ui/apps/shop/checkout/chain/wallet";

const auth: ShopAuthorization = {
  kind: AuthorizationKind.Allowance,
  contractAddress: "0x0000000000000000000000000000000000000a11",
  spenderAddress: "0x0000000000000000000000000000000000000b22",
  chainId: 137,
};

/** A grant the test answers: the wallet's prompt, held open. */
function heldGrant() {
  let answer: () => void = () => {};
  const grant = vi.fn(() => new Promise<void>((resolve) => (answer = resolve)));
  return { grant, answer: () => act(async () => answer()) };
}

describe("the approval step", () => {
  it("calls the callback it has once the wallet answers, not the one the click saw", async () => {
    const { grant, answer } = heldGrant();
    const before = vi.fn();
    const after = vi.fn();
    const view = render(<AuthorizeStep auth={auth} grant={grant} onAuthorized={before} onCancel={() => {}} />);
    await act(async () => fireEvent.click(screen.getByTestId("authorize-step-action")));
    view.rerender(<AuthorizeStep auth={auth} grant={grant} onAuthorized={after} onCancel={() => {}} />);
    await answer();
    expect(before).not.toHaveBeenCalled();
    expect(after).toHaveBeenCalledTimes(1);
  });

  it("gone while the wallet asked, it calls nothing", async () => {
    const { grant, answer } = heldGrant();
    const authorized = vi.fn();
    const view = render(<AuthorizeStep auth={auth} grant={grant} onAuthorized={authorized} onCancel={() => {}} />);
    await act(async () => fireEvent.click(screen.getByTestId("authorize-step-action")));
    view.unmount();
    await answer();
    expect(authorized).not.toHaveBeenCalled();
  });
});

describe("an Ethereum sale's own approval step", () => {
  const ethereum: ShopAuthorization = { ...auth, chainId: 1 };
  const CAP = 2_040_000_000_000_000_000n;
  const copy = () => screen.getByTestId("authorize-step").textContent ?? "";

  it("asks for exactly the most the purchase can take", () => {
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false }} grant={async () => {}} onAuthorized={() => {}} onCancel={() => {}} />);
    expect(copy()).toContain("move up to 2.04 MANA from your wallet, the most this purchase can take");
    expect(screen.queryByTestId("authorize-step-pegged")).toBeNull();
  });

  it("says why a price set in US dollars asks for 2% more", () => {
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: true }} grant={async () => {}} onAuthorized={() => {}} onCancel={() => {}} />);
    expect(screen.getByTestId("authorize-step-pegged").textContent).toContain("the approval allows 2% more");
  });

  it("keeps the relayed approval's copy off the relay's chain's step", () => {
    render(<AuthorizeStep auth={auth} requiredWei={CAP} grant={async () => {}} onAuthorized={() => {}} onCancel={() => {}} />);
    expect(copy()).toContain("(this purchase needs 2.04 MANA)");
    expect(copy()).not.toContain("up to");
  });

  it("tells the first failure whose outcome isn't known, then what the next check found", async () => {
    const errors = [new DirectGrantUnsettledError(false), new DirectGrantInFlightError("prompt")];
    const grant = vi.fn(() => Promise.reject(errors.shift()));
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
    await act(async () => fireEvent.click(screen.getByTestId("authorize-step-action")));
    expect(screen.getByRole("alert").textContent).toBe(
      "Your wallet didn't say whether it sent the MANA approval, so nothing was bought. It may still go through: check your wallet before trying again.",
    );
    await act(async () => fireEvent.click(screen.getByTestId("authorize-step-action")));
    expect(screen.getByRole("alert").textContent).toBe(
      "Your wallet may still be handling an earlier MANA approval. Answer it there, then try again: no second approval goes out until then.",
    );
    expect(grant).toHaveBeenCalledTimes(2);
  });

  it.each([
    { name: "an approval still in the wallet", error: new DirectGrantInFlightError("prompt"), text: "no second approval goes out until then" },
    { name: "a sent one still confirming", error: new DirectGrantInFlightError("sent"), text: "still confirming. Try again once it lands" },
    { name: "one nothing here can place", error: new DirectGrantInFlightError("unknown"), text: "We can't tell whether your earlier MANA approval left your wallet" },
    { name: "an allowance it couldn't read", error: new AllowanceUnreadError(), text: "We couldn't read your MANA approval, so nothing was sent." },
    { name: "a record it couldn't read", error: new DirectGrantRecordError(), text: "record of an earlier MANA approval, so nothing was sent." },
    { name: "a send whose answer was lost", error: new DirectGrantUnsettledError(false), text: "Your wallet didn't say whether it sent the MANA approval, so nothing was bought. It may still go through" },
    { name: "a sent one with no receipt yet", error: new DirectGrantUnsettledError(true), text: "Your MANA approval was sent but hasn't confirmed yet, so nothing was bought. It may still go through" },
    { name: "a turn-down in the wallet", error: Object.assign(new Error("User rejected the request."), { code: 4001 }), text: "You declined the approval in your wallet." },
    { name: "a confirmed revert", error: new TxRevertedError({ transactionHash: "0x01", status: "reverted", blockNumber: 1n }), text: "The approval didn't go through. Try again." },
  ])("tells $name as it is", async ({ error, text }) => {
    render(
      <AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false }} grant={() => Promise.reject(error)} onAuthorized={() => {}} onCancel={() => {}} />,
    );
    await act(async () => fireEvent.click(screen.getByTestId("authorize-step-action")));
    expect(copy()).toContain(text);
  });
});
