// @vitest-environment jsdom
import "../../test-setup";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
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

describe("Scene View", () => {
  const SCENE = "/play/?hud=0&position=12,-4&bounds=12,-4&guest=1";
  const CHROME = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36";
  /** The browser, by its user agent: the web Explorer runs on Chromium on a desktop only. */
  function browserIs(userAgent: string, touchPoints = 0) {
    vi.spyOn(navigator, "userAgent", "get").mockReturnValue(userAgent);
    // jsdom has no maxTouchPoints, nor WebGPU
    stub(navigator, "maxTouchPoints", touchPoints);
    gpuIs("usable");
  }
  /** WebGPU as the browser offers it: an adapter, none (`requestAdapter()` resolves null), or no WebGPU at all. */
  function gpuIs(gpu: "usable" | "no adapter" | "absent") {
    const requestAdapter = vi.fn(async () => (gpu === "usable" ? { info: {} } : null));
    stub(navigator, "gpu", gpu === "absent" ? undefined : { requestAdapter });
    return requestAdapter;
  }
  /** A browser whose page matches the phone query's narrow screen, its low touch screen, or neither. */
  function screenIs(phone: "narrow" | "low touch" | false) {
    browserIs(CHROME);
    const matches = (query: string) =>
      query.split(",").some((part) => (phone === "narrow" && part.includes("max-width: 600px")) || (phone === "low touch" && part.includes("max-height: 600px") && part.includes("pointer: coarse")));
    stub(window, "matchMedia", (query: string) => ({ matches: matches(query), media: query, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  }
  function preview(sceneHref: string | null) {
    return (
      <MemoryRouter>
        <LandPreview tiles={tiles} parcels={[{ x: 12, y: -4 }]} estateId={null} chainId={1} name="Corner Lot" coordinates={{ x: 12, y: -4 }} jumpInHref="/play/?position=12,-4" sceneHref={sceneHref} />
      </MemoryRouter>
    );
  }
  async function renderWith(sceneHref: string | null) {
    let rendered!: ReturnType<typeof render>;
    await act(async () => {
      rendered = render(preview(sceneHref));
    });
    return rendered;
  }

  it("loads the LAND in the Explorer only once chosen, and goes back to the map", async () => {
    screenIs(false);
    await renderWith(SCENE);
    expect(screen.queryByTestId("land-scene")).toBeNull();
    expect(await screen.findByRole("radiogroup", { name: "View" })).toBeInTheDocument();
    const map = screen.getByRole("radio", { name: "Map View" });
    const scene = screen.getByRole("radio", { name: "Scene View" });
    expect(map).toHaveAttribute("aria-checked", "true");

    fireEvent.click(scene);
    const frame = screen.getByTestId("land-scene");
    expect(frame).toHaveAttribute("src", SCENE);
    expect(frame).toHaveAttribute("title", "Corner Lot in Decentraland");
    // the same origin would hand the frame, and /play's own frame in it, the microphone and the clipboard's
    // contents unless denied by name; writing to the clipboard (copying a link) stays
    const allow = frame.getAttribute("allow")!.split(";").map((part) => part.trim());
    expect(allow).toEqual(expect.arrayContaining(["microphone 'none'", "clipboard-read 'none'", "clipboard-write", "fullscreen"]));
    expect(scene).toHaveAttribute("aria-checked", "true");
    expect(map).toHaveAttribute("aria-checked", "false");
    expect(screen.queryByTestId("land-atlas")).toBeNull();
    // the Explorer has its own camera: no map zoom or way back, the coordinates and Jump In stay
    expect(screen.queryByRole("button", { name: "Zoom in" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Back to this LAND" })).toBeNull();
    expect(screen.getByTestId("land-coordinates")).toHaveTextContent("12, -4");
    expect(screen.getByTestId("land-jump-in")).toBeInTheDocument();

    // the arrows move between the two and choose, as in any radio group
    fireEvent.keyDown(scene, { key: "ArrowLeft" });
    expect(map).toHaveFocus();
    expect(screen.queryByTestId("land-scene")).toBeNull();
    expect(screen.getByTestId("land-atlas")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Zoom in" })).toBeInTheDocument();
    fireEvent.keyDown(map, { key: "End" });
    expect(screen.getByTestId("land-scene")).toBeInTheDocument();
    fireEvent.click(map);
    expect(screen.queryByTestId("land-scene")).toBeNull();
  });

  it("opens another LAND on its map", async () => {
    screenIs(false);
    const { rerender } = await renderWith(SCENE);
    fireEvent.click(await screen.findByRole("radio", { name: "Scene View" }));
    expect(screen.getByTestId("land-scene")).toBeInTheDocument();

    const other = "/play/?hud=0&position=40%2C2&bounds=40%2C2&guest=1";
    await act(async () => rerender(preview(other)));
    expect(screen.queryByTestId("land-scene")).toBeNull();
    expect(screen.getByRole("radio", { name: "Map View" })).toHaveAttribute("aria-checked", "true");
    // the same LAND drawn again keeps the visitor's choice
    fireEvent.click(screen.getByRole("radio", { name: "Scene View" }));
    await act(async () => rerender(preview(other)));
    expect(screen.getByTestId("land-scene")).toHaveAttribute("src", other);
  });

  it("keeps a phone, upright or sideways, and a LAND with no scene to show, on the map", async () => {
    for (const phone of ["narrow", "low touch"] as const) {
      screenIs(phone);
      await renderWith(SCENE);
      expect(screen.queryByRole("radiogroup", { name: "View" }), phone).toBeNull();
      document.body.innerHTML = "";
    }
    screenIs(false);
    await renderWith(null);
    expect(screen.queryByRole("radiogroup", { name: "View" })).toBeNull();
  });

  it("keeps a browser the web Explorer does not run in on the map, however wide", async () => {
    const elsewhere = [
      ["Firefox", "Mozilla/5.0 (Macintosh; Intel Mac OS X 14.7; rv:146.0) Gecko/20100101 Firefox/146.0", 0],
      ["Safari", "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.1 Safari/605.1.15", 0],
      // iPadOS reads as desktop Safari, but with a touch screen; with Chrome on it, still an iPad
      ["iPad", "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/143.0 Chrome/143.0 Mobile/15E148 Safari/604.1", 5],
      ["Android tablet", "Mozilla/5.0 (Linux; Android 15; SM-X910) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36", 5],
    ] as const;
    for (const [name, userAgent, touchPoints] of elsewhere) {
      screenIs(false);
      browserIs(userAgent, touchPoints);
      await renderWith(SCENE);
      expect(screen.queryByRole("radiogroup", { name: "View" }), name).toBeNull();
      document.body.innerHTML = "";
      vi.restoreAllMocks();
    }
  });

  it("keeps a Chromium desktop without a usable GPU on the map, as /play would show its GPU page", async () => {
    for (const gpu of ["no adapter", "absent"] as const) {
      screenIs(false);
      const requestAdapter = gpuIs(gpu);
      await renderWith(SCENE);
      if (gpu === "no adapter") await waitFor(() => expect(requestAdapter).toHaveBeenCalled());
      await act(async () => {});
      expect(screen.queryByRole("radiogroup", { name: "View" }), gpu).toBeNull();
      document.body.innerHTML = "";
    }
    // and with an adapter, the same browser gets the switch
    screenIs(false);
    await renderWith(SCENE);
    expect(await screen.findByRole("radiogroup", { name: "View" })).toBeInTheDocument();
  });

  it("offers Scene View without a usable GPU where /play's bypass cookie lets it boot anyway", async () => {
    screenIs(false);
    const requestAdapter = gpuIs("no adapter");
    document.cookie = "bypass_browser_check=1; path=/";
    restore.push(() => (document.cookie = "bypass_browser_check=; path=/; expires=Thu, 01 Jan 1970 00:00:00 GMT"));
    await renderWith(SCENE);
    expect(await screen.findByRole("radiogroup", { name: "View" })).toBeInTheDocument();
    // as /play does, the cookie skips the GPU probe
    expect(requestAdapter).not.toHaveBeenCalled();
  });

  it("goes back to the map when the window narrows to a phone's while the Explorer is shown, and stays there widened again", async () => {
    browserIs(CHROME);
    let narrow = false;
    let changed: (() => void) | undefined;
    stub(window, "matchMedia", (query: string) => ({
      get matches() {
        return narrow && query.includes("max-width: 600px");
      },
      media: query,
      addEventListener: (_: string, listener: () => void) => (changed = listener),
      removeEventListener: vi.fn(),
    }));
    await renderWith(SCENE);
    fireEvent.click(await screen.findByRole("radio", { name: "Scene View" }));
    expect(screen.getByTestId("land-scene")).toBeInTheDocument();

    narrow = true;
    act(() => changed?.());
    expect(screen.queryByTestId("land-scene")).toBeNull();
    expect(screen.queryByRole("radiogroup", { name: "View" })).toBeNull();
    expect(screen.getByTestId("land-atlas")).toBeInTheDocument();

    // widened again: the map stays until the visitor chooses Scene View again
    narrow = false;
    act(() => changed?.());
    expect(screen.queryByTestId("land-scene")).toBeNull();
    expect(screen.getByRole("radio", { name: "Map View" })).toHaveAttribute("aria-checked", "true");
    fireEvent.click(screen.getByRole("radio", { name: "Scene View" }));
    expect(screen.getByTestId("land-scene")).toBeInTheDocument();
  });

  it("opens the map again when the link changes, as for another LAND, since the frame would reload anyway", async () => {
    screenIs(false);
    const { rerender } = await renderWith(SCENE);
    fireEvent.click(await screen.findByRole("radio", { name: "Scene View" }));
    expect(screen.getByTestId("land-scene")).toHaveAttribute("src", SCENE);

    // the same LAND's parcels arrive in full: a wider wall, another link
    const signedIn = "/play/?hud=0&position=12,-4&bounds=12,-4,13,-4&guest=1";
    await act(async () => rerender(preview(signedIn)));
    expect(screen.queryByTestId("land-scene")).toBeNull();
    expect(screen.getByRole("radio", { name: "Map View" })).toHaveAttribute("aria-checked", "true");
    fireEvent.click(screen.getByRole("radio", { name: "Scene View" }));
    expect(screen.getByTestId("land-scene")).toHaveAttribute("src", signedIn);
  });
});
