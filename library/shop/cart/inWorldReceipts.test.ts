// A mixed checkout's parts leaving the in-world cart through receipts (InWorldCart.applyReceipt): taken out once, on a
// durable marker kept apart from the cart's record, whatever order, tab, clock or storage failure the deliveries meet.
import { beforeEach, describe, expect, it } from "vitest";
import { createInWorldCart, localCartLock, RECEIPT_AUTO_MS, RECEIPT_KEEP_MS, type CartLock, type CartReceipt, type CartStorage, type InWorldCartInput } from "./inWorld";

const A = "0x" + "a".repeat(40);
const CONTRACT = "0x" + "c".repeat(40);
const DAY = 24 * 60 * 60 * 1000;
const T0 = 1_800_000_000_000;
const RECEIPTS_KEY = `dcl-inworld-shop:cart-receipts:v1:${A}`;
const CART_KEY = `dcl-inworld-shop:cart:v2:${A}`;

/** Storage whose reads and writes of a key can be made to fail. */
function memory() {
  const data = new Map<string, string>();
  const failRead = new Set<string>();
  /** Keys whose next read alone fails. */
  const failReadOnce = new Set<string>();
  const failWrite = new Map<string, number>();
  const storage: CartStorage = {
    getItem: (key) => {
      if (failReadOnce.delete(key)) throw new Error("read refused");
      if (failRead.has(key)) throw new Error("read refused");
      return data.get(key) ?? null;
    },
    setItem: (key, value) => {
      const left = failWrite.get(key);
      if (left !== undefined) {
        if (left <= 1) failWrite.delete(key);
        else failWrite.set(key, left - 1);
        throw new Error("quota");
      }
      data.set(key, value);
    },
    removeItem: (key) => void data.delete(key),
  };
  return { storage, data, failRead, failReadOnce, failWrite };
}

const item = (itemId: string): InWorldCartInput => ({ contract: CONTRACT, itemId, name: `Item ${itemId}`, rarity: "epic", creator: A, credits: 10, available: null });

let clock = T0;
const opId = (n: number) => `0f3a9c2e-${String(n).padStart(4, "0")}`;
const PART = opId(1);
const receipt = (over: Partial<CartReceipt> = {}): CartReceipt => ({ buyer: A, operation: PART, items: [{ contract: CONTRACT, itemId: "1", quantity: 1 }], boughtAt: T0, auto: true, ...over });

/** One page on the shared storage; `shared`, the lock every page takes (the origin's Web Lock), else its own. */
const origin = localCartLock();
function tab(s: ReturnType<typeof memory>, lock: CartLock = origin, crossTab = true) {
  let id = 0;
  const c = createInWorldCart({ storage: () => s.storage, watch: () => () => {}, lock, newId: () => `00000000-${String(++id).padStart(4, "0")}`, now: () => clock, crossTab: () => crossTab });
  c.scopeTo(A);
  return c;
}

const units = (c: ReturnType<typeof tab>, itemId = "1") => c.getSnapshot().find((l) => l.itemId === itemId)?.quantity ?? 0;
/** Another tab's 100 cart operations of other items: enough to push any id out of the cart's own rolling record. */
async function hundredOthers(c: ReturnType<typeof tab>) {
  for (let i = 0; i < 100; i++) {
    await c.add(item("2"));
    await c.applyPurchase(A, opId(1000 + i), [{ contract: CONTRACT, itemId: "2", quantity: 1 }]);
  }
}

