// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMemoryRouter, MemoryRouter, RouterProvider } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.hoisted(() => {
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshSig$: () => (type: unknown) => type,
    $RefreshReg$: () => {},
  });
});
const net = vi.hoisted(() => ({
  fetchFriendship: vi.fn(),
  fetchFriendsCount: vi.fn(),
  fetchFriendsPage: vi.fn(),
  fetchMutualFriendsCount: vi.fn(),
  fetchMutualFriendsPage: vi.fn(),
  fetchBlocking: vi.fn(),
  changeFriendship: vi.fn(),
  setBlocked: vi.fn(),
  openSignIn: vi.fn(),
}));
const auth = vi.hoisted(() => ({ state: { identity: null as unknown, isConnected: false, address: null as string | null } }));
vi.mock("@/data/lib/friends/friends", () => ({
  fetchFriendship: net.fetchFriendship,
  fetchFriendsCount: net.fetchFriendsCount,
  fetchFriendsPage: net.fetchFriendsPage,
  fetchMutualFriendsCount: net.fetchMutualFriendsCount,
  fetchMutualFriendsPage: net.fetchMutualFriendsPage,
  fetchBlocking: net.fetchBlocking,
  changeFriendship: net.changeFriendship,
  setBlocked: net.setBlocked,
}));
vi.mock("@/data/lib/auth/index", () => ({ useAuth: () => auth.state }));
vi.mock("../components/auth/signin-store", () => ({ openSignIn: net.openSignIn }));
vi.mock("@/data/lib/catalyst/social/badges", () => ({ fetchUserBadges: () => Promise.resolve([]) }));
vi.mock("@/data/lib/catalyst/social/member-profiles", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/data/lib/catalyst/social/member-profiles")>()),
  fetchMemberProfiles: async (addresses: string[]) =>
    Object.fromEntries(addresses.map((address) => [address, { name: "Friend " + address.slice(-4) }])),
}));

import { emptyProfile } from "@/data/lib/catalyst/social/profile";
import { friendsKeys } from "@/data/lib/friends/queries";

import { ProfileMemberActions } from "./ProfileMemberActions";
import { ProfileShell } from "./ProfileShell";

const ME = "0x4e9c4a2502fdf71e93ed8ed6ca9ddbd891d6f295";
const OTHER = "0x1111111111111111111111111111111111111111";
const identity = { signer: ME, ephemeral: { address: "0xeph", privateKey: "0xdeadbeef" }, expiration: "2999-01-01T00:00:00.000Z", authChain: [] };

let client: QueryClient;

function show(ui = <ProfileMemberActions address={OTHER} name="Bob" />) {
  client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(<QueryClientProvider client={client}>{ui}</QueryClientProvider>);
}

const button = (name: string) => screen.getByRole("button", { name });
const findButton = (name: string) => screen.findByRole("button", { name });
const item = (name: string) => screen.getByRole("menuitem", { name });
type User = ReturnType<typeof userEvent.setup>;
async function openMenu(user: User) {
  const more = button("More actions");
  if (more.getAttribute("aria-expanded") !== "true") await user.click(more);
  return screen.getAllByRole("menuitem").map((entry) => entry.textContent);
}
/** Opens the menu and waits for the block lists: Block, or Unblock, takes a press only then. */
async function findBlockItem(user: User, name = "Block") {
  await openMenu(user);
  await waitFor(() => expect(item(name)).toHaveProperty("disabled", false));
  return item(name);
}

beforeEach(() => {
  auth.state = { identity, isConnected: true, address: ME };
  net.fetchFriendship.mockResolvedValue("none");
  net.fetchBlocking.mockResolvedValue({ blocked: [], blockedBy: [] });
  net.fetchMutualFriendsCount.mockResolvedValue(0);
  net.fetchFriendsCount.mockResolvedValue(17);
  net.changeFriendship.mockResolvedValue(undefined);
  net.setBlocked.mockResolvedValue(undefined);
});
afterEach(() => {
  cleanup();
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});

