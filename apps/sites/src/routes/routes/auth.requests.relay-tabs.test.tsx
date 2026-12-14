// @vitest-environment jsdom
// Two pages of one browser open on the same relayed tip, as two tabs would be: they share the browser's storage and its
// Web Locks (a fake one here, since jsdom has none), and the node's auth API and relayer.
import { cleanup, fireEvent, render, waitFor, within } from "@testing-library/react";
import { createRoutesStub, type LoaderFunction } from "react-router";
import { encodeFunctionData } from "viem";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";

import { setIdentity } from "@/data/lib/auth/session";

import { getDeepLinkTarget } from "../lib/auth-deeplink";
import { MANA_ABI } from "../lib/auth-relay-abis";
import type { SubmissionOutcome } from "../lib/auth-relayed-submissions";
import { forgetSubmissionOwners } from "../lib/auth-relayed-owner";
import { installFakeLocks, type FakeLocks } from "../lib/auth-web-locks-fixture";

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true });
});

// A page waits three minutes for another tab's submission, and a claim five seconds for a lock held without a record: a
// test that holds a page past either wait shortens it.
const submitterWait = vi.hoisted(() => ({ ms: null as number | null, claimMs: null as number | null }));
vi.mock("../lib/auth-relayed-submissions", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../lib/auth-relayed-submissions")>();
  return {
    ...actual,
    awaitRelayedSubmission: (requestId: string, waitMs: number, orphaned: SubmissionOutcome) =>
      actual.awaitRelayedSubmission(requestId, submitterWait.ms ?? waitMs, orphaned),
    claimRelayedSubmission: (requestId: string, sender: string, expiresAt: number) =>
      actual.claimRelayedSubmission(requestId, sender, expiresAt, submitterWait.claimMs ?? actual.CLAIM_LOCK_WAIT_MS),
    claimRelayedAnswer: (requestId: string, sender: string, expiresAt: number) =>
      actual.claimRelayedAnswer(requestId, sender, expiresAt, submitterWait.claimMs ?? actual.CLAIM_LOCK_WAIT_MS),
  };
});

// Each page rendered here stands for a tab of its own, so the owner of a request one page claimed lives in that page's
// document, where no other page sees it, unless a test opens a page in the same document. The owner's retries once no
// page shows it come sooner here.
const documents = vi.hoisted(() => ({ shared: false, retryDelaysMs: [20, 20] as readonly number[] }));
vi.mock("../lib/auth-relayed-owner", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../lib/auth-relayed-owner")>();
  return {
    ...actual,
    submissionOwner: (requestId: string) => (documents.shared ? actual.submissionOwner(requestId) : null),
    ownSubmission: (...[requestId, claim, sender, deliver]: Parameters<typeof actual.ownSubmission>) =>
      actual.ownSubmission(requestId, claim, sender, deliver, documents.retryDelaysMs),
  };
});

// The site's session, which a test can make unreadable from a given moment.
const session = vi.hoisted(() => ({ unreadable: false }));
vi.mock("@/data/lib/auth/session", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/data/lib/auth/session")>();
  return {
    ...actual,
    getIdentity: () => {
      if (session.unreadable) throw new Error("The session can't be read.");
      return actual.getIdentity();
    },
  };
});

vi.mock("@/data/lib/auth/context", () => ({ useAuth: () => ({ disconnect: vi.fn(async () => {}) }) }));
vi.mock("@/data/lib/auth/walletconnect", () => ({ hasWalletConnect: () => false, pairWalletConnectForApproval: vi.fn() }));

import AuthRequestRoute from "./auth.requests.$id";

const REQUEST_ID = "123e4567-e89b-42d3-a456-426614174000";
const ACCOUNT = "0x1234567890abcdef1234567890abcdef12345678";
const RECIPIENT = "0x00000000000000000000000000000000000000aa";
const POLYGON_MANA = "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4";
const SIGNATURE = `0x${"ab".repeat(64)}1b`;
const TX_HASH = `0x${"cd".repeat(32)}`;
const RECORD_KEY = `dcl:auth:relayed-call:v1:${REQUEST_ID}`;
const LOCK = `dcl-auth-relay:${REQUEST_ID}`;

const tip = encodeFunctionData({ abi: MANA_ABI, functionName: "transfer", args: [RECIPIENT, 10n ** 19n] });
const tipRequest = { method: "eth_sendTransaction", params: [{ from: ACCOUNT, to: POLYGON_MANA, data: tip }] };

type Call = { url: string; method: string; body: unknown };

/**
 * The node. Its auth API, as `services/catalyst/explore/src/api/auth_api` runs it: a request is pending until an outcome
 * is posted, then signed. A signed request still looks up as 200, and a second outcome is refused as "already has a
 * response", until the app reads the outcome; only then is the request fulfilled (410). The relayer answers each post
 * when the test says so.
 */
