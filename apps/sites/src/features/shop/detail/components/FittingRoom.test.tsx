// @vitest-environment jsdom
import "../../test-setup";
// The fitting room draws the ticked items on a mannequin in the wearable-preview iframe, and a change of items reloads
// the scene in place, not the iframe.

import { useState } from "react";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, test, vi } from "vitest";

import type { CatalogItem } from "@shop/discovery/lib/catalogItem";
import { primeRemoteFlags } from "@dcl/one-ui/apps/shop/remote-flags";
import FittingRoom from "./FittingRoom";

const PREVIEW = "https://wearable-preview.decentraland.org";
const MALE = "urn:decentraland:off-chain:base-avatars:BaseMale";
const HOODIE = "urn:decentraland:matic:collections-v2:0x0768847951fddd4e73e670800da26d953a77059b:0";
const HAT = "urn:decentraland:matic:collections-v2:0x0768847951fddd4e73e670800da26d953a77059b:1";

const device = vi.hoisted(() => ({ webgl: true }));
vi.mock("@/features/shop/detail/lib/pickRenderer", () => ({
  pickRenderer: () => (device.webgl ? { renderer: "full", reason: "connection-ok" } : { renderer: "lite", reason: "no-webgl" }),
}));
vi.mock("@/features/wearable-preview/WearablePreview", () => ({
  default: () => {
    throw new Error("the fitting room must not draw the three.js scene");
  },
}));

const item = (id: string, urn: string, wearableCategory: string, name: string) =>
  ({ id, urn, name, category: "wearable", wearableCategory, thumbnail: `https://thumbs.example/${id}.png` }) as unknown as CatalogItem;
const ITEMS = [item("hoodie", HOODIE, "upper_body", "Hoodie"), item("hat", HAT, "hat", "Hat")];

const frame = () => screen.getByTitle("3D preview") as HTMLIFrameElement;
const params = () => new URL(frame().src).searchParams;

beforeEach(() => primeRemoteFlags({ "dapps-unity-wearable-preview": true }));
afterEach(() => {
  cleanup();
  primeRemoteFlags(null);
  device.webgl = true;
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
