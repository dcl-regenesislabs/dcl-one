// @vitest-environment jsdom
import "../../test-setup";
// The stage the fitting room and the outfit pages draw their avatar on: which renderer it asks for, what covers it, and
// where it goes when a renderer fails.

import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";

import { primeRemoteFlags } from "@dcl/one-ui/apps/shop/remote-flags";
import AvatarStage from "./AvatarStage";
import type { PreviewFrameOptions } from "@dcl/one-ui/apps/shop/preview";

const PREVIEW = "https://wearable-preview.decentraland.org";
const HOODIE = "urn:decentraland:matic:collections-v2:0x0768847951fddd4e73e670800da26d953a77059b:0";
const HAT = "urn:decentraland:matic:collections-v2:0x0768847951fddd4e73e670800da26d953a77059b:1";
const MALE = "urn:decentraland:off-chain:base-avatars:BaseMale";

const env = vi.hoisted(() => ({ device: "full" as "full" | "lite", reason: "connection-ok" }));
vi.mock("../lib/pickRenderer", () => ({ pickRenderer: () => ({ renderer: env.device, reason: env.reason }) }));

type StageOptions = Omit<PreviewFrameOptions, "unity" | "unityMode">;
const OUTFIT: StageOptions = { urns: [HOODIE], profile: "default", bodyShape: MALE, type: "avatar", emote: "fashion", disableBackground: true };

const frame = () => screen.queryByTitle("3D preview") as HTMLIFrameElement | null;
const params = () => new URL(frame()!.src).searchParams;
const cover = () => screen.queryByTestId("cover");

function fromPreview(data: unknown) {
  act(() => {
    window.dispatchEvent(new MessageEvent("message", { data, source: frame()!.contentWindow, origin: PREVIEW }));
  });
}

function stage(options: StageOptions = OUTFIT, extra: { unavailable?: React.ReactNode } = {}) {
  const element = (next: StageOptions) => <AvatarStage options={next} cover={<span data-testid="cover" />} {...extra} />;
  const view = render(element(options));
  return { change: (next: StageOptions) => view.rerender(element(next)) };
}

beforeEach(() => {
  env.device = "full";
  env.reason = "connection-ok";
  primeRemoteFlags({ "dapps-unity-wearable-preview": true });
});
afterEach(() => {
  cleanup();
  primeRemoteFlags(null);
  vi.useRealTimers();
});

describe("the renderer", () => {
  test("Unity in builder mode where the flag and the device allow it, covered until it draws", () => {
    stage();
    expect(params().get("unity")).toBe("true");
    expect(params().get("mode")).toBe("builder");
    expect(params().getAll("urn")).toEqual([HOODIE]);
    expect(params().get("profile")).toBe("default");
    expect(cover()).not.toBeNull();
    fromPreview({ type: "load", payload: { renderer: "unity" } });
    expect(cover()).toBeNull();
  });

  test("Babylon with the flag off, and on a lighter device without waiting for the flag", () => {
    primeRemoteFlags({ "dapps-unity-wearable-preview": false });
    stage();
    expect(params().has("unity")).toBe(false);
    cleanup();

    primeRemoteFlags(null);
    env.device = "lite";
    env.reason = "mobile";
    stage();
    expect(frame()).not.toBeNull();
    expect(params().has("unity")).toBe(false);
  });

  test("without WebGL nothing mounts and the unavailable state shows", () => {
    env.device = "lite";
    env.reason = "no-webgl";
    stage(OUTFIT, { unavailable: <span data-testid="unavailable" /> });
    expect(frame()).toBeNull();
    expect(screen.queryByTestId("unavailable")).not.toBeNull();
  });
});

describe("failures", () => {
  test("Unity failing to start while the items change gives way to Babylon with the new items", () => {
    const { change } = stage();
    fromPreview({ type: "ready" });
    change({ ...OUTFIT, urns: [HAT] });
    fromPreview({ type: "error", payload: { message: "unity could not start" } });
    expect(params().has("unity")).toBe(false);
    expect(params().getAll("urn")).toEqual([HAT]);
    expect(cover()).not.toBeNull();
  });

  test("Unity failing gives way to Babylon, which stays for later changes", () => {
    const { change } = stage();
    fromPreview({ type: "error", payload: { message: "unity failed" } });
    expect(params().has("unity")).toBe(false);
    fromPreview({ type: "ready" });
    change({ ...OUTFIT, urns: [HAT] });
    expect(params().has("unity")).toBe(false);
  });

  test("Unity silent for 45 seconds gives way to Babylon, which has no timeout", () => {
    vi.useFakeTimers();
    stage();
    act(() => vi.advanceTimersByTime(45_000));
    expect(params().has("unity")).toBe(false);
    act(() => vi.advanceTimersByTime(10 * 60_000));
    expect(frame()).not.toBeNull();
    expect(cover()).not.toBeNull();
  });

  test("Babylon failing takes the stage down for those items, and the next change tries again", () => {
    primeRemoteFlags({ "dapps-unity-wearable-preview": false });
    const { change } = stage(OUTFIT, { unavailable: <span data-testid="unavailable" /> });
    fromPreview({ type: "error", payload: { message: "not found" } });
    expect(frame()).toBeNull();
    expect(screen.queryByTestId("unavailable")).not.toBeNull();

    change({ ...OUTFIT, urns: [HAT] });
    expect(frame()).not.toBeNull();
    expect(params().getAll("urn")).toEqual([HAT]);
    expect(cover()).not.toBeNull();
  });
});

