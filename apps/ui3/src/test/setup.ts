import "@testing-library/jest-dom/vitest";
import { configure } from "@testing-library/react";
import { afterEach, beforeEach, expect, vi } from "vitest";
import { resetProfileCache } from "@web-core/catalyst/shopProfileCache";
import { primeRemoteFlags } from "@dcl/one-ui/apps/shop/remote-flags";
import { FIXTURE_NOW } from "../../../sites/src/features/shop/market/fixtureNow";

configure({ asyncUtilTimeout: 10_000 });

// jsdom has no IntersectionObserver; links that preload their page once in view need one. Nothing is ever in view.
if (typeof globalThis.IntersectionObserver === "undefined") {
  globalThis.IntersectionObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
    takeRecords() {
      return [];
    }
  } as unknown as typeof IntersectionObserver;
}

// The shop fixtures carry absolute dates (bid and order expiries) relative to FIXTURE_NOW.
const atFixtureTime = () => expect.getState().testPath?.includes("/src/shop/") ?? false;
beforeEach(() => {
  if (atFixtureTime()) vi.useFakeTimers({ toFake: ["Date"], now: FIXTURE_NOW, shouldAdvanceTime: true });
});
afterEach(() => {
  if (atFixtureTime()) vi.useRealTimers();
});

// The shop reads rollout flags from Decentraland's live feature-flags service; every test starts with all
// of them off and primed, so none reaches the service and none changes when a flag is turned on there.
beforeEach(() => primeRemoteFlags({}));

// Profiles resolved by one test are kept by the browser profile cache; every test starts with none known.
beforeEach(() => resetProfileCache());
