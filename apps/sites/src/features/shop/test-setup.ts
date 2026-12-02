import "@testing-library/jest-dom/vitest";
import { cleanup, configure } from "@testing-library/react";
import { afterAll, afterEach, beforeEach, vi } from "vitest";

import { resetProfileCache } from "@web-core/catalyst/shopProfileCache";
import { primeRemoteFlags } from "@dcl/one-ui/apps/shop/remote-flags";
import { FIXTURE_NOW } from "@/features/shop/market/fixtureNow";

vi.hoisted(() => {
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshSig$: () => (type: unknown) => type,
    $RefreshReg$: () => {},
  });
});

const initialObserver = globalThis.IntersectionObserver;
if (!initialObserver) {
  globalThis.IntersectionObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
    takeRecords() { return []; }
  } as unknown as typeof IntersectionObserver;
  afterAll(() => Reflect.deleteProperty(globalThis, "IntersectionObserver"));
}

configure({ asyncUtilTimeout: 10_000 });
beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date"], now: FIXTURE_NOW, shouldAdvanceTime: true });
  primeRemoteFlags({});
  resetProfileCache();
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});
