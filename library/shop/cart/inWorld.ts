// The in-world Shop's cart model (the design's Cart flow): what the buyer added with ADD TO CART and how many of
// each, in this browser. It is its own, apart from the web Shop's cart (another design, another store).
// Each line keeps what identifies the item and a snapshot to draw it with (its name, art and the card's
// price when it was added), never a price authority: CHECKOUT sends only the items and how many of each,
// and the shell reads the terms itself (shell/shop/purchase).
//
// Kept per account in localStorage (a signed-out cart under its own key, taken into the account's once
// one signs in, as a transfer with an id of its own that the account records: taken once, however often
// it is tried again or whichever tab takes it; see `adopt`).
//
// What a purchase from the cart bought leaves the cart of the account that bought it (whichever is active
// now): as many of each item as it bought, once per operation, however often its success is heard (an
// event, the shell's status after a reload). The cart and the operations already taken out of it are one
// record per account, written whole in one go: a write that sticks keeps both, one that doesn't keeps
// neither, so a replay after a reload takes the purchase out exactly once either way.
//
// Every change, in every tab, is one read-change-write of the record under one Web Lock (`mutate`): read as
// storage holds it then, so no tab writes over another tab's change. A change storage doesn't take (full,
// blocked) stays this page's, replayed on whatever storage holds next and written with the next change it
// takes; it is never written back as a stale whole. Another tab's write is shown as it lands (the
// `storage` event). The scope: Web Locks order the writes of the origin's tabs; how localStorage itself is
// shared between them is the browser's (the HTML standard leaves it undefined across agent clusters).
// Without Web Locks, only this page's own changes go one at a time.
//
// A part of a checkout paid with Credits and MANA together (the shell's cart split) leaves the cart through a receipt
// instead (`applyReceipt`): what it bought is taken out once, on a durable marker of its own, kept under a key apart from
// the cart's record (which an older page rewrites with only the fields it knows), so no delivery of it, however late,
// from whichever tab, takes it out twice. See `applyReceipt`.
//
// Every write of the record by this page carries a fresh `stamp` (a random id): the cart's revision. CHECKOUT sends the stamp of
// the record as storage holds it (`checkoutSnapshot`, never with a change of this page's still waiting), and the shell buys only
// while the cart is still at that stamp (`readCartStamp`), so a confirmation never outlives the cart it was read from. An older
// page rewrites the record without one: the stamp is gone, and never comes back the same.
//
// Its host passes in storage, the storage events of other tabs, the lock and ids (`InWorldCartHost`).

import type { CartStorage } from "./storage";
import { creditsAt } from "../discovery/lib/sale";
import { cardPrice } from "../discovery/cardPrice";
import type { CatalogItem } from "../discovery/lib/catalogItem";
import { isPolygon } from "../model/chain";
import { SIGNED_OUT } from "../model/settlement";
import { ADDRESS, CART_STAMP, MAX_PURCHASE_UNITS, sameItem, UINT, unitsOf, type ShopLine } from "./lines";

export interface InWorldCartLine {
  /** Lowercase. */
  contract: string;
  itemId: string;
  quantity: number;
  name: string;
  thumbnail?: string;
  rarity: string;
  /** 'emote', or the wearable's category. */
  category?: string;
  /** The creator's address. */
  creator: string;
  /** The card's whole credits per unit when it was added: shown, never charged. */
  credits: number;
  /** What was left of its supply then (null: unknown). */
  available: number | null;
  addedAt: number;
}

/** What ADD TO CART takes of an item. */
export type InWorldCartInput = Omit<InWorldCartLine, "quantity" | "addedAt">;

export type { CartStorage } from "./storage";

const KEY_PREFIX = "dcl-inworld-shop:cart:v2:";
const RECORD_VERSION = 2;
/** Operations remembered as taken out of the cart (newest kept). */
const MAX_APPLIED = 100;
const OPERATION_ID = /^[0-9a-f-]{8,64}$/;
/** A record's stamp: a random id. */
const GUEST = "guest";

/** Where a buyer's receipts are kept: apart from the cart's record, which no older page writes over. */
const RECEIPTS_PREFIX = "dcl-inworld-shop:cart-receipts:v1:";
const RECEIPTS_VERSION = 1;
/** How long after a part was bought its receipt may take its quantities out of the cart on its own (7 days). */
export const RECEIPT_AUTO_MS = 7 * 24 * 60 * 60 * 1000;
/** How long a part's marker is kept: twice as long as any delivery the cart acts on on its own. */
export const RECEIPT_KEEP_MS = 2 * RECEIPT_AUTO_MS;

/**
 * Where a part's taking-out stands: `started` (it may have been taken out: written before the cart is), `applied` (it was:
 * written once the cart's write stuck), `resolved` (the buyer settled it by hand, from the cart, without the cart taking
 * anything out for it).
 */
export type CartReceiptState = "started" | "applied" | "resolved";

interface ReceiptMarker {
  state: CartReceiptState;
  items: ShopLine[];
  /** When the shell recorded the part bought. */
  boughtAt: number;
  /** When this marker was written. */
  at: number;
}

/**
 * A buyer's receipts: one marker per part, and the cutoff below which a part's marker may be gone: never lowered, kept even
 * when no marker is left, so a part pruned stays past its window whatever the clock says later.
 */
interface ReceiptsRecord {
  cutoff: number;
  markers: Readonly<Record<string, ReceiptMarker>>;
}

/** A part of a mixed checkout, as the shell delivers it once bought (its `cartReceipt`). */
export interface CartReceipt {
  buyer: string;
  operation: string;
  items: readonly ShopLine[];
  boughtAt: number;
  /** The shell still lets it take its quantities out on its own (within its window). */
  auto: boolean;
}

/**
 * What a receipt came to: `applied` (taken out now, and marked), `already` (marked taken out before), `resolved` (settled by
 * the buyer by hand): the shell is told each of these. `reconcile`: it can't be taken out on its own (past its window, or a
 * start whose outcome nothing proves), and the buyer checks the cart. `unread`: storage couldn't be read for real, and
 * nothing was done. `unkept`: a write didn't stick; nothing is told, and a later delivery tries again. `deferred`: this page
 * has no lock across the origin's tabs (Web Locks), so nothing is done here; another page, or a later one, takes it.
 * `changed` (settling by hand): the cart storage holds isn't what the buyer confirmed, or a change of theirs is still
 * waiting for storage, so it stays open. `superseded`: the caller no longer wants it taken (the shell acknowledged the part
 * meanwhile), found so holding the lock before anything was written; nothing was done.
 */