function node() {
  const calls: Call[] = [];
  const relayAnswers: Array<(res: Response) => void> = [];
  let status: "pending" | "signed" | "fulfilled" = "pending";
  let accepted: unknown = null;
  let outcomeDown = false;
  let failedLookups = 0;
  let outcomeGate: Promise<void> | null = null;
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const body = typeof init?.body === "string" ? (JSON.parse(init.body) as unknown) : null;
      calls.push({ url, method: init?.method ?? "GET", body });
      const json = (value: unknown, status = 200) =>
        new Response(JSON.stringify(value), { status, headers: { "content-type": "application/json" } });
      const fulfilled = () => json({ error: `Request with id "${REQUEST_ID}" has already been fulfilled` }, 410);
      if (url.endsWith(`/v2/requests/${REQUEST_ID}`)) {
        if (failedLookups > 0) {
          failedLookups -= 1;
          return json({ error: "The sign-in server is restarting." }, 503);
        }
        if (status === "fulfilled") return fulfilled();
        return json({ expiration: new Date(Date.now() + 120_000).toISOString(), code: 7, sender: ACCOUNT, ...tipRequest });
      }
      if (url.endsWith("/validation")) return json({ requiresValidation: false });
      if (url.endsWith("/outcome")) {
        if (outcomeGate) await outcomeGate;
        if (outcomeDown) return json({ error: "unavailable" }, 503);
        if (status === "fulfilled") return fulfilled();
        if (status === "signed") return json({ error: `Request with id "${REQUEST_ID}" already has a response` }, 400);
        status = "signed";
        accepted = body;
        return json({});
      }
      if (url === "/transactions-api/v1/transactions") return new Promise<Response>((resolve) => relayAnswers.push(resolve));
      if (url.startsWith("/places/")) return json({ ok: true, data: [] });
      if (url === "/rpc/polygon") {
        const rpc = body as { id: number; method: string; params: [{ to: string; data: string }] };
        if (rpc.method === "eth_getCode") return json({ jsonrpc: "2.0", id: rpc.id, result: "0x" });
        if (rpc.params[0].data.startsWith("0x2d0335ab")) return json({ jsonrpc: "2.0", id: rpc.id, result: `0x${"0".repeat(63)}5` });
        return json({ jsonrpc: "2.0", id: rpc.id, result: `0x${"0".repeat(64)}` });
      }
      return json({ error: "unexpected" }, 500);
    }),
  );
  return {
    calls,
    relayPosts: () => calls.filter((c) => c.url === "/transactions-api/v1/transactions"),
    /** Every outcome posted, whether the auth API took it or not. */
    outcomes: () => calls.filter((c) => c.url.endsWith("/outcome")).map((c) => c.body),
    /** The outcome the auth API took: the one the app reads. */
    accepted: () => accepted,
    /** The relayer answers its oldest unanswered post with the transaction's hash. */
    sendHash: () => relayAnswers.shift()?.(new Response(JSON.stringify({ ok: true, txHash: TX_HASH }))),
    /** Another device answered the request, and the app read that answer. */
    answerElsewhere: () => {
      status = "fulfilled";
    },
    /** Outcome posts wait until the returned function is called. */
    holdOutcomes: () => {
      let open!: () => void;
      outcomeGate = new Promise<void>((done) => (open = done));
      return () => {
        outcomeGate = null;
        open();
      };
    },
    /** The next `count` lookups of the request fail (503). */
    failLookups: (count = 1) => {
      failedLookups = count;
    },
    /** The auth API refuses outcomes (503) while down. */
    setOutcomeDown: (down: boolean) => {
      outcomeDown = down;
    },
  };
}

/** A browser wallet whose prompts the test answers, in the order they were opened: signed, or refused. */
function browserWallet() {
  const pending: Array<{ sign: () => void; refuse: () => void }> = [];
  const request = vi.fn(async ({ method }: { method: string; params?: unknown[] }) => {
    if (method === "eth_accounts" || method === "eth_requestAccounts") return [ACCOUNT];
    if (method === "eth_signTypedData_v4") {
      return new Promise<string>((resolve, reject) =>
        pending.push({
          sign: () => resolve(SIGNATURE),
          refuse: () => reject(Object.assign(new Error("User rejected the request."), { code: 4001 })),
        }),
      );
    }
    throw new Error(`unexpected ${method}`);
  });
  (window as { ethereum?: unknown }).ethereum = { request };
  return {
    signatures: () => request.mock.calls.filter(([{ method }]) => method === "eth_signTypedData_v4").length,
    sign: () => pending.shift()?.sign(),
    refuse: () => pending.shift()?.refuse(),
  };
}

/** A page open on the request, as a tab of this browser. */
function openPage() {
  const path = `/auth/requests/${REQUEST_ID}`;
  vi.stubGlobal("location", {
    href: `http://localhost${path}`,
    origin: "http://localhost",
    pathname: path,
    search: "",
    hash: "",
    replace: vi.fn(),
    reload: vi.fn(),
  });
  const loaded = {
    id: REQUEST_ID,
    valid: true,
    host: "localhost",
    loginMethod: "",
    isDeepLink: false,
    deepLinkIdValid: true,
    bridgeOnly: false,
    authRequestId: null,
    authApiUrl: "/auth-api",
    target: getDeepLinkTarget(new URLSearchParams()),
  };
  const Stub = createRoutesStub([
    { id: "request", path: "/auth/requests/:id", Component: AuthRequestRoute, loader: (() => loaded) as LoaderFunction },
  ]);
  const view = render(<Stub initialEntries={[path]} hydrationData={{ loaderData: { request: loaded } }} />);
  // `unmount` is the reader navigating away inside the app: the document, and what it holds, stays.
  return Object.assign(within(view.container), { unmount: view.unmount });
}

type Page = ReturnType<typeof openPage>;

