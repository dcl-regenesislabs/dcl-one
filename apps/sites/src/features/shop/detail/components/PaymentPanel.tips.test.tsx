// @vitest-environment jsdom
import "../../test-setup";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";
import { CurrencyTips } from "@dcl/one-ui";
import { BOOK, storeMint, web3 } from "@shop/payment/fixtures";
import PaymentPanel, { type WalletView } from "./PaymentPanel";

const WALLET: WalletView = { account: BOOK.buyer, walletAccount: BOOK.buyer, chainId: 137, pendingChainId: null, accountMismatch: false };

afterEach(cleanup);

function show() {
  render(
    <CurrencyTips chains={{ ethereum: 1, polygon: 137 }}>
      <MemoryRouter>
        <PaymentPanel
          offer={storeMint(web3())}
          status="ready"
          listing={null}
          session={web3()}
          wallet={WALLET}
          item={{ name: "Nacho Hat", href: "/shop/item/0x1/7" }}
          onRetry={vi.fn()}
          onBuy={vi.fn()}
          onAddToCart={vi.fn()}
        />
      </MemoryRouter>
    </CurrencyTips>,
  );
}

const tips = () => screen.queryAllByRole("tooltip").map((tip) => tip.textContent);

describe("when the item page's payment panel draws its price under the Sites' currency tips", () => {
  it("should name a Credits price's mark on hover", async () => {
    show();
    const mark = screen.getByTestId("item-price").querySelector("svg, img")!;
    await userEvent.hover(mark);
    expect(tips()).toEqual(["Credits"]);
  });

  it("should keep the MANA price's own tip as the only one, its mark drawing none", async () => {
    const user = userEvent.setup();
    show();
    await user.click(screen.getByTestId("pay-mana"));
    // The pointer enters the focusable price, then its mark inside it.
    await user.hover(screen.getByTestId("price-network").querySelector("svg")!);
    expect(tips()).toEqual(["MANA on Polygon"]);
  });
});
