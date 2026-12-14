// @vitest-environment jsdom
import "../../test-setup";
import { act, fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { LandTile, Tiles } from "@shop/land/tiles";
import LandPreview from "./LandPreview";

const tile = (x: number, y: number): LandTile => ({ id: `${x},${y}`, x, y, kind: "owned", top: false, left: false, topLeft: false, owner: null, name: null, estateId: null, price: null, rentalPricePerDay: null });
const tiles: Tiles = { "12,-4": tile(12, -4) };

const restore: (() => void)[] = [];
/** Replaces a property for one test. */
function stub<T extends object>(target: T, key: string, value: unknown) {
  const had = Object.getOwnPropertyDescriptor(target, key);
  Object.defineProperty(target, key, { value, configurable: true, writable: true });
  restore.push(() => (had ? Object.defineProperty(target, key, had) : delete (target as Record<string, unknown>)[key]));
}
afterEach(() => {
  while (restore.length) restore.pop()!();
  vi.restoreAllMocks();
});

async function renderPreview() {
  await act(async () => {
    render(
      <MemoryRouter>
        <LandPreview tiles={tiles} parcels={[{ x: 12, y: -4 }]} estateId={null} chainId={1} name="Corner Lot" coordinates={{ x: 12, y: -4 }} jumpInHref="/play/?position=12,-4" />
      </MemoryRouter>,
    );
  });
}

describe("the LAND preview", () => {
  it("zooms in up to its last step and back out to the first", async () => {
    await renderPreview();
    const zoomIn = screen.getByRole("button", { name: "Zoom in" });
    const zoomOut = screen.getByRole("button", { name: "Zoom out" });
    expect(zoomOut).toBeDisabled();
    for (let i = 0; i < 3; i++) fireEvent.click(zoomIn);
    expect(zoomIn).toBeDisabled();
    expect(zoomOut).toBeEnabled();
    for (let i = 0; i < 3; i++) fireEvent.click(zoomOut);
    expect(zoomOut).toBeDisabled();
  });

  it("draws the map again on the LAND when asked to go back to it", async () => {
    await renderPreview();
    const before = screen.getByTestId("land-atlas");
    fireEvent.click(screen.getByRole("button", { name: "Back to this LAND" }));
    expect(screen.getByTestId("land-atlas")).not.toBe(before);
  });

  it("offers no full screen where the browser has none", async () => {
    stub(document, "fullscreenEnabled", false);
    await renderPreview();
    expect(screen.queryByRole("button", { name: "Full screen" })).toBeNull();
  });

  it("asks for full screen on the preview, and a refused request leaves the page as it was", async () => {
    stub(document, "fullscreenEnabled", true);
    const request = vi.fn(() => Promise.reject(Object.assign(new Error("denied"), { name: "NotAllowedError" })));
    stub(HTMLElement.prototype, "requestFullscreen", request);
    const unhandled = vi.fn();
    process.on("unhandledRejection", unhandled);
    await renderPreview();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Full screen" }));
    });
    await new Promise((resolve) => setTimeout(resolve, 0));
    process.off("unhandledRejection", unhandled);
    expect(request).toHaveBeenCalledTimes(1);
    expect(unhandled).not.toHaveBeenCalled();
    expect(screen.getByTestId("land-preview")).toBeInTheDocument();
  });

  it("copies the coordinates as x,y and says so", async () => {
    const writeText = vi.fn(() => Promise.resolve());
    stub(navigator, "clipboard", { writeText });
    await renderPreview();
    expect(screen.getByTestId("land-coordinates")).toHaveTextContent("12, -4");
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Copy coordinates" }));
    });
    expect(writeText).toHaveBeenCalledWith("12,-4");
    expect(screen.getByRole("status")).toHaveTextContent("Coordinates copied");
  });

  it("says when the coordinates could not be copied", async () => {
    stub(navigator, "clipboard", { writeText: vi.fn(() => Promise.reject(new Error("denied"))) });
    await renderPreview();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Copy coordinates" }));
    });
    expect(screen.getByRole("status")).toHaveTextContent("Could not copy the coordinates");
  });
});
