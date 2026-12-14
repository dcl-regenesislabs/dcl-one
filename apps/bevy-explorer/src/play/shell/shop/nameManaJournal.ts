// One shell checkout holds the buyer's mainnet MANA allowance to the NAME controller until its last
// wallet request resolves or the buyer explicitly releases the grant. A released request keeps its label held
// until it resolves; the buyer can separately allow buying that label on the web, recorded outside this journal.
import { nameManaCalls } from '@shop/names/mana'
import { landNetwork } from '@shop/land/contracts'
import { NAME_PRICE_IN_WEI, nameTokenIdOf } from '@shop/names/name'
import { CHAIN } from '@shop/model/chain'
import { ShellError } from '@explorer-core/lib/shellReply'
import { ADDRESS, NAME, SHOP_NAME_JOURNAL_DAMAGED, shopBusy, type ShopNameOperation } from '@dcl/one-ui/apps/shop/shopProtocol'
import { RefusedBeforeWallet } from '@dcl/one-ui/apps/shop/checkout/chain/wallet'
import { webLock } from '../webLock'

const network = landNetwork(CHAIN.ETHEREUM)
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/
export const TX_HASH = /^0x[0-9a-fA-F]{64}$/
export type NameStep = 'approve' | 'register'
type StepOutcome = 'pending' | 'confirmed' | 'reverted' | 'rejected'
export interface NameHandoff {
  id: string
  step: NameStep
  to: string
  data: string
  value: '0x0'
  hash: string | null
  /** A hash the wallet answered that another attempt already holds: kept for diagnosis, attributed to nothing. */
  ambiguous?: string
  dispatched: boolean
  outcome: StepOutcome
}
export interface OwnershipObservation {
  height: string
  blockHash: string
  owner: string | null
}
export type ExitBasis = 'hashless' | 'missing' | 'unfinalized'
export interface NameRecord {
  v: 2
  released?: { attempt: string; hash: string | null; basis: ExitBasis; at: number }
  ownership?: OwnershipObservation
  chain: 1
  method: 'mana'
  id: string
  buyer: string
  name: string
  label: string
  tokenId: string
  token: string
  spender: string
  registrar: string
  price: string
  createdAt: number
  handoffs: NameHandoff[]
  ended: boolean
}

export function nameState(op: NameRecord): ShopNameOperation['state'] {
  const last = op.handoffs.at(-1)
  if (last?.outcome === 'pending') return 'pending'
  if (last?.outcome === 'reverted') return 'failed'
  if (last?.outcome === 'rejected' || op.ended) return 'cancelled'
  if (last?.step === 'register' && last.outcome === 'confirmed') return 'succeeded'
  // A late approval never resumes a checkout the buyer ended: it ends it.
  return op.released ? 'cancelled' : 'reviewing'
}

/** `web`: the buyer allowed buying this ended checkout's NAME on the web while its request is still followed here. */
export function nameSnapshot(op: NameRecord, web = false): ShopNameOperation & { createdAt: number } {
  const hash = op.handoffs.find(step => step.step === 'register')?.hash
  const held = op.released && nameState(op) === 'pending' ? { hold: 'label' as const, ...(web ? { retry: 'web' as const } : {}) } : {}
  return { v: 1, buyer: op.buyer, operation: op.id, mode: 'live', name: op.name, items: [], state: nameState(op), ...held, createdAt: op.createdAt, ...(hash ? { txHash: hash } : {}) }
}

