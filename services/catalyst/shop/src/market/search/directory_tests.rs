//! The creator directory's NAME probes on `nft_named_owner_idx`, against the
//! statement that probed every NFT a creator holds, row for row; and a page's
//! bounded seek ([`ranked_profiles`]) against the directory's profiles of the
//! same creators.

use super::*;
use crate::market::tests::support::state_with_empty_readers;
use serde_json::json;
use sqlx::PgPool;

/// The directory statement with its `claimed` probe as it read every NFT the
/// creator holds: the oracle of [`CREATOR_DIRECTORY_SQL`].
const ORACLE_DIRECTORY_SQL: &str = "WITH creators AS ( \
       SELECT lower(creator) AS address, count(*)::int8 AS items, count(DISTINCT contract_address)::int8 AS collections \
       FROM shop.items WHERE search_is_collection_approved = true AND creator IS NOT NULL GROUP BY 1 \
     ) \
     SELECT c.address, c.items, c.collections, d.entity_id, \
            NULLIF(trim(d.entity_metadata->'v'->'avatars'->0->>'name'), '') AS name, \
            d.entity_metadata->'v'->'avatars'->0->'avatar'->'snapshots'->>'face256' AS face, \
            EXISTS (SELECT 1 FROM shop.nft n WHERE n.owner = c.address \
                    AND n.ens_subdomain = d.entity_metadata->'v'->'avatars'->0->>'name') AS claimed, \
            COALESCE((SELECT array_agg(n.ens_subdomain ORDER BY n.minted_block, n.ens_subdomain) FROM shop.nft n \
                      WHERE n.owner = c.address AND n.ens_subdomain IS NOT NULL), '{}') AS names \
     FROM creators c \
     LEFT JOIN content.active_pointers ap ON ap.pointer = c.address \
     LEFT JOIN content.deployments d ON d.entity_id = ap.entity_id";

/// Holds 3,000 plain NFTs, twelve NAMEs on both networks (two minted in one
/// block), and the NAME of its profile name: claimed.
const HOARDER: &str = "0x00000000000000000000000000000000000000a1";
/// Its profile name has surrounding spaces; it holds the trimmed NAME: not
/// claimed, the comparison is with the name as deployed.
const SPACED: &str = "0x00000000000000000000000000000000000000a2";
/// Holds its profile name's NAME in another case: not claimed.
const CASED: &str = "0x00000000000000000000000000000000000000a3";
/// Its profile name's NAME is another wallet's: not claimed.
const OUTBID: &str = "0x00000000000000000000000000000000000000a4";
/// No profile.
const FACELESS: &str = "0x00000000000000000000000000000000000000a5";
/// A profile the content denylist withholds.
const DENIED: &str = "0x00000000000000000000000000000000000000a6";
const STRANGER: &str = "0x00000000000000000000000000000000000000ff";
pub(super) const CREATORS: [&str; 6] = [HOARDER, SPACED, CASED, OUTBID, FACELESS, DENIED];

async fn exec(pool: &PgPool, sql: &str) {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(pool)
        .await
        .unwrap();
}

async fn profile(pool: &PgPool, address: &str, entity: &str, name: &str) {
    sqlx::query(
        "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, entity_metadata, entity_timestamp, entity_pointers, local_timestamp, auth_chain) \
         VALUES ($1, 'v3', 'profile', $2, $3::json, now(), ARRAY[$1], now(), '[]'::json)",
    )
    .bind(address)
    .bind(entity)
    .bind(json!({ "v": { "avatars": [{ "name": name, "avatar": { "snapshots": { "face256": format!("{entity}face") } } }] } }).to_string())
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO content.active_pointers (pointer, entity_id, entity_type) VALUES ($1, $2, 'profile')")
        .bind(address)
        .bind(entity)
        .execute(pool)
        .await
        .unwrap();
}

async fn name(pool: &PgPool, network: &str, token: i64, owner: &str, label: &str, block: i64) {
    sqlx::query(
        "INSERT INTO shop.nft (network, contract_address, token_id, owner, ens_subdomain, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
         VALUES ($1, '0x00000000000000000000000000000000000000ee', $2, $3, $4, $5, $5, $5, 0, $5)",
    )
    .bind(network)
    .bind(token)
    .bind(owner)
    .bind(label)
    .bind(block)
    .execute(pool)
    .await
    .unwrap();
}

