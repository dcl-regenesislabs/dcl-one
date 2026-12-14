// @vitest-environment jsdom
import { act, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { ShopHost } from "./native-contract";
import { shopFlags } from "@dcl/one-ui/apps/shop/flags";
import { primeRemoteFlags, REMOTE_FLAG, remoteFlagState, useRemoteFlag } from "@dcl/one-ui/apps/shop/remote-flags";

import { mountShop } from "./native.client";

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true, $RefreshSig$: () => (type: unknown) => type, $RefreshReg$: () => {} });
});
function NativeFlagProbe() {
  return <p>shop:{useRemoteFlag(REMOTE_FLAG.creatorSales) ? "on" : "off"}</p>;
}
vi.mock("./native-routes", () => ({ nativeShopRoutes: () => [{ path: "*", element: <NativeFlagProbe /> }] }));

const host = {
  identity: null,
  path: "/shop",
  onSignIn: vi.fn(),
  onNavigate: vi.fn(),
  onExternalLink: vi.fn(),
} as unknown as ShopHost;

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  primeRemoteFlags(null);
});

describe("the native shop", () => {
  it("renders only once decentraland.org's flags, read through this server, are primed", async () => {
    let answer: (r: Response) => void = () => {};
    const fetchMock = vi.fn(() => new Promise<Response>((resolve) => (answer = resolve)));
    vi.stubGlobal("fetch", fetchMock);
    const container = document.createElement("div");
    let mount: ReturnType<typeof mountShop> | undefined;
    // React gets every chance to render: nothing may show before the flags are in.
    await act(async () => {
      mount = mountShop(container, host);
    });
    expect(fetchMock).toHaveBeenCalledWith("/internal/feature-flags?variants=1", expect.anything());
    expect(container.dataset.shopReady).toBeUndefined();

    await act(async () => answer(new Response(JSON.stringify({ "dapps-shop-creator-sales": true }))));
    expect(shopFlags().creatorSales).toBe(true);
    expect(container.dataset.shopReady).toBe("true");
    act(() => mount!.unmount());
  });

  it("still renders, with the flags off, when the endpoint cannot answer", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => {
      throw new TypeError("offline");
    }));
    const container = document.createElement("div");
    let mount: ReturnType<typeof mountShop> | undefined;
    await act(async () => {
      mount = mountShop(container, host);
    });
    expect(shopFlags().creatorSales).toBe(false);
    expect(container.dataset.shopReady).toBe("true");
    act(() => mount!.unmount());
  });

  it("keeps shared hooks on this server after a bootstrap 503 and recovers on focus", async () => {
    let healthy = false;
    const fetchMock = vi.fn(async (url: string | URL) => {
      const target = String(url);
      if (target !== "/internal/feature-flags?variants=1") {
        return new Response(JSON.stringify({ flags: {}, variants: {} }));
      }
      if (!healthy) return new Response("", { status: 503 });
      return new Response(JSON.stringify({ flags: { "dapps-shop-creator-sales": true }, variants: {} }));
    });
    vi.stubGlobal("fetch", fetchMock);
    let now = 3_000_000;
    vi.spyOn(Date, "now").mockImplementation(() => now);

    const container = document.createElement("div");
    let mount: ReturnType<typeof mountShop> | undefined;
    await act(async () => {
      mount = mountShop(container, host);
    });
    // The hooks ask this server again, and the library gives up: the flags are off.
    await waitFor(() => expect(remoteFlagState(REMOTE_FLAG.creatorSales)).toBe(false));
    expect(fetchMock.mock.calls.length).toBeGreaterThan(1);
    expect(container.textContent).toBe("shop:off");
    expect(fetchMock.mock.calls.every(([url]) => String(url) === "/internal/feature-flags?variants=1")).toBe(true);

    healthy = true;
    now += 11_000;
    await act(async () => void window.dispatchEvent(new Event("focus")));
    await waitFor(() => expect(container.textContent).toBe("shop:on"));
    expect(fetchMock.mock.calls.every(([url]) => String(url) === "/internal/feature-flags?variants=1")).toBe(true);
    act(() => mount!.unmount());
  });
});
