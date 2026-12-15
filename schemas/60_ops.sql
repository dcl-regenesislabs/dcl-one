-- Catalyst v2: the operator plane and the remaining services: credits (the
-- Marketplace Credits ledger, Stripe purchases, carts, checkouts and
-- authorizations) and ops (the ONE operator audit).
--
-- Designed from the workload, not copied: the old crates' databases
-- (`credits`, the server's own) collapse into two schemas of `catalyst`.
-- Sources: catalyrst-credits/migrations 0001..0021, the old server's
-- admin_audit (catalyrst-server/src/admin/audit.rs).
--
-- Conventions, as in the other files: wallet addresses are lowercase 0x + 40
-- hex text where this node writes them (CHECKed); every timestamp is
-- `timestamp without time zone` holding UTC (the pool pins TimeZone=UTC; the
-- old tables were timestamptz); the current time is a bind parameter in
-- every due, expiry, window and purge predicate, never in an index
-- predicate; credits amounts are numeric (never a float in SQL or Rust), wei
-- is numeric(78,0). No FK crosses a schema: `credits.ledger.admin_audit_id`
-- names an `ops.admin_audit` row and `credits.fulfillment_outbox.external_ref`
-- an economy broker purchase, reconciled on read.
--
-- Authority: the credits ledger, checkouts, authorizations and the operator
-- audit use the owning route's write gate (OPS_WRITES_ENABLED defaults false;
-- 503 envelope like src/social/writes.rs). Emergency relayer toggle/signer
-- routes deliberately write shop.relayer_control and this audit even with
-- DATA_WRITES_ENABLED and OPS_WRITES_ENABLED off, behind the economy bearer.
-- Their committed control applies to every replica sharing this database.
-- The former `telemetry` schema (the Sentry/Segment sink and its console) is
-- retired: a database stamped before the removal drops it through
-- schemas/releases/telemetry-retired.sql; client telemetry goes to Segment.
--
-- Domain agents append ONLY inside the `-- ==== section: ... ====` blocks at
-- the end, after re-reading this file.

CREATE SCHEMA credits;
CREATE SCHEMA ops;

-- Each serve replaces its diagnostic snapshot as a unit. This is not job authority.
CREATE TABLE ops.process_jobs (
    process_id uuid PRIMARY KEY,
    process_label text NOT NULL CHECK (length(process_label) <= 256),
    sampled_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', clock_timestamp()),
    jobs jsonb NOT NULL CHECK (jsonb_typeof(jobs) = 'array' AND jsonb_array_length(jobs) <= 512 AND octet_length(jobs::text) <= 4194304),
    truncated boolean NOT NULL DEFAULT false
);
CREATE INDEX process_jobs_sampled_at_idx ON ops.process_jobs (sampled_at);

-- The fencing generation of each fleet job lease (`catalyst-jobs`, `Leases`).
-- The process that takes a lease raises `generation` on the session holding
-- the lease's advisory lock; a transaction of a pass run under that lease
-- reads its row FOR SHARE just before it commits and refuses a generation
-- other than its own, so no write of a pass commits after its successor's
-- claim. One row per lease name ever taken in a namespace. `name_hash` is the
-- name's 32-bit lock key (`hashtext(name)`): two names of a namespace with one
-- key would share one lock, and the second to claim is refused. `backend_pid`
-- and `claimed_at` are diagnostics only.
CREATE TABLE ops.job_lease_fence (
    namespace text NOT NULL,
    name text NOT NULL,
    name_hash integer NOT NULL,
    generation bigint NOT NULL CHECK (generation > 0),
    backend_pid integer NOT NULL,
    claimed_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', clock_timestamp()),
    PRIMARY KEY (namespace, name),
    CONSTRAINT job_lease_fence_one_name_per_lock_key UNIQUE (namespace, name_hash)
);

-- Rate limit buckets every process of the node shares
-- (`shared::fleet_limit`): one row per (limit, key) that has spent tokens.
-- `full_at` is when the bucket is back to full, so a row whose `full_at` has
-- passed and no row are the same bucket; the sweep deletes those. One
-- conditional upsert per admitted spend, by primary key; the index orders
-- the sweep. Rows are disposable: losing them re-opens the budgets once. The
-- database clock supplies the time, so processes share it. No FK: a key is
-- a wallet, a client address or a pair the limit's owner names.
-- Unlogged: a spend then waits for no write-ahead log flush, which was most
-- of its cost. The table is empty after a crash or a failover: a promoted
-- replica starts with no buckets.
CREATE UNLOGGED TABLE ops.rate_limit_buckets (
    scope text NOT NULL,
    key text NOT NULL,
    full_at timestamp without time zone NOT NULL,
    CONSTRAINT rate_limit_buckets_pkey PRIMARY KEY (scope, key),
    CONSTRAINT rate_limit_buckets_scope_check CHECK (length(scope) BETWEEN 1 AND 64),
    CONSTRAINT rate_limit_buckets_key_check CHECK (octet_length(key) <= 512)
);
CREATE INDEX rate_limit_buckets_full_at_idx ON ops.rate_limit_buckets (full_at);

-- ══════════════════════════════════════════════════════════════════════════
-- credits
-- ══════════════════════════════════════════════════════════════════════════

-- One row per wallet that touched the program: the old user_program
-- (enrolment) and user_credits (balance) rows shared the key and always
-- moved together, so they are one row. `available` is the TOTAL spendable
-- balance and `earned_available` the slice that came from claims; both are
-- projections of `ledger` (signed sum per bucket) written in the SAME
-- transaction as the ledger row, under `SELECT ... FOR UPDATE` on this row
-- (the wallet lock every spend, grant, refund, revoke and authorization
-- takes); the reconciler asserts the equality and records any drift as an
-- explicit adjustment ledger row rather than tolerating it. Earned credits
-- no longer expire (old migration 0017), so no expiry column.
CREATE TABLE credits.wallets (
    address text NOT NULL,
    has_started_program boolean NOT NULL DEFAULT true,
    enrolled_at timestamp without time zone,
    available numeric NOT NULL DEFAULT 0,
    earned_available numeric NOT NULL DEFAULT 0,
    is_blocked_for_claiming boolean NOT NULL DEFAULT false,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT wallets_pkey PRIMARY KEY (address),
    CONSTRAINT wallets_address_check CHECK (address ~ '^0x[0-9a-f]{40}$'),
    CONSTRAINT wallets_available_check CHECK (available >= 0),
    CONSTRAINT wallets_earned_bound_check CHECK (earned_available >= 0 AND earned_available <= available)
);

-- The multi-accounting flag notified on the `credits.wallet_flags` channel
-- (`{action: "flag", addresses, source, ip}`, the shape the events-notifier
-- posted to the credits server's `/flag`) or posted through the admin's
-- `POST /credits/admin/flags` (the same body): one row per
-- flagged wallet with the source that raised it, the IP it reported and the
-- wallets it was linked with. The claim reads it as part of its block
-- (shop/src/credits/store.rs `is_blocked_for_claiming`): a flagged wallet
-- claims no credits and keeps spending the ones it holds. Rows never expire;
-- the admin's unflag and the operator's unblock delete them.
CREATE TABLE credits.wallet_flags (
    address text NOT NULL,
    source text NOT NULL,
    ip text,
    linked_addresses text[] NOT NULL DEFAULT '{}',
    flagged_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT wallet_flags_pkey PRIMARY KEY (address),
    CONSTRAINT wallet_flags_address_check CHECK (address ~ '^0x[0-9a-f]{40}$')
);

-- The append-only money fact: every movement of a wallet's balance, tagged
-- with the bucket it moved. credit = grant, claim, purchase, refund; debit =
-- spend, consume, expire (the sign is the kind's, `amount` is never
-- negative). `tx_ref` is the cause (a checkout id, a Stripe event id, an
-- authorization id, an operator reason key); `admin_audit_id` names the
-- ops.admin_audit row of an operator grant/revoke/refund (no FK across the
-- schema; the audit row is written first in the same transaction).
CREATE TABLE credits.ledger (
    id bigint GENERATED ALWAYS AS IDENTITY,
    address text NOT NULL,
    kind text NOT NULL,
    bucket text NOT NULL DEFAULT 'paid',
    amount numeric NOT NULL,
    tx_ref text,
    captcha_ok boolean NOT NULL DEFAULT false,
    admin_audit_id bigint,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT ledger_pkey PRIMARY KEY (id),
    CONSTRAINT ledger_address_check CHECK (address ~ '^0x[0-9a-f]{40}$'),
    CONSTRAINT ledger_kind_check CHECK (kind IN ('grant', 'claim', 'expire', 'consume', 'spend', 'purchase', 'refund')),
    CONSTRAINT ledger_bucket_check CHECK (bucket IN ('earned', 'paid')),
    CONSTRAINT ledger_amount_check CHECK (amount >= 0)
);

-- The wallet's ledger page (/admin/credits/ledger?address= ORDER BY id DESC
-- LIMIT/OFFSET) and the reconciler's per-wallet signed sums.
CREATE INDEX ledger_address_id_idx ON credits.ledger (address, id DESC);
-- The refund window: SUM(spend) - SUM(refund) of one tx_ref for one wallet
-- (refund_in_tx clamps a refund to what that cause actually debited).
CREATE INDEX ledger_tx_ref_idx ON credits.ledger (tx_ref, address) WHERE tx_ref IS NOT NULL;

-- Idempotent money writes: the three old tables (grant / spend / refund
-- idempotency) had the same columns and the same rule -- the first write
-- for a key records its result inside the write's transaction, a replay
-- returns that result without moving money -- so they are one relation
-- keyed by (scope, key). `amount` is what was REQUESTED (the replay guard
-- compares against it), `applied` what actually moved (a clamped refund),
-- `available` the balance the original answer carried.
CREATE TABLE credits.idempotency (
    scope text NOT NULL,
    idempotency_key text NOT NULL,
    address text NOT NULL,
    amount numeric NOT NULL,
    applied numeric,
    available numeric NOT NULL,
    tx_ref text,
    actor text,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT idempotency_pkey PRIMARY KEY (scope, idempotency_key),
    CONSTRAINT idempotency_scope_check CHECK (scope IN ('grant', 'spend', 'refund'))
);

-- Studios (credits-server's studios, its migration 1786700000000_studios;
-- shop/src/credits/studios.rs): scene studios that give Credits to their
-- players out of a budget an operator assigns. `studio_operators` are the
-- wallets that act for a studio. `studio_budget_entries` is the budget's
-- ledger, in USD cents (1 Credit = 10 cents): a `deposit` adds, an
-- `adjustment` moves either way, a `grant` takes and names the
-- `credits.ledger` row it credited to the player. A studio's balance is
-- the sum of its entries; new budget (any positive entry) is bounded by a
-- service-wide daily ceiling. A write's `idempotency_key` repeats with the
-- same request (`request_hash`) to answer what it wrote. `created_by` and
-- `added_by` name who wrote the row: the operator console's audit actor, or
-- the wallet of the studio operator who granted.
CREATE TABLE credits.studios (
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    name text NOT NULL,
    status text NOT NULL DEFAULT 'active',
    created_by text NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT studios_pkey PRIMARY KEY (id),
    CONSTRAINT studios_status_check CHECK (status IN ('active', 'paused'))
);

-- Names tell studios apart, so two differing only in case are one name.
CREATE UNIQUE INDEX studios_name_uidx ON credits.studios (lower(name));

