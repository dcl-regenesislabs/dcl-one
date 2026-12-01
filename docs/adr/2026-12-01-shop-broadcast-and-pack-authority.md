# ADR: Shared relayer broadcast authority

- Status: Accepted
- Date: 2026-12-01

## Context

Catalyst replicas share a database and may all serve requests that broadcast
transactions. Process memory cannot retain an operator's emergency pause
through a restart or enforce it across replicas. Relayer routing also needs
one consistent provider choice for each authorized request.

## Decision

The relayer, broker, escrow and NAME routes on every Catalyst replica read
the operator's broadcast toggle and signer preference from one
`shop.relayer_control` row. The row is initialized when its table is created;
starting a process or repeating a schema migration preserves the operator's
choice. Changes and their `ops.admin_audit` records commit together through
`shared::audit::record`. Audit attributes the authenticated shared bearer to
`token:economy-admin`, never to a caller-supplied operator name.

Reads and edits have a three-second client deadline, with transaction-local
SQL limits of two seconds for lock acquisition and 2.5 seconds per statement.
These settings do not leak to the next pool borrower. Missing or unavailable
control state refuses new authorization. If an edit cannot confirm its commit,
its outcome may be unknown; the operator must re-read `GET /v1/admin/relayer`
before retrying.

A successful control read is the authorization boundary. Turning broadcasting
off prevents later authorizations; an operation already authorized may finish
its external calls. The control does not cancel transactions submitted to a
chain. The meta-transaction handler captures its provider once after reserving
quota and passes that choice to dispatch without a second control read. A
refused authorization releases the reservation and reports `not_sent`.
Broker, escrow and NAME operations require their configured direct signer and
check enabled independently of the preference. The signer used by
`shop::credits::settlement::Revoker` is independent of this control.

The toggle and signer routes deliberately remain emergency authority with
`DATA_WRITES_ENABLED=false` and `OPS_WRITES_ENABLED=false`. They require
`CATALYRST_ECONOMY_ADMIN_TOKEN` and atomically write the control and audit,
affecting every replica sharing the database. A process without this credential
has no relayer operator authority. Write gates alone do not remove it.

A local meta-transaction provider requires signature verification through its
RPC even while broadcasting is disabled or its signer preference is unavailable.
An operator change cannot turn skipped verification into an authorized send.
An upstream-only relay leaves that verification to its upstream.

## Consequences

Authoritative reads work across processes without a notification subscriber or
background refresh dependency. Each authorization adds one bounded control
lookup. Production latency and throughput must be measured under the
deployment's workload. Database unavailability prevents new broadcasts.

An existing database receives the control table and initial row through the
additive schema object pass. Drain older serving binaries before relying on
the shared control: those binaries use their own process flags and do not obey
this row. An operator's pre-upgrade in-memory setting is not recoverable from
the database; establish the intended durable setting before reopening broadcasts.
