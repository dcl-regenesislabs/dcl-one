# ADR: The relayer stores its last nonce and fills gaps after a window

- Status: Accepted
- Date: 2026-12-02
- Amends: [Relayer nonces are allocated under a PostgreSQL advisory lock](2026-12-01-relayer-nonce-lock.md) (its "No nonce is stored" paragraph)

## Context

Every Shop direct signer that has a pool (the relay and broker signer, the NAMEs
signer and the credits revoker) holds a per-wallet, per-chain advisory lock from
its nonce read through `eth_sendRawTransaction`. The nonce was the node's
`pending` transaction count. A load-balanced RPC endpoint whose backends lag one
another can answer a count that does not include a transaction another process
has just sent. Two processes then sign two different transactions with one
nonce, even under the lock. A node keeps one of them, and the caller of the
other may already have been told that it was sent.

Storing the last nonce and always signing at `max(pending, last + 1)` removes
the dependency on the count. Taken alone, it lets a send that never reached any
node stall the wallet. Every later transaction waits behind that nonce, and
nothing detects the gap. A recorded send is found dead only when the
`finalized` count passes its nonce, and the count never passes a gap.

A lookup of the stored transaction cannot tell a lost send from a lagging
backend either. A backend that has not seen a transaction answers an explicit
null for it, just as every backend does for a transaction that never reached
one.

## Decision

`shop.relayer_nonces` keeps one row per chain and lowercase relayer address:

- `last_nonce`, the highest nonce a send was attempted with;
- `last_tx_hash`, the transaction sent at `last_nonce`;
- `max_pending`, the highest `pending` count read for the wallet;
- `pending_rose_at`, the database clock (`clock_timestamp()`) when that count
  last rose or a send was last signed at it.

The row is read and written only in the nonce lock's transaction, so its writes
commit when the lock is released. A session that ends early loses them with the
lock.

Under the lock, with `p` the `pending` count:

- `max_pending` and `pending_rose_at` are updated when `p > max_pending`;
- with no row, or `p > last_nonce`, the nonce is `p`;
- otherwise, while `pending_rose_at` is within `NONCE_GAP_SECS` (120 s) of the
  database clock, the node is taken as lagging and the nonce is
  `last_nonce + 1`;
- otherwise, when `p` equals `last_nonce`, the node is asked for
  `last_tx_hash`. If it finds the transaction (pending or mined), the nonce is
  held, whether the transaction is slow to mine or the count came from another
  backend, and the nonce is `last_nonce + 1`;
- otherwise, the count has not risen for the whole window. The stored nonce is
  taken as a send that reached no node, and the nonce is `p`, which fills the
  gap. A warning is logged.

The lookup only vetoes a fill and never makes one sooner. An explicit null or a
failed lookup leaves the window as the only rule, because a lagging backend
answers null too. The veto applies only when `p` equals `last_nonce`. With `p`
below it, the stored transaction waits behind a gap, and vetoing would stall the
wallet behind it for good.

`last_nonce` advances (`GREATEST`, never back) once `eth_sendRawTransaction`
was attempted, whatever it answered, including an indeterminate failure. It does
not advance when the send definitely did not go out: an error before the send,
a lock session that ended before the send, or a node refusal of a transaction it
does not hold (answered as not sent). A recorded send advances it once its
recorded bytes were sent, because a resume re-sends those bytes at that nonce.
`last_tx_hash` changes only with `last_nonce`; a gap fill below it keeps the
hash. `rebroadcast` allocates no nonce and writes nothing.

A send signed at the `pending` count also sets `pending_rose_at` to the database
clock. This includes a gap fill. The window then always runs from the last
such send. A lagging count read right after one is taken as lag, not as a gap,
even when the count had stopped rising long before. It also means a wallet
fills at most one gap per window. A send at `last_nonce + 1` leaves the window
running, so a gap behind a busy wallet is still filled.

From `eth_sendRawTransaction` on, a send runs in a task of its own. That task
owns the process send lock, the nonce lock's transaction and the signed bytes,
and it sends, stores the nonce and commits. A caller dropped mid-send, such as
an HTTP request whose client went away, therefore cannot roll back the stored
nonce of a transaction that is already out. Signing and a recorded send's
`record` step stay in the caller, because they borrow the caller's state.
Dropping them sends nothing and rolls the lock back. A task that does not
finish answers `RelayerTimeout`, never not-sent.

A signer without a pool (unit tests) takes no lock and stores nothing. It signs
at the `pending` count, as before.

## Consequences

This narrows the window in which two transactions share a nonce. It does not
close it. Two transactions can still be signed with one nonce:

- when a backend lags by more than `NONCE_GAP_SECS` and the node also does not
  find the stored transaction, or the gap fill is below `last_nonce`, so a fill
  signs a nonce that a send the backend has not seen already holds;
- when a process crashes after `eth_sendRawTransaction` and before the lock
  transaction commits. The advanced nonce is then lost and the next send reads
  `pending` alone;
- when the stored write fails after the send; the failure is logged.

A send that reached no node delays the wallet's later transactions by up to
`NONCE_GAP_SECS`: they queue behind the gap until it is filled. Each further
gap takes one more window, and a gap is filled only by a later send. A shorter
`NONCE_GAP_SECS` recovers sooner and tolerates less lag. The lookup cannot
shorten it safely.

Each send runs one more statement under the lock to read the row and one upsert
after the send, both on the lock's connection and by primary key. A fill past the
window also looks up one hash, which is two RPCs under the lock. The lock's
transaction now writes a row. It needs no extra connection. Each send that
reaches `eth_sendRawTransaction` spawns one task.

New tables reach an existing database through the object pass of
`catalyst schema migrate`. `db::bootstrap` refuses to start on a database
without `shop.relayer_nonces`, so the deployment runs `schema migrate` before
the new binary, as `infra/containers/README.md` requires.
