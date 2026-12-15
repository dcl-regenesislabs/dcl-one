// @vitest-environment jsdom
import type { ReactNode } from "react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMemoryRouter, createRoutesStub, RouterProvider, useLocation } from "react-router";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { placesKeys } from "@/data/lib/catalyst/places/discover";
import { profileKeys } from "@/data/lib/profile/queries";
import type { AuthIdentity } from "@/data/lib/auth/types";
import { postJSON, signedGetJSON } from "@/data/lib/catalyst/client";
import { openSignIn } from "@/features/components/auth/signin-store";
import PlaceDetailRoute from "./places_.$id";

vi.hoisted(() =>
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshReg$: () => {},
    $RefreshSig$: () => (type: unknown) => type,
  }),
);

vi.mock("@/features/components/chrome/SitesLayout", () => ({ default: ({ children }: { children: ReactNode }) => <>{children}</> }));
vi.mock("@/core/lib/telemetry/track", () => ({ track: vi.fn() }));
vi.mock("@/features/components/auth/signin-store", () => ({ openSignIn: vi.fn() }));
vi.mock("@/features/explorer/scene-chat/useSceneChat", () => ({ useSceneChat: () => ({ status: "loading", messages: [] }) }));
vi.mock("@/data/lib/catalyst/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/data/lib/catalyst/client")>()),
  postJSON: vi.fn(async () => ({ ok: true })),
  signedGetJSON: vi.fn(async () => ({ ok: true, data: { user_like: false, user_dislike: false, user_favorite: true } })),
}));
const auth = vi.hoisted(() => ({ identity: null as unknown, isConnected: false }));
vi.mock("@/data/lib/auth/context", () => ({ useAuth: () => auth }));

const IDENTITY: AuthIdentity = {
  signer: "0x4e9c4a2502fdf71e93ed8ed6ca9ddbd891d6f295",
  ephemeral: { address: "0xeph", privateKey: "0xdeadbeef" },
  expiration: "2999-01-01T00:00:00.000Z",
  authChain: [],
};
const PLACE_ID = "66ef7bd9-3060-4e1a-a6d7-edc8d251e0cb";
const PLACE = { id: PLACE_ID, title: "New Scene 12", base_position: "34,17", positions: ["34,17"], world: false, world_name: null, contact_name: "Studio", owner: null, like_rate: 0.874, favorites: 135 };

function mount(livePlayers = 0, client = new QueryClient({ defaultOptions: { queries: { retry: false, enabled: false } } }), liveName?: string, staleEvent?: { placeId: string; name: string }) {
  const loaderData = { place: liveName ? { ...PLACE, live: true, live_event_name: liveName } : PLACE, scenes: [], sid: "sid-1", unavailable: false, travel: { playBase: "/play/", jumpHref: "/play/?position=34%2C17" }, livePlayers, mobile: false };
  const router = createMemoryRouter(
    [{ id: "place", path: "/places/:id", Component: PlaceDetailRoute as never }],
    { initialEntries: [{ pathname: `/places/${PLACE_ID}`, state: staleEvent ? { liveEvent: staleEvent } : null }], hydrationData: { loaderData: { place: loaderData } } },
  );
  return render(<QueryClientProvider client={client}><RouterProvider router={router} /></QueryClientProvider>);
}
const button = (name: string) => screen.getByRole("button", { name });
const pressed = () => ["Like", "Dislike", "Favorite"].map((name) => button(name).getAttribute("aria-pressed"));
const signIn = () => {
  auth.identity = IDENTITY;
  auth.isConnected = true;
};

beforeEach(() => {
  vi.clearAllMocks();
  auth.identity = null;
  auth.isConnected = false;
});
afterEach(cleanup);

it("shows the selected destination's live event with no visitors", () => {
  mount(0, undefined, "Encore");
  expect(screen.getByLabelText("Live: Encore").textContent).toBe("LIVE");
  expect(screen.queryByLabelText(/online$/)).toBeNull();
});

it("opens the standalone scene for a populated live destination", async () => {
  mount(7, undefined, "Encore");
  expect(await screen.findByRole("button", { name: /Explore the scene/i })).toBeTruthy();
  expect(screen.queryByRole("dialog")).toBeNull();
});

it("ignores a matching but expired history event after hydration", () => {
  mount(7, undefined, undefined, { placeId: PLACE_ID, name: "Encore" });
  expect(screen.queryByText("LIVE")).toBeNull();
  expect(screen.getByLabelText("7 online").textContent).toBe("7");
});

it("keeps the Places search through a failed travel retry and a successful one", async () => {
  const user = userEvent.setup();
  const detail = { place: PLACE, scenes: [], sid: "sid", unavailable: false, livePlayers: 0, mobile: true };
  const unavailable = { ...detail, travel: { playBase: "/play/", launchError: "Travel is temporarily unavailable." } };
  const ready = { ...detail, travel: { playBase: "/play/", jumpHref: "/play/?position=34%2C17" } };
  const loader = vi.fn().mockResolvedValueOnce(unavailable).mockResolvedValueOnce(ready);
  function Location() {
    const location = useLocation();
    return <output>{location.pathname + location.search}</output>;
  }
  const Stub = createRoutesStub([
    { path: "/places", Component: Location },
    { id: "place", path: "/places/:id", Component: PlaceDetailRoute, loader },
  ]);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, enabled: false } } });
  render(
    <QueryClientProvider client={client}>
      <Stub
        initialEntries={["/places?search=scene", { pathname: `/places/${PLACE_ID}`, state: { fromPlaces: true } }]}
        hydrationData={{ loaderData: { place: unavailable } }}
      />
    </QueryClientProvider>,
  );
  await user.click(button("Retry travel"));
  await waitFor(() => expect(button("Retry travel").hasAttribute("disabled")).toBe(false));
  expect(screen.getByRole("alert").textContent).toContain("Travel is temporarily unavailable.");
  await user.click(button("Retry travel"));
  await waitFor(() => expect(screen.queryByRole("button", { name: "Retry travel" })).toBeNull());
  expect(loader.mock.calls.map(([{ request }]) => new URL(request.url).searchParams.get("retry_travel"))).toEqual(["load", "load"]);
  await user.click(button("Close"));
  expect(await screen.findByText("/places?search=scene")).toBeTruthy();
});

