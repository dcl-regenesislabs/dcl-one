-- Every seller's on-sale page reads the exact page while a network is dirty,
-- and a transaction past the capture bound dirties its network. An update of
-- land_authz.token_right that leaves the four columns the Account listing
-- reads (its key, owner and updated_block) as they were now captures nothing,
-- so a backfill of another column of the table never overflows. The capture
-- function is replaced in place with the body a fresh database is
-- bootstrapped with (schemas/35_shop_account_listing.sql); replacing a
-- function body takes no lock on the table, and a binary still running fires
-- the same trigger and so takes the new body at once. The Account listing's
-- tests pin this body to the bootstrap's.
CREATE OR REPLACE FUNCTION shop.account_listing_capture_token_right() RETURNS trigger LANGUAGE plpgsql AS $$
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
