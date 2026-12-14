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
- `max_pending`, the highest `pending` count read for the wallet;
- `pending_rose_at`, the database clock (`clock_timestamp()`) when that count
  last rose or a send was last signed at it.

`shop.relayer_sent_nonces` keeps, per chain, relayer address and nonce, the
transaction a send was attempted with at that nonce (`tx_hash`) and when
(`sent_at`). A gap fill replaces the row at its nonce.

The rows are read and written only in the nonce lock's transaction, so their
writes commit when the lock is released. A session that ends early loses them
with the lock.

Under the lock, with `p` the `pending` count:

- `max_pending` and `pending_rose_at` are updated when `p > max_pending`;
- with no row, or `p > last_nonce`, the nonce is `p`;
- otherwise, while `pending_rose_at` is within `NONCE_GAP_SECS` (120 s) of the
  database clock, the node is taken as lagging and the nonce is
  `last_nonce + 1`;
- otherwise the count has not risen for the whole window, and a gap may be
  filled. The stored transactions from `p` up are looked up in nonce order, at
  most four of them (`NONCE_PROBES`, two RPCs each). For each nonce `n`:
  - when the node answers an explicit null for both the transaction and its
    receipt (`Lookup::Absent`), and the transaction was stored at least
    `NONCE_GAP_SECS` ago, `n` is taken as a send that reached no node. The
    nonce is `n`, which fills the gap, and a warning is logged. A null for a
    transaction stored more recently (a fill made moments before included)
    does not fill `n`: the backend asked may not have seen it yet, and the
    next nonce is tried;
  - when the node finds the transaction (pending or mined), `n` is held,
    whether the transaction is slow to mine or the count came from another
    backend, and the next nonce is tried;
  - when the lookup fails or its answer is not explicit (`Lookup::Unclear`),
    or no transaction is stored at `n`, nothing is known, and the nonce is
    `last_nonce + 1`. A nonce has no stored transaction when its row was
    pruned below the finalized count, or when a send this signer did not
    make took it.
- when every nonce up to `last_nonce` is held, or the four lookups all found
  their transactions, the nonce is `last_nonce + 1`.

A fill therefore needs both the window to pass and the node to answer that it
does not know the transaction at that nonce. A nonce whose transaction the node
holds is never filled, however many sends past the window read a stale count,
so a gap behind it is still filled and only a real conflict blocks. The lookup
never makes a fill sooner, for the wallet or for any one nonce, because a
lagging backend answers null too: the wallet's window must have passed, and so
must the window since the send at that nonce. A send at `last_nonce + 1` does
not restart the wallet's window, so without the second condition a fill could
replace a send made seconds before, which a backend asked for it had not seen
yet.

A transaction the node holds but never mines keeps the count at or below its
nonce, and every later transaction waits behind it. When the transaction a send
passes over was sent more than ten minutes ago (`NONCE_HELD_ALERT_SECS`), the
signer logs an error naming the nonce and the hash. It also logs an error when,
ten minutes after the window started, a lookup still fails or a nonce still has
no stored transaction. The signer never bumps a fee on its own. An operator
clears a held nonce by sending a replacement transaction at that nonce, with a
higher fee, from the relayer key. A nonce whose transaction no node holds needs
nothing: the node answers null for it, and the next send past the window fills
it. While lookups keep failing, the remedy is a working RPC endpoint; nothing is
filled until one answers. Deleting a `shop.relayer_sent_nonces` row does not
make the nonce fillable, because a nonce with no stored transaction is never
filled. A gap at such a nonce (left by a send from outside this signer, or by a
process still on an older binary during a rollout) is cleared by sending a
transaction at that nonce from the relayer key.

