import { afterEach, describe, expect, it, vi } from "vitest";

type Run = (address: string, send: (method: string, params: unknown[]) => Promise<unknown>, signal: AbortSignal) => Promise<unknown>;

// The web-core session, driven by hand: the test pairs it (runs `run`), or ends it without an account.
const web = vi.hoisted(() => ({
  startWalletConnectApproval: vi.fn(),
  startWalletConnectSignIn: vi.fn(),
}));
vi.mock("@web-core/auth/walletconnect", () => web);

import { pairWalletConnectForApproval } from "./walletconnect";

function session() {
  const ended = new AbortController();
  let finish!: (value: unknown) => void;
  const connected = new Promise<unknown>((resolve) => (finish = resolve));
  let run!: Run;
  web.startWalletConnectApproval.mockImplementation(async (_methods: string[], given: Run) => {
    run = given;
    return { uri: "wc:example", qrDataUrl: "data:image/svg+xml,", connected, cancel: vi.fn(), ended: ended.signal };
  });
  return {
    /** The wallet pairs `address`: the approval's `run` starts, and the session lasts until it settles. */
    pair: (address: string, send = vi.fn(async () => "0xsig")) => {
      const running = run(address, send, ended.signal);
      void running.then((value) => finish(value));
      return running;
    },
    /** The session ends without an account, for `reason`. */
    end: (reason: Error) => {
      ended.abort(reason);
      finish(null);
    },
    ended,
  };
}

afterEach(() => {
  vi.clearAllMocks();
});

describe("pairWalletConnectForApproval", () => {
  it("pairs for the one method on the network and account asked for, and hands over the paired account", async () => {
    const wc = session();
    const pairing = await pairWalletConnectForApproval("personal_sign", { chainId: 137, account: "0xabc" });
    expect(web.startWalletConnectApproval).toHaveBeenCalledWith(["personal_sign"], expect.any(Function), {
      chainId: 137,
      account: "0xabc",
    });
    expect(pairing.uri).toBe("wc:example");
    const send = vi.fn(async () => "0xsig");
    const running = wc.pair("0xabc", send);
    const account = await pairing.account;
    expect(account?.address).toBe("0xabc");
    expect(await account?.send("personal_sign", ["0x68"])).toBe("0xsig");
    // The session lasts until the approval closes it.
    let settled = false;
    void running.then(() => (settled = true));
    await Promise.resolve();
    expect(settled).toBe(false);
    account?.close();
    await expect(running).resolves.toBe(true);
  });

  it("ends the approval's hold on the session when the session is aborted", async () => {
    const wc = session();
    const pairing = await pairWalletConnectForApproval("personal_sign");
    const running = wc.pair("0xabc");
    await pairing.account;
    wc.ended.abort(Object.assign(new Error("The WalletConnect session was cancelled."), { name: "AbortError" }));
    await expect(running).resolves.toBe(true);
  });

  it("reads a session cancelled before pairing as no account", async () => {
    const wc = session();
    const pairing = await pairWalletConnectForApproval("personal_sign");
    wc.end(Object.assign(new Error("The WalletConnect session was cancelled."), { name: "AbortError" }));
    await expect(pairing.account).resolves.toBeNull();
  });

  it("says so when the session timed out before the wallet paired, rather than read as a cancel", async () => {
    const wc = session();
    const pairing = await pairWalletConnectForApproval("personal_sign");
    wc.end(Object.assign(new Error("The wallet didn't answer within five minutes."), { name: "TimeoutError" }));
    await expect(pairing.account).rejects.toThrow("didn't answer within five minutes");
  });
});