pub(super) async fn seed(pool: &PgPool) {
    for (i, creator) in CREATORS.iter().enumerate() {
        sqlx::query(
            "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, \
                name, category, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', $1, 0, 137, 'wearable_v2', $3, $2, 'common', 0, 10, 10, 0, 'Hat', 'hat', true, 1, 1, 1, timezone('UTC', now()))",
        )
        .bind(format!("0x{:040x}", 0xc0 + i))
        .bind(creator)
        .bind(format!("urn:decentraland:matic:collections-v2:0x{:040x}:0", 0xc0 + i))
        .execute(pool)
        .await
        .unwrap();
    }
    profile(pool, HOARDER, "bafyhoarder", "Hoarder").await;
    profile(pool, SPACED, "bafyspaced", "  Spaced  ").await;
    profile(pool, CASED, "bafycased", "Cased").await;
    profile(pool, OUTBID, "bafyoutbid", "Outbid").await;
    profile(pool, DENIED, "bafydenied", "Denied").await;
    exec(
        pool,
        &format!(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             SELECT 'matic', '0x00000000000000000000000000000000000000dd', g, '{HOARDER}', g, g, g, 0, g FROM generate_series(1, 3000) g"
        ),
    )
    .await;
    // Twelve NAMEs, more than the directory keeps: two in one block, ordered by label.
    for i in 0..12_i64 {
        let network = if i % 2 == 0 { "ethereum" } else { "matic" };
        let block = if i == 3 { 2 } else { 100 - i };
        name(
            pool,
            network,
            100 + i,
            HOARDER,
            &format!("hoard{i:02}"),
            block,
        )
        .await;
    }
    name(pool, "ethereum", 200, HOARDER, "Hoarder", 50).await;
    name(pool, "ethereum", 201, SPACED, "Spaced", 1).await;
    name(pool, "ethereum", 202, CASED, "cased", 1).await;
    name(pool, "ethereum", 203, STRANGER, "Outbid", 1).await;
    exec(pool, "ANALYZE shop.nft").await;
}

/// The directory statement's rows of the fixture's creators, as JSON, in
/// address order.
async fn directory_rows(pool: &PgPool, sql: &str) -> Vec<serde_json::Value> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT to_jsonb(x) FROM ({sql}) x WHERE x.address = ANY($1) ORDER BY x.address"
    )))
    .bind(CREATORS.map(String::from).to_vec())
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn the_directory_reads_its_names_from_the_name_index_with_the_same_rows() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    seed(&pool).await;
    let rows = directory_rows(&pool, CREATOR_DIRECTORY_SQL).await;
    assert_eq!(rows, directory_rows(&pool, ORACLE_DIRECTORY_SQL).await);
    let row = |address: &str| {
        rows.iter()
            .find(|r| r["address"] == address)
            .unwrap_or_else(|| panic!("{address} in {rows:?}"))
    };
    let hoarder = row(HOARDER);
    assert_eq!(hoarder["claimed"], true);
    assert_eq!(hoarder["names"][0], "hoard03", "the earliest block first");
    assert_eq!(hoarder["names"].as_array().unwrap().len(), 13);
    assert_eq!(
        (row(SPACED)["name"].clone(), row(SPACED)["claimed"].clone()),
        (json!("Spaced"), json!(false)),
        "the name is trimmed; the claim compares it as deployed"
    );
    assert_eq!(row(CASED)["claimed"], false);
    assert_eq!(row(OUTBID)["claimed"], false);
    assert_eq!(
        (
            row(FACELESS)["entity_id"].clone(),
            row(FACELESS)["names"].clone()
        ),
        (json!(null), json!([]))
    );
    // Both NAME probes read the NAME index, not the creator's holdings.
    exec(&pool, "VACUUM (ANALYZE) shop.nft").await;
    let plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (COSTS OFF) {CREATOR_DIRECTORY_SQL}"
    )))
    .fetch_all(&pool)
    .await
    .unwrap();
    let plan = plan.join("\n");
    assert_eq!(
        plan.matches("using nft_named_owner_idx").count(),
        2,
        "{plan}"
    );
    assert!(!plan.contains("nft_owner_idx"), "{plan}");
}

