// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from "vitest";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { getAddress, toHex } from "viem";
import {
  dclLogoUrl as sitesLogo,
  SitesLocaleContext,
  type SitesLocale,
  SiteLayout,
  ChromeAuthContext,
  type ChromeAuth,
} from "@dcl/one-ui";
import { forgetSignIn, recordSignIn } from "@/data/lib/auth/signin-kind";
import { setIdentity } from "@/data/lib/auth/session";
import { primeRemoteFlags } from "@dcl/one-ui/apps/shop/remote-flags";
import WearablePreview from "../../wearable-preview/WearablePreview";
import ChromeNavBridge from "./ChromeNavBridge";
import SitesTopBar from "./SitesTopBar";
import SitesLayout from "./SitesLayout";

vi.hoisted(() => {
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshSig$: () => (type: unknown) => type,
    $RefreshReg$: () => {},
  });
});

const { callBalance } = vi.hoisted(() => ({ callBalance: vi.fn() }));
vi.mock("@/data/lib/shop/checkout/chain/rpc", async (importOriginal) => ({
  ...await importOriginal<typeof import("@/data/lib/shop/checkout/chain/rpc")>(),
  shopChainReader: () => ({ call: callBalance }),
}));

vi.mock("../../wearable-preview/WearablePreview", () => ({
  default: vi.fn(({ profile }: { profile?: string }) => <canvas data-profile={profile} />),
}));

let baseAuth: ChromeAuth;
function Host({
  auth = baseAuth,
  children = <SitesTopBar active="shop" />,
  pathname = "/shop",
  locale = "en",
}: {
  auth?: ChromeAuth;
  children?: React.ReactNode;
  pathname?: string;
  locale?: SitesLocale;
}) {
  const [client] = React.useState(
    () => new QueryClient({ defaultOptions: { queries: { retry: false } } }),
  );
  return (
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[pathname]}>
        <ChromeAuthContext.Provider value={auth}>
          <SitesLocaleContext.Provider value={{ locale, onSelect: () => {} }}>
            <ChromeNavBridge>{children}</ChromeNavBridge>
          </SitesLocaleContext.Provider>
        </ChromeAuthContext.Provider>
      </MemoryRouter>
    </QueryClientProvider>
  );
}
import * as React from "react";
beforeEach(() => {
  baseAuth = {
    signedIn: false,
    account: "",
    mana: "",
    name: "",
    committee: false,
  };
  primeRemoteFlags({});
  window.matchMedia = vi.fn().mockImplementation((query) => ({
    matches: false,
    media: query,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
  }));
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
});
afterEach(() => {
  cleanup();
  setIdentity(null);
  primeRemoteFlags(null);
  forgetSignIn();
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});

const shopAccount = "0x" + "ab".repeat(20);
const otherAccount = "0x" + "cd".repeat(20);
const checksummedAccount = getAddress(shopAccount);

function enableMarketplace(signer = shopAccount) {
  setIdentity({
    signer,
    ephemeral: { address: signer, privateKey: "0x00" },
    expiration: new Date(Date.now() + 60_000).toISOString(),
    authChain: [],
  });
  recordSignIn(signer, "web3");
  primeRemoteFlags({ "dapps-shop-marketplace-features": true });
}

function walletEvents() {
  type Listener = (...args: unknown[]) => void;
  const listeners = new Map<string, Set<Listener>>();
  return {
    on(event: string, listener: Listener) {
      const active = listeners.get(event) ?? new Set<Listener>();
      active.add(listener);
      listeners.set(event, active);
    },
    removeListener(event: string, listener: Listener) {
      listeners.get(event)?.delete(listener);
    },
    emit(event: string, ...args: unknown[]) {
      for (const listener of [...(listeners.get(event) ?? [])]) listener(...args);
    },
  };
}

function pendingWalletRead() {
  let resolve!: (accounts: string[]) => void;
  const promise = new Promise<string[]>((settle) => { resolve = settle; });
  return { request: () => promise, resolve };
}

type Menu = ReturnType<typeof within>;

