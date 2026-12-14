-- The default Account on-sale page (an owner's on-sale NFTs, newest first).
--
-- One row per (seller, token, page kind) and one per (seller, token, v3
-- trade, received leg), keyed by the seller's address bytes. The rows hold
-- facts of source rows only: no clock, cursor or global flag. The reader
-- applies those on its own snapshot, walks the seller's rows in page order
-- and stops at the page and at the capped total.
--
-- Row triggers on the sources record what a transaction touched
-- (account_listing_capture). One deferred trigger per transaction expands
-- that into identities (collection < token < sig < item), takes them in that
-- global order (account_listing_fence), and recomputes the touched rows
-- from current sources and the existing rows.

-- A lowercase address as its 20 bytes, whose order is the text's; any other
-- text as a zero byte, its UTF-8 bytes and zero padding to at least 21 bytes,
-- so it never equals an address and inverts exactly (text holds no NUL).
-- Not STRICT, so that it inlines (NULL in, NULL out through the CASE).
CREATE FUNCTION shop.account_listing_address(a text) RETURNS bytea
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
    SELECT CASE WHEN a ~ '^0x[0-9a-f]{40}$' THEN decode(substr(a, 3), 'hex')
                ELSE '\x00'::bytea || convert_to(a, 'UTF8')
                     || decode(repeat('00', greatest(0, 20 - octet_length(convert_to(a, 'UTF8')))), 'hex') END
$$;

CREATE FUNCTION shop.account_listing_address_text(b bytea) RETURNS text
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
    SELECT CASE WHEN length(b) = 20 THEN '0x' || encode(b, 'hex')
                ELSE convert_from(rtrim(substr(b, 2), '\x00'::bytea), 'UTF8') END
$$;

CREATE FUNCTION shop.account_listing_key(net text, contract text, token numeric) RETURNS text
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
    SELECT net || ':' || contract || ':' || token::text
$$;

-- Build state and the deployment constants the writer reads. Capture is off
-- until the first build starts (account_listing_begin).
CREATE TABLE shop.account_listing_state (
    singleton boolean PRIMARY KEY CHECK (singleton),
    capturing boolean NOT NULL DEFAULT false,
    registrar text,
    land_registry text,
    estate_registry text,
    -- The LAND and Estate registries of both Ethereum chains: a v3 trade
    -- selling from one of them is backed by its LAND right.
    land_backed text[],
    -- The served chain of each network.
    eth_chain bigint,
    matic_chain bigint,
    -- The transaction that turned capture on (account_listing_begin), and
    -- the capture point taken after it committed (account_listing_capture_mark).
    capture_started bigint,
    capture_point bigint,
    build_id bigint NOT NULL DEFAULT 0,
    epoch bigint NOT NULL DEFAULT 0,
    built boolean NOT NULL DEFAULT false,
    serving boolean NOT NULL DEFAULT false,
    -- An operator's rollback: the job does not serve the rows again until an
    -- operator activates an epoch.
    held boolean NOT NULL DEFAULT false,
    -- The shape of the built epoch's token rows: written by the transaction
    -- that finishes a build, and by a reshape's finish once no row of an
    -- older shape remains (account_listing_reshape_finish). A reader of a
    -- newer shape reads live meanwhile.
    rows_version integer,
    CHECK (NOT built OR capturing),
    CHECK (NOT serving OR built)
);
INSERT INTO shop.account_listing_state (singleton) VALUES (true);

-- The watched off-chain marketplaces of the served chains, one bit each.
CREATE TABLE shop.account_listing_venue (
    network text NOT NULL,
    chain_id bigint NOT NULL,
    address text NOT NULL,
    requires_digest boolean NOT NULL,
    bit smallint NOT NULL UNIQUE CHECK (bit > 0 AND (bit & (bit - 1)) = 0),
    PRIMARY KEY (chain_id, address)
);

-- Rows expired at or before `before` may be gone; a reader whose clock is
-- below it reads the exact page instead.
CREATE TABLE shop.account_listing_pruned (
    singleton boolean PRIMARY KEY CHECK (singleton),
    before timestamp(3) NOT NULL
);

-- The bounds of one source transaction's commit phase: capture rows, and
-- collection identities. Past either it marks its networks dirty instead
-- (account_listing_overflow).
CREATE FUNCTION shop.account_listing_max_captures() RETURNS integer LANGUAGE sql IMMUTABLE PARALLEL SAFE AS 'SELECT 4096';
CREATE FUNCTION shop.account_listing_max_collections() RETURNS integer LANGUAGE sql IMMUTABLE PARALLEL SAFE AS 'SELECT 256';

-- Each network's recompute state. A source transaction past the bounds
-- raises `dirty` atomically with its writes, and its rows may be stale while
-- `dirty > clean`: the reader reads the exact page. The recompute job
-- (account_listing_pass_start .. _pass_finish) and a build move `clean` up.
-- `stamp` moves when a build starts its enumeration and `pass` when a pass
-- starts: a REPEATABLE READ commit phase whose snapshot is older fails to
-- serialize (account_listing_commit), and a superseded pass is refused.
CREATE TABLE shop.account_listing_network (
    network text COLLATE "C" PRIMARY KEY CHECK (network IN ('ethereum', 'matic')),
    dirty bigint NOT NULL DEFAULT 0,
    clean bigint NOT NULL DEFAULT 0,
    -- When the network last turned dirty from clean.
    dirty_since timestamptz,
    stamp bigint NOT NULL DEFAULT 0,
    pass bigint NOT NULL DEFAULT 0,
    -- Cumulative overflows, by reason.
    overflow_captures bigint NOT NULL DEFAULT 0,
    overflow_collections bigint NOT NULL DEFAULT 0,
    CHECK (clean <= dirty)
);
INSERT INTO shop.account_listing_network (network) VALUES ('ethereum'), ('matic');

-- The token keys a run still owes: scope `build` for a build, the network's
-- name for a pass, `reshape` for a reshape. Filled once per run (account_listing_enumerate), consumed
-- in key order by its pages.
CREATE TABLE shop.account_listing_todo (
    scope text COLLATE "C" NOT NULL,
    key text COLLATE "C" NOT NULL,
    PRIMARY KEY (scope, key)
);

-- Identities, taken in (rank, key) order: 1 collection, 2 token, 3 sig. A
-- collection is taken shared by a commit that may write a row of one of its
-- tokens, and exclusively by one that changed its catalogue rows.
CREATE TABLE shop.account_listing_fence (
    rank smallint NOT NULL,
    key text NOT NULL,
    gen bigint NOT NULL DEFAULT 1,
    PRIMARY KEY (rank, key)
);
CREATE TYPE shop.account_listing_ident AS (rank smallint, key text, shared boolean);

-- What the open transaction touched: kind in (token, identity, order, trade,
-- asset, sig, item_raw, collection, collection_urn, tighten); `who` names the
-- seller of a (seller, token) row the change can affect.
CREATE TABLE shop.account_listing_capture (
    txid bigint NOT NULL,
    kind text NOT NULL,
    key text NOT NULL,
    who text
);
CREATE INDEX account_listing_capture_tx ON shop.account_listing_capture (txid, kind, key);
CREATE TABLE shop.account_listing_commit_marker (txid bigint PRIMARY KEY);

CREATE TABLE shop.account_listing_token (
    seller bytea NOT NULL,
    network text NOT NULL,
    contract text NOT NULL,
    token_id numeric(78,0) NOT NULL,
    kind text COLLATE "C" NOT NULL CHECK (kind IN ('collection', 'land', 'name')),
    chain_id integer NOT NULL,
    -- The page row's owner is the seller.
    owner_match boolean NOT NULL,
    minted bigint,
    -- A collection row's catalogue key (account_listing_missing).
    item_key text,
    -- The v3 backing proof's facts (the sent asset's NFT row, or its LAND
    -- right on a LAND or Estate registry), set when the seller owns it.
    transferred_block bigint,
    max_transfer_block bigint,
    backing_owner_match boolean NOT NULL,
    -- The seller's open legacy order on the token (its expiry, ms).
    legacy_expires_ms bigint,
    -- The latest expiry of the seller's v3 offers on the token, exact.
    v3_max_expires timestamp(3),
    -- Upper bounds over those offers: raised by writers, lowered only by a
    -- full recompute under the token identity.
    v3_max_effective timestamp(3),
    v3_max_verdict bigint,
    v3_max_excl bigint,
    v3_any_mirrored boolean NOT NULL DEFAULT false,
    v3_venue_mask smallint NOT NULL DEFAULT 0,
    -- The page order's kind (collection < land < name, as COLLATE "C") and
    -- contract (an address's bytes order as its hex).
    kind_code smallint GENERATED ALWAYS AS (CASE kind WHEN 'collection' THEN 0 WHEN 'land' THEN 1 ELSE 2 END) STORED,
    contract_key bytea GENERATED ALWAYS AS (shop.account_listing_address(contract)) STORED,
    -- The price and creation time (seconds, as shop.nft_order's) of the
    -- order `legacy_expires_ms` is the expiry of
    -- (account_listing_token_legacy_order): rows_version 1.
    legacy_price numeric(78,0),
    legacy_created_at bigint,
    PRIMARY KEY (seller, network, contract, token_id, kind)
);
-- The page walk and the total walk: the seller's owned rows in page order,
-- and in any order, each deciding from the index tuple alone.
CREATE INDEX account_listing_token_page ON shop.account_listing_token
    (seller, minted DESC NULLS LAST, contract_key, token_id, chain_id, kind_code)
    INCLUDE (legacy_expires_ms, v3_max_expires, v3_max_effective, v3_max_verdict, v3_max_excl,
             transferred_block, max_transfer_block, v3_any_mirrored, v3_venue_mask, backing_owner_match)
    WHERE owner_match;
CREATE INDEX account_listing_token_total ON shop.account_listing_token (seller)
    INCLUDE (chain_id, kind_code, contract_key, token_id, legacy_expires_ms, v3_max_expires, v3_max_effective,
             v3_max_verdict, v3_max_excl, transferred_block, max_transfer_block, v3_any_mirrored, v3_venue_mask,
             backing_owner_match)
    WHERE owner_match;
-- The page walk while a contract is flagged or a catalogue key is missing.
CREATE INDEX account_listing_token_wide ON shop.account_listing_token
    (seller, minted DESC NULLS LAST, contract_key, token_id, chain_id, kind_code)
    INCLUDE (network, contract, item_key, legacy_expires_ms, v3_max_expires, v3_max_effective, v3_max_verdict,
             v3_max_excl, transferred_block, max_transfer_block, v3_any_mirrored, v3_venue_mask, backing_owner_match)
    WHERE owner_match;
CREATE INDEX account_listing_token_key ON shop.account_listing_token (network, contract, token_id);
CREATE INDEX account_listing_token_item ON shop.account_listing_token (item_key)
    WHERE kind = 'collection' AND item_key IS NOT NULL;

-- One static-live v3 offer leg: a public NFT order of one ERC-721 with a
-- numeric token, an ERC-20 received leg, an open uncancelled verdict on a
-- watched venue.
CREATE TABLE shop.account_listing_offer (
    seller bytea NOT NULL,
    network text NOT NULL,
    contract text NOT NULL,
    token_id numeric(78,0) NOT NULL,
    trade_id uuid NOT NULL,
    recv_id uuid NOT NULL,
    sent_id uuid NOT NULL,
    hashed_signature text NOT NULL,
    digest text,
    chain_id integer NOT NULL,
    -- The trade's marketplace as stored (the order payload's), and its bit.
    marketplace text NOT NULL,
    venue_bit smallint NOT NULL,
    created_at timestamp(3) NOT NULL,
    expires_at timestamp(3) NOT NULL,
    effective_since timestamp(3) NOT NULL,
    verdict_block bigint NOT NULL,
    -- The newest traded or signature_cancelled event by the signer for the
    -- trade's signature or digest on its venue: excluding while above the fold.
    excl_block bigint,
    mirrored_from text,
    mirrored_at timestamp,
    amount numeric(78,0) NOT NULL,
    beneficiary text,
    -- The token row's packed keys, for the probe index.
    contract_key bytea GENERATED ALWAYS AS (shop.account_listing_address(contract)) STORED,
    mirrored boolean GENERATED ALWAYS AS (mirrored_from IS NOT NULL) STORED,
    PRIMARY KEY (seller, network, contract, token_id, trade_id, recv_id)
);
-- The winner order (latest_trade_order_sql): a probe streams in it.
CREATE INDEX account_listing_offer_winner ON shop.account_listing_offer
    (seller, network, contract, token_id, created_at DESC, (trade_id::text), amount, beneficiary)
    INCLUDE (expires_at, effective_since, verdict_block, excl_block, mirrored_from, mirrored_at, chain_id, venue_bit);
-- The reader's probe (does any offer pass the clocks?) and the latest
-- expiry: packed keys, the clauses in the tuple.
CREATE INDEX account_listing_offer_probe ON shop.account_listing_offer (seller, chain_id, contract_key, token_id, expires_at DESC)
    INCLUDE (effective_since, verdict_block, excl_block, venue_bit, mirrored, mirrored_at);
-- A key's offers of every seller: the commit phase's identity and tighten
-- keys, a page's existing offers and the pruner. Without it each key scans the
-- whole primary key, which leads with the seller.
CREATE INDEX account_listing_offer_key ON shop.account_listing_offer (network, contract, token_id);
CREATE INDEX account_listing_offer_trade ON shop.account_listing_offer (trade_id);
CREATE INDEX account_listing_offer_sent ON shop.account_listing_offer (sent_id);
CREATE INDEX account_listing_offer_recv ON shop.account_listing_offer (recv_id);
CREATE INDEX account_listing_offer_sig ON shop.account_listing_offer (hashed_signature);
CREATE INDEX account_listing_offer_digest ON shop.account_listing_offer (digest) WHERE digest IS NOT NULL;
-- The pruner's expired legs.
CREATE INDEX account_listing_offer_expired ON shop.account_listing_offer (expires_at);

-- Catalogue keys the catalogue lacks: every one a collection row references
-- (exact), and at most also absent keys a catalogue writer at REPEATABLE READ
-- or SERIALIZABLE could not prove unreferenced (inert; they turn the narrow
-- reader off until the pruner recomputes them).
CREATE TABLE shop.account_listing_missing (item_key text PRIMARY KEY);


-- Whether source writes are captured. A repeatable-read writer whose
-- snapshot predates the first build start locks the state row, which that
-- start updated, and fails to serialize.
CREATE FUNCTION shop.account_listing_capturing() RETURNS boolean LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    on_ boolean;
BEGIN
    SELECT capturing INTO STRICT on_ FROM shop.account_listing_state WHERE singleton;
    IF NOT on_ AND current_setting('transaction_isolation') IN ('repeatable read', 'serializable') THEN
        SELECT capturing INTO STRICT on_ FROM shop.account_listing_state WHERE singleton FOR SHARE;
    END IF;
    RETURN on_;
END
$$;

-- ---------------------------------------------------------------- derivations

-- The static-live legs of one trade (unified_trades_live_kind_sql's clauses
-- that read no clock, cursor or served chain), with the excluding event block.
CREATE FUNCTION shop.account_listing_trade_offers(p_trade uuid, p_before timestamp)
RETURNS TABLE (seller bytea, network text, contract text, token_id numeric, trade_id uuid, recv_id uuid, sent_id uuid,
               hashed_signature text, digest text, chain_id integer, marketplace text, venue_bit smallint,
               created_at timestamp(3), expires_at timestamp(3), effective_since timestamp(3), verdict_block bigint,
               excl_block bigint, mirrored_from text, mirrored_at timestamp, amount numeric, beneficiary text)
LANGUAGE sql STABLE AS $$
SELECT shop.account_listing_address(t.signer), lower(t.network), sent.contract_address::text, tok.num, t.id, recv.id,
       sent.id, t.hashed_signature, s.digest, t.chain_id, t.contract, v.bit, t.created_at, t.expires_at,
       t.effective_since, s.folded_block,
       (SELECT max(e.block_number) FROM shop.trade_event e
         WHERE e.network = s.network AND e.marketplace_address = v.address
           AND e.hashed_signature IN (t.hashed_signature, s.digest)
           AND ((e.kind = 'traded' AND e.signer = t.signer) OR (e.kind = 'signature_cancelled' AND e.caller = t.signer))),
       t.mirrored_from, t.mirrored_at, recv_erc20.amount, recv.beneficiary::text
FROM shop.trades t
JOIN shop.trade_assets sent ON sent.trade_id = t.id AND sent.direction = 'sent' AND sent.asset_type = 3
JOIN shop.trade_assets_erc721 sent_erc721 ON sent_erc721.asset_id = sent.id
LEFT JOIN shop.trade_assets_item sent_item ON sent_item.asset_id = sent.id
CROSS JOIN LATERAL (SELECT CASE WHEN sent_erc721.token_id ~ '^(0|[1-9][0-9]{0,77})$'
                                THEN sent_erc721.token_id::numeric END AS num) tok
JOIN shop.trade_assets recv ON recv.trade_id = t.id AND recv.direction = 'received' AND recv.asset_type IN (1, 2)
JOIN shop.trade_assets_erc20 recv_erc20 ON recv_erc20.asset_id = recv.id
JOIN shop.trade_chain_state s ON s.trade_id = t.id AND s.network = lower(t.network)
-- A watched venue on the served chain of the trade's network.
JOIN shop.account_listing_venue v ON v.network = lower(t.network) AND v.chain_id = t.chain_id AND v.address = lower(t.contract)
WHERE t.id = p_trade AND t.type = 'public_nft_order'
  AND tok.num IS NOT NULL
  AND (sent_item.asset_id IS NULL OR sent_item.item_id ~ '^(0|[1-9][0-9]{0,77})$')
  AND NOT EXISTS (SELECT FROM shop.trade_assets other
                  WHERE other.trade_id = t.id AND other.direction = 'sent' AND other.id <> sent.id)
  AND NOT EXISTS (SELECT FROM shop.trade_cancellations c WHERE c.target_hashed_signature = t.hashed_signature)
  AND s.status = 'open' AND s.digest_failed_at IS NULL AND s.folded_block >= 0
  AND (NOT v.requires_digest OR s.digest IS NOT NULL)
  AND (p_before IS NULL OR t.expires_at > p_before)
$$;

-- The page identities of one token key now: kind, chain, owner, mint time,
-- catalogue key, and the facts of the v3 backing proof with its owner.
CREATE FUNCTION shop.account_listing_identities(p_net text, p_contract text, p_token numeric, st shop.account_listing_state)
RETURNS TABLE (kind text, chain_id integer, owner text, minted bigint, item_key text,
               transferred_block bigint, max_transfer_block bigint, backing_owner text)
LANGUAGE sql STABLE AS $$
SELECT CASE WHEN n.network = 'ethereum' AND n.contract_address = st.registrar THEN 'name' ELSE 'collection' END,
       CASE n.network WHEN 'ethereum' THEN 1 ELSE 137 END, n.owner::text, n.minted_at,
       CASE WHEN n.network = 'ethereum' AND n.contract_address = st.registrar THEN NULL
            WHEN n.network = 'matic' THEN 'matic:' || n.contract_address || coalesce(':' || n.item_id::text, '')
            ELSE 'ethereum:' || n.contract_address || coalesce(':' || n.wearable_id, '') END,
       CASE WHEN lb.land THEN tr.updated_block ELSE n.transferred_block END,
       CASE WHEN lb.land
            THEN (SELECT max(e.block_number) FROM land_authz.authz_event e
                  WHERE e.token_address = n.contract_address AND e.token_id = n.token_id AND e.kind = 'transfer')
            ELSE (SELECT max(e.block_number) FROM shop.nft_event e
                  WHERE e.network = n.network AND e.contract_address = n.contract_address
                    AND e.token_id = n.token_id AND e.kind = 'transfer') END,
       CASE WHEN lb.land THEN tr.owner ELSE n.owner END::text
FROM shop.nft n
CROSS JOIN LATERAL (SELECT n.network = 'ethereum' AND n.contract_address = ANY (st.land_backed) AS land) lb
LEFT JOIN land_authz.token_right tr ON lb.land AND tr.token_address = n.contract_address AND tr.token_id = n.token_id
WHERE n.network = p_net AND n.contract_address = p_contract AND n.token_id = p_token AND n.owner IS NOT NULL
UNION ALL
SELECT 'land', 1, tr.owner::text,
       coalesce((SELECT e.block_time FROM land_authz.authz_event e
                 WHERE e.token_address = tr.token_address AND e.token_id = tr.token_id AND e.kind = 'transfer'
                 ORDER BY e.block_number, e.log_index LIMIT 1), 0),
       NULL, tr.updated_block,
       (SELECT max(e.block_number) FROM land_authz.authz_event e
        WHERE e.token_address = tr.token_address AND e.token_id = tr.token_id AND e.kind = 'transfer'),
       tr.owner::text
FROM land_authz.token_right tr
WHERE p_net = 'ethereum' AND tr.token_address = p_contract AND tr.token_id = p_token AND tr.owner IS NOT NULL
  AND tr.token_address IN (st.land_registry, st.estate_registry)
$$;

-- A catalogue key's item part: what follows its network and contract (a
-- wearable id may hold colons).
CREATE FUNCTION shop.account_listing_item_part(p_key text) RETURNS text LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
    SELECT substr(p_key, length(split_part(p_key, ':', 1)) + length(split_part(p_key, ':', 2)) + 3)