export function holdsName(op: NameRecord, label: string) {
  return ['reviewing', 'pending'].includes(nameState(op)) && (!op.released || op.label === label.toLowerCase())
}
export class InsufficientNameApproval extends Error {
  constructor() { super('Your previous approval is no longer enough. Cancel to start again.') }
}
export class NameSenderUnavailable extends Error {}
export class NameJournalError extends Error {}
const storageError = () => new NameJournalError('This browser couldn’t read or save your Ethereum NAME purchase.')
const damaged = () => new ShellError(SHOP_NAME_JOURNAL_DAMAGED, 'An Ethereum NAME checkout record is damaged.')
/** A settled step holds `hash`: it was attributed and used, and stays that step's. */
function consumes(rows: NameRecord[], hash: string) {
  return rows.some(row => row.handoffs.some(h => h.hash === hash && h.outcome !== 'pending'))
}
/** A pending attempt holding `hash`, bound or as its ambiguous answer. */
function claimsHash(op: NameRecord, hash: string) {
  const h = op.handoffs.at(-1)
  return !!h && h.outcome === 'pending' && (h.hash === hash || (h.hash === null && h.ambiguous === hash))
}
/** One claim on a hash: an operation and its attempt. */
export type HashClaim = { id: string; attempt: string }
function sameClaims(rows: NameRecord[], hash: string, expected: HashClaim[]) {
  const claiming = rows.filter(row => claimsHash(row, hash))
  return claiming.length === expected.length && expected.every(e => claiming.some(row => row.id === e.id && row.handoffs.at(-1)!.id === e.attempt))
}
function prefix(buyer: string): string {
  if (!ADDRESS.test(buyer) || buyer !== buyer.toLowerCase()) throw storageError()
  return `dcl:shop:name-mana:v1:1:${buyer}:${network.mana}:${network.nameController}:`
}
// Outside the journal's prefix, so no journal read or write ever sees it.
const webKey = (op: NameRecord) => `dcl:shop:name-mana-web:v1:1:${op.buyer}:${network.mana}:${network.nameController}:${op.id}`
function validate(op: NameRecord, buyer: string, id: string): void {
  if (op?.v !== 2 || op.method !== 'mana' || op.chain !== CHAIN.ETHEREUM || op.buyer !== buyer || !UUID.test(id) || op.id !== id ||
      typeof op.name !== 'string' || !NAME.test(op.name) || op.label !== op.name.toLowerCase() || op.tokenId !== nameTokenIdOf(op.name) ||
      op.token !== network.mana || op.spender !== network.nameController || op.registrar !== network.nameRegistrar || op.price !== NAME_PRICE_IN_WEI ||
      !Number.isSafeInteger(op.createdAt) || typeof op.ended !== 'boolean' || !Array.isArray(op.handoffs) || op.handoffs.length === 0 || op.handoffs.length > 2) throw storageError()
  const calls = nameManaCalls(CHAIN.ETHEREUM, op.name, buyer)
  for (const [i, h] of op.handoffs.entries()) {
    if (!h || typeof h.dispatched !== 'boolean' || typeof h.id !== 'string' || !UUID.test(h.id) || (h.step !== 'approve' && h.step !== 'register') ||
        h.to !== calls[h.step].to || h.data !== calls[h.step].data || h.value !== '0x0' ||
        (h.hash !== null && (typeof h.hash !== 'string' || !TX_HASH.test(h.hash))) ||
        (h.ambiguous !== undefined && (typeof h.ambiguous !== 'string' || !TX_HASH.test(h.ambiguous) || h.hash !== null)) ||
        !['pending', 'confirmed', 'rejected', 'reverted'].includes(h.outcome) ||
        ((h.outcome === 'confirmed' || h.outcome === 'reverted') && h.hash === null) ||
        (h.outcome === 'rejected' && h.hash !== null) ||
        (i === 1 && (h.step !== 'register' || op.handoffs[0].step !== 'approve' || op.handoffs[0].outcome !== 'confirmed' || h.id === op.handoffs[0].id))) throw storageError()
  }
  const last = op.handoffs.at(-1)!
  const release = op.released
  if (release !== undefined && (!release || op.ended || release.attempt !== last.id ||
      !Number.isSafeInteger(release.at) || (release.basis === 'hashless' ? release.hash !== null :
      !['missing', 'unfinalized'].includes(release.basis) || !last.hash || release.hash !== last.hash))) throw storageError()
  const owner = op.ownership
  if (owner !== undefined && (!release || !owner || typeof owner.height !== 'string' || !/^0x(0|[1-9a-f][0-9a-f]*)$/.test(owner.height) ||
      !TX_HASH.test(owner.blockHash) || (owner.owner !== null && (!ADDRESS.test(owner.owner) || owner.owner !== owner.owner.toLowerCase())))) throw storageError()
  if (op.ended && op.handoffs.some(h => h.step !== 'approve' || h.outcome !== 'confirmed')) throw storageError()
}

