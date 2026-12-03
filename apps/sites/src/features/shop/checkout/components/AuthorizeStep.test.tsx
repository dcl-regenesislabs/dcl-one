// @vitest-environment jsdom
import "../../test-setup";
// The approval step waits on the wallet: what follows the grant is the step's callback as it is then, and nothing once the
// step is gone.

import { act, fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import AuthorizeStep from "./AuthorizeStep";
import { AuthorizationKind, type ShopAuthorization } from "@dcl/one-ui/apps/shop/checkout/lib/authorizations";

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