$$;

-- Whether a catalogue key has no item and collection now (collection_source's
-- inner joins). A key without an item part never joins.
CREATE FUNCTION shop.account_listing_item_absent(p_key text) RETURNS boolean LANGUAGE sql STABLE AS $$
SELECT CASE
  WHEN p_key NOT LIKE '%:%:%' THEN true
  WHEN split_part(p_key, ':', 1) = 'matic' THEN NOT EXISTS (
       SELECT FROM shop.items i JOIN shop.collections c ON c.network = i.network AND c.contract_address = i.contract_address
       WHERE i.network = 'matic' AND i.contract_address = split_part(p_key, ':', 2)
         AND i.item_id::text = split_part(p_key, ':', 3))
  ELSE NOT EXISTS (
       SELECT FROM shop.collections c
       JOIN shop.items i ON i.urn = c.urn || ':' || shop.account_listing_item_part(p_key)
       WHERE c.network = 'ethereum' AND c.contract_address = split_part(p_key, ':', 2)) END
$$;

-- ---------------------------------------------------------------- capture
-- Row triggers record raw keys only; they read no other relation.
--
-- Two transaction-local settings bound what one source transaction captures
-- (a savepoint rollback reverts them with its capture rows; a later
-- transaction on the connection reads them as ''):
--   shop.account_listing_nets  the networks its captures named (1 ethereum,
--                              2 matic; a row of no or another network names
--                              both), plus 8 once it has overflowed;
--   shop.account_listing_n     the capture rows it wrote.
-- Past account_listing_max_captures rows it writes one `overflow` row
-- instead, and its commit phase marks the named networks dirty. Build and
-- pass pages, prune and GC batches are bounded by construction: they set
-- shop.account_listing_bounded and never overflow.

-- The network bits of a source row's network hint.
CREATE FUNCTION shop.account_listing_net_bits(p_net text) RETURNS integer LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
    SELECT CASE p_net WHEN 'ethereum' THEN 1 WHEN 'matic' THEN 2 ELSE 3 END
$$;

-- The hint of a row change: its network, or none when old and new differ.
CREATE FUNCTION shop.account_listing_net_of(p_old text, p_new text) RETURNS text LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
    SELECT CASE WHEN p_old IS NULL THEN p_new WHEN p_new IS NULL OR p_new = p_old THEN p_old END
$$;

CREATE FUNCTION shop.account_listing_nets() RETURNS integer LANGUAGE sql STABLE AS $$
    SELECT coalesce(nullif(current_setting('shop.account_listing_nets', true), ''), '0')::integer
$$;

-- Whether this transaction has overflowed with the hint's networks already
-- named: a trigger then returns before computing a key.
CREATE FUNCTION shop.account_listing_overflowed(p_net text) RETURNS boolean LANGUAGE sql STABLE AS $$
    SELECT shop.account_listing_nets() & (8 | shop.account_listing_net_bits(p_net)) = 8 | shop.account_listing_net_bits(p_net)
$$;

CREATE FUNCTION shop.account_listing_capture_keys(kinds text[], keys text[], whos text[] DEFAULT NULL,
                                                  p_net text DEFAULT NULL)
RETURNS void LANGUAGE plpgsql AS $$
DECLARE
    nets integer;
    n integer;
BEGIN
    IF coalesce(cardinality(kinds), 0) = 0 OR shop.account_listing_overflowed(p_net)
       OR NOT shop.account_listing_capturing() THEN
        RETURN;
    END IF;
    nets := shop.account_listing_nets();
    PERFORM set_config('shop.account_listing_nets', (nets | shop.account_listing_net_bits(p_net))::text, true);
    IF nets & 8 <> 0 THEN
        -- Overflowed, and this names a new network: the overflow runs again
        -- at commit, for every network named by then.
        INSERT INTO shop.account_listing_capture (txid, kind, key) VALUES (txid_current(), 'overflow', '');
        INSERT INTO shop.account_listing_commit_marker VALUES (txid_current()) ON CONFLICT DO NOTHING;
        RETURN;
    END IF;
    IF current_setting('shop.account_listing_bounded', true) IS DISTINCT FROM 'on' THEN
        n := coalesce(nullif(current_setting('shop.account_listing_n', true), ''), '0')::integer + cardinality(kinds);
        IF n > shop.account_listing_max_captures() THEN
            PERFORM set_config('shop.account_listing_nets', (shop.account_listing_nets() | 8)::text, true);
            INSERT INTO shop.account_listing_capture (txid, kind, key) VALUES (txid_current(), 'overflow', '');
            INSERT INTO shop.account_listing_commit_marker VALUES (txid_current()) ON CONFLICT DO NOTHING;
            RETURN;
        END IF;
        PERFORM set_config('shop.account_listing_n', n::text, true);
    END IF;
    INSERT INTO shop.account_listing_capture (txid, kind, key, who)
    SELECT txid_current(), k, v, w
    FROM unnest(kinds, keys, coalesce(whos, array_fill(NULL::text, ARRAY[cardinality(kinds)]))) AS x(k, v, w)
    WHERE v IS NOT NULL;
    INSERT INTO shop.account_listing_commit_marker VALUES (txid_current()) ON CONFLICT DO NOTHING;
END
$$;

CREATE FUNCTION shop.account_listing_capture_nft() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    net text := shop.account_listing_net_of(OLD.network, NEW.network);
    old_key text;
    new_key text;
    kinds text[] := '{}';
    keys text[] := '{}';
    whos text[] := '{}';
