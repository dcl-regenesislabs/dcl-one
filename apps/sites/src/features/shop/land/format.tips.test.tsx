// @vitest-environment jsdom
import "../test-setup";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it } from "vitest";
import { CurrencyTips } from "@dcl/one-ui";
import { textWithoutHidden } from "../../test-utils/visible-text";
import { Mana } from "./format";

afterEach(cleanup);

describe("when a LAND price draws its MANA", () => {
  it("should keep its exact amount in the whole price's title without the tips", () => {
    const { container } = render(<Mana text="1,500" />);
    expect(container.firstElementChild?.getAttribute("title")).toBe("1,500 MANA on Ethereum");
  });

  it("should move that title to the figure under the tips, its mark naming the MANA on hover", async () => {
    const { container } = render(
      <CurrencyTips chains={{ ethereum: 1 }}>
        <Mana text="1,500" />
      </CurrencyTips>,
    );
    expect(container.firstElementChild?.hasAttribute("title")).toBe(false);
    expect(screen.getByText("1,500").getAttribute("title")).toBe("1,500 MANA on Ethereum");
    await userEvent.hover(container.querySelector("svg")!);
    expect(screen.getAllByRole("tooltip").map((tip) => tip.textContent)).toEqual(["MANA on Ethereum"]);
  });

  it("should read its MANA with the amount before any hover, on Ethereum and on Polygon", () => {
    const { container } = render(
      <>
        <Mana text="1,500" />
        <Mana text="2" network="polygon" />
      </>,
    );
    expect([...container.children].map(textWithoutHidden)).toEqual(["1,500 MANA on Ethereum", "2 MANA on Polygon"]);
  });

  it.each([
    ["ethereum", "MANA on Sepolia"],
    ["polygon", "MANA on Polygon Amoy"],
  ] as const)("should name one network for a %s price on a test build: its mark, its figure and its text", async (network, name) => {
    const { container } = render(
      <CurrencyTips chains={{ ethereum: 11155111, polygon: 80002 }}>
        <Mana text="1,500" network={network} />
      </CurrencyTips>,
    );
    const price = container.firstElementChild!;
    expect(textWithoutHidden(price)).toBe(`1,500 ${name}`);
    expect(screen.getByText("1,500").getAttribute("title")).toBe(`1,500 ${name}`);
    await userEvent.hover(price.querySelector("svg")!);
    expect(screen.getAllByRole("tooltip").map((tip) => tip.textContent)).toEqual([name]);
  });
});
