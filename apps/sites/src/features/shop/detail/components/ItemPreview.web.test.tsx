// @vitest-environment jsdom
import "../../test-setup";
import { readFileSync } from "node:fs";
import { join } from "node:path";
// The item preview on the web: the wearable-preview iframe decentraland.org's Shop embeds, mounted once with its final
// avatar and renderer, told later changes in place, and trusted only for messages its own frame sends.

import { Activity } from "react";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";

import type { CatalogItem } from "@shop/discovery/lib/catalogItem";
import { invalidateShopQueries, primeShopQuery } from "@shop/discovery/queryCache";
import { primeRemoteFlags } from "@dcl/one-ui/apps/shop/remote-flags";
import { resetMeasuredLinkForTests } from "../lib/previewDevice";
import ItemPreview, { ItemPreviewSession } from "./ItemPreview";

const PREVIEW = "https://wearable-preview.decentraland.org";
const ACCOUNT = "0x1111111111111111111111111111111111111111";
const MALE = "urn:decentraland:off-chain:base-avatars:BaseMale";
const FEMALE = "urn:decentraland:off-chain:base-avatars:BaseFemale";
const URN = "urn:decentraland:matic:collections-v2:0x0768847951fddd4e73e670800da26d953a77059b:0";

const env = vi.hoisted(() => ({
  account: null as string | null,
  device: "full" as "full" | "lite",
  profile: null as null | ((profile: unknown) => void),
  // Only the link left to decide: the device reads optimistic until the probe answers, which it never does here.
  linkUndecided: false,
  probes: 0,
}));

vi.mock("@dcl/one-ui/apps/shop/wallet-account", async (original) => ({ ...await original<typeof import("@dcl/one-ui/apps/shop/wallet-account")>(), useShopWallet: () => ({ account: env.account }) }));
vi.mock("../lib/pickRenderer", () => ({
  pickRenderer: (measuredMbps: number | null = null) =>
    env.linkUndecided && measuredMbps === null
      ? { renderer: "full", reason: "optimistic-default" }
      : { renderer: env.device, reason: env.device === "full" ? "connection-ok" : "mobile" },
}));
vi.mock("@web-core/connection-speed", () => ({
  measureDownlinkMbps: () => {
    env.probes += 1;
    return new Promise(() => {});
  },
}));
vi.mock("@web-core/catalyst/profile", () => ({
  fetchProfile: () => new Promise((resolve) => (env.profile = resolve)),
}));
vi.mock("@/features/wearable-preview/WearablePreview", () => ({
  default: () => {
    throw new Error("the web page must not draw the three.js scene");
  },
}));

const item = (over: Partial<CatalogItem> = {}) =>
  ({ id: "item-0", urn: URN, name: "Hoodie", category: "wearable", wearableCategory: "upper_body", thumbnail: "https://thumbs.example/hoodie.png", ...over }) as unknown as CatalogItem;

const frame = () => screen.queryByTitle("3D preview") as HTMLIFrameElement | null;
/** PreviewSurface's PREVIEW_REVEAL_CEILING_MS (its module is private to the Shop preview adapters). */
const PREVIEW_REVEAL_CEILING_MS = 20_000;
const params = () => new URL(frame()!.src).searchParams;
const thumb = () => screen.queryByRole("img", { name: "Hoodie" });

function fromPreview(data: unknown, source: Window | null = frame()!.contentWindow, origin = PREVIEW) {
  act(() => {
    window.dispatchEvent(new MessageEvent("message", { data, source, origin }));
  });
}

function flag(unity: boolean) {
  primeRemoteFlags({ "dapps-unity-wearable-preview": unity });
}

beforeEach(() => {
  env.account = null;
  env.device = "full";
  env.profile = null;
  env.linkUndecided = false;
  env.probes = 0;
  resetMeasuredLinkForTests();
  invalidateShopQueries();
  flag(true);
});
afterEach(() => {
  cleanup();
  primeRemoteFlags(null);
  vi.unstubAllGlobals();
});

