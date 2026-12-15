-- Only a sweep that observed three attempts can call this. Recheck the
-- exact line, including successes through another salt of the same relay.
WITH attempts AS (
    SELECT DISTINCT a.id, a.created_at, a.expires_at,
        (a.status='consumed' OR EXISTS (SELECT FROM credits.usages u WHERE u.salt=a.id)
         OR (a.submitted_tx_hash IS NOT NULL AND EXISTS (
             SELECT FROM credits.authorizations b WHERE b.address=a.address
             AND b.submitted_tx_hash=a.submitted_tx_hash
             AND (b.status='consumed' OR EXISTS (SELECT FROM credits.usages u WHERE u.salt=b.id))
         ))) AS succeeded
    FROM credits.authorizations a LEFT JOIN credits.authorization_lines l ON l.authorization_id=a.id
    WHERE a.address=$1 AND a.status IN ('expired','released','consumed')
      AND COALESCE(l.asset_contract || ':' || COALESCE(l.asset_item_id::text,l.asset_token_id::text,lower(l.registered_name)),
                   l.asset_contract,a.contract_address || ':' || a.item_id)=$2
), boundaries AS (
    SELECT *, succeeded OR created_at-lag(created_at) OVER w >= $3::bigint * interval '1 second' AS reset
    FROM attempts WINDOW w AS (ORDER BY created_at,id)
), numbered AS (
    SELECT *, sum(coalesce(reset,true)::int) OVER (ORDER BY created_at,id) AS episode
    FROM boundaries
), active AS (
    SELECT *, count(*) OVER (ORDER BY created_at RANGE BETWEEN
        ($3::bigint * interval '1 second' - interval '1 microsecond') PRECEDING AND CURRENT ROW) AS attempts
    FROM numbered WHERE NOT succeeded AND episode=(SELECT max(episode) FROM numbered)
)
SELECT (SELECT id FROM active ORDER BY created_at,id LIMIT 1) AS first_id,
       floor(extract(epoch FROM expires_at))::bigint AS occurred, attempts,
       EXISTS (SELECT FROM credits.alerts sent JOIN active member
         ON COALESCE(sent.payload->>'activityKey',sent.payload->>'newest')=member.id
         WHERE sent.status='sent' AND sent.kind='repeated_expiry'
           AND sent.payload->>'address'=$1 AND sent.payload->>'item'=$2) AS delivered
FROM active WHERE attempts >= $4 AND EXISTS (SELECT FROM active WHERE id=$5)
ORDER BY created_at,id LIMIT 1
