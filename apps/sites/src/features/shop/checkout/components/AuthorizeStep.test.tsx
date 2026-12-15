// @vitest-environment jsdom
import "../../test-setup";
// The approval step waits on the wallet: what follows the grant is the step's callback as it is then, and nothing once the
// step is gone.

import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import AuthorizeStep from "./AuthorizeStep";
import { AuthorizationKind, GrantNotRecordedError, type ShopAuthorization } from "@dcl/one-ui/apps/shop/checkout/lib/authorizations";
import {
  AllowanceUnreadError,
  DirectGrantInFlightError,
  DirectGrantRecordError,
  DirectGrantUnsettledError,
  NetworkFeeError,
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


const ETHEREUM_MARKET = "0x0f11d0d1671519683bd48abf3dbe779e300941cd";

const copy = () => screen.getByTestId("authorize-step").textContent ?? "";
/** The value beside a term of the step's summary, or null when the step shows no such row. */
const row = (term: string) => screen.queryByText(term, { selector: "dt" })?.nextElementSibling?.textContent ?? null;
const confirmations = () => screen.queryByTestId("authorize-step-confirmations")?.textContent ?? null;
const status = () => screen.queryByTestId("authorize-step-status")?.textContent ?? null;
/** The wallet's two steps as the step lists them, or null with none listed. */
const steps = () => {
  const block = screen.queryByTestId("authorize-step-reset");
  // Each step's words, after its numbered indicator.
  return block ? within(block).getAllByRole("listitem").map((li) => li.lastElementChild?.textContent ?? null) : null;
};
/** Which of the steps is in the wallet now (1 or 2), or null. */
const current = () => {
  const items = screen.queryByTestId("authorize-step-reset") ? within(screen.getByTestId("authorize-step-reset")).getAllByRole("listitem") : [];
  const i = items.findIndex((li) => li.getAttribute("aria-current") === "step");
  return i < 0 ? null : i + 1;
};
const resetNote = "Ethereum's MANA can't change an existing approval, so the earlier one is cleared first. Each step is a transaction with its own network fee.";

describe("an Ethereum sale's own approval step", () => {
  const ethereum: ShopAuthorization = { ...auth, chainId: 1 };
  const CAP = 2_040_000_000_000_000_000n;

  it("asks for exactly the most the purchase can take, and says where", () => {
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false }} grant={async () => {}} onAuthorized={() => {}} onCancel={() => {}} />);
    expect(copy()).toContain("Allow this contract to spend up to 2.04 MANA from your wallet, the most this purchase can take.");
    expect(row("Network")).toBe("Ethereum");
    expect(row("Spending limit")).toBe("2.04 MANA");
    expect(confirmations()).toBe("1");
    expect(screen.queryByTestId("authorize-step-pegged")).toBeNull();
    expect(steps()).toBe(null);
  });

  it("names the contract in full, by the name a person reads, linked to the network's explorer in a new tab", () => {
    const { unmount } = render(
      <AuthorizeStep auth={{ ...ethereum, spenderAddress: ETHEREUM_MARKET }} requiredWei={CAP} direct={{ usdPegged: false }} grant={async () => {}} onAuthorized={() => {}} onCancel={() => {}} />,
    );
    // Not its EIP-712 name ("DecentralandMarketplaceEthereum"), which a narrow dialog can only break mid-word.
    const named = screen.getByRole("link", { name: "Decentraland Marketplace (opens in a new tab)" });
    expect(named).toBe(screen.getByTestId("authorize-step-contract"));
    expect(named.getAttribute("href")).toBe(`https://etherscan.io/address/${ETHEREUM_MARKET}`);
    expect(named.getAttribute("target")).toBe("_blank");
    expect(named.getAttribute("rel")?.split(/\s+/).sort()).toEqual(["noopener", "noreferrer"]);
    unmount();
    // A contract the Shop doesn't name: its whole address, never a shortened one.
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false }} grant={async () => {}} onAuthorized={() => {}} onCancel={() => {}} />);
    const bare = screen.getByRole("link", { name: `${auth.spenderAddress} (opens in a new tab)` });
    expect(bare.getAttribute("href")).toBe(`https://etherscan.io/address/${auth.spenderAddress}`);
    expect(bare.getAttribute("target")).toBe("_blank");
    expect(bare.getAttribute("rel")?.split(/\s+/).sort()).toEqual(["noopener", "noreferrer"]);
    expect(copy()).not.toContain("…");
  });

  it("puts MANA's mark before every MANA it names, the error's too, of the approval's own network", async () => {
    const marks = () => screen.getByTestId("authorize-step").querySelectorAll("[data-network]");
    /** Every "MANA" the step's text names, counted text by text (its text run together joins one to the next word). */
    const named = () => {
      const walk = document.createTreeWalker(screen.getByTestId("authorize-step"), NodeFilter.SHOW_TEXT);
      let n = 0;
      while (walk.nextNode()) n += walk.currentNode.textContent?.match(/\bMANA\b/g)?.length ?? 0;
      return n;
    };
    const { unmount } = render(
      <AuthorizeStep
        auth={ethereum}
        requiredWei={CAP}
        direct={{ usdPegged: true, replaces: 240_000_000_000_000_000n }}
        grant={() => Promise.reject(new AllowanceUnreadError())}
        onAuthorized={() => {}}
        onCancel={() => {}}
      />,
    );
    await act(async () => fireEvent.click(screen.getByTestId("authorize-step-action")));
    expect(screen.getByRole("alert").textContent).toBe("We couldn't read your MANA approval, so nothing was sent.");
    // The title, the lead, the limit, both steps, the clearing's note, the margin's and the error's.
    expect(named()).toBe(8);
    expect(marks()).toHaveLength(named());
    for (const mark of marks()) {
      expect(mark.getAttribute("data-network")).toBe("ethereum");
      expect(mark.getAttribute("aria-hidden")).toBe("true");
    }
    unmount();
    render(<AuthorizeStep auth={auth} requiredWei={CAP} grant={async () => {}} onAuthorized={() => {}} onCancel={() => {}} />);
    expect(marks().length).toBeGreaterThan(0);
    expect(marks()).toHaveLength(named());
    for (const mark of marks()) expect(mark.getAttribute("data-network")).toBe("polygon");
  });

  it("says why a price set in US dollars asks for more, by the cap's own percentage", () => {
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: true }} grant={async () => {}} onAuthorized={() => {}} onCancel={() => {}} />);
    expect(screen.getByTestId("authorize-step-pegged").textContent).toBe("Priced in US dollars: the limit includes 3% extra in case MANA's rate moves before the sale.");
  });

  it("keeps the relayed approval's copy off the relay's chain's step", () => {
    render(<AuthorizeStep auth={auth} requiredWei={CAP} grant={async () => {}} onAuthorized={() => {}} onCancel={() => {}} />);
    expect(copy()).toContain("Allow this contract to spend MANA from your wallet for this purchase.");
    expect(row("This purchase")).toBe("2.04 MANA");
    expect(row("Spending limit")).toBe(null);
    expect(row("Network")).toBe("Polygon");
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
    expect(screen.getByRole("alert").textContent).toContain(text);
  });
});

