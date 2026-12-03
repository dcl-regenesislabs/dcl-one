// @vitest-environment jsdom
import "../../test-setup";
// The fitting room draws the ticked items on the shopper's own avatar, or on a mannequin when she has none, in the
// wearable-preview iframe, and a change of items reloads the scene in place, not the iframe.

import { useState } from "react";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, test, vi } from "vitest";

import type { CatalogItem } from "@shop/discovery/lib/catalogItem";
import { primeRemoteFlags } from "@dcl/one-ui/apps/shop/remote-flags";
import { invalidateShopQueries } from "@shop/discovery/queryCache";
import FittingRoom from "./FittingRoom";

const PREVIEW = "https://wearable-preview.decentraland.org";
const MALE = "urn:decentraland:off-chain:base-avatars:BaseMale";
const FEMALE = "urn:decentraland:off-chain:base-avatars:BaseFemale";
const ACCOUNT = "0x1111111111111111111111111111111111111111";
const HOODIE = "urn:decentraland:matic:collections-v2:0x0768847951fddd4e73e670800da26d953a77059b:0";
const HAT = "urn:decentraland:matic:collections-v2:0x0768847951fddd4e73e670800da26d953a77059b:1";

const device = vi.hoisted(() => ({ webgl: true }));
const env = vi.hoisted(() => ({
  account: null as string | null,
  profile: null as null | { resolve: (profile: unknown) => void; reject: (error: unknown) => void },
}));
vi.mock("@dcl/one-ui/apps/shop/wallet-account", async (original) => ({
  ...(await original<typeof import("@dcl/one-ui/apps/shop/wallet-account")>()),
  useShopWallet: () => ({ account: env.account }),
}));
vi.mock("@web-core/catalyst/profile", () => ({
  fetchProfile: () => new Promise((resolve, reject) => (env.profile = { resolve, reject })),
}));
vi.mock("@/features/shop/detail/lib/pickRenderer", () => ({
  pickRenderer: () => (device.webgl ? { renderer: "full", reason: "connection-ok" } : { renderer: "lite", reason: "no-webgl" }),
}));
vi.mock("@/features/wearable-preview/WearablePreview", () => ({
  default: () => {
    throw new Error("the fitting room must not draw the three.js scene");
  },
}));

const item = (id: string, urn: string, wearableCategory: string, name: string, gender?: "male" | "female") =>
  ({ id, urn, name, category: "wearable", wearableCategory, gender, thumbnail: `https://thumbs.example/${id}.png` }) as unknown as CatalogItem;
const ITEMS = [item("hoodie", HOODIE, "upper_body", "Hoodie"), item("hat", HAT, "hat", "Hat")];

const frame = () => screen.getByTitle("3D preview") as HTMLIFrameElement;
const params = () => new URL(frame().src).searchParams;

beforeEach(() => {
  env.account = null;
  env.profile = null;
  invalidateShopQueries();
  primeRemoteFlags({ "dapps-unity-wearable-preview": true });
});
afterEach(() => {
  cleanup();
  primeRemoteFlags(null);
  device.webgl = true;
});

async function answerProfile(outcome: { avatar: { bodyShape: string } } | null | Error) {
  await act(async () => {
    if (outcome instanceof Error) env.profile!.reject(outcome);
    else env.profile!.resolve(outcome);
  });
}