CREATE TABLE credits.studio_operators (
    studio_id uuid NOT NULL,
    address text NOT NULL,
    added_by text NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT studio_operators_pkey PRIMARY KEY (studio_id, address),
    CONSTRAINT studio_operators_studio_fkey FOREIGN KEY (studio_id)
        REFERENCES credits.studios (id) ON DELETE CASCADE,
    CONSTRAINT studio_operators_address_check CHECK (address ~ '^0x[0-9a-f]{40}$')
);

-- The studios a signed-in wallet acts for.
CREATE INDEX studio_operators_address_idx ON credits.studio_operators (address);

CREATE TABLE credits.studio_budget_entries (
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    studio_id uuid NOT NULL,
    usd_cents bigint NOT NULL,
    kind text NOT NULL,
    ledger_id bigint,
    note text,
    idempotency_key text,
    request_hash text,
    created_by text NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT studio_budget_entries_pkey PRIMARY KEY (id),
    CONSTRAINT studio_budget_entries_studio_fkey FOREIGN KEY (studio_id)
        REFERENCES credits.studios (id),
    -- A granted credit is never removed: a removal fails rather than leave
    -- a budget that no longer explains where its money went.
    CONSTRAINT studio_budget_entries_ledger_fkey FOREIGN KEY (ledger_id)
        REFERENCES credits.ledger (id),
    CONSTRAINT studio_budget_entries_kind_check CHECK (
        (kind = 'deposit' AND usd_cents > 0) OR (kind = 'grant' AND usd_cents < 0)
        OR (kind = 'adjustment' AND usd_cents <> 0)),
    -- A grant always names its credit, and nothing else does.
    CONSTRAINT studio_budget_entries_ledger_check CHECK ((kind = 'grant') = (ledger_id IS NOT NULL)),
    CONSTRAINT studio_budget_entries_idempotency_check CHECK (
        (idempotency_key IS NULL) = (request_hash IS NULL))
);

-- One entry per key and studio: a repeat is answered from it.
CREATE UNIQUE INDEX studio_budget_entries_idempotency_uidx
    ON credits.studio_budget_entries (studio_id, idempotency_key) WHERE idempotency_key IS NOT NULL;
CREATE UNIQUE INDEX studio_budget_entries_ledger_uidx
    ON credits.studio_budget_entries (ledger_id) WHERE ledger_id IS NOT NULL;
-- The day's new budget, every studio together (the daily deposit ceiling).
CREATE INDEX studio_budget_entries_inflow_idx
    ON credits.studio_budget_entries (created_at) WHERE usd_cents > 0;
-- A studio's history page and its balance, read from the index alone.
CREATE INDEX studio_budget_entries_studio_idx
    ON credits.studio_budget_entries (studio_id, created_at) INCLUDE (usd_cents);

-- Scene reward programs: what ops approved for a studio's scene to pay
-- players from its authoritative server (`shop::credits::scene_rewards`).
-- A program pins a world and a base parcel and names the wallets that may
-- deploy the scene that pays there; the amount, the ceiling, the caps and the
-- rules are the program's, never the scene's. `issued_cents` is what it paid,
-- written only by a grant under the program's row lock in the transaction
-- that writes the receipt. `revision` grows with every admin change. A Genesis
-- City (`main`) program carries ops' approval of its footprint, all of it set
-- or none; an edit of the pin, the deployers or the denylist clears it.
-- Amounts are USD cents (1 Credit = 10 cents).
CREATE TABLE credits.scene_reward_programs (
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    studio_id uuid NOT NULL,
    name text NOT NULL,
    world_name text NOT NULL,
    base_parcel text NOT NULL,
    deployers text[] NOT NULL DEFAULT '{}',
    usd_cents_per_reward bigint NOT NULL,
    ceiling_cents bigint NOT NULL,
    issued_cents bigint NOT NULL DEFAULT 0,
    daily_limit integer,
    player_daily_limit integer NOT NULL DEFAULT 1,
    player_total_limit integer,
    requires_name boolean NOT NULL DEFAULT false,
    denylist text[] NOT NULL DEFAULT '{}',
    calendar_start date,
    calendar_days integer,
    calendar_grace_seconds integer NOT NULL DEFAULT 900,
    status text NOT NULL DEFAULT 'paused',
    revision integer NOT NULL DEFAULT 1,
    approved_deployers_digest text,
    approved_base_parcel text,
    approved_parcels text[],
    approved_denylist_digest text,
    approved_requires_name boolean,
    approved_validator text,
    approved_by text,
    approved_at timestamp without time zone,
    created_by text NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT scene_reward_programs_pkey PRIMARY KEY (id),
    CONSTRAINT scene_reward_programs_studio_fkey FOREIGN KEY (studio_id)
        REFERENCES credits.studios (id),
    CONSTRAINT scene_reward_programs_status_check CHECK (status IN ('active', 'paused')),
    CONSTRAINT scene_reward_programs_amounts_check CHECK (
        usd_cents_per_reward > 0 AND usd_cents_per_reward % 10 = 0
        AND ceiling_cents >= usd_cents_per_reward
        AND issued_cents >= 0 AND issued_cents <= ceiling_cents),
    CONSTRAINT scene_reward_programs_limits_check CHECK (
        (daily_limit IS NULL OR daily_limit > 0) AND player_daily_limit > 0
        AND (player_total_limit IS NULL OR player_total_limit > 0)),
    CONSTRAINT scene_reward_programs_calendar_check CHECK (
        (calendar_start IS NULL) = (calendar_days IS NULL)
        AND (calendar_days IS NULL OR calendar_days BETWEEN 1 AND 366)
        AND calendar_grace_seconds BETWEEN 0 AND 3600),
    -- Locations and wallets are compared as stored.
    CONSTRAINT scene_reward_programs_lowercase_check CHECK (
        world_name = lower(world_name) AND denylist = lower(denylist::text)::text[]
        AND deployers = lower(deployers::text)::text[]),
    CONSTRAINT scene_reward_programs_deployers_check CHECK (
        cardinality(deployers) <= 20 AND (status <> 'active' OR cardinality(deployers) > 0)),
    CONSTRAINT scene_reward_programs_approval_check CHECK (
        (approved_deployers_digest IS NULL) = (approved_base_parcel IS NULL)
        AND (approved_deployers_digest IS NULL) = (approved_parcels IS NULL)
        AND (approved_deployers_digest IS NULL) = (approved_denylist_digest IS NULL)
        AND (approved_deployers_digest IS NULL) = (approved_requires_name IS NULL)
        AND (approved_deployers_digest IS NULL) = (approved_validator IS NULL)
        AND (approved_deployers_digest IS NULL) = (approved_by IS NULL)
        AND (approved_deployers_digest IS NULL) = (approved_at IS NULL)
        AND (approved_deployers_digest IS NULL OR (world_name = 'main'
            AND cardinality(approved_parcels) > 0 AND approved_requires_name)))
);

-- A studio's programs, newest first.
CREATE INDEX scene_reward_programs_studio_idx
    ON credits.scene_reward_programs (studio_id, created_at);

-- One row per reward paid, keyed by (program, outcome, recipient): a repeat
-- is answered with it instead of paying again. It records where the reward
-- was paid (world, scene entity, base parcel) and who deployed that scene,
-- independent of where the program is pinned now, the revision it was paid
-- under and the UTC day its caps count it for. The credit is a `grant` row
-- of `credits.ledger` and a `grant` entry of the studio's budget, written in
-- the same transaction; neither is ever removed.
CREATE TABLE credits.scene_reward_receipts (
    program_id uuid NOT NULL,
    outcome_id text NOT NULL,
    recipient text NOT NULL,
    ledger_id bigint NOT NULL,
    usd_cents bigint NOT NULL,
    world_name text NOT NULL,
    scene_id text NOT NULL,
    base_parcel text NOT NULL,
    deployer text NOT NULL,
    program_revision integer NOT NULL,
    reward_day date NOT NULL,
    -- The NAME a program requiring one paid on (its token, as the NAME
    -- authority answered it, and the block it had folded through); NULL for
    -- a program requiring none.
    name_contract text,
    name_token_id text,
    name_observed_block bigint,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT scene_reward_receipts_pkey PRIMARY KEY (program_id, outcome_id, recipient),
    CONSTRAINT scene_reward_receipts_program_fkey FOREIGN KEY (program_id)
        REFERENCES credits.scene_reward_programs (id),
    CONSTRAINT scene_reward_receipts_ledger_fkey FOREIGN KEY (ledger_id)
        REFERENCES credits.ledger (id),
    CONSTRAINT scene_reward_receipts_ledger_uidx UNIQUE (ledger_id),
    CONSTRAINT scene_reward_receipts_amount_check CHECK (usd_cents > 0),
    CONSTRAINT scene_reward_receipts_wallets_check CHECK (
        recipient ~ '^0x[0-9a-f]{40}$' AND deployer ~ '^0x[0-9a-f]{40}$'),
    CONSTRAINT scene_reward_receipts_name_check CHECK (
        (name_contract IS NULL) = (name_token_id IS NULL)
        AND (name_token_id IS NOT NULL OR name_observed_block IS NULL))
);

-- The caps: a program's rewards of a day, and a player's of a day.
CREATE INDEX scene_reward_receipts_day_idx
    ON credits.scene_reward_receipts (program_id, reward_day, recipient);
-- A player's rewards over the program's life.
CREATE INDEX scene_reward_receipts_recipient_idx
    ON credits.scene_reward_receipts (program_id, recipient);
-- The receipts page, newest first.
CREATE INDEX scene_reward_receipts_created_idx
    ON credits.scene_reward_receipts (program_id, created_at);

-- The NAME tokens a program rewarded on a UTC reward day: one token pays at
-- most one reward of a program a day, whoever holds it, so a NAME passed to
-- another wallet pays nothing more that day. Written with the receipt it
-- names, under the program's row lock; never deleted.
CREATE TABLE credits.scene_reward_name_days (
    program_id uuid NOT NULL,
    reward_day date NOT NULL,
    name_contract text NOT NULL,
    name_token_id text NOT NULL,
    outcome_id text NOT NULL,
    recipient text NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT scene_reward_name_days_pkey PRIMARY KEY (program_id, reward_day, name_contract, name_token_id),
    CONSTRAINT scene_reward_name_days_receipt_fkey FOREIGN KEY (program_id, outcome_id, recipient)
        REFERENCES credits.scene_reward_receipts (program_id, outcome_id, recipient),
    CONSTRAINT scene_reward_name_days_token_check CHECK (
        name_contract ~ '^0x[0-9a-f]{40}$' AND name_token_id ~ '^[0-9]{1,78}$')
);

-- Buyable Credit packs; `credits` is the numeric Credits granted on
-- purchase, `price_cents` the fiat charge in minor units. Product
-- configuration: the four tiers at the 0.10 USD/Credit peg are seeded here
-- (the old migration 0014) and edited by /admin/credits/packs.
CREATE TABLE credits.packs (
    sku text NOT NULL,
    title text NOT NULL,
    credits numeric NOT NULL,
    price_cents bigint NOT NULL,
    currency text NOT NULL,
    active boolean NOT NULL DEFAULT true,
    sort_order integer NOT NULL DEFAULT 0,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT packs_pkey PRIMARY KEY (sku),
    CONSTRAINT packs_credits_check CHECK (credits > 0),
    CONSTRAINT packs_price_check CHECK (price_cents >= 0)
);
INSERT INTO credits.packs (sku, title, credits, price_cents, currency, active, sort_order) VALUES
    ('credits_usd_5',  'Starter',  50,   500, 'usd', true, 1),
    ('credits_usd_15', 'Plus',    150,  1500, 'usd', true, 2),
    ('credits_usd_25', 'Pro',     250,  2500, 'usd', true, 3),
    ('credits_usd_50', 'Max',     500,  5000, 'usd', true, 4);

