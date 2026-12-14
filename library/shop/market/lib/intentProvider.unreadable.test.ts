// A check that fails to read the typed data (an error other than a mismatch) refuses it as a mismatch: the in-app wallet
// signs nothing, and a browser wallet's request is counted as one.
import { describe, expect, it, vi } from "vitest";

import { CHAIN } from "../../model/chain";
import { confirmIntent, intentProvider, IntentRefusedError, registerBoundSigner } from "./intentProvider";
import { setIntentMismatchReporter, type IntentMismatchReport } from "./intentReports";
import type { TransferIntent } from "./signingIntent";

vi.mock("./signingIntent", async (original) => ({
  ...(await original<typeof import("./signingIntent")>()),
  checkSigningIntent: () => {
    throw new TypeError("unreadable");
  },
}));

const ACCOUNT = "0x00000000000000000000000000000000000000a1";
const transfer: TransferIntent = { kind: "transfer", account: ACCOUNT, chainId: CHAIN.POLYGON, contract: "0x00000000000000000000000000000000000000c0", tokenId: 42n, to: "0x00000000000000000000000000000000000000f1" };
// Bound by its selector (transferFrom), so it reaches the check.
const typed = { primaryType: "MetaTransaction", message: { nonce: "1", from: ACCOUNT, functionSignature: `0x23b872dd${"00".repeat(96)}` } };

describe("a check that can't read the typed data", () => {
  it("refuses it on an in-app wallet", async () => {
    const inner = { request: vi.fn(async (_args: { method: string; params?: unknown }) => "0xwallet") };
    const signBound = vi.fn(async () => "0xbound");
    registerBoundSigner(inner, signBound);
    const request = intentProvider(inner, confirmIntent(transfer), () => true).request({ method: "eth_signTypedData_v4", params: [ACCOUNT, typed] });
    await expect(request).rejects.toBeInstanceOf(IntentRefusedError);
    expect(signBound).not.toHaveBeenCalled();
  });

  it("counts it as a mismatch of the message on a browser wallet", async () => {
    const inner = { request: vi.fn(async (_args: { method: string; params?: unknown }) => "0xwallet") };
    const reports: IntentMismatchReport[] = [];
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
    setIntentMismatchReporter((report) => reports.push(report));
    try {
      await expect(intentProvider(inner, confirmIntent(transfer), () => true).request({ method: "eth_signTypedData_v4", params: [ACCOUNT, typed] })).resolves.toBe("0xwallet");
      expect(reports).toEqual([{ intent: "transfer", kind: "transfer", reason: "message" }]);
    } finally {
      setIntentMismatchReporter(null);
      warn.mockRestore();
    }
  });
});
