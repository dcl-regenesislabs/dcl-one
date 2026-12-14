// @vitest-environment jsdom
import "../../test-setup";
// The stage the fitting room and the outfit pages draw their avatar on: Bevy on every device with WebGL, Unity only after
// Bevy failed, what covers the stage, and the still image where neither can draw.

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

type StageOptions = Omit<PreviewFrameOptions, "unity" | "bevy" | "unityMode">;
const OUTFIT: StageOptions = { urns: [HOODIE], profile: "default", bodyShape: MALE, type: "avatar", emote: "fashion", disableBackground: true };

const frame = () => screen.queryByTitle("3D preview") as HTMLIFrameElement | null;
const params = () => new URL(frame()!.src).searchParams;
const cover = () => screen.queryByTestId("cover");

function fromPreview(data: unknown) {
  act(() => {
    window.dispatchEvent(new MessageEvent("message", { data, source: frame()!.contentWindow, origin: PREVIEW }));
  });
}

function fromBevy(data: unknown) {
  act(() => {
    window.dispatchEvent(new MessageEvent("message", { data, source: frame()!.contentWindow, origin: window.location.origin }));
  });
}

const bevyFails = () => fromBevy({ type: "error", payload: { message: "renderer failed to start" } });
const bevyDraws = () => fromBevy({ type: "load", payload: { renderer: "bevy" } });

function mountsBevy() {
  expect(new URL(frame()!.src).origin).toBe(window.location.origin);
  expect(new URL(frame()!.src).pathname).toBe("/avatar-preview/");
}

function mountsUnity() {
  expect(new URL(frame()!.src).origin).toBe(PREVIEW);
  expect(params().get("unity")).toBe("true");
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
  test("Bevy in builder mode on a full device, covered until it draws", () => {
    stage();
    mountsBevy();
    expect(params().get("mode")).toBe("builder");
    expect(params().has("unity")).toBe(false);
    expect(params().getAll("urn")).toEqual([HOODIE]);
    expect(params().get("profile")).toBe("default");
    expect(cover()).not.toBeNull();
    bevyDraws();
    expect(cover()).toBeNull();
  });

  test("Bevy on a lighter device too", () => {
    env.device = "lite";
    env.reason = "mobile";
    stage();
    mountsBevy();
  });

  test("Bevy without waiting for the flag", () => {
    primeRemoteFlags(null);
    stage();
    mountsBevy();
  });

  test("without WebGL nothing mounts and the unavailable state shows", () => {
    env.device = "lite";
    env.reason = "no-webgl";
    stage(OUTFIT, { unavailable: <span data-testid="unavailable" /> });
    expect(frame()).toBeNull();
    expect(screen.queryByTestId("unavailable")).not.toBeNull();
  });
});

