// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

vi.hoisted(() =>
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshReg$: () => {},
    $RefreshSig$: () => (type: unknown) => type,
  }),
);

import { PagedRail } from "@dcl/one-ui";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

/** A Live Now rail three viewports wide, a card a viewport, so the next control shows. */
function renderRail(reduce: boolean) {
  vi.stubGlobal(
    "matchMedia",
    (query: string) => ({ matches: reduce && query.includes("reduce"), media: query }) as MediaQueryList,
  );
  const scrollTo = vi.fn();
  vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(300);
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(300);
  vi.spyOn(HTMLElement.prototype, "scrollWidth", "get").mockReturnValue(900);
  // The rail reads the cards' and the viewport's fractional widths.
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue({ width: 300 } as DOMRect);
  HTMLElement.prototype.scrollTo = scrollTo;
  render(
    <PagedRail pagination="dots" perPage="fit" gap={0} nextLabel="Show next live scenes">
      <div>One</div>
      <div>Two</div>
      <div>Three</div>
    </PagedRail>,
  );
  return scrollTo;
}

describe("PagedRail in Live Now", () => {
  it("should glide to the next page", async () => {
    const scrollTo = renderRail(false);
    await userEvent.setup().click(await screen.findByRole("button", { name: "Show next live scenes" }));
    expect(scrollTo).toHaveBeenCalledWith({ left: 300, behavior: "smooth" });
  });

  it("should jump without animation for a visitor who asks for reduced motion", async () => {
    const scrollTo = renderRail(true);
    await userEvent.setup().click(await screen.findByRole("button", { name: "Show next live scenes" }));
    expect(scrollTo).toHaveBeenCalledWith({ left: 300, behavior: "auto" });
  });
});
