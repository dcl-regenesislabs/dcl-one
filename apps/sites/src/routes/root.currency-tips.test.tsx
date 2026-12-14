// @vitest-environment jsdom
// Every Sites page names its currency marks on hover, on the build's own chains: the root draws the provider.
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createRoutesStub } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ShopManaMark } from "@dcl/one-ui";
import App from "./root";

// Route modules check for the React Refresh preamble the dev server's page installs.
vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true });
});

afterEach(() => {
  cleanup();
  delete (window as { __SHOP_CHAIN__?: unknown }).__SHOP_CHAIN__;
});

function page() {
  const Stub = createRoutesStub([
    {
      id: "root",
      path: "/",
      loader: () => null,
      Component: App,
      children: [
        {
          index: true,
          Component: () => (
            <p data-testid="marks">
              <ShopManaMark network="ethereum" />
              <ShopManaMark network="polygon" />
            </p>
          ),
        },
      ],
    },
  ]);
  render(<Stub initialEntries={["/"]} />);
}

async function names() {
  const marks = (await screen.findByTestId("marks")).querySelectorAll("svg");
  const seen: (string | null)[] = [];
  const user = userEvent.setup();
  for (const mark of marks) {
    await user.hover(mark);
    seen.push(...screen.queryAllByRole("tooltip").map((tip) => tip.textContent));
    await user.unhover(mark);
  }
  return seen;
}

describe("when a Sites page draws MANA marks", () => {
  it("should name each on hover, on the production chains by default", async () => {
    page();
    expect(await names()).toEqual(["MANA on Ethereum", "MANA on Polygon"]);
  });

  it("should name a test build's chains", async () => {
    (window as { __SHOP_CHAIN__?: unknown }).__SHOP_CHAIN__ = { settlementChainId: 80002 };
    page();
    expect(await names()).toEqual(["MANA on Sepolia", "MANA on Polygon Amoy"]);
  });
});