describe("what the iframe mounts with", () => {
  test("a signed-out shopper sees the item worn by a default avatar, through Unity, under the thumbnail until it draws", () => {
    render(<ItemPreview item={item()} renderer="full" />);
    expect(frame()!.src.startsWith(`${PREVIEW}/?`)).toBe(true);
    expect(params().getAll("urn")).toEqual([URN]);
    expect(params().get("profile")).toBe("default");
    expect(params().get("bodyShape")).toBe(MALE);
    expect(params().get("type")).toBe("avatar");
    expect(params().get("emote")).toBe("fashion");
    expect(params().get("disableBackground")).toBe("true");
    expect(params().get("unity")).toBe("true");
    expect(params().get("mode")).toBe("marketplace");
    // Unity's own view switcher hidden: the page draws Figma's toggle over it once it has drawn.
    expect(params().get("hideControls")).toBe("true");
    expect(thumb()).not.toBeNull();
    expect(screen.queryByTestId("preview-toggle")).toBeNull();

    fromPreview({ type: "load", payload: { renderer: "unity" } });
    expect(thumb()).toBeNull();
    expect(screen.getByRole("radio", { name: "On avatar" }).getAttribute("aria-checked")).toBe("true");
  });

  test("the page's toggle over Unity shows the item alone in the same frame, by an update", () => {
    render(<ItemPreview item={item()} renderer="full" />);
    const first = frame();
    const posted = vi.spyOn(frame()!.contentWindow!, "postMessage");
    fromPreview({ type: "ready" });
    fromPreview({ type: "load", payload: { renderer: "unity" } });
    fireEvent.click(screen.getByRole("radio", { name: "Item" }));
    expect(frame()).toBe(first);
    const updates = posted.mock.calls.filter(([message]) => (message as { type?: string }).type === "update");
    expect(updates.at(-1)![0]).toMatchObject({ type: "update", payload: { options: { type: "wearable" } } });
    fromPreview({ type: "load", payload: { renderer: "unity" } });
    expect(frame()).toBe(first);
    expect(screen.getByRole("radio", { name: "Item" }).getAttribute("aria-checked")).toBe("true");
  });

  test("an emote through Unity keeps Unity's own controls: none hidden, and no toggle or playbar of the page's", () => {
    render(<ItemPreview item={item({ category: "emote" } as Partial<CatalogItem>)} renderer="full" />);
    expect(params().get("unity")).toBe("true");
    expect(params().has("hideControls")).toBe(false);
    fromPreview({ type: "load", payload: { renderer: "unity" } });
    expect(screen.queryByTestId("preview-toggle")).toBeNull();
    expect(screen.queryByRole("button", { name: "Play emote" })).toBeNull();
  });

  test("while the 3D preview loads, the thumbnail stands with a spinner under it, the frame hidden behind until it draws", () => {
    render(<ItemPreview item={item()} renderer="full" />);
    const surface = frame()!.closest(".shop-preview")!;
    // the frame is mounted and loading: ItemPreview.module.css hides it (opacity 0) while data-status is loading
    expect(surface.getAttribute("data-status")).toBe("loading");
    expect(surface.hasAttribute("data-hidden")).toBe(true);
    const pending = screen.getByTestId("preview-pending");
    expect(pending.getAttribute("role")).toBe("status");
    expect(pending.textContent).toBe("Loading 3D preview…");
    // hidden, the preview is inert: Tab and the pointer pass it by; the status line stays outside it
    expect(screen.getByTestId("preview-stage").hasAttribute("inert")).toBe(true);
    expect(screen.getByTestId("preview-stage").contains(pending)).toBe(false);

    fromPreview({ type: "load", payload: { renderer: "unity" } });
    expect(surface.getAttribute("data-status")).toBe("ready");
    expect(surface.hasAttribute("data-hidden")).toBe(false);
    expect(screen.queryByTestId("preview-pending")).toBeNull();
    expect(thumb()).toBeNull();
    expect(screen.getByTestId("preview-stage").hasAttribute("inert")).toBe(false);
  });

  test("the hidden preview's rule hides the frame, with no fade that would leave the box empty as the thumbnail goes", () => {
    // jsdom applies no CSS modules: the rule is read from the stylesheet, next to this file's tree
    const css = readFileSync(join(__dirname, "../../../../../../../library/ui/apps/shop/preview/ItemPreview.module.css"), "utf8");
    const rule = (selector: RegExp) => new RegExp(`${selector.source}[^{]*\\{([^}]*)\\}`).exec(css)?.[1] ?? "";
    expect(rule(/\[data-hidden\]/)).toMatch(/opacity:\s*0\b/);
    // the thumbnail over the preview never takes the pointer from it
    expect(rule(/\.thumb\[data-cover\]/)).toMatch(/pointer-events:\s*none\b/);
    // PreviewFrame's own frame fades its opacity: under the thumbnail's overlay it is switched off
    expect(rule(/\[data-overlay\] :is\(iframe, canvas\)/)).toMatch(/transition:\s*none\b/);
    expect(css).not.toMatch(/transition:[^;]*opacity/);
  });

  test("a renderer that takes over after a failure starts hidden with its own ceiling, not the failed one's", () => {
    vi.useFakeTimers();
    try {
      render(<ItemPreview item={item()} renderer="full" />);
      expect(params().get("unity")).toBe("true");
      const surface = () => frame()!.closest(".shop-preview")!;
      // Unity fails just before the ceiling: Babylon takes over in a new frame, hidden, with a full ceiling of its own
      act(() => {
        vi.advanceTimersByTime(PREVIEW_REVEAL_CEILING_MS - 1_000);
      });
      fromPreview({ type: "error", payload: { message: "unity failed" } });
      expect(params().has("unity")).toBe(false);
      expect(surface().getAttribute("data-status")).toBe("loading");
      expect(surface().hasAttribute("data-hidden")).toBe(true);
      act(() => {
        vi.advanceTimersByTime(2_000);
      });
      expect(surface().hasAttribute("data-hidden")).toBe(true);
      act(() => {
        vi.advanceTimersByTime(PREVIEW_REVEAL_CEILING_MS - 2_000);
      });
      expect(surface().hasAttribute("data-hidden")).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  test("a renderer that takes over after the ceiling passed starts hidden again, revealed by its own load", () => {
    vi.useFakeTimers();
    try {
      render(<ItemPreview item={item()} renderer="full" />);
      act(() => {
        vi.advanceTimersByTime(PREVIEW_REVEAL_CEILING_MS + 1_000);
      });
      expect(frame()!.closest(".shop-preview")!.hasAttribute("data-hidden")).toBe(false);
      fromPreview({ type: "error", payload: { message: "unity failed" } });
      const surface = frame()!.closest(".shop-preview")!;
      expect(params().has("unity")).toBe(false);
      expect(surface.hasAttribute("data-hidden")).toBe(true);
      expect(screen.getByTestId("preview-stage").hasAttribute("inert")).toBe(true);
      fromPreview({ type: "load", payload: { renderer: "babylon" } });
      expect(surface.getAttribute("data-status")).toBe("ready");
      expect(surface.hasAttribute("data-hidden")).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  test("a frame replaced in place on the same scene starts hidden with its own ceiling, revealed by its own load", () => {
    vi.useFakeTimers();
    try {
      render(<ItemPreview item={item()} renderer="full" />);
      fromPreview({ type: "ready" });
      act(() => {
        vi.advanceTimersByTime(PREVIEW_REVEAL_CEILING_MS + 1_000);
      });
      expect(frame()!.closest(".shop-preview")!.hasAttribute("data-hidden")).toBe(false);
      const first = frame()!.contentWindow;
      // Unity boots again before it ever drew: PreviewFrame replaces the iframe, same scene
      fromPreview({ type: "ready" });
      expect(frame()!.contentWindow).not.toBe(first);
      const surface = frame()!.closest(".shop-preview")!;
      expect(surface.getAttribute("data-status")).toBe("loading");
      expect(surface.hasAttribute("data-hidden")).toBe(true);
      expect(screen.getByTestId("preview-stage").hasAttribute("inert")).toBe(true);
      act(() => {
        vi.advanceTimersByTime(PREVIEW_REVEAL_CEILING_MS - 1);
      });
      expect(surface.hasAttribute("data-hidden")).toBe(true);
      fromPreview({ type: "load", payload: { renderer: "unity" } });
      expect(surface.getAttribute("data-status")).toBe("ready");
      expect(surface.hasAttribute("data-hidden")).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  test("a frame replaced in place that never draws is revealed at its own ceiling", () => {
    vi.useFakeTimers();
    try {
      render(<ItemPreview item={item()} renderer="full" />);
      fromPreview({ type: "ready" });
      act(() => {
        vi.advanceTimersByTime(PREVIEW_REVEAL_CEILING_MS - 1_000);
      });
      fromPreview({ type: "ready" });
      const surface = frame()!.closest(".shop-preview")!;
      act(() => {
        vi.advanceTimersByTime(2_000);
      });
      expect(surface.hasAttribute("data-hidden")).toBe(true);
      act(() => {
        vi.advanceTimersByTime(PREVIEW_REVEAL_CEILING_MS - 2_000);
      });
      expect(surface.hasAttribute("data-hidden")).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  test("a Babylon frame that never reports shows as it is past the ceiling, no longer hidden or inert", () => {
    vi.useFakeTimers();
    try {
      flag(false);
      render(<ItemPreview item={item()} renderer="full" />);
      const surface = frame()!.closest(".shop-preview")!;
      expect(surface.hasAttribute("data-hidden")).toBe(true);
      act(() => {
        vi.advanceTimersByTime(PREVIEW_REVEAL_CEILING_MS - 1);
      });
      expect(surface.hasAttribute("data-hidden")).toBe(true);
      act(() => {
        vi.advanceTimersByTime(1);
      });
      expect(surface.getAttribute("data-status")).toBe("loading");
      expect(surface.hasAttribute("data-hidden")).toBe(false);
      expect(screen.getByTestId("preview-stage").hasAttribute("inert")).toBe(false);
      expect(screen.queryByTestId("preview-pending")).toBeNull();
      // the thumbnail stays over it at full size, as before this loading state
      expect(thumb()).not.toBeNull();
      fromPreview({ type: "load", payload: { renderer: "babylon" } });
      expect(thumb()).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  test("the thumbnail alone, before the preview is mounted, has no spinner", () => {
    env.linkUndecided = true;
    render(<ItemPreview item={item()} />);
    expect(frame()).toBeNull();
    expect(thumb()).not.toBeNull();
    expect(screen.queryByTestId("preview-pending")).toBeNull();
  });

  test("with the flag off, or on a lighter device, it asks for Babylon", () => {
    flag(false);
    const view = render(<ItemPreview item={item()} renderer="full" />);
    expect(params().has("unity")).toBe(false);
    view.unmount();

    flag(true);
    env.device = "lite";
    render(<ItemPreview item={item()} />);
    expect(params().has("unity")).toBe(false);
  });

  test("a signed-in shopper waits for their profile, then sees the item on their own avatar", async () => {
    env.account = ACCOUNT;
    render(<ItemPreview item={item()} renderer="full" />);
    expect(frame()).toBeNull();
    await act(async () => {
      await vi.waitFor(() => expect(env.profile).not.toBeNull());
      env.profile!({ avatar: { bodyShape: FEMALE, wearables: [] } });
    });
    expect(params().get("profile")).toBe(ACCOUNT);
    expect(params().has("bodyShape")).toBe(false);
  });

  test("an avatar whose body cannot wear the item gives way to a default one, with a note", async () => {
    env.account = ACCOUNT;
    render(<ItemPreview item={item({ gender: "male" } as Partial<CatalogItem>)} renderer="full" />);
    await act(async () => {
      await vi.waitFor(() => expect(env.profile).not.toBeNull());
      env.profile!({ avatar: { bodyShape: FEMALE, wearables: [] } });
    });
    expect(params().get("profile")).toBe("default");
    expect(params().get("bodyShape")).toBe(MALE);
    expect(screen.getByTestId("preview-pending")).toBeTruthy();
    expect(screen.queryByTestId("shape-note")).toBeNull();
    fromPreview({ type: "load" });
    expect(screen.queryByTestId("preview-pending")).toBeNull();
    expect(screen.getByTestId("shape-note")).toBeTruthy();
  });

  test("a testnet item is read from the testnet preview", () => {
    render(<ItemPreview item={item({ urn: "urn:decentraland:amoy:collections-v2:0xabc:0" })} renderer="full" />);
    expect(frame()!.src.startsWith("https://wearable-preview.decentraland.zone/?")).toBe(true);
    expect(params().get("env")).toBe("dev");
  });

  test("a flags file that cannot be read leaves the preview on Babylon, not waiting", async () => {
    primeRemoteFlags(null);
    vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new Error("flags down")));
    render(<ItemPreview item={item()} renderer="full" />);
    await vi.waitFor(() => expect(frame()).not.toBeNull());
    expect(params().has("unity")).toBe(false);
  });

  test("a lighter device mounts Babylon without waiting for the flags file", () => {
    primeRemoteFlags(null);
    vi.stubGlobal("fetch", vi.fn(() => new Promise(() => {})));
    env.device = "lite";
    render(<ItemPreview item={item()} />);
    expect(frame()).not.toBeNull();
    expect(params().has("unity")).toBe(false);
  });

  test("while the link probe runs, only the thumbnail shows: no frame, and no Show 3D button it could not act on", () => {
    env.linkUndecided = true;
    render(<ItemPreview item={item()} />);
    expect(env.probes).toBe(1);
    expect(thumb()).not.toBeNull();
    expect(frame()).toBeNull();
    expect(screen.queryByTestId("show-3d")).toBeNull();
  });

  test("a NAME, which has no preview, never pays for the link probe", () => {
    env.linkUndecided = true;
    render(<ItemPreview item={item({ category: "ens" } as Partial<CatalogItem>)} />);
    expect(env.probes).toBe(0);
    expect(frame()).toBeNull();
  });

  test("a NAME, which has no image, shows its art in the preview's place", () => {
    render(<ItemPreview item={item({ category: "ens", name: "jedinotaur", thumbnail: "" } as Partial<CatalogItem>)} />);
    const art = screen.getByRole("img", { name: "jedinotaur.dcl.eth" });
    expect(art).toHaveTextContent(/^jedinotaurDCL\.ETH$/);
    expect(art.getAttribute("style")).toContain("linear-gradient");
    expect(frame()).toBeNull();
    expect(screen.queryByTestId("show-3d")).toBeNull();
  });

  test("an emote plays on the avatar, with no view type and a closer wheel zoom", () => {
    flag(false);
    render(<ItemPreview item={item({ category: "emote" } as Partial<CatalogItem>)} renderer="full" />);
    expect(params().has("type")).toBe(false);
    expect(params().has("emote")).toBe(false);
    expect(params().get("wheelZoom")).toBe("1.5");
  });
});

describe("talking to the iframe", () => {
  test("a frame that boots again after a view switch is told the current view again, not left on its mount URL's", () => {
    flag(false);
    render(<ItemPreview item={item()} renderer="full" />);
    const posted = vi.spyOn(frame()!.contentWindow!, "postMessage");
    fromPreview({ type: "ready" });
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    fireEvent.click(screen.getByRole("radio", { name: "Item" }));
    const updates = () => posted.mock.calls.filter(([message]) => (message as { type?: string }).type === "update");
    expect(updates()).toHaveLength(1);

    // The frame reloads itself: it boots from its mount URL, the avatar view.
    fromPreview({ type: "ready" });
    expect(updates()).toHaveLength(2);
    expect(updates().at(-1)![0]).toMatchObject({ type: "update", payload: { options: { type: "wearable" } } });
  });

  test("a frame that boots again with nothing changed since its mount is not sent an update", () => {
    // Babylon: a Unity frame that boots again is replaced instead (PreviewFrame).
    flag(false);
    render(<ItemPreview item={item()} renderer="full" />);
    const posted = vi.spyOn(frame()!.contentWindow!, "postMessage");
    fromPreview({ type: "ready" });
    fromPreview({ type: "ready" });
    expect(posted).not.toHaveBeenCalled();
  });

  test("the item alone failing where the avatar had drawn goes back to the avatar, in a fresh frame with its controls", () => {
    flag(false);
    render(<ItemPreview item={item()} renderer="full" />);
    const first = frame();
    fromPreview({ type: "ready" });
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    fireEvent.click(screen.getByRole("radio", { name: "Item" }));
    fromPreview({ type: "error", payload: { message: "no item alone" } });

    expect(frame()).not.toBe(first);
    expect(params().get("type")).toBe("avatar");
    expect(thumb()).not.toBeNull();
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    expect(screen.getByRole("radio", { name: "On avatar" }).getAttribute("aria-checked")).toBe("true");
  });

  test("signing in with the preview open mounts a new frame for the shopper, covered until it draws", async () => {
    flag(false);
    const view = render(<ItemPreview item={item()} renderer="full" />);
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    expect(screen.queryByTestId("preview-toggle")).not.toBeNull();

    env.account = ACCOUNT;
    view.rerender(<ItemPreview item={item()} renderer="full" />);
    await act(async () => {
      await vi.waitFor(() => expect(env.profile).not.toBeNull());
      env.profile!({ avatar: { bodyShape: MALE, wearables: [] } });
    });
    expect(params().get("profile")).toBe(ACCOUNT);
    expect(thumb()).not.toBeNull();
    expect(screen.queryByTestId("preview-toggle")).toBeNull();
  });

  test("signing in and out before the profile is read mounts a new guest frame, covered until it draws", () => {
    flag(false);
    const view = render(<ItemPreview item={item()} renderer="full" />);
    const first = frame();
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    expect(thumb()).toBeNull();

    env.account = ACCOUNT;
    view.rerender(<ItemPreview item={item()} renderer="full" />);
    expect(frame()).toBeNull();
    env.account = null;
    view.rerender(<ItemPreview item={item()} renderer="full" />);

    expect(frame()).not.toBeNull();
    expect(frame()).not.toBe(first);
    expect(thumb()).not.toBeNull();
    expect(screen.queryByTestId("preview-toggle")).toBeNull();
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    expect(thumb()).toBeNull();
  });

  test("with the profile already read, signing in and out before the account's frame draws covers the new guest frame", () => {
    flag(false);
    primeShopQuery(["wearer-profile", ACCOUNT], { avatar: { bodyShape: MALE, wearables: [] } });
    const view = render(<ItemPreview item={item()} renderer="full" />);
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    expect(thumb()).toBeNull();

    env.account = ACCOUNT;
    view.rerender(<ItemPreview item={item()} renderer="full" />);
    expect(params().get("profile")).toBe(ACCOUNT);
    env.account = null;
    view.rerender(<ItemPreview item={item()} renderer="full" />);

    expect(params().get("profile")).toBe("default");
    expect(thumb()).not.toBeNull();
    expect(screen.queryByTestId("preview-toggle")).toBeNull();
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    expect(thumb()).toBeNull();
  });

  test("a Unity request that drew with Babylon goes back to the avatar when the item alone fails, not to the item again", () => {
    render(<ItemPreview item={item()} renderer="full" />);
    expect(params().get("unity")).toBe("true");
    fromPreview({ type: "ready" });
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    fireEvent.click(screen.getByRole("radio", { name: "Item" }));
    fromPreview({ type: "error", payload: { message: "no item alone" } });

    expect(params().get("type")).toBe("avatar");
    expect(thumb()).not.toBeNull();
  });

  test("a new item starts over: avatar view, and Unity tried again after the last item fell back", () => {
    const view = render(<ItemPreview item={item()} renderer="full" />);
    fromPreview({ type: "error", payload: { message: "unity failed" } });
    expect(params().has("unity")).toBe(false);

    const next = "urn:decentraland:matic:collections-v2:0x0768847951fddd4e73e670800da26d953a77059b:1";
    view.rerender(<ItemPreview item={item({ id: "item-1", urn: next })} renderer="full" />);
    expect(params().get("unity")).toBe("true");
    expect(params().get("type")).toBe("avatar");
  });

  test("over Babylon the page's view switch reloads the scene in place, as the item alone", () => {
    flag(false);
    render(<ItemPreview item={item()} renderer="full" />);
    const win = frame()!.contentWindow!;
    const posted = vi.spyOn(win, "postMessage");
    fromPreview({ type: "ready" });
    fromPreview({ type: "load", payload: { renderer: "babylon" } });

    fireEvent.click(screen.getByRole("radio", { name: "Item" }));
    expect(frame()!.contentWindow).toBe(win);
    const [message, origin] = posted.mock.calls.at(-1)!;
    expect(origin).toBe(PREVIEW);
    expect(message).toMatchObject({ type: "update", payload: { options: { type: "wearable", urns: [URN] } } });
    expect((message as { payload: { options: { profile?: string } } }).payload.options.profile).toBeUndefined();
    // The thumbnail covers the reload until the preview says it has drawn again; the frame, which drew the avatar, is
    // hidden and inert again meanwhile.
    expect(thumb()).not.toBeNull();
    expect(frame()!.closest(".shop-preview")!.getAttribute("data-status")).toBe("loading");
    expect(screen.getByTestId("preview-stage").hasAttribute("inert")).toBe(true);
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    expect(thumb()).toBeNull();
    expect(screen.getByTestId("preview-stage").hasAttribute("inert")).toBe(false);
  });

  test("over Babylon an emote's play button asks the preview's controller to play it again", () => {
    flag(false);
    render(<ItemPreview item={item({ category: "emote" } as Partial<CatalogItem>)} renderer="full" />);
    const posted = vi.spyOn(frame()!.contentWindow!, "postMessage");
    fromPreview({ type: "ready" });
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    fireEvent.click(screen.getByRole("button", { name: "Play emote" }));
    expect(posted.mock.calls.at(-1)![0]).toMatchObject({ type: "controller_request", payload: { namespace: "emote", method: "play" } });
  });

  test("Unity failing to load falls back to Babylon in a new iframe", () => {
    render(<ItemPreview item={item()} renderer="full" />);
    expect(params().get("unity")).toBe("true");
    fromPreview({ type: "error", payload: { message: "unity failed" } });
    expect(frame()).not.toBeNull();
    expect(params().has("unity")).toBe(false);
  });

  test("Unity that neither draws nor fails within 45 seconds gives way to Babylon", () => {
    vi.useFakeTimers();
    try {
      render(<ItemPreview item={item()} renderer="full" />);
      expect(params().get("unity")).toBe("true");
      fromPreview({ type: "ready" });
      act(() => vi.advanceTimersByTime(45_000));
      expect(params().has("unity")).toBe(false);
      expect(thumb()).not.toBeNull();

      // Babylon is given no timeout: it says when it fails.
      act(() => vi.advanceTimersByTime(10 * 60_000));
      expect(frame()).not.toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  test("Babylon failing leaves the thumbnail with the unavailable note", () => {
    flag(false);
    render(<ItemPreview item={item()} renderer="full" />);
    fromPreview({ type: "error", payload: { message: "not found" } });
    expect(frame()).toBeNull();
    expect(thumb()).not.toBeNull();
    expect(screen.getByRole("status")).toBeTruthy();
  });

  test("under Unity a drawn frame that boots again shows the thumbnail until its replacement draws", () => {
    render(<ItemPreview item={item()} renderer="full" />);
    fromPreview({ type: "ready" });
    fromPreview({ type: "load", payload: { renderer: "unity" } });
    expect(thumb()).toBeNull();
    const first = frame()!.contentWindow;

    fromPreview({ type: "ready" });
    expect(frame()!.contentWindow).not.toBe(first);
    expect(thumb()).not.toBeNull();
    fromPreview({ type: "ready" });
    fromPreview({ type: "load", payload: { renderer: "unity" } });
    expect(thumb()).toBeNull();
  });

  test("messages from another window or origin are ignored", () => {
    render(<ItemPreview item={item()} renderer="full" />);
    fromPreview({ type: "load", payload: { renderer: "unity" } }, window);
    fromPreview({ type: "load", payload: { renderer: "unity" } }, frame()!.contentWindow, "https://evil.example");
    expect(thumb()).not.toBeNull();
  });
});

describe("the Bevy avatar preview", () => {
  const bevy = (unity: boolean) => primeRemoteFlags({ "dapps-unity-wearable-preview": unity, "dapps-shop-bevy-avatar-preview": true });
  const fromBevy = (data: unknown) => fromPreview(data, frame()!.contentWindow, window.location.origin);

  describe("between product pages", () => {
    const product = (urn: string, category: CatalogItem["category"] = "wearable") => (
      <ItemPreviewSession>
        <ItemPreview key={urn} item={item({ urn, category })} renderer="full" />
      </ItemPreviewSession>
    );
    const second = URN.replace(/:0$/, ":1");
    const loaded = () => {
      fromBevy({ type: "ready" });
      fromBevy({ type: "load", payload: { renderer: "bevy" } });
    };

    beforeEach(() => {
      bevy(true);
      // jsdom can check node identity and the loading gate. It recreates the window on insertion.
      const original = Object.getOwnPropertyDescriptor(Element.prototype, "moveBefore");
      Object.defineProperty(Element.prototype, "moveBefore", { configurable: true, value: Node.prototype.insertBefore });
      return () => {
        if (original) Object.defineProperty(Element.prototype, "moveBefore", original);
        else Reflect.deleteProperty(Element.prototype, "moveBefore");
      };
    });

    test("keeps a finished frame covered until the new product draws and drops it on route exit", () => {
      const view = render(product(URN));
      const first = frame()!;
      loaded();
      view.rerender(product(second));
      expect(frame()).toBe(first);
      expect(thumb()).not.toBeNull();
      fromBevy({ type: "load", payload: { renderer: "bevy" } });
      expect(thumb()).toBeNull();
      view.unmount();
      expect(first.isConnected).toBe(false);
    });

    test("keeps a paused frame sized while waiting for an emote and clears the wearable options", () => {
      vi.useFakeTimers();
      try {
        const view = render(product(URN));
        const first = frame()!;
        loaded();
        vi.spyOn(first, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 860, 620));
        const pause = vi.spyOn(first.contentWindow!, "postMessage");
        view.rerender(<ItemPreviewSession>{null}</ItemPreviewSession>);
        expect(pause).toHaveBeenCalledWith(
          expect.objectContaining({ type: "controller_request", payload: expect.objectContaining({ method: "pause" }) }),
          window.location.origin,
        );
        const host = first.parentElement!;
        expect(host.hidden).toBe(false);
        expect(host.hasAttribute("inert")).toBe(true);
        expect([host.style.width, host.style.height]).toEqual(["860px", "620px"]);
        act(() => vi.advanceTimersByTime(250));
        const post = vi.fn();
        Object.defineProperty(Element.prototype, "moveBefore", {
          configurable: true,
          value(this: Element, node: HTMLIFrameElement, ref: Node | null) {
            this.insertBefore(node, ref);
            vi.spyOn(node.contentWindow!, "postMessage").mockImplementation(post);
          },
        });
        view.rerender(product(second, "emote"));
        act(() => vi.advanceTimersByTime(500));
        expect(frame()).toBe(first);
        expect(post).toHaveBeenCalledTimes(1);
        const [{ type, payload }, origin] = post.mock.calls[0]!;
        expect([type, origin]).toEqual(["update", window.location.origin]);
        for (const key of params().keys()) {
          if (key !== "mode") expect(payload.options).toHaveProperty(key === "urn" ? "urns" : key);
        }
        expect(payload.options.urns).toEqual([second]);
        expect(payload.options).toHaveProperty("type", undefined);
        expect(payload.options).toHaveProperty("emote", undefined);
      } finally {
        vi.useRealTimers();
      }
    });

    test("retires the engine after eight scenes", () => {
      const view = render(product(URN));
      const first = frame();
      loaded();
      for (let i = 1; i < 8; i++) {
        view.rerender(product(URN.replace(/:0$/, `:${i}`)));
        expect(frame()).toBe(first);
        fromBevy({ type: "load", payload: { renderer: "bevy" } });
      }
      view.rerender(product(URN));
      expect(frame()).not.toBe(first);
      expect(first!.isConnected).toBe(false);
    });

    test("a third product opened before the second draws cannot receive the second's answer", () => {
      const view = render(product(URN));
      loaded();
      view.rerender(product(second));
      const pending = frame()!;
      const source = pending.contentWindow;
      view.rerender(product(URN));
      expect(frame()).not.toBe(pending);
      fromPreview({ type: "load", payload: { renderer: "bevy" } }, source, window.location.origin);
      expect(thumb()).not.toBeNull();
      loaded();
      expect(thumb()).toBeNull();
    });

    test("a signed-in shopper starts a fresh frame after an anonymous preview", async () => {
      vi.useFakeTimers();
      try {
        const view = render(product(URN));
        const first = frame()!;
        loaded();
        env.account = ACCOUNT;
        view.rerender(product(second));
        await act(async () => {
          await vi.waitFor(() => expect(env.profile).not.toBeNull());
          expect(first.isConnected).toBe(true);
          env.profile!({ avatar: { bodyShape: MALE, wearables: [] } });
        });
        expect(frame()).not.toBe(first);
        expect(params().get("profile")).toBe(ACCOUNT);
        const signedIn = frame();
        loaded();
        env.account = null;
        view.rerender(product(URN));
        expect(frame()).not.toBe(signedIn);
        expect(params().get("profile")).toBe("default");
      } finally {
        vi.useRealTimers();
      }
    });

    test("discards the engine when the next product has no 3D preview", () => {
      vi.useFakeTimers();
      try {
        const view = render(product(URN));
        const first = frame()!;
        loaded();
        view.rerender(<ItemPreviewSession>{null}</ItemPreviewSession>);
        expect(first.isConnected).toBe(true);
        act(() => vi.advanceTimersByTime(500));
        expect(first.isConnected).toBe(false);
      } finally {
        vi.useRealTimers();
      }
    });

    test("showing a hidden product after its frame expires accepts the new boot once", () => {
      vi.useFakeTimers();
      try {
        const page = (mode: "visible" | "hidden") => (
          <ItemPreviewSession>
            <Activity mode={mode}>
              <ItemPreview item={item()} renderer="full" />
            </Activity>
          </ItemPreviewSession>
        );
        const view = render(page("visible"));
        const first = frame();
        loaded();
        view.rerender(page("hidden"));
        act(() => vi.advanceTimersByTime(501));
        view.rerender(page("visible"));
        const next = frame();
        expect(next).not.toBe(first);
        loaded();
        expect(frame()).toBe(next);
        expect(thumb()).toBeNull();
      } finally {
        vi.useRealTimers();
      }
    });

    test("changing networks requires a new frame", () => {
      const view = render(product(URN));
      const first = frame();
      loaded();
      view.rerender(product(second.replace(":matic:", ":amoy:")));
      expect(frame()).not.toBe(first);
      expect(params().get("env")).toBe("dev");
    });
  });

  test("with its flag on, the item page draws with Bevy in marketplace mode, which draws Figma's view toggle itself: its controls stay and the page draws none over them", () => {
    bevy(true);
    render(<ItemPreview item={item()} renderer="full" />);
    expect(frame()!.src.startsWith(`${window.location.origin}/avatar-preview/?`)).toBe(true);
    expect(params().get("mode")).toBe("marketplace");
    expect(params().get("profile")).toBe("default");
    expect(params().get("type")).toBe("avatar");
    expect(params().has("unity")).toBe(false);
    expect(params().has("hideControls")).toBe(false);
    fromBevy({ type: "load", payload: { renderer: "bevy" } });
    expect(thumb()).toBeNull();
    expect(screen.queryByTestId("preview-toggle")).toBeNull();
  });

  test("an emote leaves Bevy its own controls, its playback among them: no framing that hides them, and no second playbar", () => {
    bevy(false);
    render(<ItemPreview item={item({ category: "emote" } as Partial<CatalogItem>)} renderer="full" />);
    for (const hides of ["wheelZoom", "zoom", "hideControls", "camera", "showThumbnailBoundaries"]) expect(params().has(hides)).toBe(false);
    fromBevy({ type: "ready" });
    fromBevy({ type: "load", payload: { renderer: "bevy" } });
    expect(screen.queryByRole("button", { name: "Play emote" })).toBeNull();
  });

  test("Bevy failing gives way to Unity, then Babylon; a new item tries Bevy again", () => {
    bevy(true);
    const view = render(<ItemPreview item={item()} renderer="full" />);
    fromBevy({ type: "error", payload: { message: "renderer failed to start" } });
    expect(frame()!.src.startsWith(`${PREVIEW}/?`)).toBe(true);
    expect(params().get("unity")).toBe("true");
    fromPreview({ type: "error", payload: { message: "unity failed" } });
    expect(params().has("unity")).toBe(false);
    expect(frame()!.src.startsWith(`${PREVIEW}/?`)).toBe(true);

    view.rerender(<ItemPreview item={item({ urn: "urn:decentraland:matic:collections-v2:0x0768847951fddd4e73e670800da26d953a77059b:1" } as Partial<CatalogItem>)} renderer="full" />);
    expect(frame()!.src.startsWith(`${window.location.origin}/avatar-preview/?`)).toBe(true);
  });

  test("an item whose model fails after `started` falls back for this item only, as any Bevy error does; the next item draws with Bevy", () => {
    bevy(true);
    const view = render(<ItemPreview item={item()} renderer="full" />);
    fromBevy({ type: "ready" });
    fromBevy({ type: "started" });
    fromBevy({ type: "error", payload: { message: `the requested item's model could not be loaded: ${URN}` } });
    expect(frame()!.src.startsWith(`${PREVIEW}/?`)).toBe(true);
    expect(params().get("unity")).toBe("true");

    const next = "urn:decentraland:matic:collections-v2:0x0768847951fddd4e73e670800da26d953a77059b:1";
    view.rerender(<ItemPreview item={item({ id: "item-1", urn: next })} renderer="full" />);
    expect(frame()!.src.startsWith(`${window.location.origin}/avatar-preview/?`)).toBe(true);
    expect(params().getAll("urn")).toEqual([next]);
    fromBevy({ type: "ready" });
    fromBevy({ type: "started" });
    fromBevy({ type: "load", payload: { renderer: "bevy" } });
    expect(screen.queryByRole("img", { name: "Hoodie" })).toBeNull();
  });

  test("an error after Bevy drew gives way to Unity as before, `started` or not", () => {
    bevy(true);
    const view = render(<ItemPreview item={item()} renderer="full" />);
    fromBevy({ type: "ready" });
    fromBevy({ type: "started" });
    fromBevy({ type: "load", payload: { renderer: "bevy" } });
    const next = "urn:decentraland:matic:collections-v2:0x0768847951fddd4e73e670800da26d953a77059b:1";
    view.rerender(<ItemPreview item={item({ id: "item-1", urn: next })} renderer="full" />);
    fromBevy({ type: "error", payload: { message: "could not load body" } });
    expect(frame()!.src.startsWith(`${PREVIEW}/?`)).toBe(true);
    expect(params().get("unity")).toBe("true");
  });
});