BEGIN
    IF shop.account_listing_overflowed(net) THEN RETURN NULL; END IF;
    IF TG_OP <> 'INSERT' THEN old_key := shop.account_listing_key(OLD.network, OLD.contract_address, OLD.token_id); END IF;
    IF TG_OP <> 'DELETE' THEN new_key := shop.account_listing_key(NEW.network, NEW.contract_address, NEW.token_id); END IF;
    IF old_key IS NOT NULL THEN
        kinds := kinds || 'token'::text; keys := keys || old_key; whos := whos || OLD.owner::text;
    END IF;
    IF new_key IS NOT NULL AND (old_key IS DISTINCT FROM new_key OR OLD.owner IS DISTINCT FROM NEW.owner) THEN
        kinds := kinds || 'token'::text; keys := keys || new_key; whos := whos || NEW.owner::text;
    END IF;
    -- A row that appears or disappears changes every offering seller's row.
    IF old_key IS DISTINCT FROM new_key THEN
        IF old_key IS NOT NULL THEN kinds := kinds || 'identity'::text; keys := keys || old_key; whos := whos || NULL::text; END IF;
        IF new_key IS NOT NULL THEN kinds := kinds || 'identity'::text; keys := keys || new_key; whos := whos || NULL::text; END IF;
    END IF;
    PERFORM shop.account_listing_capture_keys(kinds, keys, whos, net);
    RETURN NULL;
END
$$;

CREATE FUNCTION shop.account_listing_capture_nft_event() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP IN ('UPDATE', 'DELETE') AND OLD.kind = 'transfer' AND NOT shop.account_listing_overflowed(OLD.network) THEN
        PERFORM shop.account_listing_capture_keys(ARRAY['token'],
            ARRAY[shop.account_listing_key(OLD.network, OLD.contract_address, OLD.token_id)], NULL, OLD.network);
    END IF;
    IF TG_OP IN ('UPDATE', 'INSERT') AND NEW.kind = 'transfer' AND NOT shop.account_listing_overflowed(NEW.network) THEN
        PERFORM shop.account_listing_capture_keys(ARRAY['token'],
            ARRAY[shop.account_listing_key(NEW.network, NEW.contract_address, NEW.token_id)], NULL, NEW.network);
    END IF;
    RETURN NULL;
END
$$;

CREATE FUNCTION shop.account_listing_capture_order() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    net text := shop.account_listing_net_of(OLD.network, NEW.network);
    old_key text;
    new_key text;
    kinds text[] := '{}';
    keys text[] := '{}';
    whos text[] := '{}';
BEGIN
    IF shop.account_listing_overflowed(net) THEN RETURN NULL; END IF;
    IF TG_OP <> 'INSERT' THEN old_key := shop.account_listing_key(OLD.network, OLD.contract_address, OLD.token_id); END IF;
    IF TG_OP <> 'DELETE' THEN new_key := shop.account_listing_key(NEW.network, NEW.contract_address, NEW.token_id); END IF;
    IF old_key IS NOT NULL THEN
        kinds := kinds || ARRAY['token', 'order']; keys := keys || ARRAY[old_key, old_key]; whos := whos || ARRAY[OLD.seller::text, NULL];
    END IF;
    IF new_key IS NOT NULL AND (old_key IS DISTINCT FROM new_key OR OLD.seller IS DISTINCT FROM NEW.seller) THEN
        kinds := kinds || ARRAY['token', 'order']; keys := keys || ARRAY[new_key, new_key]; whos := whos || ARRAY[NEW.seller::text, NULL];
    END IF;
    PERFORM shop.account_listing_capture_keys(kinds, keys, whos, net);
    RETURN NULL;
END
$$;

CREATE FUNCTION shop.account_listing_capture_trade() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP IN ('UPDATE', 'DELETE') AND NOT shop.account_listing_overflowed(lower(OLD.network)) THEN
        PERFORM shop.account_listing_capture_keys(ARRAY['trade', 'sig'], ARRAY[OLD.id::text, OLD.hashed_signature],
            NULL, lower(OLD.network));
    END IF;
    IF TG_OP IN ('UPDATE', 'INSERT') AND NOT shop.account_listing_overflowed(lower(NEW.network)) THEN
        PERFORM shop.account_listing_capture_keys(ARRAY['trade', 'sig'], ARRAY[NEW.id::text, NEW.hashed_signature],
            NULL, lower(NEW.network));
    END IF;
    RETURN NULL;
END
$$;

CREATE FUNCTION shop.account_listing_capture_asset() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    -- No network on the row: it names both.
    IF shop.account_listing_overflowed(NULL) THEN RETURN NULL; END IF;
    IF TG_OP IN ('UPDATE', 'DELETE') THEN
        PERFORM shop.account_listing_capture_keys(ARRAY['trade', 'asset'], ARRAY[OLD.trade_id::text, OLD.id::text]);
    END IF;
    IF TG_OP IN ('UPDATE', 'INSERT') THEN
        PERFORM shop.account_listing_capture_keys(ARRAY['trade', 'asset'], ARRAY[NEW.trade_id::text, NEW.id::text]);
    END IF;
    RETURN NULL;
END
$$;

CREATE FUNCTION shop.account_listing_capture_asset_detail() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF shop.account_listing_overflowed(NULL) THEN RETURN NULL; END IF;
    IF TG_OP IN ('UPDATE', 'DELETE') THEN
        PERFORM shop.account_listing_capture_keys(ARRAY['asset'], ARRAY[OLD.asset_id::text]);
    END IF;
    IF TG_OP IN ('UPDATE', 'INSERT') THEN
        PERFORM shop.account_listing_capture_keys(ARRAY['asset'], ARRAY[NEW.asset_id::text]);
    END IF;
    RETURN NULL;
END
$$;

CREATE FUNCTION shop.account_listing_capture_chain_state() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP IN ('UPDATE', 'DELETE') AND NOT shop.account_listing_overflowed(OLD.network) THEN
        PERFORM shop.account_listing_capture_keys(ARRAY['trade', 'sig'], ARRAY[OLD.trade_id::text, OLD.digest],
            NULL, OLD.network);
    END IF;
    IF TG_OP IN ('UPDATE', 'INSERT') AND NOT shop.account_listing_overflowed(NEW.network) THEN
        PERFORM shop.account_listing_capture_keys(ARRAY['trade', 'sig'], ARRAY[NEW.trade_id::text, NEW.digest],
            NULL, NEW.network);
    END IF;
    RETURN NULL;
END
$$;

CREATE FUNCTION shop.account_listing_capture_cancellation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF shop.account_listing_overflowed(NULL) THEN RETURN NULL; END IF;
    IF TG_OP IN ('UPDATE', 'DELETE') THEN
        PERFORM shop.account_listing_capture_keys(ARRAY['sig'], ARRAY[OLD.target_hashed_signature]);
    END IF;
    IF TG_OP IN ('UPDATE', 'INSERT') THEN
        PERFORM shop.account_listing_capture_keys(ARRAY['sig'], ARRAY[NEW.target_hashed_signature]);
    END IF;
    RETURN NULL;
END
$$;

CREATE FUNCTION shop.account_listing_capture_trade_event() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP IN ('UPDATE', 'DELETE') AND OLD.hashed_signature IS NOT NULL AND NOT shop.account_listing_overflowed(OLD.network) THEN
        PERFORM shop.account_listing_capture_keys(ARRAY['sig'], ARRAY[OLD.hashed_signature], NULL, OLD.network);
    END IF;
    IF TG_OP IN ('UPDATE', 'INSERT') AND NEW.hashed_signature IS NOT NULL AND NOT shop.account_listing_overflowed(NEW.network) THEN
        PERFORM shop.account_listing_capture_keys(ARRAY['sig'], ARRAY[NEW.hashed_signature], NULL, NEW.network);
    END IF;
    RETURN NULL;
END
$$;

CREATE FUNCTION shop.account_listing_capture_token_right() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    old_key text;
    new_key text;
    kinds text[] := '{}';
    keys text[] := '{}';
    whos text[] := '{}';
BEGIN
    -- The rows read only these four columns of token_right
    -- (account_listing_identities): an update that leaves them as they were
    -- changes no row, so it captures nothing, and a backfill of another column
    -- never overflows.
    IF TG_OP = 'UPDATE' THEN
        IF (NEW.token_address, NEW.token_id, NEW.owner, NEW.updated_block)
           IS NOT DISTINCT FROM (OLD.token_address, OLD.token_id, OLD.owner, OLD.updated_block) THEN
            RETURN NULL;
        END IF;
    END IF;
    IF shop.account_listing_overflowed('ethereum') THEN RETURN NULL; END IF;
    IF TG_OP <> 'INSERT' THEN old_key := shop.account_listing_key('ethereum', OLD.token_address, OLD.token_id); END IF;
    IF TG_OP <> 'DELETE' THEN new_key := shop.account_listing_key('ethereum', NEW.token_address, NEW.token_id); END IF;
    IF old_key IS NOT NULL THEN
        kinds := kinds || 'token'::text; keys := keys || old_key; whos := whos || OLD.owner::text;
    END IF;
    IF new_key IS NOT NULL AND (old_key IS DISTINCT FROM new_key OR OLD.owner IS DISTINCT FROM NEW.owner) THEN
        kinds := kinds || 'token'::text; keys := keys || new_key; whos := whos || NEW.owner::text;
    END IF;
    IF old_key IS DISTINCT FROM new_key THEN
        IF old_key IS NOT NULL THEN kinds := kinds || 'identity'::text; keys := keys || old_key; whos := whos || NULL::text; END IF;
        IF new_key IS NOT NULL THEN kinds := kinds || 'identity'::text; keys := keys || new_key; whos := whos || NULL::text; END IF;
    END IF;
    PERFORM shop.account_listing_capture_keys(kinds, keys, whos, 'ethereum');
    RETURN NULL;
END
$$;

CREATE FUNCTION shop.account_listing_capture_authz_event() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    -- The rows read only these six columns of authz_event
    -- (account_listing_identities), and this function reads no other: an
    -- update that leaves them as they were changes no row, so it captures
    -- nothing, and the transfer-parties repair (from_address, tx_hash) never
    -- overflows. A block-time repair changes block_time, so it captures.
    IF TG_OP = 'UPDATE' THEN
        IF (NEW.token_address, NEW.token_id, NEW.kind, NEW.block_number, NEW.log_index, NEW.block_time)
           IS NOT DISTINCT FROM (OLD.token_address, OLD.token_id, OLD.kind, OLD.block_number, OLD.log_index, OLD.block_time) THEN
            RETURN NULL;
        END IF;
    END IF;
    IF shop.account_listing_overflowed('ethereum') THEN RETURN NULL; END IF;
    IF TG_OP IN ('UPDATE', 'DELETE') AND OLD.kind = 'transfer' AND OLD.token_id IS NOT NULL THEN
        PERFORM shop.account_listing_capture_keys(ARRAY['token'],
            ARRAY[shop.account_listing_key('ethereum', OLD.token_address, OLD.token_id)], NULL, 'ethereum');
    END IF;
    IF TG_OP IN ('UPDATE', 'INSERT') AND NEW.kind = 'transfer' AND NEW.token_id IS NOT NULL THEN
        PERFORM shop.account_listing_capture_keys(ARRAY['token'],
            ARRAY[shop.account_listing_key('ethereum', NEW.token_address, NEW.token_id)], NULL, 'ethereum');
    END IF;
    RETURN NULL;
END
$$;

CREATE FUNCTION shop.account_listing_capture_item() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    -- Display fields cannot change a join.
    IF TG_OP = 'UPDATE' AND (OLD.network, OLD.contract_address, OLD.item_id, OLD.urn)
                            IS NOT DISTINCT FROM (NEW.network, NEW.contract_address, NEW.item_id, NEW.urn) THEN
        RETURN NULL;
    END IF;
    IF TG_OP IN ('UPDATE', 'DELETE') AND NOT shop.account_listing_overflowed(OLD.network) THEN
        PERFORM shop.account_listing_capture_keys(ARRAY['item_raw'],
            ARRAY[OLD.network || '|' || OLD.contract_address || '|' || OLD.item_id::text || '|' || coalesce(OLD.urn, '')],
            NULL, OLD.network);
    END IF;
    IF TG_OP IN ('UPDATE', 'INSERT') AND NOT shop.account_listing_overflowed(NEW.network) THEN
        PERFORM shop.account_listing_capture_keys(ARRAY['item_raw'],
            ARRAY[NEW.network || '|' || NEW.contract_address || '|' || NEW.item_id::text || '|' || coalesce(NEW.urn, '')],
            NULL, NEW.network);
    END IF;
    RETURN NULL;
END
$$;

CREATE FUNCTION shop.account_listing_capture_collection() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE' AND (OLD.network, OLD.contract_address, OLD.urn)
                            IS NOT DISTINCT FROM (NEW.network, NEW.contract_address, NEW.urn) THEN
        RETURN NULL;
    END IF;
    IF TG_OP IN ('UPDATE', 'DELETE') AND NOT shop.account_listing_overflowed(OLD.network) THEN
        PERFORM shop.account_listing_capture_keys(ARRAY['collection', 'collection_urn'],
            ARRAY[OLD.network || ':' || OLD.contract_address,
                  OLD.network || '|' || OLD.contract_address || '|' || coalesce(OLD.urn, '')], NULL, OLD.network);
    END IF;
    IF TG_OP IN ('UPDATE', 'INSERT') AND NOT shop.account_listing_overflowed(NEW.network) THEN
        PERFORM shop.account_listing_capture_keys(ARRAY['collection', 'collection_urn'],
            ARRAY[NEW.network || ':' || NEW.contract_address,
                  NEW.network || '|' || NEW.contract_address || '|' || coalesce(NEW.urn, '')], NULL, NEW.network);
    END IF;
    RETURN NULL;