-- Stripe delivery de-duplication: one row per event id, `processed_at`
-- stamped only after every side effect committed, so a delivery recorded
-- but not processed is re-driven on Stripe's retry (the effects are
-- idempotent through `idempotency`) and a crash between the two never drops
-- a paid customer's Credits. The webhook signature (Stripe-Signature, HMAC
-- over t.body, 5 minute tolerance) is verified before this row exists.
CREATE TABLE credits.stripe_events (
    event_id text NOT NULL,
    type text NOT NULL,
    payload jsonb,
    received_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    processed_at timestamp without time zone,
    CONSTRAINT stripe_events_pkey PRIMARY KEY (event_id)
);

-- One row per pack purchase or Credits order: a PaymentIntent (`method` =
-- 'card', the intent flow), a Checkout Session (`order_id` +
-- `stripe_checkout_session`, the explorer's order flow) or a MANA top-up
-- (`method` = 'mana', no Stripe columns). `credits` and `amount_cents` are
-- captured at creation and the webhook grants from THIS row, never from the
-- event's metadata. `refunded_cents` is the cumulative fiat clawed back
-- (charge.refunded carries a cumulative figure; each event refunds the
-- delta), `revoked_credits` the Credits removed for it, structurally bounded
-- by the grant.
CREATE TABLE credits.purchases (
    id bigint GENERATED ALWAYS AS IDENTITY,
    address text NOT NULL,
    sku text NOT NULL,
    credits numeric NOT NULL,
    amount_cents bigint NOT NULL,
    -- Packs this checkout bought; credits and amount_cents already hold the
    -- totals, so it moves no money (the reports tell 3 x pack from 1 x pack).
    quantity integer NOT NULL DEFAULT 1,
    -- The surface that opened a Checkout Session (NULL: unknown or another flow);
    -- it also chose the page Stripe returned the buyer to.
    source text,
    currency text NOT NULL,
    method text NOT NULL DEFAULT 'card',
    status text NOT NULL DEFAULT 'pending',
    order_id text,
    stripe_payment_intent text,
    stripe_checkout_session text,
    stripe_event_id text,
    card_request_key text,
    card_checkout boolean,
    paid_at timestamp without time zone,
    card_provider_params text,
    card_provider_attempts integer,
    refunded_cents bigint NOT NULL DEFAULT 0,
    revoked_credits numeric NOT NULL DEFAULT 0,
    failure_reason text,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT purchases_pkey PRIMARY KEY (id),
    CONSTRAINT purchases_address_check CHECK (address ~ '^0x[0-9a-f]{40}$'),
    CONSTRAINT purchases_status_check
        CHECK (status IN ('pending', 'paid', 'refunded', 'disputed', 'failed', 'abandoned')),
    CONSTRAINT purchases_refunded_bound_check CHECK (refunded_cents >= 0 AND refunded_cents <= amount_cents),
    CONSTRAINT purchases_revoked_bound_check CHECK (revoked_credits >= 0 AND revoked_credits <= credits),
    CONSTRAINT purchases_quantity_check CHECK (quantity >= 1),
    CONSTRAINT purchases_source_check CHECK (source IN ('website', 'client', 'builder'))
);

-- The webhook's lookups: one purchase per PaymentIntent / Checkout Session /
-- order id (NULL for the flows that have none).
CREATE UNIQUE INDEX purchases_payment_intent_uidx ON credits.purchases (stripe_payment_intent)
    WHERE stripe_payment_intent IS NOT NULL;
CREATE UNIQUE INDEX purchases_checkout_session_uidx ON credits.purchases (stripe_checkout_session)
    WHERE stripe_checkout_session IS NOT NULL;
CREATE UNIQUE INDEX purchases_order_id_uidx ON credits.purchases (order_id) WHERE order_id IS NOT NULL;
-- The reconciler's paid-vs-granted sums per wallet and /admin/credits/purchases?address=.
CREATE INDEX purchases_address_idx ON credits.purchases (address, id DESC);
CREATE UNIQUE INDEX purchases_card_request_uidx ON credits.purchases (card_request_key)
    WHERE card_request_key IS NOT NULL;

-- Admission-only imported dispute facts. They never drive ledger reversals.
CREATE TABLE credits.imported_card_disputes (
    payment_intent text NOT NULL,
    dispute_id text NOT NULL,
    outcome text,
    inquiry boolean NOT NULL,
    updated_at timestamp without time zone NOT NULL,
    PRIMARY KEY (payment_intent, dispute_id)
);

-- The purchase receipt email: one row per Stripe purchase, written in the
-- transaction that grants it (`credits/receipts.rs`), so a grant that rolls
-- back leaves none and a redelivered event adds none. The
-- `credits-purchase-receipts` job sends it after the commit. `buyer_email` is
-- the address the buyer typed into Checkout when the settling event carried
-- it; a terminal row drops it.
CREATE TABLE credits.purchase_receipts (
    purchase_id bigint NOT NULL,
    buyer_email text,
    status text NOT NULL DEFAULT 'pending',
    attempts integer NOT NULL DEFAULT 0,
    next_attempt_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    last_error text,
    provider_message_id text,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    sent_at timestamp without time zone,
    CONSTRAINT purchase_receipts_pkey PRIMARY KEY (purchase_id),
    CONSTRAINT purchase_receipts_purchase_fkey FOREIGN KEY (purchase_id)
        REFERENCES credits.purchases (id) ON DELETE CASCADE,
    CONSTRAINT purchase_receipts_status_check CHECK (status IN ('pending', 'sent', 'failed', 'skipped')),
    CONSTRAINT purchase_receipts_attempts_check CHECK (attempts >= 0),
    CONSTRAINT purchase_receipts_email_check CHECK (status = 'pending' OR buyer_email IS NULL)
);

-- The worker's due set: WHERE status = 'pending' AND next_attempt_at <= now
-- ORDER BY next_attempt_at, purchase_id LIMIT 50 FOR UPDATE SKIP LOCKED.
CREATE INDEX purchase_receipts_due_idx ON credits.purchase_receipts (next_attempt_at, purchase_id)
    WHERE status = 'pending';

-- Stripe reversals per PaymentIntent, recorded whether or not its purchase is
-- credited yet: Stripe does not order deliveries, so a `charge.refunded` or
-- `charge.dispute.*` can arrive before the settlement that credits the
-- purchase. The webhook writes it under the PaymentIntent's advisory lock and
-- the grant applies it in its own transaction (same lock), bounded by the
-- purchase. `refunded_cents` is the highest cumulative `amount_refunded`
-- seen; `disputed` latches on the first dispute. One row per reversed
-- PaymentIntent (refunds and disputes are rare), read by primary key once
-- per grant; no foreign key, since the purchase may not be linked yet.
CREATE TABLE credits.payment_reversals (
    payment_intent text NOT NULL,
    refunded_cents bigint NOT NULL DEFAULT 0,
    disputed boolean NOT NULL DEFAULT false,
    dispute_id text,
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT payment_reversals_pkey PRIMARY KEY (payment_intent),
    CONSTRAINT payment_reversals_refunded_check CHECK (refunded_cents >= 0)
);

-- What a dispute's reversal took from a credited purchase, written in the
-- transaction that moves the purchase to `disputed`: its refund state before
-- the dispute and the Credits the wallet actually lost, per bucket (a
-- shortfall the buyer had already spent is not in `removed_*`). A won
-- dispute (`charge.dispute.closed`, status `won`) puts back exactly that and
-- stamps `restore_event_id` in the same transaction, so a redelivered or
-- second closure restores nothing. One row per purchase: a purchase is
-- disputed only from `paid`, and a restored row is overwritten if it is
-- disputed again. Read by primary key once per won dispute.
CREATE TABLE credits.dispute_revocations (
    purchase_id bigint NOT NULL,
    dispute_id text,
    refunded_cents_before bigint NOT NULL,
    revoked_credits_before numeric NOT NULL,
    removed_paid numeric NOT NULL,
    removed_earned numeric NOT NULL,
    revoke_event_id text NOT NULL,
    restore_event_id text,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    restored_at timestamp without time zone,
    CONSTRAINT dispute_revocations_pkey PRIMARY KEY (purchase_id),
    CONSTRAINT dispute_revocations_purchase_fkey FOREIGN KEY (purchase_id)
        REFERENCES credits.purchases (id) ON DELETE CASCADE,
    CONSTRAINT dispute_revocations_before_check
        CHECK (refunded_cents_before >= 0 AND revoked_credits_before >= 0),
    CONSTRAINT dispute_revocations_removed_check CHECK (removed_paid >= 0 AND removed_earned >= 0),
    CONSTRAINT dispute_revocations_restored_check CHECK ((restore_event_id IS NULL) = (restored_at IS NULL))
);

-- The dispute Stripe closed as `won` for a PaymentIntent, written under the
-- PaymentIntent's advisory lock whether or not its purchase is credited yet:
-- a later `charge.dispute.created` / `funds_withdrawn` of the same dispute
-- (Stripe does not order deliveries) revokes nothing, and a grant that lands
-- after it does not apply the dispute `payment_reversals` latched. Stripe
-- wins are retained separately by dispute identity. No foreign key, for
-- the same reason as `payment_reversals`.
CREATE TABLE credits.dispute_wins (
    payment_intent text NOT NULL,
    dispute_id text NOT NULL,
    event_id text NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT dispute_wins_pkey PRIMARY KEY (payment_intent, dispute_id)
);

-- One open cart per wallet; the address is the natural key.
CREATE TABLE credits.carts (
    id bigint GENERATED ALWAYS AS IDENTITY,
    address text NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT carts_pkey PRIMARY KEY (id),
    CONSTRAINT carts_address_key UNIQUE (address),
    CONSTRAINT carts_address_check CHECK (address ~ '^0x[0-9a-f]{40}$')
);

-- A cart line, identified by (collection, item_id): the item id alone is a
-- per-collection blockchain index (nearly every collection has an item "0"),
-- which the old UNIQUE (cart_id, item_id) got wrong. `unit_price_credits`
-- is the server price captured at add time and re-computed at checkout; the
-- client's price is never read.
CREATE TABLE credits.cart_items (
    id bigint GENERATED ALWAYS AS IDENTITY,
    cart_id bigint NOT NULL,
    collection text NOT NULL,
    item_id text NOT NULL,
    urn text NOT NULL,
    category text NOT NULL,
    qty integer NOT NULL DEFAULT 1,
    unit_price_credits numeric NOT NULL,
    added_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT cart_items_pkey PRIMARY KEY (id),
    CONSTRAINT cart_items_cart_fkey FOREIGN KEY (cart_id) REFERENCES credits.carts (id) ON DELETE CASCADE,
    CONSTRAINT cart_items_line_key UNIQUE (cart_id, collection, item_id),
    CONSTRAINT cart_items_collection_check CHECK (collection ~ '^0x[0-9a-f]{40}$'),
    CONSTRAINT cart_items_qty_check CHECK (qty > 0),
    CONSTRAINT cart_items_price_check CHECK (unit_price_credits >= 0)
);

-- One row per checkout attempt, keyed by the client's Idempotency-Key so a
-- retried POST /checkout re-finds its row instead of debiting twice.
-- `total_credits` is the server-priced total debited ONCE (reject-if-short,
-- never a clamp) as the ledger spend row `ledger_id`; the outbox below then
-- fulfils each unit asynchronously. 'reversing' freezes a checkout whose
-- line failed terminally while the undelivered portion is refunded; it
-- resolves to 'reversed' (nothing delivered) or 'failed' (partial).
CREATE TABLE credits.checkouts (
    id bigint GENERATED ALWAYS AS IDENTITY,
    idempotency_key text NOT NULL,
    address text NOT NULL,
    total_credits numeric NOT NULL DEFAULT 0,
    status text NOT NULL DEFAULT 'reserving',
    ledger_id bigint,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT checkouts_pkey PRIMARY KEY (id),
    CONSTRAINT checkouts_idempotency_key_key UNIQUE (idempotency_key),
    CONSTRAINT checkouts_address_check CHECK (address ~ '^0x[0-9a-f]{40}$'),
    CONSTRAINT checkouts_status_check
        CHECK (status IN ('reserving', 'debited', 'fulfilling', 'fulfilled', 'failed', 'reversing', 'reversed')),
    CONSTRAINT checkouts_total_check CHECK (total_credits >= 0)
);

-- /admin/credits/checkouts?address= and the wallet's own checkout history, newest first.
CREATE INDEX checkouts_address_id_idx ON credits.checkouts (address, id DESC);
CREATE INDEX checkouts_reversing_idx ON credits.checkouts (id) WHERE status = 'reversing';

-- The fulfilment outbox of the retired server cart: one row per charged UNIT
-- (a line of qty N is N rows, one broker buy each). No code writes or drains
-- it any more; it stays until a release drops it. `mode` selected the economy
-- broker path; `token_id` + `basis_wei` pin a
-- secondary listing (MarketplaceV2 binds both on-chain, so fulfilment can
-- never pay a different amount than the buyer was charged for), `trade_id`
-- pins a v3 signed trade (re-fetched from shop.trades and checked
-- still open at fulfilment); `external_ref` is the broker's purchase
-- reference once confirmed. SUM(unit_price_credits) over a checkout's rows
-- equals its total_credits by construction.
CREATE TABLE credits.fulfillment_outbox (
    id bigint GENERATED ALWAYS AS IDENTITY,
    checkout_id bigint NOT NULL,
    item_id text NOT NULL,
    collection text NOT NULL,
    urn text NOT NULL,
    token_id text,
    trade_id text,
    basis_wei numeric(78,0),
    unit_price_credits numeric NOT NULL,
    mode text NOT NULL,
    status text NOT NULL DEFAULT 'pending',
    attempts integer NOT NULL DEFAULT 0,
    last_error text,
    external_ref text,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT fulfillment_outbox_pkey PRIMARY KEY (id),
    CONSTRAINT fulfillment_outbox_checkout_fkey FOREIGN KEY (checkout_id) REFERENCES credits.checkouts (id),
    CONSTRAINT fulfillment_outbox_collection_check CHECK (collection ~ '^0x[0-9a-f]{40}$'),
    CONSTRAINT fulfillment_outbox_mode_check CHECK (mode IN ('primary', 'secondary', 'trade')),
    CONSTRAINT fulfillment_outbox_status_check CHECK (status IN ('pending', 'sent', 'confirmed', 'failed')),
    CONSTRAINT fulfillment_outbox_attempts_check CHECK (attempts >= 0)
);

-- The worker's due set: pending rows (attempts < $max, joined to a
-- 'fulfilling' checkout by PK) claimed one at a time FOR UPDATE SKIP LOCKED
-- in id order; the index holds only the waiting rows.
CREATE INDEX fulfillment_outbox_pending_idx ON credits.fulfillment_outbox (id) WHERE status = 'pending';
-- A checkout's lines (the checkout view, compensation, the confirmed sum the reconciler checks).
CREATE INDEX fulfillment_outbox_checkout_idx ON credits.fulfillment_outbox (checkout_id, id);
-- The escrow grant lookup by broker reference, from the retired server cart; nothing reads it now.
CREATE INDEX fulfillment_outbox_external_ref_idx ON credits.fulfillment_outbox (external_ref)
    WHERE external_ref IS NOT NULL;

