import type { Eip1193Provider } from '@web-core/auth/eip1193'
import { accountCodeKind, isWalletRefusal, RefusedBeforeWallet } from '@dcl/one-ui/apps/shop/checkout/chain/wallet'
import { settlementChainId, ethereumChainId } from '@dcl/one-ui/apps/shop/checkout/chain/config'
import { rpcReader } from '@dcl/one-ui/apps/shop/land/evm'
import { readBannedNames } from '../../../../../sites/src/features/shop/names/reads'
import { readChainId, requestChainSwitch } from '@shop/checkout/chain/wallet-network'
import { checkNameController, readNameManaTerms, InsufficientManaError, NameTakenError } from '@shop/names/mana'
import { CHAIN } from '@shop/model/chain'
import { NAME_PRICE_WEI } from '@shop/names/name'
import { SHOP_EVENT, shopBusy, type ShopBuyNameRequest, type ShopOperationEvent, type ShopOperationState } from '@dcl/one-ui/apps/shop/shopProtocol'
import { checkNameEvidence, readNameOwnership, sendNameHandoff, type NameReadRpc } from './nameManaGuard'
import { type HashClaim, holdsName, type ExitBasis, InsufficientNameApproval, NameSenderUnavailable, NameJournalError, nameManaJournal, nameSnapshot, nameState, type NameRecord } from './nameManaJournal'
import type { DialogSlot, ShellPurchaseItem } from './purchase'

type Evidence = Awaited<ReturnType<typeof checkNameEvidence>>

type Session = { buyer: string; login: string }
type Context = {
  session(): Session | null
  sender(buyer: string): Eip1193Provider | null
  enabled(): boolean
  refresh(): Promise<void>
  code(buyer: string): Promise<string>
  balance(buyer: string): Promise<bigint>
  storage(): Storage | null
  locks(): LockManager | null
  slot: DialogSlot
  busy(): boolean
  post(event: ShopOperationEvent): void
  id(): string
  now(): number
  /** The NAME's price in whole Credits and the buyer's Credits, for Choose your payment method; null where unread. */
  credits?(buyer: string): Promise<{ price: number | null; balance: number | null }>
}

export function productionNameManaBuild() {
  return import.meta.env?.VITE_SHOP_NAME_ETHEREUM_MANA === 'true' && import.meta.env?.VITE_SHOP_CHAIN_ID === '137' &&
    settlementChainId() === CHAIN.POLYGON && ethereumChainId() === CHAIN.ETHEREUM
}

class NameReviewError extends Error {}

/** The optional Credits price and balance get this long; past it, Credits are shown unavailable and MANA still pays. */
export const NAME_CREDITS_READ_MS = 5_000
/** `read`, or null once `ms` passed first. */
function within<T>(read: Promise<T>, ms: number): Promise<T | null> {
  return new Promise(resolve => {
    const timer = window.setTimeout(() => resolve(null), ms)
    read.then(value => { window.clearTimeout(timer); resolve(value) }, () => { window.clearTimeout(timer); resolve(null) })
  })
}

async function liveTerms(buyer: string, name: string) {
  const signal = AbortSignal.timeout(10_000)
  const banned = await readBannedNames(signal, { strict: true })
  if (banned.includes(name.toLowerCase())) throw new NameReviewError('This NAME is unavailable. Choose another.')
  const base = rpcReader(CHAIN.ETHEREUM)
  const reader = { chainId: CHAIN.ETHEREUM, call: (to: string, data: `0x${string}`) => base.call(to, data, signal) }
  await checkNameController(CHAIN.ETHEREUM, reader)
  return readNameManaTerms({ buyer, name, reader, chainId: CHAIN.ETHEREUM })
}
const readMainnet: NameReadRpc = (method, params) =>
  rpcReader(CHAIN.ETHEREUM).request(method, params, AbortSignal.timeout(10_000))