export type ReceiptOutcome = "applied" | "already" | "resolved" | "reconcile" | "unread" | "unkept" | "deferred" | "changed" | "superseded";

/** What a quantity change made from a part's reconciliation came to (InWorldCart.reconcileEdit). */
export type ReconcileEdit = "edited" | "applied" | "resolved" | "unread" | "unkept" | "deferred" | "superseded";

/** What every receipt action may be asked again holding the lock: whether its caller still wants it (see `superseded`). */
export interface ReceiptOptions {
  stillWanted?: () => boolean;
}

/**
 * Where settling a part by hand can start from: `ready` (marked started, or started already with nothing proving it was
 * taken out: the buyer may change the cart), `applied` or `resolved` (it is settled already: the row is stale), or nothing
 * done: `unread`, `unkept`, `deferred` (see ReceiptOutcome).
 */
export type ReconcileStart = "ready" | "applied" | "resolved" | "unread" | "unkept" | "deferred" | "superseded";

const keyOf = (account: string | null): string => KEY_PREFIX + (account ?? GUEST);
/** An address as this page keeps them: lowercase. */
const isAddress = (s: string): boolean => ADDRESS.test(s) && s === s.toLowerCase();
/** How many units the cart holds. */
export const cartUnits = unitsOf;

function isLine(v: unknown): v is InWorldCartLine {
  if (v == null || typeof v !== "object" || Array.isArray(v)) return false;
  const l = v as Record<string, unknown>;
  return (
    typeof l.contract === "string" &&
    isAddress(l.contract) &&
    typeof l.itemId === "string" &&
    UINT.test(l.itemId) &&
    typeof l.quantity === "number" &&
    Number.isSafeInteger(l.quantity) &&
    l.quantity >= 1 &&
    l.quantity <= MAX_PURCHASE_UNITS &&
    typeof l.name === "string" &&
    (l.thumbnail === undefined || typeof l.thumbnail === "string") &&
    typeof l.rarity === "string" &&
    (l.category === undefined || typeof l.category === "string") &&
    typeof l.creator === "string" &&
    typeof l.credits === "number" &&
    Number.isFinite(l.credits) &&
    (l.available === null || (typeof l.available === "number" && Number.isSafeInteger(l.available))) &&
    typeof l.addedAt === "number"
  );
}

/** Units of an item a signed-out cart's transfer moved into an account's. */
interface Taken {
  contract: string;
  itemId: string;
  units: number;
}

/**
 * An account's cart: its lines, the operations whose purchase already left it, and the signed-out carts'
 * transfers it already took (by the transfer's id, with what it took). A signed-out cart carries its
 * transfer under way, its id and the account it goes to, written before that account takes it: tried
 * again, from whichever login, it is settled against that account, so it is taken once and by it alone.
 */
interface CartRecord {
  lines: readonly InWorldCartLine[];
  applied: readonly string[];
  adopted: readonly { id: string; taken: readonly Taken[] }[];
  transfer?: { id: string; to: string };
  /** On a signed-out cart: what an account's cap left over from taking it, already offered to that account. */
  held?: string;
  /** The record's revision: fresh with every write of this page's (none: last written by an older page). */
  stamp?: string;
}
const EMPTY: CartRecord = { lines: [], applied: [], adopted: [] };
/** Transfers remembered as taken (newest kept). */
const MAX_ADOPTED = 20;
const isTaken = (t: unknown): t is Taken =>
  t != null &&
  typeof t === "object" &&
  typeof (t as Taken).contract === "string" &&
  isAddress((t as Taken).contract) &&
  typeof (t as Taken).itemId === "string" &&
  UINT.test((t as Taken).itemId) &&
  Number.isSafeInteger((t as Taken).units) &&
  (t as Taken).units > 0;

/**
 * A stored record in the shape this page writes, its lines each item once and within the cap; or null. Read for display, what
 * can't be read of it (a malformed line, say) is left out. `strict`, for paying: null instead, wherever that read would leave
 * anything out, so nothing is bought from, or written back over, a record read only in part.
 */
function parseRecord(raw: string, strict = false): CartRecord | null {
  const v = JSON.parse(raw) as unknown;
  if (v == null || typeof v !== "object" || Array.isArray(v)) return null;
  const r = v as Record<string, unknown>;
  if (r.v !== RECORD_VERSION || !Array.isArray(r.lines) || !Array.isArray(r.applied)) return null;
  const lines: InWorldCartLine[] = [];
  for (const line of r.lines as unknown[]) {
    if (isLine(line) && !lines.some((k) => sameItem(k, line)) && cartUnits(lines) + line.quantity <= MAX_PURCHASE_UNITS)
      lines.push(line);
    else if (strict) return null;
  }
  const isApplied = (id: unknown): id is string => typeof id === "string" && OPERATION_ID.test(id);
  // Strict: one past its cap is refused too, never cut down to it, so reading to pay never drops the oldest.
  if (strict && (r.applied.length > MAX_APPLIED || !r.applied.every(isApplied))) return null;
  const applied = r.applied.filter(isApplied).slice(-MAX_APPLIED);
  const isAdopted = (a: unknown): a is { id: string; taken: Taken[] } =>
    a != null &&
    typeof a === "object" &&
    typeof (a as { id?: unknown }).id === "string" &&
    OPERATION_ID.test((a as { id: string }).id) &&
    Array.isArray((a as { taken?: unknown }).taken) &&
    (a as { taken: unknown[] }).taken.every(isTaken);
  const listed = r.adopted === undefined ? [] : Array.isArray(r.adopted) ? (r.adopted as unknown[]) : null;
  if (strict && (listed === null || listed.length > MAX_ADOPTED || !listed.every(isAdopted))) return null;
  const adopted = (listed ?? []).filter(isAdopted).slice(-MAX_ADOPTED);
  const t = r.transfer as Record<string, unknown> | undefined;
  const transfer =
    t != null &&
    typeof t === "object" &&
    typeof t.id === "string" &&
    OPERATION_ID.test(t.id) &&
    typeof t.to === "string" &&
    isAddress(t.to)
      ? { id: t.id, to: t.to }
      : undefined;
  const held = typeof r.held === "string" && isAddress(r.held) ? r.held : undefined;
  const stamp = typeof r.stamp === "string" && CART_STAMP.test(r.stamp) ? r.stamp : undefined;
  if (strict && ((r.transfer !== undefined && !transfer) || (r.held !== undefined && !held) || (r.stamp !== undefined && !stamp))) return null;
  return { lines, applied, adopted, ...(transfer ? { transfer } : {}), ...(held ? { held } : {}), ...(stamp ? { stamp } : {}) };
}