describe("Sites native chrome integration", () => {
  describe("when the visitor switches to Spanish on Events", () => {
    beforeEach(() => {
      render(<Host pathname="/events" locale="es"><SitesLayout active="whatson">Events content</SitesLayout></Host>);
    });

    it("should localize the shared skip link", () => {
      expect(screen.getByRole("link", { name: "Saltar al contenido" })).toBeTruthy();
    });

    it("should localize the navigation and keep the Events link active", () => {
      fireEvent.click(screen.getByRole("button", { name: "Descubrir" }));
      expect(screen.getByRole("link", { name: "Eventos" }).getAttribute("aria-current")).toBe("page");
    });

    it("should localize the creator documentation link under Create", () => {
      fireEvent.click(screen.getByRole("button", { name: "Crear" }));
      expect(screen.getByRole("link", { name: "Documentación para creadores" }).getAttribute("href")).toBe("/docs/creator/");
    });
  });

  describe("when the visitor is signed out", () => {
    beforeEach(() => {
      render(<Host />);
    });

    it("should render one banner", () => {
      expect(screen.getAllByRole("banner")).toHaveLength(1);
    });

    describe("and the Shop dropdown is opened", () => {
      beforeEach(() => {
        fireEvent.click(screen.getByRole("button", { name: "Shop" }));
      });

      it("should keep the Shop All destination", () => {
        expect(screen.getByRole("link", { name: "Shop All" }).getAttribute("href")).toBe("/shop/overview");
      });

      it("should not offer LAND", () => {
        expect(screen.queryByRole("link", { name: "LAND" })).toBeNull();
      });
    });

    describe("and the Discover dropdown is opened", () => {
      beforeEach(() => {
        fireEvent.click(screen.getByRole("button", { name: "Discover" }));
      });

      it("should keep the Events and Places destinations", () => {
        expect(
          screen.getByRole("link", { name: "Events" }).getAttribute("href"),
        ).toBe("/events");
        expect(
          screen.getByRole("link", { name: "Places" }).getAttribute("href"),
        ).toBe("/places");
      });
    });

    it("should offer sign-in and no credits", () => {
      expect(screen.getByRole("link", { name: "Sign in" })).toBeTruthy();
      expect(screen.queryByLabelText("Credits")).toBeNull();
    });
  });

  describe("when the marketplace is on and the wallet read is pending on an emote items page", () => {
    let wallet: ReturnType<typeof walletEvents>;
    let resolve: (accounts: string[]) => void;

    beforeEach(() => {
      enableMarketplace();
      wallet = walletEvents();
      const read = pendingWalletRead();
      resolve = read.resolve;
      vi.stubGlobal("ethereum", { ...wallet, request: read.request });
      render(
        <Host
          pathname="/shop/items?category=emote"
          auth={{ ...baseAuth, signedIn: true, account: shopAccount }}
        />,
      );
      fireEvent.click(screen.getByRole("button", { name: "Shop" }));
    });

    it("should select the Shop item from the router query", () => {
      expect(screen.getByRole("link", { name: "Emotes" }).getAttribute("aria-current")).toBe("page");
    });

    it("should link Names", () => {
      expect(screen.getByRole("link", { name: /names/i }).getAttribute("href")).toBe("/shop/names");
    });

    // LAND's page is anyone's with the rollout on (market/access-rule.ts `everyone`): no wallet read decides it.
    it("should offer LAND before the wallet read answers", async () => {
      expect((await screen.findByRole("link", { name: "LAND" })).getAttribute("href")).toBe("/shop/lands");
    });

    describe("and the wallet read matches the session", () => {
      beforeEach(async () => {
        await act(async () => resolve([checksummedAccount]));
      });

      it("should offer LAND", async () => {
        expect((await screen.findByRole("link", { name: "LAND" })).getAttribute("href")).toBe("/shop/lands");
      });

      describe("and the mobile menu's Shop section is opened", () => {
        let menu: Menu;

        beforeEach(async () => {
          await screen.findByRole("link", { name: "LAND" });
          fireEvent.click(screen.getByRole("button", { name: "Open menu" }));
          menu = within(screen.getByRole("dialog", { name: "Menu" }));
          fireEvent.click(menu.getByRole("button", { name: "Shop" }));
        });

        it("should offer LAND", () => {
          expect(menu.getByRole("link", { name: "LAND" }).getAttribute("href")).toBe("/shop/lands");
        });

        it("should select the Shop item", () => {
          expect(menu.getByRole("link", { name: "Emotes" }).getAttribute("aria-current")).toBe("page");
        });

        describe("and the wallet switches to another account", () => {
          beforeEach(() => {
            act(() => wallet.emit("accountsChanged", [otherAccount]));
          });

          it("should keep LAND", () => {
            expect(menu.getByRole("link", { name: "LAND" })).toBeTruthy();
          });

          describe("and it switches back", () => {
            beforeEach(() => {
              act(() => wallet.emit("accountsChanged", [checksummedAccount]));
            });

            it("should offer LAND again", () => {
              expect(menu.getByRole("link", { name: "LAND" })).toBeTruthy();
            });
          });
        });
      });
    });
  });

  describe.each([
    { accounts: [otherAccount], reason: "a different account" },
    { accounts: [], reason: "an empty list" },
    { accounts: null, reason: "a rejection" },
  ])(
    "when the wallet read settles with $reason",
    ({ accounts }) => {
      let request: Mock<() => Promise<string[]>>;

      beforeEach(() => {
        enableMarketplace();
        request = vi.fn(async () => {
          if (accounts === null) throw new Error("Wallet read denied");
          return accounts;
        });
        vi.stubGlobal("ethereum", { request });
        render(<Host auth={{ ...baseAuth, signedIn: true, account: shopAccount }} />);
      });

      it("should read the wallet's accounts", () => {
        expect(request).toHaveBeenCalledWith({ method: "eth_accounts" });
      });

      describe("and the Shop dropdown is opened", () => {
        beforeEach(async () => {
          await act(async () => { await request.mock.results[0]!.value.catch(() => undefined); });
          fireEvent.click(screen.getByRole("button", { name: "Shop" }));
        });

        it("should show the marketplace items", () => {
          expect(screen.getByRole("link", { name: /names/i })).toBeTruthy();
        });

        it("should still offer LAND: the wallet does not decide it", () => {
          expect(screen.getByRole("link", { name: "LAND" })).toBeTruthy();
        });
      });
    },
  );

  describe("when the chrome account differs from the Sites session", () => {
    beforeEach(async () => {
      enableMarketplace(otherAccount);
      const request = vi.fn().mockResolvedValue([checksummedAccount]);
      vi.stubGlobal("ethereum", { request });
      render(<Host auth={{ ...baseAuth, signedIn: true, account: shopAccount }} />);
      await act(async () => { await request.mock.results[0]?.value; });
      fireEvent.click(screen.getByRole("button", { name: "Shop" }));
    });

    it("should keep LAND hidden", () => {
      expect(screen.queryByRole("link", { name: "LAND" })).toBeNull();
    });
  });

  describe("when a stale wallet read resolves after an account change", () => {
    beforeEach(async () => {
      enableMarketplace();
      const wallet = walletEvents();
      const { request, resolve } = pendingWalletRead();
      vi.stubGlobal("ethereum", { ...wallet, request });
      render(<Host auth={{ ...baseAuth, signedIn: true, account: shopAccount }} />);
      fireEvent.click(screen.getByRole("button", { name: "Shop" }));

      act(() => wallet.emit("accountsChanged", [otherAccount]));
      await act(async () => resolve([checksummedAccount]));
    });

    it("should still offer LAND: the wallet does not decide it", () => {
      expect(screen.getByRole("link", { name: "LAND" })).toBeTruthy();
    });
  });

  describe("when the mobile menu's Discover section is opened on /events", () => {
    let menu: Menu;

    beforeEach(() => {
      render(
        <Host pathname="/events" children={<SitesTopBar active="events" />} />,
      );
      fireEvent.click(screen.getByRole("button", { name: "Open menu" }));
      menu = within(screen.getByRole("dialog", { name: "Menu" }));
      fireEvent.click(menu.getByRole("button", { name: "Discover" }));
    });

    it("should show the canonical Events destination as selected", () => {
      const events = menu.getByRole("link", { name: "Events" });
      expect(events.getAttribute("href")).toBe("/events");
      expect(events.getAttribute("aria-current")).toBe("page");
    });

    it("should not show a What's on item", () => {
      expect(menu.queryByRole("link", { name: "What's on" })).toBeNull();
    });
  });

  describe.each([false, true])(
    "when the mobile menu's Discover section is opened on /places with signedIn=%s",
    (signedIn) => {
      let menu: Menu;

      beforeEach(() => {
        render(
          <Host
            pathname="/places"
            auth={{ ...baseAuth, signedIn, account: signedIn ? "0xa" : "" }}
            children={<SitesTopBar active="explore" />}
          />,
        );
        fireEvent.click(screen.getByRole("button", { name: "Open menu" }));
        menu = within(screen.getByRole("dialog", { name: "Menu" }));
        fireEvent.click(menu.getByRole("button", { name: "Discover" }));
      });

      it("should keep Places accessible and selected", () => {
        const places = menu.getByRole("link", { name: "Places" });
        expect(places.getAttribute("href")).toBe("/places");
        expect(places.getAttribute("aria-current")).toBe("page");
      });

      it("should not select Events", () => {
        expect(
          menu.getByRole("link", { name: "Events" }).getAttribute("aria-current"),
        ).toBeNull();
      });
    },
  );

  describe("when a SiteLayout forwards account and balance slots and the mobile menu opens", () => {
    let tab: Mock<() => void>;

    beforeEach(() => {
      tab = vi.fn();
      render(
        <Host
          children={
            <SiteLayout
              sections={(close) => (
                <button
                  onClick={() => {
                    tab();
                    close();
                  }}
                >
                  Photos
                </button>
              )}
              navigation={
                <SitesTopBar
                  balances={<a href="/shop/credits">Real credits</a>}
                  accountControl={<button>Host account</button>}
                />
              }
            >
              Body
            </SiteLayout>
          }
          auth={{ ...baseAuth, signedIn: true, account: "0xA" }}
        />,
      );
      fireEvent.click(screen.getByRole("button", { name: "Open menu" }));
    });

    it("should forward the balance slot once", () => {
      expect(screen.getAllByText("Real credits")).toHaveLength(1);
    });

    it("should forward the account slot once", () => {
      expect(
        screen.getAllByRole("button", { name: "Host account" }),
      ).toHaveLength(1);
    });

    describe("and a callback tab is picked", () => {
      beforeEach(() => {
        fireEvent.click(
          within(screen.getByRole("dialog", { name: "Menu" })).getByRole("button", {
            name: "Photos",
          }),
        );
      });

      it("should run the tab's callback", () => {
        expect(tab).toHaveBeenCalledOnce();
      });

      it("should close the mobile menu", async () => {
        await waitFor(() =>
          expect(screen.queryByRole("dialog", { name: "Menu" })).toBeNull(),
        );
      });
    });
  });

  describe("when account A's notifications were open and the account goes A to B to A", () => {
    beforeEach(async () => {
      const fetchNotifications = vi.fn(async () => ({ notifications: [] }));
      const a = {
        ...baseAuth,
        signedIn: true,
        account: "0xa",
        fetchNotifications,
      };
      const view = render(<Host auth={a} />);
      fireEvent.click(screen.getByRole("button", { name: "Open menu" }));
      fireEvent.click(
        within(screen.getByRole("dialog", { name: "Menu" })).getByRole("button", {
          name: "Notifications",
        }),
      );
      await screen.findByText("No Notifications Yet");
      view.rerender(<Host auth={{ ...a, account: "0xb" }} />);
      view.rerender(<Host auth={a} />);
    });

    it("should not spontaneously reopen account A's notifications", () => {
      expect(screen.queryByRole("dialog", { name: "Notifications" })).toBeNull();
    });
  });

  describe("when the mobile drawer opens notifications", () => {
    let release: (value: unknown) => void;

    beforeEach(() => {
      release = () => {};
      const fetchNotifications = vi.fn(
        () =>
          new Promise<unknown>((resolve) => {
            release = resolve;
          }),
      );
      render(
        <Host
          auth={{
            ...baseAuth,
            signedIn: true,
            account: "0xa",
            fetchNotifications,
          }}
        />,
      );
      fireEvent.click(screen.getByRole("button", { name: "Open menu" }));
      fireEvent.click(
        within(screen.getByRole("dialog", { name: "Menu" })).getByRole("button", {
          name: "Notifications",
        }),
      );
    });

    it("should close the mobile drawer", () => {
      expect(screen.queryByRole("dialog", { name: "Menu" })).toBeNull();
    });

    it("should open the notifications dialog", () => {
      expect(screen.getByRole("dialog", { name: "Notifications" })).toBeTruthy();
    });

    it("should show the notifications loading", () => {
      expect(screen.getByRole("status").textContent).toContain(
        "Loading notifications",
      );
    });

    describe("and it is closed before the request settles", () => {
      beforeEach(async () => {
        fireEvent.click(screen.getByRole("button", { name: "Close" }));
        await act(async () => {
          release({ notifications: [] });
        });
      });

      it("should stay closed", () => {
        expect(screen.queryByRole("dialog", { name: "Notifications" })).toBeNull();
      });
    });
  });
});