export function createLiveNamePurchase(ctx: Context, terms = liveTerms, rpc = readMainnet) {
  const journal = nameManaJournal(ctx.storage, ctx.locks)
  const current = (session: Session) => {
    const active = ctx.session()
    return active?.login === session.login && active.buyer === session.buyer
  }
  const eligible = async (session: Session, provider: Eip1193Provider | null) => {
    if (!provider || !current(session) || !ctx.enabled() || ctx.sender(session.buyer) !== provider) return false
    const code = await ctx.code(session.buyer)
    return accountCodeKind(code) === 'eoa' && current(session) && ctx.enabled() && ctx.sender(session.buyer) === provider
  }
  // A status row carries `retry: 'web'` only where that permission can be used now, from one read under the grant lock;
  // events never carry it.
  const unsaved = (attempt: string) => bindings.has(attempt)
  const snapshot = async (record: NameRecord) => {
    const found = (await journal.readWeb(record.buyer, unsaved)).find(row => row.op.id === record.id)
    return nameSnapshot(found?.op ?? record, found?.web ?? false)
  }
  const publish = (record: NameRecord) => {
    if (ctx.session()?.buyer === record.buyer) ctx.post({ ...nameSnapshot(record), type: SHOP_EVENT })
  }
  const watching = new Set<string>()
  const openViews = new WeakMap<object, { id: string; display(record: NameRecord): Promise<void>; shown(): NameRecord | undefined }>()
  const viewing = (id: string) => {
    const holder = ctx.slot.holder()
    return !!holder && openViews.get(holder)?.id === id
  }
  // A bound transaction is followed until it settles. An ended checkout only while its dialog is open: a passive read
  // never starts that loop.
  function watch(record: NameRecord, passive = false) {
    if ((!record.released && !record.handoffs.at(-1)?.hash) || (record.released && (passive || !viewing(record.id))) ||
        nameState(record) !== 'pending' || watching.has(record.id)) return
    watching.add(record.id)
    window.setTimeout(async () => {
      let latest = record
      try {
        if (ctx.session()?.buyer !== record.buyer) return
        const fresh = (await journal.read(record.buyer)).find(op => op.id === record.id)
        // The visibility rule applies to the row as it is now: another tab may have ended it meanwhile.
        if (!fresh || (fresh.released && !viewing(fresh.id))) return
        const updated = await reconcile(fresh)
        latest = updated
        // A moved hash or a new ambiguous answer, here or from another tab, is shown at once while still pending:
        // compared with what the open dialog shows.
        const holder = ctx.slot.holder()
        const open = holder && openViews.get(holder)
        const shown = (open?.id === updated.id ? open.shown() : undefined) ?? fresh
        const [before, after] = [shown.handoffs.at(-1), updated.handoffs.at(-1)]
        if (nameState(updated) !== 'pending' || updated.ownership?.owner !== shown.ownership?.owner ||
            before?.id !== after?.id || before?.hash !== after?.hash || before?.ambiguous !== after?.ambiguous) {
          const owner = ctx.slot.holder()
          const view = owner && openViews.get(owner)
          if (view?.id === updated.id) await view.display(updated)
          if (nameState(updated) !== 'pending') return
        }
      } catch {
        // A temporary read failure leaves the bound transaction pending.
      } finally { watching.delete(record.id) }
      watch(latest)
    }, 15_000)
  }
  // `settling`: the claims a settlement weighed, which the outcome write must still find.
  async function reconcile(record: NameRecord, checked?: Evidence, settling?: { claims: HashClaim[] }): Promise<NameRecord> {
    if (record.released && nameState(record) === 'pending') {
      const observed = await readNameOwnership(record, rpc).catch(() => undefined)
      if (observed) record = await journal.observe(record, observed)
    }
    const h = record.handoffs.at(-1)
    if (!settling && h?.outcome === 'pending' && h.hash === null && h.ambiguous) return settle(record, h.ambiguous)
    if (!h?.hash || h.outcome !== 'pending') return record
    const outcome = checked ?? await checkNameEvidence(record, rpc).catch(() => 'pending' as const)
    if (outcome === 'mismatch') return settling ? record : settle(record, h.hash)
    if (outcome !== 'confirmed' && outcome !== 'reverted') return record
    // Another claim on this hash must be excluded by the evidence first.
    let claims = settling?.claims
    if (!claims) {
      const contest = await journal.contest(record.buyer, h.hash)
      if (contest.consumed || contest.claims.some(row => row.id !== record.id)) return settle(record, h.hash)
      claims = contest.claims.map(row => ({ id: row.id, attempt: row.handoffs.at(-1)!.id }))
    }
    const updated = await journal.update(record.buyer, record.id, h.id, { hash: h.hash, outcome }, claims)
    if (updated) {
      publish(updated)
      return updated
    }
    const fresh = (await journal.read(record.buyer)).find(row => row.id === record.id) ?? record
    // The claims changed before the write (a new answer, say): attribution runs again on the current ones.
    const now = fresh.handoffs.at(-1)
    if (!settling && now?.outcome === 'pending' && (now.hash === h.hash || now.ambiguous === h.hash)) return settle(fresh, h.hash)
    return fresh
  }
  // Who holds a hash several attempts claim, bound or as a wallet's ambiguous answer: the attempt whose own call the
  // finalized transaction is, and nobody when it is none of theirs. Started from any claimant and recomputed from storage
  // each time, so an interrupted move or an evidence read that failed is settled by a later check.
  async function settle(record: NameRecord, hash: string) {
    const latest = async () => (await journal.read(record.buyer)).find(row => row.id === record.id) ?? record
    // A claim that arrives before the owner's outcome is written makes that write refuse: settle again, a few times.
    for (let round = 0; round < 3; round++) {
      const result = await settleOnce(hash, record.buyer)
      if (result !== 'again') return latest()
    }
    return latest()
  }
  async function settleOnce(hash: string, buyer: string): Promise<'done' | 'again'> {
    const { claims, consumed } = await journal.contest(buyer, hash)
    let owner: string | null = null
    // A hash a settled step already holds is that step's: every pending claim keeps it as ambiguous, no evidence needed.
    if (!consumed) {
      const verdicts = await Promise.all(claims.map(row => {
        const trial = structuredClone(row)
        const step = trial.handoffs.at(-1)!
        step.hash = hash
        delete step.ambiguous
        return checkNameEvidence(trial, rpc).catch(() => 'pending' as const)
      }))
      // An owner only where the evidence excludes every other claim: any unread claim waits for a retry, and calls the
      // transaction fits equally (the same approval, say) are all left ambiguous.
      if (!verdicts.every(v => v === 'confirmed' || v === 'reverted' || v === 'mismatch')) return 'done'
      const fits = claims.filter((_, i) => verdicts[i] !== 'mismatch')
      owner = fits.length === 1 ? fits[0].id : null
    }
    const expected = claims.map(row => ({ id: row.id, attempt: row.handoffs.at(-1)!.id }))
    if (!await journal.settleClaims(buyer, hash, expected, owner).catch(() => null)) return 'done'
    const rows = await journal.read(buyer)
    for (const row of rows) if (expected.some(e => e.id === row.id)) publish(row)
    const credited = owner && rows.find(row => row.id === owner)
    if (!credited) return 'done'
    const after = await reconcile(credited, undefined, { claims: expected }).catch(() => credited)
    const step = after.handoffs.at(-1)!
    return step.outcome === 'pending' && step.hash === hash && !sameSet(await journal.contest(buyer, hash), expected) ? 'again' : 'done'
  }
  const sameSet = (contest: { claims: NameRecord[]; consumed: boolean }, expected: HashClaim[]) => !contest.consumed &&
    contest.claims.length === expected.length && expected.every(e => contest.claims.some(row => row.id === e.id && row.handoffs.at(-1)!.id === e.attempt))
  // Keep the original wallet answer available for another storage attempt while this page lives.
  // The possibly-sent checkpoint already survives a reload even if saving the hash never succeeds.
  type Binding = { buyer: string; id: string; attempt: string; hash: string; releaseOwner: () => void }
  const bindings = new Map<string, Binding>()
  async function bind(answer: Binding) {
    const saved = await journal.update(answer.buyer, answer.id, answer.attempt, { hash: answer.hash }) ??
      (await journal.read(answer.buyer)).find(op => op.id === answer.id)
    // Saved, as this attempt's hash or as an ambiguous answer another attempt already holds.
    if (saved?.handoffs.some(h => h.id === answer.attempt && (h.hash === answer.hash || h.ambiguous === answer.hash)) && bindings.delete(answer.attempt)) answer.releaseOwner()
    return saved
  }
  // One retry timer per original wallet answer. Persist it even if the dialog closed or
  // the user switched accounts; publish only to the buyer who owns the record.
  function retryBinding(answer: Binding) {
    if (bindings.get(answer.attempt) !== answer) return
    window.setTimeout(async () => {
      if (bindings.get(answer.attempt) !== answer) return
      try {
        let saved = await bind(answer)
        if (saved && !bindings.has(answer.attempt)) {
          // A hash saved only now is checked at once, dialog or not.
          saved = await reconcile(saved).catch(() => saved!)
          publish(saved)
          watch(saved)
          const holder = ctx.slot.holder()
          const view = holder && openViews.get(holder)
          if (ctx.session()?.buyer === saved.buyer && view?.id === saved.id && saved.handoffs.at(-1)?.id === answer.attempt) {
            await view.display(saved)
          }
        }
      } catch {
        // The pre-handoff record continues to hold the grant until storage recovers.
      }
      retryBinding(answer)
    }, 15_000)
  }
  // A proven refusal the journal couldn't save yet: this page keeps it, and retries it for that exact attempt.
  type Refusal = { buyer: string; id: string; attempt: string; releaseOwner: () => void }
  const refusals = new Map<string, Refusal>()
  async function settleRefusal(refusal: Refusal) {
    const stopped = await journal.update(refusal.buyer, refusal.id, refusal.attempt, { hash: null, outcome: 'rejected' }) ??
      (await journal.read(refusal.buyer)).find(op => op.id === refusal.id)
    // Saved, settled otherwise, or no longer in the journal: in each case the proof is no longer needed.
    if (refusals.get(refusal.attempt) === refusal && (!stopped || stopped.handoffs.every(h => h.id !== refusal.attempt || h.outcome !== 'pending'))) {
      refusals.delete(refusal.attempt)
      refusal.releaseOwner()
      if (stopped) publish(stopped)
    }
    return stopped
  }
  function retryRefusal(refusal: Refusal) {
    window.setTimeout(async () => {
      if (refusals.get(refusal.attempt) !== refusal) return
      await settleRefusal(refusal).catch(() => undefined)
      if (refusals.get(refusal.attempt) === refusal) retryRefusal(refusal)
      else {
        const holder = ctx.slot.holder()
        const view = holder && openViews.get(holder)
        const saved = (await journal.read(refusal.buyer).catch(() => [])).find(op => op.id === refusal.id)
        if (saved && view?.id === saved.id && ctx.session()?.buyer === saved.buyer) await view.display(saved)
      }
    }, 15_000)
  }
  async function statusRows(session: Session) {
    // Every record is written under a Web Lock, so without Web Locks a browser can only hold records another session
    // wrote: none of this buyer's means none to report, and any means they can't be read here. No storage: unreadable.
    const rows = ctx.locks() || !journal.empty(session.buyer) ? await journal.readWeb(session.buyer, unsaved) : []
    if (!current(session)) throw new Error('Your sign-in changed.')
    rows.forEach(row => watch(row.op, true))
    return rows
  }
  function pendingMessage(saved: NameRecord, checked?: Evidence) {
    const last = saved.handoffs.at(-1)!
    const ambiguous = !last.hash && last.ambiguous
      ? `Your wallet answered with a transaction that belongs to another checkout (${last.ambiguous}). We can’t tell whether this request was sent${saved.released ? ', so this NAME stays on hold' : ''}.`
      : undefined
    if (saved.released) {
      if (saved.ownership?.owner === saved.buyer) return `At finalized Ethereum block ${BigInt(saved.ownership.height)}, this NAME was registered to your address.`
      if (journal.allowsWeb(saved)) return 'You can buy this NAME on the website. We keep following the original request here.'
      return ambiguous ?? 'You ended this checkout. This NAME stays on hold while we follow the original request.'
    }
    if (!last.hash && refusals.has(last.id)) return 'This request never reached your wallet. Check now to save that.'
    if (ambiguous) return ambiguous
    if (!last.hash) return 'We couldn’t confirm this request went out.'
    if (checked === 'missing') return 'Ethereum returned no receipt for this transaction.'
    if (checked === 'unfinalized') return 'Ethereum found this transaction and is still confirming it.'
    if (checked === 'pending') return 'We couldn’t verify the Ethereum response. Check now to try again.'
    return last.step === 'approve' ? 'We’re checking your Ethereum approval.' : 'We’re checking your NAME registration on Ethereum.'
  }
  return {
    peek(buyer: string) {
      const rows = journal.peek(buyer)
      rows.forEach(row => watch(row, true))
      return rows
    },
    snapshot,
    async status(session: Session) {
      return (await statusRows(session)).map(row => row.op)
    },
    /** shop.nameStatus: the buyer's operations, each with the web permission only where it can be used now. */
    async statusSnapshots(session: Session) {
      return (await statusRows(session)).map(row => nameSnapshot(row.op, row.web))
    },
    async eligible() {
      const session = ctx.session()
      return session !== null && await eligible(session, ctx.sender(session.buyer)).catch(() => false)
    },
    async buy(req: ShopBuyNameRequest) {
      if (req.mode !== 'live' || req.method !== 'mana') throw new Error('Unsupported NAME purchase')
      const login = ctx.session()
      if (!login) throw new Error('Sign in to register a NAME.')
      const session: Session = login
      const { buyer } = session
      if (ctx.slot.open() || ctx.busy()) throw shopBusy()
      const op = { state: 'reviewing' as ShopOperationState }
      ctx.slot.show(op, { step: 'loading', subject: 'name' }, { onClose: () => ctx.slot.hide(op) }, { pointer: req.input === 'pointer' })
      const active = () => ctx.slot.holds(op) && current(session)
      let record: NameRecord | undefined
      let name = req.name
      let id = ctx.id()
      const close = () => ctx.slot.hide(op)
      const say = (message: string) => {
        if (ctx.slot.holds(op)) ctx.slot.show(op, { step: 'failed', message: current(session) ? message : 'Your sign-in changed.', retry: false }, { onClose: close })
      }
      const reviewError = (e: unknown) => {
        if (e instanceof NameTakenError) return 'Someone else got this NAME first. Try another one.'
        if (e instanceof InsufficientManaError || e instanceof NameReviewError) return e.message
        return 'We couldn’t verify the registration terms on Ethereum. Check again later.'
      }
      const provider = ctx.sender(buyer)
      const allowed = async () => {
        await ctx.refresh()
        if (!await eligible(session, provider)) throw new NameReviewError('This wallet can’t register a NAME with Ethereum MANA here.')
      }
      async function display(saved: NameRecord, checked?: Evidence, anotherSender = false) {
        record = saved
        op.state = nameState(saved)
        if (!active()) return
        if (op.state === 'pending') {
          watch(saved)
          const last = saved.handoffs.at(-1)!
          const reload = async () => {
            const latest = (await journal.read(buyer)).find(row => row.id === id)
            if (!latest || !active()) throw shopBusy()
            return latest
          }
          const check = async () => {
            const refusal = refusals.get(last.id)
            if (refusal) {
              const stopped = await settleRefusal(refusal).catch(() => undefined)
              await display(stopped ?? saved)
              return
            }
            const answer = bindings.get(last.id)
            if (answer) {
              try { await bind(answer) } catch {
                if (bindings.get(last.id) === answer) {
                  await display(saved)
                  return
                }
              }
            }
            const latest = await reload()
            const evidence = await checkNameEvidence(latest, rpc).catch(() => 'pending' as const)
            await reconcile(latest, evidence)
            const fresh = await reload()
            const before = latest.handoffs.at(-1)!, after = fresh.handoffs.at(-1)!
            await display(fresh, before.id === after.id && before.hash === after.hash ? evidence : undefined)
          }
          const unboundAnswer = last.hash ? undefined : bindings.get(last.id)
          const basis: ExitBasis | undefined = last.hash
            ? checked === 'missing' || checked === 'unfinalized' ? checked : undefined
            : unboundAnswer || refusals.has(last.id) ? undefined : 'hashless'
          const consentCurrent = () => active() && !(basis === 'hashless' && bindings.has(last.id))
          const allowWeb = () => {
            if (!consentCurrent() || !saved.released || !basis) return
            ctx.slot.show(op, { step: 'nameExit', name, buyer, stage: last.step, hash: last.hash, message: pendingMessage(saved, checked), ended: true }, {
              onClose: close,
              onEndCheckout: () => {
                if (!active()) return
                void journal.allowWeb(saved, basis, ctx.now(), consentCurrent).then(report)
                  .catch(error => reload().then(fresh => display(fresh, undefined, error instanceof NameSenderUnavailable)).catch(() => say('Reopen the NAME to check this request.')))
              }
            })
          }
          const warn = () => {
            if (!consentCurrent() || saved.released || !basis) return
            ctx.slot.show(op, { step: 'nameExit', name, buyer, stage: last.step, hash: last.hash, message: pendingMessage(saved, checked) }, {
              onClose: close,
              onEndCheckout: () => {
                if (!active()) return
                void journal.release(saved, basis, ctx.now(), consentCurrent).then(report)
                  .catch(error => reload().then(fresh => display(fresh, undefined, error instanceof NameSenderUnavailable)).catch(() => say('Reopen the NAME to check this request.')))
              }
            })
          }
          const message = unboundAnswer ? 'Your wallet returned a transaction hash. Check now to retry saving it and check the receipt.'
            : anotherSender ? 'Open this NAME in the Explorer tab that sent the wallet request, or check here after it saves the result.' : pendingMessage(saved, checked)
          // The ordinary wait, a bound transaction Ethereum hasn't finalized yet: the dialog's own words and spinner.
          const waiting = !unboundAnswer && !anotherSender && !saved.released && last.hash !== null && (checked === undefined || checked === 'unfinalized')
          const exit = anotherSender || !basis ? undefined : !saved.released ? warn : journal.allowsWeb(saved) ? undefined : allowWeb
          ctx.slot.show(op, {
            step: 'namePending', ...(waiting ? {} : { message }),
            nameTransaction: { step: last.step, hash: last.hash ?? unboundAnswer?.hash ?? null, name, buyer, ...(last.step === 'approve' || saved.handoffs.length === 2 ? { total: 2 as const } : {}) },
            ...(saved.released ? { ended: true as const } : {})
          }, {
            onClose: close, onCheckAgain: () => void check().catch(() => say('Reopen the Shop to check your pending NAME purchase.')),
            ...(exit ? { onEndCheckout: exit } : {})
          })
        } else if (op.state === 'reviewing') {
          try { await review() } catch {
            if (active()) ctx.slot.show(op, { step: 'nameApproved', name, buyer }, { onClose: close, onEndCheckout: endCheckout })
          }
        } else if (op.state === 'succeeded') {
          ctx.slot.show(op, { step: 'success', items: [nameItem(0)] }, { onClose: close })
        } else {
          say(op.state === 'failed' ? 'The Ethereum transaction failed. A network fee may have been charged.' : 'Registration cancelled. Any previous MANA approval may still be active.')
        }
      }
      function endCheckout() {
        if (!active() || confirming || !record || nameState(record) !== 'reviewing') return
        void journal.endApproval(buyer, id).then(publish).then(close).catch(() => say('Reopen the NAME to check the approval.'))
      }
      async function review() {
        const approved = record && nameState(record) === 'reviewing'
        // A wallet that can't pay a NAME with Ethereum MANA here: a new checkout goes to Credits, definitely and at once;
        // an approved one is shown unavailable by the caller.
        try { await allowed() } catch (e) {
          if (approved) throw e
          return toCredits()
        }
        const creditsRead = approved || !ctx.credits ? null : within(ctx.credits(buyer), NAME_CREDITS_READ_MS)
        let balance: bigint
        try { ({ balance } = await terms(buyer, name)) } catch (e) {
          if (approved) throw e
          // The NAME itself can't be registered now (taken, banned, or its terms unread): shown as such.
          return say(reviewError(e))
        }
        if (!active()) return
        // An approval already confirmed for this checkout: what is left is the registration, on Ethereum.
        if (approved) {
          const chain = await readChainId(provider!).catch(() => null)
          if (!active()) return
          const handlers = { onClose: close, onEndCheckout: endCheckout }
          if (chain !== CHAIN.ETHEREUM) {
            ctx.slot.show(op, { step: 'nameApproved', name, buyer }, {
              ...handlers, onSwitchNetwork: () => {
                if (active() && ctx.sender(buyer) === provider) void requestChainSwitch(provider!, CHAIN.ETHEREUM).then(review).catch(() => say('Switch to Ethereum Mainnet to continue.'))
              }
            })
          } else ctx.slot.show(op, { step: 'nameApproved', name, buyer }, { ...handlers, onConfirm: () => void confirm() })
          return
        }
        // A new checkout, on whichever network the wallet is: Ethereum MANA is offered only where it pays the NAME, and
        // otherwise the buyer goes straight to Credits, without waiting for the Credits quote.
        if (balance < NAME_PRICE_WEI) return toCredits()
        const credits = await creditsRead
        if (!active()) return
        const price = credits?.price ?? null, have = credits?.balance ?? null
        ctx.slot.show(op, {
          step: 'method', items: [nameItem(price ?? 0)],
          credits: { price, balance: have, pays: price != null && have != null && have >= price },
          mana: { price: NAME_PRICE_WEI, balance, pays: true, network: 'ethereum' }
        }, { onClose: close, onPay: method => method === 'mana' ? void payWithMana() : toCredits() })
      }
      // MANA is sent on Ethereum: a wallet elsewhere is asked to switch first (one request at a time, and none once the
      // checkout closed or its wallet changed), and the review isn't read again.
      let switching = false
      async function payWithMana() {
        const current = () => active() && provider != null && ctx.sender(buyer) === provider
        if (!current() || switching) return
        switching = true
        try {
          const onEthereum = async () => await readChainId(provider!).catch(() => null) === CHAIN.ETHEREUM
          if (!await onEthereum()) {
            if (!current()) return
            const switched = await requestChainSwitch(provider!, CHAIN.ETHEREUM).then(onEthereum, () => false)
            if (!current()) return
            if (!switched) {
              ctx.slot.show(op, { step: 'failed', message: 'Switch to Ethereum Mainnet to continue.', retry: true, switchTo: 'Ethereum Mainnet' }, {
                onClose: close, onSwitchNetwork: () => void payWithMana()
              })
              return
            }
          }
          if (!current()) return
        } finally { switching = false }
        await confirm()
      }
      const nameItem = (credits: number): ShellPurchaseItem => ({ kind: 'name', name, creator: '', rarity: '', credits })
      // Credits, picked here or the only way that pays: the HUD buys it as it does a NAME with Credits (its simulation, or
      // the web Shop). Before this request has answered, the answer says so; with the HUD's claim, so does one event, which
      // reaches the HUD even when its wait for the answer is over. The HUD takes the claim once, whichever comes first.
      let toCreditsNow = false, answered = false
      const claim = req.operation === undefined ? req.claim : undefined
      function toCredits() {
        if (!active()) return
        op.state = 'cancelled'
        if (answered || claim) ctx.post({ v: 1, type: SHOP_EVENT, buyer, name, mode: 'live', operation: id, items: [], state: 'cancelled', next: 'credits', ...(claim ? { claim } : {}) })
        if (!answered) toCreditsNow = true
        close()
      }
      async function report(saved: NameRecord) {
        publish(saved)
        await display(saved)
      }
      let confirming = false
      async function confirm() {
        if (confirming || !active() || !provider) return
        confirming = true
        const attempt = ctx.id()
        let handed: NameRecord | undefined
        try {
          handed = await journal.handoff({ buyer, name, id, attempt, now: ctx.now() }, async () => {
            await allowed()
            const { allowance, balance } = await terms(buyer, name)
            if (balance < NAME_PRICE_WEI) throw new InsufficientManaError(balance, NAME_PRICE_WEI)
            return allowance >= NAME_PRICE_WEI ? 'register' : 'approve'
          }, () => {
            if (!active() || !ctx.enabled() || ctx.sender(buyer) !== provider) throw new NameReviewError('Your checkout changed. Reopen this NAME.')
          })
          publish(handed)
          // Mark pending before awaiting the wallet. The original handler outlives the dialog and follows its own attempt.
          await display(handed)
          let hash: string
          const releaseOwner = await journal.claimSender(handed)
          try {
            if (!releaseOwner) throw new RefusedBeforeWallet('This tab could not reserve the wallet request.')
            hash = await sendNameHandoff(handed, provider, () => active() && ctx.enabled() && ctx.sender(buyer) === provider, journal)
          } catch (e) {
            // Only a rejection of the wallet handoff itself proves that it was unsent. The sender keeps that proof, and its
            // claim on the attempt, until the rejection is saved.
            if (e instanceof RefusedBeforeWallet || isWalletRefusal(e)) {
              const refusal: Refusal = { buyer, id, attempt, releaseOwner: releaseOwner ?? (() => {}) }
              refusals.set(attempt, refusal)
              const stopped = await settleRefusal(refusal).catch(() => { retryRefusal(refusal); return undefined })
              if (stopped) await report(stopped)
              else await display(handed)
            } else releaseOwner?.()
            return
          }
          const answer = { buyer, id, attempt, hash, releaseOwner }
          bindings.set(attempt, answer)
          const holder = ctx.slot.holder()
          const open = holder && openViews.get(holder)
          if (open?.id === id && current(session)) void open.display(handed)
          const saved = await bind(answer).finally(() => retryBinding(answer))
          if (saved) {
            handed = saved
            publish(saved)
            await display(saved)
            const updated = await reconcile(saved)
            if (updated !== saved) await display(updated)
          }
        } catch (e) {
          if (handed) await display(handed)
          else if (active() && e instanceof InsufficientNameApproval) {
            ctx.slot.show(op, { step: 'nameApproved', name, buyer, message: e.message }, { onClose: close, onEndCheckout: endCheckout })
          } else if (active()) say(e instanceof NameJournalError ? 'This browser couldn’t save the details. This step hasn’t been sent.' : reviewError(e))
        } finally { confirming = false }
      }
      try {
        const rows = await journal.read(session.buyer)
        if (!active()) throw shopBusy()
        // An operation named by ID is that one or none: the HUD checks an ended checkout it allowed on the web this way.
        record = req.operation !== undefined ? rows.find(row => row.id === req.operation && row.label === name.toLowerCase())
          : rows.find(row => row.label === name.toLowerCase() && holdsName(row, name)) ?? rows.find(row => holdsName(row, name)) ??
            rows.find(row => row.label === name.toLowerCase() && nameState(row) === 'succeeded')
        if (req.operation !== undefined && !record) throw new Error('This NAME purchase is no longer in this browser.')
        openViews.set(op, { id: record?.id ?? id, display, shown: () => record })
        if (record) {
          name = record.name
          id = record.id
          await display(record)
          answered = true
          return nameSnapshot(record)
        }
        await review()
        answered = true
        return { v: 1 as const, buyer, name, mode: 'live' as const, operation: id, items: [] as [], state: op.state, ...(toCreditsNow ? { next: 'credits' as const, ...(claim ? { claim } : {}) } : {}) }
      } catch (e) {
        if (ctx.slot.holds(op)) close()
        throw e
      }
    },
  }
}