END
$$;

-- ---------------------------------------------------------------- commit phase

-- The trades a capture set names: by id, by asset (now or as published), by
-- signature or digest (now or as published).
CREATE FUNCTION shop.account_listing_trades(p_txid bigint) RETURNS TABLE (id uuid) LANGUAGE sql STABLE AS $$
WITH cap AS (SELECT kind, key FROM shop.account_listing_capture WHERE txid = p_txid)
SELECT key::uuid FROM cap WHERE kind = 'trade'
UNION SELECT a.trade_id FROM cap JOIN shop.trade_assets a ON cap.kind = 'asset' AND a.id = cap.key::uuid
UNION SELECT o.trade_id FROM cap JOIN shop.account_listing_offer o ON cap.kind = 'asset' AND o.sent_id = cap.key::uuid
UNION SELECT o.trade_id FROM cap JOIN shop.account_listing_offer o ON cap.kind = 'asset' AND o.recv_id = cap.key::uuid
UNION SELECT t.id FROM cap JOIN shop.trades t ON cap.kind = 'sig' AND t.hashed_signature = cap.key
UNION SELECT s.trade_id FROM cap JOIN shop.trade_chain_state s ON cap.kind = 'sig' AND s.digest = cap.key
UNION SELECT o.trade_id FROM cap JOIN shop.account_listing_offer o ON cap.kind = 'sig' AND o.hashed_signature = cap.key
UNION SELECT o.trade_id FROM cap JOIN shop.account_listing_offer o ON cap.kind = 'sig' AND o.digest = cap.key
$$;

-- The identity closure of a capture set, from current sources and the
-- existing rows, with each identity's mode.
CREATE FUNCTION shop.account_listing_closure(p_txid bigint, st shop.account_listing_state)
RETURNS TABLE (rank smallint, key text, shared boolean) LANGUAGE sql STABLE AS $$
WITH cap AS (SELECT kind, key FROM shop.account_listing_capture WHERE txid = p_txid),
trades AS (SELECT id FROM shop.account_listing_trades(p_txid)),
tokens AS (
  SELECT key FROM cap WHERE kind IN ('token', 'tighten', 'identity')
  UNION SELECT shop.account_listing_key(lower(t.network), a.contract_address, e.token_id::numeric)
        FROM trades x JOIN shop.trades t ON t.id = x.id
        JOIN shop.trade_assets a ON a.trade_id = t.id AND a.direction = 'sent'
        JOIN shop.trade_assets_erc721 e ON e.asset_id = a.id
        WHERE e.token_id ~ '^(0|[1-9][0-9]{0,77})$'
  UNION SELECT shop.account_listing_key(o.network, o.contract, o.token_id)
        FROM trades x JOIN shop.account_listing_offer o ON o.trade_id = x.id),
sigs AS (
  SELECT key FROM cap WHERE kind = 'sig'
  UNION SELECT t.hashed_signature FROM trades x JOIN shop.trades t ON t.id = x.id
  UNION SELECT s.digest FROM trades x JOIN shop.trade_chain_state s ON s.trade_id = x.id
  UNION SELECT o.hashed_signature FROM trades x JOIN shop.account_listing_offer o ON o.trade_id = x.id
  UNION SELECT o.digest FROM trades x JOIN shop.account_listing_offer o ON o.trade_id = x.id),
-- Collections whose catalogue join changed: a collection row, or an item of
-- it (a Polygon item by contract, an Ethereum item by every collection whose
-- URN prefixes its URN). Exclusive.
excl AS (
  SELECT key FROM cap WHERE kind = 'collection'
  UNION SELECT 'matic:' || split_part(cap.key, '|', 2)
        FROM cap WHERE cap.kind = 'item_raw' AND split_part(cap.key, '|', 1) = 'matic'
  UNION SELECT 'ethereum:' || c.contract_address
        FROM cap JOIN shop.collections c ON cap.kind = 'item_raw' AND split_part(cap.key, '|', 1) = 'ethereum'
         AND c.network = 'ethereum' AND starts_with(split_part(cap.key, '|', 4), c.urn || ':')),
-- The collection of every token key a row may be written for: a row's
-- catalogue key is under its token's contract. NAME rows have none. Shared.
shared AS (
  SELECT DISTINCT split_part(key, ':', 1) || ':' || split_part(key, ':', 2) AS key FROM tokens
  WHERE (split_part(key, ':', 1), split_part(key, ':', 2)) IS DISTINCT FROM ('ethereum', st.registrar))
SELECT 1::smallint, key, false FROM excl
UNION SELECT 1::smallint, s.key, true FROM shared s WHERE s.key NOT IN (SELECT x.key FROM excl x)
UNION SELECT 2::smallint, key, false FROM tokens
UNION SELECT 3::smallint, key, false FROM sigs WHERE key IS NOT NULL
$$;

-- One run of identities of one mode, in (rank, key) order: exclusive by an
-- upsert, shared by an insert-if-absent and FOR SHARE. Shared holders never
-- wait on each other; an exclusive holder waits for every one of them.
CREATE FUNCTION shop.account_listing_take_run(p shop.account_listing_ident[], p_shared boolean)
RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    IF p_shared THEN
        INSERT INTO shop.account_listing_fence (rank, key)
        SELECT f.rank, f.key FROM unnest(p) f ORDER BY f.rank, f.key ON CONFLICT DO NOTHING;
        PERFORM FROM shop.account_listing_fence x JOIN unnest(p) f ON (x.rank, x.key) = (f.rank, f.key)
        ORDER BY x.rank, x.key FOR SHARE OF x;
    ELSE
        INSERT INTO shop.account_listing_fence (rank, key)
        SELECT f.rank, f.key FROM unnest(p) f ORDER BY f.rank, f.key
        ON CONFLICT (rank, key) DO UPDATE SET gen = shop.account_listing_fence.gen + 1;
    END IF;
END
$$;

-- Take identities in order. Collections first pass the lock manager's queue
-- (transaction advisory locks, in lock-object order), which is fair: a new
-- shared request waits behind a waiting exclusive one, where a row's share
-- lock held by several transactions would admit it at once. The fence rows
-- follow, for the serialization check of older snapshots.
CREATE FUNCTION shop.account_listing_take(p_ids shop.account_listing_ident[]) RETURNS void LANGUAGE plpgsql AS $$
DECLARE
    run shop.account_listing_ident[] := '{}';
    r shop.account_listing_ident;
    mode boolean;
    c record;
BEGIN
    FOR c IN SELECT hashtext(u.key) AS h, bool_and(u.shared) AS shared FROM unnest(p_ids) u
             WHERE u.rank = 1 GROUP BY 1 ORDER BY 1 LOOP
        IF c.shared THEN
            PERFORM pg_advisory_xact_lock_shared(hashtext('shop.account_listing_fence'), c.h);
        ELSE
            PERFORM pg_advisory_xact_lock(hashtext('shop.account_listing_fence'), c.h);
        END IF;
    END LOOP;
    FOR r IN SELECT * FROM unnest(p_ids) u ORDER BY u.rank, u.key LOOP
        IF cardinality(run) > 0 AND r.shared IS DISTINCT FROM mode THEN
            PERFORM shop.account_listing_take_run(run, mode);
            run := '{}';
        END IF;
        mode := r.shared;
        run := run || r;
    END LOOP;
    IF cardinality(run) > 0 THEN PERFORM shop.account_listing_take_run(run, mode); END IF;
END
$$;

-- The row key a refresh works on.
CREATE TYPE shop.account_listing_rowkey AS (seller bytea, network text, contract text, token_id numeric);

-- Recompute the (seller, token) rows of `p_keys` from current sources and
-- offers. A row exists while its seller has an open legacy order (not
-- expired by `p_before`) or an offer on the key. A new row starts with
-- exact bounds; an existing row keeps its own, which only rise here.
CREATE FUNCTION shop.account_listing_refresh(p_keys shop.account_listing_rowkey[], st shop.account_listing_state,
                                             p_before timestamp)
RETURNS void LANGUAGE plpgsql AS $$
DECLARE
    before_ms bigint := (extract(epoch FROM p_before) * 1000)::bigint;
BEGIN
    IF coalesce(cardinality(p_keys), 0) = 0 THEN RETURN; END IF;
    CREATE TEMP TABLE IF NOT EXISTS account_listing_keys (seller bytea, network text, contract text, token_id numeric)
        ON COMMIT DELETE ROWS;
    DELETE FROM pg_temp.account_listing_keys;
    INSERT INTO pg_temp.account_listing_keys SELECT DISTINCT k.seller, k.network, k.contract, k.token_id FROM unnest(p_keys) k;
    -- Without statistics a large set is planned as hash joins over whole tables.
    IF cardinality(p_keys) > 100 THEN ANALYZE pg_temp.account_listing_keys; END IF;
    WITH idn AS (
        SELECT k.seller, k.network, k.contract, k.token_id, i.kind, i.chain_id, i.owner, i.minted, i.item_key,
               i.transferred_block AS tb, i.max_transfer_block AS mb, i.backing_owner
        FROM pg_temp.account_listing_keys k
        CROSS JOIN LATERAL shop.account_listing_identities(k.network, k.contract, k.token_id, st) i),
    live AS (
        SELECT i.*, lo.expires_at AS legacy,
               (SELECT o.expires_at FROM shop.account_listing_offer o
                WHERE (o.seller, o.chain_id, o.contract_key, o.token_id)
                    = (i.seller, CASE i.network WHEN 'ethereum' THEN st.eth_chain ELSE st.matic_chain END,
                       shop.account_listing_address(i.contract), i.token_id)
                ORDER BY o.expires_at DESC LIMIT 1) AS v3_exp
        FROM idn i
        -- A probe per key: joined, it was planned as a hash over every open order.
        LEFT JOIN LATERAL (SELECT o.expires_at FROM shop.nft_order o
             WHERE (o.network, o.contract_address, o.token_id) = (i.network, i.contract, i.token_id)
               AND o.status = 'open' AND shop.account_listing_address(o.seller) = i.seller
               AND (before_ms IS NULL OR o.expires_at > before_ms) OFFSET 0) lo ON true),
    gone AS (
        -- The keys' rows (a probe per key) less those that stay.
        DELETE FROM shop.account_listing_token t WHERE t.ctid IN (
            SELECT x.ctid FROM pg_temp.account_listing_keys k CROSS JOIN LATERAL (
                SELECT r.ctid, r.kind FROM shop.account_listing_token r
                WHERE (r.seller, r.network, r.contract, r.token_id) = (k.seller, k.network, k.contract, k.token_id) OFFSET 0) x
            WHERE (k.seller, k.network, k.contract, k.token_id, x.kind) NOT IN (
                SELECT l.seller, l.network, l.contract, l.token_id, l.kind FROM live l
                WHERE l.legacy IS NOT NULL OR l.v3_exp IS NOT NULL))
        RETURNING 1)
    INSERT INTO shop.account_listing_token AS t (seller, network, contract, token_id, kind, chain_id, owner_match, minted,
        item_key, transferred_block, max_transfer_block, backing_owner_match, legacy_expires_ms, v3_max_expires,
        v3_max_effective, v3_max_verdict, v3_max_excl, v3_any_mirrored, v3_venue_mask)
    SELECT l.seller, l.network, l.contract, l.token_id, l.kind, l.chain_id,
           coalesce(shop.account_listing_address(l.owner) = l.seller, false), l.minted, l.item_key,
           CASE WHEN shop.account_listing_address(l.backing_owner) = l.seller THEN l.tb END,
           CASE WHEN shop.account_listing_address(l.backing_owner) = l.seller THEN l.mb END,
           coalesce(shop.account_listing_address(l.backing_owner) = l.seller, false),
           l.legacy, l.v3_exp, b.eff, b.verdict, b.excl, coalesce(b.mirrored, false), coalesce(b.venues, 0)
    FROM live l
    -- Exact bounds, used only by a new row.
    LEFT JOIN LATERAL (SELECT max(o.effective_since) AS eff, max(o.verdict_block) AS verdict, max(o.excl_block) AS excl,
                              bool_or(o.mirrored_from IS NOT NULL) AS mirrored, bit_or(o.venue_bit)::smallint AS venues
                       FROM shop.account_listing_offer o
                       WHERE (o.seller, o.network, o.contract, o.token_id) = (l.seller, l.network, l.contract, l.token_id)
                         AND NOT EXISTS (SELECT FROM shop.account_listing_token x
                                         WHERE (x.seller, x.network, x.contract, x.token_id, x.kind)
                                             = (l.seller, l.network, l.contract, l.token_id, l.kind))) b ON true
    WHERE l.legacy IS NOT NULL OR l.v3_exp IS NOT NULL
    ON CONFLICT (seller, network, contract, token_id, kind) DO UPDATE SET
        chain_id = EXCLUDED.chain_id, owner_match = EXCLUDED.owner_match, minted = EXCLUDED.minted,
        item_key = EXCLUDED.item_key, transferred_block = EXCLUDED.transferred_block,
        max_transfer_block = EXCLUDED.max_transfer_block, backing_owner_match = EXCLUDED.backing_owner_match,
        legacy_expires_ms = EXCLUDED.legacy_expires_ms, v3_max_expires = EXCLUDED.v3_max_expires;