export function nameManaJournal(storage: () => Storage | null, locks: () => LockManager | null) {
  function list(buyer: string, bestEffort = false): NameRecord[] {
    const s = storage()
    if (!s) throw storageError()
    const base = prefix(buyer)
    const result: NameRecord[] = []
    for (let i = 0; i < s.length; i++) {
      const key = s.key(i)
      if (!key?.startsWith(base)) continue
      const raw = s.getItem(key)
      try {
        const record = JSON.parse(raw ?? 'null') as NameRecord
        validate(record, buyer, key.slice(base.length))
        result.push(record)
      } catch {
        if (!bestEffort) throw damaged()
      }
    }
    if (!bestEffort) {
      const active = result.filter(op => ['reviewing', 'pending'].includes(nameState(op)))
      if (active.filter(op => !op.released).length > 1 || new Set(active.map(op => op.label)).size !== active.length) throw damaged()
    }
    return result
  }
  function save(op: NameRecord) {
    validate(op, op.buyer, op.id)
    const s = storage()
    const key = prefix(op.buyer) + op.id
    const raw = JSON.stringify(op)
    try {
      s?.setItem(key, raw)
      if (s?.getItem(key) !== raw) throw storageError()
    } catch { throw storageError() }
  }
  // The sending tab can distinguish an unanswered prompt from an answer it still needs to save.
  const owned = new Set<string>()
  const attemptKey = (op: NameRecord) => prefix(op.buyer) + op.id + ':sender:' + op.handoffs.at(-1)!.id
  const tryOwnerLock = (key: string) => webLock(locks() ?? undefined, key, false)
  async function locked<T>(buyer: string, use: (rows: NameRecord[]) => T | Promise<T>, wait = true): Promise<T> {
    const release = await webLock(locks() ?? undefined, prefix(buyer), wait)
    if (!release) throw storageError()
    try { return await use(list(buyer)) } finally { release() }
  }
  /** Whether the buyer allowed the web for this exact unresolved attempt; a hash bound since needs a new consent. */
  function allowsWeb(op: NameRecord) {
    const h = op.handoffs.at(-1)
    if (!op.released || nameState(op) !== 'pending' || !h) return false
    try {
      const allowed = JSON.parse(storage()?.getItem(webKey(op)) ?? 'null') as { attempt?: unknown; hash?: unknown; ambiguous?: unknown } | null
      return allowed?.attempt === h.id && allowed.hash === h.hash && allowed.ambiguous === (h.ambiguous ?? null)
    } catch { return false }
  }
  async function usable(op: NameRecord, unsaved: (attempt: string) => boolean) {
    if (!allowsWeb(op)) return false
    const h = op.handoffs.at(-1)!
    if (h.hash !== null) return true
    const key = attemptKey(op)
    if (owned.has(key)) return !unsaved(h.id)
    const unlock = await tryOwnerLock(key)
    unlock?.()
    return unlock !== null
  }
  // The buyer's consent to `use` the unresolved attempt it was shown, rechecked under the grant lock: the same attempt and
  // hash, and a hashless one only from its sender (with no answer awaiting storage) or once that sender is gone.
  async function consented<T>(record: NameRecord, basis: ExitBasis, current: () => boolean, use: (op: NameRecord) => T) {
    return locked(record.buyer, async rows => {
      const op = rows.find(row => row.id === record.id)
      const h = op?.handoffs.at(-1)
      const expected = record.handoffs.at(-1)!
      const key = attemptKey(record)
      const unlock = basis === 'hashless' && !owned.has(key) ? await tryOwnerLock(key) : undefined
      if (unlock === null) throw new NameSenderUnavailable()
      try {
        if (!op || !h || !current() || op.label !== record.label || h.id !== expected.id || h.outcome !== 'pending' ||
            h.hash !== expected.hash || (h.ambiguous ?? null) !== (expected.ambiguous ?? null) || (h.hash === null) !== (basis === 'hashless')) throw shopBusy()
        return use(op)
      } finally { unlock?.() }
    })
  }
  return {
    // Ordinary shop.status is best-effort. Only a locked read can authorize a fallback.
    async claimSender(op: NameRecord) {
      const key = attemptKey(op)
      const unlock = await tryOwnerLock(key)
      if (!unlock) return null
      owned.add(key)
      return () => { owned.delete(key); unlock() }
    },
    peek: (buyer: string) => list(buyer, true),
    read: (buyer: string, wait = true) => locked(buyer, rows => rows, wait),
    async handoff(input: { buyer: string; name: string; id: string; attempt: string; now: number }, decide: () => Promise<NameStep>, assertCurrent?: () => void) {
      const { buyer, name, id, attempt, now } = input
      function available(rows: NameRecord[]) {
        const held = rows.find(row => holdsName(row, name))
        if (held && (held.id !== id || held.name !== name || nameState(held) === 'pending')) throw shopBusy()
        const previous = rows.find(row => row.id === id)
        if (previous && previous !== held) throw shopBusy()
        return held
      }
      const count = await locked(buyer, rows => {
        available(rows)
        return rows.length
      })
      const step = await decide()
      return locked(buyer, rows => {
        const held = available(rows)
        // Records are append-only. A checkout that opened and finished during the terms read
        // could have consumed the allowance even if there is no longer an active hold.
        if (rows.length !== count) throw shopBusy()
        if (held?.handoffs.length && step !== 'register') throw new InsufficientNameApproval()
        const record: NameRecord = held ?? { v: 2, chain: CHAIN.ETHEREUM, method: 'mana', id, buyer, name, label: name.toLowerCase(),
          tokenId: nameTokenIdOf(name), token: network.mana, spender: network.nameController, registrar: network.nameRegistrar,
          price: NAME_PRICE_IN_WEI, createdAt: now, handoffs: [], ended: false }
        record.handoffs.push({ id: attempt, step, dispatched: false, ...nameManaCalls(CHAIN.ETHEREUM, name, buyer)[step], value: '0x0', hash: null, outcome: 'pending' })
        assertCurrent?.()
        save(record)
        return record
      })
    },
    async dispatch<T>(record: NameRecord, current: () => boolean, send: () => Promise<T>): Promise<T> {
      const expected = record.handoffs.at(-1)!
      let spent = false
      let answer: Promise<T>
      try {
        ({ answer } = await locked(record.buyer, rows => {
          const op = rows.find(row => row.id === record.id)
          const h = op?.handoffs.at(-1)
          // This attempt's dispatch right is gone, or it isn't this attempt: it may be with the wallet already.
          if (!op || !h || h.id !== expected.id || h.hash || h.outcome !== 'pending' || h.dispatched) {
            spent = true
            throw shopBusy()
          }
          if (op.label !== record.label || h.to !== expected.to || h.data !== expected.data || h.value !== expected.value ||
              op.released || !current()) throw new RefusedBeforeWallet('Your Ethereum NAME purchase changed before it reached the wallet.')
          h.dispatched = true
          save(op)
          // From here the wallet may be asked: no later failure can count as a refusal. Invoke the provider under the
          // lock, then wait for its answer after releasing it; whatever it throws is its answer.
          spent = true
          try { return { answer: send() } } catch (e) { return { answer: Promise.reject(e) } }
        }))
      } catch (e) {
        // Everything else stopped before the wallet was asked: the attempt is recorded as rejected, not left pending.
        if (spent || e instanceof RefusedBeforeWallet) throw e
        throw new RefusedBeforeWallet('This browser couldn’t save your Ethereum NAME purchase before sending it.')
      }
      return answer
    },
    async release(record: NameRecord, basis: ExitBasis, now: number, current: () => boolean) {
      return consented(record, basis, current, op => {
        if (!op.released) {
          op.released = { attempt: op.handoffs.at(-1)!.id, hash: op.handoffs.at(-1)!.hash, basis, at: now }
          save(op)
        }
        return op
      })
    },
    // A second consent, for an ended checkout's NAME on the web: the record and its label hold are unchanged.
    async allowWeb(record: NameRecord, basis: ExitBasis, now: number, current: () => boolean) {
      return consented(record, basis, current, op => {
        const s = storage()
        if (!op.released || nameState(op) !== 'pending' || !s) throw shopBusy()
        const h = op.handoffs.at(-1)!
        const raw = JSON.stringify({ attempt: h.id, hash: h.hash, ambiguous: h.ambiguous ?? null, at: now })
        try {
          s.setItem(webKey(op), raw)
          if (s.getItem(webKey(op)) !== raw) throw storageError()
        } catch { throw storageError() }
        return op
      })
    },
    allowsWeb,
    /**
     * The buyer's records with whether each permission can be used now, all from one read under the grant lock (where a
     * sender saves its answer). A hashless attempt qualifies only with no unsaved answer: in its sending page
     * (`unsaved`), or once that sender is gone.
     */
    async readWeb(buyer: string, unsaved: (attempt: string) => boolean) {
      return locked(buyer, async rows => {
        const result: { op: NameRecord; web: boolean }[] = []
        for (const op of rows) result.push({ op, web: await usable(op, unsaved) })
        return result
      })
    },
    /** Whether this browser holds no journal record of the buyer's, damaged ones included; throws without storage. */
    empty(buyer: string) {
      const s = storage()
      if (!s) throw storageError()
      const base = prefix(buyer)
      for (let i = 0; i < s.length; i++) if (s.key(i)?.startsWith(base)) return false
      return true
    },
    /**
     * Every pending attempt claiming `hash`, bound or as an ambiguous answer, from one read; `consumed`: a settled step
     * anywhere in the buyer's journal, earlier steps included, holds it, so no pending attempt can take it.
     */
    async contest(buyer: string, hash: string) {
      return locked(buyer, rows => ({ claims: rows.filter(row => claimsHash(row, hash)), consumed: consumes(rows, hash) }))
    },
    /**
     * Settles who holds `hash` among the `expected` claims (each id and attempt), once the evidence named `owner`, the
     * attempt whose own call it is, or none. Rechecked under the buyer lock: the same claims, all still pending. The
     * owner is written first, so an interrupted write leaves a state the next check settles again.
     */
    async settleClaims(buyer: string, hash: string, expected: HashClaim[], owner: string | null) {
      return locked(buyer, rows => {
        const claiming = rows.filter(row => claimsHash(row, hash))
        if (!sameClaims(rows, hash, expected) || (owner !== null && (!claiming.some(row => row.id === owner) || consumes(rows, hash)))) throw shopBusy()
        const ordered = [...claiming.filter(row => row.id === owner), ...claiming.filter(row => row.id !== owner)]
        for (const op of ordered) {
          const h = op.handoffs.at(-1)!
          if (op.id === owner) {
            if (h.hash === hash) continue
            h.hash = hash
            delete h.ambiguous
          } else {
            if (h.hash !== hash) continue
            h.hash = null
            h.ambiguous = hash
            // An ended attempt's release named the hash it ended with; it now ends hashless.
            if (op.released?.attempt === h.id && op.released.basis !== 'hashless') op.released = { ...op.released, hash: null, basis: 'hashless' }
          }
          save(op)
        }
        return claiming
      })
    },
    async observe(record: NameRecord, observation: OwnershipObservation) {
      return locked(record.buyer, rows => {
        const op = rows.find(row => row.id === record.id)
        if (!op || !op.released) throw storageError()
        if (nameState(op) === 'pending' && (!op.ownership || BigInt(op.ownership.height) < BigInt(observation.height))) {
          op.ownership = observation
          save(op)
        }
        return op
      })
    },
    /**
     * Saves an attempt's wallet answer, or its outcome. An outcome with a hash is written only for the exact `claims` the
     * evidence was weighed against (by default, this attempt alone), with no settled step holding that hash: compared
     * under this lock with every current claim, ambiguous ones included. A changed set keeps it pending.
     */
    async update(buyer: string, id: string, attempt: string, change: { hash: string } | { outcome: Exclude<StepOutcome, 'pending'>; hash: string | null }, claims?: HashClaim[]) {
      return locked(buyer, rows => {
        const op = rows.find(row => row.id === id)
        const h = op?.handoffs.at(-1)
        if (!op || !h || h.id !== attempt || h.outcome !== 'pending') return undefined
        if ('outcome' in change) {
          if (h.hash !== change.hash) return undefined
          if (change.hash !== null && (consumes(rows, change.hash) || !sameClaims(rows, change.hash, claims ?? [{ id: op.id, attempt: h.id }]) ||
              rows.some(row => row.handoffs.some(other => other !== h && other.hash === change.hash)))) return undefined
          h.outcome = change.outcome
        } else {
          if (h.hash && h.hash !== change.hash) throw storageError()
          // One transaction settles one attempt: a hash another attempt already holds is kept as ambiguous, never
          // attributed twice. The attempt stays hashless, so the buyer can end it with that uncertainty disclosed.
          if (rows.some(row => row.handoffs.some(other => other !== h && other.hash === change.hash))) h.ambiguous = change.hash
          else h.hash = change.hash
        }
        save(op)
        return op
      })
    },
    async endApproval(buyer: string, id: string) {
      return locked(buyer, rows => {
        const op = rows.find(row => row.id === id)
        if (!op || nameState(op) !== 'reviewing') throw shopBusy()
        op.ended = true
        save(op)
        return op
      })
    },
  }
}