describe("when Bevy fails", () => {
  test("a full device with the Unity flag on draws with Unity, covered until it draws", () => {
    stage();
    bevyFails();
    mountsUnity();
    expect(params().get("mode")).toBe("builder");
    expect(cover()).not.toBeNull();
    fromPreview({ type: "load", payload: { renderer: "unity" } });
    expect(cover()).toBeNull();
  });

  test("an error after Bevy drew does the same as one before it", () => {
    stage();
    fromBevy({ type: "ready" });
    bevyDraws();
    expect(cover()).toBeNull();
    bevyFails();
    mountsUnity();
    expect(cover()).not.toBeNull();
  });

  test("silent for 45 seconds counts as a failure", () => {
    vi.useFakeTimers();
    stage();
    act(() => vi.advanceTimersByTime(45_000));
    mountsUnity();
  });

  test("silent for 45 seconds on a light device shows the unavailable state and never mounts Unity", () => {
    vi.useFakeTimers();
    env.device = "lite";
    env.reason = "mobile";
    stage(OUTFIT, { unavailable: <span data-testid="unavailable" /> });
    mountsBevy();
    act(() => vi.advanceTimersByTime(45_000));
    expect(frame()).toBeNull();
    expect(screen.queryByTestId("unavailable")).not.toBeNull();
  });

  test("with the Unity flag off the unavailable state shows and no frame is mounted", () => {
    primeRemoteFlags({ "dapps-unity-wearable-preview": false });
    stage(OUTFIT, { unavailable: <span data-testid="unavailable" /> });
    bevyFails();
    expect(frame()).toBeNull();
    expect(screen.queryByTestId("unavailable")).not.toBeNull();
    expect(cover()).toBeNull();
  });

  test("an error after Bevy has drawn is that visit's alone: the next change of options mounts Bevy again", () => {
    env.device = "lite";
    const { change } = stage();
    mountsBevy();
    bevyDraws();
    bevyFails();
    expect(frame()).toBeNull();
    change({ ...OUTFIT, urns: [HOODIE, HAT] });
    mountsBevy();
    expect(params().getAll("urn")).toEqual([HOODIE, HAT]);
  });

  test("an error for a change of options on a frame that drew before fails those options only", () => {
    env.device = "lite";
    const { change } = stage();
    bevyDraws();
    change({ ...OUTFIT, urns: [HOODIE, HAT] });
    bevyFails();
    expect(frame()).toBeNull();
    change(OUTFIT);
    mountsBevy();
    expect(params().getAll("urn")).toEqual([HOODIE]);
  });

  test("a Bevy that never started stays failed across a change of options", () => {
    env.device = "lite";
    const { change } = stage();
    bevyFails();
    expect(frame()).toBeNull();
    change({ ...OUTFIT, urns: [HOODIE, HAT] });
    expect(frame()).toBeNull();
  });

  test("on a lighter device the unavailable state shows and no frame is mounted", () => {
    env.device = "lite";
    env.reason = "mobile";
    stage(OUTFIT, { unavailable: <span data-testid="unavailable" /> });
    bevyFails();
    expect(frame()).toBeNull();
    expect(screen.queryByTestId("unavailable")).not.toBeNull();
  });

  test("the cover stands in for the unavailable state when none is given", () => {
    primeRemoteFlags({ "dapps-unity-wearable-preview": false });
    stage();
    bevyFails();
    expect(frame()).toBeNull();
    expect(cover()).not.toBeNull();
  });

  test("Unity failing too shows the unavailable state, for the rest of the stage's life", () => {
    const { change } = stage(OUTFIT, { unavailable: <span data-testid="unavailable" /> });
    bevyFails();
    fromPreview({ type: "error", payload: { message: "unity failed" } });
    expect(frame()).toBeNull();
    expect(screen.queryByTestId("unavailable")).not.toBeNull();
    change({ ...OUTFIT, urns: [HAT] });
    expect(frame()).toBeNull();
  });

  test("while the items change Unity gets the new items", () => {
    const { change } = stage();
    fromBevy({ type: "ready" });
    change({ ...OUTFIT, urns: [HAT] });
    bevyFails();
    mountsUnity();
    expect(params().getAll("urn")).toEqual([HAT]);
    expect(cover()).not.toBeNull();
  });

  test("Unity stays for later changes: Bevy is not asked for again", () => {
    const { change } = stage();
    bevyFails();
    fromPreview({ type: "ready" });
    change({ ...OUTFIT, urns: [HAT] });
    mountsUnity();
  });
});

describe("a stage hidden until it has drawn", () => {
  const hidden = () => frame()!.hasAttribute("data-concealed");
  const bare = () => render(<AvatarStage options={OUTFIT} hiddenUntilDrawn />);

  test("keeps the preview invisible, with nothing over it, until it has drawn", () => {
    const { container } = bare();
    expect(container.children).toHaveLength(1);
    mountsBevy();
    expect(hidden()).toBe(true);
    bevyDraws();
    expect(hidden()).toBe(false);
  });

  test("hides it again when Bevy gives way to Unity, until Unity has drawn", () => {
    bare();
    expect(hidden()).toBe(true);
    bevyFails();
    mountsUnity();
    expect(hidden()).toBe(true);
    fromPreview({ type: "load", payload: { renderer: "unity" } });
    expect(hidden()).toBe(false);
  });

  test("a stage with a cover shows the preview at once, under the cover", () => {
    stage();
    expect(hidden()).toBe(false);
    expect(cover()).not.toBeNull();
  });
});

