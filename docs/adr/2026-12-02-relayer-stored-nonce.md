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

## Decision

`shop.relayer_nonces` keeps one row per chain and lowercase relayer address:
`last_nonce`, the highest nonce a send was attempted with; `max_pending`, the
highest `pending` count read for the wallet; and `pending_rose_at`, the database
clock (`clock_timestamp()`) when that count last rose or a send was last signed
at it. The row is read and
written only in the nonce lock's transaction, so its writes commit when the lock
is released. A session that ends early loses them with the lock.

Under the lock, with `p` the `pending` count:

- `max_pending` and `pending_rose_at` are updated when `p > max_pending`;
- with no row, or `p > last_nonce`, the nonce is `p`;
- otherwise, while `pending_rose_at` is within `NONCE_GAP_SECS` (120 s) of the
  database clock, the node is taken as lagging and the nonce is
  `last_nonce + 1`;
- otherwise, the count has not risen for the whole window. The stored nonce is
  taken as a send that reached no node, and the nonce is `p`, which fills the
  gap. A warning is logged.

`last_nonce` advances (`GREATEST`, never back) once `eth_sendRawTransaction`
was attempted, whatever it answered, including an indeterminate failure. It does
not advance when the send definitely did not go out: an error before the send,
a lock session that ended before the send, or a node refusal of a transaction it
does not hold (answered as not sent). A recorded send advances it once its
recorded bytes were sent, because a resume re-sends those bytes at that nonce.
`rebroadcast` allocates no nonce and writes nothing.

A send signed at the `pending` count also sets `pending_rose_at` to the database
clock. This includes a gap fill. The window then always runs from the last
such send. A lagging count read right after one is taken as lag, not as a gap,
even when the count had stopped rising long before. It also means a wallet
fills at most one gap per window. A send at `last_nonce + 1` leaves the window
running, so a gap behind a busy wallet is still filled.

A signer without a pool (unit tests) takes no lock and stores nothing. It signs
at the `pending` count, as before.

## Consequences

This narrows the window in which two transactions share a nonce. It does not
close it. Two transactions can still be signed with one nonce:

- when a backend lags by more than `NONCE_GAP_SECS`, so a gap fill signs a nonce
  that a send the backend has not seen already holds;
- when a process crashes, or its send is cancelled, after
  `eth_sendRawTransaction` and before the lock transaction commits. The
  advanced nonce is then lost and the next send reads `pending` alone;
- when the stored write fails after the send; the failure is logged.

A send that reached no node delays the wallet's later transactions by up to
`NONCE_GAP_SECS`: they queue behind the gap until it is filled. Each further
gap takes one more window.

Each send runs one more statement under the lock to read the row and one upsert
after the send, both on the lock's connection and by primary key. The lock's
transaction now writes a row. It needs no extra connection.