/** The most of one line a cart may hold: what is left of it, within the purchase's cap. */
function capFor(line: Pick<InWorldCartLine, "available">, others: number): number {
  return Math.max(0, Math.min(line.available ?? MAX_PURCHASE_UNITS, MAX_PURCHASE_UNITS - others));
}

export interface InWorldCart {
  /** The active account's lines (lowercase account; null signed out). */
  getSnapshot(): readonly InWorldCartLine[];
  subscribe(listener: () => void): () => void;
  scopeTo(account: string | null): void;
  /** One more of the item (a new line, or one more of its line). False when the cart can't take it. */
  add(input: InWorldCartInput): Promise<boolean>;
  setQuantity(item: { contract: string; itemId: string }, quantity: number): Promise<void>;
  remove(item: { contract: string; itemId: string }): Promise<boolean>;
  /**
   * What `operation`, a purchase from the cart by `buyer`, bought leaves that account's cart: as many of
   * each item as it bought. Once per operation; a repeat changes nothing.
   */
  applyPurchase(buyer: string, operation: string, items: readonly ShopLine[]): Promise<void>;
  /** Whether one more unit of the item fits, against `item.available` (the stock as the caller reads it now). */
  canAdd(item: Pick<InWorldCartLine, "contract" | "itemId" | "available">): boolean;
  /**
   * A mixed checkout's part leaves the buyer's cart once (see ReceiptOutcome), under the cart's lock, every read of storage
   * a real one: its marker is read; with none, and still within its window and above the cutoff, `started` is written, then
   * its quantities and its id leave the cart in one write that is never kept to replay later (refused, it is dropped and so
   * is the marker), then `applied` is written. A marker already `started` is a write this page can't prove: the cart's own
   * record holding its id proves it was taken out; nothing proves it wasn't, and then the buyer checks the cart.
   */
  applyReceipt(receipt: CartReceipt, opts?: ReceiptOptions): Promise<ReceiptOutcome>;
  /**
   * A change of one of a part's items from its reconciliation, made under the lock against the cart as storage holds it now:
   * the item set to `quantity` (none: it goes). Only while the part is open (`started`); a read storage refuses writes
   * nothing, and a write it refuses is dropped, never replayed later, so the row stays open to try again (ReconcileEdit).
   */
  reconcileEdit(receipt: CartReceipt, item: { contract: string; itemId: string }, quantity: number, opts?: ReceiptOptions): Promise<ReconcileEdit>;
  /**
   * Before the buyer changes the cart to settle a part by hand: `started` written (and read back) where there is no
   * marker, so a delivery of the part meanwhile, however it is timed, takes nothing out (ReconcileStart).
   */
  beginReconcile(receipt: CartReceipt, opts?: ReceiptOptions): Promise<ReconcileStart>;
  /**
   * The buyer settled a part by hand, confirming the cart holds `confirmed` of its items: `resolved` written only once storage
   * itself holds exactly those quantities, with no change of this page's still waiting (else `changed`), so nothing of it is
   * ever taken out on its own afterwards (see ReceiptOutcome).
   */
  resolveReceipt(receipt: CartReceipt, confirmed: readonly ShopLine[], opts?: ReceiptOptions): Promise<ReceiptOutcome>;
  /** Whether this page's cart lock holds across the origin's tabs: receipts are taken only then. */
  crossTab(): boolean;
  /**
   * What CHECKOUT buys from `account`'s cart: its lines and stamp exactly as storage holds them, read under the lock. `unsaved`
   * while a change of this page's isn't written yet, or when the cart is empty or can't be stamped; `unreadable` when what
   * storage holds doesn't read whole (a malformed line, say), which only a change of the cart rewrites. Nothing is bought
   * then. A record an older page wrote last (no stamp) is written again, whole, with one first, but only under the cart's
   * lock across tabs; without it nothing is written and it is `oneWindow`, as this browser can't keep the purchase to one
   * window.
   */
  checkoutSnapshot(account: string): Promise<CheckoutSnapshot | "unsaved" | "unreadable" | "oneWindow">;
}

/** The cart CHECKOUT buys: its lines and the stamp of the record they were read from. */
export interface CheckoutSnapshot {
  lines: ShopLine[];
  stamp: string;
}

/** Calls back with the storage key another tab wrote (null: it cleared storage); returns the unsubscribe. */
export type StorageWatch = (onChange: (key: string | null) => void) => () => void;

/** Runs `fn` holding the cart's lock, which every tab's cart writes take; resolves with what it returns. */
export type CartLock = <T>(fn: () => T) => Promise<T>;

/**
 * One page's lock: its own writes go one at a time. A host with Web Locks takes the origin's instead,
 * with `CART_LOCK` as the lock's name.
 */
export function localCartLock(): CartLock {
  let chain: Promise<unknown> = Promise.resolve();
  return (fn) => {
    const run = chain.then(fn);
    chain = run.catch(() => {});
    return run;
  };
}

/** The Web Lock every tab's cart writes take. */
export const CART_LOCK = "dcl-inworld-shop:cart";

/** What the cart takes from its host: storage, another tab's writes, the lock, ids and the clock. */
export interface InWorldCartHost {
  storage: () => CartStorage | null;
  watch: StorageWatch;
  lock: CartLock;
  newId: () => string;
  now?: () => number;
  /** Whether `lock` holds across the origin's tabs right now (Web Locks). Absent: it doesn't, and receipts wait. */
  crossTab?: () => boolean;
}

