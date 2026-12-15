-- Catalyst v2: shop domain (SHOP.md, "Data design": the Shop owns the
-- catalog, order and projection tables; schema `shop`, the former
-- `marketplace`, renamed at schema version 2 with the checkout ledgers moved in
-- from `economy`): the off-chain trades mirror and its pass state, the
-- collections and items mirrors, lists and picks, the chain indexes, coupons,
-- the market federation log, and the broker, escrow, NAME custody and lease
-- ledgers of `src/shop/checkout`.
--
-- Derived from catalyrst/crates/catalyrst-market/migrations/0002_trades_schema.sql
-- (trades, trade_assets and the three typed asset sub-tables) as the trades
-- poller (src/shop/market/trades.rs) fills them. Not carried over: the
-- mv_trades materialized view and squid_trades.* (0004, 0005, 0011, 0012),
-- which join squid_marketplace.nft/item for owner and supply checks and have
-- no data source in v2; the wallet-signed federation log (0001, the
-- market_*_local tables), favorites, usage grants, coupons and item neighbours,
-- which arrive with marketplace writes in stage 5.
--
-- Mirrored rows stay distinguishable from local authority: `mirrored_from`
-- names the upstream a trade was copied from and is NULL for a trade signed
-- into this node; the mirror inserts with ON CONFLICT DO NOTHING, so it never
-- overwrites a local row that carries the same signature. `trades_mirror` is
-- the one-row pass marker: a restart resumes at `next_skip` and a pass whose
-- `completed_at` is newer than its `started_at` walked every upstream page.
-- Every timestamp column is `timestamp without time zone` holding UTC.

CREATE SCHEMA shop;

-- One authority for every replica's broadcast admission. The seed runs only
-- when the table is created; startup and repeated migration preserve edits.
CREATE TABLE shop.relayer_control (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    enabled boolean NOT NULL DEFAULT true,
    signer_preference text NOT NULL DEFAULT 'auto'
        CHECK (signer_preference IN ('auto', 'oz', 'direct')),
    revision bigint NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now())
);
INSERT INTO shop.relayer_control (singleton) VALUES (true);

-- The last nonce a Shop direct signer attempted to send per chain and relayer
-- wallet, read and written only inside that wallet's nonce-lock transaction
-- (`pg_advisory_xact_lock`, `shop/src/evm/signer.rs`), so a write commits
-- when the lock is released. `max_pending` is the highest `pending`
-- transaction count read for the wallet and `pending_rose_at` the database
-- clock when it last rose or a send was last signed at it above `last_nonce`
-- (a gap fill raises `max_pending` to the count it brings instead):
-- a `pending` count at or below `last_nonce` is taken as a lagging node while
-- that is recent. One row per wallet and chain, one primary-key upsert per
-- send.
CREATE TABLE shop.relayer_nonces (
    chain_id bigint NOT NULL,
    address varchar(42) NOT NULL,
    last_nonce bigint NOT NULL CHECK (last_nonce >= 0),
    max_pending bigint NOT NULL CHECK (max_pending >= 0),
    pending_rose_at timestamp without time zone NOT NULL,
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    PRIMARY KEY (chain_id, address),
    CONSTRAINT relayer_nonces_address_lowercase CHECK (address = lower(address))
);

-- The transaction a Shop direct signer attempted to send at each nonce of a
-- relayer wallet, written in the same statement and lock transaction as
-- `shop.relayer_nonces` (a gap fill replaces the row at its nonce). Before a
-- gap fill the signer looks up the transactions stored from the `pending`
-- count up and fills only a nonce whose transaction the node answers it does
-- not know. Rows below the wallet's finalized transaction count are pruned
-- every 64 nonces, so a wallet keeps its nonces from that count up plus those
-- sent since the last prune.
CREATE TABLE shop.relayer_sent_nonces (
    chain_id bigint NOT NULL,
    address varchar(42) NOT NULL,
    nonce bigint NOT NULL CHECK (nonce >= 0),
    tx_hash varchar(66) NOT NULL,
    sent_at timestamp without time zone NOT NULL,
    PRIMARY KEY (chain_id, address, nonce),
    CONSTRAINT relayer_sent_nonces_address_lowercase CHECK (address = lower(address))
);

CREATE TYPE shop.trade_type AS ENUM ('bid', 'public_nft_order', 'public_item_order');
CREATE TYPE shop.asset_direction_type AS ENUM ('sent', 'received');

CREATE TABLE shop.trades (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    network text NOT NULL,
    chain_id integer NOT NULL,
    signature text NOT NULL UNIQUE,
    hashed_signature text NOT NULL UNIQUE,
    checks jsonb NOT NULL,
    signer varchar(42) NOT NULL,
    type shop.trade_type NOT NULL,
    expires_at timestamp(3) without time zone NOT NULL,
    effective_since timestamp(3) without time zone NOT NULL,
    contract text NOT NULL DEFAULT '',
    created_at timestamp(3) without time zone NOT NULL DEFAULT timezone('UTC', now())::timestamp(3),
    mirrored_from text,
    mirrored_at timestamp without time zone,
    -- The EIP-712 digest a V3 trade was signed over, the key of its V3
    -- cancellation: stored when POST /v1/trades verifies the signature, or
    -- copied from the trade's source (the marketplace-server import, the
    -- mirror). NULL for a V1/V2 trade and for a V3 one whose source had none;
    -- the trade-events fold accepts it only when the signature recovers the
    -- signer over it (trade_chain_state.digest).
    trade_digest text,
    CONSTRAINT trades_signer_lowercase CHECK (signer = lower(signer)),
    CONSTRAINT trades_trade_digest_hex CHECK (trade_digest ~ '^0x[0-9a-f]{64}$')
);

-- /v1/activity (trades_of_address): WHERE signer = $1 ORDER BY created_at DESC LIMIT.
CREATE INDEX idx_trades_signer_created ON shop.trades (signer, created_at DESC);
-- /v1/trades: ORDER BY created_at DESC LIMIT OFFSET.
CREATE INDEX idx_trades_created_at ON shop.trades (created_at DESC);
-- The unexpired trades of one kind (unified_trades_cte_of): WHERE type = $kind
-- AND expires_at > $now. A Shop feed starts from its kind's open trades, not
-- from every trade's received asset.
CREATE INDEX idx_trades_type_expires ON shop.trades (type, expires_at);

CREATE TABLE shop.trade_assets (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    trade_id uuid NOT NULL REFERENCES shop.trades(id) ON DELETE CASCADE,
    direction shop.asset_direction_type NOT NULL,
    asset_type smallint NOT NULL,
    contract_address varchar(42) NOT NULL,
    beneficiary varchar(42),
    extra text,
    created_at timestamp(3) without time zone NOT NULL DEFAULT timezone('UTC', now())::timestamp(3),
    CONSTRAINT trade_assets_id_contract_key UNIQUE (id, contract_address),
    CONSTRAINT trade_assets_asset_type_known CHECK (asset_type IN (1, 2, 3, 4))
);
-- 1 and 2 (ERC20, USD-pegged MANA) carry a trade_assets_erc20 row, 3 (ERC721)
-- an erc721 row, 4 (collection item) an item row: exactly one sub-row per
-- asset, held by insert_trade's transaction (a cross-table invariant, not a CHECK).

CREATE INDEX idx_trade_assets_trade ON shop.trade_assets (trade_id);
-- /v1/activity (trades_of_address): WHERE beneficiary = $1 ORDER BY created_at DESC LIMIT.
CREATE INDEX idx_trade_assets_beneficiary_created ON shop.trade_assets (beneficiary, created_at DESC) WHERE beneficiary IS NOT NULL;
-- The open trades of the contracts a Shop read names (unified_trades_cte_of):
-- WHERE direction = 'sent' AND contract_address IN (...).
CREATE INDEX idx_trade_assets_sent_contract ON shop.trade_assets (contract_address) WHERE direction = 'sent';
-- The trades paid in USD-pegged MANA (unified_trades_cte_of): a Shop feed of
-- both kinds reads only these of the NFT orders.
CREATE INDEX idx_trade_assets_received_usd ON shop.trade_assets (trade_id) WHERE direction = 'received' AND asset_type = 2;

CREATE TABLE shop.trade_assets_erc721 (
    asset_id uuid NOT NULL UNIQUE REFERENCES shop.trade_assets(id) ON DELETE CASCADE,
    token_id text NOT NULL
);
-- The open listing of one token: /v1/nfts looks up each candidate row's v3
-- listing by token id (then its contract, signer and trade), instead of
-- reading every open listing for every row.
CREATE INDEX trade_assets_erc721_token_idx ON shop.trade_assets_erc721 (token_id);

CREATE TABLE shop.trade_assets_erc20 (
    asset_id uuid NOT NULL UNIQUE REFERENCES shop.trade_assets(id) ON DELETE CASCADE,
    amount numeric(78,0) NOT NULL CHECK (amount >= 0)
);

CREATE TABLE shop.trade_assets_item (
    asset_id uuid NOT NULL UNIQUE REFERENCES shop.trade_assets(id) ON DELETE CASCADE,
    item_id text NOT NULL,
    contract_address varchar(42) NOT NULL,
    CONSTRAINT trade_assets_item_parent_contract FOREIGN KEY (asset_id, contract_address)
        REFERENCES shop.trade_assets (id, contract_address) ON DELETE CASCADE ON UPDATE CASCADE
);

-- The primary-offer lookup starts at the same contract and item as the catalogue row.
CREATE INDEX trade_assets_item_contract_item_idx ON shop.trade_assets_item (contract_address, item_id)
    INCLUDE (asset_id) WHERE item_id ~ '^(0|[1-9][0-9]{0,77})$';

CREATE FUNCTION shop.trade_item_parent_contract() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    SELECT a.contract_address INTO STRICT NEW.contract_address
        FROM shop.trade_assets a WHERE a.id = NEW.asset_id FOR KEY SHARE;
    RETURN NEW;
END;
$$;

CREATE TRIGGER trade_item_parent_contract BEFORE INSERT OR UPDATE OF asset_id ON shop.trade_assets_item
    FOR EACH ROW EXECUTE FUNCTION shop.trade_item_parent_contract();

CREATE TABLE shop.trades_mirror (
    id integer PRIMARY KEY CHECK (id = 1),
    upstream_url text NOT NULL,
    pass bigint NOT NULL DEFAULT 0,
    next_skip bigint NOT NULL DEFAULT 0,
    started_at timestamp without time zone,
    completed_at timestamp without time zone,
    pages_fetched bigint NOT NULL DEFAULT 0,
    rows_fetched bigint NOT NULL DEFAULT 0,
    rows_inserted bigint NOT NULL DEFAULT 0,
    rows_failed bigint NOT NULL DEFAULT 0,
    bytes_downloaded bigint NOT NULL DEFAULT 0,
    list_downloads bigint NOT NULL DEFAULT 0,
    last_error text,
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now())
);

-- ── Stage 5: the chain-derived mirrors ──────────────────────────────────────
--
-- v2 has no squid database. The catalog, items, contracts and collections
-- routes read these two mirrors of the L1/L2 collections subgraphs, filled by
-- `collections-mirror` and `items-mirror` (jobs with a cursor and a pass
-- marker per network in `mirror_state`); every other route reads a subgraph
-- through a bounded, cached reader or is deferred. Identity is (network, contract, item):
-- the wire's `contract-item` id is rendered from the key. Subgraph timestamps
-- stay the subgraph's unix seconds (bigint): the wire emits numbers and no
-- query filters them as time; `mirrored_at` (UTC) is a row's freshness.

CREATE TABLE shop.collections (
    network text NOT NULL,
    contract_address varchar(42) NOT NULL,
    chain_id integer NOT NULL,
    name text NOT NULL,
    symbol text,
    creator varchar(42) NOT NULL,
    owner varchar(42) NOT NULL,
    urn text NOT NULL,
    is_completed boolean NOT NULL,
    is_approved boolean NOT NULL,
    is_editable boolean NOT NULL,
    items_count integer NOT NULL DEFAULT 0,
    minters text[] NOT NULL DEFAULT '{}',
    managers text[] NOT NULL DEFAULT '{}',
    search_is_store_minter boolean NOT NULL DEFAULT false,
    search_text text,
    created_at bigint NOT NULL,
    updated_at bigint NOT NULL,
    reviewed_at bigint NOT NULL,
    first_listed_at bigint,
    mirrored_at timestamp without time zone NOT NULL,
    testnet_verified boolean NOT NULL DEFAULT false,
    PRIMARY KEY (network, contract_address),
    CONSTRAINT collections_network_known CHECK (network IN ('ethereum', 'matic')),
    CONSTRAINT collections_contract_lowercase CHECK (contract_address = lower(contract_address)),
    CONSTRAINT collections_items_count_nonneg CHECK (items_count >= 0)
);

-- /v1/contracts: WHERE is_approved ORDER BY name COLLATE "C" LIMIT OFFSET.
CREATE INDEX collections_approved_name_idx ON shop.collections (name COLLATE "C") WHERE is_approved;
-- /v1/collections?creator= and /v3/catalog/creators.
CREATE INDEX collections_creator_idx ON shop.collections (creator);
-- /v1/collections?contractAddress= and contract-keyed lookups without network.
CREATE INDEX collections_contract_idx ON shop.collections (contract_address);

CREATE TABLE shop.items (
    network text NOT NULL,
    contract_address varchar(42) NOT NULL,
    item_id numeric(78,0) NOT NULL,
    chain_id integer NOT NULL,
    item_type text NOT NULL,
    urn text NOT NULL,
    creator varchar(42) NOT NULL,
    beneficiary varchar(42),
    rarity text NOT NULL,
    total_supply numeric(78,0) NOT NULL,
    max_supply numeric(78,0) NOT NULL,
    available numeric(78,0) NOT NULL,
    price numeric(78,0) NOT NULL,
    image text,
    name text NOT NULL,
    description text,
    category text NOT NULL,
    body_shapes text[] NOT NULL DEFAULT '{}',
    is_smart boolean NOT NULL DEFAULT false,
    emote_loop boolean,
    emote_has_sound boolean,
    emote_has_geometry boolean,
    emote_outcome_type text,
    search_is_store_minter boolean NOT NULL DEFAULT false,
    search_is_collection_approved boolean NOT NULL DEFAULT false,
    created_at bigint NOT NULL,
    updated_at bigint NOT NULL,
    reviewed_at bigint NOT NULL,
    sold_at bigint NOT NULL DEFAULT 0,
    first_listed_at bigint,
    min_price numeric(78,0),
    max_listing_price numeric(78,0),
    min_listing_price numeric(78,0),
    listings integer,
    owners integer,
    mirrored_at timestamp without time zone NOT NULL,
    -- The subgraph `Item.searchText`, for the lambdas catalog's `textSearch`.
    search_text text,
    -- The item minters holding an allowance, in the order first granted, and
    -- what each holds (the collections index's fold; empty in the mirror's
    -- copy, which has no item minters).
    minters text[] NOT NULL DEFAULT '{}',
    minter_allowances numeric(78,0)[] NOT NULL DEFAULT '{}',
    testnet_verified boolean NOT NULL DEFAULT false,
    content_hash text,
    PRIMARY KEY (network, contract_address, item_id),
    CONSTRAINT items_urn_key UNIQUE (urn),
    CONSTRAINT items_network_known CHECK (network IN ('ethereum', 'matic')),
    CONSTRAINT items_contract_lowercase CHECK (contract_address = lower(contract_address)),
    CONSTRAINT items_type_known CHECK (item_type IN ('wearable_v1', 'wearable_v2', 'smart_wearable_v1', 'emote_v1')),
    CONSTRAINT items_available_nonneg CHECK (available >= 0),
    CONSTRAINT items_price_nonneg CHECK (price >= 0)
);

-- /v1/items?creator= and the creators rail.
CREATE INDEX items_creator_idx ON shop.items (creator);
-- The badge recounts (a creator's items, creators in address order) and the
-- routes filtering on lower(creator): the mirror lowercases, nothing checks.
CREATE INDEX items_creator_lower_idx ON shop.items (lower(creator));
-- /v3/catalog/items, the default sort: WHERE search_is_collection_approved
-- ORDER BY created_at DESC LIMIT 24 (an index scan that stops at the LIMIT
-- since the page dropped its COUNT(*) OVER(); METRICS.md Q9). The /v1,/v2
-- catalog sorts are on first_listed_at, sold_at and the price CASEs and read
-- the heap until a measured page says otherwise.
CREATE INDEX items_approved_created_idx ON shop.items (created_at DESC) WHERE search_is_collection_approved;
-- The items routes' totals (items::ServedItems): COUNT(*) over the rows this
-- node serves, each on its network's chain and on a testnet proven there,
-- and for /v3/catalog/items approved. An index-only count, as the approved
-- count was before the chain check.
CREATE INDEX items_served_idx ON shop.items (search_is_collection_approved, network, chain_id, testnet_verified);
-- /v1/items, /v1/catalog, /v3/catalog/related, /v3/catalog/suggested, and
-- credits pricing: contract_address and (contract_address, item_id) lookups
-- without network.
CREATE INDEX items_contract_item_idx ON shop.items (contract_address, item_id);

-- One row per (mirror, network): the in-flight keyset (persisted per page so
-- a kill -9 resumes at that page) and the last complete pass, which a route
-- over the mirror requires before answering (NULL = the unavailable envelope).
CREATE TABLE shop.mirror_state (
    mirror text NOT NULL,
    network text NOT NULL,
    source_url text NOT NULL,
    pass_started_at timestamp without time zone,
    cursor_updated_at bigint,
    cursor_id text,
    pages_fetched bigint NOT NULL DEFAULT 0,
    rows_upserted bigint NOT NULL DEFAULT 0,
    last_complete_pass_at timestamp without time zone,
    last_complete_pass_rows bigint,
    last_error text,
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    chain_id bigint,
    pass_block_hash text,
    marks_item_rows boolean NOT NULL DEFAULT false,
    CONSTRAINT mirror_state_verified_item_rows CHECK (
        mirror <> 'items' OR marks_item_rows OR
        (pass_block_hash IS NULL AND COALESCE(chain_id,0) NOT IN (11155111,80002))
    ),
    PRIMARY KEY (mirror, network),
    CONSTRAINT mirror_state_known_mirror CHECK (mirror IN ('collections', 'items')),
    CONSTRAINT mirror_state_network_known CHECK (network IN ('ethereum', 'matic'))
);

-- Keep the attribution fields from the last completed Ethereum v1 mirror
-- passes. The next full sweep updates the live catalogue before it publishes.
CREATE TABLE shop.v1_royalty_collection (
    contract_address text PRIMARY KEY,
    urn text NOT NULL,
    creator text NOT NULL
);

CREATE TABLE shop.v1_royalty_item (
    urn text PRIMARY KEY,
    contract_address text NOT NULL,
    creator text NOT NULL
);

CREATE INDEX v1_royalty_item_creator_idx ON shop.v1_royalty_item (creator);

CREATE OR REPLACE FUNCTION shop.publish_v1_royalty_catalogue(
    p_mirror text, p_started timestamp without time zone, p_finished timestamp without time zone
) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    IF p_mirror = 'collections' THEN
        DELETE FROM shop.v1_royalty_collection saved
        WHERE NOT EXISTS (
            SELECT FROM shop.collections c
            WHERE c.network = 'ethereum' AND c.chain_id = 1
              AND c.contract_address = saved.contract_address
              AND c.mirrored_at BETWEEN p_started AND p_finished
        );

        INSERT INTO shop.v1_royalty_collection AS saved (contract_address, urn, creator)
        SELECT c.contract_address, c.urn, c.creator
        FROM shop.collections c
        WHERE c.network = 'ethereum' AND c.chain_id = 1
          AND c.mirrored_at BETWEEN p_started AND p_finished
        ON CONFLICT (contract_address) DO UPDATE SET urn = EXCLUDED.urn, creator = EXCLUDED.creator
        WHERE (saved.urn, saved.creator) IS DISTINCT FROM (EXCLUDED.urn, EXCLUDED.creator);
    ELSIF p_mirror = 'items' THEN
        DELETE FROM shop.v1_royalty_item saved
        WHERE NOT EXISTS (
            SELECT FROM shop.items i
            WHERE i.network = 'ethereum' AND i.chain_id = 1 AND i.item_type = 'wearable_v1'
              AND i.urn = saved.urn AND i.mirrored_at BETWEEN p_started AND p_finished
        );

        INSERT INTO shop.v1_royalty_item AS saved (urn, contract_address, creator)
        SELECT i.urn, i.contract_address, i.creator
        FROM shop.items i
        WHERE i.network = 'ethereum' AND i.chain_id = 1 AND i.item_type = 'wearable_v1'
          AND i.mirrored_at BETWEEN p_started AND p_finished
        ON CONFLICT (urn) DO UPDATE SET contract_address = EXCLUDED.contract_address, creator = EXCLUDED.creator
        WHERE (saved.contract_address, saved.creator) IS DISTINCT FROM (EXCLUDED.contract_address, EXCLUDED.creator);
    END IF;
END;
$$;

-- This trigger uses columns written by both old and new mirror workers.
CREATE OR REPLACE FUNCTION shop.publish_v1_royalties_on_completion() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        IF OLD.network = 'ethereum' THEN
            PERFORM shop.publish_v1_royalty_catalogue(OLD.mirror, NULL, NULL);
        END IF;
        RETURN OLD;
    END IF;

    IF NEW.network = 'ethereum'
       AND (TG_OP = 'INSERT' OR NEW.last_complete_pass_at IS DISTINCT FROM OLD.last_complete_pass_at) THEN
        PERFORM shop.publish_v1_royalty_catalogue(
            NEW.mirror,
            CASE WHEN NEW.chain_id = 1 OR (NEW.chain_id IS NULL AND NEW.pass_block_hash IS NULL)
                THEN NEW.pass_started_at END,
            NEW.last_complete_pass_at
        );
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER publish_v1_royalties_on_completion
AFTER INSERT OR UPDATE OF last_complete_pass_at OR DELETE ON shop.mirror_state
FOR EACH ROW EXECUTE FUNCTION shop.publish_v1_royalties_on_completion();

-- ── Stage 5: local authority (behind DATA_WRITES_ENABLED) ───────────────────
--
-- Favorites (the old `favorites` schema of the marketplace favorites
-- service): lists, picks and per-list grants. `item_id` is the wire's
-- `contract-itemId`; no FK to items (a pick may precede the mirror row).

CREATE TABLE shop.lists (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name text NOT NULL,
    description text,
    user_address varchar(42) NOT NULL,
    is_private boolean NOT NULL DEFAULT false,
    permission text,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone,
    CONSTRAINT lists_user_lowercase CHECK (user_address = lower(user_address)),
    CONSTRAINT lists_permission_known CHECK (permission IS NULL OR permission IN ('edit', 'view')),
    CONSTRAINT lists_name_user_unique UNIQUE (name, user_address)
);

-- /v1/lists for a wallet.
CREATE INDEX lists_user_idx ON shop.lists (user_address);

CREATE TABLE shop.picks (
    item_id text NOT NULL,
    user_address varchar(42) NOT NULL,
    list_id uuid NOT NULL REFERENCES shop.lists(id) ON DELETE CASCADE,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    PRIMARY KEY (item_id, user_address, list_id),
    CONSTRAINT picks_item_lowercase CHECK (item_id = lower(item_id)),
    CONSTRAINT picks_user_lowercase CHECK (user_address = lower(user_address))
);

-- The per-list page (WHERE list_id ORDER BY created_at DESC).
CREATE INDEX picks_list_id_idx ON shop.picks (list_id, created_at DESC);

-- The catalog's pick counts: GROUP BY item_id WHERE item_id = ANY($1).
CREATE INDEX picks_item_idx ON shop.picks (item_id);

-- The Transak partner access token every replica shares (`market::transak`).
-- Transak invalidates the previous token whenever it issues a new one, so one
-- replica refreshes it at a time. It claims the row by setting
-- `refreshing_until` in one statement, while no claim is live and the token
-- still needs replacing. It calls Transak holding no transaction, then stores
-- the token and clears the claim. A failed refresh keeps the claim for 10 s,
-- so the others back off. The other replicas read the row.
-- `access_token` and `expires_at` are NULL until the first refresh.
-- `refreshed_at` limits refreshes driven by a 401 to one per 30 s. One row.
-- The token is a bearer, never logged.
CREATE TABLE shop.transak_access_token (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    access_token text,
    expires_at timestamp without time zone,
    refreshed_at timestamp without time zone,
    refreshing_until timestamp without time zone,
    CONSTRAINT transak_access_token_complete CHECK ((access_token IS NULL) = (expires_at IS NULL))
);

CREATE TABLE shop.list_acl (
    list_id uuid NOT NULL REFERENCES shop.lists(id) ON DELETE CASCADE,
    permission text NOT NULL,
    grantee text NOT NULL,
    PRIMARY KEY (list_id, permission, grantee),
    CONSTRAINT list_acl_permission_known CHECK (permission IN ('edit', 'view'))
);

-- The shop's hard-coded shared default list (upstream 1678303321034 +
-- 1687172729802): owned by the zero address, every user picks into it and
-- reads back only their own picks.
INSERT INTO shop.lists (id, name, description, user_address, is_private)
VALUES ('70ab6873-4a03-4eb2-b331-4b8be0e0b8af', 'Wishlist', 'Find all your wished items here',
        '0x0000000000000000000000000000000000000000', false);

-- The one cancellation record of a v3 trade this node knows: the signer's
-- own signed cancellation or an operator's force-cancel. The bids/orders
-- status rule is `open` unless expired or present here; on-chain executions
-- and signature-index invalidation wait for the trade_events indexer.
CREATE TABLE shop.trade_cancellations (
    target_hashed_signature text PRIMARY KEY,
    kind text NOT NULL,
    signer varchar(42) NOT NULL,
    signature text,
    reason text NOT NULL DEFAULT '',
    cancelled_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT trade_cancellations_kind_known CHECK (kind IN ('signer', 'operator')),
    CONSTRAINT trade_cancellations_signer_lowercase CHECK (signer = lower(signer)),
    CONSTRAINT trade_cancellations_signed_when_signer CHECK (kind <> 'signer' OR signature IS NOT NULL)
);

-- Operator moderation (the old 0003_admin_moderation.sql, keyed on
-- shop.trades.hashed_signature). No FK to trades: a flag outlives a
-- swept mirrored trade as history.
CREATE TABLE shop.moderation_flags (
    target_hash text PRIMARY KEY,
    target_kind text NOT NULL,
    severity text NOT NULL DEFAULT 'review',
    reason text NOT NULL DEFAULT '',
    flagged_by text NOT NULL,
    flagged_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT moderation_flags_kind_known CHECK (target_kind IN ('bid', 'order', 'trade')),
    CONSTRAINT moderation_flags_severity_known CHECK (severity IN ('review', 'hide', 'block'))
);

-- /admin/market/flags?kind= newest first.
CREATE INDEX moderation_flags_kind_idx ON shop.moderation_flags (target_kind, flagged_at DESC);

CREATE TABLE shop.disputes (
    trade_hash text PRIMARY KEY,
    status text NOT NULL DEFAULT 'open',
    reason text NOT NULL DEFAULT '',
    resolution text NOT NULL DEFAULT '',
    opened_by text NOT NULL,
    opened_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    resolved_by text,
    resolved_at timestamp without time zone,
    CONSTRAINT disputes_status_known CHECK (status IN ('open', 'resolved', 'rejected')),
    CONSTRAINT disputes_resolved_iff_closed CHECK ((status = 'open') = (resolved_at IS NULL))
);

-- The open-disputes list: WHERE status = 'open' ORDER BY opened_at DESC.
CREATE INDEX disputes_status_idx ON shop.disputes (status, opened_at DESC);

CREATE TABLE shop.admin_audit (
    id bigint PRIMARY KEY GENERATED ALWAYS AS IDENTITY,
    actor text NOT NULL,
    action text NOT NULL,
    target_kind text NOT NULL,
    target_hash text NOT NULL,
    detail jsonb NOT NULL DEFAULT '{}'::jsonb,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now())
);

-- /admin/market/audit?target=: the target's history, newest first.
CREATE INDEX admin_audit_target_idx ON shop.admin_audit (target_kind, target_hash, id DESC);

-- ── Stage 5 remainder: the marketplace chain indexes and coupons ───────────
--
-- Two fresh eth_getLogs indexers in the land_authz shape: `nft` (the ERC-721 Transfer logs of every
-- collection the collections mirror knows, the DCLRegistrar's names and the
-- legacy Marketplace orders; LAND and estates stay land_authz's facts) and
-- `trade_events` (the off-chain marketplace contracts' Traded,
-- SignatureCancelled and signature-index logs). Each keeps an append-only log
-- keyed by the chain's position, a durable per-network cursor advanced in the
-- same transaction as the log rows of its window, and a deterministic fold
-- (`fold_through`: the block the last fold covered, whatever its publish;
-- the next fold starts there). Readers trust an index only once its cursor
-- is published (`folded_block`: folded within the head lag, recently):
-- before that the routes answer the unavailable envelope. Block times are
-- the chain's unix seconds.

CREATE TABLE shop.chain_cursor (
    indexer text NOT NULL,
    network text NOT NULL,
    start_block bigint NOT NULL,
    last_block bigint NOT NULL,
    last_block_hash text,
    last_block_time bigint,
    fold_through bigint,
    folded_block bigint,
    folded_at timestamp without time zone,
    sale_input_epoch uuid NOT NULL DEFAULT gen_random_uuid(),
    sale_covered_rewinds integer,
    sale_input_version integer,
    sale_verified_through bigint,
    sale_dirty_from bigint,
    sale_repair_upper bigint,
    sale_history_revision bigint NOT NULL DEFAULT 0,
    full_history boolean NOT NULL,
    reorg_rewinds integer NOT NULL DEFAULT 0,
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    -- The chain the history was read from, as the source proved it; NULL on
    -- a row written before the binding until a pass proves it (not ready).
    chain_id bigint,
    -- Raised by the job that takes the projection, on the session holding
    -- its lease; every write to the projection checks it before commit.
    owner_generation bigint NOT NULL DEFAULT 0,
    -- A history not proven on the expected chain: not walked, rewound or
    -- published until an operator revalidates or rebuilds it.
    quarantined_at timestamp without time zone,
    quarantine_reason text,
    -- Set by an operator: the owner rebuilds the projection from its start
    -- block with its own cleanup, in a fenced transaction.
    rebuild_requested_at timestamp without time zone,
    -- Set when the cursor block was found on another branch than its stored
    -- hash, with the publication withdrawn, while the recovery searches;
    -- cleared by the rewind or by a pass that proves the cursor again.
    -- Readers of the height without the publication skip it meanwhile.
    diverged_at timestamp without time zone,
    -- Raised by the rebuild that clears the projection and by the estate
    -- repair's refold: with reorg_rewinds, every rewrite of rows in place.
    rebuilds integer NOT NULL DEFAULT 0,
    -- An old binary omits this column when claiming its lease. It cannot
    -- take the Sepolia trades cursor and publish a history missing V1.
    sepolia_trade_v1 boolean NOT NULL DEFAULT false,
    PRIMARY KEY (indexer, network),
    CONSTRAINT chain_cursor_indexer_known CHECK (indexer IN ('nft', 'trade_events', 'rentals', 'mana_transfers', 'sales', 'committee', 'rentals_sepolia', 'third_party_registry', 'collections')),
    CONSTRAINT chain_cursor_sepolia_trade_v1 CHECK (
        indexer <> 'trade_events' OR chain_id IS DISTINCT FROM 11155111 OR sepolia_trade_v1 OR quarantined_at IS NOT NULL),
    CONSTRAINT chain_cursor_network_known CHECK (network IN ('ethereum', 'matic')),
    CONSTRAINT chain_cursor_fold_within_indexed CHECK (fold_through IS NULL OR fold_through <= last_block),
    CONSTRAINT chain_cursor_folded_within_indexed CHECK (folded_block IS NULL OR folded_block <= last_block),
    CONSTRAINT chain_cursor_hash_shape CHECK (last_block_hash IS NULL OR last_block_hash ~ '^0x[0-9a-f]{64}$'),
    CONSTRAINT chain_cursor_quarantine_reason CHECK ((quarantined_at IS NULL) = (quarantine_reason IS NULL))
);

-- The points a projection's cursor committed (a window's end, read in the
-- same bracket as its logs and proven to extend the point before it), the
-- newest 64 per projection, written with each advance. A reorg past the
-- confirmation depth rewinds to the newest one still on the chain instead of
-- the start block; that rewind drops the ones past it, a full rewind or a
-- rebuild all of them. Read only once a reorg is seen.
CREATE TABLE shop.chain_checkpoint (
    indexer text NOT NULL,
    network text NOT NULL,
    block_number bigint NOT NULL,
    block_hash text NOT NULL,
    block_time bigint NOT NULL,
    PRIMARY KEY (indexer, network, block_number),
    FOREIGN KEY (indexer, network) REFERENCES shop.chain_cursor (indexer, network) ON DELETE CASCADE,
    CONSTRAINT chain_checkpoint_hash_shape CHECK (block_hash ~ '^0x[0-9a-f]{64}$')
);

-- Unacknowledged sales-accounting input changes, one row per projection.
CREATE TABLE shop.sale_input_change (
    network text NOT NULL,
    indexer text NOT NULL,
    base_epoch uuid NOT NULL,
    base_revision bigint NOT NULL,
    end_epoch uuid NOT NULL,
    end_revision bigint NOT NULL,
    through_block bigint NOT NULL,
    -- NULL records two conflicting observations of the same predecessor.
    through_hash text,
    CONSTRAINT sale_input_change_hash_shape CHECK (through_hash ~ '^0x[0-9a-f]{64}$'),
    CONSTRAINT sale_input_change_indexer CHECK (indexer IN ('nft','sales','trade_events')),
    CONSTRAINT sale_input_change_height CHECK (through_block >= 0),
    PRIMARY KEY (network, indexer),
    FOREIGN KEY (indexer, network) REFERENCES shop.chain_cursor (indexer, network) ON DELETE CASCADE
);

-- A pre-CreateEstate writer can rebuild the NFT projection to the same
-- block and hash. Invalidate its archive proof when any writer resets it.
CREATE FUNCTION shop.reset_estate_creation_repair() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM shop.worker_progress WHERE worker = 'nft_estate_creations' AND scope = 1;
    RETURN NULL;
END;
$$;

CREATE TRIGGER reset_estate_creation_repair
AFTER UPDATE OF last_block ON shop.chain_cursor
FOR EACH ROW WHEN (OLD.indexer = 'nft' AND OLD.network = 'ethereum'
    AND NEW.last_block < OLD.last_block AND NEW.last_block = NEW.start_block - 1
    AND NEW.last_block_hash IS NULL AND NEW.reorg_rewinds = OLD.reorg_rewinds
    AND OLD.rebuild_requested_at IS NOT NULL AND NEW.rebuild_requested_at IS NULL)
EXECUTE FUNCTION shop.reset_estate_creation_repair();

-- The collections the nft walk has taken in, and from which block. A
-- collection the mirror reports after the walk passed its creation gets a
-- backfill range [backfill_from_block, walked_from_block - 1], walked by its
-- own lane (progress in backfilled_to_block) before the network publishes;
-- its completion sets refold_owed, which the next fold clears after
-- refolding every token of the contract (the backfilled rows sit below the
-- fold's block marker).
CREATE TABLE shop.nft_contract (
    network text NOT NULL,
    contract_address varchar(42) NOT NULL,
    walked_from_block bigint NOT NULL,
    backfill_from_block bigint,
    backfilled_to_block bigint,
    refold_owed boolean NOT NULL DEFAULT false,
    added_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    PRIMARY KEY (network, contract_address),
    CONSTRAINT nft_contract_network_known CHECK (network IN ('ethereum', 'matic')),
    CONSTRAINT nft_contract_lowercase CHECK (contract_address = lower(contract_address)),
    CONSTRAINT nft_contract_backfill_before_walk CHECK (backfill_from_block IS NULL OR backfill_from_block < walked_from_block),
    CONSTRAINT nft_contract_backfill_progress CHECK (backfilled_to_block IS NULL OR (backfill_from_block IS NOT NULL AND backfilled_to_block < walked_from_block))
);

-- The collections without an nft walk watch (`shop.nft_contract` row), with
-- their creation time: the sales fold's coverage check, and the reads that
-- admit a latest sale through it, ask whether any was created by the walk's
-- last block time (`sale_fold::inputs`), reading this set instead of probing
-- every collection. Statement triggers on both tables keep it exact at every
-- commit, whichever binary writes, each first taking its networks' rows of
-- `shop.nft_watch_fence`.
CREATE TABLE shop.nft_watch_missing (
    network text NOT NULL,
    contract_address varchar(42) NOT NULL,
    created_at bigint NOT NULL,
    PRIMARY KEY (network, contract_address)
);

-- The coverage check: the network's earliest created_at, its first entry,
-- against the walk's time.
CREATE INDEX nft_watch_missing_created_idx ON shop.nft_watch_missing (network, created_at);

-- One row per network, which every trigger keeping `shop.nft_watch_missing`
-- updates before it reads either table or writes the set: one writer at a
-- time per network, until it commits. A writer at READ COMMITTED waits for
-- the previous one and its next statements see what that one committed; one
-- at REPEATABLE READ or SERIALIZABLE whose snapshot is older than the row's
-- last update fails with a serialization failure and its job retries the
-- whole transaction. A row its snapshot cannot see (the snapshot predates
-- these objects) is the same failure. Writers keep to one network per
-- transaction; one that writes several takes their rows in network order
-- before its first write (`take_nft_watch_fence` does, for one statement).
CREATE TABLE shop.nft_watch_fence (
    network text PRIMARY KEY,
    generation bigint NOT NULL DEFAULT 0,
    CONSTRAINT nft_watch_fence_network_known CHECK (network IN ('ethereum', 'matic'))
);

CREATE FUNCTION shop.take_nft_watch_fence(networks text[]) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE
    net text;
BEGIN
    FOR net IN SELECT DISTINCT n FROM unnest(networks) AS n ORDER BY n LOOP
        UPDATE shop.nft_watch_fence SET generation = generation + 1 WHERE network = net;
        IF NOT FOUND THEN
            RAISE EXCEPTION 'the nft watch fence of % is not in this snapshot', net
                USING ERRCODE = 'serialization_failure';
        END IF;
    END LOOP;
END;
$$;

-- A collection inserted, deleted, or updated in its identity or creation
-- time: the set follows. An update that changes neither takes nothing.
CREATE FUNCTION shop.keep_nft_watch_missing_collections() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        IF NOT EXISTS (SELECT 1 FROM new_rows) THEN
            RETURN NULL;
        END IF;
        PERFORM shop.take_nft_watch_fence(ARRAY(SELECT network FROM new_rows));
        INSERT INTO shop.nft_watch_missing (network, contract_address, created_at)
        SELECT n.network, n.contract_address, n.created_at FROM new_rows n
        WHERE NOT EXISTS (SELECT 1 FROM shop.nft_contract k
                          WHERE k.network = n.network AND k.contract_address = n.contract_address)
        ON CONFLICT (network, contract_address) DO UPDATE SET created_at = EXCLUDED.created_at;
    ELSIF TG_OP = 'DELETE' THEN
        IF NOT EXISTS (SELECT 1 FROM old_rows) THEN
            RETURN NULL;
        END IF;
        PERFORM shop.take_nft_watch_fence(ARRAY(SELECT network FROM old_rows));
        DELETE FROM shop.nft_watch_missing m USING old_rows o
        WHERE m.network = o.network AND m.contract_address = o.contract_address;
    ELSE
        -- The rows whose identity or creation time the statement changed:
        -- the old values gone, the new ones come.
        IF NOT EXISTS (
            SELECT network, contract_address, created_at FROM old_rows
            EXCEPT ALL SELECT network, contract_address, created_at FROM new_rows
        ) AND NOT EXISTS (
            SELECT network, contract_address, created_at FROM new_rows
            EXCEPT ALL SELECT network, contract_address, created_at FROM old_rows
        ) THEN
            RETURN NULL;
        END IF;
        PERFORM shop.take_nft_watch_fence(ARRAY(
            SELECT network FROM (SELECT network, contract_address, created_at FROM old_rows
                                 EXCEPT ALL SELECT network, contract_address, created_at FROM new_rows) g
            UNION
            SELECT network FROM (SELECT network, contract_address, created_at FROM new_rows
                                 EXCEPT ALL SELECT network, contract_address, created_at FROM old_rows) c));
        DELETE FROM shop.nft_watch_missing m
        USING (SELECT network, contract_address, created_at FROM old_rows
               EXCEPT ALL SELECT network, contract_address, created_at FROM new_rows) g
        WHERE m.network = g.network AND m.contract_address = g.contract_address;
        INSERT INTO shop.nft_watch_missing (network, contract_address, created_at)
        SELECT c.network, c.contract_address, c.created_at
        FROM (SELECT network, contract_address, created_at FROM new_rows
              EXCEPT ALL SELECT network, contract_address, created_at FROM old_rows) c
        WHERE NOT EXISTS (SELECT 1 FROM shop.nft_contract k
                          WHERE k.network = c.network AND k.contract_address = c.contract_address)
        ON CONFLICT (network, contract_address) DO UPDATE SET created_at = EXCLUDED.created_at;
    END IF;
    RETURN NULL;
END;
$$;

-- A watch inserted, deleted, or moved to another identity: the set follows.
-- An update that keeps every identity (the walk's progress) takes nothing.
CREATE FUNCTION shop.keep_nft_watch_missing_contracts() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        IF NOT EXISTS (SELECT 1 FROM new_rows) THEN
            RETURN NULL;
        END IF;
        PERFORM shop.take_nft_watch_fence(ARRAY(SELECT network FROM new_rows));
        DELETE FROM shop.nft_watch_missing m USING new_rows n
        WHERE m.network = n.network AND m.contract_address = n.contract_address;
    ELSIF TG_OP = 'DELETE' THEN
        IF NOT EXISTS (SELECT 1 FROM old_rows) THEN
            RETURN NULL;
        END IF;
        PERFORM shop.take_nft_watch_fence(ARRAY(SELECT network FROM old_rows));
        INSERT INTO shop.nft_watch_missing (network, contract_address, created_at)
        SELECT c.network, c.contract_address, c.created_at
        FROM old_rows o JOIN shop.collections c ON c.network = o.network AND c.contract_address = o.contract_address
        WHERE NOT EXISTS (SELECT 1 FROM shop.nft_contract k
                          WHERE k.network = o.network AND k.contract_address = o.contract_address)
        ON CONFLICT (network, contract_address) DO UPDATE SET created_at = EXCLUDED.created_at;
    ELSE
        -- Only identities moved matter: the old ones lost their watch, the
        -- new ones gained one.
        IF NOT EXISTS (
            SELECT network, contract_address FROM old_rows
            EXCEPT ALL SELECT network, contract_address FROM new_rows
        ) AND NOT EXISTS (
            SELECT network, contract_address FROM new_rows
            EXCEPT ALL SELECT network, contract_address FROM old_rows
        ) THEN
            RETURN NULL;
        END IF;
        PERFORM shop.take_nft_watch_fence(ARRAY(
            SELECT network FROM (SELECT network, contract_address FROM old_rows
                                 EXCEPT ALL SELECT network, contract_address FROM new_rows) g
            UNION
            SELECT network FROM (SELECT network, contract_address FROM new_rows
                                 EXCEPT ALL SELECT network, contract_address FROM old_rows) c));
        DELETE FROM shop.nft_watch_missing m
        USING (SELECT network, contract_address FROM new_rows
               EXCEPT ALL SELECT network, contract_address FROM old_rows) c
        WHERE m.network = c.network AND m.contract_address = c.contract_address;
        INSERT INTO shop.nft_watch_missing (network, contract_address, created_at)
        SELECT c.network, c.contract_address, c.created_at
        FROM (SELECT network, contract_address FROM old_rows
              EXCEPT ALL SELECT network, contract_address FROM new_rows) g
        JOIN shop.collections c ON c.network = g.network AND c.contract_address = g.contract_address
        WHERE NOT EXISTS (SELECT 1 FROM shop.nft_contract k
                          WHERE k.network = g.network AND k.contract_address = g.contract_address)
        ON CONFLICT (network, contract_address) DO UPDATE SET created_at = EXCLUDED.created_at;
    END IF;
    RETURN NULL;
END;
$$;

CREATE FUNCTION shop.refuse_nft_watch_truncate() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'shop.% is not truncated online: delete its rows instead, or truncate it during drained maintenance with its triggers disabled and reseed shop.nft_watch_missing', TG_TABLE_NAME;
END;
$$;

CREATE TRIGGER collections_nft_watch_insert
AFTER INSERT ON shop.collections
REFERENCING NEW TABLE AS new_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_nft_watch_missing_collections();

CREATE TRIGGER collections_nft_watch_update
AFTER UPDATE ON shop.collections
REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_nft_watch_missing_collections();

CREATE TRIGGER collections_nft_watch_delete
AFTER DELETE ON shop.collections
REFERENCING OLD TABLE AS old_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_nft_watch_missing_collections();

CREATE TRIGGER collections_refuse_truncate
BEFORE TRUNCATE ON shop.collections
FOR EACH STATEMENT EXECUTE FUNCTION shop.refuse_nft_watch_truncate();

CREATE TRIGGER nft_contract_nft_watch_insert
AFTER INSERT ON shop.nft_contract
REFERENCING NEW TABLE AS new_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_nft_watch_missing_contracts();

CREATE TRIGGER nft_contract_nft_watch_update
AFTER UPDATE ON shop.nft_contract
REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_nft_watch_missing_contracts();

CREATE TRIGGER nft_contract_nft_watch_delete
AFTER DELETE ON shop.nft_contract
REFERENCING OLD TABLE AS old_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_nft_watch_missing_contracts();

CREATE TRIGGER nft_contract_refuse_truncate
BEFORE TRUNCATE ON shop.nft_contract
FOR EACH STATEMENT EXECUTE FUNCTION shop.refuse_nft_watch_truncate();

-- An upgraded database fills both once, after the triggers, whose locks on
-- the two tables hold back concurrent writers until the migration commits.
INSERT INTO shop.nft_watch_fence (network) VALUES ('ethereum'), ('matic');
INSERT INTO shop.nft_watch_missing (network, contract_address, created_at)
SELECT c.network, c.contract_address, c.created_at FROM shop.collections c
WHERE NOT EXISTS (SELECT 1 FROM shop.nft_contract k
                  WHERE k.network = c.network AND k.contract_address = c.contract_address);

-- The nft log. `contract_address`/`token_id` name the asset (the emitter for
-- a transfer, a v1 issue, a name and a LAND/Estate data event; the order's
-- nftAddress for the three legacy order kinds, whose emitter is the
-- marketplace); `amount` is the order price or the v1 issued id; `detail`
-- the legacy order id, the v1 wearable id, the registered subdomain or the
-- registry's data string; `tx_hash` the log's transaction, NULL on a row
-- indexed before the walk recorded it (an `order_successful` before 0040,
-- another kind before transfers' transactions were recorded) until a replay
-- of the same log fills it.
CREATE TABLE shop.nft_event (
    network text NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    block_time bigint NOT NULL,
    kind text NOT NULL,
    emitter varchar(42) NOT NULL,
    contract_address varchar(42) NOT NULL,
    token_id numeric(78,0) NOT NULL,
    from_address varchar(42),
    to_address varchar(42),
    amount numeric(78,0),
    expires_at bigint,
    detail text,
    tx_hash varchar(66),
    PRIMARY KEY (network, block_number, log_index),
    CONSTRAINT nft_event_network_known CHECK (network IN ('ethereum', 'matic')),
    CONSTRAINT nft_event_kind_known CHECK (kind IN (
        'transfer', 'issue_v1', 'name_registered', 'order_created', 'order_successful', 'order_cancelled', 'land_data')),
    CONSTRAINT nft_event_contract_lowercase CHECK (contract_address = lower(contract_address) AND emitter = lower(emitter)),
    CONSTRAINT nft_event_token_nonneg CHECK (token_id >= 0)
);

-- The fold's per-token legs (DISTINCT ON (contract_address, token_id) ORDER
-- BY block_number, log_index) and a refold's "events of these tokens".
CREATE INDEX nft_event_token_idx ON shop.nft_event (network, contract_address, token_id, block_number, log_index);

-- Successful marketplace fills by network and block range.
CREATE INDEX nft_event_successful_order ON shop.nft_event(network,block_number) WHERE kind='order_successful';

-- The transfer leg of /v1/activity (`activity_transfers`): a wallet's
-- newest transfers out and in on one network, each side walked by time
-- (then position; a legacy row can carry time 0) to its cap.
CREATE INDEX nft_event_transfer_from_idx ON shop.nft_event (network, from_address, block_time DESC, block_number DESC, log_index DESC) WHERE kind = 'transfer';
CREATE INDEX nft_event_transfer_to_idx ON shop.nft_event (network, to_address, block_time DESC, block_number DESC, log_index DESC) WHERE kind = 'transfer';
-- Wallet-filtered accounts also include issuance and NAME registration recipients.
CREATE INDEX nft_event_receipt_to_idx ON shop.nft_event (network, to_address, block_number) WHERE kind IN ('issue_v1', 'name_registered');

-- The ownership fold of the collections' and names' transfers: owner is the
-- latest Transfer's `to` (NULL once burned), the mint the first; item_id and
-- issued_id decode a v2 token id (item << 216 | issued), wearable_id and
-- issued_id come from a v1 Issue log, ens_subdomain from NameRegistered,
-- sold_at from the latest legacy OrderSuccessful.
CREATE TABLE shop.nft (
    network text NOT NULL,
    contract_address varchar(42) NOT NULL,
    token_id numeric(78,0) NOT NULL,
    owner varchar(42),
    item_id numeric(78,0),
    issued_id numeric(78,0),
    wearable_id text,
    ens_subdomain text,
    minted_block bigint NOT NULL,
    minted_at bigint NOT NULL,
    transferred_block bigint NOT NULL,
    transferred_log integer NOT NULL,
    transferred_at bigint NOT NULL,
    sold_at bigint,
    PRIMARY KEY (network, contract_address, token_id),
    CONSTRAINT nft_network_known CHECK (network IN ('ethereum', 'matic'))
)
-- Vacuumed and analyzed after 10,000 changes, not a fraction of its millions
-- of rows: it changes slowly, and its index-only scans need a current
-- visibility map (step 0122 sets the same on existing databases).
WITH (autovacuum_vacuum_scale_factor = 0, autovacuum_vacuum_threshold = 10000,
      autovacuum_vacuum_insert_scale_factor = 0, autovacuum_vacuum_insert_threshold = 10000,
      autovacuum_analyze_scale_factor = 0, autovacuum_analyze_threshold = 10000);

-- /v1/nfts?owner=, the wallet leg of /v3/catalog/suggested and the
-- co-ownership scan: WHERE owner = $1.
CREATE INDEX nft_owner_idx ON shop.nft (owner) WHERE owner IS NOT NULL;
-- The profile ownership reads (`owned_items::TOKENS_V2_SQL`, index-only on
-- the four keys; `TOKENS_V1_SQL`, by owner, Ethereum and the collection's
-- contract): one owner's tokens together, with what their order needs.
-- Only bounded columns (`wearable_id` is unbounded text, read from the heap).
-- `transferred_block >= 0` holds for every row (a block number), and only
-- those two statements state it: no other reader can use the index, so an
-- owner's inventory and pages keep `nft_owner_idx`'s plans (with it, the
-- planner probed this index once per catalogue item for a large owner).
-- Migrate builds it concurrently after its transaction (CONCURRENT_INDEXES in
-- schema_migrate.rs); a prebuild by hand is optional (DATABASE.md).
CREATE INDEX nft_owner_items_idx ON shop.nft (owner, network, contract_address, item_id)
    INCLUDE (transferred_block, transferred_log, token_id) WHERE owner IS NOT NULL AND transferred_block >= 0;
-- The copies of an item: WHERE (network, contract_address, item_id) = ...
-- (the index-served /v1/nfts over a matched item set, ?itemId=).
CREATE INDEX nft_item_idx ON shop.nft (network, contract_address, item_id) WHERE item_id IS NOT NULL;
-- The newest-first browse of /v1/nfts: each source's first `first + skip`
-- held tokens by minted_at DESC, walked per network (an incremental sort
-- orders the ties by contract and token) instead of sorting every candidate.
CREATE INDEX nft_mint_order_idx ON shop.nft (network, minted_at DESC) WHERE owner IS NOT NULL;
-- The recently sold browse of /v1/nfts: each source's first `first + skip`
-- held tokens by their legacy OrderSuccessful time, newest first, ties by
-- contract and token, walked per network.
CREATE INDEX nft_sold_order_idx ON shop.nft (network, sold_at DESC, contract_address, token_id)
    WHERE sold_at IS NOT NULL AND owner IS NOT NULL;
-- A DCL NAME's holders by label, compared lowercased (the NAME source's owner
-- read: worlds' owner and admission, the Admin Toolkit, the lambdas name
-- owner): WHERE lower(ens_subdomain) = ANY($1).
CREATE INDEX nft_ens_label_idx ON shop.nft (lower(ens_subdomain)) WHERE ens_subdomain IS NOT NULL;
-- A holder's NAMEs, in mint order (the creator directory's NAMEs and its
-- claimed-name check): WHERE owner = $1 AND ens_subdomain IS NOT NULL, read
-- index-only. NAMEs are a few tens of thousands of `shop.nft`'s millions, so a
-- creator who holds thousands of NFTs reads only its NAMEs. Built
-- concurrently on an existing database (`schema_migrate::CONCURRENT_INDEXES`).
CREATE INDEX nft_named_owner_idx ON shop.nft (owner) INCLUDE (ens_subdomain, minted_block)
    WHERE ens_subdomain IS NOT NULL;

-- The legacy Marketplace order per token, folded: the latest order event
-- decides (created = open, successful = sold, cancelled = cancelled); a
-- reader treats `open` as live only while unexpired and while the seller
-- still owns the token. expires_at is milliseconds (a seconds value from the
-- 2018 contract is scaled by the fold), created_at/updated_at unix seconds.
CREATE TABLE shop.nft_order (
    network text NOT NULL,
    contract_address varchar(42) NOT NULL,
    token_id numeric(78,0) NOT NULL,
    order_id text NOT NULL,
    marketplace_address varchar(42) NOT NULL,
    status text NOT NULL,
    seller varchar(42) NOT NULL,
    buyer varchar(42),
    price numeric(78,0) NOT NULL,
    expires_at bigint NOT NULL,
    created_at bigint NOT NULL,
    updated_at bigint NOT NULL,
    updated_block bigint NOT NULL,
    updated_log integer NOT NULL,
    PRIMARY KEY (network, contract_address, token_id),
    CONSTRAINT nft_order_status_known CHECK (status IN ('open', 'sold', 'cancelled')),
    CONSTRAINT nft_order_price_nonneg CHECK (price >= 0)
);

-- The open legacy orders of a contract set (the prices histogram, isOnSale,
-- the estate stats): WHERE status = 'open' AND expires_at > $now.
CREATE INDEX nft_order_open_idx ON shop.nft_order (network, contract_address, expires_at) WHERE status = 'open';
-- A seller's open legacy orders with their keys: an owner's on-sale /v1/nfts
-- read builds its listed tokens from that owner's orders alone (`on_sale`,
-- WHERE status = 'open' AND expires_at > $now AND seller = $owner), index-only.
CREATE INDEX nft_order_open_seller_idx ON shop.nft_order (seller, expires_at) INCLUDE (network, contract_address, token_id) WHERE status = 'open';
-- The newest write of a contract's orders on Ethereum, one backward seek:
-- the explorer map polls it for the LAND and Estate registries every 5 s
-- (`land_map::marks_sql`), and a continued map pass reads the orders written
-- past a position by range (`land_map::land_market_since`). Ethereum only,
-- the network the map reads. A fold write that applies a newer event
-- changes `updated_block` and `updated_log`, and PostgreSQL checks a partial
-- index's columns on every row, so such an update of this table, Polygon
-- included, is no longer HOT (`DATABASE.md` "Map grid build workload").
CREATE INDEX nft_order_position_idx ON shop.nft_order (contract_address, updated_block, updated_log) WHERE network = 'ethereum';

-- How far each network's legacy order book (`shop.legacy_order`) is folded,
-- and from which branch: the nft walk's last block and its hash when the
-- order fold last ran, in the nft fold's transaction. No row (a database
-- that predates the book) means the book does not stand. The next NFT fold
-- publishes a proven empty book or opens a private build. The book stands only while the NFT
-- walk's recovery point at that
-- block (`shop.chain_checkpoint`) still has that hash: a rewind (by any
-- binary) drops the points past its target, so a branch republished at the
-- same height brings another hash, and a book left behind past the kept
-- points loses its point. The order fold refolds the orders touched past the
-- lower of this block and the nft fold's own marker, so the book catches up
-- with nft folds that ran without it (a replica on an earlier binary during a
-- rollout). A private rebuild reconciles the rows behind a publication gate.
-- A reader serves the book only while it stands
-- and its block reaches the published nft fold (`folded_block`). This
-- binary's rewind lowers the block to its target and clears the hash.
CREATE TABLE shop.legacy_order_cursor (
    network text PRIMARY KEY,
    folded_through bigint NOT NULL,
    through_hash text,
    CONSTRAINT legacy_order_cursor_network_known CHECK (network IN ('ethereum', 'matic'))
);

-- The tokens whose order events a writer changed at or below the book's
-- marker (`shop.legacy_order_cursor`): the sale-history repair fills a sale's
-- buyer, seller or block time, or inserts a sale the walk missed, on blocks
-- the book has already folded, so a fold that refolds only the tokens touched
-- past its marker would never see them. The trigger below queues them for
-- every writer, an earlier binary's included; the next order fold refolds
-- them and deletes them in its transaction, and a rebuild clears the
-- network's. Workload: a few rows per repair window, emptied by the next fold.
CREATE TABLE shop.legacy_order_refold (
    network text NOT NULL,
    contract_address varchar(42) NOT NULL,
    token_id numeric(78,0) NOT NULL,
    PRIMARY KEY (network, contract_address, token_id),
    CONSTRAINT legacy_order_refold_network_known CHECK (network IN ('ethereum', 'matic'))
);

-- Shadow rebuild progress. The opening point and moving checkpoint fence
-- bind the build to a branch. Once applying starts, only the legacy book
-- stays unpublished, including across a reset onto a different branch.
CREATE TABLE shop.legacy_order_rebuild (
    network text PRIMARY KEY,
    phase text NOT NULL DEFAULT 'scan' CHECK (phase IN ('reset', 'scan', 'build', 'tail',
        'repair_clear', 'repair_scan', 'repair_build', 'reconcile', 'publish', 'cleanup')),
    upto bigint NOT NULL,
    upto_hash text NOT NULL,
    anchor_block bigint NOT NULL,
    anchor_hash text NOT NULL,
    reorg_rewinds integer NOT NULL,
    rebuilds integer NOT NULL,
    visible_through bigint,
    visible_hash text,
    target bigint NOT NULL,
    scan_block bigint NOT NULL DEFAULT -1,
    scan_log integer NOT NULL DEFAULT -1,
    step_block bigint NOT NULL DEFAULT -1,
    step_log integer NOT NULL DEFAULT -1,
    repair_contract varchar(42),
    repair_token numeric(78,0),
    repair_revision bigint,
    applying boolean NOT NULL DEFAULT false,
    reconciled boolean NOT NULL DEFAULT false,
    applied_marketplace varchar(42),
    applied_order text,
    progressed_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT legacy_order_rebuild_network_known CHECK (network IN ('ethereum', 'matic'))
);

-- Only order events already passed by the shadow scan need replay. This
-- queue is independent from the queue read by deployed book writers.
CREATE TABLE shop.legacy_order_build_dirty (
    network text NOT NULL,
    contract_address varchar(42) NOT NULL,
    token_id numeric(78,0) NOT NULL,
    revision bigint NOT NULL DEFAULT 0,
    PRIMARY KEY (network, contract_address, token_id)
);

CREATE FUNCTION shop.note_legacy_order_build_change(
    net text, contract varchar, token numeric, block bigint, idx integer
) RETURNS void LANGUAGE sql AS $$
    INSERT INTO shop.legacy_order_build_dirty AS d (network, contract_address, token_id)
    SELECT r.network, contract, token FROM shop.legacy_order_rebuild r
    WHERE r.network = net AND r.phase NOT IN ('reset', 'cleanup')
      AND (block, idx) <= (r.scan_block, r.scan_log)
    ON CONFLICT (network, contract_address, token_id)
    DO UPDATE SET revision = d.revision + 1;
$$;

CREATE FUNCTION shop.capture_legacy_order_build_change() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP <> 'INSERT' AND OLD.kind IN ('order_created', 'order_successful', 'order_cancelled') THEN
        PERFORM shop.note_legacy_order_build_change(OLD.network, OLD.contract_address,
            OLD.token_id, OLD.block_number, OLD.log_index);
    END IF;
    IF TG_OP <> 'DELETE' AND NEW.kind IN ('order_created', 'order_successful', 'order_cancelled') THEN
        PERFORM shop.note_legacy_order_build_change(NEW.network, NEW.contract_address,
            NEW.token_id, NEW.block_number, NEW.log_index);
    END IF;
    RETURN NULL;
END;
$$;

CREATE TRIGGER nft_event_order_build_insert AFTER INSERT ON shop.nft_event
FOR EACH ROW WHEN (NEW.kind IN ('order_created', 'order_successful', 'order_cancelled'))
EXECUTE FUNCTION shop.capture_legacy_order_build_change();
CREATE TRIGGER nft_event_order_build_update AFTER UPDATE ON shop.nft_event
FOR EACH ROW WHEN (OLD.kind IN ('order_created', 'order_successful', 'order_cancelled')
                   OR NEW.kind IN ('order_created', 'order_successful', 'order_cancelled'))
EXECUTE FUNCTION shop.capture_legacy_order_build_change();
CREATE TRIGGER nft_event_order_build_delete AFTER DELETE ON shop.nft_event
FOR EACH ROW WHEN (OLD.kind IN ('order_created', 'order_successful', 'order_cancelled'))
EXECUTE FUNCTION shop.capture_legacy_order_build_change();

-- Private order input. These indexes bound each creation's next-creation
-- and latest-terminal probes even where one token has a long history.
CREATE TABLE shop.legacy_order_build_event (
    network text NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    block_time bigint NOT NULL,
    kind text NOT NULL,
    emitter varchar(42) NOT NULL,
    contract_address varchar(42) NOT NULL,
    token_id numeric(78,0) NOT NULL,
    from_address varchar(42),
    to_address varchar(42),
    amount numeric(78,0),
    expires_at bigint,
    detail text NOT NULL,
    PRIMARY KEY (network, block_number, log_index)
);

CREATE INDEX legacy_order_build_event_token_idx
    ON shop.legacy_order_build_event (network, contract_address, token_id, block_number, log_index);
CREATE INDEX legacy_order_build_created_idx
    ON shop.legacy_order_build_event (network, block_number, log_index) WHERE kind = 'order_created';
CREATE INDEX legacy_order_build_token_created_idx
    ON shop.legacy_order_build_event (network, contract_address, token_id, block_number, log_index)
    WHERE kind = 'order_created';
CREATE INDEX legacy_order_build_terminal_idx
    ON shop.legacy_order_build_event
        (network, contract_address, token_id, emitter, detail, block_number, log_index)
    WHERE kind IN ('order_successful', 'order_cancelled');

-- Queues the token of an order event written at or below its network's book
-- marker. Only order events fire it; one past the marker is the fold's own.
-- An `ON CONFLICT DO UPDATE` whose `WHERE` is false updates nothing and does
-- not fire it.
CREATE FUNCTION shop.queue_legacy_order_refold() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO shop.legacy_order_refold (network, contract_address, token_id)
    SELECT NEW.network, NEW.contract_address, NEW.token_id
    FROM shop.legacy_order_cursor c
    WHERE c.network = NEW.network AND NEW.block_number <= c.folded_through
    ON CONFLICT DO NOTHING;
    RETURN NULL;
END;
$$;

CREATE TRIGGER nft_event_order_refold
AFTER INSERT OR UPDATE ON shop.nft_event
FOR EACH ROW WHEN (NEW.kind IN ('order_created', 'order_successful', 'order_cancelled'))
EXECUTE FUNCTION shop.queue_legacy_order_refold();

-- Every legacy Marketplace order ever created, one row per order (the order
-- book of /v1/orders, /v1/orders/open-by-items and the activity orders
-- leg), folded from `shop.nft_event` in the nft fold's transaction
-- (services/catalyst/shop/src/market/legacy_orders.rs) with the subgraphs'
-- rules: an OrderCreated opens the order; the OrderSuccessful or
-- OrderCancelled naming its id marks it sold (with the buyer and the price
-- paid) or cancelled; a later OrderCreated on the same token, on either
-- Marketplace of the network, cancels it unless one of those follows. The
-- latest creation of an id is the order. `open` is the folded state: a
-- reader reports an open order as `transferred` unless the token's owner
-- source proves its seller holds it, and keeps only the orders of
-- contracts it serves.
-- expires_at is milliseconds (the log's normalised value), the times unix
-- seconds. Workload: one row per OrderCreated (`DATABASE.md` "Legacy
-- Marketplace orders"); a fold rewrites the orders of the tokens an order
-- event past its marker touched, a rewind deletes them and the rebuild that
-- follows restores them.
CREATE TABLE shop.legacy_order (
    network text NOT NULL,
    marketplace_address varchar(42) NOT NULL,
    order_id text NOT NULL,
    contract_address varchar(42) NOT NULL,
    token_id numeric(78,0) NOT NULL,
    seller varchar(42) NOT NULL,
    buyer varchar(42),
    price numeric(78,0) NOT NULL,
    expires_at bigint NOT NULL,
    status text NOT NULL,
    created_block bigint NOT NULL,
    created_log integer NOT NULL,
    created_at bigint NOT NULL,
    updated_block bigint NOT NULL,
    updated_log integer NOT NULL,
    updated_at bigint NOT NULL,
    PRIMARY KEY (network, marketplace_address, order_id),
    CONSTRAINT legacy_order_network_known CHECK (network IN ('ethereum', 'matic')),
    CONSTRAINT legacy_order_status_known CHECK (status IN ('open', 'sold', 'cancelled')),
    CONSTRAINT legacy_order_price_nonneg CHECK (price >= 0)
);

-- The build has the live row shape and only the indexes the writer needs.
-- It is never read by the routes.
CREATE TABLE shop.legacy_order_build (
    network text NOT NULL,
    marketplace_address varchar(42) NOT NULL,
    order_id text NOT NULL,
    contract_address varchar(42) NOT NULL,
    token_id numeric(78,0) NOT NULL,
    seller varchar(42) NOT NULL,
    buyer varchar(42),
    price numeric(78,0) NOT NULL,
    expires_at bigint NOT NULL,
    status text NOT NULL,
    created_block bigint NOT NULL,
    created_log integer NOT NULL,
    created_at bigint NOT NULL,
    updated_block bigint NOT NULL,
    updated_log integer NOT NULL,
    updated_at bigint NOT NULL,
    PRIMARY KEY (network, marketplace_address, order_id)
);
CREATE INDEX legacy_order_build_token_idx
    ON shop.legacy_order_build (network, contract_address, token_id, marketplace_address, order_id);

-- Keys changed by a deployed live writer during reconciliation or by
-- shadow catch-up after the keyset pass. The lane drains them before release.
CREATE TABLE shop.legacy_order_apply_dirty (
    network text NOT NULL,
    marketplace_address varchar(42) NOT NULL,
    order_id text NOT NULL,
    PRIMARY KEY (network, marketplace_address, order_id)
);

CREATE FUNCTION shop.capture_legacy_order_apply_change() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF current_setting('shop.legacy_order_apply', true) IS DISTINCT FROM 'on' THEN
        INSERT INTO shop.legacy_order_apply_dirty (network, marketplace_address, order_id)
        SELECT w.network, w.marketplace_address, w.order_id
        FROM written w JOIN shop.legacy_order_rebuild r USING (network)
        WHERE r.applying AND r.phase <> 'cleanup'
          AND (TG_TABLE_NAME = 'legacy_order' OR r.reconciled)
        ON CONFLICT DO NOTHING;
    END IF;
    RETURN NULL;
END;
$$;

CREATE TRIGGER legacy_order_apply_insert AFTER INSERT ON shop.legacy_order
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.capture_legacy_order_apply_change();
CREATE TRIGGER legacy_order_apply_update AFTER UPDATE ON shop.legacy_order
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.capture_legacy_order_apply_change();
CREATE TRIGGER legacy_order_apply_delete AFTER DELETE ON shop.legacy_order
REFERENCING OLD TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.capture_legacy_order_apply_change();
CREATE TRIGGER legacy_order_build_apply_insert AFTER INSERT ON shop.legacy_order_build
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.capture_legacy_order_apply_change();
CREATE TRIGGER legacy_order_build_apply_update AFTER UPDATE ON shop.legacy_order_build
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.capture_legacy_order_apply_change();
CREATE TRIGGER legacy_order_build_apply_delete AFTER DELETE ON shop.legacy_order_build
REFERENCING OLD TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.capture_legacy_order_apply_change();

-- A token's orders: the fold's and the rewind's per-token rewrite, and
-- /v1/orders?contractAddress=&tokenId= (which names no network). Also an
-- item's orders (/v1/orders?itemId=). On Polygon they are one token_id range
-- of the contract, from item ID * 2^216 up to, and not including,
-- (item ID + 1) * 2^216. On Ethereum the read takes the contract's orders.
CREATE INDEX legacy_order_token_idx ON shop.legacy_order (contract_address, token_id);
-- An owner's orders, newest first (/v1/orders?owner=, the activity orders leg).
CREATE INDEX legacy_order_seller_idx ON shop.legacy_order (seller, created_at DESC);
-- The orders a buyer filled (/v1/orders?buyer=, the activity orders leg).
CREATE INDEX legacy_order_buyer_idx ON shop.legacy_order (buyer) WHERE buyer IS NOT NULL;
-- The newest-first and recently-updated windows over every order
-- (/v1/orders without a filter, sortBy=recently_updated).
CREATE INDEX legacy_order_created_idx ON shop.legacy_order (created_at DESC);
CREATE INDEX legacy_order_updated_idx ON shop.legacy_order (updated_at DESC);
-- Open orders cheapest first: a contract's (/v1/orders/open-by-items,
-- /v1/orders?contractAddress=&status=open) and every contract's
-- (/v1/orders?status=open&sortBy=cheapest).
CREATE INDEX legacy_order_open_idx ON shop.legacy_order (contract_address, price) WHERE status = 'open';
CREATE INDEX legacy_order_open_price_idx ON shop.legacy_order (price) WHERE status = 'open';
-- Every contract's open orders cheapest first with their expiry beside the
-- price: the v1 catalogue's price prefix reads `status = 'open' AND
-- expires_at > now ORDER BY price` and tests the expiry on the index entry, so
-- an expired order costs no heap fetch.
CREATE INDEX legacy_order_open_price_expiry_idx ON shop.legacy_order (price, expires_at) WHERE status = 'open';
-- The next expiry in the catalogue's memo key, read on its publication snapshot.
CREATE INDEX legacy_order_open_expiry_idx ON shop.legacy_order (network, expires_at) WHERE status = 'open';
-- Unscoped token ID sorts walk this index in either direction.
-- PostgreSQL sorts the equal-token ties by order ID.
CREATE INDEX legacy_order_issued_idx ON shop.legacy_order (token_id);
-- Cheapest without an open status filter includes all unexpired orders.
CREATE INDEX legacy_order_price_idx ON shop.legacy_order (price, order_id);

-- LAND and estate names and descriptions from Update and CreateEstate.
-- The latest parcel Update or the latest valid estate document supplies both fields.
CREATE TABLE shop.land_data (
    token_address varchar(42) NOT NULL,
    token_id numeric(78,0) NOT NULL,
    name text,
    description text,
    updated_block bigint NOT NULL,
    updated_log integer NOT NULL,
    -- The time of the document at the position (its log's `block_time`),
    -- and the block that time is for. The map's names read takes it only
    -- while that block is the row's `updated_block` and the time is positive,
    -- and reads the log otherwise (`land_map::DATA_COLUMNS`). The fold writes
    -- both with the position; a row whose pair is not its position's is
    -- filled by the Ethereum nft index (`nft_index::fill_land_data_times`).
    updated_time bigint,
    updated_time_block bigint,
    PRIMARY KEY (token_address, token_id)
);
-- The newest document of a registry, one backward seek: the explorer map
-- polls it for the LAND and Estate registries every 5 s (`land_map::marks_sql`),
-- and a continued map pass reads the names written past a position by range
-- (`land_map::land_market_since`). A fold write that applies a newer
-- document changes the indexed position, so that update is no longer HOT.
CREATE INDEX land_data_position_idx ON shop.land_data (token_address, updated_block, updated_log);

-- The static LAND map the old squid read (catalyrst/contracts/squid/src/eth/
-- data/lands/proximities.ts, 15,502 parcels): each Genesis City parcel near
-- a plaza or a road with its distance to the nearest plaza in parcels (-1
-- when none is near) and whether it touches a road. A parcel absent here is
-- -1 and not adjacent, as in the squid; an estate takes its parcels' least
-- distance (-1 if none has one) and whether any touches a road. Static:
-- never written at runtime; a rebuild reseeds it from that file. Read by the
-- index path of /v1/nfts, /v1/prices and /v1/stats/estate/size for
-- adjacentToRoad and minDistanceToPlaza/maxDistanceToPlaza (the subgraph
-- path filters on the subgraph's own searchDistanceToPlaza/AdjacentToRoad).
CREATE TABLE shop.land_proximity (
    x smallint NOT NULL,
    y smallint NOT NULL,
    distance_to_plaza smallint NOT NULL,
    adjacent_to_road boolean NOT NULL,
    PRIMARY KEY (x, y),
    CONSTRAINT land_proximity_distance_range CHECK (distance_to_plaza >= -1)
);

INSERT INTO shop.land_proximity (x, y, distance_to_plaza, adjacent_to_road) VALUES
(-150,-21,-1,true),
(-150,-19,-1,true),
(-150,-1,-1,true),
(-150,1,-1,true),
(-150,26,-1,true),
(-150,28,-1,true),
(-150,32,-1,true),
(-150,34,-1,true),
(-150,60,-1,true),
(-150,63,-1,true),
(-149,-74,-1,true),
(-149,-70,-1,true),
(-149,-65,-1,true),
(-149,-64,-1,true),
(-149,-63,-1,true),
(-149,-62,-1,true),
(-149,-61,-1,true),
(-149,-60,-1,true),
(-149,-59,-1,true),
(-149,-58,-1,true),
(-149,-55,-1,true),
(-149,-54,-1,true),
(-149,-53,-1,true),
(-149,-52,-1,true),
(-149,-51,-1,true),
(-149,-50,-1,true),
(-149,-49,-1,true),
(-149,-21,-1,true),
(-149,-19,-1,true),
(-149,-1,-1,true),
(-149,1,-1,true),
(-149,24,-1,true),
(-149,25,-1,true),
(-149,26,-1,true),
(-149,28,-1,true),
(-149,32,-1,true),
(-149,34,-1,true),
(-149,60,-1,true),
(-149,63,-1,true),
(-148,-75,-1,true),
(-148,-73,-1,true),
(-148,-71,-1,true),
(-148,-69,-1,true),
(-148,-66,-1,true),
(-148,-57,-1,true),
(-148,-56,-1,true),
(-148,-48,-1,true),
(-148,-21,-1,true),
(-148,-19,-1,true),
(-148,-1,-1,true),
(-148,1,-1,true),
(-148,23,-1,true),
(-148,28,-1,true),
(-148,32,-1,true),
(-148,34,-1,true),
(-148,60,-1,true),
(-148,63,-1,true),
(-147,-75,-1,true),
(-147,-73,-1,true),
(-147,-71,-1,true),
(-147,-69,-1,true),
(-147,-66,-1,true),
(-147,-64,-1,true),
(-147,-63,-1,true),
(-147,-62,-1,true),
(-147,-61,-1,true),
(-147,-60,-1,true),
(-147,-59,-1,true),
(-147,-57,-1,true),
(-147,-56,-1,true),
(-147,-54,-1,true),
(-147,-53,-1,true),
(-147,-52,-1,true),
(-147,-51,-1,true),
(-147,-50,-1,true),
(-147,-48,-1,true),
(-147,-21,-1,true),
(-147,-19,-1,true),
(-147,-1,-1,true),
(-147,1,-1,true),
(-147,23,-1,true),
(-147,25,-1,true),
(-147,26,-1,true),
(-147,28,-1,true),
(-147,32,-1,true),
(-147,34,-1,true),
(-147,60,-1,true),
(-147,63,-1,true),
(-146,-75,-1,true),
(-146,-73,-1,true),
(-146,-71,-1,true),
(-146,-69,-1,true),
(-146,-66,-1,true),
(-146,-64,-1,true),
(-146,-59,-1,true),
(-146,-57,-1,true),
(-146,-56,-1,true),
(-146,-54,-1,true),
(-146,-50,-1,true),
(-146,-48,-1,true),
(-146,-21,-1,true),
(-146,-19,-1,true),
(-146,-1,-1,true),
(-146,1,-1,true),
(-146,23,-1,true),
(-146,25,-1,true),
(-146,26,-1,true),
(-146,28,-1,true),
(-146,32,-1,true),
(-146,34,-1,true),
(-146,60,-1,true),
(-146,63,-1,true),
(-145,-75,-1,true),
(-145,-73,-1,true),
(-145,-71,-1,true),
(-145,-69,-1,true),
(-145,-66,-1,true),
(-145,-64,-1,true),
(-145,-59,-1,true),
(-145,-57,-1,true),
(-145,-56,-1,true),
(-145,-54,-1,true),
(-145,-50,-1,true),
(-145,-48,-1,true),
(-145,-44,-1,true),
(-145,-43,-1,true),
(-145,-42,-1,true),
(-145,-41,-1,true),
(-145,-40,-1,true),
(-145,-39,-1,true),
(-145,-38,-1,true),
(-145,-37,-1,true),
(-145,-36,-1,true),
(-145,-35,-1,true),
(-145,-34,-1,true),
(-145,-33,-1,true),
(-145,-32,-1,true),
(-145,-31,-1,true),
(-145,-30,-1,true),
(-145,-29,-1,true),
(-145,-28,-1,true),
(-145,-27,-1,true),
(-145,-26,-1,true),
(-145,-21,-1,true),
(-145,-19,-1,true),
(-145,-1,-1,true),
(-145,1,-1,true),
(-145,23,-1,true),
(-145,28,-1,true),
(-145,32,-1,true),
(-145,34,-1,true),
(-145,60,-1,true),
(-145,63,-1,true),
(-144,-75,-1,true),
(-144,-73,-1,true),
(-144,-71,-1,true),
(-144,-69,-1,true),
(-144,-66,-1,true),
(-144,-64,-1,true),
(-144,-59,-1,true),
(-144,-57,-1,true),
(-144,-56,-1,true),
(-144,-54,-1,true),
(-144,-50,-1,true),
(-144,-48,-1,true),
(-144,-45,-1,true),
(-144,-25,-1,true),
(-144,-21,-1,true),
(-144,-19,-1,true),
(-144,-1,-1,true),
(-144,1,-1,true),
(-144,24,-1,true),
(-144,25,-1,true),
(-144,26,-1,true),
(-144,28,-1,true),
(-144,32,-1,true),
(-144,34,-1,true),
(-144,60,-1,true),
(-144,63,-1,true),
(-143,-75,-1,true),
(-143,-73,-1,true),
(-143,-72,-1,true),
(-143,-71,-1,true),
(-143,-69,-1,true),
(-143,-68,-1,true),
(-143,-67,-1,true),
(-143,-66,-1,true),
(-143,-64,-1,true),
(-143,-63,-1,true),
(-143,-62,-1,true),
(-143,-59,-1,true),
(-143,-57,-1,true),
(-143,-56,-1,true),
(-143,-54,-1,true),
(-143,-50,-1,true),
(-143,-48,-1,true),
(-143,-45,-1,true),
(-143,-43,-1,true),
(-143,-42,-1,true),
(-143,-41,-1,true),
(-143,-40,-1,true),
(-143,-39,-1,true),
(-143,-38,-1,true),
(-143,-37,-1,true),
(-143,-36,-1,true),
(-143,-35,-1,true),
(-143,-34,-1,true),
(-143,-33,-1,true),
(-143,-32,-1,true),
(-143,-31,-1,true),
(-143,-30,-1,true),
(-143,-29,-1,true),
(-143,-28,-1,true),
(-143,-27,-1,true),
(-143,-25,-1,true),
(-143,-21,-1,true),
(-143,-19,-1,true),
(-143,-1,-1,true),
(-143,1,-1,true),
(-143,24,-1,true),
(-143,25,-1,true),
(-143,26,-1,true),
(-143,28,-1,true),
(-143,32,-1,true),
(-143,34,-1,true),
(-143,60,-1,true),
(-143,63,-1,true),
(-142,-75,-1,true),
(-142,-61,-1,true),
(-142,-59,-1,true),
(-142,-57,-1,true),
(-142,-56,-1,true),
(-142,-54,-1,true),
(-142,-50,-1,true),
(-142,-48,-1,true),
(-142,-45,-1,true),
(-142,-43,-1,true),
(-142,-27,-1,true),
(-142,-25,-1,true),
(-142,-21,-1,true),
(-142,-19,-1,true),
(-142,-1,-1,true),
(-142,1,-1,true),
(-142,23,-1,true),
(-142,28,-1,true),
(-142,32,-1,true),
(-142,34,-1,true),
(-142,60,-1,true),
(-142,63,-1,true),
(-141,-75,-1,true),
(-141,-73,-1,true),
(-141,-72,-1,true),
(-141,-71,-1,true),
(-141,-69,-1,true),
(-141,-68,-1,true),
(-141,-67,-1,true),
(-141,-66,-1,true),
(-141,-64,-1,true),
(-141,-63,-1,true),
(-141,-62,-1,true),
(-141,-59,-1,true),
(-141,-57,-1,true),
(-141,-56,-1,true),
(-141,-54,-1,true),
(-141,-50,-1,true),
(-141,-48,-1,true),
(-141,-45,-1,true),
(-141,-43,-1,true),
(-141,-27,-1,true),
(-141,-25,-1,true),
(-141,-21,-1,true),
(-141,-19,-1,true),
(-141,-1,-1,true),
(-141,1,-1,true),
(-141,23,-1,true),
(-141,25,-1,true),
(-141,26,-1,true),
(-141,28,-1,true),
(-141,32,-1,true),
(-141,34,-1,true),
(-141,60,-1,true),
(-141,63,-1,true),
(-140,-75,-1,true),
(-140,-73,-1,true),
(-140,-71,-1,true),
(-140,-69,-1,true),
(-140,-66,-1,true),
(-140,-64,-1,true),
(-140,-59,-1,true),
(-140,-57,-1,true),
(-140,-56,-1,true),
(-140,-54,-1,true),
(-140,-50,-1,true),
(-140,-48,-1,true),
(-140,-45,-1,true),
(-140,-43,-1,true),
(-140,-27,-1,true),
(-140,-25,-1,true),
(-140,-21,-1,true),
(-140,-19,-1,true),
(-140,-1,-1,true),
(-140,1,-1,true),
(-140,23,-1,true),
(-140,25,-1,true),
(-140,26,-1,true),
(-140,28,-1,true),
(-140,32,-1,true),
(-140,34,-1,true),
(-140,60,-1,true),
(-140,63,-1,true),
(-139,-75,-1,true),
(-139,-73,-1,true),
(-139,-71,-1,true),
(-139,-69,-1,true),
(-139,-66,-1,true),
(-139,-64,-1,true),
(-139,-59,-1,true),
(-139,-57,-1,true),
(-139,-56,-1,true),
(-139,-54,-1,true),
(-139,-50,-1,true),
(-139,-48,-1,true),
(-139,-45,-1,true),
(-139,-43,-1,true),
(-139,-27,-1,true),
(-139,-25,-1,true),
(-139,-21,-1,true),
(-139,-19,-1,true),
(-139,-1,-1,true),
(-139,1,-1,true),
(-139,23,-1,true),
(-139,28,-1,true),
(-139,32,-1,true),
(-139,34,-1,true),
(-139,60,-1,true),
(-139,63,-1,true),
(-138,-75,-1,true),
(-138,-73,-1,true),
(-138,-71,-1,true),
(-138,-69,-1,true),
(-138,-68,-1,true),
(-138,-67,-1,true),
(-138,-66,-1,true),
(-138,-64,-1,true),
(-138,-63,-1,true),
(-138,-62,-1,true),
(-138,-59,-1,true),
(-138,-57,-1,true),
(-138,-56,-1,true),
(-138,-54,-1,true),
(-138,-50,-1,true),
(-138,-48,-1,true),
(-138,-45,-1,true),
(-138,-43,-1,true),
(-138,-27,-1,true),
(-138,-25,-1,true),
(-138,-21,-1,true),
(-138,-19,-1,true),
(-138,-1,-1,true),
(-138,1,-1,true),
(-138,23,-1,true),
(-138,25,-1,true),
(-138,26,-1,true),
(-138,28,-1,true),
(-138,32,-1,true),
(-138,34,-1,true),
(-138,60,-1,true),
(-138,63,-1,true),
(-137,-75,-1,true),
(-137,-73,-1,true),
(-137,-71,-1,true),
(-137,-61,-1,true),
(-137,-59,-1,true),
(-137,-57,-1,true),
(-137,-56,-1,true),
(-137,-54,-1,true),
(-137,-50,-1,true),
(-137,-48,-1,true),
(-137,-45,-1,true),
(-137,-43,-1,true),
(-137,-27,-1,true),
(-137,-25,-1,true),
(-137,-21,-1,true),
(-137,-19,-1,true),
(-137,-1,-1,true),
(-137,1,-1,true),
(-137,21,-1,true),
(-137,22,-1,true),
(-137,23,-1,true),
(-137,25,-1,true),
(-137,26,-1,true),
(-137,28,-1,true),
(-137,32,-1,true),
(-137,34,-1,true),
(-137,60,-1,true),
(-137,63,-1,true),
(-136,-75,-1,true),
(-136,-73,-1,true),
(-136,-70,-1,true),
(-136,-69,-1,true),
(-136,-68,-1,true),
(-136,-67,-1,true),
(-136,-66,-1,true),
(-136,-65,-1,true),
(-136,-64,-1,true),
(-136,-63,-1,true),
(-136,-61,-1,true),
(-136,-59,-1,true),
(-136,-57,-1,true),
(-136,-56,-1,true),
(-136,-54,-1,true),
(-136,-53,-1,true),
(-136,-52,-1,true),
(-136,-51,-1,true),
(-136,-50,-1,true),
(-136,-48,-1,true),
(-136,-45,-1,true),
(-136,-43,-1,true),
(-136,-42,-1,true),
(-136,-41,-1,true),
(-136,-40,-1,true),
(-136,-39,-1,true),
(-136,-38,-1,true),
(-136,-37,-1,true),
(-136,-36,-1,true),
(-136,-35,-1,true),
(-136,-34,-1,true),
(-136,-33,-1,true),
(-136,-32,-1,true),
(-136,-31,-1,true),
(-136,-30,-1,true),
(-136,-29,-1,true),
(-136,-28,-1,true),
(-136,-27,-1,true),
(-136,-25,-1,true),
(-136,-21,-1,true),
(-136,-19,-1,true),
(-136,-1,-1,true),
(-136,1,-1,true),
(-136,20,-1,true),
(-136,25,-1,true),
(-136,26,-1,true),
(-136,28,-1,true),
(-136,32,-1,true),
(-136,34,-1,true),
(-136,60,-1,true),
(-136,63,-1,true),
(-135,-75,-1,true),
(-135,-73,-1,true),
(-135,-70,-1,true),
(-135,-69,-1,true),
(-135,-68,-1,true),
(-135,-67,-1,true),
(-135,-66,-1,true),
(-135,-65,-1,true),
(-135,-64,-1,true),
(-135,-63,-1,true),
(-135,-61,-1,true),
(-135,-59,-1,true),
(-135,-57,-1,true),
(-135,-56,-1,true),
(-135,-48,-1,true),
(-135,-45,-1,true),
(-135,-25,-1,true),
(-135,-21,-1,true),
(-135,-19,-1,true),
(-135,-1,-1,true),
(-135,1,-1,true),
(-135,20,-1,true),
(-135,22,-1,true),
(-135,23,-1,true),
(-135,25,-1,true),
(-135,26,-1,true),
(-135,28,-1,true),
(-135,32,-1,true),
(-135,34,-1,true),
(-135,60,-1,true),
(-135,63,-1,true),
(-134,-75,-1,true),
(-134,-73,-1,true),
(-134,-71,-1,true),
(-134,-61,-1,true),
(-134,-59,-1,true),
(-134,-57,-1,true),
(-134,-55,-1,true),
(-134,-54,-1,true),
(-134,-53,-1,true),
(-134,-51,-1,true),
(-134,-50,-1,true),
(-134,-49,-1,true),
(-134,-45,-1,true),
(-134,-43,-1,true),
(-134,-42,-1,true),
(-134,-41,-1,true),
(-134,-40,-1,true),
(-134,-38,-1,true),
(-134,-37,-1,true),
(-134,-36,-1,true),
(-134,-35,-1,true),
(-134,-34,-1,true),
(-134,-33,-1,true),
(-134,-31,-1,true),
(-134,-30,-1,true),
(-134,-29,-1,true),
(-134,-28,-1,true),
(-134,-27,-1,true),
(-134,-26,-1,true),
(-134,-21,-1,true),
(-134,-19,-1,true),
(-134,-1,-1,true),
(-134,1,-1,true),
(-134,20,-1,true),
(-134,22,-1,true),
(-134,23,-1,true),
(-134,25,-1,true),
(-134,26,-1,true),
(-134,28,-1,true),
(-134,32,-1,true),
(-134,34,-1,true),
(-134,60,-1,true),
(-134,63,-1,true),
(-133,-75,-1,true),
(-133,-73,-1,true),
(-133,-71,-1,true),
(-133,-69,-1,true),
(-133,-68,-1,true),
(-133,-67,-1,true),
(-133,-66,-1,true),
(-133,-65,-1,true),
(-133,-64,-1,true),
(-133,-63,-1,true),
(-133,-62,-1,true),
(-133,-59,-1,true),
(-133,-57,-1,true),
(-133,-53,-1,true),
(-133,-51,-1,true),
(-133,-45,-1,true),
(-133,-43,-1,true),
(-133,-40,-1,true),
(-133,-38,-1,true),
(-133,-33,-1,true),
(-133,-31,-1,true),
(-133,-21,-1,true),
(-133,-19,-1,true),
(-133,-1,-1,true),
(-133,1,-1,true),
(-133,19,-1,true),
(-133,25,-1,true),
(-133,26,-1,true),
(-133,28,-1,true),
(-133,32,-1,true),
(-133,34,-1,true),
(-133,60,-1,true),
(-133,63,-1,true),
(-132,-75,-1,true),
(-132,-73,-1,true),
(-132,-71,-1,true),
(-132,-69,-1,true),
(-132,-68,-1,true),
(-132,-67,-1,true),
(-132,-66,-1,true),
(-132,-65,-1,true),
(-132,-64,-1,true),
(-132,-63,-1,true),
(-132,-62,-1,true),
(-132,-59,-1,true),
(-132,-57,-1,true),
(-132,-56,-1,true),
(-132,-55,-1,true),
(-132,-54,-1,true),
(-132,-53,-1,true),
(-132,-51,-1,true),
(-132,-50,-1,true),
(-132,-49,-1,true),
(-132,-48,-1,true),
(-132,-47,-1,true),
(-132,-46,-1,true),
(-132,-45,-1,true),
(-132,-43,-1,true),
(-132,-40,-1,true),
(-132,-38,-1,true),
(-132,-33,-1,true),
(-132,-31,-1,true),
(-132,-21,-1,true),
(-132,-19,-1,true),
(-132,-1,-1,true),
(-132,1,-1,true),
(-132,20,-1,true),
(-132,21,-1,true),
(-132,22,-1,true),
(-132,23,-1,true),
(-132,24,-1,true),
(-132,26,-1,true),
(-132,28,-1,true),
(-132,32,-1,true),
(-132,34,-1,true),
(-132,60,-1,true),
(-132,63,-1,true),
(-131,-75,-1,true),
(-131,-73,-1,true),
(-131,-71,-1,true),
(-131,-61,-1,true),
(-131,-59,-1,true),
(-131,-43,-1,true),
(-131,-42,-1,true),
(-131,-41,-1,true),
(-131,-40,-1,true),
(-131,-38,-1,true),
(-131,-35,-1,true),
(-131,-34,-1,true),
(-131,-33,-1,true),
(-131,-31,-1,true),
(-131,-30,-1,true),
(-131,-29,-1,true),
(-131,-21,-1,true),
(-131,-19,-1,true),
(-131,-1,-1,true),
(-131,1,-1,true),
(-131,21,-1,true),
(-131,22,-1,true),
(-131,23,-1,true),
(-131,24,-1,true),
(-131,26,-1,true),
(-131,28,-1,true),
(-131,32,-1,true),
(-131,34,-1,true),
(-131,60,-1,true),
(-131,63,-1,true),
(-130,-75,-1,true),
(-130,-73,-1,true),
(-130,-70,-1,true),
(-130,-69,-1,true),
(-130,-68,-1,true),
(-130,-67,-1,true),
(-130,-66,-1,true),
(-130,-65,-1,true),
(-130,-64,-1,true),
(-130,-63,-1,true),
(-130,-62,-1,true),
(-130,-58,-1,true),
(-130,-57,-1,true),
(-130,-56,-1,true),
(-130,-55,-1,true),
(-130,-54,-1,true),
(-130,-53,-1,true),
(-130,-52,-1,true),
(-130,-51,-1,true),
(-130,-50,-1,true),
(-130,-49,-1,true),
(-130,-48,-1,true),
(-130,-47,-1,true),
(-130,-46,-1,true),
(-130,-45,-1,true),
(-130,-44,-1,true),
(-130,-43,-1,true),
(-130,-37,-1,true),
(-130,-36,-1,true),
(-130,-28,-1,true),
(-130,-21,-1,true),
(-130,-19,-1,true),
(-130,-1,-1,true),
(-130,1,-1,true),
(-130,20,-1,true),
(-130,25,-1,true),
(-130,26,-1,true),
(-130,28,-1,true),
(-130,32,-1,true),
(-130,34,-1,true),
(-130,60,-1,true),
(-130,63,-1,true),
(-129,-75,-1,true),
(-129,-73,-1,true),
(-129,-72,-1,true),
(-129,-71,-1,true),
(-129,-70,-1,true),
(-129,-69,-1,true),
(-129,-68,-1,true),
(-129,-67,-1,true),
(-129,-66,-1,true),
(-129,-65,-1,true),
(-129,-64,-1,true),
(-129,-63,-1,true),
(-129,-62,-1,true),
(-129,-61,-1,true),
(-129,-60,-1,true),
(-129,-59,-1,true),
(-129,-58,-1,true),
(-129,-57,-1,true),
(-129,-56,-1,true),
(-129,-55,-1,true),
(-129,-54,-1,true),
(-129,-53,-1,true),
(-129,-52,-1,true),
(-129,-51,-1,true),
(-129,-50,-1,true),
(-129,-49,-1,true),
(-129,-48,-1,true),
(-129,-47,-1,true),
(-129,-46,-1,true),
(-129,-43,-1,true),
(-129,-41,-1,true),
(-129,-40,-1,true),
(-129,-39,-1,true),
(-129,-37,-1,true),
(-129,-36,-1,true),
(-129,-34,-1,true),
(-129,-33,-1,true),
(-129,-32,-1,true),
(-129,-31,-1,true),
(-129,-30,-1,true),
(-129,-28,-1,true),
(-129,-21,-1,true),
(-129,-19,-1,true),
(-129,-1,-1,true),
(-129,1,-1,true),
(-129,20,-1,true),
(-129,22,-1,true),
(-129,23,-1,true),
(-129,25,-1,true),
(-129,26,-1,true),
(-129,28,-1,true),
(-129,32,-1,true),
(-129,34,-1,true),
(-129,60,-1,true),
(-129,63,-1,true),
(-128,-75,-1,true),
(-128,-45,-1,true),
(-128,-43,-1,true),
(-128,-41,-1,true),
(-128,-39,-1,true),
(-128,-37,-1,true),
(-128,-36,-1,true),
(-128,-34,-1,true),
(-128,-30,-1,true),
(-128,-28,-1,true),
(-128,-21,-1,true),
(-128,-19,-1,true),
(-128,-1,-1,true),
(-128,1,-1,true),
(-128,20,-1,true),
(-128,22,-1,true),
(-128,23,-1,true),
(-128,25,-1,true),
(-128,26,-1,true),
(-128,28,-1,true),
(-128,32,-1,true),
(-128,34,-1,true),
(-128,60,-1,true),
(-128,63,-1,true),
(-127,-74,-1,true),
(-127,-73,-1,true),
(-127,-72,-1,true),
(-127,-71,-1,true),
(-127,-70,-1,true),
(-127,-69,-1,true),
(-127,-68,-1,true),
(-127,-67,-1,true),
(-127,-66,-1,true),
(-127,-65,-1,true),
(-127,-64,-1,true),
(-127,-63,-1,true),
(-127,-62,-1,true),
(-127,-61,-1,true),
(-127,-60,-1,true),
(-127,-59,-1,true),
(-127,-58,-1,true),
(-127,-57,-1,true),
(-127,-56,-1,true),
(-127,-55,-1,true),
(-127,-54,-1,true),
(-127,-53,-1,true),
(-127,-52,-1,true),
(-127,-51,-1,true),
(-127,-50,-1,true),
(-127,-49,-1,true),
(-127,-48,-1,true),
(-127,-47,-1,true),
(-127,-45,-1,true),
(-127,-43,-1,true),
(-127,-41,-1,true),
(-127,-39,-1,true),
(-127,-34,-1,true),
(-127,-30,-1,true),
(-127,-28,-1,true),
(-127,-21,-1,true),
(-127,-19,-1,true),
(-127,-1,-1,true),
(-127,1,-1,true),
(-127,19,-1,true),
(-127,28,-1,true),
(-127,32,-1,true),
(-127,34,-1,true),
(-127,60,-1,true),
(-127,63,-1,true),
(-126,-62,-1,true),
(-126,-61,-1,true),
(-126,-60,-1,true),
(-126,-59,-1,true),
(-126,-58,-1,true),
(-126,-57,-1,true),
(-126,-47,-1,true),
(-126,-45,-1,true),
(-126,-43,-1,true),
(-126,-41,-1,true),
(-126,-39,-1,true),
(-126,-37,-1,true),
(-126,-36,-1,true),
(-126,-34,-1,true),
(-126,-30,-1,true),
(-126,-28,-1,true),
(-126,-21,-1,true),
(-126,-19,-1,true),
(-126,-1,-1,true),
(-126,1,-1,true),
(-126,20,-1,true),
(-126,21,-1,true),
(-126,22,-1,true),
(-126,23,-1,true),
(-126,24,-1,true),
(-126,25,-1,true),
(-126,26,-1,true),
(-126,28,-1,true),
(-126,32,-1,true),
(-126,34,-1,true),
(-126,60,-1,true),
(-126,63,-1,true),
(-125,-96,-1,true),
(-125,-95,-1,true),
(-125,-94,-1,true),
(-125,-93,-1,true),
(-125,-92,-1,true),
(-125,-91,-1,true),
(-125,-90,-1,true),
(-125,-89,-1,true),
(-125,-88,-1,true),
(-125,-87,-1,true),
(-125,-86,-1,true),
(-125,-85,-1,true),
(-125,-84,-1,true),
(-125,-83,-1,true),
(-125,-82,-1,true),
(-125,-81,-1,true),
(-125,-80,-1,true),
(-125,-79,-1,true),
(-125,-78,-1,true),
(-125,-77,-1,true),
(-125,-76,-1,true),
(-125,-75,-1,true),
(-125,-74,-1,true),
(-125,-73,-1,true),
(-125,-72,-1,true),
(-125,-71,-1,true),
(-125,-70,-1,true),
(-125,-69,-1,true),
(-125,-68,-1,true),
(-125,-67,-1,true),
(-125,-66,-1,true),
(-125,-65,-1,true),
(-125,-64,-1,true),
(-125,-63,-1,true),
(-125,-56,-1,true),
(-125,-54,-1,true),
(-125,-53,-1,true),
(-125,-52,-1,true),
(-125,-51,-1,true),
(-125,-47,-1,true),
(-125,-45,-1,true),
(-125,-44,-1,true),
(-125,-43,-1,true),
(-125,-41,-1,true),
(-125,-40,-1,true),
(-125,-39,-1,true),
(-125,-37,-1,true),
(-125,-36,-1,true),
(-125,-34,-1,true),
(-125,-33,-1,true),
(-125,-32,-1,true),
(-125,-31,-1,true),
(-125,-30,-1,true),
(-125,-28,-1,true),
(-125,-21,-1,true),
(-125,-19,-1,true),
(-125,-1,-1,true),
(-125,1,-1,true),
(-125,21,-1,true),
(-125,22,-1,true),
(-125,23,-1,true),
(-125,24,-1,true),
(-125,26,-1,true),
(-125,28,-1,true),
(-125,32,-1,true),
(-125,34,-1,true),
(-125,60,-1,true),
(-125,63,-1,true),
(-124,-97,-1,true),
(-124,-61,-1,true),
(-124,-60,-1,true),
(-124,-59,-1,true),
(-124,-58,-1,true),
(-124,-56,-1,true),
(-124,-55,-1,true),
(-124,-50,-1,true),
(-124,-47,-1,true),
(-124,-37,-1,true),
(-124,-36,-1,true),
(-124,-28,-1,true),
(-124,-21,-1,true),
(-124,-19,-1,true),
(-124,-1,-1,true),
(-124,1,-1,true),
(-124,20,-1,true),
(-124,25,-1,true),
(-124,26,-1,true),
(-124,28,-1,true),
(-124,32,-1,true),
(-124,34,-1,true),
(-124,60,-1,true),
(-124,63,-1,true),
(-123,-96,-1,true),
(-123,-95,-1,true),
(-123,-94,-1,true),
(-123,-93,-1,true),
(-123,-92,-1,true),
(-123,-91,-1,true),
(-123,-90,-1,true),
(-123,-89,-1,true),
(-123,-88,-1,true),
(-123,-87,-1,true),
(-123,-86,-1,true),
(-123,-85,-1,true),
(-123,-84,-1,true),
(-123,-83,-1,true),
(-123,-82,-1,true),
(-123,-81,-1,true),
(-123,-80,-1,true),
(-123,-79,-1,true),
(-123,-78,-1,true),
(-123,-77,-1,true),
(-123,-76,-1,true),
(-123,-75,-1,true),
(-123,-74,-1,true),
(-123,-73,-1,true),
(-123,-72,-1,true),
(-123,-71,-1,true),
(-123,-70,-1,true),
(-123,-69,-1,true),
(-123,-68,-1,true),
(-123,-67,-1,true),
(-123,-66,-1,true),
(-123,-65,-1,true),
(-123,-64,-1,true),
(-123,-63,-1,true),
(-123,-61,-1,true),
(-123,-58,-1,true),
(-123,-56,-1,true),
(-123,-55,-1,true),
(-123,-53,-1,true),
(-123,-52,-1,true),
(-123,-50,-1,true),
(-123,-47,-1,true),
(-123,-45,-1,true),
(-123,-44,-1,true),
(-123,-43,-1,true),
(-123,-41,-1,true),
(-123,-40,-1,true),
(-123,-39,-1,true),
(-123,-38,-1,true),
(-123,-35,-1,true),
(-123,-34,-1,true),
(-123,-33,-1,true),
(-123,-31,-1,true),
(-123,-30,-1,true),
(-123,-29,-1,true),
(-123,-21,-1,true),
(-123,-19,-1,true),
(-123,-1,-1,true),
(-123,1,-1,true),
(-123,20,-1,true),
(-123,22,-1,true),
(-123,23,-1,true),
(-123,25,-1,true),
(-123,26,-1,true),
(-123,28,-1,true),
(-123,32,-1,true),
(-123,34,-1,true),
(-123,60,-1,true),
(-123,63,-1,true),
(-122,-63,-1,true),
(-122,-61,-1,true),
(-122,-58,-1,true),
(-122,-56,-1,true),
(-122,-55,-1,true),
(-122,-53,-1,true),
(-122,-52,-1,true),
(-122,-50,-1,true),
(-122,-47,-1,true),
(-122,-45,-1,true),
(-122,-43,-1,true),
(-122,-41,-1,true),
(-122,-40,-1,true);

INSERT INTO shop.land_proximity (x, y, distance_to_plaza, adjacent_to_road) VALUES
(-122,-39,-1,true),
(-122,-38,-1,true),
(-122,-37,-1,true),
(-122,-36,-1,true),
(-122,-35,-1,true),
(-122,-34,-1,true),
(-122,-33,-1,true),
(-122,-31,-1,true),
(-122,-30,-1,true),
(-122,-29,-1,true),
(-122,-28,-1,true),
(-122,-27,-1,true),
(-122,-21,-1,true),
(-122,-19,-1,true),
(-122,-1,-1,true),
(-122,1,-1,true),
(-122,20,-1,true),
(-122,22,-1,true),
(-122,23,-1,true),
(-122,25,-1,true),
(-122,26,-1,true),
(-122,28,-1,true),
(-122,32,-1,true),
(-122,34,-1,true),
(-122,60,-1,true),
(-122,63,-1,true),
(-121,-63,-1,true),
(-121,-61,-1,true),
(-121,-58,-1,true),
(-121,-56,-1,true),
(-121,-55,-1,true),
(-121,-53,-1,true),
(-121,-52,-1,true),
(-121,-50,-1,true),
(-121,-47,-1,true),
(-121,-45,-1,true),
(-121,-43,-1,true),
(-121,-26,-1,true),
(-121,-21,-1,true),
(-121,-19,-1,true),
(-121,-1,-1,true),
(-121,1,-1,true),
(-121,20,-1,true),
(-121,28,-1,true),
(-121,32,-1,true),
(-121,34,-1,true),
(-121,60,-1,true),
(-121,63,-1,true),
(-120,-64,-1,true),
(-120,-63,-1,true),
(-120,-61,-1,true),
(-120,-60,-1,true),
(-120,-58,-1,true),
(-120,-56,-1,true),
(-120,-55,-1,true),
(-120,-53,-1,true),
(-120,-52,-1,true),
(-120,-50,-1,true),
(-120,-47,-1,true),
(-120,-45,-1,true),
(-120,-43,-1,true),
(-120,-41,-1,true),
(-120,-40,-1,true),
(-120,-39,-1,true),
(-120,-38,-1,true),
(-120,-37,-1,true),
(-120,-36,-1,true),
(-120,-35,-1,true),
(-120,-34,-1,true),
(-120,-33,-1,true),
(-120,-31,-1,true),
(-120,-30,-1,true),
(-120,-29,-1,true),
(-120,-28,-1,true),
(-120,-27,-1,true),
(-120,-21,-1,true),
(-120,-19,-1,true),
(-120,-1,-1,true),
(-120,1,-1,true),
(-120,21,-1,true),
(-120,22,-1,true),
(-120,23,-1,true),
(-120,25,-1,true),
(-120,26,-1,true),
(-120,28,-1,true),
(-120,32,-1,true),
(-120,34,-1,true),
(-120,60,-1,true),
(-120,63,-1,true),
(-119,-65,-1,true),
(-119,-59,-1,true),
(-119,-58,-1,true),
(-119,-56,-1,true),
(-119,-55,-1,true),
(-119,-53,-1,true),
(-119,-52,-1,true),
(-119,-50,-1,true),
(-119,-48,-1,true),
(-119,-47,-1,true),
(-119,-45,-1,true),
(-119,-43,-1,true),
(-119,-41,-1,true),
(-119,-39,-1,true),
(-119,-38,-1,true),
(-119,-37,-1,true),
(-119,-36,-1,true),
(-119,-35,-1,true),
(-119,-34,-1,true),
(-119,-33,-1,true),
(-119,-31,-1,true),
(-119,-30,-1,true),
(-119,-29,-1,true),
(-119,-21,-1,true),
(-119,-19,-1,true),
(-119,-1,-1,true),
(-119,1,-1,true),
(-119,21,-1,true),
(-119,22,-1,true),
(-119,23,-1,true),
(-119,25,-1,true),
(-119,26,-1,true),
(-119,28,-1,true),
(-119,32,-1,true),
(-119,34,-1,true),
(-119,60,-1,true),
(-119,63,-1,true),
(-118,-65,-1,true),
(-118,-63,-1,true),
(-118,-62,-1,true),
(-118,-61,-1,true),
(-118,-59,-1,true),
(-118,-58,-1,true),
(-118,-56,-1,true),
(-118,-55,-1,true),
(-118,-53,-1,true),
(-118,-52,-1,true),
(-118,-50,-1,true),
(-118,-49,-1,true),
(-118,-45,-1,true),
(-118,-43,-1,true),
(-118,-41,-1,true),
(-118,-40,-1,true),
(-118,-28,-1,true),
(-118,-21,-1,true),
(-118,-19,-1,true),
(-118,-1,-1,true),
(-118,1,-1,true),
(-118,20,-1,true),
(-118,25,-1,true),
(-118,26,-1,true),
(-118,28,-1,true),
(-118,32,-1,true),
(-118,34,-1,true),
(-118,60,-1,true),
(-118,63,-1,true),
(-117,-65,-1,true),
(-117,-63,-1,true),
(-117,-61,-1,true),
(-117,-59,-1,true),
(-117,-58,-1,true),
(-117,-56,-1,true),
(-117,-55,-1,true),
(-117,-53,-1,true),
(-117,-52,-1,true),
(-117,-50,-1,true),
(-117,-48,-1,true),
(-117,-47,-1,true),
(-117,-45,-1,true),
(-117,-43,-1,true),
(-117,-41,-1,true),
(-117,-40,-1,true),
(-117,-38,-1,true),
(-117,-37,-1,true),
(-117,-36,-1,true),
(-117,-35,-1,true),
(-117,-34,-1,true),
(-117,-33,-1,true),
(-117,-32,-1,true),
(-117,-31,-1,true),
(-117,-30,-1,true),
(-117,-28,-1,true),
(-117,-21,-1,true),
(-117,-19,-1,true),
(-117,-1,-1,true),
(-117,1,-1,true),
(-117,20,-1,true),
(-117,22,-1,true),
(-117,23,-1,true),
(-117,25,-1,true),
(-117,26,-1,true),
(-117,28,-1,true),
(-117,29,-1,true),
(-117,32,-1,true),
(-117,34,-1,true),
(-117,60,-1,true),
(-117,63,-1,true),
(-116,-65,-1,true),
(-116,-63,-1,true),
(-116,-61,-1,true),
(-116,-59,-1,true),
(-116,-58,-1,true),
(-116,-56,-1,true),
(-116,-55,-1,true),
(-116,-53,-1,true),
(-116,-52,-1,true),
(-116,-50,-1,true),
(-116,-47,-1,true),
(-116,-45,-1,true),
(-116,-44,-1,true),
(-116,-43,-1,true),
(-116,-41,-1,true),
(-116,-40,-1,true),
(-116,-38,-1,true),
(-116,-30,-1,true),
(-116,-28,-1,true),
(-116,-27,-1,true),
(-116,-21,-1,true),
(-116,-19,-1,true),
(-116,-1,-1,true),
(-116,1,-1,true),
(-116,20,-1,true),
(-116,22,-1,true),
(-116,23,-1,true),
(-116,25,-1,true),
(-116,26,-1,true),
(-116,30,-1,true),
(-116,32,-1,true),
(-116,34,-1,true),
(-116,60,-1,true),
(-116,63,-1,true),
(-115,-69,-1,true),
(-115,-68,-1,true),
(-115,-67,-1,true),
(-115,-66,-1,true),
(-115,-65,-1,true),
(-115,-63,-1,true),
(-115,-61,-1,true),
(-115,-59,-1,true),
(-115,-58,-1,true),
(-115,-56,-1,true),
(-115,-55,-1,true),
(-115,-53,-1,true),
(-115,-52,-1,true),
(-115,-50,-1,true),
(-115,-47,-1,true),
(-115,-38,-1,true),
(-115,-30,-1,true),
(-115,-26,-1,true),
(-115,-21,-1,true),
(-115,-19,-1,true),
(-115,-1,-1,true),
(-115,1,-1,true),
(-115,20,-1,true),
(-115,25,-1,true),
(-115,27,-1,true),
(-115,28,-1,true),
(-115,30,-1,true),
(-115,32,-1,true),
(-115,34,-1,true),
(-115,60,-1,true),
(-115,63,-1,true),
(-114,-70,-1,true),
(-114,-63,-1,true),
(-114,-61,-1,true),
(-114,-53,-1,true),
(-114,-52,-1,true),
(-114,-50,-1,true),
(-114,-49,-1,true),
(-114,-48,-1,true),
(-114,-47,-1,true),
(-114,-45,-1,true),
(-114,-44,-1,true),
(-114,-43,-1,true),
(-114,-41,-1,true),
(-114,-40,-1,true),
(-114,-38,-1,true),
(-114,-30,-1,true),
(-114,-28,-1,true),
(-114,-27,-1,true),
(-114,-21,-1,true),
(-114,-19,-1,true),
(-114,-1,-1,true),
(-114,1,-1,true),
(-114,21,-1,true),
(-114,22,-1,true),
(-114,23,-1,true),
(-114,25,-1,true),
(-114,28,-1,true),
(-114,30,-1,true),
(-114,32,-1,true),
(-114,34,-1,true),
(-114,60,-1,true),
(-114,63,-1,true),
(-113,-70,-1,true),
(-113,-68,-1,true),
(-113,-67,-1,true),
(-113,-66,-1,true),
(-113,-64,-1,true),
(-113,-60,-1,true),
(-113,-58,-1,true),
(-113,-57,-1,true),
(-113,-56,-1,true),
(-113,-55,-1,true),
(-113,-53,-1,true),
(-113,-52,-1,true),
(-113,-45,-1,true),
(-113,-43,-1,true),
(-113,-41,-1,true),
(-113,-40,-1,true),
(-113,-38,-1,true),
(-113,-30,-1,true),
(-113,-28,-1,true),
(-113,-21,-1,true),
(-113,-19,-1,true),
(-113,-1,-1,true),
(-113,1,-1,true),
(-113,23,-1,true),
(-113,25,-1,true),
(-113,26,-1,true),
(-113,27,-1,true),
(-113,28,-1,true),
(-113,30,-1,true),
(-113,32,-1,true),
(-113,34,-1,true),
(-113,60,-1,true),
(-113,63,-1,true),
(-112,-70,-1,true),
(-112,-68,-1,true),
(-112,-67,-1,true),
(-112,-66,-1,true),
(-112,-64,-1,true),
(-112,-63,-1,true),
(-112,-62,-1,true),
(-112,-61,-1,true),
(-112,-60,-1,true),
(-112,-58,-1,true),
(-112,-57,-1,true),
(-112,-55,-1,true),
(-112,-53,-1,true),
(-112,-52,-1,true),
(-112,-50,-1,true),
(-112,-49,-1,true),
(-112,-48,-1,true),
(-112,-47,-1,true),
(-112,-45,-1,true),
(-112,-43,-1,true),
(-112,-41,-1,true),
(-112,-40,-1,true),
(-112,-38,-1,true),
(-112,-37,-1,true),
(-112,-36,-1,true),
(-112,-35,-1,true),
(-112,-34,-1,true),
(-112,-33,-1,true),
(-112,-32,-1,true),
(-112,-31,-1,true),
(-112,-30,-1,true),
(-112,-28,-1,true),
(-112,-21,-1,true),
(-112,-19,-1,true),
(-112,-1,-1,true),
(-112,1,-1,true),
(-112,23,-1,true),
(-112,30,-1,true),
(-112,32,-1,true),
(-112,34,-1,true),
(-112,60,-1,true),
(-112,63,-1,true),
(-111,-70,-1,true),
(-111,-56,-1,true),
(-111,-55,-1,true),
(-111,-53,-1,true),
(-111,-52,-1,true),
(-111,-50,-1,true),
(-111,-47,-1,true),
(-111,-45,-1,true),
(-111,-43,-1,true),
(-111,-41,-1,true),
(-111,-40,-1,true),
(-111,-28,-1,true),
(-111,-21,-1,true),
(-111,-19,-1,true),
(-111,-1,-1,true),
(-111,1,-1,true),
(-111,24,-1,true),
(-111,25,-1,true),
(-111,26,-1,true),
(-111,28,-1,true),
(-111,29,-1,true),
(-111,32,-1,true),
(-111,34,-1,true),
(-111,60,-1,true),
(-111,63,-1,true),
(-110,-70,-1,true),
(-110,-68,-1,true),
(-110,-67,-1,true),
(-110,-66,-1,true),
(-110,-65,-1,true),
(-110,-63,-1,true),
(-110,-62,-1,true),
(-110,-61,-1,true),
(-110,-60,-1,true),
(-110,-59,-1,true),
(-110,-58,-1,true),
(-110,-56,-1,true),
(-110,-55,-1,true),
(-110,-53,-1,true),
(-110,-52,-1,true),
(-110,-50,-1,true),
(-110,-47,-1,true),
(-110,-45,-1,true),
(-110,-43,-1,true),
(-110,-41,-1,true),
(-110,-39,-1,true),
(-110,-38,-1,true),
(-110,-37,-1,true),
(-110,-36,-1,true),
(-110,-35,-1,true),
(-110,-34,-1,true),
(-110,-33,-1,true),
(-110,-32,-1,true),
(-110,-31,-1,true),
(-110,-30,-1,true),
(-110,-29,-1,true),
(-110,-21,-1,true),
(-110,-19,-1,true),
(-110,-1,-1,true),
(-110,1,-1,true),
(-110,25,-1,true),
(-110,26,-1,true),
(-110,28,-1,true),
(-110,29,-1,true),
(-110,32,-1,true),
(-110,34,-1,true),
(-110,60,-1,true),
(-110,63,-1,true),
(-109,-70,-1,true),
(-109,-68,-1,true),
(-109,-65,-1,true),
(-109,-63,-1,true),
(-109,-58,-1,true),
(-109,-56,-1,true),
(-109,-55,-1,true),
(-109,-53,-1,true),
(-109,-52,-1,true),
(-109,-50,-1,true),
(-109,-47,-1,true),
(-109,-45,-1,true),
(-109,-43,-1,true),
(-109,-41,-1,true),
(-109,-39,-1,true),
(-109,-32,-1,true),
(-109,-29,-1,true),
(-109,-21,-1,true),
(-109,-19,-1,true),
(-109,-1,-1,true),
(-109,1,-1,true),
(-109,24,-1,true),
(-109,30,-1,true),
(-109,32,-1,true),
(-109,34,-1,true),
(-109,60,-1,true),
(-109,63,-1,true),
(-108,-70,-1,true),
(-108,-68,-1,true),
(-108,-64,-1,true),
(-108,-58,-1,true),
(-108,-56,-1,true),
(-108,-55,-1,true),
(-108,-53,-1,true),
(-108,-52,-1,true),
(-108,-50,-1,true),
(-108,-47,-1,true),
(-108,-45,-1,true),
(-108,-43,-1,true),
(-108,-41,-1,true),
(-108,-40,-1,true),
(-108,-38,-1,true),
(-108,-33,-1,true),
(-108,-31,-1,true),
(-108,-30,-1,true),
(-108,-28,-1,true),
(-108,-21,-1,true),
(-108,-19,-1,true),
(-108,-1,-1,true),
(-108,1,-1,true),
(-108,24,-1,true),
(-108,26,-1,true),
(-108,27,-1,true),
(-108,28,-1,true),
(-108,30,-1,true),
(-108,32,-1,true),
(-108,34,-1,true),
(-108,60,-1,true),
(-108,63,-1,true),
(-107,-70,-1,true),
(-107,-68,-1,true),
(-107,-67,-1,true),
(-107,-66,-1,true),
(-107,-65,-1,true),
(-107,-64,-1,true),
(-107,-63,-1,true),
(-107,-62,-1,true),
(-107,-59,-1,true),
(-107,-58,-1,true),
(-107,-56,-1,true),
(-107,-55,-1,true),
(-107,-53,-1,true),
(-107,-52,-1,true),
(-107,-50,-1,true),
(-107,-47,-1,true),
(-107,-45,-1,true),
(-107,-43,-1,true),
(-107,-41,-1,true),
(-107,-40,-1,true),
(-107,-38,-1,true),
(-107,-37,-1,true),
(-107,-36,-1,true),
(-107,-35,-1,true),
(-107,-34,-1,true),
(-107,-33,-1,true),
(-107,-31,-1,true),
(-107,-30,-1,true),
(-107,-28,-1,true),
(-107,-27,-1,true),
(-107,-21,-1,true),
(-107,-19,-1,true),
(-107,-1,-1,true),
(-107,1,-1,true),
(-107,24,-1,true),
(-107,26,-1,true),
(-107,28,-1,true),
(-107,30,-1,true),
(-107,32,-1,true),
(-107,34,-1,true),
(-107,60,-1,true),
(-107,63,-1,true),
(-106,-70,-1,true),
(-106,-61,-1,true),
(-106,-60,-1,true),
(-106,-53,-1,true),
(-106,-52,-1,true),
(-106,-50,-1,true),
(-106,-47,-1,true),
(-106,-45,-1,true),
(-106,-44,-1,true),
(-106,-43,-1,true),
(-106,-41,-1,true),
(-106,-40,-1,true),
(-106,-26,-1,true),
(-106,-21,-1,true),
(-106,-19,-1,true),
(-106,-1,-1,true),
(-106,1,-1,true),
(-106,24,-1,true),
(-106,26,-1,true),
(-106,27,-1,true),
(-106,28,-1,true),
(-106,30,-1,true),
(-106,32,-1,true),
(-106,34,-1,true),
(-106,60,-1,true),
(-106,63,-1,true),
(-105,-70,-1,true),
(-105,-68,-1,true),
(-105,-67,-1,true),
(-105,-66,-1,true),
(-105,-65,-1,true),
(-105,-64,-1,true),
(-105,-63,-1,true),
(-105,-61,-1,true),
(-105,-59,-1,true),
(-105,-57,-1,true),
(-105,-56,-1,true),
(-105,-55,-1,true),
(-105,-53,-1,true),
(-105,-52,-1,true),
(-105,-50,-1,true),
(-105,-47,-1,true),
(-105,-38,-1,true),
(-105,-37,-1,true),
(-105,-36,-1,true),
(-105,-35,-1,true),
(-105,-34,-1,true),
(-105,-33,-1,true),
(-105,-31,-1,true),
(-105,-30,-1,true),
(-105,-28,-1,true),
(-105,-27,-1,true),
(-105,-21,-1,true),
(-105,-19,-1,true),
(-105,-1,-1,true),
(-105,1,-1,true),
(-105,24,-1,true),
(-105,30,-1,true),
(-105,32,-1,true),
(-105,34,-1,true),
(-105,60,-1,true),
(-105,63,-1,true),
(-104,-70,-1,true),
(-104,-68,-1,true),
(-104,-63,-1,true),
(-104,-61,-1,true),
(-104,-60,-1,true),
(-104,-59,-1,true),
(-104,-57,-1,true),
(-104,-55,-1,true),
(-104,-53,-1,true),
(-104,-52,-1,true),
(-104,-50,-1,true),
(-104,-49,-1,true),
(-104,-48,-1,true),
(-104,-47,-1,true),
(-104,-45,-1,true),
(-104,-44,-1,true),
(-104,-43,-1,true),
(-104,-41,-1,true),
(-104,-40,-1,true),
(-104,-38,-1,true),
(-104,-37,-1,true),
(-104,-36,-1,true),
(-104,-35,-1,true),
(-104,-34,-1,true),
(-104,-33,-1,true),
(-104,-31,-1,true),
(-104,-30,-1,true),
(-104,-28,-1,true),
(-104,-21,-1,true),
(-104,-19,-1,true),
(-104,-1,-1,true),
(-104,1,-1,true),
(-104,25,-1,true),
(-104,26,-1,true),
(-104,28,-1,true),
(-104,29,-1,true),
(-104,32,-1,true),
(-104,34,-1,true),
(-104,60,-1,true),
(-104,63,-1,true),
(-103,-70,-1,true),
(-103,-68,-1,true),
(-103,-63,-1,true),
(-103,-56,-1,true),
(-103,-55,-1,true),
(-103,-53,-1,true),
(-103,-52,-1,true),
(-103,-45,-1,true),
(-103,-43,-1,true),
(-103,-41,-1,true),
(-103,-40,-1,true),
(-103,-28,-1,true),
(-103,-21,-1,true),
(-103,-19,-1,true),
(-103,-1,-1,true),
(-103,1,-1,true),
(-103,25,-1,true),
(-103,26,-1,true),
(-103,28,-1,true),
(-103,29,-1,true),
(-103,32,-1,true),
(-103,34,-1,true),
(-103,60,-1,true),
(-103,63,-1,true),
(-102,-70,-1,true),
(-102,-68,-1,true),
(-102,-63,-1,true),
(-102,-61,-1,true),
(-102,-60,-1,true),
(-102,-59,-1,true),
(-102,-58,-1,true),
(-102,-57,-1,true),
(-102,-55,-1,true),
(-102,-53,-1,true),
(-102,-52,-1,true),
(-102,-50,-1,true),
(-102,-49,-1,true),
(-102,-48,-1,true),
(-102,-47,-1,true),
(-102,-45,-1,true),
(-102,-43,-1,true),
(-102,-41,-1,true),
(-102,-39,-1,true),
(-102,-38,-1,true),
(-102,-37,-1,true),
(-102,-36,-1,true),
(-102,-35,-1,true),
(-102,-34,-1,true),
(-102,-33,-1,true),
(-102,-32,-1,true),
(-102,-31,-1,true),
(-102,-30,-1,true),
(-102,-29,-1,true),
(-102,-21,-1,true),
(-102,-19,-1,true),
(-102,-10,9,false),
(-102,-9,9,false),
(-102,-8,9,false),
(-102,-7,9,false),
(-102,-6,9,false),
(-102,-5,9,false),
(-102,-4,9,false),
(-102,-3,9,false),
(-102,-2,9,false),
(-102,-1,9,true),
(-102,1,9,true),
(-102,2,9,false),
(-102,3,9,false),
(-102,4,9,false),
(-102,5,9,false),
(-102,6,9,false),
(-102,7,9,false),
(-102,8,9,false),
(-102,9,9,false),
(-102,24,-1,true),
(-102,30,-1,true),
(-102,32,-1,true),
(-102,34,-1,true),
(-102,60,-1,true),
(-102,63,-1,true),
(-101,-70,-1,true),
(-101,-68,-1,true),
(-101,-63,-1,true),
(-101,-61,-1,true),
(-101,-59,-1,true),
(-101,-58,-1,true),
(-101,-57,-1,true),
(-101,-56,-1,true),
(-101,-55,-1,true),
(-101,-53,-1,true),
(-101,-52,-1,true),
(-101,-50,-1,true),
(-101,-49,-1,true),
(-101,-48,-1,true),
(-101,-47,-1,true),
(-101,-45,-1,true),
(-101,-44,-1,true),
(-101,-43,-1,true),
(-101,-41,-1,true),
(-101,-40,-1,true),
(-101,-39,-1,true),
(-101,-38,-1,true),
(-101,-37,-1,true),
(-101,-36,-1,true),
(-101,-35,-1,true),
(-101,-34,-1,true),
(-101,-33,-1,true),
(-101,-32,-1,true),
(-101,-31,-1,true),
(-101,-30,-1,true),
(-101,-29,-1,true),
(-101,-21,-1,true),
(-101,-19,-1,true),
(-101,-11,9,false),
(-101,-10,8,false),
(-101,-9,8,false),
(-101,-8,8,false),
(-101,-7,8,false),
(-101,-6,8,false),
(-101,-5,8,false),
(-101,-4,8,false),
(-101,-3,8,false),
(-101,-2,8,false),
(-101,-1,8,true),
(-101,1,8,true),
(-101,2,8,false),
(-101,3,8,false),
(-101,4,8,false),
(-101,5,8,false),
(-101,6,8,false),
(-101,7,8,false),
(-101,8,8,false),
(-101,9,8,false),
(-101,10,9,false),
(-101,24,-1,true),
(-101,26,-1,true),
(-101,27,-1,true),
(-101,28,-1,true),
(-101,30,-1,true),
(-101,32,-1,true),
(-101,34,-1,true),
(-101,60,-1,true),
(-101,63,-1,true),
(-100,-70,-1,true),
(-100,-68,-1,true),
(-100,-63,-1,true),
(-100,-61,-1,true),
(-100,-60,-1,true),
(-100,-28,-1,true),
(-100,-21,-1,true),
(-100,-19,-1,true),
(-100,-12,9,false),
(-100,-11,8,false),
(-100,-10,7,false),
(-100,-9,7,false),
(-100,-8,7,false),
(-100,-7,7,false),
(-100,-6,7,false),
(-100,-5,7,false),
(-100,-4,7,false),
(-100,-3,7,false),
(-100,-2,7,false),
(-100,-1,7,true),
(-100,1,7,true),
(-100,2,7,false),
(-100,3,7,false),
(-100,4,7,false),
(-100,5,7,false),
(-100,6,7,false),
(-100,7,7,false),
(-100,8,7,false),
(-100,9,7,false),
(-100,10,8,false),
(-100,11,9,false),
(-100,24,-1,true),
(-100,26,-1,true),
(-100,28,-1,true),
(-100,30,-1,true),
(-100,32,-1,true),
(-100,34,-1,true),
(-100,60,-1,true),
(-100,63,-1,true),
(-99,-70,-1,true),
(-99,-68,-1,true),
(-99,-63,-1,true),
(-99,-61,-1,true),
(-99,-60,-1,true),
(-99,-58,-1,true),
(-99,-57,-1,true),
(-99,-56,-1,true),
(-99,-55,-1,true),
(-99,-54,-1,true),
(-99,-53,-1,true),
(-99,-52,-1,true),
(-99,-51,-1,true),
(-99,-50,-1,true),
(-99,-49,-1,true),
(-99,-48,-1,true),
(-99,-47,-1,true),
(-99,-46,-1,true),
(-99,-45,-1,true),
(-99,-44,-1,true),
(-99,-43,-1,true),
(-99,-42,-1,true),
(-99,-41,-1,true),
(-99,-40,-1,true),
(-99,-39,-1,true),
(-99,-38,-1,true),
(-99,-37,-1,true),
(-99,-36,-1,true),
(-99,-35,-1,true),
(-99,-34,-1,true),
(-99,-33,-1,true),
(-99,-32,-1,true),
(-99,-31,-1,true),
(-99,-30,-1,true),
(-99,-28,-1,true),
(-99,-21,-1,true),
(-99,-19,-1,true),
(-99,-13,9,false),
(-99,-12,8,false),
(-99,-11,7,false),
(-99,-10,6,false),
(-99,-9,6,false),
(-99,-8,6,false),
(-99,-7,6,false),
(-99,-6,6,false),
(-99,-5,6,false),
(-99,-4,6,false),
(-99,-3,6,false),
(-99,-2,6,false),
(-99,-1,6,true),
(-99,1,6,true),
(-99,2,6,false),
(-99,3,6,false),
(-99,4,6,false),
(-99,5,6,false),
(-99,6,6,false),
(-99,7,6,false),
(-99,8,6,false),
(-99,9,6,false),
(-99,10,7,false),
(-99,11,8,false),
(-99,12,9,false),
(-99,24,-1,true),
(-99,26,-1,true),
(-99,27,-1,true),
(-99,28,-1,true),
(-99,30,-1,true),
(-99,32,-1,true),
(-99,34,-1,true),
(-99,60,-1,true),
(-99,63,-1,true),
(-98,-70,-1,true),
(-98,-68,-1,true),
(-98,-63,-1,true),
(-98,-58,-1,true),
(-98,-30,-1,true),
(-98,-28,-1,true),
(-98,-21,-1,true),
(-98,-19,-1,true),
(-98,-14,9,false),
(-98,-13,8,false),
(-98,-12,7,false),
(-98,-11,6,false),
(-98,-10,5,false),
(-98,-9,5,false),
(-98,-8,5,false),
(-98,-7,5,false),
(-98,-6,5,false),
(-98,-5,5,false),
(-98,-4,5,false),
(-98,-3,5,false),
(-98,-2,5,false),
(-98,-1,5,true),
(-98,1,5,true),
(-98,2,5,false),
(-98,3,5,false),
(-98,4,5,false),
(-98,5,5,false),
(-98,6,5,false),
(-98,7,5,false),
(-98,8,5,false),
(-98,9,5,false),
(-98,10,6,false),
(-98,11,7,false),
(-98,12,8,false),
(-98,13,9,false),
(-98,24,-1,true),
(-98,30,-1,true),
(-98,32,-1,true),
(-98,34,-1,true),
(-98,60,-1,true),
(-98,63,-1,true),
(-97,-70,-1,true),
(-97,-68,-1,true),
(-97,-63,-1,true),
(-97,-61,-1,true),
(-97,-60,-1,true),
(-97,-58,-1,true),
(-97,-30,-1,true),
(-97,-28,-1,true),
(-97,-21,-1,true),
(-97,-19,-1,true),
(-97,-15,9,false),
(-97,-14,8,false),
(-97,-13,7,false),
(-97,-12,6,false),
(-97,-11,5,false),
(-97,-10,4,false),
(-97,-9,4,false),
(-97,-8,4,false),
(-97,-7,4,false),
(-97,-6,4,false),
(-97,-5,4,false),
(-97,-4,4,false),
(-97,-3,4,false),
(-97,-2,4,false),
(-97,-1,4,true),
(-97,1,4,true),
(-97,2,4,false),
(-97,3,4,false),
(-97,4,4,false),
(-97,5,4,false),
(-97,6,4,false),
(-97,7,4,false),
(-97,8,4,false),
(-97,9,4,false),
(-97,10,5,false),
(-97,11,6,false),
(-97,12,7,false),
(-97,13,8,false),
(-97,14,9,false),
(-97,25,-1,true),
(-97,26,-1,true),
(-97,28,-1,true),
(-97,29,-1,true),
(-97,32,-1,true),
(-97,34,-1,true),
(-97,60,-1,true),
(-97,63,-1,true),
(-96,-70,-1,true),
(-96,-68,-1,true),
(-96,-63,-1,true),
(-96,-61,-1,true),
(-96,-60,-1,true),
(-96,-58,-1,true),
(-96,-30,-1,true),
(-96,-28,-1,true),
(-96,-21,-1,true),
(-96,-19,-1,true),
(-96,-16,9,false),
(-96,-15,8,false),
(-96,-14,7,false),
(-96,-13,6,false),
(-96,-12,5,false),
(-96,-11,4,false),
(-96,-10,3,false),
(-96,-9,3,false),
(-96,-8,3,false),
(-96,-7,3,false);

INSERT INTO shop.land_proximity (x, y, distance_to_plaza, adjacent_to_road) VALUES
(-96,-6,3,false),
(-96,-5,3,false),
(-96,-4,3,false),
(-96,-3,3,false),
(-96,-2,3,false),
(-96,-1,3,true),
(-96,1,3,true),
(-96,2,3,false),
(-96,3,3,false),
(-96,4,3,false),
(-96,5,3,false),
(-96,6,3,false),
(-96,7,3,false),
(-96,8,3,false),
(-96,9,3,false),
(-96,10,4,false),
(-96,11,5,false),
(-96,12,6,false),
(-96,13,7,false),
(-96,14,8,false),
(-96,15,9,false),
(-96,26,-1,true),
(-96,28,-1,true),
(-96,32,-1,true),
(-96,34,-1,true),
(-96,60,-1,true),
(-96,63,-1,true),
(-95,-70,-1,true),
(-95,-68,-1,true),
(-95,-63,-1,true),
(-95,-61,-1,true),
(-95,-60,-1,true),
(-95,-58,-1,true),
(-95,-30,-1,true),
(-95,-28,-1,true),
(-95,-27,-1,true),
(-95,-26,-1,true),
(-95,-25,-1,true),
(-95,-24,-1,true),
(-95,-23,-1,true),
(-95,-22,-1,true),
(-95,-21,-1,true),
(-95,-19,-1,true),
(-95,-18,-1,true),
(-95,-17,9,true),
(-95,-16,8,true),
(-95,-15,7,true),
(-95,-14,6,true),
(-95,-13,5,true),
(-95,-12,4,true),
(-95,-11,3,true),
(-95,-10,2,true),
(-95,-9,2,true),
(-95,-8,2,true),
(-95,-7,2,true),
(-95,-6,2,true),
(-95,-5,2,true),
(-95,-4,2,true),
(-95,-3,2,true),
(-95,-2,2,true),
(-95,-1,2,true),
(-95,1,2,true),
(-95,2,2,true),
(-95,3,2,true),
(-95,4,2,true),
(-95,5,2,true),
(-95,6,2,true),
(-95,7,2,true),
(-95,8,2,true),
(-95,9,2,true),
(-95,10,3,true),
(-95,11,4,true),
(-95,12,5,true),
(-95,13,6,true),
(-95,14,7,true),
(-95,15,8,true),
(-95,16,9,true),
(-95,17,-1,true),
(-95,18,-1,true),
(-95,19,-1,true),
(-95,20,-1,true),
(-95,21,-1,true),
(-95,22,-1,true),
(-95,23,-1,true),
(-95,24,-1,true),
(-95,25,-1,true),
(-95,26,-1,true),
(-95,28,-1,true),
(-95,29,-1,true),
(-95,30,-1,true),
(-95,31,-1,true),
(-95,32,-1,true),
(-95,34,-1,true),
(-95,60,-1,true),
(-95,63,-1,true),
(-94,-70,-1,true),
(-94,-68,-1,true),
(-94,-63,-1,true),
(-94,-61,-1,true),
(-94,-60,-1,true),
(-94,-58,-1,true),
(-94,-30,-1,true),
(-94,34,-1,true),
(-94,60,-1,true),
(-94,63,-1,true),
(-93,-70,-1,true),
(-93,-68,-1,true),
(-93,-63,-1,true),
(-93,-61,-1,true),
(-93,-60,-1,true),
(-93,-58,-1,true),
(-93,-30,-1,true),
(-93,12,3,true),
(-93,13,4,true),
(-93,14,5,true),
(-93,15,6,true),
(-93,16,7,true),
(-93,17,8,true),
(-93,18,9,true),
(-93,19,-1,true),
(-93,20,-1,true),
(-93,21,-1,true),
(-93,22,-1,true),
(-93,23,-1,true),
(-93,24,-1,true),
(-93,25,-1,true),
(-93,26,-1,true),
(-93,27,-1,true),
(-93,28,-1,true),
(-93,29,-1,true),
(-93,30,-1,true),
(-93,31,-1,true),
(-93,32,-1,true),
(-93,33,-1,true),
(-93,60,-1,true),
(-93,63,-1,true),
(-92,-70,-1,true),
(-92,-68,-1,true),
(-92,-63,-1,true),
(-92,-61,-1,true),
(-92,-60,-1,true),
(-92,-58,-1,true),
(-92,-30,-1,true),
(-92,-28,-1,true),
(-92,-27,-1,true),
(-92,-26,-1,true),
(-92,-25,-1,true),
(-92,-24,-1,true),
(-92,-23,-1,true),
(-92,-22,-1,true),
(-92,-21,-1,true),
(-92,-20,9,true),
(-92,-19,8,true),
(-92,-18,7,true),
(-92,-17,6,true),
(-92,-16,5,true),
(-92,-15,4,true),
(-92,-14,3,true),
(-92,-13,2,true),
(-92,12,2,true),
(-92,13,3,false),
(-92,14,4,false),
(-92,15,5,false),
(-92,16,6,false),
(-92,17,7,false),
(-92,18,8,false),
(-92,19,9,false),
(-92,60,-1,true),
(-92,63,-1,true),
(-91,-70,-1,true),
(-91,-68,-1,true),
(-91,-63,-1,true),
(-91,-61,-1,true),
(-91,-60,-1,true),
(-91,-58,-1,true),
(-91,-30,-1,true),
(-91,-28,-1,true),
(-91,-20,9,false),
(-91,-19,8,false),
(-91,-18,7,false),
(-91,-17,6,false),
(-91,-16,5,false),
(-91,-15,4,false),
(-91,-14,3,false),
(-91,-13,2,true),
(-91,12,2,true),
(-91,13,3,false),
(-91,14,4,false),
(-91,15,5,false),
(-91,16,6,false),
(-91,17,7,false),
(-91,18,8,false),
(-91,19,9,false),
(-91,60,-1,true),
(-91,63,-1,true),
(-90,-70,-1,true),
(-90,-68,-1,true),
(-90,-63,-1,true),
(-90,-61,-1,true),
(-90,-60,-1,true),
(-90,-58,-1,true),
(-90,-30,-1,true),
(-90,-28,-1,true),
(-90,-20,9,false),
(-90,-19,8,false),
(-90,-18,7,false),
(-90,-17,6,false),
(-90,-16,5,false),
(-90,-15,4,false),
(-90,-14,3,false),
(-90,-13,2,true),
(-90,12,2,true),
(-90,13,3,false),
(-90,14,4,false),
(-90,15,5,false),
(-90,16,6,false),
(-90,17,7,false),
(-90,18,8,false),
(-90,19,9,false),
(-90,60,-1,true),
(-90,63,-1,true),
(-89,-70,-1,true),
(-89,-68,-1,true),
(-89,-63,-1,true),
(-89,-58,-1,true),
(-89,-30,-1,true),
(-89,-28,-1,true),
(-89,-20,9,false),
(-89,-19,8,false),
(-89,-18,7,false),
(-89,-17,6,false),
(-89,-16,5,false),
(-89,-15,4,false),
(-89,-14,3,false),
(-89,-13,2,true),
(-89,12,2,true),
(-89,13,3,false),
(-89,14,4,false),
(-89,15,5,false),
(-89,16,6,false),
(-89,17,7,false),
(-89,18,8,false),
(-89,19,9,false),
(-89,60,-1,true),
(-89,63,-1,true),
(-88,-70,-1,true),
(-88,-68,-1,true),
(-88,-67,-1,true),
(-88,-66,-1,true),
(-88,-65,-1,true),
(-88,-64,-1,true),
(-88,-63,-1,true),
(-88,-61,-1,true),
(-88,-60,-1,true),
(-88,-58,-1,true),
(-88,-57,-1,true),
(-88,-56,-1,true),
(-88,-55,-1,true),
(-88,-54,-1,true),
(-88,-53,-1,true),
(-88,-52,-1,true),
(-88,-51,-1,true),
(-88,-50,-1,true),
(-88,-49,-1,true),
(-88,-48,-1,true),
(-88,-47,-1,true),
(-88,-46,-1,true),
(-88,-45,-1,true),
(-88,-44,-1,true),
(-88,-43,-1,true),
(-88,-42,-1,true),
(-88,-41,-1,true),
(-88,-40,-1,true),
(-88,-39,-1,true),
(-88,-38,-1,true),
(-88,-37,-1,true),
(-88,-36,-1,true),
(-88,-35,-1,true),
(-88,-34,-1,true),
(-88,-33,-1,true),
(-88,-32,-1,true),
(-88,-31,-1,true),
(-88,-30,-1,true),
(-88,-28,-1,true),
(-88,-20,9,false),
(-88,-19,8,false),
(-88,-18,7,false),
(-88,-17,6,false),
(-88,-16,5,false),
(-88,-15,4,false),
(-88,-14,3,false),
(-88,-13,2,true),
(-88,12,2,true),
(-88,13,3,false),
(-88,14,4,false),
(-88,15,5,false),
(-88,16,6,false),
(-88,17,7,false),
(-88,18,8,false),
(-88,19,9,false),
(-88,60,-1,true),
(-88,63,-1,true),
(-87,-70,-1,true),
(-87,-61,-1,true),
(-87,-60,-1,true),
(-87,-28,-1,true),
(-87,-20,9,false),
(-87,-19,8,false),
(-87,-18,7,false),
(-87,-17,6,false),
(-87,-16,5,false),
(-87,-15,4,false),
(-87,-14,3,false),
(-87,-13,2,true),
(-87,12,2,true),
(-87,13,3,false),
(-87,14,4,false),
(-87,15,5,false),
(-87,16,6,false),
(-87,17,7,false),
(-87,18,8,false),
(-87,19,9,false),
(-87,60,-1,true),
(-87,63,-1,true),
(-86,-69,-1,true),
(-86,-68,-1,true),
(-86,-67,-1,true),
(-86,-66,-1,true),
(-86,-65,-1,true),
(-86,-64,-1,true),
(-86,-63,-1,true),
(-86,-62,-1,true),
(-86,-59,-1,true),
(-86,-58,-1,true),
(-86,-57,-1,true),
(-86,-56,-1,true),
(-86,-55,-1,true),
(-86,-54,-1,true),
(-86,-53,-1,true),
(-86,-52,-1,true),
(-86,-51,-1,true),
(-86,-50,-1,true),
(-86,-49,-1,true),
(-86,-48,-1,true),
(-86,-47,-1,true),
(-86,-46,-1,true),
(-86,-45,-1,true),
(-86,-42,-1,true),
(-86,-41,-1,true),
(-86,-40,-1,true),
(-86,-39,-1,true),
(-86,-38,-1,true),
(-86,-37,-1,true),
(-86,-36,-1,true),
(-86,-35,-1,true),
(-86,-34,-1,true),
(-86,-33,-1,true),
(-86,-32,-1,true),
(-86,-31,-1,true),
(-86,-30,-1,true),
(-86,-29,-1,true),
(-86,-20,9,false),
(-86,-19,8,false),
(-86,-18,7,false),
(-86,-17,6,false),
(-86,-16,5,false),
(-86,-15,4,false),
(-86,-14,3,false),
(-86,-13,2,true),
(-86,12,2,true),
(-86,13,3,false),
(-86,14,4,false),
(-86,15,5,false),
(-86,16,6,false),
(-86,17,7,false),
(-86,18,8,false),
(-86,19,9,false),
(-86,60,-1,true),
(-86,63,-1,true),
(-85,-45,-1,true),
(-85,-42,-1,true),
(-85,-20,9,false),
(-85,-19,8,false),
(-85,-18,7,false),
(-85,-17,6,false),
(-85,-16,5,false),
(-85,-15,4,false),
(-85,-14,3,false),
(-85,-13,2,true),
(-85,12,2,true),
(-85,13,3,false),
(-85,14,4,false),
(-85,15,5,false),
(-85,16,6,false),
(-85,17,7,false),
(-85,18,8,false),
(-85,19,9,false),
(-85,60,-1,true),
(-85,63,-1,true),
(-84,-44,-1,true),
(-84,-43,-1,true),
(-84,-20,9,false),
(-84,-19,8,false),
(-84,-18,7,false),
(-84,-17,6,false),
(-84,-16,5,false),
(-84,-15,4,false),
(-84,-14,3,false),
(-84,-13,2,true),
(-84,12,2,true),
(-84,13,3,false),
(-84,14,4,false),
(-84,15,5,false),
(-84,16,6,false),
(-84,17,7,false),
(-84,18,8,false),
(-84,19,9,false),
(-84,60,-1,true),
(-84,63,-1,true),
(-83,-20,9,false),
(-83,-19,8,false),
(-83,-18,7,false),
(-83,-17,6,false),
(-83,-16,5,false),
(-83,-15,4,false),
(-83,-14,3,false),
(-83,-13,2,true),
(-83,12,2,true),
(-83,13,3,false),
(-83,14,4,false),
(-83,15,5,false),
(-83,16,6,false),
(-83,17,7,false),
(-83,18,8,false),
(-83,19,9,false),
(-83,60,-1,true),
(-83,63,-1,true),
(-82,-20,9,false),
(-82,-19,8,false),
(-82,-18,7,false),
(-82,-17,6,false),
(-82,-16,5,false),
(-82,-15,4,false),
(-82,-14,3,false),
(-82,-13,2,true),
(-82,12,2,true),
(-82,13,3,false),
(-82,14,4,false),
(-82,15,5,false),
(-82,16,6,false),
(-82,17,7,false),
(-82,18,8,false),
(-82,19,9,false),
(-82,60,-1,true),
(-82,63,-1,true),
(-81,-71,9,false),
(-81,-70,9,false),
(-81,-69,9,false),
(-81,-68,9,false),
(-81,-67,9,false),
(-81,-66,9,false),
(-81,-65,9,false),
(-81,-64,9,false),
(-81,-63,9,false),
(-81,-62,9,false),
(-81,-61,9,false),
(-81,-60,9,false),
(-81,-59,9,false),
(-81,-58,9,false),
(-81,-57,9,false),
(-81,-56,9,false),
(-81,-55,9,false),
(-81,-54,9,false),
(-81,-53,9,false),
(-81,-52,9,false),
(-81,-20,9,false),
(-81,-19,8,false),
(-81,-18,7,false),
(-81,-17,6,false),
(-81,-16,5,false),
(-81,-15,4,false),
(-81,-14,3,false),
(-81,-13,2,true),
(-81,12,2,true),
(-81,13,3,false),
(-81,14,4,false),
(-81,15,5,false),
(-81,16,6,false),
(-81,17,7,false),
(-81,18,8,false),
(-81,19,9,false),
(-81,52,9,false),
(-81,53,9,false),
(-81,54,9,false),
(-81,55,9,false),
(-81,56,9,false),
(-81,57,9,false),
(-81,58,9,false),
(-81,59,9,false),
(-81,60,9,true),
(-81,63,9,true),
(-81,64,9,false),
(-81,65,9,false),
(-81,66,9,false),
(-81,67,9,false),
(-81,68,9,false),
(-81,69,9,false),
(-81,70,9,false),
(-81,71,9,false),
(-80,-72,9,false),
(-80,-71,8,false),
(-80,-70,8,false),
(-80,-69,8,false),
(-80,-68,8,false),
(-80,-67,8,false),
(-80,-66,8,false),
(-80,-65,8,false),
(-80,-64,8,false),
(-80,-63,8,false),
(-80,-62,8,false),
(-80,-61,8,false),
(-80,-60,8,false),
(-80,-59,8,false),
(-80,-58,8,false),
(-80,-57,8,false),
(-80,-56,8,false),
(-80,-55,8,false),
(-80,-54,8,false),
(-80,-53,8,false),
(-80,-52,8,false),
(-80,-51,9,false),
(-80,-20,9,false),
(-80,-19,8,false),
(-80,-18,7,false),
(-80,-17,6,false),
(-80,-16,5,false),
(-80,-15,4,false),
(-80,-14,3,false),
(-80,-13,2,true),
(-80,12,2,true),
(-80,13,3,false),
(-80,14,4,false),
(-80,15,5,false),
(-80,16,6,false),
(-80,17,7,false),
(-80,18,8,false),
(-80,19,9,false),
(-80,51,9,false),
(-80,52,8,false),
(-80,53,8,false),
(-80,54,8,false),
(-80,55,8,false),
(-80,56,8,false),
(-80,57,8,false),
(-80,58,8,false),
(-80,59,8,false),
(-80,60,8,true),
(-80,63,8,true),
(-80,64,8,false),
(-80,65,8,false),
(-80,66,8,false),
(-80,67,8,false),
(-80,68,8,false),
(-80,69,8,false),
(-80,70,8,false),
(-80,71,8,false),
(-80,72,9,false),
(-79,-73,9,false),
(-79,-72,8,false),
(-79,-71,7,false),
(-79,-70,7,false),
(-79,-69,7,false),
(-79,-68,7,false),
(-79,-67,7,false),
(-79,-66,7,false),
(-79,-65,7,false),
(-79,-64,7,false),
(-79,-63,7,false),
(-79,-62,7,false),
(-79,-61,7,false),
(-79,-60,7,false),
(-79,-59,7,false),
(-79,-58,7,false),
(-79,-57,7,false),
(-79,-56,7,false),
(-79,-55,7,false),
(-79,-54,7,false),
(-79,-53,7,false),
(-79,-52,7,false),
(-79,-51,8,false),
(-79,-50,9,false),
(-79,-20,9,false),
(-79,-19,8,false),
(-79,-18,7,false),
(-79,-17,6,false),
(-79,-16,5,false),
(-79,-15,4,false),
(-79,-14,3,false),
(-79,-13,2,true),
(-79,12,2,true),
(-79,13,3,false),
(-79,14,4,false),
(-79,15,5,false),
(-79,16,6,false),
(-79,17,7,false),
(-79,18,8,false),
(-79,19,9,false),
(-79,50,9,false),
(-79,51,8,false),
(-79,52,7,false),
(-79,53,7,false),
(-79,54,7,false),
(-79,55,7,false),
(-79,56,7,false),
(-79,57,7,false),
(-79,58,7,false),
(-79,59,7,false),
(-79,60,7,true),
(-79,63,7,true),
(-79,64,7,false),
(-79,65,7,false),
(-79,66,7,false),
(-79,67,7,false),
(-79,68,7,false),
(-79,69,7,false),
(-79,70,7,false),
(-79,71,7,false),
(-79,72,8,false),
(-79,73,9,false),
(-78,-74,9,false),
(-78,-73,8,false),
(-78,-72,7,false),
(-78,-71,6,false),
(-78,-70,6,false),
(-78,-69,6,false),
(-78,-68,6,false),
(-78,-67,6,false),
(-78,-66,6,false),
(-78,-65,6,false),
(-78,-64,6,false),
(-78,-63,6,false),
(-78,-62,6,false),
(-78,-61,6,false),
(-78,-60,6,false),
(-78,-59,6,false),
(-78,-58,6,false),
(-78,-57,6,false),
(-78,-56,6,false),
(-78,-55,6,false),
(-78,-54,6,false),
(-78,-53,6,false),
(-78,-52,6,false),
(-78,-51,7,false),
(-78,-50,8,false),
(-78,-49,9,false),
(-78,-20,9,false),
(-78,-19,8,false),
(-78,-18,7,false),
(-78,-17,6,false),
(-78,-16,5,false),
(-78,-15,4,false),
(-78,-14,3,false),
(-78,-13,2,true),
(-78,12,2,true),
(-78,13,3,false),
(-78,14,4,false),
(-78,15,5,false),
(-78,16,6,false),
(-78,17,7,false),
(-78,18,8,false),
(-78,19,9,false),
(-78,49,9,false),
(-78,50,8,false),
(-78,51,7,false),
(-78,52,6,false),
(-78,53,6,false),
(-78,54,6,false),
(-78,55,6,false),
(-78,56,6,false),
(-78,57,6,false),
(-78,58,6,false),
(-78,59,6,false),
(-78,60,6,true),
(-78,63,6,true),
(-78,64,6,false),
(-78,65,6,false),
(-78,66,6,false),
(-78,67,6,false),
(-78,68,6,false),
(-78,69,6,false),
(-78,70,6,false),
(-78,71,6,false),
(-78,72,7,false),
(-78,73,8,false),
(-78,74,9,false),
(-77,-75,9,false),
(-77,-74,8,false),
(-77,-73,7,false),
(-77,-72,6,false),
(-77,-71,5,false),
(-77,-70,5,false),
(-77,-69,5,false),
(-77,-68,5,false),
(-77,-67,5,false),
(-77,-66,5,false),
(-77,-65,5,false),
(-77,-64,5,false),
(-77,-63,5,false),
(-77,-62,5,false),
(-77,-61,5,false),
(-77,-60,5,false),
(-77,-59,5,false),
(-77,-58,5,false),
(-77,-57,5,false),
(-77,-56,5,false),
(-77,-55,5,false),
(-77,-54,5,false),
(-77,-53,5,false),
(-77,-52,5,false),
(-77,-51,6,false),
(-77,-50,7,false),
(-77,-49,8,false),
(-77,-48,9,false),
(-77,-20,9,false),
(-77,-19,8,false),
(-77,-18,7,false),
(-77,-17,6,false),
(-77,-16,5,false),
(-77,-15,4,false),
(-77,-14,3,false),
(-77,-13,2,true),
(-77,12,2,true),
(-77,13,3,false),
(-77,14,4,false),
(-77,15,5,false),
(-77,16,6,false),
(-77,17,7,false),
(-77,18,8,false),
(-77,19,9,false),
(-77,48,9,false),
(-77,49,8,false),
(-77,50,7,false),
(-77,51,6,false),
(-77,52,5,false),
(-77,53,5,false),
(-77,54,5,false),
(-77,55,5,false),
(-77,56,5,false),
(-77,57,5,false),
(-77,58,5,false),
(-77,59,5,false),
(-77,60,5,true),
(-77,63,5,true),
(-77,64,5,false),
(-77,65,5,false),
(-77,66,5,false),
(-77,67,5,false),
(-77,68,5,false),
(-77,69,5,false),
(-77,70,5,false),
(-77,71,5,false),
(-77,72,6,false),
(-77,73,7,false),
(-77,74,8,false),
(-77,75,9,false),
(-76,-76,9,false),
(-76,-75,8,false),
(-76,-74,7,false),
(-76,-73,6,false),
(-76,-72,5,false),
(-76,-71,4,false),
(-76,-70,4,false),
(-76,-69,4,false),
(-76,-68,4,false),
(-76,-67,4,false),
(-76,-66,4,false),
(-76,-65,4,false),
(-76,-64,4,false),
(-76,-63,4,false),
(-76,-62,4,false),
(-76,-61,4,false),
(-76,-60,4,false),
(-76,-59,4,false),
(-76,-58,4,false),
(-76,-57,4,false),
(-76,-56,4,false),
(-76,-55,4,false),
(-76,-54,4,false),
(-76,-53,4,false),
(-76,-52,4,false),
(-76,-51,5,false),
(-76,-50,6,false),
(-76,-49,7,false),
(-76,-48,8,false),
(-76,-47,9,false),
(-76,-20,9,false),
(-76,-19,8,false),
(-76,-18,7,false),
(-76,-17,6,false),
(-76,-16,5,false),
(-76,-15,4,false),
(-76,-14,3,false),
(-76,-13,2,true),
(-76,12,2,true),
(-76,13,3,false),
(-76,14,4,false),
(-76,15,5,false),
(-76,16,6,false),
(-76,17,7,false),
(-76,18,8,false),
(-76,19,9,false),
(-76,47,9,false),
(-76,48,8,false),
(-76,49,7,false),
(-76,50,6,false),
(-76,51,5,false),
(-76,52,4,false),
(-76,53,4,false),
(-76,54,4,false),
(-76,55,4,false),
(-76,56,4,false),
(-76,57,4,false),
(-76,58,4,false),
(-76,59,4,false),
(-76,60,4,true),
(-76,63,4,true),
(-76,64,4,false),
(-76,65,4,false),
(-76,66,4,false),
(-76,67,4,false),
(-76,68,4,false),
(-76,69,4,false),
(-76,70,4,false),
(-76,71,4,false),
(-76,72,5,false),
(-76,73,6,false),
(-76,74,7,false),
(-76,75,8,false),
(-76,76,9,false),
(-75,-77,9,false),
(-75,-76,8,false),
(-75,-75,7,false),
(-75,-74,6,false),
(-75,-73,5,false),
(-75,-72,4,false),
(-75,-71,3,false),
(-75,-70,3,false),
(-75,-69,3,false),
(-75,-68,3,false),
(-75,-67,3,false),
(-75,-66,3,false),
(-75,-65,3,false),
(-75,-64,3,false),
(-75,-63,3,false),
(-75,-62,3,false),
(-75,-61,3,false),
(-75,-60,3,false),
(-75,-59,3,false),
(-75,-58,3,false),
(-75,-57,3,false),
(-75,-56,3,false),
(-75,-55,3,false),
(-75,-54,3,false),
(-75,-53,3,false),
(-75,-52,3,false),
(-75,-51,4,false),
(-75,-50,5,false),
(-75,-49,6,false),
(-75,-48,7,false),
(-75,-47,8,false),
(-75,-46,9,false),
(-75,-20,9,false),
(-75,-19,8,false),
(-75,-18,7,false),
(-75,-17,6,false),
(-75,-16,5,false),
(-75,-15,4,false),
(-75,-14,3,false),
(-75,-13,2,true),
(-75,12,2,true),
(-75,13,3,false),
(-75,14,4,false),
(-75,15,5,false),
(-75,16,6,false),
(-75,17,7,false),
(-75,18,8,false),
(-75,19,9,false),
(-75,46,9,false),
(-75,47,8,false),
(-75,48,7,false),
(-75,49,6,false),
(-75,50,5,false),
(-75,51,4,false),
(-75,52,3,false),
(-75,53,3,false),
(-75,54,3,false),
(-75,55,3,false),
(-75,56,3,false),
(-75,57,3,false),
(-75,58,3,false),
(-75,59,3,false),
(-75,60,3,true),
(-75,63,3,true),
(-75,64,3,false),
(-75,65,3,false),
(-75,66,3,false),
(-75,67,3,false),
(-75,68,3,false),
(-75,69,3,false),
(-75,70,3,false),
(-75,71,3,false),
(-75,72,4,false),
(-75,73,5,false),
(-75,74,6,false),
(-75,75,7,false),
(-75,76,8,false),
(-75,77,9,false),
(-74,-78,9,false),
(-74,-77,8,false),
(-74,-76,7,false),
(-74,-75,6,false),
(-74,-74,5,false),
(-74,-73,4,true),
(-74,-72,3,true),
(-74,-71,2,true),
(-74,-70,2,true),
(-74,-69,2,true),
(-74,-68,2,true),
(-74,-67,2,true),
(-74,-66,2,true),
(-74,-65,2,true),
(-74,-64,2,true),
(-74,-63,2,true),
(-74,-62,2,true),
(-74,-61,2,true),
(-74,-60,2,true),
(-74,-59,2,true),
(-74,-58,2,true),
(-74,-57,2,true),
(-74,-56,2,true),
(-74,-55,2,true),
(-74,-54,2,true),
(-74,-53,2,true),
(-74,-52,2,true),
(-74,-51,3,true),
(-74,-50,4,true),
(-74,-49,5,false),
(-74,-48,6,false),
(-74,-47,7,false),
(-74,-46,8,false),
(-74,-45,9,false),
(-74,-20,9,false),
(-74,-19,8,false),
(-74,-18,7,false),
(-74,-17,6,false),
(-74,-16,5,false),
(-74,-15,4,false),
(-74,-14,3,false),
(-74,-13,2,true),
(-74,12,2,true),
(-74,13,3,false),
(-74,14,4,false),
(-74,15,5,false),
(-74,16,6,false),
(-74,17,7,false),
(-74,18,8,false),
(-74,19,9,false),
(-74,45,9,false),
(-74,46,8,false),
(-74,47,7,false),
(-74,48,6,false),
(-74,49,5,false),
(-74,50,4,true),
(-74,51,3,true),
(-74,52,2,true),
(-74,53,2,true),
(-74,54,2,true),
(-74,55,2,true),
(-74,56,2,true),
(-74,57,2,true),
(-74,58,2,true),
(-74,59,2,true),
(-74,60,2,true),
(-74,63,2,true),
(-74,64,2,true),
(-74,65,2,true),
(-74,66,2,true),
(-74,67,2,true),
(-74,68,2,true),
(-74,69,2,true),
(-74,70,2,true),
(-74,71,2,true),
(-74,72,3,true),
(-74,73,4,true),
(-74,74,5,true),
(-74,75,6,true),
(-74,76,7,true),
(-74,77,8,true),
(-74,78,9,true),
(-74,79,-1,true);

INSERT INTO shop.land_proximity (x, y, distance_to_plaza, adjacent_to_road) VALUES
(-74,80,-1,true),
(-74,81,-1,true),
(-74,82,-1,true),
(-74,83,-1,true),
(-74,84,-1,true),
(-74,85,-1,true),
(-74,86,-1,true),
(-74,87,-1,true),
(-74,88,-1,true),
(-74,89,-1,true),
(-74,90,-1,true),
(-74,91,-1,true),
(-74,92,-1,true),
(-74,93,-1,true),
(-74,94,-1,true),
(-74,95,-1,true),
(-74,96,-1,true),
(-74,97,-1,true),
(-74,98,-1,true),
(-74,99,-1,true),
(-74,100,-1,true),
(-74,101,-1,true),
(-74,102,-1,true),
(-74,103,-1,true),
(-74,104,-1,true),
(-74,105,-1,true),
(-74,106,-1,true),
(-74,107,-1,true),
(-74,108,-1,true),
(-74,109,-1,true),
(-74,110,-1,true),
(-74,111,-1,true),
(-74,112,-1,true),
(-74,113,-1,true),
(-74,114,-1,true),
(-74,115,-1,true),
(-74,116,-1,true),
(-74,117,-1,true),
(-74,118,-1,true),
(-74,119,-1,true),
(-74,120,-1,true),
(-74,121,-1,true),
(-74,122,-1,true),
(-74,123,-1,true),
(-74,124,-1,true),
(-74,125,-1,true),
(-74,126,-1,true),
(-74,127,-1,true),
(-74,128,-1,true),
(-74,129,-1,true),
(-74,130,-1,true),
(-74,131,-1,true),
(-74,132,-1,true),
(-74,133,-1,true),
(-74,134,-1,true),
(-74,135,-1,true),
(-74,136,-1,true),
(-74,137,-1,true),
(-74,138,-1,true),
(-74,139,-1,true),
(-74,140,-1,true),
(-74,141,-1,true),
(-74,142,-1,true),
(-74,143,-1,true),
(-74,144,-1,true),
(-74,145,-1,true),
(-74,146,-1,true),
(-74,147,-1,true),
(-74,148,-1,true),
(-74,149,-1,true),
(-74,150,-1,true),
(-73,-79,9,false),
(-73,-78,8,false),
(-73,-77,7,false),
(-73,-76,6,false),
(-73,-75,5,false),
(-73,-74,4,true),
(-73,-49,4,true),
(-73,-48,5,false),
(-73,-47,6,false),
(-73,-46,7,false),
(-73,-45,8,false),
(-73,-44,9,false),
(-73,-20,9,false),
(-73,-19,8,false),
(-73,-18,7,false),
(-73,-17,6,false),
(-73,-16,5,false),
(-73,-15,4,false),
(-73,-14,3,false),
(-73,-13,2,true),
(-73,12,2,true),
(-73,13,3,false),
(-73,14,4,false),
(-73,15,5,false),
(-73,16,6,false),
(-73,17,7,false),
(-73,18,8,false),
(-73,19,9,false),
(-73,44,9,false),
(-73,45,8,false),
(-73,46,7,false),
(-73,47,6,false),
(-73,48,5,false),
(-73,49,4,true),
(-72,-80,9,false),
(-72,-79,8,false),
(-72,-78,7,false),
(-72,-77,6,false),
(-72,-76,5,false),
(-72,-75,4,false),
(-72,-74,3,true),
(-72,-49,3,true),
(-72,-48,4,false),
(-72,-47,5,false),
(-72,-46,6,false),
(-72,-45,7,false),
(-72,-44,8,false),
(-72,-43,9,false),
(-72,-19,9,false),
(-72,-18,8,false),
(-72,-17,7,false),
(-72,-16,6,false),
(-72,-15,5,false),
(-72,-14,4,false),
(-72,-13,3,true),
(-72,12,3,true),
(-72,13,4,false),
(-72,14,5,false),
(-72,15,6,false),
(-72,16,7,false),
(-72,17,8,false),
(-72,18,9,false),
(-72,43,9,false),
(-72,44,8,false),
(-72,45,7,false),
(-72,46,6,false),
(-72,47,5,false),
(-72,48,4,false),
(-72,49,3,true),
(-71,-81,9,false),
(-71,-80,8,false),
(-71,-79,7,false),
(-71,-78,6,false),
(-71,-77,5,false),
(-71,-76,4,false),
(-71,-75,3,false),
(-71,-74,2,true),
(-71,-49,2,true),
(-71,-48,3,false),
(-71,-47,4,false),
(-71,-46,5,false),
(-71,-45,6,false),
(-71,-44,7,false),
(-71,-43,8,false),
(-71,-42,9,false),
(-71,-18,9,false),
(-71,-17,8,false),
(-71,-16,7,false),
(-71,-15,6,false),
(-71,-14,5,false),
(-71,-13,4,true),
(-71,12,4,true),
(-71,13,5,false),
(-71,14,6,false),
(-71,15,7,false),
(-71,16,8,false),
(-71,17,9,false),
(-71,42,9,false),
(-71,43,8,false),
(-71,44,7,false),
(-71,45,6,false),
(-71,46,5,false),
(-71,47,4,false),
(-71,48,3,false),
(-71,49,2,true),
(-71,74,2,true),
(-71,75,3,true),
(-71,76,4,true),
(-71,77,5,true),
(-71,78,6,true),
(-71,79,7,true),
(-71,80,8,true),
(-71,81,9,true),
(-71,82,-1,true),
(-71,83,-1,true),
(-71,84,-1,true),
(-71,85,-1,true),
(-71,86,-1,true),
(-71,87,-1,true),
(-71,88,-1,true),
(-71,89,-1,true),
(-71,90,-1,true),
(-71,91,-1,true),
(-71,92,-1,true),
(-71,93,-1,true),
(-71,94,-1,true),
(-71,95,-1,true),
(-71,96,-1,true),
(-71,97,-1,true),
(-71,98,-1,true),
(-71,99,-1,true),
(-71,100,-1,true),
(-71,101,-1,true),
(-71,102,-1,true),
(-71,103,-1,true),
(-71,104,-1,true),
(-71,105,-1,true),
(-71,106,-1,true),
(-71,107,-1,true),
(-71,108,-1,true),
(-71,109,-1,true),
(-71,110,-1,true),
(-71,111,-1,true),
(-71,112,-1,true),
(-71,113,-1,true),
(-71,114,-1,true),
(-71,116,-1,true),
(-71,117,-1,true),
(-71,118,-1,true),
(-71,119,-1,true),
(-71,120,-1,true),
(-71,121,-1,true),
(-71,122,-1,true),
(-71,123,-1,true),
(-71,124,-1,true),
(-71,125,-1,true),
(-71,126,-1,true),
(-71,127,-1,true),
(-71,128,-1,true),
(-71,129,-1,true),
(-71,130,-1,true),
(-71,131,-1,true),
(-71,132,-1,true),
(-71,133,-1,true),
(-71,134,-1,true),
(-71,135,-1,true),
(-71,136,-1,true),
(-71,137,-1,true),
(-71,138,-1,true),
(-71,139,-1,true),
(-71,140,-1,true),
(-71,141,-1,true),
(-71,142,-1,true),
(-71,143,-1,true),
(-71,144,-1,true),
(-71,145,-1,true),
(-71,146,-1,true),
(-71,147,-1,true),
(-71,148,-1,true),
(-71,149,-1,true),
(-71,150,-1,true),
(-70,-81,9,false),
(-70,-80,8,false),
(-70,-79,7,false),
(-70,-78,6,false),
(-70,-77,5,false),
(-70,-76,4,false),
(-70,-75,3,false),
(-70,-74,2,true),
(-70,-49,2,true),
(-70,-48,3,false),
(-70,-47,4,false),
(-70,-46,5,false),
(-70,-45,6,false),
(-70,-44,7,false),
(-70,-43,8,false),
(-70,-42,9,false),
(-70,-17,9,false),
(-70,-16,8,false),
(-70,-15,7,false),
(-70,-14,6,false),
(-70,-13,5,false),
(-70,-12,4,true),
(-70,-11,3,true),
(-70,-10,2,true),
(-70,-9,2,true),
(-70,-8,2,true),
(-70,-7,2,true),
(-70,-6,2,true),
(-70,-5,2,true),
(-70,-4,2,true),
(-70,-3,2,true),
(-70,-2,2,true),
(-70,1,2,true),
(-70,2,2,true),
(-70,3,2,true),
(-70,4,2,true),
(-70,5,2,true),
(-70,6,2,true),
(-70,7,2,true),
(-70,8,2,true),
(-70,9,2,true),
(-70,10,3,true),
(-70,11,4,true),
(-70,12,5,false),
(-70,13,6,false),
(-70,14,7,false),
(-70,15,8,false),
(-70,16,9,false),
(-70,42,9,false),
(-70,43,8,false),
(-70,44,7,false),
(-70,45,6,false),
(-70,46,5,false),
(-70,47,4,false),
(-70,48,3,false),
(-70,49,2,true),
(-70,74,2,true),
(-70,75,3,false),
(-70,76,4,false),
(-70,77,5,false),
(-70,78,6,false),
(-70,79,7,false),
(-70,80,8,false),
(-70,81,9,false),
(-70,114,-1,true),
(-70,116,-1,true),
(-70,117,-1,true),
(-70,118,-1,true),
(-70,119,-1,true),
(-70,120,-1,true),
(-70,121,-1,true),
(-70,122,-1,true),
(-70,123,-1,true),
(-70,124,-1,true),
(-70,127,-1,true),
(-70,128,-1,true),
(-70,129,-1,true),
(-70,130,-1,true),
(-69,-81,9,false),
(-69,-80,8,false),
(-69,-79,7,false),
(-69,-78,6,false),
(-69,-77,5,false),
(-69,-76,4,false),
(-69,-75,3,false),
(-69,-74,2,true),
(-69,-49,2,true),
(-69,-48,3,false),
(-69,-47,4,false),
(-69,-46,5,false),
(-69,-45,6,false),
(-69,-44,7,false),
(-69,-43,8,false),
(-69,-42,9,false),
(-69,-16,9,false),
(-69,-15,8,false),
(-69,-14,7,false),
(-69,-13,6,false),
(-69,-12,5,false),
(-69,-11,4,false),
(-69,-10,3,false),
(-69,-9,3,false),
(-69,-8,3,false),
(-69,-7,3,false),
(-69,-6,3,false),
(-69,-5,3,false),
(-69,-4,3,false),
(-69,-3,3,false),
(-69,-2,3,true),
(-69,1,3,true),
(-69,2,3,false),
(-69,3,3,false),
(-69,4,3,false),
(-69,5,3,false),
(-69,6,3,false),
(-69,7,3,false),
(-69,8,3,false),
(-69,9,3,false),
(-69,10,4,false),
(-69,11,5,false),
(-69,12,6,false),
(-69,13,7,false),
(-69,14,8,false),
(-69,15,9,false),
(-69,42,9,false),
(-69,43,8,false),
(-69,44,7,false),
(-69,45,6,false),
(-69,46,5,false),
(-69,47,4,false),
(-69,48,3,false),
(-69,49,2,true),
(-69,74,2,true),
(-69,75,3,false),
(-69,76,4,false),
(-69,77,5,false),
(-69,78,6,false),
(-69,79,7,false),
(-69,80,8,false),
(-69,81,9,false),
(-69,114,-1,true),
(-69,125,-1,true),
(-69,126,-1,true),
(-69,131,-1,true),
(-68,-81,9,false),
(-68,-80,8,false),
(-68,-79,7,false),
(-68,-78,6,false),
(-68,-77,5,false),
(-68,-76,4,false),
(-68,-75,3,false),
(-68,-74,2,true),
(-68,-49,2,true),
(-68,-48,3,false),
(-68,-47,4,false),
(-68,-46,5,false),
(-68,-45,6,false),
(-68,-44,7,false),
(-68,-43,8,false),
(-68,-42,9,false),
(-68,-15,9,false),
(-68,-14,8,false),
(-68,-13,7,false),
(-68,-12,6,false),
(-68,-11,5,false),
(-68,-10,4,false),
(-68,-9,4,false),
(-68,-8,4,false),
(-68,-7,4,false),
(-68,-6,4,false),
(-68,-5,4,false),
(-68,-4,4,false),
(-68,-3,4,false),
(-68,-2,4,true),
(-68,1,4,true),
(-68,2,4,false),
(-68,3,4,false),
(-68,4,4,false),
(-68,5,4,false),
(-68,6,4,false),
(-68,7,4,false),
(-68,8,4,false),
(-68,9,4,false),
(-68,10,5,false),
(-68,11,6,false),
(-68,12,7,false),
(-68,13,8,false),
(-68,14,9,false),
(-68,42,9,false),
(-68,43,8,false),
(-68,44,7,false),
(-68,45,6,false),
(-68,46,5,false),
(-68,47,4,false),
(-68,48,3,false),
(-68,49,2,true),
(-68,74,2,true),
(-68,75,3,false),
(-68,76,4,false),
(-68,77,5,false),
(-68,78,6,false),
(-68,79,7,false),
(-68,80,8,false),
(-68,81,9,false),
(-68,115,-1,true),
(-68,116,-1,true),
(-68,117,-1,true),
(-68,118,-1,true),
(-68,119,-1,true),
(-68,120,-1,true),
(-68,122,-1,true),
(-68,123,-1,true),
(-68,125,-1,true),
(-68,126,-1,true),
(-68,128,-1,true),
(-68,129,-1,true),
(-68,131,-1,true),
(-67,-81,9,false),
(-67,-80,8,false),
(-67,-79,7,false),
(-67,-78,6,false),
(-67,-77,5,false),
(-67,-76,4,false),
(-67,-75,3,false),
(-67,-74,2,true),
(-67,-49,2,true),
(-67,-48,3,false),
(-67,-47,4,false),
(-67,-46,5,false),
(-67,-45,6,false),
(-67,-44,7,false),
(-67,-43,8,false),
(-67,-42,9,false),
(-67,-14,9,false),
(-67,-13,8,false),
(-67,-12,7,false),
(-67,-11,6,false),
(-67,-10,5,false),
(-67,-9,5,false),
(-67,-8,5,false),
(-67,-7,5,false),
(-67,-6,5,false),
(-67,-5,5,false),
(-67,-4,5,false),
(-67,-3,5,false),
(-67,-2,5,true),
(-67,1,5,true),
(-67,2,5,false),
(-67,3,5,false),
(-67,4,5,false),
(-67,5,5,false),
(-67,6,5,false),
(-67,7,5,false),
(-67,8,5,false),
(-67,9,5,false),
(-67,10,6,false),
(-67,11,7,false),
(-67,12,8,false),
(-67,13,9,false),
(-67,42,9,false),
(-67,43,8,false),
(-67,44,7,false),
(-67,45,6,false),
(-67,46,5,false),
(-67,47,4,false),
(-67,48,3,false),
(-67,49,2,true),
(-67,74,2,true),
(-67,75,3,false),
(-67,76,4,false),
(-67,77,5,false),
(-67,78,6,false),
(-67,79,7,false),
(-67,80,8,false),
(-67,81,9,false),
(-67,115,-1,true),
(-67,116,-1,true),
(-67,117,-1,true),
(-67,118,-1,true),
(-67,120,-1,true),
(-67,122,-1,true),
(-67,123,-1,true),
(-67,125,-1,true),
(-67,126,-1,true),
(-67,128,-1,true),
(-67,129,-1,true),
(-67,131,-1,true),
(-66,-81,9,false),
(-66,-80,8,false),
(-66,-79,7,false),
(-66,-78,6,false),
(-66,-77,5,false),
(-66,-76,4,false),
(-66,-75,3,false),
(-66,-74,2,true),
(-66,-49,2,true),
(-66,-48,3,false),
(-66,-47,4,false),
(-66,-46,5,false),
(-66,-45,6,false),
(-66,-44,7,false),
(-66,-43,8,false),
(-66,-42,9,false),
(-66,-13,9,false),
(-66,-12,8,false),
(-66,-11,7,false),
(-66,-10,6,false),
(-66,-9,6,false),
(-66,-8,6,false),
(-66,-7,6,false),
(-66,-6,6,false),
(-66,-5,6,false),
(-66,-4,6,false),
(-66,-3,6,false),
(-66,-2,6,true),
(-66,1,6,true),
(-66,2,6,false),
(-66,3,6,false),
(-66,4,6,false),
(-66,5,6,false),
(-66,6,6,false),
(-66,7,6,false),
(-66,8,6,false),
(-66,9,6,false),
(-66,10,7,false),
(-66,11,8,false),
(-66,12,9,false),
(-66,42,9,false),
(-66,43,8,false),
(-66,44,7,false),
(-66,45,6,false),
(-66,46,5,false),
(-66,47,4,false),
(-66,48,3,false),
(-66,49,2,true),
(-66,74,2,true),
(-66,75,3,false),
(-66,76,4,false),
(-66,77,5,false),
(-66,78,6,false),
(-66,79,7,false),
(-66,80,8,false),
(-66,81,9,false),
(-66,114,-1,true),
(-66,119,-1,true),
(-66,120,-1,true),
(-66,131,-1,true),
(-65,-81,9,false),
(-65,-80,8,false),
(-65,-79,7,false),
(-65,-78,6,false),
(-65,-77,5,false),
(-65,-76,4,false),
(-65,-75,3,false),
(-65,-74,2,true),
(-65,-49,2,true),
(-65,-48,3,false),
(-65,-47,4,false),
(-65,-46,5,false),
(-65,-45,6,false),
(-65,-44,7,false),
(-65,-43,8,false),
(-65,-42,9,false),
(-65,-12,9,false),
(-65,-11,8,false),
(-65,-10,7,false),
(-65,-9,7,false),
(-65,-8,7,false),
(-65,-7,7,false),
(-65,-6,7,false),
(-65,-5,7,false),
(-65,-4,7,false),
(-65,-3,7,false),
(-65,-2,7,true),
(-65,1,7,true),
(-65,2,7,false),
(-65,3,7,false),
(-65,4,7,false),
(-65,5,7,false),
(-65,6,7,false),
(-65,7,7,false),
(-65,8,7,false),
(-65,9,7,false),
(-65,10,8,false),
(-65,11,9,false),
(-65,42,9,false),
(-65,43,8,false),
(-65,44,7,false),
(-65,45,6,false),
(-65,46,5,false),
(-65,47,4,false),
(-65,48,3,false),
(-65,49,2,true),
(-65,74,2,true),
(-65,75,3,false),
(-65,76,4,false),
(-65,77,5,false),
(-65,78,6,false),
(-65,79,7,false),
(-65,80,8,false),
(-65,81,9,false),
(-65,114,-1,true),
(-65,116,-1,true),
(-65,117,-1,true),
(-65,119,-1,true),
(-65,121,-1,true),
(-65,122,-1,true),
(-65,123,-1,true),
(-65,124,-1,true),
(-65,125,-1,true),
(-65,126,-1,true),
(-65,128,-1,true),
(-65,129,-1,true),
(-65,130,-1,true),
(-64,-81,9,false),
(-64,-80,8,false),
(-64,-79,7,false),
(-64,-78,6,false),
(-64,-77,5,false),
(-64,-76,4,false),
(-64,-75,3,false),
(-64,-74,2,true),
(-64,-49,2,true),
(-64,-48,3,false),
(-64,-47,4,false),
(-64,-46,5,false),
(-64,-45,6,false),
(-64,-44,7,false),
(-64,-43,8,false),
(-64,-42,9,false),
(-64,-11,9,false),
(-64,-10,8,false),
(-64,-9,8,false),
(-64,-8,8,false),
(-64,-7,8,false),
(-64,-6,8,false),
(-64,-5,8,false),
(-64,-4,8,false),
(-64,-3,8,false),
(-64,-2,8,true),
(-64,1,8,true),
(-64,2,8,false),
(-64,3,8,false),
(-64,4,8,false),
(-64,5,8,false),
(-64,6,8,false),
(-64,7,8,false),
(-64,8,8,false),
(-64,9,8,false),
(-64,10,9,false),
(-64,42,9,false),
(-64,43,8,false),
(-64,44,7,false),
(-64,45,6,false),
(-64,46,5,false),
(-64,47,4,false),
(-64,48,3,false),
(-64,49,2,true),
(-64,74,2,true),
(-64,75,3,false),
(-64,76,4,false),
(-64,77,5,false),
(-64,78,6,false),
(-64,79,7,false),
(-64,80,8,false),
(-64,81,9,false),
(-64,114,-1,true),
(-64,116,-1,true),
(-64,117,-1,true),
(-64,119,-1,true),
(-64,121,-1,true),
(-64,122,-1,true),
(-64,123,-1,true),
(-64,124,-1,true),
(-64,125,-1,true),
(-64,126,-1,true),
(-64,128,-1,true),
(-64,129,-1,true),
(-64,130,-1,true),
(-63,-81,9,false),
(-63,-80,8,false),
(-63,-79,7,false),
(-63,-78,6,false),
(-63,-77,5,false),
(-63,-76,4,false),
(-63,-75,3,false),
(-63,-74,2,true),
(-63,-49,2,true),
(-63,-48,3,false),
(-63,-47,4,false),
(-63,-46,5,false),
(-63,-45,6,false),
(-63,-44,7,false),
(-63,-43,8,false),
(-63,-42,9,false),
(-63,-10,9,false),
(-63,-9,9,false),
(-63,-8,9,false),
(-63,-7,9,false),
(-63,-6,9,false),
(-63,-5,9,false),
(-63,-4,9,false),
(-63,-3,9,false),
(-63,-2,9,true),
(-63,1,9,true),
(-63,2,9,false),
(-63,3,9,false),
(-63,4,9,false),
(-63,5,9,false),
(-63,6,9,false),
(-63,7,9,false),
(-63,8,9,false),
(-63,9,9,false),
(-63,42,9,false),
(-63,43,8,false),
(-63,44,7,false),
(-63,45,6,false),
(-63,46,5,false),
(-63,47,4,false),
(-63,48,3,false),
(-63,49,2,true),
(-63,74,2,true),
(-63,75,3,false),
(-63,76,4,false),
(-63,77,5,false),
(-63,78,6,false),
(-63,79,7,false),
(-63,80,8,false),
(-63,81,9,false),
(-63,114,-1,true),
(-63,119,-1,true),
(-63,120,-1,true),
(-63,131,-1,true),
(-62,-81,9,false),
(-62,-80,8,false),
(-62,-79,7,false),
(-62,-78,6,false),
(-62,-77,5,false),
(-62,-76,4,false),
(-62,-75,3,false),
(-62,-74,2,true),
(-62,-49,2,true),
(-62,-48,3,false),
(-62,-47,4,false),
(-62,-46,5,false),
(-62,-45,6,false),
(-62,-44,7,false),
(-62,-43,8,false),
(-62,-42,9,false),
(-62,-2,-1,true),
(-62,1,-1,true),
(-62,42,9,false),
(-62,43,8,false),
(-62,44,7,false),
(-62,45,6,false),
(-62,46,5,false),
(-62,47,4,false),
(-62,48,3,false),
(-62,49,2,true),
(-62,74,2,true),
(-62,75,3,false),
(-62,76,4,false),
(-62,77,5,false),
(-62,78,6,false),
(-62,79,7,false),
(-62,80,8,false),
(-62,81,9,false),
(-62,115,-1,true),
(-62,116,-1,true),
(-62,117,-1,true),
(-62,118,-1,true),
(-62,120,-1,true),
(-62,122,-1,true),
(-62,123,-1,true),
(-62,125,-1,true),
(-62,126,-1,true),
(-62,128,-1,true),
(-62,129,-1,true),
(-62,131,-1,true),
(-61,-81,9,false),
(-61,-80,8,false),
(-61,-79,7,false),
(-61,-78,6,false),
(-61,-77,5,false),
(-61,-76,4,false),
(-61,-75,3,false),
(-61,-74,2,true),
(-61,-49,2,true),
(-61,-48,3,false),
(-61,-47,4,false),
(-61,-46,5,false),
(-61,-45,6,false),
(-61,-44,7,false),
(-61,-43,8,false),
(-61,-42,9,false),
(-61,-2,-1,true),
(-61,1,-1,true),
(-61,42,9,false),
(-61,43,8,false),
(-61,44,7,false),
(-61,45,6,false),
(-61,46,5,false),
(-61,47,4,false),
(-61,48,3,false),
(-61,49,2,true),
(-61,74,2,true),
(-61,75,3,false),
(-61,76,4,false),
(-61,77,5,false),
(-61,78,6,false),
(-61,79,7,false),
(-61,80,8,false),
(-61,81,9,false),
(-61,115,-1,true),
(-61,116,-1,true),
(-61,117,-1,true),
(-61,118,-1,true),
(-61,119,-1,true),
(-61,120,-1,true),
(-61,122,-1,true),
(-61,123,-1,true),
(-61,125,-1,true),
(-61,126,-1,true),
(-61,128,-1,true),
(-61,129,-1,true),
(-61,131,-1,true),
(-60,-81,9,false),
(-60,-80,8,false),
(-60,-79,7,false),
(-60,-78,6,false),
(-60,-77,5,false),
(-60,-76,4,false),
(-60,-75,3,false),
(-60,-74,2,true),
(-60,-49,2,true),
(-60,-48,3,false),
(-60,-47,4,false),
(-60,-46,5,false),
(-60,-45,6,false),
(-60,-44,7,false),
(-60,-43,8,false),
(-60,-42,9,false),
(-60,-2,-1,true),
(-60,1,-1,true),
(-60,42,9,false),
(-60,43,8,false),
(-60,44,7,false),
(-60,45,6,false),
(-60,46,5,false),
(-60,47,4,false),
(-60,48,3,false),
(-60,49,2,true),
(-60,74,2,true),
(-60,75,3,false),
(-60,76,4,false),
(-60,77,5,false),
(-60,78,6,false),
(-60,79,7,false),
(-60,80,8,false),
(-60,81,9,false),
(-60,114,-1,true),
(-60,125,-1,true),
(-60,126,-1,true),
(-60,131,-1,true),
(-59,-107,-1,true),
(-59,-106,-1,true),
(-59,-105,-1,true),
(-59,-104,-1,true),
(-59,-101,-1,true),
(-59,-100,-1,true),
(-59,-99,-1,true),
(-59,-98,-1,true),
(-59,-81,9,false),
(-59,-80,8,false),
(-59,-79,7,false),
(-59,-78,6,false),
(-59,-77,5,false),
(-59,-76,4,false),
(-59,-75,3,false),
(-59,-74,2,true),
(-59,-49,2,true),
(-59,-48,3,false),
(-59,-47,4,false),
(-59,-46,5,false),
(-59,-45,6,false),
(-59,-44,7,false),
(-59,-43,8,false),
(-59,-42,9,false),
(-59,-2,-1,true),
(-59,1,-1,true),
(-59,42,9,false),
(-59,43,8,false),
(-59,44,7,false),
(-59,45,6,false),
(-59,46,5,false),
(-59,47,4,false),
(-59,48,3,false),
(-59,49,2,true),
(-59,74,2,true),
(-59,75,3,false),
(-59,76,4,false),
(-59,77,5,false),
(-59,78,6,false),
(-59,79,7,false),
(-59,80,8,false),
(-59,81,9,false),
(-59,114,-1,true),
(-59,116,-1,true),
(-59,117,-1,true),
(-59,119,-1,true),
(-59,120,-1,true),
(-59,121,-1,true),
(-59,122,-1,true),
(-59,123,-1,true),
(-59,124,-1,true),
(-59,127,-1,true),
(-59,128,-1,true),
(-59,129,-1,true),
(-59,130,-1,true),
(-58,-109,-1,true),
(-58,-108,-1,true),
(-58,-103,-1,true),
(-58,-102,-1,true),
(-58,-97,-1,true),
(-58,-96,-1,true),
(-58,-81,9,false),
(-58,-80,8,false),
(-58,-79,7,false),
(-58,-78,6,false),
(-58,-77,5,false),
(-58,-76,4,false),
(-58,-75,3,false),
(-58,-74,2,true),
(-58,-49,2,true),
(-58,-48,3,false),
(-58,-47,4,false),
(-58,-46,5,false),
(-58,-45,6,false),
(-58,-44,7,false),
(-58,-43,8,false),
(-58,-42,9,false),
(-58,-2,-1,true),
(-58,1,-1,true),
(-58,42,9,false),
(-58,43,8,false),
(-58,44,7,false),
(-58,45,6,false),
(-58,46,5,false);

INSERT INTO shop.land_proximity (x, y, distance_to_plaza, adjacent_to_road) VALUES
(-58,47,4,false),
(-58,48,3,false),
(-58,49,2,true),
(-58,74,2,true),
(-58,75,3,false),
(-58,76,4,false),
(-58,77,5,false),
(-58,78,6,false),
(-58,79,7,false),
(-58,80,8,false),
(-58,81,9,false),
(-58,114,-1,true),
(-58,116,-1,true),
(-58,117,-1,true),
(-58,119,-1,true),
(-57,-110,-1,true),
(-57,-106,-1,true),
(-57,-105,-1,true),
(-57,-100,-1,true),
(-57,-99,-1,true),
(-57,-95,-1,true),
(-57,-81,9,false),
(-57,-80,8,false),
(-57,-79,7,false),
(-57,-78,6,false),
(-57,-77,5,false),
(-57,-76,4,false),
(-57,-75,3,false),
(-57,-74,2,true),
(-57,-49,2,true),
(-57,-48,3,false),
(-57,-47,4,false),
(-57,-46,5,false),
(-57,-45,6,false),
(-57,-44,7,false),
(-57,-43,8,false),
(-57,-42,9,false),
(-57,-2,-1,true),
(-57,1,-1,true),
(-57,42,9,false),
(-57,43,8,false),
(-57,44,7,false),
(-57,45,6,false),
(-57,46,5,false),
(-57,47,4,false),
(-57,48,3,false),
(-57,49,2,true),
(-57,74,2,true),
(-57,75,3,false),
(-57,76,4,false),
(-57,77,5,false),
(-57,78,6,false),
(-57,79,7,false),
(-57,80,8,false),
(-57,81,9,false),
(-57,114,-1,true),
(-57,119,-1,true),
(-56,-110,-1,true),
(-56,-108,-1,true),
(-56,-107,-1,true),
(-56,-104,-1,true),
(-56,-103,-1,true),
(-56,-102,-1,true),
(-56,-101,-1,true),
(-56,-98,-1,true),
(-56,-97,-1,true),
(-56,-95,-1,true),
(-56,-81,9,false),
(-56,-80,8,false),
(-56,-79,7,false),
(-56,-78,6,false),
(-56,-77,5,false),
(-56,-76,4,false),
(-56,-75,3,false),
(-56,-74,2,true),
(-56,-49,2,true),
(-56,-48,3,false),
(-56,-47,4,false),
(-56,-46,5,false),
(-56,-45,6,false),
(-56,-44,7,false),
(-56,-43,8,false),
(-56,-42,9,false),
(-56,-2,-1,true),
(-56,1,-1,true),
(-56,42,9,false),
(-56,43,8,false),
(-56,44,7,false),
(-56,45,6,false),
(-56,46,5,false),
(-56,47,4,false),
(-56,48,3,false),
(-56,49,2,true),
(-56,74,2,true),
(-56,75,3,false),
(-56,76,4,false),
(-56,77,5,false),
(-56,78,6,false),
(-56,79,7,false),
(-56,80,8,false),
(-56,81,9,false),
(-56,114,-1,true),
(-56,116,-1,true),
(-56,117,-1,true),
(-56,118,-1,true),
(-55,-110,-1,true),
(-55,-108,-1,true),
(-55,-107,-1,true),
(-55,-106,-1,true),
(-55,-105,-1,true),
(-55,-104,-1,true),
(-55,-101,-1,true),
(-55,-100,-1,true),
(-55,-99,-1,true),
(-55,-98,-1,true),
(-55,-97,-1,true),
(-55,-95,-1,true),
(-55,-81,9,false),
(-55,-80,8,false),
(-55,-79,7,false),
(-55,-78,6,false),
(-55,-77,5,false),
(-55,-76,4,false),
(-55,-75,3,false),
(-55,-74,2,true),
(-55,-49,2,true),
(-55,-48,3,false),
(-55,-47,4,false),
(-55,-46,5,false),
(-55,-45,6,false),
(-55,-44,7,false),
(-55,-43,8,false),
(-55,-42,9,false),
(-55,-2,-1,true),
(-55,1,-1,true),
(-55,42,9,false),
(-55,43,8,false),
(-55,44,7,false),
(-55,45,6,false),
(-55,46,5,false),
(-55,47,4,false),
(-55,48,3,false),
(-55,49,2,true),
(-55,74,2,true),
(-55,75,3,false),
(-55,76,4,false),
(-55,77,5,false),
(-55,78,6,false),
(-55,79,7,false),
(-55,80,8,false),
(-55,81,9,false),
(-55,114,-1,true),
(-55,116,-1,true),
(-54,-110,-1,true),
(-54,-108,-1,true),
(-54,-103,-1,true),
(-54,-102,-1,true),
(-54,-97,-1,true),
(-54,-95,-1,true),
(-54,-81,9,false),
(-54,-80,8,false),
(-54,-79,7,false),
(-54,-78,6,false),
(-54,-77,5,false),
(-54,-76,4,false),
(-54,-75,3,false),
(-54,-74,2,true),
(-54,-49,2,true),
(-54,-48,3,false),
(-54,-47,4,false),
(-54,-46,5,false),
(-54,-45,6,false),
(-54,-44,7,false),
(-54,-43,8,false),
(-54,-42,9,false),
(-54,-2,-1,true),
(-54,1,-1,true),
(-54,42,9,false),
(-54,43,8,false),
(-54,44,7,false),
(-54,45,6,false),
(-54,46,5,false),
(-54,47,4,false),
(-54,48,3,false),
(-54,49,2,true),
(-54,74,2,true),
(-54,75,3,false),
(-54,76,4,false),
(-54,77,5,false),
(-54,78,6,false),
(-54,79,7,false),
(-54,80,8,false),
(-54,81,9,false),
(-54,114,-1,true),
(-54,116,-1,true),
(-53,-110,-1,true),
(-53,-106,-1,true),
(-53,-105,-1,true),
(-53,-100,-1,true),
(-53,-99,-1,true),
(-53,-95,-1,true),
(-53,-81,9,false),
(-53,-80,8,false),
(-53,-79,7,false),
(-53,-78,6,false),
(-53,-77,5,false),
(-53,-76,4,false),
(-53,-75,3,false),
(-53,-74,2,true),
(-53,-49,2,true),
(-53,-48,3,false),
(-53,-47,4,false),
(-53,-46,5,false),
(-53,-45,6,false),
(-53,-44,7,false),
(-53,-43,8,false),
(-53,-42,9,false),
(-53,-2,-1,true),
(-53,1,-1,true),
(-53,42,9,false),
(-53,43,8,false),
(-53,44,7,false),
(-53,45,6,false),
(-53,46,5,false),
(-53,47,4,false),
(-53,48,3,false),
(-53,49,2,true),
(-53,74,2,true),
(-53,75,3,true),
(-53,76,4,true),
(-53,77,5,true),
(-53,78,6,true),
(-53,79,7,true),
(-53,80,8,true),
(-53,81,9,true),
(-53,82,-1,true),
(-53,83,-1,true),
(-53,84,-1,true),
(-53,85,-1,true),
(-53,86,-1,true),
(-53,87,-1,true),
(-53,88,-1,true),
(-53,89,-1,true),
(-53,90,-1,true),
(-53,91,-1,true),
(-53,92,-1,true),
(-53,93,-1,true),
(-53,94,-1,true),
(-53,95,-1,true),
(-53,96,-1,true),
(-53,97,-1,true),
(-53,98,-1,true),
(-53,99,-1,true),
(-53,100,-1,true),
(-53,101,-1,true),
(-53,102,-1,true),
(-53,103,-1,true),
(-53,104,-1,true),
(-53,105,-1,true),
(-53,106,-1,true),
(-53,107,-1,true),
(-53,108,-1,true),
(-53,109,-1,true),
(-53,110,-1,true),
(-53,111,-1,true),
(-53,112,-1,true),
(-53,113,-1,true),
(-53,114,-1,true),
(-53,116,-1,true),
(-53,117,-1,true),
(-53,118,-1,true),
(-53,119,-1,true),
(-53,120,-1,true),
(-53,121,-1,true),
(-53,122,-1,true),
(-53,123,-1,true),
(-53,124,-1,true),
(-53,127,-1,true),
(-53,128,-1,true),
(-53,129,-1,true),
(-53,130,-1,true),
(-52,-110,-1,true),
(-52,-108,-1,true),
(-52,-107,-1,true),
(-52,-104,-1,true),
(-52,-103,-1,true),
(-52,-102,-1,true),
(-52,-101,-1,true),
(-52,-98,-1,true),
(-52,-97,-1,true),
(-52,-95,-1,true),
(-52,-81,9,false),
(-52,-80,8,false),
(-52,-79,7,false),
(-52,-78,6,false),
(-52,-77,5,false),
(-52,-76,4,false),
(-52,-75,3,false),
(-52,-74,2,true),
(-52,-49,2,true),
(-52,-48,3,true),
(-52,-47,4,true),
(-52,-46,5,true),
(-52,-45,6,true),
(-52,-44,7,true),
(-52,-43,8,true),
(-52,-42,9,true),
(-52,-41,-1,true),
(-52,-40,-1,true),
(-52,-39,-1,true),
(-52,-38,-1,true),
(-52,-37,-1,true),
(-52,-36,-1,true),
(-52,-35,-1,true),
(-52,-34,-1,true),
(-52,-33,-1,true),
(-52,-32,-1,true),
(-52,-31,-1,true),
(-52,-30,-1,true),
(-52,-29,-1,true),
(-52,-28,-1,true),
(-52,-27,-1,true),
(-52,-26,-1,true),
(-52,-25,-1,true),
(-52,-24,-1,true),
(-52,-23,-1,true),
(-52,-22,-1,true),
(-52,-21,-1,true),
(-52,-20,-1,true),
(-52,-19,-1,true),
(-52,-18,-1,true),
(-52,-17,-1,true),
(-52,-16,-1,true),
(-52,-15,-1,true),
(-52,-14,-1,true),
(-52,-13,-1,true),
(-52,-12,-1,true),
(-52,-11,-1,true),
(-52,-10,-1,true),
(-52,-9,-1,true),
(-52,-8,-1,true),
(-52,-7,-1,true),
(-52,-6,-1,true),
(-52,-5,-1,true),
(-52,-4,-1,true),
(-52,-3,-1,true),
(-52,-2,-1,true),
(-52,1,-1,true),
(-52,2,-1,true),
(-52,3,-1,true),
(-52,4,-1,true),
(-52,5,-1,true),
(-52,6,-1,true),
(-52,7,-1,true),
(-52,8,-1,true),
(-52,9,-1,true),
(-52,10,-1,true),
(-52,11,-1,true),
(-52,12,-1,true),
(-52,13,-1,true),
(-52,14,-1,true),
(-52,15,-1,true),
(-52,16,-1,true),
(-52,17,-1,true),
(-52,18,-1,true),
(-52,19,-1,true),
(-52,20,-1,true),
(-52,21,-1,true),
(-52,22,-1,true),
(-52,23,-1,true),
(-52,24,-1,true),
(-52,25,-1,true),
(-52,26,-1,true),
(-52,27,-1,true),
(-52,28,-1,true),
(-52,29,-1,true),
(-52,30,-1,true),
(-52,31,-1,true),
(-52,32,-1,true),
(-52,33,-1,true),
(-52,34,-1,true),
(-52,35,-1,true),
(-52,36,-1,true),
(-52,37,-1,true),
(-52,38,-1,true),
(-52,39,-1,true),
(-52,40,-1,true),
(-52,41,-1,true),
(-52,42,9,true),
(-52,43,8,true),
(-52,44,7,true),
(-52,45,6,true),
(-52,46,5,true),
(-52,47,4,true),
(-52,48,3,true),
(-52,49,2,true),
(-52,125,-1,true),
(-52,126,-1,true),
(-52,131,-1,true),
(-51,-110,-1,true),
(-51,-108,-1,true),
(-51,-107,-1,true),
(-51,-106,-1,true),
(-51,-105,-1,true),
(-51,-104,-1,true),
(-51,-101,-1,true),
(-51,-100,-1,true),
(-51,-99,-1,true),
(-51,-98,-1,true),
(-51,-97,-1,true),
(-51,-95,-1,true),
(-51,-80,9,false),
(-51,-79,8,false),
(-51,-78,7,false),
(-51,-77,6,false),
(-51,-76,5,false),
(-51,-75,4,false),
(-51,-74,3,true),
(-51,74,3,true),
(-51,75,4,true),
(-51,76,5,true),
(-51,77,6,true),
(-51,78,7,true),
(-51,79,8,true),
(-51,80,9,true),
(-51,81,-1,true),
(-51,82,-1,true),
(-51,83,-1,true),
(-51,84,-1,true),
(-51,85,-1,true),
(-51,86,-1,true),
(-51,87,-1,true),
(-51,88,-1,true),
(-51,89,-1,true),
(-51,90,-1,true),
(-51,91,-1,true),
(-51,92,-1,true),
(-51,93,-1,true),
(-51,94,-1,true),
(-51,95,-1,true),
(-51,96,-1,true),
(-51,97,-1,true),
(-51,98,-1,true),
(-51,99,-1,true),
(-51,100,-1,true),
(-51,101,-1,true),
(-51,102,-1,true),
(-51,103,-1,true),
(-51,104,-1,true),
(-51,105,-1,true),
(-51,106,-1,true),
(-51,107,-1,true),
(-51,108,-1,true),
(-51,109,-1,true),
(-51,110,-1,true),
(-51,111,-1,true),
(-51,112,-1,true),
(-51,113,-1,true),
(-51,114,-1,true),
(-51,115,-1,true),
(-51,116,-1,true),
(-51,117,-1,true),
(-51,118,-1,true),
(-51,119,-1,true),
(-51,120,-1,true),
(-51,122,-1,true),
(-51,123,-1,true),
(-51,125,-1,true),
(-51,126,-1,true),
(-51,128,-1,true),
(-51,129,-1,true),
(-51,131,-1,true),
(-50,-110,-1,true),
(-50,-108,-1,true),
(-50,-103,-1,true),
(-50,-102,-1,true),
(-50,-97,-1,true),
(-50,-95,-1,true),
(-50,-79,9,false),
(-50,-78,8,false),
(-50,-77,7,false),
(-50,-76,6,false),
(-50,-75,5,false),
(-50,-74,4,true),
(-50,74,4,true),
(-50,75,5,false),
(-50,76,6,false),
(-50,77,7,false),
(-50,78,8,false),
(-50,79,9,false),
(-50,115,-1,true),
(-50,116,-1,true),
(-50,117,-1,true),
(-50,118,-1,true),
(-50,120,-1,true),
(-50,122,-1,true),
(-50,123,-1,true),
(-50,125,-1,true),
(-50,126,-1,true),
(-50,128,-1,true),
(-50,129,-1,true),
(-50,131,-1,true),
(-49,-110,-1,true),
(-49,-106,-1,true),
(-49,-105,-1,true),
(-49,-100,-1,true),
(-49,-99,-1,true),
(-49,-95,-1,true),
(-49,-78,9,false),
(-49,-77,8,false),
(-49,-76,7,false),
(-49,-75,6,false),
(-49,-74,5,false),
(-49,-73,4,true),
(-49,-72,3,true),
(-49,-71,2,true),
(-49,-68,2,true),
(-49,-67,2,true),
(-49,-66,2,true),
(-49,-65,2,true),
(-49,-64,2,true),
(-49,-63,2,true),
(-49,-62,2,true),
(-49,-61,2,true),
(-49,-59,2,true),
(-49,-58,2,true),
(-49,-57,2,true),
(-49,-56,2,true),
(-49,-55,2,true),
(-49,-54,2,true),
(-49,-53,2,true),
(-49,-52,2,true),
(-49,-49,5,true),
(-49,-48,6,true),
(-49,-47,7,true),
(-49,-46,8,true),
(-49,-45,9,true),
(-49,-44,-1,true),
(-49,-43,-1,true),
(-49,-42,-1,true),
(-49,-41,-1,true),
(-49,-40,-1,true),
(-49,-39,-1,true),
(-49,-38,-1,true),
(-49,-37,-1,true),
(-49,-36,-1,true),
(-49,-35,-1,true),
(-49,-34,-1,true),
(-49,-33,-1,true),
(-49,-32,-1,true),
(-49,-31,-1,true),
(-49,-30,-1,true),
(-49,-29,-1,true),
(-49,-28,-1,true),
(-49,-27,-1,true),
(-49,-26,-1,true),
(-49,-25,-1,true),
(-49,-24,-1,true),
(-49,-23,-1,true),
(-49,-22,-1,true),
(-49,-21,-1,true),
(-49,-20,-1,true),
(-49,-19,-1,true),
(-49,-18,-1,true),
(-49,-17,-1,true),
(-49,-16,-1,true),
(-49,-15,-1,true),
(-49,-14,-1,true),
(-49,-13,-1,true),
(-49,-12,-1,true),
(-49,-11,-1,true),
(-49,-10,-1,true),
(-49,-9,-1,true),
(-49,-8,-1,true),
(-49,-7,-1,true),
(-49,-6,-1,true),
(-49,-5,-1,true),
(-49,-4,-1,true),
(-49,-3,-1,true),
(-49,-2,-1,true),
(-49,1,-1,true),
(-49,2,-1,true),
(-49,3,-1,true),
(-49,4,-1,true),
(-49,5,-1,true),
(-49,6,-1,true),
(-49,7,-1,true),
(-49,8,-1,true),
(-49,9,-1,true),
(-49,10,-1,true),
(-49,11,-1,true),
(-49,12,-1,true),
(-49,13,-1,true),
(-49,14,-1,true),
(-49,15,-1,true),
(-49,16,-1,true),
(-49,17,-1,true),
(-49,18,-1,true),
(-49,19,-1,true),
(-49,20,-1,true),
(-49,21,-1,true),
(-49,22,-1,true),
(-49,23,-1,true),
(-49,24,-1,true),
(-49,25,-1,true),
(-49,26,-1,true),
(-49,27,-1,true),
(-49,28,-1,true),
(-49,29,-1,true),
(-49,30,-1,true),
(-49,31,-1,true),
(-49,32,-1,true),
(-49,33,-1,true),
(-49,34,-1,true),
(-49,35,-1,true),
(-49,36,-1,true),
(-49,37,-1,true),
(-49,38,-1,true),
(-49,39,-1,true),
(-49,40,-1,true),
(-49,41,-1,true),
(-49,42,-1,true),
(-49,43,-1,true),
(-49,45,9,true),
(-49,46,8,true),
(-49,47,7,true),
(-49,48,6,true),
(-49,49,5,true),
(-49,52,2,true),
(-49,53,2,true),
(-49,54,2,true),
(-49,55,2,true),
(-49,56,2,true),
(-49,57,2,true),
(-49,58,2,true),
(-49,59,2,true),
(-49,60,2,true),
(-49,61,2,true),
(-49,62,2,true),
(-49,63,2,true),
(-49,64,2,true),
(-49,65,2,true),
(-49,66,2,true),
(-49,67,2,true),
(-49,68,2,true),
(-49,69,2,true),
(-49,70,2,true),
(-49,71,2,true),
(-49,72,3,true),
(-49,73,4,true),
(-49,74,5,false),
(-49,75,6,false),
(-49,76,7,false),
(-49,77,8,false),
(-49,78,9,false),
(-49,114,-1,true),
(-49,119,-1,true),
(-49,120,-1,true),
(-49,131,-1,true),
(-48,-110,-1,true),
(-48,-108,-1,true),
(-48,-107,-1,true),
(-48,-104,-1,true),
(-48,-103,-1,true),
(-48,-102,-1,true),
(-48,-101,-1,true),
(-48,-98,-1,true),
(-48,-97,-1,true),
(-48,-95,-1,true),
(-48,-82,-1,true),
(-48,-81,-1,true),
(-48,-80,-1,true),
(-48,-79,-1,true),
(-48,-78,-1,true),
(-48,-77,9,false),
(-48,-76,8,false),
(-48,-75,7,false),
(-48,-74,6,false),
(-48,-73,5,true),
(-48,-72,4,true),
(-48,-71,3,true),
(-48,-68,3,true),
(-48,-67,3,true),
(-48,-66,3,true),
(-48,-65,3,false),
(-48,-64,3,false),
(-48,-63,3,true),
(-48,-62,3,true),
(-48,-61,3,true),
(-48,-59,3,true),
(-48,-58,3,true),
(-48,-57,3,true),
(-48,-56,3,true),
(-48,-55,3,true),
(-48,-54,3,true),
(-48,-53,3,false),
(-48,-52,3,true),
(-48,-49,6,true),
(-48,-48,7,false),
(-48,-47,8,false),
(-48,-46,9,false),
(-48,-2,-1,true),
(-48,1,-1,true),
(-48,6,-1,true),
(-48,7,-1,true),
(-48,8,-1,true),
(-48,9,-1,true),
(-48,12,-1,true),
(-48,13,-1,true),
(-48,14,-1,true),
(-48,15,-1,true),
(-48,20,-1,true),
(-48,21,-1,true),
(-48,22,-1,true),
(-48,23,-1,true),
(-48,26,-1,true),
(-48,27,-1,true),
(-48,28,-1,true),
(-48,29,-1,true),
(-48,32,-1,true),
(-48,33,-1,true),
(-48,34,-1,true),
(-48,35,-1,true),
(-48,38,-1,true),
(-48,39,-1,true),
(-48,40,-1,true),
(-48,41,-1,true),
(-48,43,-1,true),
(-48,45,-1,true),
(-48,46,9,false),
(-48,47,8,false),
(-48,48,7,false),
(-48,49,6,true),
(-48,52,3,true),
(-48,53,3,false),
(-48,54,3,false),
(-48,55,3,false),
(-48,56,3,false),
(-48,57,3,false),
(-48,58,3,false),
(-48,59,3,false),
(-48,60,3,false),
(-48,61,3,false),
(-48,62,3,false),
(-48,63,3,false),
(-48,64,3,false),
(-48,65,3,false),
(-48,66,3,false),
(-48,67,3,false),
(-48,68,3,false),
(-48,69,3,false),
(-48,70,3,false),
(-48,71,3,false),
(-48,72,4,false),
(-48,73,5,false),
(-48,74,6,false),
(-48,75,7,false),
(-48,76,8,false),
(-48,77,9,false),
(-48,114,-1,true),
(-48,116,-1,true),
(-48,117,-1,true),
(-48,119,-1,true),
(-48,121,-1,true),
(-48,122,-1,true),
(-48,123,-1,true),
(-48,124,-1,true),
(-48,125,-1,true),
(-48,126,-1,true),
(-48,128,-1,true),
(-48,129,-1,true),
(-48,130,-1,true),
(-47,-110,-1,true),
(-47,-108,-1,true),
(-47,-107,-1,true),
(-47,-106,-1,true),
(-47,-105,-1,true),
(-47,-104,-1,true),
(-47,-101,-1,true),
(-47,-100,-1,true),
(-47,-99,-1,true),
(-47,-98,-1,true),
(-47,-97,-1,true),
(-47,-95,-1,true),
(-47,-83,-1,true),
(-47,-77,-1,true),
(-47,-76,9,false),
(-47,-75,8,false),
(-47,-74,7,true),
(-47,-65,4,true),
(-47,-64,4,true),
(-47,-53,4,true),
(-47,-52,4,true),
(-47,-49,7,true),
(-47,-48,8,false),
(-47,-47,9,false),
(-47,-2,-1,true),
(-47,1,-1,true),
(-47,5,-1,true),
(-47,10,-1,true),
(-47,11,-1,true),
(-47,16,-1,true),
(-47,19,-1,true),
(-47,24,-1,true),
(-47,25,-1,true),
(-47,30,-1,true),
(-47,31,-1,true),
(-47,36,-1,true),
(-47,37,-1,true),
(-47,42,-1,true),
(-47,43,-1,true),
(-47,45,-1,true),
(-47,47,9,false),
(-47,48,8,false),
(-47,49,7,true),
(-47,52,4,true),
(-47,53,4,false),
(-47,54,4,false),
(-47,55,4,false),
(-47,56,4,false),
(-47,57,4,false),
(-47,58,4,false),
(-47,59,4,false),
(-47,60,4,false),
(-47,61,4,false),
(-47,62,4,false),
(-47,63,4,false),
(-47,64,4,false),
(-47,65,4,false),
(-47,66,4,false),
(-47,67,4,false),
(-47,68,4,false),
(-47,69,4,false),
(-47,70,4,false),
(-47,71,4,false),
(-47,72,5,false),
(-47,73,6,false),
(-47,74,7,false),
(-47,75,8,false),
(-47,76,9,false),
(-47,114,-1,true),
(-47,116,-1,true),
(-47,117,-1,true),
(-47,119,-1,true),
(-47,121,-1,true),
(-47,122,-1,true),
(-47,123,-1,true),
(-47,124,-1,true),
(-47,125,-1,true),
(-47,126,-1,true),
(-47,128,-1,true),
(-47,129,-1,true),
(-47,130,-1,true),
(-46,-110,-1,true),
(-46,-108,-1,true),
(-46,-103,-1,true),
(-46,-102,-1,true),
(-46,-97,-1,true),
(-46,-95,-1,true),
(-46,-83,-1,true),
(-46,-81,-1,true),
(-46,-80,-1,true),
(-46,-79,-1,true),
(-46,-77,-1,true),
(-46,-75,9,false),
(-46,-74,8,true),
(-46,-72,6,true),
(-46,-71,5,true),
(-46,-70,5,true),
(-46,-69,5,true),
(-46,-68,5,true),
(-46,-67,5,true),
(-46,-65,5,true),
(-46,-64,5,true),
(-46,-62,5,true),
(-46,-61,5,true),
(-46,-59,5,true),
(-46,-58,5,true),
(-46,-56,5,true),
(-46,-55,5,true),
(-46,-53,5,true),
(-46,-52,5,true),
(-46,-49,8,true),
(-46,-48,9,false),
(-46,-2,-1,true),
(-46,1,-1,true),
(-46,5,-1,true),
(-46,7,-1,true),
(-46,8,-1,true),
(-46,10,-1,true),
(-46,11,-1,true),
(-46,13,-1,true),
(-46,14,-1,true),
(-46,16,-1,true),
(-46,19,-1,true),
(-46,21,-1,true),
(-46,22,-1,true),
(-46,24,-1,true),
(-46,25,-1,true),
(-46,27,-1,true),
(-46,28,-1,true),
(-46,30,-1,true),
(-46,31,-1,true),
(-46,33,-1,true),
(-46,34,-1,true),
(-46,36,-1,true),
(-46,37,-1,true),
(-46,39,-1,true),
(-46,40,-1,true),
(-46,42,-1,true),
(-46,43,-1,true),
(-46,45,-1,true),
(-46,48,9,false),
(-46,49,8,true),
(-46,52,5,true),
(-46,53,5,false),
(-46,54,5,false),
(-46,55,5,false),
(-46,56,5,false),
(-46,57,5,false),
(-46,58,5,false),
(-46,59,5,false),
(-46,60,5,false),
(-46,61,5,false),
(-46,62,5,false),
(-46,63,5,false),
(-46,64,5,false),
(-46,65,5,false),
(-46,66,5,false),
(-46,67,5,false),
(-46,68,5,false),
(-46,69,5,false),
(-46,70,5,false),
(-46,71,5,false),
(-46,72,6,false),
(-46,73,7,false),
(-46,74,8,false),
(-46,75,9,false),
(-46,114,-1,true),
(-46,119,-1,true),
(-46,120,-1,true),
(-46,131,-1,true),
(-45,-110,-1,true),
(-45,-106,-1,true),
(-45,-105,-1,true),
(-45,-100,-1,true),
(-45,-99,-1,true),
(-45,-95,-1,true),
(-45,-83,-1,true),
(-45,-81,-1,true),
(-45,-79,-1,true),
(-45,-77,-1,true),
(-45,-74,9,true),
(-45,-72,7,true),
(-45,-71,6,false),
(-45,-70,6,false),
(-45,-69,6,false),
(-45,-68,6,false),
(-45,-67,6,true),
(-45,-65,6,true),
(-45,-64,6,true),
(-45,-62,6,true),
(-45,-61,6,true),
(-45,-59,6,true),
(-45,-58,6,true),
(-45,-56,6,true),
(-45,-55,6,true),
(-45,-53,6,true),
(-45,-52,6,true),
(-45,-49,9,true),
(-45,-2,-1,true),
(-45,1,-1,true),
(-45,5,-1,true),
(-45,7,-1,true),
(-45,8,-1,true),
(-45,10,-1,true),
(-45,11,-1,true),
(-45,13,-1,true),
(-45,14,-1,true),
(-45,16,-1,true),
(-45,19,-1,true),
(-45,21,-1,true),
(-45,22,-1,true),
(-45,24,-1,true),
(-45,25,-1,true),
(-45,27,-1,true),
(-45,28,-1,true),
(-45,30,-1,true),
(-45,31,-1,true),
(-45,33,-1,true),
(-45,34,-1,true),
(-45,36,-1,true),
(-45,37,-1,true),
(-45,39,-1,true),
(-45,40,-1,true),
(-45,42,-1,true),
(-45,43,-1,true),
(-45,45,-1,true),
(-45,46,-1,true),
(-45,47,-1,true);

INSERT INTO shop.land_proximity (x, y, distance_to_plaza, adjacent_to_road) VALUES
(-45,48,-1,true),
(-45,49,9,true),
(-45,52,6,true),
(-45,53,6,false),
(-45,54,6,false),
(-45,55,6,false),
(-45,56,6,false),
(-45,57,6,false),
(-45,58,6,false),
(-45,59,6,false),
(-45,60,6,false),
(-45,61,6,false),
(-45,62,6,false),
(-45,63,6,false),
(-45,64,6,false),
(-45,65,6,false),
(-45,66,6,false),
(-45,67,6,false),
(-45,68,6,false),
(-45,69,6,false),
(-45,70,6,false),
(-45,71,6,false),
(-45,72,7,false),
(-45,73,8,false),
(-45,74,9,false),
(-45,115,-1,true),
(-45,116,-1,true),
(-45,117,-1,true),
(-45,118,-1,true),
(-45,120,-1,true),
(-45,122,-1,true),
(-45,123,-1,true),
(-45,125,-1,true),
(-45,126,-1,true),
(-45,128,-1,true),
(-45,129,-1,true),
(-45,131,-1,true),
(-44,-110,-1,true),
(-44,-108,-1,true),
(-44,-107,-1,true),
(-44,-104,-1,true),
(-44,-103,-1,true),
(-44,-102,-1,true),
(-44,-101,-1,true),
(-44,-98,-1,true),
(-44,-97,-1,true),
(-44,-95,-1,true),
(-44,-83,-1,true),
(-44,-81,-1,true),
(-44,-80,-1,true),
(-44,-79,-1,true),
(-44,-77,-1,true),
(-44,-74,-1,true),
(-44,-72,8,true),
(-44,-71,7,false),
(-44,-70,7,false),
(-44,-69,7,false),
(-44,-68,7,false),
(-44,-67,7,true),
(-44,-65,7,true),
(-44,-64,7,true),
(-44,-59,7,true),
(-44,-58,7,true),
(-44,-56,7,true),
(-44,-55,7,true),
(-44,-53,7,true),
(-44,-52,7,true),
(-44,-49,-1,true),
(-44,-2,-1,true),
(-44,1,-1,true),
(-44,5,-1,true),
(-44,16,-1,true),
(-44,19,-1,true),
(-44,30,-1,true),
(-44,31,-1,true),
(-44,42,-1,true),
(-44,43,-1,true),
(-44,52,7,true),
(-44,53,7,false),
(-44,54,7,false),
(-44,55,7,false),
(-44,56,7,false),
(-44,57,7,false),
(-44,58,7,false),
(-44,59,7,false),
(-44,60,7,false),
(-44,61,7,false),
(-44,62,7,false),
(-44,63,7,false),
(-44,64,7,false),
(-44,65,7,false),
(-44,66,7,false),
(-44,67,7,false),
(-44,68,7,false),
(-44,69,7,false),
(-44,70,7,false),
(-44,71,7,false),
(-44,72,8,false),
(-44,73,9,false),
(-44,115,-1,true),
(-44,116,-1,true),
(-44,117,-1,true),
(-44,118,-1,true),
(-44,119,-1,true),
(-44,120,-1,true),
(-44,122,-1,true),
(-44,123,-1,true),
(-44,125,-1,true),
(-44,126,-1,true),
(-44,128,-1,true),
(-44,129,-1,true),
(-44,131,-1,true),
(-43,-110,-1,true),
(-43,-108,-1,true),
(-43,-97,-1,true),
(-43,-95,-1,true),
(-43,-83,-1,true),
(-43,-77,-1,true),
(-43,-74,-1,true),
(-43,-72,9,true),
(-43,-71,8,false),
(-43,-70,8,false),
(-43,-69,8,false),
(-43,-68,8,false),
(-43,-67,8,true),
(-43,-65,8,true),
(-43,-64,8,false),
(-43,-63,8,true),
(-43,-62,8,true),
(-43,-61,8,true),
(-43,-59,8,true),
(-43,-58,8,true),
(-43,-56,8,true),
(-43,-55,8,true),
(-43,-53,8,true),
(-43,-52,8,true),
(-43,-49,-1,true),
(-43,-2,-1,true),
(-43,1,-1,true),
(-43,6,-1,true),
(-43,7,-1,true),
(-43,8,-1,true),
(-43,10,-1,true),
(-43,11,-1,true),
(-43,13,-1,true),
(-43,14,-1,true),
(-43,15,-1,true),
(-43,20,-1,true),
(-43,21,-1,true),
(-43,22,-1,true),
(-43,24,-1,true),
(-43,25,-1,true),
(-43,26,-1,true),
(-43,27,-1,true),
(-43,28,-1,true),
(-43,29,-1,true),
(-43,32,-1,true),
(-43,33,-1,true),
(-43,34,-1,true),
(-43,36,-1,true),
(-43,37,-1,true),
(-43,39,-1,true),
(-43,40,-1,true),
(-43,41,-1,true),
(-43,44,-1,true),
(-43,45,-1,true),
(-43,46,-1,true),
(-43,47,-1,true),
(-43,48,-1,true),
(-43,49,-1,true),
(-43,52,8,true),
(-43,53,8,false),
(-43,54,8,false),
(-43,55,8,false),
(-43,56,8,false),
(-43,57,8,false),
(-43,58,8,false),
(-43,59,8,false),
(-43,60,8,false),
(-43,61,8,false),
(-43,62,8,false),
(-43,63,8,false),
(-43,64,8,false),
(-43,65,8,false),
(-43,66,8,false),
(-43,67,8,false),
(-43,68,8,false),
(-43,69,8,false),
(-43,70,8,false),
(-43,71,8,false),
(-43,72,9,false),
(-43,114,-1,true),
(-43,125,-1,true),
(-43,126,-1,true),
(-43,131,-1,true),
(-42,-110,-1,true),
(-42,-108,-1,true),
(-42,-97,-1,true),
(-42,-95,-1,true),
(-42,-82,-1,true),
(-42,-81,-1,true),
(-42,-80,-1,true),
(-42,-79,-1,true),
(-42,-78,-1,true),
(-42,-74,-1,true),
(-42,-72,-1,true),
(-42,-71,9,false),
(-42,-70,9,false),
(-42,-69,9,false),
(-42,-68,9,false),
(-42,-67,9,true),
(-42,-65,9,true),
(-42,-64,9,false),
(-42,-63,9,false),
(-42,-62,9,true),
(-42,-61,9,true),
(-42,-59,9,true),
(-42,-58,9,true),
(-42,-56,9,true),
(-42,-55,9,true),
(-42,-53,9,true),
(-42,-52,9,true),
(-42,-49,-1,true),
(-42,-2,-1,true),
(-42,1,-1,true),
(-42,6,-1,true),
(-42,7,-1,true),
(-42,8,-1,true),
(-42,10,-1,true),
(-42,11,-1,true),
(-42,13,-1,true),
(-42,14,-1,true),
(-42,15,-1,true),
(-42,20,-1,true),
(-42,21,-1,true),
(-42,22,-1,true),
(-42,24,-1,true),
(-42,25,-1,true),
(-42,26,-1,true),
(-42,27,-1,true),
(-42,28,-1,true),
(-42,29,-1,true),
(-42,32,-1,true),
(-42,33,-1,true),
(-42,34,-1,true),
(-42,36,-1,true),
(-42,37,-1,true),
(-42,39,-1,true),
(-42,40,-1,true),
(-42,41,-1,true),
(-42,44,-1,true),
(-42,45,-1,true),
(-42,46,-1,true),
(-42,47,-1,true),
(-42,49,-1,true),
(-42,52,9,true),
(-42,53,9,false),
(-42,54,9,false),
(-42,55,9,false),
(-42,56,9,false),
(-42,57,9,false),
(-42,58,9,false),
(-42,59,9,false),
(-42,60,9,false),
(-42,61,9,false),
(-42,62,9,false),
(-42,63,9,false),
(-42,64,9,false),
(-42,65,9,false),
(-42,66,9,false),
(-42,67,9,false),
(-42,68,9,false),
(-42,69,9,false),
(-42,70,9,false),
(-42,71,9,false),
(-42,114,-1,true),
(-42,116,-1,true),
(-42,117,-1,true),
(-42,119,-1,true),
(-42,120,-1,true),
(-42,121,-1,true),
(-42,122,-1,true),
(-42,123,-1,true),
(-42,124,-1,true),
(-42,127,-1,true),
(-42,128,-1,true),
(-42,129,-1,true),
(-42,130,-1,true),
(-41,-110,-1,true),
(-41,-108,-1,true),
(-41,-107,-1,true),
(-41,-106,-1,true),
(-41,-105,-1,true),
(-41,-104,-1,true),
(-41,-101,-1,true),
(-41,-100,-1,true),
(-41,-99,-1,true),
(-41,-98,-1,true),
(-41,-97,-1,true),
(-41,-95,-1,true),
(-41,-93,-1,true),
(-41,-92,-1,true),
(-41,-91,-1,true),
(-41,-90,-1,true),
(-41,-86,-1,true),
(-41,-85,-1,true),
(-41,-84,-1,true),
(-41,-83,-1,true),
(-41,-82,-1,true),
(-41,-81,-1,true),
(-41,-80,-1,true),
(-41,-79,-1,true),
(-41,-78,-1,true),
(-41,-74,-1,true),
(-41,-72,-1,true),
(-41,-67,-1,true),
(-41,-65,-1,true),
(-41,-63,-1,true),
(-41,-59,-1,true),
(-41,-58,-1,true),
(-41,-56,-1,true),
(-41,-55,-1,true),
(-41,-53,-1,true),
(-41,-52,-1,true),
(-41,-49,-1,true),
(-41,-2,-1,true),
(-41,1,-1,true),
(-41,5,-1,true),
(-41,10,-1,true),
(-41,11,-1,true),
(-41,16,-1,true),
(-41,19,-1,true),
(-41,30,-1,true),
(-41,31,-1,true),
(-41,42,-1,true),
(-41,43,-1,true),
(-41,48,-1,true),
(-41,49,-1,true),
(-41,52,-1,true),
(-41,114,-1,true),
(-41,116,-1,true),
(-41,117,-1,true),
(-41,119,-1,true),
(-40,-110,-1,true),
(-40,-108,-1,true),
(-40,-103,-1,true),
(-40,-102,-1,true),
(-40,-97,-1,true),
(-40,-95,-1,true),
(-40,-94,-1,true),
(-40,-89,-1,true),
(-40,-87,-1,true),
(-40,-77,-1,true),
(-40,-74,-1,true),
(-40,-72,-1,true),
(-40,-71,-1,true),
(-40,-70,-1,true),
(-40,-69,-1,true),
(-40,-68,-1,true),
(-40,-67,-1,true),
(-40,-65,-1,true),
(-40,-63,-1,true),
(-40,-61,-1,true),
(-40,-59,-1,true),
(-40,-58,-1,true),
(-40,-56,-1,true),
(-40,-55,-1,true),
(-40,-53,-1,true),
(-40,-52,-1,true),
(-40,-49,-1,true),
(-40,-2,-1,true),
(-40,1,-1,true),
(-40,5,-1,true),
(-40,7,-1,true),
(-40,8,-1,true),
(-40,10,-1,true),
(-40,11,-1,true),
(-40,13,-1,true),
(-40,14,-1,true),
(-40,16,-1,true),
(-40,19,-1,true),
(-40,21,-1,true),
(-40,22,-1,true),
(-40,24,-1,true),
(-40,25,-1,true),
(-40,27,-1,true),
(-40,28,-1,true),
(-40,30,-1,true),
(-40,31,-1,true),
(-40,33,-1,true),
(-40,34,-1,true),
(-40,35,-1,true),
(-40,36,-1,true),
(-40,37,-1,true),
(-40,38,-1,true),
(-40,39,-1,true),
(-40,40,-1,true),
(-40,42,-1,true),
(-40,43,-1,true),
(-40,45,-1,true),
(-40,46,-1,true),
(-40,48,-1,true),
(-40,49,-1,true),
(-40,52,-1,true),
(-40,114,-1,true),
(-40,119,-1,true),
(-39,-110,-1,true),
(-39,-106,-1,true),
(-39,-105,-1,true),
(-39,-100,-1,true),
(-39,-99,-1,true),
(-39,-95,-1,true),
(-39,-94,-1,true),
(-39,-92,-1,true),
(-39,-91,-1,true),
(-39,-89,-1,true),
(-39,-87,-1,true),
(-39,-85,-1,true),
(-39,-84,-1,true),
(-39,-83,-1,true),
(-39,-82,-1,true),
(-39,-81,-1,true),
(-39,-80,-1,true),
(-39,-79,-1,true),
(-39,-77,-1,true),
(-39,-74,-1,true),
(-39,-65,-1,true),
(-39,-63,-1,true),
(-39,-59,-1,true),
(-39,-58,-1,true),
(-39,-53,-1,true),
(-39,-52,-1,true),
(-39,-49,-1,true),
(-39,-2,-1,true),
(-39,1,-1,true),
(-39,5,-1,true),
(-39,7,-1,true),
(-39,8,-1,true),
(-39,10,-1,true),
(-39,11,-1,true),
(-39,13,-1,true),
(-39,14,-1,true),
(-39,16,-1,true),
(-39,19,-1,true),
(-39,21,-1,true),
(-39,22,-1,true),
(-39,24,-1,true),
(-39,25,-1,true),
(-39,27,-1,true),
(-39,28,-1,true),
(-39,30,-1,true),
(-39,31,-1,true),
(-39,33,-1,true),
(-39,40,-1,true),
(-39,42,-1,true),
(-39,43,-1,true),
(-39,45,-1,true),
(-39,46,-1,true),
(-39,48,-1,true),
(-39,49,-1,true),
(-39,52,-1,true),
(-39,114,-1,true),
(-39,116,-1,true),
(-39,117,-1,true),
(-39,118,-1,true),
(-38,-110,-1,true),
(-38,-108,-1,true),
(-38,-107,-1,true),
(-38,-104,-1,true),
(-38,-103,-1,true),
(-38,-102,-1,true),
(-38,-101,-1,true),
(-38,-98,-1,true),
(-38,-97,-1,true),
(-38,-95,-1,true),
(-38,-94,-1,true),
(-38,-92,-1,true),
(-38,-91,-1,true),
(-38,-89,-1,true),
(-38,-87,-1,true),
(-38,-85,-1,true),
(-38,-79,-1,true),
(-38,-77,-1,true),
(-38,-73,-1,true),
(-38,-71,-1,true),
(-38,-70,-1,true),
(-38,-69,-1,true),
(-38,-68,-1,true),
(-38,-66,-1,true),
(-38,-62,-1,true),
(-38,-61,-1,true),
(-38,-59,-1,true),
(-38,-57,-1,true),
(-38,-56,-1,true),
(-38,-55,-1,true),
(-38,-54,-1,true),
(-38,-52,-1,true),
(-38,-49,-1,true),
(-38,-2,-1,true),
(-38,1,-1,true),
(-38,5,-1,true),
(-38,10,-1,true),
(-38,11,-1,true),
(-38,16,-1,true),
(-38,19,-1,true),
(-38,24,-1,true),
(-38,25,-1,true),
(-38,30,-1,true),
(-38,31,-1,true),
(-38,33,-1,true),
(-38,40,-1,true),
(-38,48,-1,true),
(-38,49,-1,true),
(-38,52,-1,true),
(-38,93,-1,true),
(-38,94,-1,true),
(-38,95,-1,true),
(-38,96,-1,true),
(-38,97,-1,true),
(-38,98,-1,true),
(-38,99,-1,true),
(-38,100,-1,true),
(-38,101,-1,true),
(-38,102,-1,true),
(-38,103,-1,true),
(-38,104,-1,true),
(-38,105,-1,true),
(-38,106,-1,true),
(-38,107,-1,true),
(-38,108,-1,true),
(-38,109,-1,true),
(-38,110,-1,true),
(-38,111,-1,true),
(-38,112,-1,true),
(-38,113,-1,true),
(-38,114,-1,true),
(-38,116,-1,true),
(-38,117,-1,true),
(-38,118,-1,true),
(-38,119,-1,true),
(-38,120,-1,true),
(-38,121,-1,true),
(-38,122,-1,true),
(-38,123,-1,true),
(-38,124,-1,true),
(-38,125,-1,true),
(-38,126,-1,true),
(-38,127,-1,true),
(-38,128,-1,true),
(-38,129,-1,true),
(-38,130,-1,true),
(-38,131,-1,true),
(-38,132,-1,true),
(-38,133,-1,true),
(-38,134,-1,true),
(-38,135,-1,true),
(-38,136,-1,true),
(-38,137,-1,true),
(-38,138,-1,true),
(-38,139,-1,true),
(-37,-110,-1,true),
(-37,-108,-1,true),
(-37,-107,-1,true),
(-37,-106,-1,true),
(-37,-105,-1,true),
(-37,-104,-1,true),
(-37,-101,-1,true),
(-37,-100,-1,true),
(-37,-99,-1,true),
(-37,-98,-1,true),
(-37,-97,-1,true),
(-37,-95,-1,true),
(-37,-94,-1,true),
(-37,-92,-1,true),
(-37,-91,-1,true),
(-37,-89,-1,true),
(-37,-87,-1,true),
(-37,-85,-1,true),
(-37,-79,-1,true),
(-37,-77,-1,true),
(-37,-73,-1,true),
(-37,-71,-1,true),
(-37,-68,-1,true),
(-37,-66,-1,true),
(-37,-65,-1,true),
(-37,-64,-1,true),
(-37,-63,-1,true),
(-37,-62,-1,true),
(-37,-61,-1,true),
(-37,-59,-1,true),
(-37,-58,-1,true),
(-37,-57,-1,true),
(-37,-56,-1,true),
(-37,-55,-1,true),
(-37,-54,-1,true),
(-37,-52,-1,true),
(-37,-49,-1,true),
(-37,-2,-1,true),
(-37,1,-1,true),
(-37,5,-1,true),
(-37,7,-1,true),
(-37,8,-1,true),
(-37,9,-1,true),
(-37,12,-1,true),
(-37,13,-1,true),
(-37,14,-1,true),
(-37,16,-1,true),
(-37,20,-1,true),
(-37,21,-1,true),
(-37,22,-1,true),
(-37,23,-1,true),
(-37,26,-1,true),
(-37,27,-1,true),
(-37,28,-1,true),
(-37,30,-1,true),
(-37,31,-1,true),
(-37,33,-1,true),
(-37,40,-1,true),
(-37,42,-1,true),
(-37,43,-1,true),
(-37,45,-1,true),
(-37,46,-1,true),
(-37,47,-1,true),
(-37,49,-1,true),
(-37,52,-1,true),
(-37,92,-1,true),
(-37,140,-1,true),
(-36,-110,-1,true),
(-36,-108,-1,true),
(-36,-103,-1,true),
(-36,-102,-1,true),
(-36,-97,-1,true),
(-36,-95,-1,true),
(-36,-94,-1,true),
(-36,-92,-1,true),
(-36,-91,-1,true),
(-36,-89,-1,true),
(-36,-87,-1,true),
(-36,-85,-1,true),
(-36,-79,-1,true),
(-36,-77,-1,true),
(-36,-73,-1,true),
(-36,-71,-1,true),
(-36,-68,-1,true),
(-36,-53,-1,true),
(-36,-52,-1,true),
(-36,-49,-1,true),
(-36,-2,-1,true),
(-36,1,-1,true),
(-36,3,-1,true),
(-36,4,-1,true),
(-36,5,-1,true),
(-36,7,-1,true),
(-36,9,-1,true),
(-36,10,-1,true),
(-36,11,-1,true),
(-36,12,-1,true),
(-36,14,-1,true),
(-36,16,-1,true),
(-36,20,-1,true),
(-36,21,-1,true),
(-36,22,-1,true),
(-36,23,-1,true),
(-36,26,-1,true),
(-36,27,-1,true),
(-36,28,-1,true),
(-36,30,-1,true),
(-36,31,-1,true),
(-36,33,-1,true),
(-36,40,-1,true),
(-36,42,-1,true),
(-36,43,-1,true),
(-36,45,-1,true),
(-36,46,-1,true),
(-36,47,-1,true),
(-36,49,-1,true),
(-36,52,-1,true),
(-36,92,-1,true),
(-36,140,-1,true),
(-35,-110,-1,true),
(-35,-106,-1,true),
(-35,-105,-1,true),
(-35,-100,-1,true),
(-35,-99,-1,true),
(-35,-95,-1,true),
(-35,-94,-1,true),
(-35,-92,-1,true),
(-35,-91,-1,true),
(-35,-89,-1,true),
(-35,-87,-1,true),
(-35,-85,-1,true),
(-35,-79,-1,true),
(-35,-77,-1,true),
(-35,-73,-1,true),
(-35,-71,-1,true),
(-35,-68,-1,true),
(-35,-66,-1,true),
(-35,-65,-1,true),
(-35,-64,-1,true),
(-35,-63,-1,true),
(-35,-62,-1,true),
(-35,-61,-1,true),
(-35,-60,-1,true),
(-35,-59,-1,true),
(-35,-58,-1,true),
(-35,-57,-1,true),
(-35,-56,-1,true),
(-35,-55,-1,true),
(-35,-53,-1,true),
(-35,-52,-1,true),
(-35,-49,-1,true),
(-35,-2,-1,true),
(-35,1,-1,true),
(-35,2,-1,true),
(-35,7,-1,true),
(-35,8,-1,true),
(-35,13,-1,true),
(-35,14,-1,true),
(-35,16,-1,true),
(-35,19,-1,true),
(-35,24,-1,true),
(-35,25,-1,true),
(-35,30,-1,true),
(-35,31,-1,true),
(-35,33,-1,true),
(-35,40,-1,true),
(-35,48,-1,true),
(-35,49,-1,true),
(-35,52,-1,true),
(-35,92,-1,true),
(-35,95,-1,true),
(-35,96,-1,true),
(-35,97,-1,true),
(-35,98,-1,true),
(-35,99,-1,true),
(-35,100,-1,true),
(-35,101,-1,true),
(-35,102,-1,true),
(-35,103,-1,true),
(-35,104,-1,true),
(-35,105,-1,true),
(-35,106,-1,true),
(-35,107,-1,true),
(-35,108,-1,true),
(-35,109,-1,true),
(-35,110,-1,true),
(-35,111,-1,true),
(-35,112,-1,true),
(-35,113,-1,true),
(-35,114,-1,true),
(-35,115,-1,true),
(-35,116,-1,true),
(-35,117,-1,true),
(-35,118,-1,true),
(-35,119,-1,true),
(-35,120,-1,true),
(-35,121,-1,true),
(-35,122,-1,true),
(-35,123,-1,true),
(-35,124,-1,true),
(-35,125,-1,true),
(-35,126,-1,true),
(-35,127,-1,true),
(-35,128,-1,true),
(-35,129,-1,true),
(-35,130,-1,true),
(-35,131,-1,true),
(-35,132,-1,true),
(-35,133,-1,true),
(-35,134,-1,true),
(-35,135,-1,true),
(-35,136,-1,true),
(-35,137,-1,true),
(-35,140,-1,true),
(-34,-110,-1,true),
(-34,-108,-1,true),
(-34,-107,-1,true),
(-34,-104,-1,true),
(-34,-103,-1,true),
(-34,-102,-1,true),
(-34,-101,-1,true),
(-34,-98,-1,true),
(-34,-97,-1,true),
(-34,-95,-1,true),
(-34,-94,-1,true),
(-34,-92,-1,true),
(-34,-91,-1,true),
(-34,-89,-1,true),
(-34,-87,-1,true),
(-34,-85,-1,true),
(-34,-79,-1,true),
(-34,-77,-1,true),
(-34,-73,-1,true),
(-34,-71,-1,true),
(-34,-68,-1,true),
(-34,-66,-1,true),
(-34,-55,-1,true),
(-34,-53,-1,true),
(-34,-52,-1,true),
(-34,-49,-1,true),
(-34,-2,-1,true),
(-34,1,-1,true),
(-34,2,-1,true),
(-34,4,-1,true),
(-34,5,-1,true),
(-34,7,-1,true),
(-34,8,-1,true),
(-34,10,-1,true),
(-34,11,-1,true),
(-34,13,-1,true),
(-34,14,-1,true),
(-34,16,-1,true),
(-34,19,-1,true),
(-34,21,-1,true),
(-34,22,-1,true),
(-34,24,-1,true),
(-34,25,-1,true),
(-34,27,-1,true),
(-34,28,-1,true),
(-34,30,-1,true),
(-34,31,-1,true),
(-34,33,-1,true),
(-34,40,-1,true),
(-34,42,-1,true),
(-34,43,-1,true),
(-34,45,-1,true),
(-34,46,-1,true),
(-34,48,-1,true),
(-34,49,-1,true),
(-34,52,-1,true),
(-34,92,-1,true),
(-34,95,-1,true),
(-34,137,-1,true),
(-34,140,-1,true),
(-33,-110,-1,true),
(-33,-108,-1,true),
(-33,-107,-1,true),
(-33,-106,-1,true),
(-33,-105,-1,true),
(-33,-104,-1,true),
(-33,-101,-1,true),
(-33,-100,-1,true),
(-33,-99,-1,true),
(-33,-98,-1,true),
(-33,-97,-1,true),
(-33,-95,-1,true),
(-33,-94,-1,true),
(-33,-92,-1,true),
(-33,-91,-1,true),
(-33,-89,-1,true),
(-33,-87,-1,true),
(-33,-85,-1,true),
(-33,-84,-1,true),
(-33,-83,-1,true),
(-33,-82,-1,true),
(-33,-81,-1,true),
(-33,-80,-1,true),
(-33,-79,-1,true),
(-33,-77,-1,true),
(-33,-74,-1,true),
(-33,-73,-1,true),
(-33,-71,-1,true),
(-33,-70,-1,true),
(-33,-68,-1,true),
(-33,-66,-1,true),
(-33,-55,-1,true),
(-33,-53,-1,true),
(-33,-52,-1,true),
(-33,-49,-1,true),
(-33,-2,-1,true),
(-33,1,-1,true),
(-33,2,-1,true),
(-33,4,-1,true),
(-33,5,-1,true),
(-33,7,-1,true),
(-33,8,-1,true),
(-33,10,-1,true),
(-33,11,-1,true),
(-33,13,-1,true),
(-33,14,-1,true),
(-33,16,-1,true),
(-33,17,-1,true),
(-33,18,-1,true),
(-33,19,-1,true),
(-33,21,-1,true),
(-33,22,-1,true),
(-33,24,-1,true),
(-33,25,-1,true),
(-33,27,-1,true),
(-33,28,-1,true),
(-33,30,-1,true),
(-33,31,-1,true),
(-33,33,-1,true),
(-33,34,-1,true),
(-33,35,-1,true),
(-33,36,-1,true),
(-33,37,-1,true),
(-33,38,-1,true),
(-33,39,-1,true),
(-33,40,-1,true),
(-33,42,-1,true),
(-33,43,-1,true),
(-33,45,-1,true),
(-33,46,-1,true),
(-33,48,-1,true),
(-33,49,-1,true),
(-33,52,-1,true),
(-33,92,-1,true),
(-33,95,-1,true),
(-33,137,-1,true),
(-33,140,-1,true),
(-32,-110,-1,true),
(-32,-108,-1,true),
(-32,-103,-1,true),
(-32,-102,-1,true),
(-32,-97,-1,true),
(-32,-95,-1,true),
(-32,-94,-1,true),
(-32,-89,-1,true),
(-32,-87,-1,true),
(-32,-77,-1,true),
(-32,-75,-1,true),
(-32,-69,-1,true),
(-32,-68,-1,true),
(-32,-66,-1,true),
(-32,-55,-1,true),
(-32,-53,-1,true),
(-32,-52,-1,true),
(-32,-49,-1,true),
(-32,-2,-1,true),
(-32,7,-1,true),
(-32,8,-1,true),
(-32,13,-1,true),
(-32,14,-1,true),
(-32,24,-1,true),
(-32,25,-1,true),
(-32,42,-1,true),
(-32,43,-1,true),
(-32,48,-1,true),
(-32,49,-1,true),
(-32,52,-1,true),
(-32,92,-1,true),
(-32,95,-1,true),
(-32,137,-1,true),
(-32,140,-1,true),
(-31,-110,-1,true),
(-31,-106,-1,true),
(-31,-105,-1,true),
(-31,-100,-1,true),
(-31,-99,-1,true),
(-31,-95,-1,true),
(-31,-93,-1,true),
(-31,-92,-1,true),
(-31,-91,-1,true),
(-31,-90,-1,true),
(-31,-86,-1,true),
(-31,-85,-1,true),
(-31,-84,-1,true),
(-31,-83,-1,true),
(-31,-82,-1,true),
(-31,-81,-1,true),
(-31,-80,-1,true),
(-31,-79,-1,true),
(-31,-78,-1,true),
(-31,-75,-1,true),
(-31,-73,-1,true),
(-31,-72,-1,true),
(-31,-71,-1,true),
(-31,-69,-1,true),
(-31,-68,-1,true),
(-31,-66,-1,true),
(-31,-55,-1,true),
(-31,-53,-1,true),
(-31,-52,-1,true),
(-31,-49,-1,true),
(-31,-2,-1,true),
(-31,1,-1,true),
(-31,2,-1,true),
(-31,3,-1,true),
(-31,4,-1,true),
(-31,5,-1,true),
(-31,6,-1,true),
(-31,9,-1,true),
(-31,10,-1,true),
(-31,11,-1,true),
(-31,13,-1,true),
(-31,15,-1,true),
(-31,16,-1,true),
(-31,17,-1,true),
(-31,19,-1,true),
(-31,20,-1,true),
(-31,21,-1,true),
(-31,22,-1,true),
(-31,23,-1,true),
(-31,26,-1,true),
(-31,27,-1,true),
(-31,28,-1,true),
(-31,30,-1,true),
(-31,31,-1,true),
(-31,33,-1,true);

INSERT INTO shop.land_proximity (x, y, distance_to_plaza, adjacent_to_road) VALUES
(-31,34,-1,true),
(-31,35,-1,true),
(-31,36,-1,true),
(-31,37,-1,true),
(-31,38,-1,true),
(-31,39,-1,true),
(-31,40,-1,true),
(-31,41,-1,true),
(-31,44,-1,true),
(-31,45,-1,true),
(-31,46,-1,true),
(-31,47,-1,true),
(-31,49,-1,true),
(-31,52,-1,true),
(-31,92,-1,true),
(-31,95,-1,true),
(-31,137,-1,true),
(-31,140,-1,true),
(-30,-110,-1,true),
(-30,-108,-1,true),
(-30,-107,-1,true),
(-30,-104,-1,true),
(-30,-103,-1,true),
(-30,-102,-1,true),
(-30,-101,-1,true),
(-30,-98,-1,true),
(-30,-97,-1,true),
(-30,-95,-1,true),
(-30,-93,-1,true),
(-30,-92,-1,true),
(-30,-91,-1,true),
(-30,-90,-1,true),
(-30,-89,-1,true),
(-30,-88,-1,true),
(-30,-87,-1,true),
(-30,-86,-1,true),
(-30,-85,-1,true),
(-30,-84,-1,true),
(-30,-83,-1,true),
(-30,-82,-1,true),
(-30,-81,-1,true),
(-30,-80,-1,true),
(-30,-79,-1,true),
(-30,-78,-1,true),
(-30,-75,-1,true),
(-30,-73,-1,true),
(-30,-71,-1,true),
(-30,-69,-1,true),
(-30,-68,-1,true),
(-30,-66,-1,true),
(-30,-55,-1,true),
(-30,-53,-1,true),
(-30,-52,-1,true),
(-30,-49,-1,true),
(-30,-2,-1,true),
(-30,1,-1,true),
(-30,3,-1,true),
(-30,4,-1,true),
(-30,5,-1,true),
(-30,6,-1,true),
(-30,9,-1,true),
(-30,10,-1,true),
(-30,11,-1,true),
(-30,13,-1,true),
(-30,15,-1,true),
(-30,16,-1,true),
(-30,17,-1,true),
(-30,19,-1,true),
(-30,21,-1,true),
(-30,22,-1,true),
(-30,23,-1,true),
(-30,24,-1,true),
(-30,25,-1,true),
(-30,26,-1,true),
(-30,27,-1,true),
(-30,28,-1,true),
(-30,30,-1,true),
(-30,31,-1,true),
(-30,33,-1,true),
(-30,34,-1,true),
(-30,35,-1,true),
(-30,36,-1,true),
(-30,37,-1,true),
(-30,38,-1,true),
(-30,39,-1,true),
(-30,40,-1,true),
(-30,41,-1,true),
(-30,44,-1,true),
(-30,45,-1,true),
(-30,46,-1,true),
(-30,47,-1,true),
(-30,49,-1,true),
(-30,52,-1,true),
(-30,92,-1,true),
(-30,95,-1,true),
(-30,137,-1,true),
(-30,140,-1,true),
(-29,-110,-1,true),
(-29,-108,-1,true),
(-29,-107,-1,true),
(-29,-106,-1,true),
(-29,-105,-1,true),
(-29,-104,-1,true),
(-29,-101,-1,true),
(-29,-100,-1,true),
(-29,-99,-1,true),
(-29,-98,-1,true),
(-29,-97,-1,true),
(-29,-95,-1,true),
(-29,-94,-1,true),
(-29,-77,-1,true),
(-29,-75,-1,true),
(-29,-73,-1,true),
(-29,-72,-1,true),
(-29,-71,-1,true),
(-29,-69,-1,true),
(-29,-68,-1,true),
(-29,-66,-1,true),
(-29,-55,-1,true),
(-29,-53,-1,true),
(-29,-52,-1,true),
(-29,-49,-1,true),
(-29,-2,-1,true),
(-29,1,-1,true),
(-29,2,-1,true),
(-29,7,-1,true),
(-29,8,-1,true),
(-29,13,-1,true),
(-29,14,-1,true),
(-29,19,-1,true),
(-29,20,-1,true),
(-29,42,-1,true),
(-29,43,-1,true),
(-29,48,-1,true),
(-29,49,-1,true),
(-29,52,-1,true),
(-29,92,-1,true),
(-29,95,-1,true),
(-29,137,-1,true),
(-29,140,-1,true),
(-28,-141,-1,true),
(-28,-124,-1,true),
(-28,-110,-1,true),
(-28,-108,-1,true),
(-28,-103,-1,true),
(-28,-102,-1,true),
(-28,-97,-1,true),
(-28,-95,-1,true),
(-28,-94,-1,true),
(-28,-92,-1,true),
(-28,-91,-1,true),
(-28,-90,-1,true),
(-28,-89,-1,true),
(-28,-88,-1,true),
(-28,-87,-1,true),
(-28,-86,-1,true),
(-28,-85,-1,true),
(-28,-84,-1,true),
(-28,-83,-1,true),
(-28,-82,-1,true),
(-28,-81,-1,true),
(-28,-80,-1,true),
(-28,-79,-1,true),
(-28,-77,-1,true),
(-28,-75,-1,true),
(-28,-69,-1,true),
(-28,-68,-1,true),
(-28,-66,-1,true),
(-28,-55,-1,true),
(-28,-53,-1,true),
(-28,-52,-1,true),
(-28,-49,-1,true),
(-28,-2,-1,true),
(-28,1,-1,true),
(-28,2,-1,true),
(-28,4,-1,true),
(-28,5,-1,true),
(-28,7,-1,true),
(-28,8,-1,true),
(-28,10,-1,true),
(-28,11,-1,true),
(-28,13,-1,true),
(-28,14,-1,true),
(-28,16,-1,true),
(-28,17,-1,true),
(-28,19,-1,true),
(-28,20,-1,true),
(-28,22,-1,true),
(-28,23,-1,true),
(-28,24,-1,true),
(-28,25,-1,true),
(-28,26,-1,true),
(-28,27,-1,true),
(-28,28,-1,true),
(-28,30,-1,true),
(-28,31,-1,true),
(-28,33,-1,true),
(-28,34,-1,true),
(-28,36,-1,true),
(-28,37,-1,true),
(-28,39,-1,true),
(-28,40,-1,true),
(-28,42,-1,true),
(-28,43,-1,true),
(-28,45,-1,true),
(-28,46,-1,true),
(-28,48,-1,true),
(-28,49,-1,true),
(-28,52,-1,true),
(-28,92,-1,true),
(-28,95,-1,true),
(-28,137,-1,true),
(-28,140,-1,true),
(-27,-142,-1,true),
(-27,-140,-1,true),
(-27,-125,-1,true),
(-27,-123,-1,true),
(-27,-110,-1,true),
(-27,-106,-1,true),
(-27,-105,-1,true),
(-27,-100,-1,true),
(-27,-99,-1,true),
(-27,-95,-1,true),
(-27,-94,-1,true),
(-27,-92,-1,true),
(-27,-79,-1,true),
(-27,-77,-1,true),
(-27,-74,-1,true),
(-27,-73,-1,true),
(-27,-71,-1,true),
(-27,-70,-1,true),
(-27,-68,-1,true),
(-27,-66,-1,true),
(-27,-55,-1,true),
(-27,-53,-1,true),
(-27,-52,-1,true),
(-27,-49,-1,true),
(-27,-2,-1,true),
(-27,1,-1,true),
(-27,2,-1,true),
(-27,4,-1,true),
(-27,5,-1,true),
(-27,7,-1,true),
(-27,8,-1,true),
(-27,10,-1,true),
(-27,11,-1,true),
(-27,13,-1,true),
(-27,14,-1,true),
(-27,16,-1,true),
(-27,17,-1,true),
(-27,19,-1,true),
(-27,20,-1,true),
(-27,22,-1,true),
(-27,28,-1,true),
(-27,30,-1,true),
(-27,31,-1,true),
(-27,33,-1,true),
(-27,34,-1,true),
(-27,36,-1,true),
(-27,37,-1,true),
(-27,39,-1,true),
(-27,40,-1,true),
(-27,42,-1,true),
(-27,43,-1,true),
(-27,45,-1,true),
(-27,46,-1,true),
(-27,48,-1,true),
(-27,49,-1,true),
(-27,52,-1,true),
(-27,92,-1,true),
(-27,95,-1,true),
(-27,137,-1,true),
(-27,140,-1,true),
(-26,-142,-1,true),
(-26,-140,-1,true),
(-26,-125,-1,true),
(-26,-123,-1,true),
(-26,-110,-1,true),
(-26,-108,-1,true),
(-26,-107,-1,true),
(-26,-104,-1,true),
(-26,-103,-1,true),
(-26,-102,-1,true),
(-26,-101,-1,true),
(-26,-98,-1,true),
(-26,-97,-1,true),
(-26,-95,-1,true),
(-26,-94,-1,true),
(-26,-92,-1,true),
(-26,-79,-1,true),
(-26,-77,-1,true),
(-26,-74,-1,true),
(-26,-73,-1,true),
(-26,-71,-1,true),
(-26,-70,-1,true),
(-26,-68,-1,true),
(-26,-66,-1,true),
(-26,-55,-1,true),
(-26,-53,-1,true),
(-26,-52,-1,true),
(-26,-49,-1,true),
(-26,-2,-1,true),
(-26,13,-1,true),
(-26,14,-1,true),
(-26,19,-1,true),
(-26,20,-1,true),
(-26,22,-1,true),
(-26,28,-1,true),
(-26,30,-1,true),
(-26,31,-1,true),
(-26,36,-1,true),
(-26,37,-1,true),
(-26,42,-1,true),
(-26,43,-1,true),
(-26,48,-1,true),
(-26,49,-1,true),
(-26,52,-1,true),
(-26,92,-1,true),
(-26,95,-1,true),
(-26,137,-1,true),
(-26,140,-1,true),
(-25,-142,-1,true),
(-25,-140,-1,true),
(-25,-125,-1,true),
(-25,-123,-1,true),
(-25,-110,-1,true),
(-25,-108,-1,true),
(-25,-107,-1,true),
(-25,-106,-1,true),
(-25,-105,-1,true),
(-25,-104,-1,true),
(-25,-101,-1,true),
(-25,-100,-1,true),
(-25,-99,-1,true),
(-25,-98,-1,true),
(-25,-97,-1,true),
(-25,-95,-1,true),
(-25,-94,-1,true),
(-25,-92,-1,true),
(-25,-79,-1,true),
(-25,-77,-1,true),
(-25,-75,-1,true),
(-25,-69,-1,true),
(-25,-68,-1,true),
(-25,-66,-1,true),
(-25,-55,-1,true),
(-25,-53,-1,true),
(-25,-52,-1,true),
(-25,-49,-1,true),
(-25,-2,-1,true),
(-25,1,-1,true),
(-25,2,-1,true),
(-25,3,-1,true),
(-25,4,-1,true),
(-25,5,-1,true),
(-25,6,-1,true),
(-25,7,-1,true),
(-25,8,-1,true),
(-25,9,-1,true),
(-25,10,-1,true),
(-25,11,-1,true),
(-25,12,-1,true),
(-25,15,-1,true),
(-25,16,-1,true),
(-25,17,-1,true),
(-25,19,-1,true),
(-25,20,-1,true),
(-25,22,-1,true),
(-25,28,-1,true),
(-25,30,-1,true),
(-25,32,-1,true),
(-25,33,-1,true),
(-25,34,-1,true),
(-25,35,-1,true),
(-25,38,-1,true),
(-25,39,-1,true),
(-25,40,-1,true),
(-25,42,-1,true),
(-25,43,-1,true),
(-25,45,-1,true),
(-25,46,-1,true),
(-25,47,-1,true),
(-25,49,-1,true),
(-25,52,-1,true),
(-25,92,-1,true),
(-25,95,-1,true),
(-25,137,-1,true),
(-25,140,-1,true),
(-24,-142,-1,true),
(-24,-140,-1,true),
(-24,-133,9,false),
(-24,-132,9,false),
(-24,-125,-1,true),
(-24,-123,-1,true),
(-24,-110,-1,true),
(-24,-108,-1,true),
(-24,-103,-1,true),
(-24,-102,-1,true),
(-24,-97,-1,true),
(-24,-95,-1,true),
(-24,-94,-1,true),
(-24,-92,-1,true),
(-24,-79,-1,true),
(-24,-77,-1,true),
(-24,-75,-1,true),
(-24,-73,-1,true),
(-24,-72,-1,true),
(-24,-71,-1,true),
(-24,-69,-1,true),
(-24,-68,-1,true),
(-24,-66,-1,true),
(-24,-55,-1,true),
(-24,-53,-1,true),
(-24,-52,-1,true),
(-24,-49,-1,true),
(-24,-2,-1,true),
(-24,1,-1,true),
(-24,3,-1,true),
(-24,4,-1,true),
(-24,5,-1,true),
(-24,6,-1,true),
(-24,9,-1,true),
(-24,10,-1,true),
(-24,11,-1,true),
(-24,12,-1,true),
(-24,13,-1,true),
(-24,14,-1,true),
(-24,15,-1,true),
(-24,16,-1,true),
(-24,17,-1,true),
(-24,19,-1,true),
(-24,20,-1,true),
(-24,22,-1,true),
(-24,28,-1,true),
(-24,30,-1,true),
(-24,32,-1,true),
(-24,33,-1,true),
(-24,34,-1,true),
(-24,35,-1,true),
(-24,38,-1,true),
(-24,39,-1,true),
(-24,40,-1,true),
(-24,42,-1,true),
(-24,43,-1,true),
(-24,45,-1,true),
(-24,46,-1,true),
(-24,47,-1,true),
(-24,49,-1,true),
(-24,52,-1,true),
(-24,92,-1,true),
(-24,95,-1,true),
(-24,137,-1,true),
(-24,140,-1,true),
(-23,-142,-1,true),
(-23,-140,-1,true),
(-23,-134,9,false),
(-23,-133,8,false),
(-23,-132,8,false),
(-23,-131,9,false),
(-23,-125,-1,true),
(-23,-123,-1,true),
(-23,-110,-1,true),
(-23,-106,-1,true),
(-23,-105,-1,true),
(-23,-100,-1,true),
(-23,-99,-1,true),
(-23,-95,-1,true),
(-23,-94,-1,true),
(-23,-92,-1,true),
(-23,-79,-1,true),
(-23,-77,-1,true),
(-23,-75,-1,true),
(-23,-73,-1,true),
(-23,-71,-1,true),
(-23,-69,-1,true),
(-23,-68,-1,true),
(-23,-66,-1,true),
(-23,-55,-1,true),
(-23,-53,-1,true),
(-23,-52,-1,true),
(-23,-49,-1,true),
(-23,-2,-1,true),
(-23,1,-1,true),
(-23,2,-1,true),
(-23,7,-1,true),
(-23,8,-1,true),
(-23,19,-1,true),
(-23,20,-1,true),
(-23,22,-1,true),
(-23,28,-1,true),
(-23,30,-1,true),
(-23,31,-1,true),
(-23,36,-1,true),
(-23,37,-1,true),
(-23,48,-1,true),
(-23,49,-1,true),
(-23,52,-1,true),
(-23,92,-1,true),
(-23,95,-1,true),
(-23,137,-1,true),
(-23,140,-1,true),
(-22,-144,-1,true),
(-22,-143,-1,true),
(-22,-142,-1,true),
(-22,-140,-1,true),
(-22,-139,-1,true),
(-22,-138,-1,true),
(-22,-137,-1,true),
(-22,-136,-1,true),
(-22,-135,9,true),
(-22,-134,8,true),
(-22,-133,7,true),
(-22,-132,7,true),
(-22,-131,8,true),
(-22,-130,9,true),
(-22,-129,-1,true),
(-22,-128,-1,true),
(-22,-127,-1,true),
(-22,-126,-1,true),
(-22,-125,-1,true),
(-22,-123,-1,true),
(-22,-122,-1,true),
(-22,-121,-1,true),
(-22,-110,-1,true),
(-22,-108,-1,true),
(-22,-107,-1,true),
(-22,-104,-1,true),
(-22,-103,-1,true),
(-22,-102,-1,true),
(-22,-101,-1,true),
(-22,-98,-1,true),
(-22,-97,-1,true),
(-22,-95,-1,true),
(-22,-94,-1,true),
(-22,-92,-1,true),
(-22,-79,-1,true),
(-22,-77,-1,true),
(-22,-75,-1,true),
(-22,-73,-1,true),
(-22,-72,-1,true),
(-22,-71,-1,true),
(-22,-69,-1,true),
(-22,-68,-1,true),
(-22,-66,-1,true),
(-22,-65,-1,true),
(-22,-64,-1,true),
(-22,-63,-1,true),
(-22,-62,-1,true),
(-22,-61,-1,true),
(-22,-60,-1,true),
(-22,-59,-1,true),
(-22,-58,-1,true),
(-22,-57,-1,true),
(-22,-56,-1,true),
(-22,-55,-1,true),
(-22,-53,-1,true),
(-22,-52,-1,true),
(-22,-49,-1,true),
(-22,-2,-1,true),
(-22,1,-1,true),
(-22,2,-1,true),
(-22,4,-1,true),
(-22,5,-1,true),
(-22,7,-1,true),
(-22,8,-1,true),
(-22,10,-1,true),
(-22,11,-1,true),
(-22,13,-1,true),
(-22,14,-1,true),
(-22,15,-1,true),
(-22,17,-1,true),
(-22,18,-1,true),
(-22,20,-1,true),
(-22,22,-1,true),
(-22,23,-1,true),
(-22,24,-1,true),
(-22,25,-1,true),
(-22,26,-1,true),
(-22,27,-1,true),
(-22,28,-1,true),
(-22,30,-1,true),
(-22,31,-1,true),
(-22,33,-1,true),
(-22,34,-1,true),
(-22,36,-1,true),
(-22,37,-1,true),
(-22,39,-1,true),
(-22,40,-1,true),
(-22,42,-1,true),
(-22,43,-1,true),
(-22,45,-1,true),
(-22,46,-1,true),
(-22,48,-1,true),
(-22,49,-1,true),
(-22,52,-1,true),
(-22,92,-1,true),
(-22,95,-1,true),
(-22,137,-1,true),
(-22,140,-1,true),
(-21,-145,-1,true),
(-21,-120,-1,true),
(-21,-110,-1,true),
(-21,-108,-1,true),
(-21,-107,-1,true),
(-21,-106,-1,true),
(-21,-105,-1,true),
(-21,-104,-1,true),
(-21,-101,-1,true),
(-21,-100,-1,true),
(-21,-99,-1,true),
(-21,-98,-1,true),
(-21,-97,-1,true),
(-21,-95,-1,true),
(-21,-94,-1,true),
(-21,-92,-1,true),
(-21,-79,-1,true),
(-21,-77,-1,true),
(-21,-75,-1,true),
(-21,-69,-1,true),
(-21,-68,-1,true),
(-21,-53,-1,true),
(-21,-52,-1,true),
(-21,-49,-1,true),
(-21,-2,-1,true),
(-21,1,-1,true),
(-21,2,-1,true),
(-21,4,-1,true),
(-21,5,-1,true),
(-21,7,-1,true),
(-21,8,-1,true),
(-21,10,-1,true),
(-21,11,-1,true),
(-21,13,-1,true),
(-21,14,-1,true),
(-21,15,-1,true),
(-21,17,-1,true),
(-21,18,-1,true),
(-21,19,-1,true),
(-21,30,-1,true),
(-21,31,-1,true),
(-21,33,-1,true),
(-21,34,-1,true),
(-21,36,-1,true),
(-21,37,-1,true),
(-21,39,-1,true),
(-21,40,-1,true),
(-21,42,-1,true),
(-21,43,-1,true),
(-21,45,-1,true),
(-21,46,-1,true),
(-21,48,-1,true),
(-21,49,-1,true),
(-21,52,-1,true),
(-21,92,-1,true),
(-21,95,-1,true),
(-21,137,-1,true),
(-21,140,-1,true),
(-20,-145,-1,true),
(-20,-143,-1,true),
(-20,-142,-1,true),
(-20,-141,-1,true),
(-20,-140,-1,true),
(-20,-139,-1,true),
(-20,-138,-1,true),
(-20,-137,9,true),
(-20,-136,8,true),
(-20,-135,7,true),
(-20,-133,5,true),
(-20,-132,5,true),
(-20,-130,7,true),
(-20,-129,8,true),
(-20,-128,9,true),
(-20,-127,-1,true),
(-20,-126,-1,true),
(-20,-125,-1,true),
(-20,-124,-1,true),
(-20,-123,-1,true),
(-20,-122,-1,true),
(-20,-120,-1,true),
(-20,-110,-1,true),
(-20,-108,-1,true),
(-20,-103,-1,true),
(-20,-102,-1,true),
(-20,-97,-1,true),
(-20,-95,-1,true),
(-20,-94,-1,true),
(-20,-92,-1,true),
(-20,-79,-1,true),
(-20,-77,-1,true),
(-20,-74,-1,true),
(-20,-73,-1,true),
(-20,-71,-1,true),
(-20,-70,-1,true),
(-20,-67,-1,true),
(-20,-66,-1,true),
(-20,-65,-1,true),
(-20,-64,-1,true),
(-20,-63,-1,true),
(-20,-62,-1,true),
(-20,-59,-1,true),
(-20,-58,-1,true),
(-20,-57,-1,true),
(-20,-56,-1,true),
(-20,-55,-1,true),
(-20,-54,-1,true),
(-20,-52,-1,true),
(-20,-49,-1,true),
(-20,-2,-1,true),
(-20,1,-1,true),
(-20,2,-1,true),
(-20,13,-1,true),
(-20,22,-1,true),
(-20,23,-1,true),
(-20,24,-1,true),
(-20,25,-1,true),
(-20,26,-1,true),
(-20,27,-1,true),
(-20,28,-1,true),
(-20,29,-1,true),
(-20,31,-1,true),
(-20,36,-1,true),
(-20,37,-1,true),
(-20,42,-1,true),
(-20,43,-1,true),
(-20,48,-1,true),
(-20,49,-1,true),
(-20,52,-1,true),
(-20,92,-1,true),
(-20,95,-1,true),
(-20,137,-1,true),
(-20,140,-1,true),
(-19,-145,-1,true),
(-19,-143,-1,true),
(-19,-142,-1,true),
(-19,-141,-1,true),
(-19,-140,-1,true),
(-19,-139,-1,true),
(-19,-138,9,true),
(-19,-137,8,true),
(-19,-136,7,true),
(-19,-135,6,true),
(-19,-133,4,true),
(-19,-132,4,true),
(-19,-130,6,true),
(-19,-129,7,true),
(-19,-128,8,true),
(-19,-127,9,true),
(-19,-126,-1,true),
(-19,-125,-1,true),
(-19,-124,-1,true),
(-19,-123,-1,true),
(-19,-122,-1,true),
(-19,-120,-1,true),
(-19,-110,-1,true),
(-19,-106,-1,true),
(-19,-105,-1,true),
(-19,-100,-1,true),
(-19,-99,-1,true),
(-19,-95,-1,true),
(-19,-94,-1,true),
(-19,-92,-1,true),
(-19,-91,9,false),
(-19,-90,9,false),
(-19,-89,9,false),
(-19,-88,9,false),
(-19,-87,9,false),
(-19,-86,9,false),
(-19,-85,9,false),
(-19,-84,9,false),
(-19,-83,9,false),
(-19,-82,9,false),
(-19,-81,9,false),
(-19,-80,9,false),
(-19,-79,9,true),
(-19,-77,9,true),
(-19,-76,9,false),
(-19,-75,9,false),
(-19,-74,9,true),
(-19,-73,9,true),
(-19,-71,-1,true),
(-19,-70,-1,true),
(-19,-67,-1,true),
(-19,-66,-1,true),
(-19,-65,-1,true),
(-19,-64,-1,true),
(-19,-63,-1,true),
(-19,-62,-1,true),
(-19,-59,-1,true),
(-19,-58,-1,true),
(-19,-57,-1,true),
(-19,-56,-1,true),
(-19,-55,-1,true),
(-19,-54,-1,true),
(-19,-52,-1,true),
(-19,-49,-1,true),
(-19,-9,9,false),
(-19,-8,9,false),
(-19,-7,9,false),
(-19,-6,9,false),
(-19,-5,9,false),
(-19,-4,9,false),
(-19,-3,9,false),
(-19,-2,9,true),
(-19,1,9,true),
(-19,2,9,false),
(-19,3,9,true),
(-19,4,9,true),
(-19,5,9,true),
(-19,7,9,true),
(-19,8,9,true),
(-19,9,9,true),
(-19,10,-1,true),
(-19,11,-1,true),
(-19,12,-1,true),
(-19,14,-1,true),
(-19,15,-1,true),
(-19,17,-1,true),
(-19,18,-1,true),
(-19,19,-1,true),
(-19,21,-1,true),
(-19,23,-1,true),
(-19,24,-1,true),
(-19,25,-1,true),
(-19,26,-1,true),
(-19,27,-1,true),
(-19,28,-1,true),
(-19,29,-1,true),
(-19,30,-1,true),
(-19,31,-1,true),
(-19,33,-1,true),
(-19,34,-1,true),
(-19,35,-1,true),
(-19,38,-1,true),
(-19,39,-1,true),
(-19,40,-1,true),
(-19,41,-1,true),
(-19,44,-1,true),
(-19,45,-1,true),
(-19,46,-1,true),
(-19,47,-1,true),
(-19,49,-1,true),
(-19,52,-1,true),
(-19,73,9,false),
(-19,74,9,false),
(-19,75,9,false),
(-19,76,9,false),
(-19,77,9,false),
(-19,78,9,false),
(-19,79,9,false),
(-19,80,9,false),
(-19,81,9,false),
(-19,82,9,false),
(-19,83,9,false),
(-19,84,9,false),
(-19,85,9,false),
(-19,86,9,false),
(-19,87,9,false),
(-19,88,9,false),
(-19,89,9,false),
(-19,90,9,false),
(-19,91,9,false),
(-19,92,9,true),
(-19,95,-1,true),
(-19,137,-1,true),
(-19,140,-1,true),
(-18,-145,-1,true),
(-18,-120,-1,true),
(-18,-110,-1,true),
(-18,-108,-1,true),
(-18,-107,-1,true),
(-18,-104,-1,true),
(-18,-103,-1,true),
(-18,-102,-1,true),
(-18,-101,-1,true),
(-18,-98,-1,true),
(-18,-97,-1,true),
(-18,-95,-1,true),
(-18,-94,-1,true),
(-18,-92,9,true),
(-18,-91,8,false),
(-18,-90,8,false),
(-18,-89,8,false),
(-18,-88,8,false),
(-18,-87,8,false),
(-18,-86,8,false),
(-18,-85,8,false),
(-18,-84,8,false),
(-18,-83,8,false),
(-18,-82,8,false),
(-18,-81,8,false),
(-18,-80,8,false),
(-18,-79,8,true),
(-18,-77,8,true),
(-18,-76,8,false),
(-18,-75,8,true),
(-18,-69,-1,true),
(-18,-68,-1,true),
(-18,-53,-1,true),
(-18,-52,-1,true),
(-18,-49,-1,true),
(-18,-10,9,false),
(-18,-9,8,false),
(-18,-8,8,false),
(-18,-7,8,false),
(-18,-6,8,false),
(-18,-5,8,false),
(-18,-4,8,false),
(-18,-3,8,false),
(-18,-2,8,true),
(-18,1,8,true),
(-18,2,8,false),
(-18,3,8,true),
(-18,4,8,true),
(-18,5,8,true),
(-18,7,8,true),
(-18,8,8,false),
(-18,9,8,true),
(-18,10,9,true),
(-18,11,-1,true),
(-18,12,-1,true),
(-18,14,-1,true),
(-18,15,-1,true),
(-18,17,-1,true),
(-18,19,-1,true),
(-18,21,-1,true),
(-18,22,-1,true),
(-18,33,-1,true),
(-18,49,-1,true),
(-18,52,-1,true),
(-18,72,9,false),
(-18,73,8,false),
(-18,74,8,false),
(-18,75,8,false),
(-18,76,8,false),
(-18,77,8,false),
(-18,78,8,false),
(-18,79,8,false),
(-18,80,8,false),
(-18,81,8,false),
(-18,82,8,false),
(-18,83,8,false),
(-18,84,8,false),
(-18,85,8,false),
(-18,86,8,false),
(-18,87,8,false),
(-18,88,8,false),
(-18,89,8,false),
(-18,90,8,false),
(-18,91,8,false),
(-18,92,8,true),
(-18,95,-1,true),
(-18,137,-1,true),
(-18,140,-1,true),
(-17,-145,-1,true),
(-17,-143,-1,true),
(-17,-142,-1,true),
(-17,-140,9,true),
(-17,-139,8,true),
(-17,-138,7,true),
(-17,-137,6,true),
(-17,-136,5,true),
(-17,-135,4,true),
(-17,-134,3,true),
(-17,-133,2,true),
(-17,-132,2,true),
(-17,-131,3,true),
(-17,-130,4,true),
(-17,-129,5,true),
(-17,-128,6,true),
(-17,-127,7,true),
(-17,-126,8,true),
(-17,-125,9,true),
(-17,-123,-1,true),
(-17,-122,-1,true),
(-17,-120,-1,true),
(-17,-110,-1,true),
(-17,-108,-1,true),
(-17,-107,-1,true),
(-17,-106,-1,true),
(-17,-105,-1,true),
(-17,-104,-1,true),
(-17,-101,-1,true),
(-17,-100,-1,true),
(-17,-99,-1,true),
(-17,-98,-1,true),
(-17,-97,-1,true),
(-17,-95,-1,true),
(-17,-94,-1,true),
(-17,-92,8,true),
(-17,-91,7,false),
(-17,-90,7,false),
(-17,-89,7,false),
(-17,-88,7,false),
(-17,-87,7,false),
(-17,-86,7,false),
(-17,-85,7,false),
(-17,-84,7,false),
(-17,-83,7,false),
(-17,-82,7,false),
(-17,-81,7,false);

INSERT INTO shop.land_proximity (x, y, distance_to_plaza, adjacent_to_road) VALUES
(-17,-80,7,false),
(-17,-79,7,true),
(-17,-77,7,true),
(-17,-76,7,false),
(-17,-75,7,true),
(-17,-73,7,true),
(-17,-72,7,true),
(-17,-71,8,true),
(-17,-69,-1,true),
(-17,-68,-1,true),
(-17,-66,-1,true),
(-17,-65,-1,true),
(-17,-64,-1,true),
(-17,-63,-1,true),
(-17,-62,-1,true),
(-17,-61,-1,true),
(-17,-60,-1,true),
(-17,-59,-1,true),
(-17,-58,-1,true),
(-17,-57,-1,true),
(-17,-56,-1,true),
(-17,-55,-1,true),
(-17,-53,-1,true),
(-17,-52,-1,true),
(-17,-49,-1,true),
(-17,-11,9,false),
(-17,-10,8,false),
(-17,-9,7,false),
(-17,-8,7,false),
(-17,-7,7,false),
(-17,-6,7,false),
(-17,-5,7,false),
(-17,-4,7,false),
(-17,-3,7,false),
(-17,-2,7,true),
(-17,1,7,true),
(-17,2,7,true),
(-17,7,7,true),
(-17,8,7,true),
(-17,13,-1,true),
(-17,17,-1,true),
(-17,18,-1,true),
(-17,19,-1,true),
(-17,21,-1,true),
(-17,22,-1,true),
(-17,24,-1,true),
(-17,25,-1,true),
(-17,27,-1,true),
(-17,28,-1,true),
(-17,30,-1,true),
(-17,31,-1,true),
(-17,33,-1,true),
(-17,49,-1,true),
(-17,52,-1,true),
(-17,71,9,false),
(-17,72,8,false),
(-17,73,7,false),
(-17,74,7,false),
(-17,75,7,false),
(-17,76,7,false),
(-17,77,7,false),
(-17,78,7,false),
(-17,79,7,false),
(-17,80,7,false),
(-17,81,7,false),
(-17,82,7,false),
(-17,83,7,false),
(-17,84,7,false),
(-17,85,7,false),
(-17,86,7,false),
(-17,87,7,false),
(-17,88,7,false),
(-17,89,7,false),
(-17,90,7,false),
(-17,91,7,false),
(-17,92,7,true),
(-17,95,-1,true),
(-17,137,-1,true),
(-17,140,-1,true),
(-16,-145,-1,true),
(-16,-143,-1,true),
(-16,-142,-1,true),
(-16,-140,8,true),
(-16,-139,7,false),
(-16,-138,6,true),
(-16,-137,5,true),
(-16,-136,4,true),
(-16,-135,3,true),
(-16,-134,2,true),
(-16,-133,1,true),
(-16,-132,1,true),
(-16,-131,2,true),
(-16,-130,3,true),
(-16,-129,4,true),
(-16,-128,5,true),
(-16,-127,6,true),
(-16,-126,7,false),
(-16,-125,8,true),
(-16,-123,-1,true),
(-16,-122,-1,true),
(-16,-120,-1,true),
(-16,-110,-1,true),
(-16,-108,-1,true),
(-16,-103,-1,true),
(-16,-102,-1,true),
(-16,-97,-1,true),
(-16,-95,-1,true),
(-16,-94,9,true),
(-16,-92,7,true),
(-16,-91,6,false),
(-16,-90,6,false),
(-16,-89,6,false),
(-16,-88,6,false),
(-16,-87,6,false),
(-16,-86,6,false),
(-16,-85,6,false),
(-16,-84,6,false),
(-16,-83,6,false),
(-16,-82,6,false),
(-16,-81,6,false),
(-16,-80,6,false),
(-16,-79,6,true),
(-16,-77,6,true),
(-16,-76,6,false),
(-16,-75,6,true),
(-16,-73,6,true),
(-16,-72,6,false),
(-16,-71,7,true),
(-16,-69,9,true),
(-16,-68,-1,true),
(-16,-66,-1,true),
(-16,-55,-1,true),
(-16,-53,-1,true),
(-16,-52,-1,true),
(-16,-49,-1,true),
(-16,-12,9,false),
(-16,-11,8,false),
(-16,-10,7,false),
(-16,-9,6,false),
(-16,-8,6,false),
(-16,-7,6,false),
(-16,-6,6,false),
(-16,-5,6,false),
(-16,-4,6,false),
(-16,-3,6,false),
(-16,-2,6,true),
(-16,1,6,true),
(-16,2,6,true),
(-16,4,6,true),
(-16,5,6,true),
(-16,7,6,true),
(-16,8,6,true),
(-16,10,7,true),
(-16,11,8,true),
(-16,13,-1,true),
(-16,15,-1,true),
(-16,16,-1,true),
(-16,24,-1,true),
(-16,25,-1,true),
(-16,27,-1,true),
(-16,28,-1,true),
(-16,30,-1,true),
(-16,31,-1,true),
(-16,33,-1,true),
(-16,34,-1,true),
(-16,35,-1,true),
(-16,36,-1,true),
(-16,37,-1,true),
(-16,38,-1,true),
(-16,39,-1,true),
(-16,40,-1,true),
(-16,41,-1,true),
(-16,44,-1,true),
(-16,45,-1,true),
(-16,46,-1,true),
(-16,47,-1,true),
(-16,49,-1,true),
(-16,52,-1,true),
(-16,70,9,false),
(-16,71,8,false),
(-16,72,7,false),
(-16,73,6,false),
(-16,74,6,false),
(-16,75,6,false),
(-16,76,6,false),
(-16,77,6,false),
(-16,78,6,false),
(-16,79,6,false),
(-16,80,6,false),
(-16,81,6,false),
(-16,82,6,false),
(-16,83,6,false),
(-16,84,6,false),
(-16,85,6,false),
(-16,86,6,false),
(-16,87,6,false),
(-16,88,6,false),
(-16,89,6,false),
(-16,90,6,false),
(-16,91,6,false),
(-16,92,6,true),
(-16,95,9,true),
(-16,137,-1,true),
(-16,140,-1,true),
(-15,-145,-1,true),
(-15,-143,-1,true),
(-15,-142,9,true),
(-15,-140,7,true),
(-15,-139,6,true),
(-15,-126,6,true),
(-15,-125,7,true),
(-15,-123,9,true),
(-15,-122,-1,true),
(-15,-120,-1,true),
(-15,-110,-1,true),
(-15,-106,-1,true),
(-15,-105,-1,true),
(-15,-100,-1,true),
(-15,-99,-1,true),
(-15,-95,9,true),
(-15,-94,8,true),
(-15,-92,6,true),
(-15,-91,5,true),
(-15,-90,5,true),
(-15,-89,5,true),
(-15,-88,5,true),
(-15,-87,5,true),
(-15,-86,5,true),
(-15,-85,5,true),
(-15,-84,5,true),
(-15,-83,5,true),
(-15,-82,5,true),
(-15,-81,5,true),
(-15,-80,5,true),
(-15,-79,5,true),
(-15,-77,5,true),
(-15,-76,5,false),
(-15,-75,5,true),
(-15,-73,5,true),
(-15,-72,5,true),
(-15,-71,6,true),
(-15,-69,8,true),
(-15,-68,9,true),
(-15,-66,-1,true),
(-15,-55,-1,true),
(-15,-53,-1,true),
(-15,-52,-1,true),
(-15,-49,-1,true),
(-15,-13,9,false),
(-15,-12,8,false),
(-15,-11,7,false),
(-15,-10,6,false),
(-15,-9,5,false),
(-15,-8,5,false),
(-15,-7,5,false),
(-15,-6,5,false),
(-15,-5,5,false),
(-15,-4,5,false),
(-15,-3,5,false),
(-15,-2,5,true),
(-15,1,5,true),
(-15,2,5,true),
(-15,4,5,true),
(-15,5,5,true),
(-15,7,5,true),
(-15,8,5,true),
(-15,10,6,true),
(-15,11,7,true),
(-15,13,9,true),
(-15,15,-1,true),
(-15,16,-1,true),
(-15,18,-1,true),
(-15,19,-1,true),
(-15,21,-1,true),
(-15,22,-1,true),
(-15,24,-1,true),
(-15,25,-1,true),
(-15,30,-1,true),
(-15,31,-1,true),
(-15,42,-1,true),
(-15,43,-1,true),
(-15,48,-1,true),
(-15,49,-1,true),
(-15,52,-1,true),
(-15,69,9,false),
(-15,70,8,false),
(-15,71,7,false),
(-15,72,6,false),
(-15,73,5,false),
(-15,74,5,false),
(-15,75,5,false),
(-15,76,5,false),
(-15,77,5,false),
(-15,78,5,false),
(-15,79,5,false),
(-15,80,5,false),
(-15,81,5,false),
(-15,82,5,false),
(-15,83,5,false),
(-15,84,5,false),
(-15,85,5,false),
(-15,86,5,false),
(-15,87,5,false),
(-15,88,5,false),
(-15,89,5,false),
(-15,90,5,false),
(-15,91,5,false),
(-15,92,5,true),
(-15,95,8,true),
(-15,96,9,false),
(-15,137,-1,true),
(-15,140,-1,true),
(-14,-150,-1,true),
(-14,-149,-1,true),
(-14,-148,-1,true),
(-14,-147,-1,true),
(-14,-146,-1,true),
(-14,-145,-1,true),
(-14,-143,9,true),
(-14,-142,8,true),
(-14,-140,6,true),
(-14,-139,5,true),
(-14,-137,3,true),
(-14,-136,2,true),
(-14,-135,1,true),
(-14,-130,1,true),
(-14,-129,2,true),
(-14,-128,3,true),
(-14,-126,5,true),
(-14,-125,6,true),
(-14,-123,8,true),
(-14,-122,9,true),
(-14,-120,-1,true),
(-14,-119,-1,true),
(-14,-118,-1,true),
(-14,-117,-1,true),
(-14,-116,-1,true),
(-14,-115,-1,true),
(-14,-114,-1,true),
(-14,-113,-1,true),
(-14,-112,-1,true),
(-14,-111,-1,true),
(-14,-110,-1,true),
(-14,-108,-1,true),
(-14,-107,-1,true),
(-14,-104,-1,true),
(-14,-103,-1,true),
(-14,-102,-1,true),
(-14,-101,-1,true),
(-14,-98,-1,true),
(-14,-97,-1,true),
(-14,-95,8,true),
(-14,-94,7,true),
(-14,-77,4,true),
(-14,-76,4,false),
(-14,-75,4,true),
(-14,-69,7,true),
(-14,-68,8,true),
(-14,-66,-1,true),
(-14,-55,-1,true),
(-14,-53,-1,true),
(-14,-52,-1,true),
(-14,-49,-1,true),
(-14,-14,9,false),
(-14,-13,8,false),
(-14,-12,7,false),
(-14,-11,6,false),
(-14,-10,5,false),
(-14,-9,4,false),
(-14,-8,4,false),
(-14,-7,4,false),
(-14,-6,4,false),
(-14,-5,4,false),
(-14,-4,4,false),
(-14,-3,4,false),
(-14,-2,4,true),
(-14,1,4,true),
(-14,2,4,true),
(-14,7,4,true),
(-14,8,4,true),
(-14,18,-1,true),
(-14,19,-1,true),
(-14,21,-1,true),
(-14,22,-1,true),
(-14,24,-1,true),
(-14,26,-1,true),
(-14,27,-1,true),
(-14,28,-1,true),
(-14,29,-1,true),
(-14,32,-1,true),
(-14,33,-1,true),
(-14,34,-1,true),
(-14,35,-1,true),
(-14,36,-1,true),
(-14,37,-1,true),
(-14,39,-1,true),
(-14,40,-1,true),
(-14,42,-1,true),
(-14,43,-1,true),
(-14,45,-1,true),
(-14,46,-1,true),
(-14,48,-1,true),
(-14,49,-1,true),
(-14,52,-1,true),
(-14,68,9,false),
(-14,69,8,false),
(-14,70,7,false),
(-14,71,6,false),
(-14,72,5,false),
(-14,73,4,false),
(-14,74,4,false),
(-14,75,4,false),
(-14,76,4,false),
(-14,77,4,false),
(-14,78,4,false),
(-14,79,4,false),
(-14,80,4,false),
(-14,81,4,false),
(-14,82,4,false),
(-14,83,4,false),
(-14,84,4,false),
(-14,85,4,false),
(-14,86,4,false),
(-14,87,4,false),
(-14,88,4,false),
(-14,89,4,false),
(-14,90,4,false),
(-14,91,4,false),
(-14,92,4,true),
(-14,95,7,true),
(-14,96,8,false),
(-14,97,9,false),
(-14,137,-1,true),
(-14,140,-1,true),
(-13,-143,9,true),
(-13,-142,8,true),
(-13,-135,1,true),
(-13,-130,1,true),
(-13,-123,8,true),
(-13,-122,9,true),
(-13,-108,-1,true),
(-13,-107,-1,true),
(-13,-106,-1,true),
(-13,-105,-1,true),
(-13,-104,-1,true),
(-13,-101,-1,true),
(-13,-100,-1,true),
(-13,-99,-1,true),
(-13,-98,-1,true),
(-13,-97,9,true),
(-13,-95,7,true),
(-13,-94,6,false),
(-13,-93,5,true),
(-13,-92,4,true),
(-13,-91,3,true),
(-13,-90,3,true),
(-13,-89,3,true),
(-13,-88,3,true),
(-13,-87,3,true),
(-13,-86,3,true),
(-13,-85,3,true),
(-13,-84,3,true),
(-13,-83,3,true),
(-13,-82,3,true),
(-13,-81,3,true),
(-13,-80,3,true),
(-13,-79,3,true),
(-13,-78,3,true),
(-13,-77,3,false),
(-13,-76,3,false),
(-13,-75,3,false),
(-13,-74,3,true),
(-13,-73,3,true),
(-13,-71,4,true),
(-13,-70,5,true),
(-13,-69,6,false),
(-13,-68,7,true),
(-13,-66,9,true),
(-13,-55,-1,true),
(-13,-53,-1,true),
(-13,-52,-1,true),
(-13,-49,-1,true),
(-13,-15,9,false),
(-13,-14,8,false),
(-13,-13,7,false),
(-13,-12,6,false),
(-13,-11,5,false),
(-13,-10,4,false),
(-13,-9,3,false),
(-13,-8,3,false),
(-13,-7,3,false),
(-13,-6,3,false),
(-13,-5,3,false),
(-13,-4,3,false),
(-13,-3,3,false),
(-13,-2,3,true),
(-13,1,3,true),
(-13,2,3,false),
(-13,3,3,true),
(-13,4,3,true),
(-13,5,3,true),
(-13,7,3,true),
(-13,8,3,true),
(-13,10,4,true),
(-13,11,5,true),
(-13,12,6,true),
(-13,13,7,true),
(-13,15,9,true),
(-13,16,-1,true),
(-13,17,-1,true),
(-13,20,-1,true),
(-13,21,-1,true),
(-13,22,-1,true),
(-13,24,-1,true),
(-13,26,-1,true),
(-13,27,-1,true),
(-13,28,-1,true),
(-13,29,-1,true),
(-13,30,-1,true),
(-13,31,-1,true),
(-13,32,-1,true),
(-13,33,-1,true),
(-13,34,-1,true),
(-13,35,-1,true),
(-13,37,-1,true),
(-13,39,-1,true),
(-13,40,-1,true),
(-13,42,-1,true),
(-13,43,-1,true),
(-13,45,-1,true),
(-13,46,-1,true),
(-13,48,-1,true),
(-13,49,-1,true),
(-13,52,-1,true),
(-13,67,9,false),
(-13,68,8,false),
(-13,69,7,false),
(-13,70,6,false),
(-13,71,5,false),
(-13,72,4,false),
(-13,73,3,false),
(-13,74,3,false),
(-13,75,3,false),
(-13,76,3,false),
(-13,77,3,false),
(-13,78,3,false),
(-13,79,3,false),
(-13,80,3,false),
(-13,81,3,false),
(-13,82,3,false),
(-13,83,3,false),
(-13,84,3,false),
(-13,85,3,false),
(-13,86,3,false),
(-13,87,3,false),
(-13,88,3,false),
(-13,89,3,false),
(-13,90,3,false),
(-13,91,3,false),
(-13,92,3,true),
(-13,95,6,true),
(-13,96,7,false),
(-13,97,8,false),
(-13,98,9,false),
(-13,137,-1,true),
(-13,140,-1,true),
(-12,-150,-1,true),
(-12,-149,-1,true),
(-12,-148,-1,true),
(-12,-147,-1,true),
(-12,-146,-1,true),
(-12,-145,-1,true),
(-12,-143,-1,true),
(-12,-142,9,true),
(-12,-140,7,true),
(-12,-139,6,true),
(-12,-137,4,true),
(-12,-135,2,true),
(-12,-130,2,true),
(-12,-128,4,true),
(-12,-126,6,true),
(-12,-125,7,true),
(-12,-123,9,true),
(-12,-122,-1,true),
(-12,-120,-1,true),
(-12,-119,-1,true),
(-12,-118,-1,true),
(-12,-117,-1,true),
(-12,-116,-1,true),
(-12,-115,-1,true),
(-12,-114,-1,true),
(-12,-113,-1,true),
(-12,-112,-1,true),
(-12,-111,-1,true),
(-12,-110,-1,true),
(-12,-108,-1,true),
(-12,-103,-1,true),
(-12,-102,-1,true),
(-12,-97,8,true),
(-12,-95,6,true),
(-12,-94,5,false),
(-12,-93,4,true),
(-12,-92,3,true),
(-12,-91,2,true),
(-12,-90,2,true),
(-12,-89,2,true),
(-12,-88,2,true),
(-12,-87,2,true),
(-12,-86,2,true),
(-12,-85,2,true),
(-12,-84,2,true),
(-12,-83,2,true),
(-12,-82,2,true),
(-12,-81,2,true),
(-12,-80,2,true),
(-12,-79,2,true),
(-12,-78,2,true),
(-12,-77,2,true),
(-12,-76,2,true),
(-12,-75,2,true),
(-12,-74,2,true),
(-12,-73,2,true),
(-12,-71,3,true),
(-12,-70,4,true),
(-12,-69,5,false),
(-12,-68,6,true),
(-12,-66,8,true),
(-12,-65,9,false),
(-12,-55,-1,true),
(-12,-53,-1,true),
(-12,-52,-1,true),
(-12,-49,-1,true),
(-12,-16,9,false),
(-12,-15,8,false),
(-12,-14,7,false),
(-12,-13,6,false),
(-12,-12,5,false),
(-12,-11,4,true),
(-12,-10,3,true),
(-12,-9,2,true),
(-12,-8,2,true),
(-12,-7,2,true),
(-12,-6,2,true),
(-12,-5,2,true),
(-12,-4,2,true),
(-12,-3,2,true),
(-12,-2,2,true),
(-12,1,2,true),
(-12,2,2,true),
(-12,3,2,true),
(-12,4,2,true),
(-12,5,2,true),
(-12,7,2,true),
(-12,8,2,true),
(-12,10,3,true),
(-12,11,4,true),
(-12,12,5,false),
(-12,13,6,true),
(-12,18,-1,true),
(-12,19,-1,true),
(-12,24,-1,true),
(-12,25,-1,true),
(-12,36,-1,true),
(-12,37,-1,true),
(-12,48,-1,true),
(-12,49,-1,true),
(-12,52,-1,true),
(-12,66,9,false),
(-12,67,8,false),
(-12,68,7,false),
(-12,69,6,false),
(-12,70,5,false),
(-12,71,4,true),
(-12,72,3,true),
(-12,73,2,true),
(-12,74,2,true),
(-12,75,2,true),
(-12,76,2,true),
(-12,77,2,true),
(-12,78,2,true),
(-12,79,2,true),
(-12,80,2,true),
(-12,81,2,true),
(-12,82,2,true),
(-12,83,2,true),
(-12,84,2,true),
(-12,85,2,true),
(-12,86,2,true),
(-12,87,2,true),
(-12,88,2,true),
(-12,89,2,true),
(-12,90,2,true),
(-12,91,2,true),
(-12,92,2,true),
(-12,95,5,true),
(-12,96,6,false),
(-12,97,7,false),
(-12,98,8,false),
(-12,99,9,false),
(-12,137,-1,true),
(-12,140,-1,true),
(-11,-145,-1,true),
(-11,-143,-1,true),
(-11,-142,-1,true),
(-11,-140,8,true),
(-11,-139,7,true),
(-11,-137,5,true),
(-11,-135,3,true),
(-11,-134,2,true),
(-11,-133,1,true),
(-11,-132,1,true),
(-11,-131,2,true),
(-11,-130,3,true),
(-11,-128,5,true),
(-11,-126,7,true),
(-11,-125,8,true),
(-11,-123,-1,true),
(-11,-122,-1,true),
(-11,-120,-1,true),
(-11,-110,-1,true),
(-11,-106,-1,true),
(-11,-105,-1,true),
(-11,-100,-1,true),
(-11,-99,9,true),
(-11,-95,5,true),
(-11,-94,4,true),
(-11,-69,4,true),
(-11,-68,5,true),
(-11,-66,7,true),
(-11,-65,8,false),
(-11,-64,9,false),
(-11,-55,-1,true),
(-11,-53,-1,true),
(-11,-52,-1,true),
(-11,-49,-1,true),
(-11,-17,9,false),
(-11,-16,8,false),
(-11,-15,7,false),
(-11,-14,6,false),
(-11,-13,5,false),
(-11,-12,4,true),
(-11,12,4,true),
(-11,13,5,true),
(-11,15,7,true),
(-11,16,8,true),
(-11,18,-1,true),
(-11,19,-1,true),
(-11,21,-1,true),
(-11,22,-1,true),
(-11,24,-1,true),
(-11,25,-1,true),
(-11,27,-1,true),
(-11,28,-1,true),
(-11,30,-1,true),
(-11,31,-1,true),
(-11,33,-1,true),
(-11,34,-1,true),
(-11,36,-1,true),
(-11,38,-1,true),
(-11,39,-1,true),
(-11,40,-1,true),
(-11,41,-1,true),
(-11,42,-1,true),
(-11,43,-1,true),
(-11,45,-1,true),
(-11,46,-1,true),
(-11,47,-1,true),
(-11,49,-1,true),
(-11,52,-1,true),
(-11,65,9,false),
(-11,66,8,false),
(-11,67,7,false),
(-11,68,6,false),
(-11,69,5,false),
(-11,70,4,true),
(-11,95,4,true),
(-11,96,5,false),
(-11,97,6,false),
(-11,98,7,false),
(-11,99,8,false),
(-11,100,9,false),
(-11,137,-1,true),
(-11,140,-1,true),
(-10,-145,-1,true),
(-10,-140,9,true),
(-10,-139,8,true),
(-10,-137,6,true),
(-10,-135,4,true),
(-10,-134,3,true),
(-10,-133,2,true),
(-10,-132,2,true),
(-10,-131,3,true),
(-10,-130,4,true),
(-10,-128,6,true),
(-10,-126,8,true),
(-10,-125,9,true),
(-10,-120,-1,true),
(-10,-110,-1,true),
(-10,-108,-1,true),
(-10,-107,-1,true),
(-10,-104,-1,true),
(-10,-103,-1,true),
(-10,-102,-1,true),
(-10,-101,-1,true),
(-10,-100,9,false),
(-10,-99,8,false),
(-10,-98,7,true),
(-10,-97,6,true),
(-10,-69,3,true),
(-10,-68,4,true),
(-10,-66,6,true),
(-10,-65,7,false),
(-10,-64,8,false),
(-10,-63,9,false),
(-10,-55,-1,true),
(-10,-53,-1,true),
(-10,-52,-1,true),
(-10,-49,-1,true),
(-10,-18,9,false),
(-10,-17,8,false),
(-10,-16,7,false),
(-10,-15,6,false),
(-10,-14,5,false),
(-10,-13,4,false),
(-10,-12,3,true),
(-10,12,3,true),
(-10,13,4,true),
(-10,15,6,true),
(-10,16,7,true),
(-10,18,9,true),
(-10,19,-1,true),
(-10,21,-1,true),
(-10,22,-1,true),
(-10,24,-1,true),
(-10,25,-1,true),
(-10,27,-1,true),
(-10,28,-1,true),
(-10,30,-1,true),
(-10,31,-1,true),
(-10,33,-1,true),
(-10,34,-1,true),
(-10,36,-1,true),
(-10,38,-1,true),
(-10,39,-1,true),
(-10,40,-1,true),
(-10,41,-1,true),
(-10,42,-1,true),
(-10,43,-1,true),
(-10,45,-1,true),
(-10,46,-1,true),
(-10,47,-1,true),
(-10,49,-1,true),
(-10,52,-1,true),
(-10,64,9,false),
(-10,65,8,false),
(-10,66,7,false),
(-10,67,6,false),
(-10,68,5,false),
(-10,69,4,false),
(-10,70,3,true),
(-10,95,3,true),
(-10,96,4,false),
(-10,97,5,false),
(-10,98,6,false),
(-10,99,7,false),
(-10,100,8,false),
(-10,101,9,false),
(-10,137,-1,true),
(-10,140,-1,true),
(-9,-145,-1,true),
(-9,-143,-1,true),
(-9,-142,-1,true),
(-9,-140,-1,true),
(-9,-139,9,true),
(-9,-137,7,true),
(-9,-128,7,true),
(-9,-126,9,true),
(-9,-125,-1,true),
(-9,-123,-1,true),
(-9,-122,-1,true),
(-9,-120,-1,true),
(-9,-110,-1,true),
(-9,-108,-1,true),
(-9,-107,-1,true),
(-9,-106,-1,true),
(-9,-105,-1,true),
(-9,-104,-1,true),
(-9,-101,9,true),
(-9,-100,8,true),
(-9,-99,7,true),
(-9,-98,6,true),
(-9,-97,5,true),
(-9,-95,3,true),
(-9,-94,2,true),
(-9,-69,2,true),
(-9,-68,3,true),
(-9,-66,5,true),
(-9,-65,6,false),
(-9,-64,7,false),
(-9,-63,8,false),
(-9,-62,9,false),
(-9,-55,-1,true),
(-9,-53,-1,true),
(-9,-52,-1,true),
(-9,-49,-1,true),
(-9,-19,9,false),
(-9,-18,8,false),
(-9,-17,7,false),
(-9,-16,6,false),
(-9,-15,5,false),
(-9,-14,4,false),
(-9,-13,3,false),
(-9,-12,2,true),
(-9,18,8,true),
(-9,19,9,true),
(-9,24,-1,true),
(-9,25,-1,true),
(-9,30,-1,true),
(-9,31,-1,true),
(-9,36,-1,true),
(-9,37,-1,true),
(-9,48,-1,true),
(-9,49,-1,true),
(-9,52,-1,true),
(-9,63,9,false),
(-9,64,8,false),
(-9,65,7,false),
(-9,66,6,false),
(-9,67,5,false),
(-9,68,4,false),
(-9,69,3,false),
(-9,70,2,true),
(-9,95,2,true),
(-9,96,3,false),
(-9,97,4,false),
(-9,98,5,false),
(-9,99,6,false),
(-9,100,7,false),
(-9,101,8,false),
(-9,102,9,false),
(-9,137,-1,true),
(-9,140,-1,true),
(-8,-145,-1,true),
(-8,-143,-1,true),
(-8,-142,-1,true),
(-8,-140,-1,true),
(-8,-139,-1,true),
(-8,-137,8,true),
(-8,-136,7,true),
(-8,-135,6,true),
(-8,-134,5,true),
(-8,-133,4,true),
(-8,-132,4,true),
(-8,-131,5,true),
(-8,-130,6,true),
(-8,-129,7,true),
(-8,-128,8,true),
(-8,-126,-1,true),
(-8,-125,-1,true),
(-8,-123,-1,true),
(-8,-122,-1,true),
(-8,-120,-1,true),
(-8,-110,-1,true),
(-8,-108,-1,true),
(-8,-103,-1,true),
(-8,-102,-1,true),
(-8,-97,5,true),
(-8,-95,3,true),
(-8,-94,2,true),
(-8,-69,2,true),
(-8,-68,3,true),
(-8,-66,5,true),
(-8,-65,6,false),
(-8,-64,7,false),
(-8,-63,8,false),
(-8,-62,9,false),
(-8,-55,-1,true),
(-8,-53,-1,true),
(-8,-52,-1,true),
(-8,-49,-1,true),
(-8,-19,9,false),
(-8,-18,8,false),
(-8,-17,7,false),
(-8,-16,6,false),
(-8,-15,5,false),
(-8,-14,4,false),
(-8,-13,3,false),
(-8,-12,2,true),
(-8,12,2,true),
(-8,13,3,true),
(-8,14,4,true),
(-8,15,5,true),
(-8,16,6,true),
(-8,17,7,true),
(-8,18,8,false),
(-8,19,9,true),
(-8,21,-1,true),
(-8,22,-1,true),
(-8,23,-1,true),
(-8,25,-1,true);

INSERT INTO shop.land_proximity (x, y, distance_to_plaza, adjacent_to_road) VALUES
(-8,27,-1,true),
(-8,28,-1,true),
(-8,29,-1,true),
(-8,32,-1,true),
(-8,33,-1,true),
(-8,34,-1,true),
(-8,35,-1,true),
(-8,37,-1,true),
(-8,39,-1,true),
(-8,40,-1,true),
(-8,42,-1,true),
(-8,43,-1,true),
(-8,45,-1,true),
(-8,46,-1,true),
(-8,48,-1,true),
(-8,49,-1,true),
(-8,52,-1,true),
(-8,63,9,false),
(-8,64,8,false),
(-8,65,7,false),
(-8,66,6,false),
(-8,67,5,false),
(-8,68,4,false),
(-8,69,3,false),
(-8,70,2,true),
(-8,95,2,true),
(-8,96,3,false),
(-8,97,4,false),
(-8,98,5,false),
(-8,99,6,false),
(-8,100,7,false),
(-8,101,8,false),
(-8,102,9,false),
(-8,137,-1,true),
(-8,140,-1,true),
(-7,-145,-1,true),
(-7,-143,-1,true),
(-7,-142,-1,true),
(-7,-140,-1,true),
(-7,-139,-1,true),
(-7,-137,9,true),
(-7,-136,8,true),
(-7,-135,7,true),
(-7,-134,6,true),
(-7,-133,5,true),
(-7,-132,5,true),
(-7,-131,6,true),
(-7,-130,7,true),
(-7,-129,8,true),
(-7,-128,9,true),
(-7,-126,-1,true),
(-7,-125,-1,true),
(-7,-123,-1,true),
(-7,-122,-1,true),
(-7,-120,-1,true),
(-7,-110,-1,true),
(-7,-106,-1,true),
(-7,-105,-1,true),
(-7,-100,8,true),
(-7,-99,7,true),
(-7,-95,3,true),
(-7,-94,2,true),
(-7,-69,2,true),
(-7,-68,3,true),
(-7,-66,5,true),
(-7,-65,6,false),
(-7,-64,7,false),
(-7,-63,8,false),
(-7,-62,9,false),
(-7,-55,-1,true),
(-7,-53,-1,true),
(-7,-52,-1,true),
(-7,-49,-1,true),
(-7,-19,9,false),
(-7,-18,8,false),
(-7,-17,7,false),
(-7,-16,6,false),
(-7,-15,5,false),
(-7,-14,4,false),
(-7,-13,3,false),
(-7,-12,2,true),
(-7,12,2,true),
(-7,13,3,true),
(-7,14,4,true),
(-7,15,5,true),
(-7,16,6,true),
(-7,17,7,true),
(-7,18,8,true),
(-7,19,9,true),
(-7,21,-1,true),
(-7,22,-1,true),
(-7,23,-1,true),
(-7,25,-1,true),
(-7,27,-1,true),
(-7,28,-1,true),
(-7,29,-1,true),
(-7,32,-1,true),
(-7,33,-1,true),
(-7,34,-1,true),
(-7,35,-1,true),
(-7,36,-1,true),
(-7,37,-1,true),
(-7,39,-1,true),
(-7,40,-1,true),
(-7,42,-1,true),
(-7,43,-1,true),
(-7,45,-1,true),
(-7,46,-1,true),
(-7,48,-1,true),
(-7,49,-1,true),
(-7,52,-1,true),
(-7,63,9,false),
(-7,64,8,false),
(-7,65,7,false),
(-7,66,6,false),
(-7,67,5,false),
(-7,68,4,false),
(-7,69,3,false),
(-7,70,2,true),
(-7,95,2,true),
(-7,96,3,false),
(-7,97,4,false),
(-7,98,5,false),
(-7,99,6,false),
(-7,100,7,false),
(-7,101,8,false),
(-7,102,9,false),
(-7,137,-1,true),
(-7,140,-1,true),
(-6,-145,-1,true),
(-6,-143,-1,true),
(-6,-142,-1,true),
(-6,-140,-1,true),
(-6,-139,-1,true),
(-6,-126,-1,true),
(-6,-125,-1,true),
(-6,-123,-1,true),
(-6,-122,-1,true),
(-6,-120,-1,true),
(-6,-110,-1,true),
(-6,-108,-1,true),
(-6,-107,-1,true),
(-6,-104,-1,true),
(-6,-103,-1,true),
(-6,-102,-1,true),
(-6,-101,9,true),
(-6,-100,8,false),
(-6,-99,7,false),
(-6,-98,6,true),
(-6,-97,5,true),
(-6,-95,3,true),
(-6,-94,2,true),
(-6,-69,2,true),
(-6,-68,3,true),
(-6,-66,5,true),
(-6,-65,6,false),
(-6,-64,7,false),
(-6,-63,8,false),
(-6,-62,9,false),
(-6,-55,-1,true),
(-6,-53,-1,true),
(-6,-52,-1,true),
(-6,-49,-1,true),
(-6,-19,9,false),
(-6,-18,8,false),
(-6,-17,7,false),
(-6,-16,6,false),
(-6,-15,5,false),
(-6,-14,4,false),
(-6,-13,3,false),
(-6,-12,2,true),
(-6,24,-1,true),
(-6,25,-1,true),
(-6,30,-1,true),
(-6,31,-1,true),
(-6,42,-1,true),
(-6,43,-1,true),
(-6,48,-1,true),
(-6,49,-1,true),
(-6,52,-1,true),
(-6,63,9,false),
(-6,64,8,false),
(-6,65,7,false),
(-6,66,6,false),
(-6,67,5,false),
(-6,68,4,false),
(-6,69,3,false),
(-6,70,2,true),
(-6,95,2,true),
(-6,96,3,false),
(-6,97,4,false),
(-6,98,5,false),
(-6,99,6,false),
(-6,100,7,false),
(-6,101,8,false),
(-6,102,9,false),
(-6,137,-1,true),
(-6,140,-1,true),
(-5,-145,-1,true),
(-5,-143,-1,true),
(-5,-142,-1,true),
(-5,-140,-1,true),
(-5,-138,-1,true),
(-5,-137,-1,true),
(-5,-136,-1,true),
(-5,-135,9,true),
(-5,-133,7,true),
(-5,-132,7,true),
(-5,-130,9,true),
(-5,-129,-1,true),
(-5,-128,-1,true),
(-5,-127,-1,true),
(-5,-125,-1,true),
(-5,-123,-1,true),
(-5,-122,-1,true),
(-5,-120,-1,true),
(-5,-110,-1,true),
(-5,-108,-1,true),
(-5,-107,-1,true),
(-5,-106,-1,true),
(-5,-105,-1,true),
(-5,-104,-1,true),
(-5,-101,9,true),
(-5,-100,8,true),
(-5,-99,7,true),
(-5,-98,6,true),
(-5,-97,5,true),
(-5,-95,3,true),
(-5,-94,2,true),
(-5,-69,2,true),
(-5,-68,3,true),
(-5,-66,5,true),
(-5,-65,6,false),
(-5,-64,7,false),
(-5,-63,8,false),
(-5,-62,9,false),
(-5,-55,-1,true),
(-5,-53,-1,true),
(-5,-52,-1,true),
(-5,-49,-1,true),
(-5,-19,9,false),
(-5,-18,8,false),
(-5,-17,7,false),
(-5,-16,6,false),
(-5,-15,5,false),
(-5,-14,4,false),
(-5,-13,3,false),
(-5,-12,2,true),
(-5,12,2,true),
(-5,13,3,true),
(-5,15,5,true),
(-5,16,6,true),
(-5,18,8,true),
(-5,19,9,true),
(-5,21,-1,true),
(-5,22,-1,true),
(-5,24,-1,true),
(-5,25,-1,true),
(-5,27,-1,true),
(-5,28,-1,true),
(-5,30,-1,true),
(-5,31,-1,true),
(-5,33,-1,true),
(-5,34,-1,true),
(-5,36,-1,true),
(-5,37,-1,true),
(-5,38,-1,true),
(-5,39,-1,true),
(-5,40,-1,true),
(-5,41,-1,true),
(-5,44,-1,true),
(-5,45,-1,true),
(-5,46,-1,true),
(-5,47,-1,true),
(-5,49,-1,true),
(-5,52,-1,true),
(-5,63,9,false),
(-5,64,8,false),
(-5,65,7,false),
(-5,66,6,false),
(-5,67,5,false),
(-5,68,4,false),
(-5,69,3,false),
(-5,70,2,true),
(-5,95,2,true),
(-5,96,3,false),
(-5,97,4,false),
(-5,98,5,false),
(-5,99,6,false),
(-5,100,7,false),
(-5,101,8,false),
(-5,102,9,false),
(-5,137,-1,true),
(-5,140,-1,true),
(-4,-145,-1,true),
(-4,-143,-1,true),
(-4,-142,-1,true),
(-4,-140,-1,true),
(-4,-139,-1,true),
(-4,-138,-1,true),
(-4,-137,-1,true),
(-4,-136,-1,true),
(-4,-135,-1,true),
(-4,-133,8,true),
(-4,-132,8,true),
(-4,-130,-1,true),
(-4,-129,-1,true),
(-4,-128,-1,true),
(-4,-127,-1,true),
(-4,-126,-1,true),
(-4,-125,-1,true),
(-4,-123,-1,true),
(-4,-122,-1,true),
(-4,-120,-1,true),
(-4,-110,-1,true),
(-4,-108,-1,true),
(-4,-103,-1,true),
(-4,-102,-1,true),
(-4,-97,5,true),
(-4,-95,3,true),
(-4,-94,2,true),
(-4,-69,2,true),
(-4,-68,3,true),
(-4,-66,5,true),
(-4,-65,6,true),
(-4,-64,7,true),
(-4,-63,8,true),
(-4,-62,9,true),
(-4,-61,-1,true),
(-4,-60,-1,true),
(-4,-59,-1,true),
(-4,-58,-1,true),
(-4,-57,-1,true),
(-4,-56,-1,true),
(-4,-55,-1,true),
(-4,-53,-1,true),
(-4,-52,-1,true),
(-4,-49,-1,true),
(-4,-19,9,false),
(-4,-18,8,false),
(-4,-17,7,false),
(-4,-16,6,false),
(-4,-15,5,false),
(-4,-14,4,false),
(-4,-13,3,false),
(-4,-12,2,true),
(-4,12,2,true),
(-4,13,3,true),
(-4,15,5,true),
(-4,16,6,true),
(-4,18,8,true),
(-4,19,9,true),
(-4,21,-1,true),
(-4,22,-1,true),
(-4,24,-1,true),
(-4,25,-1,true),
(-4,27,-1,true),
(-4,28,-1,true),
(-4,30,-1,true),
(-4,31,-1,true),
(-4,33,-1,true),
(-4,34,-1,true),
(-4,36,-1,true),
(-4,49,-1,true),
(-4,52,-1,true),
(-4,63,9,false),
(-4,64,8,false),
(-4,65,7,false),
(-4,66,6,false),
(-4,67,5,false),
(-4,68,4,false),
(-4,69,3,false),
(-4,70,2,true),
(-4,95,2,true),
(-4,96,3,false),
(-4,97,4,false),
(-4,98,5,false),
(-4,99,6,false),
(-4,100,7,false),
(-4,101,8,false),
(-4,102,9,false),
(-4,137,-1,true),
(-4,140,-1,true),
(-3,-145,-1,true),
(-3,-120,-1,true),
(-3,-110,-1,true),
(-3,-106,-1,true),
(-3,-105,-1,true),
(-3,-100,8,true),
(-3,-99,7,true),
(-3,-95,3,true),
(-3,-94,2,true),
(-3,-69,2,true),
(-3,-68,3,true),
(-3,-53,-1,true),
(-3,-52,-1,true),
(-3,-49,-1,true),
(-3,-19,9,false),
(-3,-18,8,false),
(-3,-17,7,false),
(-3,-16,6,false),
(-3,-15,5,false),
(-3,-14,4,false),
(-3,-13,3,false),
(-3,-12,2,true),
(-3,12,2,true),
(-3,13,3,true),
(-3,18,8,true),
(-3,19,9,true),
(-3,24,-1,true),
(-3,25,-1,true),
(-3,30,-1,true),
(-3,31,-1,true),
(-3,36,-1,true),
(-3,49,-1,true),
(-3,52,-1,true),
(-3,63,9,false),
(-3,64,8,false),
(-3,65,7,false),
(-3,66,6,false),
(-3,67,5,false),
(-3,68,4,false),
(-3,69,3,false),
(-3,70,2,true),
(-3,95,2,true),
(-3,96,3,false),
(-3,97,4,false),
(-3,98,5,false),
(-3,99,6,false),
(-3,100,7,false),
(-3,101,8,false),
(-3,102,9,false),
(-3,137,-1,true),
(-3,140,-1,true),
(-2,-144,-1,true),
(-2,-143,-1,true),
(-2,-142,-1,true),
(-2,-140,-1,true),
(-2,-139,-1,true),
(-2,-138,-1,true),
(-2,-137,-1,true),
(-2,-136,-1,true),
(-2,-135,-1,true),
(-2,-133,-1,true),
(-2,-132,-1,true),
(-2,-130,-1,true),
(-2,-129,-1,true),
(-2,-128,-1,true),
(-2,-127,-1,true),
(-2,-126,-1,true),
(-2,-125,-1,true),
(-2,-123,-1,true),
(-2,-122,-1,true),
(-2,-121,-1,true),
(-2,-110,-1,true),
(-2,-108,-1,true),
(-2,-107,-1,true),
(-2,-104,-1,true),
(-2,-103,-1,true),
(-2,-102,-1,true),
(-2,-101,9,true),
(-2,-100,8,false),
(-2,-99,7,false),
(-2,-98,6,true),
(-2,-97,5,true),
(-2,-95,3,true),
(-2,-94,2,true),
(-2,-69,2,true),
(-2,-68,3,false),
(-2,-67,4,true),
(-2,-66,5,true),
(-2,-65,6,true),
(-2,-63,8,true),
(-2,-62,9,true),
(-2,-61,-1,true),
(-2,-60,-1,true),
(-2,-59,-1,true),
(-2,-58,-1,true),
(-2,-56,-1,true),
(-2,-55,-1,true),
(-2,-54,-1,true),
(-2,-52,-1,true),
(-2,-49,-1,true),
(-2,-19,9,false),
(-2,-18,8,false),
(-2,-17,7,false),
(-2,-16,6,false),
(-2,-15,5,false),
(-2,-14,4,false),
(-2,-13,3,false),
(-2,-12,2,true),
(-2,12,2,true),
(-2,13,3,false),
(-2,14,4,true),
(-2,15,5,true),
(-2,16,6,true),
(-2,17,7,true),
(-2,18,8,false),
(-2,19,9,false),
(-2,20,-1,true),
(-2,21,-1,true),
(-2,22,-1,true),
(-2,23,-1,true),
(-2,25,-1,true),
(-2,27,-1,true),
(-2,28,-1,true),
(-2,29,-1,true),
(-2,31,-1,true),
(-2,33,-1,true),
(-2,34,-1,true),
(-2,35,-1,true),
(-2,49,-1,true),
(-2,52,-1,true),
(-2,63,9,false),
(-2,64,8,false),
(-2,65,7,false),
(-2,66,6,false),
(-2,67,5,false),
(-2,68,4,false),
(-2,69,3,false),
(-2,70,2,true),
(-2,95,2,true),
(-2,96,3,false),
(-2,97,4,false),
(-2,98,5,false),
(-2,99,6,false),
(-2,100,7,false),
(-2,101,8,false),
(-2,102,9,false),
(-2,137,-1,true),
(-2,140,-1,true),
(-1,-150,-1,true),
(-1,-149,-1,true),
(-1,-148,-1,true),
(-1,-147,-1,true),
(-1,-146,-1,true),
(-1,-145,-1,true),
(-1,-144,-1,true),
(-1,-143,-1,true),
(-1,-142,-1,true),
(-1,-140,-1,true),
(-1,-139,-1,true),
(-1,-138,-1,true),
(-1,-137,-1,true),
(-1,-136,-1,true),
(-1,-135,-1,true),
(-1,-133,-1,true),
(-1,-132,-1,true),
(-1,-130,-1,true),
(-1,-129,-1,true),
(-1,-128,-1,true),
(-1,-127,-1,true),
(-1,-126,-1,true),
(-1,-125,-1,true),
(-1,-123,-1,true),
(-1,-122,-1,true),
(-1,-121,-1,true),
(-1,-120,-1,true),
(-1,-119,-1,true),
(-1,-118,-1,true),
(-1,-117,-1,true),
(-1,-116,-1,true),
(-1,-115,-1,true),
(-1,-114,-1,true),
(-1,-113,-1,true),
(-1,-112,-1,true),
(-1,-111,-1,true),
(-1,-110,-1,true),
(-1,-108,-1,true),
(-1,-107,-1,true),
(-1,-106,-1,true),
(-1,-105,-1,true),
(-1,-104,-1,true),
(-1,-103,-1,true),
(-1,-102,-1,true),
(-1,-101,9,true),
(-1,-100,8,true),
(-1,-99,7,true),
(-1,-98,6,true),
(-1,-97,5,true),
(-1,-95,3,true),
(-1,-94,2,true),
(-1,-69,2,true),
(-1,-68,3,true),
(-1,-67,4,true),
(-1,-66,5,true),
(-1,-65,6,true),
(-1,-63,8,true),
(-1,-62,9,true),
(-1,-61,-1,true),
(-1,-60,-1,true),
(-1,-59,-1,true),
(-1,-58,-1,true),
(-1,-56,-1,true),
(-1,-55,-1,true),
(-1,-54,-1,true),
(-1,-53,-1,true),
(-1,-52,-1,true),
(-1,-49,-1,true),
(-1,-48,-1,true),
(-1,-47,-1,true),
(-1,-46,-1,true),
(-1,-45,-1,true),
(-1,-44,-1,true),
(-1,-43,-1,true),
(-1,-42,-1,true),
(-1,-41,-1,true),
(-1,-40,-1,true),
(-1,-39,-1,true),
(-1,-38,-1,true),
(-1,-37,-1,true),
(-1,-36,-1,true),
(-1,-35,-1,true),
(-1,-34,-1,true),
(-1,-33,-1,true),
(-1,-32,-1,true),
(-1,-31,-1,true),
(-1,-30,-1,true),
(-1,-29,-1,true),
(-1,-28,-1,true),
(-1,-27,-1,true),
(-1,-26,-1,true),
(-1,-25,-1,true),
(-1,-24,-1,true),
(-1,-23,-1,true),
(-1,-22,-1,true),
(-1,-21,-1,true),
(-1,-20,-1,true),
(-1,-19,9,true),
(-1,-18,8,true),
(-1,-17,7,true),
(-1,-16,6,true),
(-1,-15,5,true),
(-1,-14,4,true),
(-1,-13,3,true),
(-1,-12,2,true),
(-1,12,2,true),
(-1,13,3,true),
(-1,14,4,true),
(-1,15,5,true),
(-1,16,6,true),
(-1,17,7,true),
(-1,18,8,true),
(-1,19,9,true),
(-1,20,-1,true),
(-1,21,-1,true),
(-1,22,-1,true),
(-1,23,-1,true),
(-1,24,-1,true),
(-1,25,-1,true),
(-1,27,-1,true),
(-1,28,-1,true),
(-1,29,-1,true),
(-1,30,-1,true),
(-1,31,-1,true),
(-1,33,-1,true),
(-1,34,-1,true),
(-1,35,-1,true),
(-1,36,-1,true),
(-1,37,-1,true),
(-1,38,-1,true),
(-1,39,-1,true),
(-1,40,-1,true),
(-1,41,-1,true),
(-1,42,-1,true),
(-1,43,-1,true),
(-1,44,-1,true),
(-1,45,-1,true),
(-1,46,-1,true),
(-1,47,-1,true),
(-1,48,-1,true),
(-1,49,-1,true),
(-1,52,-1,true),
(-1,53,-1,true),
(-1,54,-1,true),
(-1,55,-1,true),
(-1,56,-1,true),
(-1,57,-1,true),
(-1,58,-1,true),
(-1,59,-1,true),
(-1,60,-1,true),
(-1,61,-1,true),
(-1,62,-1,true),
(-1,63,9,true),
(-1,64,8,true),
(-1,65,7,true),
(-1,66,6,true),
(-1,67,5,true),
(-1,68,4,true),
(-1,69,3,true),
(-1,70,2,true),
(-1,95,2,true),
(-1,96,3,false),
(-1,97,4,false),
(-1,98,5,false),
(-1,99,6,false),
(-1,100,7,false),
(-1,101,8,false),
(-1,102,9,false),
(-1,137,-1,true),
(-1,140,-1,true),
(0,95,2,true),
(0,96,3,false),
(0,97,4,false),
(0,98,5,false),
(0,99,6,false),
(0,100,7,false),
(0,101,8,false),
(0,102,9,false),
(0,133,-1,true),
(0,134,-1,true),
(0,135,-1,true),
(0,136,-1,true),
(0,137,-1,true),
(0,140,-1,true),
(1,95,2,true),
(1,96,3,false),
(1,97,4,false),
(1,98,5,false),
(1,99,6,false),
(1,100,7,false),
(1,101,8,false),
(1,102,9,false),
(1,132,-1,true),
(1,140,-1,true),
(2,-150,-1,true),
(2,-149,-1,true),
(2,-148,-1,true),
(2,-147,-1,true),
(2,-146,-1,true),
(2,-145,-1,true),
(2,-144,-1,true),
(2,-143,-1,true),
(2,-142,-1,true),
(2,-140,-1,true),
(2,-139,-1,true),
(2,-138,-1,true),
(2,-137,-1,true),
(2,-136,-1,true),
(2,-135,-1,true),
(2,-133,-1,true),
(2,-132,-1,true),
(2,-130,-1,true),
(2,-129,-1,true),
(2,-128,-1,true),
(2,-127,-1,true),
(2,-126,-1,true),
(2,-125,-1,true),
(2,-123,-1,true),
(2,-122,-1,true),
(2,-121,-1,true),
(2,-120,-1,true),
(2,-119,-1,true),
(2,-118,-1,true),
(2,-117,-1,true),
(2,-116,-1,true),
(2,-115,-1,true),
(2,-114,-1,true),
(2,-113,-1,true),
(2,-112,-1,true),
(2,-111,-1,true),
(2,-110,-1,true),
(2,-108,-1,true),
(2,-107,-1,true),
(2,-106,-1,true),
(2,-105,-1,true),
(2,-104,-1,true),
(2,-103,-1,true),
(2,-102,-1,true),
(2,-101,9,true),
(2,-100,8,true),
(2,-99,7,true),
(2,-98,6,true),
(2,-97,5,true),
(2,-95,3,true),
(2,-94,2,true),
(2,-69,2,true),
(2,-68,3,true),
(2,-67,4,true),
(2,-66,5,true),
(2,-65,6,true),
(2,-63,8,true),
(2,-62,9,true),
(2,-61,-1,true),
(2,-60,-1,true),
(2,-59,-1,true),
(2,-58,-1,true),
(2,-56,-1,true),
(2,-55,-1,true),
(2,-54,-1,true),
(2,-53,-1,true),
(2,-52,-1,true),
(2,-49,-1,true),
(2,-48,-1,true),
(2,-47,-1,true),
(2,-46,-1,true),
(2,-45,-1,true),
(2,-44,-1,true),
(2,-43,-1,true),
(2,-42,-1,true),
(2,-41,-1,true),
(2,-40,-1,true),
(2,-39,-1,true),
(2,-38,-1,true),
(2,-37,-1,true),
(2,-36,-1,true),
(2,-35,-1,true),
(2,-34,-1,true),
(2,-33,-1,true),
(2,-32,-1,true),
(2,-31,-1,true),
(2,-30,-1,true),
(2,-29,-1,true),
(2,-28,-1,true),
(2,-27,-1,true),
(2,-26,-1,true),
(2,-25,-1,true),
(2,-24,-1,true),
(2,-22,-1,true),
(2,-21,-1,true),
(2,-19,9,true),
(2,-18,8,true),
(2,-16,6,true),
(2,-15,5,true),
(2,-13,3,true),
(2,-12,2,true),
(2,12,2,true),
(2,13,3,true),
(2,14,4,true),
(2,15,5,true),
(2,16,6,true),
(2,17,7,true),
(2,18,8,true),
(2,19,9,true),
(2,20,-1,true),
(2,21,-1,true),
(2,22,-1,true),
(2,23,-1,true),
(2,24,-1,true),
(2,25,-1,true),
(2,26,-1,true),
(2,27,-1,true),
(2,28,-1,true),
(2,29,-1,true),
(2,30,-1,true),
(2,31,-1,true),
(2,32,-1,true),
(2,33,-1,true),
(2,34,-1,true),
(2,35,-1,true),
(2,36,-1,true),
(2,37,-1,true),
(2,38,-1,true),
(2,39,-1,true),
(2,40,-1,true),
(2,41,-1,true),
(2,42,-1,true),
(2,43,-1,true),
(2,44,-1,true),
(2,45,-1,true),
(2,46,-1,true),
(2,47,-1,true),
(2,48,-1,true),
(2,49,-1,true),
(2,52,-1,true),
(2,53,-1,true),
(2,54,-1,true),
(2,55,-1,true),
(2,56,-1,true),
(2,57,-1,true),
(2,58,-1,true),
(2,59,-1,true),
(2,60,-1,true),
(2,61,-1,true),
(2,62,-1,true),
(2,63,9,true),
(2,64,8,true),
(2,65,7,true),
(2,66,6,true),
(2,67,5,true),
(2,68,4,true),
(2,69,3,true),
(2,70,2,true),
(2,95,2,true),
(2,96,3,false),
(2,97,4,false),
(2,98,5,false),
(2,99,6,false),
(2,100,7,false),
(2,101,8,false),
(2,102,9,false),
(2,132,-1,true),
(2,140,-1,true),
(3,-144,-1,true),
(3,-143,-1,true),
(3,-142,-1,true),
(3,-140,-1,true),
(3,-139,-1,true),
(3,-138,-1,true),
(3,-137,-1,true),
(3,-136,-1,true),
(3,-135,-1,true),
(3,-133,-1,true),
(3,-132,-1,true),
(3,-130,-1,true),
(3,-129,-1,true),
(3,-128,-1,true),
(3,-127,-1,true),
(3,-126,-1,true),
(3,-125,-1,true),
(3,-123,-1,true),
(3,-122,-1,true),
(3,-121,-1,true),
(3,-110,-1,true),
(3,-108,-1,true),
(3,-107,-1,true),
(3,-104,-1,true),
(3,-103,-1,true),
(3,-102,-1,true),
(3,-101,9,true),
(3,-100,8,false),
(3,-99,7,false),
(3,-98,6,true),
(3,-97,5,true),
(3,-95,3,true),
(3,-94,2,true),
(3,-69,2,true),
(3,-68,3,false),
(3,-67,4,true),
(3,-66,5,true),
(3,-65,6,true),
(3,-63,8,true),
(3,-62,9,false),
(3,-60,-1,true),
(3,-59,-1,true),
(3,-58,-1,true),
(3,-56,-1,true),
(3,-55,-1,true),
(3,-54,-1,true),
(3,-52,-1,true),
(3,-49,-1,true),
(3,-25,-1,true),
(3,-24,-1,true),
(3,-22,-1,true),
(3,-21,-1,true),
(3,-19,9,true),
(3,-18,8,true),
(3,-16,6,true),
(3,-15,5,true),
(3,-13,3,true),
(3,-12,2,true),
(3,12,2,true),
(3,13,3,false),
(3,14,4,false),
(3,15,5,false),
(3,16,6,false),
(3,17,7,false),
(3,18,8,false),
(3,19,9,false),
(3,49,-1,true),
(3,52,-1,true),
(3,63,9,false),
(3,64,8,false),
(3,65,7,false),
(3,66,6,false),
(3,67,5,false),
(3,68,4,false),
(3,69,3,false),
(3,70,2,true),
(3,95,2,true),
(3,96,3,false),
(3,97,4,false),
(3,98,5,false),
(3,99,6,false),
(3,100,7,false),
(3,101,8,false),
(3,102,9,false),
(3,132,-1,true),
(3,135,-1,true),
(3,136,-1,true),
(3,137,-1,true),
(3,140,-1,true),
(4,-145,-1,true),
(4,-120,-1,true),
(4,-110,-1,true),
(4,-106,-1,true),
(4,-105,-1,true),
(4,-100,8,true),
(4,-99,7,true),
(4,-95,3,true),
(4,-94,2,true),
(4,-69,2,true),
(4,-68,3,true),
(4,-62,9,true),
(4,-61,-1,true),
(4,-53,-1,true),
(4,-52,-1,true),
(4,-49,-1,true),
(4,-26,-1,true),
(4,-22,-1,true);

INSERT INTO shop.land_proximity (x, y, distance_to_plaza, adjacent_to_road) VALUES
(4,-21,-1,true),
(4,-19,9,true),
(4,-18,8,true),
(4,-16,6,true),
(4,-15,5,true),
(4,12,2,true),
(4,13,3,false),
(4,14,4,false),
(4,15,5,false),
(4,16,6,false),
(4,17,7,false),
(4,18,8,false),
(4,19,9,false),
(4,49,-1,true),
(4,52,-1,true),
(4,63,9,false),
(4,64,8,false),
(4,65,7,false),
(4,66,6,false),
(4,67,5,false),
(4,68,4,false),
(4,69,3,false),
(4,70,2,true),
(4,95,2,true),
(4,96,3,false),
(4,97,4,false),
(4,98,5,false),
(4,99,6,false),
(4,100,7,false),
(4,101,8,false),
(4,102,9,false),
(4,132,-1,true),
(4,135,-1,true),
(4,137,-1,true),
(4,140,-1,true),
(5,-145,-1,true),
(5,-143,-1,true),
(5,-142,-1,true),
(5,-140,-1,true),
(5,-139,-1,true),
(5,-138,-1,true),
(5,-137,-1,true),
(5,-136,-1,true),
(5,-135,-1,true),
(5,-133,8,true),
(5,-132,8,true),
(5,-130,-1,true),
(5,-129,-1,true),
(5,-128,-1,true),
(5,-127,-1,true),
(5,-126,-1,true),
(5,-125,-1,true),
(5,-123,-1,true),
(5,-122,-1,true),
(5,-120,-1,true),
(5,-110,-1,true),
(5,-108,-1,true),
(5,-103,-1,true),
(5,-102,-1,true),
(5,-97,5,true),
(5,-95,3,true),
(5,-94,2,true),
(5,-69,2,true),
(5,-68,3,true),
(5,-66,5,true),
(5,-65,6,true),
(5,-64,7,true),
(5,-62,9,true),
(5,-61,-1,true),
(5,-59,-1,true),
(5,-58,-1,true),
(5,-57,-1,true),
(5,-56,-1,true),
(5,-55,-1,true),
(5,-53,-1,true),
(5,-52,-1,true),
(5,-49,-1,true),
(5,-26,-1,true),
(5,-25,-1,true),
(5,-24,-1,true),
(5,-22,-1,true),
(5,-21,-1,true),
(5,-19,9,true),
(5,-18,8,true),
(5,-16,6,true),
(5,-15,5,true),
(5,-13,3,true),
(5,-12,2,true),
(5,12,2,true),
(5,13,3,false),
(5,14,4,false),
(5,15,5,false),
(5,16,6,false),
(5,17,7,false),
(5,18,8,false),
(5,19,9,false),
(5,49,-1,true),
(5,52,-1,true),
(5,63,9,false),
(5,64,8,false),
(5,65,7,false),
(5,66,6,false),
(5,67,5,false),
(5,68,4,false),
(5,69,3,false),
(5,70,2,true),
(5,95,2,true),
(5,96,3,false),
(5,97,4,false),
(5,98,5,false),
(5,99,6,false),
(5,100,7,false),
(5,101,8,false),
(5,102,9,false),
(5,132,-1,true),
(5,135,-1,true),
(5,137,-1,true),
(5,140,-1,true),
(6,-145,-1,true),
(6,-143,-1,true),
(6,-142,-1,true),
(6,-140,-1,true),
(6,-138,-1,true),
(6,-137,-1,true),
(6,-136,-1,true),
(6,-135,9,true),
(6,-133,7,true),
(6,-132,7,true),
(6,-130,9,true),
(6,-129,-1,true),
(6,-128,-1,true),
(6,-127,-1,true),
(6,-125,-1,true),
(6,-123,-1,true),
(6,-122,-1,true),
(6,-120,-1,true),
(6,-110,-1,true),
(6,-108,-1,true),
(6,-107,-1,true),
(6,-106,-1,true),
(6,-105,-1,true),
(6,-104,-1,true),
(6,-101,9,true),
(6,-100,8,true),
(6,-99,7,true),
(6,-98,6,true),
(6,-97,5,true),
(6,-95,3,true),
(6,-94,2,true),
(6,-69,2,true),
(6,-68,3,true),
(6,-66,5,true),
(6,-65,6,false),
(6,-64,7,true),
(6,-62,9,true),
(6,-61,-1,true),
(6,-59,-1,true),
(6,-55,-1,true),
(6,-53,-1,true),
(6,-52,-1,true),
(6,-49,-1,true),
(6,-27,-1,true),
(6,-22,-1,true),
(6,-21,-1,true),
(6,-19,9,true),
(6,-18,8,true),
(6,-13,3,true),
(6,-12,2,true),
(6,12,2,true),
(6,13,3,false),
(6,14,4,false),
(6,15,5,false),
(6,16,6,false),
(6,17,7,false),
(6,18,8,false),
(6,19,9,false),
(6,49,-1,true),
(6,52,-1,true),
(6,63,9,false),
(6,64,8,false),
(6,65,7,false),
(6,66,6,false),
(6,67,5,false),
(6,68,4,false),
(6,69,3,false),
(6,70,2,true),
(6,95,2,true),
(6,96,3,false),
(6,97,4,false),
(6,98,5,false),
(6,99,6,false),
(6,100,7,false),
(6,101,8,false),
(6,102,9,false),
(6,132,-1,true),
(6,135,-1,true),
(6,137,-1,true),
(6,140,-1,true),
(7,-145,-1,true),
(7,-143,-1,true),
(7,-142,-1,true),
(7,-140,-1,true),
(7,-139,-1,true),
(7,-126,-1,true),
(7,-125,-1,true),
(7,-123,-1,true),
(7,-122,-1,true),
(7,-120,-1,true),
(7,-110,-1,true),
(7,-108,-1,true),
(7,-107,-1,true),
(7,-104,-1,true),
(7,-103,-1,true),
(7,-102,-1,true),
(7,-101,9,true),
(7,-100,8,false),
(7,-99,7,false),
(7,-98,6,true),
(7,-97,5,true),
(7,-95,3,true),
(7,-94,2,true),
(7,-69,2,true),
(7,-68,3,true),
(7,-66,5,true),
(7,-65,6,false),
(7,-64,7,true),
(7,-59,-1,true),
(7,-55,-1,true),
(7,-49,-1,true),
(7,-27,-1,true),
(7,-25,-1,true),
(7,-24,-1,true),
(7,-22,-1,true),
(7,-21,-1,true),
(7,-19,9,true),
(7,-18,8,true),
(7,-16,6,true),
(7,-15,5,true),
(7,-13,3,true),
(7,-12,2,true),
(7,12,2,true),
(7,13,3,false),
(7,14,4,false),
(7,15,5,false),
(7,16,6,false),
(7,17,7,false),
(7,18,8,false),
(7,19,9,false),
(7,49,-1,true),
(7,52,-1,true),
(7,63,9,false),
(7,64,8,false),
(7,65,7,false),
(7,66,6,false),
(7,67,5,false),
(7,68,4,false),
(7,69,3,false),
(7,70,2,true),
(7,95,2,true),
(7,96,3,false),
(7,97,4,false),
(7,98,5,false),
(7,99,6,false),
(7,100,7,false),
(7,101,8,false),
(7,102,9,false),
(7,132,-1,true),
(7,135,-1,true),
(7,137,-1,true),
(7,140,-1,true),
(8,-145,-1,true),
(8,-143,-1,true),
(8,-142,-1,true),
(8,-140,-1,true),
(8,-139,-1,true),
(8,-137,9,true),
(8,-136,8,true),
(8,-135,7,true),
(8,-134,6,true),
(8,-133,5,true),
(8,-132,5,true),
(8,-131,6,true),
(8,-130,7,true),
(8,-129,8,true),
(8,-128,9,true),
(8,-126,-1,true),
(8,-125,-1,true),
(8,-123,-1,true),
(8,-122,-1,true),
(8,-120,-1,true),
(8,-110,-1,true),
(8,-106,-1,true),
(8,-105,-1,true),
(8,-100,8,true),
(8,-99,7,true),
(8,-95,3,true),
(8,-94,2,true),
(8,-69,2,true),
(8,-68,3,true),
(8,-66,5,true),
(8,-65,6,false),
(8,-64,7,true),
(8,-62,9,true),
(8,-61,-1,true),
(8,-59,-1,true),
(8,-55,-1,true),
(8,-53,-1,true),
(8,-52,-1,true),
(8,-49,-1,true),
(8,-27,-1,true),
(8,-26,-1,true),
(8,-25,-1,true),
(8,-24,-1,true),
(8,-22,-1,true),
(8,-21,-1,true),
(8,-16,6,true),
(8,-15,5,true),
(8,-13,3,true),
(8,-12,2,true),
(8,12,2,true),
(8,13,3,false),
(8,14,4,false),
(8,15,5,false),
(8,16,6,false),
(8,17,7,false),
(8,18,8,false),
(8,19,9,false),
(8,49,-1,true),
(8,52,-1,true),
(8,63,9,false),
(8,64,8,false),
(8,65,7,false),
(8,66,6,false),
(8,67,5,false),
(8,68,4,false),
(8,69,3,false),
(8,70,2,true),
(8,95,2,true),
(8,96,3,false),
(8,97,4,false),
(8,98,5,false),
(8,99,6,false),
(8,100,7,false),
(8,101,8,false),
(8,102,9,false),
(8,132,-1,true),
(8,135,-1,true),
(8,137,-1,true),
(8,140,-1,true),
(9,-145,-1,true),
(9,-143,-1,true),
(9,-142,-1,true),
(9,-140,-1,true),
(9,-139,-1,true),
(9,-137,8,true),
(9,-136,7,true),
(9,-135,6,true),
(9,-134,5,true),
(9,-133,4,true),
(9,-132,4,true),
(9,-131,5,true),
(9,-130,6,true),
(9,-129,7,true),
(9,-128,8,true),
(9,-126,-1,true),
(9,-125,-1,true),
(9,-123,-1,true),
(9,-122,-1,true),
(9,-120,-1,true),
(9,-110,-1,true),
(9,-108,-1,true),
(9,-103,-1,true),
(9,-102,-1,true),
(9,-97,5,true),
(9,-95,3,true),
(9,-94,2,true),
(9,-69,2,true),
(9,-68,3,true),
(9,-66,5,true),
(9,-65,6,true),
(9,-64,7,true),
(9,-62,9,true),
(9,-61,-1,true),
(9,-59,-1,true),
(9,-58,-1,true),
(9,-57,-1,true),
(9,-56,-1,true),
(9,-55,-1,true),
(9,-53,-1,true),
(9,-52,-1,true),
(9,-49,-1,true),
(9,-28,-1,true),
(9,-22,-1,true),
(9,-21,-1,true),
(9,-19,9,true),
(9,-18,8,true),
(9,-16,6,true),
(9,-15,5,true),
(9,-13,3,true),
(9,-12,2,true),
(9,12,2,true),
(9,13,3,false),
(9,14,4,false),
(9,15,5,false),
(9,16,6,false),
(9,17,7,false),
(9,18,8,false),
(9,19,9,false),
(9,49,-1,true),
(9,52,-1,true),
(9,63,9,false),
(9,64,8,false),
(9,65,7,false),
(9,66,6,false),
(9,67,5,false),
(9,68,4,false),
(9,69,3,false),
(9,70,2,true),
(9,95,2,true),
(9,96,3,false),
(9,97,4,false),
(9,98,5,false),
(9,99,6,false),
(9,100,7,false),
(9,101,8,false),
(9,102,9,false),
(9,132,-1,true),
(9,135,-1,true),
(9,137,-1,true),
(9,140,-1,true),
(10,-145,-1,true),
(10,-140,-1,true),
(10,-139,9,true),
(10,-137,7,true),
(10,-128,7,true),
(10,-126,9,true),
(10,-125,-1,true),
(10,-120,-1,true),
(10,-110,-1,true),
(10,-108,-1,true),
(10,-107,-1,true),
(10,-106,-1,true),
(10,-105,-1,true),
(10,-104,-1,true),
(10,-101,9,true),
(10,-100,8,true),
(10,-99,7,true),
(10,-98,6,true),
(10,-97,5,true),
(10,-95,3,true),
(10,-94,2,true),
(10,-62,9,true),
(10,-61,-1,true),
(10,-53,-1,true),
(10,-52,-1,true),
(10,-49,-1,true),
(10,-28,-1,true),
(10,-26,-1,true),
(10,-25,-1,true),
(10,-24,-1,true),
(10,-19,9,true),
(10,-18,8,true),
(10,-16,6,true),
(10,-15,5,true),
(10,-13,3,true),
(10,-12,2,true),
(10,12,2,true),
(10,13,3,false),
(10,14,4,false),
(10,15,5,false),
(10,16,6,false),
(10,17,7,false),
(10,18,8,false),
(10,19,9,false),
(10,49,-1,true),
(10,52,-1,true),
(10,63,9,false),
(10,64,8,false),
(10,65,7,false),
(10,66,6,false),
(10,67,5,false),
(10,68,4,false),
(10,69,3,false),
(10,70,2,true),
(10,95,2,true),
(10,96,3,false),
(10,97,4,false),
(10,98,5,false),
(10,99,6,false),
(10,100,7,false),
(10,101,8,false),
(10,102,9,false),
(10,132,-1,true),
(10,135,-1,true),
(10,137,-1,true),
(10,140,-1,true),
(11,-145,-1,true),
(11,-143,-1,true),
(11,-142,-1,true),
(11,-140,9,true),
(11,-139,8,true),
(11,-137,6,true),
(11,-135,4,true),
(11,-134,3,true),
(11,-133,2,true),
(11,-132,2,true),
(11,-131,3,true),
(11,-130,4,true),
(11,-128,6,true),
(11,-126,8,true),
(11,-125,9,true),
(11,-123,-1,true),
(11,-122,-1,true),
(11,-120,-1,true),
(11,-110,-1,true),
(11,-108,-1,true),
(11,-107,-1,true),
(11,-104,-1,true),
(11,-103,-1,true),
(11,-102,-1,true),
(11,-101,-1,true),
(11,-100,9,false),
(11,-99,8,false),
(11,-98,7,true),
(11,-97,6,true),
(11,-69,3,true),
(11,-68,4,true),
(11,-66,6,true),
(11,-65,7,true),
(11,-64,8,true),
(11,-63,9,true),
(11,-60,-1,true),
(11,-59,-1,true),
(11,-58,-1,true),
(11,-56,-1,true),
(11,-55,-1,true),
(11,-54,-1,true),
(11,-52,-1,true),
(11,-49,-1,true),
(11,-28,-1,true),
(11,-27,-1,true),
(11,-26,-1,true),
(11,-25,-1,true),
(11,-24,-1,true),
(11,-22,-1,true),
(11,-21,-1,true),
(11,-19,-1,true),
(11,-18,9,true),
(11,-16,7,true),
(11,-15,6,true),
(11,-13,4,true),
(11,-12,3,true),
(11,12,3,true),
(11,13,4,false),
(11,14,5,false),
(11,15,6,false),
(11,16,7,false),
(11,17,8,false),
(11,18,9,false),
(11,49,-1,true),
(11,52,-1,true),
(11,64,9,false),
(11,65,8,false),
(11,66,7,false),
(11,67,6,false),
(11,68,5,false),
(11,69,4,false),
(11,70,3,true),
(11,95,3,true),
(11,96,4,false),
(11,97,5,false),
(11,98,6,false),
(11,99,7,false),
(11,100,8,false),
(11,101,9,false),
(11,132,-1,true),
(11,135,-1,true),
(11,137,-1,true),
(11,140,-1,true),
(12,-145,-1,true),
(12,-143,-1,true),
(12,-142,-1,true),
(12,-140,8,true),
(12,-139,7,true),
(12,-137,5,true),
(12,-135,3,true),
(12,-134,2,true),
(12,-133,1,true),
(12,-132,1,true),
(12,-131,2,true),
(12,-130,3,true),
(12,-128,5,true),
(12,-126,7,true),
(12,-125,8,true),
(12,-123,-1,true),
(12,-122,-1,true),
(12,-120,-1,true),
(12,-110,-1,true),
(12,-106,-1,true),
(12,-105,-1,true),
(12,-100,-1,true),
(12,-99,9,true),
(12,-95,5,true),
(12,-94,4,true),
(12,-69,4,true),
(12,-68,5,true),
(12,-66,7,true),
(12,-65,8,true),
(12,-64,9,true),
(12,-63,-1,true),
(12,-62,-1,true),
(12,-61,-1,true),
(12,-60,-1,true),
(12,-59,-1,true),
(12,-58,-1,true),
(12,-56,-1,true),
(12,-55,-1,true),
(12,-54,-1,true),
(12,-53,-1,true),
(12,-52,-1,true),
(12,-49,-1,true),
(12,-29,-1,true),
(12,-22,-1,true),
(12,-21,-1,true),
(12,-19,-1,true),
(12,-18,-1,true),
(12,-16,8,true),
(12,-15,7,true),
(12,12,4,true),
(12,13,5,false),
(12,14,6,false),
(12,15,7,false),
(12,16,8,false),
(12,17,9,false),
(12,49,-1,true),
(12,52,-1,true),
(12,65,9,false),
(12,66,8,false),
(12,67,7,false),
(12,68,6,false),
(12,69,5,false),
(12,70,4,true),
(12,95,4,true),
(12,96,5,false),
(12,97,6,false),
(12,98,7,false),
(12,99,8,false),
(12,100,9,false),
(12,132,-1,true),
(12,135,-1,true),
(12,137,-1,true),
(12,140,-1,true),
(13,-150,-1,true),
(13,-149,-1,true),
(13,-148,-1,true),
(13,-147,-1,true),
(13,-146,-1,true),
(13,-145,-1,true),
(13,-143,-1,true),
(13,-142,9,true),
(13,-140,7,true),
(13,-139,6,true),
(13,-137,4,true),
(13,-135,2,true),
(13,-130,2,true),
(13,-128,4,true),
(13,-126,6,true),
(13,-125,7,true),
(13,-123,9,true),
(13,-122,-1,true),
(13,-120,-1,true),
(13,-119,-1,true),
(13,-118,-1,true),
(13,-117,-1,true),
(13,-116,-1,true),
(13,-115,-1,true),
(13,-114,-1,true),
(13,-113,-1,true),
(13,-112,-1,true),
(13,-111,-1,true),
(13,-110,-1,true),
(13,-108,-1,true),
(13,-103,-1,true),
(13,-102,-1,true),
(13,-97,8,true),
(13,-95,6,true),
(13,-94,5,false),
(13,-93,4,true),
(13,-92,3,true),
(13,-91,2,true),
(13,-90,2,true),
(13,-89,2,true),
(13,-88,2,true),
(13,-86,2,true),
(13,-85,2,true),
(13,-84,2,true),
(13,-83,2,true),
(13,-81,2,true),
(13,-80,2,true),
(13,-78,2,true),
(13,-77,2,true),
(13,-75,2,true),
(13,-74,2,true),
(13,-73,2,true),
(13,-72,2,true),
(13,-71,3,true),
(13,-70,4,true),
(13,-69,5,false),
(13,-68,6,true),
(13,-49,-1,true),
(13,-29,-1,true),
(13,-27,-1,true),
(13,-26,-1,true),
(13,-25,-1,true),
(13,-24,-1,true),
(13,-22,-1,true),
(13,-21,-1,true),
(13,-19,-1,true),
(13,-18,-1,true),
(13,-16,9,true),
(13,-15,8,true),
(13,-13,6,true),
(13,-12,5,true),
(13,-10,3,true),
(13,-9,2,true),
(13,-8,2,true),
(13,-7,2,true),
(13,-6,2,true),
(13,-5,2,true),
(13,-4,2,true),
(13,-2,2,true),
(13,-1,2,true),
(13,2,2,true),
(13,3,2,true),
(13,4,2,true),
(13,5,2,true),
(13,6,2,true),
(13,7,2,true),
(13,8,2,true),
(13,9,2,true),
(13,10,3,true),
(13,11,4,true),
(13,12,5,false),
(13,13,6,false),
(13,14,7,false),
(13,15,8,false),
(13,16,9,false),
(13,49,-1,true),
(13,52,-1,true),
(13,66,9,false),
(13,67,8,false),
(13,68,7,false),
(13,69,6,false),
(13,70,5,false),
(13,71,4,true),
(13,72,3,true),
(13,73,2,true),
(13,74,2,true),
(13,75,2,true),
(13,76,2,true),
(13,77,2,true),
(13,78,2,true),
(13,79,2,true),
(13,80,2,true),
(13,81,2,true),
(13,82,2,true),
(13,83,2,true),
(13,84,2,true),
(13,85,2,true),
(13,86,2,true),
(13,87,2,true),
(13,88,2,true),
(13,89,2,true),
(13,90,2,true),
(13,91,2,true),
(13,92,2,true),
(13,95,5,true),
(13,96,6,false),
(13,97,7,false),
(13,98,8,false),
(13,99,9,false),
(13,132,-1,true),
(13,135,-1,true),
(13,137,-1,true),
(13,140,-1,true),
(14,-143,9,true),
(14,-142,8,true),
(14,-135,1,true),
(14,-130,1,true),
(14,-123,8,true),
(14,-122,9,true),
(14,-108,-1,true),
(14,-107,-1,true),
(14,-106,-1,true),
(14,-105,-1,true),
(14,-104,-1,true),
(14,-101,-1,true),
(14,-100,-1,true),
(14,-99,-1,true),
(14,-98,-1,true),
(14,-97,9,true),
(14,-95,7,true),
(14,-94,6,false),
(14,-93,5,false),
(14,-92,4,false),
(14,-91,3,false),
(14,-90,3,false),
(14,-89,3,true),
(14,-88,3,true),
(14,-86,3,true),
(14,-85,3,true),
(14,-84,3,false),
(14,-83,3,true),
(14,-81,3,true),
(14,-80,3,true),
(14,-78,3,true),
(14,-77,3,true),
(14,-75,3,true),
(14,-74,3,false),
(14,-73,3,false),
(14,-72,3,false),
(14,-71,4,true),
(14,-70,5,false),
(14,-69,6,false),
(14,-68,7,true),
(14,-66,9,true),
(14,-65,-1,true),
(14,-64,-1,true),
(14,-63,-1,true),
(14,-62,-1,true),
(14,-61,-1,true),
(14,-60,-1,true),
(14,-59,-1,true),
(14,-58,-1,true),
(14,-56,-1,true),
(14,-55,-1,true),
(14,-54,-1,true),
(14,-53,-1,true),
(14,-52,-1,true),
(14,-49,-1,true),
(14,-29,-1,true),
(14,-28,-1,true),
(14,-27,-1,true),
(14,-26,-1,true),
(14,-25,-1,true),
(14,-24,-1,true),
(14,-22,-1,true),
(14,-21,-1,true),
(14,-19,-1,true),
(14,-18,-1,true),
(14,-16,-1,true),
(14,-15,9,true),
(14,-13,7,true),
(14,-12,6,true),
(14,-10,4,true),
(14,-9,3,true),
(14,-8,3,true),
(14,-7,3,true),
(14,-6,3,true),
(14,-5,3,true),
(14,-4,3,true),
(14,-2,3,true),
(14,-1,3,true),
(14,2,3,true),
(14,3,3,false),
(14,4,3,false),
(14,5,3,false),
(14,6,3,false),
(14,7,3,false),
(14,8,3,false),
(14,9,3,false),
(14,10,4,false),
(14,11,5,false),
(14,12,6,false),
(14,13,7,false),
(14,14,8,false),
(14,15,9,false),
(14,49,-1,true),
(14,52,-1,true),
(14,67,9,false),
(14,68,8,false),
(14,69,7,false),
(14,70,6,false),
(14,71,5,false),
(14,72,4,false),
(14,73,3,false),
(14,74,3,false),
(14,75,3,false),
(14,76,3,false),
(14,77,3,false),
(14,78,3,false),
(14,79,3,false),
(14,80,3,false),
(14,81,3,false),
(14,82,3,false),
(14,83,3,false),
(14,84,3,false),
(14,85,3,false),
(14,86,3,false),
(14,87,3,false),
(14,88,3,false),
(14,89,3,false),
(14,90,3,false),
(14,91,3,false),
(14,92,3,true),
(14,95,6,true),
(14,96,7,false),
(14,97,8,false),
(14,98,9,false),
(14,132,-1,true),
(14,135,-1,true),
(14,137,-1,true),
(14,140,-1,true),
(15,-149,-1,true),
(15,-148,-1,true),
(15,-147,-1,true),
(15,-146,-1,true),
(15,-145,-1,true),
(15,-143,9,true),
(15,-142,8,true),
(15,-140,6,true),
(15,-139,5,true),
(15,-137,3,true),
(15,-136,2,true),
(15,-135,1,true),
(15,-130,1,true),
(15,-129,2,true),
(15,-128,3,true),
(15,-126,5,true),
(15,-125,6,true),
(15,-123,8,true),
(15,-122,9,true),
(15,-120,-1,true),
(15,-119,-1,true),
(15,-118,-1,true),
(15,-117,-1,true),
(15,-116,-1,true),
(15,-115,-1,true),
(15,-114,-1,true),
(15,-113,-1,true),
(15,-112,-1,true),
(15,-111,-1,true),
(15,-110,-1,true),
(15,-108,-1,true),
(15,-107,-1,true),
(15,-104,-1,true),
(15,-103,-1,true),
(15,-102,-1,true),
(15,-101,-1,true),
(15,-98,-1,true),
(15,-97,-1,true),
(15,-95,8,true),
(15,-94,7,false),
(15,-93,6,false),
(15,-92,5,false),
(15,-91,4,false),
(15,-90,4,true),
(15,-84,4,true),
(15,-83,4,true),
(15,-81,4,true),
(15,-80,4,true),
(15,-78,4,true),
(15,-77,4,true),
(15,-75,4,true),
(15,-74,4,false),
(15,-73,4,true),
(15,-72,4,true),
(15,-70,6,true),
(15,-69,7,false),
(15,-68,8,true),
(15,-66,-1,true),
(15,-64,-1,true),
(15,-63,-1,true),
(15,-62,-1,true),
(15,-61,-1,true),
(15,-60,-1,true),
(15,-59,-1,true),
(15,-58,-1,true),
(15,-56,-1,true),
(15,-55,-1,true),
(15,-54,-1,true),
(15,-52,-1,true),
(15,-49,-1,true),
(15,-30,-1,true),
(15,-22,-1,true),
(15,-21,-1,true),
(15,-19,-1,true),
(15,-18,-1,true),
(15,2,4,true),
(15,3,4,false),
(15,4,4,false),
(15,5,4,false),
(15,6,4,false),
(15,7,4,false),
(15,8,4,false),
(15,9,4,false),
(15,10,5,false),
(15,11,6,false),
(15,12,7,false),
(15,13,8,false);

INSERT INTO shop.land_proximity (x, y, distance_to_plaza, adjacent_to_road) VALUES
(15,14,9,false),
(15,49,-1,true),
(15,52,-1,true),
(15,68,9,false),
(15,69,8,false),
(15,70,7,false),
(15,71,6,false),
(15,72,5,false),
(15,73,4,false),
(15,74,4,false),
(15,75,4,false),
(15,76,4,false),
(15,77,4,false),
(15,78,4,false),
(15,79,4,false),
(15,80,4,false),
(15,81,4,false),
(15,82,4,false),
(15,83,4,false),
(15,84,4,false),
(15,85,4,false),
(15,86,4,false),
(15,87,4,false),
(15,88,4,false),
(15,89,4,false),
(15,90,4,false),
(15,91,4,false),
(15,92,4,true),
(15,95,7,true),
(15,96,8,false),
(15,97,9,false),
(15,132,-1,true),
(15,135,-1,true),
(15,137,-1,true),
(15,140,-1,true),
(16,-149,-1,true),
(16,-145,-1,true),
(16,-143,-1,true),
(16,-142,9,true),
(16,-140,7,true),
(16,-139,6,true),
(16,-126,6,true),
(16,-125,7,true),
(16,-123,9,true),
(16,-122,-1,true),
(16,-120,-1,true),
(16,-110,-1,true),
(16,-106,-1,true),
(16,-105,-1,true),
(16,-100,-1,true),
(16,-99,-1,true),
(16,-95,9,true),
(16,-94,8,false),
(16,-93,7,false),
(16,-92,6,false),
(16,-91,5,false),
(16,-90,5,true),
(16,-88,5,true),
(16,-87,5,true),
(16,-86,5,true),
(16,-84,5,true),
(16,-83,5,true),
(16,-81,5,true),
(16,-80,5,true),
(16,-78,5,true),
(16,-77,5,true),
(16,-75,5,true),
(16,-74,5,true),
(16,-70,7,true),
(16,-69,8,false),
(16,-68,9,true),
(16,-66,-1,true),
(16,-65,-1,true),
(16,-53,-1,true),
(16,-52,-1,true),
(16,-49,-1,true),
(16,-30,-1,true),
(16,-28,-1,true),
(16,-27,-1,true),
(16,-25,-1,true),
(16,-24,-1,true),
(16,-22,-1,true),
(16,-21,-1,true),
(16,-19,-1,true),
(16,-18,-1,true),
(16,-16,-1,true),
(16,-15,-1,true),
(16,-13,9,true),
(16,-12,8,true),
(16,-11,7,true),
(16,-10,6,true),
(16,-9,5,true),
(16,-8,5,true),
(16,-7,5,true),
(16,-6,5,true),
(16,-4,5,true),
(16,-3,5,true),
(16,-2,5,true),
(16,-1,5,true),
(16,2,5,true),
(16,3,5,false),
(16,4,5,false),
(16,5,5,false),
(16,6,5,false),
(16,7,5,false),
(16,8,5,false),
(16,9,5,false),
(16,10,6,false),
(16,11,7,false),
(16,12,8,false),
(16,13,9,false),
(16,49,-1,true),
(16,52,-1,true),
(16,69,9,false),
(16,70,8,false),
(16,71,7,false),
(16,72,6,false),
(16,73,5,false),
(16,74,5,false),
(16,75,5,false),
(16,76,5,false),
(16,77,5,false),
(16,78,5,false),
(16,79,5,false),
(16,80,5,false),
(16,81,5,false),
(16,82,5,false),
(16,83,5,false),
(16,84,5,false),
(16,85,5,false),
(16,86,5,false),
(16,87,5,false),
(16,88,5,false),
(16,89,5,false),
(16,90,5,false),
(16,91,5,false),
(16,92,5,true),
(16,95,8,true),
(16,96,9,false),
(16,132,-1,true),
(16,135,-1,true),
(16,137,-1,true),
(16,140,-1,true),
(17,-149,-1,true),
(17,-145,-1,true),
(17,-143,-1,true),
(17,-142,-1,true),
(17,-140,8,true),
(17,-139,7,false),
(17,-138,6,true),
(17,-137,5,true),
(17,-136,4,true),
(17,-135,3,true),
(17,-134,2,true),
(17,-133,1,true),
(17,-132,1,true),
(17,-131,2,true),
(17,-130,3,true),
(17,-129,4,true),
(17,-128,5,true),
(17,-127,6,true),
(17,-126,7,false),
(17,-125,8,true),
(17,-123,-1,true),
(17,-122,-1,true),
(17,-120,-1,true),
(17,-110,-1,true),
(17,-108,-1,true),
(17,-103,-1,true),
(17,-102,-1,true),
(17,-97,-1,true),
(17,-95,-1,true),
(17,-94,9,false),
(17,-93,8,false),
(17,-92,7,false),
(17,-91,6,false),
(17,-90,6,true),
(17,-88,6,true),
(17,-87,6,false),
(17,-86,6,true),
(17,-84,6,true),
(17,-83,6,true),
(17,-81,6,true),
(17,-80,6,true),
(17,-78,6,true),
(17,-77,6,true),
(17,-75,6,true),
(17,-74,6,false),
(17,-73,6,true),
(17,-72,6,true),
(17,-70,8,true),
(17,-69,9,false),
(17,-68,-1,true),
(17,-66,-1,true),
(17,-65,-1,true),
(17,-63,-1,true),
(17,-62,-1,true),
(17,-61,-1,true),
(17,-60,-1,true),
(17,-59,-1,true),
(17,-58,-1,true),
(17,-57,-1,true),
(17,-56,-1,true),
(17,-55,-1,true),
(17,-53,-1,true),
(17,-52,-1,true),
(17,-49,-1,true),
(17,-30,-1,true),
(17,-28,-1,true),
(17,-27,-1,true),
(17,-25,-1,true),
(17,-24,-1,true),
(17,-22,-1,true),
(17,-21,-1,true),
(17,-19,-1,true),
(17,-18,-1,true),
(17,-16,-1,true),
(17,-15,-1,true),
(17,-13,-1,true),
(17,-12,9,true),
(17,-11,8,true),
(17,-10,7,true),
(17,-9,6,true),
(17,-8,6,true),
(17,-7,6,true),
(17,-6,6,true),
(17,-4,6,true),
(17,-3,6,true),
(17,-2,6,true),
(17,-1,6,true),
(17,2,6,true),
(17,3,6,false),
(17,4,6,false),
(17,5,6,false),
(17,6,6,false),
(17,7,6,false),
(17,8,6,false),
(17,9,6,false),
(17,10,7,false),
(17,11,8,false),
(17,12,9,false),
(17,49,-1,true),
(17,52,-1,true),
(17,70,9,false),
(17,71,8,false),
(17,72,7,false),
(17,73,6,false),
(17,74,6,false),
(17,75,6,false),
(17,76,6,false),
(17,77,6,false),
(17,78,6,false),
(17,79,6,false),
(17,80,6,false),
(17,81,6,false),
(17,82,6,false),
(17,83,6,false),
(17,84,6,false),
(17,85,6,false),
(17,86,6,false),
(17,87,6,false),
(17,88,6,false),
(17,89,6,false),
(17,90,6,false),
(17,91,6,false),
(17,92,6,true),
(17,95,9,true),
(17,120,-1,true),
(17,121,-1,true),
(17,122,-1,true),
(17,123,-1,true),
(17,124,-1,true),
(17,125,-1,true),
(17,126,-1,true),
(17,127,-1,true),
(17,128,-1,true),
(17,129,-1,true),
(17,130,-1,true),
(17,131,-1,true),
(17,132,-1,true),
(17,135,-1,true),
(17,137,-1,true),
(17,140,-1,true),
(18,-149,-1,true),
(18,-145,-1,true),
(18,-143,-1,true),
(18,-142,-1,true),
(18,-140,9,true),
(18,-139,8,true),
(18,-138,7,true),
(18,-137,6,true),
(18,-136,5,true),
(18,-135,4,true),
(18,-134,3,true),
(18,-133,2,true),
(18,-132,2,true),
(18,-131,3,true),
(18,-130,4,true),
(18,-129,5,true),
(18,-128,6,true),
(18,-127,7,true),
(18,-126,8,true),
(18,-125,9,true),
(18,-123,-1,true),
(18,-122,-1,true),
(18,-120,-1,true),
(18,-117,-1,true),
(18,-110,-1,true),
(18,-108,-1,true),
(18,-107,-1,true),
(18,-106,-1,true),
(18,-105,-1,true),
(18,-104,-1,true),
(18,-101,-1,true),
(18,-100,-1,true),
(18,-99,-1,true),
(18,-98,-1,true),
(18,-97,-1,true),
(18,-95,-1,true),
(18,-93,9,false),
(18,-92,8,false),
(18,-91,7,false),
(18,-90,7,true),
(18,-88,7,true),
(18,-87,7,false),
(18,-86,7,true),
(18,-84,7,true),
(18,-83,7,true),
(18,-81,7,true),
(18,-80,7,true),
(18,-78,7,true),
(18,-77,7,true),
(18,-75,7,true),
(18,-74,7,false),
(18,-73,7,false),
(18,-72,7,true),
(18,-70,9,true),
(18,-69,-1,true),
(18,-68,-1,true),
(18,-66,-1,true),
(18,-65,-1,true),
(18,-63,-1,true),
(18,-55,-1,true),
(18,-53,-1,true),
(18,-52,-1,true),
(18,-49,-1,true),
(18,-30,-1,true),
(18,-25,-1,true),
(18,-24,-1,true),
(18,-22,-1,true),
(18,-21,-1,true),
(18,2,7,true),
(18,3,7,false),
(18,4,7,false),
(18,5,7,false),
(18,6,7,false),
(18,7,7,false),
(18,8,7,false),
(18,9,7,false),
(18,10,8,false),
(18,11,9,false),
(18,49,-1,true),
(18,52,-1,true),
(18,71,9,false),
(18,72,8,false),
(18,73,7,false),
(18,74,7,false),
(18,75,7,false),
(18,76,7,false),
(18,77,7,false),
(18,78,7,false),
(18,79,7,false),
(18,80,7,false),
(18,81,7,false),
(18,82,7,false),
(18,83,7,false),
(18,84,7,false),
(18,85,7,false),
(18,86,7,false),
(18,87,7,false),
(18,88,7,false),
(18,89,7,false),
(18,90,7,false),
(18,91,7,false),
(18,92,7,true),
(18,95,-1,true),
(18,119,-1,true),
(18,135,-1,true),
(18,137,-1,true),
(18,140,-1,true),
(19,-149,-1,true),
(19,-145,-1,true),
(19,-120,-1,true),
(19,-118,-1,true),
(19,-116,-1,true),
(19,-115,-1,true),
(19,-114,-1,true),
(19,-113,-1,true),
(19,-112,-1,true),
(19,-110,-1,true),
(19,-108,-1,true),
(19,-97,-1,true),
(19,-95,-1,true),
(19,-93,-1,true),
(19,-92,9,true),
(19,-91,8,true),
(19,-90,8,true),
(19,-88,8,true),
(19,-87,8,false),
(19,-86,8,true),
(19,-84,8,true),
(19,-83,8,true),
(19,-81,8,true),
(19,-80,8,true),
(19,-78,8,true),
(19,-77,8,true),
(19,-75,8,true),
(19,-74,8,false),
(19,-73,8,false),
(19,-72,8,true),
(19,-63,-1,true),
(19,-55,-1,true),
(19,-49,-1,true),
(19,-31,-1,true),
(19,-29,-1,true),
(19,-28,-1,true),
(19,-27,-1,true),
(19,-26,-1,true),
(19,-25,-1,true),
(19,-24,-1,true),
(19,-22,-1,true),
(19,-21,-1,true),
(19,-19,-1,true),
(19,-18,-1,true),
(19,-16,-1,true),
(19,-15,-1,true),
(19,-14,-1,true),
(19,-13,-1,true),
(19,-12,-1,true),
(19,-11,-1,true),
(19,-10,9,true),
(19,-9,8,true),
(19,-8,8,true),
(19,-6,8,true),
(19,-5,8,true),
(19,-4,8,true),
(19,-3,8,true),
(19,-2,8,true),
(19,-1,8,true),
(19,2,8,true),
(19,3,8,false),
(19,4,8,false),
(19,5,8,false),
(19,6,8,false),
(19,7,8,false),
(19,8,8,false),
(19,9,8,false),
(19,10,9,false),
(19,49,-1,true),
(19,52,-1,true),
(19,72,9,false),
(19,73,8,false),
(19,74,8,false),
(19,75,8,false),
(19,76,8,false),
(19,77,8,false),
(19,78,8,false),
(19,79,8,false),
(19,80,8,false),
(19,81,8,false),
(19,82,8,false),
(19,83,8,false),
(19,84,8,false),
(19,85,8,false),
(19,86,8,false),
(19,87,8,false),
(19,88,8,false),
(19,89,8,false),
(19,90,8,false),
(19,91,8,false),
(19,92,8,true),
(19,95,-1,true),
(19,119,-1,true),
(19,135,-1,true),
(19,137,-1,true),
(19,140,-1,true),
(20,-149,-1,true),
(20,-145,-1,true),
(20,-143,-1,true),
(20,-142,-1,true),
(20,-141,-1,true),
(20,-140,-1,true),
(20,-139,-1,true),
(20,-138,9,true),
(20,-137,8,true),
(20,-136,7,true),
(20,-135,6,true),
(20,-133,4,true),
(20,-132,4,true),
(20,-130,6,true),
(20,-129,7,true),
(20,-128,8,true),
(20,-127,9,true),
(20,-126,-1,true),
(20,-125,-1,true),
(20,-124,-1,true),
(20,-123,-1,true),
(20,-122,-1,true),
(20,-120,-1,true),
(20,-118,-1,true),
(20,-111,-1,true),
(20,-110,-1,true),
(20,-108,-1,true),
(20,-97,-1,true),
(20,-95,-1,true),
(20,-94,-1,true),
(20,-88,9,true),
(20,-87,9,false),
(20,-86,9,true),
(20,-78,9,true),
(20,-77,9,true),
(20,-75,9,true),
(20,-74,9,true),
(20,-73,9,true),
(20,-72,9,true),
(20,-70,-1,true),
(20,-69,-1,true),
(20,-68,-1,true),
(20,-66,-1,true),
(20,-65,-1,true),
(20,-63,-1,true),
(20,-55,-1,true),
(20,-53,-1,true),
(20,-52,-1,true),
(20,-49,-1,true),
(20,-36,-1,true),
(20,-35,-1,true),
(20,-34,-1,true),
(20,-33,-1,true),
(20,-32,-1,true),
(20,-30,-1,true),
(20,-22,-1,true),
(20,-21,-1,true),
(20,-19,-1,true),
(20,-18,-1,true),
(20,-16,-1,true),
(20,-15,-1,true),
(20,-14,-1,true),
(20,-13,-1,true),
(20,-12,-1,true),
(20,-11,-1,true),
(20,-10,-1,true),
(20,-9,9,true),
(20,-8,9,true),
(20,-6,9,true),
(20,-5,9,true),
(20,-4,9,true),
(20,-3,9,true),
(20,-2,9,true),
(20,-1,9,true),
(20,2,9,true),
(20,3,9,false),
(20,4,9,false),
(20,5,9,false),
(20,6,9,false),
(20,7,9,false),
(20,8,9,false),
(20,9,9,false),
(20,49,-1,true),
(20,52,-1,true),
(20,73,9,false),
(20,74,9,false),
(20,75,9,false),
(20,76,9,false),
(20,77,9,false),
(20,78,9,false),
(20,79,9,false),
(20,80,9,false),
(20,81,9,false),
(20,82,9,false),
(20,83,9,false),
(20,84,9,false),
(20,85,9,false),
(20,86,9,false),
(20,87,9,false),
(20,88,9,false),
(20,89,9,false),
(20,90,9,false),
(20,91,9,false),
(20,92,9,true),
(20,95,-1,true),
(20,119,-1,true),
(20,122,-1,true),
(20,123,-1,true),
(20,124,-1,true),
(20,125,-1,true),
(20,126,-1,true),
(20,127,-1,true),
(20,128,-1,true),
(20,129,-1,true),
(20,130,-1,true),
(20,131,-1,true),
(20,132,-1,true),
(20,133,-1,true),
(20,134,-1,true),
(20,137,-1,true),
(20,140,-1,true),
(21,-149,-1,true),
(21,-145,-1,true),
(21,-143,-1,true),
(21,-142,-1,true),
(21,-141,-1,true),
(21,-140,-1,true),
(21,-139,-1,true),
(21,-138,-1,true),
(21,-137,9,true),
(21,-136,8,true),
(21,-135,7,true),
(21,-133,5,true),
(21,-132,5,true),
(21,-130,7,true),
(21,-129,8,true),
(21,-128,9,true),
(21,-127,-1,true),
(21,-126,-1,true),
(21,-125,-1,true),
(21,-124,-1,true),
(21,-123,-1,true),
(21,-122,-1,true),
(21,-120,-1,true),
(21,-118,-1,true),
(21,-115,-1,true),
(21,-114,-1,true),
(21,-113,-1,true),
(21,-111,-1,true),
(21,-109,-1,true),
(21,-96,-1,true),
(21,-93,-1,true),
(21,-92,-1,true),
(21,-91,-1,true),
(21,-89,-1,true),
(21,-85,-1,true),
(21,-83,-1,true),
(21,-82,-1,true),
(21,-81,-1,true),
(21,-80,-1,true),
(21,-78,-1,true),
(21,-77,-1,true),
(21,-70,-1,true),
(21,-68,-1,true),
(21,-66,-1,true),
(21,-65,-1,true),
(21,-63,-1,true),
(21,-55,-1,true),
(21,-53,-1,true),
(21,-52,-1,true),
(21,-49,-1,true),
(21,-39,-1,true),
(21,-38,-1,true),
(21,-37,-1,true),
(21,-32,-1,true),
(21,-30,-1,true),
(21,-28,-1,true),
(21,-27,-1,true),
(21,-26,-1,true),
(21,-25,-1,true),
(21,-24,-1,true),
(21,-23,-1,true),
(21,-22,-1,true),
(21,2,-1,true),
(21,49,-1,true),
(21,52,-1,true),
(21,92,-1,true),
(21,95,-1,true),
(21,119,-1,true),
(21,122,-1,true),
(21,137,-1,true),
(21,140,-1,true),
(22,-149,-1,true),
(22,-145,-1,true),
(22,-120,-1,true),
(22,-118,-1,true),
(22,-116,-1,true),
(22,-112,-1,true),
(22,-93,-1,true),
(22,-92,-1,true),
(22,-91,-1,true),
(22,-89,-1,true),
(22,-88,-1,true),
(22,-87,-1,true),
(22,-86,-1,true),
(22,-85,-1,true),
(22,-83,-1,true),
(22,-82,-1,true),
(22,-80,-1,true),
(22,-78,-1,true),
(22,-77,-1,true),
(22,-75,-1,true),
(22,-74,-1,true),
(22,-73,-1,true),
(22,-72,-1,true),
(22,-70,-1,true),
(22,-68,-1,true),
(22,-66,-1,true),
(22,-65,-1,true),
(22,-63,-1,true),
(22,-62,-1,true),
(22,-61,-1,true),
(22,-60,-1,true),
(22,-59,-1,true),
(22,-58,-1,true),
(22,-57,-1,true),
(22,-56,-1,true),
(22,-55,-1,true),
(22,-53,-1,true),
(22,-52,-1,true),
(22,-49,-1,true),
(22,-42,-1,true),
(22,-41,-1,true),
(22,-40,-1,true),
(22,-37,-1,true),
(22,-35,-1,true),
(22,-34,-1,true),
(22,-32,-1,true),
(22,-30,-1,true),
(22,-28,-1,true),
(22,-19,-1,true),
(22,-18,-1,true),
(22,-17,-1,true),
(22,-16,-1,true),
(22,-15,-1,true),
(22,-14,-1,true),
(22,-13,-1,true),
(22,-12,-1,true),
(22,-11,-1,true),
(22,-10,-1,true),
(22,-8,-1,true),
(22,-7,-1,true),
(22,-6,-1,true),
(22,-5,-1,true),
(22,-4,-1,true),
(22,-3,-1,true),
(22,-2,-1,true),
(22,-1,-1,true),
(22,2,-1,true),
(22,49,-1,true),
(22,52,-1,true),
(22,92,-1,true),
(22,95,-1,true),
(22,119,-1,true),
(22,122,-1,true),
(22,137,-1,true),
(22,140,-1,true),
(23,-149,-1,true),
(23,-144,-1,true),
(23,-143,-1,true),
(23,-142,-1,true),
(23,-140,-1,true),
(23,-139,-1,true),
(23,-138,-1,true),
(23,-137,-1,true),
(23,-136,-1,true),
(23,-135,9,true),
(23,-134,8,true),
(23,-133,7,true),
(23,-132,7,true),
(23,-131,8,true),
(23,-130,9,true),
(23,-129,-1,true),
(23,-128,-1,true),
(23,-127,-1,true),
(23,-126,-1,true),
(23,-125,-1,true),
(23,-123,-1,true),
(23,-122,-1,true),
(23,-121,-1,true),
(23,-118,-1,true),
(23,-116,-1,true),
(23,-115,-1,true),
(23,-114,-1,true),
(23,-113,-1,true),
(23,-112,-1,true),
(23,-94,-1,true),
(23,-81,-1,true),
(23,-80,-1,true),
(23,-78,-1,true),
(23,-77,-1,true),
(23,-75,-1,true),
(23,-72,-1,true),
(23,-70,-1,true),
(23,-68,-1,true),
(23,-66,-1,true),
(23,-65,-1,true),
(23,-53,-1,true),
(23,-52,-1,true),
(23,-49,-1,true),
(23,-45,-1,true),
(23,-44,-1,true),
(23,-43,-1,true),
(23,-40,-1,true),
(23,-38,-1,true),
(23,-37,-1,true),
(23,-35,-1,true),
(23,-34,-1,true),
(23,-32,-1,true),
(23,-30,-1,true),
(23,-28,-1,true),
(23,-26,-1,true),
(23,-25,-1,true),
(23,-24,-1,true),
(23,-23,-1,true),
(23,-22,-1,true),
(23,-20,-1,true),
(23,-19,-1,true),
(23,-18,-1,true),
(23,-17,-1,true),
(23,-16,-1,true),
(23,-15,-1,true),
(23,-14,-1,true),
(23,-13,-1,true),
(23,-12,-1,true),
(23,-11,-1,true),
(23,-10,-1,true),
(23,-8,-1,true),
(23,-7,-1,true),
(23,-6,-1,true),
(23,-5,-1,true),
(23,-4,-1,true),
(23,-3,-1,true),
(23,-2,-1,true),
(23,-1,-1,true),
(23,2,-1,true),
(23,49,-1,true),
(23,52,-1,true),
(23,92,-1,true),
(23,95,-1,true),
(23,119,-1,true),
(23,122,-1,true),
(23,137,-1,true),
(23,140,-1,true),
(24,-149,-1,true),
(24,-142,-1,true),
(24,-140,-1,true),
(24,-134,9,false),
(24,-133,8,false),
(24,-132,8,false),
(24,-131,9,false),
(24,-125,-1,true),
(24,-123,-1,true),
(24,-118,-1,true),
(24,-111,-1,true),
(24,-93,-1,true),
(24,-92,-1,true),
(24,-91,-1,true),
(24,-90,-1,true),
(24,-88,-1,true),
(24,-87,-1,true),
(24,-86,-1,true),
(24,-85,-1,true),
(24,-84,-1,true),
(24,-83,-1,true),
(24,-81,-1,true),
(24,-79,-1,true),
(24,-76,-1,true),
(24,-71,-1,true),
(24,-67,-1,true),
(24,-64,-1,true),
(24,-63,-1,true),
(24,-62,-1,true),
(24,-61,-1,true),
(24,-60,-1,true),
(24,-59,-1,true),
(24,-58,-1,true),
(24,-57,-1,true),
(24,-56,-1,true),
(24,-55,-1,true),
(24,-54,-1,true),
(24,-52,-1,true),
(24,-49,-1,true),
(24,-47,-1,true),
(24,-46,-1,true),
(24,-43,-1,true),
(24,-41,-1,true),
(24,-40,-1,true),
(24,-38,-1,true),
(24,-37,-1,true),
(24,-32,-1,true),
(24,-30,-1,true),
(24,-28,-1,true),
(24,-26,-1,true),
(24,-22,-1,true),
(24,2,-1,true),
(24,49,-1,true),
(24,52,-1,true),
(24,92,-1,true),
(24,95,-1,true),
(24,119,-1,true),
(24,122,-1,true),
(24,137,-1,true),
(24,140,-1,true),
(25,-149,-1,true),
(25,-142,-1,true),
(25,-140,-1,true),
(25,-133,9,false),
(25,-132,9,false),
(25,-125,-1,true),
(25,-123,-1,true),
(25,-118,-1,true),
(25,-115,-1,true),
(25,-113,-1,true),
(25,-111,-1,true),
(25,-94,-1,true),
(25,-91,-1,true),
(25,-90,-1,true),
(25,-88,-1,true),
(25,-83,-1,true),
(25,-81,-1,true),
(25,-79,-1,true),
(25,-76,-1,true),
(25,-71,-1,true),
(25,-67,-1,true),
(25,-64,-1,true),
(25,-57,-1,true),
(25,-54,-1,true),
(25,-52,-1,true),
(25,-49,-1,true),
(25,-48,-1,true),
(25,-46,-1,true),
(25,-44,-1,true),
(25,-43,-1,true),
(25,-41,-1,true),
(25,-40,-1,true),
(25,-38,-1,true),
(25,-37,-1,true),
(25,-35,-1,true),
(25,-34,-1,true),
(25,-33,-1,true),
(25,-32,-1,true),
(25,-30,-1,true),
(25,-28,-1,true),
(25,-26,-1,true),
(25,-24,-1,true),
(25,-22,-1,true),
(25,-20,-1,true),
(25,-18,-1,true),
(25,-17,-1,true),
(25,-16,-1,true),
(25,-15,-1,true),
(25,-13,-1,true),
(25,-12,-1,true),
(25,-10,-1,true),
(25,-9,-1,true),
(25,-7,-1,true),
(25,-6,-1,true),
(25,-4,-1,true),
(25,-2,-1,true),
(25,-1,-1,true),
(25,2,-1,true),
(25,49,-1,true),
(25,52,-1,true),
(25,92,-1,true),
(25,95,-1,true),
(25,119,-1,true),
(25,122,-1,true),
(25,137,-1,true),
(25,140,-1,true),
(26,-149,-1,true),
(26,-142,-1,true),
(26,-140,-1,true),
(26,-125,-1,true),
(26,-123,-1,true),
(26,-118,-1,true),
(26,-115,-1,true),
(26,-113,-1,true),
(26,-111,-1,true),
(26,-95,-1,true),
(26,-93,-1,true),
(26,-92,-1,true),
(26,-90,-1,true),
(26,-89,-1,true),
(26,-83,-1,true),
(26,-81,-1,true),
(26,-80,-1,true),
(26,-78,-1,true),
(26,-77,-1,true),
(26,-75,-1,true),
(26,-72,-1,true),
(26,-70,-1,true),
(26,-68,-1,true),
(26,-66,-1,true),
(26,-65,-1,true),
(26,-63,-1,true),
(26,-58,-1,true),
(26,-56,-1,true),
(26,-55,-1,true),
(26,-53,-1,true),
(26,-52,-1,true),
(26,-49,-1,true),
(26,-48,-1,true),
(26,-46,-1,true);

INSERT INTO shop.land_proximity (x, y, distance_to_plaza, adjacent_to_road) VALUES
(26,-44,-1,true),
(26,-43,-1,true),
(26,-41,-1,true),
(26,-40,-1,true),
(26,-38,-1,true),
(26,-37,-1,true),
(26,-35,-1,true),
(26,-34,-1,true),
(26,-33,-1,true),
(26,-32,-1,true),
(26,-30,-1,true),
(26,-28,-1,true),
(26,-26,-1,true),
(26,-25,-1,true),
(26,-24,-1,true),
(26,-22,-1,true),
(26,-20,-1,true),
(26,-18,-1,true),
(26,-17,-1,true),
(26,-16,-1,true),
(26,-15,-1,true),
(26,-13,-1,true),
(26,-12,-1,true),
(26,-10,-1,true),
(26,-9,-1,true),
(26,-7,-1,true),
(26,-6,-1,true),
(26,-4,-1,true),
(26,-2,-1,true),
(26,-1,-1,true),
(26,2,-1,true),
(26,49,-1,true),
(26,52,-1,true),
(26,92,-1,true),
(26,95,-1,true),
(26,118,-1,true),
(26,122,-1,true),
(26,137,-1,true),
(26,140,-1,true),
(27,-149,-1,true),
(27,-142,-1,true),
(27,-140,-1,true),
(27,-125,-1,true),
(27,-123,-1,true),
(27,-118,-1,true),
(27,-116,-1,true),
(27,-115,-1,true),
(27,-114,-1,true),
(27,-113,-1,true),
(27,-112,-1,true),
(27,-97,-1,true),
(27,-95,-1,true),
(27,-93,-1,true),
(27,-92,-1,true),
(27,-90,-1,true),
(27,-89,-1,true),
(27,-88,-1,true),
(27,-87,-1,true),
(27,-84,-1,true),
(27,-83,-1,true),
(27,-81,-1,true),
(27,-80,-1,true),
(27,-78,-1,true),
(27,-77,-1,true),
(27,-75,-1,true),
(27,-72,-1,true),
(27,-70,-1,true),
(27,-68,-1,true),
(27,-66,-1,true),
(27,-65,-1,true),
(27,-63,-1,true),
(27,-62,-1,true),
(27,-61,-1,true),
(27,-60,-1,true),
(27,-59,-1,true),
(27,-58,-1,true),
(27,-56,-1,true),
(27,-55,-1,true),
(27,-53,-1,true),
(27,-52,-1,true),
(27,-28,-1,true),
(27,-22,-1,true),
(27,-20,-1,true),
(27,-18,-1,true),
(27,-13,-1,true),
(27,-12,-1,true),
(27,-10,-1,true),
(27,-9,-1,true),
(27,-7,-1,true),
(27,-4,-1,true),
(27,-3,-1,true),
(27,-1,-1,true),
(27,2,-1,true),
(27,49,-1,true),
(27,52,-1,true),
(27,92,-1,true),
(27,95,-1,true),
(27,118,-1,true),
(27,122,-1,true),
(27,137,-1,true),
(27,140,-1,true),
(28,-149,-1,true),
(28,-141,-1,true),
(28,-124,-1,true),
(28,-118,-1,true),
(28,-116,-1,true),
(28,-112,-1,true),
(28,-98,-1,true),
(28,-96,-1,true),
(28,-95,-1,true),
(28,-86,-1,true),
(28,-85,-1,true),
(28,-78,-1,true),
(28,-77,-1,true),
(28,-75,-1,true),
(28,-72,-1,true),
(28,-70,-1,true),
(28,-69,-1,true),
(28,-68,-1,true),
(28,-66,-1,true),
(28,-65,-1,true),
(28,-49,-1,true),
(28,-48,-1,true),
(28,-47,-1,true),
(28,-46,-1,true),
(28,-45,-1,true),
(28,-44,-1,true),
(28,-43,-1,true),
(28,-42,-1,true),
(28,-40,-1,true),
(28,-39,-1,true),
(28,-38,-1,true),
(28,-37,-1,true),
(28,-36,-1,true),
(28,-35,-1,true),
(28,-34,-1,true),
(28,-32,-1,true),
(28,-31,-1,true),
(28,-30,-1,true),
(28,-28,-1,true),
(28,-27,-1,true),
(28,-26,-1,true),
(28,-25,-1,true),
(28,-24,-1,true),
(28,-23,-1,true),
(28,-22,-1,true),
(28,-20,-1,true),
(28,-18,-1,true),
(28,-16,-1,true),
(28,-15,-1,true),
(28,-13,-1,true),
(28,-12,-1,true),
(28,-10,-1,true),
(28,-7,-1,true),
(28,-6,-1,true),
(28,-5,-1,true),
(28,-1,-1,true),
(28,2,-1,true),
(28,49,-1,true),
(28,52,-1,true),
(28,92,-1,true),
(28,95,-1,true),
(28,118,-1,true),
(28,121,-1,true),
(28,137,-1,true),
(28,140,-1,true),
(29,-149,-1,true),
(29,-118,-1,true),
(29,-115,-1,true),
(29,-114,-1,true),
(29,-113,-1,true),
(29,-111,-1,true),
(29,-98,-1,true),
(29,-96,-1,true),
(29,-95,-1,true),
(29,-93,-1,true),
(29,-92,-1,true),
(29,-91,-1,true),
(29,-90,-1,true),
(29,-89,-1,true),
(29,-88,-1,true),
(29,-86,-1,true),
(29,-84,-1,true),
(29,-82,-1,true),
(29,-81,-1,true),
(29,-80,-1,true),
(29,-78,-1,true),
(29,-77,-1,true),
(29,-75,-1,true),
(29,-72,-1,true),
(29,-63,-1,true),
(29,-62,-1,true),
(29,-61,-1,true),
(29,-60,-1,true),
(29,-59,-1,true),
(29,-58,-1,true),
(29,-56,-1,true),
(29,-55,-1,true),
(29,-53,-1,true),
(29,-52,-1,true),
(29,-49,-1,true),
(29,-48,-1,true),
(29,-47,-1,true),
(29,-46,-1,true),
(29,-45,-1,true),
(29,-44,-1,true),
(29,-43,-1,true),
(29,-42,-1,true),
(29,-40,-1,true),
(29,-39,-1,true),
(29,-38,-1,true),
(29,-37,-1,true),
(29,-36,-1,true),
(29,-35,-1,true),
(29,-34,-1,true),
(29,-32,-1,true),
(29,-31,-1,true),
(29,-20,-1,true),
(29,-18,-1,true),
(29,-16,-1,true),
(29,-15,-1,true),
(29,-13,-1,true),
(29,-10,-1,true),
(29,-9,-1,true),
(29,-8,-1,true),
(29,-1,-1,true),
(29,2,-1,true),
(29,49,-1,true),
(29,52,-1,true),
(29,92,-1,true),
(29,95,-1,true),
(29,118,-1,true),
(29,121,-1,true),
(29,137,-1,true),
(29,140,-1,true),
(30,-149,-1,true),
(30,-118,-1,true),
(30,-116,-1,true),
(30,-114,-1,true),
(30,-112,-1,true),
(30,-98,-1,true),
(30,-93,-1,true),
(30,-88,-1,true),
(30,-86,-1,true),
(30,-85,-1,true),
(30,-84,-1,true),
(30,-82,-1,true),
(30,-80,-1,true),
(30,-78,-1,true),
(30,-77,-1,true),
(30,-75,-1,true),
(30,-74,-1,true),
(30,-73,-1,true),
(30,-72,-1,true),
(30,-70,-1,true),
(30,-69,-1,true),
(30,-68,-1,true),
(30,-66,-1,true),
(30,-65,-1,true),
(30,-63,-1,true),
(30,-62,-1,true),
(30,-61,-1,true),
(30,-60,-1,true),
(30,-59,-1,true),
(30,-58,-1,true),
(30,-56,-1,true),
(30,-55,-1,true),
(30,-53,-1,true),
(30,-52,-1,true),
(30,-28,-1,true),
(30,-27,-1,true),
(30,-26,-1,true),
(30,-25,-1,true),
(30,-24,-1,true),
(30,-23,-1,true),
(30,-22,-1,true),
(30,-20,-1,true),
(30,-18,-1,true),
(30,-13,-1,true),
(30,-12,-1,true),
(30,-11,-1,true),
(30,-1,-1,true),
(30,2,-1,true),
(30,49,-1,true),
(30,52,-1,true),
(30,92,-1,true),
(30,95,-1,true),
(30,118,-1,true),
(30,121,-1,true),
(30,137,-1,true),
(30,140,-1,true),
(31,-149,-1,true),
(31,-118,-1,true),
(31,-116,-1,true),
(31,-115,-1,true),
(31,-114,-1,true),
(31,-113,-1,true),
(31,-112,-1,true),
(31,-98,-1,true),
(31,-96,-1,true),
(31,-95,-1,true),
(31,-93,-1,true),
(31,-88,-1,true),
(31,-81,-1,true),
(31,-80,-1,true),
(31,-78,-1,true),
(31,-77,-1,true),
(31,-70,-1,true),
(31,-68,-1,true),
(31,-66,-1,true),
(31,-65,-1,true),
(31,-53,-1,true),
(31,-52,-1,true),
(31,-49,-1,true),
(31,-48,-1,true),
(31,-47,-1,true),
(31,-46,-1,true),
(31,-45,-1,true),
(31,-44,-1,true),
(31,-42,-1,true),
(31,-41,-1,true),
(31,-40,-1,true),
(31,-39,-1,true),
(31,-38,-1,true),
(31,-37,-1,true),
(31,-36,-1,true),
(31,-35,-1,true),
(31,-34,-1,true),
(31,-32,-1,true),
(31,-31,-1,true),
(31,-29,-1,true),
(31,-28,-1,true),
(31,-20,-1,true),
(31,-18,-1,true),
(31,-17,-1,true),
(31,-16,-1,true),
(31,-15,-1,true),
(31,-14,-1,true),
(31,-1,-1,true),
(31,2,-1,true),
(31,49,-1,true),
(31,52,-1,true),
(31,92,-1,true),
(31,95,-1,true),
(31,118,-1,true),
(31,121,-1,true),
(31,137,-1,true),
(31,140,-1,true),
(32,-149,-1,true),
(32,-118,-1,true),
(32,-111,-1,true),
(32,-98,-1,true),
(32,-96,-1,true),
(32,-95,-1,true),
(32,-93,-1,true),
(32,-88,-1,true),
(32,-86,-1,true),
(32,-85,-1,true),
(32,-84,-1,true),
(32,-83,-1,true),
(32,-82,-1,true),
(32,-80,-1,true),
(32,-78,-1,true),
(32,-77,-1,true),
(32,-75,-1,true),
(32,-74,-1,true),
(32,-73,-1,true),
(32,-72,-1,true),
(32,-70,-1,true),
(32,-68,-1,true),
(32,-66,-1,true),
(32,-64,-1,true),
(32,-63,-1,true),
(32,-62,-1,true),
(32,-61,-1,true),
(32,-60,-1,true),
(32,-59,-1,true),
(32,-58,-1,true),
(32,-57,-1,true),
(32,-56,-1,true),
(32,-55,-1,true),
(32,-54,-1,true),
(32,-52,-1,true),
(32,-49,-1,true),
(32,-48,-1,true),
(32,-47,-1,true),
(32,-46,-1,true),
(32,-45,-1,true),
(32,-44,-1,true),
(32,-42,-1,true),
(32,-41,-1,true),
(32,-40,-1,true),
(32,-39,-1,true),
(32,-38,-1,true),
(32,-37,-1,true),
(32,-36,-1,true),
(32,-35,-1,true),
(32,-34,-1,true),
(32,-32,-1,true),
(32,-31,-1,true),
(32,-29,-1,true),
(32,-28,-1,true),
(32,-26,-1,true),
(32,-25,-1,true),
(32,-24,-1,true),
(32,-23,-1,true),
(32,-22,-1,true),
(32,-21,-1,true),
(32,-19,-1,true),
(32,-1,-1,true),
(32,2,-1,true),
(32,49,-1,true),
(32,52,-1,true),
(32,92,-1,true),
(32,95,-1,true),
(32,118,-1,true),
(32,121,-1,true),
(32,137,-1,true),
(32,140,-1,true),
(33,-149,-1,true),
(33,-118,-1,true),
(33,-115,-1,true),
(33,-113,-1,true),
(33,-111,-1,true),
(33,-98,-1,true),
(33,-96,-1,true),
(33,-95,-1,true),
(33,-93,-1,true),
(33,-88,-1,true),
(33,-86,-1,true),
(33,-84,-1,true),
(33,-83,-1,true),
(33,-82,-1,true),
(33,-81,-1,true),
(33,-80,-1,true),
(33,-78,-1,true),
(33,-77,-1,true),
(33,-75,-1,true),
(33,-74,-1,true),
(33,-73,-1,true),
(33,-72,-1,true),
(33,-70,-1,true),
(33,-69,-1,true),
(33,-68,-1,true),
(33,-66,-1,true),
(33,-65,-1,true),
(33,-64,-1,true),
(33,-63,-1,true),
(33,-62,-1,true),
(33,-61,-1,true),
(33,-60,-1,true),
(33,-59,-1,true),
(33,-58,-1,true),
(33,-57,-1,true),
(33,-56,-1,true),
(33,-55,-1,true),
(33,-54,-1,true),
(33,-52,-1,true),
(33,-26,-1,true),
(33,-25,-1,true),
(33,-20,-1,true),
(33,-1,-1,true),
(33,2,-1,true),
(33,49,-1,true),
(33,52,-1,true),
(33,92,-1,true),
(33,95,-1,true),
(33,96,-1,true),
(33,97,-1,true),
(33,98,-1,true),
(33,99,-1,true),
(33,100,-1,true),
(33,101,-1,true),
(33,102,-1,true),
(33,103,-1,true),
(33,104,-1,true),
(33,105,-1,true),
(33,106,-1,true),
(33,107,-1,true),
(33,108,-1,true),
(33,109,-1,true),
(33,110,-1,true),
(33,111,-1,true),
(33,112,-1,true),
(33,113,-1,true),
(33,114,-1,true),
(33,115,-1,true),
(33,116,-1,true),
(33,117,-1,true),
(33,118,-1,true),
(33,121,-1,true),
(33,122,-1,true),
(33,123,-1,true),
(33,124,-1,true),
(33,125,-1,true),
(33,126,-1,true),
(33,127,-1,true),
(33,128,-1,true),
(33,129,-1,true),
(33,130,-1,true),
(33,131,-1,true),
(33,132,-1,true),
(33,133,-1,true),
(33,134,-1,true),
(33,135,-1,true),
(33,136,-1,true),
(33,137,-1,true),
(33,140,-1,true),
(34,-149,-1,true),
(34,-118,-1,true),
(34,-115,-1,true),
(34,-113,-1,true),
(34,-111,-1,true),
(34,-98,-1,true),
(34,-96,-1,true),
(34,-95,-1,true),
(34,-93,-1,true),
(34,-88,-1,true),
(34,-86,-1,true),
(34,-85,-1,true),
(34,-53,-1,true),
(34,-52,-1,true),
(34,-49,-1,true),
(34,-48,-1,true),
(34,-47,-1,true),
(34,-46,-1,true),
(34,-44,-1,true),
(34,-43,-1,true),
(34,-42,-1,true),
(34,-41,-1,true),
(34,-40,-1,true),
(34,-39,-1,true),
(34,-38,-1,true),
(34,-37,-1,true),
(34,-35,-1,true),
(34,-34,-1,true),
(34,-32,-1,true),
(34,-31,-1,true),
(34,-29,-1,true),
(34,-28,-1,true),
(34,-26,-1,true),
(34,-25,-1,true),
(34,-23,-1,true),
(34,-22,-1,true),
(34,-20,-1,true),
(34,-1,-1,true),
(34,2,-1,true),
(34,49,-1,true),
(34,52,-1,true),
(34,92,-1,true),
(34,140,-1,true),
(35,-149,-1,true),
(35,-118,-1,true),
(35,-116,-1,true),
(35,-115,-1,true),
(35,-114,-1,true),
(35,-113,-1,true),
(35,-112,-1,true),
(35,-98,-1,true),
(35,-96,-1,true),
(35,-95,-1,true),
(35,-93,-1,true),
(35,-88,-1,true),
(35,-86,-1,true),
(35,-85,-1,true),
(35,-83,-1,true),
(35,-82,-1,true),
(35,-81,-1,true),
(35,-80,-1,true),
(35,-79,-1,true),
(35,-78,-1,true),
(35,-77,-1,true),
(35,-76,-1,true),
(35,-75,-1,true),
(35,-74,-1,true),
(35,-73,-1,true),
(35,-72,-1,true),
(35,-71,-1,true),
(35,-70,-1,true),
(35,-69,-1,true),
(35,-68,-1,true),
(35,-67,-1,true),
(35,-66,-1,true),
(35,-65,-1,true),
(35,-64,-1,true),
(35,-63,-1,true),
(35,-62,-1,true),
(35,-61,-1,true),
(35,-60,-1,true),
(35,-59,-1,true),
(35,-58,-1,true),
(35,-57,-1,true),
(35,-56,-1,true),
(35,-55,-1,true),
(35,-53,-1,true),
(35,-52,-1,true),
(35,-49,-1,true),
(35,-48,-1,true),
(35,-47,-1,true),
(35,-46,-1,true),
(35,-44,-1,true),
(35,-43,-1,true),
(35,-42,-1,true),
(35,-41,-1,true),
(35,-40,-1,true),
(35,-39,-1,true),
(35,-38,-1,true),
(35,-37,-1,true),
(35,-35,-1,true),
(35,-34,-1,true),
(35,-32,-1,true),
(35,-31,-1,true),
(35,-29,-1,true),
(35,-28,-1,true),
(35,-26,-1,true),
(35,-25,-1,true),
(35,-23,-1,true),
(35,-22,-1,true),
(35,-20,-1,true),
(35,-1,-1,true),
(35,2,-1,true),
(35,49,-1,true),
(35,52,-1,true),
(35,92,-1,true),
(35,140,-1,true),
(36,-149,-1,true),
(36,-118,-1,true),
(36,-111,-1,true),
(36,-98,-1,true),
(36,-96,-1,true),
(36,-95,-1,true),
(36,-93,-1,true),
(36,-88,-1,true),
(36,-83,-1,true),
(36,-55,-1,true),
(36,-53,-1,true),
(36,-52,-1,true),
(36,-32,-1,true),
(36,-31,-1,true),
(36,-29,-1,true),
(36,-28,-1,true),
(36,-20,-1,true),
(36,-1,-1,true),
(36,2,-1,true),
(36,49,-1,true),
(36,52,-1,true),
(36,93,-1,true),
(36,94,-1,true),
(36,95,-1,true),
(36,96,-1,true),
(36,97,-1,true),
(36,98,-1,true),
(36,99,-1,true),
(36,100,-1,true),
(36,101,-1,true),
(36,102,-1,true),
(36,103,-1,true),
(36,104,-1,true),
(36,105,-1,true),
(36,106,-1,true),
(36,107,-1,true),
(36,108,-1,true),
(36,109,-1,true),
(36,110,-1,true),
(36,111,-1,true),
(36,112,-1,true),
(36,113,-1,true),
(36,114,-1,true),
(36,115,-1,true),
(36,116,-1,true),
(36,117,-1,true),
(36,118,-1,true),
(36,119,-1,true),
(36,120,-1,true),
(36,121,-1,true),
(36,122,-1,true),
(36,123,-1,true),
(36,124,-1,true),
(36,125,-1,true),
(36,126,-1,true),
(36,127,-1,true),
(36,128,-1,true),
(36,129,-1,true),
(36,130,-1,true),
(36,131,-1,true),
(36,132,-1,true),
(36,133,-1,true),
(36,134,-1,true),
(36,135,-1,true),
(36,136,-1,true),
(36,137,-1,true),
(36,138,-1,true),
(36,139,-1,true),
(37,-149,-1,true),
(37,-118,-1,true),
(37,-116,-1,true),
(37,-115,-1,true),
(37,-114,-1,true),
(37,-112,-1,true),
(37,-98,-1,true),
(37,-96,-1,true),
(37,-95,-1,true),
(37,-93,-1,true),
(37,-88,-1,true),
(37,-86,-1,true),
(37,-85,-1,true),
(37,-83,-1,true),
(37,-55,-1,true),
(37,-53,-1,true),
(37,-52,-1,true),
(37,-49,-1,true),
(37,-48,-1,true),
(37,-46,-1,true),
(37,-45,-1,true),
(37,-44,-1,true),
(37,-43,-1,true),
(37,-42,-1,true),
(37,-41,-1,true),
(37,-40,-1,true),
(37,-38,-1,true),
(37,-37,-1,true),
(37,-35,-1,true),
(37,-34,-1,true),
(37,-32,-1,true),
(37,-31,-1,true),
(37,-29,-1,true),
(37,-28,-1,true),
(37,-26,-1,true),
(37,-25,-1,true),
(37,-24,-1,true),
(37,-23,-1,true),
(37,-22,-1,true),
(37,-21,-1,true),
(37,-1,-1,true),
(37,2,-1,true),
(37,49,-1,true),
(37,52,-1,true),
(38,-149,-1,true),
(38,-118,-1,true),
(38,-112,-1,true),
(38,-98,-1,true),
(38,-96,-1,true),
(38,-95,-1,true),
(38,-93,-1,true),
(38,-88,-1,true),
(38,-86,-1,true),
(38,-85,-1,true),
(38,-83,-1,true),
(38,-55,-1,true),
(38,-53,-1,true),
(38,-52,-1,true),
(38,-49,-1,true),
(38,-48,-1,true),
(38,-46,-1,true),
(38,-45,-1,true),
(38,-44,-1,true),
(38,-43,-1,true),
(38,-42,-1,true),
(38,-41,-1,true),
(38,-40,-1,true),
(38,-38,-1,true),
(38,-37,-1,true),
(38,-35,-1,true),
(38,-34,-1,true),
(38,-32,-1,true),
(38,-31,-1,true),
(38,-29,-1,true),
(38,-28,-1,true),
(38,-26,-1,true),
(38,-25,-1,true),
(38,-24,-1,true),
(38,-23,-1,true),
(38,-21,-1,true),
(38,-1,-1,true),
(38,2,-1,true),
(38,49,-1,true),
(38,52,-1,true),
(39,-149,-1,true),
(39,-118,-1,true),
(39,-116,-1,true),
(39,-115,-1,true),
(39,-114,-1,true),
(39,-113,-1,true),
(39,-112,-1,true),
(39,-98,-1,true),
(39,-96,-1,true),
(39,-95,-1,true),
(39,-93,-1,true),
(39,-88,-1,true),
(39,-86,-1,true),
(39,-85,-1,true),
(39,-83,-1,true),
(39,-55,-1,true),
(39,-53,-1,true),
(39,-52,-1,true),
(39,-35,-1,true),
(39,-34,-1,true),
(39,-32,-1,true),
(39,-31,-1,true),
(39,-29,-1,true),
(39,-28,-1,true),
(39,-21,-1,true),
(39,-1,-1,true),
(39,2,-1,true),
(39,49,-1,true),
(39,52,-1,true),
(40,-149,-1,true),
(40,-118,-1,true),
(40,-116,-1,true),
(40,-115,-1,true),
(40,-114,-1,true),
(40,-113,-1,true),
(40,-111,-1,true),
(40,-98,-1,true),
(40,-96,-1,true),
(40,-95,-1,true),
(40,-93,-1,true),
(40,-88,-1,true),
(40,-86,-1,true),
(40,-85,-1,true),
(40,-83,-1,true),
(40,-55,-1,true),
(40,-49,-1,true),
(40,-48,-1,true),
(40,-47,-1,true),
(40,-46,-1,true),
(40,-45,-1,true),
(40,-44,-1,true),
(40,-43,-1,true),
(40,-42,-1,true),
(40,-41,-1,true),
(40,-40,-1,true),
(40,-38,-1,true),
(40,-37,-1,true),
(40,-35,-1,true),
(40,-34,-1,true),
(40,-32,-1,true),
(40,-31,-1,true),
(40,-29,-1,true),
(40,-28,-1,true),
(40,-26,-1,true),
(40,-25,-1,true),
(40,-24,-1,true),
(40,-23,-1,true),
(40,-22,-1,true),
(40,-1,-1,true),
(40,2,-1,true),
(40,49,-1,true),
(40,52,-1,true),
(41,-149,-1,true),
(41,-118,-1,true),
(41,-111,-1,true),
(41,-98,-1,true),
(41,-96,-1,true),
(41,-95,-1,true),
(41,-93,-1,true),
(41,-88,-1,true),
(41,-86,-1,true),
(41,-85,-1,true),
(41,-83,-1,true),
(41,-55,-1,true),
(41,-49,-1,true),
(41,-40,-1,true),
(41,-38,-1,true),
(41,-37,-1,true),
(41,-35,-1,true),
(41,-34,-1,true),
(41,-32,-1,true),
(41,-31,-1,true),
(41,-26,-1,true),
(41,-25,-1,true),
(41,-24,-1,true),
(41,-22,-1,true),
(41,-1,-1,true),
(41,2,-1,true),
(41,49,-1,true),
(41,52,-1,true),
(42,-149,-1,true),
(42,-118,-1,true),
(42,-116,-1,true),
(42,-115,-1,true),
(42,-114,-1,true),
(42,-113,-1,true),
(42,-111,-1,true),
(42,-98,-1,true),
(42,-96,-1,true),
(42,-95,-1,true),
(42,-93,-1,true),
(42,-88,-1,true),
(42,-86,-1,true),
(42,-85,-1,true),
(42,-83,-1,true),
(42,-71,9,false),
(42,-70,9,false),
(42,-69,9,false),
(42,-68,9,false),
(42,-67,9,false),
(42,-66,9,false),
(42,-65,9,false),
(42,-64,9,false),
(42,-63,9,false),
(42,-62,9,false),
(42,-61,9,false),
(42,-60,9,false),
(42,-59,9,false),
(42,-58,9,false),
(42,-57,9,false),
(42,-56,9,false),
(42,-55,9,true),
(42,-53,9,true),
(42,-52,9,true),
(42,-49,-1,true),
(42,-40,-1,true),
(42,-38,-1,true),
(42,-37,-1,true),
(42,-35,-1,true),
(42,-34,-1,true),
(42,-32,-1,true),
(42,-31,-1,true),
(42,-29,-1,true),
(42,-28,-1,true),
(42,-22,-1,true),
(42,-1,-1,true),
(42,2,-1,true),
(42,49,-1,true),
(42,52,9,true),
(42,53,9,false),
(42,54,9,false),
(42,55,9,false),
(42,56,9,false),
(42,57,9,false),
(42,58,9,false),
(42,59,9,false),
(42,60,9,false),
(42,61,9,false),
(42,62,9,false),
(42,63,9,false),
(42,64,9,false),
(42,65,9,false),
(42,66,9,false),
(42,67,9,false),
(42,68,9,false),
(42,69,9,false),
(42,70,9,false),
(42,71,9,false),
(43,-149,-1,true),
(43,-118,-1,true),
(43,-116,-1,true),
(43,-115,-1,true),
(43,-114,-1,true),
(43,-113,-1,true),
(43,-112,-1,true),
(43,-98,-1,true),
(43,-96,-1,true),
(43,-95,-1,true),
(43,-93,-1,true),
(43,-88,-1,true),
(43,-86,-1,true),
(43,-85,-1,true),
(43,-83,-1,true),
(43,-72,9,false),
(43,-71,8,false),
(43,-70,8,false),
(43,-69,8,false),
(43,-68,8,false),
(43,-67,8,false),
(43,-66,8,false),
(43,-65,8,false),
(43,-64,8,false),
(43,-63,8,false),
(43,-62,8,false),
(43,-61,8,false),
(43,-60,8,false),
(43,-59,8,false),
(43,-58,8,false),
(43,-57,8,false),
(43,-56,8,false),
(43,-55,8,true),
(43,-53,8,true),
(43,-52,8,true),
(43,-49,-1,true),
(43,-40,-1,true),
(43,-38,-1,true),
(43,-37,-1,true),
(43,-35,-1,true),
(43,-34,-1,true),
(43,-29,-1,true),
(43,-28,-1,true),
(43,-26,-1,true),
(43,-25,-1,true),
(43,-24,-1,true),
(43,-23,-1,true),
(43,-1,-1,true),
(43,2,-1,true),
(43,49,-1,true),
(43,52,8,true),
(43,53,8,false),
(43,54,8,false),
(43,55,8,false),
(43,56,8,false);

INSERT INTO shop.land_proximity (x, y, distance_to_plaza, adjacent_to_road) VALUES
(43,57,8,false),
(43,58,8,false),
(43,59,8,false),
(43,60,8,false),
(43,61,8,false),
(43,62,8,false),
(43,63,8,false),
(43,64,8,false),
(43,65,8,false),
(43,66,8,false),
(43,67,8,false),
(43,68,8,false),
(43,69,8,false),
(43,70,8,false),
(43,71,8,false),
(43,72,9,false),
(44,-149,-1,true),
(44,-118,-1,true),
(44,-111,-1,true),
(44,-98,-1,true),
(44,-96,-1,true),
(44,-95,-1,true),
(44,-93,-1,true),
(44,-88,-1,true),
(44,-86,-1,true),
(44,-85,-1,true),
(44,-83,-1,true),
(44,-73,9,false),
(44,-72,8,false),
(44,-71,7,false),
(44,-70,7,false),
(44,-69,7,false),
(44,-68,7,false),
(44,-67,7,false),
(44,-66,7,false),
(44,-65,7,false),
(44,-64,7,false),
(44,-63,7,false),
(44,-62,7,false),
(44,-61,7,false),
(44,-60,7,false),
(44,-59,7,false),
(44,-58,7,false),
(44,-57,7,false),
(44,-56,7,false),
(44,-55,7,true),
(44,-53,7,true),
(44,-52,7,true),
(44,-49,-1,true),
(44,-40,-1,true),
(44,-38,-1,true),
(44,-37,-1,true),
(44,-35,-1,true),
(44,-34,-1,true),
(44,-32,-1,true),
(44,-31,-1,true),
(44,-29,-1,true),
(44,-28,-1,true),
(44,-26,-1,true),
(44,-25,-1,true),
(44,-23,-1,true),
(44,-1,-1,true),
(44,2,-1,true),
(44,49,-1,true),
(44,52,7,true),
(44,53,7,false),
(44,54,7,false),
(44,55,7,false),
(44,56,7,false),
(44,57,7,false),
(44,58,7,false),
(44,59,7,false),
(44,60,7,false),
(44,61,7,false),
(44,62,7,false),
(44,63,7,false),
(44,64,7,false),
(44,65,7,false),
(44,66,7,false),
(44,67,7,false),
(44,68,7,false),
(44,69,7,false),
(44,70,7,false),
(44,71,7,false),
(44,72,8,false),
(44,73,9,false),
(45,-149,-1,true),
(45,-118,-1,true),
(45,-116,-1,true),
(45,-114,-1,true),
(45,-113,-1,true),
(45,-111,-1,true),
(45,-98,-1,true),
(45,-93,-1,true),
(45,-88,-1,true),
(45,-83,-1,true),
(45,-74,9,false),
(45,-73,8,false),
(45,-72,7,false),
(45,-71,6,false),
(45,-70,6,false),
(45,-69,6,false),
(45,-68,6,false),
(45,-67,6,false),
(45,-66,6,false),
(45,-65,6,false),
(45,-64,6,false),
(45,-63,6,false),
(45,-62,6,false),
(45,-61,6,false),
(45,-60,6,false),
(45,-59,6,false),
(45,-58,6,false),
(45,-57,6,false),
(45,-56,6,false),
(45,-55,6,true),
(45,-53,6,true),
(45,-52,6,true),
(45,-49,9,true),
(45,-40,-1,true),
(45,-38,-1,true),
(45,-37,-1,true),
(45,-32,-1,true),
(45,-31,-1,true),
(45,-29,-1,true),
(45,-28,-1,true),
(45,-23,-1,true),
(45,-1,-1,true),
(45,2,-1,true),
(45,49,9,true),
(45,52,6,true),
(45,53,6,false),
(45,54,6,false),
(45,55,6,false),
(45,56,6,false),
(45,57,6,false),
(45,58,6,false),
(45,59,6,false),
(45,60,6,false),
(45,61,6,false),
(45,62,6,false),
(45,63,6,false),
(45,64,6,false),
(45,65,6,false),
(45,66,6,false),
(45,67,6,false),
(45,68,6,false),
(45,69,6,false),
(45,70,6,false),
(45,71,6,false),
(45,72,7,false),
(45,73,8,false),
(45,74,9,false),
(46,-149,-1,true),
(46,-118,-1,true),
(46,-115,-1,true),
(46,-112,-1,true),
(46,-98,-1,true),
(46,-96,-1,true),
(46,-95,-1,true),
(46,-93,-1,true),
(46,-92,-1,true),
(46,-91,-1,true),
(46,-90,-1,true),
(46,-89,-1,true),
(46,-88,-1,true),
(46,-86,-1,true),
(46,-85,-1,true),
(46,-83,-1,true),
(46,-82,-1,true),
(46,-81,-1,true),
(46,-80,-1,true),
(46,-79,-1,true),
(46,-78,-1,true),
(46,-77,-1,true),
(46,-76,-1,true),
(46,-75,9,true),
(46,-74,8,true),
(46,-73,7,true),
(46,-72,6,true),
(46,-71,5,true),
(46,-70,5,true),
(46,-69,5,true),
(46,-68,5,true),
(46,-67,5,true),
(46,-66,5,true),
(46,-65,5,true),
(46,-64,5,true),
(46,-63,5,true),
(46,-62,5,true),
(46,-61,5,true),
(46,-60,5,true),
(46,-59,5,true),
(46,-58,5,true),
(46,-57,5,true),
(46,-56,5,true),
(46,-55,5,true),
(46,-53,5,true),
(46,-52,5,true),
(46,-49,8,true),
(46,-48,9,false),
(46,-40,-1,true),
(46,-38,-1,true),
(46,-37,-1,true),
(46,-35,-1,true),
(46,-34,-1,true),
(46,-32,-1,true),
(46,-31,-1,true),
(46,-29,-1,true),
(46,-28,-1,true),
(46,-26,-1,true),
(46,-25,-1,true),
(46,-24,-1,true),
(46,-1,-1,true),
(46,2,-1,true),
(46,48,9,false),
(46,49,8,true),
(46,52,5,true),
(46,53,5,false),
(46,54,5,false),
(46,55,5,false),
(46,56,5,false),
(46,57,5,false),
(46,58,5,false),
(46,59,5,false),
(46,60,5,false),
(46,61,5,false),
(46,62,5,false),
(46,63,5,false),
(46,64,5,false),
(46,65,5,false),
(46,66,5,false),
(46,67,5,false),
(46,68,5,false),
(46,69,5,false),
(46,70,5,false),
(46,71,5,false),
(46,72,6,false),
(46,73,7,false),
(46,74,8,false),
(46,75,9,false),
(47,-149,-1,true),
(47,-118,-1,true),
(47,-116,-1,true),
(47,-115,-1,true),
(47,-114,-1,true),
(47,-113,-1,true),
(47,-98,-1,true),
(47,-96,-1,true),
(47,-95,-1,true),
(47,-86,-1,true),
(47,-85,-1,true),
(47,-53,4,true),
(47,-52,4,true),
(47,-49,7,true),
(47,-48,8,false),
(47,-47,9,false),
(47,-40,-1,true),
(47,-35,-1,true),
(47,-34,-1,true),
(47,-32,-1,true),
(47,-31,-1,true),
(47,-29,-1,true),
(47,-28,-1,true),
(47,-24,-1,true),
(47,-1,-1,true),
(47,2,-1,true),
(47,47,9,false),
(47,48,8,false),
(47,49,7,true),
(47,52,4,true),
(47,53,4,false),
(47,54,4,false),
(47,55,4,false),
(47,56,4,false),
(47,57,4,false),
(47,58,4,false),
(47,59,4,false),
(47,60,4,false),
(47,61,4,false),
(47,62,4,false),
(47,63,4,false),
(47,64,4,false),
(47,65,4,false),
(47,66,4,false),
(47,67,4,false),
(47,68,4,false),
(47,69,4,false),
(47,70,4,false),
(47,71,4,false),
(47,72,5,false),
(47,73,6,false),
(47,74,7,false),
(47,75,8,false),
(47,76,9,false),
(48,-149,-1,true),
(48,-118,-1,true),
(48,-112,-1,true),
(48,-97,-1,true),
(48,-94,-1,true),
(48,-93,-1,true),
(48,-92,-1,true),
(48,-91,-1,true),
(48,-90,-1,true),
(48,-89,-1,true),
(48,-88,-1,true),
(48,-87,-1,true),
(48,-84,-1,true),
(48,-83,-1,true),
(48,-82,-1,true),
(48,-81,-1,true),
(48,-80,-1,true),
(48,-79,-1,true),
(48,-78,-1,true),
(48,-77,9,true),
(48,-76,8,true),
(48,-75,7,true),
(48,-74,6,true),
(48,-73,5,true),
(48,-72,4,true),
(48,-71,3,true),
(48,-70,3,true),
(48,-67,3,true),
(48,-66,3,true),
(48,-65,3,true),
(48,-64,3,true),
(48,-63,3,true),
(48,-62,3,true),
(48,-61,3,true),
(48,-60,3,true),
(48,-59,3,true),
(48,-58,3,true),
(48,-57,3,true),
(48,-56,3,true),
(48,-55,3,true),
(48,-54,3,true),
(48,-53,3,false),
(48,-52,3,true),
(48,-49,6,true),
(48,-48,7,false),
(48,-47,8,false),
(48,-46,9,false),
(48,-40,-1,true),
(48,-38,-1,true),
(48,-37,-1,true),
(48,-35,-1,true),
(48,-34,-1,true),
(48,-32,-1,true),
(48,-31,-1,true),
(48,-29,-1,true),
(48,-28,-1,true),
(48,-26,-1,true),
(48,-25,-1,true),
(48,-1,-1,true),
(48,2,-1,true),
(48,46,9,false),
(48,47,8,false),
(48,48,7,false),
(48,49,6,true),
(48,52,3,true),
(48,53,3,false),
(48,54,3,false),
(48,55,3,false),
(48,56,3,false),
(48,57,3,false),
(48,58,3,false),
(48,59,3,false),
(48,60,3,false),
(48,61,3,false),
(48,62,3,false),
(48,63,3,false),
(48,64,3,false),
(48,65,3,false),
(48,66,3,false),
(48,67,3,false),
(48,68,3,false),
(48,69,3,false),
(48,70,3,false),
(48,71,3,false),
(48,72,4,false),
(48,73,5,false),
(48,74,6,false),
(48,75,7,false),
(48,76,8,false),
(48,77,9,false),
(49,-149,-1,true),
(49,-118,-1,true),
(49,-116,-1,true),
(49,-114,-1,true),
(49,-113,-1,true),
(49,-111,-1,true),
(49,-78,9,false),
(49,-77,8,false),
(49,-76,7,false),
(49,-75,6,false),
(49,-74,5,false),
(49,-73,4,true),
(49,-72,3,true),
(49,-71,2,true),
(49,-70,2,true),
(49,-67,2,true),
(49,-66,2,true),
(49,-65,2,true),
(49,-64,2,true),
(49,-63,2,true),
(49,-62,2,true),
(49,-61,2,true),
(49,-60,2,true),
(49,-59,2,true),
(49,-58,2,true),
(49,-57,2,true),
(49,-56,2,true),
(49,-55,2,true),
(49,-54,2,true),
(49,-53,2,true),
(49,-52,2,true),
(49,-49,5,true),
(49,-48,6,true),
(49,-47,7,true),
(49,-46,8,true),
(49,-45,9,true),
(49,-44,-1,true),
(49,-43,-1,true),
(49,-42,-1,true),
(49,-41,-1,true),
(49,-40,-1,true),
(49,-38,-1,true),
(49,-37,-1,true),
(49,-35,-1,true),
(49,-34,-1,true),
(49,-32,-1,true),
(49,-31,-1,true),
(49,-29,-1,true),
(49,-28,-1,true),
(49,-26,-1,true),
(49,-25,-1,true),
(49,-24,-1,true),
(49,-23,-1,true),
(49,-22,-1,true),
(49,-21,-1,true),
(49,-20,-1,true),
(49,-19,-1,true),
(49,-18,-1,true),
(49,-17,-1,true),
(49,-16,-1,true),
(49,-15,-1,true),
(49,-14,-1,true),
(49,-13,-1,true),
(49,-12,-1,true),
(49,-11,-1,true),
(49,-10,-1,true),
(49,-9,-1,true),
(49,-8,-1,true),
(49,-7,-1,true),
(49,-6,-1,true),
(49,-5,-1,true),
(49,-4,-1,true),
(49,-3,-1,true),
(49,-2,-1,true),
(49,-1,-1,true),
(49,2,-1,true),
(49,3,-1,true),
(49,4,-1,true),
(49,5,-1,true),
(49,6,-1,true),
(49,7,-1,true),
(49,8,-1,true),
(49,9,-1,true),
(49,10,-1,true),
(49,11,-1,true),
(49,12,-1,true),
(49,13,-1,true),
(49,14,-1,true),
(49,15,-1,true),
(49,16,-1,true),
(49,17,-1,true),
(49,18,-1,true),
(49,19,-1,true),
(49,20,-1,true),
(49,21,-1,true),
(49,22,-1,true),
(49,23,-1,true),
(49,24,-1,true),
(49,25,-1,true),
(49,26,-1,true),
(49,27,-1,true),
(49,28,-1,true),
(49,29,-1,true),
(49,30,-1,true),
(49,31,-1,true),
(49,32,-1,true),
(49,33,-1,true),
(49,34,-1,true),
(49,35,-1,true),
(49,36,-1,true),
(49,37,-1,true),
(49,38,-1,true),
(49,39,-1,true),
(49,40,-1,true),
(49,41,-1,true),
(49,42,-1,true),
(49,43,-1,true),
(49,44,-1,true),
(49,45,9,true),
(49,46,8,true),
(49,47,7,true),
(49,48,6,true),
(49,49,5,true),
(49,52,2,true),
(49,53,2,true),
(49,54,2,true),
(49,55,2,true),
(49,56,2,true),
(49,57,2,true),
(49,58,2,true),
(49,59,2,true),
(49,60,2,true),
(49,61,2,true),
(49,62,2,true),
(49,63,2,true),
(49,64,2,true),
(49,65,2,true),
(49,66,2,true),
(49,67,2,true),
(49,68,2,true),
(49,69,2,true),
(49,70,2,true),
(49,71,2,true),
(49,72,3,true),
(49,73,4,true),
(49,74,5,false),
(49,75,6,false),
(49,76,7,false),
(49,77,8,false),
(49,78,9,false),
(50,-149,-1,true),
(50,-118,-1,true),
(50,-112,-1,true),
(50,-79,9,false),
(50,-78,8,false),
(50,-77,7,false),
(50,-76,6,false),
(50,-75,5,false),
(50,-74,4,true),
(50,74,4,true),
(50,75,5,false),
(50,76,6,false),
(50,77,7,false),
(50,78,8,false),
(50,79,9,false),
(51,-149,-1,true),
(51,-118,-1,true),
(51,-116,-1,true),
(51,-115,-1,true),
(51,-114,-1,true),
(51,-113,-1,true),
(51,-112,-1,true),
(51,-80,9,false),
(51,-79,8,false),
(51,-78,7,false),
(51,-77,6,false),
(51,-76,5,false),
(51,-75,4,false),
(51,-74,3,true),
(51,74,3,true),
(51,75,4,false),
(51,76,5,false),
(51,77,6,false),
(51,78,7,false),
(51,79,8,false),
(51,80,9,false),
(52,-149,-1,true),
(52,-118,-1,true),
(52,-111,-1,true),
(52,-81,9,false),
(52,-80,8,false),
(52,-79,7,false),
(52,-78,6,false),
(52,-77,5,false),
(52,-76,4,false),
(52,-75,3,false),
(52,-74,2,true),
(52,-49,2,true),
(52,-48,3,true),
(52,-47,4,true),
(52,-46,5,true),
(52,-45,6,true),
(52,-44,7,true),
(52,-43,8,true),
(52,-42,9,true),
(52,-41,-1,true),
(52,-40,-1,true),
(52,-39,-1,true),
(52,-38,-1,true),
(52,-37,-1,true),
(52,-36,-1,true),
(52,-35,-1,true),
(52,-34,-1,true),
(52,-33,-1,true),
(52,-32,-1,true),
(52,-31,-1,true),
(52,-30,-1,true),
(52,-29,-1,true),
(52,-28,-1,true),
(52,-27,-1,true),
(52,-26,-1,true),
(52,-25,-1,true),
(52,-24,-1,true),
(52,-23,-1,true),
(52,-22,-1,true),
(52,-21,-1,true),
(52,-20,-1,true),
(52,-19,-1,true),
(52,-18,-1,true),
(52,-17,-1,true),
(52,-16,-1,true),
(52,-15,-1,true),
(52,-14,-1,true),
(52,-13,-1,true),
(52,-12,-1,true),
(52,-11,-1,true),
(52,-10,-1,true),
(52,-9,-1,true),
(52,-8,-1,true),
(52,-7,-1,true),
(52,-6,-1,true),
(52,-5,-1,true),
(52,-4,-1,true),
(52,-3,-1,true),
(52,-2,-1,true),
(52,-1,-1,true),
(52,2,-1,true),
(52,3,-1,true),
(52,4,-1,true),
(52,5,-1,true),
(52,6,-1,true),
(52,7,-1,true),
(52,8,-1,true),
(52,9,-1,true),
(52,10,-1,true),
(52,11,-1,true),
(52,12,-1,true),
(52,13,-1,true),
(52,14,-1,true),
(52,15,-1,true),
(52,16,-1,true),
(52,17,-1,true),
(52,18,-1,true),
(52,19,-1,true),
(52,20,-1,true),
(52,21,-1,true),
(52,22,-1,true),
(52,23,-1,true),
(52,24,-1,true),
(52,25,-1,true),
(52,26,-1,true),
(52,27,-1,true),
(52,28,-1,true),
(52,29,-1,true),
(52,30,-1,true),
(52,31,-1,true),
(52,32,-1,true),
(52,33,-1,true),
(52,34,-1,true),
(52,35,-1,true),
(52,36,-1,true),
(52,37,-1,true),
(52,38,-1,true),
(52,39,-1,true),
(52,40,-1,true),
(52,41,-1,true),
(52,42,9,true),
(52,43,8,true),
(52,44,7,true),
(52,45,6,true),
(52,46,5,true),
(52,47,4,true),
(52,48,3,true),
(52,49,2,true),
(52,74,2,true),
(52,75,3,false),
(52,76,4,false),
(52,77,5,false),
(52,78,6,false),
(52,79,7,false),
(52,80,8,false),
(52,81,9,false),
(53,-149,-1,true),
(53,-118,-1,true),
(53,-115,-1,true),
(53,-114,-1,true),
(53,-113,-1,true),
(53,-112,-1,true),
(53,-81,9,false),
(53,-80,8,false),
(53,-79,7,false),
(53,-78,6,false),
(53,-77,5,false),
(53,-76,4,false),
(53,-75,3,false),
(53,-74,2,true),
(53,-49,2,true),
(53,-48,3,false),
(53,-47,4,false),
(53,-46,5,false),
(53,-45,6,false),
(53,-44,7,false),
(53,-43,8,false),
(53,-42,9,false),
(53,-1,-1,true),
(53,2,-1,true),
(53,42,9,false),
(53,43,8,false),
(53,44,7,false),
(53,45,6,false),
(53,46,5,false),
(53,47,4,false),
(53,48,3,false),
(53,49,2,true),
(53,74,2,true),
(53,75,3,false),
(53,76,4,false),
(53,77,5,false),
(53,78,6,false),
(53,79,7,false),
(53,80,8,false),
(53,81,9,false),
(54,-149,-1,true),
(54,-118,-1,true),
(54,-115,-1,true),
(54,-81,9,false),
(54,-80,8,false),
(54,-79,7,false),
(54,-78,6,false),
(54,-77,5,false),
(54,-76,4,false),
(54,-75,3,false),
(54,-74,2,true),
(54,-49,2,true),
(54,-48,3,false),
(54,-47,4,false),
(54,-46,5,false),
(54,-45,6,false),
(54,-44,7,false),
(54,-43,8,false),
(54,-42,9,false),
(54,-1,-1,true),
(54,2,-1,true),
(54,42,9,false),
(54,43,8,false),
(54,44,7,false),
(54,45,6,false),
(54,46,5,false),
(54,47,4,false),
(54,48,3,false),
(54,49,2,true),
(54,74,2,true),
(54,75,3,false),
(54,76,4,false),
(54,77,5,false),
(54,78,6,false),
(54,79,7,false),
(54,80,8,false),
(54,81,9,false),
(55,-149,-1,true),
(55,-118,-1,true),
(55,-116,-1,true),
(55,-115,-1,true),
(55,-114,-1,true),
(55,-113,-1,true),
(55,-81,9,false),
(55,-80,8,false),
(55,-79,7,false),
(55,-78,6,false),
(55,-77,5,false),
(55,-76,4,false),
(55,-75,3,false),
(55,-74,2,true),
(55,-49,2,true),
(55,-48,3,false),
(55,-47,4,false),
(55,-46,5,false),
(55,-45,6,false),
(55,-44,7,false),
(55,-43,8,false),
(55,-42,9,false),
(55,-1,-1,true),
(55,2,-1,true),
(55,42,9,false),
(55,43,8,false),
(55,44,7,false),
(55,45,6,false),
(55,46,5,false),
(55,47,4,false),
(55,48,3,false),
(55,49,2,true),
(55,74,2,true),
(55,75,3,false),
(55,76,4,false),
(55,77,5,false),
(55,78,6,false),
(55,79,7,false),
(55,80,8,false),
(55,81,9,false),
(56,-149,-1,true),
(56,-118,-1,true),
(56,-112,-1,true),
(56,-81,9,false),
(56,-80,8,false),
(56,-79,7,false),
(56,-78,6,false),
(56,-77,5,false),
(56,-76,4,false),
(56,-75,3,false),
(56,-74,2,true),
(56,-49,2,true),
(56,-48,3,false),
(56,-47,4,false),
(56,-46,5,false),
(56,-45,6,false),
(56,-44,7,false),
(56,-43,8,false),
(56,-42,9,false),
(56,-1,-1,true),
(56,2,-1,true),
(56,42,9,false),
(56,43,8,false),
(56,44,7,false),
(56,45,6,false),
(56,46,5,false),
(56,47,4,false),
(56,48,3,false),
(56,49,2,true),
(56,74,2,true),
(56,75,3,false),
(56,76,4,false),
(56,77,5,false),
(56,78,6,false),
(56,79,7,false),
(56,80,8,false),
(56,81,9,false),
(57,-149,-1,true),
(57,-118,-1,true),
(57,-116,-1,true),
(57,-114,-1,true),
(57,-113,-1,true),
(57,-111,-1,true),
(57,-81,9,false),
(57,-80,8,false),
(57,-79,7,false),
(57,-78,6,false),
(57,-77,5,false),
(57,-76,4,false),
(57,-75,3,false),
(57,-74,2,true),
(57,-49,2,true),
(57,-48,3,false),
(57,-47,4,false),
(57,-46,5,false),
(57,-45,6,false),
(57,-44,7,false),
(57,-43,8,false),
(57,-42,9,false),
(57,-1,-1,true),
(57,2,-1,true),
(57,42,9,false),
(57,43,8,false),
(57,44,7,false),
(57,45,6,false),
(57,46,5,false),
(57,47,4,false),
(57,48,3,false),
(57,49,2,true),
(57,74,2,true),
(57,75,3,false),
(57,76,4,false),
(57,77,5,false),
(57,78,6,false),
(57,79,7,false),
(57,80,8,false),
(57,81,9,false),
(58,-149,-1,true),
(58,-118,-1,true),
(58,-112,-1,true),
(58,-81,9,false),
(58,-80,8,false),
(58,-79,7,false),
(58,-78,6,false),
(58,-77,5,false),
(58,-76,4,false),
(58,-75,3,false),
(58,-74,2,true),
(58,-49,2,true),
(58,-48,3,false),
(58,-47,4,false),
(58,-46,5,false),
(58,-45,6,false),
(58,-44,7,false),
(58,-43,8,false),
(58,-42,9,false),
(58,-1,-1,true),
(58,2,-1,true),
(58,42,9,false),
(58,43,8,false),
(58,44,7,false),
(58,45,6,false),
(58,46,5,false),
(58,47,4,false),
(58,48,3,false),
(58,49,2,true),
(58,74,2,true),
(58,75,3,false),
(58,76,4,false),
(58,77,5,false),
(58,78,6,false),
(58,79,7,false),
(58,80,8,false),
(58,81,9,false),
(59,-149,-1,true),
(59,-118,-1,true),
(59,-116,-1,true),
(59,-115,-1,true),
(59,-114,-1,true),
(59,-113,-1,true),
(59,-112,-1,true),
(59,-81,9,false),
(59,-80,8,false),
(59,-79,7,false),
(59,-78,6,false),
(59,-77,5,false),
(59,-76,4,false),
(59,-75,3,false),
(59,-74,2,true),
(59,-49,2,true),
(59,-48,3,false),
(59,-47,4,false),
(59,-46,5,false),
(59,-45,6,false),
(59,-44,7,false),
(59,-43,8,false),
(59,-42,9,false),
(59,-1,-1,true),
(59,2,-1,true),
(59,42,9,false),
(59,43,8,false),
(59,44,7,false),
(59,45,6,false),
(59,46,5,false),
(59,47,4,false),
(59,48,3,false),
(59,49,2,true),
(59,74,2,true),
(59,75,3,true),
(59,76,4,true),
(59,77,5,true),
(59,78,6,true),
(59,79,7,true),
(59,80,8,true),
(59,81,9,true),
(59,82,-1,true),
(59,83,-1,true),
(59,84,-1,true),
(59,85,-1,true),
(59,86,-1,true),
(59,87,-1,true),
(59,88,-1,true),
(59,89,-1,true),
(59,90,-1,true),
(59,91,-1,true),
(59,92,-1,true),
(59,93,-1,true),
(59,94,-1,true),
(59,95,-1,true),
(59,96,-1,true),
(59,97,-1,true),
(59,98,-1,true),
(59,99,-1,true),
(59,100,-1,true),
(59,101,-1,true),
(59,102,-1,true),
(59,103,-1,true),
(59,104,-1,true),
(59,105,-1,true),
(59,106,-1,true),
(59,107,-1,true),
(59,108,-1,true),
(59,109,-1,true),
(59,110,-1,true),
(59,111,-1,true),
(59,112,-1,true),
(59,113,-1,true),
(59,114,-1,true),
(59,115,-1,true),
(59,116,-1,true),
(59,117,-1,true),
(59,118,-1,true),
(59,119,-1,true),
(59,120,-1,true),
(59,121,-1,true),
(59,122,-1,true);

INSERT INTO shop.land_proximity (x, y, distance_to_plaza, adjacent_to_road) VALUES
(59,123,-1,true),
(59,124,-1,true),
(59,125,-1,true),
(59,126,-1,true),
(59,127,-1,true),
(59,128,-1,true),
(59,129,-1,true),
(59,130,-1,true),
(59,131,-1,true),
(59,132,-1,true),
(59,133,-1,true),
(59,134,-1,true),
(59,135,-1,true),
(59,136,-1,true),
(59,137,-1,true),
(59,138,-1,true),
(59,139,-1,true),
(59,140,-1,true),
(59,141,-1,true),
(59,142,-1,true),
(59,143,-1,true),
(59,144,-1,true),
(59,145,-1,true),
(59,146,-1,true),
(59,147,-1,true),
(59,148,-1,true),
(59,149,-1,true),
(59,150,-1,true),
(60,-149,-1,true),
(60,-118,-1,true),
(60,-111,-1,true),
(60,-81,9,false),
(60,-80,8,false),
(60,-79,7,false),
(60,-78,6,false),
(60,-77,5,false),
(60,-76,4,false),
(60,-75,3,false),
(60,-74,2,true),
(60,-49,2,true),
(60,-48,3,false),
(60,-47,4,false),
(60,-46,5,false),
(60,-45,6,false),
(60,-44,7,false),
(60,-43,8,false),
(60,-42,9,false),
(60,-1,-1,true),
(60,2,-1,true),
(60,42,9,false),
(60,43,8,false),
(60,44,7,false),
(60,45,6,false),
(60,46,5,false),
(60,47,4,false),
(60,48,3,false),
(60,49,2,true),
(61,-149,-1,true),
(61,-118,-1,true),
(61,-116,-1,true),
(61,-115,-1,true),
(61,-114,-1,true),
(61,-112,-1,true),
(61,-81,9,false),
(61,-80,8,false),
(61,-79,7,false),
(61,-78,6,false),
(61,-77,5,false),
(61,-76,4,false),
(61,-75,3,false),
(61,-74,2,true),
(61,-49,2,true),
(61,-48,3,false),
(61,-47,4,false),
(61,-46,5,false),
(61,-45,6,false),
(61,-44,7,false),
(61,-43,8,false),
(61,-42,9,false),
(61,-1,-1,true),
(61,2,-1,true),
(61,42,9,false),
(61,43,8,false),
(61,44,7,false),
(61,45,6,false),
(61,46,5,false),
(61,47,4,false),
(61,48,3,false),
(61,49,2,true),
(62,-149,-1,true),
(62,-118,-1,true),
(62,-112,-1,true),
(62,-81,9,false),
(62,-80,8,false),
(62,-79,7,false),
(62,-78,6,false),
(62,-77,5,false),
(62,-76,4,false),
(62,-75,3,false),
(62,-74,2,true),
(62,-49,2,true),
(62,-48,3,false),
(62,-47,4,false),
(62,-46,5,false),
(62,-45,6,false),
(62,-44,7,false),
(62,-43,8,false),
(62,-42,9,false),
(62,-9,9,false),
(62,-8,9,false),
(62,-7,9,false),
(62,-6,9,false),
(62,-5,9,false),
(62,-4,9,false),
(62,-3,9,false),
(62,-2,9,false),
(62,-1,9,true),
(62,2,9,true),
(62,3,9,false),
(62,4,9,false),
(62,5,9,false),
(62,6,9,false),
(62,7,9,false),
(62,8,9,false),
(62,9,9,false),
(62,10,9,false),
(62,42,9,false),
(62,43,8,false),
(62,44,7,false),
(62,45,6,false),
(62,46,5,false),
(62,47,4,false),
(62,48,3,false),
(62,49,2,true),
(62,74,2,true),
(62,75,3,true),
(62,76,4,true),
(62,77,5,true),
(62,78,6,true),
(62,79,7,true),
(62,80,8,true),
(62,81,9,true),
(62,82,-1,true),
(62,83,-1,true),
(62,84,-1,true),
(62,85,-1,true),
(62,86,-1,true),
(62,87,-1,true),
(62,88,-1,true),
(62,89,-1,true),
(62,90,-1,true),
(62,91,-1,true),
(62,92,-1,true),
(62,93,-1,true),
(62,94,-1,true),
(62,95,-1,true),
(62,96,-1,true),
(62,97,-1,true),
(62,98,-1,true),
(62,99,-1,true),
(62,100,-1,true),
(62,101,-1,true),
(62,102,-1,true),
(62,103,-1,true),
(62,104,-1,true),
(62,105,-1,true),
(62,106,-1,true),
(62,107,-1,true),
(62,108,-1,true),
(62,109,-1,true),
(62,110,-1,true),
(62,111,-1,true),
(62,112,-1,true),
(62,113,-1,true),
(62,114,-1,true),
(62,115,-1,true),
(62,116,-1,true),
(62,117,-1,true),
(62,118,-1,true),
(62,119,-1,true),
(62,120,-1,true),
(62,121,-1,true),
(62,122,-1,true),
(62,123,-1,true),
(62,124,-1,true),
(62,125,-1,true),
(62,126,-1,true),
(62,127,-1,true),
(62,128,-1,true),
(62,129,-1,true),
(62,130,-1,true),
(62,131,-1,true),
(62,132,-1,true),
(62,133,-1,true),
(62,134,-1,true),
(62,135,-1,true),
(62,136,-1,true),
(62,137,-1,true),
(62,138,-1,true),
(62,139,-1,true),
(62,140,-1,true),
(62,141,-1,true),
(62,142,-1,true),
(62,143,-1,true),
(62,144,-1,true),
(62,145,-1,true),
(62,146,-1,true),
(62,147,-1,true),
(62,148,-1,true),
(62,149,-1,true),
(62,150,-1,true),
(63,-149,-1,true),
(63,-118,-1,true),
(63,-116,-1,true),
(63,-115,-1,true),
(63,-114,-1,true),
(63,-113,-1,true),
(63,-112,-1,true),
(63,-81,9,false),
(63,-80,8,false),
(63,-79,7,false),
(63,-78,6,false),
(63,-77,5,false),
(63,-76,4,false),
(63,-75,3,false),
(63,-74,2,true),
(63,-49,2,true),
(63,-48,3,false),
(63,-47,4,false),
(63,-46,5,false),
(63,-45,6,false),
(63,-44,7,false),
(63,-43,8,false),
(63,-42,9,false),
(63,-10,9,false),
(63,-9,8,false),
(63,-8,8,false),
(63,-7,8,false),
(63,-6,8,false),
(63,-5,8,false),
(63,-4,8,false),
(63,-3,8,false),
(63,-2,8,false),
(63,-1,8,true),
(63,2,8,true),
(63,3,8,false),
(63,4,8,false),
(63,5,8,false),
(63,6,8,false),
(63,7,8,false),
(63,8,8,false),
(63,9,8,false),
(63,10,8,false),
(63,11,9,false),
(63,42,9,false),
(63,43,8,false),
(63,44,7,false),
(63,45,6,false),
(63,46,5,false),
(63,47,4,false),
(63,48,3,false),
(63,49,2,true),
(63,74,2,true),
(63,75,3,false),
(63,76,4,false),
(63,77,5,false),
(63,78,6,false),
(63,79,7,false),
(63,80,8,false),
(63,81,9,false),
(64,-149,-1,true),
(64,-118,-1,true),
(64,-111,-1,true),
(64,-81,9,false),
(64,-80,8,false),
(64,-79,7,false),
(64,-78,6,false),
(64,-77,5,false),
(64,-76,4,false),
(64,-75,3,false),
(64,-74,2,true),
(64,-49,2,true),
(64,-48,3,false),
(64,-47,4,false),
(64,-46,5,false),
(64,-45,6,false),
(64,-44,7,false),
(64,-43,8,false),
(64,-42,9,false),
(64,-11,9,false),
(64,-10,8,false),
(64,-9,7,false),
(64,-8,7,false),
(64,-7,7,false),
(64,-6,7,false),
(64,-5,7,false),
(64,-4,7,false),
(64,-3,7,false),
(64,-2,7,false),
(64,-1,7,true),
(64,2,7,true),
(64,3,7,false),
(64,4,7,false),
(64,5,7,false),
(64,6,7,false),
(64,7,7,false),
(64,8,7,false),
(64,9,7,false),
(64,10,7,false),
(64,11,8,false),
(64,12,9,false),
(64,42,9,false),
(64,43,8,false),
(64,44,7,false),
(64,45,6,false),
(64,46,5,false),
(64,47,4,false),
(64,48,3,false),
(64,49,2,true),
(64,74,2,true),
(64,75,3,false),
(64,76,4,false),
(64,77,5,false),
(64,78,6,false),
(64,79,7,false),
(64,80,8,false),
(64,81,9,false),
(65,-149,-1,true),
(65,-118,-1,true),
(65,-115,-1,true),
(65,-114,-1,true),
(65,-113,-1,true),
(65,-111,-1,true),
(65,-81,9,false),
(65,-80,8,false),
(65,-79,7,false),
(65,-78,6,false),
(65,-77,5,false),
(65,-76,4,false),
(65,-75,3,false),
(65,-74,2,true),
(65,-49,2,true),
(65,-48,3,false),
(65,-47,4,false),
(65,-46,5,false),
(65,-45,6,false),
(65,-44,7,false),
(65,-43,8,false),
(65,-42,9,false),
(65,-12,9,false),
(65,-11,8,false),
(65,-10,7,false),
(65,-9,6,false),
(65,-8,6,false),
(65,-7,6,false),
(65,-6,6,false),
(65,-5,6,false),
(65,-4,6,false),
(65,-3,6,false),
(65,-2,6,false),
(65,-1,6,true),
(65,2,6,true),
(65,3,6,false),
(65,4,6,false),
(65,5,6,false),
(65,6,6,false),
(65,7,6,false),
(65,8,6,false),
(65,9,6,false),
(65,10,6,false),
(65,11,7,false),
(65,12,8,false),
(65,13,9,false),
(65,42,9,false),
(65,43,8,false),
(65,44,7,false),
(65,45,6,false),
(65,46,5,false),
(65,47,4,false),
(65,48,3,false),
(65,49,2,true),
(65,74,2,true),
(65,75,3,false),
(65,76,4,false),
(65,77,5,false),
(65,78,6,false),
(65,79,7,false),
(65,80,8,false),
(65,81,9,false),
(66,-149,-1,true),
(66,-118,-1,true),
(66,-116,-1,true),
(66,-112,-1,true),
(66,-81,9,false),
(66,-80,8,false),
(66,-79,7,false),
(66,-78,6,false),
(66,-77,5,false),
(66,-76,4,false),
(66,-75,3,false),
(66,-74,2,true),
(66,-49,2,true),
(66,-48,3,false),
(66,-47,4,false),
(66,-46,5,false),
(66,-45,6,false),
(66,-44,7,false),
(66,-43,8,false),
(66,-42,9,false),
(66,-13,9,false),
(66,-12,8,false),
(66,-11,7,false),
(66,-10,6,false),
(66,-9,5,false),
(66,-8,5,false),
(66,-7,5,false),
(66,-6,5,false),
(66,-5,5,false),
(66,-4,5,false),
(66,-3,5,false),
(66,-2,5,false),
(66,-1,5,true),
(66,2,5,true),
(66,3,5,false),
(66,4,5,false),
(66,5,5,false),
(66,6,5,false),
(66,7,5,false),
(66,8,5,false),
(66,9,5,false),
(66,10,5,false),
(66,11,6,false),
(66,12,7,false),
(66,13,8,false),
(66,14,9,false),
(66,42,9,false),
(66,43,8,false),
(66,44,7,false),
(66,45,6,false),
(66,46,5,false),
(66,47,4,false),
(66,48,3,false),
(66,49,2,true),
(66,74,2,true),
(66,75,3,false),
(66,76,4,false),
(66,77,5,false),
(66,78,6,false),
(66,79,7,false),
(66,80,8,false),
(66,81,9,false),
(67,-149,-1,true),
(67,-118,-1,true),
(67,-116,-1,true),
(67,-115,-1,true),
(67,-114,-1,true),
(67,-113,-1,true),
(67,-81,9,false),
(67,-80,8,false),
(67,-79,7,false),
(67,-78,6,false),
(67,-77,5,false),
(67,-76,4,false),
(67,-75,3,false),
(67,-74,2,true),
(67,-49,2,true),
(67,-48,3,false),
(67,-47,4,false),
(67,-46,5,false),
(67,-45,6,false),
(67,-44,7,false),
(67,-43,8,false),
(67,-42,9,false),
(67,-14,9,false),
(67,-13,8,false),
(67,-12,7,false),
(67,-11,6,false),
(67,-10,5,false),
(67,-9,4,false),
(67,-8,4,false),
(67,-7,4,false),
(67,-6,4,false),
(67,-5,4,false),
(67,-4,4,false),
(67,-3,4,false),
(67,-2,4,false),
(67,-1,4,true),
(67,2,4,true),
(67,3,4,false),
(67,4,4,false),
(67,5,4,false),
(67,6,4,false),
(67,7,4,false),
(67,8,4,false),
(67,9,4,false),
(67,10,4,false),
(67,11,5,false),
(67,12,6,false),
(67,13,7,false),
(67,14,8,false),
(67,15,9,false),
(67,42,9,false),
(67,43,8,false),
(67,44,7,false),
(67,45,6,false),
(67,46,5,false),
(67,47,4,false),
(67,48,3,false),
(67,49,2,true),
(67,74,2,true),
(67,75,3,false),
(67,76,4,false),
(67,77,5,false),
(67,78,6,false),
(67,79,7,false),
(67,80,8,false),
(67,81,9,false),
(68,-149,-1,true),
(68,-117,-1,true),
(68,-81,9,false),
(68,-80,8,false),
(68,-79,7,false),
(68,-78,6,false),
(68,-77,5,false),
(68,-76,4,false),
(68,-75,3,false),
(68,-74,2,true),
(68,-49,2,true),
(68,-48,3,false),
(68,-47,4,false),
(68,-46,5,false),
(68,-45,6,false),
(68,-44,7,false),
(68,-43,8,false),
(68,-42,9,false),
(68,-15,9,false),
(68,-14,8,false),
(68,-13,7,false),
(68,-12,6,false),
(68,-11,5,false),
(68,-10,4,false),
(68,-9,3,false),
(68,-8,3,false),
(68,-7,3,false),
(68,-6,3,false),
(68,-5,3,false),
(68,-4,3,false),
(68,-3,3,false),
(68,-2,3,false),
(68,-1,3,true),
(68,2,3,true),
(68,3,3,false),
(68,4,3,false),
(68,5,3,false),
(68,6,3,false),
(68,7,3,false),
(68,8,3,false),
(68,9,3,false),
(68,10,3,false),
(68,11,4,false),
(68,12,5,false),
(68,13,6,false),
(68,14,7,false),
(68,15,8,false),
(68,16,9,false),
(68,42,9,false),
(68,43,8,false),
(68,44,7,false),
(68,45,6,false),
(68,46,5,false),
(68,47,4,false),
(68,48,3,false),
(68,49,2,true),
(68,74,2,true),
(68,75,3,false),
(68,76,4,false),
(68,77,5,false),
(68,78,6,false),
(68,79,7,false),
(68,80,8,false),
(68,81,9,false),
(69,-149,-1,true),
(69,-81,9,false),
(69,-80,8,false),
(69,-79,7,false),
(69,-78,6,false),
(69,-77,5,false),
(69,-76,4,false),
(69,-75,3,false),
(69,-74,2,true),
(69,-49,2,true),
(69,-48,3,false),
(69,-47,4,false),
(69,-46,5,false),
(69,-45,6,false),
(69,-44,7,false),
(69,-43,8,false),
(69,-42,9,false),
(69,-16,9,false),
(69,-15,8,false),
(69,-14,7,false),
(69,-13,6,false),
(69,-12,5,false),
(69,-11,4,true),
(69,-10,3,true),
(69,-9,2,true),
(69,-8,2,true),
(69,-7,2,true),
(69,-6,2,true),
(69,-5,2,true),
(69,-4,2,true),
(69,-3,2,true),
(69,-2,2,true),
(69,-1,2,true),
(69,2,2,true),
(69,3,2,true),
(69,4,2,true),
(69,5,2,true),
(69,6,2,true),
(69,7,2,true),
(69,8,2,true),
(69,9,2,true),
(69,10,2,true),
(69,11,3,true),
(69,12,4,true),
(69,13,5,false),
(69,14,6,false),
(69,15,7,false),
(69,16,8,false),
(69,17,9,false),
(69,42,9,false),
(69,43,8,false),
(69,44,7,false),
(69,45,6,false),
(69,46,5,false),
(69,47,4,false),
(69,48,3,false),
(69,49,2,true),
(69,74,2,true),
(69,75,3,false),
(69,76,4,false),
(69,77,5,false),
(69,78,6,false),
(69,79,7,false),
(69,80,8,false),
(69,81,9,false),
(70,-149,-1,true),
(70,-81,9,false),
(70,-80,8,false),
(70,-79,7,false),
(70,-78,6,false),
(70,-77,5,false),
(70,-76,4,false),
(70,-75,3,false),
(70,-74,2,true),
(70,-49,2,true),
(70,-48,3,false),
(70,-47,4,false),
(70,-46,5,false),
(70,-45,6,false),
(70,-44,7,false),
(70,-43,8,false),
(70,-42,9,false),
(70,-17,9,false),
(70,-16,8,false),
(70,-15,7,false),
(70,-14,6,false),
(70,-13,5,false),
(70,-12,4,true),
(70,13,4,true),
(70,14,5,false),
(70,15,6,false),
(70,16,7,false),
(70,17,8,false),
(70,18,9,false),
(70,42,9,false),
(70,43,8,false),
(70,44,7,false),
(70,45,6,false),
(70,46,5,false),
(70,47,4,false),
(70,48,3,false),
(70,49,2,true),
(70,74,2,true),
(70,75,3,false),
(70,76,4,false),
(70,77,5,false),
(70,78,6,false),
(70,79,7,false),
(70,80,8,false),
(70,81,9,false),
(71,-149,-1,true),
(71,-148,-1,true),
(71,-147,-1,true),
(71,-146,-1,true),
(71,-145,-1,true),
(71,-144,-1,true),
(71,-143,-1,true),
(71,-142,-1,true),
(71,-141,-1,true),
(71,-140,-1,true),
(71,-139,-1,true),
(71,-138,-1,true),
(71,-137,-1,true),
(71,-136,-1,true),
(71,-135,-1,true),
(71,-134,-1,true),
(71,-133,-1,true),
(71,-132,-1,true),
(71,-131,-1,true),
(71,-130,-1,true),
(71,-129,-1,true),
(71,-128,-1,true),
(71,-127,-1,true),
(71,-126,-1,true),
(71,-125,-1,true),
(71,-124,-1,true),
(71,-123,-1,true),
(71,-122,-1,true),
(71,-121,-1,true),
(71,-120,-1,true),
(71,-119,-1,true),
(71,-118,-1,true),
(71,-117,-1,true),
(71,-116,-1,true),
(71,-115,-1,true),
(71,-114,-1,true),
(71,-113,-1,true),
(71,-112,-1,true),
(71,-111,-1,true),
(71,-110,-1,true),
(71,-109,-1,true),
(71,-108,-1,true),
(71,-107,-1,true),
(71,-106,-1,true),
(71,-105,-1,true),
(71,-104,-1,true),
(71,-103,-1,true),
(71,-102,-1,true),
(71,-101,-1,true),
(71,-100,-1,true),
(71,-99,-1,true),
(71,-98,-1,true),
(71,-97,-1,true),
(71,-96,-1,true),
(71,-95,-1,true),
(71,-94,-1,true),
(71,-93,-1,true),
(71,-92,-1,true),
(71,-91,-1,true),
(71,-90,-1,true),
(71,-89,-1,true),
(71,-88,-1,true),
(71,-87,-1,true),
(71,-86,-1,true),
(71,-85,-1,true),
(71,-84,-1,true),
(71,-83,-1,true),
(71,-82,-1,true),
(71,-81,9,true),
(71,-80,8,true),
(71,-79,7,true),
(71,-78,6,true),
(71,-77,5,true),
(71,-76,4,true),
(71,-75,3,true),
(71,-74,2,true),
(71,-49,2,true),
(71,-48,3,true),
(71,-47,4,true),
(71,-46,5,true),
(71,-45,6,true),
(71,-44,7,true),
(71,-43,8,true),
(71,-42,9,true),
(71,-41,-1,true),
(71,-40,-1,true),
(71,-39,-1,true),
(71,-38,-1,true),
(71,-18,9,false),
(71,-17,8,false),
(71,-16,7,false),
(71,-15,6,false),
(71,-14,5,false),
(71,-13,4,false),
(71,-12,3,true),
(71,13,3,true),
(71,14,4,false),
(71,15,5,false),
(71,16,6,false),
(71,17,7,false),
(71,18,8,false),
(71,19,9,false),
(71,42,9,false),
(71,43,8,false),
(71,44,7,false),
(71,45,6,false),
(71,46,5,false),
(71,47,4,false),
(71,48,3,false),
(71,49,2,true),
(71,74,2,true),
(71,75,3,false),
(71,76,4,false),
(71,77,5,false),
(71,78,6,false),
(71,79,7,false),
(71,80,8,false),
(71,81,9,false),
(72,-37,-1,true),
(72,-19,9,false),
(72,-18,8,false),
(72,-17,7,false),
(72,-16,6,false),
(72,-15,5,false),
(72,-14,4,false),
(72,-13,3,false),
(72,-12,2,true),
(72,13,2,true),
(72,14,3,false),
(72,15,4,false),
(72,16,5,false),
(72,17,6,false),
(72,18,7,false),
(72,19,8,false),
(72,20,9,false),
(72,43,9,false),
(72,44,8,false),
(72,45,7,false),
(72,46,6,false),
(72,47,5,false),
(72,48,4,false),
(72,49,3,true),
(72,74,3,true),
(72,75,4,false),
(72,76,5,false),
(72,77,6,false),
(72,78,7,false),
(72,79,8,false),
(72,80,9,false),
(73,-37,-1,true),
(73,-19,9,false),
(73,-18,8,false),
(73,-17,7,false),
(73,-16,6,false),
(73,-15,5,false),
(73,-14,4,false),
(73,-13,3,false),
(73,-12,2,true),
(73,13,2,true),
(73,14,3,false),
(73,15,4,false),
(73,16,5,false),
(73,17,6,false),
(73,18,7,false),
(73,19,8,false),
(73,20,9,false),
(73,44,9,false),
(73,45,8,false),
(73,46,7,false),
(73,47,6,false),
(73,48,5,false),
(73,49,4,true),
(73,74,4,true),
(73,75,5,false),
(73,76,6,false),
(73,77,7,false),
(73,78,8,false),
(73,79,9,false),
(74,-149,-1,true),
(74,-148,-1,true),
(74,-147,-1,true),
(74,-146,-1,true),
(74,-145,-1,true),
(74,-144,-1,true),
(74,-143,-1,true),
(74,-142,-1,true),
(74,-141,-1,true),
(74,-140,-1,true),
(74,-139,-1,true),
(74,-138,-1,true),
(74,-137,-1,true),
(74,-136,-1,true),
(74,-135,-1,true),
(74,-134,-1,true),
(74,-133,-1,true),
(74,-132,-1,true),
(74,-131,-1,true),
(74,-130,-1,true),
(74,-129,-1,true),
(74,-128,-1,true),
(74,-127,-1,true),
(74,-126,-1,true),
(74,-125,-1,true),
(74,-124,-1,true),
(74,-123,-1,true),
(74,-122,-1,true),
(74,-121,-1,true),
(74,-120,-1,true),
(74,-119,-1,true),
(74,-118,-1,true),
(74,-117,-1,true),
(74,-116,-1,true),
(74,-115,-1,true),
(74,-114,-1,true),
(74,-113,-1,true),
(74,-112,-1,true),
(74,-111,-1,true),
(74,-110,-1,true),
(74,-109,-1,true),
(74,-108,-1,true),
(74,-107,-1,true),
(74,-106,-1,true),
(74,-105,-1,true),
(74,-104,-1,true),
(74,-103,-1,true),
(74,-102,-1,true),
(74,-101,-1,true),
(74,-100,-1,true),
(74,-99,-1,true),
(74,-98,-1,true),
(74,-97,-1,true),
(74,-96,-1,true),
(74,-95,-1,true),
(74,-94,-1,true),
(74,-93,-1,true),
(74,-92,-1,true),
(74,-91,-1,true),
(74,-90,-1,true),
(74,-89,-1,true),
(74,-88,-1,true),
(74,-87,-1,true),
(74,-86,-1,true),
(74,-85,-1,true),
(74,-84,-1,true),
(74,-83,-1,true),
(74,-82,-1,true),
(74,-81,-1,true),
(74,-80,-1,true),
(74,-79,-1,true),
(74,-78,9,true),
(74,-77,8,true),
(74,-76,7,true),
(74,-75,6,true),
(74,-74,5,true),
(74,-73,4,true),
(74,-72,3,true),
(74,-71,2,true),
(74,-70,2,true),
(74,-69,2,true),
(74,-68,2,true),
(74,-67,2,true),
(74,-66,2,true),
(74,-65,2,true),
(74,-64,2,true),
(74,-63,2,true),
(74,-62,2,true),
(74,-61,2,true),
(74,-60,2,true),
(74,-59,2,true),
(74,-58,2,true),
(74,-57,2,true),
(74,-56,2,true),
(74,-55,2,true),
(74,-54,2,true),
(74,-53,2,true),
(74,-52,2,true),
(74,-51,3,true),
(74,-50,4,true),
(74,-49,5,true),
(74,-48,6,true),
(74,-47,7,true),
(74,-46,8,true),
(74,-45,9,true),
(74,-44,-1,true),
(74,-43,-1,true),
(74,-42,-1,true),
(74,-41,-1,true),
(74,-40,-1,true),
(74,-39,-1,true),
(74,-37,-1,true),
(74,-19,9,false),
(74,-18,8,false),
(74,-17,7,false),
(74,-16,6,false),
(74,-15,5,false),
(74,-14,4,false),
(74,-13,3,false),
(74,-12,2,true),
(74,13,2,true),
(74,14,3,false),
(74,15,4,false),
(74,16,5,false),
(74,17,6,false),
(74,18,7,false),
(74,19,8,false),
(74,20,9,false),
(74,45,9,false),
(74,46,8,false),
(74,47,7,false);

INSERT INTO shop.land_proximity (x, y, distance_to_plaza, adjacent_to_road) VALUES
(74,48,6,false),
(74,49,5,false),
(74,50,4,true),
(74,51,3,true),
(74,52,2,true),
(74,53,2,true),
(74,54,2,true),
(74,55,2,true),
(74,56,2,true),
(74,59,2,true),
(74,60,2,true),
(74,61,2,true),
(74,62,2,true),
(74,63,2,true),
(74,64,2,true),
(74,65,2,true),
(74,66,2,true),
(74,67,2,true),
(74,68,2,true),
(74,69,2,true),
(74,70,2,true),
(74,71,2,true),
(74,72,3,true),
(74,73,4,true),
(74,74,5,false),
(74,75,6,false),
(74,76,7,false),
(74,77,8,false),
(74,78,9,false),
(75,-149,-1,true),
(75,-77,9,false),
(75,-76,8,false),
(75,-75,7,false),
(75,-74,6,false),
(75,-73,5,false),
(75,-72,4,false),
(75,-71,3,false),
(75,-70,3,false),
(75,-69,3,false),
(75,-68,3,false),
(75,-67,3,false),
(75,-66,3,false),
(75,-65,3,false),
(75,-64,3,false),
(75,-63,3,false),
(75,-62,3,false),
(75,-61,3,false),
(75,-60,3,false),
(75,-59,3,false),
(75,-58,3,false),
(75,-57,3,false),
(75,-56,3,false),
(75,-55,3,false),
(75,-54,3,false),
(75,-53,3,false),
(75,-52,3,false),
(75,-51,4,false),
(75,-50,5,false),
(75,-49,6,false),
(75,-48,7,false),
(75,-47,8,false),
(75,-46,9,false),
(75,-39,-1,true),
(75,-37,-1,true),
(75,-19,9,false),
(75,-18,8,false),
(75,-17,7,false),
(75,-16,6,false),
(75,-15,5,false),
(75,-14,4,false),
(75,-13,3,false),
(75,-12,2,true),
(75,13,2,true),
(75,14,3,false),
(75,15,4,false),
(75,16,5,false),
(75,17,6,false),
(75,18,7,false),
(75,19,8,false),
(75,20,9,false),
(75,46,9,false),
(75,47,8,false),
(75,48,7,false),
(75,49,6,false),
(75,50,5,false),
(75,51,4,false),
(75,52,3,false),
(75,53,3,false),
(75,54,3,false),
(75,55,3,false),
(75,56,3,true),
(75,59,3,true),
(75,60,3,false),
(75,61,3,false),
(75,62,3,false),
(75,63,3,false),
(75,64,3,false),
(75,65,3,false),
(75,66,3,false),
(75,67,3,false),
(75,68,3,false),
(75,69,3,false),
(75,70,3,false),
(75,71,3,false),
(75,72,4,false),
(75,73,5,false),
(75,74,6,false),
(75,75,7,false),
(75,76,8,false),
(75,77,9,false),
(76,-149,-1,true),
(76,-76,9,false),
(76,-75,8,false),
(76,-74,7,false),
(76,-73,6,false),
(76,-72,5,false),
(76,-71,4,false),
(76,-70,4,false),
(76,-69,4,false),
(76,-68,4,false),
(76,-67,4,false),
(76,-66,4,false),
(76,-65,4,false),
(76,-64,4,false),
(76,-63,4,false),
(76,-62,4,false),
(76,-61,4,false),
(76,-60,4,false),
(76,-59,4,false),
(76,-58,4,false),
(76,-57,4,false),
(76,-56,4,false),
(76,-55,4,false),
(76,-54,4,false),
(76,-53,4,false),
(76,-52,4,false),
(76,-51,5,false),
(76,-50,6,false),
(76,-49,7,false),
(76,-48,8,false),
(76,-47,9,false),
(76,-39,-1,true),
(76,-37,-1,true),
(76,-19,9,false),
(76,-18,8,false),
(76,-17,7,false),
(76,-16,6,false),
(76,-15,5,false),
(76,-14,4,false),
(76,-13,3,false),
(76,-12,2,true),
(76,13,2,true),
(76,14,3,false),
(76,15,4,false),
(76,16,5,false),
(76,17,6,false),
(76,18,7,false),
(76,19,8,false),
(76,20,9,false),
(76,47,9,false),
(76,48,8,false),
(76,49,7,false),
(76,50,6,false),
(76,51,5,false),
(76,52,4,false),
(76,53,4,false),
(76,54,4,false),
(76,55,4,false),
(76,56,4,true),
(76,59,4,true),
(76,60,4,false),
(76,61,4,false),
(76,62,4,false),
(76,63,4,false),
(76,64,4,false),
(76,65,4,false),
(76,66,4,false),
(76,67,4,false),
(76,68,4,false),
(76,69,4,false),
(76,70,4,false),
(76,71,4,false),
(76,72,5,false),
(76,73,6,false),
(76,74,7,false),
(76,75,8,false),
(76,76,9,false),
(77,-149,-1,true),
(77,-75,9,false),
(77,-74,8,false),
(77,-73,7,false),
(77,-72,6,false),
(77,-71,5,false),
(77,-70,5,false),
(77,-69,5,false),
(77,-68,5,false),
(77,-67,5,false),
(77,-66,5,false),
(77,-65,5,false),
(77,-64,5,false),
(77,-63,5,false),
(77,-62,5,false),
(77,-61,5,false),
(77,-60,5,false),
(77,-59,5,false),
(77,-58,5,false),
(77,-57,5,false),
(77,-56,5,false),
(77,-55,5,false),
(77,-54,5,false),
(77,-53,5,false),
(77,-52,5,false),
(77,-51,6,false),
(77,-50,7,false),
(77,-49,8,false),
(77,-48,9,false),
(77,-39,-1,true),
(77,-37,-1,true),
(77,-19,9,false),
(77,-18,8,false),
(77,-17,7,false),
(77,-16,6,false),
(77,-15,5,false),
(77,-14,4,false),
(77,-13,3,false),
(77,-12,2,true),
(77,13,2,true),
(77,14,3,false),
(77,15,4,false),
(77,16,5,false),
(77,17,6,false),
(77,18,7,false),
(77,19,8,false),
(77,20,9,false),
(77,48,9,false),
(77,49,8,false),
(77,50,7,false),
(77,51,6,false),
(77,52,5,false),
(77,53,5,false),
(77,54,5,false),
(77,55,5,false),
(77,56,5,true),
(77,59,5,true),
(77,60,5,false),
(77,61,5,false),
(77,62,5,false),
(77,63,5,false),
(77,64,5,false),
(77,65,5,false),
(77,66,5,false),
(77,67,5,false),
(77,68,5,false),
(77,69,5,false),
(77,70,5,false),
(77,71,5,false),
(77,72,6,false),
(77,73,7,false),
(77,74,8,false),
(77,75,9,false),
(78,-149,-1,true),
(78,-74,9,false),
(78,-73,8,false),
(78,-72,7,false),
(78,-71,6,false),
(78,-70,6,false),
(78,-69,6,false),
(78,-68,6,false),
(78,-67,6,false),
(78,-66,6,false),
(78,-65,6,false),
(78,-64,6,false),
(78,-63,6,false),
(78,-62,6,false),
(78,-61,6,false),
(78,-60,6,false),
(78,-59,6,false),
(78,-58,6,false),
(78,-57,6,false),
(78,-56,6,false),
(78,-55,6,false),
(78,-54,6,false),
(78,-53,6,false),
(78,-52,6,false),
(78,-51,7,false),
(78,-50,8,false),
(78,-49,9,false),
(78,-39,-1,true),
(78,-37,-1,true),
(78,-19,9,false),
(78,-18,8,false),
(78,-17,7,false),
(78,-16,6,false),
(78,-15,5,false),
(78,-14,4,false),
(78,-13,3,false),
(78,-12,2,true),
(78,13,2,true),
(78,14,3,false),
(78,15,4,false),
(78,16,5,false),
(78,17,6,false),
(78,18,7,false),
(78,19,8,false),
(78,20,9,false),
(78,49,9,false),
(78,50,8,false),
(78,51,7,false),
(78,52,6,false),
(78,53,6,false),
(78,54,6,false),
(78,55,6,false),
(78,56,6,true),
(78,59,6,true),
(78,60,6,false),
(78,61,6,false),
(78,62,6,false),
(78,63,6,false),
(78,64,6,false),
(78,65,6,false),
(78,66,6,false),
(78,67,6,false),
(78,68,6,false),
(78,69,6,false),
(78,70,6,false),
(78,71,6,false),
(78,72,7,false),
(78,73,8,false),
(78,74,9,false),
(79,-149,-1,true),
(79,-73,9,false),
(79,-72,8,false),
(79,-71,7,false),
(79,-70,7,false),
(79,-69,7,false),
(79,-68,7,false),
(79,-67,7,false),
(79,-66,7,false),
(79,-65,7,false),
(79,-64,7,false),
(79,-63,7,false),
(79,-62,7,false),
(79,-61,7,false),
(79,-60,7,false),
(79,-59,7,false),
(79,-58,7,false),
(79,-57,7,false),
(79,-56,7,false),
(79,-55,7,false),
(79,-54,7,false),
(79,-53,7,false),
(79,-52,7,false),
(79,-51,8,false),
(79,-50,9,false),
(79,-39,-1,true),
(79,-37,-1,true),
(79,-19,9,false),
(79,-18,8,false),
(79,-17,7,false),
(79,-16,6,false),
(79,-15,5,false),
(79,-14,4,false),
(79,-13,3,false),
(79,-12,2,true),
(79,13,2,true),
(79,14,3,false),
(79,15,4,false),
(79,16,5,false),
(79,17,6,false),
(79,18,7,false),
(79,19,8,false),
(79,20,9,false),
(79,50,9,false),
(79,51,8,false),
(79,52,7,false),
(79,53,7,false),
(79,54,7,false),
(79,55,7,false),
(79,56,7,true),
(79,59,7,true),
(79,60,7,false),
(79,61,7,false),
(79,62,7,false),
(79,63,7,false),
(79,64,7,false),
(79,65,7,false),
(79,66,7,false),
(79,67,7,false),
(79,68,7,false),
(79,69,7,false),
(79,70,7,false),
(79,71,7,false),
(79,72,8,false),
(79,73,9,false),
(80,-149,-1,true),
(80,-72,9,false),
(80,-71,8,false),
(80,-70,8,false),
(80,-69,8,false),
(80,-68,8,false),
(80,-67,8,false),
(80,-66,8,false),
(80,-65,8,false),
(80,-64,8,false),
(80,-63,8,false),
(80,-62,8,false),
(80,-61,8,false),
(80,-60,8,false),
(80,-59,8,false),
(80,-58,8,false),
(80,-57,8,false),
(80,-56,8,false),
(80,-55,8,false),
(80,-54,8,false),
(80,-53,8,false),
(80,-52,8,false),
(80,-51,9,false),
(80,-39,-1,true),
(80,-37,-1,true),
(80,-19,9,false),
(80,-18,8,false),
(80,-17,7,false),
(80,-16,6,false),
(80,-15,5,false),
(80,-14,4,false),
(80,-13,3,false),
(80,-12,2,true),
(80,13,2,true),
(80,14,3,false),
(80,15,4,false),
(80,16,5,false),
(80,17,6,false),
(80,18,7,false),
(80,19,8,false),
(80,20,9,false),
(80,51,9,false),
(80,52,8,false),
(80,53,8,false),
(80,54,8,false),
(80,55,8,false),
(80,56,8,true),
(80,59,8,true),
(80,60,8,false),
(80,61,8,false),
(80,62,8,false),
(80,63,8,false),
(80,64,8,false),
(80,65,8,false),
(80,66,8,false),
(80,67,8,false),
(80,68,8,false),
(80,69,8,false),
(80,70,8,false),
(80,71,8,false),
(80,72,9,false),
(81,-149,-1,true),
(81,-71,9,false),
(81,-70,9,false),
(81,-69,9,false),
(81,-68,9,false),
(81,-67,9,false),
(81,-66,9,false),
(81,-65,9,false),
(81,-64,9,false),
(81,-63,9,false),
(81,-62,9,false),
(81,-61,9,false),
(81,-60,9,false),
(81,-59,9,false),
(81,-58,9,false),
(81,-57,9,false),
(81,-56,9,false),
(81,-55,9,false),
(81,-54,9,false),
(81,-53,9,false),
(81,-52,9,false),
(81,-39,-1,true),
(81,-37,-1,true),
(81,-19,9,false),
(81,-18,8,false),
(81,-17,7,false),
(81,-16,6,false),
(81,-15,5,false),
(81,-14,4,false),
(81,-13,3,false),
(81,-12,2,true),
(81,13,2,true),
(81,14,3,false),
(81,15,4,false),
(81,16,5,false),
(81,17,6,false),
(81,18,7,false),
(81,19,8,false),
(81,20,9,false),
(81,52,9,false),
(81,53,9,false),
(81,54,9,false),
(81,55,9,false),
(81,56,9,true),
(81,59,9,true),
(81,60,9,false),
(81,61,9,false),
(81,62,9,false),
(81,63,9,false),
(81,64,9,false),
(81,65,9,false),
(81,66,9,false),
(81,67,9,false),
(81,68,9,false),
(81,69,9,false),
(81,70,9,false),
(81,71,9,false),
(82,-149,-1,true),
(82,-39,-1,true),
(82,-37,-1,true),
(82,-19,9,false),
(82,-18,8,false),
(82,-17,7,false),
(82,-16,6,false),
(82,-15,5,false),
(82,-14,4,false),
(82,-13,3,false),
(82,-12,2,true),
(82,13,2,true),
(82,14,3,false),
(82,15,4,false),
(82,16,5,false),
(82,17,6,false),
(82,18,7,false),
(82,19,8,false),
(82,20,9,false),
(82,56,-1,true),
(82,59,-1,true),
(83,-149,-1,true),
(83,-39,-1,true),
(83,-37,-1,true),
(83,-19,9,false),
(83,-18,8,false),
(83,-17,7,false),
(83,-16,6,false),
(83,-15,5,false),
(83,-14,4,false),
(83,-13,3,false),
(83,-12,2,true),
(83,13,2,true),
(83,14,3,false),
(83,15,4,false),
(83,16,5,false),
(83,17,6,false),
(83,18,7,false),
(83,19,8,false),
(83,20,9,false),
(83,56,-1,true),
(83,59,-1,true),
(84,-149,-1,true),
(84,-39,-1,true),
(84,-37,-1,true),
(84,-19,9,false),
(84,-18,8,false),
(84,-17,7,false),
(84,-16,6,false),
(84,-15,5,false),
(84,-14,4,false),
(84,-13,3,false),
(84,-12,2,true),
(84,13,2,true),
(84,14,3,false),
(84,15,4,false),
(84,16,5,false),
(84,17,6,false),
(84,18,7,false),
(84,19,8,false),
(84,20,9,false),
(84,56,-1,true),
(84,59,-1,true),
(85,-149,-1,true),
(85,-39,-1,true),
(85,-37,-1,true),
(85,-19,9,false),
(85,-18,8,false),
(85,-17,7,false),
(85,-16,6,false),
(85,-15,5,false),
(85,-14,4,false),
(85,-13,3,false),
(85,-12,2,true),
(85,13,2,true),
(85,14,3,false),
(85,15,4,false),
(85,16,5,false),
(85,17,6,false),
(85,18,7,false),
(85,19,8,false),
(85,20,9,false),
(85,56,-1,true),
(85,59,-1,true),
(86,-149,-1,true),
(86,-39,-1,true),
(86,-37,-1,true),
(86,-19,9,false),
(86,-18,8,false),
(86,-17,7,false),
(86,-16,6,false),
(86,-15,5,false),
(86,-14,4,false),
(86,-13,3,false),
(86,-12,2,true),
(86,13,2,true),
(86,14,3,false),
(86,15,4,false),
(86,16,5,false),
(86,17,6,false),
(86,18,7,false),
(86,19,8,false),
(86,20,9,false),
(86,56,-1,true),
(86,59,-1,true),
(87,-149,-1,true),
(87,-39,-1,true),
(87,-37,-1,true),
(87,-19,9,false),
(87,-18,8,false),
(87,-17,7,false),
(87,-16,6,false),
(87,-15,5,false),
(87,-14,4,false),
(87,-13,3,false),
(87,-12,2,true),
(87,13,2,true),
(87,14,3,false),
(87,15,4,false),
(87,16,5,false),
(87,17,6,false),
(87,18,7,false),
(87,19,8,false),
(87,20,9,false),
(87,56,-1,true),
(87,59,-1,true),
(88,-149,-1,true),
(88,-39,-1,true),
(88,-37,-1,true),
(88,-19,9,false),
(88,-18,8,false),
(88,-17,7,false),
(88,-16,6,false),
(88,-15,5,false),
(88,-14,4,false),
(88,-13,3,false),
(88,-12,2,true),
(88,13,2,true),
(88,14,3,false),
(88,15,4,false),
(88,16,5,false),
(88,17,6,false),
(88,18,7,false),
(88,19,8,false),
(88,20,9,false),
(88,56,-1,true),
(88,59,-1,true),
(89,-149,-1,true),
(89,-39,-1,true),
(89,-37,-1,true),
(89,-19,9,false),
(89,-18,8,false),
(89,-17,7,false),
(89,-16,6,false),
(89,-15,5,false),
(89,-14,4,false),
(89,-13,3,false),
(89,-12,2,true),
(89,13,2,true),
(89,14,3,false),
(89,15,4,false),
(89,16,5,false),
(89,17,6,false),
(89,18,7,false),
(89,19,8,false),
(89,20,9,false),
(89,56,-1,true),
(89,59,-1,true),
(90,-149,-1,true),
(90,-39,-1,true),
(90,-37,-1,true),
(90,-19,9,false),
(90,-18,8,false),
(90,-17,7,false),
(90,-16,6,false),
(90,-15,5,false),
(90,-14,4,false),
(90,-13,3,false),
(90,-12,2,true),
(90,13,2,true),
(90,14,3,false),
(90,15,4,false),
(90,16,5,false),
(90,17,6,false),
(90,18,7,false),
(90,19,8,false),
(90,20,9,false),
(90,56,-1,true),
(90,59,-1,true),
(91,-149,-1,true),
(91,-39,-1,true),
(91,-37,-1,true),
(91,-19,9,false),
(91,-18,8,false),
(91,-17,7,false),
(91,-16,6,false),
(91,-15,5,false),
(91,-14,4,false),
(91,-13,3,false),
(91,-12,2,true),
(91,13,2,true),
(91,14,3,true),
(91,15,4,true),
(91,16,5,true),
(91,17,6,true),
(91,18,7,true),
(91,19,8,true),
(91,20,9,true),
(91,21,-1,true),
(91,22,-1,true),
(91,23,-1,true),
(91,24,-1,true),
(91,25,-1,true),
(91,26,-1,true),
(91,27,-1,true),
(91,28,-1,true),
(91,29,-1,true),
(91,30,-1,true),
(91,31,-1,true),
(91,32,-1,true),
(91,33,-1,true),
(91,34,-1,true),
(91,56,-1,true),
(91,59,-1,true),
(92,-149,-1,true),
(92,-39,-1,true),
(92,-37,-1,true),
(92,-18,9,false),
(92,-17,8,false),
(92,-16,7,false),
(92,-15,6,false),
(92,-14,5,false),
(92,-13,4,false),
(92,-12,3,true),
(92,35,-1,true),
(92,56,-1,true),
(92,59,-1,true),
(93,-149,-1,true),
(93,-39,-1,true),
(93,-37,-1,true),
(93,-17,9,false),
(93,-16,8,false),
(93,-15,7,false),
(93,-14,6,false),
(93,-13,5,false),
(93,-12,4,true),
(93,36,-1,true),
(93,56,-1,true),
(93,59,-1,true),
(94,-149,-1,true),
(94,-39,-1,true),
(94,-37,-1,true),
(94,-16,9,false),
(94,-15,8,false),
(94,-14,7,false),
(94,-13,6,false),
(94,-12,5,false),
(94,-11,4,true),
(94,-10,3,true),
(94,-9,2,true),
(94,-8,2,true),
(94,-7,2,true),
(94,-6,2,true),
(94,-5,2,true),
(94,-4,2,true),
(94,-3,2,true),
(94,-2,2,true),
(94,1,2,true),
(94,2,2,true),
(94,3,2,true),
(94,4,2,true),
(94,5,2,true),
(94,6,2,true),
(94,7,2,true),
(94,8,2,true),
(94,9,2,true),
(94,10,2,true),
(94,11,3,true),
(94,12,4,true),
(94,13,5,true),
(94,14,6,true),
(94,15,7,true),
(94,16,8,true),
(94,17,9,true),
(94,18,-1,true),
(94,19,-1,true),
(94,20,-1,true),
(94,21,-1,true),
(94,22,-1,true),
(94,23,-1,true),
(94,24,-1,true),
(94,25,-1,true),
(94,26,-1,true),
(94,27,-1,true),
(94,28,-1,true),
(94,29,-1,true),
(94,30,-1,true),
(94,31,-1,true),
(94,32,-1,true),
(94,33,-1,true),
(94,34,-1,true),
(94,35,-1,true),
(94,56,-1,true),
(94,59,-1,true),
(95,-149,-1,true),
(95,-39,-1,true),
(95,-37,-1,true),
(95,-15,9,false),
(95,-14,8,false),
(95,-13,7,false),
(95,-12,6,false),
(95,-11,5,false),
(95,-10,4,false),
(95,-9,3,false),
(95,-8,3,false),
(95,-7,3,false),
(95,-6,3,false),
(95,-5,3,false),
(95,-4,3,false),
(95,-3,3,false),
(95,-2,3,true),
(95,1,3,true),
(95,2,3,false),
(95,3,3,false),
(95,4,3,false),
(95,5,3,false),
(95,6,3,false),
(95,7,3,false),
(95,8,3,false),
(95,9,3,false),
(95,10,3,false),
(95,11,4,false),
(95,12,5,false),
(95,13,6,false),
(95,14,7,false),
(95,15,8,false),
(95,16,9,false),
(95,56,-1,true),
(95,59,-1,true),
(96,-149,-1,true),
(96,-39,-1,true),
(96,-37,-1,true),
(96,-14,9,false),
(96,-13,8,false),
(96,-12,7,false),
(96,-11,6,false),
(96,-10,5,false),
(96,-9,4,false),
(96,-8,4,false),
(96,-7,4,false),
(96,-6,4,false),
(96,-5,4,false),
(96,-4,4,false),
(96,-3,4,false),
(96,-2,4,true),
(96,1,4,true),
(96,2,4,false),
(96,3,4,false),
(96,4,4,false),
(96,5,4,false),
(96,6,4,false),
(96,7,4,false),
(96,8,4,false),
(96,9,4,false),
(96,10,4,false),
(96,11,5,false),
(96,12,6,false),
(96,13,7,false),
(96,14,8,false),
(96,15,9,false),
(96,56,-1,true),
(96,59,-1,true),
(97,-149,-1,true),
(97,-39,-1,true),
(97,-37,-1,true),
(97,-13,9,false),
(97,-12,8,false),
(97,-11,7,false),
(97,-10,6,false),
(97,-9,5,false),
(97,-8,5,false),
(97,-7,5,false),
(97,-6,5,false),
(97,-5,5,false),
(97,-4,5,false),
(97,-3,5,false),
(97,-2,5,true),
(97,1,5,true),
(97,2,5,false),
(97,3,5,false),
(97,4,5,false),
(97,5,5,false),
(97,6,5,false),
(97,7,5,false),
(97,8,5,false),
(97,9,5,false),
(97,10,5,false),
(97,11,6,false),
(97,12,7,false),
(97,13,8,false),
(97,14,9,false),
(97,56,-1,true),
(97,59,-1,true),
(98,-149,-1,true),
(98,-39,-1,true),
(98,-37,-1,true),
(98,-12,9,false),
(98,-11,8,false),
(98,-10,7,false),
(98,-9,6,false),
(98,-8,6,false),
(98,-7,6,false),
(98,-6,6,false),
(98,-5,6,false),
(98,-4,6,false),
(98,-3,6,false),
(98,-2,6,true),
(98,1,6,true),
(98,2,6,false),
(98,3,6,false),
(98,4,6,false),
(98,5,6,false),
(98,6,6,false),
(98,7,6,false),
(98,8,6,false),
(98,9,6,false),
(98,10,6,false),
(98,11,7,false),
(98,12,8,false),
(98,13,9,false),
(98,56,-1,true),
(98,59,-1,true),
(99,-149,-1,true),
(99,-39,-1,true),
(99,-37,-1,true),
(99,-11,9,false),
(99,-10,8,false),
(99,-9,7,false),
(99,-8,7,false),
(99,-7,7,false),
(99,-6,7,false),
(99,-5,7,false),
(99,-4,7,false),
(99,-3,7,false),
(99,-2,7,true),
(99,1,7,true),
(99,2,7,false),
(99,3,7,false),
(99,4,7,false),
(99,5,7,false),
(99,6,7,false),
(99,7,7,false),
(99,8,7,false),
(99,9,7,false),
(99,10,7,false),
(99,11,8,false),
(99,12,9,false),
(99,56,-1,true),
(99,59,-1,true),
(100,-149,-1,true),
(100,-39,-1,true),
(100,-37,-1,true),
(100,-10,9,false),
(100,-9,8,false),
(100,-8,8,false),
(100,-7,8,false),
(100,-6,8,false),
(100,-5,8,false),
(100,-4,8,false),
(100,-3,8,false),
(100,-2,8,true),
(100,1,8,true),
(100,2,8,false),
(100,3,8,false),
(100,4,8,false),
(100,5,8,false),
(100,6,8,false),
(100,7,8,false),
(100,8,8,false),
(100,9,8,false),
(100,10,8,false),
(100,11,9,false),
(100,56,-1,true),
(100,59,-1,true),
(101,-149,-1,true),
(101,-39,-1,true),
(101,-37,-1,true),
(101,-9,9,false);

INSERT INTO shop.land_proximity (x, y, distance_to_plaza, adjacent_to_road) VALUES
(101,-8,9,false),
(101,-7,9,false),
(101,-6,9,false),
(101,-5,9,false),
(101,-4,9,false),
(101,-3,9,false),
(101,-2,9,true),
(101,1,9,true),
(101,2,9,false),
(101,3,9,false),
(101,4,9,false),
(101,5,9,false),
(101,6,9,false),
(101,7,9,false),
(101,8,9,false),
(101,9,9,false),
(101,10,9,false),
(101,56,-1,true),
(101,59,-1,true),
(102,-149,-1,true),
(102,-39,-1,true),
(102,-37,-1,true),
(102,-2,-1,true),
(102,1,-1,true),
(102,56,-1,true),
(102,59,-1,true),
(103,-149,-1,true),
(103,-39,-1,true),
(103,-37,-1,true),
(103,-2,-1,true),
(103,1,-1,true),
(103,56,-1,true),
(103,59,-1,true),
(104,-149,-1,true),
(104,-39,-1,true),
(104,-37,-1,true),
(104,-2,-1,true),
(104,1,-1,true),
(104,56,-1,true),
(104,59,-1,true),
(105,-149,-1,true),
(105,-39,-1,true),
(105,-37,-1,true),
(105,-2,-1,true),
(105,1,-1,true),
(105,56,-1,true),
(105,59,-1,true),
(106,-149,-1,true),
(106,-39,-1,true),
(106,-37,-1,true),
(106,-2,-1,true),
(106,1,-1,true),
(106,56,-1,true),
(106,59,-1,true),
(107,-149,-1,true),
(107,-39,-1,true),
(107,-37,-1,true),
(107,-2,-1,true),
(107,1,-1,true),
(107,56,-1,true),
(107,59,-1,true),
(108,-149,-1,true),
(108,-39,-1,true),
(108,-37,-1,true),
(108,-2,-1,true),
(108,1,-1,true),
(108,56,-1,true),
(108,59,-1,true),
(109,-149,-1,true),
(109,-39,-1,true),
(109,-37,-1,true),
(109,-2,-1,true),
(109,1,-1,true),
(109,56,-1,true),
(109,59,-1,true),
(110,-149,-1,true),
(110,-39,-1,true),
(110,-37,-1,true),
(110,-2,-1,true),
(110,1,-1,true),
(110,56,-1,true),
(110,59,-1,true),
(111,-149,-1,true),
(111,-39,-1,true),
(111,-37,-1,true),
(111,-2,-1,true),
(111,1,-1,true),
(111,56,-1,true),
(111,59,-1,true),
(112,-149,-1,true),
(112,-39,-1,true),
(112,-37,-1,true),
(112,-2,-1,true),
(112,1,-1,true),
(112,56,-1,true),
(112,59,-1,true),
(113,-149,-1,true),
(113,-39,-1,true),
(113,-37,-1,true),
(113,-2,-1,true),
(113,1,-1,true),
(113,56,-1,true),
(113,59,-1,true),
(114,-149,-1,true),
(114,-39,-1,true),
(114,-37,-1,true),
(114,-2,-1,true),
(114,1,-1,true),
(114,56,-1,true),
(114,59,-1,true),
(115,-149,-1,true),
(115,-39,-1,true),
(115,-37,-1,true),
(115,-2,-1,true),
(115,1,-1,true),
(115,56,-1,true),
(115,59,-1,true),
(116,-149,-1,true),
(116,-39,-1,true),
(116,-37,-1,true),
(116,-2,-1,true),
(116,1,-1,true),
(116,56,-1,true),
(116,59,-1,true),
(117,-149,-1,true),
(117,-39,-1,true),
(117,-37,-1,true),
(117,-2,-1,true),
(117,1,-1,true),
(117,56,-1,true),
(117,59,-1,true),
(118,-149,-1,true),
(118,-39,-1,true),
(118,-37,-1,true),
(118,-2,-1,true),
(118,1,-1,true),
(118,56,-1,true),
(118,59,-1,true),
(119,-149,-1,true),
(119,-39,-1,true),
(119,-37,-1,true),
(119,-2,-1,true),
(119,1,-1,true),
(119,56,-1,true),
(119,59,-1,true),
(120,-149,-1,true),
(120,-39,-1,true),
(120,-37,-1,true),
(120,-2,-1,true),
(120,1,-1,true),
(120,56,-1,true),
(120,59,-1,true),
(121,-149,-1,true),
(121,-39,-1,true),
(121,-37,-1,true),
(121,-2,-1,true),
(121,1,-1,true),
(121,56,-1,true),
(121,59,-1,true),
(122,-149,-1,true),
(122,-39,-1,true),
(122,-37,-1,true),
(122,-2,-1,true),
(122,1,-1,true),
(122,56,-1,true),
(122,59,-1,true),
(123,-149,-1,true),
(123,-39,-1,true),
(123,-37,-1,true),
(123,-2,-1,true),
(123,1,-1,true),
(123,56,-1,true),
(123,59,-1,true),
(124,-149,-1,true),
(124,-39,-1,true),
(124,-37,-1,true),
(124,-2,-1,true),
(124,1,-1,true),
(124,56,-1,true),
(124,59,-1,true),
(125,-149,-1,true),
(125,-39,-1,true),
(125,-37,-1,true),
(125,-2,-1,true),
(125,1,-1,true),
(125,56,-1,true),
(125,59,-1,true),
(126,-149,-1,true),
(126,-39,-1,true),
(126,-37,-1,true),
(126,-2,-1,true),
(126,1,-1,true),
(126,56,-1,true),
(126,59,-1,true),
(127,-149,-1,true),
(127,-39,-1,true),
(127,-37,-1,true),
(127,-2,-1,true),
(127,1,-1,true),
(127,56,-1,true),
(127,59,-1,true),
(128,-149,-1,true),
(128,-39,-1,true),
(128,-37,-1,true),
(128,-2,-1,true),
(128,1,-1,true),
(128,56,-1,true),
(128,59,-1,true),
(129,-149,-1,true),
(129,-39,-1,true),
(129,-37,-1,true),
(129,-2,-1,true),
(129,1,-1,true),
(129,56,-1,true),
(129,59,-1,true),
(130,-149,-1,true),
(130,-39,-1,true),
(130,-37,-1,true),
(130,-2,-1,true),
(130,1,-1,true),
(130,56,-1,true),
(130,59,-1,true),
(131,-149,-1,true),
(131,-39,-1,true),
(131,-37,-1,true),
(131,-2,-1,true),
(131,1,-1,true),
(131,56,-1,true),
(131,59,-1,true),
(132,-149,-1,true),
(132,-39,-1,true),
(132,-37,-1,true),
(132,-2,-1,true),
(132,1,-1,true),
(132,56,-1,true),
(132,59,-1,true),
(133,-149,-1,true),
(133,-39,-1,true),
(133,-37,-1,true),
(133,-2,-1,true),
(133,1,-1,true),
(133,56,-1,true),
(133,59,-1,true),
(134,-149,-1,true),
(134,-39,-1,true),
(134,-37,-1,true),
(134,-2,-1,true),
(134,1,-1,true),
(134,56,-1,true),
(134,59,-1,true),
(135,-149,-1,true),
(135,-39,-1,true),
(135,-37,-1,true),
(135,-2,-1,true),
(135,1,-1,true),
(135,56,-1,true),
(135,59,-1,true),
(136,-149,-1,true),
(136,-39,-1,true),
(136,-37,-1,true),
(136,-2,-1,true),
(136,1,-1,true),
(136,56,-1,true),
(136,59,-1,true),
(137,-149,-1,true),
(137,-39,-1,true),
(137,-37,-1,true),
(137,-2,-1,true),
(137,1,-1,true),
(137,56,-1,true),
(137,59,-1,true),
(138,-149,-1,true),
(138,-39,-1,true),
(138,-37,-1,true),
(138,-2,-1,true),
(138,1,-1,true),
(138,56,-1,true),
(138,59,-1,true),
(139,-149,-1,true),
(139,-39,-1,true),
(139,-37,-1,true),
(139,-2,-1,true),
(139,1,-1,true),
(139,56,-1,true),
(139,59,-1,true),
(140,-149,-1,true),
(140,-39,-1,true),
(140,-37,-1,true),
(140,-2,-1,true),
(140,1,-1,true),
(140,56,-1,true),
(140,59,-1,true),
(141,-149,-1,true),
(141,-39,-1,true),
(141,-37,-1,true),
(141,-2,-1,true),
(141,1,-1,true),
(141,56,-1,true),
(141,59,-1,true),
(142,-149,-1,true),
(142,-39,-1,true),
(142,-37,-1,true),
(142,-2,-1,true),
(142,1,-1,true),
(142,56,-1,true),
(142,59,-1,true),
(143,-149,-1,true),
(143,-39,-1,true),
(143,-37,-1,true),
(143,-2,-1,true),
(143,1,-1,true),
(143,56,-1,true),
(143,59,-1,true),
(144,-149,-1,true),
(144,-39,-1,true),
(144,-37,-1,true),
(144,-2,-1,true),
(144,1,-1,true),
(144,56,-1,true),
(144,59,-1,true),
(145,-149,-1,true),
(145,-39,-1,true),
(145,-37,-1,true),
(145,-2,-1,true),
(145,1,-1,true),
(145,56,-1,true),
(145,59,-1,true),
(146,-149,-1,true),
(146,-39,-1,true),
(146,-37,-1,true),
(146,-2,-1,true),
(146,1,-1,true),
(146,56,-1,true),
(146,59,-1,true),
(147,-149,-1,true),
(147,-39,-1,true),
(147,-37,-1,true),
(147,-2,-1,true),
(147,1,-1,true),
(147,56,-1,true),
(147,59,-1,true),
(148,-149,-1,true),
(148,-39,-1,true),
(148,-37,-1,true),
(148,-2,-1,true),
(148,1,-1,true),
(148,56,-1,true),
(148,59,-1,true),
(149,-149,-1,true),
(149,-148,-1,true),
(149,-147,-1,true),
(149,-146,-1,true),
(149,-145,-1,true),
(149,-144,-1,true),
(149,-143,-1,true),
(149,-142,-1,true),
(149,-141,-1,true),
(149,-140,-1,true),
(149,-139,-1,true),
(149,-138,-1,true),
(149,-137,-1,true),
(149,-136,-1,true),
(149,-135,-1,true),
(149,-134,-1,true),
(149,-133,-1,true),
(149,-132,-1,true),
(149,-131,-1,true),
(149,-130,-1,true),
(149,-129,-1,true),
(149,-128,-1,true),
(149,-127,-1,true),
(149,-126,-1,true),
(149,-125,-1,true),
(149,-124,-1,true),
(149,-123,-1,true),
(149,-122,-1,true),
(149,-121,-1,true),
(149,-120,-1,true),
(149,-119,-1,true),
(149,-118,-1,true),
(149,-117,-1,true),
(149,-116,-1,true),
(149,-115,-1,true),
(149,-114,-1,true),
(149,-113,-1,true),
(149,-112,-1,true),
(149,-111,-1,true),
(149,-110,-1,true),
(149,-109,-1,true),
(149,-108,-1,true),
(149,-107,-1,true),
(149,-106,-1,true),
(149,-105,-1,true),
(149,-104,-1,true),
(149,-103,-1,true),
(149,-102,-1,true),
(149,-101,-1,true),
(149,-100,-1,true),
(149,-99,-1,true),
(149,-98,-1,true),
(149,-97,-1,true),
(149,-96,-1,true),
(149,-95,-1,true),
(149,-94,-1,true),
(149,-93,-1,true),
(149,-92,-1,true),
(149,-91,-1,true),
(149,-90,-1,true),
(149,-89,-1,true),
(149,-88,-1,true),
(149,-87,-1,true),
(149,-86,-1,true),
(149,-85,-1,true),
(149,-84,-1,true),
(149,-83,-1,true),
(149,-82,-1,true),
(149,-81,-1,true),
(149,-80,-1,true),
(149,-79,-1,true),
(149,-78,-1,true),
(149,-77,-1,true),
(149,-76,-1,true),
(149,-75,-1,true),
(149,-74,-1,true),
(149,-73,-1,true),
(149,-72,-1,true),
(149,-71,-1,true),
(149,-70,-1,true),
(149,-69,-1,true),
(149,-68,-1,true),
(149,-67,-1,true),
(149,-66,-1,true),
(149,-65,-1,true),
(149,-64,-1,true),
(149,-63,-1,true),
(149,-62,-1,true),
(149,-61,-1,true),
(149,-60,-1,true),
(149,-59,-1,true),
(149,-58,-1,true),
(149,-57,-1,true),
(149,-56,-1,true),
(149,-55,-1,true),
(149,-54,-1,true),
(149,-53,-1,true),
(149,-52,-1,true),
(149,-51,-1,true),
(149,-50,-1,true),
(149,-49,-1,true),
(149,-48,-1,true),
(149,-47,-1,true),
(149,-46,-1,true),
(149,-45,-1,true),
(149,-44,-1,true),
(149,-43,-1,true),
(149,-42,-1,true),
(149,-41,-1,true),
(149,-40,-1,true),
(149,-39,-1,true),
(149,-37,-1,true),
(149,-36,-1,true),
(149,-35,-1,true),
(149,-34,-1,true),
(149,-33,-1,true),
(149,-32,-1,true),
(149,-31,-1,true),
(149,-30,-1,true),
(149,-29,-1,true),
(149,-28,-1,true),
(149,-27,-1,true),
(149,-26,-1,true),
(149,-25,-1,true),
(149,-24,-1,true),
(149,-23,-1,true),
(149,-22,-1,true),
(149,-21,-1,true),
(149,-20,-1,true),
(149,-19,-1,true),
(149,-18,-1,true),
(149,-17,-1,true),
(149,-16,-1,true),
(149,-15,-1,true),
(149,-14,-1,true),
(149,-13,-1,true),
(149,-12,-1,true),
(149,-11,-1,true),
(149,-10,-1,true),
(149,-9,-1,true),
(149,-8,-1,true),
(149,-7,-1,true),
(149,-6,-1,true),
(149,-5,-1,true),
(149,-4,-1,true),
(149,-3,-1,true),
(149,-2,-1,true),
(149,-1,-1,true),
(149,1,-1,true),
(149,56,-1,true),
(149,59,-1,true),
(150,1,-1,true),
(150,56,-1,true),
(150,59,-1,true);

-- The off-chain marketplace's log. `hashed_signature` is keccak256 of the
-- trade signature (shop.trades.hashed_signature), `caller` the
-- transaction's msg sender (for a cancellation, whose signature it cancels),
-- `new_index` the raised signer or contract signature index, `signer` and
-- `assets` the Traded event's trade (its sent/received arrays, read as a unit).
CREATE TABLE shop.trade_event (
    network text NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    block_time bigint NOT NULL,
    marketplace_address varchar(42) NOT NULL,
    kind text NOT NULL,
    caller varchar(42) NOT NULL,
    hashed_signature text,
    new_index numeric(78,0),
    signer varchar(42),
    assets jsonb,
    tx_hash text NOT NULL,
    PRIMARY KEY (network, block_number, log_index),
    CONSTRAINT trade_event_network_known CHECK (network IN ('ethereum', 'matic')),
    CONSTRAINT trade_event_kind_known CHECK (kind IN ('traded', 'signature_cancelled', 'signer_index_increased', 'contract_index_increased')),
    CONSTRAINT trade_event_signature_kinds CHECK ((kind IN ('traded', 'signature_cancelled')) = (hashed_signature IS NOT NULL)),
    CONSTRAINT trade_event_index_kinds CHECK ((kind IN ('signer_index_increased', 'contract_index_increased')) = (new_index IS NOT NULL)),
    CONSTRAINT trade_event_lowercase CHECK (marketplace_address = lower(marketplace_address) AND caller = lower(caller))
);

-- A trade's executions and cancellations: WHERE hashed_signature = ANY($1).
CREATE INDEX trade_event_signature_idx ON shop.trade_event (hashed_signature, kind) WHERE hashed_signature IS NOT NULL;
-- The current signer / contract index of a marketplace: the latest row of
-- (network, marketplace_address, kind, caller) by block.
CREATE INDEX trade_event_index_idx ON shop.trade_event (network, marketplace_address, kind, caller, block_number DESC, log_index DESC) WHERE new_index IS NOT NULL;

-- The chain's verdict on each stored trade, folded from trade_event: `sold`
-- once its Traded executions reach checks.uses, `cancelled` when its signer
-- cancelled the signature (v1/v2 by keccak256 of the signature, v3 by the
-- EIP-712 digest, computed here from the row) or a signer or contract
-- signature index moved away from the one it was signed with, else `open`.
-- Expiry and local cancellations stay read-time rules. Derived: a rebuild
-- refolds every trade; a trade row deleted takes its verdict with it.
-- `digest` is the V3 cancellation key the fold verified (the signature
-- recovers the signer over it): the trade's stored digest, else the one
-- rebuilt from the row. `digest_failed_at` is set while a V3 trade has no
-- such digest (the time of the last attempt, retried after a backoff): its
-- cancellation would go unseen, so the open-listing reads leave it out.
CREATE TABLE shop.trade_chain_state (
    trade_id uuid PRIMARY KEY REFERENCES shop.trades(id) ON DELETE CASCADE,
    network text NOT NULL,
    digest text,
    executions integer NOT NULL DEFAULT 0,
    status text NOT NULL,
    executed_at bigint,
    folded_block bigint NOT NULL,
    digest_failed_at timestamp without time zone,
    CONSTRAINT trade_chain_state_status_known CHECK (status IN ('open', 'sold', 'cancelled')),
    CONSTRAINT trade_chain_state_executions_nonneg CHECK (executions >= 0),
    CONSTRAINT trade_chain_state_digest_or_failure CHECK (digest IS NULL OR digest_failed_at IS NULL)
);

-- A v3 cancellation names the digest: WHERE digest = ANY($1) (the fold's touched set).
CREATE INDEX trade_chain_state_digest_idx ON shop.trade_chain_state (digest) WHERE digest IS NOT NULL;
-- The verdicts waiting for a refold: WHERE folded_block < 0, joined to their
-- trade on the fold's network (the trade's network, not the one the verdict
-- was folded on: a corrected trade refolds on its new network). The digest
-- step sets -1 on a new digest, and a rewind on every verdict of the
-- network; the fold sets the block it folded. Empty between passes.
CREATE INDEX trade_chain_state_unfolded_idx ON shop.trade_chain_state (trade_id) WHERE folded_block < 0;
-- The digest step's retries: the verdicts whose digest could not be
-- established, by their last failure. Only failures: the rows of trades on
-- the other contracts have no digest either, and never a failure.
CREATE INDEX trade_chain_state_digest_failed_idx ON shop.trade_chain_state (digest_failed_at)
    WHERE digest IS NULL AND digest_failed_at IS NOT NULL;

-- The trades inserted since the trade-events fold last ran on their
-- network: the fold's work for trades with no verdict row, recorded when a
-- trade arrives instead of found by reading every trade. `network` is the
-- trade's in lower case, the fold's key. Statement triggers fill it from
-- every writer of `shop.trades`, and queue a trade again under its new
-- network when an update changes it; the fold deletes the rows of its
-- network in the statement that folds them. A trade on no walked network
-- stays queued.
CREATE TABLE shop.trade_fold_queue (
    trade_id uuid PRIMARY KEY REFERENCES shop.trades(id) ON DELETE CASCADE,
    network text NOT NULL
);

-- The fold's read and delete: WHERE network = $1.
CREATE INDEX trade_fold_queue_network_idx ON shop.trade_fold_queue (network);

CREATE FUNCTION shop.queue_trade_fold() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO shop.trade_fold_queue (trade_id, network)
    SELECT id, lower(network) FROM inserted;
    RETURN NULL;
END;
$$;

CREATE TRIGGER trades_queue_fold
AFTER INSERT ON shop.trades
REFERENCING NEW TABLE AS inserted
FOR EACH STATEMENT EXECUTE FUNCTION shop.queue_trade_fold();

-- A trade whose network an update changes is queued under the new one (the
-- row it had moves): a trade with no verdict, or one at -1, is folded where
-- it now is. A trade whose verdict is folded is dropped by the fold, as
-- before. A trigger with transition tables takes no column list, so this
-- runs on every update of `shop.trades` and compares the networks.
CREATE FUNCTION shop.requeue_trade_fold() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO shop.trade_fold_queue (trade_id, network)
    SELECT n.id, lower(n.network)
    FROM updated n JOIN previous o ON o.id = n.id
    WHERE lower(n.network) IS DISTINCT FROM lower(o.network)
    ON CONFLICT (trade_id) DO UPDATE SET network = EXCLUDED.network;
    RETURN NULL;
END;
$$;

CREATE TRIGGER trades_requeue_fold
AFTER UPDATE ON shop.trades
REFERENCING OLD TABLE AS previous NEW TABLE AS updated
FOR EACH STATEMENT EXECUTE FUNCTION shop.requeue_trade_fold();

-- An upgraded database queues, once, every trade that has no verdict row.
-- It runs only when the object pass creates the queue, after the triggers,
-- whose lock on `shop.trades` holds back concurrent writes until the
-- migration commits. The migration runs READ COMMITTED, so this statement's
-- own snapshot sees every trade committed while the lock was awaited.
INSERT INTO shop.trade_fold_queue (trade_id, network)
SELECT t.id, lower(t.network) FROM shop.trades t
WHERE NOT EXISTS (SELECT 1 FROM shop.trade_chain_state s WHERE s.trade_id = t.id);

-- The trades the digest step owes a look (`trade_events::digest_candidates_sql`),
-- under a network in lower case: each trade inserted and each trade whose
-- network or contract an update changes, under its network; each trade whose
-- verdict is deleted (a rebuild), under both walked networks; every trade
-- when the verdicts are truncated, and the seed again when this table is.
-- Statement triggers fill it whichever binary writes, and only the digest
-- step drains it: after its pass, in one statement, it deletes the rows its
-- snapshot shows need no step (a digest or a failure, no V3 contract,
-- another network, no trade). Append-only, one row per change, so a change
-- committed while the step runs keeps its own row. A verdict any fold writes
-- before the step reaches its trade leaves the trade queued.
CREATE TABLE shop.trade_digest_queue (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    trade_id uuid NOT NULL,
    network text NOT NULL
);

-- The step's read and drain: WHERE network = $1.
CREATE INDEX trade_digest_queue_network_idx ON shop.trade_digest_queue (network);

CREATE FUNCTION shop.queue_trade_digest_inserted() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO shop.trade_digest_queue (trade_id, network)
    SELECT id, lower(network) FROM inserted;
    RETURN NULL;
END;
$$;

CREATE TRIGGER trades_queue_digest
AFTER INSERT ON shop.trades
REFERENCING NEW TABLE AS inserted
FOR EACH STATEMENT EXECUTE FUNCTION shop.queue_trade_digest_inserted();

-- A trade an update moves to another network or contract (an import's
-- correction) may now be a V3 trade the step has not seen.
CREATE FUNCTION shop.queue_trade_digest_updated() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO shop.trade_digest_queue (trade_id, network)
    SELECT n.id, lower(n.network)
    FROM updated n JOIN previous o ON o.id = n.id
    WHERE lower(n.network) IS DISTINCT FROM lower(o.network)
       OR lower(n.contract) IS DISTINCT FROM lower(o.contract);
    RETURN NULL;
END;
$$;

CREATE TRIGGER trades_requeue_digest
AFTER UPDATE ON shop.trades
REFERENCING OLD TABLE AS previous NEW TABLE AS updated
FOR EACH STATEMENT EXECUTE FUNCTION shop.queue_trade_digest_updated();

-- A deleted verdict takes its digest with it: the trade is queued under
-- both walked networks. Not only the one its verdict was stored under (a
-- rebuild deletes by that one), nor only the one this statement sees it on:
-- an update committed while the delete is open can move the trade, and the
-- other network's drain can consume that move's row while the verdict it
-- still sees is settled. The drain of the network the trade is not on drops
-- its row. A trade deleted with its verdict has no row left to join.
CREATE FUNCTION shop.queue_trade_digest_unfolded() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO shop.trade_digest_queue (trade_id, network)
    SELECT t.id, n.network
    FROM removed r JOIN shop.trades t ON t.id = r.trade_id
    CROSS JOIN (VALUES ('ethereum'), ('matic')) AS n(network);
    RETURN NULL;
END;
$$;

CREATE TRIGGER trade_chain_state_queue_digest
AFTER DELETE ON shop.trade_chain_state
REFERENCING OLD TABLE AS removed
FOR EACH STATEMENT EXECUTE FUNCTION shop.queue_trade_digest_unfolded();

-- The two reseeds below read `shop.trades` after their TRUNCATE has waited
-- for every open writer of the table. Only at READ COMMITTED does that read
-- see what those writers committed: a snapshot taken before the wait (at
-- REPEATABLE READ or SERIALIZABLE) would miss a trade whose rows the
-- TRUNCATE removed. So a reset at another isolation is refused, and rolled
-- back whole.
CREATE FUNCTION shop.require_read_committed_reset() RETURNS void
LANGUAGE plpgsql AS $$
BEGIN
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'a TRUNCATE that reseeds shop.trade_digest_queue runs at READ COMMITTED (this transaction is %): retry it in a fresh READ COMMITTED transaction',
            current_setting('transaction_isolation');
    END IF;
END;
$$;

-- An offline TRUNCATE of the verdicts (`refuse_online_truncate` refuses it
-- online) fires no DELETE trigger: every trade is queued again, under the
-- network it is on. The TRUNCATE holds its exclusive lock until it commits
-- and every drain reads the verdicts, so no drain runs meanwhile, and a move
-- committed meanwhile keeps its own row for the network it went to.
CREATE FUNCTION shop.queue_trade_digest_reset() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    PERFORM shop.require_read_committed_reset();
    INSERT INTO shop.trade_digest_queue (trade_id, network)
    SELECT id, lower(network) FROM shop.trades;
    RETURN NULL;
END;
$$;

CREATE TRIGGER trade_chain_state_queue_digest_truncate
AFTER TRUNCATE ON shop.trade_chain_state
FOR EACH STATEMENT EXECUTE FUNCTION shop.queue_trade_digest_reset();

-- A TRUNCATE of the queue itself queues again what the object pass seeds:
-- every trade without a verdict and every verdict with neither a digest nor
-- a failure.
CREATE FUNCTION shop.reseed_trade_digest_queue() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    PERFORM shop.require_read_committed_reset();
    INSERT INTO shop.trade_digest_queue (trade_id, network)
    SELECT t.id, lower(t.network) FROM shop.trades t
    LEFT JOIN shop.trade_chain_state s ON s.trade_id = t.id
    WHERE s.trade_id IS NULL OR (s.digest IS NULL AND s.digest_failed_at IS NULL);
    RETURN NULL;
END;
$$;

CREATE TRIGGER trade_digest_queue_reseed
AFTER TRUNCATE ON shop.trade_digest_queue
FOR EACH STATEMENT EXECUTE FUNCTION shop.reseed_trade_digest_queue();

-- An upgraded database queues, once, every trade without a verdict and every
-- verdict with neither a digest nor a failure (the failures index names the
-- rest when due): the trades of every contract, which the step's first pass
-- reads and drains. It runs only when the object pass creates the queue,
-- after the triggers, whose locks on both tables hold back concurrent
-- writes until the migration commits.
INSERT INTO shop.trade_digest_queue (trade_id, network)
SELECT t.id, lower(t.network) FROM shop.trades t
LEFT JOIN shop.trade_chain_state s ON s.trade_id = t.id
WHERE s.trade_id IS NULL OR (s.digest IS NULL AND s.digest_failed_at IS NULL);

-- The Rentals contract's log on Ethereum (the `rentals` chain index,
-- src/shop/rentals/index.rs), the
-- source of every rentals listing's status: a rent (`rented`: the lessor in
-- `signer`, the tenant, the operator, the days and price, and the listing
-- signature it consumed), a claim (`claimed`), and the three nonce bumps
-- (`asset_index_updated` with the signer and the asset, `signer_index_updated`
-- with the signer, `contract_index_updated`), each with the raised index.
-- Keyed by the chain's position, appended with the cursor advance; a reorg
-- rewind deletes past the rewind block and the next fold rebuilds.
CREATE TABLE shop.rental_event (
    network text NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    block_time bigint NOT NULL,
    rentals_address varchar(42) NOT NULL,
    kind text NOT NULL,
    contract_address varchar(42),
    token_id numeric(78,0),
    signer varchar(42),
    tenant varchar(42),
    operator varchar(42),
    rental_days integer,
    price_per_day numeric(78,0),
    is_extension boolean,
    sender varchar(42),
    signature text,
    new_index numeric(78,0),
    tx_hash text NOT NULL,
    PRIMARY KEY (network, block_number, log_index),
    CONSTRAINT rental_event_network_known CHECK (network IN ('ethereum', 'sepolia')),
    CONSTRAINT rental_event_kind_known CHECK (kind IN ('rented', 'claimed', 'asset_index_updated', 'signer_index_updated', 'contract_index_updated')),
    CONSTRAINT rental_event_asset_kinds CHECK ((kind IN ('rented', 'claimed', 'asset_index_updated')) = (contract_address IS NOT NULL AND token_id IS NOT NULL)),
    CONSTRAINT rental_event_rented_fields CHECK ((kind = 'rented') = (signature IS NOT NULL AND tenant IS NOT NULL AND rental_days IS NOT NULL AND price_per_day IS NOT NULL)),
    CONSTRAINT rental_event_index_kinds CHECK ((kind IN ('asset_index_updated', 'signer_index_updated', 'contract_index_updated')) = (new_index IS NOT NULL)),
    CONSTRAINT rental_event_lowercase CHECK (rentals_address = lower(rentals_address) AND (contract_address IS NULL OR contract_address = lower(contract_address)) AND (signature IS NULL OR signature = lower(signature)))
);

-- The fold's per-asset legs: a listing's rent and claim, and the lessor's
-- asset bump (WHERE rentals_address = $2 AND contract_address, token_id = ...).
CREATE INDEX rental_event_asset_idx ON shop.rental_event (rentals_address, contract_address, token_id, block_number, log_index) WHERE contract_address IS NOT NULL;
-- Discover candidate assets by either participant in the wallet rentals route.
CREATE INDEX rental_event_lessor_idx ON shop.rental_event (network, rentals_address, signer) INCLUDE (contract_address, token_id, block_number) WHERE kind = 'rented';
CREATE INDEX rental_event_tenant_idx ON shop.rental_event (network, rentals_address, tenant) INCLUDE (contract_address, token_id, block_number) WHERE kind = 'rented';
-- The rent that consumed a listing: WHERE kind = 'rented' AND signature = lower(r.signature).
CREATE INDEX rental_event_signature_idx ON shop.rental_event (signature) WHERE kind = 'rented';
-- The lessor's signer index: WHERE kind = 'signer_index_updated' AND signer = l.lessor.
CREATE INDEX rental_event_signer_idx ON shop.rental_event (signer, new_index) WHERE kind = 'signer_index_updated';

-- The chain notification producers' progress (shop/src/rentals/notices.rs,
-- shop/src/market/{transfer,sale,royalty,bid}_notices.rs), one row each (names in
-- shop::market::notice_cursor::PRODUCERS), advanced in the transaction that
-- inserts the page's notifications: the last chain position handled;
-- `rental_ended` orders by the rental's end time first. Seeded on the first
-- pass at the published head (kept in seed_*), so history is never announced,
-- unless an operator seeded or moved it back first (`catalyst shop
-- notice-rewind`, notice_cursor::rewind: cursor and seed only move back).
-- A reorg rewind or a late nft backfill within 1,000 blocks of the head moves
-- the rows of the producers that read that index back, never below their
-- seed (notice_cursor::plan_replay); reorg-stable ids keep the replay
-- idempotent. Workload: eleven rows, one update per producer page.
CREATE TABLE shop.notification_cursor (
    producer text PRIMARY KEY,
    end_time bigint,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    seed_end_time bigint,
    seed_block bigint NOT NULL,
    seed_log_index integer NOT NULL,
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    -- Exactly notice_cursor::PRODUCERS (a test compares them).
    CONSTRAINT notification_cursor_producer_known CHECK (producer IN ('transfer_received', 'royalties_earned',
        'rental_started', 'rental_ended', 'sales:traded:ethereum', 'sales:traded:matic', 'sales:order_successful:matic',
        'sales:mint:matic', 'sales:bid_accepted:matic', 'royalties:bid_accepted:matic', 'bid_received')),
    CONSTRAINT notification_cursor_end_time_shape CHECK ((producer = 'rental_ended') = (end_time IS NOT NULL)),
    CONSTRAINT notification_cursor_seed_end_time_shape CHECK ((producer = 'rental_ended') = (seed_end_time IS NOT NULL))
);

-- The MANA transactions wallets reported after sending them (SHOP.md slice
-- 3, src/shop/mana/{executions,tracker}.rs), tracked to a verdict by the
-- `executions-track` job: the
-- expectation columns come from the record the report names (the trade, the
-- order, the rental listing, the label), never from the body; `settlement`
-- is what the receipt proved and the final comparison; `(chain_id, tx_hash)`
-- is the idempotency key of a report. `submitted` -> `mined` -> `settled` |
-- `mismatch`; `reverted` and `dropped` are terminal too.
CREATE TABLE shop.executions (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    chain_id bigint NOT NULL,
    tx_hash text NOT NULL,
    kind text NOT NULL,
    actor varchar(42) NOT NULL,
    venue varchar(42) NOT NULL,
    contract_address varchar(42),
    token_id numeric(78,0),
    reference text,
    expected_price numeric(78,0),
    mana_token varchar(42),
    expected_seller varchar(42),
    expected_owner varchar(42),
    status text NOT NULL DEFAULT 'submitted',
    block_number bigint,
    confirmed_by text,
    settlement jsonb,
    attempts integer NOT NULL DEFAULT 0,
    last_error text,
    next_check_at timestamp without time zone NOT NULL,
    created_at timestamp without time zone NOT NULL,
    updated_at timestamp without time zone NOT NULL,
    UNIQUE (chain_id, tx_hash),
    CONSTRAINT executions_kind_known CHECK (kind IN ('accept_trade', 'execute_order', 'accept_rental', 'register_name', 'transfer', 'cancel_trade', 'cancel_order', 'claim_rental', 'cancel_rental', 'approve_mana')),
    CONSTRAINT executions_status_known CHECK (status IN ('submitted', 'mined', 'reverted', 'settled', 'mismatch', 'dropped')),
    CONSTRAINT executions_confirmed_by_known CHECK (confirmed_by IS NULL OR confirmed_by IN ('receipt', 'index', 'finality')),
    CONSTRAINT executions_tx_hash_shape CHECK (tx_hash ~ '^0x[0-9a-f]{64}$'),
    CONSTRAINT executions_price_nonneg CHECK (expected_price IS NULL OR expected_price >= 0),
    CONSTRAINT executions_lowercase CHECK (actor = lower(actor) AND venue = lower(venue) AND (contract_address IS NULL OR contract_address = lower(contract_address)))
);

-- The tracker's due set: WHERE status IN ('submitted', 'mined') AND next_check_at <= $now ORDER BY next_check_at.
CREATE INDEX executions_due_idx ON shop.executions (next_check_at) WHERE status IN ('submitted', 'mined');
-- A wallet's own executions: WHERE actor = $1 ORDER BY created_at DESC.
CREATE INDEX executions_actor_idx ON shop.executions (actor, created_at DESC);

-- Item co-ownership neighbours (/v3/catalog/suggested), derived from the
-- nft fold by the `item-neighbours` job: for every item held with others,
-- its top neighbours by a cosine over the wallets holding both, shrunk by
-- the co-owner count. Rebuilt whole in one transaction per run; the meta
-- row names the fold it was built from.
CREATE TABLE shop.item_neighbors (
    network text NOT NULL,
    contract_address varchar(42) NOT NULL,
    item_id numeric(78,0) NOT NULL,
    neighbor_network text NOT NULL,
    neighbor_contract_address varchar(42) NOT NULL,
    neighbor_item_id numeric(78,0) NOT NULL,
    sim real NOT NULL,
    support integer NOT NULL,
    rank smallint NOT NULL,
    PRIMARY KEY (network, contract_address, item_id, neighbor_network, neighbor_contract_address, neighbor_item_id),
    CONSTRAINT item_neighbors_sim_range CHECK (sim > 0 AND sim <= 1),
    CONSTRAINT item_neighbors_rank_positive CHECK (rank >= 1)
);

CREATE TABLE shop.item_neighbors_meta (
    id integer PRIMARY KEY CHECK (id = 1),
    built_at timestamp without time zone NOT NULL,
    algorithm text NOT NULL,
    wallets integer NOT NULL,
    items integer NOT NULL,
    rows_written integer NOT NULL,
    source_folded_block_matic bigint,
    source_folded_block_ethereum bigint
);

-- Creator-signed coupons (the old 0013_coupons.sql under marketplace, local
-- authority behind DATA_WRITES_ENABLED) and their on-chain state as the
-- `coupon-state-refresh` job last read it from the CouponManager.
CREATE TABLE shop.coupons (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    network text NOT NULL,
    chain_id integer NOT NULL,
    signer varchar(42) NOT NULL,
    signature text NOT NULL UNIQUE,
    hashed_signature text NOT NULL UNIQUE,
    state_key text NOT NULL UNIQUE,
    coupon_manager varchar(42) NOT NULL,
    coupon_address varchar(42) NOT NULL,
    checks jsonb NOT NULL,
    discount_type smallint NOT NULL,
    discount_ppm integer NOT NULL,
    root text NOT NULL,
    collections text[] NOT NULL,
    effective_since timestamp(3) without time zone NOT NULL,
    expires_at timestamp(3) without time zone NOT NULL,
    created_at timestamp(3) without time zone NOT NULL DEFAULT timezone('UTC', now())::timestamp(3),
    CONSTRAINT coupons_signer_lowercase CHECK (signer = lower(signer)),
    CONSTRAINT coupons_discount_ppm_within_bounds CHECK (discount_ppm >= 50000 AND discount_ppm <= 700000),
    CONSTRAINT coupons_effective_before_expiry CHECK (effective_since < expires_at)
);

-- GET /v1/coupons?signer=: WHERE signer = $1 ORDER BY created_at DESC LIMIT OFFSET.
CREATE INDEX coupons_signer_created_idx ON shop.coupons (signer, created_at DESC);
-- The refresh job's due set: WHERE expires_at > $now AND effective_since <= $now + 1 day.
CREATE INDEX coupons_expires_idx ON shop.coupons (expires_at);

CREATE TABLE shop.coupon_state (
    coupon_id uuid PRIMARY KEY REFERENCES shop.coupons(id) ON DELETE CASCADE,
    uses integer NOT NULL DEFAULT 0,
    cancelled boolean NOT NULL DEFAULT false,
    revoked boolean NOT NULL DEFAULT false,
    checked_at timestamp(3) without time zone NOT NULL DEFAULT timezone('UTC', now())::timestamp(3),
    CONSTRAINT coupon_state_uses_nonneg CHECK (uses >= 0)
);

-- The favorite-discount producer (shop::coupons::favorites): when it started
-- (coupons that took effect earlier are never announced) and each coupon's
-- announcement state. Workload: one row per coupon, written by the one leased
-- job every 5 minutes; the pending scan joins shop.coupons (small). The per
-- user caps read social.notifications, which is the ledger.
CREATE TABLE shop.favorite_discount_cursor (
    id integer PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    started_at timestamp(3) without time zone NOT NULL
);

CREATE TABLE shop.coupon_favorites_announcement (
    coupon_id uuid PRIMARY KEY REFERENCES shop.coupons(id) ON DELETE CASCADE,
    notified_at timestamp(3) without time zone,
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    next_attempt_at timestamp(3) without time zone
);

-- The coupon import (shop::coupons::sync, `COUPONS_SYNC_UPSTREAM_URL`): the
-- pass over the upstream's discounted listings and its cursor, the absolute
-- row of the next unprocessed listing. `last_page_*` is the last page read
-- (its offset and the hash of its ordered listing identities), to catch an
-- upstream that answers the same page at another offset; `attempted` the
-- candidate keys (hashed signatures) the coupon manager was asked about this
-- pass. Workload: one row, written by the one leased job after each manager
-- read and at the end of each page and tick (tens of writes a tick, every 15
-- minutes), each write fenced on the job's lease.
CREATE TABLE shop.coupon_sync_state (
    id integer PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    upstream_url text NOT NULL,
    pass bigint NOT NULL DEFAULT 0,
    next_row bigint NOT NULL DEFAULT 0 CHECK (next_row >= 0),
    started_at timestamp(3) without time zone,
    completed_at timestamp(3) without time zone,
    failed boolean NOT NULL DEFAULT false,
    partial boolean NOT NULL DEFAULT false,
    last_page_skip bigint,
    last_page_fingerprint text,
    attempted text[] NOT NULL DEFAULT '{}',
    rows bigint NOT NULL DEFAULT 0,
    candidates bigint NOT NULL DEFAULT 0,
    imported bigint NOT NULL DEFAULT 0,
    held bigint NOT NULL DEFAULT 0,
    refused bigint NOT NULL DEFAULT 0,
    retry bigint NOT NULL DEFAULT 0,
    no_rpc bigint NOT NULL DEFAULT 0,
    last_error text,
    updated_at timestamp(3) without time zone NOT NULL DEFAULT timezone('UTC', now())::timestamp(3)
);

-- The market federation's signed-action log (src/marketplace/federation.rs,
-- the old market_{bids,orders,trades}_local, market_cancellations and
-- market_bid_acceptances folded into `kind`): each wallet-signed envelope of
-- the DecentralandMarket domain once, keyed by its digest, numbered by one
-- identity `seq` the changes feed pages by. Local authority; no route but
-- /v1/federation/* and /federation/market/* reads it. `signed_at`,
-- `expires_at` and `taken_at` are the envelope's signed unix seconds.
CREATE TABLE shop.fed_actions (
    signature_hash text PRIMARY KEY,
    seq bigint GENERATED ALWAYS AS IDENTITY,
    kind text NOT NULL,
    signer varchar(42) NOT NULL,
    item_id text,
    target_hash text,
    target_kind text,
    price numeric(78,0),
    expires_at bigint,
    fingerprint text,
    buyer text,
    tx_hash text,
    taken_at bigint,
    signed_at bigint NOT NULL,
    message_payload jsonb NOT NULL,
    received_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT fed_actions_seq_key UNIQUE (seq),
    CONSTRAINT fed_actions_kind_known CHECK (kind IN ('bid', 'order', 'trade', 'cancel', 'accept')),
    CONSTRAINT fed_actions_signer_lowercase CHECK (signer = lower(signer)),
    CONSTRAINT fed_actions_listing_shape CHECK ((kind IN ('bid', 'order')) = (item_id IS NOT NULL AND price IS NOT NULL AND expires_at IS NOT NULL)),
    CONSTRAINT fed_actions_target_shape CHECK ((kind IN ('trade', 'cancel', 'accept')) = (target_hash IS NOT NULL)),
    CONSTRAINT fed_actions_cancel_shape CHECK ((kind = 'cancel') = (target_kind IS NOT NULL) AND (target_kind IS NULL OR target_kind IN ('bid', 'order'))),
    CONSTRAINT fed_actions_trade_shape CHECK ((kind = 'trade') = (buyer IS NOT NULL AND tx_hash IS NOT NULL AND taken_at IS NOT NULL)),
    CONSTRAINT fed_actions_buyer_lowercase CHECK (buyer = lower(buyer)),
    CONSTRAINT fed_actions_price_nonneg CHECK (price >= 0)
);
-- The lists `WHERE kind = $1 ORDER BY seq DESC LIMIT 500`, the changes feed
-- `WHERE kind = $1 AND seq > $2 ORDER BY seq LIMIT $3`, the snapshot's
-- `max(seq)` and digests per kind.
CREATE INDEX fed_actions_kind_seq_idx ON shop.fed_actions (kind, seq);

-- The federation's replay store (crate::fed::check_and_record): a signer's
-- nonce is refused while recorded; kept signed_at + 360 s.
CREATE TABLE shop.fed_seen_nonces (
    signer text NOT NULL,
    nonce text NOT NULL,
    expires_at bigint NOT NULL,
    PRIMARY KEY (signer, nonce)
);
-- The `market-fed-nonce-sweep` job: DELETE ... WHERE expires_at < $1.
CREATE INDEX fed_seen_nonces_expires_idx ON shop.fed_seen_nonces (expires_at);

-- ── checkout: the settlement ledgers (src/shop/checkout; from `economy`) ────

-- Relayer-paid NFT purchases routed to the Landiler escrow. A row is claimed
-- by idempotency key BEFORE the broadcast; the reconciler settles it from
-- receipts. `price_wei` is the execution-time MANA charge; the two usd
-- columns keep a USD-pegged trade's signed amount and the oracle rate used.
-- A leg's signed transaction (`signed_tx`, `forward_signed_tx`) is recorded
-- with its hash before it is broadcast, so a resume re-sends those bytes and
-- signs no second transaction for the leg unless a finalized transaction
-- holds the recorded one's nonce, so it can never mine: two such looks at
-- least ten minutes apart by the database clock (the first kept in
-- `dead_seen_at`) release the leg, and its hash is kept in
-- `released_tx_hashes` (buy) or `released_forward_tx_hashes` (forward),
-- unless the leg was recorded (`recorded_at`, set with each record and
-- cleared by a release; `created_at` for a leg recorded before that column)
-- more than seven days ago. `write_ahead` marks
-- a claim made under that rule: only such a claim with no recorded
-- transaction is ever bought afresh.
CREATE TABLE shop.broker_purchases (
    id bigint PRIMARY KEY GENERATED ALWAYS AS IDENTITY,
    idempotency_key text,
    tx_hash text,
    forward_tx_hash text,
    collection varchar(42) NOT NULL,
    item_id text,
    token_id text,
    minted_token_id text,
    buyer_address varchar(42),
    escrow_address varchar(42) NOT NULL,
    price_wei numeric(78,0) NOT NULL,
    usd_amount_wei numeric(78,0),
    mana_usd_rate_wei numeric(78,0),
    trade_hashed_signature text,
    chain_id bigint NOT NULL,
    mode text NOT NULL,
    status text NOT NULL DEFAULT 'sent',
    signed_tx text,
    forward_signed_tx text,
    write_ahead boolean NOT NULL DEFAULT false,
    dead_seen_at timestamp without time zone,
    released_tx_hashes text[],
    released_forward_tx_hashes text[],
    recorded_at timestamp without time zone,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT broker_purchases_status_known
        CHECK (status IN ('pending', 'sent', 'reverted', 'bought', 'forwarding', 'confirmed', 'error')),
    CONSTRAINT broker_purchases_mode_valid
        CHECK (mode IN ('primary', 'secondary', 'trade', 'name-mint', 'name-secondary')),
    CONSTRAINT broker_purchases_collection_lowercase CHECK (collection = lower(collection)),
    CONSTRAINT broker_purchases_price_nonneg CHECK (price_wei >= 0)
);

-- The claim: INSERT ... ON CONFLICT (idempotency_key) WHERE idempotency_key IS NOT NULL DO NOTHING.
CREATE UNIQUE INDEX broker_purchases_idempotency_key_uidx
    ON shop.broker_purchases (idempotency_key) WHERE idempotency_key IS NOT NULL;
-- A second logical purchase of a one-use signed trade is refused before any gas is spent.
CREATE UNIQUE INDEX broker_purchases_trade_sig_uidx
    ON shop.broker_purchases (trade_hashed_signature)
    WHERE trade_hashed_signature IS NOT NULL AND status NOT IN ('reverted', 'error');
-- Recognize a broker executor by the buy transaction before attributing a sale.
CREATE INDEX broker_activity_released_idx ON shop.broker_purchases USING gin(released_tx_hashes)
    WHERE released_tx_hashes IS NOT NULL;
CREATE INDEX broker_activity_buy_idx ON shop.broker_purchases(chain_id,tx_hash) WHERE tx_hash IS NOT NULL;
-- The reconciler's bounded due set: WHERE status IN (...) ORDER BY id LIMIT 100.
CREATE INDEX broker_purchases_unsettled_idx
    ON shop.broker_purchases (id) WHERE status IN ('sent', 'bought', 'forwarding');

-- LandilerEscrow lifecycle calls (reclaim before unlock, release at/after).
-- As on shop.broker_purchases, the signed transaction (`signed_tx`) is
-- recorded with its hash before it is broadcast, fenced on the claim still
-- being `pending`, and the reconciler re-sends those bytes. Two looks at
-- least ten minutes apart (the first kept in `dead_seen_at`) that find it can
-- never mine release the row to `error`, keeping its hash in
-- `released_tx_hashes`, unless the transaction was recorded (`recorded_at`)
-- more than seven days ago; the same statement puts a usage grant marked
-- `released` by this release back to `active`. A row recorded before these
-- columns has no `signed_tx` and is settled from its receipt alone.
-- `write_ahead` marks a row claimed under the record-before-send rule: one
-- left `pending` with no `tx_hash` sent nothing, so after five minutes (on
-- the database clock, which stamps every claim) a
-- claim with its key (and the same action, collection, token, buyer and
-- escrow) takes it over, and the reconciler marks a keyless one `error`. A
-- row kept from before that rule stays false and is never taken over. The
-- reconciler re-arms a released reclaim and sends it again while it holds
-- fewer than three released hashes, was claimed at most seven days ago and,
-- for an admin grant reclaim, its grant is `revoked`; it also takes over its
-- own re-arm left `pending` that way. `retry_released_count` keeps how many
-- it held when a retry's gas estimate reverted with the item no longer in
-- escrow, and a row with that many is not retried again (other failures stay
-- retryable).
CREATE TABLE shop.escrow_actions (
    id bigint PRIMARY KEY GENERATED ALWAYS AS IDENTITY,
    action text NOT NULL,
    collection varchar(42),
    token_id text,
    buyer varchar(42),
    escrow_address varchar(42),
    tx_hash text,
    idempotency_key text,
    status text NOT NULL DEFAULT 'sent',
    chain_id bigint,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    signed_tx text,
    dead_seen_at timestamp without time zone,
    released_tx_hashes text[],
    recorded_at timestamp without time zone,
    write_ahead boolean NOT NULL DEFAULT false,
    retry_released_count integer,
    CONSTRAINT escrow_actions_action_known CHECK (action IN ('reclaim', 'release')),
    CONSTRAINT escrow_actions_status_known CHECK (status IN ('pending', 'sent', 'confirmed', 'reverted', 'error'))
);

CREATE UNIQUE INDEX escrow_actions_idempotency_key_uidx
    ON shop.escrow_actions (idempotency_key) WHERE idempotency_key IS NOT NULL;
-- The reconciler's due set.
CREATE INDEX escrow_actions_unsettled_idx ON shop.escrow_actions (id) WHERE status = 'sent';
-- The reconciler's stale keyless claims: in-flight keyless rows only, so
-- nearly empty.
CREATE INDEX escrow_actions_keyless_pending_idx ON shop.escrow_actions (id)
    WHERE status = 'pending' AND idempotency_key IS NULL;
-- The reconciler's reclaims released as dead, to send again or report, and
-- their re-arms in flight (to take over one left `pending`).
CREATE INDEX escrow_actions_dead_reclaim_idx ON shop.escrow_actions (id)
    WHERE action = 'reclaim' AND status IN ('error', 'pending')
      AND cardinality(released_tx_hashes) > 0;

-- Relayer-custodied NAME transfers (the manage/release leg of the NAME lease).
-- `signed_tx`, `dead_seen_at`, `released_tx_hashes`, `recorded_at` and
-- `write_ahead` follow shop.escrow_actions; a stale `write_ahead` claim is
-- taken over only for the same registrar, token and recipient.
CREATE TABLE shop.name_transfers (
    id bigint PRIMARY KEY GENERATED ALWAYS AS IDENTITY,
    idempotency_key text NOT NULL UNIQUE,
    registrar varchar(42) NOT NULL,
    token_id text NOT NULL,
    from_address varchar(42) NOT NULL,
    to_address varchar(42) NOT NULL,
    chain_id bigint NOT NULL,
    tx_hash text,
    status text NOT NULL DEFAULT 'pending',
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    signed_tx text,
    dead_seen_at timestamp without time zone,
    released_tx_hashes text[],
    recorded_at timestamp without time zone,
    write_ahead boolean NOT NULL DEFAULT false,
    CONSTRAINT name_transfers_status_known CHECK (status IN ('pending', 'sent', 'confirmed', 'reverted', 'error'))
);

-- The reconciler's due set.
CREATE INDEX name_transfers_unsettled_idx ON shop.name_transfers (id) WHERE status = 'sent';

-- The escrow lease overlay: while the escrow holds a bought NFT, the buyer may
-- use it. Written by the broker on confirmation; read by the lambdas' owned
-- items routes (UNION ALL over the readers) and the profile filter.
CREATE TABLE shop.usage_grants (
    id bigint PRIMARY KEY GENERATED ALWAYS AS IDENTITY,
    grantee_address varchar(42) NOT NULL,
    urn text NOT NULL,
    token_id text,
    collection varchar(42),
    category text NOT NULL,
    escrow_ref text,
    granted_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    unlock_at timestamp without time zone NOT NULL,
    status text NOT NULL DEFAULT 'active',
    CONSTRAINT usage_grants_grantee_lowercase CHECK (grantee_address = lower(grantee_address)),
    CONSTRAINT usage_grants_category_known CHECK (category IN ('wearable', 'emote')),
    CONSTRAINT usage_grants_status_known CHECK (status IN ('active', 'revoked', 'released'))
);

-- The overlay: WHERE grantee_address = $1 AND status = 'active' AND unlock_at > $now,
-- and the deploy validator's per-item probe (the same grantee prefix, its
-- `urn = ANY($2) OR urn LIKE ANY($3)` a filter on the rows: no btree on urn
-- serves an OR of a LIKE).
CREATE INDEX usage_grants_grantee_idx ON shop.usage_grants (grantee_address) WHERE status = 'active';
-- The broker's idempotent grant write (token_id NULL for a primary mint).
CREATE UNIQUE INDEX usage_grants_natural_key
    ON shop.usage_grants (escrow_ref, urn, token_id) NULLS NOT DISTINCT
    WHERE escrow_ref IS NOT NULL;

-- ═══ The shop-server fold (SHOP.md, "Backend work" 6; src/shop/{outfits,subscriptions,treasury}) ═══
--
-- Derived from shop-server@dc1a8be96's migrations (1751414400000_init-treasury-ledger,
-- 1751500800000_add-treasury-pending-refill, 1752192000000_init-item-notify-requests,
-- 1785456000000_create-outfits); the proceeds reconciliation snapshots
-- (1752278400000) are not carried (that flow pays resale sellers in credits).
-- Money is numeric(78,0) base units (USDC 6 decimals, MANA 18), never a float;
-- the shop-server millisecond timestamps stay bigint where the wire shape
-- exposes them (outfits, the ledger), the waitlist keeps UTC timestamps.

-- Curated shoppable wearable sets, authored by the allowlisted creators
-- (SHOP_OUTFIT_CREATORS). `id` is the client-generated v4 uuid (POST is
-- idempotent on it); items are (contractAddress, itemId) pairs, never trade
-- ids; the publish bar (a thumbnail, both gradient stops, 1..20 items) is the
-- handlers' `is_publishable`, declared here too.
CREATE TABLE shop.outfits (
    id text PRIMARY KEY,
    name text NOT NULL,
    thumbnail_hash text NOT NULL DEFAULT '',
    items jsonb NOT NULL,
    body_shape text NOT NULL,
    gradient_from text NOT NULL DEFAULT '',
    gradient_to text NOT NULL DEFAULT '',
    author_address varchar(42) NOT NULL,
    published boolean NOT NULL DEFAULT false,
    created_at bigint NOT NULL,
    updated_at bigint NOT NULL,
    CONSTRAINT outfits_id_uuid CHECK (id ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'),
    CONSTRAINT outfits_name_length CHECK (char_length(name) BETWEEN 1 AND 60),
    CONSTRAINT outfits_thumbnail_sha256 CHECK (thumbnail_hash = '' OR thumbnail_hash ~ '^[0-9a-f]{64}$'),
    CONSTRAINT outfits_items_array CHECK (jsonb_typeof(items) = 'array' AND jsonb_array_length(items) <= 20),
    CONSTRAINT outfits_body_shape_known CHECK (body_shape IN ('male', 'female', 'unisex')),
    CONSTRAINT outfits_gradient_from_hex CHECK (gradient_from = '' OR gradient_from ~ '^#[0-9a-f]{6}$'),
    CONSTRAINT outfits_gradient_to_hex CHECK (gradient_to = '' OR gradient_to ~ '^#[0-9a-f]{6}$'),
    CONSTRAINT outfits_author_lowercase CHECK (author_address ~ '^0x[0-9a-f]{40}$'),
    CONSTRAINT outfits_publish_bar CHECK (
        NOT published OR (thumbnail_hash <> '' AND gradient_from <> '' AND gradient_to <> '' AND jsonb_array_length(items) >= 1)
    )
);

-- The public listing: WHERE published ORDER BY created_at DESC LIMIT 50 OFFSET n.
CREATE INDEX outfits_published_created_idx ON shop.outfits (created_at DESC) WHERE published;

-- Outfit thumbnails: `hash` is the sha256 hex of the bytes, the wire id
-- (`{hash}` of POST /v1/outfits/thumbnails, `thumbnail_hash` above); the
-- bytes live in the ONE blob store under `blob_cid` (`auth::hash_bytes_v1`),
-- which storage::gc names as a reference. Content-addressed and shared
-- between outfits, so an outfit's deletion never cascades into them.
CREATE TABLE shop.outfit_thumbnails (
    hash text PRIMARY KEY,
    blob_cid text NOT NULL,
    content_type text NOT NULL,
    size integer NOT NULL,
    author_address varchar(42) NOT NULL,
    created_at bigint NOT NULL,
    CONSTRAINT outfit_thumbnails_hash_sha256 CHECK (hash ~ '^[0-9a-f]{64}$'),
    CONSTRAINT outfit_thumbnails_type_known CHECK (content_type IN ('image/png', 'image/jpeg', 'image/webp')),
    CONSTRAINT outfit_thumbnails_size_bounds CHECK (size > 0 AND size <= 1048576),
    CONSTRAINT outfit_thumbnails_author_lowercase CHECK (author_address ~ '^0x[0-9a-f]{40}$')
);

-- "Notify me when available": one row per (wallet, contract, item), the
-- wallet the verified signer. pending -> notified (once, by the outbox
-- below) or unsubscribed (terminal); a re-subscribe resets a notified row to
-- pending. Addresses are stored lowercase (declared, not folded on read).
CREATE TABLE shop.item_notify_requests (
    id bigint PRIMARY KEY GENERATED ALWAYS AS IDENTITY,
    address varchar(42) NOT NULL,
    email text NOT NULL,
    contract_address varchar(42) NOT NULL,
    item_id text NOT NULL,
    chain_id integer NOT NULL,
    status text NOT NULL DEFAULT 'pending',
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    notified_at timestamp without time zone,
    CONSTRAINT item_notify_requests_addr_item_uniq UNIQUE (address, contract_address, item_id),
    CONSTRAINT item_notify_requests_address_lowercase CHECK (address ~ '^0x[0-9a-f]{40}$'),
    CONSTRAINT item_notify_requests_contract_lowercase CHECK (contract_address ~ '^0x[0-9a-f]{40}$'),
    CONSTRAINT item_notify_requests_item_id_length CHECK (char_length(item_id) BETWEEN 1 AND 78),
    CONSTRAINT item_notify_requests_email_length CHECK (char_length(email) BETWEEN 3 AND 254),
    CONSTRAINT item_notify_requests_chain_positive CHECK (chain_id >= 1),
    CONSTRAINT item_notify_requests_status_known CHECK (status IN ('pending', 'notified', 'unsubscribed'))
);

-- The fan-out's keyset page: WHERE contract_address = $1 AND item_id = $2
-- AND status = 'pending' AND id > $after ORDER BY id LIMIT 100; and the
-- availability watcher's distinct pending items.
CREATE INDEX item_notify_requests_pending_idx ON shop.item_notify_requests (contract_address, item_id, id) WHERE status = 'pending';

-- The per-mailbox cap on new requests (case and +tag folded):
-- WHERE regexp_replace(lower(email), '\+[^@]*@', '@') = $1 AND status = 'pending'.
CREATE INDEX item_notify_requests_pending_email_idx ON shop.item_notify_requests (regexp_replace(lower(email), '\+[^@]*@', '@')) WHERE status = 'pending';

-- The delivery outbox of the waitlist (the SQS hop of shop-server as a
-- local transactional row): an item's on-sale transition inserts one row
-- per pending subscriber in the transaction that records the transition;
-- the `shop-notify-deliveries` job claims due rows under a lease, sends
-- the email outside any transaction, then flips the row to sent and the
-- request to notified in one statement. At most one pending row per
-- request (the partial unique), so a duplicate trigger enqueues nothing.
CREATE TABLE shop.item_notify_outbox (
    id bigint PRIMARY KEY GENERATED ALWAYS AS IDENTITY,
    request_id bigint NOT NULL REFERENCES shop.item_notify_requests (id) ON DELETE CASCADE,
    contract_address varchar(42) NOT NULL,
    item_id text NOT NULL,
    item_name text,
    trigger text NOT NULL,
    status text NOT NULL DEFAULT 'pending',
    attempts integer NOT NULL DEFAULT 0,
    next_attempt_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    last_error text,
    provider_message_id text,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    sent_at timestamp without time zone,
    CONSTRAINT item_notify_outbox_status_known CHECK (status IN ('pending', 'sent', 'failed', 'skipped')),
    CONSTRAINT item_notify_outbox_attempts_nonneg CHECK (attempts >= 0)
);

-- One pending delivery per request (the enqueue's conflict target).
CREATE UNIQUE INDEX item_notify_outbox_pending_once ON shop.item_notify_outbox (request_id) WHERE status = 'pending';
-- The worker's due set: WHERE status = 'pending' AND next_attempt_at <= now ORDER BY next_attempt_at, id LIMIT 100 FOR UPDATE SKIP LOCKED.
CREATE INDEX item_notify_outbox_due_idx ON shop.item_notify_outbox (next_attempt_at, id) WHERE status = 'pending';

-- What the availability watcher last saw of an item somebody waits for:
-- `on_sale` is `shop.items` (available > 0 and a store minter and an
-- approved collection) at `observed_at`; NULL until first observed, so the
-- first observation is the baseline and only a later false -> true
-- transition notifies (upstream keyed on the ITEM_PUBLISHED event).
CREATE TABLE shop.item_availability_watch (
    contract_address varchar(42) NOT NULL,
    item_id text NOT NULL,
    on_sale boolean,
    observed_at timestamp without time zone NOT NULL,
    changed_at timestamp without time zone,
    PRIMARY KEY (contract_address, item_id),
    CONSTRAINT item_availability_watch_contract_lowercase CHECK (contract_address ~ '^0x[0-9a-f]{40}$')
);

-- The treasury ledger: append-only, every flow one row with signed deltas
-- from the treasury's point of view. usdc_deposit is a SALE (a card
-- receivable still at the processor), usdc_settlement is USDC that ARRIVED
-- on-chain, refill is USDC out / MANA into the CreditsManager, fee_retained
-- is MANA kept, withdrawal_recorded is a refund or chargeback for audit only
-- (never counted by the summary: no USDC left the chain). Entries with a
-- reference are idempotent on (type, reference).
CREATE TABLE shop.treasury_ledger (
    id uuid PRIMARY KEY,
    type text NOT NULL,
    usdc_delta numeric(78,0) NOT NULL DEFAULT 0,
    mana_delta numeric(78,0) NOT NULL DEFAULT 0,
    reference text,
    metadata jsonb,
    created_at bigint NOT NULL,
    CONSTRAINT treasury_ledger_type_known
        CHECK (type IN ('usdc_deposit', 'usdc_settlement', 'refill', 'fee_retained', 'withdrawal_recorded'))
);

-- The idempotent record (a replayed webhook or payout returns the existing row).
CREATE UNIQUE INDEX treasury_ledger_type_reference_uniq ON shop.treasury_ledger (type, reference) WHERE reference IS NOT NULL;
-- The status page's recent entries and the daily digest's 24 h window: ORDER BY created_at DESC LIMIT n.
CREATE INDEX treasury_ledger_created_idx ON shop.treasury_ledger (created_at DESC);
-- The refill rate breaker: COUNT(*) WHERE type = 'refill' AND created_at >= $window_start.
CREATE INDEX treasury_ledger_refill_window_idx ON shop.treasury_ledger (created_at) WHERE type = 'refill';

-- A refill intent, written before any money moves and advanced after each
-- confirmed leg: pending -> swap_sent (the swap signed, its hash and raw
-- bytes durable, then broadcast) -> swapped (receipt confirmed, the fill
-- read from its logs) -> transfer_sent (the CreditsManager transfer signed
-- and durable, then broadcast) -> transferred -> settled (ledger row
-- linked); aborted is the terminal of a swap that never confirmed. A crash
-- between a broadcast and its status write is recovered by the persisted
-- hash (the receipt decides), never by signing again.
CREATE TABLE shop.treasury_pending_refill (
    id uuid PRIMARY KEY,
    idempotency_key text NOT NULL UNIQUE,
    status text NOT NULL,
    usdc_to_spend numeric(78,0) NOT NULL,
    mana_to_acquire numeric(78,0) NOT NULL,
    swap_nonce bigint,
    swap_raw_tx bytea,
    swap_tx_hash text,
    usdc_spent numeric(78,0),
    mana_acquired numeric(78,0),
    oracle_price numeric(78,0),
    transfer_nonce bigint,
    transfer_raw_tx bytea,
    transfer_tx_hash text,
    ledger_entry_id uuid,
    abort_reason text,
    created_at bigint NOT NULL,
    updated_at bigint NOT NULL,
    CONSTRAINT treasury_pending_refill_status_known
        CHECK (status IN ('pending', 'swap_sent', 'swapped', 'transfer_sent', 'transferred', 'settled', 'aborted')),
    CONSTRAINT treasury_pending_refill_amounts_positive CHECK (usdc_to_spend > 0 AND mana_to_acquire > 0)
);

-- The recovery scan every tick: the oldest unresolved intent.
CREATE INDEX treasury_pending_refill_unresolved_idx ON shop.treasury_pending_refill (created_at)
    WHERE status IN ('pending', 'swap_sent', 'swapped', 'transfer_sent', 'transferred');

-- One row per drift check (`shop-treasury-drift` and the refill's breaker):
-- the ledger's expectation against the chain, in basis points of the
-- expectation; the status page reads the newest.
CREATE TABLE shop.treasury_drift_checks (
    id bigint PRIMARY KEY GENERATED ALWAYS AS IDENTITY,
    expected_treasury_usdc numeric(78,0) NOT NULL,
    actual_treasury_usdc numeric(78,0) NOT NULL,
    usdc_drift_bps bigint NOT NULL,
    expected_credits_manager_mana numeric(78,0) NOT NULL,
    actual_credits_manager_mana numeric(78,0) NOT NULL,
    mana_drift_bps bigint NOT NULL,
    usdc_receivable numeric(78,0) NOT NULL,
    healthy boolean NOT NULL,
    checked_at bigint NOT NULL
);

-- The newest check: ORDER BY checked_at DESC LIMIT 1.
CREATE INDEX treasury_drift_checks_checked_idx ON shop.treasury_drift_checks (checked_at DESC);

-- ── Slice 5: campaigns (local: the seasonal storefront) ────────────────────
--
-- The Shop owns the campaign as data (src/shop/campaigns): upstream read the
-- marketing CMS for the campaign entry and the Builder for the collections a
-- tag selects; v2's Builder keeps no collection tags and a CMS is not on
-- every node. One row per campaign, its window, its tags and its content:
-- the label per locale, the theme, the banner and the accent, each a
-- document the write validates as a whole (campaigns/content.rs) and the
-- clients read as a unit. `tab_name` is `label.en`, kept for the binaries
-- that read it. Written by the operator behind MARKET_ADMIN_TOKEN and
-- DATA_WRITES_ENABLED.
CREATE TABLE shop.campaigns (
    id text PRIMARY KEY,
    name text NOT NULL,
    tab_name text,
    main_tag text NOT NULL,
    tags text[] NOT NULL DEFAULT '{}',
    starts_at timestamp without time zone,
    ends_at timestamp without time zone,
    enabled boolean NOT NULL DEFAULT false,
    banner jsonb NOT NULL DEFAULT '{}'::jsonb,
    updated_by text NOT NULL,
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    theme text,
    label jsonb NOT NULL DEFAULT '{}'::jsonb,
    accent jsonb,
    CONSTRAINT campaigns_id_slug CHECK (id ~ '^[a-z0-9][a-z0-9-]{0,63}$'),
    CONSTRAINT campaigns_window CHECK (starts_at IS NULL OR ends_at IS NULL OR starts_at < ends_at),
    CONSTRAINT campaigns_theme_slug CHECK (theme IS NULL OR theme ~ '^[a-z][a-z0-9-]{0,31}$'),
    CONSTRAINT campaigns_label_object CHECK (jsonb_typeof(label) = 'object'),
    CONSTRAINT campaigns_accent_object CHECK (accent IS NULL OR jsonb_typeof(accent) = 'object')
);

-- A campaign's single items, beside the collections its tags select: PK =
-- the campaign's set, replaced whole by PUT /admin/campaigns/{id}/items
-- under the campaign row's lock. No FK to items: a mirror row may be
-- re-walked; the write checks the item's collection is approved at the time
-- of the write. Removed with its campaign.
CREATE TABLE shop.campaign_items (
    campaign_id text NOT NULL REFERENCES shop.campaigns (id) ON DELETE CASCADE,
    network text NOT NULL,
    contract_address varchar(42) NOT NULL,
    item_id numeric(78,0) NOT NULL,
    added_by text NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    PRIMARY KEY (campaign_id, network, contract_address, item_id),
    CONSTRAINT campaign_items_network_known CHECK (network IN ('ethereum', 'matic')),
    CONSTRAINT campaign_items_contract_lowercase CHECK (contract_address = lower(contract_address)),
    CONSTRAINT campaign_items_item_id_bounds CHECK (item_id >= 0)
);

-- The campaign banners' images: the sha256 wire id of the bytes, the blob
-- store cid that holds them (a reference source of the blob collector) and
-- the type sniffed at upload. Content-addressed and never deleted by a
-- route, so a banner that names one keeps naming bytes.
CREATE TABLE shop.campaign_images (
    hash text PRIMARY KEY,
    blob_cid text NOT NULL,
    content_type text NOT NULL,
    size integer NOT NULL,
    added_by text NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT campaign_images_hash_sha256 CHECK (hash ~ '^[0-9a-f]{64}$'),
    CONSTRAINT campaign_images_type_known CHECK (content_type IN ('image/png', 'image/jpeg', 'image/webp')),
    CONSTRAINT campaign_images_size_bounds CHECK (size > 0 AND size <= 1048576)
);

-- The approved collections a campaign tag selects (the Builder's
-- GET /v1/addresses?tag= answer): PK = the tag's set, replaced whole by
-- PUT /admin/campaigns/{id}/collections. No FK to collections: a mirror row
-- may be re-walked; the write checks approval at the time of the write.
CREATE TABLE shop.campaign_collections (
    tag text NOT NULL,
    network text NOT NULL,
    contract_address varchar(42) NOT NULL,
    added_by text NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    PRIMARY KEY (tag, network, contract_address),
    CONSTRAINT campaign_collections_network_known CHECK (network IN ('ethereum', 'matic')),
    CONSTRAINT campaign_collections_contract_lowercase CHECK (contract_address = lower(contract_address))
);

CREATE TABLE shop.mana_transfer (
    network text NOT NULL CHECK (network IN ('ethereum', 'matic')),
    block_number bigint NOT NULL CHECK (block_number >= 0),
    log_index integer NOT NULL CHECK (log_index >= 0),
    transaction_hash text NOT NULL CHECK (transaction_hash ~ '^0x[0-9a-f]{64}$'),
    sender text NOT NULL CHECK (sender ~ '^0x[0-9a-f]{40}$'),
    recipient text NOT NULL CHECK (recipient ~ '^0x[0-9a-f]{40}$'),
    amount numeric(78,0) NOT NULL CHECK (amount >= 0 AND amount <= 115792089237316195423570985008687907853269984665640564039457584007913129639935),
    timestamp bigint NOT NULL CHECK (timestamp >= 0),
    PRIMARY KEY (network, block_number, log_index)
);
CREATE INDEX mana_transfer_sender ON shop.mana_transfer (network, sender, block_number DESC, log_index DESC);
CREATE INDEX mana_transfer_recipient ON shop.mana_transfer (network, recipient, block_number DESC, log_index DESC);

-- The curation committee (`committee` index, shop/src/market/committee_index.rs):
-- the Polygon Committee contracts' MemberSet logs, appended with the cursor
-- advance and deleted past a reorg rewind. Workload: tens of rows in all.
-- A wallet is a member when its latest row (chain order, across both
-- contracts) has is_member.
CREATE TABLE shop.committee_event (
    network text NOT NULL CHECK (network = 'matic'),
    block_number bigint NOT NULL CHECK (block_number >= 0),
    log_index integer NOT NULL CHECK (log_index >= 0),
    block_time bigint NOT NULL CHECK (block_time >= 0),
    contract_address varchar(42) NOT NULL CHECK (contract_address ~ '^0x[0-9a-f]{40}$'),
    member varchar(42) NOT NULL CHECK (member ~ '^0x[0-9a-f]{40}$'),
    is_member boolean NOT NULL,
    PRIMARY KEY (network, block_number, log_index)
);

-- Tip forwards (POST /events-notifier/forward-blockchain) waiting for the
-- MANA transfer index to reach their transaction. Workload: one row per tip,
-- deleted once notified or rejected, or once the published index's head
-- block is an hour past it with no transfer of the signer in it (never by
-- the wall clock alone: an index outage keeps every row, and no forward is
-- stored while the index does not serve); at most 20 per sender
-- (under a per-sender advisory lock; past it the sender's oldest unmatched
-- claim is evicted) and MARKETPLACE_TIP_MAX_PENDING in all (past it the
-- oldest unmatched claim over 5 minutes old is evicted through
-- tip_claim_created_at, else the forward is settled unstored if indexed or
-- answered retryable 429); a resolve pass settles at most 500 that have a
-- published transfer, found through mana_transfer_sender. A sender's claim
-- never blocks another's: the key is (transaction, signer).
CREATE TABLE shop.tip_claim (
    transaction_hash text NOT NULL CHECK (transaction_hash ~ '^0x[0-9a-f]{64}$'),
    sender text NOT NULL CHECK (sender ~ '^0x[0-9a-f]{40}$'),
    created_at timestamp(3) without time zone NOT NULL DEFAULT timezone('UTC', now()),
    PRIMARY KEY (transaction_hash, sender)
);
CREATE INDEX tip_claim_sender ON shop.tip_claim (sender);
CREATE INDEX tip_claim_created_at ON shop.tip_claim (created_at);

-- A canonical execution ends at the venue log, independently of the number
-- of NFTs or payments. NAME registration fees participate in earnings only.
CREATE TABLE shop.sale_execution (
    network text NOT NULL CHECK (network IN ('ethereum', 'matic')),
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    tx_hash text NOT NULL CHECK (tx_hash ~ '^0x[0-9a-f]{64}$'),
    venue text NOT NULL,
    kind text NOT NULL CHECK (kind IN ('store', 'order', 'bid', 'trade', 'name_fee')),
    receipt_read boolean NOT NULL DEFAULT false,
    receipt_attempted_at timestamp without time zone,
    creator_attempted_at timestamp without time zone,
    creator_checked boolean NOT NULL DEFAULT false,
    block_time bigint NOT NULL,
    PRIMARY KEY (network, block_number, log_index)
);
CREATE INDEX sale_execution_read_special
    ON shop.sale_execution (network, kind, block_number, log_index) WHERE kind IN ('store', 'trade', 'name_fee');
CREATE INDEX sale_execution_read_time ON shop.sale_execution (block_time DESC,network,block_number,log_index);
CREATE INDEX sale_execution_tx ON shop.sale_execution (network, tx_hash, log_index);
CREATE INDEX sale_execution_day ON shop.sale_execution (network, ((block_time / 86400) * 86400));
CREATE INDEX sale_execution_pending_creator ON shop.sale_execution (network, creator_attempted_at NULLS FIRST, block_number) WHERE kind='store' AND NOT creator_checked;
CREATE INDEX sale_execution_pending_receipt ON shop.sale_execution (network, receipt_attempted_at NULLS FIRST, block_number) WHERE NOT receipt_read;

-- Issued items and transferred NFTs in venue order. A multi-asset trade
-- may have one gross consideration without any individual asset prices.
CREATE TABLE shop.sale_asset (
    network text NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    ordinal integer NOT NULL,
    public_id text NOT NULL UNIQUE,
    beneficiary text NOT NULL,
    kind text NOT NULL CHECK (kind IN ('mint', 'bid', 'order')),
    contract_address text NOT NULL,
    token_id numeric(78,0),
    item_id numeric(78,0),
    seller text,
    buyer text NOT NULL,
    price numeric,
    currency text,
    CHECK ((price IS NULL) = (currency IS NULL)),
    PRIMARY KEY (network, block_number, log_index, ordinal),
    FOREIGN KEY (network, block_number, log_index)
       REFERENCES shop.sale_execution ON DELETE CASCADE
);
CREATE INDEX sale_asset_read_unresolved
    ON shop.sale_asset (network, block_number, log_index, ordinal) WHERE price > 0 AND (seller IS NULL OR kind = 'bid');
CREATE INDEX sale_asset_read_seller ON shop.sale_asset (network,seller,block_number) WHERE price>0;
CREATE INDEX sale_asset_read_buyer ON shop.sale_asset (network,buyer,block_number) WHERE price>0;
CREATE INDEX sale_asset_read_token ON shop.sale_asset (network, token_id, contract_address) WHERE price > 0;
CREATE INDEX sale_asset_read_kind ON shop.sale_asset (network, kind, block_number) WHERE price > 0;
CREATE INDEX sale_asset_read_item ON shop.sale_asset (network,contract_address,item_id) WHERE price>0;
CREATE INDEX sale_asset_read_price ON shop.sale_asset (price DESC,public_id) WHERE price>0;

CREATE INDEX sale_asset_priced_buyer ON shop.sale_asset(network,buyer,seller,contract_address,currency) WHERE price>0 AND seller IS NOT NULL;

-- One row per consideration leg, including the explicit price of each
-- store line. Source-proven gross can be available before payee attribution.
CREATE TABLE shop.sale_payment (
    network text NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    ordinal integer NOT NULL,
    currency text NOT NULL,
    gross numeric(78,0) NOT NULL CHECK (gross >= 0),
    payer text,
    beneficiary text,
    bid_fee numeric(78,0),
    consideration boolean NOT NULL DEFAULT true,
    settled boolean NOT NULL DEFAULT false,
    PRIMARY KEY (network, block_number, log_index, ordinal),
    FOREIGN KEY (network, block_number, log_index)
       REFERENCES shop.sale_execution ON DELETE CASCADE
);
CREATE INDEX sale_payment_read_beneficiary ON shop.sale_payment (network,beneficiary,block_number) WHERE consideration;
-- A trade bid pays the first consideration beneficiary in the asset's currency.
-- Keep the signer as evidence on sale_asset. The public seller can be unknown.
CREATE FUNCTION shop.sale_seller(venue_kind text, asset_kind text, raw_seller text,
    sale_network text, sale_block bigint, sale_log integer, sale_currency text)
RETURNS TABLE (address text) LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT CASE WHEN venue_kind='trade' AND asset_kind='bid' THEN (
        SELECT p.beneficiary FROM shop.sale_payment p
        WHERE (p.network,p.block_number,p.log_index,p.currency)=(sale_network,sale_block,sale_log,sale_currency)
          AND p.consideration ORDER BY p.ordinal LIMIT 1
    ) ELSE raw_seller END
$$;

CREATE TABLE shop.sale_payout (
    network text NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    payment_ordinal integer NOT NULL,
    ordinal integer NOT NULL,
    role text NOT NULL CHECK (role IN ('seller','royalty','venue_fee','store_fee','name_fee','burn','retained')),
    recipient text NOT NULL,
    amount numeric(78,0) NOT NULL CHECK (amount >= 0),
    PRIMARY KEY (network, block_number, log_index, payment_ordinal, ordinal),
    FOREIGN KEY (network, block_number, log_index, payment_ordinal)
       REFERENCES shop.sale_payment ON DELETE CASCADE
);

-- Rollups use UTC day starts (Unix seconds) and the consideration currency.
-- Keep incomplete payment splits visible to callers that require proceeds.
CREATE TABLE shop.sale_analytics_day (
    network text NOT NULL, day bigint NOT NULL, currency text NOT NULL,
    sales bigint NOT NULL, volume numeric NOT NULL, name_fees numeric NOT NULL,
    creator_earnings numeric NOT NULL, venue_fees numeric NOT NULL,
    store_fees numeric NOT NULL, burn_fees numeric NOT NULL,
    unknown_splits bigint NOT NULL, unallocated_executions bigint NOT NULL,
    PRIMARY KEY(network, day, currency)
);
CREATE TABLE shop.sale_item_day (
    network text NOT NULL, day bigint NOT NULL, currency text NOT NULL,
    contract_address text NOT NULL, item_id numeric(78,0) NOT NULL,
    sales bigint NOT NULL, volume numeric NOT NULL,
    PRIMARY KEY(network, day, currency, contract_address, item_id)
);
CREATE TABLE shop.sale_account_day (
    network text NOT NULL, day bigint NOT NULL, currency text NOT NULL, address text NOT NULL,
    sales bigint NOT NULL, purchases bigint NOT NULL, spent numeric NOT NULL,
    gross_sold numeric NOT NULL, net_sold numeric NOT NULL, unknown_proceeds bigint NOT NULL,
    received numeric NOT NULL, royalties numeric NOT NULL, fees_received numeric NOT NULL,
    PRIMARY KEY(network, address, currency, day)
);
CREATE INDEX sale_account_day_by_day ON shop.sale_account_day(network,day);
CREATE TABLE shop.sale_account_total (
    network text NOT NULL, currency text NOT NULL, address text NOT NULL,
    sales bigint NOT NULL, purchases bigint NOT NULL, spent numeric NOT NULL,
    gross_sold numeric NOT NULL, net_sold numeric NOT NULL, unknown_proceeds bigint NOT NULL,
    received numeric NOT NULL, royalties numeric NOT NULL, fees_received numeric NOT NULL,
    PRIMARY KEY(network, address, currency)
);

-- The earliest UTC day for an observed buyer/seller/item relationship.
-- A period-end distinct count uses first_day <= the period's last day.
-- Rarity and collection membership can be joined in the reader snapshot.
CREATE TABLE shop.sale_first_purchase (
    network text NOT NULL, currency text NOT NULL, buyer text NOT NULL, seller text,
    contract_address text NOT NULL, item_id numeric(78,0), first_day bigint NOT NULL,
    UNIQUE NULLS NOT DISTINCT (network,currency,buyer,seller,contract_address,item_id)
);
CREATE INDEX sale_first_day ON shop.sale_first_purchase(network,first_day);

-- The Polygon MANA/USD oracle's close of each UTC day, including
-- days whose last round had no positive answer.
CREATE TABLE shop.mana_usd_daily (
    day date PRIMARY KEY,
    usd numeric CHECK (usd > 0),
    round_id numeric(25,0) CHECK (round_id > 0),
    CONSTRAINT mana_usd_daily_rate_round_check CHECK (usd IS NULL OR round_id IS NOT NULL)
);

-- One common source prefix per network. Capture each dependency's revision
-- independently so that withdrawals invalidate reads at the same height.
CREATE TABLE shop.sale_publication (
    network text PRIMARY KEY CHECK (network IN ('ethereum', 'matic')),
    block_number bigint NOT NULL,
    block_hash text NOT NULL CHECK (block_hash ~ '^0x[0-9a-f]{64}$'),
    input_version integer NOT NULL,
    generation uuid NOT NULL DEFAULT gen_random_uuid(),
    input_epochs uuid[] NOT NULL,
    input_revisions bigint[] NOT NULL,
    late_collections bigint NOT NULL,
    published_at timestamp without time zone,
    -- The block through which shop.nft_last_sale holds every published
    -- sale of the network, and the generation it was kept for; NULL until
    -- the fold has filled it. A table kept for another generation (history
    -- replaced or a published sale corrected without it) is not read and is
    -- rebuilt.
    last_sale_through bigint,
    last_sale_generation uuid
);

-- Coverage of the exclusion counts in shop.sale_analytics_day. Older
-- writers can advance or correct the public ledger without updating this row.
CREATE TABLE shop.sale_exclusion_coverage (
    network text PRIMARY KEY REFERENCES shop.sale_publication(network) ON DELETE CASCADE,
    block_number bigint NOT NULL,
    generation uuid NOT NULL
);

-- The latest public sale of each token (`sale_reads/public_sales.sql`: a
-- positive price in the network's MANA; a trade only when it moved one
-- asset), for the `soldAt` of /v1/nfts and its recently sold sort. The
-- sales fold writes it in the transaction that publishes each window. A
-- window's sales replace older ones. A changed history deletes the rows
-- past the prefix it keeps and restores each token's earlier sale. A
-- reader takes it only from a valid publication whose `last_sale_through`
-- reaches the published block. Workload: one row per sold token, written by
-- the fold (a window's tokens per pass), read by joining a page's
-- candidates on the primary key, and newest first by the recently sold sort.
CREATE TABLE shop.nft_last_sale (
    network text NOT NULL CHECK (network IN ('ethereum', 'matic')),
    contract_address text NOT NULL,
    token_id numeric(78,0) NOT NULL,
    sold_at bigint NOT NULL,
    block_number bigint NOT NULL,
    PRIMARY KEY (network, contract_address, token_id)
);
-- The rows a changed history deletes: WHERE network = $1 AND block_number > $2.
CREATE INDEX nft_last_sale_block ON shop.nft_last_sale (network, block_number);
-- The recently sold browse of /v1/nfts: a network's sold tokens newest first,
-- ties by contract and token, each joined to its source until the page fills.
CREATE INDEX nft_last_sale_recent_idx ON shop.nft_last_sale (network, sold_at DESC, contract_address, token_id);

-- Sparse fee configuration changes. Look up the last event before a
-- particular execution, including a change earlier in the same block.
CREATE TABLE shop.sale_fee_change (
    network text NOT NULL,
    venue varchar(42) NOT NULL,
    field text NOT NULL CHECK (field IN ('collector', 'fee_ppm', 'royalty_ppm')),
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    value text NOT NULL,
    PRIMARY KEY (network, venue, field, block_number, log_index)
);

-- Polygon CollectionStore.Bought lines. A missing Issue can be recovered
-- once the named issuer is in the Polygon collection catalogue.
CREATE TABLE shop.store_sale_line (
    block_number bigint NOT NULL,
    bought_log integer NOT NULL,
    block_time bigint NOT NULL,
    issue_checked boolean NOT NULL DEFAULT false,
    ordinal integer NOT NULL CHECK (ordinal >= 0),
    tx_hash varchar(66) NOT NULL CHECK (tx_hash ~ '^0x[0-9a-f]{64}$'),
    contract_address varchar(42) NOT NULL,
    item_id numeric(78,0) NOT NULL,
    beneficiary varchar(42) NOT NULL,
    price numeric(78,0) NOT NULL CHECK (price >= 0),
    issue_log integer CHECK (issue_log >= 0 AND issue_log < bought_log),
    PRIMARY KEY (block_number, bought_log, ordinal),
    UNIQUE (block_number, issue_log)
);
CREATE INDEX store_sale_unmatched ON shop.store_sale_line (block_number) WHERE issue_log IS NULL AND NOT issue_checked;

-- Only factory collections in the Polygon catalogue are issuers for accounting.
-- Keeping the raw store line allows a late collection to be replayed on discovery.
CREATE VIEW shop.verified_store_sale_line AS
    SELECT l.* FROM shop.store_sale_line l JOIN shop.collections c
      ON c.network='matic' AND c.chain_id=137 AND c.contract_address=l.contract_address
      AND c.created_at<=l.block_time;

-- The late collections represented by the current network sale publication.
CREATE TABLE shop.sale_covered_collection (
    network text NOT NULL, contract_address varchar(42) NOT NULL, backfill_from_block bigint NOT NULL,
    PRIMARY KEY(network,contract_address)
);

-- The sales admission's backfill state (`sale_fold::inputs`): every read
-- that admits a published sale asks whether the late collections (watches
-- with a `backfill_from_block`) are the ones the publication covered, and
-- whether any of them is still owed a backfill or a refold. These keep the
-- answer exact at every commit, so the read probes three rows instead of
-- joining every watch with every covered row.
--
-- The count of a network's `shop.nft_contract` rows with a
-- `backfill_from_block`.
CREATE TABLE shop.sale_backfill_state (
    network text PRIMARY KEY,
    late_collections bigint NOT NULL DEFAULT 0,
    CONSTRAINT sale_backfill_state_network_known CHECK (network IN ('ethereum', 'matic'))
);

-- The keys whose current backfill (`shop.nft_contract.backfill_from_block`,
-- NULL with no row) differs from the covered one
-- (`shop.sale_covered_collection`, NULL with no row).
CREATE TABLE shop.sale_backfill_change (
    network text NOT NULL,
    contract_address varchar(42) NOT NULL,
    PRIMARY KEY (network, contract_address)
);

-- A late collection still owed a backfill or a refold: the read's EXISTS
-- probe. The predicate is `nft_index::BACKFILL_PENDING_SQL` over the late
-- collections; the read writes the same text.
CREATE INDEX nft_contract_backfill_owed_idx ON shop.nft_contract (network)
    WHERE backfill_from_block IS NOT NULL
      AND (refold_owed OR (backfill_from_block IS NOT NULL AND COALESCE(backfilled_to_block, backfill_from_block - 1) < walked_from_block - 1));

-- `shop.nft_watch_fence`'s rows of `networks`, in name order, without
-- waiting: a writer that does not already hold one fails at once
-- (lock_not_available) and its job retries the pass, so these claims add no
-- wait to any lock order. A row the writer's snapshot cannot see, or one
-- updated after a REPEATABLE READ snapshot, is a serialization failure.
CREATE FUNCTION shop.claim_nft_watch_fence(networks text[]) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE
    net text;
BEGIN
    FOR net IN SELECT DISTINCT n FROM unnest(networks) AS n ORDER BY n LOOP
        BEGIN
            PERFORM 1 FROM shop.nft_watch_fence WHERE network = net FOR NO KEY UPDATE NOWAIT;
        EXCEPTION WHEN lock_not_available THEN
            RAISE EXCEPTION 'the sales admission fence of % is held by another writer; the pass is retried', net
                USING ERRCODE = 'lock_not_available', SCHEMA = 'shop', TABLE = 'nft_watch_fence';
        END;
        IF NOT FOUND THEN
            RAISE EXCEPTION 'the nft watch fence of % is not in this snapshot', net
                USING ERRCODE = 'serialization_failure';
        END IF;
        -- The bump makes a REPEATABLE READ writer whose snapshot predates
        -- this commit fail when it next takes or claims the row.
        UPDATE shop.nft_watch_fence SET generation = generation + 1 WHERE network = net;
    END LOOP;
END;
$$;

-- `shop.claim_nft_watch_fence`, and the networks' rows of
-- `shop.sale_backfill_state` in the writer's snapshot: the fence predates
-- this state, so a REPEATABLE READ snapshot taken before the state was
-- seeded sees the fence but not the state, and would maintain the change
-- set without the seeded rows. It fails as a serialization failure instead.
CREATE FUNCTION shop.claim_sale_backfill_state(networks text[]) RETURNS void
LANGUAGE plpgsql AS $$
BEGIN
    PERFORM shop.claim_nft_watch_fence(networks);
    IF (SELECT count(*) FROM shop.sale_backfill_state WHERE network = ANY(networks))
       < (SELECT count(DISTINCT n) FROM unnest(networks) AS n) THEN
        RAISE EXCEPTION 'the sales backfill state is not in this snapshot'
            USING ERRCODE = 'serialization_failure';
    END IF;
END;
$$;

-- The changed keys among `nets`/`addrs`, recomputed from both tables as
-- they stand.
CREATE FUNCTION shop.refresh_sale_backfill_change(nets text[], addrs text[]) RETURNS void
LANGUAGE sql AS $$
    DELETE FROM shop.sale_backfill_change c USING unnest(nets, addrs) AS k(network, contract_address)
    WHERE c.network = k.network AND c.contract_address = k.contract_address;
    INSERT INTO shop.sale_backfill_change (network, contract_address)
    SELECT DISTINCT k.network, k.contract_address FROM unnest(nets, addrs) AS k(network, contract_address)
    WHERE (SELECT n.backfill_from_block FROM shop.nft_contract n
           WHERE n.network = k.network AND n.contract_address = k.contract_address)
          IS DISTINCT FROM
          (SELECT s.backfill_from_block FROM shop.sale_covered_collection s
           WHERE s.network = k.network AND s.contract_address = k.contract_address);
$$;

-- A watch inserted, deleted, or changed in its network, address or
-- backfill: the count follows the late collections added and removed, and
-- the changed keys are recomputed. A backfill's progress or a refold
-- changes none of those and takes nothing.
CREATE FUNCTION shop.keep_sale_backfill_contracts() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    nets text[];
    addrs text[];
    froms bigint[];
    signs int[];
    expected int;
    updated int;
BEGIN
    IF TG_OP = 'INSERT' THEN
        SELECT array_agg(network), array_agg(contract_address), array_agg(backfill_from_block), array_agg(1)
        INTO nets, addrs, froms, signs FROM new_rows;
    ELSIF TG_OP = 'DELETE' THEN
        SELECT array_agg(network), array_agg(contract_address), array_agg(backfill_from_block), array_agg(-1)
        INTO nets, addrs, froms, signs FROM old_rows;
    ELSE
        SELECT array_agg(network), array_agg(contract_address), array_agg(backfill_from_block), array_agg(sign)
        INTO nets, addrs, froms, signs
        FROM (SELECT g.*, -1 AS sign FROM (SELECT network, contract_address, backfill_from_block FROM old_rows
                                           EXCEPT ALL SELECT network, contract_address, backfill_from_block FROM new_rows) g
              UNION ALL
              SELECT c.*, 1 FROM (SELECT network, contract_address, backfill_from_block FROM new_rows
                                  EXCEPT ALL SELECT network, contract_address, backfill_from_block FROM old_rows) c) d;
    END IF;
    IF nets IS NULL THEN
        RETURN NULL;
    END IF;
    PERFORM shop.claim_sale_backfill_state(nets);
    SELECT count(*) INTO expected FROM (
        SELECT n FROM unnest(nets, froms, signs) AS u(n, f, s) WHERE f IS NOT NULL GROUP BY n HAVING sum(s) <> 0) d;
    UPDATE shop.sale_backfill_state b SET late_collections = b.late_collections + d.delta
    FROM (SELECT n AS network, sum(s) AS delta FROM unnest(nets, froms, signs) AS u(n, f, s)
          WHERE f IS NOT NULL GROUP BY n HAVING sum(s) <> 0) d
    WHERE b.network = d.network;
    GET DIAGNOSTICS updated = ROW_COUNT;
    IF updated <> expected THEN
        RAISE EXCEPTION 'a network has no shop.sale_backfill_state row';
    END IF;
    PERFORM shop.refresh_sale_backfill_change(nets, addrs);
    RETURN NULL;
END;
$$;

-- A covered row inserted, deleted, or changed: its keys are recomputed.
CREATE FUNCTION shop.keep_sale_backfill_covered() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    nets text[];
    addrs text[];
BEGIN
    IF TG_OP = 'INSERT' THEN
        SELECT array_agg(network), array_agg(contract_address) INTO nets, addrs FROM new_rows;
    ELSIF TG_OP = 'DELETE' THEN
        SELECT array_agg(network), array_agg(contract_address) INTO nets, addrs FROM old_rows;
    ELSE
        SELECT array_agg(network), array_agg(contract_address) INTO nets, addrs
        FROM (SELECT network, contract_address FROM (SELECT network, contract_address, backfill_from_block FROM old_rows
                                                     EXCEPT ALL SELECT network, contract_address, backfill_from_block FROM new_rows) g
              UNION ALL
              SELECT network, contract_address FROM (SELECT network, contract_address, backfill_from_block FROM new_rows
                                                     EXCEPT ALL SELECT network, contract_address, backfill_from_block FROM old_rows) c) d;
    END IF;
    IF nets IS NULL THEN
        RETURN NULL;
    END IF;
    PERFORM shop.claim_sale_backfill_state(nets);
    PERFORM shop.refresh_sale_backfill_change(nets, addrs);
    RETURN NULL;
END;
$$;

-- TRUNCATE is not MVCC-safe: a snapshot taken before it sees the source
-- empty and the kept state as it was. Online, delete the rows instead.
CREATE FUNCTION shop.refuse_sale_admission_truncate() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'shop.% is not truncated online: delete its rows instead, or truncate it during drained maintenance with its triggers disabled and reseed the sales admission state', TG_TABLE_NAME;
END;
$$;

-- Named to fire after #3618's `nft_contract_nft_watch_*`, which take the
-- same fence first when a watch's identity changes.
CREATE TRIGGER nft_contract_sale_backfill_insert
AFTER INSERT ON shop.nft_contract
REFERENCING NEW TABLE AS new_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_sale_backfill_contracts();

CREATE TRIGGER nft_contract_sale_backfill_update
AFTER UPDATE ON shop.nft_contract
REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_sale_backfill_contracts();

CREATE TRIGGER nft_contract_sale_backfill_delete
AFTER DELETE ON shop.nft_contract
REFERENCING OLD TABLE AS old_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_sale_backfill_contracts();

CREATE TRIGGER sale_covered_collection_insert
AFTER INSERT ON shop.sale_covered_collection
REFERENCING NEW TABLE AS new_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_sale_backfill_covered();

CREATE TRIGGER sale_covered_collection_update
AFTER UPDATE ON shop.sale_covered_collection
REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_sale_backfill_covered();

CREATE TRIGGER sale_covered_collection_delete
AFTER DELETE ON shop.sale_covered_collection
REFERENCING OLD TABLE AS old_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_sale_backfill_covered();

CREATE TRIGGER sale_covered_collection_refuse_truncate
BEFORE TRUNCATE ON shop.sale_covered_collection
FOR EACH STATEMENT EXECUTE FUNCTION shop.refuse_sale_admission_truncate();

-- An upgraded database fills both once, after the triggers, whose locks on
-- the two tables hold back concurrent writers until the migration commits.
INSERT INTO shop.sale_backfill_state (network, late_collections)
SELECT n, (SELECT count(*) FROM shop.nft_contract k WHERE k.network = n AND k.backfill_from_block IS NOT NULL)
FROM unnest(ARRAY['ethereum', 'matic']) AS n;
INSERT INTO shop.sale_backfill_change (network, contract_address)
SELECT coalesce(k.network, s.network), coalesce(k.contract_address, s.contract_address)
FROM (SELECT network, contract_address, backfill_from_block FROM shop.nft_contract WHERE backfill_from_block IS NOT NULL) k
FULL JOIN shop.sale_covered_collection s ON s.network = k.network AND s.contract_address = k.contract_address
WHERE k.backfill_from_block IS DISTINCT FROM s.backfill_from_block;

-- Fees paid at Ethereum's names controller, keyed by the log so one
-- transaction may buy several names. The sales walk removes the suffix
-- on rewind; analytics attributes the fee to the block's UTC day.
CREATE TABLE shop.name_purchase (
    venue varchar(42) NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    block_time bigint NOT NULL,
    caller varchar(42) NOT NULL CHECK (caller ~ '^0x[0-9a-f]{40}$'),
    beneficiary varchar(42) NOT NULL CHECK (beneficiary ~ '^0x[0-9a-f]{40}$'),
    price numeric(78,0) NOT NULL CHECK (price >= 0),
    name text NOT NULL,
    tx_hash varchar(66) NOT NULL CHECK (tx_hash ~ '^0x[0-9a-f]{64}$'),
    PRIMARY KEY (block_number, log_index)
);

-- The sales log on Polygon (the `sales` chain index,
-- src/shop/market/sales_index.rs): a primary mint through the
-- CollectionStore (`mint`: a mirrored collection's Issue whose `_caller` is
-- the store; `buyer` the beneficiary, `item_id` the item sold, `price` what
-- the store's `Bought` in the same transaction charged for it, NULL on rows
-- indexed before it was read) and the bid lifecycle of ERC721BidV2 on Polygon
-- and ERC721Bid on Ethereum (`bid_created` with the
-- bidder in `buyer`, the price, the expiry in unix seconds and the fingerprint;
-- `bid_accepted` with the seller and the price; `bid_cancelled`), each with
-- the venue in `emitter`, the asset and its transaction. Workload: one row
-- per kept log, appended with the cursor advance (hundreds a day at the
-- chain's rate); read by the `shop.nft_bid` fold (the bid rows past the
-- fold marker, then a bidder's rows over a token) and by readers walking
-- the log forward from a position. A reorg rewind deletes past the rewind
-- block and the next fold rebuilds the touched bids.
CREATE TABLE shop.sale_event (
    network text NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    block_time bigint NOT NULL,
    kind text NOT NULL,
    emitter varchar(42) NOT NULL,
    contract_address varchar(42) NOT NULL,
    token_id numeric(78,0) NOT NULL,
    item_id numeric(78,0),
    bid_id varchar(66),
    buyer varchar(42) NOT NULL,
    seller varchar(42),
    price numeric(78,0),
    expires_at bigint,
    tx_hash varchar(66) NOT NULL,
    bid_fee numeric(78,0) CHECK (bid_fee IS NULL OR (bid_fee >= 0 AND kind = 'bid_accepted')),
    -- A BidCreated's `_fingerprint`, as 0x-prefixed hex ('0x' when empty);
    -- NULL on every other kind and on a creation walked before it was kept.
    fingerprint text CHECK (fingerprint IS NULL OR kind = 'bid_created'),
    PRIMARY KEY (network, block_number, log_index),
    CONSTRAINT sale_event_network_known CHECK (network IN ('ethereum', 'matic')),
    CONSTRAINT sale_event_kind_known CHECK (kind IN ('mint', 'bid_created', 'bid_accepted', 'bid_cancelled')),
    CONSTRAINT sale_event_lowercase CHECK (emitter = lower(emitter) AND contract_address = lower(contract_address) AND buyer = lower(buyer)),
    CONSTRAINT sale_event_token_nonneg CHECK (token_id >= 0),
    CONSTRAINT sale_event_mint_fields CHECK ((kind = 'mint') = (item_id IS NOT NULL) AND (kind <> 'mint') = (bid_id IS NOT NULL)),
    CONSTRAINT sale_event_bid_created_fields CHECK (kind <> 'bid_created' OR (price IS NOT NULL AND expires_at IS NOT NULL)),
    CONSTRAINT sale_event_bid_accepted_fields CHECK (kind <> 'bid_accepted' OR (price IS NOT NULL AND seller IS NOT NULL)),
    CONSTRAINT sale_event_tx_hash_shape CHECK (tx_hash ~ '^0x[0-9a-f]{64}$')
);
CREATE INDEX sale_event_bid_accepted ON shop.sale_event(network,block_number) WHERE kind='bid_accepted';

-- The fold's legs: a bidder's events over a token (DISTINCT ON
-- (contract_address, token_id, buyer) ORDER BY block_number, log_index).
CREATE INDEX sale_event_bidder_idx ON shop.sale_event (network, contract_address, token_id, buyer, block_number, log_index) WHERE kind <> 'mint';

-- The bids fold, per network: one row per bidder and token, as the bid
-- contracts keep them (`bidIdByTokenAndBidder`: a new bid by the same bidder on the
-- same token replaces the old one without a cancellation). `bid_id`, price
-- and expiry come from the latest `bid_created` of the key; `status` from
-- the latest event at or after it (open, accepted, cancelled), or
-- `invalidated` when another bid on the token was accepted after it (the
-- contract drops the token's other bids without an event); `seller` is
-- the token's owner when the bid was placed (the latest `shop.nft_event`
-- transfer before it, filled on a later fold when the nft walk had not
-- reached it yet) or the acceptance's seller. Bounded by the distinct
-- (token, bidder) pairs ever bid; rewritten for the keys a fold touches.
-- Read by the bid book of /v1/bids (services/catalyst/shop/src/market/bids.rs).
CREATE TABLE shop.nft_bid (
    network text NOT NULL,
    contract_address varchar(42) NOT NULL,
    token_id numeric(78,0) NOT NULL,
    bidder varchar(42) NOT NULL,
    bid_id varchar(66) NOT NULL,
    seller varchar(42),
    price numeric(78,0) NOT NULL,
    expires_at bigint NOT NULL,
    status text NOT NULL,
    created_block bigint NOT NULL,
    created_log_index integer NOT NULL,
    created_at bigint NOT NULL,
    updated_block bigint NOT NULL,
    updated_log_index integer NOT NULL,
    updated_at bigint NOT NULL,
    -- The defining creation's fingerprint (`sale_event.fingerprint`).
    fingerprint text,
    PRIMARY KEY (network, contract_address, token_id, bidder),
    CONSTRAINT nft_bid_id_unique UNIQUE (network, bid_id),
    CONSTRAINT nft_bid_network_known CHECK (network IN ('ethereum', 'matic')),
    CONSTRAINT nft_bid_status_known CHECK (status IN ('open', 'accepted', 'cancelled', 'invalidated')),
    CONSTRAINT nft_bid_lowercase CHECK (contract_address = lower(contract_address) AND bidder = lower(bidder))
);

-- The fold's "bids whose seller the nft walk had not reached yet", and the
-- bid book's check that every bid it serves has a seller.
CREATE INDEX nft_bid_seller_unknown_idx ON shop.nft_bid (network) WHERE seller IS NULL;

-- The fold's "open bids a later acceptance invalidated".
CREATE INDEX nft_bid_open_idx ON shop.nft_bid (network) WHERE status = 'open';

-- Whether a fold-written projection holds a write its cursor has not
-- published yet, whichever binary wrote it. A statement trigger on the
-- projection (`note_projection_write`) marks it `pending` for the networks a
-- write touched; a trigger on the cursor (`acknowledge_projection_writes`)
-- clears it when a publication commits (`folded_block` and `folded_at` set,
-- even at the same height). The walk publishes a fold only after it commits
-- and reads the head, so a reader serves a projection only while it is not
-- pending (`chain_walk::rows_published_on`). That binds a writer that
-- predates a reader's own fold marker (an earlier binary during a rollout),
-- and a write at the published height (a seller filled, an owner corrected)
-- as much as one past it. A raw walk advance writes nothing and stays
-- served; a rewind's deletes wait for the next publication on whatever
-- branch, at whatever height. `written_through` is the cursor's last block
-- at the latest write, for an operator. Written in the writer's transaction.
CREATE TABLE shop.projection_write (
    indexer text NOT NULL,
    network text NOT NULL,
    projection text NOT NULL,
    pending boolean NOT NULL,
    written_through bigint NOT NULL,
    PRIMARY KEY (indexer, network, projection),
    CONSTRAINT projection_write_network_known CHECK (network IN ('ethereum', 'matic'))
);
-- A database that gains the table may hold a fold an existing writer has
-- committed and not published: every projection starts pending, and the
-- next publication serves it again.
INSERT INTO shop.projection_write (indexer, network, projection, pending, written_through)
SELECT c.indexer, c.network, p.projection, true, c.last_block
FROM shop.chain_cursor c
JOIN (VALUES ('nft', 'nft'), ('nft', 'legacy_order'), ('sales', 'nft_bid')) AS p (indexer, projection)
  ON p.indexer = c.indexer;

-- The trigger of every projection `shop.projection_write` follows: its
-- argument names the cursor's indexer, its transition table (`written`) the
-- rows the statement inserted, updated or deleted, so a no-op upsert or an
-- empty statement marks nothing.
CREATE FUNCTION shop.note_projection_write() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO shop.projection_write AS w (indexer, network, projection, pending, written_through)
    SELECT c.indexer, c.network, TG_TABLE_NAME, true, c.last_block
    FROM shop.chain_cursor c
    WHERE c.indexer = TG_ARGV[0] AND EXISTS (SELECT 1 FROM written r WHERE r.network = c.network)
    ON CONFLICT (indexer, network, projection) DO UPDATE
        SET pending = true, written_through = EXCLUDED.written_through
    WHERE NOT w.pending OR w.written_through IS DISTINCT FROM EXCLUDED.written_through;
    RETURN NULL;
END;
$$;

CREATE TRIGGER nft_written_insert AFTER INSERT ON shop.nft
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_projection_write('nft');
CREATE TRIGGER nft_written_update AFTER UPDATE ON shop.nft
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_projection_write('nft');
CREATE TRIGGER nft_written_delete AFTER DELETE ON shop.nft
REFERENCING OLD TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_projection_write('nft');
CREATE TRIGGER nft_order_written_insert AFTER INSERT ON shop.nft_order
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_projection_write('nft');
CREATE TRIGGER nft_order_written_update AFTER UPDATE ON shop.nft_order
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_projection_write('nft');
CREATE TRIGGER nft_order_written_delete AFTER DELETE ON shop.nft_order
REFERENCING OLD TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_projection_write('nft');
CREATE TRIGGER legacy_order_written_insert AFTER INSERT ON shop.legacy_order
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_projection_write('nft');
CREATE TRIGGER legacy_order_written_update AFTER UPDATE ON shop.legacy_order
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_projection_write('nft');
CREATE TRIGGER legacy_order_written_delete AFTER DELETE ON shop.legacy_order
REFERENCING OLD TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_projection_write('nft');
CREATE TRIGGER nft_bid_written_insert AFTER INSERT ON shop.nft_bid
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_projection_write('sales');
CREATE TRIGGER nft_bid_written_update AFTER UPDATE ON shop.nft_bid
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_projection_write('sales');
CREATE TRIGGER nft_bid_written_delete AFTER DELETE ON shop.nft_bid
REFERENCING OLD TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_projection_write('sales');

-- A publication of a cursor (its `folded_block` and `folded_at` set, by any
-- binary's `mark_folded`) acknowledges every pending write to its
-- projections: the published fold is the one they hold.
CREATE FUNCTION shop.acknowledge_projection_writes() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.folded_block IS NOT NULL AND NEW.folded_at IS NOT NULL
       AND (TG_OP = 'INSERT' OR NEW.folded_at IS DISTINCT FROM OLD.folded_at
            OR NEW.folded_block IS DISTINCT FROM OLD.folded_block) THEN
        UPDATE shop.projection_write SET pending = false
        WHERE indexer = NEW.indexer AND network = NEW.network AND pending;
    END IF;
    RETURN NULL;
END;
$$;

CREATE TRIGGER chain_cursor_publication AFTER INSERT OR UPDATE OF folded_block, folded_at ON shop.chain_cursor
FOR EACH ROW EXECUTE FUNCTION shop.acknowledge_projection_writes();

-- Older writers acknowledge every projection at each NFT publication,
-- including a same-height update. Keep the legacy book alone withheld
-- until reconciliation certifies the complete book and writes its marker.
CREATE FUNCTION shop.keep_legacy_order_pending() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT FROM shop.legacy_order_rebuild r
               WHERE r.network = NEW.network AND r.applying AND r.phase <> 'cleanup') THEN
        NEW.pending := true;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER legacy_order_publication_gate BEFORE UPDATE OF pending ON shop.projection_write
FOR EACH ROW WHEN (OLD.indexer = 'nft' AND OLD.projection = 'legacy_order' AND OLD.pending AND NOT NEW.pending)
EXECUTE FUNCTION shop.keep_legacy_order_pending();

-- On upgrade an existing NFT cursor must publish once after the object pass
-- adds the nft_order triggers. Even an empty order projection gains proof.
-- The shared publication trigger acknowledges writes on existing rows.
CREATE FUNCTION shop.record_nft_order_publication() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.indexer = 'nft' AND NEW.folded_block IS NOT NULL AND NEW.folded_at IS NOT NULL
       AND (TG_OP = 'INSERT' OR NEW.folded_at IS DISTINCT FROM OLD.folded_at
            OR NEW.folded_block IS DISTINCT FROM OLD.folded_block) THEN
        INSERT INTO shop.projection_write (indexer, network, projection, pending, written_through)
        VALUES ('nft', NEW.network, 'nft_order', false, NEW.folded_block)
        ON CONFLICT (indexer, network, projection) DO NOTHING;
    END IF;
    RETURN NULL;
END;
$$;

CREATE TRIGGER chain_cursor_nft_order_publication
AFTER INSERT OR UPDATE OF folded_block, folded_at ON shop.chain_cursor
FOR EACH ROW EXECUTE FUNCTION shop.record_nft_order_publication();

-- The nft walk's rewinds, for the bids fold: a seller inferred from the nft
-- walk's transfers may name an owner the rewind took away, so the next fold
-- infers again the seller of every bid created past `from_block` (a seller
-- a sale event names stays), then deletes the rows it read. One row per nft
-- rewind on Polygon (a reorg past the confirmation depth, or a rebuild),
-- written in the rewind's transaction.
CREATE TABLE shop.bid_seller_recheck (
    id bigint PRIMARY KEY GENERATED ALWAYS AS IDENTITY,
    network text NOT NULL,
    from_block bigint NOT NULL,
    recorded_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT bid_seller_recheck_network_known CHECK (network IN ('ethereum', 'matic'))
);

-- The nft walk's last block as the previous bids fold read it (`indexed`),
-- written by the fold's own statement: the next fold infers the seller of
-- the bids without one that the walk has passed since (created past this
-- block, at or below the walk's). A rewind of the nft walk, by any binary,
-- lowers it to the block rewound to, and the walk leaving service (diverged,
-- quarantined, or bound to another chain: a fold then reads its block as -1)
-- lowers it to -1; each counts itself in `rewinds` (`lower_bid_fold_mark`).
-- So the bids past that block are revisited as the walk passes them again,
-- or once it is back, whichever binary's fold ran meanwhile; a fold raises
-- the mark only when no such change came after its snapshot. `folded` is false until a
-- fold of this schema committed it: until then the fold revisits every bid
-- an earlier fold could have left behind (each seller-less bid at or below
-- the walk, each open bid with a later acceptance), once.
CREATE TABLE shop.bid_fold_mark (
    network text PRIMARY KEY,
    nft_indexed bigint NOT NULL,
    rewinds bigint NOT NULL DEFAULT 0,
    folded boolean NOT NULL DEFAULT false,
    CONSTRAINT bid_fold_mark_network_known CHECK (network IN ('ethereum', 'matic'))
);

CREATE FUNCTION shop.lower_bid_fold_mark() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO shop.bid_fold_mark (network, nft_indexed, rewinds)
    VALUES (NEW.network,
            CASE WHEN NEW.diverged_at IS NULL AND NEW.quarantined_at IS NULL
                      AND NEW.chain_id IS NOT DISTINCT FROM OLD.chain_id
                 THEN NEW.last_block ELSE -1 END,
            1)
    ON CONFLICT (network) DO UPDATE
    SET nft_indexed = LEAST(shop.bid_fold_mark.nft_indexed, EXCLUDED.nft_indexed),
        rewinds = shop.bid_fold_mark.rewinds + 1;
    RETURN NULL;
END;
$$;

CREATE TRIGGER chain_cursor_nft_bid_fold_mark
AFTER UPDATE OF last_block, diverged_at, quarantined_at, chain_id ON shop.chain_cursor
FOR EACH ROW WHEN (NEW.indexer = 'nft' AND (NEW.last_block < OLD.last_block
    OR (NEW.diverged_at IS NOT NULL AND OLD.diverged_at IS NULL)
    OR (NEW.quarantined_at IS NOT NULL AND OLD.quarantined_at IS NULL)
    OR NEW.chain_id IS DISTINCT FROM OLD.chain_id))
EXECUTE FUNCTION shop.lower_bid_fold_mark();

-- The fold's "bids without a seller the walk has passed since the last
-- fold": a range of `created_block` past `bid_fold_mark`.
CREATE INDEX nft_bid_seller_unknown_created_idx ON shop.nft_bid (network, created_block) WHERE seller IS NULL;

-- Tokens a transfer was written for at or below the higher of the nft walk's
-- last block and the bids fold's mark: history the fold may already have
-- read past (a backfill, a sales history repair, a window read after a
-- publication, or the walk again over blocks a rewind took back), whichever
-- binary wrote it. The forward walk writes its window before it advances the
-- cursor, so a row past both is the forward walk's, and the bids it precedes
-- were created past the mark. Appended once per writing statement, never
-- merged into a row already queued: the next bids fold deletes only the rows
-- its snapshot sees, so a writer still in flight keeps its own. The fold
-- infers again the seller of the token's bids that have none.
CREATE TABLE shop.bid_seller_queue (
    id bigint PRIMARY KEY GENERATED ALWAYS AS IDENTITY,
    network text NOT NULL,
    contract_address varchar(42) NOT NULL,
    token_id numeric(78,0) NOT NULL
);

-- The fold's read and delete: WHERE network = $1.
CREATE INDEX bid_seller_queue_network_idx ON shop.bid_seller_queue (network);

CREATE FUNCTION shop.queue_bid_seller_tokens() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO shop.bid_seller_queue (network, contract_address, token_id)
    SELECT DISTINCT i.network, i.contract_address, i.token_id
    FROM inserted i
    JOIN shop.chain_cursor c ON c.indexer = 'nft' AND c.network = i.network
    LEFT JOIN shop.bid_fold_mark m ON m.network = i.network
    WHERE i.kind = 'transfer' AND i.block_number <= GREATEST(c.last_block, m.nft_indexed);
    RETURN NULL;
END;
$$;

CREATE TRIGGER nft_event_bid_seller_queue
AFTER INSERT ON shop.nft_event
REFERENCING NEW TABLE AS inserted
FOR EACH STATEMENT EXECUTE FUNCTION shop.queue_bid_seller_tokens();

-- Contracts that stopped being owed a backfill (the predicate the bids
-- fold's seller lookup reads: a backfill begun and not yet up to the block
-- before the walk took the contract), because the backfill completed or a
-- rewind deleted the contract's row, whichever binary did it: their bids
-- without a seller may now have one. Appended, as `bid_seller_queue` is; the
-- next bids fold infers those sellers again.
CREATE TABLE shop.bid_seller_recheck_contract (
    id bigint PRIMARY KEY GENERATED ALWAYS AS IDENTITY,
    network text NOT NULL,
    contract_address varchar(42) NOT NULL
);

-- The fold's read and delete: WHERE network = $1.
CREATE INDEX bid_seller_recheck_contract_network_idx ON shop.bid_seller_recheck_contract (network);

CREATE FUNCTION shop.queue_bid_seller_contracts() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE' THEN
        INSERT INTO shop.bid_seller_recheck_contract (network, contract_address)
        SELECT o.network, o.contract_address
        FROM old_rows o JOIN new_rows n ON n.network = o.network AND n.contract_address = o.contract_address
        WHERE o.backfill_from_block IS NOT NULL
          AND COALESCE(o.backfilled_to_block, o.backfill_from_block - 1) < o.walked_from_block - 1
          AND NOT (n.backfill_from_block IS NOT NULL
                   AND COALESCE(n.backfilled_to_block, n.backfill_from_block - 1) < n.walked_from_block - 1);
    ELSE
        INSERT INTO shop.bid_seller_recheck_contract (network, contract_address)
        SELECT o.network, o.contract_address
        FROM old_rows o
        WHERE o.backfill_from_block IS NOT NULL
          AND COALESCE(o.backfilled_to_block, o.backfill_from_block - 1) < o.walked_from_block - 1;
    END IF;
    RETURN NULL;
END;
$$;

CREATE TRIGGER nft_contract_bid_seller_update
AFTER UPDATE ON shop.nft_contract
REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.queue_bid_seller_contracts();

CREATE TRIGGER nft_contract_bid_seller_delete
AFTER DELETE ON shop.nft_contract
REFERENCING OLD TABLE AS old_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.queue_bid_seller_contracts();

-- Bid acceptances written at or below the sales walk's last block: history
-- the bids fold has read past (a sales history repair), whichever binary
-- wrote it. The forward walk writes its window before it advances the
-- cursor, so its acceptances sit past the fold's `since`, where the fold
-- reads them itself. Appended, as `bid_seller_queue` is; the next bids fold
-- revisits the open bids on the token created before each one (the accepted
-- one and the ones the contract dropped).
CREATE TABLE shop.bid_acceptance_queue (
    id bigint PRIMARY KEY GENERATED ALWAYS AS IDENTITY,
    network text NOT NULL,
    contract_address varchar(42) NOT NULL,
    token_id numeric(78,0) NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL
);

-- The fold's read and delete: WHERE network = $1.
CREATE INDEX bid_acceptance_queue_network_idx ON shop.bid_acceptance_queue (network);

CREATE FUNCTION shop.queue_bid_acceptances() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO shop.bid_acceptance_queue (network, contract_address, token_id, block_number, log_index)
    SELECT i.network, i.contract_address, i.token_id, i.block_number, i.log_index
    FROM inserted i
    JOIN shop.chain_cursor c ON c.indexer = 'sales' AND c.network = i.network
    WHERE i.kind = 'bid_accepted' AND i.block_number <= c.last_block;
    RETURN NULL;
END;
$$;

CREATE TRIGGER sale_event_bid_acceptance_queue
AFTER INSERT ON shop.sale_event
REFERENCING NEW TABLE AS inserted
FOR EACH STATEMENT EXECUTE FUNCTION shop.queue_bid_acceptances();

-- The venues a sale's royalties are computed for, with the cut the pinned
-- contracts charge (`royaltiesCutPerMillion()`, read once at start and
-- compared: a difference is a warning, never a rewrite). Polygon and Amoy
-- use separate venue addresses. The legacy marketplace and stores charge no royalties.
CREATE TABLE shop.sale_venue (
    network text NOT NULL,
    address varchar(42) NOT NULL,
    kind text NOT NULL,
    royalties_cut_per_million integer NOT NULL,
    PRIMARY KEY (network, address),
    CONSTRAINT sale_venue_network_known CHECK (network IN ('ethereum', 'matic')),
    CONSTRAINT sale_venue_kind_known CHECK (kind IN ('marketplace_v1', 'marketplace_v2', 'bid_v2', 'store')),
    CONSTRAINT sale_venue_lowercase CHECK (address = lower(address)),
    CONSTRAINT sale_venue_cut_range CHECK (royalties_cut_per_million BETWEEN 0 AND 1000000)
);

INSERT INTO shop.sale_venue (network, address, kind, royalties_cut_per_million) VALUES
    ('matic', '0x02080031b45a3c67d338dd4a2cc309d28756a160', 'marketplace_v1', 0),
    ('matic', '0x480a0f4e360e8964e68858dd231c2922f1df45ef', 'marketplace_v2', 25000),
    ('matic', '0xb96697fa4a3361ba35b774a42c58daccaad1b8e1', 'bid_v2', 25000),
    ('matic', '0x214ffc0f0103735728dc66b61a22e4f163e275ae', 'store', 0),
    ('matic', '0x0c8ad1f6aadf89d2eb19f01a100a6143108fe2b0', 'marketplace_v2', 25000),
    ('matic', '0x4b66eab79cc03a96fb6275cfcdf23c0db431606d', 'bid_v2', 25000),
    ('matic', '0xe36abc9ec616c83caaa386541380829106149d68', 'store', 0);

-- Bounded sweeps retain unresolved work; ceilings freeze each cohort so new
-- arrivals cannot indefinitely defer retry. Scope is the chain id, or zero
-- for chain-independent workers. Keys refer to obligations, not owned rows:
-- deletion/completion is allowed and a later sweep discovers delayed inserts.
CREATE TABLE shop.worker_progress (
    worker text NOT NULL,
    scope bigint NOT NULL,
    started_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    position bigint NOT NULL DEFAULT 0,
    ceiling bigint NOT NULL DEFAULT 0,
    key_position text[] NOT NULL DEFAULT '{}',
    key_ceiling text[] NOT NULL DEFAULT '{}',
    PRIMARY KEY (worker, scope),
    CHECK (position >= 0 AND ceiling >= position),
    CHECK (cardinality(key_position) <= 2 AND cardinality(key_ceiling) <= 2)
);

-- The verified last archive window is durable while the public bid-history
-- marker stays below its ceiling. A page and its resume key commit together.
CREATE TABLE shop.ethereum_bid_refold (
    worker text PRIMARY KEY CHECK (worker = 'ethereum_bid_history'),
    scope bigint NOT NULL DEFAULT 1 CHECK (scope = 1),
    FOREIGN KEY (worker, scope) REFERENCES shop.worker_progress(worker, scope) ON DELETE CASCADE,
    run_id uuid NOT NULL DEFAULT gen_random_uuid(),
    archive_position bigint NOT NULL,
    archive_ceiling bigint NOT NULL,
    end_hash text NOT NULL,
    rewinds integer NOT NULL,
    rebuilds integer NOT NULL,
    upper_contract varchar(42) NOT NULL,
    upper_token numeric(78,0) NOT NULL,
    upper_bidder varchar(42) NOT NULL,
    last_contract varchar(42) NOT NULL DEFAULT '',
    last_token numeric(78,0) NOT NULL DEFAULT 0,
    last_bidder varchar(42) NOT NULL DEFAULT '',
    pages bigint NOT NULL DEFAULT 0,
    page_size integer NOT NULL DEFAULT 256 CHECK (page_size BETWEEN 1 AND 256)
);

-- Provider state after each Polygon registry event. Keep previous versions
-- for readers on the published cursor and for rewind.
CREATE TABLE shop.third_party_registry_event (
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    block_time bigint NOT NULL,
    provider_id text NOT NULL,
    state jsonb NOT NULL,
    receipt jsonb,
    is_review boolean,
    PRIMARY KEY (block_number, log_index)
);

CREATE INDEX third_party_registry_provider_version_idx ON shop.third_party_registry_event
    (provider_id, block_number DESC, log_index DESC);

-- The collections index on Polygon (`shop.chain_cursor` indexer
-- `collections`): the collection factories' ProxyCreated logs and the events
-- of the collections they created, appended with the cursor advance and
-- deleted past a rewind. About 5.3 million rows on Polygon, nearly all
-- `issue` (one per mint), and some hundred thousand of the other kinds.
-- `contract_address` is the collection (for `proxy_created`, the one
-- created); the other columns hold what each kind carries:
-- - `account`: the factory of a `proxy_created`; the minter or manager of a
--   `set_*_minter`/`set_*_manager`; the new creator or owner of a transfer;
--   the caller of an `issue`;
-- - `previous_account`: the previous creator or owner of a transfer;
-- - `flag`: the value of `set_global_minter`, `set_global_manager` and
--   `set_item_manager`, the new value of `set_approved` and `set_editable`;
-- - `amount`: the price of `add_item` and `update_item_data`, the allowance
--   of `set_item_minter`, the issued id of an `issue`;
-- - `max_supply`, `rarity`: `add_item`'s; `beneficiary`: `add_item`'s and
--   `update_item_data`'s; `metadata`: `add_item`'s, `rescue_item`'s and
--   `update_item_data`'s; `content_hash`: `add_item`'s and `rescue_item`'s.
CREATE TABLE shop.collection_event (
    network text NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    block_time bigint NOT NULL,
    kind text NOT NULL,
    contract_address varchar(42) NOT NULL,
    item_id numeric(78,0),
    account varchar(42),
    previous_account varchar(42),
    flag boolean,
    amount numeric(78,0),
    max_supply numeric(78,0),
    rarity text,
    beneficiary varchar(42),
    metadata text,
    content_hash text,
    PRIMARY KEY (network, block_number, log_index),
    CONSTRAINT collection_event_network_known CHECK (network IN ('ethereum', 'matic')),
    CONSTRAINT collection_event_kind_known CHECK (kind IN (
        'proxy_created', 'add_item', 'rescue_item', 'update_item_data', 'issue', 'set_global_minter',
        'set_global_manager', 'set_item_minter', 'set_item_manager', 'set_approved', 'set_editable', 'complete',
        'creatorship_transferred', 'ownership_transferred')),
    CONSTRAINT collection_event_lowercase CHECK (
        contract_address = lower(contract_address) AND account = lower(account)
        AND previous_account = lower(previous_account) AND beneficiary = lower(beneficiary))
);

-- A factory list appends one address per ProxyCreated, ordered by chain
-- position. Revalidation looks up the ordinal directly. A changed position
-- can displace only the suffix of that factory.
CREATE INDEX collection_event_factory_position_idx
    ON shop.collection_event (network, account, block_number, log_index)
    INCLUDE (contract_address) WHERE kind = 'proxy_created' AND account IS NOT NULL;

-- Thirty-two positions fit in one ordinary heap row, including full addresses.
-- The gate fetches the requested groups once per factory.
CREATE TABLE shop.collection_factory_slots (
    network text NOT NULL,
    factory varchar(42) NOT NULL,
    slot_group bigint NOT NULL,
    addresses varchar(42)[] NOT NULL,
    blocks bigint[] NOT NULL,
    first_log integer NOT NULL,
    PRIMARY KEY (network, factory, slot_group),
    CHECK (cardinality(addresses) BETWEEN 1 AND 32
           AND cardinality(addresses) = cardinality(blocks))
);
CREATE INDEX collection_factory_slots_position_idx
    ON shop.collection_factory_slots (network, factory, (blocks[1]), first_log);

-- Writers of the same factory must agree on the prefix from which to number
-- a suffix. Updating the fence also forces a stale repeatable-read writer to
-- retry. Readers use only the committed slots.
CREATE TABLE shop.collection_factory_revision (
    network text NOT NULL,
    factory varchar(42) NOT NULL,
    revision bigint NOT NULL,
    PRIMARY KEY (network, factory)
);

CREATE FUNCTION shop.refresh_collection_factory_slots() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    source_rows text := 'SELECT network, account, block_number, log_index FROM changed WHERE kind = ''proxy_created''';
    cut record;
    first_group bigint;
    first_block bigint;
    first_log integer;
BEGIN
    IF TG_OP = 'TRUNCATE' THEN
        DELETE FROM shop.collection_factory_slots;
        UPDATE shop.collection_factory_revision SET revision = revision + 1;
        RETURN NULL;
    END IF;
    IF TG_OP = 'UPDATE' THEN
        source_rows := 'WITH old_keys AS (
            SELECT network, account, block_number, log_index, contract_address FROM prior WHERE kind = ''proxy_created''),
          new_keys AS (
            SELECT network, account, block_number, log_index, contract_address FROM changed WHERE kind = ''proxy_created'')
          (TABLE old_keys EXCEPT TABLE new_keys) UNION ALL (TABLE new_keys EXCEPT TABLE old_keys)';
    END IF;
    FOR cut IN EXECUTE
        'SELECT DISTINCT ON (network, account) network, account, block_number, log_index
         FROM (' || source_rows || ') e WHERE account IS NOT NULL
         ORDER BY network, account, block_number, log_index'
    LOOP
        INSERT INTO shop.collection_factory_revision AS f (network, factory, revision)
        VALUES (cut.network, cut.account, 1)
        ON CONFLICT (network, factory) DO UPDATE SET revision = f.revision + 1;

        SELECT s.slot_group, s.blocks[1], s.first_log INTO first_group, first_block, first_log
            FROM shop.collection_factory_slots s WHERE s.network = cut.network AND s.factory = cut.account
              AND (s.blocks[1], s.first_log) <= (cut.block_number, cut.log_index)
            ORDER BY s.blocks[1] DESC, s.first_log DESC LIMIT 1;
        IF NOT FOUND THEN
            first_group := 0;
            first_block := cut.block_number;
            first_log := cut.log_index;
        END IF;
        DELETE FROM shop.collection_factory_slots s
            WHERE s.network = cut.network AND s.factory = cut.account AND s.slot_group >= first_group;
        INSERT INTO shop.collection_factory_slots (network, factory, slot_group, addresses, blocks, first_log)
            SELECT cut.network, cut.account, first_group + pos / 32, array_agg(contract_address ORDER BY pos),
                   array_agg(block_number ORDER BY pos), min(log_index) FILTER (WHERE pos % 32 = 0)
            FROM (SELECT contract_address, block_number, log_index,
                         row_number() OVER (ORDER BY block_number, log_index) - 1 AS pos
                  FROM shop.collection_event WHERE network = cut.network AND account = cut.account AND kind = 'proxy_created'
                    AND (block_number, log_index) >= (first_block, first_log)) suffix
            GROUP BY pos / 32;
    END LOOP;
    RETURN NULL;
END;
$$;

CREATE TRIGGER collection_factory_slots_insert AFTER INSERT ON shop.collection_event
    REFERENCING NEW TABLE AS changed FOR EACH STATEMENT EXECUTE FUNCTION shop.refresh_collection_factory_slots();
CREATE TRIGGER collection_factory_slots_delete AFTER DELETE ON shop.collection_event
    REFERENCING OLD TABLE AS changed FOR EACH STATEMENT EXECUTE FUNCTION shop.refresh_collection_factory_slots();
CREATE TRIGGER collection_factory_slots_update AFTER UPDATE ON shop.collection_event
    REFERENCING OLD TABLE AS prior NEW TABLE AS changed FOR EACH STATEMENT EXECUTE FUNCTION shop.refresh_collection_factory_slots();
CREATE TRIGGER collection_factory_slots_truncate AFTER TRUNCATE ON shop.collection_event
    FOR EACH STATEMENT EXECUTE FUNCTION shop.refresh_collection_factory_slots();

-- On first creation the migrator installs the source triggers and seeds the
-- existing list in the same transaction. Later migrations leave it in place.
INSERT INTO shop.collection_factory_slots (network, factory, slot_group, addresses, blocks, first_log)
    SELECT network, account, pos / 32, array_agg(contract_address ORDER BY pos),
           array_agg(block_number ORDER BY pos), min(log_index) FILTER (WHERE pos % 32 = 0)
    FROM (SELECT network, account, contract_address, block_number, log_index,
                 row_number() OVER (PARTITION BY network, account ORDER BY block_number, log_index) - 1 AS pos
          FROM shop.collection_event WHERE kind = 'proxy_created' AND account IS NOT NULL) creations
    GROUP BY network, account, pos / 32;

INSERT INTO shop.collection_factory_revision (network, factory, revision)
    SELECT network, factory, 1 FROM shop.collection_factory_slots GROUP BY network, factory;

-- The walked collections: the walk's address filter and the creation reads
-- take them first.
CREATE INDEX collection_event_created_idx ON shop.collection_event (network, contract_address)
    WHERE kind = 'proxy_created';
CREATE INDEX collection_event_creator_account_idx
    ON shop.collection_event (network, account, block_number) WHERE kind = 'creatorship_transferred';
CREATE INDEX collection_event_creator_previous_idx
    ON shop.collection_event (network, previous_account, block_number) WHERE kind = 'creatorship_transferred';
-- Point-in-history creator lookups for mints use only creatorship transitions.
CREATE INDEX collection_event_creatorship_position_idx
    ON shop.collection_event (network, contract_address, block_number, log_index) WHERE kind = 'creatorship_transferred';

-- A collection's history in chain order, mints aside (a few hundred thousand
-- rows): the fold of the collections it replays from their creation.
CREATE INDEX collection_event_replay_idx ON shop.collection_event (network, contract_address, block_number, log_index)
    WHERE kind <> 'issue';

-- The transaction behind each Polygon event that can be a committee curation
-- (`set_approved`, `rescue_item`), as the collections subgraph reads it, and
-- the curator the gate resolves from it (`tx.from` for a direct
-- `manageCollection`, else the meta-transaction's signer; NULL when the input
-- is no committee call). The walk writes the row with the event, carrying the
-- hash of the log it read the event from. Its only other source is the repair
-- of pre-upgrade curations (`shop.curation_attestation`), which writes a row,
-- resolved, only where the subgraph and the walk's RPC agree. So an event
-- stored before the table has none until that repair confirms it, and one
-- stored by a write that kept another event at its position has none until
-- the collections walk reads it again. The gate finds
-- the transaction's index in its block (`tx_index`) in the block's logs, reads
-- the transaction by that position, which needs no transaction-hash index on
-- the endpoint, and checks its hash; its save requires the row to be the
-- version it read. `attempts` counts the reads that gave no usable answer, and
-- `retry_after` puts the next one off (30 s, doubling, at most 6 h): the gate
-- reads the least tried first, so an unreadable transaction neither holds the
-- others nor takes the gate's time on every attempt. A rewind removes a row
-- with its event.
--
-- `strict` marks a row resolved under the strict committee rule
-- (`curations::committee_call`): its NULL curator is a proven transaction
-- that calls no committee function. The gate's resolver and the repair set
-- it. A row resolved with a NULL curator before it existed (or by a binary
-- without it) may hide a committee call the rule could not read, so it
-- reads as unknown until the gate checks it again by its stored position
-- (`shop.curation_recheck`): kept and marked if it calls no committee
-- function, returned to unresolved otherwise. `reason` is why the row's last
-- read settled nothing (`undecodable`: a committee call naming no curator;
-- `malformed`: an answer not well-formed; `other_tx`, `no_tx`: its position
-- holds another transaction, or none; `rpc`: the request failed), cleared
-- when the row is settled.
CREATE TABLE shop.collection_event_tx (
    network text NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    tx_hash text NOT NULL,
    tx_index integer,
    resolved boolean NOT NULL DEFAULT false,
    curator varchar(42),
    attempts integer NOT NULL DEFAULT 0,
    retry_after timestamp without time zone,
    strict boolean NOT NULL DEFAULT false,
    reason text CONSTRAINT collection_event_tx_reason
        CHECK (reason IN ('undecodable', 'malformed', 'other_tx', 'no_tx', 'rpc')),
    PRIMARY KEY (network, block_number, log_index),
    CONSTRAINT collection_event_tx_event FOREIGN KEY (network, block_number, log_index)
        REFERENCES shop.collection_event (network, block_number, log_index) ON DELETE CASCADE,
    CONSTRAINT collection_event_tx_hash CHECK (tx_hash ~ '^0x[0-9a-f]{64}$'),
    CONSTRAINT collection_event_tx_index CHECK (tx_index >= 0),
    CONSTRAINT collection_event_tx_attempts CHECK (attempts >= 0),
    CONSTRAINT collection_event_tx_resolved CHECK (NOT resolved OR tx_index IS NOT NULL),
    CONSTRAINT collection_event_tx_curator CHECK (curator IS NULL OR (resolved AND curator ~ '^0x[0-9a-f]{40}$')),
    CONSTRAINT collection_event_tx_strict CHECK (NOT strict OR resolved)
);
CREATE INDEX collection_event_tx_unresolved_idx
    ON shop.collection_event_tx (network, attempts, block_number, log_index) WHERE NOT resolved;
-- The other unresolved events of a transaction the gate read.
CREATE INDEX collection_event_tx_hash_idx
    ON shop.collection_event_tx (network, tx_hash) WHERE NOT resolved;
-- The rows whose last read settled nothing, counted by reason for
-- `/v1/indexes`.
CREATE INDEX collection_event_tx_reason_idx
    ON shop.collection_event_tx (network, reason) WHERE reason IS NOT NULL;
-- The rows resolved with a NULL curator before the strict rule, which the
-- gate checks again.
CREATE INDEX collection_event_tx_unchecked_idx
    ON shop.collection_event_tx (network, attempts, block_number, log_index)
    WHERE resolved AND curator IS NULL AND NOT strict;

-- Published unsettled curations for the Polygon walk. A collection with an
-- outstanding invalidation is read directly from its events until refreshed.
CREATE TABLE shop.curation_repair_projection (
    singleton boolean PRIMARY KEY CHECK (singleton),
    rescue_start bigint NOT NULL
);
-- Each source transaction owns its marks. A publisher can delete all marks
-- in its snapshot while another writer marks the same key and commits.
CREATE TABLE shop.curation_repair_dirty (
    writer xid8 NOT NULL DEFAULT pg_current_xact_id(),
    contract_address varchar(42) NOT NULL,
    PRIMARY KEY (writer, contract_address)
);
CREATE TABLE shop.curation_repair_dirty_receipt (
    writer xid8 NOT NULL DEFAULT pg_current_xact_id(),
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    PRIMARY KEY (writer, block_number, log_index)
);
CREATE TABLE shop.curation_repair_debt (
    contract_address varchar(42) NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    reason text NOT NULL CHECK (reason IN ('rowless', 'unresolved', 'unchecked')),
    PRIMARY KEY (contract_address, block_number, log_index)
);
CREATE INDEX curation_repair_rowless_position_idx ON shop.curation_repair_debt (block_number, log_index)
    WHERE reason = 'rowless';

-- Repeated touches of a key in one transaction share its mark.
CREATE FUNCTION shop.invalidate_curation_repair() RETURNS trigger AS $$
DECLARE
    source_rows text;
BEGIN
    IF TG_OP = 'TRUNCATE' THEN
        -- TRUNCATE can empty a source even for an older snapshot, and can
        -- remove rows inserted after its own snapshot. Coverage must have
        -- the same visibility in both directions.
        TRUNCATE shop.curation_repair_projection;
        RETURN NULL;
    END IF;
    source_rows := CASE WHEN TG_OP = 'UPDATE' THEN
        '(SELECT * FROM previous_rows UNION ALL SELECT * FROM changed_rows)'
        ELSE 'changed_rows' END;
    IF TG_TABLE_NAME = 'collection_event' THEN
        EXECUTE format('INSERT INTO shop.curation_repair_dirty (contract_address)
            SELECT DISTINCT contract_address FROM %s e
            WHERE network = ''matic'' AND kind IN (''set_approved'', ''rescue_item'', ''add_item'')
            ON CONFLICT DO NOTHING', source_rows);
    ELSE
        -- The resolver locks the receipt first and a rewind locks its parent
        -- first. Resolve the parent on the reader's snapshot, including moves.
        IF TG_OP = 'UPDATE' THEN
            -- Retry bookkeeping leaves the repair state and position intact.
            source_rows := '(SELECT network, block_number, log_index
                FROM previous_rows p FULL JOIN changed_rows n USING (network, block_number, log_index)
                WHERE p.network IS NULL OR n.network IS NULL
                   OR (p.resolved, p.curator, p.strict) IS DISTINCT FROM (n.resolved, n.curator, n.strict))';
        END IF;
        EXECUTE format('INSERT INTO shop.curation_repair_dirty_receipt (block_number, log_index)
            SELECT DISTINCT block_number, log_index FROM %s x WHERE network = ''matic''
            ON CONFLICT DO NOTHING', source_rows);
    END IF;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER collection_event_curation_insert AFTER INSERT ON shop.collection_event
    REFERENCING NEW TABLE AS changed_rows FOR EACH STATEMENT EXECUTE FUNCTION shop.invalidate_curation_repair();
CREATE TRIGGER collection_event_curation_delete AFTER DELETE ON shop.collection_event
    REFERENCING OLD TABLE AS changed_rows FOR EACH STATEMENT EXECUTE FUNCTION shop.invalidate_curation_repair();
CREATE TRIGGER collection_event_curation_update AFTER UPDATE ON shop.collection_event
    REFERENCING OLD TABLE AS previous_rows NEW TABLE AS changed_rows FOR EACH STATEMENT EXECUTE FUNCTION shop.invalidate_curation_repair();
CREATE TRIGGER collection_event_curation_truncate AFTER TRUNCATE ON shop.collection_event
    FOR EACH STATEMENT EXECUTE FUNCTION shop.invalidate_curation_repair();
CREATE TRIGGER collection_event_tx_curation_insert AFTER INSERT ON shop.collection_event_tx
    REFERENCING NEW TABLE AS changed_rows FOR EACH STATEMENT EXECUTE FUNCTION shop.invalidate_curation_repair();
CREATE TRIGGER collection_event_tx_curation_delete AFTER DELETE ON shop.collection_event_tx
    REFERENCING OLD TABLE AS changed_rows FOR EACH STATEMENT EXECUTE FUNCTION shop.invalidate_curation_repair();
CREATE TRIGGER collection_event_tx_curation_update AFTER UPDATE ON shop.collection_event_tx
    REFERENCING OLD TABLE AS previous_rows NEW TABLE AS changed_rows FOR EACH STATEMENT EXECUTE FUNCTION shop.invalidate_curation_repair();
CREATE TRIGGER collection_event_tx_curation_truncate AFTER TRUNCATE ON shop.collection_event_tx
    FOR EACH STATEMENT EXECUTE FUNCTION shop.invalidate_curation_repair();

-- The sales admission's Polygon store coverage (`sale_fold::inputs`,
-- `store_coverage.sql`): an unchecked store line (no Issue log, not checked)
-- whose issuer is listed by then (a catalogue row on matic/137 created at or
-- before the line's time, or a factory creation at or before its block) owes
-- an Issue repair, and withholds the publication through its block. Each
-- issuer that owes one has a row with its lowest owed block, so the read
-- probes the first entry of `store_sale_issue_owed_first_idx` whatever the
-- lines hold.
CREATE TABLE shop.store_sale_issue_owed (
    contract_address varchar(42) PRIMARY KEY,
    first_block bigint NOT NULL
);
CREATE INDEX store_sale_issue_owed_first_idx ON shop.store_sale_issue_owed (first_block);

-- An issuer's unchecked lines in block order: the refresh's scan to its
-- first owed line.
CREATE INDEX store_sale_unmatched_contract ON shop.store_sale_line (contract_address, block_number)
    WHERE issue_log IS NULL AND NOT issue_checked;

-- One row, which every trigger keeping `shop.store_sale_issue_owed` claims
-- without waiting before it reads the lines, the catalogue or the factory
-- log: a writer that does not already hold it fails at once
-- (lock_not_available) and its job retries the pass, so no transaction
-- ever waits on this row. A row the writer's snapshot cannot see, or one
-- updated after a REPEATABLE READ snapshot, is a serialization failure.
CREATE TABLE shop.store_sale_issue_fence (
    network text PRIMARY KEY,
    generation bigint NOT NULL DEFAULT 0,
    CONSTRAINT store_sale_issue_fence_matic CHECK (network = 'matic')
);

CREATE FUNCTION shop.claim_store_sale_issue_fence() RETURNS void
LANGUAGE plpgsql AS $$
BEGIN
    BEGIN
        PERFORM 1 FROM shop.store_sale_issue_fence WHERE network = 'matic' FOR NO KEY UPDATE NOWAIT;
    EXCEPTION WHEN lock_not_available THEN
        RAISE EXCEPTION 'the sales admission fence of matic store lines is held by another writer; the pass is retried'
            USING ERRCODE = 'lock_not_available', SCHEMA = 'shop', TABLE = 'store_sale_issue_fence';
    END;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'the store sale issue fence is not in this snapshot'
            USING ERRCODE = 'serialization_failure';
    END IF;
    UPDATE shop.store_sale_issue_fence SET generation = generation + 1 WHERE network = 'matic';
END;
$$;

-- The rows of the issuers `addrs`, recomputed from the lines, the catalogue
-- and the factory log as they stand: the lowest block among each issuer's
-- unchecked lines that its listing covers. An issuer with neither a
-- catalogue row nor a creation owes nothing and is not scanned.
CREATE FUNCTION shop.refresh_store_sale_issue_owed(addrs text[]) RETURNS void
LANGUAGE sql AS $$
    DELETE FROM shop.store_sale_issue_owed WHERE contract_address = ANY(addrs);
    INSERT INTO shop.store_sale_issue_owed (contract_address, first_block)
    SELECT a.addr, f.first_block
    FROM (SELECT DISTINCT addr FROM unnest(addrs) AS u(addr)) a
    CROSS JOIN LATERAL (
        SELECT min(l.block_number) AS first_block FROM shop.store_sale_line l
        WHERE l.contract_address = a.addr AND l.issue_log IS NULL AND NOT l.issue_checked
          AND (EXISTS (SELECT FROM shop.collections c WHERE c.network = 'matic' AND c.chain_id = 137
                       AND c.contract_address = l.contract_address AND c.created_at <= l.block_time)
               OR EXISTS (SELECT FROM shop.collection_event e WHERE e.network = 'matic' AND e.kind = 'proxy_created'
                          AND e.contract_address = l.contract_address AND e.block_number <= l.block_number))) f
    WHERE f.first_block IS NOT NULL
      AND (EXISTS (SELECT FROM shop.collections c WHERE c.network = 'matic' AND c.chain_id = 137
                   AND c.contract_address = a.addr)
           OR EXISTS (SELECT FROM shop.collection_event e WHERE e.network = 'matic' AND e.kind = 'proxy_created'
                      AND e.contract_address = a.addr));
$$;

-- Lines unchecked before or after the statement: their issuers are
-- recomputed. Lines with their Issue take nothing.
CREATE FUNCTION shop.keep_store_sale_issue_owed_lines() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    addrs text[];
BEGIN
    IF TG_OP = 'INSERT' THEN
        SELECT array_agg(DISTINCT contract_address) INTO addrs
        FROM new_rows WHERE issue_log IS NULL AND NOT issue_checked;
    ELSIF TG_OP = 'DELETE' THEN
        SELECT array_agg(DISTINCT contract_address) INTO addrs
        FROM old_rows WHERE issue_log IS NULL AND NOT issue_checked;
    ELSE
        SELECT array_agg(DISTINCT contract_address) INTO addrs
        FROM (SELECT contract_address FROM old_rows WHERE issue_log IS NULL AND NOT issue_checked
              UNION ALL
              SELECT contract_address FROM new_rows WHERE issue_log IS NULL AND NOT issue_checked) d;
    END IF;
    IF addrs IS NULL THEN
        RETURN NULL;
    END IF;
    PERFORM shop.claim_store_sale_issue_fence();
    PERFORM shop.refresh_store_sale_issue_owed(addrs);
    RETURN NULL;
END;
$$;

-- Catalogue rows on matic/137 inserted, deleted, or changed in network,
-- address, chain or creation time: their issuers are recomputed. Other
-- updates take nothing.
CREATE FUNCTION shop.keep_store_sale_issue_owed_collections() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    addrs text[];
BEGIN
    IF TG_OP = 'INSERT' THEN
        SELECT array_agg(DISTINCT contract_address) INTO addrs
        FROM new_rows WHERE network = 'matic' AND chain_id = 137;
    ELSIF TG_OP = 'DELETE' THEN
        SELECT array_agg(DISTINCT contract_address) INTO addrs
        FROM old_rows WHERE network = 'matic' AND chain_id = 137;
    ELSE
        SELECT array_agg(DISTINCT contract_address) INTO addrs FROM (
            SELECT * FROM (SELECT network, contract_address, chain_id, created_at FROM old_rows
                           EXCEPT ALL SELECT network, contract_address, chain_id, created_at FROM new_rows) g
            UNION ALL
            SELECT * FROM (SELECT network, contract_address, chain_id, created_at FROM new_rows
                           EXCEPT ALL SELECT network, contract_address, chain_id, created_at FROM old_rows) c) d
        WHERE network = 'matic' AND chain_id = 137;
    END IF;
    IF addrs IS NULL THEN
        RETURN NULL;
    END IF;
    PERFORM shop.claim_store_sale_issue_fence();
    PERFORM shop.refresh_store_sale_issue_owed(addrs);
    RETURN NULL;
END;
$$;

-- Matic factory creations inserted, deleted, or changed: their issuers are
-- recomputed. Other events take nothing.
CREATE FUNCTION shop.keep_store_sale_issue_owed_events() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    addrs text[];
BEGIN
    IF TG_OP = 'INSERT' THEN
        SELECT array_agg(DISTINCT contract_address) INTO addrs
        FROM new_rows WHERE network = 'matic' AND kind = 'proxy_created';
    ELSIF TG_OP = 'DELETE' THEN
        SELECT array_agg(DISTINCT contract_address) INTO addrs
        FROM old_rows WHERE network = 'matic' AND kind = 'proxy_created';
    ELSE
        SELECT array_agg(DISTINCT contract_address) INTO addrs FROM (
            SELECT * FROM (SELECT network, contract_address, kind, block_number FROM old_rows
                           EXCEPT ALL SELECT network, contract_address, kind, block_number FROM new_rows) g
            UNION ALL
            SELECT * FROM (SELECT network, contract_address, kind, block_number FROM new_rows
                           EXCEPT ALL SELECT network, contract_address, kind, block_number FROM old_rows) c) d
        WHERE network = 'matic' AND kind = 'proxy_created';
    END IF;
    IF addrs IS NULL THEN
        RETURN NULL;
    END IF;
    PERFORM shop.claim_store_sale_issue_fence();
    PERFORM shop.refresh_store_sale_issue_owed(addrs);
    RETURN NULL;
END;
$$;

CREATE TRIGGER store_sale_line_issue_owed_insert
AFTER INSERT ON shop.store_sale_line
REFERENCING NEW TABLE AS new_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_store_sale_issue_owed_lines();

CREATE TRIGGER store_sale_line_issue_owed_update
AFTER UPDATE ON shop.store_sale_line
REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_store_sale_issue_owed_lines();

CREATE TRIGGER store_sale_line_issue_owed_delete
AFTER DELETE ON shop.store_sale_line
REFERENCING OLD TABLE AS old_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_store_sale_issue_owed_lines();

CREATE TRIGGER store_sale_line_refuse_truncate
BEFORE TRUNCATE ON shop.store_sale_line
FOR EACH STATEMENT EXECUTE FUNCTION shop.refuse_sale_admission_truncate();

CREATE TRIGGER collections_store_issue_insert
AFTER INSERT ON shop.collections
REFERENCING NEW TABLE AS new_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_store_sale_issue_owed_collections();

CREATE TRIGGER collections_store_issue_update
AFTER UPDATE ON shop.collections
REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_store_sale_issue_owed_collections();

CREATE TRIGGER collections_store_issue_delete
AFTER DELETE ON shop.collections
REFERENCING OLD TABLE AS old_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_store_sale_issue_owed_collections();

CREATE TRIGGER collection_event_store_issue_insert
AFTER INSERT ON shop.collection_event
REFERENCING NEW TABLE AS new_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_store_sale_issue_owed_events();

CREATE TRIGGER collection_event_store_issue_update
AFTER UPDATE ON shop.collection_event
REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_store_sale_issue_owed_events();

CREATE TRIGGER collection_event_store_issue_delete
AFTER DELETE ON shop.collection_event
REFERENCING OLD TABLE AS old_rows
FOR EACH STATEMENT EXECUTE FUNCTION shop.keep_store_sale_issue_owed_events();

CREATE TRIGGER collection_event_refuse_truncate
BEFORE TRUNCATE ON shop.collection_event
FOR EACH STATEMENT EXECUTE FUNCTION shop.refuse_sale_admission_truncate();

-- An upgraded database fills both once, after the triggers, whose locks on
-- the three tables hold back concurrent writers until the migration commits.
INSERT INTO shop.store_sale_issue_fence (network) VALUES ('matic');
INSERT INTO shop.store_sale_issue_owed (contract_address, first_block)
SELECT a.addr, f.first_block
FROM (SELECT DISTINCT contract_address AS addr FROM shop.store_sale_line
      WHERE issue_log IS NULL AND NOT issue_checked) a
CROSS JOIN LATERAL (
    SELECT min(l.block_number) AS first_block FROM shop.store_sale_line l
    WHERE l.contract_address = a.addr AND l.issue_log IS NULL AND NOT l.issue_checked
      AND (EXISTS (SELECT FROM shop.collections c WHERE c.network = 'matic' AND c.chain_id = 137
                   AND c.contract_address = l.contract_address AND c.created_at <= l.block_time)
           OR EXISTS (SELECT FROM shop.collection_event e WHERE e.network = 'matic' AND e.kind = 'proxy_created'
                      AND e.contract_address = l.contract_address AND e.block_number <= l.block_number))) f
WHERE f.first_block IS NOT NULL;

-- What the gate's check of `shop.collection_event_tx` rows resolved with a
-- NULL curator before the strict rule has done, cumulative across restarts:
-- `checked` rows read and classified, `kept` those that call no committee
-- function (marked strict), `flipped` those returned to unresolved, and
-- `unclassifiable` the flipped ones whose position gave an answer not well
-- formed, another transaction or none. Raised in the transaction that writes
-- the rows.
CREATE TABLE shop.curation_recheck (
    network text PRIMARY KEY,
    checked bigint NOT NULL DEFAULT 0,
    kept bigint NOT NULL DEFAULT 0,
    flipped bigint NOT NULL DEFAULT 0,
    unclassifiable bigint NOT NULL DEFAULT 0,
    CONSTRAINT curation_recheck_network CHECK (network = 'matic'),
    CONSTRAINT curation_recheck_counts CHECK (
        checked = kept + flipped AND unclassifiable BETWEEN 0 AND flipped AND kept >= 0
    )
);

-- The repair of pre-upgrade curation history (#2806): the scan of the
-- collections subgraph that attests the transaction and curator of each
-- candidate event the walk stored before `shop.collection_event_tx`
-- existed. `scan_id` names the scan (raised by every pin); `walk_owner` and
-- `walk_epoch` are the collections walk's owner generation and epoch it was
-- pinned on (once either moves, a new scan is pinned). Every page is read
-- at one finalized block the collections walk retained (`block_number`,
-- `block_hash`), of one deployment (`deployment`); `last_id` is the last
-- curation id read (a scheduling hint, never a proof of completeness),
-- `finished_at` when the scan ended, `negatives_at` when the candidates the
-- subgraph has no curation for were checked, and `retry_after` and
-- `failures` the repair's own backoff, apart from the walk's (kept even
-- before a scan is pinned, when the pin columns are NULL; three failures in
-- a row pin an unfinished scan again). `confirm_chunk` is the size of the
-- confirmation's rounds, halved after a round a slow endpoint cut with
-- nothing settled and doubled back, to 100, after a whole one. `pin_below`
-- is where a pin's search for a checkpoint the subgraph serves goes on:
-- only checkpoints under it are tried (NULL: from the newest).
-- `debt_checked_at` is when an attempt's debt check last found nothing to
-- do: no candidate owed, or a finished scan, its negatives checked, with
-- every owed candidate accounted for and no staged curation waiting. For a
-- minute after it, attempts skip the candidates scan, so any debt, however
-- stored, shows up within that.
CREATE TABLE shop.curation_attestation (
    network text PRIMARY KEY,
    scan_id bigint NOT NULL DEFAULT 0,
    walk_owner bigint,
    walk_epoch bigint,
    deployment text,
    block_number bigint,
    block_hash text,
    last_id text NOT NULL DEFAULT '',
    finished_at timestamp without time zone,
    negatives_at timestamp without time zone,
    retry_after timestamp without time zone,
    failures integer NOT NULL DEFAULT 0,
    confirm_chunk integer NOT NULL DEFAULT 100,
    pin_below bigint,
    debt_checked_at timestamp without time zone,
    CONSTRAINT curation_attestation_network CHECK (network = 'matic'),
    CONSTRAINT curation_attestation_hash CHECK (block_hash ~ '^0x[0-9a-f]{64}$'),
    CONSTRAINT curation_attestation_pinned CHECK (num_nulls(walk_owner, walk_epoch, deployment, block_number, block_hash) IN (0, 5)),
    CONSTRAINT curation_attestation_failures CHECK (failures >= 0),
    CONSTRAINT curation_attestation_chunk CHECK (confirm_chunk > 0)
);

-- The attestations the current scan of `shop.curation_attestation` read,
-- staged until the whole pinned view is read: an event with exactly one is
-- confirmed through the RPC and written; one with more is a disagreement.
-- `block_time` and `is_approved` are the curation's own: the event must
-- still match them to be confirmed on it. Cleared when a new scan is
-- pinned; it goes with its event.
CREATE TABLE shop.curation_attestation_staged (
    network text NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    curation_id text NOT NULL,
    tx_hash text NOT NULL,
    curator text NOT NULL,
    block_time bigint NOT NULL,
    is_approved boolean NOT NULL,
    PRIMARY KEY (network, block_number, log_index, curation_id),
    CONSTRAINT curation_attestation_staged_event FOREIGN KEY (network, block_number, log_index)
        REFERENCES shop.collection_event (network, block_number, log_index) ON DELETE CASCADE
);

-- The block hash the collections subgraph names at a negative's height
-- (`_meta(block: { number })`), proven for the current scan (its pinned
-- deployment, no indexing errors, a well-formed hash): kept as soon as it is
-- read, so an attempt cut after it asks only the RPC again. Cleared when a
-- new scan is pinned.
CREATE TABLE shop.curation_attestation_height (
    network text NOT NULL,
    block_number bigint NOT NULL,
    block_hash text NOT NULL,
    PRIMARY KEY (network, block_number),
    CONSTRAINT curation_attestation_height_hash CHECK (block_hash ~ '^0x[0-9a-f]{64}$'),
    CONSTRAINT curation_attestation_height_scan FOREIGN KEY (network)
        REFERENCES shop.curation_attestation (network) ON DELETE CASCADE
);

-- A candidate event's log evidence for the current scan: the transaction
-- (hash, index in its block) its log at its position gave, once that log
-- passed every check (the stored event's fields, and the attested hash or
-- the proven block hash), kept while the transaction is not read yet, so an
-- attempt cut after the log goes on from it. `event_digest` is the checked
-- identity of the candidate the log was checked against: a keccak-256
-- digest of its position and checked fields (block time, kind, collection,
-- item, flag, content hash, metadata). The evidence is written only while
-- the stored event is still that candidate, and the statement that writes
-- a row confirmed from it requires it, as it is then, for the very
-- candidate confirmed; a refused row drops it, and the log is read again.
-- A position that no longer holds that transaction is forgotten, and the
-- log read again. Cleared when a new scan is pinned; it goes with its
-- event.
CREATE TABLE shop.curation_attestation_log (
    network text NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    tx_hash text NOT NULL,
    tx_index integer NOT NULL,
    event_digest text NOT NULL,
    PRIMARY KEY (network, block_number, log_index),
    CONSTRAINT curation_attestation_log_hash CHECK (tx_hash ~ '^0x[0-9a-f]{64}$'),
    CONSTRAINT curation_attestation_log_index CHECK (tx_index >= 0),
    CONSTRAINT curation_attestation_log_event FOREIGN KEY (network, block_number, log_index)
        REFERENCES shop.collection_event (network, block_number, log_index) ON DELETE CASCADE
);

-- The candidate events the current scan covers: those owed when it was
-- pinned, at or below its block, each with the checked identity it had
-- then (`event_digest`, as in `shop.curation_attestation_log`). An attempt
-- drops the row of each one it does not owe as it was pinned (resolved,
-- out of the candidates rule for now, changed, or gone) before it reads a
-- page, so every page of the scan is read while each remaining one is owed
-- as it was, and the scan stages, confirms and checks as negatives these
-- alone. Every write the scan makes for an event (its row, a dispute, a
-- deferral, its staging, its kept log) requires its row here, with the
-- identity it was judged as, in the same statement: a replaced event's row
-- went with the old event, and one changed in place is dropped by the next
-- attempt. An event stored, changed or dropped since the pin may have its
-- curation on a page read without it, so it waits for the next scan, pinned
-- once this one is done. Cleared when a new scan is pinned; it goes with
-- its event.
CREATE TABLE shop.curation_attestation_covered (
    network text NOT NULL,
    scan_id bigint NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    event_digest text NOT NULL,
    PRIMARY KEY (network, block_number, log_index),
    CONSTRAINT curation_attestation_covered_event FOREIGN KEY (network, block_number, log_index)
        REFERENCES shop.collection_event (network, block_number, log_index) ON DELETE CASCADE
);

-- A candidate event of the current scan whose evidence a request did not
-- give (it failed, or answered without what the check needs): read again
-- once `retry_after` passes (30 seconds, doubling with `attempts`, at most
-- an hour), the least tried first, so no event whose evidence is missing
-- holds back another. Missing evidence is no disagreement: the event stays
-- unknown. Cleared when a new scan is pinned; it goes with its event.
CREATE TABLE shop.curation_attestation_retry (
    network text NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    attempts integer NOT NULL,
    retry_after timestamp without time zone NOT NULL,
    PRIMARY KEY (network, block_number, log_index),
    CONSTRAINT curation_attestation_retry_attempts CHECK (attempts > 0),
    CONSTRAINT curation_attestation_retry_event FOREIGN KEY (network, block_number, log_index)
        REFERENCES shop.collection_event (network, block_number, log_index) ON DELETE CASCADE
);

-- A candidate event of the current scan whose block the chain has answered
-- with no log at all on its last `reads` reads in a row: a read with any
-- other outcome ends the run, and deletes the row. At ten reads the event is
-- a `missing:` disagreement (an event not on the chain as stored, or a
-- backend that lacks the block), not evidence missing. Kept apart from the
-- deferral's `attempts`, which every missing evidence raises. Cleared when a
-- new scan is pinned; it goes with its event.
CREATE TABLE shop.curation_attestation_absent (
    network text NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    reads integer NOT NULL,
    PRIMARY KEY (network, block_number, log_index),
    CONSTRAINT curation_attestation_absent_reads CHECK (reads > 0),
    CONSTRAINT curation_attestation_absent_event FOREIGN KEY (network, block_number, log_index)
        REFERENCES shop.collection_event (network, block_number, log_index) ON DELETE CASCADE
);

-- A candidate event on which the subgraph's attestation and the chain, read
-- through the walk's RPC, disagree, or which they leave ambiguous: no row is
-- written for it from either alone, so its collection reads as unknown.
-- `reason` names both observations, or the one missing; `scan_id` is the
-- scan that last found it. A later scan reads the event again: agreement
-- writes its row and deletes this one in the same statement, a disagreement
-- again updates it. It goes with its event.
CREATE TABLE shop.curation_disagreement (
    network text NOT NULL,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    reason text NOT NULL,
    scan_id bigint NOT NULL,
    seen_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    PRIMARY KEY (network, block_number, log_index),
    CONSTRAINT curation_disagreement_event FOREIGN KEY (network, block_number, log_index)
        REFERENCES shop.collection_event (network, block_number, log_index) ON DELETE CASCADE
);

-- The curation repair's status, as `/v1/indexes` serves it: one row per
-- network, written by the collections gate (at most every 30 seconds, after
-- its curation stage) from one snapshot of everything it counts, with the
-- walk it counted (`walk_owner`, `walk_epoch`) and when (`computed_at`), so
-- the public route reads one row instead of the candidates' whole history.
-- A row older than five minutes, or of another walk, reads as unknown; a
-- node with no row reads the history itself, within two seconds. `through`
-- is the collections cursor counted to (NULL with no cursor, when every
-- count is NULL too); `reasons` and `recheck` are the gate's check of
-- curations resolved before the strict rule, and `scan` the repair's scan.
CREATE TABLE shop.curation_status (
    network text PRIMARY KEY,
    walk_owner bigint NOT NULL,
    walk_epoch bigint NOT NULL,
    computed_at timestamp without time zone NOT NULL,
    through bigint,
    rowless bigint,
    unresolved bigint,
    unchecked bigint,
    unknown_collections bigint,
    disagreed bigint,
    deferred bigint,
    reasons jsonb,
    recheck jsonb,
    scan jsonb,
    CONSTRAINT curation_status_network CHECK (network = 'matic')
);

-- The collections each factory lists (`collections(i)` at index `idx`), read
-- by the collections index's gate before each attempt: the walk's address
-- filter, a superset of the collections a window can create (a hint is not
-- a collection until its ProxyCreated is walked). Each index is read once at
-- the finalized block (`finalized`); the indexes past it are read at the
-- latest block at every refresh until then. Rows are never deleted: a
-- provisional address a reorg replaced stays a hint the filter takes in
-- vain. About six thousand rows on Polygon, read whole once per pass.
CREATE TABLE shop.collection_hint (
    network text NOT NULL,
    factory varchar(42) NOT NULL,
    idx integer NOT NULL,
    address varchar(42) NOT NULL,
    finalized boolean NOT NULL,
    -- The finalized block a final row was read at (by its hash), and that
    -- hash (both NULL for a provisional row, and for a final row written
    -- before they were recorded). Until the row is `verified`: at or below
    -- the cursor of a walk with its full history, the walk's log decides
    -- (the factory's idx-th walked ProxyCreated naming this address by that
    -- height proves it; anything else undoes it); otherwise the gate asks
    -- the hash at that height, and another one undoes it. A row with no
    -- hash is proven by the walk's log where the walk holds its slot (its
    -- height becomes the creation's block), else undone. A rewind below the
    -- height undoes a row too. Undone, the row is provisional again, to be
    -- read on the branch the chain took.
    read_block bigint,
    read_hash text,
    verified boolean NOT NULL DEFAULT false,
    PRIMARY KEY (network, address),
    CONSTRAINT collection_hint_network_known CHECK (network IN ('ethereum', 'matic')),
    CONSTRAINT collection_hint_lowercase CHECK (factory = lower(factory) AND address = lower(address)),
    CONSTRAINT collection_hint_idx_nonneg CHECK (idx >= 0)
);

-- One finalized address per list index: the refresh counts them and finds
-- the indexes still to read.
CREATE UNIQUE INDEX collection_hint_final_idx ON shop.collection_hint (network, factory, idx) WHERE finalized;
-- Keep the raw-height index available to already-running walks during upgrade.
CREATE INDEX collection_hint_pending_idx ON shop.collection_hint (network, read_block)
    WHERE finalized AND NOT verified;

CREATE FUNCTION shop.collection_hint_proof_height(read_hash text, read_block bigint)
RETURNS numeric LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
    SELECT COALESCE(CASE WHEN read_hash IS NOT NULL THEN read_block::numeric END, '-Infinity'::numeric)
$$;

-- Legacy hints have no recorded height to wait for. Giving them the lowest
-- key lets the same bounded range find them even without a full walk.
-- The proof queries use these IS TRUE / IS FALSE tests verbatim. With the
-- raw-height index also installed, this keeps their range on proof height.
CREATE INDEX collection_hint_pending_proof_idx ON shop.collection_hint
    (network, shop.collection_hint_proof_height(read_hash, read_block))
    WHERE finalized IS TRUE AND verified IS FALSE;

-- What a collection's initialize set without an event (name, symbol,
-- creator, approval, editability), read once by the collections index's
-- gate for a walked collection at the walk's own cursor block, by the hash
-- the walk stored for it (`read_block`, `read_hash`), under the walk's owner
-- and epoch fence: so it is of the walked branch, and written `verified`.
-- A rewind below `read_block` deletes it. A projection takes a value from it
-- only when it is verified, no walked event sets the value and `read_block`
-- is at or below the block it folds to. A row written before reads were
-- proven (no hash, not verified) is never taken; the first proven read
-- replaces it. One row per collection.
CREATE TABLE shop.collection_seed (
    network text NOT NULL,
    contract_address varchar(42) NOT NULL,
    name text NOT NULL,
    symbol text NOT NULL,
    creator varchar(42) NOT NULL,
    is_approved boolean NOT NULL,
    is_editable boolean NOT NULL,
    read_block bigint NOT NULL,
    read_hash text,
    verified boolean NOT NULL DEFAULT false,
    read_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    PRIMARY KEY (network, contract_address),
    CONSTRAINT collection_seed_network_known CHECK (network IN ('ethereum', 'matic')),
    CONSTRAINT collection_seed_lowercase CHECK (contract_address = lower(contract_address) AND creator = lower(creator)),
    CONSTRAINT collection_seed_block_nonneg CHECK (read_block >= 0)
);

-- One row per network the collections walk has rewound or rebuilt: `epoch`
-- grows in the transaction of each rewind (an operator's rebuild included).
-- The gate's reads of the chain (factory lists, creation reads) are written
-- only when the epoch, with the walk's owner generation, has not moved
-- since they began, so no read of a branch the walk left is written after
-- it left it. `checked_through` is the last height the gate checked the
-- reads at; the next check goes on past it (NULL: from the lowest).
CREATE TABLE shop.collection_walk (
    network text PRIMARY KEY,
    epoch bigint NOT NULL DEFAULT 0,
    checked_through bigint,
    CONSTRAINT collection_walk_network_known CHECK (network IN ('ethereum', 'matic'))
);

-- One row per network the collections index folds into shop.collections and
-- shop.items (MARKETPLACE_COLLECTIONS_INDEX_OWNS). `owned_at` is set in the
-- transaction of the fold's first projection: from then the fold is the
-- network's only writer of both tables, and the collections mirror refuses
-- to write it (both take the network's advisory lock, the mirror shared and
-- the fold exclusive, around the check and the write); a hand-back clears
-- it. `projected_through` is the block the projected rows stand at; NULL
-- (after a rewind, or before the first projection) makes the next fold
-- rebuild the network's rows from the whole log. `pending` counts the walked
-- collections without a row at that block (waiting for their creation read):
-- the catalogue is complete only at 0. `generation` grows with every
-- projection and hand-back, so two reads under the same generation read the
-- same rows.
CREATE TABLE shop.collection_projection (
    network text PRIMARY KEY,
    owned_at timestamp without time zone,
    projected_through bigint,
    pending integer NOT NULL DEFAULT 0,
    generation bigint NOT NULL DEFAULT 0,
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT collection_projection_network_known CHECK (network IN ('ethereum', 'matic')),
    CONSTRAINT collection_projection_pending_nonneg CHECK (pending >= 0)
);

-- The open-trade listing legs (#2852): `unified_trades` without the per-token
-- NFT probes. One row per (trade, sent leg, received leg) that the listing
-- join produces and that passes its static clauses, with the trade's and the
-- legs' columns copied as the join projects them, and for an NFT order off
-- the LAND branch a copy of its token's `shop.nft` facts (present, owner,
-- transferred_block). No decision is stored: a read applies today's
-- predicate fragments to these rows, and reads every other input live
-- (`catalog::unified_trades_cte_for_listing`). `network` is the trade's own
-- spelling (projected as is); `network_key` is lower(network), for every
-- match. Written only by the drain (`market::trade_listing`), which recomputes
-- the trades `shop.trade_listing_dirty` names; a trade it names is read live
-- until then. No foreign key: a deleted trade is journaled, read live (it
-- finds nothing), and removed by the next drain. The key leads with the
-- network: a trade that moved keeps its leg ids, and each network's drain
-- writes its own copy in either order.
CREATE TABLE shop.trade_listing_legs (
    trade_id uuid NOT NULL,
    sent_asset_id uuid NOT NULL,
    received_asset_id uuid NOT NULL,
    network text NOT NULL,
    network_key text NOT NULL,
    chain_id integer NOT NULL,
    type text NOT NULL,
    signer varchar(42) NOT NULL,
    trade_contract text NOT NULL,
    hashed_signature text NOT NULL,
    created_at timestamp(3) without time zone NOT NULL,
    expires_at timestamp(3) without time zone NOT NULL,
    effective_since timestamp(3) without time zone NOT NULL,
    mirrored_from text,
    mirrored_at timestamp without time zone,
    contract_address_sent varchar(42) NOT NULL,
    item_id numeric,
    item_num numeric,
    token_num numeric,
    token_id text,
    received_asset_type integer NOT NULL,
    received_contract varchar(42) NOT NULL,
    amount_received numeric(78,0) NOT NULL,
    beneficiary varchar(42),
    land_branch boolean NOT NULL,
    nft_present boolean NOT NULL,
    nft_owner varchar(42),
    nft_transferred_block bigint,
    PRIMARY KEY (network_key, trade_id, sent_asset_id, received_asset_id)
);
-- A read's scans: by network and kind, newest first (v1/orders, v3 sorts).
CREATE INDEX trade_listing_legs_kind_created ON shop.trade_listing_legs (network_key, type, created_at DESC);
-- One token's listings (v1/nfts) and the drain's NFT-key mapping.
CREATE INDEX trade_listing_legs_token ON shop.trade_listing_legs (network_key, contract_address_sent, token_num);
-- The readers' per-row lookups, as they spell them (`lower(u.network)`): one
-- token's listings (v1/nfts' lateral, the orders' candidate legs) and one
-- item's (the items lateral). The network_key indexes don't serve them.
CREATE INDEX trade_listing_legs_read_token ON shop.trade_listing_legs (lower(network), contract_address_sent, token_id);
CREATE INDEX trade_listing_legs_read_item ON shop.trade_listing_legs (lower(network), contract_address_sent, item_id);
-- The legs the item offers' decision accepts (`market::item_offer`): item
-- orders, and NFT orders not received in ERC-20 MANA (legacy resales are
-- left out, about 97% of the legs). Read by the item offers' mapping of a
-- collection's or a token's open legs, and by their readers' row count:
-- `expires_at` is a key column, so an expired leg is skipped in the index
-- with no heap fetch, and a read's LIMIT bounds the entries it fetches.
-- Built CONCURRENTLY (`schema_migrate::CONCURRENT_INDEXES`).
CREATE INDEX trade_listing_legs_offer_item ON shop.trade_listing_legs
    (lower(network), contract_address_sent, item_id, expires_at) INCLUDE (type, token_num)
    WHERE type = 'public_item_order' OR received_asset_type <> 1;
-- A journaled asset's earlier legs (the drain's and the readers' mapping).
CREATE INDEX trade_listing_legs_sent_asset ON shop.trade_listing_legs (network_key, sent_asset_id);
CREATE INDEX trade_listing_legs_received_asset ON shop.trade_listing_legs (network_key, received_asset_id);

-- What the listing legs owe: every change to a materialized source, written
-- by the triggers below in the writer's own transaction, whichever binary
-- writes, under identities the writer knows itself. `trade` names a trade: a
-- trade's own write journals its network (both sides of a move), a leg's
-- write journals its trade (old and new) on every network. `asset` names a
-- leg's id (old and new), journaled by its detail rows on every network.
-- `nft` names a token key of `shop.nft`. The drain and the readers map
-- assets and keys to trades on their own snapshot, through current parentage
-- and the legs projected earlier. `rebuild` names a whole network (a
-- TRUNCATE, or a statement past 10,000 keys). `network` is lower-case.
-- Consumed only by the drain that recomputes what it removed; while an entry
-- is visible its trade is read live, and a `rebuild` (or more than 10,000
-- entries) reads the network live.
CREATE TABLE shop.trade_listing_dirty (
    id bigserial PRIMARY KEY,
    network text NOT NULL,
    kind text NOT NULL,
    trade_id uuid,
    asset_id uuid,
    contract_address varchar(42),
    token_id numeric(78,0),
    at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT trade_listing_dirty_kind_known CHECK (kind IN ('trade', 'asset', 'nft', 'rebuild')),
    CONSTRAINT trade_listing_dirty_trade CHECK ((kind = 'trade') = (trade_id IS NOT NULL)),
    CONSTRAINT trade_listing_dirty_asset CHECK ((kind = 'asset') = (asset_id IS NOT NULL)),
    CONSTRAINT trade_listing_dirty_nft CHECK ((kind = 'nft') = (contract_address IS NOT NULL AND token_id IS NOT NULL))
);
CREATE INDEX trade_listing_dirty_network ON shop.trade_listing_dirty (network, kind);

-- One row per network the listing legs were built for, by the drain's
-- rebuild: the predicate version and the served chain it built with, when
-- (`built_at`), and the last recorded pass of that drain (`drained_at`; a
-- pass that changes nothing records itself only once it is a minute old). A
-- reader of another version or chain reads the network live; an older drain
-- stands down while a newer version's drain passes, and takes the network
-- over once that drain has gone ten minutes without one (a rollback).
CREATE TABLE shop.trade_listing_state (
    network text PRIMARY KEY,
    predicate_version integer NOT NULL,
    served_chain_id bigint NOT NULL,
    built_at timestamp without time zone NOT NULL,
    drained_at timestamp without time zone NOT NULL
);

-- Every trigger below counts its statement's rows first, up to 10,001: past
-- 10,000 it journals one `rebuild` per network the statement touched and
-- nothing else, so a bulk write (a backfill, a refold, an import) never
-- builds its keys. Trade-derived entries name only the networks a drain
-- consumes (`ethereum`, `matic`); each side of a move is kept on its own.

-- `shop.trades` inserted or deleted (`written`).
CREATE FUNCTION shop.note_trade_listing_trades() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (SELECT count(*) FROM (SELECT 1 FROM written LIMIT 10001) x) > 10000 THEN
        INSERT INTO shop.trade_listing_dirty (network, kind)
        SELECT DISTINCT lower(w.network), 'rebuild' FROM written w
        WHERE lower(w.network) IN ('ethereum', 'matic');
    ELSE
        INSERT INTO shop.trade_listing_dirty (network, kind, trade_id)
        SELECT DISTINCT lower(w.network), 'trade', w.id FROM written w
        WHERE lower(w.network) IN ('ethereum', 'matic');
    END IF;
    RETURN NULL;
END;
$$;

-- `shop.trades` updated: both sides, so a trade whose id or network moved
-- is journaled where it was and where it is.
CREATE FUNCTION shop.note_trade_listing_trades_moved() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (SELECT count(*) FROM (SELECT 1 FROM new_rows LIMIT 10001) x) > 10000 THEN
        INSERT INTO shop.trade_listing_dirty (network, kind)
        SELECT DISTINCT k.network, 'rebuild' FROM (
            SELECT lower(o.network) AS network FROM old_rows o UNION SELECT lower(n.network) FROM new_rows n
        ) k WHERE k.network IN ('ethereum', 'matic');
    ELSE
        INSERT INTO shop.trade_listing_dirty (network, kind, trade_id)
        SELECT DISTINCT k.network, 'trade', k.id FROM (
            SELECT lower(o.network) AS network, o.id FROM old_rows o
            UNION SELECT lower(n.network), n.id FROM new_rows n
        ) k WHERE k.network IN ('ethereum', 'matic');
    END IF;
    RETURN NULL;
END;
$$;

-- `shop.trade_assets` inserted or deleted: the leg's trade, on every network.
-- The leg knows its trade, not the trade's network (a concurrent move may be
-- changing it), so each network's drain recomputes the trade.
CREATE FUNCTION shop.note_trade_listing_assets() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (SELECT count(*) FROM (SELECT 1 FROM written LIMIT 10001) x) > 10000 THEN
        INSERT INTO shop.trade_listing_dirty (network, kind) VALUES ('ethereum', 'rebuild'), ('matic', 'rebuild');
    ELSE
        INSERT INTO shop.trade_listing_dirty (network, kind, trade_id)
        SELECT n.network, 'trade', w.trade_id FROM (SELECT DISTINCT w.trade_id FROM written w) w
        CROSS JOIN (VALUES ('ethereum'), ('matic')) AS n(network);
    END IF;
    RETURN NULL;
END;
$$;

-- `shop.trade_assets` updated: the old and the new trade of each leg, on
-- every network.
CREATE FUNCTION shop.note_trade_listing_assets_moved() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (SELECT count(*) FROM (SELECT 1 FROM new_rows LIMIT 10001) x) > 10000 THEN
        INSERT INTO shop.trade_listing_dirty (network, kind) VALUES ('ethereum', 'rebuild'), ('matic', 'rebuild');
    ELSE
        INSERT INTO shop.trade_listing_dirty (network, kind, trade_id)
        SELECT n.network, 'trade', w.trade_id
        FROM (SELECT o.trade_id FROM old_rows o UNION SELECT n.trade_id FROM new_rows n) w
        CROSS JOIN (VALUES ('ethereum'), ('matic')) AS n(network);
    END IF;
    RETURN NULL;
END;
$$;

-- An asset's detail row (`trade_assets_erc721`, `_erc20`, `_item`) inserted
-- or deleted: its leg's id, on every network. The detail row knows its leg,
-- not the leg's trade or network; the drain and the readers resolve it.
CREATE FUNCTION shop.note_trade_listing_asset_details() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (SELECT count(*) FROM (SELECT 1 FROM written LIMIT 10001) x) > 10000 THEN
        INSERT INTO shop.trade_listing_dirty (network, kind) VALUES ('ethereum', 'rebuild'), ('matic', 'rebuild');
    ELSE
        INSERT INTO shop.trade_listing_dirty (network, kind, asset_id)
        SELECT n.network, 'asset', w.asset_id FROM (SELECT DISTINCT w.asset_id FROM written w) w
        CROSS JOIN (VALUES ('ethereum'), ('matic')) AS n(network);
    END IF;
    RETURN NULL;
END;
$$;

-- An asset's detail row updated: its old and its new leg, on every network.
CREATE FUNCTION shop.note_trade_listing_asset_details_moved() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    -- The listing already reads the contract from the parent asset. Filling
    -- its copy on the item detail leaves the projected leg unchanged.
    IF TG_TABLE_NAME = 'trade_assets_item' THEN
        IF NOT EXISTS (SELECT FROM old_rows o FULL JOIN new_rows n USING (asset_id)
                       WHERE o.item_id IS DISTINCT FROM n.item_id) THEN
            RETURN NULL;
        END IF;
    END IF;
    IF (SELECT count(*) FROM (SELECT 1 FROM new_rows LIMIT 10001) x) > 10000 THEN
        INSERT INTO shop.trade_listing_dirty (network, kind) VALUES ('ethereum', 'rebuild'), ('matic', 'rebuild');
    ELSE
        INSERT INTO shop.trade_listing_dirty (network, kind, asset_id)
        SELECT n.network, 'asset', w.asset_id
        FROM (SELECT o.asset_id FROM old_rows o UNION SELECT n.asset_id FROM new_rows n) w
        CROSS JOIN (VALUES ('ethereum'), ('matic')) AS n(network);
    END IF;
    RETURN NULL;
END;
$$;

-- `shop.nft` inserted or deleted: the token keys.
CREATE FUNCTION shop.note_trade_listing_tokens() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (SELECT count(*) FROM (SELECT 1 FROM written LIMIT 10001) x) > 10000 THEN
        INSERT INTO shop.trade_listing_dirty (network, kind)
        SELECT DISTINCT w.network, 'rebuild' FROM written w;
    ELSE
        INSERT INTO shop.trade_listing_dirty (network, kind, contract_address, token_id)
        SELECT DISTINCT w.network, 'nft', w.contract_address, w.token_id FROM written w;
    END IF;
    RETURN NULL;
END;
$$;

-- `shop.nft` updated: OLD and NEW compared as sets by key. A key on one side
-- only (a row moved to another key: both keys), and a matched key whose owner
-- or transferred block changed. Other columns journal nothing.
CREATE FUNCTION shop.note_trade_listing_tokens_moved() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (SELECT count(*) FROM (SELECT 1 FROM new_rows LIMIT 10001) x) > 10000 THEN
        INSERT INTO shop.trade_listing_dirty (network, kind)
        SELECT DISTINCT k.network, 'rebuild' FROM (
            SELECT o.network FROM old_rows o UNION SELECT n.network FROM new_rows n
        ) k;
    ELSE
        INSERT INTO shop.trade_listing_dirty (network, kind, contract_address, token_id)
        SELECT DISTINCT COALESCE(n.network, o.network), 'nft',
               COALESCE(n.contract_address, o.contract_address), COALESCE(n.token_id, o.token_id)
        FROM new_rows n FULL JOIN old_rows o
          ON o.network = n.network AND o.contract_address = n.contract_address AND o.token_id = n.token_id
        WHERE n.network IS NULL OR o.network IS NULL
           OR n.owner IS DISTINCT FROM o.owner OR n.transferred_block IS DISTINCT FROM o.transferred_block;
    END IF;
    RETURN NULL;
END;
$$;

-- A TRUNCATE is not MVCC-safe: a read whose snapshot predates it loses the
-- source rows while it still sees the copied legs and none of the markers.
-- So a TRUNCATE of a materialized source is an offline reset only: refused
-- unless the session sets `shop.trade_listing_offline_reset = on` (with the
-- readers stopped). An online reset deletes, which journals.
CREATE FUNCTION shop.refuse_online_truncate() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF current_setting('shop.trade_listing_offline_reset', true) IS DISTINCT FROM 'on' THEN
        RAISE EXCEPTION 'TRUNCATE of %.% is an offline reset: stop the readers and set shop.trade_listing_offline_reset = on, or DELETE', TG_TABLE_SCHEMA, TG_TABLE_NAME;
    END IF;
    RETURN NULL;
END;
$$;

-- A TRUNCATE of a materialized source (the DML triggers do not fire for it):
-- both networks rebuild.
CREATE FUNCTION shop.note_trade_listing_truncate() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO shop.trade_listing_dirty (network, kind) VALUES ('ethereum', 'rebuild'), ('matic', 'rebuild');
    RETURN NULL;
END;
$$;

CREATE TRIGGER trades_listing_insert AFTER INSERT ON shop.trades
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_trades();
CREATE TRIGGER trades_listing_delete AFTER DELETE ON shop.trades
REFERENCING OLD TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_trades();
CREATE TRIGGER trades_listing_update AFTER UPDATE ON shop.trades
REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_trades_moved();
CREATE TRIGGER trades_listing_offline_truncate BEFORE TRUNCATE ON shop.trades
FOR EACH STATEMENT EXECUTE FUNCTION shop.refuse_online_truncate();
CREATE TRIGGER trades_listing_truncate AFTER TRUNCATE ON shop.trades
FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_truncate();

-- The trades mirror's status counts (`GET /v1/trades-mirror`): the rows of
-- `shop.trades` mirrored from the upstream (`mirrored_from` set) and the local
-- ones, as the sums of `shop.trades_count_deltas`. Each statement that changes
-- a count appends one row with its change, in the writer's transaction; a
-- statement that changes neither, such as an upsert that inserts nothing or an
-- update that keeps every row's provenance, appends nothing. No writer updates
-- a shared row, so no writer waits on another or fails to serialize. The
-- `trades-count-fold` job replaces the rows its snapshot sees with one row of
-- their sum, and `catalyst shop recount-trades` replaces them with a count of
-- `shop.trades`; both, and the TRUNCATE branch below, take the
-- `shop.trades_count_deltas` advisory transaction lock first.
-- The function and the triggers precede the seed, so the object pass counts
-- every writer that committed while it waited for `shop.trades`, and every
-- later one appends its own row. The object pass finds the function by schema
-- and name and the triggers by name and table, and never compares their
-- bodies: a change to the function, or to a trigger's events or transition
-- tables, needs a numbered step that replaces it, or it reaches only new
-- databases.
CREATE TABLE shop.trades_count_deltas (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    mirrored bigint NOT NULL,
    local bigint NOT NULL
);

CREATE FUNCTION shop.count_trades() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    mirrored_delta bigint := 0;
    local_delta bigint := 0;
BEGIN
    IF TG_OP = 'TRUNCATE' THEN
        -- An offline reset: no trades, no rows. The lock keeps a fold from
        -- committing a row of the old trades after this DELETE.
        PERFORM pg_advisory_xact_lock(hashtextextended('shop.trades_count_deltas', 0));
        DELETE FROM shop.trades_count_deltas;
        RETURN NULL;
    END IF;
    IF TG_OP IN ('INSERT', 'UPDATE') THEN
        SELECT count(*) FILTER (WHERE mirrored_from IS NOT NULL), count(*) FILTER (WHERE mirrored_from IS NULL)
        INTO mirrored_delta, local_delta FROM written;
    END IF;
    IF TG_OP IN ('DELETE', 'UPDATE') THEN
        SELECT mirrored_delta - count(*) FILTER (WHERE mirrored_from IS NOT NULL),
               local_delta - count(*) FILTER (WHERE mirrored_from IS NULL)
        INTO mirrored_delta, local_delta FROM gone;
    END IF;
    IF mirrored_delta <> 0 OR local_delta <> 0 THEN
        INSERT INTO shop.trades_count_deltas (mirrored, local) VALUES (mirrored_delta, local_delta);
    END IF;
    RETURN NULL;
END;
$$;

CREATE TRIGGER trades_count_insert AFTER INSERT ON shop.trades
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.count_trades();
CREATE TRIGGER trades_count_delete AFTER DELETE ON shop.trades
REFERENCING OLD TABLE AS gone FOR EACH STATEMENT EXECUTE FUNCTION shop.count_trades();
CREATE TRIGGER trades_count_update AFTER UPDATE ON shop.trades
REFERENCING OLD TABLE AS gone NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.count_trades();
CREATE TRIGGER trades_count_truncate AFTER TRUNCATE ON shop.trades
FOR EACH STATEMENT EXECUTE FUNCTION shop.count_trades();

INSERT INTO shop.trades_count_deltas (mirrored, local)
SELECT count(*) FILTER (WHERE mirrored_from IS NOT NULL), count(*) FILTER (WHERE mirrored_from IS NULL)
FROM shop.trades;

CREATE TRIGGER trade_assets_listing_insert AFTER INSERT ON shop.trade_assets
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_assets();
CREATE TRIGGER trade_assets_listing_delete AFTER DELETE ON shop.trade_assets
REFERENCING OLD TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_assets();
CREATE TRIGGER trade_assets_listing_update AFTER UPDATE ON shop.trade_assets
REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_assets_moved();
CREATE TRIGGER trade_assets_listing_offline_truncate BEFORE TRUNCATE ON shop.trade_assets
FOR EACH STATEMENT EXECUTE FUNCTION shop.refuse_online_truncate();
CREATE TRIGGER trade_assets_listing_truncate AFTER TRUNCATE ON shop.trade_assets
FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_truncate();

CREATE TRIGGER trade_assets_erc721_listing_insert AFTER INSERT ON shop.trade_assets_erc721
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_asset_details();
CREATE TRIGGER trade_assets_erc721_listing_delete AFTER DELETE ON shop.trade_assets_erc721
REFERENCING OLD TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_asset_details();
CREATE TRIGGER trade_assets_erc721_listing_update AFTER UPDATE ON shop.trade_assets_erc721
REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_asset_details_moved();
CREATE TRIGGER trade_assets_erc721_listing_offline_truncate BEFORE TRUNCATE ON shop.trade_assets_erc721
FOR EACH STATEMENT EXECUTE FUNCTION shop.refuse_online_truncate();
CREATE TRIGGER trade_assets_erc721_listing_truncate AFTER TRUNCATE ON shop.trade_assets_erc721
FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_truncate();

CREATE TRIGGER trade_assets_erc20_listing_insert AFTER INSERT ON shop.trade_assets_erc20
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_asset_details();
CREATE TRIGGER trade_assets_erc20_listing_delete AFTER DELETE ON shop.trade_assets_erc20
REFERENCING OLD TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_asset_details();
CREATE TRIGGER trade_assets_erc20_listing_update AFTER UPDATE ON shop.trade_assets_erc20
REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_asset_details_moved();
CREATE TRIGGER trade_assets_erc20_listing_offline_truncate BEFORE TRUNCATE ON shop.trade_assets_erc20
FOR EACH STATEMENT EXECUTE FUNCTION shop.refuse_online_truncate();
CREATE TRIGGER trade_assets_erc20_listing_truncate AFTER TRUNCATE ON shop.trade_assets_erc20
FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_truncate();

CREATE TRIGGER trade_assets_item_listing_insert AFTER INSERT ON shop.trade_assets_item
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_asset_details();
CREATE TRIGGER trade_assets_item_listing_delete AFTER DELETE ON shop.trade_assets_item
REFERENCING OLD TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_asset_details();
CREATE TRIGGER trade_assets_item_listing_update AFTER UPDATE ON shop.trade_assets_item
REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_asset_details_moved();
CREATE TRIGGER trade_assets_item_listing_offline_truncate BEFORE TRUNCATE ON shop.trade_assets_item
FOR EACH STATEMENT EXECUTE FUNCTION shop.refuse_online_truncate();
CREATE TRIGGER trade_assets_item_listing_truncate AFTER TRUNCATE ON shop.trade_assets_item
FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_truncate();

CREATE TRIGGER nft_listing_insert AFTER INSERT ON shop.nft
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_tokens();
CREATE TRIGGER nft_listing_delete AFTER DELETE ON shop.nft
REFERENCING OLD TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_tokens();
CREATE TRIGGER nft_listing_update AFTER UPDATE ON shop.nft
REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_tokens_moved();
CREATE TRIGGER nft_listing_offline_truncate BEFORE TRUNCATE ON shop.nft
FOR EACH STATEMENT EXECUTE FUNCTION shop.refuse_online_truncate();
CREATE TRIGGER nft_listing_truncate AFTER TRUNCATE ON shop.nft
FOR EACH STATEMENT EXECUTE FUNCTION shop.note_trade_listing_truncate();

-- The LAND on-sale offers (`market::land_listing`): every offer today's
-- on-sale predicate could admit for an owned LAND or Estate token, decided
-- without the clock or a trade publication. `legacy`: the token's open
-- `nft_order` sold by its owner, one per token. `v3`: one row per candidate
-- (trade, sent leg, received leg) of an open NFT trade its owner signed.
-- The reader applies the clock (expiry, `effective_since`, the trades
-- floor), the trade-events publication (`verdict_block`, `chain_id`) and
-- the LAND fold's freshness, then takes each token's winner as the live
-- read does. Published by the refresh, with its state: `generation` is the
-- publication that wrote the row as it stands (a row the refresh stages
-- unchanged keeps its row and its generation). `map_mana` (v3, version 2):
-- the explorer map prices the offer, received as an ERC-20 of the served
-- Ethereum chain's MANA token; part of the row, so a change to it is a new
-- generation.
CREATE SEQUENCE shop.land_listing_generation AS bigint;
CREATE TABLE shop.land_listing (
    kind text NOT NULL,
    token_address varchar(42) NOT NULL,
    token_id numeric(78,0) NOT NULL,
    category text NOT NULL,
    estate_size integer,
    owner varchar(42) NOT NULL,
    order_id text,
    marketplace_address varchar(42),
    legacy_price numeric(78,0),
    legacy_expires_at bigint,
    legacy_created_at bigint,
    legacy_updated_at bigint,
    trade_id uuid,
    sent_asset_id uuid,
    received_asset_id uuid,
    chain_id bigint,
    created_at timestamp(3) without time zone,
    expires_at timestamp(3) without time zone,
    effective_since timestamp(3) without time zone,
    mirrored_from text,
    mirrored_at timestamp without time zone,
    amount numeric(78,0),
    beneficiary varchar(42),
    verdict_block bigint,
    generation bigint NOT NULL,
    map_mana boolean,
    -- The token's geography as the live read takes it from
    -- `shop.land_proximity`: a parcel's own cell (-1 and false without one);
    -- an estate's least non-negative distance over its parcels (-1 when none
    -- has one) and whether any of them touches a road. Every row of a token
    -- holds the same pair.
    distance_to_plaza smallint NOT NULL DEFAULT -1,
    adjacent_to_road boolean NOT NULL DEFAULT false,
    -- The token's mint time as the live read takes it for `newest`: its first
    -- `transfer`'s `block_time` in `land_authz.authz_event` (by block and log
    -- index), 0 without one. Every row of a token holds the same value.
    minted_at bigint NOT NULL DEFAULT 0,
    CONSTRAINT land_listing_kind_known CHECK (kind IN ('legacy', 'v3')),
    CONSTRAINT land_listing_category_known CHECK (category IN ('parcel', 'estate')),
    CONSTRAINT land_listing_legacy_columns CHECK ((kind = 'legacy') = (order_id IS NOT NULL AND legacy_expires_at IS NOT NULL)),
    CONSTRAINT land_listing_v3_columns CHECK ((kind = 'v3') = (trade_id IS NOT NULL AND sent_asset_id IS NOT NULL
        AND received_asset_id IS NOT NULL AND verdict_block IS NOT NULL AND expires_at IS NOT NULL))
);
CREATE UNIQUE INDEX land_listing_legacy_key ON shop.land_listing (token_address, token_id) WHERE kind = 'legacy';
CREATE UNIQUE INDEX land_listing_v3_key ON shop.land_listing (trade_id, sent_asset_id, received_asset_id) WHERE kind = 'v3';
-- The journal's mapping of a sent or received leg to the offer it fed.
CREATE INDEX land_listing_sent_asset ON shop.land_listing (sent_asset_id) WHERE kind = 'v3';
CREATE INDEX land_listing_received_asset ON shop.land_listing (received_asset_id) WHERE kind = 'v3';
-- A consumer's rows written since the generation it last read.
CREATE INDEX land_listing_generation_idx ON shop.land_listing (generation);
-- The explorer map's offers (`land_listing::map_offers_sql`) and the next
-- transitions its marks seek (`land_listing::map_marks_sql`), one seek each.
CREATE INDEX land_listing_map_expires_idx ON shop.land_listing (expires_at) WHERE kind = 'v3' AND map_mana;
CREATE INDEX land_listing_map_effective_idx ON shop.land_listing (effective_since) WHERE kind = 'v3' AND map_mana;
CREATE INDEX land_listing_map_mirrored_idx ON shop.land_listing (mirrored_at)
    WHERE kind = 'v3' AND map_mana AND mirrored_from IS NOT NULL;
CREATE INDEX land_listing_map_verdict_idx ON shop.land_listing (verdict_block) WHERE kind = 'v3' AND map_mana;

-- Each token that lost an offer row (removed or rewritten), with the latest
-- generation that did. With `shop.land_listing.generation`, every token
-- whose offers changed since a generation. One row per token ever listed.
CREATE TABLE shop.land_listing_removed (
    token_address varchar(42) NOT NULL,
    token_id numeric(78,0) NOT NULL,
    generation bigint NOT NULL,
    PRIMARY KEY (token_address, token_id)
);
CREATE INDEX land_listing_removed_generation_idx ON shop.land_listing_removed (generation);

-- The one state row of `shop.land_listing`, written with its rows: the
-- refresh's version, the LAND registries and served Ethereum chain it built
-- for, the LAND cursor's `rewrites` and published `folded_block` it read
-- (`land_stamp`), and `cutoff`, at or before which expired offers were left
-- out. A reader whose clock precedes `cutoff` reads live. `generation`: the
-- latest publication that changed a row (from
-- `shop.land_listing_generation`, so it never goes back); `base_generation`:
-- the publication that created this state row. A consumer that read at a
-- generation below `base_generation` reads the whole set again.
-- `refreshed_at`: the last recorded pass of the refresh of this `version`;
-- an idle pass records itself only once it is a minute old. While it is
-- within 10 minutes, an older version's refresh stands down and leaves the
-- journal and this row to it.
CREATE TABLE shop.land_listing_state (
    network text PRIMARY KEY,
    version integer NOT NULL,
    land_registry varchar(42) NOT NULL,
    estate_registry varchar(42) NOT NULL,
    served_chain_id bigint NOT NULL,
    land_rewrites bigint NOT NULL,
    land_stamp bigint NOT NULL,
    cutoff timestamp(3) without time zone NOT NULL,
    built_at timestamp without time zone NOT NULL,
    refreshed_at timestamp without time zone NOT NULL,
    generation bigint NOT NULL,
    base_generation bigint NOT NULL,
    CONSTRAINT land_listing_state_network_known CHECK (network = 'ethereum')
);

-- What `shop.land_listing` owes, written in the writer's own transaction:
-- `trade` and `asset` name identities the listing-legs drain consumed (it
-- copies them unfiltered), or a trade whose Ethereum verdict changed;
-- `order` a statement that touched an Ethereum LAND/Estate legacy order;
-- `rebuild` a legs rebuild, a cancellation, a verdict statement past 10,000
-- rows, or an offline TRUNCATE. Consumed only by the refresh, which decides
-- whether they change the offers. While a relevant entry is visible, the
-- reads it could change read live.
CREATE TABLE shop.land_listing_dirty (
    id bigserial PRIMARY KEY,
    kind text NOT NULL,
    trade_id uuid,
    asset_id uuid,
    at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT land_listing_dirty_kind_known CHECK (kind IN ('trade', 'asset', 'order', 'rebuild')),
    CONSTRAINT land_listing_dirty_trade CHECK ((kind = 'trade') = (trade_id IS NOT NULL)),
    CONSTRAINT land_listing_dirty_asset CHECK ((kind = 'asset') = (asset_id IS NOT NULL))
);

-- `shop.trade_chain_state` written: the trade of each Ethereum row (old or
-- new), or one `rebuild` past 10,000 of them (a refold or a rewind).
CREATE FUNCTION shop.note_land_listing_verdicts() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (SELECT count(*) FROM (SELECT 1 FROM old_rows o WHERE o.network = 'ethereum'
                              UNION ALL SELECT 1 FROM new_rows n WHERE n.network = 'ethereum'
                              LIMIT 10001) x) > 10000 THEN
        INSERT INTO shop.land_listing_dirty (kind) VALUES ('rebuild');
    ELSE
        INSERT INTO shop.land_listing_dirty (kind, trade_id)
        SELECT 'trade', k.trade_id FROM (
            SELECT o.trade_id FROM old_rows o WHERE o.network = 'ethereum'
            UNION SELECT n.trade_id FROM new_rows n WHERE n.network = 'ethereum'
        ) k;
    END IF;
    RETURN NULL;
END;
$$;

-- `shop.trade_chain_state` inserted or deleted: its rows on one side.
CREATE FUNCTION shop.note_land_listing_verdicts_written() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (SELECT count(*) FROM (SELECT 1 FROM written w WHERE w.network = 'ethereum' LIMIT 10001) x) > 10000 THEN
        INSERT INTO shop.land_listing_dirty (kind) VALUES ('rebuild');
    ELSE
        INSERT INTO shop.land_listing_dirty (kind, trade_id)
        SELECT DISTINCT 'trade', w.trade_id FROM written w WHERE w.network = 'ethereum';
    END IF;
    RETURN NULL;
END;
$$;

-- `shop.trade_cancellations` written (admin only, keyed by signature, not
-- trade): any row recomputes the offers whole.
CREATE FUNCTION shop.note_land_listing_cancellations() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM written) THEN
        INSERT INTO shop.land_listing_dirty (kind) VALUES ('rebuild');
    END IF;
    RETURN NULL;
END;
$$;

-- `shop.nft_order` written: one `order` entry when a row on either side is
-- an Ethereum order of a LAND or Estate registry (mainnet and Sepolia), a
-- move out of a registry included.
CREATE FUNCTION shop.note_land_listing_orders() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM old_rows o WHERE o.network = 'ethereum' AND o.contract_address IN (
                   '0xf87e31492faf9a91b02ee0deaad50d51d56d5d4d', '0x959e104e1a4db6317fa58f8295f586e1a978c297',
                   '0x42f4ba48791e2de32f5fbf553441c2672864bb33', '0x369a7fbe718c870c79f99fb423882e8dd8b20486'))
       OR EXISTS (SELECT 1 FROM new_rows n WHERE n.network = 'ethereum' AND n.contract_address IN (
                   '0xf87e31492faf9a91b02ee0deaad50d51d56d5d4d', '0x959e104e1a4db6317fa58f8295f586e1a978c297',
                   '0x42f4ba48791e2de32f5fbf553441c2672864bb33', '0x369a7fbe718c870c79f99fb423882e8dd8b20486')) THEN
        INSERT INTO shop.land_listing_dirty (kind) VALUES ('order');
    END IF;
    RETURN NULL;
END;
$$;

-- `shop.nft_order` inserted or deleted: [`note_land_listing_orders`] on one side.
CREATE FUNCTION shop.note_land_listing_orders_written() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM written w WHERE w.network = 'ethereum' AND w.contract_address IN (
                   '0xf87e31492faf9a91b02ee0deaad50d51d56d5d4d', '0x959e104e1a4db6317fa58f8295f586e1a978c297',
                   '0x42f4ba48791e2de32f5fbf553441c2672864bb33', '0x369a7fbe718c870c79f99fb423882e8dd8b20486')) THEN
        INSERT INTO shop.land_listing_dirty (kind) VALUES ('order');
    END IF;
    RETURN NULL;
END;
$$;

-- An offline TRUNCATE of one of these sources (`refuse_online_truncate`
-- refuses it online): the offers are recomputed.
CREATE FUNCTION shop.note_land_listing_truncate() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO shop.land_listing_dirty (kind) VALUES ('rebuild');
    RETURN NULL;
END;
$$;

CREATE TRIGGER trade_chain_state_land_listing_insert AFTER INSERT ON shop.trade_chain_state
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_land_listing_verdicts_written();
CREATE TRIGGER trade_chain_state_land_listing_delete AFTER DELETE ON shop.trade_chain_state
REFERENCING OLD TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_land_listing_verdicts_written();
CREATE TRIGGER trade_chain_state_land_listing_update AFTER UPDATE ON shop.trade_chain_state
REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows FOR EACH STATEMENT EXECUTE FUNCTION shop.note_land_listing_verdicts();
CREATE TRIGGER trade_chain_state_land_listing_offline_truncate BEFORE TRUNCATE ON shop.trade_chain_state
FOR EACH STATEMENT EXECUTE FUNCTION shop.refuse_online_truncate();
CREATE TRIGGER trade_chain_state_land_listing_truncate AFTER TRUNCATE ON shop.trade_chain_state
FOR EACH STATEMENT EXECUTE FUNCTION shop.note_land_listing_truncate();

CREATE TRIGGER trade_cancellations_land_listing_insert AFTER INSERT ON shop.trade_cancellations
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_land_listing_cancellations();
CREATE TRIGGER trade_cancellations_land_listing_delete AFTER DELETE ON shop.trade_cancellations
REFERENCING OLD TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_land_listing_cancellations();
CREATE TRIGGER trade_cancellations_land_listing_update AFTER UPDATE ON shop.trade_cancellations
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_land_listing_cancellations();
CREATE TRIGGER trade_cancellations_land_listing_offline_truncate BEFORE TRUNCATE ON shop.trade_cancellations
FOR EACH STATEMENT EXECUTE FUNCTION shop.refuse_online_truncate();
CREATE TRIGGER trade_cancellations_land_listing_truncate AFTER TRUNCATE ON shop.trade_cancellations
FOR EACH STATEMENT EXECUTE FUNCTION shop.note_land_listing_truncate();

CREATE TRIGGER nft_order_land_listing_insert AFTER INSERT ON shop.nft_order
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_land_listing_orders_written();
CREATE TRIGGER nft_order_land_listing_delete AFTER DELETE ON shop.nft_order
REFERENCING OLD TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_land_listing_orders_written();
CREATE TRIGGER nft_order_land_listing_update AFTER UPDATE ON shop.nft_order
REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows FOR EACH STATEMENT EXECUTE FUNCTION shop.note_land_listing_orders();
CREATE TRIGGER nft_order_land_listing_offline_truncate BEFORE TRUNCATE ON shop.nft_order
FOR EACH STATEMENT EXECUTE FUNCTION shop.refuse_online_truncate();
CREATE TRIGGER nft_order_land_listing_truncate AFTER TRUNCATE ON shop.nft_order
FOR EACH STATEMENT EXECUTE FUNCTION shop.note_land_listing_truncate();

-- `shop.land_proximity` is static, reseeded only by a rebuild. A write to it
-- still changes the offers' geography without moving the LAND cursor, so
-- every statement notes a rebuild in its own transaction, and a TRUNCATE is
-- an offline reset.
CREATE FUNCTION shop.note_land_listing_proximity() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO shop.land_listing_dirty (kind) VALUES ('rebuild');
    RETURN NULL;
END;
$$;

CREATE TRIGGER land_proximity_land_listing_write AFTER INSERT OR UPDATE OR DELETE ON shop.land_proximity
FOR EACH STATEMENT EXECUTE FUNCTION shop.note_land_listing_proximity();
CREATE TRIGGER land_proximity_land_listing_offline_truncate BEFORE TRUNCATE ON shop.land_proximity
FOR EACH STATEMENT EXECUTE FUNCTION shop.refuse_online_truncate();
CREATE TRIGGER land_proximity_land_listing_truncate AFTER TRUNCATE ON shop.land_proximity
FOR EACH STATEMENT EXECUTE FUNCTION shop.note_land_listing_truncate();

-- The item offers (`market::item_offer`): one row per offer the grouped item
-- reads could serve, decided without the clock, a trade publication, the
-- trades floor, NFT ownership, coupons or the MANA rate, which the reader
-- applies. `trade`: one row per (trade, sent leg, received leg) of an open
-- item order (received in USD-pegged MANA, `native`, or ERC-20 MANA,
-- `legacy`) or of an open NFT order received in USD-pegged MANA, whose item
-- is mirrored, with the trade's columns under the listing legs' names and,
-- for an NFT order, the legs' copy of its token's `shop.nft` row. `store`:
-- one row per item a CollectionStore mints. Every row carries its item key
-- (`network_key`, `contract_address`, `item_id`) and the item's columns the
-- reads filter, sort or return. Legacy MANA resales are not stored: the reads
-- that include them read live. Written only by the refresh, which re-decides
-- the keys its journal names; `generation` is the publication that wrote the
-- row as it stands.
CREATE SEQUENCE shop.item_offer_generation AS bigint;
CREATE TABLE shop.item_offer (
    source text NOT NULL,
    acquisition text NOT NULL,
    network_key text NOT NULL,
    contract_address varchar(42) NOT NULL,
    item_id numeric(78,0) NOT NULL,
    trade_id uuid,
    sent_asset_id uuid,
    received_asset_id uuid,
    network text,
    chain_id integer,
    type text,
    signer varchar(42),
    trade_contract text,
    created_at timestamp(3) without time zone,
    expires_at timestamp(3) without time zone,
    effective_since timestamp(3) without time zone,
    mirrored_from text,
    mirrored_at timestamp without time zone,
    verdict_block bigint,
    contract_address_sent varchar(42),
    received_asset_type integer,
    amount_received numeric(78,0),
    token_id text,
    token_num numeric,
    nft_present boolean,
    nft_owner varchar(42),
    nft_transferred_block bigint,
    name text NOT NULL,
    image text,
    rarity text NOT NULL,
    item_type text NOT NULL,
    category text NOT NULL,
    body_shapes text[] NOT NULL,
    emote_loop boolean,
    emote_has_sound boolean,
    emote_has_geometry boolean,
    emote_outcome_type text,
    creator varchar(42) NOT NULL,
    available numeric(78,0) NOT NULL,
    approved boolean NOT NULL,
    store_minter boolean NOT NULL,
    price numeric(78,0) NOT NULL,
    item_created_at bigint NOT NULL,
    item_chain_id integer NOT NULL,
    generation bigint NOT NULL,
    CONSTRAINT item_offer_source_known CHECK (source IN ('native', 'legacy')),
    CONSTRAINT item_offer_acquisition_known CHECK (acquisition IN ('trade', 'store')),
    CONSTRAINT item_offer_network_known CHECK (network_key IN ('ethereum', 'matic')),
    CONSTRAINT item_offer_trade_columns CHECK ((acquisition = 'trade') = (trade_id IS NOT NULL
        AND sent_asset_id IS NOT NULL AND received_asset_id IS NOT NULL AND type IS NOT NULL
        AND expires_at IS NOT NULL AND verdict_block IS NOT NULL))
) WITH (autovacuum_vacuum_scale_factor = 0, autovacuum_vacuum_threshold = 500,
        autovacuum_vacuum_insert_scale_factor = 0, autovacuum_vacuum_insert_threshold = 500,
        autovacuum_analyze_scale_factor = 0, autovacuum_analyze_threshold = 500);
CREATE UNIQUE INDEX item_offer_trade_key ON shop.item_offer (trade_id, sent_asset_id, received_asset_id)
    WHERE acquisition = 'trade';
CREATE UNIQUE INDEX item_offer_store_key ON shop.item_offer (network_key, contract_address, item_id)
    WHERE acquisition = 'store';
-- A key's offers (the refresh's diff, the mapping of an item or a
-- collection), a trade's and a leg's (the mapping of a trade or an asset),
-- and a token's NFT offers (the mapping of an `nft` entry).
CREATE INDEX item_offer_key ON shop.item_offer (network_key, contract_address, item_id);
CREATE INDEX item_offer_trade ON shop.item_offer (trade_id) WHERE acquisition = 'trade';
CREATE INDEX item_offer_sent_asset ON shop.item_offer (sent_asset_id) WHERE acquisition = 'trade';
CREATE INDEX item_offer_received_asset ON shop.item_offer (received_asset_id) WHERE acquisition = 'trade';
CREATE INDEX item_offer_token ON shop.item_offer (network_key, contract_address_sent, token_num)
    WHERE token_num IS NOT NULL;

-- The one state row of `shop.item_offer`, written with its rows: the
-- refresh's `version`, the SHA-256 of the decision statement it rendered
-- (`decision_sha256`: the deployments, served chains and constants it
-- inlines),
-- the served chains it decided on, and `cutoff`, at or before which an
-- expired trade was left out. A publication never moves `cutoff` back.
-- `generation`: the latest publication that changed a row;
-- `base_generation`: the publication that created this state row.
-- `refreshed_at`: the last recorded pass of the refresh of this `version`
-- (an idle pass records itself only once it is a minute old); while it is
-- within 10 minutes, an older version's refresh stands down.
CREATE TABLE shop.item_offer_state (
    singleton boolean PRIMARY KEY DEFAULT true,
    version integer NOT NULL,
    decision_sha256 text NOT NULL,
    ethereum_chain_id bigint NOT NULL,
    matic_chain_id bigint NOT NULL,
    cutoff timestamp(3) without time zone NOT NULL,
    built_at timestamp without time zone NOT NULL,
    refreshed_at timestamp without time zone NOT NULL,
    generation bigint NOT NULL,
    base_generation bigint NOT NULL,
    CONSTRAINT item_offer_state_singleton CHECK (singleton)
);

-- What `shop.item_offer` owes, written in the writer's own transaction:
-- `trade`, `asset` and `nft` name what a listing-legs drain consumed (both
-- networks' drains copy it, unfiltered), or a trade whose verdict changed;
-- `item` names an item key whose decided columns changed; `collection` a
-- collection whose minters, chain or testnet flag changed; `rebuild` a legs
-- rebuild, a cancellation, a statement past 10,000 rows, or an offline
-- TRUNCATE. `network` is lower-case; a key's entries carry it. Consumed only
-- by the refresh, which maps the entries to item keys and re-decides those.
CREATE TABLE shop.item_offer_dirty (
    id bigserial PRIMARY KEY,
    kind text NOT NULL,
    network text,
    trade_id uuid,
    asset_id uuid,
    contract_address varchar(42),
    token_id numeric(78,0),
    item_id numeric(78,0),
    at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT item_offer_dirty_kind_known CHECK (kind IN ('trade', 'asset', 'nft', 'item', 'collection', 'rebuild')),
    CONSTRAINT item_offer_dirty_trade CHECK ((kind = 'trade') = (trade_id IS NOT NULL)),
    CONSTRAINT item_offer_dirty_asset CHECK ((kind = 'asset') = (asset_id IS NOT NULL)),
    CONSTRAINT item_offer_dirty_nft CHECK ((kind = 'nft') = (token_id IS NOT NULL)),
    CONSTRAINT item_offer_dirty_item CHECK ((kind = 'item') = (item_id IS NOT NULL)),
    CONSTRAINT item_offer_dirty_key CHECK (kind NOT IN ('nft', 'item', 'collection')
        OR (network IS NOT NULL AND contract_address IS NOT NULL))
);

-- Every statement-level trigger below counts its statement's rows first, up
-- to 10,001: past 10,000 it journals one `rebuild` and nothing else.

-- `shop.trade_chain_state` updated: the trade of each row on either side, on
-- every network.
CREATE FUNCTION shop.note_item_offer_verdicts() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (SELECT count(*) FROM (SELECT 1 FROM old_rows UNION ALL SELECT 1 FROM new_rows LIMIT 10001) x) > 10000 THEN
        INSERT INTO shop.item_offer_dirty (kind) VALUES ('rebuild');
    ELSE
        INSERT INTO shop.item_offer_dirty (kind, network, trade_id)
        SELECT 'trade', k.network, k.trade_id FROM (
            SELECT o.network, o.trade_id FROM old_rows o UNION SELECT n.network, n.trade_id FROM new_rows n
        ) k;
    END IF;
    RETURN NULL;
END;
$$;

-- `shop.trade_chain_state` inserted or deleted: its rows on one side.
CREATE FUNCTION shop.note_item_offer_verdicts_written() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (SELECT count(*) FROM (SELECT 1 FROM written LIMIT 10001) x) > 10000 THEN
        INSERT INTO shop.item_offer_dirty (kind) VALUES ('rebuild');
    ELSE
        INSERT INTO shop.item_offer_dirty (kind, network, trade_id)
        SELECT DISTINCT 'trade', w.network, w.trade_id FROM written w;
    END IF;
    RETURN NULL;
END;
$$;

-- `shop.trade_cancellations` written (keyed by signature, not trade): any
-- row re-decides every key.
CREATE FUNCTION shop.note_item_offer_cancellations() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM written) THEN
        INSERT INTO shop.item_offer_dirty (kind) VALUES ('rebuild');
    END IF;
    RETURN NULL;
END;
$$;

-- `shop.items` inserted or deleted: each row's key.
CREATE FUNCTION shop.note_item_offer_items() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (SELECT count(*) FROM (SELECT 1 FROM written LIMIT 10001) x) > 10000 THEN
        INSERT INTO shop.item_offer_dirty (kind) VALUES ('rebuild');
    ELSE
        INSERT INTO shop.item_offer_dirty (kind, network, contract_address, item_id)
        SELECT 'item', w.network, w.contract_address, w.item_id FROM written w;
    END IF;
    RETURN NULL;
END;
$$;

-- `shop.items` updated in a column the offers decide on or store (the
-- trigger's WHEN): OLD's key, and NEW's when the key moved.
CREATE FUNCTION shop.note_item_offer_item_changed() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO shop.item_offer_dirty (kind, network, contract_address, item_id)
    VALUES ('item', OLD.network, OLD.contract_address, OLD.item_id);
    IF ROW(NEW.network, NEW.contract_address, NEW.item_id) IS DISTINCT FROM ROW(OLD.network, OLD.contract_address, OLD.item_id) THEN
        INSERT INTO shop.item_offer_dirty (kind, network, contract_address, item_id)
        VALUES ('item', NEW.network, NEW.contract_address, NEW.item_id);
    END IF;
    RETURN NULL;
END;
$$;

-- `shop.collections` inserted or deleted: each row's (network, contract).
CREATE FUNCTION shop.note_item_offer_collections() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (SELECT count(*) FROM (SELECT 1 FROM written LIMIT 10001) x) > 10000 THEN
        INSERT INTO shop.item_offer_dirty (kind) VALUES ('rebuild');
    ELSE
        INSERT INTO shop.item_offer_dirty (kind, network, contract_address)
        SELECT 'collection', w.network, w.contract_address FROM written w;
    END IF;
    RETURN NULL;
END;
$$;

-- `shop.collections` updated in a column the item orders' checks read (the
-- trigger's WHEN): OLD's (network, contract), and NEW's when it moved.
CREATE FUNCTION shop.note_item_offer_collection_changed() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO shop.item_offer_dirty (kind, network, contract_address)
    VALUES ('collection', OLD.network, OLD.contract_address);
    IF ROW(NEW.network, NEW.contract_address) IS DISTINCT FROM ROW(OLD.network, OLD.contract_address) THEN
        INSERT INTO shop.item_offer_dirty (kind, network, contract_address)
        VALUES ('collection', NEW.network, NEW.contract_address);
    END IF;
    RETURN NULL;
END;
$$;

-- An offline TRUNCATE of one of these sources (`refuse_online_truncate`, or
-- `collections_refuse_truncate`, refuses it online): every key is re-decided.
CREATE FUNCTION shop.note_item_offer_truncate() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO shop.item_offer_dirty (kind) VALUES ('rebuild');
    RETURN NULL;
END;
$$;

CREATE TRIGGER trade_chain_state_item_offer_insert AFTER INSERT ON shop.trade_chain_state
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_item_offer_verdicts_written();
CREATE TRIGGER trade_chain_state_item_offer_delete AFTER DELETE ON shop.trade_chain_state
REFERENCING OLD TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_item_offer_verdicts_written();
CREATE TRIGGER trade_chain_state_item_offer_update AFTER UPDATE ON shop.trade_chain_state
REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows FOR EACH STATEMENT EXECUTE FUNCTION shop.note_item_offer_verdicts();
CREATE TRIGGER trade_chain_state_item_offer_truncate AFTER TRUNCATE ON shop.trade_chain_state
FOR EACH STATEMENT EXECUTE FUNCTION shop.note_item_offer_truncate();

CREATE TRIGGER trade_cancellations_item_offer_insert AFTER INSERT ON shop.trade_cancellations
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_item_offer_cancellations();
CREATE TRIGGER trade_cancellations_item_offer_delete AFTER DELETE ON shop.trade_cancellations
REFERENCING OLD TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_item_offer_cancellations();
CREATE TRIGGER trade_cancellations_item_offer_update AFTER UPDATE ON shop.trade_cancellations
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_item_offer_cancellations();
CREATE TRIGGER trade_cancellations_item_offer_truncate AFTER TRUNCATE ON shop.trade_cancellations
FOR EACH STATEMENT EXECUTE FUNCTION shop.note_item_offer_truncate();

CREATE TRIGGER items_item_offer_insert AFTER INSERT ON shop.items
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_item_offer_items();
CREATE TRIGGER items_item_offer_delete AFTER DELETE ON shop.items
REFERENCING OLD TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_item_offer_items();
-- The columns the decision reads or a row stores, and nothing else: the
-- item mirror rewrites the others (`updated_at`, `mirrored_at`) on every
-- pass, and the collections index on every row of a rebuild or of a
-- collection it folds again from its creation.
CREATE TRIGGER items_item_offer_update AFTER UPDATE ON shop.items FOR EACH ROW
WHEN (ROW(OLD.network, OLD.contract_address, OLD.item_id, OLD.name, OLD.image, OLD.rarity, OLD.item_type,
          OLD.category, OLD.body_shapes, OLD.emote_loop, OLD.emote_has_sound, OLD.emote_has_geometry,
          OLD.emote_outcome_type, OLD.creator, OLD.available, OLD.search_is_collection_approved,
          OLD.search_is_store_minter, OLD.price, OLD.created_at, OLD.chain_id, OLD.testnet_verified)
      IS DISTINCT FROM
      ROW(NEW.network, NEW.contract_address, NEW.item_id, NEW.name, NEW.image, NEW.rarity, NEW.item_type,
          NEW.category, NEW.body_shapes, NEW.emote_loop, NEW.emote_has_sound, NEW.emote_has_geometry,
          NEW.emote_outcome_type, NEW.creator, NEW.available, NEW.search_is_collection_approved,
          NEW.search_is_store_minter, NEW.price, NEW.created_at, NEW.chain_id, NEW.testnet_verified))
EXECUTE FUNCTION shop.note_item_offer_item_changed();
CREATE TRIGGER items_item_offer_offline_truncate BEFORE TRUNCATE ON shop.items
FOR EACH STATEMENT EXECUTE FUNCTION shop.refuse_online_truncate();
CREATE TRIGGER items_item_offer_truncate AFTER TRUNCATE ON shop.items
FOR EACH STATEMENT EXECUTE FUNCTION shop.note_item_offer_truncate();

CREATE TRIGGER collections_item_offer_insert AFTER INSERT ON shop.collections
REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_item_offer_collections();
CREATE TRIGGER collections_item_offer_delete AFTER DELETE ON shop.collections
REFERENCING OLD TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION shop.note_item_offer_collections();
CREATE TRIGGER collections_item_offer_update AFTER UPDATE ON shop.collections FOR EACH ROW
WHEN (ROW(OLD.network, OLD.contract_address, OLD.minters, OLD.chain_id, OLD.testnet_verified)
      IS DISTINCT FROM ROW(NEW.network, NEW.contract_address, NEW.minters, NEW.chain_id, NEW.testnet_verified))
EXECUTE FUNCTION shop.note_item_offer_collection_changed();
CREATE TRIGGER collections_item_offer_truncate AFTER TRUNCATE ON shop.collections
FOR EACH STATEMENT EXECUTE FUNCTION shop.note_item_offer_truncate();

-- Commit-ordered publication marker for this owner's display cache.
CREATE TABLE shop.picks_revision (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    revision bigint NOT NULL DEFAULT 0 CHECK (revision >= 0)
);

CREATE FUNCTION shop.advance_picks_revision() RETURNS trigger AS $$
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
    INSERT INTO shop.picks_revision (singleton, revision) VALUES (true, 1)
    ON CONFLICT (singleton) DO UPDATE SET revision = shop.picks_revision.revision + 1;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER picks_picks_revision_changed
    AFTER INSERT OR UPDATE OR DELETE OR TRUNCATE ON shop.picks
    FOR EACH STATEMENT EXECUTE FUNCTION shop.advance_picks_revision();
CREATE TRIGGER picks_picks_revision_changed_truncate
    AFTER TRUNCATE ON shop.picks
    FOR EACH STATEMENT EXECUTE FUNCTION shop.advance_picks_revision('changed');
CREATE TRIGGER picks_picks_revision_changed_insert
    AFTER INSERT ON shop.picks
    REFERENCING NEW TABLE AS changed_new
    FOR EACH STATEMENT EXECUTE FUNCTION shop.advance_picks_revision('changed');
CREATE TRIGGER picks_picks_revision_changed_update
    AFTER UPDATE ON shop.picks
    REFERENCING OLD TABLE AS changed_old NEW TABLE AS changed_new
    FOR EACH STATEMENT EXECUTE FUNCTION shop.advance_picks_revision('changed');
CREATE TRIGGER picks_picks_revision_changed_delete
    AFTER DELETE ON shop.picks
    REFERENCING OLD TABLE AS changed_old
    FOR EACH STATEMENT EXECUTE FUNCTION shop.advance_picks_revision('changed');

-- Ordered public sale keys. Classification is independent of the current
-- publication height. Readers apply the height and v1 proof on their snapshot.
CREATE TABLE shop.sale_category (
    network text NOT NULL, block_number bigint NOT NULL, log_index integer NOT NULL,
    ordinal integer NOT NULL, public_id text NOT NULL, category text NOT NULL,
    block_time bigint NOT NULL, price numeric(78,0) NOT NULL,
    PRIMARY KEY (network,block_number,log_index,ordinal)
);
CREATE INDEX sale_category_time ON shop.sale_category
    (category,network,block_time DESC,public_id) INCLUDE (block_number,log_index);
CREATE INDEX sale_category_price ON shop.sale_category
    (category,network,price DESC,public_id) INCLUDE (block_number,log_index);
CREATE INDEX sale_category_count ON shop.sale_category(network,category,block_number);
CREATE TABLE shop.sale_category_dirty (
    network text NOT NULL, block_number bigint NOT NULL, log_index integer NOT NULL,
    source_tx xid8 NOT NULL DEFAULT pg_current_xact_id(),
    PRIMARY KEY (network,block_number,log_index,source_tx)
) WITH (vacuum_truncate = false);
-- Empty contract means the initial walk or an explicit source truncate.
-- A completed initial walk leaves its standing row with complete=true.
CREATE TABLE shop.sale_category_scan (
    network text NOT NULL, contract_address text NOT NULL,
    scope text NOT NULL DEFAULT 'contract', asset_id numeric(78,0) NOT NULL DEFAULT -1,
    after_block bigint NOT NULL DEFAULT -1, after_log integer NOT NULL DEFAULT -1,
    complete boolean NOT NULL DEFAULT false,
    item_origin_tx xid8, item_origin_category text,
    -- Unsold item receipts carry the classification stamp for their bucket.
    item_bucket smallint, empty_at_generation bigint,
    PRIMARY KEY (network,contract_address,scope,asset_id)
) WITH (vacuum_truncate = false);
CREATE INDEX sale_asset_category_contract ON shop.sale_asset(network,contract_address,block_number,log_index) WHERE price>0;
CREATE INDEX nft_event_sale_issue ON shop.nft_event(network,contract_address,token_id,block_number DESC,log_index DESC)
    WHERE kind='issue_v1';

-- Unproven scopes and stale absence proofs are separate index ranges. A
-- reader can skip a whole import whose receipts still match their buckets.
CREATE INDEX sale_category_unproven ON shop.sale_category_scan(network,after_block)
    WHERE NOT complete AND empty_at_generation IS NULL;
CREATE INDEX sale_category_proof_bucket ON shop.sale_category_scan(network,item_bucket,empty_at_generation,after_block)
    WHERE NOT complete AND empty_at_generation IS NOT NULL;

-- Bound the amount of proof invalidated by an unrelated sale. A collision
-- only causes an extra comparison with the ledger. An absent bucket has generation 0.
CREATE TABLE shop.sale_category_item_epoch (
    network text NOT NULL, bucket smallint NOT NULL, generation bigint NOT NULL,
    PRIMARY KEY (network,bucket)
) WITH (vacuum_truncate = false);
CREATE FUNCTION shop.sale_category_item_bucket(contract text,id numeric) RETURNS smallint
    LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT (('x' || left(md5(contract || ':' || trim_scale(id)::text),3))::bit(12)::integer)::smallint
$$;

CREATE FUNCTION shop.sale_item_category(item_type text) RETURNS text
    LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT CASE WHEN item_type='emote_v1' THEN 'emote' ELSE 'wearable' END
$$;

-- A numeric-ID-free Ethereum resale uses the last Issue at or before its sale.
-- Both the category worker and the published reads resolve the same proof.
CREATE FUNCTION shop.sale_v1_item_at(p_contract text,p_token numeric,p_block bigint,p_log integer)
RETURNS TABLE (creator text) LANGUAGE sql STABLE PARALLEL SAFE ROWS 1 AS $$
    SELECT i.creator FROM shop.v1_royalty_collection c
    CROSS JOIN LATERAL (
        SELECT e.detail FROM shop.nft_event e
        WHERE e.network='ethereum' AND e.kind='issue_v1'
          AND (e.contract_address,e.token_id)=(p_contract,p_token)
          AND (e.block_number,e.log_index)<=(p_block,p_log)
        ORDER BY e.block_number DESC,e.log_index DESC LIMIT 1
    ) issue
    JOIN shop.v1_royalty_item i ON (i.contract_address,i.urn)=(c.contract_address,c.urn || ':' || issue.detail)
    WHERE c.contract_address=p_contract
$$;

-- Changes are recorded by old and new ledger writers alike, in the source
-- transaction. Every sibling is reclassified if a trade gains or loses a leg.
CREATE FUNCTION shop.dirty_sale_category() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP <> 'INSERT' THEN
        INSERT INTO shop.sale_category_dirty VALUES (OLD.network,OLD.block_number,OLD.log_index) ON CONFLICT DO NOTHING;
    END IF;
    IF TG_OP <> 'DELETE' THEN
        INSERT INTO shop.sale_category_dirty VALUES (NEW.network,NEW.block_number,NEW.log_index) ON CONFLICT DO NOTHING;
    END IF;
    RETURN NULL;
END $$;
CREATE TRIGGER sale_asset_category_change AFTER INSERT OR DELETE OR UPDATE OF
    network,block_number,log_index,ordinal,public_id,kind,contract_address,token_id,item_id,price,currency ON shop.sale_asset
    FOR EACH ROW EXECUTE FUNCTION shop.dirty_sale_category();
CREATE TRIGGER sale_execution_category_change AFTER UPDATE OF
    network,block_number,log_index,kind,block_time ON shop.sale_execution FOR EACH ROW EXECUTE FUNCTION shop.dirty_sale_category();

CREATE FUNCTION shop.rescan_sale_categories(p_network text,p_contract text,p_scope text,p_id numeric,
    p_after_block bigint DEFAULT -1,p_after_log integer DEFAULT -1) RETURNS void LANGUAGE sql AS $$
    INSERT INTO shop.sale_category_scan AS s(network,contract_address,scope,asset_id,after_block,after_log)
    VALUES (p_network,p_contract,p_scope,p_id,p_after_block,p_after_log)
    ON CONFLICT (network,contract_address,scope,asset_id) DO UPDATE
    SET after_block=excluded.after_block,after_log=excluded.after_log,complete=false
    WHERE s.complete OR (s.after_block,s.after_log)>(excluded.after_block,excluded.after_log)
$$;
-- Only a scan first created by this transaction can be cancelled by it.
-- A worker or reader could have observed a change from any earlier transaction.
CREATE FUNCTION shop.rescan_category_item(net text,contract text,id numeric,before_type text,after_type text)
RETURNS void LANGUAGE plpgsql AS $$
DECLARE
    bucket_id smallint := shop.sale_category_item_bucket(contract,id);
BEGIN
    INSERT INTO shop.sale_category_scan AS s(network,contract_address,scope,asset_id,item_origin_tx,item_origin_category,item_bucket,empty_at_generation)
    VALUES (net,contract,'item',id,pg_current_xact_id(),shop.sale_item_category(before_type),bucket_id,
        (SELECT coalesce(epoch.generation,0) FROM shop.sale_category_scan cursor
         LEFT JOIN shop.sale_category_item_epoch epoch ON epoch.network=cursor.network AND epoch.bucket=bucket_id
         WHERE cursor.network=net AND cursor.contract_address='' AND cursor.complete
           AND NOT EXISTS (SELECT FROM shop.sale_asset a
               WHERE (a.network,a.contract_address,a.item_id)=(net,contract,id) AND a.price>0)))
    ON CONFLICT (network,contract_address,scope,asset_id) DO UPDATE
    SET after_block=-1,after_log=-1,complete=false
    WHERE s.complete OR (s.after_block,s.after_log)>(-1,-1);

    IF NOT FOUND THEN
        DELETE FROM shop.sale_category_scan
        WHERE (network,contract_address,scope,asset_id)=(net,contract,'item',id)
          AND item_origin_tx=pg_current_xact_id()
          AND item_origin_category IS NOT DISTINCT FROM shop.sale_item_category(after_type);
    END IF;
END $$;
CREATE FUNCTION shop.sale_category_metadata_change() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP<>'INSERT' THEN
        IF TG_TABLE_NAME='items' THEN
            IF OLD.chain_id=(CASE OLD.network WHEN 'ethereum' THEN 1 ELSE 137 END) THEN
                PERFORM shop.rescan_category_item(OLD.network,OLD.contract_address,OLD.item_id,OLD.item_type,NULL);
            END IF;
        ELSIF TG_TABLE_NAME='nft_event' THEN
            IF OLD.network='ethereum' AND OLD.kind='issue_v1' THEN
                PERFORM shop.rescan_sale_categories('ethereum',OLD.contract_address,'token',OLD.token_id,OLD.block_number,OLD.log_index-1);
            END IF;
        ELSE
            PERFORM shop.rescan_sale_categories('ethereum',OLD.contract_address,'contract',-1);
        END IF;
    END IF;
    IF TG_OP<>'DELETE' THEN
        IF TG_TABLE_NAME='items' THEN
            IF NEW.chain_id=(CASE NEW.network WHEN 'ethereum' THEN 1 ELSE 137 END) THEN
                PERFORM shop.rescan_category_item(NEW.network,NEW.contract_address,NEW.item_id,NULL,NEW.item_type);
            END IF;
        ELSIF TG_TABLE_NAME='nft_event' THEN
            IF NEW.network='ethereum' AND NEW.kind='issue_v1' THEN
                PERFORM shop.rescan_sale_categories('ethereum',NEW.contract_address,'token',NEW.token_id,NEW.block_number,NEW.log_index-1);
            END IF;
        ELSE
            PERFORM shop.rescan_sale_categories('ethereum',NEW.contract_address,'contract',-1);
        END IF;
    END IF;
    RETURN NULL;
END $$;
CREATE TRIGGER item_sale_category_insert AFTER INSERT ON shop.items FOR EACH ROW EXECUTE FUNCTION shop.sale_category_metadata_change();
CREATE TRIGGER item_sale_category_delete AFTER DELETE ON shop.items FOR EACH ROW EXECUTE FUNCTION shop.sale_category_metadata_change();
CREATE TRIGGER item_sale_category_update AFTER UPDATE ON shop.items FOR EACH ROW
    WHEN ((OLD.network,OLD.chain_id,OLD.contract_address,OLD.item_id,OLD.item_type) IS DISTINCT FROM
          (NEW.network,NEW.chain_id,NEW.contract_address,NEW.item_id,NEW.item_type))
    EXECUTE FUNCTION shop.sale_category_metadata_change();
CREATE TRIGGER royalty_collection_sale_category AFTER INSERT OR DELETE ON shop.v1_royalty_collection
    FOR EACH ROW EXECUTE FUNCTION shop.sale_category_metadata_change();
CREATE TRIGGER royalty_collection_sale_category_update AFTER UPDATE ON shop.v1_royalty_collection FOR EACH ROW
    WHEN ((OLD.urn,OLD.contract_address) IS DISTINCT FROM (NEW.urn,NEW.contract_address))
    EXECUTE FUNCTION shop.sale_category_metadata_change();
CREATE TRIGGER royalty_item_sale_category AFTER INSERT OR DELETE ON shop.v1_royalty_item
    FOR EACH ROW EXECUTE FUNCTION shop.sale_category_metadata_change();
CREATE TRIGGER royalty_item_sale_category_update AFTER UPDATE ON shop.v1_royalty_item FOR EACH ROW
    WHEN ((OLD.urn,OLD.contract_address) IS DISTINCT FROM (NEW.urn,NEW.contract_address))
    EXECUTE FUNCTION shop.sale_category_metadata_change();
CREATE TRIGGER issue_sale_category_insert AFTER INSERT ON shop.nft_event FOR EACH ROW
    WHEN (NEW.network='ethereum' AND NEW.kind='issue_v1') EXECUTE FUNCTION shop.sale_category_metadata_change();
CREATE TRIGGER issue_sale_category_delete AFTER DELETE ON shop.nft_event FOR EACH ROW
    WHEN (OLD.network='ethereum' AND OLD.kind='issue_v1') EXECUTE FUNCTION shop.sale_category_metadata_change();
CREATE TRIGGER issue_sale_category_update AFTER UPDATE ON shop.nft_event FOR EACH ROW
    WHEN (((OLD.network='ethereum' AND OLD.kind='issue_v1') OR (NEW.network='ethereum' AND NEW.kind='issue_v1'))
      AND (OLD.network,OLD.kind,OLD.contract_address,OLD.token_id,OLD.block_number,OLD.log_index,OLD.detail) IS DISTINCT FROM
          (NEW.network,NEW.kind,NEW.contract_address,NEW.token_id,NEW.block_number,NEW.log_index,NEW.detail))
    EXECUTE FUNCTION shop.sale_category_metadata_change();

CREATE FUNCTION shop.reset_sale_categories() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    -- Do not rebuild or lock projection rows while the source is exclusively
    -- locked. The worker's full scan also visits keys whose source vanished.
    INSERT INTO shop.sale_category_dirty(network,block_number,log_index)
        VALUES ('ethereum',-1,-1) ON CONFLICT DO NOTHING;
    IF TG_TABLE_NAME IN ('sale_asset','items') THEN
        INSERT INTO shop.sale_category_dirty(network,block_number,log_index)
            VALUES ('matic',-1,-1) ON CONFLICT DO NOTHING;
    END IF;
    RETURN NULL;
END $$;
CREATE TRIGGER sale_asset_category_truncate AFTER TRUNCATE ON shop.sale_asset FOR EACH STATEMENT EXECUTE FUNCTION shop.reset_sale_categories();
CREATE TRIGGER items_category_truncate AFTER TRUNCATE ON shop.items FOR EACH STATEMENT EXECUTE FUNCTION shop.reset_sale_categories();
CREATE TRIGGER nft_event_category_truncate AFTER TRUNCATE ON shop.nft_event FOR EACH STATEMENT EXECUTE FUNCTION shop.reset_sale_categories();
CREATE TRIGGER v1_royalty_collection_category_truncate AFTER TRUNCATE ON shop.v1_royalty_collection FOR EACH STATEMENT EXECUTE FUNCTION shop.reset_sale_categories();
CREATE TRIGGER v1_royalty_item_category_truncate AFTER TRUNCATE ON shop.v1_royalty_item FOR EACH STATEMENT EXECUTE FUNCTION shop.reset_sale_categories();

-- Exact native 30-day creator standings. A network contributes sale revenue
-- and its own catalogue roster. Only the combined row applies the floors.
CREATE TABLE shop.creator_rail_part (
    network text NOT NULL, window_start bigint NOT NULL, creator text COLLATE "C" NOT NULL,
    volume numeric NOT NULL, sales bigint NOT NULL, items bigint NOT NULL, collections bigint NOT NULL,
    PRIMARY KEY (network, window_start, creator)
);
CREATE TABLE shop.creator_rail_standing (
    window_start bigint NOT NULL, creator text COLLATE "C" NOT NULL,
    volume numeric NOT NULL, sales bigint NOT NULL, items bigint NOT NULL, collections bigint NOT NULL,
    PRIMARY KEY (window_start, creator)
);
CREATE INDEX creator_rail_page ON shop.creator_rail_standing
    (window_start, least(volume, 340282366920938463463374607431768211455::numeric) DESC, creator)
    INCLUDE (volume,sales,items,collections) WHERE sales >= 5 AND items >= 10;

-- Keep the exact wide sum through removal as well as insertion. Concurrent
-- contributions to the same creator add to the locked row's latest value.
CREATE FUNCTION shop.apply_creator_rail_part() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP='DELETE' AND OLD.sales=0 AND OLD.items=0 THEN RETURN NULL; END IF;
    INSERT INTO shop.creator_rail_standing AS s(window_start,creator,volume,sales,items,collections)
    VALUES (coalesce(NEW.window_start,OLD.window_start),coalesce(NEW.creator,OLD.creator),
            coalesce(NEW.volume,0)-coalesce(OLD.volume,0),coalesce(NEW.sales,0)-coalesce(OLD.sales,0),
            coalesce(NEW.items,0)-coalesce(OLD.items,0),coalesce(NEW.collections,0)-coalesce(OLD.collections,0))
    ON CONFLICT(window_start,creator) DO UPDATE SET
        volume=s.volume+excluded.volume,sales=s.sales+excluded.sales,
        items=s.items+excluded.items,collections=s.collections+excluded.collections;
    RETURN NULL;
END $$;
CREATE TRIGGER creator_rail_part_delta AFTER INSERT OR UPDATE OR DELETE ON shop.creator_rail_part
    FOR EACH ROW EXECUTE FUNCTION shop.apply_creator_rail_part();

-- A source repair can commit before either publication moves. A small fixed
-- set of transaction witnesses invalidates both standings and fallback memos
-- on that same snapshot. Writers on separate backends usually own different slots.
CREATE TABLE shop.creator_rail_change (
    network text NOT NULL, slot integer NOT NULL, changed xid8 NOT NULL,
    PRIMARY KEY(network,slot)
);
CREATE FUNCTION shop.mark_creator_rail(net text, first_slot integer) RETURNS void LANGUAGE sql AS $$
    INSERT INTO shop.creator_rail_change AS c(network,slot,changed)
    SELECT net,(pg_backend_pid()%32 + first_slot),pg_current_xact_id()
    WHERE NOT EXISTS (SELECT FROM shop.creator_rail_change
        WHERE network=net AND slot=(pg_backend_pid()%32 + first_slot) AND changed=pg_current_xact_id())
    ON CONFLICT(network,slot) DO UPDATE SET changed=excluded.changed;
$$;
-- Slots are disjoint between the sales writer, collections writer and NFT
-- walker. They acquire their own source locks in different orders.
CREATE FUNCTION shop.creator_rail_source_change() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    first_slot integer := TG_ARGV[0]::integer;
    net text;
BEGIN
    IF TG_OP='TRUNCATE' THEN
        PERFORM shop.mark_creator_rail('ethereum',first_slot);
        PERFORM shop.mark_creator_rail('matic',first_slot);
    ELSIF first_slot=96 THEN
        FOR net IN SELECT DISTINCT network FROM changed_rows WHERE kind='issue_v1' ORDER BY network LOOP
            PERFORM shop.mark_creator_rail(net,first_slot);
        END LOOP;
    ELSE
        FOR net IN SELECT DISTINCT network FROM changed_rows ORDER BY network LOOP
            PERFORM shop.mark_creator_rail(net,first_slot);
        END LOOP;
    END IF;
    RETURN NULL;
END $$;
CREATE TRIGGER creator_rail_sale_execution_insert AFTER INSERT ON shop.sale_execution
    REFERENCING NEW TABLE AS changed_rows
    FOR EACH STATEMENT EXECUTE FUNCTION shop.creator_rail_source_change('0');
CREATE TRIGGER creator_rail_sale_execution_delete AFTER DELETE ON shop.sale_execution
    REFERENCING OLD TABLE AS changed_rows
    FOR EACH STATEMENT EXECUTE FUNCTION shop.creator_rail_source_change('0');
CREATE FUNCTION shop.creator_rail_sale_execution_changed() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE net text;
BEGIN
    FOR net IN
        SELECT DISTINCT coalesce(o.network,n.network)
        FROM old_rows o FULL JOIN new_rows n USING (network,block_number,log_index)
        WHERE (o.network,o.block_time,o.kind)
              IS DISTINCT FROM (n.network,n.block_time,n.kind)
        ORDER BY 1
    LOOP
        PERFORM shop.mark_creator_rail(net,0);
    END LOOP;
    RETURN NULL;
END $$;
CREATE TRIGGER creator_rail_sale_execution_update AFTER UPDATE ON shop.sale_execution
    REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows
    FOR EACH STATEMENT EXECUTE FUNCTION shop.creator_rail_sale_execution_changed();
CREATE TRIGGER creator_rail_sale_execution_truncate AFTER TRUNCATE ON shop.sale_execution
    FOR EACH STATEMENT EXECUTE FUNCTION shop.creator_rail_source_change('0');
CREATE TRIGGER creator_rail_sale_asset_insert AFTER INSERT ON shop.sale_asset
    REFERENCING NEW TABLE AS changed_rows
    FOR EACH STATEMENT EXECUTE FUNCTION shop.creator_rail_source_change('0');
CREATE TRIGGER creator_rail_sale_asset_delete AFTER DELETE ON shop.sale_asset
    REFERENCING OLD TABLE AS changed_rows
    FOR EACH STATEMENT EXECUTE FUNCTION shop.creator_rail_source_change('0');
CREATE FUNCTION shop.creator_rail_sale_asset_changed() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE net text;
BEGIN
    FOR net IN
        SELECT DISTINCT coalesce(o.network,n.network)
        FROM old_rows o FULL JOIN new_rows n USING (network,block_number,log_index,ordinal)
        WHERE (o.network,o.contract_address,o.token_id,o.item_id,o.price::text,o.currency)
              IS DISTINCT FROM (n.network,n.contract_address,n.token_id,n.item_id,n.price::text,n.currency)
        ORDER BY 1
    LOOP
        PERFORM shop.mark_creator_rail(net,0);
    END LOOP;
    RETURN NULL;
END $$;
CREATE TRIGGER creator_rail_sale_asset_update AFTER UPDATE ON shop.sale_asset
    REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows
    FOR EACH STATEMENT EXECUTE FUNCTION shop.creator_rail_sale_asset_changed();
CREATE TRIGGER creator_rail_sale_asset_truncate AFTER TRUNCATE ON shop.sale_asset
    FOR EACH STATEMENT EXECUTE FUNCTION shop.creator_rail_source_change('0');
CREATE TRIGGER creator_rail_items_insert AFTER INSERT ON shop.items
    REFERENCING NEW TABLE AS changed_rows
    FOR EACH STATEMENT EXECUTE FUNCTION shop.creator_rail_source_change('32');
CREATE TRIGGER creator_rail_items_delete AFTER DELETE ON shop.items
    REFERENCING OLD TABLE AS changed_rows
    FOR EACH STATEMENT EXECUTE FUNCTION shop.creator_rail_source_change('32');
-- Bulk projection corrections touch many items in one statement. Compare
-- transition rows once and mark only networks with a ranking input change.
CREATE FUNCTION shop.creator_rail_items_changed() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE net text;
BEGIN
    FOR net IN
        SELECT DISTINCT coalesce(n.network,o.network)
        FROM old_rows o FULL JOIN new_rows n USING (network,contract_address,item_id)
        WHERE n.network IS NULL OR o.network IS NULL OR
            (o.chain_id,o.urn,o.creator,o.search_is_collection_approved) IS DISTINCT FROM
            (n.chain_id,n.urn,n.creator,n.search_is_collection_approved)
        ORDER BY 1
    LOOP
        PERFORM shop.mark_creator_rail(net,32);
    END LOOP;
    RETURN NULL;
END $$;
CREATE TRIGGER creator_rail_items_update AFTER UPDATE ON shop.items
    REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows
    FOR EACH STATEMENT EXECUTE FUNCTION shop.creator_rail_items_changed();
CREATE TRIGGER creator_rail_items_truncate AFTER TRUNCATE ON shop.items
    FOR EACH STATEMENT EXECUTE FUNCTION shop.creator_rail_source_change('32');
CREATE TRIGGER creator_rail_collections_insert AFTER INSERT ON shop.collections
    REFERENCING NEW TABLE AS changed_rows
    FOR EACH STATEMENT EXECUTE FUNCTION shop.creator_rail_source_change('64');
CREATE TRIGGER creator_rail_collections_delete AFTER DELETE ON shop.collections
    REFERENCING OLD TABLE AS changed_rows
    FOR EACH STATEMENT EXECUTE FUNCTION shop.creator_rail_source_change('64');
CREATE FUNCTION shop.creator_rail_collections_changed() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE net text;
BEGIN
    FOR net IN
        SELECT DISTINCT coalesce(o.network,n.network)
        FROM old_rows o FULL JOIN new_rows n USING (network,contract_address)
        WHERE (o.network,o.chain_id,o.urn)
              IS DISTINCT FROM (n.network,n.chain_id,n.urn)
        ORDER BY 1
    LOOP
        PERFORM shop.mark_creator_rail(net,64);
    END LOOP;
    RETURN NULL;
END $$;
CREATE TRIGGER creator_rail_collections_update AFTER UPDATE ON shop.collections
    REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows
    FOR EACH STATEMENT EXECUTE FUNCTION shop.creator_rail_collections_changed();
CREATE TRIGGER creator_rail_collections_truncate AFTER TRUNCATE ON shop.collections
    FOR EACH STATEMENT EXECUTE FUNCTION shop.creator_rail_source_change('64');
CREATE TRIGGER creator_rail_nft_event_insert AFTER INSERT ON shop.nft_event
    REFERENCING NEW TABLE AS changed_rows
    FOR EACH STATEMENT EXECUTE FUNCTION shop.creator_rail_source_change('96');
CREATE TRIGGER creator_rail_nft_event_delete AFTER DELETE ON shop.nft_event
    REFERENCING OLD TABLE AS changed_rows
    FOR EACH STATEMENT EXECUTE FUNCTION shop.creator_rail_source_change('96');
CREATE FUNCTION shop.creator_rail_nft_event_changed() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE net text;
BEGIN
    FOR net IN
        SELECT DISTINCT coalesce(o.network,n.network)
        FROM old_rows o FULL JOIN new_rows n USING (network,block_number,log_index)
        WHERE (o.kind='issue_v1' OR n.kind='issue_v1') AND (o.network,o.kind,o.contract_address,o.token_id,o.detail)
              IS DISTINCT FROM (n.network,n.kind,n.contract_address,n.token_id,n.detail)
        ORDER BY 1
    LOOP
        PERFORM shop.mark_creator_rail(net,96);
    END LOOP;
    RETURN NULL;
END $$;
CREATE TRIGGER creator_rail_nft_event_update AFTER UPDATE ON shop.nft_event
    REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows
    FOR EACH STATEMENT EXECUTE FUNCTION shop.creator_rail_nft_event_changed();
CREATE TRIGGER creator_rail_nft_event_truncate AFTER TRUNCATE ON shop.nft_event
    FOR EACH STATEMENT EXECUTE FUNCTION shop.creator_rail_source_change('96');
CREATE TABLE shop.creator_rail_publication (
    network text PRIMARY KEY, catalogue_block bigint, catalogue_generation bigint,
    built_sale_block bigint, sale_block bigint, sale_generation uuid, window_start bigint, changes jsonb, roster_changes jsonb
);
