    SELECT network,contract_address,buyer,creator FROM mint_creators
    WHERE creator IS NULL OR creator IN (SELECT creator FROM page)
), relationships AS (
    SELECT creator,network,contract_address,buyer FROM recent JOIN page USING(creator)
    UNION ALL
    SELECT creator,network,contract_address,buyer FROM older WHERE creator IS NOT NULL
), counts AS (
    SELECT creator,count(DISTINCT buyer) AS collectors,count(DISTINCT (network,contract_address)) AS collections
    FROM relationships GROUP BY creator
)
SELECT coalesce((SELECT jsonb_agg(jsonb_build_object('id',creator,'sales',mints,'earned',earned::text,
       'uniqueCollectors',collectors,'collections',collections) ORDER BY sort_key DESC,creator)
       FROM page JOIN counts USING(creator)),'[]'::jsonb),
       EXISTS(SELECT FROM totals WHERE missing_payment),
       EXISTS(SELECT FROM totals WHERE creator IS NULL) OR EXISTS(SELECT FROM older WHERE creator IS NULL)