/// A page's bounded seek names each creator as the directory does: the
/// trimmed name, the face, the claim, an empty profile when denylisted, and
/// none for a creator with no active profile or no approved item.
#[tokio::test]
async fn a_page_seek_names_its_creators_as_the_directory_does() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    seed(&pool).await;
    sqlx::query(
        "INSERT INTO shop.mirror_state (mirror,network,source_url,last_complete_pass_at)
        SELECT m,n,'test',timezone('UTC',now()) FROM unnest(ARRAY['collections','items']) m
        CROSS JOIN unnest(ARRAY['ethereum','matic']) n",
    )
    .execute(&pool)
    .await
    .unwrap();
    let state = state_with_empty_readers(Some(pool.clone())).await;
    state.denylist.set_remote(
        "https://registry.example/denylist",
        ["bafydenied".to_string()],
    );
    let mut page: Vec<String> = CREATORS
        .iter()
        .chain([&STRANGER])
        .map(|a| a.to_string())
        .collect();
    page.sort();
    let recorder = super::ranked_profile_tests::profile_series();
    let series = recorder.handle();
    let _recording = dcl_metrics::set_default_local_recorder(&recorder);
    // The seek first: with a fresh directory, the page would read it instead.
    let seek = ranked_profiles(&state, Caller::Creators, "mirror", &page)
        .await
        .expect("the seek answers");
    let directory = creator_directory(
        &state,
        &mut Some(crate::market::catalogue::begin_unchecked(&state).await),
    )
    .await
    .unwrap()
    .expect("this request computed the directory");
    let from_directory = creator_profiles(
        &serde_json::to_value(&directory).unwrap(),
        &page.iter().cloned().collect(),
        &state.denylist,
    );
    assert_eq!(seek, from_directory);
    assert_eq!(seek.len(), 5, "{seek:?}");
    assert!(!seek.contains_key(FACELESS) && !seek.contains_key(STRANGER));
    assert_eq!(
        seek[DENIED],
        CreatorProfile {
            name: String::new(),
            face: None,
            claimed: false
        }
    );
    assert_eq!(
        (seek[SPACED].name.as_str(), seek[SPACED].claimed),
        ("Spaced", false)
    );
    assert!(seek[HOARDER].claimed && seek[HOARDER].face.is_some());
    assert!(
        !seek[CASED].claimed,
        "a NAME spelled in another case is not the profile name"
    );
    // With the directory fresh, a page reads it.
    assert_eq!(
        ranked_profiles(&state, Caller::Unified, "mirror", &page).await,
        Some(from_directory.clone())
    );
    // With the directory past its freshness and a seek that fails, the kept
    // copy answers. Another page, so the seek's two-second memo can't.
    state.readers.forget(Ttl::M15, &directory_key("mirror"));
    pool.close().await;
    let part = page[..3].to_vec();
    assert_eq!(
        ranked_profiles(&state, Caller::Trending, "mirror", &part).await,
        Some(creator_profiles(
            &serde_json::to_value(&directory).unwrap(),
            &part.iter().cloned().collect(),
            &state.denylist,
        ))
    );
    // Kept for an hour or more, it no longer answers.
    state
        .readers
        .backdate_kept(&directory_key("mirror"), DIRECTORY_STALE_FOR);
    assert_eq!(
        ranked_profiles(&state, Caller::Trending, "mirror", &part).await,
        None
    );
    super::ranked_profile_tests::assert_rendered(
        &series,
        &[
            r#"catalyst_shop_ranked_profiles_total{caller="creators",answer="seek"} 1"#,
            r#"catalyst_shop_ranked_profiles_total{caller="unified",answer="directory"} 1"#,
            r#"catalyst_shop_ranked_profile_seek_failures_total{caller="trending",reason="error"} 2"#,
            r#"catalyst_shop_ranked_profiles_total{caller="trending",answer="kept"} 1"#,
            r#"catalyst_shop_ranked_profiles_total{caller="trending",answer="none"} 1"#,
        ],
    );
}

/// The entries `plan`'s nodes visit in `index`: rows returned plus rows its
/// filter removed, over every loop.
fn index_entries_visited(plan: &serde_json::Value, index: &str) -> f64 {
    let own = if plan["Index Name"] == index {
        let rows = plan["Actual Rows"].as_f64().unwrap_or(0.0)
            + plan["Rows Removed by Filter"].as_f64().unwrap_or(0.0);
        rows * plan["Actual Loops"].as_f64().unwrap_or(0.0)
    } else {
        0.0
    };
    own + plan["Plans"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| index_entries_visited(p, index))
        .sum::<f64>()
}

