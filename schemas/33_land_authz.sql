-- Catalyst v2: land_authz domain: the one fresh chain index. Who may deploy
-- to a parcel, folded from the LAND and Estate registries' logs.
--
-- Derived from catalyrst/crates/catalyrst-land-authz/migrations/0001..0002 as
-- the indexer (events.rs, indexer.rs) and the resolver (resolve.rs) use them,
-- with the squid joins removed: the old resolver read squid_marketplace.parcel
-- and .estate for coordinates, ownership and estate membership. Here the
-- coordinates are the token id (token_x/token_y), the owner is the latest
-- Transfer (its `account` is `to`) and estate membership is the Estate
-- registry's AddLand/RemoveLand logs, two topics the indexer adds. The
-- schema is created here (the old bootstrap script created it out of band);
-- every timestamp is `timestamp without time zone` UTC, block times are the
-- chain's unix seconds.
--
-- Readers use this index only after index_cursor.folded_block is set (a
-- completed full replay); until then the marketplace subgraph reader answers.

CREATE SCHEMA land_authz;

-- The log, append-only, keyed by the chain's own position.
CREATE TABLE land_authz.authz_event (
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    block_time bigint NOT NULL,
    token_address varchar(42) NOT NULL,
    kind text NOT NULL,
    token_id numeric(78,0),
    estate_id numeric(78,0),
    account varchar(42),
    operator varchar(42),
    approved boolean,
    -- A transfer's sender (the zero address for a mint) and transaction, for
    -- the activity's transfer leg; NULL on every other kind, and on a
    -- transfer indexed before they were kept until the indexer's repair
    -- reads them again.
    from_address varchar(42),
    tx_hash text,
    PRIMARY KEY (block_number, log_index),
    CONSTRAINT authz_event_kind_known CHECK (kind IN (
        'update_operator', 'approval', 'transfer', 'update_manager', 'approved_for_all', 'add_land', 'remove_land')),
    CONSTRAINT authz_event_token_address_lowercase CHECK (token_address = lower(token_address)),
    CONSTRAINT authz_event_estate_kinds_carry_estate CHECK ((kind IN ('add_land', 'remove_land')) = (estate_id IS NOT NULL))
);

-- The per-token legs of the fold: DISTINCT ON (token_address, token_id) ORDER BY block_number DESC, log_index DESC.
CREATE INDEX authz_event_token_idx ON land_authz.authz_event (token_address, token_id, block_number, log_index)
    WHERE token_id IS NOT NULL;
-- Scene-collaborator latest ownership/membership probes must skip approval
-- churn. The 1.041M-event profile reduces a hot parcel probe from 5.456 to
-- 0.211 ms p50; see METRICS.md, LAND collaborator history (2026-10-26).
CREATE INDEX authz_event_ownership_idx ON land_authz.authz_event
    (token_address, token_id, block_number, log_index)
    WHERE token_id IS NOT NULL AND kind IN ('transfer', 'add_land', 'remove_land');
-- One-time legacy timestamp repair selects at most 100 distinct blocks. This
-- due-set index avoids rescanning positive history on every repair pass
-- (92.880 to 0.075 ms p50 on the same fixture); it empties after repair.
CREATE INDEX authz_event_missing_time_idx ON land_authz.authz_event (block_number)
    WHERE block_time <= 0;
-- The activity's transfer leg: one wallet's transfers on each side, newest
-- first by time then position, as the activity merges them.
CREATE INDEX authz_event_transfer_to_idx ON land_authz.authz_event
    (account, block_time DESC, block_number DESC, log_index DESC)
    WHERE kind = 'transfer';
CREATE INDEX authz_event_transfer_from_idx ON land_authz.authz_event
    (from_address, block_time DESC, block_number DESC, log_index DESC)
    WHERE kind = 'transfer';
-- The transfers still without their sender or transaction: the repair's due
-- set and the leg's readiness probe. It empties once the repair is done.
CREATE INDEX authz_event_transfer_unrepaired_idx ON land_authz.authz_event (block_number)
    WHERE kind = 'transfer' AND (from_address IS NULL OR tx_hash IS NULL);
-- The account legs: DISTINCT ON (token_address, account, operator, kind).
CREATE INDEX authz_event_account_idx ON land_authz.authz_event (token_address, account, operator, kind, block_number, log_index)
    WHERE account IS NOT NULL AND operator IS NOT NULL;

-- LAND packs its signed coordinates into the two 128-bit halves of the token
-- id; the fold and the reverse lookups read coordinates the way the contract
-- wrote them.
CREATE FUNCTION land_authz.decode_coord(half numeric) RETURNS integer
LANGUAGE sql IMMUTABLE AS $$
  SELECT (CASE WHEN half >= 170141183460469231731687303715884105728::numeric
               THEN half - 340282366920938463463374607431768211456::numeric
               ELSE half END)::integer