describe("a stage hidden until it has drawn", () => {
  const hidden = () => frame()!.hasAttribute("data-concealed");
  const bare = () => render(<AvatarStage options={OUTFIT} hiddenUntilDrawn />);

  test("keeps the preview invisible, with nothing over it, until it has drawn", () => {
    primeRemoteFlags({ "dapps-unity-wearable-preview": false });
    const { container } = bare();
    expect(container.children).toHaveLength(1);
    expect(hidden()).toBe(true);
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    expect(hidden()).toBe(false);
  });

  test("hides it again when Unity gives way to Babylon, until Babylon has drawn", () => {
    bare();
    expect(params().get("unity")).toBe("true");
    expect(hidden()).toBe(true);
    fromPreview({ type: "error", payload: { message: "unity failed" } });
    expect(params().has("unity")).toBe(false);
    expect(hidden()).toBe(true);
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    expect(hidden()).toBe(false);
  });

  test("Babylon given a timeout gives way to the unavailable picture when it hasn't drawn in time", () => {
    vi.useFakeTimers();
    primeRemoteFlags({ "dapps-unity-wearable-preview": false });
    render(<AvatarStage options={OUTFIT} hiddenUntilDrawn babylonTimeoutMs={3_000} unavailable={<span data-testid="unavailable" />} />);
    act(() => vi.advanceTimersByTime(2_999));
    expect(frame()).not.toBeNull();
    expect(screen.queryByTestId("unavailable")).toBeNull();
    act(() => vi.advanceTimersByTime(1));
    expect(frame()).toBeNull();
    expect(screen.queryByTestId("unavailable")).not.toBeNull();
  });

  test("a stage with a cover shows the preview at once, under the cover", () => {
    stage();
    expect(hidden()).toBe(false);
    expect(cover()).not.toBeNull();
  });
});

describe("coming back to options seen before", () => {
  test("drawn, then away to options that failed: back again it is covered until the new iframe draws", () => {
    primeRemoteFlags({ "dapps-unity-wearable-preview": false });
    const { change } = stage(OUTFIT, { unavailable: <span data-testid="unavailable" /> });
    fromPreview({ type: "ready" });
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    expect(cover()).toBeNull();

    change({ ...OUTFIT, urns: [HAT] });
    fromPreview({ type: "error", payload: { message: "not found" } });
    expect(frame()).toBeNull();

    change(OUTFIT);
    expect(frame()).not.toBeNull();
    expect(cover()).not.toBeNull();
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    expect(cover()).toBeNull();
  });

  test("failed, then away to options that drew: back again it mounts and tries them once more", () => {
    primeRemoteFlags({ "dapps-unity-wearable-preview": false });
    const { change } = stage({ ...OUTFIT, urns: [HAT] }, { unavailable: <span data-testid="unavailable" /> });
    fromPreview({ type: "error", payload: { message: "not found" } });
    expect(frame()).toBeNull();

    change(OUTFIT);
    fromPreview({ type: "ready" });
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    expect(cover()).toBeNull();

    change({ ...OUTFIT, urns: [HAT] });
    expect(frame()).not.toBeNull();
    expect(screen.queryByTestId("unavailable")).toBeNull();
    expect(cover()).not.toBeNull();
  });
});

