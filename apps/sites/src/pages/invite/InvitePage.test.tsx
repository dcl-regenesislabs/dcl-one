// @vitest-environment jsdom
import "@/features/shop/test-setup";
import type { ReactNode } from "react";
import { renderToString } from "react-dom/server";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { docsUrl } from "@web-core/docs";

import { readStoredReferrer, storeReferrer } from "@/core/lib/referrer";

import { InvitePage } from "./InvitePage";
import { referralUrl } from "./referral-url";

vi.hoisted(() =>
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshReg$: () => {},
    $RefreshSig$: () => (type: unknown) => type,
  }),
);

const layout = vi.hoisted(() => vi.fn());
vi.mock("@/features/components/chrome/SitesLayout", () => ({
  default: ({ children, ...props }: { children?: ReactNode; hideNav?: boolean }) => {
    layout(props);
    return <>{children}</>;
  },
}));
// The wearable-preview component, which lazy-loads the in-page three.js renderer: the factory runs only if something
// imports it. Only this page's own imports are covered: the layout, which imports it too, is mocked here.
const threeLoaded = vi.hoisted(() => vi.fn());
vi.mock("@/features/wearable-preview/WearablePreview", () => {
  threeLoaded();
  return { default: () => null };
});
// The device rule is the stage's input; a full device with WebGL.
vi.mock("@/features/shop/detail/lib/pickRenderer", () => ({ pickRenderer: () => ({ renderer: "full", reason: "connection-ok" }) }));
vi.mock("@dcl/one-ui", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@dcl/one-ui")>()),
  AnimatedBackground: () => null,
}));

const ADDRESS = "0xAbCdEf0123456789aBcDeF0123456789AbCdEf01";

// Loaded once up front, so a page that asks for the stage gets it within a tick in every test.
beforeAll(async () => {
  await import("@/features/shop/detail/components/AvatarStage");
});

afterEach(() => {
  cleanup();
  layout.mockReset();
  window.sessionStorage.clear();
  window.localStorage.clear();
});

const avatarSlots = (container: HTMLElement) =>
  Array.from(container.querySelectorAll("[data-invite-avatar]"), (slot) => slot.childElementCount);
const frames = () => Array.from(document.querySelectorAll<HTMLIFrameElement>("iframe[title='3D preview']"));