export function createInWorldCart(host: InWorldCartHost): InWorldCart {
  const storage = host.storage;
  const newId = host.newId;
  const now = host.now ?? Date.now;
  const lock = host.lock;
  const crossTab = host.crossTab ?? (() => false);
  const listeners = new Set<() => void>();
  let account: string | null = null;
  /** The active account's record; its lines are the snapshot. */
  let current: CartRecord = EMPTY;
  type Change = (record: CartRecord) => CartRecord | null;
  /** What storage last gave for each record (its text and the record parsed from it). */
  const stored = new Map<string, { raw: string | null; record: CartRecord }>();
  /** This page's changes to a record that storage didn't take yet, replayed on what storage holds. */
  const pending = new Map<string, Change[]>();
  /** The last view of each record: what storage held, with the very list of pending changes put on it. */
  const views = new Map<string, { base: CartRecord; changes: readonly Change[]; record: CartRecord }>();

  /** The record as storage holds it now; what it last gave when it can't be read. */
  const fromStorage = (key: string): CartRecord => {
    let raw: string | null;
    try {
      const s = storage();
      if (!s) return stored.get(key)?.record ?? EMPTY;
      raw = s.getItem(key);
    } catch {
      return stored.get(key)?.record ?? EMPTY;
    }
    const last = stored.get(key);
    if (last && last.raw === raw) return last.record;
    let record = EMPTY;
    try {
      record = raw == null ? EMPTY : (parseRecord(raw) ?? EMPTY);
    } catch {
      // Not this page's shape: an empty cart.
    }
    stored.set(key, { raw, record });
    return record;
  };
  /**
   * `who`'s record as this page sees it: what storage holds now (whichever tab wrote it), with this page's
   * changes that storage didn't take yet replayed on it. The same object while neither changes.
   */
  const read = (who: string | null): CartRecord => {
    const key = keyOf(who);
    const base = fromStorage(key);
    const changes = pending.get(key);
    if (!changes || changes.length === 0) return base;
    // The same base and the same list (each change makes a new one), or it is put together again.
    const view = views.get(key);
    if (view && view.base === base && view.changes === changes) return view.record;
    const record = changes.reduce((r, change) => change(r) ?? r, base);
    views.set(key, { base, changes, record });
    return record;
  };
  /** Writes the whole record in one go; false when storage didn't take it. */
  const persist = (key: string, next: CartRecord): boolean => {
    try {
      const s = storage();
      if (!s) return false;
      if (next.lines.length === 0 && next.applied.length === 0 && next.adopted.length === 0) {
        s.removeItem(key);
        stored.set(key, { raw: null, record: EMPTY });
      } else {
        // A fresh stamp with every write: a confirmation read from the record before it no longer matches it.
        const stamp = newId();
        const raw = JSON.stringify({
          v: RECORD_VERSION,
          lines: next.lines,
          applied: next.applied,
          adopted: next.adopted,
          ...(next.transfer ? { transfer: next.transfer } : {}),
          ...(next.held ? { held: next.held } : {}),
          stamp,
        });
        s.setItem(key, raw);
        stored.set(key, { raw, record: { ...next, stamp } });
      }
      return true;
    } catch {
      return false;
    }
  };
  /**
   * `next`, derived from `who`'s record as it stands (its pending changes on it), written whole; storage
   * taking it takes the pending changes with it. False when storage didn't.
   */
  const commitRecord = (who: string | null, next: CartRecord): boolean => {
    const key = keyOf(who);
    views.delete(key);
    if (!persist(key, next)) return false;
    pending.delete(key);
    return true;
  };
  /**
   * One change applied to `who`'s record as it stands (call it holding the lock): written whole if storage
   * takes it, which takes this page's pending changes with it; otherwise kept to replay on whatever
   * storage holds next, never written over another tab's record as a stale whole.
   */
  const apply = (who: string | null, change: Change): boolean => {
    const next = change(read(who));
    if (!next) return false;
    if (!commitRecord(who, next)) pending.set(keyOf(who), [...(pending.get(keyOf(who)) ?? []), change]);
    return true;
  };

  /** Accounts whose sign-in transfer a refused write cut short: tried again after this account's next write. */
  const unfinished = new Set<string>();

  /**
   * The signed-out cart moved into `who`'s (call it holding the lock), as a transfer taken once and by one
   * account: the transfer (its id, and `who` as where it goes) is written on the signed-out cart first;
   * the account's cart takes its units within the cap and records the transfer, in one write; then the
   * signed-out cart lets go of the units taken. What didn't fit stays in the signed-out cart, held as
   * already offered to `who`, so it doesn't flow back into that cart as the buyer changes it; it is free
   * again for another account, or once the signed-out cart is changed. A transfer under way to another
   * account is settled against that one first: let go of if it took it, free for `who` if it never did. A
   * step storage refuses ends it and marks it unfinished, to be tried again after this account's next
   * write that lands (or the next sign-in); nothing of it waits in `pending`, so it is never added twice.
   */
  const adopt = (who: string): void => {
    unfinished.delete(who);
    const refused = (): void => void unfinished.add(who);
    /** The signed-out cart less what a transfer took, with no transfer under way; false when refused. */
    const letGo = (guest: CartRecord, taken: readonly Taken[], held?: string): boolean => {
      const lines = guest.lines.flatMap((l) => {
        const units = taken.find((t) => sameItem(t, l))?.units ?? 0;
        return l.quantity > units ? [{ ...l, quantity: l.quantity - units }] : [];
      });
      return commitRecord(null, {
        lines,
        applied: guest.applied,
        adopted: [],
        ...(held && lines.length > 0 ? { held } : {}),
      });
    };
    // A transfer found taken is let go of first; then what is left (added since, or that didn't fit) can go.
    for (let round = 0; round < 3; round++) {
      const guest = read(null);
      if (guest.lines.length === 0) return;
      let transfer = guest.transfer;
      // What is left over was already offered to this account, and didn't fit.
      if (!transfer && guest.held === who) return;
      if (transfer && transfer.to !== who) {
        const theirs = read(transfer.to).adopted.find((a) => a.id === transfer!.id);
        if (theirs) {
          if (!letGo(guest, theirs.taken, transfer.to)) return refused();
          continue;
        }
        // That account never took it: it is free to go to this one, as a transfer of its own.
        transfer = undefined;
      }
      if (!transfer) {
        transfer = { id: newId(), to: who };
        if (!commitRecord(null, { ...guest, transfer, held: undefined })) return refused();
      }
      const mine = read(who);
      const done = mine.adopted.find((a) => a.id === transfer!.id);
      if (done) {
        if (!letGo(guest, done.taken, who)) return refused();
        continue;
      }
      const merged = [...mine.lines];
      const took: Taken[] = [];
      for (const g of guest.lines) {
        const at = merged.findIndex((l) => sameItem(l, g));
        const prev = at >= 0 ? merged[at] : undefined;
        const had = prev?.quantity ?? 0;
        // The merged line keeps the larger stock it knows of, so its own cap never cuts what it now holds.
        const available =
          prev === undefined
            ? g.available
            : prev.available == null || g.available == null
              ? null
              : Math.max(prev.available, g.available);
        const quantity = Math.max(had, Math.min(had + g.quantity, capFor({ available }, cartUnits(merged) - had)));
        if (quantity === had) continue;
        took.push({ contract: g.contract, itemId: g.itemId, units: quantity - had });
        if (prev !== undefined) merged[at] = { ...prev, quantity, available };
        else merged.push({ ...g, quantity });
      }
      // Nothing fits: the signed-out cart waits, held as offered to this account.
      if (took.length === 0) {
        if (!letGo(guest, [], who)) refused();
        return;
      }
      if (
        !commitRecord(who, {
          ...mine,
          lines: merged,
          adopted: [...mine.adopted, { id: transfer.id, taken: took }].slice(-MAX_ADOPTED),
        })
      )
        return refused();
      // Freshly taken: let go of it; what is left didn't fit, and is held.
      if (!letGo(guest, took, who)) refused();
      return;
    }
  };

  const notify = (): void => listeners.forEach((l) => l());
  /** The active account's record as it stands now, shown. */
  const refresh = (): void => {
    const next = read(account);
    if (next === current) return;
    current = next;
    notify();
  };

  /**
   * One change to `who`'s record, whole, under the cart's lock: read as every tab's last write left it
   * (with this page's untaken changes on it), changed, and written before the lock goes, so no tab's
   * change is written over by another's. `change` answers null to leave the record as it is.
   */
  const mutate = (who: string | null, change: Change): Promise<boolean> =>
    lock(() => {
      // A change to the signed-out cart is the buyer's own: what it holds is free to go again.
      const changed = apply(who, who === null ? (r) => withoutHeld(change(r)) : change);
      // A sign-in's transfer that storage cut short is tried again once this account's cart is written.
      if (who !== null && who === account && unfinished.has(who) && !pending.has(keyOf(who))) adopt(who);
      if (who === account) refresh();
      return changed;
    });

  /** A record as changed, free of what it held for an account (or null, unchanged). */
  const withoutHeld = (record: CartRecord | null): CartRecord | null => {
    if (!record?.held) return record;
    const { held: _held, ...rest } = record;
    return rest;
  };

  /** Lines with a line's quantity set, within its cap, or null when that changes nothing. */
  const withQuantity = (
    record: CartRecord,
    item: { contract: string; itemId: string },
    quantity: number,
  ): CartRecord | null => {
    const at = record.lines.findIndex((l) => sameItem(l, item));
    const line = at >= 0 ? record.lines[at] : undefined;
    if (line === undefined) return null;
    const q = Math.min(Math.max(1, Math.floor(quantity)), capFor(line, cartUnits(record.lines) - line.quantity));
    if (q < 1 || q === line.quantity) return null;
    const lines = [...record.lines];
    lines[at] = { ...line, quantity: q };
    return { ...record, lines };
  };

  current = read(null);

  // Another tab wrote: the active account's record is shown again as it stands (with this page's untaken
  // changes on it); any other is read when next needed.
  host.watch((key) => {
    if (key !== null && !key.startsWith(KEY_PREFIX)) return;
    if (key === null || key === keyOf(account)) refresh();
  });

  // ---- Receipts of a mixed checkout's parts (see InWorldCart.applyReceipt) ----

  const receiptsKey = (buyer: string): string => RECEIPTS_PREFIX + buyer;
  /** What storage holds under `key`, read for real: never a copy this page kept. Throws when it can't be read. */
  const readStored = (key: string): string | null => {
    const s = storage();
    if (!s) throw new Error("No storage to read the cart from");
    return s.getItem(key);
  };
  /** A receipts record as stored (none: empty), or null when what is stored isn't one. */
  const parseReceipts = (raw: string | null): ReceiptsRecord | null => {
    if (raw === null) return { cutoff: 0, markers: {} };
    const v = JSON.parse(raw) as unknown;
    if (v == null || typeof v !== "object" || Array.isArray(v)) return null;
    const r = v as Record<string, unknown>;
    if (r.v !== RECEIPTS_VERSION || typeof r.cutoff !== "number" || !Number.isFinite(r.cutoff)) return null;
    if (r.markers == null || typeof r.markers !== "object" || Array.isArray(r.markers)) return null;
    const markers: Record<string, ReceiptMarker> = {};
    for (const [op, m] of Object.entries(r.markers as Record<string, unknown>)) {
      const mk = m as Partial<ReceiptMarker> | null;
      if (
        !OPERATION_ID.test(op) ||
        mk == null ||
        (mk.state !== "started" && mk.state !== "applied" && mk.state !== "resolved") ||
        typeof mk.boughtAt !== "number" ||
        typeof mk.at !== "number" ||
        !Array.isArray(mk.items)
      )
        return null;
      markers[op] = { state: mk.state, items: mk.items as ShopLine[], boughtAt: mk.boughtAt, at: mk.at };
    }
    return { cutoff: r.cutoff, markers };
  };
  /** The record read for real; null when it can't be read or isn't one (nothing is then done). */
  const receiptsOf = (buyer: string): ReceiptsRecord | null => {
    try {
      return parseReceipts(readStored(receiptsKey(buyer)));
    } catch {
      return null;
    }
  };
  /**
   * `record` with `op`'s marker set (or removed, `marker` null), and pruned: the cutoff raised to `now - RECEIPT_KEEP_MS`,
   * never lowered, and every marker bought at or below it gone. Written whole and read back; false unless it stuck.
   */
  const writeReceipts = (buyer: string, record: ReceiptsRecord, op: string, marker: ReceiptMarker | null): boolean => {
    const cutoff = Math.max(record.cutoff, now() - RECEIPT_KEEP_MS);
    const markers: Record<string, ReceiptMarker> = {};
    for (const [id, m] of Object.entries(record.markers)) if (id !== op && m.boughtAt > cutoff) markers[id] = m;
    if (marker) markers[op] = marker;
    const raw = JSON.stringify({ v: RECEIPTS_VERSION, cutoff, markers });
    try {
      const s = storage();
      if (!s) return false;
      s.setItem(receiptsKey(buyer), raw);
      return s.getItem(receiptsKey(buyer)) === raw;
    } catch {
      return false;
    }
  };
  /** `buyer`'s cart record as storage holds it now, read for real (no copy this page kept); null when it can't be read or isn't one. */
  const storedRecord = (buyer: string): CartRecord | null => {
    const key = keyOf(buyer);
    try {
      const raw = readStored(key);
      const record = raw === null ? EMPTY : parseRecord(raw);
      if (record) stored.set(key, { raw, record });
      return record;
    } catch {
      return null;
    }
  };
  /** What storage holds for `buyer` now, read for real, with this page's changes it didn't take yet replayed on it. */
  const freshRecord = (buyer: string): CartRecord | null => {
    const base = storedRecord(buyer);
    const changes = base ? pending.get(keyOf(buyer)) : undefined;
    return base && changes?.length ? changes.reduce((r, change) => change(r) ?? r, base) : base;
  };
  /** Whether the cart's own record, read for real, holds `op` as taken out; null when it can't be read. */
  const storedApplied = (buyer: string, op: string): boolean | null => storedRecord(buyer)?.applied.includes(op) ?? null;
  /** `record` with what `op` bought taken out and `op` recorded, or null when it already is. */
  const takenOut = (record: CartRecord, op: string, items: readonly ShopLine[]): CartRecord | null =>
    record.applied.includes(op)
      ? null
      : {
          ...record,
          lines: record.lines.flatMap((l) => {
            const bought = items.reduce((n, i) => (sameItem(l, i) ? n + i.quantity : n), 0);
            if (bought === 0) return [l];
            return l.quantity > bought ? [{ ...l, quantity: l.quantity - bought }] : [];
          }),
          applied: [...record.applied, op].slice(-MAX_APPLIED),
        };
  const markerOf = (receipt: CartReceipt, state: CartReceiptState): ReceiptMarker => ({
    state,
    items: receipt.items.map((i) => ({ contract: i.contract.toLowerCase(), itemId: i.itemId, quantity: i.quantity })),
    boughtAt: receipt.boughtAt,
    at: now(),
  });

  /** A `started` marker found: the cart's own record proves it was taken out, or nothing proves anything. */
  const recover = (buyer: string, record: ReceiptsRecord, receipt: CartReceipt): ReceiptOutcome => {
    const applied = storedApplied(buyer, receipt.operation);
    if (applied === null) return "unread";
    if (!applied) return "reconcile";
    return writeReceipts(buyer, record, receipt.operation, markerOf(receipt, "applied")) ? "already" : "unkept";
  };

  const applyReceipt = (receipt: CartReceipt, opts: ReceiptOptions = {}): Promise<ReceiptOutcome> =>
    lock((): ReceiptOutcome => {
      if (!crossTab()) return "deferred";
      // Asked again holding the lock: an acknowledgement that came while it waited for it ends it before any write.
      if (opts.stillWanted?.() === false) return "superseded";
      const buyer = receipt.buyer.toLowerCase();
      const op = receipt.operation;
      if (!OPERATION_ID.test(op)) return "unread";
      const record = receiptsOf(buyer);
      if (!record) return "unread";
      const marker = record.markers[op];
      if (marker?.state === "applied") return "already";
      if (marker?.state === "resolved") return "resolved";
      if (marker?.state === "started") return recover(buyer, record, receipt);
      // Judged here, holding the lock, against the cutoff as stored: a delivery that waited for it across its window, or a
      // clock set back past a pruned marker, takes nothing out on its own.
      const t = now();
      if (!receipt.auto || receipt.boughtAt <= record.cutoff || t < receipt.boughtAt || t - receipt.boughtAt > RECEIPT_AUTO_MS) return "reconcile";
      // The cart as storage holds it now (another tab's last write), read for real before anything is written: unreadable,
      // nothing is written over it.
      const base = freshRecord(buyer);
      if (!base) return "unread";
      if (!writeReceipts(buyer, record, op, markerOf(receipt, "started"))) return "unkept";
      const started = receiptsOf(buyer);
      // Taken out of the cart with its id, in one write never kept to replay: refused, it is dropped, and so is the marker.
      const next = takenOut(base, op, receipt.items);
      if (next && !commitRecord(buyer, next)) {
        if (started) writeReceipts(buyer, started, op, null);
        return "unkept";
      }
      if (buyer === account) refresh();
      // The cart's own record must hold it now, as storage reads it, before it is marked taken out.
      if (storedApplied(buyer, op) !== true) return "unkept";
      return started && writeReceipts(buyer, started, op, markerOf(receipt, "applied")) ? "applied" : "unkept";
    });

  const beginReconcile = (receipt: CartReceipt, opts: ReceiptOptions = {}): Promise<ReconcileStart> =>
    lock((): ReconcileStart => {
      if (!crossTab()) return "deferred";
      if (opts.stillWanted?.() === false) return "superseded";
      const buyer = receipt.buyer.toLowerCase();
      const record = receiptsOf(buyer);
      if (!record) return "unread";
      const marker = record.markers[receipt.operation];
      if (marker?.state === "applied") return "applied";
      if (marker?.state === "resolved") return "resolved";
      if (marker?.state === "started") {
        // A start already there: the cart's own record may prove it was taken out, and then the row is stale.
        const applied = storedApplied(buyer, receipt.operation);
        if (applied === null) return "unread";
        if (!applied) return "ready";
        return writeReceipts(buyer, record, receipt.operation, markerOf(receipt, "applied")) ? "applied" : "unkept";
      }
      return writeReceipts(buyer, record, receipt.operation, markerOf(receipt, "started")) ? "ready" : "unkept";
    });

  const resolveReceipt = (receipt: CartReceipt, confirmed: readonly ShopLine[], opts: ReceiptOptions = {}): Promise<ReceiptOutcome> =>
    lock((): ReceiptOutcome => {
      if (!crossTab()) return "deferred";
      if (opts.stillWanted?.() === false) return "superseded";
      const buyer = receipt.buyer.toLowerCase();
      const record = receiptsOf(buyer);
      if (!record) return "unread";
      const marker = record.markers[receipt.operation];
      if (marker?.state === "applied") return "already";
      if (marker?.state === "resolved") return "resolved";
      // Taken out on its own after all (the cart's own record proves it): that is what it is, never a settling by hand.
      const applied = storedApplied(buyer, receipt.operation);
      if (applied === null) return "unread";
      if (applied) return writeReceipts(buyer, record, receipt.operation, markerOf(receipt, "applied")) ? "already" : "unkept";
      // What the buyer confirmed must be what storage holds: no change of theirs still waiting for it, and each of the
      // part's items at exactly the quantity they saw.
      if (pending.get(keyOf(buyer))?.length) return "changed";
      const held = storedRecord(buyer);
      if (!held) return "unread";
      const quantity = (lines: readonly { contract: string; itemId: string; quantity: number }[], item: ShopLine): number =>
        lines.find((l) => sameItem(l, { contract: item.contract.toLowerCase(), itemId: item.itemId }))?.quantity ?? 0;
      if (receipt.items.some((item) => quantity(held.lines, item) !== quantity(confirmed.map((c) => ({ ...c, contract: c.contract.toLowerCase() })), item))) return "changed";
      // Settled by hand is a change of the cart's too: written again with a fresh stamp first, so a confirmation read before it
      // no longer stands for it.
      if (!commitRecord(buyer, held)) return "unkept";
      return writeReceipts(buyer, record, receipt.operation, markerOf(receipt, "resolved")) ? "resolved" : "unkept";
    });

  const reconcileEdit = (receipt: CartReceipt, item: { contract: string; itemId: string }, quantity: number, opts: ReceiptOptions = {}): Promise<ReconcileEdit> =>
    lock((): ReconcileEdit => {
      if (!crossTab()) return "deferred";
      if (opts.stillWanted?.() === false) return "superseded";
      // A whole number of units, none to take the line out: anything else changes nothing.
      if (!Number.isSafeInteger(quantity) || quantity < 0) return "unkept";
      const buyer = receipt.buyer.toLowerCase();
      const target = { contract: item.contract.toLowerCase(), itemId: item.itemId };
      if (!receipt.items.some((i) => sameItem({ contract: i.contract.toLowerCase(), itemId: i.itemId }, target))) return "unkept";
      const record = receiptsOf(buyer);
      if (!record) return "unread";
      const marker = record.markers[receipt.operation];
      if (marker?.state === "applied") return "applied";
      if (marker?.state === "resolved") return "resolved";
      // Only a part whose reconciliation began (beginReconcile wrote `started`): nothing else may be changed from its row.
      if (marker?.state !== "started") return "unkept";
      // The cart as storage holds it now, read for real once: refused, nothing is written over another tab's change.
      const held = storedRecord(buyer);
      if (!held) return "unread";
      if (held.applied.includes(receipt.operation)) return writeReceipts(buyer, record, receipt.operation, markerOf(receipt, "applied")) ? "applied" : "unkept";
      const changes = pending.get(keyOf(buyer));
      const base = changes?.length ? changes.reduce((r, change) => change(r) ?? r, held) : held;
      const at = base.lines.findIndex((l) => sameItem(l, target));
      if (at < 0 && quantity > 0) return "unkept";
      const next: CartRecord =
        at < 0 ? base : quantity === 0 ? { ...base, lines: base.lines.filter((_, i) => i !== at) } : (withQuantity(base, target, quantity) ?? base);
      // Already as asked in what storage holds, with no change of this page's waiting: nothing to write. Otherwise this
      // page's waiting changes are written now (retired, even where another tab already wrote the same), or it isn't edited
      // (and they stay this page's, as they were).
      if (next === held && !changes?.length) return "edited";
      if (!commitRecord(buyer, next)) return "unkept";
      if (buyer === account) refresh();
      return "edited";
    });

  /**
   * What storage holds under `key`, by parseRecord's strict read: the record and its bytes when it reads whole; `missing`
   * (no cart); `partial` for bytes that don't (not JSON, not a record, or any line it can't take, every line included);
   * `blocked` when storage refused the read.
   */
  const strictRead = (key: string): { record: CartRecord; raw: string } | "missing" | "partial" | "blocked" => {
    let raw: string | null;
    try {
      raw = readStored(key);
    } catch {
      return "blocked";
    }
    if (raw === null) return "missing";
    let record: CartRecord | null;
    try {
      record = parseRecord(raw, true);
    } catch {
      return "partial";
    }
    return record ? { record, raw } : "partial";
  };
  const checkoutSnapshot = (who: string): Promise<CheckoutSnapshot | "unsaved" | "unreadable" | "oneWindow"> =>
    lock((): CheckoutSnapshot | "unsaved" | "unreadable" | "oneWindow" => {
      const buyer = who.toLowerCase();
      const key = keyOf(buyer);
      // A change of this page's that storage didn't take yet: what CHECKOUT shows isn't what the cart holds.
      if (pending.get(key)?.length) return "unsaved";
      // Read whole, or not bought: bytes the display read shows only in part, or not at all (a malformed line left out, every
      // line malformed, not JSON), are neither bought nor written back from that read, and keep what storage holds. Only a
      // change of the cart rewrites them. What is bought is exactly what that one strict read found, never a second read.
      const read = strictRead(key);
      if (read === "partial") return "unreadable";
      if (typeof read === "string") return "unsaved";
      let record = read.record;
      if (record.lines.length === 0) return "unsaved";
      // Last written by an older page: written again, whole (its taken-out and transfer history with it), with a stamp. Only
      // under the cart's lock across tabs: a page-local one can't keep another tab from writing between this read and that
      // write, whose change it would then lose. Even so, only if storage still holds what was read, and read back strictly.
      if (!record.stamp) {
        if (!crossTab()) return "oneWindow";
        try {
          if (readStored(key) !== read.raw) return "unsaved";
        } catch {
          return "unsaved";
        }
        if (!commitRecord(buyer, record)) return "unsaved";
        const again = strictRead(key);
        if (again === "partial") return "unreadable";
        if (typeof again === "string" || !again.record.stamp || again.record.lines.length === 0) return "unsaved";
        record = again.record;
      }
      return { lines: cartRequestLines(record.lines), stamp: record.stamp! };
    });

  const cart: InWorldCart = {
    checkoutSnapshot,
    applyReceipt,
    beginReconcile,
    resolveReceipt,
    reconcileEdit,
    crossTab,
    getSnapshot: () => current.lines,
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    scopeTo(next) {
      const who = next?.toLowerCase() ?? null;
      if (who === account) return;
      account = who;
      current = read(who);
      notify();
      if (who == null) return;
      // A signed-out cart is the account's once it signs in: its lines join, within the cap, under the lock.
      void lock(() => {
        adopt(who);
        if (account === who) refresh();
      });
    },
    canAdd(item) {
      const { lines } = read(account);
      const line = lines.find((l) => sameItem(l, item));
      const others = cartUnits(lines) - (line?.quantity ?? 0);
      return (line?.quantity ?? 0) + 1 <= capFor(item, others);
    },
    add(input) {
      const item = { ...input, contract: input.contract.toLowerCase() };
      return mutate(account, (record) => {
        const at = record.lines.findIndex((l) => sameItem(l, item));
        const prev = at >= 0 ? record.lines[at] : undefined;
        const others = cartUnits(record.lines) - (prev?.quantity ?? 0);
        if ((prev?.quantity ?? 0) + 1 > capFor(item, others)) return null;
        if (prev === undefined)
          return { ...record, lines: [...record.lines, { ...item, quantity: 1, addedAt: now() }] };
        const lines = [...record.lines];
        // The newer snapshot (its price and stock as the listing reads them now), one more of it.
        lines[at] = { ...prev, ...item, quantity: prev.quantity + 1 };
        return { ...record, lines };
      });
    },
    async setQuantity(item, quantity) {
      await mutate(account, (record) => withQuantity(record, item, quantity));
    },
    remove(item) {
      return mutate(account, (record) =>
        record.lines.some((l) => sameItem(l, item))
          ? { ...record, lines: record.lines.filter((l) => !sameItem(l, item)) }
          : null,
      );
    },
    async applyPurchase(buyer, operation, items) {
      // What it bought and that it was taken out, together: one record, one write, under the lock.
      await mutate(buyer.toLowerCase(), (record) =>
        record.applied.includes(operation)
          ? null
          : {
              ...record,
              lines: record.lines.flatMap((l) => {
                const bought = items.reduce((n, i) => (sameItem(l, i) ? n + i.quantity : n), 0);
                if (bought === 0) return [l];
                return l.quantity > bought ? [{ ...l, quantity: l.quantity - bought }] : [];
              }),
              applied: [...record.applied, operation].slice(-MAX_APPLIED),
            },
      );
    },
  };
  return cart;
}