-- One ephemeral credit (src/shop/credits/{authorize,batch,settlement}.rs;
-- docs/shop/CREDIT-HASH.md, CONTRACTS.md): a settlement group of up to 30
-- lines (`authorization_lines`) pledged as ONE signed credit whose salt is
-- `id`. `usd_cents` is the charged total (each line's quote rounded up to a
-- whole credit), `quoted_cents` the quoted total the signed value is sized
-- from (the oracle rate `oracle_rate` at `oracle_decimals`, the buffer and
-- the cap headroom), `amount_wei` the signed value, `contract` the
-- CreditsManager and `chain_id` its chain, `credit_hash` the contract's
-- identity of the credit (the revocation key; the indexed `_creditId` of
-- CreditUsed), `expires_at` the credit's expiry in the row clock (the
-- signed `expiresAt` is its unix SECONDS). A pledge counts against the
-- balance while it is `authorized` or `retired` (the buyer cancelled it,
-- which is not proof the signed credit became unspendable); the sweep moves
-- both to `released`/`expired` only once the CreditUsed index has read the
-- chain past the expiry (`usage_index_cursor.folded_block_time`), and the
-- settlement pass moves any of them to `consumed` when a CreditUsed log
-- names the salt, however late. `submitted_tx_hash` is the transaction the
-- client reported submitting the credit in: a fact about an attempt, never
-- a verdict (the outcome is `status` and `usage_settlements`).
CREATE TABLE credits.authorizations (
    id text NOT NULL,
    address text NOT NULL,
    usd_cents bigint NOT NULL,
    amount_wei numeric(78,0) NOT NULL,
    trade_id text,
    contract_address text,
    item_id text,
    source text,
    status text NOT NULL DEFAULT 'authorized',
    idempotency_key text,
    expires_at timestamp without time zone NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    chain_id bigint,
    contract text,
    credit_hash text,
    quoted_cents bigint,
    oracle_rate numeric(78,0),
    oracle_decimals smallint,
    submitted_tx_hash text,
    submitted_at timestamp without time zone,
    retired_at timestamp without time zone,
    consumed_at timestamp without time zone,
    -- A request that names its purchase (operationId) keeps what it asked for, so the same
    -- operation with other lines is refused (src/credits/handlers/authorize.rs).
    request_digest text,
    CONSTRAINT authorizations_pkey PRIMARY KEY (id),
    CONSTRAINT authorizations_address_check CHECK (address ~ '^0x[0-9a-f]{40}$'),
    CONSTRAINT authorizations_status_check CHECK (status IN ('authorized', 'retired', 'released', 'consumed', 'expired')),
    CONSTRAINT authorizations_usd_check CHECK (usd_cents > 0),
    CONSTRAINT authorizations_credit_hash_check CHECK (credit_hash IS NULL OR credit_hash ~ '^0x[0-9a-f]{64}$'),
    CONSTRAINT authorizations_submitted_tx_check CHECK (submitted_tx_hash IS NULL OR submitted_tx_hash ~ '^0x[0-9a-f]{64}$')
);