describe("when a Sites page reports its area", () => {
  describe.each([
    ["explore", "/places", "Places", "Events"],
    ["events", "/events", "Events", "Places"],
    ["whatson", "/events", "Events", "Places"],
  ] as const)(
    "and the area is %s on %s",
    (area, path, item, other) => {
      beforeEach(() => {
        render(<Host pathname={path} children={<SitesTopBar active={area} />} />);
        const discover = screen.getByRole("button", { name: "Discover" });
        fireEvent.click(discover);
      });

      it(`should select Discover's ${item} item`, () => {
        expect(
          screen.getByRole("link", { name: item }).getAttribute("aria-current"),
        ).toBe("page");
      });

      it(`should not select ${other}`, () => {
        expect(
          screen.getByRole("link", { name: other }).getAttribute("aria-current"),
        ).toBeNull();
      });
    },
  );

  describe("and the area is outside the navigation", () => {
    beforeEach(() => {
      render(
        <Host pathname="/social/" children={<SitesTopBar active="social" />} />,
      );
    });

    it("should select no section", () => {
      expect(document.querySelector('[aria-current="page"]')).toBeNull();
    });
  });
});

describe("signed-in account portrait", () => {
  let auth: ChromeAuth;
  let desktop: EventTarget & { matches: boolean };
  let view: ReturnType<typeof render>;
  const trigger = () => screen.getByRole("button", { name: "Account: Ada" });
  const snapshot = () => document.querySelector<HTMLImageElement>('img[src="/body.png"]');
  const portrait = () => document.querySelector("canvas[data-profile]");
  const status = (value: "ready" | "empty" | "error") =>
    act(() => vi.mocked(WearablePreview).mock.lastCall![0].onStatus?.(value));

  beforeEach(() => {
    desktop = Object.assign(new EventTarget(), { matches: true });
    const matchMedia = window.matchMedia;
    vi.stubGlobal("matchMedia", (query: string) =>
      query === "(min-width: 1024px)" ? desktop : matchMedia(query));
    auth = { ...baseAuth, signedIn: true, name: "Ada", account: shopAccount, bodyUrl: "/body.png", avatarUrl: "/face.png" };
    view = render(<Host pathname={`/profile/${otherAccount}`} auth={auth} />);
  });

  it("should render the signed-in account on open and restore its snapshot after a renderer failure", () => {
    expect(portrait()).toBeNull();
    fireEvent.click(trigger());
    expect(portrait()?.getAttribute("data-profile")).toBe(shopAccount);
    const loadingImage = snapshot()!;
    expect(loadingImage).toBeTruthy();
    status("ready");
    expect(snapshot()).toBeNull();
    fireEvent.error(loadingImage);
    expect(portrait()).toBeTruthy();
    status("error");
    expect(snapshot()).toBeTruthy();
    expect(portrait()).toBeNull();
    fireEvent.click(trigger());
    expect(portrait()).toBeNull();
    view.rerender(<Host auth={{ ...auth, account: otherAccount }} />);
    fireEvent.click(trigger());
    expect(portrait()?.getAttribute("data-profile")).toBe(otherAccount);
    expect(snapshot()).toBeTruthy();
  });

  it("should release the desktop portrait on resize and recreate it when the open panel becomes wide again", () => {
    fireEvent.click(trigger());
    const first = portrait();
    expect(first).toBeTruthy();
    act(() => { desktop.matches = false; desktop.dispatchEvent(new Event("change")); });
    expect(portrait()).toBeNull();
    expect(trigger().querySelector("img")?.getAttribute("src")).toBe("/face.png");
    act(() => { desktop.matches = true; desktop.dispatchEvent(new Event("change")); });
    expect(portrait()).toBeTruthy();
    expect(portrait()).not.toBe(first);
  });

  it("should try the viewer without a snapshot and keep the menu usable after an empty avatar", () => {
    view.rerender(<Host auth={{ ...auth, bodyUrl: undefined }} />);
    fireEvent.click(trigger());
    expect(portrait()?.getAttribute("data-profile")).toBe(shopAccount);
    const slot = portrait()!.parentElement!.parentElement!;
    status("empty");
    expect(slot.childElementCount).toBe(0);
    expect(trigger().querySelector("img")?.getAttribute("src")).toBe("/face.png");
    expect(screen.getByRole("link", { name: "View Profile" })).toBeTruthy();
    fireEvent.click(trigger());
    fireEvent.click(trigger());
    expect(portrait()?.getAttribute("data-profile")).toBe(shopAccount);
  });

  it("should finish loading the same viewer after a broken snapshot and release it on error", () => {
    fireEvent.click(trigger());
    const loading = portrait();
    expect(loading).toBeTruthy();
    fireEvent.error(snapshot()!);
    expect(snapshot()).toBeNull();
    status("ready");
    expect(portrait()).toBe(loading);
    status("error");
    expect(portrait()).toBeNull();
    expect(snapshot()).toBeNull();
    expect(screen.getByRole("link", { name: "View Profile" })).toBeTruthy();
  });
});