describe("a stage that asks for Babylon only (the names hero)", () => {
  const babylon = (extra: { babylonTimeoutMs?: number } = {}) => {
    const element = (next: StageOptions) => (
      <AvatarStage options={next} hiddenUntilDrawn babylonOnly unavailable={<span data-testid="unavailable" />} {...extra} />
    );
    const view = render(element(OUTFIT));
    return { change: (next: StageOptions) => view.rerender(element(next)) };
  };
  function mountsBabylon() {
    expect(new URL(frame()!.src).origin).toBe(PREVIEW);
    expect(params().has("unity")).toBe(false);
    expect(params().has("bevy")).toBe(false);
  }

  test("mounts wearable-preview's Babylon, never Bevy or Unity, hidden until it has drawn", () => {
    babylon();
    mountsBabylon();
    expect(frame()!.hasAttribute("data-concealed")).toBe(true);
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    expect(frame()!.hasAttribute("data-concealed")).toBe(false);
  });

  test("gives way to the unavailable picture when it hasn't drawn within its timeout", () => {
    vi.useFakeTimers();
    babylon({ babylonTimeoutMs: 3_000 });
    act(() => vi.advanceTimersByTime(2_999));
    expect(frame()).not.toBeNull();
    expect(screen.queryByTestId("unavailable")).toBeNull();
    act(() => vi.advanceTimersByTime(1));
    expect(frame()).toBeNull();
    expect(screen.queryByTestId("unavailable")).not.toBeNull();
  });

  test("a failure is that visit's alone: the next change of options mounts Babylon again", () => {
    const { change } = babylon();
    fromPreview({ type: "error", payload: { message: "babylon failed" } });
    expect(frame()).toBeNull();
    expect(screen.queryByTestId("unavailable")).not.toBeNull();
    change({ ...OUTFIT, urns: [HAT] });
    mountsBabylon();
  });

  test("without WebGL nothing mounts and the unavailable picture shows", () => {
    env.device = "lite";
    env.reason = "no-webgl";
    babylon();
    expect(frame()).toBeNull();
    expect(screen.queryByTestId("unavailable")).not.toBeNull();
  });
});

describe("coming back to options seen before", () => {
  test("drawn, then away to options that failed after a draw: back again it is covered until the new iframe draws", () => {
    env.device = "lite";
    env.reason = "mobile";
    const { change } = stage(OUTFIT, { unavailable: <span data-testid="unavailable" /> });
    fromBevy({ type: "ready" });
    bevyDraws();
    expect(cover()).toBeNull();

    change({ ...OUTFIT, urns: [HAT] });
    bevyFails();
    expect(frame()).toBeNull();

    change(OUTFIT);
    mountsBevy();
    expect(cover()).not.toBeNull();
    fromBevy({ type: "ready" });
    bevyDraws();
    expect(cover()).toBeNull();
  });

  test("a content error, then away to options that drew: back again it mounts and tries them once more, covered", () => {
    const { change } = stage({ ...OUTFIT, urns: [HAT] }, { unavailable: <span data-testid="unavailable" /> });
    fromBevy({ type: "ready" });
    fromBevy({ type: "started" });
    fromBevy({ type: "error", payload: { message: "the requested item's model could not be loaded: " + HAT } });
    expect(frame()).toBeNull();

    change(OUTFIT);
    fromBevy({ type: "ready" });
    bevyDraws();
    expect(cover()).toBeNull();

    change({ ...OUTFIT, urns: [HAT] });
    mountsBevy();
    expect(screen.queryByTestId("unavailable")).toBeNull();
    expect(cover()).not.toBeNull();
  });
});