-- The idempotent reserve (the client's key, one authorization per key).
CREATE UNIQUE INDEX authorizations_idempotency_key_uidx ON credits.authorizations (idempotency_key)
    WHERE idempotency_key IS NOT NULL;
-- The outstanding budget: SUM(usd_cents) WHERE address = $1 AND status IN
-- ('authorized', 'retired'), the wallet's own list and the purchases
-- history (address, newest first).
CREATE INDEX authorizations_address_status_expiry_idx ON credits.authorizations (address, status, expires_at);
-- The expiry sweep (status IN ('authorized', 'retired') AND expires_at <= $bound), run by the fulfilment tick.
CREATE INDEX authorizations_expiry_idx ON credits.authorizations (expires_at) WHERE status IN ('authorized', 'retired');
-- The purchases history: the buyer's groups newest first, keyset on (created_at, id).
CREATE INDEX authorizations_address_created_idx ON credits.authorizations (address, created_at DESC, id);

-- The lines of one credit, in request order: what each line bought (the
-- payment rule's derivation: `sale_kind`/`asset_kind` are what
-- shop::policy derived from the mirrors and the decoded order, never a
-- client flag), what it was quoted and charged. A collection's publication
-- fee is one line (`publication_fee`, `collection`, the contract the
-- collection deploys at). SUM(charged_cents) over a
-- credit's lines equals the credit's usd_cents by construction (the
-- reconciler checks it). Lines share their credit's lifecycle: a group is
-- settled, retired or expired as one.
CREATE TABLE credits.authorization_lines (
    authorization_id text NOT NULL,
    position integer NOT NULL,
    quoted_cents bigint NOT NULL,
    charged_cents bigint NOT NULL,
    sale_kind text NOT NULL,
    asset_kind text NOT NULL,
    asset_chain_id bigint NOT NULL,
    asset_contract text NOT NULL,
    asset_item_id numeric(78,0),
    asset_token_id numeric(78,0),
    trade_id text,
    contract_address text,
    item_id text,
    registered_name text,
    CONSTRAINT authorization_lines_pkey PRIMARY KEY (authorization_id, position),
    CONSTRAINT authorization_lines_authorization_fkey FOREIGN KEY (authorization_id)
        REFERENCES credits.authorizations (id) ON DELETE CASCADE,
    CONSTRAINT authorization_lines_quoted_check CHECK (quoted_cents > 0),
    CONSTRAINT authorization_lines_charged_check CHECK (charged_cents >= quoted_cents AND charged_cents % 10 = 0),
    CONSTRAINT authorization_lines_sale_kind_check CHECK (sale_kind IN ('primary_mint', 'primary_name_registration', 'publication_fee')),
    CONSTRAINT authorization_lines_asset_kind_check CHECK (asset_kind IN ('wearable', 'emote', 'name', 'collection')),
    CONSTRAINT authorization_lines_asset_contract_check CHECK (asset_contract ~ '^0x[0-9a-f]{40}$'),
    CONSTRAINT authorization_lines_position_check CHECK (position >= 0 AND position < 30)
);

-- One ledger effect per CreditUsed log: the exact-once key of settlement
-- (src/shop/credits/settlement.rs). The first log of a salt settles the
-- purchase (`kind = 'purchase'`: the credit's charged usd_cents, the debit
-- the group was quoted); any later log of the same salt is a remainder the
-- buyer spent directly (`kind = 'remainder'`: `value_wei` at the credit's
-- oracle rate, rounded up to whole credits), charged like the purchase so
-- no signed value is ever free (docs/shop/CONTRACTS.md, "No spendable
-- remainder"). `tx_ref` is the ledger spend's reference
-- (`credit-used:<salt>:<block>:<log>`); a replay finds this row and moves
-- nothing. A debit the balance could not cover has no row and is retried by
-- the reconciler.
CREATE TABLE credits.usage_settlements (
    chain_id bigint NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    authorization_id text NOT NULL,
    address text NOT NULL,
    kind text NOT NULL,
    value_wei numeric(78,0) NOT NULL,
    debited_credits numeric NOT NULL,
    tx_ref text NOT NULL,
    settled_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT usage_settlements_pkey PRIMARY KEY (chain_id, block_number, log_index),
    CONSTRAINT usage_settlements_address_check CHECK (address ~ '^0x[0-9a-f]{40}$'),
    CONSTRAINT usage_settlements_kind_check CHECK (kind IN ('purchase', 'remainder')),
    CONSTRAINT usage_settlements_debited_check CHECK (debited_credits >= 0)
);

-- A credit's settlements (the purchases history's txHash and settled MANA, the reconciler's per-credit sum).
CREATE INDEX usage_settlements_authorization_idx ON credits.usage_settlements (authorization_id, block_number, log_index);

-- The NAME routes this node co-signed (src/credits/name_route): `call_hash` is
-- the manager's own identity hash of the custom external call,
-- `keccak256(abi.encode(sender, chainid, manager, externalCall))`, so a call
-- that differs in any field is another hash. The relay accepts a `useCredits`
-- to the NAME executor only for a row of its sender, chain and manager, before
-- `expires_at`, and once (`relayed_at`). No route body or signature is kept.
-- The maintenance tick purges rows a day past their expiry.
CREATE TABLE credits.name_routes (
    call_hash text NOT NULL,
    sender text NOT NULL,
    chain_id bigint NOT NULL,
    manager text NOT NULL,
    name text NOT NULL,
    quote_id text NOT NULL,
    expires_at timestamp without time zone NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    relayed_at timestamp without time zone,
    CONSTRAINT name_routes_pkey PRIMARY KEY (call_hash),
    CONSTRAINT name_routes_call_hash_check CHECK (call_hash ~ '^0x[0-9a-f]{64}$'),
    CONSTRAINT name_routes_sender_check CHECK (sender ~ '^0x[0-9a-f]{40}$'),
    CONSTRAINT name_routes_manager_check CHECK (manager ~ '^0x[0-9a-f]{40}$'),
    CONSTRAINT name_routes_name_check CHECK (name ~ '^[A-Za-z0-9]{2,15}$')
);

-- The maintenance tick's purge (expires_at < a day ago, oldest first).
CREATE INDEX name_routes_expires_idx ON credits.name_routes (expires_at);

-- The revocation outbox: a credit hash to `revokeCredits` on the manager
-- (docs/shop/CONTRACTS.md: as soon as a credit's first CreditUsed is
-- indexed, and on a refund), drained by the `credits-revocations` job with
-- the `CREDITS_REVOKER_KEY_FILE` signer when one is configured. The row is
-- written in the transaction that decides the revocation; the broadcast
-- runs outside it. Each transaction is recorded before
-- `eth_sendRawTransaction`: `pending` becomes `sent` with `tx_hash`, its
-- signed bytes (`signed_tx`) and `sent_at`, fenced on `pending`, so only one
-- of two overlapping passes sends. A `sent` row without a receipt re-sends
-- `signed_tx`; one that can never mine is first noted in `dead_seen_at` and
-- returns to `pending` (hash and bytes cleared) only when a second look at
-- least ten minutes later agrees. Every status change is fenced on the
-- status and `tx_hash` the pass read. Re-sending revokeCredits for an
-- already revoked hash is a no-op on chain.
CREATE TABLE credits.revocations (
    credit_hash text NOT NULL,
    authorization_id text NOT NULL,
    chain_id bigint NOT NULL,
    contract text NOT NULL,
    reason text NOT NULL,
    status text NOT NULL DEFAULT 'pending',
    tx_hash text,
    attempts integer NOT NULL DEFAULT 0,
    last_error text,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    signed_tx text,
    sent_at timestamp without time zone,
    dead_seen_at timestamp without time zone,
    CONSTRAINT revocations_pkey PRIMARY KEY (credit_hash),
    CONSTRAINT revocations_credit_hash_check CHECK (credit_hash ~ '^0x[0-9a-f]{64}$'),
    CONSTRAINT revocations_contract_check CHECK (contract ~ '^0x[0-9a-f]{40}$'),
    CONSTRAINT revocations_status_check CHECK (status IN ('pending', 'sent', 'confirmed', 'failed')),
    CONSTRAINT revocations_attempts_check CHECK (attempts >= 0)
);

-- Creation-time range of unfinished revocations.
CREATE INDEX revocations_due_idx ON credits.revocations (created_at) WHERE status IN ('pending', 'sent');

-- Each chain's unfinished credit hashes, in worker sweep order.
CREATE INDEX revocations_chain_hash_idx ON credits.revocations (chain_id, credit_hash) WHERE status IN ('pending', 'sent');

-- Credits alerts: one row per alarm, written in the transaction that detects
-- it (settlement: a credit used after its hold was released, a used credit
-- its wallet cannot cover, a credit consumed near its MANA cap; the expiry
-- sweep: a credit the Shop submitted that expired unconsumed, a wallet whose
-- purchases of one item keep expiring), and the purchase feed's lines (the
-- Stripe webhook: a pack credited, a reversal; settlement: an item purchase
-- settled), and the daily summary of each closed UTC day, queued by its own
-- job, at most once per (kind, dedupe_key).
-- The credits-alerts job posts it to CREDITS_ALERTS_SLACK_WEBHOOK: `sent` once
-- Slack accepted it, `skipped` (logged at error) with no webhook, `failed`
-- (logged at error) when still undelivered a day later.
CREATE TABLE credits.alerts (
    id bigserial NOT NULL,
    kind text NOT NULL,
    dedupe_key text NOT NULL,
    payload jsonb NOT NULL,
    status text NOT NULL DEFAULT 'pending',
    attempts integer NOT NULL DEFAULT 0,
    next_attempt_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    last_error text,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    finished_at timestamp without time zone,
    CONSTRAINT alerts_pkey PRIMARY KEY (id),
    CONSTRAINT alerts_kind_dedupe_key UNIQUE (kind, dedupe_key),
    -- One of the kinds `alerts.rs` names; a shape rather than a list, so a new
    -- kind needs no step on an existing table.
    CONSTRAINT alerts_kind_check CHECK (kind ~ '^[a-z][a-z_]{0,62}$'),
    CONSTRAINT alerts_status_check CHECK (status IN ('pending', 'sent', 'skipped', 'failed')),
    CONSTRAINT alerts_attempts_check CHECK (attempts >= 0)
);

-- The delivery job's claim: pending alerts due now, oldest first.
CREATE INDEX alerts_due_idx ON credits.alerts (next_attempt_at, id) WHERE status = 'pending';

-- Slider captchas: GET reuses a live answer and refreshes its two-hour TTL
-- and generated_at; POST consumes the challenge, requires a solve after one
-- second and a strict error below three. Three failures block claiming for
-- 24 hours after the last failure. A configured native hCaptcha provider
-- adds a server-side token check outside the SQL transactions.
CREATE TABLE credits.captcha_challenges (
    id bigint GENERATED ALWAYS AS IDENTITY,
    address text NOT NULL,
    answer_x numeric NOT NULL,
    generated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    expires_at timestamp without time zone NOT NULL,
    consumed_at timestamp without time zone,
    CONSTRAINT captcha_challenges_pkey PRIMARY KEY (id),
    CONSTRAINT captcha_challenges_address_check CHECK (address ~ '^0x[0-9a-f]{40}$')
);

-- The wallet's open challenge (WHERE address = $1 AND consumed_at IS NULL
-- ORDER BY id DESC LIMIT 1) and the invalidating UPDATE over the same set.
CREATE INDEX captcha_challenges_open_idx ON credits.captcha_challenges (address, id DESC) WHERE consumed_at IS NULL;
-- The purge (expires_at < $now - 1 day, batched), part of the ops retention job.
CREATE INDEX captcha_challenges_expires_idx ON credits.captcha_challenges (expires_at);

-- ══════════════════════════════════════════════════════════════════════════
-- ops
-- ══════════════════════════════════════════════════════════════════════════

-- The ONE operator audit: every mutation an operator makes through the
-- console or the admin bearers (sync pause/resume/force, cache flush,
-- credits grant/revoke/refund/block/packs, rpc method and upstream edits,
-- ...), append-only: the application only ever INSERTs, in the same transaction
-- as the write it records where the write is SQL. `actor` is the
-- authenticated identity (a console wallet, `token:<name>` for a bearer,
-- `loopback`); `domain` + `action` the verb (`content.sync.pause`,
-- `credits.grant`), `target` the row or key acted on (a wallet, a checkout
-- id, an rpc method), `detail` the request as received (never a secret),
-- `result` the outcome. The old per-service audit tables (telemetry
-- admin_audit, credits admin_audit, the server's content admin_audit) were
-- the same fact under three shapes; the CHECK keeps the `telemetry` domain
-- for the rows the retired sink console wrote.
CREATE TABLE ops.admin_audit (
    id bigint GENERATED ALWAYS AS IDENTITY,
    at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    actor text NOT NULL,
    domain text NOT NULL,
    action text NOT NULL,
    target text,
    detail jsonb NOT NULL DEFAULT '{}'::jsonb,
    result text NOT NULL DEFAULT 'ok',
    CONSTRAINT admin_audit_pkey PRIMARY KEY (id),
    CONSTRAINT admin_audit_domain_check CHECK (domain IN (
        'content', 'telemetry', 'credits', 'rpc', 'registry',
        'explore', 'worlds', 'social', 'create', 'market', 'economy', 'ops'))
);

-- GET /admin/api/audit (newest first, paged) and its ?domain=/?action= filter.
CREATE INDEX admin_audit_at_idx ON ops.admin_audit (at DESC);
CREATE INDEX admin_audit_domain_action_idx ON ops.admin_audit (domain, action, at DESC);
-- The per-target history (an issue's audit drill-down, a wallet's operator history).
CREATE INDEX admin_audit_target_idx ON ops.admin_audit (target, at DESC) WHERE target IS NOT NULL;
-- ?actor= (what one operator did).
CREATE INDEX admin_audit_actor_idx ON ops.admin_audit (actor, at DESC);

-- ==== section: credits ====
-- The CreditUsed usage index (src/credits/usage.rs): the CreditsManager contract's
-- `CreditUsed(address indexed _sender, bytes32 indexed _creditId, (uint256
-- value, uint256 expiresAt, bytes32 salt) _credit, uint256 _value)` logs,
-- read with eth_getLogs over the collections chain (RPC_ENDPOINT_POLYGON)
-- up to its finalized block, one row per log. Chain facts, append-only:
-- a log is never updated, and a replay re-inserts the same key.
CREATE TABLE credits.usages (
    chain_id bigint NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    contract text NOT NULL,
    tx_hash text NOT NULL,
    block_time timestamp without time zone,
    sender text NOT NULL,
    credit_id text NOT NULL,
    salt text NOT NULL,
    credit_value numeric(78,0) NOT NULL,
    credit_expires_at numeric(78,0) NOT NULL,
    value_wei numeric(78,0) NOT NULL,
    indexed_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT usages_pkey PRIMARY KEY (chain_id, block_number, log_index),
    CONSTRAINT usages_contract_check CHECK (contract ~ '^0x[0-9a-f]{40}$'),
    CONSTRAINT usages_sender_check CHECK (sender ~ '^0x[0-9a-f]{40}$'),
    CONSTRAINT usages_credit_id_check CHECK (credit_id ~ '^0x[0-9a-f]{64}$'),
    CONSTRAINT usages_salt_check CHECK (salt ~ '^0x[0-9a-f]{64}$'),
    CONSTRAINT usages_tx_hash_check CHECK (tx_hash ~ '^0x[0-9a-f]{64}$')
);

-- The PK serves the fold's incremental range (chain_id = $1 AND
-- block_number > $since AND block_number <= $through). This one serves the
-- other direction: the usages of one salt (a credit this node signed: the
-- reconciler's full pass and GET /credits/usage-index/status's lookups).
CREATE INDEX usages_salt_idx ON credits.usages (salt);

