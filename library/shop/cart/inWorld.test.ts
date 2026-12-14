// The in-world cart model with a fake host: what the core does with no browser behind it. The browser host
// (library/ui/apps/shop/cartStore.ts) is covered by apps/bevy-explorer/src/play/test/inWorldCart.test.ts.
import { beforeEach, describe, expect, it } from "vitest";
import { createInWorldCart, localCartLock, readCartStamp, type CartStorage, type InWorldCartInput } from "./inWorld";
import { MAX_PURCHASE_UNITS } from "./lines";

const A = "0x" + "a".repeat(40);
const CONTRACT = "0x" + "c".repeat(40);
// An operation id as the purchase flow makes them (OPERATION_ID refuses anything else when a record is read).
const OPERATION = "0f3a9c2e-0001";

function memory(): CartStorage & { data: Map<string, string> } {
  const data = new Map<string, string>();
  return {
    data,
    getItem: (key) => data.get(key) ?? null,
    setItem: (key, value) => void data.set(key, value),
    removeItem: (key) => void data.delete(key),
  };
}

const item = (itemId: string, over: Partial<InWorldCartInput> = {}): InWorldCartInput => ({
  contract: CONTRACT,
  itemId,
  name: `Item ${itemId}`,
  rarity: "epic",
  creator: A,
  credits: 10,
  available: null,
  ...over,
});

/** The model over `storage`, its lock this page's own unless `crossTab` (a lock across the origin's tabs, as Web Locks give). */
function cart(storage: CartStorage | null = memory(), opts: { crossTab?: boolean } = {}) {
  let id = 0;
  return createInWorldCart({
    storage: () => storage,
    watch: () => () => {},
    lock: localCartLock(),
    crossTab: () => opts.crossTab === true,
    newId: () => `00000000-${String(++id).padStart(4, "0")}`,
    now: () => 1,
  });
}

