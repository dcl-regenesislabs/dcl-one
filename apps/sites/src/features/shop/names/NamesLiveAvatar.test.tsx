// @vitest-environment jsdom
import "../test-setup";
// The visitor's live avatar in the NAMEs hero: who gets one, when it starts, which visits keep the picture, what the
// preview is asked for, and the empty box it keeps until the preview has drawn.

import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { ChromeAuthContext, type ChromeAuth } from "@dcl/one-ui";
import { ShopHarness } from "../land/testkit-react";
import { stubClient } from "../land/testkit";
import NamesHub from "./NamesHub";
import NamesLiveAvatar, { LIVE_AVATAR_WAIT_MS } from "./NamesLiveAvatar";

const PREVIEW = "https://wearable-preview.decentraland.org";
const ACCOUNT = "0x0000000000000000000000000000000000000b0b";
const BODY = "https://example.com/body.png";

const env = vi.hoisted(() => ({ reason: "connection-ok" }));
vi.mock("../detail/lib/pickRenderer", () => ({
  pickRenderer: () => ({ renderer: env.reason === "no-webgl" ? "lite" : "full", reason: env.reason }),
}));

const frame = () => screen.queryByTitle("3D preview") as HTMLIFrameElement | null;
const params = () => new URL(frame()!.src).searchParams;
const snapshot = () => screen.queryByTestId("snapshot");
const concealed = () => frame()!.hasAttribute("data-concealed");

function fromPreview(data: unknown) {
  act(() => {
    window.dispatchEvent(new MessageEvent("message", { data, source: frame()!.contentWindow, origin: PREVIEW }));
  });
}

/** Lets the page's load-then-idle wait run out (jsdom has no requestIdleCallback: the wait is a 1ms timer). */
function idle() {
  act(() => {
    vi.advanceTimersByTime(5);
  });
}

function setReadyState(state: DocumentReadyState) {
  Object.defineProperty(document, "readyState", { configurable: true, get: () => state });
}

function setConnection(connection: { saveData?: boolean; effectiveType?: string } | undefined) {
  if (connection === undefined) Reflect.deleteProperty(navigator, "connection");
  else Object.defineProperty(navigator, "connection", { configurable: true, value: connection });
}

const live = () => render(<NamesLiveAvatar account={ACCOUNT} snapshot={<img data-testid="snapshot" alt="" />} />);

beforeEach(() => {
  vi.useFakeTimers();
  env.reason = "connection-ok";
  setReadyState("complete");
  setConnection({ effectiveType: "4g" });
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  Reflect.deleteProperty(document, "readyState");
  setConnection(undefined);
});

describe("who gets a live avatar", () => {
  const LOGGED_OUT: ChromeAuth = { signedIn: false, account: "", mana: "", name: "", committee: false };

  function hub(auth: Partial<ChromeAuth>) {
    render(
      <ChromeAuthContext.Provider value={{ ...LOGGED_OUT, ...auth }}>
        <ShopHarness session="web2" path="/shop/names" route="/shop/names">
          <NamesHub client={stubClient({})} loadBanned={async () => []} debounceMs={0} />
        </ShopHarness>
      </ChromeAuthContext.Provider>,
    );
    idle();
  }

  it("a signed-in visitor with a body render: their profile, and not their picture before it", () => {
    hub({ signedIn: true, account: ACCOUNT, bodyUrl: BODY });
    expect(params().get("profile")).toBe(ACCOUNT);
    expect(screen.getByTestId("names-hero-stage").querySelector("img")).toBeNull();
  });

  it("a signed-in visitor with a body render whose preview fails: their picture", () => {
    hub({ signedIn: true, account: ACCOUNT, bodyUrl: BODY });
    fromPreview({ type: "error", payload: { message: "not found" } });
    expect(screen.getByTestId("names-hero-stage").querySelector(`img[src='${BODY}']`)).not.toBeNull();
  });

  it("a signed-out visitor: no preview at all, the default picture", () => {
    hub({});
    expect(frame()).toBeNull();
    expect(screen.getByTestId("names-hero-stage").querySelector("img")).not.toBeNull();
  });

  it("a signed-in visitor without a body render: no preview, which would draw another default avatar than the picture", () => {
    hub({ signedIn: true, account: ACCOUNT });
    expect(frame()).toBeNull();
  });
});