-- The indexer's durable progress, one row per chain: `last_block` is what
-- the log holds (advanced in the transaction that inserts a range's rows),
-- `folded_block` the block the last published fold covered, with
-- `folded_block_time` its chain time (the bound of the authorization expiry
-- sweep: a pledge is expired only once the index has read past its
-- expiry) and `folded_at` the wall clock of that publish (readers trust
-- the index while it is at most 10 minutes old and folded_block =
-- last_block). `contract` refuses a node reconfigured to another manager
-- without a replay.
CREATE TABLE credits.usage_index_cursor (
    chain_id bigint NOT NULL,
    contract text NOT NULL,
    last_block bigint NOT NULL,
    folded_block bigint,
    folded_block_time timestamp without time zone,
    folded_at timestamp without time zone,
    full_replay_started boolean NOT NULL DEFAULT false,
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT usage_index_cursor_pkey PRIMARY KEY (chain_id),
    CONSTRAINT usage_index_cursor_contract_check CHECK (contract ~ '^0x[0-9a-f]{40}$'),
    CONSTRAINT usage_index_cursor_folded_check CHECK (folded_block IS NULL OR folded_block <= last_block)
);
-- ==== end section: credits ====

-- ==== section: ops ====
-- (ops agent: a persisted job report or sync-control row if a restart must
-- keep them; both are process state today)

-- The asset-bundle conversion queue (src/abgen.rs): one row per entity this
-- node published itself, handed at least once to the abgen function named by
-- ABGEN_LAMBDA_FUNCTION and then verified on the asset-bundle CDN. The leased
-- `abgen-conversion` job inserts the rows (a reconcile over
-- content.local_entities with content.deployments, for the scenes, wearables
-- and emotes deployed against this node, and worlds.world_scenes; the publish
-- path writes no queue row), claims one due row at a time and invokes the
-- function; `attempts` fences a late finish. A send that describes the function
-- or the node's identity rather than the entity (no credentials, any 4xx but
-- 408 and 429, or a 408, 429, 5xx or a connection that could not be made) leaves a row
-- 'queued' with its attempt uncounted and the reason in `last_error`, and
-- pauses all sending with a doubling delay. A timeout or a connection that broke
-- after it was made may have reached the function: the row is 'queued' and
-- sending pauses the same way, but the attempt stays counted. `attempts` so counts
-- claims whose outcome was never recorded or whose answer was lost: past 12 the row
-- ends 'failed' unsent. `kind` picks the content address the
-- function receives: 'content' for a Genesis scene, a wearable or an emote,
-- 'world' for a world scene. No FK: the entity lives in the content or worlds schema.
--
-- Status 'sent' means the function accepted the event (HTTP 202), not that
-- the conversion ran: the job then reads the CDN for the entity's manifests.
-- `sent_at` is when the last send was accepted, `queued_at` when the row was
-- inserted or last queued for a resend (the age of an open row counts from it),
-- `sends` counts the accepted sends, and for a 'sent' row `next_attempt_at` is the time of its next check.
-- A result found ends the row 'converted'; none by the end of a verification
-- window queues the row for another send (`attempts` back to 0) until the
-- sends are spent, then it ends 'failed'; a failure manifest on the CDN
-- modified after the send ends that send's wait at once, the same way, but only
-- when no earlier send can still be running: `answered` counts the sends whose
-- failure manifest was seen, and a manifest is final when `answered = sends - 1`
-- (a send ended by the window may still run, and the manifest may be its).
-- `owner` is the world's name for a world scene, the deployer's lowercased
-- address for a Genesis scene and that address followed by ':items' for a
-- wearable or an emote, set when the row is inserted; at most 10 rows of
-- one owner are 'sent' at once, a queued row of an owner at that cap is not
-- claimed, and at most 30 'sent' rows are items, a queued item is not claimed
-- at that cap. A check that could not tell (a CDN
-- error) is not counted until three hours after the send, when the row ends
-- 'failed'. Every state change is a conditional UPDATE: the claim's `attempts`
-- and `sends` fence a send's outcome, `sends` fences a verification.
--
-- A 'sent', 'converted' or 'failed' row stays while its entity is active, so
-- the reconcile, which inserts an entity only while it has no row, never
-- sends it again; the catch-up reconcile deletes, a bounded batch at a time,
-- those rows of entities that are no longer active (the queueing predicates,
-- negated), never a `queued` or `sending` row. The sweep reads the table by a
-- scan, which stays small: the node's active local scenes, wearables and emotes
-- plus the open rows.
-- A `failed` row waits for an operator's UPDATE back to 'queued' with attempts,
-- sends and answered 0 and `queued_at` now. A claimed row whose entity the node would not serve (its id or
-- one of its pointers on the content denylist, a world an operator blocked or
-- one on the name deny list, or an entity no longer active) is not sent: it ends 'skipped', its attempt uncounted and the reason
-- in `last_error`, and the catch-up reconcile deletes it after an hour so the
-- entity is queued and checked again. The reconcile does not queue a scene of
-- an operator-blocked world (worlds.worlds.blocked_since), nor an entity whose
-- id (or, for a 'content' row, a pointer) the operator's table content.denylist lists.
-- The function refuses, with no manifest, an entity a content server on its own
-- owner list also holds; the node does not see that, so such a row ends 'converted'
-- if that server's pipeline publishes the manifests and 'failed' if none appears.
CREATE TABLE ops.abgen_conversion (
    entity_id text NOT NULL,
    kind text NOT NULL,
    status text NOT NULL DEFAULT 'queued',
    attempts integer NOT NULL DEFAULT 0,
    sends integer NOT NULL DEFAULT 0,
    answered integer NOT NULL DEFAULT 0,
    owner text,
    sent_at timestamp without time zone,
    queued_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    next_attempt_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    last_error text,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT abgen_conversion_pkey PRIMARY KEY (entity_id),
    CONSTRAINT abgen_conversion_kind_check CHECK (kind IN ('content', 'world')),
    CONSTRAINT abgen_conversion_status_check CHECK (status IN ('queued', 'sending', 'sent', 'converted', 'failed', 'skipped')),
    CONSTRAINT abgen_conversion_attempts_check CHECK (attempts >= 0),
    CONSTRAINT abgen_conversion_sends_check CHECK (sends >= 0),
    CONSTRAINT abgen_conversion_answered_check CHECK (answered >= 0)
);

-- The claim (status IN ('queued', 'sending') AND next_attempt_at <= $now ORDER
-- BY next_attempt_at, entity_id LIMIT 1 FOR UPDATE SKIP LOCKED) and the open
-- rows' count and oldest age: only the open rows are indexed, so the index is
-- the size of the backlog while sent rows accumulate.
CREATE INDEX abgen_conversion_due_idx ON ops.abgen_conversion USING btree (next_attempt_at, entity_id)
    WHERE status IN ('queued', 'sending');
-- The verification pass (status = 'sent' AND next_attempt_at <= $now ORDER BY
-- next_attempt_at, entity_id LIMIT n), the count of rows awaiting
-- verification and the send gate's count of them.
CREATE INDEX abgen_conversion_verify_idx ON ops.abgen_conversion USING btree (next_attempt_at, entity_id)
    WHERE status = 'sent';
-- The failed-rows count (count(*) WHERE status = 'failed').
CREATE INDEX abgen_conversion_failed_idx ON ops.abgen_conversion USING btree (entity_id)
    WHERE status = 'failed';

-- Handoff pins (`storage::gc::pins`): a blob a request handed to a reader
-- that opens it later, the gateway following an `X-Accel-Redirect`, stays on
-- disk until `expires_at`. One row per (namespace, cid), written under the
-- store's shared lock after the file was found stored, and only ever pushed
-- later (GREATEST); every unlink check under the exclusive lock reads the live
-- rows of its keys (`= ANY`, primary key) and keeps them. The database clock
-- supplies the time, as in `rate_limit_buckets`, so every replica and the
-- collector share it. The sweep deletes expired rows in batches of a
-- sequential scan: no index holds `expires_at`, which every renewal changes. No
-- FK: `cid` names a file, not a row. Logged, so a crash or a failover keeps the
-- pins a collector on the recovered primary must honor. Fillfactor 70 leaves
-- each page room for the new versions a renewal writes (HOT updates).
CREATE TABLE ops.blob_handoff_pins (
    namespace text NOT NULL,
    cid text NOT NULL,
    expires_at timestamp without time zone NOT NULL,
    CONSTRAINT blob_handoff_pins_pkey PRIMARY KEY (namespace, cid),
    CONSTRAINT blob_handoff_pins_namespace_check CHECK (length(namespace) BETWEEN 1 AND 64),
    CONSTRAINT blob_handoff_pins_cid_check CHECK (length(cid) BETWEEN 1 AND 128)
) WITH (fillfactor = 70);

-- Which bytes each published key holds (`explore::publication`): the
-- asset-bundle and imposter publications on their shared mounts. A writer
-- reads the row and hashes the file outside any transaction, then locks the
-- row FOR UPDATE and goes on only while `generation` is the one it read, so
-- replicas decide one at a time; reads never touch it. Every write of a
-- digest draws `generation` from `ops.file_publication_generation`, so a
-- value never returns. A retirement locks the row, removes the file and
-- deletes the row in one transaction. A row with no digest exists only
-- inside the transaction that reserved it. One row per published file: at
-- most the bundles and tiles a node publishes; publications are a few writes
-- a minute. The hourly holding sweep walks the asset-bundle rows by primary
-- key in batches of 1,000.
CREATE SEQUENCE ops.file_publication_generation AS bigint;
CREATE TABLE ops.file_publications (
    namespace text NOT NULL,
    key text NOT NULL,
    sha256 bytea,
    size bigint,
    generation bigint NOT NULL DEFAULT 0,
    published_at timestamp without time zone NOT NULL DEFAULT now(),
    CONSTRAINT file_publications_pkey PRIMARY KEY (namespace, key),
    CONSTRAINT file_publications_namespace_check CHECK (namespace IN ('asset-bundles', 'imposters')),
    CONSTRAINT file_publications_key_check CHECK (length(key) BETWEEN 1 AND 2048),
    CONSTRAINT file_publications_digest_check CHECK (
        (sha256 IS NULL AND size IS NULL)
        OR (sha256 IS NOT NULL AND size IS NOT NULL AND length(sha256) = 32 AND size >= 0)
    )
);

-- The asset-bundle manifests of held entities (`explore::publication::manifests`),
-- kept as rows, not files: one per `manifest/<entityId>_<platform>.json`
-- with the producer's bytes as fetched. Written when a held entity's
-- manifest is first fetched or converted, on reconversion and on removal: a
-- few a minute. Read by primary key: `generation` alone before a fetch (at
-- most one a minute per key and replica), `body` with `sha256` when no source
-- answers and the replica's memory copy is gone; a body that does not hash to
-- its `sha256` is not served. A writer stores its bytes in one
-- statement, only while `generation` is the one it read before it fetched;
-- every write and retirement draws it from `ops.file_publication_generation`.
-- A retirement leaves a tombstone (no body, `retired_at` set) that the hourly
-- staging-sweep job deletes after 7 days through the partial index. The
-- hourly holding sweep joins `entity_id` against the catalogues, one
-- statement over the live rows; nothing else reads by `entity_id`, so it has
-- no index. `revision` is reserved for the manifest's
-- `date`; nothing orders by it. Bodies were 0.2-32 KB in a sample of 20.
-- `assets` is the shared bundle key (`<version>/assets/<file>`) of every
-- file the manifest lists, written with the body; the tombstone of a denied
-- entity keeps it, one merely not held drops it. A denial retires each
-- shared bundle of the list that no live row lists: one probe of the GIN
-- index per bundle, at the denial and in every holding sweep while the
-- tombstone is kept. Every write sets the list; a live row without one (only
-- a row written by hand) reads as listing every bundle, so none is retired while one is left; the
-- holding sweep fills it from its body, or its next write does. A write locks the `ops.file_publications` rows of the
-- shared bundles it relied on `FOR SHARE` in its transaction, which orders
-- it against such a retirement.
-- No FK: a manifest outlives its entity's holding until the sweep.
CREATE TABLE ops.asset_bundle_manifests (
    key text NOT NULL,
    entity_id text NOT NULL,
    body bytea,
    sha256 bytea,
    revision timestamp without time zone,
    generation bigint NOT NULL,
    published_at timestamp without time zone NOT NULL DEFAULT now(),
    retired_at timestamp without time zone,
    assets text[],
    CONSTRAINT asset_bundle_manifests_pkey PRIMARY KEY (key),
    CONSTRAINT asset_bundle_manifests_key_check CHECK (length(key) BETWEEN 1 AND 2048),
    CONSTRAINT asset_bundle_manifests_entity_id_check CHECK (length(entity_id) BETWEEN 1 AND 128),
    CONSTRAINT asset_bundle_manifests_body_check CHECK (
        (body IS NULL AND sha256 IS NULL AND retired_at IS NOT NULL)
        OR (body IS NOT NULL AND sha256 IS NOT NULL AND retired_at IS NULL
            AND octet_length(body) BETWEEN 1 AND 4194304 AND length(sha256) = 32)
    )
);
-- The tombstone sweep's scan: tombstones only, oldest first.
CREATE INDEX asset_bundle_manifests_retired_at_idx ON ops.asset_bundle_manifests (retired_at)
    WHERE retired_at IS NOT NULL;
