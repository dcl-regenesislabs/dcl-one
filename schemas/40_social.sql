-- Catalyst v2: social domain: friendships, blocks, mutes, private calls,
-- communities (members, bans, requests, places, posts, thumbnails, voice
-- presence), scene and platform moderation (the comms-gatekeeper tables),
-- notifications with explicit delivery state, subscriptions, badges,
-- referral and the translation cache.
--
-- Designed from the workload, not copied: the old bundle's five databases
-- (communities, its unused twin social_rpc, comms_gatekeeper, notifications,
-- badges, media) collapse into ONE schema.
-- Sources: catalyrst/crates/catalyrst-social-service/migrations 0001..0013,
-- catalyrst-comms/migrations 0001..0009, catalyrst-notifications/migrations
-- 0001..0008, catalyrst-badges/migrations 0001..0005,
-- catalyrst-media/migrations 0001.
--
-- Conventions: wallet addresses are lowercase 0x + 40 hex text
-- (src/social/identity.rs::Address binds and decodes them); community ids are
-- uuid; place ids are the places catalogue text id or a world name; every
-- timestamp column is `timestamp without time zone` holding UTC (the pool pins
-- TimeZone=UTC); the current time is always a bind parameter, never in an
-- index predicate. No FK crosses a schema (community_places.place_id,
-- scene_*.place_id name explore/worlds rows and reconcile on read).
--
-- Domain agents append ONLY inside the four `-- ==== section: ... ====`
-- blocks at the end (communities federation log, comms MLS, notification
-- producers, badges seed), after re-reading this file.

CREATE SCHEMA social;

-- ── settings ───────────────────────────────────────────────────────────────

-- One row per wallet that changed a setting; an absent row means the
-- defaults (the read path COALESCEs). Merges social_settings (social-rpc) and
-- private_messages_privacy (gatekeeper): one fact, one row.
CREATE TABLE social.user_settings (
    address text NOT NULL,
    private_messages_privacy text NOT NULL DEFAULT 'only_friends',
    blocked_users_messages_visibility text NOT NULL DEFAULT 'show_messages',
    show_situation_reactions text NOT NULL DEFAULT 'show',
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT user_settings_pkey PRIMARY KEY (address),
    CONSTRAINT user_settings_private_messages_privacy_check
        CHECK (private_messages_privacy IN ('only_friends', 'all')),
    CONSTRAINT user_settings_blocked_visibility_check
        CHECK (blocked_users_messages_visibility IN ('show_messages', 'do_not_show_messages')),
    CONSTRAINT user_settings_situation_reactions_check
        CHECK (show_situation_reactions IN ('show', 'hide'))
);

-- Fixed-window mutation counters: at most two atomic keyed increments per
-- attempt (actor, then pair). Expiry is set only by the first increment. NULL
-- records Redis's persistent key after a failed first EXPIRE. The expiry/key
-- index serves bounded 1000-row cleanup; no profile or friendship FK applies.
-- UTC Unix milliseconds preserve the signed-64 Redis TTL range, which exceeds
-- PostgreSQL timestamp range. The database clock supplies production time.
CREATE TABLE social.friendship_mutation_limits (
    key text NOT NULL,
    attempts bigint NOT NULL,
    expires_at_ms bigint,
    CONSTRAINT friendship_mutation_limits_pkey PRIMARY KEY (key),
    CONSTRAINT friendship_mutation_limits_attempts_check CHECK (attempts > 0)
);
CREATE INDEX friendship_mutation_limits_expiry_idx
    ON social.friendship_mutation_limits (expires_at_ms, key) WHERE expires_at_ms IS NOT NULL;

-- Legacy registry minimal-profile cache. One shared fact per exact source
-- cache key: single reads use the requested pointer; batch fills use public
-- avatar.userId. Expiry is600s after last successful upsert; no negative entries
-- or content-write invalidation. Bounded expiry work orders this index.
CREATE TABLE social.registry_profile_cache (
    profile_key text NOT NULL PRIMARY KEY,
    profile jsonb NOT NULL,
    expires_at timestamp without time zone NOT NULL,
    CONSTRAINT registry_profile_cache_object CHECK(jsonb_typeof(profile)='object')
);
CREATE INDEX registry_profile_cache_expiry_idx
    ON social.registry_profile_cache(expires_at,profile_key);


-- ── friendships ────────────────────────────────────────────────────────────

-- One canonical row per unordered pair. last_action/last_actor/last_action_at
-- are the projection of the latest friendship_actions row and is_active the
-- projection of that (accept => true, everything else => false); all four
-- move in the same statement as the action insert (rpc db.rs
-- apply_friendship_action), so the pending-request state is a keyed column,
-- not a re-derivation over the history.
CREATE TABLE social.friendships (
    id uuid NOT NULL,
    address_requester text NOT NULL,
    address_requested text NOT NULL,
    is_active boolean NOT NULL DEFAULT false,
    last_action text NOT NULL,
    last_actor text NOT NULL,
    last_action_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT friendships_pkey PRIMARY KEY (id),
    CONSTRAINT friendships_not_self_check CHECK (address_requester <> address_requested),
    CONSTRAINT friendships_last_action_check
        CHECK (last_action IN ('request', 'accept', 'cancel', 'reject', 'delete', 'block')),
    CONSTRAINT friendships_last_actor_check CHECK (last_actor IN (address_requester, address_requested)),
    CONSTRAINT friendships_active_projection_check CHECK (is_active = (last_action = 'accept'))
);

-- The unordered pair is unique (the 0009 race fix); the insert conflicts on
-- these two expressions and the pair status probe is written on them.
CREATE UNIQUE INDEX friendships_unordered_pair_uidx
    ON social.friendships (LEAST(address_requester, address_requested),
                           GREATEST(address_requester, address_requested));
-- Every friends read is `address_requester = $me OR address_requested = $me`
-- (friends list, mutual friends, counts): one arm each, bitmap OR.
CREATE INDEX friendships_requester_idx ON social.friendships (address_requester);
CREATE INDEX friendships_requested_idx ON social.friendships (address_requested);
-- The pending requests received/sent by a wallet (`last_action = 'request'
-- AND (arm = $me) AND last_actor <>/= $me ORDER BY last_action_at DESC, id
-- DESC`): one arm each over the pending rows only, so the page and its total
-- are bounded by the wallet's pending count, not its degree.
CREATE INDEX friendships_pending_requester_idx
    ON social.friendships (address_requester, last_action_at DESC, id DESC) WHERE last_action = 'request';
CREATE INDEX friendships_pending_requested_idx
    ON social.friendships (address_requested, last_action_at DESC, id DESC) WHERE last_action = 'request';

-- Append-only history; the latest row per friendship is the status.
CREATE TABLE social.friendship_actions (
    id uuid NOT NULL,
    friendship_id uuid NOT NULL REFERENCES social.friendships (id) ON DELETE CASCADE,
    action text NOT NULL,
    acting_user text NOT NULL,
    metadata json,
    "timestamp" timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT friendship_actions_pkey PRIMARY KEY (id),
    CONSTRAINT friendship_actions_action_check
        CHECK (action IN ('request', 'accept', 'cancel', 'reject', 'delete', 'block'))
);

-- The "last action" lateral of the status probes and the request message
-- lookup of a pending-requests page row.
CREATE INDEX friendship_actions_friendship_time_idx
    ON social.friendship_actions (friendship_id, "timestamp" DESC, id DESC);

-- Directional: A blocking B is not B blocking A.
CREATE TABLE social.blocks (
    blocker_address text NOT NULL,
    blocked_address text NOT NULL,
    blocked_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT blocks_pkey PRIMARY KEY (blocker_address, blocked_address),
    CONSTRAINT blocks_not_self_check CHECK (blocker_address <> blocked_address)
);

-- "Who blocked me" (GetBlockingStatus) and the per-row blocked_by EXISTS.
CREATE INDEX blocks_blocked_idx ON social.blocks (blocked_address);

CREATE TABLE social.user_mutes (
    muter_address text NOT NULL,
    muted_address text NOT NULL,
    muted_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT user_mutes_pkey PRIMARY KEY (muter_address, muted_address),
    CONSTRAINT user_mutes_not_self_check CHECK (muter_address <> muted_address)
);

CREATE TABLE social.friend_messages (
    id bigint GENERATED ALWAYS AS IDENTITY,
    sender_address text NOT NULL,
    recipient_address text NOT NULL,
    body text NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT friend_messages_pkey PRIMARY KEY (id),
    CONSTRAINT friend_messages_not_self_check CHECK (sender_address <> recipient_address)
);

-- The conversation page (`created_at < $before ORDER BY created_at DESC, id
-- DESC LIMIT n`) and its count, written on the pair expressions so one index
-- serves both directions.
CREATE INDEX friend_messages_pair_idx
    ON social.friend_messages (LEAST(sender_address, recipient_address),
                               GREATEST(sender_address, recipient_address),
                               created_at DESC, id DESC);

-- ── private voice calls ────────────────────────────────────────────────────

-- The call; its LiveKit room is 'voice-chat-private-' || id. A pending call (no
-- participant rows) keeps its parties busy until the expiry sweep deletes it,
-- including after PRIVATE_VOICE_CHAT_EXPIRATION_TIME. An accepted call lives until ended.
CREATE TABLE social.private_voice_chats (
    id uuid NOT NULL,
    caller_address text NOT NULL,
    callee_address text NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT private_voice_chats_pkey PRIMARY KEY (id),
    CONSTRAINT private_voice_chats_no_self_call_check CHECK (caller_address <> callee_address)
);

-- Pending creation serializes both normalized wallets with transaction advisory
-- locks before probing rows without participants. A media row may coexist with
-- a pending call; caller/callee UNIQUEs would incorrectly forbid that history.

-- The expiry sweep and the admin "active calls" read.
CREATE INDEX private_voice_chats_created_idx ON social.private_voice_chats (created_at);

-- Presence in the call room (the old comms voice_chat_users); follows the
-- transport's lifecycle and the call row's.
CREATE TABLE social.private_voice_chat_participants (
    call_id uuid NOT NULL REFERENCES social.private_voice_chats (id) ON DELETE CASCADE,
    address text NOT NULL,
    status text NOT NULL,
    webhook_version uuid NOT NULL DEFAULT gen_random_uuid(),
    joined_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    status_updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT private_voice_chat_participants_pkey PRIMARY KEY (call_id, address),
    CONSTRAINT private_voice_chat_participants_status_check
        CHECK (status IN ('connected', 'connection_interrupted', 'disconnected', 'not_connected'))
);

-- The presence sweep: `status = X AND status_updated_at <= $now - ttl`.
CREATE INDEX private_voice_chat_participants_status_idx
    ON social.private_voice_chat_participants (status, status_updated_at);

-- Wallet-scoped live-presence probes and current-call selection.
CREATE INDEX private_voice_chat_participants_address_idx
    ON social.private_voice_chat_participants (address);

-- ── communities ────────────────────────────────────────────────────────────

-- active = false is the (federation-visible) deletion; suspended is the local
-- operator hold (a separate axis, 0005). The local ranking job derives
-- ranking_score from the five lifetime counters and current community facts.
-- Its activation timestamp prevents rebuilding missing lifetime history from
-- an old event catalogue. Mirrored rankings are not recalculated.
CREATE TABLE social.communities (
    id uuid NOT NULL,
    name text NOT NULL,
    description text NOT NULL DEFAULT '',
    owner_address text NOT NULL,
    private boolean NOT NULL DEFAULT false,
    active boolean NOT NULL DEFAULT true,
    unlisted boolean NOT NULL DEFAULT false,
    editors_choice boolean NOT NULL DEFAULT false,
    ranking_score real NOT NULL DEFAULT 0,
    ranking_events_count integer NOT NULL DEFAULT 0,
    ranking_photos_count integer NOT NULL DEFAULT 0,
    ranking_streams_count integer NOT NULL DEFAULT 0,
    ranking_events_total_attendees integer NOT NULL DEFAULT 0,
    ranking_streams_total_participants integer NOT NULL DEFAULT 0,
    ranking_tracking_since timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    suspended boolean NOT NULL DEFAULT false,
    suspended_at timestamp without time zone,
    suspended_by text,
    suspension_reason text,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    -- 'upstream': copied by the communities mirror (communities/mirror.rs);
    -- 'local': created on this node or federated to it.
    origin text NOT NULL DEFAULT 'local',
    CONSTRAINT communities_pkey PRIMARY KEY (id),
    CONSTRAINT communities_origin_known CHECK (origin IN ('upstream', 'local')),
    CONSTRAINT communities_ranking_nonnegative CHECK (ranking_events_count >= 0 AND ranking_photos_count >= 0 AND ranking_streams_count >= 0 AND ranking_events_total_attendees >= 0 AND ranking_streams_total_participants >= 0),
    CONSTRAINT communities_suspension_check
        CHECK ((suspended AND suspended_at IS NOT NULL AND suspended_by IS NOT NULL)
            OR (NOT suspended AND suspended_at IS NULL AND suspended_by IS NULL AND suspension_reason IS NULL))
);

-- Local lifecycle retries and ended-occurrence scans share a durable receipt.
-- A photo fans out to several communities, hence community_id is part of its
-- key. Counters and receipts commit together; receipts are retained for the
-- community's lifetime and never expire behind a scanner checkpoint.
CREATE TABLE social.community_ranking_events (
    kind text NOT NULL,
    event_key text NOT NULL,
    community_id uuid NOT NULL REFERENCES social.communities(id) ON DELETE CASCADE,
    occurred_at timestamp without time zone NOT NULL,
    PRIMARY KEY (kind, event_key, community_id),
    CHECK (kind IN ('photo', 'event', 'stream'))
);
-- Community deletion probes the referencing side of its cascading foreign key.
CREATE INDEX community_ranking_events_community_idx ON social.community_ranking_events (community_id);

-- The community ranking job's event occurrences (`communities::ranking`):
-- writers append what changed to a journal; the job, the only consumer,
-- drains it into the occurrences each event could credit (`..._due` for the
-- deterministic dates, `..._live` for the clock-relative ones) and credits
-- the due ones, verified against the event as it is now. A credit reads what
-- is due, never the whole catalogue (DATABASE.md, "Social community ranking
-- and compliance workload").
-- What owes the pending set a recompute, appended by the writers in their
-- own transactions. Writers read nothing derived; the consumer drains it.
CREATE TABLE social.community_ranking_dirty (
    id bigserial PRIMARY KEY,
    event_id text,
    community_id uuid,
    rebuild boolean NOT NULL DEFAULT false,
    -- An event entry's window of ordinals: a recompute that would not fit
    -- the statement timeout resumes from `from_ordinal`, `max_ordinals` at a
    -- time (halved down to 1 when even that does not fit).
    from_ordinal integer NOT NULL DEFAULT 0,
    max_ordinals integer NOT NULL DEFAULT 1000,
    CHECK (num_nonnulls(event_id, community_id) + rebuild::int = 1),
    CHECK (from_ordinal >= 0 AND max_ordinals >= 1)
);
-- An event's queued continuations, which its next window 0 drops.
CREATE INDEX community_ranking_dirty_continuation_idx ON social.community_ranking_dirty (event_id) WHERE from_ordinal > 0;

-- Every occurrence the scan could credit, less the clock, as of the
-- consumer's last recompute of its event. Written only by the consumer
-- (and the community foreign key's cascade).
CREATE TABLE social.community_ranking_due (
    community_id uuid NOT NULL REFERENCES social.communities(id) ON DELETE CASCADE,
    event_key text NOT NULL,
    event_id text NOT NULL,
    ends_at timestamp without time zone NOT NULL,
    event_start_at timestamp without time zone,
    -- The first ordinal of the event's dates that yields the key: the
    -- credit verifies this one date, not the series.
    ordinal integer NOT NULL,
    PRIMARY KEY (community_id, event_key)
);
CREATE INDEX community_ranking_due_ends_idx ON social.community_ranking_due (ends_at, community_id, event_key);
CREATE INDEX community_ranking_due_event_idx ON social.community_ranking_due (event_id);

-- Dates whose value depends on the clock (PostgreSQL's relative inputs:
-- `now`, `today`, `tomorrow`, `yesterday`), one row per (event, ordinal):
-- evaluated at every credit pass, as today's scan evaluates them. Every
-- other valid date is deterministic under the job's pinned settings and is
-- stored in the pending set.
-- One row per distinct (event, relative value): equal values give equal
-- occurrences at any clock, so they are one candidate. It carries what its
-- evaluation needs (as of the drain that wrote it; a change journals the
-- event), so evaluating it reads no `raw`.
CREATE TABLE social.community_ranking_live (
    event_id text NOT NULL,
    value text NOT NULL,
    ordinal integer NOT NULL,
    community_id uuid NOT NULL REFERENCES social.communities(id) ON DELETE CASCADE,
    duration_ms bigint NOT NULL,
    event_start_at timestamp without time zone,
    tracking_since timestamp without time zone NOT NULL,
    PRIMARY KEY (event_id, value)
);
-- The community deletion's cascade.
CREATE INDEX community_ranking_live_community_idx ON social.community_ranking_live (community_id);

-- `CASE WHEN pg_input_is_valid(t, 'uuid') THEN t::uuid END`, immutable.
CREATE FUNCTION social.ranking_community_of(t text) RETURNS uuid LANGUAGE plpgsql IMMUTABLE STRICT AS $$
BEGIN
    RETURN t::uuid;
EXCEPTION WHEN invalid_text_representation THEN
    RETURN NULL;
END $$;
CREATE INDEX event_local_community_idx ON explore.event (social.ranking_community_of(community_id)) WHERE origin = 'local';
CREATE INDEX event_attendance_local_going_idx ON explore.event_attendance_local (event_id) WHERE action = 'going';

-- The scan's expansion (ENDED_OCCURRENCES_SQL), every ordinal, no clock,
-- no limit, less receipts. Session-dependent text: the consumer pins
-- DateStyle and TimeZone to the job's (sqlx's) before calling it.
-- A date the scan reads whose value depends on the clock.
CREATE FUNCTION social.ranking_relative_date(v text) RETURNS boolean LANGUAGE sql IMMUTABLE AS $$
    SELECT v ~* '\m(now|today|tomorrow|yesterday)\M'
$$;

-- The scan's expansion (ENDED_OCCURRENCES_SQL) over ordinals [from_ordinal,
-- from_ordinal + max_ordinals) of each event's dates, no clock, no limit,
-- less receipts: the deterministic dates (`relative` false) or the relative
-- ones (`relative` true, evaluated at the caller's clock). Each event's `raw`
-- is detoasted once (`|| '{}'` makes an in-memory copy every later access
-- reads), and the window is sliced out by index (`jsonb_path_query_array`),
-- so a window costs one detoast plus its own dates, whatever the series'
-- length. Session-dependent text: the consumer pins DateStyle and TimeZone
-- to the job's (sqlx's).
CREATE FUNCTION social.ranking_rows(ids text[], from_ordinal integer, max_ordinals integer, relative boolean)
RETURNS TABLE (community_id uuid, event_key text, event_id text, ends_at timestamp, event_start_at timestamp, ordinal integer)
LANGUAGE plpgsql STABLE AS $$
DECLARE
    ev record;
    doc jsonb;
    dates jsonb;
    last_ordinal bigint;
BEGIN
    FOR ev IN
        SELECT e.id, e.raw, e.duration_ms, e.start_at, c.id AS cid, c.ranking_tracking_since
        FROM explore.event e JOIN social.communities c ON c.id = CASE WHEN pg_input_is_valid(e.community_id, 'uuid') THEN e.community_id::uuid END
        WHERE e.id = ANY(ids) AND e.origin = 'local' AND c.origin = 'local' AND e.approved AND e.duration_ms >= 0
        AND e.finish_at >= c.ranking_tracking_since
    LOOP
        doc := ev.raw || '{}'::jsonb;
        CONTINUE WHEN COALESCE(doc->>'rejected', 'false') = 'true'
            OR COALESCE(doc->>'deleted_by_user', 'false') = 'true' OR COALESCE(doc->>'deleted_by_admin', 'false') = 'true';
        dates := CASE WHEN jsonb_typeof(doc->'recurrent_dates') = 'array' AND doc->'recurrent_dates' <> '[]'::jsonb
                      THEN doc->'recurrent_dates' ELSE jsonb_build_array(doc->'start_at') END;
        last_ordinal := least(jsonb_array_length(dates) - 1, from_ordinal::bigint + max_ordinals - 1);
        CONTINUE WHEN last_ordinal < from_ordinal;
        RETURN QUERY
            SELECT DISTINCT ON (k.key) ev.cid, k.key, ev.id::text, o.starts + ev.duration_ms * interval '1 millisecond', ev.start_at, o.ord
            FROM (SELECT from_ordinal + (x.i - 1)::int AS ord,
                         CASE WHEN pg_input_is_valid(x.v, 'timestamp with time zone') THEN x.v::timestamptz AT TIME ZONE 'UTC' END AS starts
                  FROM jsonb_array_elements_text(jsonb_path_query_array(dates,
                           format('strict $[%s to %s]', from_ordinal, last_ordinal)::jsonpath)) WITH ORDINALITY x(v, i)
                  WHERE coalesce(social.ranking_relative_date(x.v), false) = relative) o
            CROSS JOIN LATERAL (SELECT ev.id || ':' || o.starts::text AS key) k
            WHERE o.starts + ev.duration_ms * interval '1 millisecond' >= ev.ranking_tracking_since
            -- one primary-key probe per date (OFFSET 0), as in ranking_verify
            AND NOT EXISTS (SELECT 1 FROM social.community_ranking_events r WHERE r.kind = 'event'
                AND r.event_key = k.key AND r.community_id = ev.cid OFFSET 0)
            ORDER BY k.key, o.ord;
    END LOOP;
