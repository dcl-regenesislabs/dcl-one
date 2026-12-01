import { afterEach, describe, expect, it, vi } from "vitest";

import { identityFromTestAuth, isTestAuthEmail, sendTestAuthCode, verifyTestAuthCode } from "./test-auth";

const CONFIG = { emailDomain: "test.example", bffUrl: "https://bff.example" };
const SIGNER = "0x1234567890abcdef1234567890abcdef12345678";
const EPHEMERAL = "0x2222222222222222222222222222222222222222";
const BFF_IDENTITY = {
  address: SIGNER.toUpperCase().replace("0X", "0x"),
  identity: {
    ephemeralIdentity: { address: EPHEMERAL, privateKey: `0x${"11".repeat(32)}`, publicKey: "0x04" },
    expiration: "2027-03-01T00:00:00.000Z",
    authChain: [
      { type: "SIGNER", payload: SIGNER, signature: "" },
      { type: "ECDSA_EPHEMERAL", payload: `Decentraland Login\nEphemeral address: ${EPHEMERAL}\nExpiration: 2027-03-01T00:00:00.000Z`, signature: "0xsig" },
    ],
  },
};

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("isTestAuthEmail", () => {
  it("is an address at the test domain, in any case", () => {
    expect(isTestAuthEmail("qa@test.example", CONFIG)).toBe(true);
    expect(isTestAuthEmail("QA@Test.Example ", CONFIG)).toBe(true);
    expect(isTestAuthEmail("qa@nottest.example", CONFIG)).toBe(false);
    expect(isTestAuthEmail("qa@test.example.com", CONFIG)).toBe(false);
    expect(isTestAuthEmail("qa@test.example", null)).toBe(false);
    expect(isTestAuthEmail("qa@test.example", { ...CONFIG, emailDomain: "" })).toBe(false);
  });
});

describe("identityFromTestAuth", () => {
  it("takes the BFF's stored-shape identity as this site's, for the address it names", () => {
    expect(identityFromTestAuth(BFF_IDENTITY)).toEqual({
      signer: SIGNER,
      ephemeral: { address: EPHEMERAL, privateKey: `0x${"11".repeat(32)}` },
      expiration: "2027-03-01T00:00:00.000Z",
      authChain: BFF_IDENTITY.identity.authChain,
    });
  });

  it("refuses anything that isn't a whole identity for that address", () => {
    const broken = (patch: (copy: typeof BFF_IDENTITY) => void) => {
      const copy = JSON.parse(JSON.stringify(BFF_IDENTITY)) as typeof BFF_IDENTITY;
      patch(copy);
      return identityFromTestAuth(copy);
    };
    expect(identityFromTestAuth(null)).toBeNull();
    expect(broken((c) => (c.address = "0x9999999999999999999999999999999999999999"))).toBeNull();
    expect(broken((c) => (c.identity.ephemeralIdentity.privateKey = "0x12"))).toBeNull();
    expect(broken((c) => (c.identity.expiration = "soon"))).toBeNull();
    expect(broken((c) => (c.identity.authChain = []))).toBeNull();
    expect(broken((c) => (c.identity.authChain = c.identity.authChain.slice(0, 1)))).toBeNull();
    expect(broken((c) => (c.identity.ephemeralIdentity.address = "0x3333333333333333333333333333333333333333"))).toBeNull();
    expect(identityFromTestAuth(BFF_IDENTITY, Date.parse("2027-03-02T00:00:00.000Z"))).toBeNull();
  });
});

describe("the BFF's test sign-in", () => {
  it("sends a code, or says the BFF refused the address so the usual email sign-in takes over", async () => {
    const fetchMock = vi.fn(async () => new Response("{}", { status: 200 }));
    vi.stubGlobal("fetch", fetchMock);
    expect(await sendTestAuthCode("qa@test.example", CONFIG)).toBe(true);
    expect(fetchMock).toHaveBeenCalledWith(
      "https://bff.example/test-auth/send-code",
      expect.objectContaining({ method: "POST", body: JSON.stringify({ email: "qa@test.example" }) }),
    );
    vi.stubGlobal("fetch", vi.fn(async () => new Response("{}", { status: 403 })));
    expect(await sendTestAuthCode("qa@test.example", CONFIG)).toBe(false);
    vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ error: "rate limited" }), { status: 429 })));
    await expect(sendTestAuthCode("qa@test.example", CONFIG)).rejects.toThrow("rate limited");
  });

  it("answers the code with the identity the BFF signed, and fails on a wrong code or a broken identity", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ data: BFF_IDENTITY }), { status: 200 })));
    expect((await verifyTestAuthCode("qa@test.example", "123456", CONFIG)).signer).toBe(SIGNER);
    vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ error: "invalid code" }), { status: 401 })));
    await expect(verifyTestAuthCode("qa@test.example", "000000", CONFIG)).rejects.toThrow("invalid code");
    vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ data: { address: SIGNER } }), { status: 200 })));
    await expect(verifyTestAuthCode("qa@test.example", "123456", CONFIG)).rejects.toThrow("no usable identity");
  });

  it("lets go of a sent code's or a refusal's unread body", async () => {
    for (const status of [200, 403]) {
      const res = new Response("{}", { status });
      const cancel = vi.spyOn(res.body!, "cancel");
      vi.stubGlobal("fetch", vi.fn(async () => res));
      await sendTestAuthCode("qa@test.example", CONFIG);
      expect(cancel, String(status)).toHaveBeenCalledOnce();
    }
  });

  it("gives up on a BFF that doesn't answer, rather than leave the sign-in waiting", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      // A fetch that only ever settles when its signal aborts, as a hung connection would.
      const hung = vi.fn(
        (_url: string, init?: RequestInit) =>
          new Promise<Response>((_resolve, reject) => {
            init?.signal?.addEventListener("abort", () => reject(init.signal!.reason), { once: true });
          }),
      );
      vi.stubGlobal("fetch", hung);
      const timeout = vi.spyOn(AbortSignal, "timeout");
      const sent = sendTestAuthCode("qa@test.example", CONFIG);
      const verified = verifyTestAuthCode("qa@test.example", "123456", CONFIG);
      sent.catch(() => {});
      verified.catch(() => {});
      expect(timeout).toHaveBeenCalledTimes(2);
      for (const [, init] of hung.mock.calls) expect(init?.signal).toBeInstanceOf(AbortSignal);
      timeout.mockRestore();
    } finally {
      vi.useRealTimers();
    }
  });
});