END
$$;

-- The legacy order's price and creation time, from the order the refresh
-- read for `legacy_expires_ms`: the same row of shop.nft_order on the same
-- snapshot (STABLE), so a row is priced exactly when it has a legacy order.
-- Only the refresh writes `legacy_expires_ms`, and it sets it on every row it
-- writes, so every refreshed row is priced; rows older than the trigger are
-- priced by the reshape pass (`account_listing::ensure`).
CREATE FUNCTION shop.account_listing_token_legacy_order() RETURNS trigger LANGUAGE plpgsql STABLE AS $$
BEGIN
    SELECT o.price, o.created_at INTO NEW.legacy_price, NEW.legacy_created_at
    FROM shop.nft_order o
    WHERE NEW.legacy_expires_ms IS NOT NULL
      AND (o.network, o.contract_address, o.token_id) = (NEW.network, NEW.contract, NEW.token_id)
      AND o.status = 'open' AND o.expires_at = NEW.legacy_expires_ms
      AND shop.account_listing_address(o.seller) = NEW.seller;
    RETURN NEW;
END
$$;
CREATE TRIGGER account_listing_token_legacy_order
BEFORE INSERT OR UPDATE OF legacy_expires_ms ON shop.account_listing_token
FOR EACH ROW EXECUTE FUNCTION shop.account_listing_token_legacy_order();

-- Raise the bounds of the rows the trades' offers sit on (never lowers).
CREATE FUNCTION shop.account_listing_raise(p_trades uuid[]) RETURNS void LANGUAGE sql AS $$
    UPDATE shop.account_listing_token t SET
        v3_max_effective = GREATEST(t.v3_max_effective, x.eff), v3_max_verdict = GREATEST(t.v3_max_verdict, x.verdict),
        v3_max_excl = GREATEST(t.v3_max_excl, x.excl), v3_any_mirrored = t.v3_any_mirrored OR x.mirrored,
        v3_venue_mask = t.v3_venue_mask | x.venues
    FROM (SELECT o.seller, o.network, o.contract, o.token_id, max(o.effective_since) AS eff,
                 max(o.verdict_block) AS verdict, max(o.excl_block) AS excl,
                 bool_or(o.mirrored_from IS NOT NULL) AS mirrored, bit_or(o.venue_bit)::smallint AS venues
          FROM shop.account_listing_offer o WHERE o.trade_id = ANY (p_trades) GROUP BY 1, 2, 3, 4) x
    WHERE (t.seller, t.network, t.contract, t.token_id) = (x.seller, x.network, x.contract, x.token_id)
$$;

-- The exact recompute of a token key's rows' bounds, under its identity.
CREATE FUNCTION shop.account_listing_tighten(p_net text, p_contract text, p_token numeric) RETURNS void LANGUAGE sql AS $$
    UPDATE shop.account_listing_token t SET
        v3_max_expires = x.exp, v3_max_effective = x.eff, v3_max_verdict = x.verdict, v3_max_excl = x.excl,
        v3_any_mirrored = coalesce(x.mirrored, false), v3_venue_mask = coalesce(x.venues, 0)
    FROM shop.account_listing_token r
    CROSS JOIN LATERAL (SELECT max(o.expires_at) AS exp, max(o.effective_since) AS eff, max(o.verdict_block) AS verdict,
                               max(o.excl_block) AS excl, bool_or(o.mirrored_from IS NOT NULL) AS mirrored,
                               bit_or(o.venue_bit)::smallint AS venues
                        FROM shop.account_listing_offer o
                        WHERE (o.seller, o.network, o.contract, o.token_id) = (r.seller, r.network, r.contract, r.token_id)) x
    WHERE (r.network, r.contract, r.token_id) = (p_net, p_contract, p_token)
      AND (t.seller, t.network, t.contract, t.token_id, t.kind) = (r.seller, r.network, r.contract, r.token_id, r.kind)
$$;

-- The missing-set entries under exclusively held collections (`net:contract`):
-- the keys of this transaction's item changes, the referenced keys under each,
-- its entries, and with `p_rr` the catalogue's own keys under each (its items,
-- or its items under the old and new URN). With `p_rr` false (READ COMMITTED,
-- every shared holder committed and visible): exact. Otherwise a reference
-- committed after this snapshot is invisible: every candidate first gets an
-- entry (over an invisible one that fails to serialize), then present keys
-- lose theirs.
CREATE FUNCTION shop.account_listing_recompute_missing(p_collections text[], p_tx bigint, p_rr boolean)
RETURNS void LANGUAGE plpgsql AS $$
DECLARE
    candidates text[];
BEGIN
    IF coalesce(cardinality(p_collections), 0) = 0 THEN RETURN; END IF;
    SELECT array_agg(DISTINCT k) INTO candidates FROM (
        SELECT 'matic:' || split_part(c.key, '|', 2) || ':' || split_part(c.key, '|', 3) AS k
        FROM shop.account_listing_capture c
        WHERE c.txid = p_tx AND c.kind = 'item_raw' AND split_part(c.key, '|', 1) = 'matic'
        UNION ALL SELECT 'ethereum:' || o.contract_address || ':' || substr(split_part(c.key, '|', 4), length(o.urn) + 2)
        FROM shop.account_listing_capture c
        JOIN shop.collections o ON c.txid = p_tx AND c.kind = 'item_raw' AND split_part(c.key, '|', 1) = 'ethereum'
         AND o.network = 'ethereum' AND starts_with(split_part(c.key, '|', 4), o.urn || ':')
        UNION ALL SELECT t.item_key FROM unnest(p_collections) x(key)
        JOIN shop.account_listing_token t ON t.network = split_part(x.key, ':', 1) AND t.contract = split_part(x.key, ':', 2)
        WHERE t.kind = 'collection' AND t.item_key IS NOT NULL
        UNION ALL SELECT m.item_key FROM unnest(p_collections) x(key)
        JOIN shop.account_listing_missing m ON m.item_key = x.key OR starts_with(m.item_key, x.key || ':')
        UNION ALL SELECT 'matic:' || i.contract_address || ':' || i.item_id::text FROM unnest(p_collections) x(key)
        JOIN shop.items i ON p_rr AND split_part(x.key, ':', 1) = 'matic' AND i.network = 'matic'
         AND i.contract_address = split_part(x.key, ':', 2)
        UNION ALL SELECT 'ethereum:' || split_part(c.key, '|', 2) || ':' || substr(i.urn, length(split_part(c.key, '|', 3)) + 2)
        FROM shop.account_listing_capture c
        JOIN shop.items i ON p_rr AND c.txid = p_tx AND c.kind = 'collection_urn' AND split_part(c.key, '|', 1) = 'ethereum'
         AND split_part(c.key, '|', 3) <> '' AND starts_with(i.urn, split_part(c.key, '|', 3) || ':')) x;
    IF candidates IS NULL THEN RETURN; END IF;
    IF p_rr THEN
        INSERT INTO shop.account_listing_missing SELECT k FROM unnest(candidates) k ORDER BY k ON CONFLICT DO NOTHING;
        DELETE FROM shop.account_listing_missing m
        WHERE m.item_key = ANY (candidates) AND NOT shop.account_listing_item_absent(m.item_key);
    ELSE
        DELETE FROM shop.account_listing_missing m WHERE m.item_key = ANY (candidates);
        INSERT INTO shop.account_listing_missing
        SELECT k FROM unnest(candidates) k
        WHERE shop.account_listing_item_absent(k)
          AND EXISTS (SELECT FROM shop.account_listing_token t WHERE t.item_key = k AND t.kind = 'collection')
        ORDER BY k
        ON CONFLICT DO NOTHING;
    END IF;
END
$$;

-- A source transaction past the bounds: mark the networks it named dirty,
-- atomically with its writes, and drop its capture. No identity is taken and
-- nothing is recomputed; the recompute job brings the networks back.
CREATE FUNCTION shop.account_listing_overflow(tx bigint, p_reason text) RETURNS void LANGUAGE plpgsql AS $$
DECLARE
    nets integer := shop.account_listing_nets();
    named text[];
BEGIN
    -- Defensive: a capture set with no network named names both.
    IF nets & 3 = 0 THEN nets := nets | 3; END IF;
    named := ARRAY(SELECT v.network FROM (VALUES (1, 'ethereum'), (2, 'matic')) v(bit, network)
                   WHERE nets & v.bit <> 0);
    PERFORM FROM shop.account_listing_network n WHERE n.network = ANY (named) ORDER BY n.network FOR UPDATE;
    UPDATE shop.account_listing_network n SET
        dirty = n.dirty + 1,
        dirty_since = CASE WHEN n.dirty = n.clean THEN clock_timestamp() ELSE n.dirty_since END,
        overflow_captures = n.overflow_captures + (p_reason = 'captures')::integer,
        overflow_collections = n.overflow_collections + (p_reason = 'collections')::integer
    WHERE n.network = ANY (named);
    DELETE FROM shop.account_listing_capture WHERE txid = tx;
    DELETE FROM shop.account_listing_commit_marker WHERE txid = tx;
END
$$;

-- The commit phase of transaction `tx`: take its identities in order, then
-- recompute what they name. A source transaction past the bounds (an
-- `overflow` capture row, or more collection identities than
-- account_listing_max_collections) overflows instead, before any lock.
CREATE FUNCTION shop.account_listing_commit(tx bigint) RETURNS void LANGUAGE plpgsql AS $$
DECLARE
    st shop.account_listing_state;
    before timestamp;
    held shop.account_listing_ident[];
    more shop.account_listing_ident[];
    top shop.account_listing_ident;
    rr boolean := current_setting('transaction_isolation') IN ('repeatable read', 'serializable');
    bounded boolean := current_setting('shop.account_listing_bounded', true) IS NOT DISTINCT FROM 'on';
    trade_ids uuid[];
    touched shop.account_listing_rowkey[] := '{}';
