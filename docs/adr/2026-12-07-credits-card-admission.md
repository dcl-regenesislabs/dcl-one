# Credits card admission

- Status: Accepted
- Date: 2026-12-07

Card purchases need a single admission rule across hosted Checkout Sessions and
direct PaymentIntents. Wallets with open or lost disputes cannot create another
card purchase; recorded wins lift that restriction without changing an operator's
claim block. Accounts in their first seven days have configurable rolling limits
of $30 per 24 hours and $100 per seven days.

Use `credits.purchases` as the durable spending reservation. Read dispute facts,
account age and current spending and insert the pending purchase in one
transaction under a per-wallet advisory lock. Release the connection before
calling Stripe, then attach its identifier to the reserved row. The request's
Stripe idempotency key uniquely identifies the reservation and preserves its
order id and full provider form body on retries. Save the immutable form before
any provider call and increment a durable attempt count before each call.
Definite Stripe client rejections release pending spending only for a single
attempt with no provider identifier;
uncertain outcomes retain it so a possibly chargeable payment stays counted.
All pending payments consume both spending windows regardless of age, including
hosted payments whose completion has not arrived. Retirement requires a confirmed
terminal provider outcome; elapsed checkout time supplies no such proof.
Cancellation and resume retire a hosted checkout only when Stripe explicitly
reports it expired and unpaid. An inconclusive expiry response is followed by a
session read; absent provider configuration or an unknown state retains the
reservation, including a completed session awaiting delayed settlement.

Account age uses the earliest available canonical peer first-profile deployment,
the recorded first credits enrollment or first settled card payment time.
Wallet creation and reservation creation provide no evidence of those events.
Keep imported disputes as admission-only facts, preserving exact identities,
outcomes and inquiries without applying financial effects again. Legacy order-only
reversals block cutover until upstream retains a complete verified Stripe listing
after the legacy activity, with real identities for known chargebacks. Never
infer dispute identities from monetary totals; matching wins clear exact facts.
Missing evidence counts as new; the node's pruned content history is not an account-age authority. The
canonical peer request has a three-second deadline and returns no age on failure.
Zero configured age days disables the spending cap. New accounts require USD
packs because no exchange rate supplies an authoritative USD charge amount.

```mermaid
sequenceDiagram
    participant Client
    participant Shop
    participant DB
    participant Stripe
    Client->>Shop: Signed purchase request
    Shop->>DB: Lock wallet, check admission, reserve or reuse purchase
    DB-->>Shop: Commit purchase and stable order id
    Shop->>Stripe: Create with the same idempotency key
    Stripe-->>Shop: Session or intent
    Shop->>DB: Attach provider identifier
    Shop-->>Client: Checkout details
```

The database workload, additive upgrade, failure semantics and validation are in
[DATABASE.md](../../DATABASE.md#credits-card-admission-workload).
