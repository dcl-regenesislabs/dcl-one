unified_trades AS ( SELECT t.id, t.type::text AS type, t.signer, t.created_at, t.expires_at, t.network, t.chain_id, t.contract AS trade_contract, sent.contract_address AS contract_address_sent, COALESCE((CASE WHEN sent_item.item_id ~ '^(0|[1-9][0-9]{0,77})$' THEN sent_item.item_id::numeric END), div((CASE WHEN sent_erc721.token_id ~ '^(0|[1-9][0-9]{0,77})$' THEN sent_erc721.token_id::numeric END), 105312291668557186697918027683670432318895095400549111254310977536::numeric)) AS item_id, sent_erc721.token_id AS token_id, recv.asset_type::int4 AS received_asset_type, recv.contract_address AS received_contract, recv_erc20.amount AS amount_received, recv.beneficiary AS beneficiary FROM shop.trades t JOIN shop.trade_assets sent ON sent.trade_id = t.id AND sent.direction = 'sent' LEFT JOIN shop.trade_assets_item sent_item ON sent_item.asset_id = sent.id LEFT JOIN shop.trade_assets_erc721 sent_erc721 ON sent_erc721.asset_id = sent.id JOIN shop.trade_assets recv ON recv.trade_id = t.id AND recv.direction = 'received' AND recv.asset_type IN (1, 2) JOIN shop.trade_assets_erc20 recv_erc20 ON recv_erc20.asset_id = recv.id WHERE t.type IN ('public_item_order', 'public_nft_order') AND t.expires_at > $1 AND t.effective_since <= $1 AND NOT EXISTS (SELECT 1 FROM shop.trade_cancellations c WHERE c.target_hashed_signature = t.hashed_signature) AND EXISTS (SELECT FROM shop.chain_cursor c
                 JOIN (VALUES (137::bigint, '0x540fb08edb56aae562864b390542c97f562825ba', false), (137::bigint, '0xa40b1d129b8906888720686f3a01921ddf37716f', false), (137::bigint, '0xe38ef22abe871513555cba89adfe45ab4f548ada', true), (1::bigint, '0x2d6b3508f9aca32d2550f92b2addba932e73c1ff', false), (1::bigint, '0x1b67d0e31eeb6b52d8eeed71d3616c2f5b33b8e7', false), (1::bigint, '0x0f11d0d1671519683bd48abf3dbe779e300941cd', true), (80002::bigint, '0x6ab20ae56673ed65f520b7be332aeb61b3ed727d', false), (80002::bigint, '0x1b67d0e31eeb6b52d8eeed71d3616c2f5b33b8e7', false), (80002::bigint, '0x36fd1434a6c4b8ade80c9847c1d15033ce34488c', true), (11155111::bigint, '0x54bdd3ffc1448bdab0251f05dd554eec803adb2f', false), (11155111::bigint, '0x1b67d0e31eeb6b52d8eeed71d3616c2f5b33b8e7', false), (11155111::bigint, '0x257db44ac97789c16ab277eae87dcde0c246cc9f', true)) AS venue(chain_id, address, requires_digest)
                   ON venue.chain_id = c.chain_id AND venue.address = lower(t.contract)
                 JOIN shop.trade_chain_state s ON s.trade_id = t.id AND s.network = c.network
                 WHERE c.indexer = 'trade_events' AND c.network = lower(t.network)
                   AND c.chain_id = t.chain_id AND (c.full_history AND c.folded_block IS NOT NULL AND c.chain_id = CASE c.network WHEN 'ethereum' THEN 1::bigint WHEN 'matic' THEN 137::bigint END AND c.quarantined_at IS NULL AND c.folded_at <= $1 + interval '600 seconds' AND c.folded_at >= $1 - interval '1800 seconds')
                   AND s.status = 'open' AND s.digest_failed_at IS NULL
                   AND s.folded_block BETWEEN 0 AND c.folded_block
                   AND (NOT venue.requires_digest OR s.digest IS NOT NULL)
                   AND NOT EXISTS (
                       SELECT FROM shop.trade_event e
                       WHERE e.network = c.network AND e.marketplace_address = venue.address
                         AND e.block_number > c.folded_block
                         AND e.hashed_signature IN (t.hashed_signature, s.digest)
                         AND ((e.kind = 'traded' AND e.signer = t.signer)
                           OR (e.kind = 'signature_cancelled' AND e.caller = t.signer))
                   )
                   AND NOT EXISTS (
                       SELECT FROM shop.trade_event e
                       WHERE e.network = c.network AND e.marketplace_address = venue.address
                         AND e.block_number > c.folded_block AND e.new_index IS NOT NULL
                         AND e.kind = 'signer_index_increased' AND e.caller = t.signer
                   )
                   AND NOT EXISTS (
                       SELECT FROM shop.trade_event e
                       WHERE e.network = c.network AND e.marketplace_address = venue.address
                         AND e.block_number > c.folded_block AND e.new_index IS NOT NULL
                         AND e.kind = 'contract_index_increased'
                   )) AND (t.mirrored_from IS NULL OR $2::timestamp IS NULL OR t.mirrored_at >= $2::timestamp) AND t.chain_id = CASE lower(t.network) WHEN 'ethereum' THEN 1 ELSE 137 END AND (sent_item.asset_id IS NULL OR (CASE WHEN sent_item.item_id ~ '^(0|[1-9][0-9]{0,77})$' THEN sent_item.item_id::numeric END) IS NOT NULL) AND (sent_erc721.asset_id IS NULL OR (CASE WHEN sent_erc721.token_id ~ '^(0|[1-9][0-9]{0,77})$' THEN sent_erc721.token_id::numeric END) IS NOT NULL) AND (t.type <> 'public_nft_order' OR (sent.asset_type = 3 AND (CASE WHEN sent_erc721.token_id ~ '^(0|[1-9][0-9]{0,77})$' THEN sent_erc721.token_id::numeric END) IS NOT NULL
          AND NOT EXISTS (
              SELECT FROM shop.trade_assets other
              WHERE other.trade_id = t.id AND other.direction = 'sent' AND other.id <> sent.id
          )
          AND CASE WHEN lower(t.network) = 'ethereum' AND sent.contract_address IN
              ('0xf87e31492faf9a91b02ee0deaad50d51d56d5d4d', '0x959e104e1a4db6317fa58f8295f586e1a978c297', '0x42f4ba48791e2de32f5fbf553441c2672864bb33', '0x369a7fbe718c870c79f99fb423882e8dd8b20486')
          THEN EXISTS (
              SELECT FROM land_authz.index_cursor c
              JOIN land_authz.token_right n ON n.token_address = sent.contract_address
                   AND n.token_id = (CASE WHEN sent_erc721.token_id ~ '^(0|[1-9][0-9]{0,77})$' THEN sent_erc721.token_id::numeric END)
              WHERE c.network = 'ethereum-mainnet'
                AND c.land_registry = '0xf87e31492faf9a91b02ee0deaad50d51d56d5d4d' AND c.estate_registry = '0x959e104e1a4db6317fa58f8295f586e1a978c297'
                AND sent.contract_address IN (c.land_registry, c.estate_registry)
                AND c.full_replay_started AND c.folded_block IS NOT NULL
                AND c.folded_at BETWEEN $1 - interval '1800 seconds'
                                    AND $1 + interval '600 seconds'
                AND n.owner = lower(t.signer) AND (n.updated_block <= c.folded_block
          AND NOT EXISTS (
              SELECT FROM land_authz.authz_event e
              WHERE e.token_address = n.token_address AND e.token_id = n.token_id
                AND e.kind = 'transfer' AND e.block_number > c.folded_block
          ))
          ) ELSE EXISTS (
              SELECT FROM shop.chain_cursor c
              JOIN shop.nft n ON n.network = c.network AND n.contract_address = sent.contract_address
                   AND n.token_id = (CASE WHEN sent_erc721.token_id ~ '^(0|[1-9][0-9]{0,77})$' THEN sent_erc721.token_id::numeric END)
              WHERE c.indexer = 'nft' AND c.network = lower(t.network) AND (c.full_history AND c.folded_block IS NOT NULL AND c.chain_id = CASE c.network WHEN 'ethereum' THEN 1::bigint WHEN 'matic' THEN 137::bigint END AND c.quarantined_at IS NULL AND c.folded_at <= $1 + interval '600 seconds' AND c.folded_at >= $1 - interval '1800 seconds')
                AND n.owner = lower(t.signer) AND (n.transferred_block <= c.folded_block
          AND (c.chain_id IN (1, 137)
            OR (c.network = 'ethereum' AND n.contract_address = '0x7518456ae93eb98f3e64571b689c626616bb7f30')
            OR EXISTS (
                SELECT FROM shop.nft_contract watched
                JOIN shop.collections active ON active.network = watched.network
                   AND active.contract_address = watched.contract_address
                WHERE watched.network = n.network AND watched.contract_address = n.contract_address
                  AND active.chain_id = c.chain_id AND active.testnet_verified
            )
          )
          AND NOT EXISTS (
            SELECT FROM shop.nft_event e
            WHERE e.network = n.network AND e.contract_address = n.contract_address
              AND e.token_id = n.token_id AND e.kind = 'transfer'
              AND e.block_number > c.folded_block
        )
          AND NOT EXISTS (
              SELECT FROM shop.nft_contract watched
              WHERE watched.network = n.network AND watched.contract_address = n.contract_address
                AND (watched.refold_owed OR (backfill_from_block IS NOT NULL AND COALESCE(backfilled_to_block, backfill_from_block - 1) < walked_from_block - 1))
          ))
          ) END)) AND (t.type <> 'public_item_order' OR EXISTS ( SELECT 1 FROM shop.items ci WHERE ci.network = lower(t.network) AND ci.contract_address = lower(sent.contract_address) AND ci.chain_id = t.chain_id AND (t.chain_id IN (1, 137) OR ci.testnet_verified) AND ci.item_id = (CASE WHEN sent_item.item_id ~ '^(0|[1-9][0-9]{0,77})$' THEN sent_item.item_id::numeric END) AND lower(ci.creator) = lower(t.signer))) AND (t.type <> 'public_item_order' OR EXISTS ( SELECT 1 FROM shop.collections mc WHERE mc.network = lower(t.network) AND mc.contract_address = lower(sent.contract_address) AND mc.chain_id = t.chain_id AND (t.chain_id IN (1, 137) OR mc.testnet_verified) AND lower(t.contract) = ANY(mc.minters))) )