BEGIN
    SELECT * INTO STRICT st FROM shop.account_listing_state WHERE singleton;
    IF NOT st.capturing THEN
        DELETE FROM shop.account_listing_capture WHERE txid = tx;
        DELETE FROM shop.account_listing_commit_marker WHERE txid = tx;
        RETURN;
    END IF;
    IF NOT bounded AND EXISTS (SELECT FROM shop.account_listing_capture c WHERE c.txid = tx AND c.kind = 'overflow') THEN
        PERFORM shop.account_listing_overflow(tx, 'captures');
        RETURN;
    END IF;
    SELECT p.before INTO before FROM shop.account_listing_pruned p WHERE p.singleton;
    SELECT array_agg(ROW(c.rank, c.key, c.shared)::shop.account_listing_ident ORDER BY c.rank, c.key) INTO held
    FROM shop.account_listing_closure(tx, st) c;
    IF NOT bounded AND (SELECT count(*) FROM unnest(held) h WHERE h.rank = 1) > shop.account_listing_max_collections() THEN
        PERFORM shop.account_listing_overflow(tx, 'collections');
        RETURN;
    END IF;
    -- A snapshot older than an overflow, a build's stamp or a pass start fails
    -- to serialize here, before any fence: its sources may predate a change
    -- the recompute already read. READ COMMITTED commit phases read current
    -- sources; the recompute's settle waits for those that ran before it.
    IF rr THEN
        PERFORM FROM shop.account_listing_network n ORDER BY n.network FOR SHARE;
    END IF;
    IF held IS NOT NULL THEN
        PERFORM shop.account_listing_take(held);
        -- Under the fences: an identity sorting below the held ones, or a held
        -- shared one now needed exclusively, retries the transaction (an
        -- upgrade could deadlock with another shared holder); one above is taken.
        LOOP
            SELECT array_agg(ROW(x.rank, x.key, x.shared)::shop.account_listing_ident ORDER BY x.rank, x.key) INTO more
            FROM (SELECT c.rank, c.key, c.shared FROM shop.account_listing_closure(tx, st) c
                  EXCEPT SELECT h.rank, h.key, h.shared FROM unnest(held) h
                  EXCEPT SELECT h.rank, h.key, true FROM unnest(held) h WHERE NOT h.shared) x;
            EXIT WHEN more IS NULL;
            IF EXISTS (SELECT FROM unnest(more) m JOIN unnest(held) h ON (h.rank, h.key) = (m.rank, m.key)) THEN
                RAISE EXCEPTION 'Account listing identity needed exclusively after it was taken shared; retry'
                    USING ERRCODE = '40001';
            END IF;
            -- A collection's lock comes before every fence row.
            IF EXISTS (SELECT FROM unnest(more) m WHERE m.rank = 1) THEN
                RAISE EXCEPTION 'Account listing collection identity appeared after the fences; retry'
                    USING ERRCODE = '40001';
            END IF;
            SELECT h.* INTO top FROM unnest(held) h ORDER BY h.rank DESC, h.key DESC LIMIT 1;
            IF (more[1].rank, more[1].key) < (top.rank, top.key) THEN
                RAISE EXCEPTION 'Account listing identity % % appeared below the held ones; retry', more[1].rank, more[1].key
                    USING ERRCODE = '40001';
            END IF;
            PERFORM shop.account_listing_take(more);
            held := held || more;
        END LOOP;
    END IF;
    -- The pruner's keys: their offers expired by the watermark go, under the
    -- token identities, before anything is recomputed.
    IF before IS NOT NULL THEN
        DELETE FROM shop.account_listing_offer o
        USING (SELECT DISTINCT split_part(c.key, ':', 1) AS net, split_part(c.key, ':', 2) AS contract,
                              split_part(c.key, ':', 3)::numeric AS token
               FROM shop.account_listing_capture c WHERE c.txid = tx AND c.kind = 'tighten') k
        WHERE (o.network, o.contract, o.token_id) = (k.net, k.contract, k.token) AND o.expires_at <= before;
    END IF;
    SELECT array_agg(x.id) INTO trade_ids FROM shop.account_listing_trades(tx) x;
    -- The rows of the trades' offers before and after, the sellers the
    -- capture names, and the rows of keys whose page identity changed.
    touched := ARRAY(SELECT DISTINCT ROW(o.seller, o.network, o.contract, o.token_id)::shop.account_listing_rowkey
                     FROM shop.account_listing_offer o WHERE o.trade_id = ANY (trade_ids));
    IF trade_ids IS NOT NULL THEN
        DELETE FROM shop.account_listing_offer o WHERE o.trade_id = ANY (trade_ids);
        INSERT INTO shop.account_listing_offer (seller, network, contract, token_id, trade_id, recv_id, sent_id,
            hashed_signature, digest, chain_id, marketplace, venue_bit, created_at, expires_at, effective_since,
            verdict_block, excl_block, mirrored_from, mirrored_at, amount, beneficiary)
        SELECT l.* FROM unnest(trade_ids) t(id) CROSS JOIN LATERAL shop.account_listing_trade_offers(t.id, before) l;
        touched := touched || ARRAY(SELECT DISTINCT ROW(o.seller, o.network, o.contract, o.token_id)::shop.account_listing_rowkey
                                    FROM shop.account_listing_offer o WHERE o.trade_id = ANY (trade_ids));
    END IF;
    touched := touched || ARRAY(
        -- Each captured key's parts and seller bytes, once.
        WITH cap AS MATERIALIZED (
            SELECT c.kind, c.key, c.who, shop.account_listing_address(c.who) AS who_key,
                   split_part(c.key, ':', 1) AS net, split_part(c.key, ':', 2) AS contract,
                   split_part(c.key, ':', 3)::numeric AS token
            FROM shop.account_listing_capture c
            WHERE c.txid = tx AND c.kind IN ('token', 'identity', 'tighten')),
        orders AS (SELECT o.key FROM shop.account_listing_capture o WHERE o.txid = tx AND o.kind = 'order')
        -- An order's seller; an old or new owner only where it has a row, an
        -- offer or an open order on the key (a transfer creates none).
        SELECT ROW(c.who_key, c.net, c.contract, c.token)::shop.account_listing_rowkey
        FROM cap c
        WHERE c.kind = 'token' AND c.who IS NOT NULL
          AND (c.key IN (SELECT key FROM orders)
               OR EXISTS (SELECT FROM shop.account_listing_token t
                          WHERE (t.seller, t.network, t.contract, t.token_id) = (c.who_key, c.net, c.contract, c.token))
               OR EXISTS (SELECT FROM shop.account_listing_offer o
                          WHERE (o.seller, o.network, o.contract, o.token_id) = (c.who_key, c.net, c.contract, c.token))
               OR EXISTS (SELECT FROM shop.nft_order n
                          WHERE (n.network, n.contract_address, n.token_id) = (c.net, c.contract, c.token)
                            AND n.status = 'open' AND n.seller = c.who))
        UNION ALL
        -- A key whose NFT or LAND row appeared or disappeared, or that the
        -- pruner names: every seller with an offer, an open order or a row.
        SELECT ROW(o.seller, o.network, o.contract, o.token_id)::shop.account_listing_rowkey
        FROM cap c JOIN shop.account_listing_offer o
          ON c.kind IN ('identity', 'tighten') AND (o.network, o.contract, o.token_id) = (c.net, c.contract, c.token)
        UNION ALL
        SELECT ROW(shop.account_listing_address(n.seller), n.network, n.contract_address, n.token_id)::shop.account_listing_rowkey
        FROM cap c JOIN shop.nft_order n
          ON c.kind IN ('identity', 'tighten') AND (n.network, n.contract_address, n.token_id) = (c.net, c.contract, c.token)
         AND n.status = 'open'
        UNION ALL
        SELECT ROW(t.seller, t.network, t.contract, t.token_id)::shop.account_listing_rowkey
        FROM cap c JOIN shop.account_listing_token t
          ON (c.kind = 'tighten' OR (c.kind = 'token' AND (t.owner_match OR t.backing_owner_match)))
         AND (t.network, t.contract, t.token_id) = (c.net, c.contract, c.token));
    PERFORM shop.account_listing_refresh(touched, st, before);
    IF trade_ids IS NOT NULL THEN PERFORM shop.account_listing_raise(trade_ids); END IF;
    -- The pruner's tightening, under the same token identities as every
    -- change of the key's offers.
    PERFORM shop.account_listing_tighten(k.net, k.contract, k.token)
    FROM (SELECT DISTINCT split_part(c.key, ':', 1) AS net, split_part(c.key, ':', 2) AS contract,
                          split_part(c.key, ':', 3)::numeric AS token
          FROM shop.account_listing_capture c WHERE c.txid = tx AND c.kind = 'tighten') k;
    -- The missing set. Under the shared collections: an entry for every absent
    -- key the written rows reference, never a delete (another holder's
    -- reference may be in flight), inserted in key order so that two holders
    -- adding the same keys cannot deadlock. Under the exclusive ones: the
    -- recompute.
    INSERT INTO shop.account_listing_missing
    SELECT DISTINCT t.item_key FROM (SELECT DISTINCT * FROM unnest(touched)) k
    JOIN shop.account_listing_token t
      ON (t.seller, t.network, t.contract, t.token_id) = (k.seller, k.network, k.contract, k.token_id)
    WHERE t.kind = 'collection' AND t.item_key IS NOT NULL AND shop.account_listing_item_absent(t.item_key)
    ORDER BY 1
    ON CONFLICT DO NOTHING;
    -- A recompute page (READ COMMITTED): the entries of present keys under its
    -- shared collections go, locked in key order. A change that would make
    -- such a key absent again takes its collection exclusively, and waits, or
    -- overflows and marks the network dirty again.
    IF bounded AND NOT rr THEN
        DELETE FROM shop.account_listing_missing m WHERE m.item_key IN (
            SELECT x.item_key FROM shop.account_listing_missing x
            WHERE EXISTS (SELECT FROM unnest(held) h WHERE h.rank = 1 AND h.shared
                            AND (x.item_key = h.key OR starts_with(x.item_key, h.key || ':')))
              AND NOT shop.account_listing_item_absent(x.item_key)
            ORDER BY x.item_key FOR UPDATE);
    END IF;
    PERFORM shop.account_listing_recompute_missing(array_agg(h.key), tx, rr)
    FROM unnest(held) h WHERE h.rank = 1 AND NOT h.shared;
    DELETE FROM shop.account_listing_capture WHERE txid = tx;
    DELETE FROM shop.account_listing_commit_marker WHERE txid = tx;
END
$$;

CREATE FUNCTION shop.account_listing_commit_phase() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM shop.account_listing_commit(NEW.txid);
    RETURN NULL;
END
$$;
CREATE CONSTRAINT TRIGGER account_listing_commit_phase AFTER INSERT ON shop.account_listing_commit_marker
DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION shop.account_listing_commit_phase();

-- ---------------------------------------------------------------- build start

-- Start a build: turn capture on, invalidate any earlier build and return
-- its (build id, epoch). A writer that read capture off may still be
-- running, uncaptured; once this transaction has committed,
-- account_listing_capture_mark takes the point no build enumeration passes
-- until every such writer has ended (account_listing_build_enumerate), so it
-- reads that writer's rows. A writer whose trigger runs after the commit
-- captures; at REPEATABLE READ with an older snapshot it fails to serialize
-- (account_listing_capturing). Rows left from before capture are cleared.
-- The new epoch is not served until it is activated.
CREATE FUNCTION shop.account_listing_begin(p_registrar text, p_land text, p_estate text, p_land_backed text[],
                                           p_eth_chain bigint, p_matic_chain bigint)
RETURNS TABLE (build_id bigint, epoch bigint) LANGUAGE plpgsql AS $$
DECLARE
    was_capturing boolean;
BEGIN
    SELECT s.capturing INTO STRICT was_capturing FROM shop.account_listing_state s WHERE s.singleton FOR UPDATE;
    IF NOT was_capturing THEN
        DELETE FROM shop.account_listing_offer;
        DELETE FROM shop.account_listing_token;
        DELETE FROM shop.account_listing_missing;
        UPDATE shop.account_listing_state SET capture_started = txid_current(), capture_point = NULL WHERE singleton;
    END IF;
    DELETE FROM shop.account_listing_todo t WHERE t.scope = 'build';
    RETURN QUERY
    UPDATE shop.account_listing_state s SET capturing = true, registrar = p_registrar, land_registry = p_land,
        estate_registry = p_estate, land_backed = p_land_backed, eth_chain = p_eth_chain, matic_chain = p_matic_chain,
        build_id = s.build_id + 1, epoch = s.epoch + 1,
        built = false, serving = false
    WHERE s.singleton RETURNING s.build_id, s.epoch;
END
$$;

-- Stop capture: from this commit on the triggers and the commit phase do
-- nothing, and the rows are not served. They stay until the next build start,
-- which clears them (capture was off). A writer whose REPEATABLE READ snapshot
-- predates the stop may still write rows; that start clears them, and its
-- pages read every remaining row. Returns whether anything was on.
CREATE FUNCTION shop.account_listing_stop() RETURNS boolean LANGUAGE plpgsql AS $$
BEGIN
    UPDATE shop.account_listing_state SET capturing = false, built = false, serving = false
    WHERE singleton AND (capturing OR built OR serving);
    RETURN FOUND;
END
$$;

