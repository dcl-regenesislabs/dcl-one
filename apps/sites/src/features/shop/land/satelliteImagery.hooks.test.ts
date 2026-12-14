// @vitest-environment jsdom
import { createElement, type ReactNode } from "react";
import { focusManager, QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useLandAerial, useSatelliteManifest } from "./satelliteImagery";

const MINUTE = 60_000;
/** The node's answer to a manifest read: these sections, as JSON. */
const answer = (sections: Record<string, string>) => ({ status: 200, ok: true, body: null, json: async () => ({ sections }) });

let client: QueryClient;
const wrapper = ({ children }: { children: ReactNode }) => createElement(QueryClientProvider, { client }, children);
/** Lets the reads already started finish, and TanStack tell their readers (a timer of its own). */
const flush = async () => {
  await act(async () => vi.advanceTimersByTimeAsync(1));
  await act(async () => vi.advanceTimersByTimeAsync(1));
};
const after = (ms: number) => act(async () => vi.advanceTimersByTimeAsync(ms));

beforeEach(() => {
  vi.useFakeTimers();
  // as the Shop's clients are made (market/components/kit.tsx): no refetch on focus unless a query asks for it
  client = new QueryClient({ defaultOptions: { queries: { refetchOnWindowFocus: false } } });
});
afterEach(() => {
  focusManager.setFocused(undefined);
  client.clear();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("useSatelliteManifest", () => {
  it("reads the manifest once every 5 minutes however many maps and cards show it, whenever they mounted", async () => {
    const read = vi.fn(async () => answer({ "2,6": "v1" }));
    vi.stubGlobal("fetch", read);
    const map = renderHook(() => useSatelliteManifest(), { wrapper });
    await flush();
    expect(read).toHaveBeenCalledTimes(1);
    expect(read).toHaveBeenCalledWith("/satellite-maps/manifest.json", expect.anything());

    // two cards mount 2 minutes later: the fresh manifest serves them
    await after(2 * MINUTE);
    const cards = [renderHook(() => useSatelliteManifest(), { wrapper }), renderHook(() => useSatelliteManifest(), { wrapper })];
    await flush();
    expect(read).toHaveBeenCalledTimes(1);

    await after(3 * MINUTE);
    expect(read).toHaveBeenCalledTimes(2);
    // 5 minutes after the cards mounted: no poll of their own
    await after(2 * MINUTE);
    expect(read).toHaveBeenCalledTimes(2);
    await after(3 * MINUTE);
    expect(read).toHaveBeenCalledTimes(3);

    // the map goes, the cards keep the poll; once nothing shows the manifest, nothing reads it
    map.unmount();
    await after(5 * MINUTE);
    expect(read).toHaveBeenCalledTimes(4);
    for (const card of cards) card.unmount();
    await after(20 * MINUTE);
    expect(read).toHaveBeenCalledTimes(4);
  });

  it("reads nothing while the page is in the background, and reads the stale manifest again on the next focus", async () => {
    const read = vi.fn(async () => answer({ "2,6": "v1" }));
    vi.stubGlobal("fetch", read);
    renderHook(() => useSatelliteManifest(), { wrapper });
    await flush();
    expect(read).toHaveBeenCalledTimes(1);
    act(() => focusManager.setFocused(false));
    await after(12 * MINUTE);
    expect(read).toHaveBeenCalledTimes(1);
    act(() => focusManager.setFocused(true));
    await flush();
    expect(read).toHaveBeenCalledTimes(2);
  });

  it("lets a slow read finish rather than start it over at the next poll", async () => {
    const signals: AbortSignal[] = [];
    const read = vi.fn((_url: string, init?: { signal?: AbortSignal }) => {
      if (init?.signal) signals.push(init.signal);
      // the second read takes 7 minutes
      const wait = signals.length === 2 ? 7 * MINUTE : 0;
      return new Promise((resolve) => setTimeout(() => resolve(answer({ "2,6": `v${signals.length}` })), wait));
    });
    vi.stubGlobal("fetch", read);
    const { result } = renderHook(() => useSatelliteManifest(), { wrapper });
    await flush();
    await after(5 * MINUTE);
    expect(read).toHaveBeenCalledTimes(2);
    // the next poll comes while it is still out
    await after(5 * MINUTE);
    expect(read).toHaveBeenCalledTimes(2);
    expect(signals[1]!.aborted).toBe(false);
    await after(2 * MINUTE);
    await flush();
    expect(result.current?.manifest.get("2,6")).toBe("v2");
  });

  it("keeps the manifest it had when a poll finds the same sections, and takes a new one when they change", async () => {
    let sections: Record<string, string> = { "2,6": "v1" };
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => answer(sections)),
    );
    const { result } = renderHook(() => useSatelliteManifest(), { wrapper });
    await flush();
    const first = result.current;
    expect(first?.manifest.get("2,6")).toBe("v1");

    await after(5 * MINUTE);
    await flush();
    expect(fetch).toHaveBeenCalledTimes(2);
    expect(result.current).toBe(first);

    sections = { "2,6": "v2" };
    await after(5 * MINUTE);
    await flush();
    expect(fetch).toHaveBeenCalledTimes(3);
    expect(result.current).not.toBe(first);
    expect(result.current?.manifest.get("2,6")).toBe("v2");
  });
});

describe("useLandAerial", () => {
  it("plans the shot again when the screen's pixel ratio changes", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => answer({ "2,6": "v" })),
    );
    let ratio = 1;
    vi.spyOn(window, "devicePixelRatio", "get").mockImplementation(() => ratio);
    const queries: { media: string; changed: () => void }[] = [];
    vi.stubGlobal("matchMedia", (media: string) => ({
      media,
      matches: true,
      addEventListener: (_: string, changed: () => void) => queries.push({ media, changed }),
      removeEventListener: (_: string, changed: () => void) => queries.splice(queries.findIndex((q) => q.changed === changed), 1),
    }));
    const levels = (shot: ReturnType<typeof useLandAerial>) => new Set(shot?.tiles.map((t) => Number(t.url.split("/").at(-2))));

    const { result, unmount } = renderHook(() => useLandAerial([{ x: -52, y: -108 }]), { wrapper });
    await flush();
    expect(levels(result.current)).toEqual(new Set([5]));
    expect(queries.map((q) => q.media)).toEqual(["(resolution: 1dppx)"]);

    // moved to a retina screen
    ratio = 2;
    act(() => queries[0]!.changed());
    expect(levels(result.current)).toEqual(new Set([6]));
    expect(queries.map((q) => q.media)).toEqual(["(resolution: 2dppx)"]);

    unmount();
    expect(queries).toHaveLength(0);
  });
});