describe("when the shopper is signed in", () => {
  beforeEach(() => {
    env.account = ACCOUNT;
  });

  it("should cover the stage without mounting the preview while her profile loads", () => {
    render(<FittingRoom items={ITEMS} onClose={() => {}} />);
    expect(screen.queryByTitle("3D preview")).toBeNull();
    expect(screen.getByRole("status")).toHaveTextContent("Loading");
  });

  it("should dress her own avatar in the ticked items through Unity's marketplace mode", async () => {
    render(<FittingRoom items={ITEMS} onClose={() => {}} />);
    await answerProfile({ avatar: { bodyShape: FEMALE } });
    expect(params().getAll("urn")).toEqual([HOODIE, HAT]);
    expect(params().get("profile")).toBe(ACCOUNT);
    expect(params().has("bodyShape")).toBe(false);
    expect(params().get("mode")).toBe("marketplace");
  });

  it("should disable an item her body cannot wear, tag its shape and leave it off the avatar", async () => {
    const shirt = item("shirt", HOODIE, "upper_body", "Shirt", "male");
    render(<FittingRoom items={[shirt, ITEMS[1]!]} onClose={() => {}} />);
    await answerProfile({ avatar: { bodyShape: FEMALE } });
    const box = screen.getByRole("checkbox", { name: /Shirt/ });
    expect(box).toBeDisabled();
    expect(box).not.toBeChecked();
    expect(box.closest("label")).toHaveTextContent("Male only");
    expect(params().getAll("urn")).toEqual([HAT]);
  });

  it("should tick again for her body once the profile answers", async () => {
    // Before her profile, the male-only shirt decides a male body and is ticked; on her female body it cannot be.
    const shirt = item("shirt", HOODIE, "upper_body", "Shirt", "male");
    render(<FittingRoom items={[shirt, ITEMS[1]!]} onClose={() => {}} />);
    expect(screen.getByRole("checkbox", { name: /Shirt/ })).toBeChecked();
    await answerProfile({ avatar: { bodyShape: FEMALE } });
    expect(screen.getByRole("checkbox", { name: /Shirt/ })).not.toBeChecked();
    expect(screen.getByRole("checkbox", { name: /Hat/ })).toBeChecked();
  });

  it("should keep the list locked until her profile answers", async () => {
    render(<FittingRoom items={ITEMS} onClose={() => {}} />);
    expect(screen.getByRole("checkbox", { name: /Hat/ })).toBeDisabled();
    await answerProfile({ avatar: { bodyShape: FEMALE } });
    expect(screen.getByRole("checkbox", { name: /Hat/ })).toBeEnabled();
  });

  it("should dress a mannequin of the cart's body when nothing in the cart fits hers", async () => {
    const shirt = item("shirt", HOODIE, "upper_body", "Shirt", "male");
    const cap = item("cap", HAT, "hat", "Cap", "male");
    render(<FittingRoom items={[shirt, cap]} onClose={() => {}} />);
    await answerProfile({ avatar: { bodyShape: FEMALE } });
    expect(screen.getByRole("checkbox", { name: /Shirt/ })).toBeEnabled();
    expect(screen.getByRole("checkbox", { name: /Cap/ })).toBeChecked();
    expect(params().getAll("urn")).toEqual([HOODIE, HAT]);
    expect(params().get("profile")).toBe("default");
    expect(params().get("bodyShape")).toBe(MALE);
    expect(params().get("mode")).toBe("builder");
  });

  it("should keep her ticks and her avatar while her profile is read again", async () => {
    render(<FittingRoom items={ITEMS} onClose={() => {}} />);
    await answerProfile({ avatar: { bodyShape: FEMALE } });
    const mounted = frame();
    fireEvent.click(screen.getByRole("checkbox", { name: /Hat/ }));
    // A purchase evicts every Shop read, her profile included.
    act(() => invalidateShopQueries());
    expect(frame()).toBe(mounted);
    expect(params().get("profile")).toBe(ACCOUNT);
    expect(screen.getByRole("checkbox", { name: /Hat/ })).not.toBeChecked();
    expect(screen.getByRole("checkbox", { name: /Hat/ })).toBeEnabled();
    await answerProfile({ avatar: { bodyShape: FEMALE } });
    expect(frame()).toBe(mounted);
    expect(screen.getByRole("checkbox", { name: /Hat/ })).not.toBeChecked();
  });

  it("should wait for the new wallet's profile after an account switch", async () => {
    const room = <FittingRoom items={ITEMS} onClose={() => {}} />;
    const { rerender } = render(room);
    await answerProfile({ avatar: { bodyShape: FEMALE } });
    env.account = "0x2222222222222222222222222222222222222222";
    rerender(<FittingRoom {...room.props} />);
    expect(screen.queryByTitle("3D preview")).toBeNull();
    expect(screen.getByRole("checkbox", { name: /Hat/ })).toBeDisabled();
    await answerProfile({ avatar: { bodyShape: MALE } });
    expect(params().get("profile")).toBe(env.account);
  });

  it("should fall back to the mannequin when reading her profile again fails", async () => {
    render(<FittingRoom items={ITEMS} onClose={() => {}} />);
    await answerProfile({ avatar: { bodyShape: FEMALE } });
    act(() => invalidateShopQueries());
    await answerProfile(new Error("catalyst down"));
    expect(params().get("profile")).toBe("default");
    expect(params().get("mode")).toBe("builder");
  });

  it("should fall back to the default mannequin when her profile fails to load", async () => {
    render(<FittingRoom items={ITEMS} onClose={() => {}} />);
    await answerProfile(new Error("catalyst down"));
    expect(params().get("profile")).toBe("default");
    expect(params().get("bodyShape")).toBe(MALE);
    expect(params().get("mode")).toBe("builder");
  });

  it("should fall back to the default mannequin when she has no avatar", async () => {
    render(<FittingRoom items={ITEMS} onClose={() => {}} />);
    await answerProfile(null);
    expect(params().get("profile")).toBe("default");
    expect(params().get("mode")).toBe("builder");
  });
});

