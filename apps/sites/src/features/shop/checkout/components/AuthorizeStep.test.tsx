// @vitest-environment jsdom
import "../../test-setup";
// The approval step waits on the wallet: what follows the grant is the step's callback as it is then, and nothing once the
// step is gone.

import { act, fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import AuthorizeStep from "./AuthorizeStep";
import { AuthorizationKind, GrantNotRecordedError, type ShopAuthorization } from "@dcl/one-ui/apps/shop/checkout/lib/authorizations";
import {
  AllowanceUnreadError,
  DirectGrantInFlightError,
  DirectGrantRecordError,
  DirectGrantUnsettledError,
  type DirectGrantLeg,
} from "@dcl/one-ui/apps/shop/checkout/lib/directGrant";
import { RefusedBeforeWallet, TxRevertedError } from "@dcl/one-ui/apps/shop/checkout/chain/wallet";

// The step's percentage is the cap's own (`USD_PEGGED_ALLOWANCE_BUFFER_PCT`), whatever it is set to.
vi.mock("@shop/checkout/lib/allowance", async (original) => ({ ...(await original<object>()), USD_PEGGED_ALLOWANCE_BUFFER_PCT: 3n }));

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

  it("says why a price set in US dollars asks for more, by the cap's own percentage", () => {
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: true }} grant={async () => {}} onAuthorized={() => {}} onCancel={() => {}} />);
    expect(screen.getByTestId("authorize-step-pegged").textContent).toContain("the approval allows 3% more");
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
      "Your wallet may still be showing an earlier MANA approval, and this browser can't tell how it ends, so it won't send another one. If you confirm it there, you can buy while it covers the price.",
    );
    expect(grant).toHaveBeenCalledTimes(2);
  });

  it.each([
    { name: "an approval still in the wallet", error: new DirectGrantInFlightError("prompt"), text: "so it won't send another one. If you confirm it there, you can buy while it covers the price." },
    { name: "a sent one still confirming", error: new DirectGrantInFlightError("sent"), text: "was sent, and this browser can't tell yet how it ended, so it won't send another one." },
    { name: "one nothing here can place", error: new DirectGrantInFlightError("unknown"), text: "This browser can't tell whether your earlier MANA approval left your wallet" },
    { name: "a clearing still in the wallet", error: new DirectGrantInFlightError("prompt", "reset"), text: "showing your request to clear your earlier MANA approval, and this browser can't tell how it ends, so it won't send a new approval. If you confirm it there, your approval becomes zero." },
    { name: "a sent clearing still confirming", error: new DirectGrantInFlightError("sent", "reset"), text: "Your request to clear your earlier MANA approval was sent, and this browser can't tell yet how it ended" },
    { name: "a clearing nothing here can place", error: new DirectGrantInFlightError("unknown", "reset"), text: "so it won't send a new approval. If it went through, your approval is now zero." },
    { name: "a clearing whose answer was lost", error: new DirectGrantUnsettledError(false, "reset"), text: "Your wallet didn't say whether it sent your request to clear your earlier MANA approval, so no new approval was sent" },
    { name: "a sent clearing with no receipt yet", error: new DirectGrantUnsettledError(true, "reset"), text: "was sent but hasn't confirmed yet, so no new approval was sent and nothing was bought." },
    { name: "an allowance it couldn't read", error: new AllowanceUnreadError(), text: "We couldn't read your MANA approval, so nothing was sent." },
    { name: "storage it couldn't read", error: new DirectGrantRecordError("storage"), text: "This browser couldn't read this site's storage, where it keeps track of your earlier MANA approvals, so no new approval was sent. Check that your browser lets this site store data, then try again." },
    { name: "a record it couldn't read", error: new DirectGrantRecordError("malformed"), text: "This browser's record of an earlier MANA approval couldn't be read, so no new approval was sent." },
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

describe("an Ethereum sale's approval that first clears an earlier one", () => {
  const ethereum: ShopAuthorization = { ...auth, chainId: 1 };
  const CAP = 2_040_000_000_000_000_000n;
  const EARLIER = 240_000_000_000_000_000n;
  const copy = () => screen.getByTestId("authorize-step").textContent ?? "";
  const button = () => screen.getByTestId("authorize-step-action").textContent;
  const progress = () => screen.queryByTestId("authorize-step-progress")?.textContent ?? null;
  const declined = () => Object.assign(new Error("User rejected the request."), { code: 4001 });

  const OTHER = 500_000_000_000_000_000n;

  /**
   * A grant the test walks: each call announces its legs in turn (a later call takes the last list), each prompt held open
   * until `next`; with `reads`, a call first waits for `next` before its first leg, as a grant reading the allowance does.
   */
  function walkedGrant(calls: { legs: DirectGrantLeg[]; reads?: boolean }[] = [{ legs: ["reset", "cap"] }]) {
    let step: (() => void) | null = null;
    let fail: ((e: unknown) => void) | null = null;
    let made = 0;
    const hold = () =>
      new Promise<void>((resolve, reject) => {
        step = resolve;
        fail = reject;
      });
    const grant = vi.fn(async (onLeg?: (leg: DirectGrantLeg) => void) => {
      const call = calls[Math.min(made++, calls.length - 1)]!;
      if (call.reads) await hold();
      for (const leg of call.legs) {
        onLeg?.(leg);
        await hold();
      }
    });
    return { grant, next: () => act(async () => step?.()), fail: (e: unknown) => act(async () => fail?.(e)) };
  }
  const click = () => act(async () => fireEvent.click(screen.getByTestId("authorize-step-action")));
  const note = () => screen.queryByTestId("authorize-step-reset")?.textContent ?? null;

  it("says before the first prompt that the wallet asks twice, why, and that each pays its own fee", () => {
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={async () => {}} onAuthorized={() => {}} onCancel={() => {}} />);
    expect(copy()).toContain("the most this purchase can take. Your wallet asks you to confirm twice.");
    const note = screen.getByTestId("authorize-step-reset").textContent;
    expect(note).toContain("move 0.24 MANA, and Ethereum's MANA can't change one approval amount into another.");
    expect(note).toContain("first asks to clear the earlier approval, then to approve the new amount: two transactions, each with its own network fee.");
  });

  it("says once, and no clearing, when there's nothing to clear", () => {
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false }} grant={async () => {}} onAuthorized={() => {}} onCancel={() => {}} />);
    expect(copy()).toContain("Your wallet asks you to confirm it once.");
    expect(screen.queryByTestId("authorize-step-reset")).toBeNull();
  });

  it("counts the two prompts as the wallet gets them, and says which is which", async () => {
    const { grant, next } = walkedGrant();
    const authorized = vi.fn();
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={authorized} onCancel={() => {}} />);
    expect(progress()).toBe(null);
    await act(async () => fireEvent.click(screen.getByTestId("authorize-step-action")));
    expect(progress()).toBe("Step 1 of 2: clear the earlier approval in your wallet.");
    expect(button()).toBe("Confirm in your wallet…");
    await next();
    expect(progress()).toBe("Step 2 of 2: approve up to 2.04 MANA in your wallet.");
    await next();
    expect(authorized).toHaveBeenCalledTimes(1);
  });

  it("keeps one live region for the progress alone: there and empty before the first prompt, the same through both steps and a retry", async () => {
    const { grant, next, fail } = walkedGrant();
    const { container } = render(
      <AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />,
    );
    const live = screen.getByTestId("authorize-step-live");
    const same = () => {
      expect(screen.getByTestId("authorize-step-live")).toBe(live);
      expect(container.querySelectorAll("[aria-live]")).toHaveLength(1);
    };
    expect(live.getAttribute("aria-live")).toBe("polite");
    expect(live.textContent).toBe("");
    expect(live.parentElement!.textContent).toContain("You can revoke it any time from the Shop settings.");
    await click();
    same();
    expect(live.textContent).toBe("Step 1 of 2: clear the earlier approval in your wallet.");
    expect(screen.getByTestId("authorize-step-progress").hasAttribute("aria-live")).toBe(false);
    await next();
    same();
    expect(live.textContent).toBe("Step 2 of 2: approve up to 2.04 MANA in your wallet.");
    await fail(declined());
    same();
    expect(live.textContent).toBe("");
    // A retry: the two prompts again, in the same region.
    await click();
    same();
    expect(live.textContent).toBe("Step 1 of 2: clear the earlier approval in your wallet.");
    await next();
    same();
    expect(live.textContent).toBe("Step 2 of 2: approve up to 2.04 MANA in your wallet.");
  });

  it("counts nothing for a single prompt", async () => {
    const grant = vi.fn((onLeg?: (leg: DirectGrantLeg) => void) => {
      onLeg?.("cap");
      return new Promise<void>(() => {});
    });
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
    await act(async () => fireEvent.click(screen.getByTestId("authorize-step-action")));
    expect(progress()).toBe(null);
    expect(button()).toBe("Confirm in your wallet…");
  });

  it("says so when the clearing is found only once it runs", async () => {
    const { grant } = walkedGrant();
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
    await act(async () => fireEvent.click(screen.getByTestId("authorize-step-action")));
    expect(screen.getByTestId("authorize-step-reset").textContent).toContain("Ethereum's MANA can't change one approval amount into another. So your wallet first asks");
    expect(progress()).toBe("Step 1 of 2: clear the earlier approval in your wallet.");
  });

  it("says the earlier approval is already gone when the second prompt is declined", async () => {
    const { grant, next, fail } = walkedGrant();
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
    await act(async () => fireEvent.click(screen.getByTestId("authorize-step-action")));
    await next();
    await fail(declined());
    expect(screen.getByRole("alert").textContent).toBe(
      "You declined the new approval in your wallet. The earlier one was already cleared, so 0x0000…0b22 can't move your MANA now. Nothing was bought.",
    );
    expect(button()).toBe("Approve");
    expect(progress()).toBe(null);
  });

  it("says the earlier approval is already gone when the new one can't be recorded after it, not that nothing was sent", async () => {
    const { grant, next, fail } = walkedGrant();
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
    await act(async () => fireEvent.click(screen.getByTestId("authorize-step-action")));
    await next();
    await fail(new GrantNotRecordedError());
    expect(screen.getByRole("alert").textContent).toBe(
      "This browser couldn't keep a record of the new approval, so it wasn't sent. The earlier one was already cleared, so 0x0000…0b22 can't move your MANA now. Nothing was bought.",
    );
  });

  it("keeps the plain message when an approval can't be recorded before any clearing", async () => {
    const grant = vi.fn(async () => {
      throw new GrantNotRecordedError();
    });
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
    await act(async () => fireEvent.click(screen.getByTestId("authorize-step-action")));
    expect(screen.getByRole("alert").textContent).toBe("Your browser couldn't keep a record of this approval, so it wasn't sent.");
  });

  it("says a declined clearing as any declined approval, the earlier allowance still standing", async () => {
    const { grant, fail } = walkedGrant();
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
    await act(async () => fireEvent.click(screen.getByTestId("authorize-step-action")));
    await fail(declined());
    expect(screen.getByRole("alert").textContent).toBe("You declined the approval in your wallet.");
    expect(copy()).toContain("Your wallet asks you to confirm twice.");
    expect(note()).toContain("It already lets 0x0000…0b22 move 0.24 MANA");
  });

  describe("on the same step, once the clearing mined", () => {
    it("says nothing more of the earlier allowance: through the second prompt, after it is declined, and on a retry that asks once", async () => {
      const { grant, next, fail } = walkedGrant([{ legs: ["reset", "cap"] }, { legs: ["cap"], reads: true }]);
      render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
      await click();
      await next();
      // The second prompt of the same two.
      expect(progress()).toBe("Step 2 of 2: approve up to 2.04 MANA in your wallet.");
      expect(copy()).toContain("Your wallet asks you to confirm twice.");
      expect(note()).toBe(
        "Your earlier approval is cleared. Your wallet now asks to approve the new amount, the second of the two transactions, with its own network fee.",
      );
      expect(copy()).not.toContain("0.24 MANA");
      // Declined: only the cap is left.
      await fail(declined());
      expect(screen.getByRole("alert").textContent).toBe(
        "You declined the new approval in your wallet. The earlier one was already cleared, so 0x0000…0b22 can't move your MANA now. Nothing was bought.",
      );
      expect(note()).toBe("Your earlier approval is cleared, so only the new amount is left to approve: one transaction, with its own network fee.");
      expect(copy()).toContain("Your wallet asks you to confirm it once.");
      expect(copy()).not.toContain("0.24 MANA");
      expect(copy()).not.toContain("two transactions");
      expect(progress()).toBe(null);
      // The retry reads first, then asks for the cap alone.
      await click();
      expect(progress()).toBe(null);
      await next();
      expect(progress()).toBe(null);
      expect(copy()).toContain("Your wallet asks you to confirm it once.");
      expect(copy()).not.toContain("twice");
      expect(copy()).not.toContain("two transactions");
      expect(copy()).not.toContain("Step");
      expect(note()).toBe("Your earlier approval is cleared, so only the new amount is left to approve: one transaction, with its own network fee.");
      expect(grant).toHaveBeenCalledTimes(2);
      // Declined again, the earlier approval is still the one cleared.
      await fail(declined());
      expect(screen.getByRole("alert").textContent).toBe(
        "You declined the new approval in your wallet. The earlier one was already cleared, so 0x0000…0b22 can't move your MANA now. Nothing was bought.",
      );
    });

    it("explains two prompts again when a later try has to clear once more, without the amount read before", async () => {
      const { grant, next, fail } = walkedGrant([{ legs: ["reset", "cap"] }, { legs: ["reset", "cap"] }]);
      render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
      await click();
      await next();
      await fail(declined());
      await click();
      expect(progress()).toBe("Step 1 of 2: clear the earlier approval in your wallet.");
      expect(copy()).toContain("Your wallet asks you to confirm twice.");
      expect(note()).toBe(
        "Ethereum's MANA can't change one approval amount into another. So your wallet first asks to clear the earlier approval, then to approve the new amount: two transactions, each with its own network fee.",
      );
    });

    it("starts again from another approval's own allowance", async () => {
      const { grant, next, fail } = walkedGrant();
      const { rerender } = render(
        <AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />,
      );
      await click();
      await next();
      await fail(declined());
      rerender(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: OTHER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
      expect(note()).toContain("It already lets 0x0000…0b22 move 0.5 MANA");
      expect(copy()).toContain("Your wallet asks you to confirm twice.");
    });
  });

  describe("an approval whose outcome isn't known, holding the next", () => {
    const heldNote = "This browser can't tell yet how an earlier MANA approval ended, so it won't send a new one until it knows.";
    const heldClearedNote =
      "Your earlier approval is cleared, but this browser can't tell yet how the new approval ended, so it won't send another one until it knows.";

    it("held before any prompt, names no earlier allowance and counts no prompts; a later try that clears explains two again", async () => {
      const { grant: walked } = walkedGrant([{ legs: ["reset", "cap"] }]);
      const grant = vi.fn(async (onLeg?: (leg: DirectGrantLeg) => void) =>
        grant.mock.calls.length > 1 ? walked(onLeg) : Promise.reject(new DirectGrantInFlightError("unknown", "cap")),
      );
      render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
      await click();
      expect(screen.getByRole("alert").textContent).toContain("This browser can't tell whether your earlier MANA approval left your wallet, so it won't send another one.");
      expect(note()).toBe(heldNote);
      expect(copy()).not.toContain("0.24 MANA");
      expect(copy()).not.toContain("twice");
      expect(copy()).not.toContain("two transactions");
      expect(copy()).not.toContain("confirm it once");
      // Settled meanwhile, with an allowance short of the cap again: the next try clears it first.
      await click();
      expect(progress()).toBe("Step 1 of 2: clear the earlier approval in your wallet.");
      expect(copy()).toContain("Your wallet asks you to confirm twice.");
      expect(note()).toBe(
        "Ethereum's MANA can't change one approval amount into another. So your wallet first asks to clear the earlier approval, then to approve the new amount: two transactions, each with its own network fee.",
      );
    });

    it("after a clearing that mined, a cap of unknown outcome keeps the clearing and says nothing is left to approve; a retry for the cap alone asks once", async () => {
      const { grant: walked, next, fail } = walkedGrant([{ legs: ["reset", "cap"] }, { legs: ["cap"] }]);
      const grant = vi.fn(async (onLeg?: (leg: DirectGrantLeg) => void) =>
        grant.mock.calls.length === 2 ? Promise.reject(new DirectGrantInFlightError("sent", "cap")) : walked(onLeg),
      );
      render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
      await click();
      await next();
      await fail(new DirectGrantUnsettledError(true, "cap"));
      expect(screen.getByRole("alert").textContent).toContain("Your MANA approval was sent but hasn't confirmed yet");
      expect(note()).toBe(heldClearedNote);
      expect(copy()).not.toContain("only the new amount is left");
      expect(copy()).not.toContain("0.24 MANA");
      expect(copy()).not.toContain("twice");
      expect(copy()).not.toContain("confirm it once");
      // Refused next, still unsettled: the clearing still stands.
      await click();
      expect(screen.getByRole("alert").textContent).toContain("Your earlier MANA approval was sent, and this browser can't tell yet how it ended");
      expect(note()).toBe(heldClearedNote);
      // Settled with no allowance left: the cap alone.
      await click();
      expect(progress()).toBe(null);
      expect(note()).toBe("Your earlier approval is cleared, so only the new amount is left to approve: one transaction, with its own network fee.");
      expect(copy()).toContain("Your wallet asks you to confirm it once.");
    });
  });

  describe("a clearing this browser holds, checked before the wallet is asked anything", () => {
    const checking =
      "Your earlier request to clear your MANA approval hasn't been confirmed yet, so this browser checks how it ended before your wallet asks you for anything.";
    const unknown =
      "This browser can't tell yet whether your earlier approval was cleared. If it wasn't, your wallet first asks to clear it, then to approve the new amount: two transactions, each with its own network fee.";

    it("beside an allowance that covers the purchase, counts no prompts nor names one to clear, and stays so while it is still held", async () => {
      const authorized = vi.fn();
      const grant = vi.fn(async (_onLeg?: (leg: DirectGrantLeg) => void) => {
        if (grant.mock.calls.length === 1) throw new DirectGrantInFlightError("sent", "reset");
      });
      render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, heldClearing: "covered" }} grant={grant} onAuthorized={authorized} onCancel={() => {}} />);
      expect(note()).toBe(checking);
      expect(copy()).toContain("the most this purchase can take.");
      for (const absent of ["twice", "confirm it once", "two transactions", "It already lets"]) expect(copy()).not.toContain(absent);
      await click();
      expect(screen.getByRole("alert").textContent).toContain("Your request to clear your earlier MANA approval was sent, and this browser can't tell yet how it ended");
      expect(note()).toBe(checking);
      expect(copy()).not.toContain("twice");
      // Released, and the allowance it left still covers the purchase: nothing is asked.
      await click();
      expect(authorized).toHaveBeenCalledOnce();
    });

    it("asks once when the clearing mined, and twice when a cancel left a short allowance to clear", async () => {
      const once = walkedGrant([{ legs: ["cap"] }]);
      const view = render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, heldClearing: "covered" }} grant={once.grant} onAuthorized={() => {}} onCancel={() => {}} />);
      await click();
      expect(note()).toBe(null);
      expect(copy()).toContain("Your wallet asks you to confirm it once.");
      view.unmount();

      const twice = walkedGrant([{ legs: ["reset", "cap"] }]);
      render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, heldClearing: "covered" }} grant={twice.grant} onAuthorized={() => {}} onCancel={() => {}} />);
      await click();
      expect(progress()).toBe("Step 1 of 2: clear the earlier approval in your wallet.");
      expect(copy()).toContain("Your wallet asks you to confirm twice.");
      await twice.fail(new DirectGrantUnsettledError(true, "reset"));
      expect(note()).toBe(unknown);
    });

    it("beside a short allowance, says the clearing isn't known yet and that the wallet may ask twice, naming no amount", () => {
      render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, heldClearing: "short" }} grant={async () => {}} onAuthorized={() => {}} onCancel={() => {}} />);
      expect(note()).toBe(unknown);
      expect(copy()).toContain("Your wallet may ask you to confirm twice.");
      expect(copy()).not.toContain("It already lets");
    });
  });

  it("tells a refusal by the page's own guard in its own words, not as the buyer's turn-down", async () => {
    const { grant, next, fail } = walkedGrant();
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
    await click();
    await next();
    await fail(new RefusedBeforeWallet("The request was cancelled: your sign-in changed."));
    expect(screen.getByRole("alert").textContent).toBe("The request was cancelled: your sign-in changed.");
  });

  it("keeps a clearing whose outcome isn't known apart from one that mined", async () => {
    const errors = [new DirectGrantInFlightError("sent", "reset")];
    const { grant: walked, fail } = walkedGrant([{ legs: ["reset"] }]);
    const grant = vi.fn(async (onLeg?: (leg: DirectGrantLeg) => void) => (grant.mock.calls.length > 1 ? Promise.reject(errors.shift()) : walked(onLeg)));
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
    await click();
    await fail(new DirectGrantUnsettledError(true, "reset"));
    const unknown =
      "This browser can't tell yet whether your earlier approval was cleared. If it wasn't, your wallet first asks to clear it, then to approve the new amount: two transactions, each with its own network fee.";
    expect(note()).toBe(unknown);
    expect(copy()).toContain("Your wallet may ask you to confirm twice.");
    expect(copy()).not.toContain("0.24 MANA");
    expect(copy()).not.toContain("is cleared");
    // Refused next, before any prompt: still not known.
    await click();
    expect(screen.getByRole("alert").textContent).toContain("Your request to clear your earlier MANA approval was sent, and this browser can't tell yet how it ended");
    expect(note()).toBe(unknown);
  });
});