describe("the in-world cart model", () => {
  let storage: ReturnType<typeof memory>;
  let c: ReturnType<typeof cart>;

  beforeEach(() => {
    storage = memory();
  });

  describe("when the same item is added twice", () => {
    beforeEach(async () => {
      c = cart(storage);
      c.scopeTo(A);
      await c.add(item("1"));
      await c.add(item("1"));
    });

    it("should hold one line of that item with a quantity of two", () => {
      expect(c.getSnapshot()).toMatchObject([{ itemId: "1", quantity: 2 }]);
    });
  });

  describe("when an item with one unit in stock is added", () => {
    let added: boolean;

    beforeEach(async () => {
      c = cart(storage);
      c.scopeTo(A);
      added = await c.add(item("1", { available: 1 }));
    });

    it("should accept the unit", () => {
      expect(added).toBe(true);
    });

    describe("and the same item is added again", () => {
      let again: boolean;

      beforeEach(async () => {
        again = await c.add(item("1", { available: 1 }));
      });

      it("should refuse the unit beyond the stock it knows of", () => {
        expect(again).toBe(false);
      });
    });

    describe("and the quantity of an item not in the cart is set", () => {
      beforeEach(async () => {
        await c.setQuantity({ contract: CONTRACT, itemId: "2" }, 5);
      });

      it("should not add a line for that item", () => {
        expect(c.getSnapshot()).toHaveLength(1);
      });
    });

    describe("and another item is added more times than one purchase buys", () => {
      beforeEach(async () => {
        for (let i = 0; i < MAX_PURCHASE_UNITS + 2; i++) await c.add(item("3"));
      });

      it("should cap the units of all lines at what one purchase buys", () => {
        expect(c.getSnapshot().reduce((n, l) => n + l.quantity, 0)).toBe(MAX_PURCHASE_UNITS);
      });
    });
  });

  describe("when the same purchase is heard twice", () => {
    beforeEach(async () => {
      c = cart(storage);
      c.scopeTo(A);
      await c.add(item("1"));
      await c.add(item("1"));
      await c.applyPurchase(A, OPERATION, [{ contract: CONTRACT, itemId: "1", quantity: 1 }]);
      await c.applyPurchase(A, OPERATION, [{ contract: CONTRACT, itemId: "1", quantity: 1 }]);
    });

    it("should take the purchase out once", () => {
      expect(c.getSnapshot()).toMatchObject([{ itemId: "1", quantity: 1 }]);
    });
  });

  describe("when a purchase taken out before a reload is heard again after it", () => {
    beforeEach(async () => {
      const before = cart(storage);
      before.scopeTo(A);
      await before.add(item("1"));
      await before.add(item("1"));
      await before.applyPurchase(A, OPERATION, [{ contract: CONTRACT, itemId: "1", quantity: 1 }]);

      c = cart(storage);
      c.scopeTo(A);
      await c.applyPurchase(A, OPERATION, [{ contract: CONTRACT, itemId: "1", quantity: 1 }]);
    });

    it("should take the purchase out once, from what storage remembers", () => {
      expect(c.getSnapshot()).toMatchObject([{ itemId: "1", quantity: 1 }]);
    });
  });

  describe("when there is no storage", () => {
    beforeEach(async () => {
      c = cart(null);
      c.scopeTo(A);
      await c.add(item("1"));
    });

    it("should keep the page's change", () => {
      expect(c.getSnapshot()).toMatchObject([{ itemId: "1", quantity: 1 }]);
    });
  });

  describe("when an item is added signed out and another after scoping to an account", () => {
    beforeEach(async () => {
      c = cart(storage);
      await c.add(item("1"));
      c.scopeTo(A);
      await c.add(item("2"));
    });

    it("should join the signed-out cart to the account's", () => {
      expect(c.getSnapshot().map((l) => l.itemId).sort()).toEqual(["1", "2"]);
    });

    it("should keep the account's cart under its own key", () => {
      expect(storage.data.has(`dcl-inworld-shop:cart:v2:${A}`)).toBe(true);
    });
  });
});