describe("when the invite page renders", () => {
  describe("and the inviter resolved to a wallet", () => {
    it("should show the landing without the site navigation", () => {
      render(<InvitePage referrerName="Jane" referrerAddress={ADDRESS} />);
      expect(layout).toHaveBeenCalledWith(expect.objectContaining({ hideNav: true }));
      expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Jane invited you to join Decentraland");
    });

    it("should send both calls to action to the sign-in with the lowercased wallet as referrer", () => {
      render(<InvitePage referrerName="Jane" referrerAddress={ADDRESS} />);
      const expected = referralUrl(ADDRESS.toLowerCase());
      expect(screen.getByRole("link", { name: "JOIN NOW" }).getAttribute("href")).toBe(expected);
      expect(screen.getByRole("link", { name: "JOIN FREE" }).getAttribute("href")).toBe(expected);
    });

    it("should draw the inviter's avatar with the Bevy preview, without controls or background, once mounted in the browser", async () => {
      render(<InvitePage referrerName="Jane" referrerAddress={ADDRESS} />);
      await waitFor(() => expect(frames()).toHaveLength(1));
      const url = new URL(frames()[0]!.src);
      expect(url.origin + url.pathname).toBe(`${window.location.origin}/avatar-preview/`);
      expect(url.searchParams.get("profile")).toBe(ADDRESS.toLowerCase());
      expect(url.searchParams.get("disableBackground")).toBe("true");
      expect(url.searchParams.get("hideControls")).toBe("true");
      expect(url.searchParams.get("disableLoader")).toBe("true");
      // Decorative: out of the Tab order and the accessibility tree.
      expect(frames()[0]!.closest("[inert]")?.getAttribute("aria-hidden")).toBe("true");
      expect(url.searchParams.get("zoom")).toBe("24");
      expect(url.searchParams.get("mode")).toBe("marketplace");
      expect(url.searchParams.has("disableAutoRotate")).toBe(false);
    });

    it("should leave the box out of reach of the pointer", async () => {
      render(<InvitePage referrerName="Jane" referrerAddress={ADDRESS} />);
      await waitFor(() => expect(frames()).toHaveLength(1));
      expect(frames()[0]!.closest<HTMLElement>("[style*='pointer-events']")?.style.pointerEvents).toBe("none");
    });

    it("should fade the box's sides and bottom so the preview's shadow has no hard edge", async () => {
      render(<InvitePage referrerName="Jane" referrerAddress={ADDRESS} />);
      await waitFor(() => expect(frames()).toHaveLength(1));
      const mask = frames()[0]!.closest<HTMLElement>("[style*='pointer-events']")!.style;
      expect(`${mask.maskImage}${mask.getPropertyValue("-webkit-mask-image")}`).toMatch(/to right.*to bottom/);
      // The layers must intersect: added together, the opaque bottom layer would cancel the side fades.
      expect(mask.maskComposite).toBe("intersect");
      expect(mask.getPropertyValue("-webkit-mask-composite")).toBe("source-in");
    });

    it("should not import the wearable-preview component that loads the in-page three.js renderer", async () => {
      render(<InvitePage referrerName="Jane" referrerAddress={ADDRESS} />);
      await waitFor(() => expect(frames()).toHaveLength(1));
      expect(threeLoaded).not.toHaveBeenCalled();
    });

    it("should leave the avatar out of the server's HTML", () => {
      const html = renderToString(<InvitePage referrerName="Jane" referrerAddress={ADDRESS} />);
      expect(html).toContain("Jane");
      expect(html).not.toContain("<iframe");
    });

    it("should link the questions to the player FAQs in the docs", () => {
      render(<InvitePage referrerName="Jane" referrerAddress={ADDRESS} />);
      expect(screen.getByRole("link", { name: "see more" }).getAttribute("href")).toBe(docsUrl("player/faqs"));
    });
  });

  describe("and the inviter's wallet has no name", () => {
    it("should show the title alone and still draw the avatar", async () => {
      render(<InvitePage referrerName={null} referrerAddress={ADDRESS} />);
      expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("invited you to join Decentraland");
      await waitFor(() => expect(frames()).toHaveLength(1));
      expect(new URL(frames()[0]!.src).searchParams.get("profile")).toBe(ADDRESS.toLowerCase());
    });
  });

  describe("and the inviter lookup failed", () => {
    it("should show the title alone and send the calls to action to the sign-in without a referrer", () => {
      render(<InvitePage referrerName={null} referrerAddress={null} />);
      expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("invited you to join Decentraland");
      expect(screen.getByRole("link", { name: "JOIN NOW" }).getAttribute("href")).toBe(referralUrl(""));
    });

    it("should draw no avatar", async () => {
      const { container } = render(<InvitePage referrerName={null} referrerAddress={null} />);
      // Long enough for the preloaded renderer to have mounted, had the page asked for it.
      await act(() => new Promise((resolve) => setTimeout(resolve, 20)));
      expect(avatarSlots(container)).toEqual([0, 0]);
      expect(frames()).toHaveLength(0);
    });

    it("should not erase an earlier stored inviter", () => {
      const earlier = "0x1111111111111111111111111111111111111111";
      storeReferrer(earlier);
      render(<InvitePage referrerName={null} referrerAddress={null} />);
      expect(readStoredReferrer()).toBe(earlier);
    });
  });

  it("should replace an earlier stored inviter when opening a valid invite page", () => {
    const earlier = "0x1111111111111111111111111111111111111111";
    storeReferrer(earlier);
    render(<InvitePage referrerName="Jane" referrerAddress={ADDRESS} />);
    expect(readStoredReferrer()).toBe(ADDRESS.toLowerCase());
  });

  it("should link straight to /download on desktop when directDownload is enabled", () => {
    render(<InvitePage referrerName="Jane" referrerAddress={ADDRESS} directDownload />);
    const expected = referralUrl(ADDRESS.toLowerCase(), { directDownload: true });
    expect(screen.getByRole("link", { name: "JOIN NOW" }).getAttribute("href")).toBe(expected);
    expect(screen.getByRole("link", { name: "JOIN FREE" }).getAttribute("href")).toBe(expected);
  });
});