/**
 * What ADD TO CART keeps of a listing: a primary sale in Credits only (anything else is bought on the web). Credits settle
 * on Polygon, so every line is a Polygon item: its line names it by contract and item ID, and the purchase reads it back
 * on Polygon only (an Ethereum item at the same address is another item, never this line's). Its Credits are what the
 * item costs at `now`: a creator's sale that has ended prices it at its price before the sale again (`creditsAt`).
 */
export function inWorldCartInputFor(item: CatalogItem, now: number = Date.now()): InWorldCartInput | null {
  const price = cardPrice(item, SIGNED_OUT);
  if (price.kind !== "credits" || !isPolygon(item.chainId) || item.itemId == null || !isAddress(item.contractAddress.toLowerCase())) return null;
  return {
    contract: item.contractAddress.toLowerCase(),
    itemId: String(item.itemId),
    name: item.name,
    thumbnail: item.thumbnail || undefined,
    rarity: item.rarity || "base",
    category: item.category === "emote" ? "emote" : (item.wearableCategory ?? item.category),
    creator: item.creator,
    credits: price.compareAt == null ? price.credits : creditsAt({ priceCredits: price.credits, compareAtCredits: price.compareAt, saleEndsAt: item.saleEndsAt }, now),
    available: item.available ?? null,
  };
}

/**
 * `account`'s cart as storage holds it, for a reader outside the cart (the shell, checking a confirmation still stands for it):
 * its stamp (null when an older page wrote it last) and lines; null when there is none; `unreadable` when what is stored can't
 * be read as one.
 */
export function readCartStamp(storage: Pick<CartStorage, "getItem">, account: string): { stamp: string | null; lines: ShopLine[] } | "unreadable" | null {
  let raw: string | null;
  try {
    raw = storage.getItem(keyOf(account.toLowerCase()));
  } catch {
    return "unreadable";
  }
  if (raw === null) return null;
  let record: CartRecord | null;
  try {
    // Read whole: a record read only in part says nothing a confirmation could stand on.
    record = parseRecord(raw, true);
  } catch {
    return "unreadable";
  }
  if (!record) return "unreadable";
  return { stamp: record.stamp ?? null, lines: cartRequestLines(record.lines) };
}

/** The lines as the purchase request names them. */
export function cartRequestLines(lines: readonly InWorldCartLine[]): ShopLine[] {
  return lines.map((l) => ({ contract: l.contract, itemId: l.itemId, quantity: l.quantity }));
}