describe("when the signed-in web visitor opens the profile", () => {
  let logout: Mock<() => void>;
  let switchAccount: Mock<() => void>;

  beforeEach(() => {
    logout = vi.fn();
    switchAccount = vi.fn();
    render(
      <Host pathname="/events" auth={{
        ...baseAuth, signedIn: true, account: "0xA", name: "Ada",
        onSignOut: logout, onSwitchAccount: switchAccount,
      }} />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Account: Ada" }));
  });

  it("should show the profile links in order", () => {
    const profile = screen.getByRole("link", { name: "View Profile" });
    const panel = profile.closest("[tabindex='-1']")!;
    expect(within(panel as HTMLElement).getAllByRole("link").map((link) => link.getAttribute("href")))
      .toEqual(["/profile/0xa", "/shop/my-items", "/account", "/shop/settings"]);
  });

  it("should not offer to switch account", () => {
    expect(screen.queryByRole("button", { name: "Switch account" })).toBeNull();
  });

  describe("and Logout is clicked", () => {
    beforeEach(() => {
      fireEvent.click(screen.getByRole("button", { name: "Logout" }));
    });

    it("should log out", () => {
      expect(logout).toHaveBeenCalledOnce();
    });
  });
});

describe("when Nav Profile reads the matching browser wallet", () => {
  const bodyUrl = "https://example.com/avatar-body.png";
  let request: ReturnType<typeof vi.fn>;
  let wallet: ReturnType<typeof walletEvents>;
  let avatar: HTMLElement;
  let panel: HTMLElement;

  beforeEach(() => {
    wallet = walletEvents();
    request = vi.fn(async ({ method }: { method: string }) => {
      if (method === "eth_accounts") return [checksummedAccount];
      if (method === "eth_chainId") return "0x1";
      throw new Error(method);
    });
    vi.stubGlobal("ethereum", { ...wallet, request });
    recordSignIn(shopAccount, "web3");
    callBalance.mockImplementation(async (chain: number) => {
      if (chain === 1) return toHex(0n, { size: 32 });
      throw new Error("Polygon RPC unavailable");
    });
    render(
      <Host
        pathname="/"
        locale="es"
        auth={{ ...baseAuth, signedIn: true, account: shopAccount, name: "Ada", bodyUrl }}
      />,
    );
  });

  describe("and the panel stays closed", () => {
    beforeEach(async () => {
      await act(async () => {});
    });

    it("should read the wallet's accounts", () => {
      expect(request).toHaveBeenCalledWith({ method: "eth_accounts" });
    });

    it("should read MANA on both networks for the header", async () => {
      await waitFor(() => expect(callBalance).toHaveBeenCalledTimes(2));
    });

    it("should show the Ethereum balance in the header, linked to the wallets page", async () => {
      const balance = await screen.findByTestId("navbar-mana-ethereum");
      expect(balance.getAttribute("href")).toBe("/account/wallets");
      expect(balance.getAttribute("aria-label")).toBe("0 MANA en Ethereum");
    });

    it("should leave the failed Polygon balance out of the header", async () => {
      await screen.findByTestId("navbar-mana-ethereum");
      expect(screen.queryByTestId("navbar-mana-polygon")).toBeNull();
    });
  });

  describe("and the panel opens", () => {
    beforeEach(() => {
      avatar = screen.getByRole("button", { name: "Cuenta: Ada" });
      fireEvent.click(avatar);
    });

    it("should show the wallet network control", async () => {
      expect(await screen.findByRole("combobox", { name: "Red de la billetera" })).toBeTruthy();
    });

    describe("and Polygon is chosen", () => {
      let select: HTMLSelectElement;
      let polygon: string;
      let answerSwitch: (outcome: "switch" | "refuse") => void;

      beforeEach(async () => {
        select = (await screen.findByRole("combobox", { name: "Red de la billetera" })) as HTMLSelectElement;
        polygon = within(select).getByRole("option", { name: "Polygon" }).getAttribute("value")!;
        let chain = "0x1";
        request.mockImplementation(async ({ method }: { method: string }) => {
          if (method === "eth_accounts") return [checksummedAccount];
          if (method === "eth_chainId") return chain;
          if (method === "wallet_switchEthereumChain") {
            return new Promise((resolve, reject) => {
              answerSwitch = (outcome) => {
                if (outcome === "refuse") {
                  reject(Object.assign(new Error("User rejected the request."), { code: 4001 }));
                  return;
                }
                chain = `0x${Number(polygon).toString(16)}`;
                resolve(null);
              };
            });
          }
          throw new Error(method);
        });
        fireEvent.change(select, { target: { value: polygon } });
        await waitFor(() => expect(select.disabled).toBe(true));
      });

      it("should ask the wallet for Polygon", () => {
        expect(request).toHaveBeenCalledWith({
          method: "wallet_switchEthereumChain",
          params: [{ chainId: `0x${Number(polygon).toString(16)}` }],
        });
      });

      it("should hold the control while the wallet answers", () => {
        expect(select.disabled).toBe(true);
      });

      describe("and the wallet switches", () => {
        beforeEach(async () => {
          await act(async () => answerSwitch("switch"));
          await waitFor(() => expect(select.disabled).toBe(false));
        });

        it("should show Polygon", () => {
          expect(select.value).toBe(polygon);
        });
      });

      describe("and the wallet refuses", () => {
        beforeEach(async () => {
          await act(async () => answerSwitch("refuse"));
          await waitFor(() => expect(select.disabled).toBe(false));
        });

        it("should keep Ethereum", () => {
          expect(select.value).toBe("1");
        });
      });
    });

    describe("and the MANA reads settle with a Polygon RPC failure", () => {
      let openPanel: HTMLElement | null;

      beforeEach(async () => {
        await screen.findByRole("combobox", { name: "Red de la billetera" });
        openPanel = document.getElementById(avatar.getAttribute("aria-controls")!);
        await screen.findByTestId("navbar-mana-ethereum");
      });

      it("should keep the available balance in the header only", () => {
        expect(screen.getByTestId("navbar-mana-ethereum").textContent).toBe("0");
        expect(openPanel?.querySelector("[data-balance]")).toBeNull();
      });

      it("should read both networks", () => {
        expect(callBalance).toHaveBeenCalledTimes(2);
      });

      it("should drop the failed Polygon balance", () => {
        expect(screen.queryByTestId("navbar-mana-polygon")).toBeNull();
      });

      it("should show the avatar body lazily", () => {
        expect(openPanel?.querySelector('img[loading="lazy"]')?.getAttribute("src")).toBe(bodyUrl);
      });
    });

    describe("and the connected wallet changes", () => {
      beforeEach(async () => {
        await screen.findByRole("combobox", { name: "Red de la billetera" });
        await waitFor(() => expect(callBalance).toHaveBeenCalledTimes(2));
        await act(async () => wallet.emit("accountsChanged", [otherAccount]));
      });

      it("should hide the wallet controls", () => {
        expect(screen.queryByRole("combobox", { name: "Red de la billetera" })).toBeNull();
      });

      it("should hide the MANA balance", () => {
        expect(screen.queryByTestId("navbar-mana-ethereum")).toBeNull();
      });

      describe("and the panel is toggled again", () => {
        beforeEach(async () => {
          await act(async () => {
            fireEvent.click(avatar);
            fireEvent.click(avatar);
          });
        });

        it("should not read MANA again", () => {
          expect(callBalance).toHaveBeenCalledTimes(2);
        });
      });
    });
  });

  describe("and the eligible MANA reads are pending when the panel opens", () => {
    let resolveBalance: (value: string) => void;

    beforeEach(async () => {
      resolveBalance = () => undefined;
      const pending = new Promise<string>((resolve) => { resolveBalance = resolve; });
      callBalance.mockReturnValue(pending);
      await act(async () => { await request.mock.results[0]!.value; });
      avatar = screen.getByRole("button", { name: "Cuenta: Ada" });
      fireEvent.click(avatar);
      panel = document.getElementById(avatar.getAttribute("aria-controls")!)!;
    });

    it("should keep the panel actions available without a busy balance row", () => {
      expect(within(panel).getByRole("link", { name: "Ver perfil" })).toBeTruthy();
      expect(panel.querySelector('[aria-busy="true"]')).toBeNull();
    });

    it("should show no amounts yet", () => {
      expect(panel.querySelector("[data-balance]")).toBeNull();
    });

    describe("and the reads resolve", () => {
      beforeEach(async () => {
        await act(async () => resolveBalance(toHex(0n, { size: 32 })));
        await screen.findByTestId("navbar-mana-polygon");
      });

      it("should show the settled Polygon amount only in the header", () => {
        expect(screen.getByTestId("navbar-mana-polygon").textContent).toBe("0");
        expect(panel.querySelector("[data-balance]")).toBeNull();
      });
    });
  });

  describe("and both MANA reads fail before the panel opens", () => {
    beforeEach(async () => {
      callBalance.mockRejectedValue(new Error("RPC unavailable"));
      await act(async () => { await request.mock.results[0]!.value; });
      await waitFor(() => expect(callBalance).toHaveBeenCalledTimes(2));
      avatar = screen.getByRole("button", { name: "Cuenta: Ada" });
      fireEvent.click(avatar);
      panel = document.getElementById(avatar.getAttribute("aria-controls")!)!;
      await waitFor(() => expect(panel.querySelector('[aria-busy="true"]')).toBeNull());
    });

    it("should read each network once", () => {
      expect(callBalance).toHaveBeenCalledTimes(2);
    });

    it("should show no MANA in the header", () => {
      expect(screen.queryByTestId("navbar-mana-ethereum")).toBeNull();
      expect(screen.queryByTestId("navbar-mana-polygon")).toBeNull();
    });

    it("should show no amounts in the panel", () => {
      expect(panel.querySelector("[data-balance]")).toBeNull();
    });
  });

  describe("and the panel opens with a clipboard available", () => {
    let writeText: ReturnType<typeof vi.fn>;
    let clipboard: PropertyDescriptor | undefined;

    beforeEach(() => {
      writeText = vi.fn().mockResolvedValue(undefined);
      clipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
      Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
      fireEvent.click(screen.getByRole("button", { name: "Cuenta: Ada" }));
    });

    afterEach(() => {
      if (clipboard) Object.defineProperty(navigator, "clipboard", clipboard);
      else Reflect.deleteProperty(navigator, "clipboard");
    });

    it("should show the profile links in the Sites locale", () => {
      expect(screen.getByRole("link", { name: "Ver perfil" })).toBeTruthy();
      expect(screen.getByRole("link", { name: "Mis activos" })).toBeTruthy();
      expect(screen.getByRole("link", { name: "Configuración de la cuenta" })).toBeTruthy();
      expect(screen.getByRole("link", { name: "Autorizaciones de la tienda" })).toBeTruthy();
    });

    describe("and the address is copied", () => {
      beforeEach(async () => {
        fireEvent.click(screen.getByRole("button", { name: "Copiar ID de usuario" }));
        await waitFor(() => expect(screen.getByRole("status").textContent).toBe("ID de usuario copiado"));
      });

      it("should confirm the copy in the Sites locale", () => {
        expect(screen.getAllByText("ID de usuario copiado")).toHaveLength(2);
      });

      it("should copy the account address", () => {
        expect(writeText).toHaveBeenCalledExactlyOnceWith(shopAccount);
      });
    });
  });
});

describe("when the embedded creator host owns the account", () => {
  let switchAccount: Mock<() => void>;

  beforeEach(() => {
    switchAccount = vi.fn();
    render(
      <Host pathname="/create/home" auth={{
        ...baseAuth, signedIn: true, account: "0xA", name: "Ada", onSwitchAccount: switchAccount,
      }} />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Account: Ada" }));
  });

  it("should not offer Logout", () => {
    expect(screen.queryByRole("button", { name: "Logout" })).toBeNull();
  });

  describe("and Switch account is clicked", () => {
    beforeEach(() => {
      fireEvent.click(screen.getByRole("button", { name: "Switch account" }));
    });

    it("should hand the switch to the host", () => {
      expect(switchAccount).toHaveBeenCalledOnce();
    });
  });
});

describe("when the bell opens notifications by pointer and the dialog is dismissed", () => {
  let bell: HTMLElement;

  beforeEach(async () => {
    render(
      <Host
        auth={{
          ...baseAuth,
          signedIn: true,
          account: "0xa",
          fetchNotifications: async () => ({ notifications: [] }),
        }}
      />,
    );
    bell = screen.getByRole("button", { name: "Notifications" });
    fireEvent.click(bell);
    await screen.findByText("No Notifications Yet");
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
  });

  it("should restore focus to the actual bell opener", () => {
    expect(document.activeElement).toBe(bell);
  });
});

describe("when the notifications include a community event and a sale", () => {
  let event: HTMLElement;
  let sale: HTMLElement;

  beforeEach(async () => {
    const fetchNotifications = vi.fn().mockResolvedValue({ notifications: ["events_started", "item_sold"].map(type => ({
      id: type, type, timestamp: Date.now(), metadata: { title: type, image: "https://example.org/item.png" }
    })) });
    render(<Host auth={{ ...baseAuth, signedIn: true, account: "0xa", fetchNotifications }} />);
    fireEvent.click(screen.getByRole("button", { name: "Notifications" }));
    event = (await screen.findByText("events_started")).closest("li")!;
    sale = screen.getByText("item_sold").closest("li")!;
  });

  it("should show the event's own image in the event entry", () => {
    expect(event.querySelector("[data-event-entry]")?.getAttribute("data-event-entry")).toBe("web");
    expect(event.querySelectorAll("img")).toHaveLength(1);
    expect(event.querySelector("img")?.getAttribute("src")).toBe("https://example.org/item.png");
  });

  it("should show a badged thumbnail for the sale", () => {
    expect(sale.querySelectorAll("img")).toHaveLength(2);
    expect(sale.querySelector("img")?.getAttribute("src")).toBe("https://example.org/item.png");
  });
});

describe("when an event notification's image is not served over HTTPS", () => {
  it.each(["http://example.org/event.png", "javascript:alert(1)", "/event.png"])(
    "should draw the calendar instead of %s",
    async (image) => {
      const fetchNotifications = vi.fn().mockResolvedValue({
        notifications: [{ id: "e", type: "events_started", timestamp: Date.now(), metadata: { title: "Event", image } }],
      });
      render(<Host auth={{ ...baseAuth, signedIn: true, account: "0xa", fetchNotifications }} />);
      fireEvent.click(screen.getByRole("button", { name: "Notifications" }));
      const event = (await screen.findByText("Event")).closest("li")!;
      expect(event.querySelector("[data-event-entry]")).not.toBeNull();
      expect(event.querySelector("img")).toBeNull();
    },
  );
});

describe("when a background refresh of cached notifications fails", () => {
  let fetchNotifications: Mock<(signal?: AbortSignal) => Promise<unknown>>;

  beforeEach(async () => {
    fetchNotifications = vi
      .fn()
      .mockResolvedValueOnce({
        notifications: [
          {
            id: "cached",
            type: "broadcast",
            timestamp: Date.now(),
            metadata: { title: "Cached notice", link: "/shop" },
          },
        ],
      })
      .mockRejectedValueOnce(new Error("offline"));
    render(
      <Host
        auth={{ ...baseAuth, signedIn: true, account: "0xa", fetchNotifications }}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Notifications" }));
    await screen.findByRole("link", { name: /Cached notice/ });
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    fireEvent.click(
      screen.getByRole("button", { name: "Notifications, 1 unread" }),
    );
    await screen.findByRole("alert");
  });

  it("should keep the cached notifications", () => {
    expect(screen.getByRole("link", { name: /Cached notice/ })).toBeTruthy();
  });

  it("should have refreshed in the background", () => {
    expect(fetchNotifications).toHaveBeenCalledTimes(2);
  });
});

describe("when a signed-in visitor has an unread notification", () => {
  let bell: HTMLElement;

  beforeEach(async () => {
    render(
      <Host
        pathname="/"
        auth={{
          ...baseAuth,
          signedIn: true,
          account: "0xa",
          fetchNotifications: async () => ({
            notifications: [
              {
                id: "unread",
                type: "broadcast",
                timestamp: Date.now(),
                read: false,
                metadata: { title: "Seeded notice" },
              },
              {
                id: "read",
                type: "broadcast",
                timestamp: Date.now(),
                read: true,
                metadata: { title: "Read notice" },
              },
            ],
          }),
        }}
      />,
    );
    bell = await screen.findByRole("button", { name: /1 unread/ });
  });

  it("should show the unread count before opening notifications", () => {
    expect(bell.getAttribute("aria-expanded")).toBe("false");
  });

  describe("and the bell is clicked", () => {
    beforeEach(() => {
      fireEvent.click(bell);
    });

    it("should show the unread notice", async () => {
      expect(await screen.findByText("Seeded notice")).toBeTruthy();
    });
  });
});

describe("when Home notifications are opened", () => {
  let bell: HTMLElement;

  beforeEach(async () => {
    render(
      <Host
        pathname="/"
        auth={{
          ...baseAuth,
          signedIn: true,
          account: "0xa",
          fetchNotifications: async () => ({ notifications: [] }),
        }}
      />,
    );
    bell = screen.getByRole("button", { name: "Notifications" });
    fireEvent.click(bell);
  });

  describe("and Escape is pressed on the nonmodal inbox", () => {
    beforeEach(async () => {
      const panel = screen.getByRole("dialog", { name: "Notifications" });
      await screen.findByText("No Notifications Yet");
      const close = within(panel).getByRole("button", { name: "Close" });
      close.focus();
      fireEvent.keyDown(close, { key: "Escape" });
    });

    it("should close the inbox", () => {
      expect(screen.queryByRole("dialog", { name: "Notifications" })).toBeNull();
    });

    it("should restore focus to the bell", () => {
      expect(document.activeElement).toBe(bell);
    });
  });
});

describe("the Sites banner logo", () => {
  it("shows the decorative 40px Decentraland logo in the banner", () => {
    render(<Host />);

    const logos = Array.from(screen.getByRole("banner").querySelectorAll("img"))
      .filter((image) => image.getAttribute("src") === sitesLogo);
    expect(logos).toHaveLength(1);
    const [logo] = logos;
    expect(logo?.getAttribute("alt")).toBe("");
    expect(logo?.getAttribute("width")).toBe("40");
    expect(logo?.getAttribute("height")).toBe("40");
  });
});

describe("when the header shows the signed-in wallet's balances", () => {
  beforeEach(async () => {
    const wallet = walletEvents();
    const request = vi.fn(async ({ method }: { method: string }) => {
      if (method === "eth_accounts") return [checksummedAccount];
      if (method === "eth_chainId") return "0x1";
      throw new Error(method);
    });
    vi.stubGlobal("ethereum", { ...wallet, request });
    recordSignIn(shopAccount, "web3");
    callBalance.mockImplementation(async (chain: number) => toHex(chain === 1 ? 12_500_000_000_000_000_000n : 3_000_000_000_000_000_000n, { size: 32 }));
    render(
      <Host auth={{ ...baseAuth, signedIn: true, account: shopAccount, name: "Ada" }}>
        <SitesTopBar active="shop" balances={<a href="/shop/credits" data-testid="credits-chip">30</a>} />
      </Host>,
    );
    await screen.findByTestId("navbar-mana-polygon");
  });

  it("should order them Credits, Ethereum MANA, Polygon MANA", () => {
    const order = ["credits-chip", "navbar-mana-ethereum", "navbar-mana-polygon"].map((id) => screen.getByTestId(id));
    expect(order[0]!.compareDocumentPosition(order[1]!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(order[1]!.compareDocumentPosition(order[2]!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("should name each MANA balance with its network and link it to the wallets page", () => {
    expect(screen.getByRole("link", { name: "12.5 MANA on Ethereum" }).getAttribute("href")).toBe("/account/wallets");
    expect(screen.getByRole("link", { name: "3 MANA on Polygon" }).getAttribute("href")).toBe("/account/wallets");
  });
});
