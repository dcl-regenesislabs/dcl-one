// @vitest-environment jsdom
import "@/routes/shop/shop-test-setup";
import { renderHook, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { describe, expect, it, vi } from "vitest";

import { createDemo, DemoShell } from "@ui/shop/checkout/demo";
import { useSettlement } from "./useSettlement";

// The ownership read, held by the test: each call keeps the signal it was given and answers only when that signal
// aborts, with "not owned", as the real read does when its request is cancelled.
const ownership = vi.hoisted(() => ({ signals: [] as (AbortSignal | undefined)[] }));
vi.mock("@shop/market/activityReads", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@shop/market/activityReads")>()),
  fetchOwnsItem: (_owner: string, _contract: string, _itemId: string, _client: unknown, signal?: AbortSignal) => {
    ownership.signals.push(signal);
    return new Promise<boolean>((resolve) => signal?.addEventListener("abort", () => resolve(false), { once: true }));
  },
}));

describe("useSettlement", () => {
  it("stops reading the receipt once the page that follows it is gone", async () => {
    const demo = createDemo({ session: "web3" });
    // Real waits between reads, so a loop left running would keep reading after the unmount.
    demo.services.wait = { timeoutMs: 60_000, pollMs: 5 };
    let reads = 0;
    const reader = demo.services.reader!;
    const receipt = reader.receipt.bind(reader);
    reader.receipt = (chainId, txHash, signal) => {
      reads++;
      return receipt(chainId, txHash, signal);
    };
    const wrapper = ({ children }: { children: ReactNode }) => (
      <DemoShell demo={demo} path="/shop/history">
        {children}
      </DemoShell>
    );
    const tx = { hash: `0x${"e".repeat(64)}`, chainId: 137 };
    const view = renderHook(() => useSettlement([tx]), { wrapper });
    await waitFor(() => expect(reads).toBeGreaterThanOrEqual(2));
    expect(view.result.current).toBe("pending");

    view.unmount();
    const atUnmount = reads;
    await new Promise((settled) => setTimeout(settled, 60));
    expect(reads).toBe(atUnmount);
  });

  it("stops its ownership read once the page that follows it is gone", async () => {
    ownership.signals.length = 0;
    const demo = createDemo({ session: "web3" });
    const tx = { hash: `0x${"9".repeat(64)}`, chainId: 137 };
    demo.chain.receipts.set(tx.hash, "success");
    // The wait between ownership reads, watched: a loop that went on after the unmount would wait before a next read.
    // It ends at once, so such a loop would also make that next read.
    const sleep = vi.fn(async (_ms: number) => {});
    demo.services.wait = { sleep };
    const wrapper = ({ children }: { children: ReactNode }) => (
      <DemoShell demo={demo} path="/shop/history">
        {children}
      </DemoShell>
    );
    const own = { owner: `0x${"2".repeat(40)}`, contractAddress: `0x${"3".repeat(40)}`, itemId: "7" };
    const view = renderHook(() => useSettlement([tx], { ownership: own }), { wrapper });
    await waitFor(() => expect(view.result.current).toBe("indexing"));
    await waitFor(() => expect(ownership.signals).toHaveLength(1));
    expect(ownership.signals[0]!.aborted).toBe(false);
    const waitsBefore = sleep.mock.calls.length;

    // The read in flight is cancelled and answers; the loop stops there: no wait for a next read, and no next read.
    view.unmount();
    expect(ownership.signals[0]!.aborted).toBe(true);
    // What follows the abort settles in microtasks: a macrotask runs after all of them.
    await new Promise((settled) => setTimeout(settled, 0));
    expect(sleep.mock.calls.length).toBe(waitsBefore);
    expect(ownership.signals).toHaveLength(1);
  });
});