-- Take the capture point, once, in a transaction after the one that turned
-- capture on: this transaction's own id, assigned after the row lock below,
-- which waits for that start to commit. A writer whose trigger read capture
-- off read it before the start committed, and its id was assigned at its
-- row write, before its trigger ran; ids are assigned in order, so its id
-- is below the point. (A snapshot's xmax is not such a point: it is the
-- newest completed id plus one, and an open writer's id can equal it.)
-- Returns whether capture is on with its point taken.
CREATE FUNCTION shop.account_listing_capture_mark() RETURNS boolean LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    started bigint;
    point bigint;
BEGIN
    SELECT s.capture_started, s.capture_point INTO started, point
    FROM shop.account_listing_state s WHERE s.singleton AND s.capturing FOR UPDATE;
    IF NOT FOUND THEN
        RETURN false;
    END IF;
    IF point IS NULL THEN
        IF txid_status(started) = 'in progress' THEN
            RAISE EXCEPTION 'the capture point is taken after the capture start commits' USING ERRCODE = '55000';
        END IF;
        UPDATE shop.account_listing_state SET capture_point = txid_current() WHERE singleton;
    END IF;
    RETURN true;
END
$$;

-- Whether every writer that may have written uncaptured has ended: no
-- transaction with an id at or below the capture point is still running.
CREATE FUNCTION shop.account_listing_capture_settled() RETURNS boolean LANGUAGE sql VOLATILE AS $$
    SELECT coalesce(txid_snapshot_xmin(txid_current_snapshot()) > s.capture_point, false)
    FROM shop.account_listing_state s WHERE s.singleton
$$;

-- ---------------------------------------------------------------- recompute
--
-- A build and a pass (the recompute of one dirty network) run the same way:
-- a settle, one enumeration of the keys into account_listing_todo, then
-- pages that take the keys in order and recompute them in their commit
-- phase, under the writers' identities.
--
-- The settle: a change C the run must see (an overflow, or the build's
-- uncaptured start-window writers) has committed; a later transaction takes
-- its own id as the point, and the run waits until every transaction at or
-- below it has ended (account_listing_settled). A READ COMMITTED writer whose
-- commit phase read the sources before C committed had its id by then, below
-- the point, so its rows are committed before the enumeration reads them. A
-- REPEATABLE READ writer whose snapshot predates C, or the build's stamp,
-- fails to serialize in its commit phase (account_listing_commit).

-- A build's stamp: moved on both networks, in network order. Returns each
-- network's `dirty` as of the stamp: the build covers the overflows up to it
-- (account_listing_build_finish); later ones stay for a pass.
CREATE FUNCTION shop.account_listing_stamp() RETURNS TABLE (network text, dirty bigint) LANGUAGE plpgsql AS $$
BEGIN
    PERFORM FROM shop.account_listing_network n ORDER BY n.network FOR UPDATE;
    RETURN QUERY UPDATE shop.account_listing_network n SET stamp = n.stamp + 1 RETURNING n.network::text, n.dirty;
END
$$;

-- Whether every transaction with an id at or below `p_point` has ended. The
-- point is the id of a transaction that began after the change to settle
-- committed (txid_current()).
CREATE FUNCTION shop.account_listing_settled(p_point bigint) RETURNS boolean LANGUAGE sql VOLATILE AS $$
    SELECT txid_snapshot_xmin(txid_current_snapshot()) > p_point
$$;

-- Fill a run's list once, after its settle: every token key of the networks
-- with an open legacy order, an NFT order's sent leg, a row or an offer. A key
-- that gains its first source, row or offer later got it from a commit phase
-- that ran after the settle, and saw the change.
CREATE FUNCTION shop.account_listing_enumerate(p_scope text, p_nets text[]) RETURNS bigint LANGUAGE plpgsql AS $$
DECLARE
    n bigint;
BEGIN
    DELETE FROM shop.account_listing_todo t WHERE t.scope = p_scope;
    INSERT INTO shop.account_listing_todo (scope, key)
    SELECT DISTINCT p_scope, x.k FROM (
        SELECT shop.account_listing_key(o.network, o.contract_address, o.token_id) AS k
        FROM shop.nft_order o WHERE o.status = 'open' AND o.network = ANY (p_nets)
        UNION ALL
        SELECT shop.account_listing_key(lower(t.network), a.contract_address, e.token_id::numeric)
        FROM shop.trades t
        JOIN shop.trade_assets a ON a.trade_id = t.id AND a.direction = 'sent'
        JOIN shop.trade_assets_erc721 e ON e.asset_id = a.id
        WHERE t.type = 'public_nft_order' AND lower(t.network) = ANY (p_nets)
          AND e.token_id ~ '^(0|[1-9][0-9]{0,77})$'
        UNION ALL
        SELECT shop.account_listing_key(r.network, r.contract, r.token_id)
        FROM shop.account_listing_token r WHERE r.network = ANY (p_nets)
        UNION ALL
        SELECT shop.account_listing_key(o.network, o.contract, o.token_id)
        FROM shop.account_listing_offer o WHERE o.network = ANY (p_nets)) x;
    GET DIAGNOSTICS n = ROW_COUNT;
    RETURN n;
END
$$;

-- The longest prefix of the ordered `p_keys` with at most `p_n` keys and at
-- most account_listing_max_collections collections (`network:contract`).
CREATE FUNCTION shop.account_listing_cut(p_keys text[], p_n integer) RETURNS text[] LANGUAGE sql IMMUTABLE AS $$
WITH k AS (SELECT u.key, u.rn FROM unnest(p_keys) WITH ORDINALITY u(key, rn) WHERE u.rn <= p_n),
firsts AS (SELECT min(k.rn) AS rn FROM k GROUP BY split_part(k.key, ':', 1), split_part(k.key, ':', 2)),
cut AS (SELECT f.rn FROM firsts f ORDER BY f.rn OFFSET shop.account_listing_max_collections() LIMIT 1)
SELECT array_agg(k.key ORDER BY k.rn) FROM k WHERE k.rn < coalesce((SELECT c.rn FROM cut c), p_n + 1)
$$;

-- Take the next keys of a run's list (account_listing_cut), in key order.
-- Without SKIP LOCKED: a key another open page holds is waited for, then
-- skipped, so a finish that reads an empty list read it after every page.
CREATE FUNCTION shop.account_listing_take_todo(p_scope text, p_n integer) RETURNS text[] LANGUAGE plpgsql AS $$
DECLARE
    keys text[];
    taken text[];
BEGIN
    LOOP
        keys := shop.account_listing_cut(ARRAY(SELECT t.key FROM shop.account_listing_todo t
                                               WHERE t.scope = p_scope ORDER BY t.key LIMIT p_n), p_n);
        IF keys IS NULL THEN RETURN NULL; END IF;
        WITH d AS (DELETE FROM shop.account_listing_todo t WHERE t.scope = p_scope AND t.key = ANY (keys) RETURNING t.key)
        SELECT array_agg(d.key ORDER BY d.key) INTO taken FROM d;
        IF taken IS NOT NULL THEN RETURN taken; END IF;
    END LOOP;
END
$$;

-- Capture a page's keys for the exact recompute of this transaction's commit
-- phase, as bounded maintenance: every seller with a row, an offer or an
-- open order on each key (tighten), and the trades selling each key, from
-- the sources (a probe per key) and from the offers.
CREATE FUNCTION shop.account_listing_capture_page(p_keys text[]) RETURNS void LANGUAGE plpgsql AS $$
DECLARE
    trade_ids text[];
BEGIN
    IF coalesce(cardinality(p_keys), 0) = 0 THEN RETURN; END IF;
    PERFORM set_config('shop.account_listing_bounded', 'on', true);
    PERFORM shop.account_listing_capture_keys(array_fill('tighten'::text, ARRAY[cardinality(p_keys)]), p_keys);
    SELECT array_agg(DISTINCT x.id::text) INTO trade_ids FROM (
        -- Token first, then each asset by its id: joined on the contract, a
        -- large collection was planned as a scan of its every sent leg per key.
        SELECT s.trade_id AS id FROM unnest(p_keys) k(key) CROSS JOIN LATERAL (
            SELECT a.trade_id
            FROM (SELECT e.asset_id FROM shop.trade_assets_erc721 e
                  WHERE e.token_id = split_part(k.key, ':', 3) OFFSET 0) e
            CROSS JOIN LATERAL (SELECT a.trade_id FROM shop.trade_assets a
                                WHERE a.id = e.asset_id AND a.direction = 'sent'
                                  AND a.contract_address = split_part(k.key, ':', 2) OFFSET 0) a
            JOIN shop.trades t ON t.id = a.trade_id AND t.type = 'public_nft_order'
            WHERE lower(t.network) = split_part(k.key, ':', 1)
            OFFSET 0) s
        UNION ALL
        SELECT o.trade_id FROM unnest(p_keys) k(key)
        JOIN shop.account_listing_offer o
          ON (o.network, o.contract, o.token_id)
           = (split_part(k.key, ':', 1), split_part(k.key, ':', 2), split_part(k.key, ':', 3)::numeric)) x;
    IF trade_ids IS NOT NULL THEN
        PERFORM shop.account_listing_capture_keys(array_fill('trade'::text, ARRAY[cardinality(trade_ids)]), trade_ids);
    END IF;
END
$$;

-- Refuse a superseded build (another start since, or capture stopped). The
-- state row stays share-locked until commit: a new start waits for this page.
CREATE FUNCTION shop.account_listing_build_current(p_build bigint, p_epoch bigint) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    PERFORM FROM shop.account_listing_state
    WHERE singleton AND build_id = p_build AND epoch = p_epoch AND capturing FOR SHARE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'superseded Account listing build' USING ERRCODE = '40001';
    END IF;
    IF NOT shop.account_listing_capture_settled() THEN
        RAISE EXCEPTION 'a writer older than the capture start is still running' USING ERRCODE = '55000';
    END IF;
END
$$;

-- A build's enumeration of both networks, after its settles. Returns the keys.
CREATE FUNCTION shop.account_listing_build_enumerate(p_build bigint, p_epoch bigint) RETURNS bigint LANGUAGE plpgsql AS $$
BEGIN
    PERFORM shop.account_listing_build_current(p_build, p_epoch);
    RETURN shop.account_listing_enumerate('build', ARRAY['ethereum', 'matic']);
END
$$;

-- One build page (account_listing_take_todo, account_listing_capture_page).
-- Returns the keys it took: 0 once the list is empty.
CREATE FUNCTION shop.account_listing_build_page(p_build bigint, p_epoch bigint, p_n integer)
RETURNS integer LANGUAGE plpgsql AS $$
DECLARE
    keys text[];
BEGIN
    PERFORM shop.account_listing_build_current(p_build, p_epoch);
    keys := shop.account_listing_take_todo('build', p_n);
    PERFORM shop.account_listing_capture_page(keys);
    RETURN coalesce(cardinality(keys), 0);
END
$$;

-- Move each network's `clean` up to `p_dirty` (never down), in network order.
CREATE FUNCTION shop.account_listing_cover(p_nets text[], p_dirty bigint[]) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    PERFORM FROM shop.account_listing_network n WHERE n.network = ANY (p_nets) ORDER BY n.network FOR UPDATE;
    UPDATE shop.account_listing_network n SET
        clean = GREATEST(n.clean, d.dirty),
        dirty_since = CASE WHEN n.dirty <= GREATEST(n.clean, d.dirty) THEN NULL ELSE n.dirty_since END
    FROM unnest(p_nets, p_dirty) d(network, dirty) WHERE n.network = d.network;
END
$$;

-- Finish a build: only this build's, only once its list is empty. It covers
-- the overflows up to its stamp (`p_dirty` per network in `p_nets`, from
-- account_listing_stamp).
CREATE FUNCTION shop.account_listing_build_finish(p_build bigint, p_epoch bigint, p_nets text[], p_dirty bigint[])
RETURNS boolean LANGUAGE plpgsql AS $$
BEGIN
    UPDATE shop.account_listing_state SET built = true
    WHERE singleton AND build_id = p_build AND epoch = p_epoch AND capturing
      AND NOT EXISTS (SELECT FROM shop.account_listing_todo t WHERE t.scope = 'build');
    IF NOT FOUND THEN
        RETURN false;
    END IF;
    PERFORM shop.account_listing_cover(p_nets, p_dirty);
    RETURN true;
END
$$;

-- Start a pass over a network: a new pass id, which supersedes any running
-- pass of the network, and its `dirty` now. After its settle the pass covers
-- the overflows up to that value.
CREATE FUNCTION shop.account_listing_pass_start(p_net text) RETURNS TABLE (pass bigint, dirty bigint)
LANGUAGE sql AS $$
    UPDATE shop.account_listing_network n SET pass = n.pass + 1 WHERE n.network = p_net RETURNING n.pass, n.dirty
$$;

-- Refuse a superseded pass (another pass of the network started since) and a
-- pass after capture stopped. The network row stays share-locked until
-- commit: a new pass start waits for this page.
CREATE FUNCTION shop.account_listing_pass_current(p_net text, p_pass bigint) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    PERFORM FROM shop.account_listing_network n WHERE n.network = p_net AND n.pass = p_pass FOR SHARE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'superseded Account listing pass of %', p_net USING ERRCODE = '40001';
    END IF;
    IF NOT shop.account_listing_capturing() THEN
        RAISE EXCEPTION 'Account listing capture stopped during a pass of %', p_net USING ERRCODE = '55000';
    END IF;
END
$$;

-- A pass's enumeration of its network, after its settle. Returns the keys.
CREATE FUNCTION shop.account_listing_pass_enumerate(p_net text, p_pass bigint) RETURNS bigint LANGUAGE plpgsql AS $$
BEGIN
    PERFORM shop.account_listing_pass_current(p_net, p_pass);
    RETURN shop.account_listing_enumerate(p_net, ARRAY[p_net]);
END
$$;

-- One pass page. Returns the keys it took: 0 once the list is empty.
CREATE FUNCTION shop.account_listing_pass_page(p_net text, p_pass bigint, p_n integer)
RETURNS integer LANGUAGE plpgsql AS $$
DECLARE
    keys text[];
BEGIN
    PERFORM shop.account_listing_pass_current(p_net, p_pass);
    keys := shop.account_listing_take_todo(p_net, p_n);
    PERFORM shop.account_listing_capture_page(keys);
    RETURN coalesce(cardinality(keys), 0);
END
$$;

-- Finish a pass: the network is clean only if this pass is still its latest,
-- no overflow came in since its start, capture is on, and the list is empty
-- on this statement's snapshot. Otherwise the next pass starts over.
CREATE FUNCTION shop.account_listing_pass_finish(p_net text, p_pass bigint, p_dirty bigint)
RETURNS boolean LANGUAGE plpgsql AS $$
BEGIN
    UPDATE shop.account_listing_network n SET clean = GREATEST(n.clean, p_dirty), dirty_since = NULL
    WHERE n.network = p_net AND n.pass = p_pass AND n.dirty = p_dirty
      AND EXISTS (SELECT FROM shop.account_listing_state s WHERE s.singleton AND s.capturing)
      AND NOT EXISTS (SELECT FROM shop.account_listing_todo t WHERE t.scope = p_net);
    RETURN FOUND;
END
$$;

-- The reshape: the build job's run over the rows of an older shape (a legacy
-- order without its price: written before account_listing_token_legacy_order
-- existed), in pages under the writers' identities like a pass, after a
-- settle. Its finish records the built epoch's `rows_version`. The token row
-- trigger prices every row written since, so the set only shrinks.

-- Refuse a superseded reshape (another build start since, or capture
-- stopped). The state row stays share-locked until commit: a build start
-- waits for this page.
CREATE FUNCTION shop.account_listing_reshape_current(p_epoch bigint) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    PERFORM FROM shop.account_listing_state
    WHERE singleton AND epoch = p_epoch AND built AND capturing FOR SHARE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'superseded Account listing reshape' USING ERRCODE = '40001';
    END IF;
END
$$;

-- A reshape's list, after its settle: the token keys of every row of an
-- older shape. Returns the keys.
CREATE FUNCTION shop.account_listing_reshape_enumerate(p_epoch bigint) RETURNS bigint LANGUAGE plpgsql AS $$
DECLARE
    n bigint;
BEGIN
    PERFORM shop.account_listing_reshape_current(p_epoch);
    DELETE FROM shop.account_listing_todo t WHERE t.scope = 'reshape';
    INSERT INTO shop.account_listing_todo (scope, key)
    SELECT DISTINCT 'reshape', shop.account_listing_key(t.network, t.contract, t.token_id)
    FROM shop.account_listing_token t WHERE t.legacy_expires_ms IS NOT NULL AND t.legacy_price IS NULL;
    GET DIAGNOSTICS n = ROW_COUNT;
    RETURN n;
END
$$;

-- One reshape page. Returns the keys it took: 0 once the list is empty.
CREATE FUNCTION shop.account_listing_reshape_page(p_epoch bigint, p_n integer)
RETURNS integer LANGUAGE plpgsql AS $$
DECLARE
    keys text[];