$$;

CREATE FUNCTION land_authz.token_x(token_id numeric) RETURNS integer
LANGUAGE sql IMMUTABLE AS $$
  SELECT land_authz.decode_coord(div(token_id, 340282366920938463463374607431768211456::numeric))
$$;

CREATE FUNCTION land_authz.token_y(token_id numeric) RETURNS integer
LANGUAGE sql IMMUTABLE AS $$
  SELECT land_authz.decode_coord(mod(token_id, 340282366920938463463374607431768211456::numeric))
$$;

-- Per-token rights, derived: `operator` from the latest Approval,
-- `update_operator` from the latest UpdateOperator, `owner` from the latest
-- Transfer (which also clears both operators to NULL); an Approval or
-- UpdateOperator naming the zero address stores it, as the land-manager
-- subgraph does (a cleared leg).
-- x/y are NULL for estate tokens.
CREATE TABLE land_authz.token_right (
    token_address varchar(42) NOT NULL,
    token_id numeric(78,0) NOT NULL,
    x integer,
    y integer,
    owner varchar(42),
    operator varchar(42),
    update_operator varchar(42),
    updated_block bigint NOT NULL,
    updated_log integer NOT NULL,
    -- The token's first Transfer (its mint), by position in the log: the
    -- LAND "newest" order. A position, not a time: the block-time repair
    -- rewrites a time after the fold, never a position. Readers still take
    -- the time from the first Transfer itself, sought by token and position.
    minted_block bigint,
    minted_log integer,
    -- An estate's member count (estate_land), 0 for an estate with none and
    -- NULL on parcels; recomputed for every estate of the active registry by
    -- each fold that changes rights or memberships.
    estate_size integer,
    -- The time of the event at the position (its log's `block_time`), and
    -- the block that time is for. Readers take it only while that block is
    -- the row's `updated_block` and the time is positive, and read the log
    -- otherwise (the explorer map's `LANDS_SQL`). The fold writes both with
    -- the position; the land-authz pass fills, in batches, a row whose pair
    -- is not its position's or whose time is not positive
    -- (`indexer::fill_token_times`).
    updated_time bigint,
    updated_time_block bigint,
    PRIMARY KEY (token_address, token_id)
);

-- The parcel lookup by coordinates (parcel_subject, rights_batch over unnest).
CREATE INDEX token_right_xy_idx ON land_authz.token_right (x, y) WHERE x IS NOT NULL;
-- The reverse lookups of lands-permissions.
CREATE INDEX token_right_update_operator_idx ON land_authz.token_right (update_operator) WHERE update_operator IS NOT NULL;
CREATE INDEX token_right_operator_idx ON land_authz.token_right (operator) WHERE operator IS NOT NULL;
-- The parcels/estates an address owns (the worlds policy LAND leg).
CREATE INDEX token_right_owner_idx ON land_authz.token_right (token_address, owner) WHERE owner IS NOT NULL;
-- A registry's owned tokens newest first (the LAND "all" page's parcel stream),
-- and its owned estates with members (the estate stream): see token_rank.
CREATE INDEX token_right_owned_rank_idx ON land_authz.token_right (token_address, minted_block DESC NULLS LAST, token_id) WHERE owner IS NOT NULL;
CREATE INDEX token_right_estate_rank_idx ON land_authz.token_right (token_address, minted_block DESC NULLS LAST, token_id) WHERE owner IS NOT NULL AND estate_size > 0;

-- Estate membership, derived: the latest AddLand puts a LAND in an estate, a
-- later RemoveLand deletes the row.
CREATE TABLE land_authz.estate_land (
    land_token_id numeric(78,0) PRIMARY KEY,
    estate_token_id numeric(78,0) NOT NULL,
    updated_block bigint NOT NULL,
    updated_log integer NOT NULL
);

-- The parcels of an estate (parcels_updatable_by's estate branch, estate size).
CREATE INDEX estate_land_estate_idx ON land_authz.estate_land (estate_token_id);

-- Estate data documents, appended with the log they came from: the Estate
-- registry's CreateEstate and Update logs whose data parses as a version-0
-- document (the marketplace subgraph's buildData), with the name and
-- description it carries (NULL when absent). The latest row of an estate
-- names it; a document that does not parse writes no row. A reorg rewind
-- deletes the rows past its block, as it does the log's.
CREATE TABLE land_authz.estate_data_event (
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    token_address varchar(42) NOT NULL,
    estate_id numeric(78,0) NOT NULL,
    name text,
    description text,
    PRIMARY KEY (block_number, log_index),
    CONSTRAINT estate_data_event_token_address_lowercase CHECK (token_address = lower(token_address))
);

-- An estate's latest document: one index probe per dissolved-estate read.
CREATE INDEX estate_data_event_estate_idx ON land_authz.estate_data_event
    (token_address, estate_id, block_number DESC, log_index DESC);

-- Account-wide rights per registry: UpdateManager and ApprovalForAll
-- authorise an operator over everything an account holds in one contract.
CREATE TABLE land_authz.account_right (
    token_address varchar(42) NOT NULL,
    account varchar(42) NOT NULL,
    operator varchar(42) NOT NULL,
    kind text NOT NULL,
    is_approved boolean NOT NULL,
    updated_block bigint NOT NULL,
    updated_log integer NOT NULL,
    PRIMARY KEY (token_address, account, operator, kind),
    CONSTRAINT account_right_kind_known CHECK (kind IN ('update_manager', 'approved_for_all'))
);

-- The grant legs (account_grants) and their reverse.
CREATE INDEX account_right_account_idx ON land_authz.account_right (account, token_address, kind) WHERE is_approved;
CREATE INDEX account_right_operator_idx ON land_authz.account_right (operator, kind) WHERE is_approved;

-- Durable progress per network: `last_block` advances per inserted chunk,
-- `folded_block` is the publish marker (set only after the three folds
-- committed on a row whose full replay ran); a repair scan rewinds it.
-- `last_block_hash` is the hash `last_block` had when it was indexed (NULL
-- until recorded). `checkpoint_block`/`checkpoint_hash` is an indexed block
-- 128 to 256 blocks below `last_block` and its hash (NULL until a pass
-- verifies the cursor hash). A pass whose cursor block hash changed rewinds
-- to the checkpoint if the chain still has its hash, else to the start
-- block, deletes the log past it and refolds.
CREATE TABLE land_authz.index_cursor (
    network text PRIMARY KEY,
    land_registry varchar(42) NOT NULL,
    estate_registry varchar(42) NOT NULL,
    last_block bigint NOT NULL,
    folded_block bigint,
    folded_block_hash text,
    folded_at timestamp without time zone,
    full_replay_started boolean NOT NULL DEFAULT false,
    -- Set only after the indexer repairs legacy missing block timestamps.
    history_timestamps_ready boolean NOT NULL DEFAULT false,
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    last_block_hash text,
    checkpoint_block bigint,
    checkpoint_hash text,
    -- Raised in the statement of every write that changes the log other than
    -- by appending past the cursor (a reorg or replay rewind, the block-time
    -- repair): between two raises, a change to what the folds publish moves
    -- the newest folded event instead.
    rewrites bigint NOT NULL DEFAULT 0,
    CONSTRAINT index_cursor_network_known CHECK (network IN ('ethereum-mainnet', 'ethereum-sepolia')),
    CONSTRAINT index_cursor_folded_within_indexed CHECK (folded_block IS NULL OR folded_block <= last_block)
);

-- The rank data the folds keep on token_right (minted_*, estate_size) and its
-- totals, with the history that produced them: a reader ranks by them only
-- while the row names its cursor's registries and its `rewrites`, folded
-- (`ranked_through`) at or past the published `folded_block` with no event
-- past that block, and otherwise reads as before.
-- A fold writes the row in its own transaction, never index_cursor, whose
-- walk, publication and block-time repair do not wait on a fold.
CREATE TABLE land_authz.token_rank (
    network text PRIMARY KEY,
    land_registry varchar(42) NOT NULL,
    estate_registry varchar(42) NOT NULL,
    rewrites bigint NOT NULL,
    ranked_through bigint,
    owned_parcels bigint NOT NULL,
    owned_nonempty_estates bigint NOT NULL
);
-- An existing installation's rank, from the columns its migration step
-- backfilled: the cursor's identity and the counts.
INSERT INTO land_authz.token_rank
    (network, land_registry, estate_registry, rewrites, ranked_through, owned_parcels, owned_nonempty_estates)
SELECT c.network, c.land_registry, c.estate_registry, c.rewrites, c.folded_block,
       (SELECT count(*) FROM land_authz.token_right r WHERE r.token_address = c.land_registry AND r.owner IS NOT NULL),
       (SELECT count(*) FROM land_authz.token_right r
         WHERE r.token_address = c.estate_registry AND r.owner IS NOT NULL AND r.estate_size > 0)
FROM land_authz.index_cursor c;

-- Ordered membership of the LAND name page. The two folds publish independently.
-- A name can precede its right; a right can exist without any metadata.
CREATE TABLE land_authz.token_name_rank (
    token_address varchar(42) NOT NULL,
    token_id numeric(78,0) NOT NULL,
    name text,
    long_order bigint,
    owned boolean NOT NULL DEFAULT false,
    nonempty boolean NOT NULL DEFAULT false,
    PRIMARY KEY (token_address, token_id)
);

-- LAND metadata has no protocol length bound. Oversize values stay out of B-tree
-- keys. Their ordinal uses the same collation and is set by the name writer.
CREATE INDEX token_name_owned_idx ON land_authz.token_name_rank (token_address, name ASC NULLS LAST, token_id)
    WHERE owned AND (name IS NULL OR octet_length(name) <= 2000);
CREATE INDEX token_name_estate_idx ON land_authz.token_name_rank (token_address, name ASC NULLS LAST, token_id)
    WHERE owned AND nonempty AND (name IS NULL OR octet_length(name) <= 2000);
CREATE INDEX token_name_long_idx ON land_authz.token_name_rank (token_address, long_order, token_id)
    WHERE owned AND octet_length(name) > 2000;
CREATE INDEX token_name_long_estate_idx ON land_authz.token_name_rank (token_address, long_order, token_id)
    WHERE owned AND nonempty AND octet_length(name) > 2000;
-- The name writer's probes: every oversize name of a registry by ordinal,
-- owned or not, so a name that precedes its right is already placed.
CREATE INDEX token_name_long_writer_idx ON land_authz.token_name_rank (token_address, long_order)
    WHERE octet_length(name) > 2000;

-- The rank's installation marker and the oversize names' writer row. Its one
-- row is created with the rank. Every statement that can change the rank
-- requires it visible, so a repeatable-read writer whose snapshot predates the
-- installation retries with a fresh one. Every writer that places an oversize
-- name also updates it, so a writer whose snapshot misses a newer placement
-- retries too.
CREATE TABLE land_authz.long_name_writer (
    singleton boolean PRIMARY KEY CHECK (singleton)
);
INSERT INTO land_authz.long_name_writer (singleton) VALUES (true);

-- Folds can visit the same keys in opposite orders. Acquire one lock
-- before either source statement locks its first token. Readers never
-- take the writer lock. A snapshot that cannot see the installation marker
-- cannot see the rank rows its row triggers would write either.
CREATE FUNCTION land_authz.lock_name_rank_writer() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_advisory_xact_lock(hashtextextended('land_authz.token_name_rank', 0));
    IF NOT EXISTS (SELECT 1 FROM land_authz.long_name_writer) THEN
        RAISE EXCEPTION 'the LAND name rank is newer than this transaction''s snapshot'
            USING ERRCODE = 'serialization_failure', HINT = 'Retry the transaction.';
    END IF;
    RETURN NULL;
END;
$$;

CREATE TRIGGER lock_right_name_rank BEFORE INSERT OR DELETE OR TRUNCATE OR UPDATE OF token_address, token_id, owner, estate_size ON land_authz.token_right
    FOR EACH STATEMENT EXECUTE FUNCTION land_authz.lock_name_rank_writer();
CREATE TRIGGER lock_metadata_name_rank BEFORE INSERT OR DELETE OR TRUNCATE OR UPDATE OF token_address, token_id, name ON shop.land_data
    FOR EACH STATEMENT EXECUTE FUNCTION land_authz.lock_name_rank_writer();

CREATE FUNCTION land_authz.rank_right_for_name() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'TRUNCATE' THEN
        UPDATE land_authz.token_name_rank SET owned = false, nonempty = false WHERE owned;
        DELETE FROM land_authz.token_name_rank WHERE NOT owned AND name IS NULL;
        RETURN NULL;
    END IF;
    IF TG_OP = 'UPDATE' AND (OLD.token_address, OLD.token_id, OLD.owner IS NOT NULL, OLD.estate_size > 0)
          IS NOT DISTINCT FROM (NEW.token_address, NEW.token_id, NEW.owner IS NOT NULL, NEW.estate_size > 0) THEN
        RETURN NULL;
    END IF;
    IF TG_OP = 'DELETE' OR (TG_OP = 'UPDATE' AND
        (OLD.token_address, OLD.token_id) <> (NEW.token_address, NEW.token_id)) THEN
        UPDATE land_authz.token_name_rank SET owned = false, nonempty = false
        WHERE token_address = OLD.token_address AND token_id = OLD.token_id;
        DELETE FROM land_authz.token_name_rank WHERE token_address = OLD.token_address
            AND token_id = OLD.token_id AND NOT owned AND name IS NULL;
    END IF;
    IF TG_OP <> 'DELETE' THEN
        INSERT INTO land_authz.token_name_rank (token_address, token_id, owned, nonempty)
        VALUES (NEW.token_address, NEW.token_id, NEW.owner IS NOT NULL, NEW.owner IS NOT NULL AND COALESCE(NEW.estate_size > 0, false))
        ON CONFLICT (token_address, token_id) DO UPDATE SET owned = EXCLUDED.owned, nonempty = EXCLUDED.nonempty;
        IF NEW.owner IS NULL THEN
            DELETE FROM land_authz.token_name_rank WHERE token_address = NEW.token_address
                AND token_id = NEW.token_id AND NOT owned AND name IS NULL;
        END IF;
    END IF;
    RETURN NULL;
END;
$$;

CREATE FUNCTION land_authz.rank_land_name() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'TRUNCATE' THEN
        UPDATE land_authz.token_name_rank SET name = NULL, long_order = NULL WHERE name IS NOT NULL;
        DELETE FROM land_authz.token_name_rank WHERE NOT owned AND name IS NULL;
        RETURN NULL;
    END IF;
    IF TG_OP = 'UPDATE' AND (OLD.token_address, OLD.token_id, OLD.name)
          IS NOT DISTINCT FROM (NEW.token_address, NEW.token_id, NEW.name) THEN
        RETURN NULL;
    END IF;
    IF TG_OP = 'DELETE' OR (TG_OP = 'UPDATE' AND
        (OLD.token_address, OLD.token_id) <> (NEW.token_address, NEW.token_id)) THEN
        UPDATE land_authz.token_name_rank SET name = NULL, long_order = NULL
        WHERE token_address = OLD.token_address AND token_id = OLD.token_id;
        DELETE FROM land_authz.token_name_rank WHERE token_address = OLD.token_address
            AND token_id = OLD.token_id AND NOT owned AND name IS NULL;
    END IF;
    IF TG_OP <> 'DELETE' THEN
        -- A changed name loses its ordinal here, before either statement
        -- batch of an upsert places names against the others' ordinals.
        INSERT INTO land_authz.token_name_rank (token_address, token_id, name)
        VALUES (NEW.token_address, NEW.token_id, NEW.name)
        ON CONFLICT (token_address, token_id) DO UPDATE SET name = EXCLUDED.name,
            long_order = CASE WHEN land_authz.token_name_rank.name IS NOT DISTINCT FROM EXCLUDED.name
                              THEN land_authz.token_name_rank.long_order END;
        IF NEW.name IS NULL THEN
            DELETE FROM land_authz.token_name_rank WHERE token_address = NEW.token_address
                AND token_id = NEW.token_id AND NOT owned AND name IS NULL;
        END IF;
    END IF;
    RETURN NULL;
END;
$$;

-- Oversize names order by ordinals 2^32 apart: equal names share one, and
-- the reader breaks ties by token id. A registry respaces by name, or keeping
-- its order without comparing names when a gap has run out.
CREATE FUNCTION land_authz.respace_long_names(registry varchar, by_name boolean) RETURNS void
LANGUAGE plpgsql AS $$
BEGIN
    IF by_name THEN
        UPDATE land_authz.token_name_rank r SET long_order = o.position
        FROM (SELECT token_id, dense_rank() OVER (ORDER BY name) * 4294967296 AS position
              FROM land_authz.token_name_rank
              WHERE token_address = registry AND octet_length(name) > 2000) o
        WHERE r.token_address = registry AND r.token_id = o.token_id AND r.long_order IS DISTINCT FROM o.position;
    ELSE
        UPDATE land_authz.token_name_rank r SET long_order = o.position
        FROM (SELECT token_id, dense_rank() OVER (ORDER BY long_order) * 4294967296 AS position
              FROM land_authz.token_name_rank
              WHERE token_address = registry AND octet_length(name) > 2000 AND long_order IS NOT NULL) o
        WHERE r.token_address = registry AND r.token_id = o.token_id AND r.long_order IS DISTINCT FROM o.position;
    END IF;
END;
$$;

-- Place one oversize name, its ordinal cleared, among its registry's others:
-- a binary search over the ordinals (one index seek and one comparison in the
-- column's collation per step, 63 at most), then an equal name's ordinal or
-- one between its neighbours. Only a gap with no integer left respaces.
CREATE FUNCTION land_authz.place_long_name(registry varchar, id numeric) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE
    spacing constant bigint := 4294967296;
    ceiling constant bigint := 4611686018427387904;
    x text;
    lo bigint;
    hi bigint;
    mid bigint;
    probe_order bigint;
    probe_name text;
    succ_order bigint;
    succ_name text;
    pred_order bigint;
    pos bigint;
    respaced boolean := false;
BEGIN
    SELECT r.name INTO x FROM land_authz.token_name_rank r WHERE r.token_address = registry AND r.token_id = id;
    LOOP
        SELECT min(r.long_order), max(r.long_order) INTO lo, hi FROM land_authz.token_name_rank r
        WHERE r.token_address = registry AND octet_length(r.name) > 2000;
        IF lo IS NULL THEN
            pos := spacing;
            EXIT;
        END IF;
        -- Ordinals below lo sort before x, ordinals above hi at or after it.
        succ_order := NULL;
        succ_name := NULL;
        WHILE lo <= hi LOOP
            mid := lo + (hi - lo) / 2;
            probe_order := NULL;
            SELECT r.long_order, r.name INTO probe_order, probe_name FROM land_authz.token_name_rank r
            WHERE r.token_address = registry AND octet_length(r.name) > 2000 AND r.long_order >= mid
            ORDER BY r.long_order LIMIT 1;
            IF probe_order IS NULL OR probe_order > hi THEN
                hi := mid - 1;
            ELSIF probe_name < x THEN
                lo := probe_order + 1;
            ELSE
                succ_order := probe_order;
                succ_name := probe_name;
                hi := mid - 1;
            END IF;
        END LOOP;
        SELECT max(r.long_order) INTO pred_order FROM land_authz.token_name_rank r
        WHERE r.token_address = registry AND octet_length(r.name) > 2000
          AND r.long_order < COALESCE(succ_order, ceiling + 1);
        IF succ_name = x THEN
            pos := succ_order;
            EXIT;
        ELSIF succ_order IS NULL THEN
            pos := pred_order + spacing;
            EXIT WHEN pos <= ceiling;
        ELSIF pred_order IS NULL THEN
            pos := succ_order / 2;
            EXIT WHEN pos >= 1;
        ELSIF succ_order - pred_order >= 2 THEN
            pos := pred_order + (succ_order - pred_order) / 2;
            EXIT;
        END IF;
        IF respaced THEN
            RAISE EXCEPTION 'no ordinal left for an oversize LAND name in %', registry;
        END IF;
        PERFORM land_authz.respace_long_names(registry, false);
        respaced := true;
    END LOOP;
    UPDATE land_authz.token_name_rank SET long_order = pos WHERE token_address = registry AND token_id = id;
END;
$$;

-- Order the oversize names a statement wrote in one registry, each without an
-- ordinal, including names with no right yet: one by one, or by one ranking
-- by name when they are more
-- than 256 and than a quarter of the registry's oversize names, so each
-- written name costs a bounded number of comparisons either way. Deleting or
-- shortening a name leaves the other ordinals in place.
CREATE FUNCTION land_authz.order_written_long_names(registry varchar, ids numeric[]) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE
    id numeric;
    existing bigint;
BEGIN
    UPDATE land_authz.long_name_writer SET singleton = true WHERE singleton;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'the oversize LAND name order is newer than this transaction''s snapshot'
            USING ERRCODE = 'serialization_failure', HINT = 'Retry the transaction.';
    END IF;
    IF cardinality(ids) > 256 THEN
        SELECT count(*) INTO existing FROM land_authz.token_name_rank
        WHERE token_address = registry AND octet_length(name) > 2000;
        IF cardinality(ids) * 4 > existing THEN
            PERFORM land_authz.respace_long_names(registry, true);
            RETURN;
        END IF;
    END IF;
    FOREACH id IN ARRAY ids LOOP
        PERFORM land_authz.place_long_name(registry, id);
    END LOOP;
END;
$$;

-- The statement's batch: every key it wrote whose rank row holds an
-- oversize name without an ordinal. The row trigger clears the ordinal of
-- every name it changes, a key moved onto an equal name included.
CREATE FUNCTION land_authz.order_long_names() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    batch record;
BEGIN
    FOR batch IN
        SELECT n.token_address, array_agg(n.token_id ORDER BY n.token_id) AS ids
        FROM written n JOIN land_authz.token_name_rank r USING (token_address, token_id)
        WHERE octet_length(r.name) > 2000 AND r.long_order IS NULL
        GROUP BY n.token_address ORDER BY n.token_address
    LOOP
        PERFORM land_authz.order_written_long_names(batch.token_address, batch.ids);
    END LOOP;
    RETURN NULL;
END;
$$;

CREATE TRIGGER rank_right_for_name AFTER INSERT OR UPDATE OR DELETE ON land_authz.token_right
    FOR EACH ROW EXECUTE FUNCTION land_authz.rank_right_for_name();
CREATE TRIGGER clear_rights_for_name AFTER TRUNCATE ON land_authz.token_right
    FOR EACH STATEMENT EXECUTE FUNCTION land_authz.rank_right_for_name();
CREATE TRIGGER rank_land_name AFTER INSERT OR UPDATE OR DELETE ON shop.land_data
    FOR EACH ROW EXECUTE FUNCTION land_authz.rank_land_name();
CREATE TRIGGER land_data_offline_truncate BEFORE TRUNCATE ON shop.land_data
    FOR EACH STATEMENT EXECUTE FUNCTION shop.refuse_online_truncate();
CREATE TRIGGER clear_land_names AFTER TRUNCATE ON shop.land_data
    FOR EACH STATEMENT EXECUTE FUNCTION land_authz.rank_land_name();

CREATE TRIGGER order_inserted_long_names AFTER INSERT ON shop.land_data
    REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION land_authz.order_long_names();
CREATE TRIGGER order_updated_long_names AFTER UPDATE ON shop.land_data
    REFERENCING NEW TABLE AS written FOR EACH STATEMENT EXECUTE FUNCTION land_authz.order_long_names();

-- Both source triggers are installed before seeding the new table. The migration
-- holds their relation locks through commit, including the initial copy.
INSERT INTO land_authz.token_name_rank (token_address, token_id, name, long_order, owned, nonempty)
SELECT token_address, token_id, d.name, o.position, r.owner IS NOT NULL, r.owner IS NOT NULL AND COALESCE(r.estate_size > 0, false)
FROM land_authz.token_right r FULL JOIN shop.land_data d USING (token_address, token_id)
LEFT JOIN (
    SELECT token_address, token_id, dense_rank() OVER (PARTITION BY token_address ORDER BY name) * 4294967296 AS position
    FROM shop.land_data WHERE octet_length(name) > 2000
) o USING (token_address, token_id)
WHERE r.owner IS NOT NULL OR d.name IS NOT NULL;

-- Retain the published header identity while later windows advance the walk.
CREATE OR REPLACE FUNCTION land_authz.remember_folded_block_hash() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    NEW.folded_block_hash := CASE WHEN NEW.folded_block IS NOT NULL THEN NEW.last_block_hash END;
    RETURN NEW;
END;
$$;

CREATE TRIGGER remember_folded_block_hash
BEFORE UPDATE OF folded_block ON land_authz.index_cursor
FOR EACH ROW EXECUTE FUNCTION land_authz.remember_folded_block_hash();

-- A TRUNCATE is not MVCC-safe: a read whose snapshot predates it sees the
-- folded rights vanish while the cursor still publishes them, and the next
-- fold folds only past the cursor, so it never restores them. A TRUNCATE of
-- the folded rights is therefore an offline reset only: refused unless the
-- session sets `land_authz.offline_reset = on`, with the readers and the
-- LAND index writer stopped. A permitted reset unpublishes every cursor
-- (`folded_block` NULL: the next fold rebuilds every right from the log,
-- then publishes) and raises `rewrites`, as a replay does, so a reader keyed
-- on the cursor (the rank, the Shop's LAND on-sale offers) reads as before
-- until the rebuilt rights are published. A pass that folded before the
-- reset publishes nothing: its publication requires the `rewrites` it read
-- with its fold's lower bound. Restart the writer, and reopen reads once the
-- cursor is published again.
CREATE FUNCTION land_authz.refuse_online_truncate() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF current_setting('land_authz.offline_reset', true) IS DISTINCT FROM 'on' THEN
        RAISE EXCEPTION 'TRUNCATE of %.% is an offline reset: stop the readers and the LAND index writer and set land_authz.offline_reset = on; then restart the writer and reopen reads once the cursor is published again', TG_TABLE_SCHEMA, TG_TABLE_NAME;
    END IF;
    RETURN NULL;
END;
$$;

CREATE FUNCTION land_authz.unpublish_reset_rights() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    UPDATE land_authz.index_cursor SET folded_block = NULL, rewrites = rewrites + 1;
    RETURN NULL;
END;
$$;

CREATE TRIGGER token_right_offline_truncate BEFORE TRUNCATE ON land_authz.token_right
FOR EACH STATEMENT EXECUTE FUNCTION land_authz.refuse_online_truncate();
CREATE TRIGGER token_right_reset AFTER TRUNCATE ON land_authz.token_right
FOR EACH STATEMENT EXECUTE FUNCTION land_authz.unpublish_reset_rights();
CREATE TRIGGER estate_land_offline_truncate BEFORE TRUNCATE ON land_authz.estate_land
FOR EACH STATEMENT EXECUTE FUNCTION land_authz.refuse_online_truncate();
CREATE TRIGGER estate_land_reset AFTER TRUNCATE ON land_authz.estate_land
FOR EACH STATEMENT EXECUTE FUNCTION land_authz.unpublish_reset_rights();
CREATE TRIGGER account_right_offline_truncate BEFORE TRUNCATE ON land_authz.account_right
FOR EACH STATEMENT EXECUTE FUNCTION land_authz.refuse_online_truncate();
CREATE TRIGGER account_right_reset AFTER TRUNCATE ON land_authz.account_right
FOR EACH STATEMENT EXECUTE FUNCTION land_authz.unpublish_reset_rights();

-- Bounded scene-footprint probes use token_right_xy_idx and authz_event_ownership_idx.
-- The source deployment must have passed signed-entity validation (including its
-- 15-minute future bound). Subtracting that allowance prevents a pre-transfer
-- deployment from outliving the transfer, including an away-and-back transfer.
-- Fresh published ownership remains usable while unrelated events ingest.
-- Any relevant event newer than that fold denies the affected footprint until
-- folded, including membership changes that could hide a new estate subject.
-- This uses the immutable signed timestamp, never import/resync/arrival time.
-- A valid deployment too close to a transfer needs a later deployment; waiting
-- cannot make its fixed timestamp eligible.
CREATE FUNCTION land_authz.scene_collaborators_current(
    configured_network text, configured_land text, configured_estate text,
    pointers text[], entity_timestamp timestamp without time zone
) RETURNS boolean LANGUAGE sql STABLE AS $$
  WITH ready AS (
    SELECT folded_block FROM land_authz.index_cursor
    WHERE network = configured_network
      AND land_registry = configured_land AND estate_registry = configured_estate
      AND full_replay_started AND history_timestamps_ready
      AND folded_block IS NOT NULL
      AND folded_at BETWEEN timezone('UTC', now()) - interval '30 minutes'
                        AND timezone('UTC', now())
  ), parcels AS (
    SELECT p.pointer, t.token_id, t.owner, el.estate_token_id, et.owner AS estate_owner
    FROM unnest(pointers) AS p(pointer)
    LEFT JOIN land_authz.token_right t
      ON t.token_address = configured_land
     AND t.x = CASE WHEN p.pointer ~ '^-?[0-9]{1,9},-?[0-9]{1,9}$'
                        THEN split_part(p.pointer, ',', 1)::integer END
     AND t.y = CASE WHEN p.pointer ~ '^-?[0-9]{1,9},-?[0-9]{1,9}$'
                        THEN split_part(p.pointer, ',', 2)::integer END
     AND p.pointer = t.x::text || ',' || t.y::text
    LEFT JOIN land_authz.estate_land el ON el.land_token_id = t.token_id
    LEFT JOIN land_authz.token_right et
      ON et.token_address = configured_estate AND et.token_id = el.estate_token_id
  )
  SELECT COALESCE(
    entity_timestamp > timestamp '1970-01-01'
    AND entity_timestamp <= timezone('UTC', now())
    AND cardinality(pointers) > 0 AND EXISTS (SELECT 1 FROM ready)
    AND (SELECT bool_and(COALESCE(
      p.token_id IS NOT NULL AND p.owner IS NOT NULL
      AND p.owner <> '0x0000000000000000000000000000000000000000'
      AND ((p.owner = configured_estate) = (p.estate_token_id IS NOT NULL))
      AND lt.block_number <= (SELECT folded_block FROM ready)
      AND lt.block_time > 0
      AND lt.block_time < extract(epoch FROM entity_timestamp - interval '15 minutes')
      AND (membership.block_number IS NULL OR (
        membership.block_number <= (SELECT folded_block FROM ready)
        AND membership.block_time > 0
        AND membership.block_time < extract(epoch FROM entity_timestamp - interval '15 minutes')))
      AND (p.estate_token_id IS NULL OR (
        p.estate_owner IS NOT NULL
        AND p.estate_owner <> '0x0000000000000000000000000000000000000000'
        AND et.block_number <= (SELECT folded_block FROM ready)
        AND et.block_time > 0
        AND et.block_time < extract(epoch FROM entity_timestamp - interval '15 minutes')))
    , false)) FROM parcels p
    LEFT JOIN LATERAL (
      SELECT block_number, block_time FROM land_authz.authz_event
      WHERE token_address = configured_land AND token_id = p.token_id AND kind = 'transfer'
      ORDER BY block_number DESC, log_index DESC LIMIT 1
    ) lt ON true
    LEFT JOIN LATERAL (
      SELECT block_number, block_time FROM land_authz.authz_event
      WHERE token_address = configured_estate AND token_id = p.token_id
        AND kind IN ('add_land', 'remove_land')
      ORDER BY block_number DESC, log_index DESC LIMIT 1
    ) membership ON true
    LEFT JOIN LATERAL (
      SELECT block_number, block_time FROM land_authz.authz_event
      WHERE token_address = configured_estate AND token_id = p.estate_token_id AND kind = 'transfer'
      ORDER BY block_number DESC, log_index DESC LIMIT 1
    ) et ON true), false)
$$;