describe("a member's header actions, signed out", () => {
  beforeEach(() => {
    auth.state = { identity: null, isConnected: false, address: null };
  });

  it("opens sign-in from Add friend, offers no block, and reads nothing", async () => {
    const user = userEvent.setup();
    show();

    await user.click(button("Add friend"));

    expect(net.openSignIn).toHaveBeenCalledWith();
    expect(await openMenu(user)).toEqual(["Share"]);
    expect(net.fetchFriendship).not.toHaveBeenCalled();
    expect(net.fetchBlocking).not.toHaveBeenCalled();
    expect(net.changeFriendship).not.toHaveBeenCalled();
  });

  it("copies the profile's link from Share in the menu, closes the menu and says so", async () => {
    const user = userEvent.setup();
    const writeText = vi.fn(async () => {});
    vi.stubGlobal("navigator", { ...navigator, clipboard: { writeText } });
    show();

    await openMenu(user);
    await user.click(item("Share"));

    expect(screen.queryByRole("menu")).toBeNull();
    expect(document.activeElement).toBe(button("More actions"));
    expect(writeText).toHaveBeenCalledWith(`${window.location.origin}/profile/${OTHER}`);
    expect(await screen.findByText("Profile link copied")).toBeTruthy();
    expect(screen.getByText("Profile link copied").closest('[role="status"]')).toBeTruthy();
  });
});

