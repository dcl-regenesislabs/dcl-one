// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { PopupHost, resetPopups } from "@hud/design";
import { confirmOpenLink } from "@hud/features/chat/chatLinkPrompts";
import { MessageText } from "@hud/features/chat/chatText";
import { installEmbedGuards } from "./embed";

vi.hoisted(() => {
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshSig$: () => (type: unknown) => type,
    $RefreshReg$: () => {},
  });
});

let uninstall: (() => void) | undefined;
afterEach(() => {
  uninstall?.();
  uninstall = undefined;
  act(() => resetPopups());
  cleanup();
  vi.restoreAllMocks();
});

// /play/app.html runs in the /play shell's frame, so the embed guard watches its clicks.
it("leaves a chat link in the framed HUD to the HUD, which asks before opening it", async () => {
  uninstall = installEmbedGuards(window);
  const open = vi.spyOn(window, "open").mockReturnValue(null);
  render(
    <>
      <PopupHost />
      <MessageText
        text="https://decentraland.org 52,2"
        members={[]}
        styles={{ url: "", mention: "", location: "", world: "", bold: "", italic: "" }}
        onMention={vi.fn()}
        onLocation={vi.fn()}
        onUrl={(url) => void confirmOpenLink(url, vi.fn(async () => true))}
      />
    </>,
  );
  expect(fireEvent.click(screen.getByRole("link", { name: "https://decentraland.org" }))).toBe(false);
  expect(await screen.findByRole("button", { name: "Continue" })).toBeTruthy();
  expect(open).not.toHaveBeenCalled();
});
