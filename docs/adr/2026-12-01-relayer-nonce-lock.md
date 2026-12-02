# ADR: Relayer nonces are allocated under a PostgreSQL advisory lock

Status: Accepted; amended by [The relayer stores its last nonce and fills gaps after a window](2026-12-02-relayer-stored-nonce.md)

## Context

Shop signs transactions locally with a relayer key (`DirectSigner`): the
Polygon relay and broker signer, the Ethereum NAMEs signer, and the credits
revoker. Each send estimates gas, reads the wallet's `pending` transaction count
as its nonce, signs, optionally records the signed bytes, then calls
`eth_sendRawTransaction`.

An in-process mutex (`send_lock`) serialized those steps for one signer in one
process. Several Catalyst processes can hold the same key. Two of them can read
the same `pending` count and sign two different transactions with one nonce. A
node keeps one and drops or replaces the other, even if its caller was already
told the send succeeded.

## Decision

Every send that allocates a nonce holds a PostgreSQL advisory lock for the
wallet on that chain. It holds the lock from the `pending` read through
signing, the caller's `record` step and `eth_sendRawTransaction`. This applies
to `send_meta_transaction`, `send_direct_call` and `send_direct_call_recorded`.
`rebroadcast` allocates no nonce, but it re-sends a recorded transaction under
the same lock. Under the lock, it does not send the recorded bytes when the
`pending` count has passed their nonce and the node does not know them: another
transaction holds that nonce, and finality decides the recorded one.

- The lock is `pg_advisory_xact_lock(hashtextextended('relayer-nonce:' ||
  chain_id || ':' || lowercase address, 0))`. It is taken in a dedicated
  transaction on one connection of the process's shared pool. The transaction
  ends after the send returns, or rolls back when its connection is returned or
  closed if the send is cancelled. A session lock is not used, because a pooled
  connection can outlive a forgotten unlock.
- The process mutex is still taken first, so a process parks at most one pool
  connection per signer.
- The lock transaction sets its own `idle_in_transaction_session_timeout` to
  5 minutes. The pool's 30 second default could end the session, and release
  the lock, during a slow critical section of about six RPCs at the 10 second
  RPC timeout, plus `record`. A hung process still frees the wallet within the
  5 minute bound.
- Right before sending, the signer checks that the lock's session is still
  alive. If it is not, the signer does not send. A plain send answers
  `RelayerFailed`, because nothing went out. A recorded send answers
  `RelayerTimeout`, and the existing resume path sends the recorded bytes.
- If the lock cannot be taken (pool exhausted, database down, wait past the
  statement timeout), the signer sends nothing and answers `RelayerFailed`. It
  never falls back to the process mutex alone.
- The pool is injected with `DirectSigner::with_nonce_lock`. Every production
  constructor passes the shared pool: `evm::State::new` for the relay and NAMEs
  signers, and `credits::settlement::Revoker::new` for the revoker. A signer
  built without a pool, as in unit tests, keeps the process-only behavior.

## Consequences

Processes that share a key and a chain take distinct nonces as long as the
node's `pending` count includes a transaction once `eth_sendRawTransaction` has
accepted it (the [stored nonce](2026-12-02-relayer-stored-nonce.md) relaxes
this to a bounded lag). That has always been required inside one process. Signers that
read `pending` from different RPC endpoints are serialized but can still
disagree, so a CREDITS_TRIAL_MODE deployment still refuses one key for both the
revoker and the relay.

Relayer throughput for one wallet is one send at a time across all processes,
as it already was within one process. Each signer that is sending or waiting
holds one extra pool connection. A recorded send needs a second connection for
its `record` step. Every `send_direct_call_recorded` caller's `record` step runs
under the lock and writes its claim row through the pool. It must not wait on
another send of the same signer, so the lock adds no lock cycle.

A load-balanced RPC endpoint whose backends lag one another can return a stale
`pending` count. The [stored nonce](2026-12-02-relayer-stored-nonce.md) keeps
the last nonce sent under this lock and narrows that case. It does not close
it.