async function confirm(page: Page) {
  const button = await page.findByRole("button", { name: "Confirm & send" });
  await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false));
  fireEvent.click(button);
}

let locks: FakeLocks;

beforeEach(() => {
  locks = installFakeLocks();
  // Each case stands for a new document: no owner of a request is left from another one.
  forgetSubmissionOwners();
  localStorage.clear();
  setIdentity(null);
  delete (window as { ethereum?: unknown }).ethereum;
});

afterEach(() => {
  session.unreadable = false;
  submitterWait.ms = null;
  submitterWait.claimMs = null;
  documents.shared = false;
  locks.uninstall();
  cleanup();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

describe("a relayed tip open in two pages of one browser", () => {
  it("is relayed once when both pages approve it at the same time, and both show the hash the app gets", async () => {
    const relay = node();
    const wallet = browserWallet();
    const first = openPage();
    const second = openPage();
    await confirm(first);
    await waitFor(() => expect(wallet.signatures()).toBe(1));
    await confirm(second);
    await waitFor(() => expect(wallet.signatures()).toBe(2));
    // Both signatures come in together: each page tries to submit.
    wallet.sign();
    wallet.sign();
    await waitFor(() => expect(relay.relayPosts()).toHaveLength(1));
    expect(await second.findByText(/is being sent from another tab/)).toBeTruthy();
    relay.sendHash();
    expect(await first.findByText(/tip sent to/)).toBeTruthy();
    expect(await second.findByText(/tip sent to/)).toBeTruthy();
    await waitFor(() => expect(relay.outcomes()).toContainEqual({ sender: ACCOUNT, result: TX_HASH }));
    expect(relay.outcomes().every((body) => (body as { result?: string }).result === TX_HASH)).toBe(true);
    expect(relay.relayPosts()).toHaveLength(1);
  });

  it("is relayed once when the second page approves after the first one delivered, and asks for no second signature", async () => {
    const relay = node();
    const wallet = browserWallet();
    const first = openPage();
    const second = openPage();
    await second.findByRole("button", { name: "Confirm & send" });
    await confirm(first);
    await waitFor(() => expect(wallet.signatures()).toBe(1));
    wallet.sign();
    await waitFor(() => expect(relay.relayPosts()).toHaveLength(1));
    relay.sendHash();
    expect(await first.findByText(/tip sent to/)).toBeTruthy();
    await waitFor(() => expect(relay.outcomes()).toEqual([{ sender: ACCOUNT, result: TX_HASH }]));

    // The second page still shows the tip as it loaded it, pending.
    await confirm(second);
    expect(await second.findByText(/tip sent to/)).toBeTruthy();
    expect(wallet.signatures()).toBe(1);
    expect(relay.relayPosts()).toHaveLength(1);
    // The app already has the hash: nothing is posted again.
    expect(relay.outcomes()).toHaveLength(1);
  });

  it("asks for no signature once another device's answer was read by the app, without a record in this browser", async () => {
    const relay = node();
    const wallet = browserWallet();
    const page = openPage();
    await page.findByRole("button", { name: "Confirm & send" });
    relay.answerElsewhere();
    await confirm(page);
    expect(await page.findByText("This request was already handled")).toBeTruthy();
    expect(wallet.signatures()).toBe(0);
    expect(relay.relayPosts()).toHaveLength(0);
    expect(relay.outcomes()).toHaveLength(0);
  });

  it("gives the app the hash when a second page opens while the first one waits for the relayer", async () => {
    const relay = node();
    const wallet = browserWallet();
    const first = openPage();
    await confirm(first);
    await waitFor(() => expect(wallet.signatures()).toBe(1));
    wallet.sign();
    await waitFor(() => expect(relay.relayPosts()).toHaveLength(1));

    // Opened while the relayer hasn't answered: it waits for the first page rather than call the outcome unknown.
    const second = openPage();
    expect(await second.findByText(/is being sent from another tab/)).toBeTruthy();
    expect(second.queryByRole("button", { name: "Confirm & send" })).toBeNull();
    expect(relay.outcomes()).toHaveLength(0);

    relay.sendHash();
    expect(await second.findByText(/tip sent to/)).toBeTruthy();
    await waitFor(() => expect(relay.outcomes()).toContainEqual({ sender: ACCOUNT, result: TX_HASH }));
    expect(relay.outcomes().every((body) => (body as { result?: string }).result === TX_HASH)).toBe(true);
    expect(wallet.signatures()).toBe(1);
    expect(relay.relayPosts()).toHaveLength(1);
  });

  it("tells the app nothing while the submitting page holds on past the wait, and gives it the hash once that page answers", async () => {
    submitterWait.ms = 50;
    const relay = node();
    const wallet = browserWallet();
    const first = openPage();
    await confirm(first);
    await waitFor(() => expect(wallet.signatures()).toBe(1));
    wallet.sign();
    await waitFor(() => expect(relay.relayPosts()).toHaveLength(1));

    // The first page still holds the request when the second one's wait ends: its relayer hasn't answered, or the
    // browser froze it. It may yet record a hash, so the second page settles nothing for it.
    const second = openPage();
    expect(await second.findByText(/is still being sent from another tab/)).toBeTruthy();
    expect(second.queryByRole("button", { name: "Confirm & send" })).toBeNull();
    expect(relay.outcomes()).toHaveLength(0);
    expect(JSON.parse(localStorage.getItem(RECORD_KEY) ?? "null")).toMatchObject({ outcome: null, delivered: false });
    // Checking again while the first page still holds on waits again, and settles nothing either.
    fireEvent.click(second.getByRole("button", { name: "Check again" }));
    expect(second.getByText(/is being sent from another tab/)).toBeTruthy();
    expect(await second.findByText(/is still being sent from another tab/)).toBeTruthy();
    expect(relay.outcomes()).toHaveLength(0);

    // The first page hears back, records the hash and lets go: the app gets the hash.
    relay.sendHash();
    expect(await first.findByText(/tip sent to/)).toBeTruthy();
    await waitFor(() => expect(relay.outcomes()).toEqual([{ sender: ACCOUNT, result: TX_HASH }]));
    fireEvent.click(second.getByRole("button", { name: "Check again" }));
    expect(await second.findByText(/tip sent to/)).toBeTruthy();
    expect(relay.outcomes()).toEqual([{ sender: ACCOUNT, result: TX_HASH }]);
    expect(wallet.signatures()).toBe(1);
    expect(relay.relayPosts()).toHaveLength(1);
  });

  it("calls the outcome unknown once the page that submitted it is gone without an answer", async () => {
    const relay = node();
    browserWallet();
    // A page claimed the submission and went away before the relayer answered: its record, and no lock held.
    localStorage.setItem(
      RECORD_KEY,
      JSON.stringify({ sender: ACCOUNT, outcome: null, delivered: false, expiresAt: Date.now() + 120_000 }),
    );
    const page = openPage();
    expect(await page.findByText("We couldn't confirm the tip was sent")).toBeTruthy();
    expect(page.queryByRole("button", { name: "Confirm & send" })).toBeNull();
    await waitFor(() =>
      expect(relay.outcomes()).toEqual([{ sender: ACCOUNT, error: { code: 999, message: expect.stringMatching(/may still go through/) } }]),
    );
    expect(relay.relayPosts()).toHaveLength(0);
  });

  it("asks for no signature in a browser without Web Locks, relays nothing and tells the app nothing", async () => {
    locks.uninstall();
    const relay = node();
    const wallet = browserWallet();
    const page = openPage();
    await confirm(page);
    expect(await page.findByText("The request couldn't be completed")).toBeTruthy();
    expect(page.getByText(/nothing was signed or sent, and the app wasn't told/)).toBeTruthy();
    expect(wallet.signatures()).toBe(0);
    expect(relay.relayPosts()).toHaveLength(0);
    expect(relay.outcomes()).toHaveLength(0);
    expect(localStorage.getItem(RECORD_KEY)).toBeNull();
  });
});

describe("a relayed tip in a browser without Web Locks", () => {
  it("tells the app nothing when two pages decline it, since nothing can keep the answer to one of them", async () => {
    locks.uninstall();
    const relay = node();
    browserWallet();
    const first = openPage();
    const second = openPage();
    await first.findByRole("button", { name: "Cancel" });
    await second.findByRole("button", { name: "Cancel" });
    fireEvent.click(first.getByRole("button", { name: "Cancel" }));
    fireEvent.click(second.getByRole("button", { name: "Cancel" }));
    expect(await first.findByText(/the app wasn't told and nothing was sent/)).toBeTruthy();
    expect(await second.findByText(/the app wasn't told and nothing was sent/)).toBeTruthy();
    await new Promise((done) => setTimeout(done, 50));
    expect(relay.outcomes()).toHaveLength(0);
    expect(relay.relayPosts()).toHaveLength(0);
    expect(localStorage.getItem(RECORD_KEY)).toBeNull();
  });

  it("says it can't recover, and tells nothing, after a reload left a decline that was never told", async () => {
    // With Web Locks, a decline in storage that holds the claim but not the decline, while the auth API is down: the
    // claim record stays without an outcome, and the app hasn't been told.
    storageUpTo(claimRecordLength());
    const relay = node();
    relay.setOutcomeDown(true);
    browserWallet();
    const page = openPage();
    fireEvent.click(await page.findByRole("button", { name: "Cancel" }));
    expect(await page.findByText(/Tip Cancelled/)).toBeTruthy();
    expect(await page.findByRole("button", { name: "Tell the app again" })).toBeTruthy();
    expect(relay.outcomes()).toHaveLength(1);
    expect(JSON.parse(localStorage.getItem(RECORD_KEY) ?? "null")).toMatchObject({ outcome: null, delivered: false });

    // Reloaded in a browser without Web Locks: the document's owner is gone, and nothing can tell whether another tab
    // still holds the answer.
    page.unmount();
    forgetSubmissionOwners();
    locks.uninstall();
    relay.setOutcomeDown(false);
    const reloaded = openPage();
    expect(await reloaded.findByText("We can't tell what became of the tip from here")).toBeTruthy();
    expect(reloaded.queryByRole("button", { name: "Confirm & send" })).toBeNull();
    await new Promise((done) => setTimeout(done, 50));
    expect(relay.outcomes()).toHaveLength(1);
    expect(relay.accepted()).toBeNull();
    expect(relay.relayPosts()).toHaveLength(0);
  });
});

describe("a relayed tip declined on its own page", () => {
  it("tells the app the decline again from the page once the auth API is back", async () => {
    const relay = node();
    relay.setOutcomeDown(true);
    browserWallet();
    const page = openPage();
    fireEvent.click(await page.findByRole("button", { name: "Cancel" }));
    expect(await page.findByText(/Tip Cancelled/)).toBeTruthy();
    fireEvent.click(await page.findByRole("button", { name: "Tell the app again" }));
    await waitFor(() => expect(relay.outcomes()).toHaveLength(2));
    expect(relay.accepted()).toBeNull();
    relay.setOutcomeDown(false);
    fireEvent.click(await page.findByRole("button", { name: "Tell the app again" }));
    await waitFor(() => expect(relay.accepted()).toEqual({ sender: ACCOUNT, error: { code: -32003, message: "Request rejected" } }));
    await waitFor(() => expect(page.queryByRole("button", { name: "Tell the app again" })).toBeNull());
    expect(JSON.parse(localStorage.getItem(RECORD_KEY) ?? "null")).toMatchObject({ ending: "denied", delivered: true });
  });

  describe("when the auth API refuses the decline", () => {
    let relay: ReturnType<typeof node>;
    let page: Page;

    beforeEach(async () => {
      relay = node();
      relay.setOutcomeDown(true);
      browserWallet();
      page = openPage();
      fireEvent.click(await page.findByRole("button", { name: "Cancel" }));
      await page.findByRole("button", { name: "Tell the app again" });
    });

    describe("and the page still shows it past every retry of an owner no page shows", () => {
      beforeEach(async () => {
        await new Promise((done) => setTimeout(done, 100));
      });

      it("should have told the app only once", () => {
        expect(relay.outcomes()).toHaveLength(1);
      });
    });
  });

  it("waits for a page that holds the lock without recording anything, rather than dropping the decline", async () => {
    const relay = node();
    browserWallet();
    const page = openPage();
    await page.findByRole("button", { name: "Cancel" });
    // Another page holds the lock for a moment, reading the record.
    const letGo = locks.hold(LOCK);
    fireEvent.click(page.getByRole("button", { name: "Cancel" }));
    await new Promise((done) => setTimeout(done, 100));
    expect(relay.outcomes()).toHaveLength(0);
    letGo();
    expect(await page.findByText(/Tip Cancelled/)).toBeTruthy();
    await waitFor(() => expect(relay.accepted()).toEqual({ sender: ACCOUNT, error: { code: -32003, message: "Request rejected" } }));
    expect(page.queryByRole("button", { name: "Confirm & send" })).toBeNull();
  });
});

describe("a relayed tip one page declines while another one approves it", () => {
  const isHash = (body: unknown) => (body as { result?: string }).result === TX_HASH;

  it("leaves the hash as the app's only outcome when a page loaded earlier declines while the call is with the relayer", async () => {
    const relay = node();
    const wallet = browserWallet();
    const first = openPage();
    const second = openPage();
    await second.findByRole("button", { name: "Confirm & send" });
    await confirm(first);
    await waitFor(() => expect(wallet.signatures()).toBe(1));
    wallet.sign();
    await waitFor(() => expect(relay.relayPosts()).toHaveLength(1));

    // The second page still shows the tip as it loaded it. Its Cancel loses to the call already submitted.
    fireEvent.click(second.getByRole("button", { name: "Cancel" }));
    expect(await second.findByText(/is being sent from another tab/)).toBeTruthy();
    expect(relay.outcomes()).toHaveLength(0);

    relay.sendHash();
    expect(await first.findByText(/tip sent to/)).toBeTruthy();
    expect(await second.findByText(/tip sent to/)).toBeTruthy();
    await waitFor(() => expect(relay.accepted()).toEqual({ sender: ACCOUNT, result: TX_HASH }));
    expect(relay.outcomes().every(isHash)).toBe(true);
    expect(relay.relayPosts()).toHaveLength(1);
  });

  it("leaves the hash as the app's only outcome when a second wallet prompt is refused while the call is with the relayer", async () => {
    const relay = node();
    const wallet = browserWallet();
    const first = openPage();
    const second = openPage();
    await confirm(first);
    await waitFor(() => expect(wallet.signatures()).toBe(1));
    await confirm(second);
    await waitFor(() => expect(wallet.signatures()).toBe(2));
    wallet.sign();
    await waitFor(() => expect(relay.relayPosts()).toHaveLength(1));

    // The second prompt is refused while the first page's call is with the relayer: that refusal isn't the answer.
    wallet.refuse();
    expect(await second.findByText(/is being sent from another tab/)).toBeTruthy();
    expect(relay.outcomes()).toHaveLength(0);

    relay.sendHash();
    expect(await first.findByText(/tip sent to/)).toBeTruthy();
    expect(await second.findByText(/tip sent to/)).toBeTruthy();
    await waitFor(() => expect(relay.accepted()).toEqual({ sender: ACCOUNT, result: TX_HASH }));
    expect(relay.outcomes().every(isHash)).toBe(true);
    expect(relay.relayPosts()).toHaveLength(1);
  });

  it("relays nothing for a signature given after another page's decline won", async () => {
    const relay = node();
    const wallet = browserWallet();
    const first = openPage();
    const second = openPage();
    await second.findByRole("button", { name: "Cancel" });
    await confirm(first);
    await waitFor(() => expect(wallet.signatures()).toBe(1));

    // The second page declines while the first one's prompt is open.
    fireEvent.click(second.getByRole("button", { name: "Cancel" }));
    expect(await second.findByText(/Tip Cancelled/)).toBeTruthy();
    await waitFor(() => expect(relay.accepted()).toEqual({ sender: ACCOUNT, error: { code: -32003, message: "Request rejected" } }));
    // The auth API still shows the request (the app hasn't read the answer): only this browser's record says it was
    // answered.
    expect(JSON.parse(localStorage.getItem(RECORD_KEY) ?? "null")).toMatchObject({ ending: "denied", delivered: true });

    // The prompt is signed afterwards: the signature isn't relayed, and the page shows the decline.
    wallet.sign();
    expect(await first.findByText(/Tip Cancelled/)).toBeTruthy();
    expect(relay.relayPosts()).toHaveLength(0);
    expect(relay.outcomes()).toHaveLength(1);
    await waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
  });
});

describe("a relayed tip's hash this browser can't store", () => {
  it("keeps it, and the lock, until the app is told it, then lets a waiting page know the app was told", async () => {
    submitterWait.ms = 50;
    const relay = node();
    relay.setOutcomeDown(true);
    const setItem = Storage.prototype.setItem;
    const refuse = vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, name: string, value: string) {
      if (name === RECORD_KEY && value.includes(TX_HASH)) throw new DOMException("The quota has been exceeded.", "QuotaExceededError");
      setItem.call(this, name, value);
    });
    onTestFinished(() => refuse.mockRestore());
    const wallet = browserWallet();
    const first = openPage();
    await confirm(first);
    await waitFor(() => expect(wallet.signatures()).toBe(1));
    wallet.sign();
    await waitFor(() => expect(relay.relayPosts()).toHaveLength(1));
    relay.sendHash();
    expect(await first.findByText(/tip sent to/)).toBeTruthy();
    // Neither the record nor the app took the hash: it is only in this page, which keeps the request's lock.
    expect(await first.findByRole("button", { name: "Tell the app again" })).toBeTruthy();
    expect(JSON.parse(localStorage.getItem(RECORD_KEY) ?? "null")).toMatchObject({ outcome: null, delivered: false });
    expect(locks.isHeld(LOCK)).toBe(true);

    // Another page waits on the lock, and tells the app nothing.
    const second = openPage();
    expect(await second.findByText(/is still being sent from another tab/)).toBeTruthy();
    expect(relay.outcomes().every((body) => (body as { result?: string }).result === TX_HASH)).toBe(true);

    // The auth API is back: the page tells the app the hash it kept, and lets go.
    relay.setOutcomeDown(false);
    fireEvent.click(first.getByRole("button", { name: "Tell the app again" }));
    await waitFor(() => expect(relay.accepted()).toEqual({ sender: ACCOUNT, result: TX_HASH }));
    await waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
    expect(JSON.parse(localStorage.getItem(RECORD_KEY) ?? "null")).toMatchObject({ outcome: null, delivered: true });

    // The waiting page finds the app told, and tells it nothing else.
    fireEvent.click(second.getByRole("button", { name: "Check again" }));
    expect(await second.findByText("This request was already handled")).toBeTruthy();
    expect(relay.outcomes().every((body) => (body as { result?: string }).result === TX_HASH)).toBe(true);
    expect(wallet.signatures()).toBe(1);
    expect(relay.relayPosts()).toHaveLength(1);
  });
});

/** Storage that takes no record of the request longer than `limit` characters, as a quota at a fixed level would. */
function storageUpTo(limit: number) {
  const setItem = Storage.prototype.setItem;
  const quota = vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, name: string, value: string) {
    if (name === RECORD_KEY && value.length > limit) throw new DOMException("The quota has been exceeded.", "QuotaExceededError");
    setItem.call(this, name, value);
  });
  onTestFinished(() => quota.mockRestore());
}

/** The claim record's length: the smallest record a page writes for the request. */
function claimRecordLength(): number {
  const expiresAt = Date.parse(new Date(Date.now() + 120_000).toISOString());
  return JSON.stringify({ sender: ACCOUNT, outcome: null, ending: null, delivered: false, expiresAt }).length;
}

describe("a relayed tip declined in storage that holds a claim but not the answer", () => {
  it("never tells the app it was declined and relays it too, when a wallet prompt is already open", async () => {
    storageUpTo(claimRecordLength());
    const relay = node();
    const wallet = browserWallet();
    const first = openPage();
    const second = openPage();
    await second.findByRole("button", { name: "Cancel" });
    await confirm(first);
    await waitFor(() => expect(wallet.signatures()).toBe(1));

    // The second page declines while the first one's prompt is open. The denial doesn't fit in storage; the claim
    // record written before it does, and stays.
    fireEvent.click(second.getByRole("button", { name: "Cancel" }));
    expect(await second.findByText(/Tip Cancelled/)).toBeTruthy();
    await waitFor(() => expect(relay.accepted()).toMatchObject({ error: { code: -32003 } }));
    await waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
    expect(JSON.parse(localStorage.getItem(RECORD_KEY) ?? "null")).toMatchObject({ outcome: null, delivered: true });

    // The prompt is signed afterwards: the request is taken, so nothing is relayed, and the app was told already.
    wallet.sign();
    expect(await first.findByText("This request was already handled")).toBeTruthy();
    expect(relay.relayPosts()).toHaveLength(0);
    expect(relay.outcomes()).toHaveLength(1);
  });

  it("tells the app nothing, and relays nothing, where storage takes no claim record at all", async () => {
    storageUpTo(0);
    const relay = node();
    const wallet = browserWallet();
    const first = openPage();
    const second = openPage();
    await second.findByRole("button", { name: "Cancel" });
    await confirm(first);
    await waitFor(() => expect(wallet.signatures()).toBe(1));

    // Nothing would hold back the open prompt's claim: the decline stays on this page.
    fireEvent.click(second.getByRole("button", { name: "Cancel" }));
    expect(await second.findByText(/the app wasn't told and nothing was sent/)).toBeTruthy();
    wallet.sign();
    expect(await first.findByText(/the app wasn't told and nothing was sent/)).toBeTruthy();
    expect(relay.relayPosts()).toHaveLength(0);
    expect(relay.outcomes()).toHaveLength(0);
    expect(locks.isHeld(LOCK)).toBe(false);
  });
});

describe("a relayed tip whose request can't be looked up again right before the signature", () => {
  it("asks for no signature, says why, and goes back to the request", async () => {
    const relay = node();
    const wallet = browserWallet();
    const page = openPage();
    await page.findByRole("button", { name: "Confirm & send" });
    relay.failLookups();
    await confirm(page);
    expect(await page.findByText("The sign-in server is restarting.")).toBeTruthy();
    expect(page.getByRole("button", { name: "Confirm & send" })).toBeTruthy();
    expect(wallet.signatures()).toBe(0);
    expect(relay.relayPosts()).toHaveLength(0);
    expect(relay.outcomes()).toHaveLength(0);
  });
});

describe("a relayed tip whose lock another page holds without recording anything", () => {
  it("is relayed once that page lets go within the wait, rather than dropping the signature", async () => {
    const relay = node();
    const wallet = browserWallet();
    const page = openPage();
    await confirm(page);
    await waitFor(() => expect(wallet.signatures()).toBe(1));
    // A page reading the record holds the lock just as the signature comes in.
    const letGo = locks.hold(LOCK);
    wallet.sign();
    await new Promise((done) => setTimeout(done, 100));
    expect(relay.relayPosts()).toHaveLength(0);
    letGo();
    await waitFor(() => expect(relay.relayPosts()).toHaveLength(1));
    relay.sendHash();
    expect(await page.findByText(/tip sent to/)).toBeTruthy();
    await waitFor(() => expect(relay.accepted()).toEqual({ sender: ACCOUNT, result: TX_HASH }));
  });

  it("says the signature wasn't sent, and sends nothing, when that page holds on past the wait", async () => {
    submitterWait.claimMs = 50;
    const relay = node();
    const wallet = browserWallet();
    const page = openPage();
    await confirm(page);
    await waitFor(() => expect(wallet.signatures()).toBe(1));
    const letGo = locks.hold(LOCK);
    wallet.sign();
    expect(await page.findByText(/your signature wasn't sent and nothing went out/)).toBeTruthy();
    expect(page.getByRole("button", { name: "Confirm & send" })).toBeTruthy();
    expect(relay.relayPosts()).toHaveLength(0);
    expect(relay.outcomes()).toHaveLength(0);
    expect(localStorage.getItem(RECORD_KEY)).toBeNull();
    letGo();
  });

  it("says a decline wasn't sent, and sends nothing, when that page holds on past the wait", async () => {
    submitterWait.claimMs = 50;
    const relay = node();
    browserWallet();
    const page = openPage();
    await page.findByRole("button", { name: "Cancel" });
    const letGo = locks.hold(LOCK);
    fireEvent.click(page.getByRole("button", { name: "Cancel" }));
    expect(await page.findByText(/your answer wasn't sent/)).toBeTruthy();
    expect(page.getByRole("button", { name: "Cancel" })).toBeTruthy();
    expect(relay.outcomes()).toHaveLength(0);
    expect(localStorage.getItem(RECORD_KEY)).toBeNull();
    letGo();
  });
});

describe("a relayed tip whose hash comes back to a page that then fails", () => {
  it("still records and delivers the hash, and lets go of the lock", async () => {
    const relay = node();
    const wallet = browserWallet();
    const page = openPage();
    await confirm(page);
    await waitFor(() => expect(wallet.signatures()).toBe(1));
    wallet.sign();
    await waitFor(() => expect(relay.relayPosts()).toHaveLength(1));
    // Something the page reads after the relayer answers throws (here, the site's session, read for the tip notice).
    session.unreadable = true;
    const answer = relay.holdOutcomes();
    relay.sendHash();
    await waitFor(() => expect(relay.outcomes()).toHaveLength(1));
    // While the owner is still telling the app, the page offers no retry of its own.
    await new Promise((done) => setTimeout(done, 50));
    expect(page.queryByRole("button", { name: "Tell the app again" })).toBeNull();
    answer();
    await waitFor(() => expect(relay.accepted()).toEqual({ sender: ACCOUNT, result: TX_HASH }));
    await waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
    expect(JSON.parse(localStorage.getItem(RECORD_KEY) ?? "null")).toMatchObject({ outcome: { result: TX_HASH }, delivered: true });
  });
});

describe("a relayed tip whose page is left while the call is with the relayer", () => {
  /** The first page submits the tip, and the reader navigates away inside the app before the relayer answers. */
  async function submitAndLeave(relay: ReturnType<typeof node>) {
    const wallet = browserWallet();
    const first = openPage();
    await confirm(first);
    await waitFor(() => expect(wallet.signatures()).toBe(1));
    wallet.sign();
    await waitFor(() => expect(relay.relayPosts()).toHaveLength(1));
    first.unmount();
    return wallet;
  }

  /** Storage that refuses any record holding the hash: the claim fits, the settled record doesn't. */
  function refuseTheHash() {
    const setItem = Storage.prototype.setItem;
    const refuse = vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, name: string, value: string) {
      if (name === RECORD_KEY && value.includes(TX_HASH)) throw new DOMException("The quota has been exceeded.", "QuotaExceededError");
      setItem.call(this, name, value);
    });
    onTestFinished(() => refuse.mockRestore());
  }

  it("lets go of the lock after a bounded number of attempts, and a later page recovers without relaying it again", async () => {
    refuseTheHash();
    const relay = node();
    relay.setOutcomeDown(true);
    const wallet = await submitAndLeave(relay);
    // The hash comes after the page is gone: storage refuses it and the auth API is down.
    relay.sendHash();
    await waitFor(() => expect(relay.outcomes()).toHaveLength(1 + documents.retryDelaysMs.length));
    await waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
    expect(relay.outcomes().every((body) => (body as { result?: string }).result === TX_HASH)).toBe(true);

    // A page opened later takes the lock and finds the claim without an outcome: the outcome is unknown.
    relay.setOutcomeDown(false);
    const later = openPage();
    expect(await later.findByText("We couldn't confirm the tip was sent")).toBeTruthy();
    await waitFor(() => expect(relay.accepted()).toMatchObject({ error: { message: expect.stringMatching(/may still go through/) } }));
    expect(later.queryByRole("button", { name: "Confirm & send" })).toBeNull();
    expect(wallet.signatures()).toBe(1);
    expect(relay.relayPosts()).toHaveLength(1);
  });

  it("tells the app the hash once the auth API is back within those attempts, and a later page finds the app told", async () => {
    documents.retryDelaysMs = [300, 300];
    onTestFinished(() => {
      documents.retryDelaysMs = [20, 20];
    });
    refuseTheHash();
    const relay = node();
    relay.setOutcomeDown(true);
    await submitAndLeave(relay);
    relay.sendHash();
    await waitFor(() => expect(relay.outcomes()).toHaveLength(1));
    relay.setOutcomeDown(false);
    await waitFor(() => expect(relay.accepted()).toEqual({ sender: ACCOUNT, result: TX_HASH }));
    await waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
    expect(JSON.parse(localStorage.getItem(RECORD_KEY) ?? "null")).toMatchObject({ outcome: null, delivered: true });

    const later = openPage();
    expect(await later.findByText("This request was already handled")).toBeTruthy();
    expect(relay.relayPosts()).toHaveLength(1);
  });

  it("shows the same submission when the reader comes back to it in the same document", async () => {
    documents.shared = true;
    const relay = node();
    const wallet = await submitAndLeave(relay);
    // Back on the request before the relayer answers: the page shows the submission this document still owns.
    const back = openPage();
    expect(await back.findByText(/is being sent from another tab/)).toBeTruthy();
    expect(back.queryByRole("button", { name: "Confirm & send" })).toBeNull();
    relay.sendHash();
    expect(await back.findByText(/tip sent to/)).toBeTruthy();
    await waitFor(() => expect(relay.accepted()).toEqual({ sender: ACCOUNT, result: TX_HASH }));
    expect(wallet.signatures()).toBe(1);
    expect(relay.relayPosts()).toHaveLength(1);
  });
});

describe("a relayed tip whose wallet answers after the request expired", () => {
  /** From now on the clock reads `ahead` ms later, or only once `when` holds. */
  function clockJumps(ahead: number, when: () => boolean = () => true) {
    const now = Date.now.bind(Date);
    const spy = vi.spyOn(Date, "now").mockImplementation(() => now() + (when() ? ahead : 0));
    onTestFinished(() => spy.mockRestore());
  }

  it("relays nothing for a signature given after the request expired, and shows it expired", async () => {
    const relay = node();
    const wallet = browserWallet();
    const page = openPage();
    await confirm(page);
    await waitFor(() => expect(wallet.signatures()).toBe(1));
    // The wallet's prompt stays open past the request's two minutes.
    clockJumps(121_000);
    wallet.sign();
    expect(await page.findByText("This request expired")).toBeTruthy();
    expect(relay.relayPosts()).toHaveLength(0);
    expect(relay.outcomes()).toHaveLength(0);
    expect(localStorage.getItem(RECORD_KEY)).toBeNull();
    await waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
  });

  it("relays nothing when the request expires between the claim and the post", async () => {
    const relay = node();
    const wallet = browserWallet();
    const page = openPage();
    await confirm(page);
    await waitFor(() => expect(wallet.signatures()).toBe(1));
    // The request lapses just after this page claimed its submission, before the post.
    clockJumps(121_000, () => localStorage.getItem(RECORD_KEY) !== null);
    wallet.sign();
    expect(await page.findByText("This request expired")).toBeTruthy();
    expect(relay.relayPosts()).toHaveLength(0);
    expect(relay.outcomes()).toHaveLength(0);
    // Nothing went out: the claim is let go.
    expect(localStorage.getItem(RECORD_KEY)).toBeNull();
    await waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
  });
});