`last_nonce` advances (`GREATEST`, never back) once `eth_sendRawTransaction`
was attempted, whatever it answered, including an indeterminate failure. It does
not advance when the send definitely did not go out: an error before the send,
a lock session that ended before the send, or a node refusal of a transaction it
does not hold (answered as not sent). A recorded send advances it once its
recorded bytes were sent, because a resume re-sends those bytes at that nonce.
The same statement stores the transaction at its nonce in
`shop.relayer_sent_nonces`. A gap fill the node refused, with a JSON-RPC
error such as "replacement transaction underpriced" or "nonce too low" (or the
refusals the relay already believes), is not stored: the transaction already
stored at that nonce is kept and only its `sent_at` is set to the clock. Such a
refusal can mean that a node still holds that transaction or mined it, so
overwriting its hash would leave nothing to find it by, and setting `sent_at`
keeps the nonce from being tried again within the window. A fill that got no
answer (a timeout, an HTTP or transport error, a gateway or rate-limit error
object, any other message) may have been taken, so it is stored like any send
that may have gone out. Keeping the old hash then would let a later fill sign
a third transaction at that nonce once the old one is gone. A recorded fill
whose send failed is still re-sent by a resume. Every 64 nonces, a send also reads the wallet's
`finalized` transaction count and deletes the wallet's rows below it in that
statement: a finalized nonce cannot be taken again, so its row is never needed.
A backend that lags answers a lower count and prunes less. The table then holds
the wallet's nonces from the finalized count up, plus up to 64 sent since the
last prune. While the `finalized` read fails, nothing is pruned and the rows
grow by one per send. `rebroadcast` allocates no nonce. It writes only
`sent_at` of the row at a recorded nonce it waits on behind a free nonce, while
that row holds the recorded hash and `max_pending` is below the nonce, so a gap
fill passes over that nonce while it is retried.

A send signed at the `pending` count above `last_nonce` also sets
`pending_rose_at` to the database clock, so the window runs from the last such
send. A lagging count read right after one is taken as lag, not as a gap, even
when the count had stopped rising long before. A send at `last_nonce + 1` and a
gap fill leave the window running. Each fill is protected by its own `sent_at`
instead, and the fill also raises `max_pending` to `n + 1`, the count its own
transaction brings, so that rise does not restart the window. Several gaps,
once their sends are a window old, are therefore filled on consecutive sends,
one per send, lowest first.

From `eth_sendRawTransaction` on, a send runs in a task of its own. That task
owns the process send lock, the nonce lock's transaction and the signed bytes,
and it sends, stores the nonce, commits and logs the outcome (the hash, or the
error), so a send whose caller went away still leaves a log line. A caller dropped mid-send, such as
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

- when a backend lags by more than `NONCE_GAP_SECS` and the backend asked for
  the stored transaction has not seen it either, so a fill signs a nonce that a
  send the backend has not seen already holds;
- when a process crashes after `eth_sendRawTransaction` and before the lock
  transaction commits. The advanced nonce is then lost and the next send reads
  `pending` alone;
- when the stored write fails after the send; the failure is logged.

A send that reached no node delays the wallet's later transactions by up to
`NONCE_GAP_SECS`: they queue behind the gap until it is filled. Further gaps
whose sends are as old are filled on the sends that follow, one each, and a gap
is filled only by a later send. A shorter `NONCE_GAP_SECS` recovers sooner and
tolerates less lag. The lookup cannot shorten it safely.

Each send runs one more statement under the lock to read the row and one
statement after the send that writes both tables, both on the lock's connection
and by primary key. A send past the window also reads up to four stored
transactions and looks up each, two RPCs per lookup, under the lock. One send in
64 also reads the finalized count, one RPC, between the send and the write. The
table of sent transactions holds the wallet's nonces from its finalized count
up, plus those sent since the last prune. The lock's transaction needs no
extra connection. Each send that reaches `eth_sendRawTransaction` spawns one
task.

New tables reach an existing database through the object pass of
`catalyst schema migrate`. `db::bootstrap` refuses to start on a database
without `shop.relayer_nonces` or `shop.relayer_sent_nonces`, so the deployment
runs `schema migrate` before the new binary, as `infra/containers/README.md`
requires.
