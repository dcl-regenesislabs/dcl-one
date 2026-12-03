import { afterEach, describe, expect, it, vi } from "vitest";

import { isIapMode, resetIapModeCache } from "./iap";

afterEach(() => {
  vi.unstubAllGlobals();
  window.history.replaceState({}, "", "/");
  resetIapModeCache();
});

describe("isIapMode", () => {
  it.each([
    ["/shop?view=mobile-iap", "/shop/item", true],
    ["/shop", "/shop/item?view=mobile-iap", false],
  ] as const)("preserves the entry mode from %s after navigating to %s", (entry, next, expected) => {
    window.history.replaceState({}, "", entry);
    expect(isIapMode()).toBe(expected);
    window.history.pushState({}, "", next);
    expect(isIapMode()).toBe(expected);
  });

  it("reads the browser entry mode after a server render", () => {
    vi.stubGlobal("window", undefined);
    expect(isIapMode()).toBe(false);
    vi.unstubAllGlobals();
    window.history.replaceState({}, "", "/shop?view=mobile-iap");
    expect(isIapMode()).toBe(true);
  });
});