/// A page seek's claim probe reads `nft_named_owner_idx`, and the whole seek
/// visits at most as many of its entries as the index holds: one probe per
/// creator by owner, or a single pass, whichever the planner prefers. A
/// probe by label, lowercased, passed over that whole index once per creator.
#[tokio::test]
async fn a_page_seek_reads_the_name_index_at_most_once() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    seed(&pool).await;
    exec(&pool, "VACUUM (ANALYZE) shop.nft").await;
    let names: f64 =
        sqlx::query_scalar("SELECT count(*)::float8 FROM shop.nft WHERE ens_subdomain IS NOT NULL")
            .fetch_one(&pool)
            .await
            .unwrap();
    let mut page: Vec<String> = CREATORS.iter().map(|a| a.to_string()).collect();
    page.sort();
    let explained: serde_json::Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (ANALYZE, FORMAT JSON) {RANKED_PROFILES_SQL}"
    )))
    .bind(&page)
    .fetch_one(&pool)
    .await
    .unwrap();
    let plan = &explained[0]["Plan"];
    let visited = index_entries_visited(plan, "nft_named_owner_idx");
    assert!(
        visited > 0.0 && visited <= names,
        "{visited} entries of {names}: {explained:#}"
    );
}

/// Every node of `plan`, itself first.
fn plan_nodes(plan: &serde_json::Value) -> Vec<&serde_json::Value> {
    let mut nodes = vec![plan];
    for child in plan["Plans"].as_array().into_iter().flatten() {
        nodes.extend(plan_nodes(child));
    }
    nodes
}

/// The page seek for `page`, explained under `plan_cache_mode` `mode` in a
/// transaction rolled back.
async fn explain_seek(pool: &PgPool, page: &[String], mode: &str) -> serde_json::Value {
    let mut tx = pool.begin().await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "SET LOCAL plan_cache_mode = {mode}; PREPARE ranked_seek(text[]) AS {RANKED_PROFILES_SQL}"
    )))
    .execute(&mut *tx)
    .await
    .unwrap();
    // EXPLAIN EXECUTE takes no bind parameters: the page goes in as a literal.
    let literal = page
        .iter()
        .map(|address| format!("'{}'", address.replace('\'', "''")))
        .collect::<Vec<_>>()
        .join(",");
    let plan = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (FORMAT JSON) EXECUTE ranked_seek(ARRAY[{literal}]::text[])"
    )))
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    // A prepared statement outlives the transaction.
    exec_on(&mut tx, "DEALLOCATE ranked_seek").await;
    tx.rollback().await.unwrap();
    plan
}

async fn exec_on(tx: &mut sqlx::PgConnection, sql: &str) {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(tx)
        .await
        .unwrap();
}

/// The claim probe looks each creator's NAMEs up by owner on
/// `nft_named_owner_idx`, under the custom plan and the generic one alike:
/// every scan of `shop.nft` is that index with an owner condition, never the
/// label index nor the holder's NFTs. Other wallets hold 20,000 NAMEs, as on a
/// real catalogue: over sixteen, one pass of the index would cost less than a
/// probe per creator (bounded by
/// `a_page_seek_reads_the_name_index_at_most_once`).
#[tokio::test]
async fn a_page_seek_probes_each_creators_names_by_owner() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    seed(&pool).await;
    exec(
        &pool,
        "INSERT INTO shop.nft (network, contract_address, token_id, owner, ens_subdomain, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
         SELECT 'ethereum', '0x00000000000000000000000000000000000000ee', 1000 + g, \
                '0x' || lpad(to_hex(4096 + g % 5000), 40, '0'), 'other' || g, g, g, g, 0, g \
         FROM generate_series(1, 20000) g",
    )
    .await;
    exec(&pool, "VACUUM (ANALYZE) shop.nft").await;
    let mut page: Vec<String> = CREATORS.iter().map(|a| a.to_string()).collect();
    page.sort();
    for mode in ["force_custom_plan", "force_generic_plan"] {
        let explained = explain_seek(&pool, &page, mode).await;
        let nodes = plan_nodes(&explained[0]["Plan"]);
        assert!(
            !nodes
                .iter()
                .any(|n| n["Index Name"] == "nft_ens_label_idx"
                    || n["Index Name"] == "nft_owner_idx"),
            "{mode}: {explained:#}"
        );
        let scans: Vec<_> = nodes
            .into_iter()
            .filter(|n| n["Relation Name"] == "nft")
            .collect();
        assert!(!scans.is_empty(), "{mode}: {explained:#}");
        for scan in scans {
            assert!(
                scan["Index Name"] == "nft_named_owner_idx"
                    && scan["Index Cond"]
                        .as_str()
                        .is_some_and(|c| c.contains("owner")),
                "{mode}: {explained:#}"
            );
        }
    }
}