END $$;

-- The relative dates of each eligible event in the window, as live rows:
-- the event's conditions only (their values move with the clock), one row
-- per distinct value, at its first ordinal.
CREATE FUNCTION social.ranking_live_rows(ids text[], from_ordinal integer, max_ordinals integer)
RETURNS TABLE (event_id text, value text, ordinal integer, community_id uuid, duration_ms bigint,
               event_start_at timestamp, tracking_since timestamp)
LANGUAGE plpgsql STABLE AS $$
DECLARE
    ev record;
    doc jsonb;
    dates jsonb;
    last_ordinal bigint;
BEGIN
    FOR ev IN
        SELECT e.id, e.raw, e.duration_ms, e.start_at, c.id AS cid, c.ranking_tracking_since FROM explore.event e
        JOIN social.communities c ON c.id = CASE WHEN pg_input_is_valid(e.community_id, 'uuid') THEN e.community_id::uuid END
        WHERE e.id = ANY(ids) AND e.origin = 'local' AND c.origin = 'local' AND e.approved AND e.duration_ms >= 0
        AND e.finish_at >= c.ranking_tracking_since
    LOOP
        doc := ev.raw || '{}'::jsonb;
        CONTINUE WHEN COALESCE(doc->>'rejected', 'false') = 'true'
            OR COALESCE(doc->>'deleted_by_user', 'false') = 'true' OR COALESCE(doc->>'deleted_by_admin', 'false') = 'true';
        dates := CASE WHEN jsonb_typeof(doc->'recurrent_dates') = 'array' AND doc->'recurrent_dates' <> '[]'::jsonb
                      THEN doc->'recurrent_dates' ELSE jsonb_build_array(doc->'start_at') END;
        last_ordinal := least(jsonb_array_length(dates) - 1, from_ordinal::bigint + max_ordinals - 1);
        CONTINUE WHEN last_ordinal < from_ordinal;
        RETURN QUERY
            SELECT DISTINCT ON (x.v) ev.id::text, x.v, from_ordinal + (x.i - 1)::int, ev.cid, ev.duration_ms, ev.start_at, ev.ranking_tracking_since
            FROM jsonb_array_elements_text(jsonb_path_query_array(dates,
                     format('strict $[%s to %s]', from_ordinal, last_ordinal)::jsonpath)) WITH ORDINALITY x(v, i)
            WHERE pg_input_is_valid(x.v, 'timestamp with time zone') AND social.ranking_relative_date(x.v)
            ORDER BY x.v, x.i;
    END LOOP;
END $$;

-- The credit's verification of chosen ordinals of one event: the scan's
-- predicate for each listed ordinal, one detoast for all of them (relative:
-- evaluated at the caller's clock), less receipts.
CREATE FUNCTION social.ranking_verify(the_event text, ordinals integer[], relative boolean)
RETURNS TABLE (community_id uuid, event_key text, ends_at timestamp, event_start_at timestamp, ordinal integer, value text)
LANGUAGE plpgsql STABLE AS $$
DECLARE
    ev record;
    doc jsonb;
    dates jsonb;
BEGIN
    SELECT e.id, e.raw, e.duration_ms, e.start_at, c.id AS cid, c.ranking_tracking_since INTO ev
    FROM explore.event e JOIN social.communities c ON c.id = CASE WHEN pg_input_is_valid(e.community_id, 'uuid') THEN e.community_id::uuid END
    WHERE e.id = the_event AND e.origin = 'local' AND c.origin = 'local' AND e.approved AND e.duration_ms >= 0
    AND e.finish_at >= c.ranking_tracking_since;
    IF NOT FOUND THEN
        RETURN;
    END IF;
    doc := ev.raw || '{}'::jsonb;
    IF COALESCE(doc->>'rejected', 'false') = 'true' OR COALESCE(doc->>'deleted_by_user', 'false') = 'true'
       OR COALESCE(doc->>'deleted_by_admin', 'false') = 'true' THEN
        RETURN;
    END IF;
    dates := CASE WHEN jsonb_typeof(doc->'recurrent_dates') = 'array' AND doc->'recurrent_dates' <> '[]'::jsonb
                  THEN doc->'recurrent_dates' ELSE jsonb_build_array(doc->'start_at') END;
    -- OFFSET 0 keeps the receipt check one primary-key probe per ordinal: as
    -- an anti-join, the session's generic plan can read every receipt of the
    -- community for each ordinal.
    RETURN QUERY
        SELECT ev.cid, k.key, t.starts + ev.duration_ms * interval '1 millisecond', ev.start_at, o.ord, o.v
        FROM (SELECT x.ord, dates->>x.ord AS v FROM unnest(ordinals) x(ord)) o
        CROSS JOIN LATERAL (SELECT CASE WHEN pg_input_is_valid(o.v, 'timestamp with time zone') THEN o.v::timestamptz AT TIME ZONE 'UTC' END AS starts) t
        CROSS JOIN LATERAL (SELECT ev.id || ':' || t.starts::text AS key) k
        WHERE coalesce(social.ranking_relative_date(o.v), false) = relative
        AND t.starts + ev.duration_ms * interval '1 millisecond' >= ev.ranking_tracking_since
        AND NOT EXISTS (SELECT 1 FROM social.community_ranking_events rc WHERE rc.kind = 'event'
            AND rc.event_key = k.key AND rc.community_id = ev.cid OFFSET 0);
END $$;

-- The number of dates the scan reads for an event.
CREATE FUNCTION social.ranking_date_count(raw jsonb) RETURNS integer LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE WHEN jsonb_typeof(raw->'recurrent_dates') = 'array' AND raw->'recurrent_dates' <> '[]'::jsonb
        THEN jsonb_array_length(raw->'recurrent_dates') ELSE 1 END
$$;

-- Writers: append only.
CREATE FUNCTION social.note_ranking_event() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        INSERT INTO social.community_ranking_dirty (event_id) VALUES (OLD.id);
        RETURN NULL;
    END IF;
    IF TG_OP = 'UPDATE' THEN
        IF ROW(OLD.id, OLD.origin, OLD.approved, OLD.duration_ms, OLD.finish_at, OLD.start_at, OLD.community_id,
               OLD.raw->'recurrent_dates', OLD.raw->'start_at', OLD.raw->>'rejected',
               OLD.raw->>'deleted_by_user', OLD.raw->>'deleted_by_admin')
           IS NOT DISTINCT FROM
           ROW(NEW.id, NEW.origin, NEW.approved, NEW.duration_ms, NEW.finish_at, NEW.start_at, NEW.community_id,
               NEW.raw->'recurrent_dates', NEW.raw->'start_at', NEW.raw->>'rejected',
               NEW.raw->>'deleted_by_user', NEW.raw->>'deleted_by_admin') THEN
            RETURN NULL;
        END IF;
        IF OLD.id <> NEW.id THEN
            INSERT INTO social.community_ranking_dirty (event_id) VALUES (OLD.id);
        END IF;
    END IF;
    INSERT INTO social.community_ranking_dirty (event_id) VALUES (NEW.id);
    RETURN NULL;
END $$;
CREATE TRIGGER event_ranking_dirty_insert AFTER INSERT ON explore.event
FOR EACH ROW WHEN (NEW.origin = 'local' AND NEW.community_id IS NOT NULL) EXECUTE FUNCTION social.note_ranking_event();
CREATE TRIGGER event_ranking_dirty_update
AFTER UPDATE OF id, origin, approved, duration_ms, finish_at, start_at, community_id, raw ON explore.event
FOR EACH ROW WHEN (OLD.origin = 'local' OR NEW.origin = 'local') EXECUTE FUNCTION social.note_ranking_event();
CREATE TRIGGER event_ranking_dirty_delete AFTER DELETE ON explore.event
FOR EACH ROW WHEN (OLD.origin = 'local') EXECUTE FUNCTION social.note_ranking_event();

CREATE FUNCTION social.note_ranking_community() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO social.community_ranking_dirty (community_id) VALUES (NEW.id);
    RETURN NULL;
END $$;
CREATE TRIGGER communities_ranking_dirty_insert AFTER INSERT ON social.communities
FOR EACH ROW EXECUTE FUNCTION social.note_ranking_community();
CREATE TRIGGER communities_ranking_dirty_update AFTER UPDATE OF origin, ranking_tracking_since ON social.communities
FOR EACH ROW WHEN (OLD.origin IS DISTINCT FROM NEW.origin OR OLD.ranking_tracking_since IS DISTINCT FROM NEW.ranking_tracking_since)
EXECUTE FUNCTION social.note_ranking_community();

-- Receipts written by anyone but the consumer (which keeps the pending set
-- itself in the same transaction): each touched community, old and new.
CREATE FUNCTION social.note_ranking_receipts() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF current_setting('social.ranking_consumer', true) = 'on' THEN
        RETURN NULL;
    END IF;
    IF TG_OP = 'INSERT' THEN
        INSERT INTO social.community_ranking_dirty (community_id)
        SELECT DISTINCT n.community_id FROM new_rows n WHERE n.kind = 'event';
    ELSIF TG_OP = 'DELETE' THEN
        INSERT INTO social.community_ranking_dirty (community_id)
        SELECT DISTINCT o.community_id FROM old_rows o WHERE o.kind = 'event';
    ELSE
        INSERT INTO social.community_ranking_dirty (community_id)
        SELECT community_id FROM old_rows WHERE kind = 'event'
        UNION SELECT community_id FROM new_rows WHERE kind = 'event';
    END IF;
    RETURN NULL;
END $$;
CREATE TRIGGER community_ranking_events_dirty_insert AFTER INSERT ON social.community_ranking_events
REFERENCING NEW TABLE AS new_rows FOR EACH STATEMENT EXECUTE FUNCTION social.note_ranking_receipts();
CREATE TRIGGER community_ranking_events_dirty_update AFTER UPDATE ON social.community_ranking_events
REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows FOR EACH STATEMENT EXECUTE FUNCTION social.note_ranking_receipts();
CREATE TRIGGER community_ranking_events_dirty_delete AFTER DELETE ON social.community_ranking_events
REFERENCING OLD TABLE AS old_rows FOR EACH STATEMENT EXECUTE FUNCTION social.note_ranking_receipts();

CREATE FUNCTION social.note_ranking_rebuild() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO social.community_ranking_dirty (rebuild) VALUES (true);
    RETURN NULL;
END $$;
CREATE TRIGGER event_ranking_dirty_truncate AFTER TRUNCATE ON explore.event
FOR EACH STATEMENT EXECUTE FUNCTION social.note_ranking_rebuild();
CREATE TRIGGER community_ranking_events_dirty_truncate AFTER TRUNCATE ON social.community_ranking_events
FOR EACH STATEMENT EXECUTE FUNCTION social.note_ranking_rebuild();
CREATE TRIGGER community_ranking_due_truncate AFTER TRUNCATE ON social.community_ranking_due
FOR EACH STATEMENT EXECUTE FUNCTION social.note_ranking_rebuild();
-- The journal and the live set are the only record of owed work: a reset of
-- either leaves a rebuild in the same transaction (an AFTER TRUNCATE trigger
-- fires once every table of the statement is truncated).
CREATE TRIGGER community_ranking_dirty_truncate AFTER TRUNCATE ON social.community_ranking_dirty
FOR EACH STATEMENT EXECUTE FUNCTION social.note_ranking_rebuild();
CREATE TRIGGER community_ranking_live_truncate AFTER TRUNCATE ON social.community_ranking_live
FOR EACH STATEMENT EXECUTE FUNCTION social.note_ranking_rebuild();

-- Installation: one rebuild entry. The consumer, in the job's session
-- settings, computes every key; the object pass computes none.
INSERT INTO social.community_ranking_dirty (rebuild) VALUES (true);

-- The consumer's drain (`communities::ranking`, the `community-ranking-events`
-- job): serialized, settings pinned, entries consumed in id order. An
-- event entry covers its window of ordinals and classifies only those dates;
-- a longer series re-appends its continuation. Window 0 first drops the
-- event's stored and live rows. The client halves `chunk` on a statement
-- timeout and, for a single entry, halves its window (`ranking_shrink_head`).
CREATE FUNCTION social.ranking_window(ids text[], from_ordinal integer, max_ordinals integer) RETURNS void LANGUAGE plpgsql AS $$
DECLARE
    started timestamptz := clock_timestamp();
    next_max integer;
BEGIN
    IF from_ordinal = 0 THEN
        DELETE FROM social.community_ranking_due d WHERE d.event_id = ANY(ids);
        DELETE FROM social.community_ranking_live l WHERE l.event_id = ANY(ids);
        -- an earlier chain's continuations: this one covers their ordinals
        DELETE FROM social.community_ranking_dirty j WHERE j.event_id = ANY(ids) AND j.from_ordinal > 0;
    END IF;
    INSERT INTO social.community_ranking_due (community_id, event_key, event_id, ends_at, event_start_at, ordinal)
    SELECT * FROM social.ranking_rows(ids, from_ordinal, max_ordinals, false)
    ON CONFLICT (community_id, event_key) DO UPDATE SET event_id = EXCLUDED.event_id, ends_at = EXCLUDED.ends_at,
        event_start_at = EXCLUDED.event_start_at, ordinal = EXCLUDED.ordinal;
    INSERT INTO social.community_ranking_live SELECT * FROM social.ranking_live_rows(ids, from_ordinal, max_ordinals)
    ON CONFLICT (event_id, value) DO UPDATE SET ordinal = least(social.community_ranking_live.ordinal, EXCLUDED.ordinal),
        community_id = EXCLUDED.community_id, duration_ms = EXCLUDED.duration_ms,
        event_start_at = EXCLUDED.event_start_at, tracking_since = EXCLUDED.tracking_since;
    -- The next window doubles (up to 65,536 ordinals) while a window takes
    -- under a tenth of the statement timeout in force (2 s in the job).
    next_max := CASE WHEN clock_timestamp() - started
                          < coalesce(nullif(current_setting('statement_timeout'), '0')::interval, interval '2 seconds') / 10
                     THEN least(max_ordinals * 2, 65536) ELSE max_ordinals END;
    INSERT INTO social.community_ranking_dirty (event_id, from_ordinal, max_ordinals)
    SELECT e.id, from_ordinal + max_ordinals, next_max FROM explore.event e
    WHERE e.id = ANY(ids) AND social.ranking_date_count(e.raw) > from_ordinal + max_ordinals;
END $$;

CREATE FUNCTION social.ranking_drain(chunk int) RETURNS int LANGUAGE plpgsql AS $$
DECLARE
    entry record;
    rebuild boolean := false;
    consumed int := 0;
    whole text[] := '{}';
    restarted text[] := '{}';
    communities uuid[] := '{}';
    ids text[];
BEGIN
    PERFORM pg_advisory_xact_lock(hashtextextended('social.community_ranking_due', 0));
    PERFORM set_config('DateStyle', 'ISO, MDY', true), set_config('TimeZone', 'UTC', true);
    FOR entry IN
        WITH d AS (DELETE FROM social.community_ranking_dirty WHERE id IN (
                       SELECT id FROM social.community_ranking_dirty ORDER BY id LIMIT chunk) RETURNING *)
        SELECT * FROM d ORDER BY id
    LOOP
        consumed := consumed + 1;
        IF entry.rebuild THEN
            rebuild := true;
        ELSIF entry.community_id IS NOT NULL THEN
            communities := communities || entry.community_id;
        ELSIF entry.from_ordinal = 0 AND entry.max_ordinals >= 1000 THEN
            whole := whole || entry.event_id;
        ELSIF entry.from_ordinal > 0 AND (rebuild OR entry.event_id = ANY(whole || restarted)) THEN
            -- an earlier chain's continuation, claimed with this batch: a window
            -- 0 or a rebuild earlier in the batch already restarts the event,
            -- and window 0's own drop cannot see an entry the batch claimed
            NULL;
        ELSE
            PERFORM social.ranking_window(ARRAY[entry.event_id], entry.from_ordinal, entry.max_ordinals);
            IF entry.from_ordinal = 0 THEN
                restarted := restarted || entry.event_id;
            END IF;
        END IF;
    END LOOP;
    IF rebuild THEN
        DELETE FROM social.community_ranking_due;
        DELETE FROM social.community_ranking_live;
        INSERT INTO social.community_ranking_dirty (event_id)
        SELECT e.id FROM explore.event e WHERE e.origin = 'local' AND e.community_id IS NOT NULL;
    END IF;
    SELECT coalesce(array_agg(DISTINCT x), '{}') INTO ids FROM (
        SELECT unnest(whole) AS x
        UNION SELECT e.id FROM explore.event e
        WHERE e.origin = 'local' AND social.ranking_community_of(e.community_id) = ANY(communities)) s;
    IF cardinality(ids) > 0 THEN
        PERFORM social.ranking_window(ids, 0, 1000);
    END IF;
    RETURN consumed;
END $$;

