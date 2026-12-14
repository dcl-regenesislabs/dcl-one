// @vitest-environment jsdom
import "../test-setup";

import { act, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { TRANSAK_FOLLOW_MS, TRANSAK_MAX_BACKOFF_POLLS } from "@shop/checkout/lib/transak";
import { ORDER_POLL_MS } from "./BuyManaModal";

import {
  PENDING_MANA_ORDER_PREFIX,
  claimManaFollow,
  clearPendingManaOrder,
  holdsManaFollow,
  MANA_FOLLOWER_MAX_HOLD_MS,
  PENDING_POLL_MS,
  isPendingManaOrderLive,
  manaFollowerKey,
  parsePendingManaOrder,
  pendingManaOrderKey,
  readPendingManaOrder,
  releaseManaFollow,
  usePendingManaOrder,
  writePendingManaOrder,
  type PendingManaOrder,
} from "./pendingManaOrder";

const CHECKSUMMED = "0x4E9c4a2502FDF71e93ed8eD6ca9DDBd891d6F295";
const LOWER = CHECKSUMMED.toLowerCase();

const record = (over: Partial<PendingManaOrder> = {}): PendingManaOrder => ({
  orderId: "o-1",
  network: "ethereum",
  startedAt: Date.now() - 1_000,
  hint: null,
  ...over,
});

afterEach(() => {
  localStorage.clear();
});

describe("the pending MANA order record", () => {
  it("round-trips, keyed by the wallet in lowercase, so either entry's spelling of the address reads it", () => {
    writePendingManaOrder(CHECKSUMMED, record({ hint: "failed" }));
    expect(localStorage.getItem(`${PENDING_MANA_ORDER_PREFIX}${LOWER}`)).not.toBeNull();
    expect(readPendingManaOrder(LOWER)).toEqual(record({ hint: "failed", startedAt: readPendingManaOrder(LOWER)!.startedAt }));
    expect(readPendingManaOrder(CHECKSUMMED)?.hint).toBe("failed");
  });

  it("reads nothing that isn't a well-formed record", () => {
    const now = Date.now();
    const raw = (value: Record<string, unknown>) => JSON.stringify({ v: 1, orderId: "o-1", network: "polygon", startedAt: now - 1, hint: null, ...value });
    expect(parsePendingManaOrder(raw({}), now)).not.toBeNull();
    for (const hint of ["failed", "cancelled", "closed"]) expect(parsePendingManaOrder(raw({ hint }), now)?.hint).toBe(hint);
    for (const bad of [
      raw({ v: 2 }),
      raw({ orderId: "not an id!" }),
      raw({ orderId: 7 }),
      raw({ network: "base" }),
      raw({ startedAt: "yesterday" }),
      raw({ startedAt: Number.NaN }),
      raw({ startedAt: now + 60_000 }),
      raw({ hint: "maybe" }),
      raw({ hint: undefined }),
      "{not json",
      "null",
      "",
    ]) {
      expect(parsePendingManaOrder(bad, now)).toBeNull();
    }
  });

  it("knows when a record's follow window has passed", () => {
    const now = Date.now();
    expect(isPendingManaOrderLive(record({ startedAt: now - TRANSAK_FOLLOW_MS + 1 }), now)).toBe(true);
    expect(isPendingManaOrderLive(record({ startedAt: now - TRANSAK_FOLLOW_MS }), now)).toBe(false);
  });

  it("removes a record only while it is still the named order's", () => {
    writePendingManaOrder(LOWER, record({ orderId: "o-2" }));
    clearPendingManaOrder(LOWER, "o-1");
    expect(readPendingManaOrder(LOWER)?.orderId).toBe("o-2");
    clearPendingManaOrder(CHECKSUMMED, "o-2");
    expect(readPendingManaOrder(LOWER)).toBeNull();
  });

  it("sweeps other wallets' records whose window passed when it writes, and keeps their live ones", () => {
    const now = Date.now();
    localStorage.setItem(pendingManaOrderKey("0xaaa"), JSON.stringify({ v: 1, ...record({ startedAt: now - TRANSAK_FOLLOW_MS - 1 }) }));
    localStorage.setItem(pendingManaOrderKey("0xbbb"), JSON.stringify({ v: 1, ...record() }));
    localStorage.setItem(pendingManaOrderKey("0xccc"), "{broken");
    localStorage.setItem("unrelated", "kept");
    writePendingManaOrder(LOWER, record());
    expect(localStorage.getItem(pendingManaOrderKey("0xaaa"))).toBeNull();
    expect(localStorage.getItem(pendingManaOrderKey("0xbbb"))).not.toBeNull();
    expect(localStorage.getItem(pendingManaOrderKey("0xccc"))).toBeNull();
    expect(localStorage.getItem("unrelated")).toBe("kept");
  });

  it("sweeps lapsed leases on reading an order when it writes, and keeps live ones", () => {
    const now = Date.now();
    localStorage.setItem(manaFollowerKey("0xaaa"), JSON.stringify({ orderId: "o-9", tab: "closed", by: "notice", until: now - 1 }));
    localStorage.setItem(manaFollowerKey("0xbbb"), JSON.stringify({ orderId: "o-8", tab: "open", by: "dialog", until: now + 60_000 }));
    localStorage.setItem(manaFollowerKey("0xccc"), "{broken");
    writePendingManaOrder(LOWER, record());
    expect(localStorage.getItem(manaFollowerKey("0xaaa"))).toBeNull();
    expect(localStorage.getItem(manaFollowerKey("0xbbb"))).not.toBeNull();
    expect(localStorage.getItem(manaFollowerKey("0xccc"))).toBeNull();
  });

  it("keeps working, holding nothing, when the browser refuses storage", () => {
    const refuse = vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new DOMException("quota", "QuotaExceededError");
    });
    expect(() => writePendingManaOrder(LOWER, record())).not.toThrow();
    expect(readPendingManaOrder(LOWER)).toBeNull();
    refuse.mockRestore();
  });

  describe("the lease on reading an order, one surface per browser", () => {
    const claim = (by: "dialog" | "notice", tab: string, now: number, orderId = "o-1") =>
      claimManaFollow(CHECKSUMMED, orderId, by, 1_000, { tab, now });

    it("lets a notice read only while no other tab holds a live lease on the order, renewing its own", () => {
      expect(claim("notice", "a", 0)).toBe(true);
      expect(claim("notice", "b", 500)).toBe(false);
      expect(claim("notice", "a", 900)).toBe(true);
      expect(claim("notice", "b", 1_500)).toBe(false);
      expect(claim("notice", "b", 1_900)).toBe(true);
      expect(claim("notice", "a", 2_000)).toBe(false);
    });

    describe("when another tab's lease reaches far ahead", () => {
      const NOW = 1_000_000;
      const lease = (by: "dialog" | "notice", until: number) =>
        localStorage.setItem(manaFollowerKey(LOWER), JSON.stringify({ orderId: "o-1", tab: "a", by, until }));

      it("treats one past the furthest any follower sets as lapsed, as after the clock was set back", () => {
        lease("notice", NOW + MANA_FOLLOWER_MAX_HOLD_MS + 1);
        expect(claim("notice", "b", NOW)).toBe(true);
      });

      it("keeps a notice with a short hold off a renewed lease just inside that bound, a dialog's or a notice's", () => {
        lease("dialog", NOW + MANA_FOLLOWER_MAX_HOLD_MS);
        expect(claim("notice", "b", NOW)).toBe(false);
        lease("notice", NOW + MANA_FOLLOWER_MAX_HOLD_MS);
        expect(claim("notice", "b", NOW)).toBe(false);
      });

      it("bounds it past the longest wait a follower renews its lease over, at the slower poll", () => {
        expect(MANA_FOLLOWER_MAX_HOLD_MS).toBeGreaterThan((TRANSAK_MAX_BACKOFF_POLLS + 1) * Math.max(PENDING_POLL_MS, ORDER_POLL_MS));
      });
    });

    it("tells a surface whether it still holds the lease, without taking it", () => {
      const holds = (by: "dialog" | "notice", tab: string, orderId = "o-1") => holdsManaFollow(LOWER, orderId, by, { tab });
      expect(holds("notice", "a")).toBe(false);
      expect(claim("notice", "a", Date.now())).toBe(true);
      expect(holds("notice", "a")).toBe(true);
      expect(holds("notice", "b")).toBe(false);
      expect(holds("dialog", "a")).toBe(false);
      expect(holds("notice", "a", "o-2")).toBe(false);
      expect(claim("dialog", "b", Date.now())).toBe(true);
      expect(holds("notice", "a")).toBe(false);
      expect(JSON.parse(localStorage.getItem(manaFollowerKey(LOWER))!).tab).toBe("b");
    });

    it("lets every surface read, hold and give up when the browser refuses storage", () => {
      const refuse = vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
        throw new DOMException("denied", "SecurityError");
      });
      expect(claim("notice", "a", 0)).toBe(true);
      expect(claim("notice", "b", 0)).toBe(true);
      expect(holdsManaFollow(LOWER, "o-1", "notice", { tab: "a" })).toBe(true);
      expect(() => releaseManaFollow(LOWER, "o-1", "notice", { tab: "a" })).not.toThrow();
      refuse.mockRestore();
    });

    it("lets a dialog read whoever holds it, and a notice of another order isn't held off", () => {
      expect(claim("notice", "a", 0)).toBe(true);
      expect(claim("dialog", "b", 10)).toBe(true);
      expect(claim("notice", "a", 20)).toBe(false);
      expect(claim("notice", "a", 20, "o-2")).toBe(true);
    });

    it("is given up only by the surface and tab that hold it, and goes with the record", () => {
      expect(claim("notice", "a", Date.now())).toBe(true);
      releaseManaFollow(LOWER, "o-1", "notice", { tab: "b" });
      expect(claim("notice", "b", Date.now())).toBe(false);
      releaseManaFollow(CHECKSUMMED, "o-1", "notice", { tab: "a" });
      expect(claim("notice", "b", Date.now())).toBe(true);
      // A tab's dialog holds it: that tab's notice, stopping, leaves it; its notice yields to it too.
      expect(claim("dialog", "c", Date.now())).toBe(true);
      releaseManaFollow(LOWER, "o-1", "notice", { tab: "c" });
      expect(claim("notice", "b", Date.now())).toBe(false);
      expect(claim("notice", "c", Date.now())).toBe(false);
      releaseManaFollow(LOWER, "o-1", "dialog", { tab: "c" });
      expect(claim("notice", "b", Date.now())).toBe(true);
      writePendingManaOrder(LOWER, record());
      clearPendingManaOrder(LOWER, "o-1");
      expect(localStorage.getItem(manaFollowerKey(LOWER))).toBeNull();
    });
  });

  it("treats a lease without a surface (an older page's) as another's: a notice yields to it, and none releases it", () => {
    localStorage.setItem(manaFollowerKey(LOWER), JSON.stringify({ orderId: "o-1", tab: "a", until: Date.now() + 1_000 }));
    expect(claimManaFollow(LOWER, "o-1", "notice", 1_000, { tab: "a" })).toBe(false);
    releaseManaFollow(LOWER, "o-1", "notice", { tab: "a" });
    releaseManaFollow(LOWER, "o-1", "dialog", { tab: "a" });
    expect(localStorage.getItem(manaFollowerKey(LOWER))).not.toBeNull();
  });

  describe("as a hook", () => {
    function Shown({ account }: { account: string }) {
      const order = usePendingManaOrder(account);
      return <p>{order ? `${order.orderId} ${order.hint ?? "no hint"}` : "none"}</p>;
    }

    it("shows a write and a removal made in this tab, with no storage event", () => {
      render(<Shown account={CHECKSUMMED} />);
      expect(screen.getByText("none")).toBeInTheDocument();
      act(() => writePendingManaOrder(LOWER, record({ hint: "cancelled" })));
      expect(screen.getByText("o-1 cancelled")).toBeInTheDocument();
      act(() => clearPendingManaOrder(LOWER));
      expect(screen.getByText("none")).toBeInTheDocument();
    });

    it("shows another tab's change through its storage event", () => {
      render(<Shown account={LOWER} />);
      act(() => {
        localStorage.setItem(pendingManaOrderKey(LOWER), JSON.stringify({ v: 1, ...record({ orderId: "o-9" }) }));
        window.dispatchEvent(new StorageEvent("storage", { key: pendingManaOrderKey(LOWER) }));
      });
      expect(screen.getByText("o-9 no hint")).toBeInTheDocument();
    });

    it("removes a stored value that isn't a record, and shows none", () => {
      localStorage.setItem(pendingManaOrderKey(LOWER), JSON.stringify({ v: 1, orderId: "o-1", network: "base", startedAt: 1, hint: null }));
      render(<Shown account={LOWER} />);
      expect(screen.getByText("none")).toBeInTheDocument();
      expect(localStorage.getItem(pendingManaOrderKey(LOWER))).toBeNull();
    });
  });
});