describe("changes", () => {
  test("under Unity a drawn frame that boots again is covered until its replacement draws, the items unchanged", () => {
    stage();
    fromPreview({ type: "ready" });
    fromPreview({ type: "load", payload: { renderer: "unity" } });
    expect(cover()).toBeNull();
    const first = frame()!.contentWindow;

    fromPreview({ type: "ready" });
    expect(frame()!.contentWindow).not.toBe(first);
    expect(cover()).not.toBeNull();
    fromPreview({ type: "ready" });
    fromPreview({ type: "load", payload: { renderer: "unity" } });
    expect(cover()).toBeNull();
  });

  test("under Unity two quick changes: the first scene's answer does not uncover the second", () => {
    const { change } = stage();
    fromPreview({ type: "ready" });
    fromPreview({ type: "load", payload: { renderer: "unity" } });
    expect(cover()).toBeNull();

    change({ ...OUTFIT, urns: [HAT] });
    change({ ...OUTFIT, urns: [HOODIE, HAT] });
    fromPreview({ type: "load", payload: { renderer: "unity" } });
    expect(cover()).not.toBeNull();
    fromPreview({ type: "load", payload: { renderer: "unity" } });
    expect(cover()).toBeNull();
  });

  test("a new Unity mode is a new frame, covered until it draws", () => {
    const view = render(<AvatarStage options={OUTFIT} unityMode="builder" cover={<span data-testid="cover" />} />);
    const first = frame()!.contentWindow;
    fromPreview({ type: "load", payload: { renderer: "unity" } });
    expect(cover()).toBeNull();

    view.rerender(<AvatarStage options={OUTFIT} unityMode="marketplace" cover={<span data-testid="cover" />} />);
    expect(frame()!.contentWindow).not.toBe(first);
    expect(params().get("mode")).toBe("marketplace");
    expect(cover()).not.toBeNull();
  });

  test("new items reload the scene in the same iframe, covered again until it draws", () => {
    primeRemoteFlags({ "dapps-unity-wearable-preview": false });
    const { change } = stage();
    const win = frame()!.contentWindow!;
    const posted = vi.spyOn(win, "postMessage");
    fromPreview({ type: "ready" });
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    expect(cover()).toBeNull();

    change({ ...OUTFIT, urns: [HOODIE, HAT] });
    expect(frame()!.contentWindow).toBe(win);
    expect(posted.mock.calls.at(-1)![0]).toMatchObject({ type: "update", payload: { options: { urns: [HOODIE, HAT] } } });
    expect(cover()).not.toBeNull();
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    expect(cover()).toBeNull();
  });
});