-- After a single entry timed out: the head entry goes to the tail with half
-- its window (a community entry becomes its events' entries).
CREATE FUNCTION social.ranking_shrink_head() RETURNS void LANGUAGE plpgsql AS $$
DECLARE
    head record;
BEGIN
    PERFORM pg_advisory_xact_lock(hashtextextended('social.community_ranking_due', 0));
    DELETE FROM social.community_ranking_dirty WHERE id = (SELECT min(id) FROM social.community_ranking_dirty) RETURNING * INTO head;
    IF head.community_id IS NOT NULL THEN
        INSERT INTO social.community_ranking_dirty (event_id)
        SELECT e.id FROM explore.event e WHERE e.origin = 'local' AND social.ranking_community_of(e.community_id) = head.community_id;
    ELSIF head.event_id IS NOT NULL THEN
        INSERT INTO social.community_ranking_dirty (event_id, from_ordinal, max_ordinals)
        VALUES (head.event_id, head.from_ordinal, greatest(head.max_ordinals / 2, 1));
    ELSIF head.rebuild THEN
        INSERT INTO social.community_ranking_dirty (rebuild) VALUES (true);
    END IF;
END $$;

-- The credit (`communities::ranking`, after the drain). One batch's candidates:
-- - stored: up to 4 x `n` pending rows due at `now` in (end, community, key)
--   order, whose community the job can lock now (`SKIP LOCKED`), outside
--   `skip`, verified on their ordinal; a stale row (verification fails)
--   cannot hold the cap;
-- - live: one page of at most `live_page` live keys after the cursor
--   (`live_after`, by (event, value)), taken before any lock, so a page
--   examines at most `live_page` rows whichever communities are held; of
--   those, the rows whose community the job can lock now, pre-filtered at
--   `now` by arithmetic on the row (no `raw`), then verified per event: the
--   verification's current end and start decide due-ness, order and the
--   receipt's time, outside `skip`;
-- merged and deduplicated by key (a stored and a live date can name the same
-- occurrence), first `n` by (end, community, key). Each credit runs in a
-- savepoint under a short `lock_timeout` (another writer's uncommitted
-- receipt defers the key); `local_delta`'s semantics; on an inserted receipt
-- the matching pending row goes, whichever input named it, and a live row
-- stays (it recurs). The counters change once per community after the loop,
-- in the same transaction: one row version per community a pass, however
-- many of its occurrences the pass credits, so a held xmin horizon (which
-- keeps every version) never grows a community's row by a pass's credits. The last row returns the live cursor to resume from
-- (`outcome` 'cursor', `event_key` its event, `value` its value; NULLs: an
-- empty live set): the last key the page examined, locked or not; when that
-- key's community is held, the event's last value (one backward seek of the
-- primary key), since every row of an event names its one community.
CREATE FUNCTION social.ranking_credit(now timestamp, n int, skip text[], live_after_event text, live_after_value text, live_page int)
RETURNS TABLE (event_key text, outcome text, value text) LANGUAGE plpgsql AS $$
DECLARE
    r record;
    inserted uuid;
    page social.community_ranking_live[];
    last_event text;
    last_value text;
    last_held boolean;
    credited_communities uuid[] := '{}';
    credited_attendees bigint[] := '{}';
BEGIN
    PERFORM pg_advisory_xact_lock(hashtextextended('social.community_ranking_due', 0));
    PERFORM set_config('DateStyle', 'ISO, MDY', true), set_config('TimeZone', 'UTC', true),
            set_config('social.ranking_consumer', 'on', true), set_config('lock_timeout', '100ms', true);
    -- The live page: up to `live_page` keys after the cursor, then from the
    -- start (a wrap within the batch), read by the primary key before any
    -- lock; then the rows of those keys whose community is lockable now.
    WITH raw AS MATERIALIZED (
        SELECT q.l, q.wrapped FROM (
            (SELECT l, false AS wrapped FROM social.community_ranking_live l
             WHERE live_after_event IS NULL OR (l.event_id, l.value) > (live_after_event, live_after_value)
             ORDER BY l.event_id, l.value LIMIT live_page)
            UNION ALL
            (SELECT l, true FROM social.community_ranking_live l
             WHERE live_after_event IS NOT NULL AND (l.event_id, l.value) <= (live_after_event, live_after_value)
             ORDER BY l.event_id, l.value LIMIT live_page)) q
        ORDER BY q.wrapped, (q.l).event_id, (q.l).value LIMIT live_page),
    locked AS MATERIALIZED (
        SELECT w.l, w.wrapped FROM raw w JOIN social.communities c ON c.id = (w.l).community_id
        FOR NO KEY UPDATE OF c SKIP LOCKED),
    last_raw AS (SELECT (w.l).event_id AS event_id, (w.l).value AS value FROM raw w
                 ORDER BY w.wrapped DESC, (w.l).event_id DESC, (w.l).value DESC LIMIT 1)
    SELECT (SELECT array_agg(k.l ORDER BY k.wrapped, (k.l).event_id, (k.l).value) FROM locked k),
           x.event_id, x.value,
           NOT EXISTS (SELECT 1 FROM locked k WHERE (k.l).event_id = x.event_id AND (k.l).value = x.value)
    INTO page, last_event, last_value, last_held
    FROM (SELECT 1) one LEFT JOIN last_raw x ON true;
    IF last_held AND last_event IS NOT NULL THEN
        -- The examined key's community is held: so is every row of its event.
        SELECT l.value INTO last_value FROM social.community_ranking_live l
        WHERE l.event_id = last_event ORDER BY l.event_id DESC, l.value DESC LIMIT 1;
    END IF;
    FOR r IN
        WITH stored_pick AS (
            SELECT d.community_id, d.event_key, d.event_id, d.ordinal, d.ctid AS row_id
            FROM social.community_ranking_due d JOIN social.communities c ON c.id = d.community_id
            WHERE d.ends_at < now AND d.event_start_at <= now AND NOT (d.event_key = ANY(skip))
            ORDER BY d.ends_at, d.community_id, d.event_key
            LIMIT 4 * n FOR NO KEY UPDATE OF c SKIP LOCKED),
        stored AS (
            SELECT p.community_id, p.event_key, p.event_id, v.ends_at, p.row_id FROM stored_pick p
            JOIN (SELECT g.event_id, x.* FROM (SELECT event_id, array_agg(ordinal) AS ords FROM stored_pick GROUP BY event_id) g
                  CROSS JOIN LATERAL social.ranking_verify(g.event_id, g.ords, false) x) v
              ON v.event_id = p.event_id AND v.ordinal = p.ordinal AND v.community_id = p.community_id AND v.event_key = p.event_key
            WHERE v.ends_at < now AND v.event_start_at <= now
            ORDER BY v.ends_at, p.community_id, p.event_key LIMIT n),
        live_eval AS (
            SELECT l.community_id, l.event_id, l.ordinal, l.value, l.event_id || ':' || t.starts::text AS event_key,
                   t.starts + l.duration_ms * interval '1 millisecond' AS ends_at, l.event_start_at, l.tracking_since
            FROM unnest(coalesce(page, '{}')) l CROSS JOIN LATERAL (SELECT l.value::timestamptz AT TIME ZONE 'UTC' AS starts) t),
        live_due AS (
            SELECT e.* FROM live_eval e
            WHERE e.ends_at < now AND e.event_start_at <= now AND e.ends_at >= e.tracking_since AND NOT (e.event_key = ANY(skip))),
        live AS (
            -- the row's cached times only pre-filter; the verification's
            -- current end and start decide, order and become the receipt's time
            SELECT e.community_id, e.event_key, e.event_id, v.ends_at, NULL::tid AS row_id FROM live_due e
            JOIN (SELECT g.event_id, x.* FROM (SELECT event_id, array_agg(ordinal) AS ords FROM live_due GROUP BY event_id) g
                  CROSS JOIN LATERAL social.ranking_verify(g.event_id, g.ords, true) x) v
              ON v.event_id = e.event_id AND v.ordinal = e.ordinal AND v.value = e.value
             AND v.community_id = e.community_id AND v.event_key = e.event_key
            WHERE v.ends_at < now AND v.event_start_at <= now
            ORDER BY v.ends_at, e.community_id, e.event_key LIMIT n),
        candidates AS (
            SELECT DISTINCT ON (u.community_id, u.event_key) u.* FROM (SELECT * FROM stored UNION ALL SELECT * FROM live) u
            ORDER BY u.community_id, u.event_key, u.row_id IS NULL),
        chosen AS (SELECT * FROM candidates ORDER BY ends_at, community_id, event_key LIMIT n)
        SELECT k.*, LEAST((SELECT count(*) FROM explore.event_attendance_local a
                           WHERE a.event_id = k.event_id AND a.action = 'going'), 1000) AS attendees
        FROM chosen k ORDER BY k.ends_at, k.community_id, k.event_key
    LOOP
        BEGIN
            INSERT INTO social.community_ranking_events (kind, event_key, community_id, occurred_at)
            SELECT 'event', r.event_key, c.id, r.ends_at FROM social.communities c WHERE c.id = r.community_id AND c.origin = 'local'
            ON CONFLICT DO NOTHING RETURNING community_id INTO inserted;
            IF inserted IS NOT NULL THEN
                -- the table lock the counters' UPDATE takes, taken here so a
                -- conflicting lock defers this key; the pass already holds the
                -- community's row, so the UPDATE after the loop waits on nothing
                LOCK TABLE social.communities IN ROW EXCLUSIVE MODE;
                -- the occurrence's pending row, whichever input named it: by
                -- the row selected when it came from the pending set (only the
                -- job writes it, under the advisory lock), else by its key
                IF r.row_id IS NOT NULL THEN
                    DELETE FROM social.community_ranking_due d WHERE d.ctid = r.row_id;
                ELSE
                    DELETE FROM social.community_ranking_due d WHERE d.community_id = r.community_id AND d.event_key = r.event_key;
                END IF;
                -- last, since a rolled-back savepoint keeps variables
                credited_communities := credited_communities || r.community_id;
                credited_attendees := credited_attendees || r.attendees;
                event_key := r.event_key; outcome := 'credited'; value := NULL; RETURN NEXT;
            END IF;
        EXCEPTION WHEN lock_not_available THEN
            event_key := r.event_key; outcome := 'deferred'; value := NULL; RETURN NEXT;
        END;
        inserted := NULL;
    END LOOP;
    -- Increments are non-negative, so clamping the sum equals clamping each.
    -- Only after a credit: an UPDATE takes the table lock even when it
    -- matches nothing, and a pass whose keys a table lock deferred returns.
    IF cardinality(credited_communities) > 0 THEN
        UPDATE social.communities c SET
            ranking_events_count = LEAST(c.ranking_events_count::bigint + a.credits, 2147483647)::int4,
            ranking_events_total_attendees = LEAST(c.ranking_events_total_attendees::bigint + a.attendees, 2147483647)::int4
        FROM (SELECT u.community_id, count(*) AS credits, sum(u.attendees) AS attendees
              FROM unnest(credited_communities, credited_attendees) u(community_id, attendees)
              GROUP BY u.community_id) a
        WHERE c.id = a.community_id;
    END IF;
    event_key := last_event; outcome := 'cursor'; value := last_value; RETURN NEXT;
END $$;

-- Two-hour provider results, keyed exactly as the source Redis cache. Cached
-- rejections carry their full issue lists; expiry uses a bounded indexed job.
CREATE TABLE social.community_compliance_cache (
    model text NOT NULL,
    input_hash bytea NOT NULL CHECK (octet_length(input_hash) = 32),
    result jsonb NOT NULL,
    expires_at timestamp without time zone NOT NULL,
    PRIMARY KEY (model, input_hash)
);
CREATE INDEX community_compliance_cache_expiry_idx ON social.community_compliance_cache (expires_at);

-- The public listing's ORDER BY; the listing carries exactly this predicate.
CREATE INDEX communities_ranking_idx
    ON social.communities (editors_choice DESC, ranking_score DESC, name ASC)
    WHERE active AND NOT unlisted AND NOT suspended;
-- "communities I own" and the ownership checks on delete/transfer.
CREATE INDEX communities_owner_idx ON social.communities (owner_address);

-- One spelling for a moderator ('moderator'; 'mod' is accepted on input by
-- identity.rs). A banned wallet has no row: the ban write deletes it in the
-- same transaction, and rejoin is refused while community_bans.active.
CREATE TABLE social.community_members (
    community_id uuid NOT NULL REFERENCES social.communities (id) ON DELETE CASCADE,
    member_address text NOT NULL,
    role text NOT NULL,
    joined_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT community_members_pkey PRIMARY KEY (community_id, member_address),
    CONSTRAINT community_members_role_check CHECK (role IN ('owner', 'moderator', 'member'))
);

-- Exactly one owner per community (communities.owner_address names it; the
-- transfer writes both rows in one transaction).
CREATE UNIQUE INDEX community_members_owner_uidx
    ON social.community_members (community_id) WHERE role = 'owner';
-- "my communities", onlyMemberOf, friends-in-community, invite candidates.
CREATE INDEX community_members_member_idx
    ON social.community_members (member_address, community_id);

CREATE TABLE social.community_bans (
    community_id uuid NOT NULL REFERENCES social.communities (id) ON DELETE CASCADE,
    banned_address text NOT NULL,
    banned_by text NOT NULL,
    banned_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    reason text,
    active boolean NOT NULL DEFAULT true,
    unbanned_by text,
    unbanned_at timestamp without time zone,
    CONSTRAINT community_bans_pkey PRIMARY KEY (community_id, banned_address),
    CONSTRAINT community_bans_lift_check
        CHECK ((active AND unbanned_by IS NULL AND unbanned_at IS NULL)
            OR (NOT active AND unbanned_by IS NOT NULL AND unbanned_at IS NOT NULL))
);

-- The moderator's bans listing (ORDER BY banned_at) and its count.
CREATE INDEX community_bans_active_idx
    ON social.community_bans (community_id, banned_at) WHERE active;

-- Invites (by owner/moderator) and join requests (by the wallet). Terminal
-- statuses are never reopened; a new request is a new row.
CREATE TABLE social.community_requests (
    id uuid NOT NULL,
    community_id uuid NOT NULL REFERENCES social.communities (id) ON DELETE CASCADE,
    member_address text NOT NULL,
    type text NOT NULL,
    status text NOT NULL DEFAULT 'pending',
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT community_requests_pkey PRIMARY KEY (id),
    CONSTRAINT community_requests_type_check CHECK (type IN ('invite', 'request_to_join')),
    CONSTRAINT community_requests_status_check
        CHECK (status IN ('pending', 'accepted', 'rejected', 'cancelled'))
);

-- At most one pending request per (community, wallet), any type; also the
-- private-community visibility gate ("pending invite for me").
CREATE UNIQUE INDEX community_requests_pending_uidx
    ON social.community_requests (community_id, member_address) WHERE status = 'pending';
-- The moderator's listing/count by status (optionally type).
CREATE INDEX community_requests_community_idx
    ON social.community_requests (community_id, status, created_at DESC);
-- "my invites / my requests".
CREATE INDEX community_requests_member_idx
    ON social.community_requests (member_address, status, created_at DESC);

-- place_id is explore.place.id (uuid text) or a world name, lowercased as
-- explore keys both; no cross-schema FK: a place the mirror dropped is
-- filtered on read. An existing database gains the check from
-- schemas/releases/community-place-ids-lowercase.sql.
CREATE TABLE social.community_places (
    place_id text NOT NULL,
    community_id uuid NOT NULL REFERENCES social.communities (id) ON DELETE CASCADE,
    added_by text NOT NULL,
    added_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT community_places_pkey PRIMARY KEY (place_id, community_id),
    CONSTRAINT community_places_place_id_lowercase CHECK (place_id = lower(place_id))
);

-- The community's places listing (ORDER BY added_at DESC) and count.
CREATE INDEX community_places_community_idx
    ON social.community_places (community_id, added_at DESC);

CREATE TABLE social.community_posts (
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    community_id uuid NOT NULL REFERENCES social.communities (id) ON DELETE CASCADE,
    author_address text NOT NULL,
    content text NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT community_posts_pkey PRIMARY KEY (id)
);

-- The feed (newest first) and the keyset tie-breaker of the new endpoint.
CREATE INDEX community_posts_feed_idx
    ON social.community_posts (community_id, created_at DESC, id DESC);

CREATE TABLE social.community_post_likes (
    post_id uuid NOT NULL REFERENCES social.community_posts (id) ON DELETE CASCADE,
    user_address text NOT NULL,
    liked_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT community_post_likes_pkey PRIMARY KEY (post_id, user_address)
);

-- The bytes live in the ONE blob store; has_thumbnail on the wire = row exists.
CREATE TABLE social.community_thumbnails (
    community_id uuid NOT NULL REFERENCES social.communities (id) ON DELETE CASCADE,
    thumbnail_hash text NOT NULL,
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT community_thumbnails_pkey PRIMARY KEY (community_id)
);

-- Presence in the community voice room ('voice-chat-community-' ||
-- community_id); presence is not permission. Participant/moderator counts and
-- "has an active voice chat" derive from this table.
CREATE TABLE social.community_voice_chat_users (
    community_id uuid NOT NULL REFERENCES social.communities (id) ON DELETE CASCADE,
    address text NOT NULL,
    is_moderator boolean NOT NULL DEFAULT false,
    status text NOT NULL,
    webhook_version uuid NOT NULL DEFAULT gen_random_uuid(),
    sid text,
    joined_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    status_updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT community_voice_chat_users_pkey PRIMARY KEY (community_id, address),
    CONSTRAINT community_voice_chat_users_status_check
        CHECK (status IN ('connected', 'connection_interrupted', 'disconnected', 'not_connected'))
);

-- The sweep and the active-rooms/moderator-count aggregates.
CREATE INDEX community_voice_chat_users_status_idx
    ON social.community_voice_chat_users (status, status_updated_at);

-- Wallet-scoped live-presence probes before call admission.
CREATE INDEX community_voice_chat_users_address_idx
    ON social.community_voice_chat_users (address);

-- ── scene moderation (comms-gatekeeper, place-scoped) ──────────────────────

-- Ownership of a place is resolved through explore/worlds, not stored here.
-- Social owns these tables; the comms gatekeeper writes them and the worlds
-- policy reads them (`worlds::policy`), both by shared SQL.
--
-- scene_admins.place_id is the scene's place, the storage scope the room
-- resolver reads from the active deployment: a world scene's identity
-- (explore.world_scene_place.identity as text), a Genesis scene's canonical
-- base parcel "x,y". A redeploy of the same place and an owner change write
-- nothing here, so the grants stay; another place has none. Read by primary
-- key on every scene-signed gatekeeper request of a non-owner; written by
-- POST/DELETE /scene-admin and the place removal cleanup (DATABASE.md
-- "Scene admin grants").
-- The effective base parcel "x,y" of a scene footprint: the declared base
-- when it is one of the parcels, else the numerically first parcel; NULL
-- when no parcel parses. This is the one SQL copy of the room resolver's
-- ParcelSet::effective_base over Parcel::parse (comms/src/world_identity.rs)
-- for the release scripts and the import loads; a test compares the two.
-- W is the White_Space that Rust's trim strips (\s excludes NBSP on some
-- locales). Leading zeros go before the bounded cast, so a long padding
-- parses and an oversized magnitude never overflows.
CREATE FUNCTION social.scene_base_parcel(parcels text[], declared_base text) RETURNS text
LANGUAGE sql IMMUTABLE AS $$
  WITH coordinates AS (
    SELECT declared, x, y, x::text || ',' || y::text AS canonical
      FROM (SELECT declared,
                   CASE WHEN length(m[2]) <= 10 THEN (m[1] || m[2])::bigint END AS x,
                   CASE WHEN length(m[4]) <= 10 THEN (m[3] || m[4])::bigint END AS y
              FROM (SELECT p AS pointer, false AS declared FROM unnest(parcels) p
                    UNION ALL SELECT declared_base, true) inputs,
                   regexp_match(pointer, replace('^W(-?)0*([0-9]+)W,W(-?)0*([0-9]+)W$', 'W',
                       U&'[\0009-\000D\0020\0085\00A0\1680\2000-\200A\2028\2029\202F\205F\3000]*')) m) bounded
     WHERE x BETWEEN -2147483648 AND 2147483647 AND y BETWEEN -2147483648 AND 2147483647)
  SELECT f.canonical FROM coordinates f WHERE NOT f.declared
   ORDER BY f.canonical IS DISTINCT FROM (SELECT canonical FROM coordinates WHERE declared), f.x, f.y
   LIMIT 1
$$;

CREATE TABLE social.scene_admins (
    place_id text NOT NULL,
    admin_address text NOT NULL,
    added_by text NOT NULL,
    added_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    active boolean NOT NULL DEFAULT true,
    removed_at timestamp without time zone,
    CONSTRAINT scene_admins_pkey PRIMARY KEY (place_id, admin_address),
    CONSTRAINT scene_admins_removed_check
        CHECK ((active AND removed_at IS NULL) OR (NOT active AND removed_at IS NOT NULL))
);

CREATE TABLE social.scene_bans (
    place_id text NOT NULL,
    banned_address text NOT NULL,
    banned_by text NOT NULL,
    banned_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT scene_bans_pkey PRIMARY KEY (place_id, banned_address)
);

-- The bans listing (ORDER BY banned_at DESC) with its count(*) OVER ().
CREATE INDEX scene_bans_place_time_idx ON social.scene_bans (place_id, banned_at DESC);

-- What each Admin Tools video screen of a scene shows, as an admin of the
-- place last set it (/scene-screens). One row per screen: `entity` is the
-- screen's entity number in the deployment `scene_id`, so only requests of
-- that deployment read the row, and the first write of another deployment
-- of the place deletes it. Read once by `place_id` when a client starts the
-- scene; written when an admin changes a screen (DATABASE.md "Scene
-- screens").
CREATE TABLE social.scene_screens (
    place_id text NOT NULL,
    entity bigint NOT NULL,
    scene_id text NOT NULL,
    src text NOT NULL,
    playing boolean,
    volume real,
    looping boolean,
    source text,
    updated_by text NOT NULL,
    updated_at timestamp without time zone NOT NULL,
    CONSTRAINT scene_screens_pkey PRIMARY KEY (place_id, entity),
    CONSTRAINT scene_screens_entity_check CHECK (entity BETWEEN 0 AND 4294967295),
    CONSTRAINT scene_screens_src_check CHECK (length(src) <= 2048),
    CONSTRAINT scene_screens_volume_check CHECK (volume IS NULL OR volume BETWEEN 0 AND 1),
    CONSTRAINT scene_screens_source_check CHECK (source IS NULL OR source IN ('live', 'dcl-cast'))
);

-- The RTMP ingress credential of a place's stream (/scene-stream-access).
-- One active row per place; a reset or a removal deactivates the row and
-- keeps it. `streaming`/`streaming_start_time` follow the LiveKit ingress
-- webhooks of the active row.
CREATE TABLE social.scene_stream_access (
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    place_id text NOT NULL,
    streaming_url text NOT NULL,
    streaming_key text NOT NULL,
    ingress_id text,
    room_id text,
    admin_place_key text,
    generated_by text NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    expiration_time timestamp without time zone,
    streaming boolean NOT NULL DEFAULT false,
    streaming_start_time timestamp without time zone,
    streaming_state_version bigint NOT NULL DEFAULT 0,
    streaming_checked_at timestamp without time zone,
    cleanup_retry_at timestamp without time zone,
    active boolean NOT NULL DEFAULT true,
    CONSTRAINT scene_stream_access_pkey PRIMARY KEY (id)
);

-- The per-place active-credential lookup, and the one-active invariant.
CREATE UNIQUE INDEX scene_stream_access_active_place_key
    ON social.scene_stream_access (place_id) WHERE active;

-- The ingress_started/ingress_ended webhook updates of the active row.
CREATE INDEX scene_stream_access_active_ingress_idx
    ON social.scene_stream_access (ingress_id) WHERE active;

-- Cast 2.0: the streamer, presentation-bot and stream-info lookups of a
-- streaming key (stream-info is unauthenticated), and the presenter routes'
-- lookup of the active credential streaming into a room. Active rows only:
-- at most one per place, while replaced rows accumulate.
CREATE INDEX scene_stream_access_active_key_idx
    ON social.scene_stream_access (streaming_key) WHERE active;
CREATE INDEX scene_stream_access_active_room_idx
    ON social.scene_stream_access (room_id) WHERE active;

-- A world scene's key is stored under its scene's place. An older binary
-- stores a new world key under the world's catalogue place (with the scene in
-- `admin_place_key`): that insert is refused, so a mixed rollout cannot leave
-- two keys streaming into one room. Rows already stored, imported rows
-- (`admin_place_key` NULL) and updates are untouched.
CREATE FUNCTION social.scene_stream_access_scene_place() RETURNS trigger AS $$
BEGIN
    IF starts_with(NEW.room_id, 'w1:') AND NEW.admin_place_key IS NOT NULL
       AND NEW.admin_place_key <> '' AND NEW.place_id <> NEW.admin_place_key THEN
        RAISE EXCEPTION 'a world scene stream key is stored under its scene place'
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER scene_stream_access_scene_place
    BEFORE INSERT ON social.scene_stream_access
    FOR EACH ROW EXECUTE FUNCTION social.scene_stream_access_scene_place();

