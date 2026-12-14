-- Every seller's on-sale page reads the exact page while a network is dirty,
-- and a transaction past the capture bound dirties its network. An update of
-- land_authz.authz_event that leaves the six columns the Account listing
-- reads (token_address, token_id, kind, block_number, log_index and
-- block_time) as they were now captures nothing, so the land-authz
-- transfer-parties repair, which sets only from_address and tx_hash, never
-- overflows. The capture function is replaced in place with the body a fresh
-- database is bootstrapped with (schemas/35_shop_account_listing.sql);
-- replacing a function body takes no lock on the table, and a binary still
-- running fires the same trigger and so takes the new body at once. The
-- Account listing's tests pin this body to the bootstrap's.
CREATE OR REPLACE FUNCTION shop.account_listing_capture_authz_event() RETURNS trigger LANGUAGE plpgsql AS $$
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