describe("the Bevy avatar preview", () => {
  const fromBevy = (data: unknown) =>
    act(() => {
      window.dispatchEvent(new MessageEvent("message", { data, source: frame()!.contentWindow, origin: window.location.origin }));
    });

  test("with its flag on, a full device draws with Bevy in the stage's mode, before Unity", () => {
    primeRemoteFlags({ "dapps-unity-wearable-preview": true, "dapps-shop-bevy-avatar-preview": true });
    stage();
    expect(new URL(frame()!.src).pathname).toBe("/avatar-preview/");
    expect(params().get("mode")).toBe("builder");
    expect(params().has("unity")).toBe(false);
    fromBevy({ type: "load", payload: { renderer: "bevy" } });
    expect(cover()).toBeNull();
  });

  test("Bevy failing gives way to Unity, and Unity failing then to Babylon", () => {
    primeRemoteFlags({ "dapps-unity-wearable-preview": true, "dapps-shop-bevy-avatar-preview": true });
    stage();
    fromBevy({ type: "error", payload: { message: "renderer failed to start" } });
    expect(new URL(frame()!.src).origin).toBe(PREVIEW);
    expect(params().get("unity")).toBe("true");
    expect(cover()).not.toBeNull();
    fromPreview({ type: "error", payload: { message: "unity failed" } });
    expect(params().has("unity")).toBe(false);
  });

  test("Bevy silent for 45 seconds gives way too", () => {
    vi.useFakeTimers();
    primeRemoteFlags({ "dapps-unity-wearable-preview": false, "dapps-shop-bevy-avatar-preview": true });
    stage();
    act(() => vi.advanceTimersByTime(45_000));
    expect(new URL(frame()!.src).origin).toBe(PREVIEW);
    expect(params().has("unity")).toBe(false);
  });

  test("an error after `started` is these items' content: the stage keeps Bevy, shows its unavailable state for them, and the next items draw with Bevy", () => {
    primeRemoteFlags({ "dapps-unity-wearable-preview": true, "dapps-shop-bevy-avatar-preview": true });
    const { change } = stage(OUTFIT, { unavailable: <span data-testid="unavailable" /> });
    fromBevy({ type: "ready" });
    fromBevy({ type: "started" });
    expect(cover()).not.toBeNull();
    fromBevy({ type: "error", payload: { message: "the requested item's model could not be loaded: " + HOODIE } });
    // No other renderer's frame: nothing is mounted for these items.
    expect(frame()).toBeNull();
    expect(screen.queryByTestId("unavailable")).not.toBeNull();

    change({ ...OUTFIT, urns: [HAT] });
    expect(new URL(frame()!.src).pathname).toBe("/avatar-preview/");
    expect(params().getAll("urn")).toEqual([HAT]);
    expect(cover()).not.toBeNull();
    fromBevy({ type: "ready" });
    fromBevy({ type: "started" });
    fromBevy({ type: "load", payload: { renderer: "bevy" } });
    expect(cover()).toBeNull();
  });

  test("a content error for options the stage has already left stays covered, on Bevy, without the unavailable state", () => {
    primeRemoteFlags({ "dapps-unity-wearable-preview": true, "dapps-shop-bevy-avatar-preview": true });
    const { change } = stage(OUTFIT, { unavailable: <span data-testid="unavailable" /> });
    fromBevy({ type: "ready" });
    fromBevy({ type: "started" });
    change({ ...OUTFIT, emote: "wave" });
    fromBevy({ type: "error", payload: { message: "the requested item's model could not be loaded: " + HOODIE } });
    expect(new URL(frame()!.src).pathname).toBe("/avatar-preview/");
    expect(screen.queryByTestId("unavailable")).toBeNull();
    expect(cover()).not.toBeNull();
    fromBevy({ type: "ready" });
    fromBevy({ type: "load", payload: { renderer: "bevy" } });
    expect(cover()).toBeNull();
  });

  test("after a content error, the next options failing with no `started` leave Bevy for good", () => {
    primeRemoteFlags({ "dapps-unity-wearable-preview": true, "dapps-shop-bevy-avatar-preview": true });
    const { change } = stage(OUTFIT, { unavailable: <span data-testid="unavailable" /> });
    fromBevy({ type: "ready" });
    fromBevy({ type: "started" });
    fromBevy({ type: "error", payload: { message: "the requested item's model could not be loaded: " + HOODIE } });
    expect(frame()).toBeNull();
    change({ ...OUTFIT, urns: [HAT] });
    expect(new URL(frame()!.src).pathname).toBe("/avatar-preview/");
    fromBevy({ type: "ready" });
    fromBevy({ type: "error", payload: { message: "renderer failed to start" } });
    expect(new URL(frame()!.src).origin).toBe(PREVIEW);
    expect(params().get("unity")).toBe("true");
    change(OUTFIT);
    expect(new URL(frame()!.src).origin).toBe(PREVIEW);
  });

  test("an error with no `started` before it is a failed start: the stage leaves Bevy for good", () => {
    primeRemoteFlags({ "dapps-unity-wearable-preview": true, "dapps-shop-bevy-avatar-preview": true });
    const { change } = stage();
    fromBevy({ type: "ready" });
    // `started` from another window is not this frame's.
    act(() => {
      window.dispatchEvent(new MessageEvent("message", { data: { type: "started" }, source: window, origin: window.location.origin }));
    });
    fromBevy({ type: "error", payload: { message: "renderer failed to start" } });
    expect(new URL(frame()!.src).origin).toBe(PREVIEW);
    expect(params().get("unity")).toBe("true");
    change({ ...OUTFIT, urns: [HAT] });
    expect(new URL(frame()!.src).origin).toBe(PREVIEW);
  });

  test("a fatal error after `started` is a failed start: the stage leaves Bevy for good", () => {
    primeRemoteFlags({ "dapps-unity-wearable-preview": true, "dapps-shop-bevy-avatar-preview": true });
    const { change } = stage();
    fromBevy({ type: "ready" });
    fromBevy({ type: "started" });
    fromBevy({ type: "error", payload: { message: "panicked", fatal: true } });
    expect(new URL(frame()!.src).origin).toBe(PREVIEW);
    expect(params().get("unity")).toBe("true");
    change({ ...OUTFIT, urns: [HAT] });
    expect(new URL(frame()!.src).origin).toBe(PREVIEW);
  });

  test("an error after a load leaves Bevy as before, `started` or not", () => {
    primeRemoteFlags({ "dapps-unity-wearable-preview": true, "dapps-shop-bevy-avatar-preview": true });
    const { change } = stage();
    fromBevy({ type: "ready" });
    fromBevy({ type: "started" });
    fromBevy({ type: "load", payload: { renderer: "bevy" } });
    change({ ...OUTFIT, urns: [HAT] });
    fromBevy({ type: "error", payload: { message: "could not load body" } });
    expect(new URL(frame()!.src).origin).toBe(PREVIEW);
    expect(params().get("unity")).toBe("true");
  });

  test("a lighter device draws with Babylon whatever the flag says", () => {
    primeRemoteFlags({ "dapps-shop-bevy-avatar-preview": true });
    env.device = "lite";
    env.reason = "mobile";
    stage();
    expect(new URL(frame()!.src).origin).toBe(PREVIEW);
    expect(params().has("unity")).toBe(false);
  });
});