describe("a mixed checkout's part leaving the cart through its receipt", () => {
  let s: ReturnType<typeof memory>;
  let c: ReturnType<typeof tab>;

  beforeEach(async () => {
    clock = T0;
    s = memory();
    c = tab(s);
    await c.add(item("1"));
    await c.add(item("1"));
  });

  it("takes out what it bought once, however often it is delivered", async () => {
    expect(await c.applyReceipt(receipt())).toBe("applied");
    expect(units(c)).toBe(1);
    expect(await c.applyReceipt(receipt())).toBe("already");
    expect(units(c)).toBe(1);
  });

  it("keeps the remaining unit after a lost ack, an older page's edit and 100 other operations, delivered by status and event", async () => {
    expect(await c.applyReceipt(receipt())).toBe("applied");
    // An older page rewrites the cart's record with the fields it knows; the receipts are under their own key.
    await c.setQuantity({ contract: CONTRACT, itemId: "1" }, 1);
    await hundredOthers(tab(s));
    expect(JSON.parse(s.data.get(CART_KEY)!).applied).not.toContain(PART);
    for (const delivery of [receipt(), receipt()]) expect(await c.applyReceipt(delivery)).toBe("already");
    expect(units(c)).toBe(1);
  });

  it("takes nothing out of a unit the buyer adds again after its part took the item out, on a delivery replayed past 100 other operations", async () => {
    // both units go with a part that bought two
    const two = receipt({ items: [{ contract: CONTRACT, itemId: "1", quantity: 2 }] });
    expect(await c.applyReceipt(two)).toBe("applied");
    expect(units(c)).toBe(0);
    await hundredOthers(tab(s));
    expect(JSON.parse(s.data.get(CART_KEY)!).applied).not.toContain(PART);
    await c.add(item("1"));
    expect(units(c)).toBe(1);
    // the ack was lost: the shell says the receipt again, from this tab and another
    expect(await c.applyReceipt(two)).toBe("already");
    expect(await tab(s).applyReceipt(two)).toBe("already");
    expect(units(c)).toBe(1);
  });

  it("keeps the remaining unit when a suspended tab delivers a pre-ack status after another tab acked and wrote 100 times", async () => {
    const suspended = tab(s);
    const other = tab(s);
    expect(await other.applyReceipt(receipt())).toBe("applied");
    await hundredOthers(other);
    expect(await suspended.applyReceipt(receipt())).toBe("already");
    expect(units(other)).toBe(1);
  });

  it("does nothing, and so nothing is acked, when storage can't be read for real even with a copy this page kept", async () => {
    expect(await c.applyReceipt(receipt({ operation: opId(2) }))).toBe("applied");
    s.failRead.add(RECEIPTS_KEY);
    expect(await c.applyReceipt(receipt())).toBe("unread");
    expect(units(c)).toBe(1);
  });

  it("drops the change and its marker when the cart's write is refused, and takes it out once on a later delivery", async () => {
    s.failWrite.set(CART_KEY, 1);
    expect(await c.applyReceipt(receipt())).toBe("unkept");
    expect(units(tab(s))).toBe(2);
    expect(JSON.parse(s.data.get(RECEIPTS_KEY)!).markers[PART]).toBeUndefined();
    expect(await c.applyReceipt(receipt())).toBe("applied");
    expect(units(tab(s))).toBe(1);
    expect(await c.applyReceipt(receipt())).toBe("already");
    expect(units(tab(s))).toBe(1);
  });

  it("recovers a start whose cart write stuck: the cart's own record proves it, and it is marked taken out", async () => {
    // The marker's second write (applied) is refused, as if the page died between the cart's write and it.
    let writes = 0;
    const setItem = s.storage.setItem;
    s.storage.setItem = (key, value) => {
      if (key === RECEIPTS_KEY && ++writes === 2) throw new Error("quota");
      setItem(key, value);
    };
    expect(await c.applyReceipt(receipt())).toBe("unkept");
    expect(JSON.parse(s.data.get(RECEIPTS_KEY)!).markers[PART].state).toBe("started");
    expect(units(c)).toBe(1);
    s.storage.setItem = setItem;
    expect(await tab(s).applyReceipt(receipt())).toBe("already");
    expect(JSON.parse(s.data.get(RECEIPTS_KEY)!).markers[PART].state).toBe("applied");
    expect(units(tab(s))).toBe(1);
  });

  it("asks the buyer to check the cart when a start's proof is gone, taking nothing out again and acking nothing", async () => {
    let writes = 0;
    const setItem = s.storage.setItem;
    s.storage.setItem = (key, value) => {
      if (key === RECEIPTS_KEY && ++writes === 2) throw new Error("quota");
      setItem(key, value);
    };
    expect(await c.applyReceipt(receipt())).toBe("unkept");
    s.storage.setItem = setItem;
    await hundredOthers(tab(s));
    expect(await tab(s).applyReceipt(receipt())).toBe("reconcile");
    expect(units(tab(s))).toBe(1);
  });

  it("takes nothing out on its own past its window, or when the shell says it may not", async () => {
    clock = T0 + RECEIPT_AUTO_MS + 1;
    expect(await c.applyReceipt(receipt())).toBe("reconcile");
    clock = T0;
    expect(await c.applyReceipt(receipt({ auto: false }))).toBe("reconcile");
    expect(units(c)).toBe(2);
  });

  it("takes nothing out when the clock is behind the purchase", async () => {
    clock = T0 - DAY;
    expect(await c.applyReceipt(receipt())).toBe("reconcile");
    expect(units(c)).toBe(2);
  });

  it("keeps a pruned part past its window when the clock is set back: the cutoff never goes down", async () => {
    expect(await c.applyReceipt(receipt())).toBe("applied");
    await hundredOthers(tab(s));
    // Day 15: another part's write prunes the first one's marker and raises the cutoff past it.
    clock = T0 + 15 * DAY;
    await c.add(item("3"));
    expect(await c.applyReceipt(receipt({ operation: opId(3), items: [{ contract: CONTRACT, itemId: "3", quantity: 1 }], boughtAt: clock }))).toBe("applied");
    const stored = JSON.parse(s.data.get(RECEIPTS_KEY)!);
    expect(stored.markers[PART]).toBeUndefined();
    expect(stored.cutoff).toBeGreaterThanOrEqual(T0);
    // The clock corrected back to day 6, a suspended tab delivers the first part's original receipt.
    clock = T0 + 6 * DAY;
    expect(await tab(s).applyReceipt(receipt())).toBe("reconcile");
    expect(units(tab(s))).toBe(1);
    expect(RECEIPT_KEEP_MS).toBe(2 * RECEIPT_AUTO_MS);
  });

  it("judges a delivery that waited for the lock across its window when it gets the lock", async () => {
    let open!: () => void;
    const gate = new Promise<void>((resolve) => (open = resolve));
    const inner = localCartLock();
    const lock: CartLock = (fn) => gate.then(() => inner(fn));
    const waiting = tab(s, lock, true);
    const pending = waiting.applyReceipt(receipt());
    clock = T0 + RECEIPT_AUTO_MS + DAY;
    open();
    expect(await pending).toBe("reconcile");
    expect(units(tab(s))).toBe(2);
  });

  it("keeps a part being settled by hand from being taken out by a delivery meanwhile, and never after it is resolved", async () => {
    clock = T0 + RECEIPT_AUTO_MS + DAY;
    expect(await c.applyReceipt(receipt())).toBe("reconcile");
    // The buyer starts editing from the reconciliation row: started is kept before the first change.
    expect(await c.beginReconcile(receipt())).toBe("ready");
    await c.setQuantity({ contract: CONTRACT, itemId: "1" }, 1);
    // The clock set back into the window, another tab replays the original receipt: nothing more leaves the cart.
    clock = T0 + DAY;
    expect(await tab(s).applyReceipt(receipt())).toBe("reconcile");
    expect(units(tab(s))).toBe(1);
    expect(await c.resolveReceipt(receipt(), [{ contract: CONTRACT, itemId: "1", quantity: 1 }])).toBe("resolved");
    expect(await tab(s).applyReceipt(receipt())).toBe("resolved");
    expect(units(tab(s))).toBe(1);
  });

  it("never turns a part taken out into one resolved by hand", async () => {
    expect(await c.applyReceipt(receipt())).toBe("applied");
    expect(await c.resolveReceipt(receipt(), [{ contract: CONTRACT, itemId: "1", quantity: 1 }])).toBe("already");
    expect(JSON.parse(s.data.get(RECEIPTS_KEY)!).markers[PART].state).toBe("applied");
  });

  it("writes nothing over another tab's item when the cart can't be read for real, and acks nothing", async () => {
    const other = tab(s);
    await other.add(item("2"));
    s.failReadOnce.add(CART_KEY);
    expect(await c.applyReceipt(receipt())).toBe("unread");
    const fresh = tab(s);
    expect(units(fresh, "1")).toBe(2);
    expect(units(fresh, "2")).toBe(1);
    expect(JSON.parse(s.data.get(RECEIPTS_KEY) ?? '{"markers":{}}').markers[PART]).toBeUndefined();
  });

  it("takes nothing without a lock across tabs: two pages on their own locks both wait", async () => {
    await c.add(item("1"));
    const a = tab(s, localCartLock(), false);
    const b = tab(s, localCartLock(), false);
    const [ra, rb] = await Promise.all([a.applyReceipt(receipt()), b.applyReceipt(receipt({ operation: opId(4) }))]);
    expect([ra, rb]).toEqual(["deferred", "deferred"]);
    expect(units(tab(s))).toBe(3);
    expect(await a.beginReconcile(receipt())).toBe("deferred");
    expect(await a.resolveReceipt(receipt(), [])).toBe("deferred");
  });

  it("takes two parts out once each under the origin's lock, whichever page delivers them", async () => {
    await c.add(item("1"));
    const [ra, rb] = await Promise.all([tab(s).applyReceipt(receipt()), tab(s).applyReceipt(receipt({ operation: opId(4) }))]);
    expect([ra, rb]).toEqual(["applied", "applied"]);
    expect(units(tab(s))).toBe(1);
    expect(Object.keys(JSON.parse(s.data.get(RECEIPTS_KEY)!).markers).sort()).toEqual([PART, opId(4)]);
  });

  it("keeps the part open when the buyer's edit didn't reach storage, or storage holds another quantity than they confirmed", async () => {
    clock = T0 + RECEIPT_AUTO_MS + DAY;
    expect(await c.beginReconcile(receipt())).toBe("ready");
    s.failWrite.set(CART_KEY, 1);
    await c.setQuantity({ contract: CONTRACT, itemId: "1" }, 1);
    expect(units(c)).toBe(1);
    const confirmed = [{ contract: CONTRACT, itemId: "1", quantity: 1 }];
    expect(await c.resolveReceipt(receipt(), confirmed)).toBe("changed");
    expect(units(tab(s))).toBe(2);
    // Storage takes the edit with the page's next write; then what the buyer confirmed is what storage holds.
    await c.add(item("2"));
    expect(units(tab(s))).toBe(1);
    expect(await c.resolveReceipt(receipt(), [{ contract: CONTRACT, itemId: "1", quantity: 2 }])).toBe("changed");
    expect(await c.resolveReceipt(receipt(), confirmed)).toBe("resolved");
  });

  it("tells a stale row the part is settled already, before it edits", async () => {
    clock = T0 + RECEIPT_AUTO_MS + DAY;
    expect(await c.applyReceipt(receipt())).toBe("reconcile");
    clock = T0 + DAY;
    expect(await tab(s).applyReceipt(receipt())).toBe("applied");
    expect(await c.beginReconcile(receipt())).toBe("applied");
    expect(units(tab(s))).toBe(1);
  });

  it("takes nothing out when the shell acknowledged the part while the delivery waited for the lock", async () => {
    let open!: () => void;
    const gate = new Promise<void>((resolve) => (open = resolve));
    const lock: CartLock = (fn) => gate.then(() => origin(fn));
    let acked = false;
    const pending = tab(s, lock).applyReceipt(receipt(), { stillWanted: () => !acked });
    acked = true;
    open();
    expect(await pending).toBe("superseded");
    expect(units(tab(s))).toBe(2);
    expect(s.data.get(RECEIPTS_KEY)).toBeUndefined();
  });

  it("makes a reconciliation edit against the cart as storage holds it: a refused read keeps both tabs' items and the row open", async () => {
    clock = T0 + RECEIPT_AUTO_MS + DAY;
    expect(await c.applyReceipt(receipt())).toBe("reconcile");
    expect(await c.reconcileEdit(receipt(), { contract: CONTRACT, itemId: "1" }, 1)).toBe("unkept");
    expect(await c.beginReconcile(receipt())).toBe("ready");
    await tab(s).add(item("2"));
    s.failReadOnce.add(CART_KEY);
    expect(await c.reconcileEdit(receipt(), { contract: CONTRACT, itemId: "1" }, 1)).toBe("unread");
    expect([units(tab(s), "1"), units(tab(s), "2")]).toEqual([2, 1]);
    expect(await c.reconcileEdit(receipt(), { contract: CONTRACT, itemId: "1" }, 1)).toBe("edited");
    expect([units(tab(s), "1"), units(tab(s), "2")]).toEqual([1, 1]);
    expect(await c.resolveReceipt(receipt(), [{ contract: CONTRACT, itemId: "1", quantity: 1 }])).toBe("resolved");
    expect(units(tab(s), "2")).toBe(1);
  });

  it("drops a reconciliation edit storage refuses to write, never replaying it later", async () => {
    clock = T0 + RECEIPT_AUTO_MS + DAY;
    expect(await c.beginReconcile(receipt())).toBe("ready");
    s.failWrite.set(CART_KEY, 1);
    expect(await c.reconcileEdit(receipt(), { contract: CONTRACT, itemId: "1" }, 1)).toBe("unkept");
    await c.add(item("2"));
    expect(units(tab(s), "1")).toBe(2);
  });

  it("confirms a part the cart's own record proves taken out as taken out, never as settled by hand", async () => {
    clock = T0 + RECEIPT_AUTO_MS + DAY;
    expect(await c.applyReceipt(receipt())).toBe("reconcile");
    clock = T0 + DAY;
    let writes = 0;
    const setItem = s.storage.setItem;
    s.storage.setItem = (key, value) => {
      if (key === RECEIPTS_KEY && ++writes === 2) throw new Error("quota");
      setItem(key, value);
    };
    expect(await tab(s).applyReceipt(receipt())).toBe("unkept");
    s.storage.setItem = setItem;
    expect(await c.resolveReceipt(receipt(), [{ contract: CONTRACT, itemId: "1", quantity: 1 }])).toBe("already");
    expect(JSON.parse(s.data.get(RECEIPTS_KEY)!).markers[PART].state).toBe("applied");
  });

  it("ends every manual action the shell acknowledged meanwhile, holding the lock, with nothing written", async () => {
    clock = T0 + RECEIPT_AUTO_MS + DAY;
    expect(await c.beginReconcile(receipt())).toBe("ready");
    const marker = s.data.get(RECEIPTS_KEY);
    const cartBytes = s.data.get(CART_KEY);
    const gone = { stillWanted: () => false };
    expect(await c.beginReconcile(receipt({ operation: opId(5) }), gone)).toBe("superseded");
    expect(await c.reconcileEdit(receipt(), { contract: CONTRACT, itemId: "1" }, 1, gone)).toBe("superseded");
    expect(await c.resolveReceipt(receipt(), [{ contract: CONTRACT, itemId: "1", quantity: 2 }], gone)).toBe("superseded");
    expect(s.data.get(RECEIPTS_KEY)).toBe(marker);
    expect(s.data.get(CART_KEY)).toBe(cartBytes);
  });

  it("writes a reconciliation edit's quantity seen only through this page's untaken change, or says it isn't edited", async () => {
    clock = T0 + RECEIPT_AUTO_MS + DAY;
    expect(await c.beginReconcile(receipt())).toBe("ready");
    s.failWrite.set(CART_KEY, 1);
    await c.setQuantity({ contract: CONTRACT, itemId: "1" }, 1);
    expect(units(c)).toBe(1);
    // Storage refuses again: not edited, and the page keeps its change as it was.
    s.failWrite.set(CART_KEY, 1);
    expect(await c.reconcileEdit(receipt(), { contract: CONTRACT, itemId: "1" }, 1)).toBe("unkept");
    expect([units(c), units(tab(s))]).toEqual([1, 2]);
    // Storage takes it now: written, and what the buyer confirms is what it holds.
    expect(await c.reconcileEdit(receipt(), { contract: CONTRACT, itemId: "1" }, 1)).toBe("edited");
    expect(units(tab(s))).toBe(1);
    expect(await c.resolveReceipt(receipt(), [{ contract: CONTRACT, itemId: "1", quantity: 1 }])).toBe("resolved");
  });

  it("retires this page's waiting change when another tab already wrote the same, so a later write keeps that tab's additions", async () => {
    clock = T0 + RECEIPT_AUTO_MS + DAY;
    expect(await c.beginReconcile(receipt())).toBe("ready");
    s.failWrite.set(CART_KEY, 1);
    await c.setQuantity({ contract: CONTRACT, itemId: "1" }, 1);
    const other = tab(s);
    await other.setQuantity({ contract: CONTRACT, itemId: "1" }, 1);
    expect(await c.reconcileEdit(receipt(), { contract: CONTRACT, itemId: "1" }, 1)).toBe("edited");
    expect(await c.resolveReceipt(receipt(), [{ contract: CONTRACT, itemId: "1", quantity: 1 }])).toBe("resolved");
    await other.add(item("2"));
    await c.add(item("3"));
    const fresh = tab(s);
    expect([units(fresh, "1"), units(fresh, "2"), units(fresh, "3")]).toEqual([1, 1, 1]);
  });

  it("retires this page's waiting removal when another tab already removed the line", async () => {
    clock = T0 + RECEIPT_AUTO_MS + DAY;
    // Another item stays, so taking the line out is a write storage can refuse (an emptied cart's record is removed).
    await c.add(item("9"));
    expect(await c.beginReconcile(receipt())).toBe("ready");
    s.failWrite.set(CART_KEY, 1);
    await c.remove({ contract: CONTRACT, itemId: "1" });
    const other = tab(s);
    await other.remove({ contract: CONTRACT, itemId: "1" });
    expect(await c.reconcileEdit(receipt(), { contract: CONTRACT, itemId: "1" }, 0)).toBe("edited");
    expect(await c.resolveReceipt(receipt(), [])).toBe("resolved");
    expect(units(tab(s))).toBe(0);
    await other.add(item("2"));
    await c.add(item("3"));
    const fresh = tab(s);
    expect([units(fresh, "1"), units(fresh, "2"), units(fresh, "3"), units(fresh, "9")]).toEqual([0, 1, 1, 1]);
  });

  it("changes nothing for a quantity that isn't a whole number of units", async () => {
    clock = T0 + RECEIPT_AUTO_MS + DAY;
    expect(await c.beginReconcile(receipt())).toBe("ready");
    const cartBytes = s.data.get(CART_KEY);
    for (const bad of [Number.NaN, -1, 1.5, Number.POSITIVE_INFINITY]) expect(await c.reconcileEdit(receipt(), { contract: CONTRACT, itemId: "1" }, bad)).toBe("unkept");
    expect(s.data.get(CART_KEY)).toBe(cartBytes);
    expect(units(tab(s))).toBe(2);
    expect(await c.reconcileEdit(receipt(), { contract: CONTRACT, itemId: "1" }, 0)).toBe("edited");
    expect(units(tab(s))).toBe(0);
  });

  it("finds a start the cart's own record proves taken out when a row begins, and marks it", async () => {
    let writes = 0;
    const setItem = s.storage.setItem;
    s.storage.setItem = (key, value) => {
      if (key === RECEIPTS_KEY && ++writes === 2) throw new Error("quota");
      setItem(key, value);
    };
    expect(await c.applyReceipt(receipt())).toBe("unkept");
    s.storage.setItem = setItem;
    expect(await tab(s).beginReconcile(receipt())).toBe("applied");
    expect(JSON.parse(s.data.get(RECEIPTS_KEY)!).markers[PART].state).toBe("applied");
  });
});