describe("the cart's stamp, which CHECKOUT buys at", () => {
  const key = `dcl-inworld-shop:cart:v2:${A}`;
  const stampOf = (storage: CartStorage): string | null => {
    const held = readCartStamp(storage, A);
    return held && held !== "unreadable" ? held.stamp : null;
  };

  it("is fresh with every write, and CHECKOUT reads the lines and the stamp exactly as storage holds them", async () => {
    const storage = memory();
    const c = cart(storage);
    c.scopeTo(A);
    await c.add(item("1"));
    const first = stampOf(storage);
    await c.add(item("2"));
    const second = stampOf(storage);
    expect(first).toBeTruthy();
    expect(second).toBeTruthy();
    expect(second).not.toBe(first);
    expect(await c.checkoutSnapshot(A)).toEqual({
      lines: [
        { contract: CONTRACT, itemId: "1", quantity: 1 },
        { contract: CONTRACT, itemId: "2", quantity: 1 },
      ],
      stamp: second,
    });
  });

  it("reads nothing to buy while a change of this page's isn't written yet", async () => {
    const storage = memory();
    let refuse = false;
    const flaky: CartStorage = {
      getItem: storage.getItem,
      removeItem: storage.removeItem,
      setItem: (k, v) => {
        if (refuse) throw new Error("full");
        storage.setItem(k, v);
      },
    };
    const c = cart(flaky);
    c.scopeTo(A);
    await c.add(item("1"));
    const kept = stampOf(storage);
    refuse = true;
    await c.add(item("2"));
    // Shown here, kept to replay, but not what storage holds: its stamp is the old one, and CHECKOUT buys nothing.
    expect(c.getSnapshot()).toHaveLength(2);
    expect(stampOf(storage)).toBe(kept);
    expect(await c.checkoutSnapshot(A)).toBe("unsaved");
    refuse = false;
    expect(await c.checkoutSnapshot(A)).toBe("unsaved");
    // Written with the next change storage takes: then CHECKOUT reads it, at its new stamp.
    await c.add(item("3"));
    const snapshot = await c.checkoutSnapshot(A);
    expect(snapshot).toMatchObject({ lines: [{ itemId: "1" }, { itemId: "2" }, { itemId: "3" }], stamp: stampOf(storage) });
  });

  it("stamps a cart an older page wrote last, keeping what it took out and the transfers it took", async () => {
    const storage = memory();
    const line = { contract: CONTRACT, itemId: "1", quantity: 2, name: "Item 1", rarity: "epic", creator: A, credits: 10, available: null, addedAt: 1 };
    const adopted = [{ id: "0f3a9c2e-0002", taken: [{ contract: CONTRACT, itemId: "1", units: 1 }] }];
    storage.setItem(key, JSON.stringify({ v: 2, lines: [line], applied: [OPERATION], adopted }));
    expect(stampOf(storage)).toBeNull();
    const c = cart(storage, { crossTab: true });
    const snapshot = await c.checkoutSnapshot(A);
    expect(snapshot).toEqual({ lines: [{ contract: CONTRACT, itemId: "1", quantity: 2 }], stamp: expect.any(String) });
    expect(JSON.parse(storage.getItem(key)!)).toEqual({ v: 2, lines: [line], applied: [OPERATION], adopted, stamp: (snapshot as { stamp: string }).stamp });
  });

  it("buys nothing from a record it reads only in part, stamped or not, and leaves what storage holds as it was", async () => {
    const line = { contract: CONTRACT, itemId: "1", quantity: 2, name: "Item 1", rarity: "epic", creator: A, credits: 10, available: null, addedAt: 1 };
    const broken = [
      // its only line with no units: nothing the display read shows either
      { v: 2, lines: [{ ...line, quantity: 0 }], applied: [] },
      // a line with no units beside a valid one, written by an older page (no stamp)
      { v: 2, lines: [line, { ...line, itemId: "2", quantity: 0 }], applied: [] },
      // the same item twice
      { v: 2, lines: [line, line], applied: [], stamp: "0f3a9c2e-0000-4000-8000-000000000001" },
      // a taken-out id or a transfer it can't read
      { v: 2, lines: [line], applied: ["not an id"] },
      { v: 2, lines: [line], applied: [], adopted: [{ id: "0f3a9c2e-0002", taken: [{ units: 1 }] }] },
      { v: 2, lines: [line], applied: [], stamp: "not a stamp" },
      // more taken-out ids, or transfers taken, than a page keeps: reading it to pay never drops the oldest
      { v: 2, lines: [line], applied: Array.from({ length: 101 }, (_, i) => `0f3a9c2e-${String(i).padStart(4, "0")}`) },
      { v: 2, lines: [line], applied: [], adopted: Array.from({ length: 21 }, (_, i) => ({ id: `0f3a9c2e-${String(i).padStart(4, "0")}`, taken: [{ contract: CONTRACT, itemId: "1", units: 1 }] })) }
    ];
    for (const raw of [...broken.map((record) => JSON.stringify(record)), "{not json"]) {
      const storage = memory();
      storage.setItem(key, raw);
      const c = cart(storage);
      expect(await c.checkoutSnapshot(A), raw).toBe("unreadable");
      expect(storage.getItem(key), raw).toBe(raw);
      expect(readCartStamp(storage, A), raw).toBe("unreadable");
    }
  });

  it("tells another reader the stamp and lines, nothing where there is no cart, and that one it can't read can't be read", () => {
    const storage = memory();
    expect(readCartStamp(storage, A)).toBeNull();
    storage.setItem(key, "{not json");
    expect(readCartStamp(storage, A)).toBe("unreadable");
    storage.setItem(key, JSON.stringify({ v: 1, lines: [] }));
    expect(readCartStamp(storage, A)).toBe("unreadable");
    expect(readCartStamp({ getItem: () => { throw new Error("blocked"); } }, A)).toBe("unreadable");
  });

  it("buys what one strict read found, and never writes over a record another writer left meanwhile", async () => {
    const line = { contract: CONTRACT, itemId: "1", quantity: 2, name: "Item 1", rarity: "epic", creator: A, credits: 10, available: null, addedAt: 1 };
    const broken = JSON.stringify({ v: 2, lines: [line, { ...line, itemId: "2", quantity: 0 }], applied: [] });
    // A storage whose cart, once the checkout has read it, is replaced by another writer's (no Web Locks between them).
    const racing = (first: string) => {
      const storage = memory();
      storage.setItem(key, first);
      let armed = false;
      const wrapped: CartStorage = {
        getItem: (k) => {
          const v = storage.getItem(k);
          if (armed && k === key) {
            armed = false;
            storage.setItem(key, broken);
          }
          return v;
        },
        setItem: (k, v) => storage.setItem(k, v),
        removeItem: (k) => storage.removeItem(k)
      };
      return { storage, wrapped, arm: () => (armed = true) };
    };
    // Stamped: the snapshot is the read's, nothing is written, and the other writer's bytes stay (admission then sees the stamp moved).
    const stamped = racing(JSON.stringify({ v: 2, lines: [line], applied: [], stamp: "0f3a9c2e-0000-4000-8000-0000000000aa" }));
    const c1 = cart(stamped.wrapped);
    stamped.arm();
    expect(await c1.checkoutSnapshot(A)).toEqual({ lines: [{ contract: CONTRACT, itemId: "1", quantity: 2 }], stamp: "0f3a9c2e-0000-4000-8000-0000000000aa" });
    expect(stamped.storage.getItem(key)).toBe(broken);
    // Unstamped, under a lock across tabs: storage no longer holds what was read, so it isn't stamped over, and nothing is bought.
    const older = racing(JSON.stringify({ v: 2, lines: [line], applied: [] }));
    const c2 = cart(older.wrapped, { crossTab: true });
    older.arm();
    expect(await c2.checkoutSnapshot(A)).toBe("unsaved");
    expect(older.storage.getItem(key)).toBe(broken);
  });

  it("writes no stamp on an older cart without a lock across tabs: nothing is bought, as this browser can't keep it to one window", async () => {
    const line = { contract: CONTRACT, itemId: "1", quantity: 2, name: "Item 1", rarity: "epic", creator: A, credits: 10, available: null, addedAt: 1 };
    const storage = memory();
    const raw = JSON.stringify({ v: 2, lines: [line], applied: [] });
    storage.setItem(key, raw);
    const writes: string[] = [];
    const counted: CartStorage = { getItem: (k) => storage.getItem(k), setItem: (k, v) => (writes.push(k), storage.setItem(k, v)), removeItem: (k) => storage.removeItem(k) };
    expect(await cart(counted).checkoutSnapshot(A)).toBe("oneWindow");
    expect(writes).toEqual([]);
    expect(storage.getItem(key)).toBe(raw);
    // The same cart under a lock across tabs is stamped.
    expect(await cart(counted, { crossTab: true }).checkoutSnapshot(A)).toEqual({ lines: [{ contract: CONTRACT, itemId: "1", quantity: 2 }], stamp: expect.any(String) });
  });

  it("refuses an empty cart: there is nothing to buy", async () => {
    const c = cart(memory());
    expect(await c.checkoutSnapshot(A)).toBe("unsaved");
    // a record that reads whole and holds no line: empty, not unreadable
    const storage = memory();
    storage.setItem(key, JSON.stringify({ v: 2, lines: [], applied: [] }));
    expect(await cart(storage).checkoutSnapshot(A)).toBe("unsaved");
  });
});