-- Comms-owned streaming cleanup intents: no FK, so revocation survives place/access removal.
CREATE TABLE social.scene_stream_cleanup (
 access_id uuid PRIMARY KEY, place_id text NOT NULL, ingress_id text,
 notification_kind text CHECK (notification_kind IN ('streaming_key_reset', 'streaming_key_revoke', 'streaming_key_expired', 'streaming_time_exceeded')),
 occurred_at timestamp without time zone NOT NULL, due_at timestamp without time zone NOT NULL,
 claim_token uuid, claim_until timestamp without time zone,
 attempts integer NOT NULL DEFAULT 0 CHECK (attempts >= 0), ingress_deleted boolean NOT NULL DEFAULT false,
 recipient text, metadata jsonb, source_context jsonb,
 recipients text[] NOT NULL DEFAULT '{}', recipients_resolved boolean NOT NULL DEFAULT false,
 recipient_cursor integer NOT NULL DEFAULT 0 CHECK (recipient_cursor >= 0),
 notification_started boolean NOT NULL DEFAULT false
);
-- Bounded ordered cleanup retries.
CREATE INDEX scene_stream_cleanup_due_idx ON social.scene_stream_cleanup (due_at, access_id);

-- Bounded expiry/time-limit selection; moving time predicates stay in the queries.
CREATE INDEX scene_stream_access_key_expiry_idx ON social.scene_stream_access ((COALESCE(expiration_time, created_at + interval '4 days')), id) WHERE active;
CREATE INDEX scene_stream_access_stream_start_idx ON social.scene_stream_access (streaming_start_time, id) WHERE active AND streaming;

-- ── platform moderation ────────────────────────────────────────────────────

-- A ban is in force iff lifted_at IS NULL AND (expires_at IS NULL OR
-- expires_at > $now). One in-force ban per address, enforced by the ban
-- write under pg_advisory_xact_lock(hashtext(address)) (the expiry half is
-- time-dependent, so no unique index can express it).
CREATE TABLE social.user_bans (
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    banned_address text NOT NULL,
    banned_by text NOT NULL,
    reason text NOT NULL,
    custom_message text,
    banned_device_id text,
    banned_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    expires_at timestamp without time zone,
    lifted_at timestamp without time zone,
    lifted_by text,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT user_bans_pkey PRIMARY KEY (id),
    CONSTRAINT user_bans_lift_check
        CHECK ((lifted_at IS NULL AND lifted_by IS NULL) OR (lifted_at IS NOT NULL AND lifted_by IS NOT NULL))
);

-- The connection-ban probe (every LiveKit token), get_status (latest in
-- force) and the admin "active bans" listing; expiry is filtered per row.
CREATE INDEX user_bans_open_by_address_idx
    ON social.user_bans (banned_address, banned_at DESC) WHERE lifted_at IS NULL;
-- The device half of the probe (a banned device under a new wallet).
CREATE INDEX user_bans_open_by_device_idx
    ON social.user_bans (banned_device_id) WHERE lifted_at IS NULL AND banned_device_id IS NOT NULL;

-- Comms-owned retry state beside legacy moderation tables. Network I/O never
-- holds these claims' SQL transactions. Unfinished intents have no retention cap.
CREATE TABLE social.livekit_removal_intents (
    root_key text NOT NULL,
    target_key text NOT NULL DEFAULT '',
    generation uuid NOT NULL,
    cause_kind text NOT NULL,
    wallet text NOT NULL,
    actor text NOT NULL,
    ban_id uuid,
    place_id text,
    scene_version timestamp without time zone,
    scope jsonb NOT NULL DEFAULT '[]'::jsonb,
    room_name text,
    room_sid text,
    participant_identity text,
    cursor_room text NOT NULL DEFAULT '',
    cursor_sid text NOT NULL DEFAULT '',
    cursor_identity text NOT NULL DEFAULT '',
    attempts integer NOT NULL DEFAULT 0,
    next_attempt_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    claim_id uuid,
    claim_until timestamp without time zone,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT livekit_removal_intents_pkey PRIMARY KEY (root_key, target_key),
    CONSTRAINT livekit_removal_intents_cause CHECK (cause_kind IN ('platform', 'scene', 'block', 'connection')),
    CONSTRAINT livekit_removal_intents_attempts CHECK (attempts >= 0),
    CONSTRAINT livekit_removal_intents_scope CHECK (jsonb_typeof(scope) = 'array'),
    CONSTRAINT livekit_removal_intents_claim CHECK ((claim_id IS NULL) = (claim_until IS NULL)),
    CONSTRAINT livekit_removal_intents_target CHECK (target_key = '' OR (room_name IS NOT NULL AND room_sid IS NOT NULL AND participant_identity IS NOT NULL))
);
CREATE INDEX livekit_removal_intents_due_idx ON social.livekit_removal_intents (next_attempt_at, created_at, root_key, target_key);
CREATE INDEX livekit_removal_intents_room_idx ON social.livekit_removal_intents (room_name, room_sid) WHERE room_name IS NOT NULL;

-- Comms-owned shared-secret throttle of the world comms mints, shared by every
-- replica. Each secret check first reserves an attempt for (world key, caller
-- IP source or wallet, lowercase) with one PK upsert; the row is deleted on a
-- right secret or by the comms-secret-attempts-sweep job once its 60 s window
-- has passed. Rows are tiny and short-lived: bounded by recent secret callers.
CREATE TABLE social.world_secret_attempts (
    world_name text NOT NULL,
    subject text NOT NULL,
    attempts integer NOT NULL,
    window_start timestamp without time zone NOT NULL,
    CONSTRAINT world_secret_attempts_pkey PRIMARY KEY (world_name, subject),
    CONSTRAINT world_secret_attempts_positive CHECK (attempts > 0)
);
-- The expiry sweep.
CREATE INDEX world_secret_attempts_window_idx ON social.world_secret_attempts (window_start);

-- Comms charges each original player token to its World lobby or to the
-- aggregate of the World's scenes. LiveKit identities are unique within a room.
CREATE TABLE social.world_admission_reservations (
    world_name text NOT NULL,
    scenes boolean NOT NULL,
    room text NOT NULL,
    identity text NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    grant_id uuid NOT NULL DEFAULT gen_random_uuid(),
    created_at timestamp with time zone NOT NULL DEFAULT clock_timestamp(),
    source_key bytea NOT NULL DEFAULT ''::bytea,
    redeemed_at timestamp with time zone,
    PRIMARY KEY (world_name, scenes, room, identity)
);
CREATE INDEX world_admission_reservations_scope_idx ON social.world_admission_reservations (world_name, scenes, expires_at);
CREATE UNIQUE INDEX world_admission_reservations_grant_idx ON social.world_admission_reservations (grant_id);
CREATE INDEX world_admission_reservations_expiry_idx ON social.world_admission_reservations (expires_at);

-- Keep the latest edit cutoff even after successful enforcement: refreshed tokens can reconnect.
CREATE TABLE social.world_access_rechecks (
    world_name text PRIMARY KEY,
    revision uuid NOT NULL DEFAULT gen_random_uuid(),
    changed_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', clock_timestamp()),
    next_attempt_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now())
);
-- The due scan reads this index from the front. A completed check parks its
-- row at infinity, at the end, so the scan never reads enforced history.
CREATE INDEX world_access_rechecks_due_idx ON social.world_access_rechecks (next_attempt_at, world_name);

-- Gatekeeper records successful password admission for the authenticated Pulse session.
CREATE TABLE social.pulse_world_password_admissions (
    world_name text NOT NULL REFERENCES worlds.worlds(name) ON DELETE CASCADE,
    wallet text NOT NULL,
    session text NOT NULL,
    authorized_at timestamp without time zone NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    PRIMARY KEY (world_name, wallet, session)
);
CREATE INDEX pulse_world_password_admissions_expiry_idx
    ON social.pulse_world_password_admissions (expires_at);

CREATE TABLE social.user_warnings (
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    warned_address text NOT NULL,
    warned_by text NOT NULL,
    reason text NOT NULL,
    warned_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT user_warnings_pkey PRIMARY KEY (id)
);

-- A wallet's warnings, newest first.
CREATE INDEX user_warnings_address_idx ON social.user_warnings (warned_address, warned_at DESC);

-- Latest connection facts per player, upserted best-effort on token minting
-- (0006); the device id is what a ban snapshots.
CREATE TABLE social.player_connections (
    address text NOT NULL,
    ip_address text,
    device_id text,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT player_connections_pkey PRIMARY KEY (address)
);

-- ── player reports ─────────────────────────────────────────────────────────

-- A report is inserted AFTER its evidence slots (presign mints the slots,
-- upload fills them, submit files the report), so no FK from the slots.
CREATE TABLE social.player_reports (
    id uuid NOT NULL,
    reporter_address text NOT NULL,
    reported_address text NOT NULL,
    reason text NOT NULL,
    description text NOT NULL,
    additional_comments text,
    evidence_keys text[] NOT NULL DEFAULT '{}',
    status text NOT NULL DEFAULT 'open',
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT player_reports_pkey PRIMARY KEY (id)
);

-- The moderator listings: by reported wallet, by status, and unfiltered,
-- each newest first.
CREATE INDEX player_reports_reported_idx ON social.player_reports (reported_address, created_at DESC);
CREATE INDEX player_reports_status_idx ON social.player_reports (status, created_at DESC);
CREATE INDEX player_reports_created_idx ON social.player_reports (created_at DESC);
-- The hourly per-reporter limit.
CREATE INDEX player_reports_reporter_idx ON social.player_reports (reporter_address, created_at);

-- One slot per declared evidence file; `content_hash` is the CID of the
-- bytes in the ONE blob store, set with `uploaded_at` by the one upload the
-- slot takes. `source_key` is the client address bucket of the presign (an
-- IPv4 address or an IPv6 /64), for the address's share of the node's bound;
-- a presign clears it on slots older than the bound's 24 hours.
CREATE TABLE social.player_report_evidence (
    report_id uuid NOT NULL,
    evidence_key text NOT NULL,
    reporter_address text NOT NULL,
    filename text NOT NULL,
    content_type text NOT NULL,
    declared_size bigint NOT NULL,
    content_hash text,
    uploaded_at timestamp without time zone,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    source_key text,
    -- The blob tree that holds the slot's bytes: 'content' (the common tree, legacy) or
    -- 'report-evidence' (the restricted tree); the collector keeps only that tree's copy.
    storage_namespace text NOT NULL DEFAULT 'content',
    CONSTRAINT player_report_evidence_pkey PRIMARY KEY (report_id, evidence_key),
    CONSTRAINT player_report_evidence_upload_check CHECK ((uploaded_at IS NULL) = (content_hash IS NULL)),
    CONSTRAINT player_report_evidence_namespace_check CHECK (storage_namespace IN ('content', 'report-evidence'))
);

-- The per-reporter pending-slot quota.
CREATE INDEX player_report_evidence_reporter_idx ON social.player_report_evidence (reporter_address, created_at);
-- The orphan sweep (oldest unsubmitted slots first, in batches) and the
-- node bound's slots still in their upload time.
CREATE INDEX player_report_evidence_created_idx ON social.player_report_evidence (created_at);
-- The node bound's slots that hold a file, over the last 24 hours.
CREATE INDEX player_report_evidence_uploaded_idx ON social.player_report_evidence (created_at) WHERE content_hash IS NOT NULL;
-- The slots whose address bucket is still to clear (oldest first, in batches).
CREATE INDEX player_report_evidence_source_idx ON social.player_report_evidence (created_at) WHERE content_hash IS NOT NULL AND source_key IS NOT NULL;

-- ── notifications ──────────────────────────────────────────────────────────

-- In-app delivery state is read/read_at on the row; occurred_at is the wire's
-- epoch-ms `timestamp`/`from` at ms precision, converted at the edge.
CREATE TABLE social.notifications (
    id uuid NOT NULL,
    address text NOT NULL,
    type text NOT NULL,
    metadata jsonb NOT NULL DEFAULT '{}'::jsonb,
    broadcast_key text,
    occurred_at timestamp(3) without time zone NOT NULL,
    read boolean NOT NULL DEFAULT false,
    read_at timestamp(3) without time zone,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    in_app boolean NOT NULL DEFAULT true,
    CONSTRAINT notifications_pkey PRIMARY KEY (id),
    CONSTRAINT notifications_read_check CHECK ((read AND read_at IS NOT NULL) OR (NOT read AND read_at IS NULL))
);

