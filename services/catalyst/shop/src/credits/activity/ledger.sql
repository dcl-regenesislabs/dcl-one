SELECT a.id,a.kind,a.dedupe_key,
       (a.status='sent' OR ($2 AND a.payload ? 'activityKey' AND EXISTS (
           SELECT FROM credits.alerts sent WHERE sent.status='sent'
           AND sent.kind IN ('pack_credited','pack_reversed','repeated_expiry') AND sent.kind=a.kind
           AND COALESCE(sent.payload->>'activityKey',sent.payload->>'newest')=a.payload->>'activityKey'
       ))) AS delivered,a.payload || CASE WHEN a.kind='pack_reversed' AND a.payload->>'reversalKind'='chargeback'
          THEN jsonb_build_object('amount',s.payload->'data'->'object'->'amount') ELSE '{}'::jsonb END payload,floor(extract(epoch FROM a.created_at))::bigint AS created,
       CASE WHEN s.payload->>'created' ~ '^[0-9]{1,12}$' THEN (s.payload->>'created')::bigint END AS stripe_time
FROM credits.alerts a
LEFT JOIN LATERAL (
    SELECT r.event_id FROM credits.stripe_events r
    WHERE a.kind='pack_reversed' AND r.type IN ('charge.refunded','charge.dispute.created','charge.dispute.funds_withdrawn')
      AND r.payload->'data'->'object'->>'payment_intent'=a.payload->>'paymentIntent'
      AND ((a.payload->>'reversalKind'='refund' AND r.type='charge.refunded'
            AND r.payload->'data'->'object'->>'amount_refunded'=a.payload->>'cumulative')
         OR (a.payload->>'reversalKind'='chargeback' AND r.type<>'charge.refunded'
            AND coalesce(r.payload->'data'->'object'->>'status','') NOT LIKE 'warning%'
            AND r.payload->'data'->'object'->>'id'=a.payload->>'disputeId'))
      AND r.payload->>'created' ~ '^[0-9]{1,12}$'
      AND (NOT $2 OR r.payload->'livemode'='true'::jsonb)
    ORDER BY (r.payload->>'created')::bigint,r.event_id LIMIT 1
) original ON true
LEFT JOIN credits.stripe_events s ON s.event_id=CASE WHEN a.kind='pack_reversed' THEN original.event_id ELSE a.payload->>'stripeEvent' END
WHERE a.kind IN ('pack_credited','pack_reversed','dispute_won','repeated_expiry','daily_summary')
  AND (NOT $2 OR a.kind IN ('repeated_expiry','daily_summary') OR s.payload->'livemode'='true'::jsonb)
  AND a.created_at >= to_timestamp($1::bigint) AT TIME ZONE 'UTC'
  AND (($3::bigint IS NOT NULL AND a.id=$3) OR ($3 IS NULL AND
       NOT EXISTS (SELECT FROM credits.shop_activity_input i WHERE i.live=$2 AND i.alert_id=a.id AND i.processed)))
  AND (a.kind IN ('repeated_expiry','daily_summary') OR s.payload->>'created' ~ '^[0-9]{1,12}$')
ORDER BY a.created_at,a.id LIMIT 100