test("without WebGL the stage says the preview is unavailable, and the list still works", () => {
  device.webgl = false;
  render(<FittingRoom items={ITEMS} onClose={() => {}} />);
  expect(screen.queryByTitle("3D preview")).toBeNull();
  expect(screen.getByRole("status")).toHaveTextContent("The preview is unavailable.");
  const hat = screen.getByRole("checkbox", { name: /Hat/ });
  fireEvent.click(hat);
  expect(hat).not.toBeChecked();
  expect(screen.getByRole("status")).toHaveTextContent("The preview is unavailable.");
});

test("the ticked items go on a default mannequin through Unity's builder mode, and unticking one updates the scene in place", () => {
  render(<FittingRoom items={ITEMS} onClose={() => {}} />);
  expect(params().getAll("urn")).toEqual([HOODIE, HAT]);
  expect(params().get("profile")).toBe("default");
  expect(params().get("bodyShape")).toBe(MALE);
  expect(params().get("mode")).toBe("builder");
  expect(screen.getByRole("status").textContent).toBeTruthy();

  const win = frame().contentWindow!;
  const posted = vi.spyOn(win, "postMessage");
  act(() => {
    window.dispatchEvent(new MessageEvent("message", { data: { type: "ready" }, source: win, origin: PREVIEW }));
    window.dispatchEvent(new MessageEvent("message", { data: { type: "load", payload: { renderer: "unity" } }, source: win, origin: PREVIEW }));
  });
  fireEvent.click(screen.getByRole("checkbox", { name: /Hat/ }));
  expect(frame().contentWindow).toBe(win);
  const update = posted.mock.calls.at(-1)![0] as { type: string; payload: { options: Record<string, unknown> } };
  expect(update).toMatchObject({ type: "update", payload: { options: { urns: [HOODIE] } } });
  // Unity applies no fade setting from an update, and logs one it is sent: it stays on the mount URL.
  expect(params().get("disableFadeEffect")).toBe("true");
  expect(Object.keys(update.payload.options)).not.toContain("disableFadeEffect");
});

describe("when opening the fitting room from the cart", () => {
  beforeEach(() => {
    function Launcher() {
      const [open, setOpen] = useState(false);
      return (
        <>
          <button type="button" onClick={() => setOpen(true)}>
            Try on
          </button>
          {open ? <FittingRoom items={ITEMS} onClose={() => setOpen(false)} /> : null}
        </>
      );
    }

    render(<Launcher />);
    const opener = screen.getByRole("button", { name: "Try on" });
    opener.focus();
    fireEvent.click(opener);
  });

  it("should open a native dialog named Fitting room", () => {
    expect(screen.getByRole("dialog", { name: "Fitting room" }).matches("dialog[open]")).toBe(true);
  });

  it("should dismiss on Escape and return focus to the launcher", () => {
    fireEvent.keyDown(screen.getByRole("dialog", { name: "Fitting room" }), { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("button", { name: "Try on" })).toHaveFocus();
  });
});
