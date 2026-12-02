# ADR: Credit pack purchase authority

- Status: Accepted
- Date: 2026-12-01

## Context

Each Catalyst process caches its display list of credit packs. An administrator
can reprice or deactivate a pack through a different process, so that list is
not an authority for a new purchase. A buyer needs the admitted terms before
confirming a PaymentIntent, and a payment already offered must keep its terms
after subsequent catalogue edits.

## Decision

New Checkout Sessions, PaymentIntents and mock purchases read the current active
pack by its PostgreSQL primary key. A successful read admits that price,
currency and quantity of credits. An edit committed afterward does not change
the admitted terms. The same pack supplies the Stripe request and pending
purchase row. PaymentIntent responses include `priceCents`, `currency` and
`credits`; clients display these admitted terms before confirming payment.
The display listing keeps its existing cache lifetime.

The read has a three-second client deadline. Its transaction sets a 2.5-second
statement timeout and a two-second lock timeout locally, so a blocked read
cannot hold a backend for the pool's longer default statement timeout. The
transaction ends before contacting Stripe, and its settings do not affect the
next pool borrower. Failed or timed-out authority reads refuse admission and
are logged.

Settlement validates the amount and credits saved in `credits.purchases`,
including purchases admitted before a price change or deactivation. Existing
Stripe idempotency keys and the purchase persistence sequence are preserved.

## Consequences

Pack admission adds one indexed lookup and a short transaction per purchase.
There is no additional table, index, pool or notification subscriber. Production
latency and throughput must be measured under the deployment's workload.

A cached display price may differ from the admitted price. PaymentIntent
consumers must use the returned terms for confirmation; Checkout Sessions show
the admitted terms through Stripe. This decision does not add a durable offer
before contacting Stripe or change recovery when Stripe succeeds before
purchase persistence fails.

## Deployment order

Upgrade every serving API replica before publishing or enabling clients that
require the admitted terms. Drain older replicas before relying on a response
that contains `priceCents`, `currency` and `credits`. These fields are required
in the generated contract; a response from an older server lacks them.

The Shop API wrapper returns the parsed response body with a TypeScript type
assertion; it does not validate the response against the generated Zod schema.
Consumers must check the admitted terms before confirmation. Missing terms
must refuse confirmation instead of falling back to the display memo.
