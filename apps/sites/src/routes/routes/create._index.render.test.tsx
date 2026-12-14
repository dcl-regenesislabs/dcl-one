// @vitest-environment jsdom
import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import layout from "@/features/components/chrome/SitesLayout.module.css";
import { lazy, Suspense } from "react";
import { createMemoryRouter, Link, Outlet, RouterProvider } from "react-router";
import CreatorHubDownloadPage from "@/features/download/CreatorHubDownloadPage";
import { useHelpChat } from "@/features/creators/hooks/useHelpChat";
import { INTERCOM_HANDOFF_MS } from "@/features/help/intercom";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

vi.hoisted(() =>
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshReg$: () => {},
    $RefreshSig$: () => (type: unknown) => type,
  }),
);

const landing = vi.hoisted(() => vi.fn((_props: { sid?: string; userId?: string }) => <h1>Create landing</h1>));
vi.mock("@/features/create-landing/CreateLanding", () => ({ default: landing }));
vi.mock("@/data/lib/shop/marketplace-access", () => ({ useMarketplaceHere: () => false }));
vi.mock("@/features/creators/components/SubNav", async () => {
  const { Link } = await import("react-router");
  return {
    SubNav: () => (
      <>
        <Link to="/create/collections">Collections tab</Link>
        <Link to="/download/creator-hub">Land/World tab</Link>
        <Link to="/create/suspended">Suspended tab</Link>
      </>
    ),
  };
});
vi.mock("@/data/lib/creators/idle", () => ({ afterLoadIdle: (callback: () => void) => (callback(), () => {}) }));

import CreateRoute from "./create._index";

type IntercomWindow = Window & { Intercom?: (...args: unknown[]) => void };

const afterHandOff = () => act(() => vi.advanceTimersByTimeAsync(INTERCOM_HANDOFF_MS));

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true, toFake: ["setTimeout", "clearTimeout"] });
});

afterEach(async () => {
  cleanup();
  await afterHandOff();
  for (const script of document.querySelectorAll("script[data-intercom]")) script.remove();
  delete (window as IntercomWindow).Intercom;
  landing.mockClear();
  vi.useRealTimers();
});

function CollectionsStandIn() {
  useHelpChat();
  return <h1>Collections</h1>;
}

// A page whose chunk is still loading: React commits the landing's unmount with the fallback, and the page's effects
// only after the chunk arrives.
const chunk = { release: () => {} };
const SuspendedPage = lazy(
  () =>
    new Promise<{ default: typeof CollectionsStandIn }>((resolve) => {
      chunk.release = () => resolve({ default: CollectionsStandIn });
    }),
);

function renderCreate(routeData: { sid?: string } | null, initialEntry = "/create") {
  const router = createMemoryRouter(
    [
      {
        id: "root",
        path: "/",
        loader: () => ({ sid: "root-sid", analyticsUserId: "0xabc", intercomAppId: "app-example123" }),
        Component: Outlet,
        HydrateFallback: () => null,
        children: [
          {
            path: "create",
            loader: () => routeData,
            Component: () => <CreateRoute loaderData={routeData as never} params={{}} matches={[] as never} />,
          },
          { path: "create/collections", Component: CollectionsStandIn },
          {
            path: "download/creator-hub",
            Component: () => (
              <CreatorHubDownloadPage
                sid="s1"
                version="1.2.3"
                overridden={false}
                macChipUnknown={false}
                detectedOs="windows"
                detectedArch="amd64"
                primary={null}
                secondary={[]}
              />
            ),
          },
          {
            path: "create/suspended",
            Component: () => (
              <Suspense fallback={<p>Loading</p>}>
                <SuspendedPage />
              </Suspense>
            ),
          },
          { path: "elsewhere", Component: () => <Link to="/create">Create</Link> },
        ],
      },
    ],
    { initialEntries: [initialEntry] },
  );
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  );
}

it("hands the hero the root's session after a client navigation, whose clientLoader carries no sid", async () => {
  renderCreate(null);
  await waitFor(() => expect(landing).toHaveBeenCalled());
  expect(landing.mock.lastCall?.[0]).toMatchObject({ sid: "root-sid", userId: "0xabc" });
});

it("keeps the route's own session on a server render", async () => {
  renderCreate({ sid: "route-sid" });
  await waitFor(() => expect(landing).toHaveBeenCalled());
  expect(landing.mock.lastCall?.[0]).toMatchObject({ sid: "route-sid" });
});

it("shows the Sites top bar", async () => {
  renderCreate(null);
  const banner = within(await screen.findByRole("banner", { name: "Decentraland" }));
  expect(banner.getByRole("button", { name: "Open menu" })).toBeTruthy();
  expect(banner.queryByRole("button", { name: "Toggle navigation menu" })).toBeNull();
});

it("floats the top bar over the landing's hero", async () => {
  renderCreate(null);
  await screen.findByRole("heading", { name: "Create landing" });
  expect(document.querySelector("[data-site-layout]")?.classList.contains(layout.overlay)).toBe(true);
});

it("renders the site footer", async () => {
  renderCreate(null);
  expect(await screen.findByRole("contentinfo")).toBeTruthy();
});

const intercomScripts = () =>
  [...document.querySelectorAll<HTMLScriptElement>("script[data-intercom]")].map((script) => script.dataset.intercom);

it("loads the help chat launcher once the page is idle", async () => {
  renderCreate(null);
  await waitFor(() => expect(intercomScripts()).toEqual(["app-example123"]));
});

it("loads the help chat launcher after a client navigation to the landing", async () => {
  renderCreate(null, "/elsewhere");
  (await screen.findByRole("link", { name: "Create" })).click();
  await screen.findByRole("heading", { name: "Create landing" });
  await waitFor(() => expect(intercomScripts()).toEqual(["app-example123"]));
});

async function bootOnLanding() {
  const intercom = vi.fn();
  renderCreate(null);
  await waitFor(() => expect(intercomScripts()).toHaveLength(1));
  (window as IntercomWindow).Intercom = intercom;
  document.querySelector("script[data-intercom]")!.dispatchEvent(new Event("load"));
  await waitFor(() => expect(intercom).toHaveBeenCalledWith("boot", expect.anything()));
  intercom.mockClear();
  return intercom;
}

it("keeps the help chat session when the visitor moves on to another Create page", async () => {
  const intercom = await bootOnLanding();
  (await screen.findByRole("link", { name: "Collections tab" })).click();
  await screen.findByRole("heading", { name: "Collections" });
  await afterHandOff();
  expect(intercom.mock.calls.map(([command]) => command)).toEqual(["update"]);
});

it("keeps the help chat session on the Creator Hub download page", async () => {
  const intercom = await bootOnLanding();
  (await screen.findByRole("link", { name: "Land/World tab" })).click();
  await screen.findByRole("heading", { name: "Decentraland Creator Hub" });
  await afterHandOff();
  expect(intercom.mock.calls.map(([command]) => command)).toEqual(["update"]);
});

it("keeps the help chat session when the next page mounts after its chunk loads", async () => {
  const intercom = await bootOnLanding();
  (await screen.findByRole("link", { name: "Suspended tab" })).click();
  await screen.findByText("Loading");
  await act(() => vi.advanceTimersByTimeAsync(INTERCOM_HANDOFF_MS / 2));
  await act(async () => chunk.release());
  await screen.findByRole("heading", { name: "Collections" });
  await afterHandOff();
  expect(intercom.mock.calls.map(([command]) => command)).toEqual(["update"]);
});