BEGIN
    PERFORM shop.account_listing_reshape_current(p_epoch);
    keys := shop.account_listing_take_todo('reshape', p_n);
    PERFORM shop.account_listing_capture_page(keys);
    RETURN coalesce(cardinality(keys), 0);
END
$$;

-- Finish a reshape: record `p_version` for the built epoch, only while it is
-- still the built one, its list is empty and no row of an older shape is left
-- on this statement's snapshot. Otherwise the next reshape starts over.
CREATE FUNCTION shop.account_listing_reshape_finish(p_epoch bigint, p_version integer)
RETURNS boolean LANGUAGE plpgsql AS $$
BEGIN
    UPDATE shop.account_listing_state SET rows_version = p_version
    WHERE singleton AND epoch = p_epoch AND built AND capturing
      AND NOT EXISTS (SELECT FROM shop.account_listing_todo t WHERE t.scope = 'reshape')
      AND NOT EXISTS (SELECT FROM shop.account_listing_token t
                      WHERE t.legacy_expires_ms IS NOT NULL AND t.legacy_price IS NULL);
    RETURN FOUND;
END
$$;

-- ---------------------------------------------------------------- pruning

-- Prune: raise the watermark to `p_before`, then name the next token keys
-- whose rows and offers are all expired by it, in key order (at most `p_n`
-- keys and account_listing_max_collections collections). This transaction's
-- commit phase, as bounded maintenance, recomputes them without those rows,
-- so the next call moves past them. Returns the keys named and whether more
-- remain. With capture off nothing is recomputed: (0, false).
CREATE FUNCTION shop.account_listing_prune(p_before timestamp, p_n integer, OUT named integer, OUT more boolean)
LANGUAGE plpgsql AS $$
DECLARE
    candidates text[];
    keys text[];
    before_ms bigint;
BEGIN
    named := 0;
    more := false;
    IF NOT shop.account_listing_capturing() THEN
        RETURN;
    END IF;
    PERFORM set_config('shop.account_listing_bounded', 'on', true);
    INSERT INTO shop.account_listing_pruned AS p VALUES (true, p_before)
    ON CONFLICT (singleton) DO UPDATE SET before = GREATEST(p.before, EXCLUDED.before)
    RETURNING p.before INTO p_before;
    before_ms := (extract(epoch FROM p_before) * 1000)::bigint;
    candidates := ARRAY(
        SELECT x.k FROM (
            SELECT shop.account_listing_key(o.network, o.contract, o.token_id) COLLATE "C" AS k
            FROM shop.account_listing_offer o WHERE o.expires_at <= p_before
            UNION
            SELECT shop.account_listing_key(t.network, t.contract, t.token_id) COLLATE "C"
            FROM shop.account_listing_token t
            WHERE (t.legacy_expires_ms IS NULL OR t.legacy_expires_ms <= before_ms)
              AND (t.v3_max_expires IS NULL OR t.v3_max_expires <= p_before)) x
        ORDER BY x.k LIMIT p_n + 1);
    keys := shop.account_listing_cut(candidates, p_n);
    IF keys IS NULL THEN
        RETURN;
    END IF;
    -- The commit phase deletes their expired offers under the token identities.
    PERFORM shop.account_listing_capture_keys(array_fill('tighten'::text, ARRAY[cardinality(keys)]), keys);
    named := cardinality(keys);
    more := cardinality(candidates) > named;
END
$$;

-- Recompute the missing entries no row references (left by a catalogue
-- writer at REPEATABLE READ or SERIALIZABLE): the next
-- account_listing_max_collections of their collections, in order, are
-- captured as changed, so this transaction's commit phase takes them
-- exclusively and, at READ COMMITTED, recomputes them exactly. Returns the
-- collections named and whether more remain.
CREATE FUNCTION shop.account_listing_gc_missing(OUT named integer, OUT more boolean) LANGUAGE plpgsql AS $$
DECLARE
    collections text[];
BEGIN
    named := 0;
    more := false;
    IF NOT shop.account_listing_capturing() THEN
        RETURN;
    END IF;
    collections := ARRAY(
        SELECT DISTINCT (split_part(m.item_key, ':', 1) || ':' || split_part(m.item_key, ':', 2)) COLLATE "C"
        FROM shop.account_listing_missing m
        WHERE NOT EXISTS (SELECT FROM shop.account_listing_token t WHERE t.item_key = m.item_key AND t.kind = 'collection')
        ORDER BY 1 LIMIT shop.account_listing_max_collections() + 1);
    IF cardinality(collections) = 0 THEN
        RETURN;
    END IF;
    more := cardinality(collections) > shop.account_listing_max_collections();
    collections := collections[1:shop.account_listing_max_collections()];
    PERFORM set_config('shop.account_listing_bounded', 'on', true);
    PERFORM shop.account_listing_capture_keys(array_fill('collection'::text, ARRAY[cardinality(collections)]), collections);
    named := cardinality(collections);
END
$$;

-- ---------------------------------------------------------------- triggers


-- The objects the index role installs on existing tables, one short
-- transaction each with a lock timeout, never in the schema pass: an
-- install inside the migrate transaction would queue every writer of each
-- table until it commits, and could deadlock with a writer of two. They do
-- nothing until a build turns capture on. The capture trigger of each
-- source; the TRUNCATE guard of each source and derived relation (online
-- TRUNCATE would lose an open reader's rows and skip capture); and the
-- flagged contracts the reader reads per request without a backfill set
-- (those with one come from nft_contract_backfill_owed_idx).
CREATE FUNCTION shop.account_listing_installs() RETURNS TABLE (relation text, object text, ddl text)
LANGUAGE sql IMMUTABLE AS $$
    SELECT * FROM (VALUES
    ('shop.nft', 'account_listing_capture', 'CREATE TRIGGER account_listing_capture AFTER INSERT OR UPDATE OR DELETE ON shop.nft FOR EACH ROW EXECUTE FUNCTION shop.account_listing_capture_nft()'),
    ('shop.nft_event', 'account_listing_capture', 'CREATE TRIGGER account_listing_capture AFTER INSERT OR UPDATE OR DELETE ON shop.nft_event FOR EACH ROW EXECUTE FUNCTION shop.account_listing_capture_nft_event()'),
    ('shop.nft_order', 'account_listing_capture', 'CREATE TRIGGER account_listing_capture AFTER INSERT OR UPDATE OR DELETE ON shop.nft_order FOR EACH ROW EXECUTE FUNCTION shop.account_listing_capture_order()'),
    ('shop.trades', 'account_listing_capture', 'CREATE TRIGGER account_listing_capture AFTER INSERT OR UPDATE OR DELETE ON shop.trades FOR EACH ROW EXECUTE FUNCTION shop.account_listing_capture_trade()'),
    ('shop.trade_assets', 'account_listing_capture', 'CREATE TRIGGER account_listing_capture AFTER INSERT OR UPDATE OR DELETE ON shop.trade_assets FOR EACH ROW EXECUTE FUNCTION shop.account_listing_capture_asset()'),
    ('shop.trade_assets_erc721', 'account_listing_capture', 'CREATE TRIGGER account_listing_capture AFTER INSERT OR UPDATE OR DELETE ON shop.trade_assets_erc721 FOR EACH ROW EXECUTE FUNCTION shop.account_listing_capture_asset_detail()'),
    ('shop.trade_assets_erc20', 'account_listing_capture', 'CREATE TRIGGER account_listing_capture AFTER INSERT OR UPDATE OR DELETE ON shop.trade_assets_erc20 FOR EACH ROW EXECUTE FUNCTION shop.account_listing_capture_asset_detail()'),
    ('shop.trade_assets_item', 'account_listing_capture', 'CREATE TRIGGER account_listing_capture AFTER INSERT OR UPDATE OR DELETE ON shop.trade_assets_item FOR EACH ROW EXECUTE FUNCTION shop.account_listing_capture_asset_detail()'),
    ('shop.trade_chain_state', 'account_listing_capture', 'CREATE TRIGGER account_listing_capture AFTER INSERT OR UPDATE OR DELETE ON shop.trade_chain_state FOR EACH ROW EXECUTE FUNCTION shop.account_listing_capture_chain_state()'),
    ('shop.trade_cancellations', 'account_listing_capture', 'CREATE TRIGGER account_listing_capture AFTER INSERT OR UPDATE OR DELETE ON shop.trade_cancellations FOR EACH ROW EXECUTE FUNCTION shop.account_listing_capture_cancellation()'),
    ('shop.trade_event', 'account_listing_capture', 'CREATE TRIGGER account_listing_capture AFTER INSERT OR UPDATE OR DELETE ON shop.trade_event FOR EACH ROW EXECUTE FUNCTION shop.account_listing_capture_trade_event()'),
    ('land_authz.token_right', 'account_listing_capture', 'CREATE TRIGGER account_listing_capture AFTER INSERT OR UPDATE OR DELETE ON land_authz.token_right FOR EACH ROW EXECUTE FUNCTION shop.account_listing_capture_token_right()'),
    ('land_authz.authz_event', 'account_listing_capture', 'CREATE TRIGGER account_listing_capture AFTER INSERT OR UPDATE OR DELETE ON land_authz.authz_event FOR EACH ROW EXECUTE FUNCTION shop.account_listing_capture_authz_event()'),
    ('shop.items', 'account_listing_capture', 'CREATE TRIGGER account_listing_capture AFTER INSERT OR UPDATE OR DELETE ON shop.items FOR EACH ROW EXECUTE FUNCTION shop.account_listing_capture_item()'),
    ('shop.collections', 'account_listing_capture', 'CREATE TRIGGER account_listing_capture AFTER INSERT OR UPDATE OR DELETE ON shop.collections FOR EACH ROW EXECUTE FUNCTION shop.account_listing_capture_collection()'),
    ('shop.nft', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.nft FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.nft_order', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.nft_order FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.nft_event', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.nft_event FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.nft_contract', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.nft_contract FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.nft_watch_missing', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.nft_watch_missing FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.collections', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.collections FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.items', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.items FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.chain_cursor', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.chain_cursor FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.trades', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.trades FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.trade_assets', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.trade_assets FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.trade_assets_erc721', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.trade_assets_erc721 FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.trade_assets_erc20', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.trade_assets_erc20 FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.trade_assets_item', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.trade_assets_item FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.trade_chain_state', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.trade_chain_state FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.trade_event', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.trade_event FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.trade_cancellations', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.trade_cancellations FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.rental_event', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.rental_event FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('land_authz.index_cursor', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON land_authz.index_cursor FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('land_authz.token_right', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON land_authz.token_right FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('land_authz.authz_event', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON land_authz.authz_event FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('land_authz.estate_land', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON land_authz.estate_land FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.nft_last_sale', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.nft_last_sale FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.land_data', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.land_data FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.sale_publication', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.sale_publication FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.sale_covered_collection', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.sale_covered_collection FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.collection_projection', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.collection_projection FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.mirror_state', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.mirror_state FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.projection_write', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.projection_write FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.trades_mirror', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.trades_mirror FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.collection_event', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.collection_event FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.store_sale_line', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.store_sale_line FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('signatures.rentals', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON signatures.rentals FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('signatures.rental_listings', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON signatures.rental_listings FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('signatures.rental_assets', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON signatures.rental_assets FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('signatures.rental_periods', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON signatures.rental_periods FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.account_listing_state', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.account_listing_state FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.account_listing_venue', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.account_listing_venue FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.account_listing_pruned', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.account_listing_pruned FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.account_listing_fence', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.account_listing_fence FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.account_listing_capture', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.account_listing_capture FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.account_listing_commit_marker', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.account_listing_commit_marker FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.account_listing_token', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.account_listing_token FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.account_listing_offer', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.account_listing_offer FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.account_listing_missing', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.account_listing_missing FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.account_listing_network', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.account_listing_network FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.account_listing_todo', 'account_listing_online_reset', 'CREATE TRIGGER account_listing_online_reset BEFORE TRUNCATE ON shop.account_listing_todo FOR EACH STATEMENT EXECUTE FUNCTION shop.account_listing_guard_reset()'),
    ('shop.nft_contract', 'nft_contract_refold_owed_idx', 'CREATE INDEX IF NOT EXISTS nft_contract_refold_owed_idx ON shop.nft_contract (network) WHERE refold_owed AND backfill_from_block IS NULL')
    ) i(relation, object, ddl)
$$;

-- Online TRUNCATE would lose an open reader's rows and skip capture. An
-- offline reset stops capture in its own transaction (account_listing_stop),
-- drains readers and writers, then truncates with
-- shop.account_listing_offline_reset on, together with the table's own reset
-- setting if it has one; a new build follows. This guard sorts before every
-- other TRUNCATE trigger of the table, so its message comes first.
CREATE FUNCTION shop.account_listing_guard_reset() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF shop.account_listing_capturing() THEN
        RAISE EXCEPTION '% is not truncated while Account listing capture is on: stop it first (catalyst shop account-listings-stop, and ACCOUNT_LISTINGS=off on the index role), then truncate offline with shop.account_listing_offline_reset = on and the table''s own reset setting; a build follows',
            TG_RELID::regclass USING ERRCODE = '55000';
    END IF;
    IF current_setting('shop.account_listing_offline_reset', true) IS DISTINCT FROM 'on' THEN
        RAISE EXCEPTION '% is not truncated online: with Account readers and writers drained, set shop.account_listing_offline_reset = on, and the table''s own reset setting; a build follows',
            TG_RELID::regclass USING ERRCODE = '55000';
    END IF;
    RETURN NULL;
END
$$;

