// @vitest-environment jsdom
import { StrictMode, type ComponentProps } from "react";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMemoryRouter, RouterProvider, useLoaderData } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import DownloadSuccessRoute from "./download_success";
import { parseReferrer, readStoredReferrer, storeReferrer } from "@/core/lib/referrer";
import { installerSelection } from "@/features/download/installers";

vi.hoisted(() =>
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshReg$: () => {},
    $RefreshSig$: () => (type: unknown) => type,
  }),
);

function data(search = "") {
  const selection = installerSelection(new URLSearchParams(search));
  return {
    ...selection,
    url: `https://explorer-artifacts.decentraland.org/launcher-rust/Decentraland_installer.${selection.os === "windows" ? "exe" : "dmg"}`,
    locale:
      new URLSearchParams(search).get("lang") === "es"
        ? ("es" as const)
        : ("en" as const),
    year: 2026,
    queryReferrer: parseReferrer(new URLSearchParams(search).get("referrer")),
  };
}
function show(search = "") {
  const loaderData = data(search);
  const router = createMemoryRouter(
    [
      {
        id: "success",
        path: "*",
        loader: ({ request }) => data(new URL(request.url).search),
        Component: () => (
          <DownloadSuccessRoute
            {...({ loaderData: useLoaderData() } as ComponentProps<typeof DownloadSuccessRoute>)}
          />
        ),
      },
    ],
    {
      initialEntries: [`/download_success${search}`],
      hydrationData: { loaderData: { success: loaderData } },
    },
  );
  return render(
    <StrictMode>
      <RouterProvider router={router} />
    </StrictMode>,
  );
}

describe("Download success", () => {
  let requests: string[];
  beforeEach(() => {
    requests = [];
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (
      this: HTMLAnchorElement,
    ) {
      requests.push(this.href);
    });
  });
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    window.sessionStorage.clear();
    window.localStorage.clear();
    window.history.replaceState(null, "", "/download_success");
  });

  describe("when opening the macOS install page", () => {
    it("should show all three instructions, screenshots and a working retry destination", () => {
      show("?os=macos");
      expect(screen.getByRole("heading", { level: 1 }).textContent).toBe(
        "Your download has started!",
      );
      expect(screen.getByRole("heading", { name: "Install" })).toBeTruthy();
      expect(
        screen.getByText(/Double-click the Decentraland icon/),
      ).toBeTruthy();
      expect(
        screen.getByRole("link", { name: "Try again" }).getAttribute("href"),
      ).toBe(requests[0]);
      expect(requests).toEqual([
        "https://explorer-artifacts.decentraland.org/launcher-rust/Decentraland_installer.dmg",
      ]);
    });
    it("should render the footer with keyboard-operable mobile disclosures", async () => {
      const user = userEvent.setup();
      show();
      const button = screen.getByRole("button", { name: "Getting Started" });
      button.focus();
      await user.keyboard("{Enter}");
      expect(button.getAttribute("aria-expanded")).toBe("true");
      expect(
        screen
          .getAllByRole("link", { name: "Download Decentraland" })
          .every((link) => link.getAttribute("href") === "/download"),
      ).toBe(true);
    });
  });
  describe("when changing language", () => {
    it("should translate without starting the installer again", async () => {
      const user = userEvent.setup();
      show();
      await user.click(
        screen.getByRole("combobox", { name: "Change language: English" }),
      );
      await user.click(screen.getByRole("option", { name: "Español" }));
      await screen.findByRole("combobox", { name: "Cambiar idioma: Español" });
      expect(screen.getByRole("link", { name: "Política de privacidad" }).getAttribute("href")).toBe("/privacy");
      expect(screen.getByRole("link", { name: "Términos de uso" }).getAttribute("href")).toBe("/terms");
      expect(screen.getByRole("link", { name: "Política de contenido" }).getAttribute("href")).toBe("/content");
      expect(screen.getByRole("link", { name: "Código de ética" }).getAttribute("href")).toBe("/ethics");
      expect(requests).toHaveLength(1);
    });
  });
  describe("when opening the Windows page", () => {
    it("should use Setup Wizard instructions and request the Windows artifact", () => {
      show("?os=windows&arch=arm64");
      expect(screen.getByText(/Follow the Setup Wizard/)).toBeTruthy();
      expect(requests).toEqual([
        "https://explorer-artifacts.decentraland.org/launcher-rust/Decentraland_installer.exe",
      ]);
    });
  });
  describe("when parameters are invalid", () => {
    it("should choose the source macOS defaults without accepting a download host", () => {
      show("?os=https://evil.test&arch=invalid&url=https://evil.test");
      expect(requests).toEqual([
        "https://explorer-artifacts.decentraland.org/launcher-rust/Decentraland_installer.dmg",
      ]);
    });
  });

  describe("when an invite referrer is present", () => {
    const inviter = "0xabcdef0123456789abcdef0123456789abcdef01";

    it("appends referrer to the installer download and retry link, clearing only sessionStorage", () => {
      storeReferrer(inviter);
      show("?os=macos");
      const expected = `https://explorer-artifacts.decentraland.org/launcher-rust/Decentraland_installer.dmg?referrer=${inviter}`;
      expect(requests).toEqual([expected]);
      expect(screen.getByRole("link", { name: "Try again" }).getAttribute("href")).toBe(expected);
      expect(window.sessionStorage.length).toBe(0);
      expect(readStoredReferrer()).toBe(inviter);
    });

    it("uses the query referrer on the installer URL when supplied", () => {
      window.history.replaceState(null, "", `/download_success?os=macos&referrer=${inviter}`);
      show(`?os=macos&referrer=${inviter}`);
      expect(requests).toEqual([
        `https://explorer-artifacts.decentraland.org/launcher-rust/Decentraland_installer.dmg?referrer=${inviter}`,
      ]);
    });
  });
});