describe("changes", () => {
  test("new items reload the scene in the same iframe, covered again until it draws", () => {
    const { change } = stage();
    const win = frame()!.contentWindow!;
    const posted = vi.spyOn(win, "postMessage");
    fromBevy({ type: "ready" });
    bevyDraws();
    expect(cover()).toBeNull();

    change({ ...OUTFIT, urns: [HOODIE, HAT] });
    expect(frame()!.contentWindow).toBe(win);
    expect(posted.mock.calls.at(-1)![0]).toMatchObject({ type: "update", payload: { options: { urns: [HOODIE, HAT] } } });
    expect(cover()).not.toBeNull();
    bevyDraws();
    expect(cover()).toBeNull();
  });

  test("two quick changes: the first scene's answer does not uncover the second", () => {
    const { change } = stage();
    fromBevy({ type: "ready" });
    bevyDraws();
    expect(cover()).toBeNull();

    change({ ...OUTFIT, urns: [HAT] });
    change({ ...OUTFIT, urns: [HOODIE, HAT] });
    bevyDraws();
    expect(cover()).not.toBeNull();
    bevyDraws();
    expect(cover()).toBeNull();
  });

  test("a drawn frame that boots again is covered until its replacement draws, the items unchanged", () => {
    stage();
    fromBevy({ type: "ready" });
    bevyDraws();
    expect(cover()).toBeNull();
    const first = frame()!.contentWindow;

    fromBevy({ type: "ready" });
    expect(frame()!.contentWindow).not.toBe(first);
    expect(cover()).not.toBeNull();
    fromBevy({ type: "ready" });
    bevyDraws();
    expect(cover()).toBeNull();
  });

  test("a new mode is a new frame, covered until it draws", () => {
    const view = render(<AvatarStage options={OUTFIT} unityMode="builder" cover={<span data-testid="cover" />} />);
    const first = frame()!.contentWindow;
    bevyDraws();
    expect(cover()).toBeNull();

    view.rerender(<AvatarStage options={OUTFIT} unityMode="marketplace" cover={<span data-testid="cover" />} />);
    expect(frame()!.contentWindow).not.toBe(first);
    expect(params().get("mode")).toBe("marketplace");
    expect(cover()).not.toBeNull();
  });
});

