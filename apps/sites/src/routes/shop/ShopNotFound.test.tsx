// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { createMemoryRouter, RouterProvider } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";

import ShopNotFound from "./ShopNotFound";

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true, $RefreshSig$: () => (type: unknown) => type, $RefreshReg$: () => {} });
});

afterEach(() => {
  cleanup();
  document.title = "";
  document.head.querySelectorAll('meta[name="robots"], meta[property="og:title"]').forEach((tag) => tag.remove());
});

describe("an unknown Shop address", () => {
  it("restores a host meta element that started without content", () => {
    const robots = document.createElement("meta");
    robots.name = "robots";
    document.head.append(robots);
    const router = createMemoryRouter([{ path: "*", Component: ShopNotFound }]);
    const { unmount } = render(<RouterProvider router={router} />);
    expect(robots.content).toBe("noindex,nofollow");
    unmount();
    expect(robots.isConnected).toBe(true);
    expect(robots.hasAttribute("content")).toBe(false);
    router.dispose();
  });

  it("offers a link to Collectibles and restores the host document when leaving", async () => {
    document.title = "The host title";
    const robots = document.createElement("meta");
    robots.name = "robots";
    robots.content = "index,follow";
    document.head.append(robots);
    const router = createMemoryRouter([
      { path: "/shop/items", element: <h1>Collectibles</h1> },
      { path: "*", Component: ShopNotFound },
    ], { initialEntries: ["/shop/no-such-page"] });
    render(<RouterProvider router={router} />);

    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Page not found");
    expect(document.title).toBe("Page Not Found | Decentraland Shop");
    expect(robots.content).toBe("noindex,nofollow");
    const link = screen.getByRole("link", { name: "Browse Collectibles" });
    expect(link.getAttribute("href")).toBe("/shop/items");
    fireEvent.click(link);
    await screen.findByRole("heading", { name: "Collectibles" });
    expect(document.title).toBe("The host title");
    expect(robots.content).toBe("index,follow");
    expect(document.querySelector('meta[property="og:title"]')).toBe(null);
    router.dispose();
  });
});