-- The bell's poll (`address = $me AND occurred_at > $from ORDER BY
-- occurred_at DESC LIMIT n`) and its keyset tie-breaker.
CREATE INDEX notifications_address_time_idx
    ON social.notifications (address, occurred_at DESC, id DESC);
-- The onlyUnread poll (`address = $1 AND NOT read ORDER BY occurred_at DESC,
-- id DESC`: the statement spells NOT read so the generic plan matches the
-- partial predicate, and carries the keyset tie-breaker).
CREATE INDEX notifications_unread_idx
    ON social.notifications (address, occurred_at DESC, id DESC) WHERE NOT read;
-- Event history adoption probes one wallet/type/event in created order.
-- Keyed carriers leave this index; other producers without an eventId do not enter it.
CREATE INDEX notifications_event_history_idx
    ON social.notifications (address, type, (metadata->>'eventId'), created_at, id)
    WHERE broadcast_key IS NULL AND metadata->>'eventId' IS NOT NULL;
-- A re-run broadcast is idempotent per recipient.
CREATE UNIQUE INDEX notifications_broadcast_uidx
    ON social.notifications (address, broadcast_key) WHERE broadcast_key IS NOT NULL;

-- A producer's address-less notification, stored once and listed in every
-- wallet's inbox (no subscription needed). id = v5 (namespace
-- 3f8a52d4-9c1e-4b07-a62d-71e05c9318bb) over the JSON `["<type>",null,"<eventKey>"]`;
-- a repeat updates metadata/occurred_at. Few rows (announcements), read on each
-- poll; listed and kept only within NOTIFICATIONS_BROADCAST_HORIZON_DAYS.
CREATE TABLE social.broadcast_notifications (
    id uuid NOT NULL,
    type text NOT NULL,
    metadata jsonb NOT NULL DEFAULT '{}'::jsonb,
    occurred_at timestamp(3) without time zone NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT broadcast_notifications_pkey PRIMARY KEY (id)
);
-- The poll's `occurred_at >= $from ORDER BY occurred_at DESC, id DESC LIMIT n`.
CREATE INDEX broadcast_notifications_time_idx
    ON social.broadcast_notifications (occurred_at DESC, id DESC);

-- Per-wallet read state of a broadcast; absent = unread.
CREATE TABLE social.broadcast_reads (
    broadcast_id uuid NOT NULL REFERENCES social.broadcast_notifications (id) ON DELETE CASCADE,
    address text NOT NULL,
    read_at timestamp(3) without time zone NOT NULL,
    CONSTRAINT broadcast_reads_pkey PRIMARY KEY (broadcast_id, address)
);

-- Social owns event delivery intents and progress. Explore inserts transitions
-- in its authoring transaction; Social inserts occurrence notices. No FK: the event
-- mirror may remove a catalogue row while an already-committed host notice
-- still needs delivery. Payload snapshots keep that dispatch recoverable.
CREATE TABLE social.event_notification_intents (
    id uuid PRIMARY KEY,
    event_id text NOT NULL,
    kind text NOT NULL,
    event jsonb NOT NULL,
    local_event boolean NOT NULL,
    occurrence_start timestamp without time zone,
    occurred_at timestamp without time zone NOT NULL,
    dispatch_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    recipient_after text NOT NULL DEFAULT '',
    processed_at timestamp without time zone,
    CONSTRAINT event_notification_intents_kind_check CHECK (kind IN ('event_approved', 'event_rejected', 'event_deleted', 'event_created', 'events_starts_soon', 'events_started')),
    CONSTRAINT event_notification_intents_occurrence_check CHECK ((kind IN ('events_starts_soon', 'events_started')) = (occurrence_start IS NOT NULL))
);
-- The social worker claims unfinished dispatches in bounded pages; locked
-- rows are skipped, and its recipient cursor advances with delivery inserts.
CREATE INDEX event_notification_intents_pending_idx
    ON social.event_notification_intents (dispatch_at, id) WHERE processed_at IS NULL;

-- A retained occurrence is the durable scan checkpoint, including empty or
-- suppressed delivery. Catch-up is one hour; completed rows remain 30 days.
CREATE UNIQUE INDEX event_notification_occurrence_idx
    ON social.event_notification_intents (event_id, occurrence_start, kind)
    WHERE occurrence_start IS NOT NULL;
-- Completed queue retention deletes bounded old batches, never pending work.
CREATE INDEX event_notification_retention_idx
    ON social.event_notification_intents (processed_at, id) WHERE processed_at IS NOT NULL;

-- Explicit delivery state for the out-of-process channels; the worker claims
-- a bounded due set (`state = 'pending' AND next_attempt_at <= $now`) with
-- FOR UPDATE SKIP LOCKED, sends outside the transaction, records the outcome.
CREATE TABLE social.notification_deliveries (
    notification_id uuid NOT NULL REFERENCES social.notifications (id) ON DELETE CASCADE,
    channel text NOT NULL,
    state text NOT NULL DEFAULT 'pending',
    attempts integer NOT NULL DEFAULT 0,
    next_attempt_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    last_error text,
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT notification_deliveries_pkey PRIMARY KEY (notification_id, channel),
    CONSTRAINT notification_deliveries_channel_check CHECK (channel IN ('email', 'push')),
    CONSTRAINT notification_deliveries_state_check CHECK (state IN ('pending', 'sent', 'failed', 'skipped')),
    CONSTRAINT notification_deliveries_attempts_check CHECK (attempts >= 0)
);

-- The worker's due set; `now` is the bind, never the predicate.
CREATE INDEX notification_deliveries_due_idx
    ON social.notification_deliveries (next_attempt_at, notification_id) WHERE state = 'pending';

-- Retention: terminal rows oldest first, deleted in bounded batches after 30 days.
CREATE INDEX notification_deliveries_terminal_idx
    ON social.notification_deliveries (updated_at) WHERE state <> 'pending';

-- details is the @dcl/schemas SubscriptionDetails document, read and written
-- as a unit; the 0001 unconfirmed_email/email_confirmation_token columns were
-- superseded by unconfirmed_emails (0002) and are not carried.
CREATE TABLE social.subscriptions (
    address text NOT NULL,
    email text,
    details jsonb NOT NULL DEFAULT '{}'::jsonb,
    is_credits_workflow boolean NOT NULL DEFAULT false,
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT subscriptions_pkey PRIMARY KEY (address)
);

-- The cross-account "email already used" check.
CREATE INDEX subscriptions_email_idx ON social.subscriptions (lower(email)) WHERE email IS NOT NULL;

-- A pending email change never overwrites the confirmed one until its code
-- is presented.
CREATE TABLE social.unconfirmed_emails (
    address text NOT NULL,
    email text NOT NULL,
    code text NOT NULL,
    source text NOT NULL DEFAULT 'account',
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT unconfirmed_emails_pkey PRIMARY KEY (address)
);

-- Per-scope opt-outs (scope = 'community', scope_id = the community id).
CREATE TABLE social.subscription_opt_outs (
    address text NOT NULL,
    scope text NOT NULL,
    scope_id text NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT subscription_opt_outs_pkey PRIMARY KEY (address, scope, scope_id)
);

-- "Online since" proxy: the most recent authenticated list fetch, upserted
-- with GREATEST so replicas never move it backwards.
CREATE TABLE social.notification_reader_seen (
    address text NOT NULL,
    last_fetch_at timestamp(3) without time zone NOT NULL,
    CONSTRAINT notification_reader_seen_pkey PRIMARY KEY (address)
);

-- ── badges ─────────────────────────────────────────────────────────────────

-- The catalog (the badges section at the end seeds upstream's). A badge is
-- public once published_at is set; archived_at retires it: still listed and
-- kept by its earners, never awarded again. Awardable = published and not
-- archived (badges::progress checks it under FOR SHARE, so an archive waits
-- for an in-flight award). created_at, then id, is the catalog order.
-- criteria_steps is a single badge's target (a tiered badge's targets are its
-- tiers'). category is upstream's enum. assets is the { "2d": {...}, "3d": {...} }
-- document of paths relative to the node's badge asset base; a tiered
-- badge's art is its tiers'.
CREATE TABLE social.badge_definitions (
    id text NOT NULL,
    name text NOT NULL,
    description text,
    category text,
    is_tier boolean NOT NULL DEFAULT false,
    assets jsonb NOT NULL DEFAULT '{}'::jsonb,
    criteria_steps integer,
    published_at timestamp without time zone,
    archived_at timestamp without time zone,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT badge_definitions_pkey PRIMARY KEY (id),
    CONSTRAINT badge_definitions_category_check
        CHECK (category IN ('Explorer', 'Collector', 'Creator', 'Socializer', 'Builder')),
    CONSTRAINT badge_definitions_criteria_steps_check CHECK (criteria_steps > 0),
    CONSTRAINT badge_definitions_tier_steps_check CHECK (NOT is_tier OR criteria_steps IS NULL)
);

-- A tiered badge's goals; ordinal is upstream's position - 1. Earned tiers
-- (user_achieved_tiers) name the tier id, not the row, so the ordinal is
-- unique but deferred: a reorder swaps ordinals inside one transaction.
CREATE TABLE social.badge_tiers (
    badge_id text NOT NULL REFERENCES social.badge_definitions (id) ON DELETE CASCADE,
    tier_id text NOT NULL,
    tier_name text NOT NULL,
    description text,
    assets jsonb NOT NULL DEFAULT '{}'::jsonb,
    criteria_steps integer NOT NULL,
    ordinal integer NOT NULL DEFAULT 0,
    CONSTRAINT badge_tiers_pkey PRIMARY KEY (badge_id, tier_id),
    CONSTRAINT badge_tiers_criteria_steps_check CHECK (criteria_steps > 0),
    CONSTRAINT badge_tiers_ordinal_check CHECK (ordinal >= 0),
    CONSTRAINT badge_tiers_badge_ordinal_key UNIQUE (badge_id, ordinal) DEFERRABLE INITIALLY DEFERRED
);

-- granted_by distinguishes a console grant from an event-consumer write.
-- progress is upstream's per-badge document verbatim (`steps` plus each
-- evaluator's dedup/resume state); steps_done is its `steps`, the counter
-- the targets compare against, and the two change together
-- (badges::progress::apply_progress).
CREATE TABLE social.user_badge_progress (
    address text NOT NULL,
    badge_id text NOT NULL REFERENCES social.badge_definitions (id) ON DELETE CASCADE,
    steps_done integer NOT NULL DEFAULT 0,
    completed_at timestamp without time zone,
    last_completed_tier_id text,
    granted_by text,
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    progress jsonb NOT NULL DEFAULT '{}'::jsonb,
    CONSTRAINT user_badge_progress_pkey PRIMARY KEY (address, badge_id),
    CONSTRAINT user_badge_progress_steps_check CHECK (steps_done >= 0),
    CONSTRAINT user_badge_progress_progress_check CHECK (jsonb_typeof(progress) = 'object')
);

CREATE TABLE social.user_achieved_tiers (
    address text NOT NULL,
    badge_id text NOT NULL REFERENCES social.badge_definitions (id) ON DELETE CASCADE,
    tier_id text NOT NULL,
    completed_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    granted_by text,
    granted_at timestamp without time zone,
    CONSTRAINT user_achieved_tiers_pkey PRIMARY KEY (address, badge_id, tier_id)
);

-- Append-only; revoke deletes the user rows, so provenance lands here.
CREATE TABLE social.badge_admin_audit (
    id bigint GENERATED ALWAYS AS IDENTITY,
    action text NOT NULL,
    address text NOT NULL,
    badge_id text NOT NULL,
    tier_id text,
    actor text NOT NULL,
    acted_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT badge_admin_audit_pkey PRIMARY KEY (id),
    CONSTRAINT badge_admin_audit_action_check CHECK (action IN ('grant', 'revoke'))
);

-- The badge processor's durable read positions, one row per source, advanced
-- in the transaction that writes the progress the rows it passed produced:
-- `client_events` (social.client_events.seq), `deployments`
-- (content.deployments.id), `friend_first_wear` (content.deployments.id, for
-- the notification producer), `sales:<table>:<network>` (block_number,
-- log_index of a shop log) and the recount passes (`position` counts the
-- passes, the first of which writes no notification; `resume_after` is the
-- last wallet the pass in progress recounted, NULL between passes).
CREATE TABLE social.badge_cursors (
    source text NOT NULL,
    position bigint NOT NULL,
    log_index integer NOT NULL DEFAULT 0,
    resume_after text,
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT badge_cursors_pkey PRIMARY KEY (source)
);

-- Ids an id cursor (`client_events`, `deployments`, `friend_first_wear`)
-- passed without seeing their rows, `lo..=hi`: a value drawn by a transaction still open when the
-- cursor read past it (sequence order is not commit order), or one that
-- never commits (a rollback, an ON CONFLICT that burned it). Every batch
-- re-reads them and processes a row that appeared; a gap is dropped once
-- every transaction that held an id when it was found has ended (`horizon`,
-- the id of the transaction that found it, taken after its scan, at or
-- below a later snapshot's xmin) and it is older than the processor's
-- grace, and then again for the transactions open when the grace ran out
-- (`restamped`: `horizon` replaced by a later batch's id). At most 5,000
-- per source: at the cap the cursor holds.
CREATE TABLE social.badge_cursor_gaps (
    source text NOT NULL,
    lo bigint NOT NULL,
    hi bigint NOT NULL,
    horizon bigint NOT NULL,
    seen_at timestamp without time zone NOT NULL,
    restamped boolean NOT NULL DEFAULT false,
    CONSTRAINT badge_cursor_gaps_pkey PRIMARY KEY (source, lo),
    CONSTRAINT badge_cursor_gaps_range_check CHECK (lo <= hi),
    CONSTRAINT badge_cursor_gaps_source_fkey FOREIGN KEY (source)
        REFERENCES social.badge_cursors (source) ON DELETE CASCADE
);

-- Append-only; one row per catalog write of the admin routes
-- (badges::catalog): an upsert with the definition it wrote, or one
-- publication or archive transition. No foreign key: it outlives the row.
CREATE TABLE social.badge_catalog_audit (
    id bigint GENERATED ALWAYS AS IDENTITY,
    action text NOT NULL,
    badge_id text NOT NULL,
    definition jsonb,
    actor text NOT NULL,
    acted_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT badge_catalog_audit_pkey PRIMARY KEY (id),
    CONSTRAINT badge_catalog_audit_action_check
        CHECK (action IN ('upsert', 'publish', 'unpublish', 'archive', 'unarchive'))
);

-- Presence badges (upstream presence_badges, same columns): where a catalog
-- badge counts (a scene by its base parcel, or a world), inside which UTC
-- window, and the rule: a visit, or a stay of required_seconds. The badge's
-- criteria_steps is required_seconds for a stay and 1 for a visit. Config
-- only; no ON DELETE: a configured badge is archived, not deleted.
CREATE TABLE social.presence_badges (
    badge_id text NOT NULL REFERENCES social.badge_definitions (id),
    location_kind text NOT NULL,
    parcel text,
    world_name text,
    window_start timestamp without time zone NOT NULL,
    window_end timestamp without time zone NOT NULL,
    mode text NOT NULL,
    required_seconds integer NOT NULL DEFAULT 0,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT presence_badges_pkey PRIMARY KEY (badge_id),
    CONSTRAINT presence_badges_location_check CHECK (
        (location_kind = 'scene' AND parcel IS NOT NULL
         AND parcel ~ '^(0|-?[1-9][0-9]{0,2}),(0|-?[1-9][0-9]{0,2})$' AND world_name IS NULL)
        OR (location_kind = 'world' AND world_name IS NOT NULL AND parcel IS NULL)),
    CONSTRAINT presence_badges_window_check CHECK (window_end > window_start),
    CONSTRAINT presence_badges_mode_check CHECK (
        (mode = 'visit' AND required_seconds = 0) OR (mode = 'stay' AND required_seconds > 0))
);

-- The presence flow's runtime state (upstream #246's tables, social/src/
-- badges/presence). Every instant that meets a LiveKit event time or the
-- progress document's `intervals` is epoch milliseconds (bigint), as
-- upstream's; only the local arrival time is a timestamp.
--
-- presence_events: the gatekeeper's verified wallet joins and leaves of
-- scene and world rooms, queued by the webhook and deleted by the
-- `badges-presence` job in the transaction that applies each one (the queue
-- is its own cursor: a row a slower writer commits behind a later seq is
-- still there on the next pass). event_id is LiveKit's webhook id, so a
-- redelivered webhook is one row; seq is the apply order. Rows exist only
-- between a webhook and the next pass.
CREATE TABLE social.presence_events (
    seq bigint GENERATED ALWAYS AS IDENTITY,
    event_id text NOT NULL,
    kind text NOT NULL,
    room_type text NOT NULL,
    realm_name text NOT NULL,
    scene_id text,
    wallet text NOT NULL,
    session_id text NOT NULL,
    event_time_ms bigint NOT NULL,
    received_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT presence_events_pkey PRIMARY KEY (event_id),
    CONSTRAINT presence_events_kind_check CHECK (kind IN ('join', 'leave')),
    CONSTRAINT presence_events_room_type_check CHECK (room_type IN ('scene', 'world')),
    CONSTRAINT presence_events_session_check CHECK (session_id <> '')
);
-- the job's ORDER BY seq LIMIT n
CREATE UNIQUE INDEX presence_events_seq_idx ON social.presence_events (seq);

-- An open visit: a wallet's connections to one room, counted for one badge.
-- joins and sessions are parallel (a wallet can hold several connections to
-- a room; a leave ends only its own session's); opened_at is the earliest
-- join. absences are the instants an occupancy observation first missed the
-- wallet (absent_since the current one); a leave after one proves nothing
-- past it. Dropping a badge's configuration drops its visits.
CREATE TABLE social.presence_visits (
    badge_id text NOT NULL REFERENCES social.presence_badges (badge_id) ON DELETE CASCADE,
    wallet text NOT NULL,
    room text NOT NULL,
    opened_at bigint NOT NULL,
    joins bigint[] NOT NULL,
    sessions text[] NOT NULL,
    realm_name text NOT NULL,
    parcel text,
    is_world boolean NOT NULL,
    last_checked_at bigint,
    absent_since bigint,
    absences bigint[] NOT NULL DEFAULT '{}',
    CONSTRAINT presence_visits_pkey PRIMARY KEY (badge_id, wallet, room),
    CONSTRAINT presence_visits_connections_check
        CHECK (cardinality(joins) = cardinality(sessions) AND cardinality(joins) > 0)
);
-- a leave's open visits of the wallet in its realm
CREATE INDEX presence_visits_wallet_realm_idx ON social.presence_visits (wallet, realm_name);
-- the sweeper's due visits, oldest first
CREATE INDEX presence_visits_opened_at_idx ON social.presence_visits (opened_at);
CREATE INDEX presence_visits_last_checked_at_opened_at_idx
    ON social.presence_visits (last_checked_at, opened_at);

-- Applied event keys and terminal-session markers (`ended|badge|wallet|room|
-- session`, `pending-leave|...`), so a redelivery applies once and an ended
-- session never reopens; pruned after the redelivery window.
CREATE TABLE social.presence_applied_events (
    event_id text NOT NULL,
    applied_at bigint NOT NULL,
    CONSTRAINT presence_applied_events_pkey PRIMARY KEY (event_id)
);
CREATE INDEX presence_applied_events_applied_at_idx ON social.presence_applied_events (applied_at);

-- A leave as a fact of its session (room is `world:<name>` for any room of a
-- world), kept for every badge of the place so a join of that session that
-- arrives later pairs with it; pruned after the redelivery window.
CREATE TABLE social.presence_pending_leaves (
    wallet text NOT NULL,
    room text NOT NULL,
    session_id text NOT NULL,
    left_at bigint NOT NULL,
    recorded_at bigint NOT NULL,
    CONSTRAINT presence_pending_leaves_pkey PRIMARY KEY (wallet, room, session_id)
);
CREATE INDEX presence_pending_leaves_recorded_at_idx ON social.presence_pending_leaves (recorded_at);

-- Each instant an observation first missed the wallet in a room, kept apart
-- from the visit row so a late join older than it is still capped by it.
CREATE TABLE social.presence_absence_facts (
    wallet text NOT NULL,
    room text NOT NULL,
    absence_at bigint NOT NULL,
    recorded_at bigint NOT NULL,
    CONSTRAINT presence_absence_facts_pkey PRIMARY KEY (wallet, room, absence_at)
);
CREATE INDEX presence_absence_facts_recorded_at_idx ON social.presence_absence_facts (recorded_at);

-- ── referral ───────────────────────────────────────────────────────────────

-- One row per invited wallet; first referrer wins (ON CONFLICT DO NOTHING).
CREATE TABLE social.referral_progress (
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    invited_user text NOT NULL,
    referrer text NOT NULL,
    status text NOT NULL DEFAULT 'pending',
    invited_user_ip text,
    signed_up_at timestamp without time zone,
    tier_granted boolean NOT NULL DEFAULT false,
    tier_granted_at timestamp without time zone,
    -- Set with the milestone grant; cleared once its reward and downstream
    -- effects finish. Claims without a response require provider reconciliation.
    reward_tier integer,
    reward_requested_at timestamp without time zone,
    reward_response jsonb,
    reward_retry_at timestamp without time zone,
    -- Confirmed reward ({tier, reward, notified}) while notification or image
    -- delivery remains pending. Known successful notifications are not resent.
    reward_paid jsonb,
    -- The source's no-TTL login-day set; whole-value reads, at most the
    -- configured minimum distinct UTC dates before the next login grants.
    login_days date[] NOT NULL DEFAULT '{}',
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT referral_progress_id_key UNIQUE (id),
    CONSTRAINT referral_progress_pkey PRIMARY KEY (invited_user),
    CONSTRAINT referral_progress_status_check
        CHECK (status IN ('pending', 'signed_up', 'tier_granted', 'rejected_ip_match')),
    CONSTRAINT referral_progress_not_self_check CHECK (invited_user <> referrer)
);

-- The referrer's `COUNT(*) WHERE status = 'tier_granted'` and progress list.
-- Its referrer prefix also bounds registration's referrer+IP count, which
-- compares each row's IP as inet (historical aliases included), so no index
-- on the stored IP text can serve it.
CREATE INDEX referral_progress_referrer_idx ON social.referral_progress (referrer, status);
CREATE INDEX referral_progress_granted_idx ON social.referral_progress (referrer) WHERE tier_granted;
-- drain_pending_rewards scans due retryable grants in retry-time and wallet order.
CREATE INDEX referral_progress_reward_due_idx ON social.referral_progress (reward_retry_at NULLS FIRST, invited_user)
    WHERE reward_tier IS NOT NULL AND (reward_requested_at IS NULL OR reward_response IS NOT NULL);

-- Authenticated Explorer login retries share one receipt per invited wallet and
-- login ID. The FK shares referral attribution's restore/deletion lifecycle.
-- At most 120 new IDs per rolling 24 hours of server receipt time are admitted
-- under its referral row lock;
-- the existing referral worker removes a bounded expiry batch each minute.
CREATE TABLE social.referral_login_receipts (
    invited_user text NOT NULL REFERENCES social.referral_progress(invited_user) ON DELETE CASCADE,
    login_id uuid NOT NULL,
    received_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', clock_timestamp()),
    expires_at timestamp without time zone NOT NULL,
    PRIMARY KEY (invited_user, login_id)
);
CREATE INDEX referral_login_receipts_expiry_idx
    ON social.referral_login_receipts (expires_at, invited_user, login_id);

-- Reward art returned by the rewards API after a tier's guarded transition;
-- source IDs and all historical snapshots survive imports and later updates.
CREATE TABLE social.referral_reward_images (
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    referrer text NOT NULL,
    reward_image_url text NOT NULL,
    tier integer NOT NULL CHECK (tier > 0),
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT referral_reward_images_pkey PRIMARY KEY (id)
);
CREATE INDEX referral_reward_images_referrer_idx ON social.referral_reward_images (referrer);


-- The invitedUsersAccepted count each referrer last saw.
CREATE TABLE social.referral_progress_viewed (
    referrer text NOT NULL,
    invites_accepted_viewed bigint NOT NULL DEFAULT 0,
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT referral_progress_viewed_pkey PRIMARY KEY (referrer)
);

-- The contact emails a referrer who reached the IRL-swag tier (100 accepted
-- invites) gave through POST /v1/referral-email; one row per submission, the
-- newest per referrer gates the next (once per 24 hours).
CREATE TABLE social.referral_emails (
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    referrer text NOT NULL,
    email text NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT referral_emails_pkey PRIMARY KEY (id),
    CONSTRAINT referral_emails_email_length_check CHECK (char_length(email) <= 254)
);

-- The referrer's newest submission (the 24-hour gate).
CREATE INDEX referral_emails_referrer_idx ON social.referral_emails (referrer, updated_at DESC);

-- ── media: translation cache ───────────────────────────────────────────────

-- Cache of an external engine's answer per (backend, target_lang,
-- sha256(source text)); rebuild = ask the engine again.
CREATE TABLE social.translation_cache (
    backend text NOT NULL,
    target_lang text NOT NULL,
    text_sha256 bytea NOT NULL,
    translated_text text NOT NULL,
    detected_language text NOT NULL DEFAULT 'en',
    detected_confidence real NOT NULL DEFAULT 1.0,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT translation_cache_pkey PRIMARY KEY (backend, target_lang, text_sha256),
    CONSTRAINT translation_cache_hash_len_check CHECK (octet_length(text_sha256) = 32)
);

-- ── media: profile images ──────────────────────────────────────────────────

-- The faces and bodies /profile-images rendered or fetched from its origin
-- for a profile entity whose own snapshot files this node does not hold: a
-- keyed index into the ONE blob store (blob_cid, the bytes' CIDv1, which
-- storage::gc counts as a reference). A profile entity never changes, so a
-- rendered row is current until the PROFILE_IMAGES_CACHE_MAX_BYTES sweep
-- drops it, oldest first; a copy of the origin's picture also ages out after
-- PROFILE_IMAGES_CACHE_TTL_SECONDS. Either way the next request derives it
-- again. entity_id names the profile, not a blob.
CREATE TABLE social.profile_images (
    entity_id text NOT NULL,
    kind text NOT NULL,
    blob_cid text NOT NULL,
    byte_size integer NOT NULL,
    source text NOT NULL,
    stored_at timestamp without time zone NOT NULL,
    CONSTRAINT profile_images_pkey PRIMARY KEY (entity_id, kind),
    CONSTRAINT profile_images_kind_check CHECK (kind IN ('face', 'body')),
    CONSTRAINT profile_images_source_check CHECK (source IN ('render', 'origin')),
    CONSTRAINT profile_images_size_check CHECK (byte_size > 0 AND byte_size <= 8388608)
);

-- The profile entities whose face and body are to be drawn: one row per
-- entity, written by the deployment trigger below, by a /profile-images
-- request that found nothing stored and by `catalyst
-- profile-images-backfill`, and claimed by `catalyst profile-images`
-- (DATABASE.md "Profile image jobs workload"). priority: 0 a reader waits, 1 a deployment, 2 the
-- backfill. A claim sets `rendering`, stamps its token in `claim` and moves
-- next_attempt_at to the end of its lease, so a worker that dies gives the
-- job back when the lease ends; what ends a claim names the token, so a
-- worker past its lease cannot touch a job another has taken since.
-- alone: the job runs in a renderer run of its own, after a shared run wrote
-- nothing for it. failures: how often the job ended `failed`. avatar_hash: what the pictures were drawn from, so a
-- profile with the same avatar takes them without a render.
CREATE TABLE social.profile_image_jobs (
    entity_id text NOT NULL,
    pointer text NOT NULL,
    entity_timestamp timestamp without time zone NOT NULL,
    priority smallint NOT NULL,
    status text NOT NULL DEFAULT 'queued',
    attempts integer NOT NULL DEFAULT 0,
    failures integer NOT NULL DEFAULT 0,
    download_retries integer NOT NULL DEFAULT 0,
    alone boolean NOT NULL DEFAULT false,
    next_attempt_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    claim uuid,
    avatar_hash text,
    last_error text,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT profile_image_jobs_pkey PRIMARY KEY (entity_id),
    CONSTRAINT profile_image_jobs_priority_check CHECK (priority BETWEEN 0 AND 2),
    CONSTRAINT profile_image_jobs_attempts_check CHECK (attempts >= 0),
    CONSTRAINT profile_image_jobs_failures_check CHECK (failures >= 0),
    CONSTRAINT profile_image_jobs_download_retries_check CHECK (download_retries >= 0),
    CONSTRAINT profile_image_jobs_status_check
        CHECK (status IN ('queued', 'rendering', 'done', 'reused', 'skipped', 'superseded', 'failed'))
);
-- The claim: open jobs, readers first, then the newest profile.
CREATE INDEX profile_image_jobs_open_idx ON social.profile_image_jobs (priority, entity_timestamp DESC)
    WHERE status IN ('queued', 'rendering');
-- The claim of a job that retries alone: without it a worker reads every
-- open job to learn that none retries. Few rows: only jobs a run failed on.
CREATE INDEX profile_image_jobs_alone_idx ON social.profile_image_jobs (priority, entity_timestamp DESC)
    WHERE status IN ('queued', 'rendering') AND alone;
-- The retention delete of closed jobs, each kind by its own age.
CREATE INDEX profile_image_jobs_closed_idx ON social.profile_image_jobs (status, updated_at)
    WHERE status NOT IN ('queued', 'rendering');
-- The reuse probe: the newest drawn entities with the same avatar. In the
-- order the probe reads, so it stops at the first few that still hold their
-- drawn pictures however many profiles wear a common avatar.
CREATE INDEX profile_image_jobs_avatar_hash_updated_idx ON social.profile_image_jobs (avatar_hash, updated_at DESC)
    WHERE status IN ('done', 'reused');

-- Whether a worker serves this database: `catalyst profile-images` stamps
-- seen_at when it starts and every ten minutes while it runs. The deployment
-- trigger below queues a job only while a worker was seen in the last seven
-- days, so a database no worker serves collects no jobs, whatever it syncs.
CREATE TABLE social.profile_image_worker (
    only_row boolean NOT NULL DEFAULT true,
    seen_at timestamp without time zone NOT NULL,
    CONSTRAINT profile_image_worker_pkey PRIMARY KEY (only_row),
    CONSTRAINT profile_image_worker_only_row_check CHECK (only_row)
);

-- The one write path into the jobs. A known entity keeps its row; a more
-- urgent request raises its priority; a reader (priority 0) reopens a closed
-- job, since it asks only after finding no stored picture. A failed one it
-- reopens for one more attempt, and only an hour after the job failed, twice
-- as long after each further failure (up to about ten days): a profile the
-- renderer cannot draw costs fewer and fewer runs, whoever keeps asking. The
-- message carries no payload, so every call of one transaction folds into
-- one wake-up.
CREATE FUNCTION social.enqueue_profile_image_job(
    p_entity_id text, p_pointer text, p_entity_timestamp timestamp without time zone, p_priority smallint
) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO social.profile_image_jobs AS j (entity_id, pointer, entity_timestamp, priority)
    VALUES (p_entity_id, p_pointer, p_entity_timestamp, p_priority)
    ON CONFLICT (entity_id) DO UPDATE
        SET priority = LEAST(j.priority, EXCLUDED.priority),
            status = CASE WHEN j.status IN ('queued', 'rendering') THEN j.status ELSE 'queued' END,
            attempts = CASE
                WHEN j.status IN ('queued', 'rendering') THEN j.attempts
                WHEN j.status = 'failed' THEN GREATEST(j.attempts - 1, 0)
                ELSE 0 END,
            download_retries = CASE
                WHEN j.status IN ('queued', 'rendering') THEN j.download_retries ELSE 0 END,
            next_attempt_at = CASE
                WHEN j.status IN ('queued', 'rendering') THEN j.next_attempt_at
                ELSE timezone('UTC', now()) END,
            updated_at = timezone('UTC', now())
        WHERE (j.status IN ('queued', 'rendering') AND j.priority > EXCLUDED.priority)
           OR (EXCLUDED.priority = 0 AND j.status IN ('done', 'reused', 'skipped', 'superseded'))
           OR (EXCLUDED.priority = 0 AND j.status = 'failed'
               AND j.updated_at < timezone('UTC', now())
                   - interval '1 hour' * power(2, LEAST(GREATEST(j.failures, 1) - 1, 8)));
    -- A call that queued or reopened nothing wakes no worker.
    IF FOUND THEN
        PERFORM pg_notify('profile_image_jobs', '');
    END IF;
END;
$$;

-- While a worker serves the database, every profile deployment row queues
-- its pictures in its own transaction, whichever path inserted it (a local
-- deployment, sync, the read-through). Sync also inserts profiles that are
-- already replaced; the worker closes those without a render.
CREATE FUNCTION social.profile_deployed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM social.profile_image_worker
               WHERE seen_at > timezone('UTC', now()) - interval '7 days') THEN
        PERFORM social.enqueue_profile_image_job(
            NEW.entity_id, lower(COALESCE(NEW.entity_pointers[1], '')), NEW.entity_timestamp, 1::smallint);
    END IF;
    RETURN NULL;
END;
$$;

CREATE TRIGGER profile_image_job_trigger
    AFTER INSERT ON content.deployments
    FOR EACH ROW WHEN (NEW.entity_type = 'profile')
    EXECUTE FUNCTION social.profile_deployed();

-- ══ Domain-agent sections: append inside the matching block only ═══════════

-- ==== section: communities ====
-- The communities federation (src/social/communities/fed.rs): every
-- wallet-signed envelope of the DecentralandCommunities domain, once, keyed
-- by its digest and numbered by one identity seq, projected into the keyed
-- relations above in the transaction that logs it. The old communities_local
-- and six community_*_log tables are `kind`; community_role_current is not
-- recreated (community_members is the projection; its (signed_at,
-- signature_hash) tie-break is the write's probe on
-- community_signed_actions_member_idx). `community_id` is the federation's
-- hex id as signed, `community_uuid` its row; `target` the member (create,
-- role), the post digest (post_delete, post_like, post_unlike), the place
-- (place) or the request (request_status); `role` the old role-log text;
-- `action` a place's add|remove or a request's settled status;
-- `content_hash` a post body's sha256 (community_contents);
-- `public_at_entry` whether the community was public when the entry was
-- written: the public feeds and bodies publish only those entries.
CREATE TABLE social.community_signed_actions (
    signature_hash text NOT NULL,
    seq bigint GENERATED ALWAYS AS IDENTITY,
    community_id text NOT NULL,
    community_uuid uuid NOT NULL REFERENCES social.communities (id) ON DELETE CASCADE,
    kind text NOT NULL,
    signer text NOT NULL,
    target text,
    role text,
    action text,
    content_hash text,
    signed_at bigint NOT NULL,
    payload jsonb NOT NULL,
    received_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    public_at_entry boolean NOT NULL DEFAULT true,
    CONSTRAINT community_signed_actions_pkey PRIMARY KEY (signature_hash),
    CONSTRAINT community_signed_actions_seq_key UNIQUE (seq),
    CONSTRAINT community_signed_actions_kind_check CHECK (kind IN ('create', 'update', 'delete', 'role', 'post', 'post_delete', 'post_like', 'post_unlike', 'place', 'request_status')),
    CONSTRAINT community_signed_actions_signer_lowercase CHECK (signer = lower(signer)),
    CONSTRAINT community_signed_actions_role_check CHECK ((kind IN ('create', 'role')) = (role IS NOT NULL) AND (role IS NULL OR role IN ('owner', 'mod', 'member', 'banned', 'none'))),
    CONSTRAINT community_signed_actions_action_check CHECK ((kind IN ('place', 'request_status')) = (action IS NOT NULL) AND (action IS NULL OR action IN ('add', 'remove', 'accepted', 'rejected', 'cancelled'))),
    CONSTRAINT community_signed_actions_post_check CHECK ((kind = 'post') = (content_hash IS NOT NULL)),
    CONSTRAINT community_signed_actions_target_check CHECK ((kind IN ('update', 'delete', 'post')) = (target IS NULL))
);
-- One create per community: the 409 of POST /v1/communities (envelope).
CREATE UNIQUE INDEX community_signed_actions_create_uidx
    ON social.community_signed_actions (community_uuid) WHERE kind = 'create';
-- The feeds: WHERE kind = ANY($1) AND seq > $2 ORDER BY seq LIMIT $3, and
-- the snapshot's max(seq) and digests per kind.
CREATE INDEX community_signed_actions_kind_seq_idx
    ON social.community_signed_actions (kind, seq);
-- The role tie-break: a newer role action on (community, member).
CREATE INDEX community_signed_actions_member_idx
    ON social.community_signed_actions (community_uuid, target, signed_at, signature_hash) WHERE role IS NOT NULL;
-- The content gc's "no post names this body": WHERE content_hash = $1.
CREATE INDEX community_signed_actions_content_idx
    ON social.community_signed_actions (content_hash) WHERE content_hash IS NOT NULL;

-- The federation's replay store (crate::fed::check_and_record): a signer's
-- nonce is refused while recorded; kept signed_at + 360 s.
CREATE TABLE social.community_seen_nonces (
    signer text NOT NULL,
    nonce text NOT NULL,
    expires_at bigint NOT NULL,
    CONSTRAINT community_seen_nonces_pkey PRIMARY KEY (signer, nonce)
);
-- The `community-nonce-sweep` job: DELETE ... WHERE expires_at < $1.
CREATE INDEX community_seen_nonces_expires_idx ON social.community_seen_nonces (expires_at);

-- The post bodies of the federation (POST /federation/communities/content):
-- the wire names a body by its sha256, the ONE blob store by its CID.
CREATE TABLE social.community_contents (
    content_hash text NOT NULL,
    cid text NOT NULL,
    size integer NOT NULL,
    stored_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT community_contents_pkey PRIMARY KEY (content_hash),
    CONSTRAINT community_contents_cid_key UNIQUE (cid),
    CONSTRAINT community_contents_hash_shape CHECK (content_hash ~ '^[0-9a-f]{64}$'),
    CONSTRAINT community_contents_size_check CHECK (size >= 0 AND size <= 262144)
);

-- Who uploaded a federation post body: a post takes only a body its own
-- signer uploaded, and the public read serves a body only for a public
-- post whose signer uploaded it. `posted_at` is set when that post lands;
-- unposted rows count toward the upload budgets (the partial index) and
-- `community-content-gc` drops them after the blob age floor.
CREATE TABLE social.community_content_uploads (
    content_hash text NOT NULL,
    uploader text NOT NULL,
    size integer NOT NULL,
    uploaded_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    posted_at timestamp without time zone,
    CONSTRAINT community_content_uploads_pkey PRIMARY KEY (content_hash, uploader),
    CONSTRAINT community_content_uploads_uploader_lowercase CHECK (uploader = lower(uploader)),
    CONSTRAINT community_content_uploads_size_check CHECK (size >= 0 AND size <= 262144)
);
CREATE INDEX community_content_uploads_unposted_idx
    ON social.community_content_uploads (uploader) INCLUDE (content_hash, size) WHERE posted_at IS NULL;

-- The upstream communities mirror (src/social/communities/mirror.rs), the
-- explore mirrors' pattern: an operator job pages an upstream social API's
-- public listing (~150 rows, hourly) into `communities` under the upstream
-- id (communities.origin = 'upstream'). No wallet owns or moderates it here:
-- a join or leave is a local member row, every other community-scoped write
-- answers 409 naming the upstream, and the pass only updates 'upstream'
-- communities. members_count and thumbnail_url are the
-- upstream's (the listing, detail and search add the local members to the
-- count and prefer the upstream thumbnail);
-- fetched_at is the page time of the last pass that listed it: a complete
-- pass deactivates (active = false, never deletes) the active mirrored rows
-- older than its start minus the grace, keeping their local members (inert
-- while inactive, deleted with the community). No index beyond the key: every read
-- is by community_id, and the sweep and thumbnail probe scan ~150 rows.
CREATE TABLE social.community_mirror (
    community_id uuid NOT NULL REFERENCES social.communities (id) ON DELETE CASCADE,
    source_url text NOT NULL,
    members_count bigint NOT NULL DEFAULT 0,
    thumbnail_url text,
    fetched_at timestamp without time zone NOT NULL,
    CONSTRAINT community_mirror_pkey PRIMARY KEY (community_id),
    CONSTRAINT community_mirror_members_count_check CHECK (members_count >= 0)
);

-- The mirror's pass markers per source (explore.mirror_state's shape): the
-- in-flight cursor (pass_started_at + next_offset, cleared when the pass
-- ends) lets a killed pass resume with the same sweep cutoff; the last
-- pass's outcome and the last complete pass are the freshness record.
CREATE TABLE social.community_mirror_state (
    source_url text NOT NULL,
    pass_started_at timestamp without time zone,
    next_offset bigint,
    pass_rows bigint NOT NULL DEFAULT 0,
    last_pass_at timestamp without time zone,
    last_pass_complete boolean,
    last_pass_rows bigint,
    last_pass_deactivated bigint,
    last_complete_pass_at timestamp without time zone,
    last_error text,
    updated_at timestamp without time zone NOT NULL,
    CONSTRAINT community_mirror_state_pkey PRIMARY KEY (source_url)
);
-- ==== end section: communities ====

-- ==== section: comms ====
-- The MLS delivery service (src/social/comms/messaging.rs). The service
-- routes opaque MLS bytes and never holds group secrets: key packages stay
-- here (small, claimed once); commit, welcome and application ciphertext
-- bytes live in the ONE blob store under their CID, the rows keep the CIDs
-- and the wire's sha256 hashes. The v4 realm/lane authority
-- (archipelago_v4_*) closes the section. The gatekeeper's other tables are
-- above (scene moderation, platform moderation, player reports).

-- This catalyst's federation identity when FED_PEER_ID is unset: one random
-- id minted at schema apply, the epoch author of the groups created here.
CREATE TABLE social.fed_instance_identity (
    only_row boolean NOT NULL DEFAULT true,
    peer_id text NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT fed_instance_identity_pkey PRIMARY KEY (only_row),
    CONSTRAINT fed_instance_identity_only_row_check CHECK (only_row)
);
INSERT INTO social.fed_instance_identity (only_row, peer_id) VALUES (true, 'instance-' || gen_random_uuid());

-- Published key packages; `consumed_at` marks the single claim (the row is
-- kept so the same package, by `ref_hash`, is never published again).
CREATE TABLE social.mls_key_packages (
    id bigint GENERATED ALWAYS AS IDENTITY,
    owner text NOT NULL,
    ref_hash text NOT NULL,
    ciphersuite integer NOT NULL,
    key_package bytea NOT NULL,
    consumed_at timestamp without time zone,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT mls_key_packages_pkey PRIMARY KEY (id),
    CONSTRAINT mls_key_packages_ref_key UNIQUE (ref_hash)
);

-- The claim (an owner's oldest unconsumed package) and the count.
CREATE INDEX mls_key_packages_owner_unconsumed_idx
    ON social.mls_key_packages (owner, created_at) WHERE consumed_at IS NULL;

-- Routing metadata of a group (never its ratchet state). A 'channel' may
-- name a community (no FK: reconciled on community deletion, as
-- community_places).
CREATE TABLE social.mls_groups (
    group_id text NOT NULL,
    creator text NOT NULL,
    group_kind text NOT NULL,
    community_id uuid,
    epoch_author text NOT NULL,
    current_epoch bigint NOT NULL DEFAULT 0,
    ciphersuite integer NOT NULL,
    last_commit_hash text,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT mls_groups_pkey PRIMARY KEY (group_id),
    CONSTRAINT mls_groups_kind_check CHECK (group_kind IN ('dm', 'channel'))
);

-- The authorization roster (who fetches history, who receives fan-out),
-- not the MLS tree.
CREATE TABLE social.mls_group_members (
    group_id text NOT NULL,
    member text NOT NULL,
    added_epoch bigint NOT NULL,
    removed_epoch bigint,
    CONSTRAINT mls_group_members_pkey PRIMARY KEY (group_id, member),
    CONSTRAINT mls_group_members_group_fkey FOREIGN KEY (group_id) REFERENCES social.mls_groups (group_id) ON DELETE CASCADE
);

-- One row per epoch advance; the bytes are in the blob store.
CREATE TABLE social.mls_commits (
    group_id text NOT NULL,
    epoch bigint NOT NULL,
    commit_cid text NOT NULL,
    welcome_cid text,
    committer text NOT NULL,
    commit_hash text NOT NULL,
    signed_at bigint NOT NULL,
    received_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT mls_commits_pkey PRIMARY KEY (group_id, epoch),
    CONSTRAINT mls_commits_group_fkey FOREIGN KEY (group_id) REFERENCES social.mls_groups (group_id) ON DELETE CASCADE
);

-- The ordered index of a group's application messages; `ciphertext_hash` is
-- the wire's sha256, `ciphertext_cid` the blob-store key of the same bytes.
CREATE TABLE social.mls_message_refs (
    signature_hash text NOT NULL,
    group_id text NOT NULL,
    author text NOT NULL,
    epoch bigint NOT NULL,
    ciphertext_hash text NOT NULL,
    ciphertext_cid text NOT NULL,
    signed_at bigint NOT NULL,
    received_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT mls_message_refs_pkey PRIMARY KEY (signature_hash),
    CONSTRAINT mls_message_refs_group_fkey FOREIGN KEY (group_id) REFERENCES social.mls_groups (group_id) ON DELETE CASCADE
);

-- The history page (newest first, before a time).
CREATE INDEX mls_message_refs_group_time_idx ON social.mls_message_refs (group_id, received_at DESC);
-- GET /mls/blobs/{hash}.
CREATE INDEX mls_message_refs_ciphertext_idx ON social.mls_message_refs (ciphertext_hash);

-- The v4 control authority: archipelago's `/ws/v4` claims a lane per
-- (audience, wallet) and renews it; the comms cluster subscriber and
-- `/island-refresh` fence the realm lane's island assignment on the row.
CREATE TABLE social.archipelago_v4_meta (
    key text NOT NULL,
    value text NOT NULL,
    CONSTRAINT archipelago_v4_meta_pkey PRIMARY KEY (key)
);

-- The per-connection epoch a `/ws/v4` owner claims with.
CREATE SEQUENCE social.archipelago_v4_connection_epoch;

-- Root/jobs writes only deployment authority metadata, never Pulse assignment state.
CREATE TABLE social.pulse_authority_generation (
    deployment_audience text NOT NULL PRIMARY KEY,
    epoch bigint NOT NULL CHECK (epoch > 0),
    source_incarnation uuid NOT NULL,
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now())
);

CREATE TABLE social.archipelago_v4_assignments (
    deployment_audience text NOT NULL,
    owner_address text NOT NULL,
    lane_key text NOT NULL,
    authority_incarnation text NOT NULL,
    assignment_revision bigint NOT NULL,
    owner_session text NOT NULL,
    owner_epoch bigint NOT NULL,
    fencing_token bigint NOT NULL,
    assignment_json jsonb,
    acknowledged_revision bigint NOT NULL DEFAULT 0,
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT archipelago_v4_assignments_pkey PRIMARY KEY (deployment_audience, owner_address, lane_key)
);
-- Verified LiveKit events retain their ordering facts across replicas and restarts.
-- Capacity is backpressure, never eviction of an active watermark or pending work.
CREATE TABLE social.livekit_webhook_budget (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    events bigint NOT NULL DEFAULT 0 CHECK (events >= 0),
    payload_bytes bigint NOT NULL DEFAULT 0 CHECK (payload_bytes >= 0)
);
CREATE TABLE social.livekit_webhook_rooms (
    room text PRIMARY KEY,
    sid text,
    creation_time_ms bigint,
    event_at bigint NOT NULL,
    revision bigint NOT NULL DEFAULT 0,
    incarnation_revision bigint NOT NULL DEFAULT 0,
    observation_revision bigint NOT NULL DEFAULT 0,
    finished boolean NOT NULL DEFAULT false
);
CREATE TABLE social.livekit_webhook_sessions (
    identity_key text PRIMARY KEY,
    room text NOT NULL,
    participant_sid text NOT NULL,
    joined_at_ms bigint,
    event_at bigint NOT NULL,
    left_room boolean NOT NULL,
    event_id text NOT NULL,
    incarnation_revision bigint NOT NULL DEFAULT 0,
    observation_revision bigint NOT NULL DEFAULT 0
);
CREATE TABLE social.livekit_webhook_ingress (
    ingress_id text PRIMARY KEY,
    event_at bigint NOT NULL,
    ended boolean NOT NULL,
    event_id text NOT NULL
);
CREATE TABLE social.livekit_webhook_events (
    event_id text PRIMARY KEY,
    payload jsonb NOT NULL,
    session jsonb,
    superseded boolean NOT NULL,
    -- Admitted receiver set is immutable; acceptance is checkpointed per owner.
    required_receivers smallint NOT NULL DEFAULT 0 CHECK (required_receivers BETWEEN 0 AND 3),
    accepted_receivers smallint NOT NULL DEFAULT 0 CHECK (accepted_receivers BETWEEN 0 AND 3 AND (accepted_receivers & required_receivers) = accepted_receivers),
    completed boolean NOT NULL DEFAULT false,
    claim uuid,
    claimed_until timestamptz,
    retry_at timestamptz NOT NULL DEFAULT now(),
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    retain_until bigint NOT NULL,
    -- Initial JSON text bytes plus reserved space for every deferred checkpoint.
    storage_bytes bigint NOT NULL,
    CONSTRAINT livekit_webhook_payload_bound CHECK (pg_column_size(payload) <= 524288)
);
CREATE INDEX livekit_webhook_events_due_idx
    ON social.livekit_webhook_events (retry_at, event_id) WHERE NOT completed;
CREATE INDEX livekit_webhook_events_retention_idx
    ON social.livekit_webhook_events(retain_until,event_id) WHERE completed;
CREATE TABLE social.livekit_webhook_effects (
    event_id text NOT NULL REFERENCES social.livekit_webhook_events(event_id) ON DELETE CASCADE,
    effect text NOT NULL,
    payload jsonb NOT NULL DEFAULT '{}',
    completed boolean NOT NULL DEFAULT false,
    superseded boolean NOT NULL DEFAULT false,
    attempt uuid,
    attempts bigint NOT NULL DEFAULT 0,
    started_at timestamptz,
    PRIMARY KEY (event_id, effect),
    CONSTRAINT livekit_webhook_effect_bound CHECK (pg_column_size(payload) <= 524288)
);

-- Every membership mutation, including token preparation and direct SQL imports,
-- changes the stamp used by a delayed webhook's conditional finalization.
CREATE FUNCTION social.stamp_voice_webhook_version() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    NEW.webhook_version := gen_random_uuid();
    RETURN NEW;
END
$$;
CREATE TRIGGER private_voice_webhook_version
    BEFORE UPDATE ON social.private_voice_chat_participants
    FOR EACH ROW EXECUTE FUNCTION social.stamp_voice_webhook_version();
CREATE TRIGGER community_voice_webhook_version
    BEFORE UPDATE ON social.community_voice_chat_users
    FOR EACH ROW EXECUTE FUNCTION social.stamp_voice_webhook_version();
-- Internal HMAC requests share two bounded replay domains across all serve replicas.
-- The original scope rows retain the inherited clock floor and nonce FK parents.
CREATE TABLE social.internal_request_authority (
    scope text NOT NULL PRIMARY KEY,
    clock_second bigint NOT NULL DEFAULT 0 CHECK (clock_second >= 0),
    nonce_count bigint NOT NULL DEFAULT 0,
    CONSTRAINT internal_request_authority_scope_check
        CHECK (scope IN ('pulse-room-authority-v1', 'message-router-token-v1')),
    CONSTRAINT internal_request_authority_count_check CHECK (
        nonce_count >= 0 AND nonce_count <= CASE scope
            WHEN 'pulse-room-authority-v1' THEN 262144 ELSE 1024 END)
);
CREATE TABLE social.internal_request_nonce (
    scope text NOT NULL REFERENCES social.internal_request_authority(scope),
    nonce bytea NOT NULL CHECK (octet_length(nonce) = 16),
    expires_second bigint NOT NULL CHECK (expires_second > 0),
    PRIMARY KEY (scope, nonce)
);
CREATE INDEX internal_request_nonce_expiry_idx
    ON social.internal_request_nonce (scope, expires_second);

-- Hold out old replay writers before the seed reads their accounting and facts.
-- Reapplication leaves the established partition authority untouched.
DO $replay_migration$
BEGIN
    IF to_regclass('social.internal_request_shard') IS NULL THEN
        LOCK TABLE social.internal_request_authority, social.internal_request_nonce
            IN SHARE ROW EXCLUSIVE MODE;
    END IF;
END;
$replay_migration$;

-- Fixed nonce partitions retain exact capacity without a route-wide write lock.
CREATE TABLE social.internal_request_shard (
    scope text NOT NULL CHECK (scope IN ('pulse-room-authority-v1', 'message-router-token-v1')),
    shard integer NOT NULL,
    clock_second bigint NOT NULL DEFAULT 0 CHECK (clock_second >= 0),
    nonce_count bigint NOT NULL DEFAULT 0,
    PRIMARY KEY (scope, shard),
    CHECK (shard >= 0 AND shard < CASE scope WHEN 'pulse-room-authority-v1' THEN 256 ELSE 16 END),
    CHECK (nonce_count >= 0 AND nonce_count <= CASE scope WHEN 'pulse-room-authority-v1' THEN 1024 ELSE 64 END)
);
-- The object installer runs this only when creating the shard relation. All
-- partitions inherit the old clock, including ones with no retained nonces.
-- Invalid old accounting or an overfull partition aborts the whole migration.
INSERT INTO social.internal_request_shard(scope, shard, clock_second, nonce_count)
SELECT domains.scope, shards.shard, coalesce(authority.clock_second, 0),
    CASE WHEN coalesce(authority.nonce_count, 0) <> coalesce(facts.total, 0) THEN -1
         ELSE coalesce(counts.retained, 0) END
FROM (VALUES ('pulse-room-authority-v1', 256), ('message-router-token-v1', 16)) AS domains(scope, partitions)
CROSS JOIN LATERAL generate_series(0, domains.partitions - 1) AS shards(shard)
LEFT JOIN social.internal_request_authority authority ON authority.scope = domains.scope
LEFT JOIN (SELECT scope, count(*) AS total FROM social.internal_request_nonce GROUP BY scope) facts
    ON facts.scope = domains.scope
LEFT JOIN (SELECT scope, (get_byte(sha256(nonce), 0) % CASE scope WHEN 'pulse-room-authority-v1' THEN 256 ELSE 16 END) AS shard, count(*) AS retained
    FROM social.internal_request_nonce GROUP BY scope, (get_byte(sha256(nonce), 0) % CASE scope WHEN 'pulse-room-authority-v1' THEN 256 ELSE 16 END)) counts
    ON counts.scope = domains.scope AND counts.shard = shards.shard;
CREATE INDEX internal_request_nonce_shard_expiry_idx ON social.internal_request_nonce
    (scope, (get_byte(sha256(nonce), 0) % CASE scope WHEN 'pulse-room-authority-v1' THEN 256 ELSE 16 END), expires_second);

-- 0 = admitted, 1 = stale, 2 = seen, 3 = full. Await transaction completion.
CREATE FUNCTION social.admit_internal_request_ff7f44ab39da(
    requested_scope text, requested_nonce bytea, requested_timestamp bigint
) RETURNS smallint LANGUAGE plpgsql VOLATILE SET search_path = pg_catalog, pg_temp
    SET enable_seqscan = off SET enable_bitmapscan = off AS $replay$
DECLARE
    skew_seconds bigint;
    capacity bigint;
    requested_shard integer;
    previous_second bigint;
    stored_count bigint;
    effective_second bigint;
    removed_count bigint;
    original_count bigint;
    decision smallint;
BEGIN
    CASE requested_scope
        WHEN 'pulse-room-authority-v1' THEN skew_seconds := 5; capacity := 1024;
        WHEN 'message-router-token-v1' THEN skew_seconds := 30; capacity := 64;
        ELSE RAISE EXCEPTION 'unknown replay authority' USING ERRCODE = '22023';
    END CASE;
    IF requested_nonce IS NULL OR octet_length(requested_nonce) <> 16
       OR requested_timestamp IS NULL OR requested_timestamp < 0 THEN
        RAISE EXCEPTION 'invalid replay request' USING ERRCODE = '22023';
    END IF;
    requested_shard := get_byte(sha256(requested_nonce), 0) %
        CASE requested_scope WHEN 'pulse-room-authority-v1' THEN 256 ELSE 16 END;
    SELECT clock_second INTO STRICT previous_second FROM social.internal_request_shard
        WHERE scope = requested_scope AND shard = requested_shard;
    effective_second := greatest(previous_second, floor(extract(epoch FROM clock_timestamp()))::bigint);
    IF requested_timestamp < effective_second - skew_seconds
       OR requested_timestamp > effective_second + skew_seconds THEN RETURN 1; END IF;
    IF EXISTS (SELECT 1 FROM social.internal_request_nonce
        WHERE scope = requested_scope AND nonce = requested_nonce) THEN RETURN 2; END IF;

    SELECT clock_second, nonce_count INTO STRICT previous_second, stored_count
        FROM social.internal_request_shard
        WHERE scope = requested_scope AND shard = requested_shard FOR UPDATE;
    effective_second := greatest(previous_second, floor(extract(epoch FROM clock_timestamp()))::bigint);
    IF requested_timestamp < effective_second - skew_seconds
       OR requested_timestamp > effective_second + skew_seconds THEN RETURN 1; END IF;
    IF EXISTS (SELECT 1 FROM social.internal_request_nonce
        WHERE scope = requested_scope AND nonce = requested_nonce) THEN RETURN 2; END IF;
    original_count := stored_count;
    -- The ordered index bounds candidate work even before ANALYZE. Physical row
    -- locations are consumed within this statement and never retained.
    DELETE FROM social.internal_request_nonce
        WHERE ctid = ANY(ARRAY(
            SELECT ctid FROM social.internal_request_nonce
            WHERE scope = requested_scope AND (get_byte(sha256(nonce), 0) % CASE scope WHEN 'pulse-room-authority-v1' THEN 256 ELSE 16 END) = requested_shard
                AND expires_second <= effective_second
            ORDER BY expires_second LIMIT 1024));
    GET DIAGNOSTICS removed_count = ROW_COUNT;
    stored_count := stored_count - removed_count;
    IF stored_count >= capacity THEN
        decision := 3;
    ELSE
        -- Only a previously unused domain needs its original FK parent created.
        IF NOT EXISTS (SELECT 1 FROM social.internal_request_authority WHERE scope = requested_scope) THEN
            INSERT INTO social.internal_request_authority(scope) VALUES (requested_scope) ON CONFLICT DO NOTHING;
        END IF;
        INSERT INTO social.internal_request_nonce(scope, nonce, expires_second)
            VALUES (requested_scope, requested_nonce, effective_second + 2 * skew_seconds + 1);
        stored_count := stored_count + 1;
        decision := 0;
    END IF;
    IF stored_count <> original_count OR (decision = 0 OR removed_count > 0) AND previous_second <> effective_second THEN
        UPDATE social.internal_request_shard SET clock_second = effective_second, nonce_count = stored_count
            WHERE scope = requested_scope AND shard = requested_shard;
    END IF;
    RETURN decision;
END;
$replay$;

-- ==== end section: comms ====

-- ==== section: notifications ====
-- The friend_first_wear producer's durable state and the
-- land_transfer_received producer's cursor.

-- Every marketplace URN a wallet has ever worn in a deployed profile; the PK
-- is the claim that stops a second notification for the same first wear.
CREATE TABLE social.worn_history (
    address text NOT NULL,
    urn text NOT NULL,
    first_seen timestamp(3) without time zone NOT NULL,
    CONSTRAINT worn_history_pkey PRIMARY KEY (address, urn)
);

-- Notification preparation can fail after the wear is claimed. The claim and
-- obligation commit together; completion deletes this row with its notices.
CREATE TABLE social.first_wear_outbox (
    address text NOT NULL,
    urn text NOT NULL,
    wearer text,
    attempts integer NOT NULL DEFAULT 0,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', clock_timestamp()),
    retry_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', clock_timestamp()),
    CONSTRAINT first_wear_outbox_pkey PRIMARY KEY (address, urn),
    CONSTRAINT first_wear_outbox_history_fkey FOREIGN KEY (address, urn)
        REFERENCES social.worn_history (address, urn) ON DELETE CASCADE
);
CREATE INDEX first_wear_outbox_due_idx
    ON social.first_wear_outbox (retry_at, address, urn);

-- A wallet with a row is eligible; its first profile seen seeds worn_history
-- silently (an empty outfit still gets a row, or its real first wear would be
-- swallowed by the seed path).
CREATE TABLE social.first_wear_baseline (
    address text NOT NULL,
    seeded_at timestamp(3) without time zone NOT NULL,
    CONSTRAINT first_wear_baseline_pkey PRIMARY KEY (address)
);

-- The producer's former entity_timestamp high-water mark; no longer read
-- (the producer's cursor is social.badge_cursors source friend_first_wear).
CREATE TABLE social.first_wear_cursor (
    id integer NOT NULL DEFAULT 1,
    last_seen timestamp without time zone NOT NULL,
    CONSTRAINT first_wear_cursor_pkey PRIMARY KEY (id),
    CONSTRAINT first_wear_cursor_singleton_check CHECK (id = 1)
);

-- The last land_authz transfer event (chain position) the LAND-transfer
-- producer handled; seeded at the newest published transfer on first run.
CREATE TABLE social.land_transfer_cursor (
    id integer NOT NULL DEFAULT 1,
    block_number bigint NOT NULL,
    log_index integer NOT NULL,
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CONSTRAINT land_transfer_cursor_pkey PRIMARY KEY (id),
    CONSTRAINT land_transfer_cursor_singleton_check CHECK (id = 1)
);

-- One row per Segment webhook event the explorer (`client`) or the web
-- (`web`) delivered to /events-notifier (social/src/segment_webhooks), the
-- notifier's published event: keyed by Segment's messageId so a redelivery
-- is one row; address is the owner of the auth chain a client event carried
-- (a delegation that wallet signed once, not proof it sent this event) or
-- traits.ethAddress (web); metadata is the sub-type part. Rows are immutable;
-- the client-events-purge job deletes those older than
-- CLIENT_EVENTS_RETENTION_DAYS, oldest first.
CREATE SEQUENCE social.client_events_seq AS bigint;
CREATE TABLE social.client_events (
    key text NOT NULL,
    source text NOT NULL,
    sub_type text NOT NULL,
    address text NOT NULL,
    session_id text,
    anonymous_id text,
    realm text,
    ip text,
    reported_at timestamp(3) without time zone NOT NULL,
    received_at timestamp(3) without time zone NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    metadata jsonb NOT NULL DEFAULT '{}'::jsonb,
    -- Insertion order for consumer cursors (the badge processor), drawn
    -- before the inserting transaction commits, so not commit order. NULL on
    -- rows kept from before step 0037 (they precede every cursor). The
    -- sequence is named as text so step 0037 can set the default before the
    -- object pass creates it.
    seq bigint DEFAULT nextval('social.client_events_seq'::text),
    CONSTRAINT client_events_pkey PRIMARY KEY (key),
    CONSTRAINT client_events_source_check CHECK (source IN ('client', 'web')),
    CONSTRAINT client_events_sub_type_check CHECK (sub_type IN ('move-to-parcel', 'used-emote', 'passport-opened', 'walked-distance', 'vertical-height-reached', 'logged-in', 'logged-in-cached', 'auth-identify')),
    CONSTRAINT client_events_address_check CHECK (address ~ '^0x[0-9a-f]{40}$')
);
-- Consumers scan forward in insertion order; the purge deletes the oldest.
CREATE INDEX client_events_created_idx ON social.client_events (created_at, key);
ALTER SEQUENCE social.client_events_seq OWNED BY social.client_events.seq;
-- The badge processor's cursor scan (seq > cursor ORDER BY seq). Both seq
-- indexes are partial so their build on a table kept from before step 0037
-- (every seq NULL) is one heap scan with nothing to sort.
CREATE UNIQUE INDEX client_events_seq_idx ON social.client_events (seq) WHERE seq IS NOT NULL;
-- Traveler's session read-back: a wallet's moves in one session, newest first.
CREATE INDEX client_events_session_moves_idx ON social.client_events (address, session_id, seq)
    WHERE sub_type = 'move-to-parcel' AND seq IS NOT NULL;

-- Every stored client event is announced on the `social.client_events`
-- channel, the row's identity columns as JSON (never the metadata: the
-- payload is bounded), for listeners outside the request path. A
-- redelivered key inserts no row and announces nothing.
CREATE FUNCTION social.notify_client_event() RETURNS trigger AS $$
BEGIN
    PERFORM pg_notify('social.client_events', json_build_object(
        'key', NEW.key, 'source', NEW.source, 'sub_type', NEW.sub_type,
        'address', NEW.address, 'session_id', NEW.session_id,
        'anonymous_id', NEW.anonymous_id, 'realm', NEW.realm, 'ip', NEW.ip,
        'reported_at', NEW.reported_at, 'received_at', NEW.received_at)::text);
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER client_events_notify_trigger
    AFTER INSERT ON social.client_events
    FOR EACH ROW EXECUTE FUNCTION social.notify_client_event();
-- ==== end section: notifications ====

-- ==== section: badges ====
-- Reference rows: upstream's catalog (decentraland/badges processor
-- migration 1791331200000_badge_catalog and its frozen seed: 34 badges, 84
-- tiers) with its ids, texts and creation order: published at upstream's
-- instant, created one millisecond apart in seed order. A single badge (its
-- one upstream tier in the `root` slot) keeps that tier's steps in
-- criteria_steps and has no tier rows. Asset paths follow upstream's CDN
-- layout (<badge>[/<tier slot>]/{2d,3d}/...), resolved against the node's
-- badge asset base at serve time. Never per-user rows.
INSERT INTO social.badge_definitions
    (id, name, description, category, is_tier, assets, criteria_steps, published_at, created_at)
SELECT s.id, s.name, s.description, s.category, s.steps IS NULL,
       CASE WHEN s.steps IS NULL THEN '{}'::jsonb ELSE jsonb_build_object(
           '2d', jsonb_build_object('normal', s.id || '/2d/normal.png'),
           '3d', jsonb_build_object('normal', s.id || '/3d/normal.png', 'hrm', s.id || '/3d/hrm.png',
                                    'basecolor', s.id || '/3d/basecolor.png')) END,
       s.steps, timestamp '2026-10-07 00:00:00',
       timestamp '2026-10-07 00:00:00' + s.n * interval '1 millisecond'
FROM (VALUES
  (0, 'dclcitizen', 'Decentraland Citizen', 'Landed in Decentraland', 'Explorer', 1),
  (1, 'epic_ensemble', 'Epic Ensemble', 'Equipped at least 3 Epic Wearables at the same time', 'Collector', 1),
  (2, 'regally_rare', 'Regally Rare', 'Equipped at least 3 Rare Wearables at the same time', 'Collector', 1),
  (3, 'legendary_look', 'Legendary Look', 'Equipped at least 3 Legendary Wearables at the same time', 'Collector', 1),
  (4, 'mythic_model', 'Mythic Model', 'Equipped at least 3 Mythic Wearables at the same time', 'Collector', 1),
  (5, 'unique_unicorn', 'Unique Unicorn', 'Equipped at least 3 Unique Wearables at the same time', 'Collector', 1),
  (6, 'exotic_elegance', 'Exotic Elegance', 'Equipped at least 3 Exotic Wearables at the same time', 'Collector', 1),
  (7, 'open_for_business', 'Open for Business', 'Complete Store Information and submit at least 1 collection', 'Creator', 2),
  (8, 'traveler', 'Traveler', 'Starter: 1 Genesis City scene explored (for at least 1 min);Bronze: 50 Genesis City scenes explored (for at least 1 min);Silver: 250 Genesis City scenes explored (for at least 1 min);Gold: 1,000 Genesis City scenes explored (for at least 1 min);Platinum: 2,500 Genesis City scenes explored (for at least 1 min);Diamond: 10,000 Genesis City scenes explored (for at least 1 min)', 'Explorer', NULL),
  (9, 'profile_pro', 'Profile Pro', 'Added information to Profile', 'Socializer', 1),
  (10, 'emotionista', 'Emotionista', 'Starter: 1 Emote purchased;Bronze: 10 Emotes purchased;Silver: 25 Emotes purchased;Gold: 50 Emotes purchased;Platinum: 150 Emotes purchased;Diamond: 300  Emotes purchased', 'Collector', NULL),
  (11, 'fashionista', 'Fashionista', 'Starter: 1 Wearable purchased;Bronze: 25 Wearables purchased;Silver: 75 Wearables purchased;Gold: 250 Wearables purchased;Platinum: 500 Wearables purchased;Diamond: 1,500 Wearables purchased', 'Collector', NULL),
  (12, 'event_enthusiast', 'Event Enthusiast', 'Starter: 1 Events attended (for at least 5 min);Bronze: 50 Events attended (for at least 5 min);Silver: 100 Events attended (for at least 5 min);Gold: 500 Events attended (for at least 5 min);Platinum: 1000 Events attended (for at least 5 min);Diamond: 2000 Events attended (for at least 5 min)', 'Socializer', NULL),
  (13, 'moves_master', 'Moves Master', 'Starter: Emoted 100 times (max 1/min);Bronze: Emoted 1,000 times (max 1/min);Silver: Emoted 5,000 times (max 1/min);Gold: Emoted 10,000 times (max 1/min);Platinum: Emoted 100,000 times (max 1/min);Diamond: Emoted 500,000 times (max 1/min)', 'Explorer', NULL),
  (14, 'social_butterfly', 'Social Butterfly', 'Starter: 1 Profile viewed;Bronze: 50 Profiles viewed;Silver: 100 Profiles viewed;Gold: 250 Profiles viewed;Platinum: 500 Profiles viewed;Diamond: 1,000 Profiles viewed', 'Socializer', NULL),
  (15, 'vertical_voyager', 'Vertical Voyager', 'Achieved a total elevation gain of at least 500m in one session', 'Explorer', 1),
  (16, 'walkabout_wanderer', 'Walkabout Wanderer', 'Starter: 10k Steps walked in Decentraland;Bronze: 40k Steps walked in Decentraland;Silver: 150k Steps walked in Decentraland;Gold: 600k Steps walked in Decentraland;Platinum: 2.5M Steps walked in Decentraland;Diamond: 10M Steps walked in Decentraland', 'Explorer', NULL),
  (17, 'land_architect', 'LAND Architect', 'Deployed a scene to Genesis City', 'Builder', 1),
  (18, 'emote_creator', 'Emote Creator', 'Starter: 1 Emote published;Bronze: 5 Emotes published;Silver: 10 Emotes published;Gold: 20 Emotes published;Platinum: 50 Emotes published;Diamond: 100 Emotes published', 'Creator', NULL),
  (19, 'wearable_designer', 'Wearable Designer', 'Starter: 1 Wearable published;Bronze: 5 Wearables published;Silver: 25 Wearables published;Gold: 50 Wearables published;Platinum: 175 Wearables published;Diamond: 350 Wearables published', 'Creator', NULL),
  (20, 'referral', 'Community Recruiter', 'Starter: Welcomed 5 friends to Decentraland;Bronze: Welcomed 10 friends to Decentraland;Silver: Welcomed 25 friends to Decentraland;Gold: Welcomed 50 friends to Decentraland;Platinum: Welcomed 75 friends to Decentraland;Diamond: Welcomed 100 friends to Decentraland;', 'Socializer', NULL),
  (21, 'music_festival_2024', 'Decentraland Music Festival 2024', 'Jumped in and attended Decentraland Music Festival 2024', 'Socializer', 1),
  (22, 'fashion_week_2025', 'Metaverse Fashion Week 2025', 'Jumped in and attended Metaverse Fashion Week 2025', 'Socializer', 1),
  (23, 'builder_talent_trail_2025', 'Builder Talent Trail 2025', 'Jumped in and attended Builder Talent Trail 2025', 'Socializer', 1),
  (24, 'music_talent_trail_2025', 'Music Talent Trail 2025', 'Jumped in and attended Music Talent Trail 2025', 'Socializer', 1),
  (25, 'game_night_2025', 'Game Night 2025', 'Jumped in and attended Game Night 2025', 'Socializer', 1),
  (26, 'career_quest_2025', 'Career Quest 2025', 'Jumped in and attended Career Quest 2025', 'Socializer', 1),
  (27, 'art_week_2025', 'Art Week 2025', 'Jumped in and attended Art Week 2025', 'Socializer', 1),
  (28, 'fright_night_2025', 'Fright Night 2025', 'Jumped in and attended Fright Night 2025', 'Socializer', 1),
  (29, 'music_festival_2025', 'Decentraland Music Festival 2025', 'Jumped in and attended Decentraland Music Festival 2025', 'Socializer', 1),
  (30, 'festive_trail_2025', 'Festive Trail 2025', 'Jumped in to celebrate the holiday season 2025', 'Socializer', 1),
  (31, 'welcome_guide', 'Welcome Guide', 'Welcomes newcomers and sparks first connections', 'Socializer', 1),
  (32, 'buildathon_friendzone', 'Friendzone Buildathon', 'Awarded for being part of the 2026 Friendzone Buildathon', 'Builder', 1),
  (33, 'halloweeks_2026', 'Halloweeks 2026', 'Jumped in for a spooky time', 'Socializer', 1)
) AS s (n, id, name, description, category, steps);

INSERT INTO social.badge_tiers (badge_id, tier_id, tier_name, description, assets, criteria_steps, ordinal)
SELECT t.badge_id, t.tier_id, t.tier_name, t.description,
       jsonb_build_object(
           '2d', jsonb_build_object('normal', (t.badge_id || '/' || t.slot) || '/2d/normal.png'),
           '3d', jsonb_build_object('normal', (t.badge_id || '/' || t.slot) || '/3d/normal.png', 'hrm', (t.badge_id || '/' || t.slot) || '/3d/hrm.png',
                                    'basecolor', (t.badge_id || '/' || t.slot) || '/3d/basecolor.png')),
       t.steps, t.ordinal
FROM (VALUES
  ('traveler', 'traveler-starter', 'Starter', '1 Genesis City scene explored (for at least 1 min)', 'starter', 1, 0),
  ('traveler', 'traveler-bronze', 'Bronze', '50 Genesis City scenes explored (for at least 1 min)', 'bronze', 50, 1),
  ('traveler', 'traveler-silver', 'Silver', '250 Genesis City scenes explored (for at least 1 min)', 'silver', 250, 2),
  ('traveler', 'traveler-gold', 'Gold', '1,000 Genesis City scenes explored (for at least 1 min)', 'gold', 1000, 3),
  ('traveler', 'traveler-platinum', 'Platinum', '2,500 Genesis City scenes explored (for at least 1 min)', 'platinum', 2500, 4),
  ('traveler', 'traveler-diamond', 'Diamond', '10,000 Genesis City scenes explored (for at least 1 min)', 'diamond', 10000, 5),
  ('emotionista', 'emotionista-starter', 'Starter', '1 Emote purchased', 'starter', 1, 0),
  ('emotionista', 'emotionista-bronze', 'Bronze', '10 Emotes purchased', 'bronze', 10, 1),
  ('emotionista', 'emotionista-silver', 'Silver', '25 Emotes purchased', 'silver', 25, 2),
  ('emotionista', 'emotionista-gold', 'Gold', '50 Emotes purchased', 'gold', 50, 3),
  ('emotionista', 'emotionista-platinum', 'Platinum', '150 Emotes purchased', 'platinum', 150, 4),
  ('emotionista', 'emotionista-diamond', 'Diamond', '300  Emotes purchased', 'diamond', 300, 5),
  ('fashionista', 'fashionista-starter', 'Starter', '1 Wearable purchased', 'starter', 1, 0),
  ('fashionista', 'fashionista-bronze', 'Bronze', '25 Wearables purchased', 'bronze', 25, 1),
  ('fashionista', 'fashionista-silver', 'Silver', '75 Wearables purchased', 'silver', 75, 2),
  ('fashionista', 'fashionista-gold', 'Gold', '250 Wearables purchased', 'gold', 250, 3),
  ('fashionista', 'fashionista-platinum', 'Platinum', '500 Wearables purchased', 'platinum', 500, 4),
  ('fashionista', 'fashionista-diamond', 'Diamond', '1,500 Wearables purchased', 'diamond', 1500, 5),
  ('event_enthusiast', 'event-enthusiast-starter', 'Starter', '1 Events attended (for at least 5 min)', 'starter', 1, 0),
  ('event_enthusiast', 'event-enthusiast-bronze', 'Bronze', '50 Events attended (for at least 5 min)', 'bronze', 50, 1),
  ('event_enthusiast', 'event-enthusiast-silver', 'Silver', '100 Events attended (for at least 5 min)', 'silver', 100, 2),
  ('event_enthusiast', 'event-enthusiast-gold', 'Gold', '500 Events attended (for at least 5 min)', 'gold', 500, 3),
  ('event_enthusiast', 'event-enthusiast-platinum', 'Platinum', '1000 Events attended (for at least 5 min)', 'platinum', 1000, 4),
  ('event_enthusiast', 'event-enthusiast-diamond', 'Diamond', '2000 Events attended (for at least 5 min)', 'diamond', 2000, 5),
  ('moves_master', 'moves-master-starter', 'Starter', 'Emoted 100 times (max 1/min)', 'starter', 100, 0),
  ('moves_master', 'moves-master-bronze', 'Bronze', 'Emoted 1,000 times (max 1/min)', 'bronze', 1000, 1),
  ('moves_master', 'moves-master-silver', 'Silver', 'Emoted 5,000 times (max 1/min)', 'silver', 5000, 2),
  ('moves_master', 'moves-master-gold', 'Gold', 'Emoted 10,000 times (max 1/min)', 'gold', 10000, 3),
  ('moves_master', 'moves-master-platinum', 'Platinum', 'Emoted 100,000 times (max 1/min)', 'platinum', 100000, 4),
  ('moves_master', 'moves-master-diamond', 'Diamond', 'Emoted 500,000 times (max 1/min)', 'diamond', 500000, 5),
  ('social_butterfly', 'social-butterfly-starter', 'Starter', '1 Profile viewed', 'starter', 1, 0),
  ('social_butterfly', 'social-butterfly-bronze', 'Bronze', '50 Profiles viewed', 'bronze', 50, 1),
  ('social_butterfly', 'social-butterfly-silver', 'Silver', '100 Profiles viewed', 'silver', 100, 2),
  ('social_butterfly', 'social-butterfly-gold', 'Gold', '250 Profiles viewed', 'gold', 250, 3),
  ('social_butterfly', 'social-butterfly-platinum', 'Platinum', '500 Profiles viewed', 'platinum', 500, 4),
  ('social_butterfly', 'social-butterfly-diamond', 'Diamond', '1,000 Profiles viewed', 'diamond', 1000, 5),
  ('walkabout_wanderer', 'walkabout-wanderer-starter', 'Starter', '10k Steps walked in Decentraland', 'starter', 10000, 0),
  ('walkabout_wanderer', 'walkabout-wanderer-bronze', 'Bronze', '40k Steps walked in Decentraland', 'bronze', 40000, 1),
  ('walkabout_wanderer', 'walkabout-wanderer-silver', 'Silver', '150k Steps walked in Decentraland', 'silver', 150000, 2),
  ('walkabout_wanderer', 'walkabout-wanderer-gold', 'Gold', '600k Steps walked in Decentraland', 'gold', 600000, 3),
  ('walkabout_wanderer', 'walkabout-wanderer-platinum', 'Platinum', '2.5M Steps walked in Decentraland', 'platinum', 2500000, 4),
  ('walkabout_wanderer', 'walkabout-wanderer-diamond', 'Diamond', '10M Steps walked in Decentraland', 'diamond', 10000000, 5),
  ('emote_creator', 'emote-creator-starter', 'Starter', '1 Emote published', 'starter', 1, 0),
  ('emote_creator', 'emote-creator-bronze', 'Bronze', '5 Emotes published', 'bronze', 5, 1),
  ('emote_creator', 'emote-creator-silver', 'Silver', '10 Emotes published', 'silver', 10, 2),
  ('emote_creator', 'emote-creator-gold', 'Gold', '20 Emotes published', 'gold', 20, 3),
  ('emote_creator', 'emote-creator-platinum', 'Platinum', '50 Emotes published', 'platinum', 50, 4),
  ('emote_creator', 'emote-creator-diamond', 'Diamond', '100 Emotes published', 'diamond', 100, 5),
  ('wearable_designer', 'wearable-designer-starter', 'Starter', '1 Wearable published', 'starter', 1, 0),
  ('wearable_designer', 'wearable-designer-bronze', 'Bronze', '5 Wearables published', 'bronze', 5, 1),
  ('wearable_designer', 'wearable-designer-silver', 'Silver', '25 Wearables published', 'silver', 25, 2),
  ('wearable_designer', 'wearable-designer-gold', 'Gold', '50 Wearables published', 'gold', 50, 3),
  ('wearable_designer', 'wearable-designer-platinum', 'Platinum', '175 Wearables published', 'platinum', 175, 4),
  ('wearable_designer', 'wearable-designer-diamond', 'Diamond', '350 Wearables published', 'diamond', 350, 5),
  ('referral', 'referral-starter', 'Starter', 'Welcomed 5 friends to Decentraland', 'starter', 5, 0),
  ('referral', 'referral-bronze', 'Bronze', 'Welcomed 10 friends to Decentraland', 'bronze', 10, 1),
  ('referral', 'referral-silver', 'Silver', 'Welcomed 25 friends to Decentraland', 'silver', 25, 2),
  ('referral', 'referral-gold', 'Gold', 'Welcomed 50 friends to Decentraland', 'gold', 50, 3),
  ('referral', 'referral-platinum', 'Platinum', 'Welcomed 75 friends to Decentraland', 'platinum', 75, 4),
  ('referral', 'referral-diamond', 'Diamond', 'Welcomed 100 friends to Decentraland', 'diamond', 100, 5)
) AS t (badge_id, tier_id, tier_name, description, slot, steps, ordinal);
-- ==== end section: badges ====

-- The reconciliation reads the 20 credentials checked longest ago of each
-- kind: the streaming ones (a lost ingress_ended), then the idle ones (a lost
-- ingress_started). DATABASE.md "Stream state reconciliation".
CREATE INDEX scene_stream_access_reconcile_idx ON social.scene_stream_access (streaming_checked_at NULLS FIRST, id) WHERE active AND streaming;
CREATE INDEX scene_stream_access_reconcile_idle_idx ON social.scene_stream_access (streaming_checked_at NULLS FIRST, id) WHERE active AND NOT streaming;

-- Workload: rare island cleanup transitions and exact-wallet credential checks;
-- no position writes. Historical wallet/attempt counts and write cost unmeasured.
-- The stable wallet key covers all Pulse sources and configured/unconfigured
-- ownership. It intentionally has no FK to replaceable assignment or ban rows.
CREATE TABLE social.island_admission_fences (
    wallet text PRIMARY KEY,
    generation bigint NOT NULL DEFAULT 1 CHECK (generation > 0),
    token_floor bigint NOT NULL DEFAULT 0 CHECK (token_floor BETWEEN 0 AND 9007199254740),
    updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    CHECK (wallet <> '' AND wallet = lower(wallet))
);

-- One immutable remote attempt. A scheduling lease is never remote authority.
-- Policy intent deletion/lift/room_closed cannot delete these facts (no FK to
-- the policy source). Only positively settled attempts may release a hazard.
CREATE TABLE social.island_cleanup_dispatches (
    dispatch_id uuid PRIMARY KEY,
    wallet text NOT NULL REFERENCES social.island_admission_fences(wallet),
    purpose text NOT NULL CHECK (purpose IN ('pulse_takeover', 'island_enforcement')),
    pulse_source text,
    pulse_takeover_id text,
    enforcement_cause text,
    intent_root_key text,
    intent_target_key text,
    intent_generation uuid,
    room_name text NOT NULL CHECK (room_name <> ''),
    participant_identity text NOT NULL CHECK (participant_identity <> ''),
    cutoff bigint NOT NULL CHECK (cutoff BETWEEN 1 AND 9007199254740),
    fence_generation bigint NOT NULL CHECK (fence_generation > 0),
    phase text NOT NULL CHECK (phase IN ('initial', 'quarantine_final')),
    state text NOT NULL CHECK (state IN ('dispatched', 'quarantine', 'confirmed', 'rejected', 'settled_late', 'superseded')),
    quarantine_until timestamp without time zone,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    settled_at timestamp without time zone,
    UNIQUE (wallet, dispatch_id),
    CHECK ((purpose = 'pulse_takeover' AND pulse_source IS NOT NULL AND pulse_takeover_id IS NOT NULL
            AND pulse_source <> '' AND pulse_takeover_id <> '' AND enforcement_cause IS NULL AND intent_root_key IS NULL AND intent_target_key IS NULL AND intent_generation IS NULL)
        OR (purpose = 'island_enforcement' AND pulse_source IS NULL AND pulse_takeover_id IS NULL
            AND enforcement_cause IS NOT NULL AND enforcement_cause IN ('connection', 'platform', 'block', 'scene')
            AND intent_root_key IS NOT NULL AND intent_root_key <> '' AND intent_target_key IS NOT NULL AND intent_target_key <> '' AND intent_generation IS NOT NULL)),
    CHECK ((state = 'quarantine') = (quarantine_until IS NOT NULL)),
    CHECK ((state = 'dispatched') = (settled_at IS NULL))
);
-- Integrity: at most one unresolved destructive attempt for the wallet,
-- regardless of source incarnation, policy generation or optional audience.
CREATE UNIQUE INDEX island_cleanup_dispatches_active_wallet_idx
    ON social.island_cleanup_dispatches(wallet)
    WHERE state IN ('dispatched', 'quarantine', 'settled_late');
-- Exact logical-operation replay; attempt facts are never overwritten to retry.
CREATE INDEX island_cleanup_dispatches_takeover_idx
    ON social.island_cleanup_dispatches(wallet, pulse_source, pulse_takeover_id, fence_generation DESC)
    WHERE purpose = 'pulse_takeover';
CREATE INDEX island_cleanup_dispatches_enforcement_idx
    ON social.island_cleanup_dispatches(intent_root_key, intent_target_key, intent_generation, fence_generation DESC)
    WHERE purpose = 'island_enforcement';

-- Logical retained obligation, distinct from each RPC attempt. Predecessor is
-- immutable; acknowledged receipts retain the confirmed fence floor forever.
CREATE TABLE social.island_takeover_receipts (
    wallet text NOT NULL REFERENCES social.island_admission_fences(wallet),
    source_incarnation text NOT NULL,
    takeover_id text NOT NULL,
    predecessor_session text NOT NULL,
    predecessor_cluster text NOT NULL,
    predecessor_realm text NOT NULL,
    latest_dispatch uuid,
    acknowledged boolean NOT NULL DEFAULT false,
    -- Local confirmed-obligation disposal; never a Pulse acknowledgment.
    retired_by_source text,
    last_successor_session text NOT NULL,
    next_attempt_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    claim_id uuid,
    claim_until timestamp without time zone,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    PRIMARY KEY (wallet, source_incarnation, takeover_id),
    FOREIGN KEY (wallet, latest_dispatch) REFERENCES social.island_cleanup_dispatches(wallet, dispatch_id),
    CHECK (source_incarnation <> '' AND takeover_id <> '' AND predecessor_session <> '' AND predecessor_cluster <> ''),
    CHECK ((claim_id IS NULL) = (claim_until IS NULL)),
    CHECK (NOT acknowledged OR latest_dispatch IS NOT NULL),
    CONSTRAINT island_takeover_receipts_retirement_check CHECK (retired_by_source IS NULL OR
        (retired_by_source <> '' AND retired_by_source <> source_incarnation AND NOT acknowledged AND latest_dispatch IS NOT NULL))
);
-- Bounded prepared/completion scheduling; dispatched uncertainty is never due
-- for another RPC. Workers still inspect the immutable attempt before work.
CREATE INDEX island_takeover_receipts_due_idx
    ON social.island_takeover_receipts(next_attempt_at, wallet, source_incarnation, takeover_id)
    WHERE NOT acknowledged;

-- Immutable overflow transport payloads for core NATS' bounded social messages.
-- This is a transient cache, not an outbox: publication may still be lost.
CREATE TABLE social.event_payloads (
    id uuid PRIMARY KEY,
    payload bytea NOT NULL,
    expires_at timestamp without time zone NOT NULL,
    CONSTRAINT event_payloads_size_check CHECK (octet_length(payload) > 0 AND octet_length(payload) <= 536870912)
);
CREATE INDEX event_payloads_expiry_idx ON social.event_payloads (expires_at, id);

-- Versioned admission SQL; installed by the schema object pass.
CREATE FUNCTION social.world_authorization_started_5633b2b39c6d(text) RETURNS timestamp without time zone LANGUAGE plpgsql SET lock_timeout = '500ms' AS $admission$ BEGIN
    PERFORM 1 FROM worlds.worlds WHERE name = $1 FOR SHARE;
    IF NOT FOUND THEN
        RETURN NULL;
    END IF;
    RETURN timezone('UTC', clock_timestamp());
END $admission$;

CREATE FUNCTION social.world_secret_refund_9424d3307765(text, text, timestamp without time zone) RETURNS void LANGUAGE plpgsql SET lock_timeout = '500ms' AS $admission$ DECLARE
    charged integer;
BEGIN
    SELECT attempts INTO charged FROM social.world_secret_attempts
    WHERE world_name = $1 AND subject = $2 AND window_start = $3 FOR UPDATE;
    IF charged = 1 THEN
        DELETE FROM social.world_secret_attempts
        WHERE world_name = $1 AND subject = $2 AND window_start = $3;
    ELSIF charged > 1 THEN
        UPDATE social.world_secret_attempts SET attempts = attempts - 1
        WHERE world_name = $1 AND subject = $2 AND window_start = $3;
    END IF;
END $admission$;


-- Comms owns incarnation-bound presenter authority and repair progress. A claim
-- coordinates workers; LiveKit's room-name API cannot fence delayed requests.
CREATE TABLE social.room_metadata_projection (
    room_name text PRIMARY KEY,
    room_sid text NOT NULL CHECK (length(room_sid) BETWEEN 1 AND 128),
    revision bigint NOT NULL DEFAULT 0,
    applied_revision bigint NOT NULL DEFAULT -1,
    next_attempt_at timestamptz NOT NULL DEFAULT now(),
    claim_id uuid,
    claim_until timestamptz,
    verified_at timestamptz,
    CHECK ((claim_id IS NULL) = (claim_until IS NULL))
);
CREATE INDEX room_metadata_projection_due_idx
    ON social.room_metadata_projection(next_attempt_at, room_name);

CREATE TABLE social.room_presenters (
    room_name text NOT NULL REFERENCES social.room_metadata_projection(room_name) ON DELETE CASCADE,
    room_sid text NOT NULL,
    identity text NOT NULL,
    position bigserial NOT NULL,
    enabled boolean NOT NULL DEFAULT false,
    manual_revision bigint NOT NULL DEFAULT 0,
    manual_event_id text,
    suppressed_sid text,
    observed_suppressed_sid text,
    participant_sid text,
    PRIMARY KEY (room_name, room_sid, identity)
);
CREATE INDEX room_presenters_authority_idx
    ON social.room_presenters(room_name, room_sid, lower(identity)) WHERE enabled;

-- Logical World lobby moderation survives physical room recreation. Only
-- authorized scene operations or World removal register a projection scope.
CREATE TABLE social.world_lobby_metadata (
    room_name text PRIMARY KEY,
    initialized boolean NOT NULL DEFAULT false,
    revision bigint NOT NULL DEFAULT 0,
    applied_revision bigint NOT NULL DEFAULT -1,
    next_attempt_at timestamptz NOT NULL DEFAULT now(),
    removal_cutoff timestamp without time zone
);
CREATE INDEX world_lobby_metadata_due_idx
    ON social.world_lobby_metadata(next_attempt_at, room_name);

CREATE TABLE social.world_lobby_members (
    room_name text NOT NULL REFERENCES social.world_lobby_metadata(room_name) ON DELETE CASCADE,
    field text NOT NULL CHECK (field IN ('sceneAdmins', 'bannedAddresses')),
    address text NOT NULL,
    enabled boolean NOT NULL,
    explicit_at timestamp without time zone,
    PRIMARY KEY (room_name, field, address)
);