-- Whether a live row lists a shared bundle (`assets @> ARRAY[$1]`).
CREATE INDEX asset_bundle_manifests_assets_idx ON ops.asset_bundle_manifests USING gin (assets)
    WHERE retired_at IS NULL;
-- The live rows without a list: none unless one was written by hand.
CREATE INDEX asset_bundle_manifests_unlisted_idx ON ops.asset_bundle_manifests (key)
    WHERE retired_at IS NULL AND assets IS NULL;
-- The denied tombstones that still list shared bundles, in key order: the
-- holding sweep's batches.
CREATE INDEX asset_bundle_manifests_denied_idx ON ops.asset_bundle_manifests (key)
    WHERE retired_at IS NOT NULL AND assets IS NOT NULL;

-- The bake queue of the imposter publications (`explore::imposters::bake_rows`):
-- one row per tile of the bake realm that a replica missed. `queued`: any
-- replica inserted it, claimable from `not_before`. `baking`: the lease
-- holder claimed it (`FOR UPDATE SKIP LOCKED`) and `not_before` is the
-- claim's expiry; the baker rests an expired row as a failed bake, and any
-- replica's hourly sweep queues again one left an hour past its expiry.
-- `resting`: not baked again before `not_before` (the cooldown, or the
-- refusal once `failures` reaches the limit); a miss past it queues the row
-- again with its failures kept, and a kept bake resets them. `claims` is the
-- row's latest claim, drawn from `ops.imposter_bake_claims` (0: never
-- claimed), and every write of a bake names the value it drew, so a late one
-- writes nothing, also on a row deleted and inserted again. `rebake` is the
-- row's class, set by the replica that queued it from the publication ledger
-- (`ops.file_publications`, one probe of `file_publications_key_bytes_idx`
-- per directory the realm reads): true when an archive of the tile is
-- published under any crc. The claim takes the oldest row that is no rebake,
-- and a rebake only when none is due. A rebake is queued while fewer than
-- `BVIMPOSTERS_BAKE_QUEUE_DEPTH` (1 or 2) rows of the realm are queued or
-- baking, a tile never baked while fewer than that many such rows are no
-- rebakes, so at most twice the depth is open across the fleet and rebakes
-- never keep a tile never baked out; both counts read the partial index
-- under an advisory lock of the realm. A bake takes minutes, so writes are a
-- few a minute at most. The hourly sweep scans the table: rested rows of the
-- last hour plus the failed tiles of the last 7 days. Times are UTC. No FK: a
-- tile is no row of any other table.
CREATE SEQUENCE ops.imposter_bake_claims AS bigint;
CREATE TABLE ops.imposter_bakes (
    realm text NOT NULL,
    level smallint NOT NULL,
    x integer NOT NULL,
    y integer NOT NULL,
    status text NOT NULL DEFAULT 'queued',
    failures integer NOT NULL DEFAULT 0,
    claims bigint NOT NULL DEFAULT 0,
    not_before timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    queued_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    last_error text,
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    rebake boolean NOT NULL DEFAULT false,
    CONSTRAINT imposter_bakes_pkey PRIMARY KEY (realm, level, x, y),
    CONSTRAINT imposter_bakes_status_check CHECK (status IN ('queued', 'baking', 'resting')),
    CONSTRAINT imposter_bakes_realm_check CHECK (length(realm) BETWEEN 1 AND 63),
    CONSTRAINT imposter_bakes_level_check CHECK (level BETWEEN 0 AND 5),
    CONSTRAINT imposter_bakes_failures_check CHECK (failures >= 0)
);
-- The open rows, in claim order: the claim and the depth counts.
CREATE INDEX imposter_bakes_claim_idx ON ops.imposter_bakes (rebake, queued_at, level, x, y)
    WHERE status IN ('queued', 'baking');
-- The keys of `ops.file_publications` in byte order, whatever the database's
-- collation: the bake queue's probe for any archive of a tile (the first key
-- at or after `realms/<dir>/<level>/<x>,<y>.`), one per missed tile and
-- directory. One entry per published file.
CREATE INDEX file_publications_key_bytes_idx ON ops.file_publications (namespace, (key COLLATE "C"));
-- ==== end section: ops ====

-- Seasonal goal rewards are MANA wei, independent of the paid USD ledger.
CREATE TABLE credits.seasons (
    id integer PRIMARY KEY,
    name text NOT NULL,
    start_date timestamp without time zone NOT NULL,
    end_date timestamp without time zone NOT NULL,
    max_mana_wei numeric(78,0) NOT NULL CHECK (max_mana_wei >= 0),
    grace_days integer NOT NULL DEFAULT 14 CHECK (grace_days BETWEEN 0 AND 365),
    CHECK (end_date > start_date)
);
CREATE TABLE credits.season_goals (
    season_id integer NOT NULL REFERENCES credits.seasons(id),
    goal_id text NOT NULL CONSTRAINT season_goals_goal_id_check
        CHECK (goal_id IN ('take-photo', 'log-in', 'visit-location', 'visit-event-and-stay')),
    title text NOT NULL,
    description text,
    thumbnail text NOT NULL,
    total_steps integer NOT NULL CHECK (total_steps > 0),
    reward_wei numeric(78,0) NOT NULL CHECK (reward_wei >= 0),
    start_week integer NOT NULL CHECK (start_week > 0),
    end_week integer NOT NULL CHECK (end_week >= start_week),
    position integer NOT NULL DEFAULT 0,
    PRIMARY KEY (season_id, goal_id)
);
CREATE TABLE credits.program_opt_outs (
    address text PRIMARY KEY REFERENCES credits.wallets(address),
    opted_out_at timestamp without time zone NOT NULL
);
CREATE TABLE credits.goal_progress (
    address text NOT NULL REFERENCES credits.wallets(address),
    season_id integer NOT NULL,
    week_id integer NOT NULL CHECK (week_id > 0),
    goal_id text NOT NULL,
    title text NOT NULL,
    description text,
    thumbnail text NOT NULL,
    total_steps integer NOT NULL CHECK (total_steps > 0),
    reward_wei numeric(78,0) NOT NULL CHECK (reward_wei >= 0),
    completed_steps integer NOT NULL DEFAULT 0 CHECK (completed_steps >= 0 AND completed_steps <= total_steps),
    completed_at timestamp without time zone,
    PRIMARY KEY (address, season_id, week_id, goal_id),
    FOREIGN KEY (season_id, goal_id) REFERENCES credits.season_goals(season_id, goal_id),
    CHECK ((completed_steps = total_steps) = (completed_at IS NOT NULL))
);
-- One login step per UTC day, from enrolment or a verified room join.
CREATE TABLE credits.goal_login_days (
    address text NOT NULL REFERENCES credits.wallets(address),
    season_id integer NOT NULL REFERENCES credits.seasons(id),
    week_id integer NOT NULL CHECK (week_id > 0),
    day date NOT NULL,
    pending_at timestamp without time zone,
    PRIMARY KEY (address, season_id, week_id, day)
);
CREATE INDEX goal_login_enrollment_pending_idx
    ON credits.goal_login_days (pending_at, address, season_id, week_id, day)
    WHERE pending_at IS NOT NULL;

-- Verified LiveKit facts, keyed by the webhook event ID across retries.
CREATE TABLE credits.goal_room_events (
    event_id text PRIMARY KEY,
    address text NOT NULL,
    room text NOT NULL,
    participant_sid text NOT NULL,
    joined boolean NOT NULL,
    world boolean NOT NULL,
    realm text NOT NULL,
    scene_id text,
    occurred_at timestamp without time zone NOT NULL,
    ready_at timestamp without time zone NOT NULL,
    processed_at timestamp without time zone,
    stay_resolved boolean NOT NULL DEFAULT false,
    stay_event_id text,
    stay_start timestamp without time zone,
    stay_finish timestamp without time zone,
    CHECK ((stay_event_id IS NULL AND stay_start IS NULL AND stay_finish IS NULL)
           OR (stay_resolved AND stay_event_id IS NOT NULL AND stay_start IS NOT NULL
               AND stay_finish IS NOT NULL AND stay_finish > stay_start AND occurred_at BETWEEN stay_start AND stay_finish))
);
CREATE INDEX goal_room_events_pending_idx
    ON credits.goal_room_events (ready_at, occurred_at, event_id) WHERE processed_at IS NULL;
CREATE INDEX goal_room_events_session_idx
    ON credits.goal_room_events (address, room, participant_sid, joined, occurred_at);
CREATE INDEX goal_room_events_expiry_idx ON credits.goal_room_events (occurred_at);

-- A signed room join starts an observation. Only a matching leave or a
-- complete room roster proving the same session can confirm elapsed time.
CREATE TABLE credits.goal_event_visits (
    address text NOT NULL REFERENCES credits.wallets(address),
    room text NOT NULL,
    participant_sid text NOT NULL,
    season_id integer NOT NULL REFERENCES credits.seasons(id),
    week_id integer NOT NULL CHECK (week_id > 0),
    event_id text NOT NULL,
    joined_at timestamp without time zone NOT NULL,
    occurrence_start timestamp without time zone NOT NULL,
    occurrence_finish timestamp without time zone NOT NULL,
    confirmed_until timestamp without time zone NOT NULL,
    due_at timestamp without time zone NOT NULL,
    check_at timestamp without time zone,
    PRIMARY KEY (address, room, participant_sid),
    CHECK (occurrence_start <= joined_at),
    CHECK (confirmed_until BETWEEN joined_at AND occurrence_finish),
    CHECK (due_at > joined_at AND due_at <= occurrence_finish)
);
CREATE INDEX goal_event_visits_wallet_idx
    ON credits.goal_event_visits (address, season_id, week_id, event_id);
CREATE INDEX goal_event_visits_due_idx ON credits.goal_event_visits (check_at)
    WHERE check_at IS NOT NULL;

