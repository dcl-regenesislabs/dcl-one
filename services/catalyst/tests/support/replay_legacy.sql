-- Installed scope authority used to verify data-preserving upgrade and expiry.
CREATE FUNCTION social.admit_internal_request_0465f07f42ed(
    requested_scope text, requested_nonce bytea, requested_timestamp bigint
) RETURNS smallint LANGUAGE plpgsql VOLATILE SET search_path = pg_catalog, pg_temp
    SET enable_seqscan = off SET enable_bitmapscan = off AS $replay$
DECLARE
    skew_seconds bigint;
    capacity bigint;
    previous_second bigint;
    stored_count bigint;
    effective_second bigint;
    removed_count bigint;
    decision smallint;
BEGIN
    CASE requested_scope
        WHEN 'pulse-room-authority-v1' THEN skew_seconds := 5; capacity := 262144;
        WHEN 'message-router-token-v1' THEN skew_seconds := 30; capacity := 1024;
        ELSE RAISE EXCEPTION 'unknown replay authority' USING ERRCODE = '22023';
    END CASE;
    IF requested_nonce IS NULL OR octet_length(requested_nonce) <> 16
       OR requested_timestamp IS NULL OR requested_timestamp < 0 THEN
        RAISE EXCEPTION 'invalid replay request' USING ERRCODE = '22023';
    END IF;
    INSERT INTO social.internal_request_authority(scope) VALUES (requested_scope)
        ON CONFLICT DO NOTHING;
    SELECT clock_second, nonce_count INTO STRICT previous_second, stored_count
        FROM social.internal_request_authority
        WHERE scope = requested_scope FOR UPDATE;
    effective_second := greatest(previous_second,
        floor(extract(epoch FROM clock_timestamp()))::bigint);
    -- An ordered index bounds candidate work even before ANALYZE; delete only
    -- those physical rows in this same statement. Never retain a ctid afterward.
    DELETE FROM social.internal_request_nonce
        WHERE ctid = ANY(ARRAY(
            SELECT ctid FROM social.internal_request_nonce
            WHERE scope = requested_scope AND expires_second <= effective_second
            ORDER BY expires_second LIMIT 1024));
    GET DIAGNOSTICS removed_count = ROW_COUNT;
    stored_count := stored_count - removed_count;
    IF requested_timestamp < effective_second - skew_seconds
       OR requested_timestamp > effective_second + skew_seconds THEN
        decision := 1;
    ELSIF EXISTS (SELECT 1 FROM social.internal_request_nonce
                  WHERE scope = requested_scope AND nonce = requested_nonce) THEN
        decision := 2;
    ELSIF stored_count >= capacity THEN
        decision := 3;
    ELSE
        INSERT INTO social.internal_request_nonce(scope, nonce, expires_second)
            VALUES (requested_scope, requested_nonce, effective_second + 2 * skew_seconds + 1);
        stored_count := stored_count + 1;
        decision := 0;
    END IF;
    UPDATE social.internal_request_authority
        SET clock_second = effective_second, nonce_count = stored_count
        WHERE scope = requested_scope;
    RETURN decision;
END;
$replay$;