describe("Bevy's engine started (`started`), then an error before the first draw", () => {
  const contentError = () =>
    fromBevy({ type: "error", payload: { message: "the requested item's model could not be loaded: " + HOODIE } });

  test("an error after `started` is these items' content: the stage keeps Bevy, shows its unavailable state for them, and the next items draw with Bevy", () => {
    const { change } = stage(OUTFIT, { unavailable: <span data-testid="unavailable" /> });
    fromBevy({ type: "ready" });
    fromBevy({ type: "started" });
    expect(cover()).not.toBeNull();
    contentError();
    // No other renderer's frame: nothing is mounted for these items.
    expect(frame()).toBeNull();
    expect(screen.queryByTestId("unavailable")).not.toBeNull();

    change({ ...OUTFIT, urns: [HAT] });
    mountsBevy();
    expect(params().getAll("urn")).toEqual([HAT]);
    expect(cover()).not.toBeNull();
    fromBevy({ type: "ready" });
    fromBevy({ type: "started" });
    bevyDraws();
    expect(cover()).toBeNull();
  });

  test("on a phone, where a failed Bevy leaves no renderer, a content error is still these items' alone: the next items draw with Bevy", () => {
    env.device = "lite";
    env.reason = "mobile";
    const { change } = stage(OUTFIT, { unavailable: <span data-testid="unavailable" /> });
    mountsBevy();
    fromBevy({ type: "ready" });
    fromBevy({ type: "started" });
    contentError();
    expect(frame()).toBeNull();
    expect(screen.queryByTestId("unavailable")).not.toBeNull();

    change({ ...OUTFIT, urns: [HAT] });
    mountsBevy();
    expect(params().getAll("urn")).toEqual([HAT]);
    expect(screen.queryByTestId("unavailable")).toBeNull();
    fromBevy({ type: "ready" });
    fromBevy({ type: "started" });
    bevyDraws();
    expect(cover()).toBeNull();
  });

  test("a content error for options the stage has already left stays covered, on Bevy, without the unavailable state", () => {
    const { change } = stage(OUTFIT, { unavailable: <span data-testid="unavailable" /> });
    fromBevy({ type: "ready" });
    fromBevy({ type: "started" });
    change({ ...OUTFIT, emote: "wave" });
    contentError();
    mountsBevy();
    expect(screen.queryByTestId("unavailable")).toBeNull();
    expect(cover()).not.toBeNull();
    fromBevy({ type: "ready" });
    bevyDraws();
    expect(cover()).toBeNull();
  });

  test("after a content error, the next options failing with no `started` leave Bevy for good", () => {
    const { change } = stage(OUTFIT, { unavailable: <span data-testid="unavailable" /> });
    fromBevy({ type: "ready" });
    fromBevy({ type: "started" });
    contentError();
    expect(frame()).toBeNull();
    change({ ...OUTFIT, urns: [HAT] });
    mountsBevy();
    fromBevy({ type: "ready" });
    bevyFails();
    mountsUnity();
    change(OUTFIT);
    mountsUnity();
  });

  test("an error with no `started` before it is a failed start: the stage leaves Bevy for good", () => {
    const { change } = stage();
    fromBevy({ type: "ready" });
    // `started` from another window is not this frame's.
    act(() => {
      window.dispatchEvent(new MessageEvent("message", { data: { type: "started" }, source: window, origin: window.location.origin }));
    });
    bevyFails();
    mountsUnity();
    change({ ...OUTFIT, urns: [HAT] });
    mountsUnity();
  });

  test("a fatal error after `started` is a failed start: the stage leaves Bevy for good", () => {
    const { change } = stage();
    fromBevy({ type: "ready" });
    fromBevy({ type: "started" });
    fromBevy({ type: "error", payload: { message: "panicked", fatal: true } });
    mountsUnity();
    change({ ...OUTFIT, urns: [HAT] });
    mountsUnity();
  });

  test("an error after a load is one after a draw, `started` or not: those options leave Bevy, the next ones draw with it", () => {
    const { change } = stage();
    fromBevy({ type: "ready" });
    fromBevy({ type: "started" });
    bevyDraws();
    change({ ...OUTFIT, urns: [HAT] });
    fromBevy({ type: "error", payload: { message: "could not load body" } });
    mountsUnity();
    change({ ...OUTFIT, urns: [HOODIE, HAT] });
    mountsBevy();
  });

  test("the names hero's Babylon is not Bevy: `started` changes nothing, and an error after it drew is that visit's alone", () => {
    const view = render(
      <AvatarStage options={OUTFIT} hiddenUntilDrawn babylonOnly unavailable={<span data-testid="unavailable" />} />
    );
    fromPreview({ type: "ready" });
    fromPreview({ type: "started" });
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    view.rerender(
      <AvatarStage options={{ ...OUTFIT, urns: [HAT] }} hiddenUntilDrawn babylonOnly unavailable={<span data-testid="unavailable" />} />
    );
    fromPreview({ type: "error", payload: { message: "babylon failed" } });
    expect(frame()).toBeNull();
    expect(screen.queryByTestId("unavailable")).not.toBeNull();
    view.rerender(
      <AvatarStage options={{ ...OUTFIT, urns: [HOODIE, HAT] }} hiddenUntilDrawn babylonOnly unavailable={<span data-testid="unavailable" />} />
    );
    expect(new URL(frame()!.src).origin).toBe(PREVIEW);
    expect(params().has("unity")).toBe(false);
    expect(params().has("bevy")).toBe(false);
    fromPreview({ type: "ready" });
    fromPreview({ type: "started" });
    fromPreview({ type: "error", payload: { message: "babylon failed" } });
    expect(frame()).toBeNull();
    expect(screen.queryByTestId("unavailable")).not.toBeNull();
  });
});