CREATE TABLE credits.photo_goal_receipts (
    photo_id uuid PRIMARY KEY,
    event_id bigint NOT NULL UNIQUE,
    address text NOT NULL,
    processed_at timestamp without time zone NOT NULL,
    outcome text NOT NULL,
    season_id integer,
    week_id integer,
    ordinal integer,
    CHECK ((outcome = 'counted') = (ordinal IS NOT NULL))
);
-- Wallet progress reads counted photo identities in completion order.
CREATE INDEX photo_goal_receipts_counted_wallet_idx
    ON credits.photo_goal_receipts (address, season_id, week_id, ordinal)
    WHERE outcome = 'counted';

CREATE TABLE credits.goal_grants (
    address text NOT NULL,
    season_id integer NOT NULL,
    week_id integer NOT NULL,
    goal_id text NOT NULL,
    salt text NOT NULL UNIQUE CHECK (salt ~ '^0x[0-9a-f]{64}$'),
    chain_id bigint NOT NULL CHECK (chain_id > 0),
    contract text NOT NULL CHECK (contract ~ '^0x[0-9a-f]{40}$'),
    credit_hash text NOT NULL CHECK (credit_hash ~ '^0x[0-9a-f]{64}$'),
    amount_wei numeric(78,0) NOT NULL CHECK (amount_wei >= 0),
    signature text NOT NULL,
    created_at timestamp without time zone NOT NULL,
    expires_at timestamp without time zone NOT NULL,
    claimed_at timestamp without time zone,
    PRIMARY KEY (address, season_id, week_id, goal_id),
    UNIQUE (chain_id, contract, credit_hash),
    FOREIGN KEY (address, season_id, week_id, goal_id)
        REFERENCES credits.goal_progress(address, season_id, week_id, goal_id),
    CHECK (expires_at > created_at)
);
-- The daily usage reminders' range over claimed credits about to expire.
CREATE INDEX goal_grants_claimed_expiry_idx ON credits.goal_grants (expires_at)
    WHERE claimed_at IS NOT NULL;

-- A wallet's failed slider attempts, expiring 24 hours after the last failure.
-- Independent of multi-account flags: captcha failures block claims, not photos.
CREATE TABLE credits.captcha_attempts (
    address text PRIMARY KEY CHECK (address ~ '^0x[0-9a-f]{40}$'),
    failed_attempts smallint NOT NULL CHECK (failed_attempts BETWEEN 1 AND 3),
    last_failed_at timestamp without time zone NOT NULL
);

-- A change to what a wallet's balance answers announces the wallet's address
-- on the `credits_balance` channel, for the balance streams
-- (`GET /credits/users/{address}/credits/stream`, shop/src/credits/stream.rs):
-- its wallet row, the status of its credits' pledges, its flag, its goal
-- credits (granted or claimed) and their use on chain. What only the clock
-- changes (an expiry) the streams read again on their own. The payload is an
-- address, far below pg_notify's 8000 bytes, so it never fails the write, and
-- a transaction's repeats arrive once.
CREATE FUNCTION credits.notify_balance() RETURNS trigger AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        PERFORM pg_notify('credits_balance', OLD.address);
    ELSE
        PERFORM pg_notify('credits_balance', NEW.address);
    END IF;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

-- The same for a CreditUsed log, which names its wallet `sender`.
CREATE FUNCTION credits.notify_balance_of_sender() RETURNS trigger AS $$
BEGIN
    PERFORM pg_notify('credits_balance', NEW.sender);
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER wallets_balance_notify
    AFTER INSERT OR UPDATE ON credits.wallets
    FOR EACH ROW EXECUTE FUNCTION credits.notify_balance();
CREATE TRIGGER authorizations_balance_notify
    AFTER INSERT OR UPDATE OF status ON credits.authorizations
    FOR EACH ROW EXECUTE FUNCTION credits.notify_balance();
CREATE TRIGGER wallet_flags_balance_notify
    AFTER INSERT OR UPDATE OR DELETE ON credits.wallet_flags
    FOR EACH ROW EXECUTE FUNCTION credits.notify_balance();
CREATE TRIGGER goal_grants_balance_notify
    AFTER INSERT OR UPDATE ON credits.goal_grants
    FOR EACH ROW EXECUTE FUNCTION credits.notify_balance();
CREATE TRIGGER usages_balance_notify
    AFTER INSERT ON credits.usages
    FOR EACH ROW EXECUTE FUNCTION credits.notify_balance_of_sender();

-- Commit-ordered publication marker for this owner's display cache.
CREATE TABLE credits.packs_revision (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    revision bigint NOT NULL DEFAULT 0 CHECK (revision >= 0)
);

CREATE FUNCTION credits.advance_packs_revision() RETURNS trigger AS $$
BEGIN
    IF TG_NARGS = 0 THEN RETURN NULL; END IF;
    -- Empty DML and unchanged updates never acquire the singleton row lock.
    IF TG_OP = 'INSERT' THEN
        IF NOT EXISTS (SELECT FROM changed_new) THEN RETURN NULL; END IF;
    ELSIF TG_OP = 'DELETE' THEN
        IF NOT EXISTS (SELECT FROM changed_old) THEN RETURN NULL; END IF;
    ELSIF TG_OP = 'UPDATE' THEN
        IF NOT EXISTS (SELECT to_jsonb(r) FROM changed_new r
                       EXCEPT ALL SELECT to_jsonb(r) FROM changed_old r) THEN
            RETURN NULL;
        END IF;
    END IF;
    INSERT INTO credits.packs_revision (singleton, revision) VALUES (true, 1)
    ON CONFLICT (singleton) DO UPDATE SET revision = credits.packs_revision.revision + 1;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER packs_packs_revision_changed
    AFTER INSERT OR UPDATE OR DELETE OR TRUNCATE ON credits.packs
    FOR EACH STATEMENT EXECUTE FUNCTION credits.advance_packs_revision();
CREATE TRIGGER packs_packs_revision_changed_truncate
    AFTER TRUNCATE ON credits.packs
    FOR EACH STATEMENT EXECUTE FUNCTION credits.advance_packs_revision('changed');
CREATE TRIGGER packs_packs_revision_changed_insert
    AFTER INSERT ON credits.packs
    REFERENCING NEW TABLE AS changed_new
    FOR EACH STATEMENT EXECUTE FUNCTION credits.advance_packs_revision('changed');
CREATE TRIGGER packs_packs_revision_changed_update
    AFTER UPDATE ON credits.packs
    REFERENCING OLD TABLE AS changed_old NEW TABLE AS changed_new
    FOR EACH STATEMENT EXECUTE FUNCTION credits.advance_packs_revision('changed');
CREATE TRIGGER packs_packs_revision_changed_delete
    AFTER DELETE ON credits.packs
    REFERENCING OLD TABLE AS changed_old
    FOR EACH STATEMENT EXECUTE FUNCTION credits.advance_packs_revision('changed');

-- Shop activity survives a rebuild of any one contributing fold. The
-- shadow and live ledgers are disjoint, including their activation fences.
-- Acknowledge suppressed and collapsed facts independently of the
-- outbound identity. Late webhook commits remain discoverable.
CREATE TABLE credits.shop_activity_input (
    live boolean NOT NULL,
    alert_id bigint NOT NULL,
    logical_key text,
    epoch bigint,
    delivered boolean NOT NULL DEFAULT false,
    transition bigint,
    activity_owned boolean NOT NULL DEFAULT true,
    processed boolean NOT NULL DEFAULT true,
    PRIMARY KEY (live,alert_id)
);
CREATE UNIQUE INDEX shop_activity_input_owner_idx ON credits.shop_activity_input (logical_key)
    WHERE live AND logical_key IS NOT NULL;
CREATE INDEX shop_activity_input_due_idx ON credits.shop_activity_input (transition,alert_id)
    WHERE live AND activity_owned AND NOT processed;
CREATE TABLE credits.shop_activity_progress (
    repair_revision text,
    repair_after text,
    seek_height bigint,
    seek_hash text,
    seek_time bigint,
    revision text,
    live boolean NOT NULL,
    source text NOT NULL,
    position bigint NOT NULL,
    PRIMARY KEY (live, source)
);
CREATE TABLE credits.shop_activity (
    epoch bigint NOT NULL DEFAULT 0,
    saw_sale boolean NOT NULL DEFAULT false,
    saw_raw boolean NOT NULL DEFAULT false,
    -- The proof can move to another block without changing a frozen post.
    canonical jsonb,
    canonical_time bigint,
    live boolean NOT NULL,
    identity text NOT NULL,
    kind text NOT NULL,
    occurred bigint NOT NULL,
    observed bigint NOT NULL,
    due bigint NOT NULL,
    data jsonb NOT NULL,
    state text NOT NULL CHECK(state IN ('pending','reserved','expired','sent','uncertain','shadow','rejected')),
    batch uuid,
    slack_ts text,
    PRIMARY KEY (live,identity)
);
CREATE INDEX shop_activity_pending_idx ON credits.shop_activity (live,due,identity) WHERE state='pending';
CREATE INDEX shop_activity_reserved_idx ON credits.shop_activity (live,occurred) WHERE state='reserved';
CREATE INDEX shop_activity_expired_headers_idx ON credits.shop_activity (live,epoch,(data->>'network'),(canonical_time/86400),due,identity)
    WHERE kind='sale' AND state='expired' AND batch IS NULL AND canonical?'pendingHeader';
CREATE INDEX shop_activity_day_idx ON credits.shop_activity (live,coalesce(canonical_time,occurred));
CREATE INDEX shop_activity_repair_idx ON credits.shop_activity
    (live,epoch,(data->>'network'),(coalesce(canonical_time,occurred)/86400),(data->>'hash')) WHERE kind='sale';
CREATE INDEX shop_activity_receipt_idx ON credits.shop_activity
    (live,(data->>'network'),(data->>'hash')) WHERE kind='sale';
CREATE INDEX shop_activity_batch_idx ON credits.shop_activity (batch) WHERE batch IS NOT NULL;
CREATE INDEX alerts_activity_sent_idx ON credits.alerts (kind,(COALESCE(payload->>'activityKey',payload->>'newest')))
    WHERE status='sent' AND kind IN ('pack_credited','pack_reversed','repeated_expiry');
CREATE INDEX alerts_activity_created_idx ON credits.alerts (created_at,id)
    WHERE kind IN ('pack_credited','pack_reversed','purchase_settled','dispute_won','repeated_expiry','daily_summary');

-- Intake positions and observations commit together. Only a verified
-- canonical receipt can turn an observation into a dispatch identity.
CREATE TABLE credits.shop_activity_proof (
    epoch bigint NOT NULL,
    live boolean NOT NULL,
    network text NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    observed bigint NOT NULL,
    due bigint NOT NULL,
    fact jsonb NOT NULL,
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY
);
CREATE UNIQUE INDEX shop_activity_proof_target_idx ON credits.shop_activity_proof(live,network,block_number,log_index)
    WHERE (fact->'facts'->>'unresolved') IS DISTINCT FROM 'true';
CREATE INDEX shop_activity_proof_due_idx ON credits.shop_activity_proof(live,network,due);
CREATE INDEX shop_activity_proof_repair_idx ON credits.shop_activity_proof
    (live,epoch,network,(((fact->>'block_time')::bigint)/86400),(fact->>'tx_hash'))
    WHERE (fact->'facts'->>'relocation') IS DISTINCT FROM 'true';
CREATE INDEX shop_activity_proof_tx_idx ON credits.shop_activity_proof
    (live,epoch,network,(fact->>'tx_hash'));
CREATE INDEX shop_activity_reversal_source_idx ON credits.stripe_events
    ((payload->'data'->'object'->>'payment_intent'), received_at, event_id)
    WHERE type IN ('charge.refunded','charge.dispute.created','charge.dispute.funds_withdrawn');