it("signed out, the page shows the counts, reads nothing, and a press opens sign-in and goes back", async () => {
  const user = userEvent.setup();
  mount();
  expect(screen.getByLabelText("Like rate").textContent).toBe("87%");
  expect(screen.getByRole("heading", { name: "FAVORITES" }).parentElement?.textContent).toBe("FAVORITES135");
  for (const name of ["Like", "Dislike", "Favorite"]) {
    await user.click(button(name));
    await waitFor(() => expect(pressed()).toEqual(["false", "false", "false"]));
  }
  expect(openSignIn).toHaveBeenCalledTimes(3);
  expect(signedGetJSON).not.toHaveBeenCalled();
  expect(postJSON).not.toHaveBeenCalled();
});

it("signed in, the visitor's own save is read with their identity and a like is their signed write", async () => {
  const user = userEvent.setup();
  signIn();
  mount(3);
  await waitFor(() => expect(pressed()).toEqual(["false", "false", "true"]));
  expect(signedGetJSON).toHaveBeenCalledWith(`/places/api/places/${PLACE_ID}`, expect.objectContaining({ identity: IDENTITY }));
  await user.click(button("Like"));
  expect(postJSON).toHaveBeenLastCalledWith(`/places/api/places/${PLACE_ID}/likes`, { like: true }, { identity: IDENTITY, method: "PATCH" });
  await user.click(button("Favorite"));
  expect(postJSON).toHaveBeenLastCalledWith(`/places/api/places/${PLACE_ID}/favorites`, { favorites: false }, { identity: IDENTITY, method: "PATCH" });
  expect(pressed()).toEqual(["true", "false", "false"]);
  expect(openSignIn).not.toHaveBeenCalled();
});

it("a write the node refuses puts the button back", async () => {
  const user = userEvent.setup();
  signIn();
  mount();
  await waitFor(() => expect(pressed()).toEqual(["false", "false", "true"]));
  vi.mocked(postJSON).mockRejectedValueOnce(new Error("503"));
  await user.click(button("Dislike"));
  expect(postJSON).toHaveBeenLastCalledWith(`/places/api/places/${PLACE_ID}/likes`, { like: false }, { identity: IDENTITY, method: "PATCH" });
  await waitFor(() => expect(pressed()).toEqual(["false", "false", "true"]));
  vi.mocked(postJSON).mockRejectedValueOnce(new Error("503"));
  await user.click(button("Favorite"));
  await waitFor(() => expect(pressed()).toEqual(["false", "false", "true"]));
  expect(postJSON).toHaveBeenCalledTimes(2);
});


it("keeps signed detail actions inert until their viewer is known", async () => {
  signIn();
  vi.mocked(signedGetJSON).mockImplementationOnce(() => new Promise(() => {}));
  const user = userEvent.setup();
  mount();
  await waitFor(() => expect(signedGetJSON).toHaveBeenCalled());
  expect(button("Like").getAttribute("aria-disabled")).toBe("true");
  await user.click(button("Like"));
  expect(postJSON).not.toHaveBeenCalled();
});

it("updates the card's viewer on a detail write and invalidates the profile and discovery favourites", async () => {
  const user = userEvent.setup();
  signIn();
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const key = placesKeys.viewer(IDENTITY.signer, PLACE_ID);
  const lists = [placesKeys.favourites(IDENTITY.signer), profileKeys.myFavoritePlaces(IDENTITY.signer)];
  for (const list of lists) client.setQueryData(list, []);
  mount(0, client);
  await waitFor(() => expect(pressed()).toEqual(["false", "false", "true"]));
  await user.click(button("Favorite"));
  await waitFor(() => expect(client.getQueryData(key)).toEqual({ liked: null, favorite: false }));
  for (const list of lists) expect(client.getQueryState(list)?.isInvalidated).toBe(true);
});

it("shows the saved-actions spinner during a retry after a failed read", async () => {
  const user = userEvent.setup();
  signIn();
  vi.mocked(signedGetJSON)
    .mockRejectedValueOnce(new Error("offline"))
    .mockImplementationOnce(() => new Promise(() => {}));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  mount(0, client);
  const group = screen.getByRole("group", { name: "Rate and save this place" });
  await waitFor(() => expect(client.getQueryState(placesKeys.viewer(IDENTITY.signer, PLACE_ID))?.status).toBe("error"));
  expect(group.getAttribute("aria-busy")).toBeNull();
  await user.click(button("Like"));
  expect(await screen.findByRole("progressbar", { name: "Loading saved place actions" })).toBeTruthy();
  expect(group.getAttribute("aria-busy")).toBe("true");
  expect(postJSON).not.toHaveBeenCalled();
});