describe("a member's header actions, friendship", () => {
  it("shows the friendship as loading until it is read, signed for the member", async () => {
    let answer: (value: string) => void = () => {};
    net.fetchFriendship.mockReturnValue(new Promise<string>((resolve) => (answer = resolve)));
    show();

    expect(button("Loading friendship").getAttribute("aria-disabled")).toBe("true");
    answer("none");

    expect((await findButton("Add friend")).getAttribute("aria-disabled")).not.toBe("true");
    expect(net.fetchFriendship.mock.calls[0]?.slice(0, 2)).toEqual([identity, OTHER]);
  });

  it("sends a request from Add friend, then shows it as sent with the way to cancel it", async () => {
    const user = userEvent.setup();
    show();
    const add = await findButton("Add friend");
    net.fetchFriendship.mockResolvedValue("request_sent");

    await user.click(add);

    expect(net.changeFriendship).toHaveBeenCalledWith(identity, OTHER, "request");
    expect(await screen.findByText("Friend request sent.")).toBeTruthy();
    expect(await screen.findByText("Request sent")).toBeTruthy();
    expect(button("Request sent Cancel request")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Add friend" })).toBeNull();
  });

  it("cancels a request the member sent", async () => {
    const user = userEvent.setup();
    net.fetchFriendship.mockResolvedValue("request_sent");
    show();
    const cancel = await findButton("Request sent Cancel request");
    net.fetchFriendship.mockResolvedValue("none");

    await user.click(cancel);

    expect(net.changeFriendship).toHaveBeenCalledWith(identity, OTHER, "cancel");
    expect(await findButton("Add friend")).toBeTruthy();
    expect(screen.getByText("Friend request cancelled.")).toBeTruthy();
  });

  it("accepts a request the member received, and then shows Friend with Unfriend", async () => {
    const user = userEvent.setup();
    net.fetchFriendship.mockResolvedValue("request_received");
    show();
    const accept = await findButton("Accept friend request");
    expect(button("Reject friend request")).toBeTruthy();
    net.fetchFriendship.mockResolvedValue("friends");

    await user.click(accept);

    expect(net.changeFriendship).toHaveBeenCalledWith(identity, OTHER, "accept");
    expect(await findButton("Friend Unfriend")).toBeTruthy();
    expect(screen.getByText("You and Bob are now friends.")).toBeTruthy();
  });

  it("rejects a request the member received", async () => {
    const user = userEvent.setup();
    net.fetchFriendship.mockResolvedValue("request_received");
    show();

    await user.click(await findButton("Reject friend request"));

    expect(net.changeFriendship).toHaveBeenCalledWith(identity, OTHER, "reject");
  });

  it("removes a friend from Unfriend", async () => {
    const user = userEvent.setup();
    net.fetchFriendship.mockResolvedValue("friends");
    show();
    const unfriend = await findButton("Friend Unfriend");
    net.fetchFriendship.mockResolvedValue("none");

    await user.click(unfriend);

    expect(net.changeFriendship).toHaveBeenCalledWith(identity, OTHER, "remove");
    expect(await screen.findByText("Bob is no longer your friend.")).toBeTruthy();
    expect(await findButton("Add friend")).toBeTruthy();
  });

  it("says when a write fails, and reads the friendship again", async () => {
    const user = userEvent.setup();
    show();
    const add = await findButton("Add friend");
    net.changeFriendship.mockRejectedValue(new Error("409"));
    net.fetchFriendship.mockResolvedValue("request_received");

    await user.click(add);

    expect((await screen.findByRole("alert")).textContent).toBe("The friendship could not be updated. Try again.");
    // The other member had sent a request first: the page shows it now.
    expect(await findButton("Accept friend request")).toBeTruthy();
  });

  it("says when the friendship cannot be read, never Add friend, and reads again on Try again", async () => {
    const user = userEvent.setup();
    net.fetchFriendship.mockRejectedValueOnce(new Error("502"));
    show();

    expect(await screen.findByText("Friendship unavailable")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Add friend" })).toBeNull();
    await user.click(button("Try again"));

    expect(await findButton("Add friend")).toBeTruthy();
  });
});

describe("a member's header actions, block", () => {
  it("blocks the member, then shows them as blocked with Unblock and no friend action", async () => {
    const user = userEvent.setup();
    show();
    await findButton("Add friend");
    const block = await findBlockItem(user);
    net.fetchBlocking.mockResolvedValue({ blocked: [OTHER], blockedBy: [] });

    await user.click(block);

    expect(net.setBlocked).toHaveBeenCalledWith(identity, OTHER, true);
    expect(await findButton("Blocked Unblock")).toBeTruthy();
    expect(await openMenu(user)).toEqual(["Unblock", "Share"]);
    expect(screen.getByText("Bob has been blocked.")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Add friend" })).toBeNull();
  });

  it("unblocks a blocked member, and the friend action comes back", async () => {
    const user = userEvent.setup();
    net.fetchBlocking.mockResolvedValue({ blocked: [OTHER], blockedBy: [] });
    show();
    const unblock = await findButton("Blocked Unblock");
    net.fetchBlocking.mockResolvedValue({ blocked: [], blockedBy: [] });

    await user.click(unblock);

    expect(net.setBlocked).toHaveBeenCalledWith(identity, OTHER, false);
    expect(await findButton("Add friend")).toBeTruthy();
    expect(screen.getByText("Bob has been unblocked.")).toBeTruthy();
  });

  it("unblocks a blocked member from the menu", async () => {
    const user = userEvent.setup();
    net.fetchBlocking.mockResolvedValue({ blocked: [OTHER], blockedBy: [] });
    show();
    const unblock = await findBlockItem(user, "Unblock");
    net.fetchBlocking.mockResolvedValue({ blocked: [], blockedBy: [] });

    await user.click(unblock);

    expect(net.setBlocked).toHaveBeenCalledWith(identity, OTHER, false);
    expect(await screen.findByText("Bob has been unblocked.")).toBeTruthy();
    expect(await openMenu(user)).toEqual(["Block", "Share"]);
  });

  it("offers no friend action to a visitor the member blocked", async () => {
    const user = userEvent.setup();
    net.fetchBlocking.mockResolvedValue({ blocked: [], blockedBy: [OTHER] });
    show();

    await findBlockItem(user);
    expect(screen.queryByRole("button", { name: "Add friend" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Loading friendship" })).toBeNull();
  });

  it("says when the block fails", async () => {
    const user = userEvent.setup();
    net.setBlocked.mockRejectedValue(new Error("500"));
    show();

    await user.click(await findBlockItem(user));

    expect((await screen.findByRole("alert")).textContent).toBe("Bob could not be blocked. Try again.");
    expect(await openMenu(user)).toEqual(["Block", "Share"]);
  });

  it("says when the block lists cannot be read, with no dead Block item, and reads again on Try again", async () => {
    const user = userEvent.setup();
    net.fetchBlocking.mockRejectedValueOnce(new Error("502"));
    show();

    expect(await screen.findByText("Block unavailable")).toBeTruthy();
    expect(await openMenu(user)).toEqual(["Share"]);
    // The friendship was read: its action stays.
    expect(await findButton("Add friend")).toBeTruthy();
    await user.click(button("Try again"));

    await findBlockItem(user);
    expect(screen.queryByText("Block unavailable")).toBeNull();
    expect(net.fetchFriendship).toHaveBeenCalledTimes(1);
  });

  it("reads both again from one Try again when neither the friendship nor the block lists can be read", async () => {
    const user = userEvent.setup();
    net.fetchFriendship.mockRejectedValueOnce(new Error("502"));
    net.fetchBlocking.mockRejectedValueOnce(new Error("502"));
    show();

    expect(await screen.findByText("Friendship unavailable")).toBeTruthy();
    await waitFor(() => expect(client.getQueryState(friendsKeys.blocking(ME))?.status).toBe("error"));
    expect(await openMenu(user)).toEqual(["Share"]);
    expect(screen.getAllByRole("button", { name: "Try again" })).toHaveLength(1);
    await user.click(button("Try again"));

    expect(await findButton("Add friend")).toBeTruthy();
    await findBlockItem(user);
  });
});

describe("mutual friends dialog", () => {
  const FIRST = "0x2222222222222222222222222222222222222222";
  const NEXT = "0x3333333333333333333333333333333333333333";

  beforeEach(() => {
    net.fetchMutualFriendsCount.mockResolvedValue(21);
  });

  function showMember() {
    show(<MemoryRouter><ProfileMemberActions address={OTHER} name="Bob" /></MemoryRouter>);
  }

  it("opens the signed list on demand, retains the first page on a pagination error, and retries", async () => {
    net.fetchMutualFriendsPage
      .mockResolvedValueOnce({ addresses: [FIRST], total: 21 })
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValueOnce({ addresses: [NEXT], total: 21 });
    const user = userEvent.setup();
    showMember();

    const trigger = await findButton("21 Mutual friends");
    expect(net.fetchMutualFriendsPage).not.toHaveBeenCalled();
    await user.click(trigger);

    expect(await screen.findByRole("dialog", { name: "Mutual friends (21)" })).toBeTruthy();
    expect((await screen.findByRole("link", { name: /Friend 2222/ })).getAttribute("href")).toBe("/profile/" + FIRST);
    await user.click(button("Load more"));
    expect(await screen.findByText("More friends could not be loaded.")).toBeTruthy();
    expect(screen.getByRole("link", { name: /Friend 2222/ })).toBeTruthy();
    await user.click(button("Try again"));

    expect(await screen.findByRole("link", { name: /Friend 3333/ })).toBeTruthy();
    expect(net.fetchMutualFriendsPage.mock.calls.map(([signer, target, query]) => [signer, target, query])).toEqual([
      [identity, OTHER, { offset: 0, limit: 20 }],
      [identity, OTHER, { offset: 20, limit: 20 }],
      [identity, OTHER, { offset: 20, limit: 20 }],
    ]);
    await user.click(button("Close"));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(document.activeElement).toBe(trigger);
  });

  it("filters loaded friends by name or wallet address", async () => {
    net.fetchMutualFriendsPage.mockResolvedValue({ addresses: [FIRST, NEXT], total: 2 });
    const user = userEvent.setup();
    showMember();

    await user.click(await findButton("21 Mutual friends"));
    const search = screen.getByRole("textbox", { name: "Search friends" });
    expect(await screen.findByRole("link", { name: /Friend 2222/ })).toBeTruthy();

    await user.type(search, "Friend 3333");
    expect(screen.queryByRole("link", { name: /Friend 2222/ })).toBeNull();
    expect(screen.getByRole("link", { name: /Friend 3333/ })).toBeTruthy();

    await user.clear(search);
    await user.type(search, FIRST);
    expect(screen.getByRole("link", { name: /Friend 2222/ })).toBeTruthy();
    expect(screen.queryByRole("link", { name: /Friend 3333/ })).toBeNull();
  });

  it("keeps an open dialog after a count refresh and restores focus if the count reaches zero", async () => {
    net.fetchMutualFriendsPage.mockResolvedValue({ addresses: [FIRST], total: 1 });
    const user = userEvent.setup();
    showMember();

    await user.click(await findButton("21 Mutual friends"));
    expect(await screen.findByRole("dialog", { name: "Mutual friends (1)" })).toBeTruthy();

    act(() => client.setQueryData(friendsKeys.mutualCount(ME, OTHER), 0));
    await waitFor(() => expect(screen.queryByRole("button", { name: "21 Mutual friends" })).toBeNull());
    expect(screen.getByRole("dialog", { name: "Mutual friends (1)" })).toBeTruthy();
    await user.click(button("Close"));

    await waitFor(() => expect(document.activeElement).toBe(button("More actions")));
  });

  it("dismisses the list and focuses More actions after a background block refresh", async () => {
    net.fetchMutualFriendsPage.mockResolvedValue({ addresses: [FIRST], total: 1 });
    showMember();

    const trigger = await findButton("21 Mutual friends");
    // A pointer activation can open the dialog without focusing the trigger.
    expect(document.activeElement).not.toBe(trigger);
    fireEvent.click(trigger);
    expect(await screen.findByRole("link", { name: /Friend 2222/ })).toBeTruthy();

    act(() => client.setQueryData(friendsKeys.blocking(ME), { blocked: [], blockedBy: [OTHER] }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(screen.queryByRole("button", { name: "21 Mutual friends" })).toBeNull();
    expect(document.activeElement).toBe(button("More actions"));
  });

  it("announces search results in place and does not fetch unloaded matches", async () => {
    net.fetchMutualFriendsPage.mockResolvedValue({ addresses: [FIRST], total: 21 });
    const user = userEvent.setup();
    showMember();

    await user.click(await findButton("21 Mutual friends"));
    const dialog = await screen.findByRole("dialog", { name: "Mutual friends (21)" });
    const search = within(dialog).getByRole("textbox", { name: "Search friends" });
    const friend = await within(dialog).findByRole("link", { name: /Friend 2222/ });
    const status = within(dialog).getByRole("status");
    const shortened = within(friend).getByText(/^0x/).textContent ?? "";

    await user.type(search, " ");
    expect(status.textContent).toBe("");
    expect(friend.isConnected).toBe(true);

    await user.type(search, shortened);
    expect(status.textContent).toBe("1 friend matches your search.");
    expect(within(dialog).getByRole("status")).toBe(status);

    await user.clear(search);
    await user.type(search, NEXT);
    expect(status.textContent).toBe("No matches in the loaded friends.");
    expect(net.fetchMutualFriendsPage).toHaveBeenCalledTimes(1);
  });

  it("retries a failed first page and explains an empty result", async () => {
    net.fetchMutualFriendsPage
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValueOnce({ addresses: [], total: 0 });
    const user = userEvent.setup();
    showMember();

    await user.click(await findButton("21 Mutual friends"));
    expect(await screen.findByText("Mutual friends are unavailable right now.")).toBeTruthy();
    await user.click(button("Try again"));
    expect(await screen.findByText("You have no mutual friends.")).toBeTruthy();
  });
});

describe("friends counters", () => {
  it("shows the friends the visitor shares with the member, and nothing when there are none", async () => {
    net.fetchMutualFriendsCount.mockResolvedValue(3);
    show();

    expect(await screen.findByText("3 Mutual")).toBeTruthy();
    expect(client.getQueryData(friendsKeys.mutualCount(ME, OTHER))).toBe(3);

    cleanup();
    net.fetchMutualFriendsCount.mockResolvedValue(0);
    show();
    await findButton("Add friend");
    expect(screen.queryByText(/Mutual/)).toBeNull();
  });

  it.each(["loading", "failed"])("withholds the Mutual friends trigger while block lists are %s", async (state) => {
    if (state === "loading") net.fetchBlocking.mockReturnValue(new Promise(() => undefined));
    else net.fetchBlocking.mockRejectedValue(new Error("offline"));
    net.fetchMutualFriendsCount.mockResolvedValue(3);
    show();

    await waitFor(() => expect(client.getQueryData(friendsKeys.mutualCount(ME, OTHER))).toBe(3));
    if (state === "failed") expect(await screen.findByText("Block unavailable")).toBeTruthy();
    expect(screen.queryByText("3 Mutual")).toBeNull();
  });

  it.each([
    ["the visitor blocked the member", { blocked: [OTHER], blockedBy: [] }],
    ["the member blocked the visitor", { blocked: [], blockedBy: [OTHER] }],
  ])("shows no shared friends while %s", async (_case, lists) => {
    net.fetchMutualFriendsCount.mockResolvedValue(3);
    net.fetchBlocking.mockResolvedValue(lists);
    show();

    await waitFor(() => expect(client.getQueryData(friendsKeys.mutualCount(ME, OTHER))).toBe(3));
    await waitFor(() => expect(client.getQueryData(friendsKeys.blocking(ME))).toEqual(lists));
    expect(screen.queryByText(/Mutual/)).toBeNull();
  });
});

describe("the profile header", () => {
  function shell(own: boolean) {
    client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const address = own ? ME : OTHER;
    const profile = { ...emptyProfile(address), name: own ? "Alice" : "Bob" };
    const tabs = [{ id: "overview", label: "Overview", href: `/profile/${address}` }];
    const router = createMemoryRouter(
      [{ path: "*", element: <ProfileShell profile={profile} own={own} tabs={tabs} active="overview" onTab={vi.fn()}>body</ProfileShell> }],
      { initialEntries: [`/profile/${address}`] },
    );
    render(
      <QueryClientProvider client={client}>
        <RouterProvider router={router} />
      </QueryClientProvider>,
    );
  }

  it("gives another member's profile the friendship action and the More actions menu", async () => {
    shell(false);

    expect(await findButton("Add friend")).toBeTruthy();
    expect(button("More actions")).toBeTruthy();
    expect(screen.queryByRole("link", { name: "Get a Unique Name" })).toBeNull();
  });

  it("drops a pending action and its notice when the viewer changes wallets", async () => {
    const user = userEvent.setup();
    let resolveWrite = () => {};
    net.changeFriendship.mockReturnValueOnce(new Promise<void>((resolve) => { resolveWrite = resolve; }));
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const profile = { ...emptyProfile(OTHER), name: "Bob" };
    const view = () => (
      <QueryClientProvider client={queryClient}>
        <MemoryRouter>
          <ProfileShell profile={profile} own={false} tabs={[]} active="overview" onTab={vi.fn()}>body</ProfileShell>
        </MemoryRouter>
      </QueryClientProvider>
    );
    const { rerender } = render(view());
    await user.click(await findButton("Add friend"));
    expect(net.changeFriendship.mock.calls[0]?.[0]).toBe(identity);

    const second = { ...identity, signer: "0x2222222222222222222222222222222222222222" };
    auth.state = { identity: second, isConnected: true, address: second.signer };
    rerender(view());
    await findButton("Add friend");
    await act(async () => { resolveWrite(); });

    expect(screen.queryByText("Friend request sent.")).toBeNull();
    expect(button("Add friend").getAttribute("aria-busy")).not.toBe("true");
  });

  it("keeps the owner's call to action on their own profile, with their friends count and no friend actions", async () => {
    shell(true);

    expect(await screen.findByText("17 Friends")).toBeTruthy();
    expect(screen.getByRole("link", { name: "Get a Unique Name" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Add friend" })).toBeNull();
    expect(screen.queryByRole("button", { name: "More actions" })).toBeNull();
    expect(net.fetchFriendship).not.toHaveBeenCalled();
  });
});
