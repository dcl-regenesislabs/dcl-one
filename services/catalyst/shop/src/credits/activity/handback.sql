-- Operator only. Run after draining live writers with the expected positive
-- activation second set locally in this transaction. See DATABASE.md.
DO $handback$
DECLARE
    expected bigint := current_setting('shop.expected_epoch')::bigint;
    owner_epoch bigint;
    cutoff timestamp;
BEGIN
    IF expected IS NULL OR expected <= 0 THEN
        RAISE EXCEPTION 'expected a positive Shop activation';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('shop-alert-activation',0));
    SELECT position INTO STRICT owner_epoch FROM credits.shop_activity_progress
    WHERE live AND source='epoch' FOR UPDATE;
    IF owner_epoch = -expected THEN
        RETURN;
    END IF;
    IF owner_epoch <> expected THEN
        RAISE EXCEPTION 'Shop sender changed. Check the current activation';
    END IF;
    IF EXISTS (SELECT FROM credits.shop_activity WHERE live AND state='reserved') THEN
        RAISE EXCEPTION 'Drain or reconcile outstanding Shop reservations first';
    END IF;
    -- One transaction can contain several purchases. A settlement salt
    -- alone cannot identify its card in a partially posted receipt.
    IF EXISTS (
        SELECT FROM (
            SELECT data->>'network' AS network,data->>'hash' AS hash
            FROM credits.shop_activity WHERE live AND kind='sale' AND state='pending'
            UNION ALL
            SELECT network,fact->>'tx_hash' FROM credits.shop_activity_proof
            WHERE live AND epoch=expected
        ) p
        JOIN credits.shop_activity posted
          ON posted.live AND posted.kind='sale'
          AND posted.data->>'network'=p.network
          AND posted.data->>'hash'=p.hash
          AND posted.state IN ('sent','uncertain')
    ) THEN
        RAISE EXCEPTION 'Drain or reconcile partially posted Shop receipts first';
    END IF;
    cutoff := timezone('UTC',clock_timestamp()) - interval '24 hours';
    WITH overdue AS (
        UPDATE credits.shop_activity_input i SET processed=true FROM credits.alerts a
        WHERE i.live AND i.epoch=expected AND i.activity_owned AND NOT i.processed
            AND i.transition<=extract(epoch FROM cutoff) AND a.id=i.alert_id
        RETURNING i.alert_id,CASE WHEN a.kind='daily_summary' THEN 'daily_financial:'||a.dedupe_key
            WHEN i.logical_key LIKE 'alert:%' THEN a.kind||':'||a.dedupe_key ELSE i.logical_key END AS card)
    UPDATE credits.alerts SET status='failed',finished_at=timezone('UTC',now()),
        last_error='Financial delivery window elapsed (24h)'
        WHERE id IN (SELECT alert_id FROM overdue WHERE NOT EXISTS (
            SELECT FROM credits.shop_activity p WHERE p.live AND p.identity=overdue.card))
            AND status IN ('pending','skipped');
    IF FOUND THEN
        RAISE WARNING 'Unadmitted Shop payments reached the 24h deadline';
    END IF;
    -- The existing webhook has no private dispute-restoration format.
    IF EXISTS (SELECT FROM credits.shop_activity WHERE live AND kind='dispute_won'
               AND state='pending' AND occurred>extract(epoch FROM cutoff))
       OR EXISTS (SELECT FROM credits.alerts a LEFT JOIN credits.shop_activity_input i
                 ON i.live AND i.alert_id=a.id WHERE a.kind='dispute_won'
                 AND ((a.status='pending' AND i.alert_id IS NULL) OR (i.epoch=expected AND i.activity_owned AND NOT i.processed))) THEN
        RAISE EXCEPTION 'Drain or reconcile outstanding Shop restorations before handback';
    END IF;

    -- A decision can precede admission. Return only the original alert of
    -- an unposted logical payment. Keep the key and all terminal decisions.
    WITH returned AS (
        UPDATE credits.shop_activity_input i SET activity_owned=false,epoch=-expected,processed=true
        FROM credits.alerts a
        WHERE i.live AND i.epoch=expected AND i.activity_owned AND NOT i.delivered
          AND i.alert_id=a.id AND a.status IN ('pending','skipped')
          AND a.kind IN ('pack_credited','pack_reversed','daily_summary','repeated_expiry')
          AND i.transition > extract(epoch FROM cutoff)
          AND NOT EXISTS (
              SELECT FROM credits.shop_activity p WHERE p.live AND p.state <> 'pending'
              AND p.identity=CASE WHEN a.kind='daily_summary' THEN 'daily_financial:'||a.dedupe_key
                  WHEN i.logical_key LIKE 'alert:%' THEN a.kind||':'||a.dedupe_key
                  ELSE i.logical_key END)
        RETURNING i.alert_id
    )
    UPDATE credits.alerts SET status='pending',finished_at=NULL,attempts=0,
        next_attempt_at=timezone('UTC',clock_timestamp()),last_error=NULL
    WHERE status='skipped' AND last_error='Shop owner '||expected
      AND (id IN (SELECT alert_id FROM returned)
           OR (kind='purchase_settled' AND created_at>cutoff));

    -- The claim path also checks the frozen receipt for a late settlement
    -- and the independent private report for a summary admitted before its
    -- ownership record. No live reservation can race this transaction.
    UPDATE credits.shop_activity SET state='expired',
        data=CASE WHEN kind IN ('daily_financial','pack_credited','pack_reversed','dispute_won','repeated_expiry')
            THEN data||jsonb_build_object('terminalReason',CASE WHEN occurred<=extract(epoch FROM cutoff)
                THEN 'Financial delivery window elapsed (24h)' ELSE 'Live activity retired by operator' END)
            ELSE data END
        WHERE live AND state='pending';
    IF EXISTS (SELECT FROM credits.shop_activity WHERE live AND epoch=expected AND state='expired'
        AND data->>'terminalReason'='Financial delivery window elapsed (24h)') THEN
        RAISE WARNING 'Financial delivery window elapsed (24h). Review expired Shop notices';
    END IF;
    UPDATE credits.shop_activity_progress SET position=-expected
        WHERE live AND source='epoch';
END
$handback$;