describe("an Ethereum sale's approval that first clears an earlier one", () => {
  const ethereum: ShopAuthorization = { ...auth, chainId: 1 };
  const CAP = 2_040_000_000_000_000_000n;
  const EARLIER = 240_000_000_000_000_000n;
  const button = () => screen.getByTestId("authorize-step-action").textContent;
  const progress = () => screen.queryByTestId("authorize-step-progress")?.textContent ?? null;
  const declined = () => Object.assign(new Error("User rejected the request."), { code: 4001 });
  const afterClearing = "You declined the new approval in your wallet. The earlier one was already cleared, so this contract can't move your MANA now. Nothing was bought.";

  const OTHER = 500_000_000_000_000_000n;

  /**
   * A grant the test walks: each call announces its legs in turn (a later call takes the last list), each prompt held open
   * until `next`; with `reads`, a call first waits for `next` before its first leg, as a grant reading the allowance does.
   * A clearing that mined (its prompt let go) is told as cleared before the next leg, as `grantDirect` tells it; with
   * `checks`, the next leg then waits for `next` too, as its network fee is checked.
   */
  function walkedGrant(calls: { legs: DirectGrantLeg[]; reads?: boolean; checks?: boolean }[] = [{ legs: ["reset", "cap"] }]) {
    let step: (() => void) | null = null;
    let fail: ((e: unknown) => void) | null = null;
    let made = 0;
    const hold = () =>
      new Promise<void>((resolve, reject) => {
        step = resolve;
        fail = reject;
      });
    const grant = vi.fn(async (onLeg?: (leg: DirectGrantLeg) => void, onCleared?: () => void) => {
      const call = calls[Math.min(made++, calls.length - 1)]!;
      if (call.reads) await hold();
      for (const leg of call.legs) {
        onLeg?.(leg);
        await hold();
        if (leg === "reset") {
          onCleared?.();
          if (call.checks) await hold();
        }
      }
    });
    return { grant, next: () => act(async () => step?.()), fail: (e: unknown) => act(async () => fail?.(e)) };
  }
  const click = () => act(async () => fireEvent.click(screen.getByTestId("authorize-step-action")));
  const note = () => screen.queryByTestId("authorize-step-reset")?.querySelector("p")?.textContent ?? null;

  it("lists the wallet's two steps before the first prompt, why, and that each pays its own fee", () => {
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={async () => {}} onAuthorized={() => {}} onCancel={() => {}} />);
    expect(steps()).toEqual(["Clear the earlier approval of 0.24 MANA", "Approve up to 2.04 MANA"]);
    expect(screen.getByRole("list", { name: "In your wallet" })).toBe(screen.getByTestId("authorize-step-reset").querySelector("ol"));
    expect(current()).toBe(null);
    expect(note()).toBe(resetNote);
    // The steps count the prompts: no second count beside them.
    expect(confirmations()).toBe(null);
  });

  it("marks no step as in the wallet while the approval still reads, before the wallet is asked", async () => {
    const { grant, next } = walkedGrant([{ legs: ["reset", "cap"], reads: true }]);
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
    await click();
    // Nothing is in the wallet yet: the button says so, and no step is marked.
    expect(button()).toBe("Checking…");
    expect(current()).toBe(null);
    expect(steps()).toEqual(["Clear the earlier approval of 0.24 MANA", "Approve up to 2.04 MANA"]);
    await next();
    expect(current()).toBe(1);
    expect(button()).toBe("Confirm in your wallet…");
  });

  it("shows the clearing done once it mined, and asks for nothing while the new approval's fee is checked", async () => {
    const { grant, next } = walkedGrant([{ legs: ["reset", "cap"], checks: true }]);
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
    await click();
    expect(current()).toBe(1);
    await next();
    expect(steps()).toEqual(["Earlier approval cleared", "Approve up to 2.04 MANA"]);
    expect(current()).toBe(null);
    expect(button()).toBe("Checking…");
    expect(progress()).toBe(null);
    await next();
    expect(current()).toBe(2);
    expect(button()).toBe("Confirm in your wallet…");
    expect(progress()).toBe("Step 2 of 2: approve up to 2.04 MANA in your wallet.");
  });

  it("after a clearing mined, a new approval whose fee didn't check out: the clearing shown done, the new one not sent, and a retry asks only for it", async () => {
    const onAuthorized = vi.fn();
    const grant = vi.fn(async (onLeg?: (leg: DirectGrantLeg) => void, onCleared?: () => void) => {
      if (grant.mock.calls.length === 1) {
        onLeg?.("reset");
        onCleared?.();
        throw new NetworkFeeError("short", "cap", true, 1);
      }
      onLeg?.("cap");
    });
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={onAuthorized} onCancel={() => {}} />);
    await click();
    expect(steps()).toEqual(["Earlier approval cleared", "Approve up to 2.04 MANA"]);
    expect(current()).toBe(null);
    expect(screen.getByRole("alert").textContent).toBe(
      "Your earlier MANA approval was cleared, but your wallet doesn't hold enough ETH for the new approval's estimated network fee, so the new one wasn't sent.",
    );
    expect(button()).toBe("Approve");
    expect(onAuthorized).not.toHaveBeenCalled();
    await click();
    expect(grant).toHaveBeenCalledTimes(2);
    expect(onAuthorized).toHaveBeenCalledTimes(1);
    // The retry asked for the new approval alone: the clearing stays done.
    expect(steps()?.[0]).toBe("Earlier approval cleared");
    expect(current()).toBe(2);
  });

  it("the clearing's own fee didn't check out: it still has to be cleared first, and nothing was asked of the wallet", async () => {
    const grant = vi.fn(async () => {
      throw new NetworkFeeError("short", "reset", false, 1);
    });
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
    expect(steps()).toBe(null);
    await click();
    expect(steps()).toEqual(["Clear the earlier approval", "Approve up to 2.04 MANA"]);
    expect(current()).toBe(null);
    expect(progress()).toBe(null);
    expect(screen.getByRole("alert").textContent).toBe("Your wallet doesn't hold enough ETH for this approval's estimated network fee, so it wasn't sent.");
  });

  it("lists no steps, and one confirmation, when there's nothing to clear", () => {
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false }} grant={async () => {}} onAuthorized={() => {}} onCancel={() => {}} />);
    expect(confirmations()).toBe("1");
    expect(screen.queryByTestId("authorize-step-reset")).toBeNull();
  });

  it("counts the two prompts as the wallet gets them, and says which is which", async () => {
    const { grant, next } = walkedGrant();
    const authorized = vi.fn();
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={authorized} onCancel={() => {}} />);
    expect(progress()).toBe(null);
    await click();
    expect(progress()).toBe("Step 1 of 2: clear the earlier approval in your wallet.");
    expect(current()).toBe(1);
    expect(steps()).toEqual(["Clear the earlier approval of 0.24 MANAIn your wallet", "Approve up to 2.04 MANA"]);
    expect(button()).toBe("Confirm in your wallet…");
    await next();
    expect(progress()).toBe("Step 2 of 2: approve up to 2.04 MANA in your wallet.");
    expect(current()).toBe(2);
    expect(steps()).toEqual(["Earlier approval cleared", "Approve up to 2.04 MANAIn your wallet"]);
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
      expect(container.ownerDocument.querySelectorAll("[aria-live]")).toHaveLength(1);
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
    await click();
    expect(progress()).toBe(null);
    expect(steps()).toBe(null);
    expect(button()).toBe("Confirm in your wallet…");
  });

  it("lists the steps when the clearing is found only once it runs, naming no amount it didn't read", async () => {
    const { grant } = walkedGrant();
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
    await click();
    expect(steps()).toEqual(["Clear the earlier approval" + "In your wallet", "Approve up to 2.04 MANA"]);
    expect(note()).toBe(resetNote);
    expect(confirmations()).toBe(null);
    expect(progress()).toBe("Step 1 of 2: clear the earlier approval in your wallet.");
  });

  it("says the earlier approval is already gone when the second prompt is declined", async () => {
    const { grant, next, fail } = walkedGrant();
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
    await click();
    await next();
    await fail(declined());
    expect(screen.getByRole("alert").textContent).toBe(afterClearing);
    expect(steps()).toEqual(["Earlier approval cleared", "Approve up to 2.04 MANA"]);
    expect(current()).toBe(null);
    expect(button()).toBe("Approve");
    expect(progress()).toBe(null);
  });

  it("says the earlier approval is already gone when the new one can't be recorded after it, not that nothing was sent", async () => {
    const { grant, next, fail } = walkedGrant();
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
    await click();
    await next();
    await fail(new GrantNotRecordedError());
    expect(screen.getByRole("alert").textContent).toBe(
      "This browser couldn't keep a record of the new approval, so it wasn't sent. The earlier one was already cleared, so this contract can't move your MANA now. Nothing was bought.",
    );
  });

  it("keeps the plain message when an approval can't be recorded before any clearing", async () => {
    const grant = vi.fn(async () => {
      throw new GrantNotRecordedError();
    });
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
    await click();
    expect(screen.getByRole("alert").textContent).toBe("Your browser couldn't keep a record of this approval, so it wasn't sent.");
  });

  it("says a declined clearing as any declined approval, the earlier allowance still standing", async () => {
    const { grant, fail } = walkedGrant();
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
    await click();
    await fail(declined());
    expect(screen.getByRole("alert").textContent).toBe("You declined the approval in your wallet.");
    expect(steps()).toEqual(["Clear the earlier approval of 0.24 MANA", "Approve up to 2.04 MANA"]);
    expect(note()).toBe(resetNote);
  });

  describe("on the same step, once the clearing mined", () => {
    it("says nothing more of the earlier allowance: through the second prompt, after it is declined, and on a retry that asks once", async () => {
      const { grant, next, fail } = walkedGrant([{ legs: ["reset", "cap"] }, { legs: ["cap"], reads: true }]);
      render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
      await click();
      await next();
      // The second prompt of the same two.
      expect(progress()).toBe("Step 2 of 2: approve up to 2.04 MANA in your wallet.");
      expect(steps()).toEqual(["Earlier approval cleared", "Approve up to 2.04 MANAIn your wallet"]);
      expect(note()).toBe(null);
      expect(copy()).not.toContain("0.24 MANA");
      // Declined: only the cap is left.
      await fail(declined());
      expect(screen.getByRole("alert").textContent).toBe(afterClearing);
      expect(steps()).toEqual(["Earlier approval cleared", "Approve up to 2.04 MANA"]);
      expect(note()).toBe(null);
      expect(confirmations()).toBe(null);
      expect(copy()).not.toContain("0.24 MANA");
      expect(progress()).toBe(null);
      // The retry reads first: nothing is in the wallet yet. Then it asks for the cap alone.
      await click();
      expect(progress()).toBe(null);
      expect(current()).toBe(null);
      await next();
      expect(progress()).toBe(null);
      expect(current()).toBe(2);
      expect(steps()).toEqual(["Earlier approval cleared", "Approve up to 2.04 MANAIn your wallet"]);
      expect(copy()).not.toContain("Step");
      expect(grant).toHaveBeenCalledTimes(2);
      // Declined again, the earlier approval is still the one cleared.
      await fail(declined());
      expect(screen.getByRole("alert").textContent).toBe(afterClearing);
    });

    it("lists the two steps again when a later try has to clear once more, without the amount read before", async () => {
      const { grant, next, fail } = walkedGrant([{ legs: ["reset", "cap"] }, { legs: ["reset", "cap"] }]);
      render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
      await click();
      await next();
      await fail(declined());
      await click();
      expect(progress()).toBe("Step 1 of 2: clear the earlier approval in your wallet.");
      expect(steps()).toEqual(["Clear the earlier approval" + "In your wallet", "Approve up to 2.04 MANA"]);
      expect(note()).toBe(resetNote);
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
      expect(steps()).toEqual(["Clear the earlier approval of 0.5 MANA", "Approve up to 2.04 MANA"]);
      expect(note()).toBe(resetNote);
    });
  });

  describe("an approval whose outcome isn't known, holding the next", () => {
    it("held before any prompt, names no earlier allowance and counts no prompts; a later try that clears lists the two steps again", async () => {
      const { grant: walked } = walkedGrant([{ legs: ["reset", "cap"] }]);
      const grant = vi.fn(async (onLeg?: (leg: DirectGrantLeg) => void, onCleared?: () => void) =>
        grant.mock.calls.length > 1 ? walked(onLeg, onCleared) : Promise.reject(new DirectGrantInFlightError("unknown", "cap")),
      );
      render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
      await click();
      expect(screen.getByRole("alert").textContent).toContain("This browser can't tell whether your earlier MANA approval left your wallet, so it won't send another one.");
      expect(steps()).toBe(null);
      expect(confirmations()).toBe(null);
      expect(copy()).not.toContain("0.24 MANA");
      // Settled meanwhile, with an allowance short of the cap again: the next try clears it first.
      await click();
      expect(progress()).toBe("Step 1 of 2: clear the earlier approval in your wallet.");
      expect(steps()).toEqual(["Clear the earlier approval" + "In your wallet", "Approve up to 2.04 MANA"]);
      expect(note()).toBe(resetNote);
    });

    it("tells a held approval while the next try checks it, and says nothing of it once that try answers", async () => {
      let answer: () => void = () => {};
      const grant = vi.fn(async () => {
        if (grant.mock.calls.length === 1) throw new DirectGrantInFlightError("sent", "cap");
        await new Promise<void>((resolve) => (answer = resolve));
      });
      render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
      await click();
      // The error says it; nothing beside it repeats it.
      expect(screen.getByRole("alert").textContent).toContain("was sent, and this browser can't tell yet how it ended");
      expect(status()).toBe(null);
      await click();
      expect(screen.queryByRole("alert")).toBeNull();
      expect(status()).toBe("This browser can't tell yet how an earlier approval ended, so it won't send a new one until it knows.");
      expect(screen.getByTestId("authorize-step-status").getAttribute("role")).toBe("status");
      await act(async () => answer());
    });

    const heldAfterClearing = ["Earlier approval cleared", "Approval of up to 2.04 MANA: outcome unknown"];

    it("after a clearing that mined, a cap of unknown outcome keeps the clearing and leaves whether it was sent to the alert; a retry for the cap alone asks once", async () => {
      const { grant: walked, next, fail } = walkedGrant([{ legs: ["reset", "cap"] }, { legs: ["cap"] }]);
      const grant = vi.fn(async (onLeg?: (leg: DirectGrantLeg) => void, onCleared?: () => void) =>
        grant.mock.calls.length === 2 ? Promise.reject(new DirectGrantInFlightError("sent", "cap")) : walked(onLeg, onCleared),
      );
      render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
      await click();
      await next();
      await fail(new DirectGrantUnsettledError(true, "cap"));
      // Sent: the alert says so; the step claims nothing either way.
      expect(screen.getByRole("alert").textContent).toContain("Your MANA approval was sent but hasn't confirmed yet");
      const held = heldAfterClearing;
      expect(steps()).toEqual(held);
      expect(copy()).not.toContain("0.24 MANA");
      expect(confirmations()).toBe(null);
      // Refused next, still unsettled: the clearing still stands.
      await click();
      expect(screen.getByRole("alert").textContent).toContain("Your earlier MANA approval was sent, and this browser can't tell yet how it ended");
      expect(steps()).toEqual(held);
      // Settled with no allowance left: the cap alone.
      await click();
      expect(progress()).toBe(null);
      expect(steps()).toEqual(["Earlier approval cleared", "Approve up to 2.04 MANAIn your wallet"]);
      expect(note()).toBe(null);
    });

    it("after a clearing that mined, a cap whose wallet reply was lost claims no send, and nor does a retry the cap still holds", async () => {
      const retries = [new DirectGrantInFlightError("prompt", "cap"), new DirectGrantInFlightError("unknown", "cap")];
      const { grant: walked, next, fail } = walkedGrant([{ legs: ["reset", "cap"] }]);
      // Each retry after the first answer is refused as still held; the last one waits, as a check of it does.
      const grant = vi.fn(async (onLeg?: (leg: DirectGrantLeg) => void, onCleared?: () => void) =>
        grant.mock.calls.length === 1 ? walked(onLeg, onCleared) : retries.length ? Promise.reject(retries.shift()) : new Promise<void>(() => {}),
      );
      render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
      await click();
      await next();
      await fail(new DirectGrantUnsettledError(false, "cap"));
      expect(screen.getByRole("alert").textContent).toContain("Your wallet didn't say whether it sent the MANA approval");
      expect(steps()).toEqual(heldAfterClearing);
      expect(copy()).not.toContain("sent, not confirmed");
      // Still in the wallet, then nowhere this browser can place: the step says the same, the alert which it is.
      await click();
      expect(screen.getByRole("alert").textContent).toContain("Your wallet may still be showing an earlier MANA approval");
      expect(steps()).toEqual(heldAfterClearing);
      await click();
      expect(screen.getByRole("alert").textContent).toContain("This browser can't tell whether your earlier MANA approval left your wallet");
      expect(steps()).toEqual(heldAfterClearing);
      expect(copy()).not.toContain("sent, not confirmed");
      // While the next try checks it, the status says only that it isn't known.
      await click();
      expect(screen.queryByRole("alert")).toBeNull();
      expect(status()).toBe("This browser can't tell yet how the new approval ended, so it won't send another one until it knows.");
      expect(steps()).toEqual(heldAfterClearing);
      expect(grant).toHaveBeenCalledTimes(4);
    });
  });

  describe("a clearing this browser holds, checked before the wallet is asked anything", () => {
    const checking = "We first check how your earlier request to clear this approval ended. Your wallet asks for nothing until then.";
    const unknown = "We can't tell yet whether your earlier approval was cleared. If it wasn't, your wallet first asks to clear it, then to approve the new amount.";

    it("beside an allowance that covers the purchase, counts no prompts nor names one to clear, and stays so while it is still held", async () => {
      const authorized = vi.fn();
      const grant = vi.fn(async (_onLeg?: (leg: DirectGrantLeg) => void) => {
        if (grant.mock.calls.length === 1) throw new DirectGrantInFlightError("sent", "reset");
      });
      render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, heldClearing: "covered" }} grant={grant} onAuthorized={authorized} onCancel={() => {}} />);
      expect(status()).toBe(checking);
      expect(copy()).toContain("the most this purchase can take.");
      expect(confirmations()).toBe(null);
      expect(steps()).toBe(null);
      await click();
      expect(screen.getByRole("alert").textContent).toContain("Your request to clear your earlier MANA approval was sent, and this browser can't tell yet how it ended");
      expect(steps()).toBe(null);
      expect(confirmations()).toBe(null);
      // Released, and the allowance it left still covers the purchase: nothing is asked.
      await click();
      expect(authorized).toHaveBeenCalledOnce();
    });

    it("asks once when the clearing mined, and twice when a cancel left a short allowance to clear", async () => {
      const once = walkedGrant([{ legs: ["cap"] }]);
      const view = render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, heldClearing: "covered" }} grant={once.grant} onAuthorized={() => {}} onCancel={() => {}} />);
      await click();
      expect(steps()).toBe(null);
      expect(status()).toBe(null);
      expect(confirmations()).toBe("1");
      view.unmount();

      const twice = walkedGrant([{ legs: ["reset", "cap"] }]);
      render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, heldClearing: "covered" }} grant={twice.grant} onAuthorized={() => {}} onCancel={() => {}} />);
      await click();
      expect(progress()).toBe("Step 1 of 2: clear the earlier approval in your wallet.");
      expect(steps()).toEqual(["Clear the earlier approval" + "In your wallet", "Approve up to 2.04 MANA"]);
      await twice.fail(new DirectGrantUnsettledError(true, "reset"));
      expect(screen.getByRole("alert").textContent).toContain("was sent but hasn't confirmed yet, so no new approval was sent and nothing was bought.");
      expect(steps()).toBe(null);
      // The alert says nothing new is sent: no count of prompts beside it.
      expect(confirmations()).toBe(null);
    });

    it("beside a short allowance, says the clearing isn't known yet and that the wallet may ask twice, naming no amount", () => {
      render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, heldClearing: "short" }} grant={async () => {}} onAuthorized={() => {}} onCancel={() => {}} />);
      expect(status()).toBe(unknown);
      expect(confirmations()).toBe("1 or 2");
      expect(steps()).toBe(null);
      expect(copy()).not.toContain("0.24");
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
    const grant = vi.fn(async (onLeg?: (leg: DirectGrantLeg) => void, onCleared?: () => void) => (grant.mock.calls.length > 1 ? Promise.reject(errors.shift()) : walked(onLeg, onCleared)));
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
    await click();
    await fail(new DirectGrantUnsettledError(true, "reset"));
    expect(steps()).toBe(null);
    expect(confirmations()).toBe(null);
    expect(copy()).not.toContain("0.24 MANA");
    expect(copy()).not.toContain("cleared");
    // Refused next, before any prompt: still not known.
    await click();
    expect(screen.getByRole("alert").textContent).toContain("Your request to clear your earlier MANA approval was sent, and this browser can't tell yet how it ended");
    expect(confirmations()).toBe(null);
  });

  it.each([
    { name: "was lost", first: () => new DirectGrantUnsettledError(false, "reset"), said: "Your wallet didn't say whether it sent your request to clear your earlier MANA approval, so no new approval was sent" },
    { name: "says it was sent, not yet confirmed", first: () => new DirectGrantUnsettledError(true, "reset"), said: "was sent but hasn't confirmed yet, so no new approval was sent and nothing was bought." },
  ])("after a clearing whose wallet reply $name, counts no prompts beside the alert, nor on retries the clearing still holds", async ({ first, said }) => {
    const retries: [DirectGrantInFlightError, string][] = [
      [new DirectGrantInFlightError("prompt", "reset"), "showing your request to clear your earlier MANA approval, and this browser can't tell how it ends, so it won't send a new approval."],
      [new DirectGrantInFlightError("unknown", "reset"), "so it won't send a new approval. If it went through, your approval is now zero."],
      [new DirectGrantInFlightError("sent", "reset"), "Your request to clear your earlier MANA approval was sent, and this browser can't tell yet how it ended"],
    ];
    const { grant: walked, fail } = walkedGrant([{ legs: ["reset"] }]);
    let retry = 0;
    const grant = vi.fn(async (onLeg?: (leg: DirectGrantLeg) => void, onCleared?: () => void) =>
      grant.mock.calls.length > 1 ? Promise.reject(retries[retry++]![0]) : walked(onLeg, onCleared),
    );
    render(<AuthorizeStep auth={ethereum} requiredWei={CAP} direct={{ usdPegged: false, replaces: EARLIER }} grant={grant} onAuthorized={() => {}} onCancel={() => {}} />);
    await click();
    await fail(first());
    expect(screen.getByRole("alert").textContent).toContain(said);
    expect(confirmations()).toBe(null);
    expect(row("Wallet confirmations")).toBe(null);
    // Same step, each retry refused while the clearing is held: the alert says which, and still no count beside it.
    for (const [, again] of retries) {
      await click();
      expect(screen.getByRole("alert").textContent).toContain(again);
      expect(confirmations()).toBe(null);
    }
    expect(grant).toHaveBeenCalledTimes(1 + retries.length);
  });
});