describe("when it starts", () => {
  it("after an in-app navigation, whose page loaded long ago: once the browser is idle", () => {
    live();
    expect(frame()).toBeNull();
    idle();
    expect(frame()).not.toBeNull();
  });

  it("on a page still loading: not before its load event", () => {
    setReadyState("loading");
    live();
    idle();
    expect(frame()).toBeNull();
    setReadyState("complete");
    act(() => {
      window.dispatchEvent(new Event("load"));
    });
    idle();
    expect(frame()).not.toBeNull();
  });

  it.each([
    ["during the idle wait", "complete"],
    ["before the page's load event", "loading"],
  ] as const)("unmounted %s: it never starts and leaves no wait behind", (_, state) => {
    setReadyState(state);
    const error = vi.spyOn(console, "error");
    onTestFinished(() => error.mockRestore());
    const { unmount } = live();
    expect(vi.getTimerCount()).toBe(1);
    unmount();
    expect(vi.getTimerCount()).toBe(0);
    setReadyState("complete");
    act(() => {
      window.dispatchEvent(new Event("load"));
      vi.runAllTimers();
    });
    expect(vi.getTimerCount()).toBe(0);
    expect(document.querySelector("iframe")).toBeNull();
    expect(error).not.toHaveBeenCalled();
  });
});

describe("which visits keep the picture", () => {
  it.each([
    ["slow-2g", false],
    ["2g", false],
    ["3g", false],
    ["4g", true],
  ])("a %s connection: live avatar %s", (effectiveType, drawn) => {
    setConnection({ effectiveType });
    live();
    idle();
    expect(frame() !== null).toBe(drawn);
    expect(snapshot() !== null).toBe(!drawn);
  });

  it("a visit that keeps the picture gets it without waiting for the page to load and go idle", () => {
    setConnection({ effectiveType: "3g" });
    setReadyState("loading");
    live();
    expect(snapshot()).not.toBeNull();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("Data Saver on, even on a fast connection", () => {
    setConnection({ saveData: true, effectiveType: "4g" });
    live();
    idle();
    expect(frame()).toBeNull();
  });

  it("a browser that doesn't report its connection (Safari, Firefox) gets the live avatar", () => {
    setConnection(undefined);
    live();
    idle();
    expect(frame()).not.toBeNull();
  });

  it("a device without WebGL", () => {
    env.reason = "no-webgl";
    live();
    idle();
    expect(frame()).toBeNull();
    expect(snapshot()).not.toBeNull();
  });
});

describe("what the preview is asked for", () => {
  it("the visitor's profile with the hero's fixed camera, in Babylon, on a transparent background", () => {
    live();
    idle();
    expect(frame()!.src.startsWith(`${PREVIEW}/?`)).toBe(true);
    const p = params();
    expect(p.get("profile")).toBe(ACCOUNT);
    expect(p.get("type")).toBe("avatar");
    expect(p.get("disableBackground")).toBe("true");
    expect(p.get("disableFadeEffect")).toBe("true");
    expect(p.get("disableAutoCenter")).toBe("true");
    expect(p.get("offsetY")).toBe("0.95");
    expect(p.get("zoomScale")).toBe("0.676");
    for (const renderer of ["unity", "bevy", "mode"]) expect(p.has(renderer)).toBe(false);
    expect(p.has("urn")).toBe(false);
  });
});

describe("the box", () => {
  it("stays empty until the preview starts: no picture to swap for it", () => {
    live();
    expect(snapshot()).toBeNull();
    expect(frame()).toBeNull();
  });

  it("keeps the preview invisible until it has drawn, then shows it, never the picture", () => {
    live();
    idle();
    expect(snapshot()).toBeNull();
    expect(concealed()).toBe(true);
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    expect(snapshot()).toBeNull();
    expect(concealed()).toBe(false);
  });

  it("gets the picture if the preview hasn't drawn 10 seconds after it started, and drops the preview", () => {
    expect(LIVE_AVATAR_WAIT_MS).toBe(10_000);
    live();
    idle();
    act(() => {
      vi.advanceTimersByTime(LIVE_AVATAR_WAIT_MS - 1);
    });
    expect(snapshot()).toBeNull();
    expect(concealed()).toBe(true);
    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(snapshot()).not.toBeNull();
    expect(frame()).toBeNull();
  });

  it("keeps a preview that drew in time past the 10 seconds", () => {
    live();
    idle();
    act(() => {
      vi.advanceTimersByTime(LIVE_AVATAR_WAIT_MS - 1);
    });
    fromPreview({ type: "load", payload: { renderer: "babylon" } });
    act(() => {
      vi.advanceTimersByTime(LIVE_AVATAR_WAIT_MS);
    });
    expect(snapshot()).toBeNull();
    expect(concealed()).toBe(false);
  });

  it("gets the picture if the preview fails", () => {
    live();
    idle();
    fromPreview({ type: "error", payload: { message: "not found" } });
    expect(frame()).toBeNull();
    expect(snapshot()).not.toBeNull();
  });
});
