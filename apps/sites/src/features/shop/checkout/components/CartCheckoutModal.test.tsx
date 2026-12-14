// @vitest-environment jsdom
import "../../test-setup";
import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { createDemo, DemoShell } from "../demo";
import CartCheckoutModal from "./CartCheckoutModal";

/** The cart's checkout dialog on its processing screen, with the head's Credits as the cart gives them. */
function open(balance: number | null) {
  render(
    <DemoShell demo={createDemo({ session: "web2" })} path="/shop/cart">
      <CartCheckoutModal phase={{ kind: "processing", stage: "preparing" }} lines={[]} balance={balance} onClose={() => {}} onLeave={() => {}} onLeaveFailed={() => {}} onCheckout={() => {}} />
    </DemoShell>,
  );
  return screen.getByTestId("cart-checkout-balance");
}

describe("the cart's checkout dialog head", () => {
  it("reads the cart's Credits once, with their unit", () => {
    const balance = open(1250);
    expect(balance.querySelector(".shop-sr")).toHaveTextContent(/^1,250 Credits$/);
  });

  it("shows a balance the cart couldn't read as a dash, with no amount read out", () => {
    const balance = open(null);
    expect(balance).toHaveTextContent(/^My Credits Balance:—$/);
    expect(balance.querySelector(".shop-sr")).toBeNull();
  });
});
