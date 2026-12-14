// @vitest-environment jsdom
import "../shop/test-setup";
// The signed-in visitor's avatar on the Download page: the Bevy preview, mounted only while its box is near the viewport.

import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import DownloadPage from "./DownloadPage";

const ACCOUNT = vi.hoisted(() => "0x0000000000000000000000000000000000000001");

vi.mock("../components/chrome/SitesLayout", () => ({ default: ({ children }: { children: ReactNode }) => <>{children}</> }));
vi.mock("@dcl/one-ui", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@dcl/one-ui")>()),
  useChromeAuth: () => ({ signedIn: true, account: ACCOUNT, name: null, onSignIn: () => {} }),
}));
vi.mock("@/core/lib/telemetry/track", () => ({
  track: vi.fn(),
  legacyAnalyticsReady: () => true,
  whenLegacyAnalyticsReady: (fire: () => void) => fire(),
}));
// The wearable-preview component, which lazy-loads the in-page three.js renderer: the factory runs only if something
// imports it. Only this page's own imports are covered: the layout, which imports it too, is mocked here.
const threeLoaded = vi.hoisted(() => vi.fn());
vi.mock("../wearable-preview/WearablePreview", () => {
  threeLoaded();
  return { default: () => null };
});
vi.mock("../shop/detail/lib/pickRenderer", () => ({ pickRenderer: () => ({ renderer: "full", reason: "connection-ok" }) }));

// An observer the test drives: it reports a box entering or leaving the viewport on demand.
const observers = vi.hoisted(
  () => [] as { callback: (entries: { isIntersecting: boolean }[]) => void; options?: IntersectionObserverInit; disconnected: boolean; targets: Element[] }[],
);
beforeEach(() => {
  observers.length = 0;
  vi.stubGlobal(
    "IntersectionObserver",
    class {
      entry: (typeof observers)[number];
      constructor(callback: (entries: { isIntersecting: boolean }[]) => void, options?: IntersectionObserverInit) {
        this.entry = { callback, options, disconnected: false, targets: [] };
        observers.push(this.entry);
      }
      observe(target: Element) {
        this.entry.targets.push(target);
      }
      disconnect() {
        this.entry.disconnected = true;
      }
    },
  );
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

beforeAll(async () => {
  await import("../shop/detail/components/AvatarStage");
});

const WINDOWS = { os: "windows", arch: "amd64", url: "https://installers.test/Decentraland_installer.exe" } as const;
const MACOS = { os: "macos", arch: "arm64", url: "https://installers.test/Decentraland_installer.dmg" } as const;
const frames = () => Array.from(document.querySelectorAll<HTMLIFrameElement>("iframe[title='3D preview']"));
const live = () => observers.filter((o) => !o.disconnected);
/** The observer watching the avatar's box, whichever other observers the page creates. */
const boxObserver = () => live().find((o) => o.targets.includes(screen.getByRole("img", { name: "Decentraland Avatar Preview" })));
/** The box entering or leaving the viewport, told only to the observer watching it. */
const moveTo = (isIntersecting: boolean) => act(() => boxObserver()!.callback([{ isIntersecting }]));
const page = () => render(<DownloadPage primary={WINDOWS} secondary={MACOS} android={false} downloads={null} sid="s1" />);

describe("when a signed-in visitor opens the download page", () => {
  it("should mount nothing until the avatar's box is near the viewport", () => {
    page();
    expect(screen.getByRole("img", { name: "Decentraland Avatar Preview" })).toBeTruthy();
    expect(frames()).toHaveLength(0);
    expect(boxObserver()?.options?.rootMargin).toBe("200px");
  });

  it("should draw the account's avatar with the Bevy preview, still and without controls, while the box is near", async () => {
    page();
    moveTo(true);
    await waitFor(() => expect(frames()).toHaveLength(1));
    const url = new URL(frames()[0]!.src);
    expect(url.origin + url.pathname).toBe(`${window.location.origin}/avatar-preview/`);
    expect(url.searchParams.get("profile")).toBe(ACCOUNT);
    expect(url.searchParams.get("disableBackground")).toBe("true");
    expect(url.searchParams.get("hideControls")).toBe("true");
    expect(url.searchParams.get("disableLoader")).toBe("true");
    // Decorative: out of the Tab order and the accessibility tree.
    expect(frames()[0]!.closest("[inert]")?.getAttribute("aria-hidden")).toBe("true");
    expect(url.searchParams.get("zoom")).toBe("24");
    expect(url.searchParams.get("disableAutoRotate")).toBe("true");
    expect(url.searchParams.get("mode")).toBe("marketplace");
  });

  it("should leave the box out of reach of the pointer", async () => {
    page();
    moveTo(true);
    await waitFor(() => expect(frames()).toHaveLength(1));
    expect(frames()[0]!.closest<HTMLElement>("[style*='pointer-events']")?.style.pointerEvents).toBe("none");
  });

  it("should fade the box's sides and bottom so the preview's shadow has no hard edge", async () => {
    page();
    moveTo(true);
    await waitFor(() => expect(frames()).toHaveLength(1));
    const mask = frames()[0]!.closest<HTMLElement>("[style*='pointer-events']")!.style;
    expect(`${mask.maskImage}${mask.getPropertyValue("-webkit-mask-image")}`).toMatch(/to right.*to bottom/);
    // The layers must intersect: added together, the opaque bottom layer would cancel the side fades.
    expect(mask.maskComposite).toBe("intersect");
    expect(mask.getPropertyValue("-webkit-mask-composite")).toBe("source-in");
  });

  it("should unmount the preview when the box leaves the viewport and mount it again on return", async () => {
    page();
    moveTo(true);
    await waitFor(() => expect(frames()).toHaveLength(1));
    moveTo(false);
    await waitFor(() => expect(frames()).toHaveLength(0));
    moveTo(true);
    await waitFor(() => expect(frames()).toHaveLength(1));
  });

  it("should not import the wearable-preview component that loads the in-page three.js renderer", async () => {
    page();
    moveTo(true);
    await waitFor(() => expect(frames()).toHaveLength(1));
    expect(threeLoaded).not.toHaveBeenCalled();
  });
});
