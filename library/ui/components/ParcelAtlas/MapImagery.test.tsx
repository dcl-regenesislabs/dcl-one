// @vitest-environment jsdom
import { act, fireEvent, render, renderHook } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { MapImagery, RETRY_MS, useStableImages, type MapImage } from "./MapImagery";
import { InteractiveParcelMap } from "./InteractiveParcelMap";

const image = (name: string, left = 0, top = 0, size = 40): MapImage => ({ url: `/tiles/${name}.jpg`, left, top, size });
const shown = (container: HTMLElement) => [...container.querySelectorAll("img")].map((img) => img.getAttribute("src"));
const settle = (container: HTMLElement, keys: string[], how: "load" | "error" = "load") =>
  act(() => {
    for (const img of container.querySelectorAll("img")) {
      if (keys.some((key) => img.getAttribute("src") === `/tiles/${key}.jpg`)) fireEvent[how](img);
    }
  });

describe("MapImagery", () => {
  it("places each image on the grid in parcels from its top-left corner, slightly past its square", () => {
    const { container } = render(<MapImagery images={[image("a", 34, 68, 17)]} />);
    const img = container.querySelector("img")!;
    // 340 parcels across: 34 parcels is 10%, 17 parcels 5%, and each side reaches 0.02 parcel further
    expect(parseFloat(img.style.left)).toBeCloseTo(((34 - 0.02) / 340) * 100, 6);
    expect(parseFloat(img.style.top)).toBeCloseTo(((68 - 0.02) / 340) * 100, 6);
    expect(parseFloat(img.style.width)).toBeCloseTo(((17 + 0.04) / 340) * 100, 6);
    expect(parseFloat(img.style.height)).toBeCloseTo(((17 + 0.04) / 340) * 100, 6);
    expect(img.getAttribute("alt")).toBe("");
    expect(img.draggable).toBe(false);
  });

  it("keeps the last view's drawn images under the new ones until every new one has loaded or failed", () => {
    const { container, rerender } = render(<MapImagery images={[image("a"), image("b")]} />);
    settle(container, ["a"]);

    // b never drew: only a stays under the new view
    rerender(<MapImagery images={[image("c"), image("d")]} />);
    expect(shown(container)).toEqual(["/tiles/a.jpg", "/tiles/c.jpg", "/tiles/d.jpg"]);

    settle(container, ["c"]);
    expect(shown(container)).toContain("/tiles/a.jpg");
    // a failed image waits for nothing either
    settle(container, ["d"], "error");
    expect(shown(container)).toEqual(["/tiles/c.jpg", "/tiles/d.jpg"]);
  });

  it("shows a new capture of a tile at once, and keeps the element of a tile whose capture stayed", () => {
    const { container, rerender } = render(<MapImagery images={[image("v1/A"), image("v1/B", 40)]} />);
    settle(container, ["v1/A", "v1/B"]);
    const b = container.querySelector('img[src="/tiles/v1/B.jpg"]');
    // the same view, section A captured again
    rerender(<MapImagery images={[image("v2/A"), image("v1/B", 40)]} />);
    expect(shown(container)).toEqual(["/tiles/v1/A.jpg", "/tiles/v2/A.jpg", "/tiles/v1/B.jpg"]);
    expect(container.querySelector('img[src="/tiles/v1/B.jpg"]')).toBe(b);
    settle(container, ["v2/A"]);
    expect(shown(container)).toEqual(["/tiles/v2/A.jpg", "/tiles/v1/B.jpg"]);
  });

  it("keeps the last view under an image that comes back until it has loaded again", () => {
    const { container, rerender } = render(<MapImagery images={[image("A")]} />);
    settle(container, ["A"]);
    rerender(<MapImagery images={[image("B")]} />);
    settle(container, ["B"]);
    expect(shown(container)).toEqual(["/tiles/B.jpg"]);
    // back to A: it is a new element, which has not loaded yet, so B stays under it
    rerender(<MapImagery images={[image("A")]} />);
    expect(shown(container)).toEqual(["/tiles/B.jpg", "/tiles/A.jpg"]);
    settle(container, ["A"]);
    expect(shown(container)).toEqual(["/tiles/A.jpg"]);
  });

  it("keeps the last view under an image that comes back after a view drawn at once", () => {
    const { container, rerender } = render(<MapImagery images={[image("A"), image("B", 40)]} />);
    settle(container, ["A", "B"]);
    // only B: already drawn, so A goes at once
    rerender(<MapImagery images={[image("B", 40)]} />);
    expect(shown(container)).toEqual(["/tiles/B.jpg"]);
    // A again: a new element, so B stays until it loads
    rerender(<MapImagery images={[image("A")]} />);
    expect(shown(container)).toEqual(["/tiles/B.jpg", "/tiles/A.jpg"]);
    settle(container, ["A"]);
    expect(shown(container)).toEqual(["/tiles/A.jpg"]);
  });

  it("cancels a pending retry when it unmounts", () => {
    vi.useFakeTimers();
    const errors = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      const { container, unmount } = render(<MapImagery images={[image("A")]} />);
      settle(container, ["A"], "error");
      expect(vi.getTimerCount()).toBeGreaterThan(0);
      unmount();
      expect(vi.getTimerCount()).toBe(0);
      act(() => vi.advanceTimersByTime(10 * RETRY_MS[2]));
      expect(errors).not.toHaveBeenCalled();
    } finally {
      errors.mockRestore();
      vi.useRealTimers();
    }
  });

  it("drops a retry once the image has loaded again in another element", () => {
    vi.useFakeTimers();
    try {
      const { container, rerender } = render(<MapImagery images={[image("A")]} />);
      settle(container, ["A"], "error");
      rerender(<MapImagery images={[image("B", 40)]} />);
      settle(container, ["B"]);
      rerender(<MapImagery images={[image("A")]} />);
      settle(container, ["A"]);
      const healthy = container.querySelector('img[src="/tiles/A.jpg"]');
      act(() => vi.advanceTimersByTime(RETRY_MS[0]));
      expect(container.querySelector('img[src="/tiles/A.jpg"]')).toBe(healthy);
      expect(container.querySelectorAll('img[src="/tiles/A.jpg"]')).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("drops the retry of an element that has left, while the image's new element is still waiting", () => {
    vi.useFakeTimers();
    try {
      const { container, rerender } = render(<MapImagery images={[image("A")]} />);
      settle(container, ["A"], "error");
      rerender(<MapImagery images={[image("B", 40)]} />);
      settle(container, ["B"]);
      act(() => vi.advanceTimersByTime(RETRY_MS[0] - 1000));
      // A comes back as a new element, which has not answered yet
      rerender(<MapImagery images={[image("A")]} />);
      const waiting = container.querySelector('img[src="/tiles/A.jpg"]');
      act(() => vi.advanceTimersByTime(1000));
      expect(container.querySelector('img[src="/tiles/A.jpg"]')).toBe(waiting);
      expect(container.querySelectorAll('img[src="/tiles/A.jpg"]')).toHaveLength(1);
      // a real failure of that element keeps a retry of its own
      settle(container, ["A"], "error");
      act(() => vi.advanceTimersByTime(RETRY_MS[0] - 1));
      expect(container.querySelector('img[src="/tiles/A.jpg"]')).toBe(waiting);
      act(() => vi.advanceTimersByTime(1));
      expect(container.querySelector('img[src="/tiles/A.jpg"]')).not.toBe(waiting);
      expect(container.querySelectorAll('img[src="/tiles/A.jpg"]')).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps no failed image under a new view, and asks for it again when a view comes back to it", () => {
    vi.useFakeTimers();
    try {
      const { container, rerender } = render(<MapImagery images={[image("A"), image("B", 40)]} />);
      settle(container, ["A"], "error");
      settle(container, ["B"]);
      const failed = container.querySelector('img[src="/tiles/A.jpg"]');
      // a new view, still loading: the drawn B stays under it, the failed A, which draws nothing, does not
      rerender(<MapImagery images={[image("C", 80)]} />);
      expect(shown(container)).toEqual(["/tiles/B.jpg", "/tiles/C.jpg"]);
      // nor is it asked for while only C is wanted
      act(() => vi.advanceTimersByTime(10 * RETRY_MS[2]));
      expect(shown(container)).toEqual(["/tiles/B.jpg", "/tiles/C.jpg"]);
      // back to A before C has loaded: a new element, so a new request
      rerender(<MapImagery images={[image("A")]} />);
      const again = container.querySelector('img[src="/tiles/A.jpg"]');
      expect(again).not.toBeNull();
      expect(again).not.toBe(failed);
      expect(container.querySelectorAll('img[src="/tiles/A.jpg"]')).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("starts the retries over for an image a later view mounts again", () => {
    vi.useFakeTimers();
    try {
      const { container, rerender } = render(<MapImagery images={[image("A")]} />);
      // every retry used up in an outage
      for (const wait of [...RETRY_MS, 0]) {
        settle(container, ["A"], "error");
        act(() => vi.advanceTimersByTime(wait));
      }
      const spent = container.querySelector('img[src="/tiles/A.jpg"]');
      act(() => vi.advanceTimersByTime(10 * RETRY_MS[2]));
      expect(container.querySelector('img[src="/tiles/A.jpg"]')).toBe(spent);
      rerender(<MapImagery images={[image("B", 40)]} />);
      settle(container, ["B"]);
      expect(shown(container)).toEqual(["/tiles/B.jpg"]);
      // A comes back in a later view, fails once more, and is asked for again
      rerender(<MapImagery images={[image("A")]} />);
      const again = container.querySelector('img[src="/tiles/A.jpg"]');
      settle(container, ["A"], "error");
      act(() => vi.advanceTimersByTime(RETRY_MS[0]));
      expect(container.querySelector('img[src="/tiles/A.jpg"]')).not.toBe(again);
      expect(container.querySelectorAll('img[src="/tiles/A.jpg"]')).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("asks for a failed image again, further apart each time, then leaves it", () => {
    vi.useFakeTimers();
    try {
      const { container } = render(<MapImagery images={[image("A")]} />);
      const first = container.querySelector("img");
      settle(container, ["A"], "error");
      act(() => vi.advanceTimersByTime(RETRY_MS[0] - 1));
      expect(container.querySelector("img")).toBe(first);
      act(() => vi.advanceTimersByTime(1));
      // a new element: a new request, with no pan or zoom
      const second = container.querySelector("img");
      expect(second).not.toBe(first);
      expect(second?.getAttribute("src")).toBe("/tiles/A.jpg");
      settle(container, ["A"], "error");
      act(() => vi.advanceTimersByTime(RETRY_MS[1]));
      settle(container, ["A"], "error");
      act(() => vi.advanceTimersByTime(RETRY_MS[2]));
      const last = container.querySelector("img");
      settle(container, ["A"], "error");
      act(() => vi.advanceTimersByTime(10 * RETRY_MS[2]));
      expect(container.querySelector("img")).toBe(last);
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps the same element for an image that goes from the new view to the kept ones", () => {
    const { container, rerender } = render(<MapImagery images={[image("a")]} />);
    settle(container, ["a"]);
    const a = container.querySelector("img");
    rerender(<MapImagery images={[image("b")]} />);
    expect(container.querySelector('img[src="/tiles/a.jpg"]')).toBe(a);
  });
});

describe("useStableImages", () => {
  it("answers the same array while the URLs stay the same, and the new one when they change", () => {
    const first = [image("a"), image("b")];
    const { result, rerender } = renderHook(({ images }) => useStableImages(images), { initialProps: { images: first } });
    rerender({ images: [image("a"), image("b")] });
    expect(result.current).toBe(first);
    const next = [image("b"), image("a")];
    rerender({ images: next });
    expect(result.current).toBe(next);
  });
});

describe("InteractiveParcelMap imagery", () => {
  it("asks the host for the images of the view once the map is measured, and lays them over the atlas", () => {
    const imagery = vi.fn(() => [image("a", 170, 170, 40)]);
    // jsdom lays nothing out: before a size, the placeholder's tiles are not asked for
    const unmeasured = render(<InteractiveParcelMap tiles={null} mapBase="/map" initialZoom={2} imagery={imagery} />);
    expect(imagery).not.toHaveBeenCalled();
    unmeasured.unmount();
    const rect = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({ width: 600, height: 400, top: 0, left: 0, right: 600, bottom: 400, x: 0, y: 0, toJSON: () => ({}) } as DOMRect);
    const { container } = render(<InteractiveParcelMap tiles={null} mapBase="/map" initialZoom={2} imagery={imagery} />);
    rect.mockRestore();
    expect(imagery).toHaveBeenCalled();
    const calls = imagery.mock.calls as unknown as [{ center: unknown; zoom: number; nw: unknown; se: unknown }, number][];
    const [viewport, px] = calls[calls.length - 1]!;
    expect(viewport.zoom).toBe(2);
    expect(px).toBeGreaterThan(0);
    const stage = container.querySelector(".shop-landmap__stage")!;
    expect(stage.querySelector('img[src="/tiles/a.jpg"]')).not.toBeNull();
  });

  it("lays no images over a map painted from the tile data", () => {
    const imagery = vi.fn(() => [image("a")]);
    const { container } = render(<InteractiveParcelMap tiles={null} surface="tiles" imagery={imagery} />);
    expect(imagery).not.toHaveBeenCalled();
    expect(container.querySelector('img[src="/tiles/a.jpg"]')).toBeNull();
  });
});
