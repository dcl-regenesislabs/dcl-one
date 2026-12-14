//! The profile ownership statements against what they replace: the same rows
//! in the same order, the owner-items index serving them, and no other owner
//! read able to plan with it.

use sqlx::{PgPool, Row};

use super::{COPIES_SQL, TOKENS_V1_SQL, TOKENS_V2_SQL};
use crate::market::tests::support::OwnDb;

/// The v1 statement before the rewrite: a plain join of the three.
const OLD_TOKENS_V1_SQL: &str = "\
SELECT r.owner, r.urn, n.token_id::text AS token_id \
FROM UNNEST($1::text[], $2::text[], $3::text[], $4::text[]) AS r(owner, urn, collection, wearable) \
JOIN shop.collections c ON c.network = 'ethereum' AND c.urn = r.collection \
JOIN shop.nft n ON n.network = 'ethereum' AND n.contract_address = c.contract_address \
  AND n.wearable_id = r.wearable AND n.owner = r.owner \
ORDER BY r.owner, r.urn, n.transferred_block DESC, n.transferred_log DESC, n.token_id";

/// The v2 statement before the index predicate.
const OLD_TOKENS_V2_SQL: &str = "\
SELECT r.owner, r.urn, n.token_id::text AS token_id \
FROM UNNEST($1::text[], $2::text[], $3::text[], $4::text[], $5::text[]) AS r(owner, urn, network, contract, item) \
JOIN shop.nft n ON n.network = r.network AND n.contract_address = r.contract AND n.item_id = r.item::numeric AND n.owner = r.owner \
ORDER BY r.owner, r.urn, n.transferred_block DESC, n.transferred_log DESC, n.token_id";

const A: &str = "0x00000000000000000000000000000000000000aa";
const B: &str = "0x00000000000000000000000000000000000000bb";
const C: &str = "0x00000000000000000000000000000000000000cc";
const E1: &str = "0x00000000000000000000000000000000000000e1";
const E2: &str = "0x00000000000000000000000000000000000000e2";
const P1: &str = "0x00000000000000000000000000000000000000f1";
const U1: &str = "urn:decentraland:ethereum:collections-v1:one";
const U2: &str = "urn:decentraland:ethereum:collections-v1:two";

async fn sql(pool: &PgPool, sql: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(pool)
        .await
        .unwrap();
}

async fn collection(pool: &PgPool, network: &str, contract: &str, urn: &str) {
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, \
             is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ($1, $2, CASE $1 WHEN 'ethereum' THEN 1 ELSE 137 END, 'c', $3, $3, $4, true, true, false, 0, 0, 0, timezone('UTC', now()))",
    )
    .bind(network)
    .bind(contract)
    .bind(A)
    .bind(urn)
    .execute(pool)
    .await
    .unwrap();
}

/// `shop.nft`'s token `token` of `contract` on `network`, held by `owner`
/// (`None`: burned), transferred at `(block, log)`.
#[allow(clippy::too_many_arguments, reason = "one argument per token field")]
async fn token(
    pool: &PgPool,
    network: &str,
    contract: &str,
    token: i64,
    owner: Option<&str>,
    item: Option<i64>,
    wearable: Option<&str>,
    block: i64,
    log: i32,
) {
    sqlx::query(
        "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, wearable_id, minted_block, minted_at, \
             transferred_block, transferred_log, transferred_at) \
         VALUES ($1, $2, $3::numeric, $4, $5::numeric, $6, 1, 0, $7, $8, 0)",
    )
    .bind(network)
    .bind(contract)
    .bind(token)
    .bind(owner)
    .bind(item)
    .bind(wearable)
    .bind(block)
    .bind(log)
    .execute(pool)
    .await
    .unwrap();
}

async fn rows(
    pool: &PgPool,
    statement: &str,
    cols: &[Vec<String>],
) -> Vec<(String, String, String)> {
    let mut query = sqlx::query(sqlx::AssertSqlSafe(statement.to_string()));
    for col in cols {
        query = query.bind(col.clone());
    }
    query
        .fetch_all(pool)
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get("owner"), r.get("urn"), r.get("token_id")))
        .collect()
}

/// Repeated pairs, a wearable in two collections, a Polygon collection
/// spelled with the same URN, a burned token, missing matches, a transfer
/// position tied between two tokens (broken by the numeric token id), and a
/// 4,096-byte `wearable_id`: the rewrite answers the plain join's rows in its
/// order.
#[tokio::test]
async fn the_rewritten_v1_read_answers_as_the_plain_join() {
    let Some(db) = OwnDb::create("ownedv1parity").await else {
        return;
    };
    let pool = &db.pool;
    collection(pool, "ethereum", E1, U1).await;
    collection(pool, "ethereum", E2, U2).await;
    collection(pool, "matic", P1, U1).await;
    // 128 distinct MD5 strings: 4,096 bytes that compress poorly.
    let long: String = sqlx::query_scalar(
        "SELECT string_agg(md5(k::text), '' ORDER BY k) FROM generate_series(1, 128) k",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(long.len(), 4096);
    for (net, contract, id, owner, wearable, block, log) in [
        ("ethereum", E1, 40, Some(A), "hat", 20, 1),
        ("ethereum", E1, 5, Some(A), "hat", 20, 1),
        ("ethereum", E1, 9, Some(A), "hat", 10, 0),
        ("ethereum", E1, 11, Some(A), "shirt", 30, 0),
        ("ethereum", E1, 12, Some(B), "hat", 25, 0),
        ("ethereum", E1, 13, None, "hat", 26, 0),
        ("ethereum", E2, 14, Some(A), "hat", 27, 0),
        ("ethereum", E1, 15, Some(A), long.as_str(), 28, 0),
        ("matic", P1, 16, Some(A), "hat", 29, 0),
    ] {
        token(
            pool,
            net,
            contract,
            id,
            owner,
            None,
            Some(wearable),
            block,
            log,
        )
        .await;
    }
    let urn = |collection: &str, wearable: &str| format!("{collection}:{wearable}");
    let pairs: Vec<[String; 4]> = [
        (A, U1, "hat"),
        (A, U1, "hat"),
        (A, U1, "shirt"),
        (A, U2, "hat"),
        (B, U1, "hat"),
        (A, U1, "missing"),
        (C, U1, "hat"),
        (A, "urn:decentraland:ethereum:collections-v1:three", "hat"),
        (A, U1, long.as_str()),
    ]
    .iter()
    .map(|(owner, collection, wearable)| {
        [
            owner.to_string(),
            urn(collection, wearable),
            collection.to_string(),
            wearable.to_string(),
        ]
    })
    .collect();
    let cols: Vec<Vec<String>> = (0..4)
        .map(|i| pairs.iter().map(|p| p[i].clone()).collect())
        .collect();
    let old = rows(pool, OLD_TOKENS_V1_SQL, &cols).await;
    let new = rows(pool, TOKENS_V1_SQL, &cols).await;
    assert_eq!(new, old);
    let hats: Vec<&str> = new
        .iter()
        .filter(|(o, u, _)| o == A && u == &urn(U1, "hat"))
        .map(|(_, _, t)| t.as_str())
        .collect();
    assert_eq!(
        hats,
        ["5", "5", "40", "40", "9", "9"],
        "the repeated pair's rows interleave by transfer, newest first, the tie by numeric token id"
    );
    assert!(
        new.iter()
            .any(|(_, u, t)| u == &urn(U1, &long) && t == "15")
    );
    db.drop().await;
}

/// Repeated pairs, missing items, a burned copy and a tied transfer
/// position: the statement stating the index predicate answers as before.
#[tokio::test]
async fn the_v2_read_answers_as_before_its_index_predicate() {
    let Some(db) = OwnDb::create("ownedv2parity").await else {
        return;
    };
    let pool = &db.pool;
    for (id, owner, item, block, log) in [
        (100, Some(A), 1, 20, 1),
        (7, Some(A), 1, 20, 1),
        (101, Some(A), 1, 10, 0),
        (102, Some(B), 1, 30, 0),
        (103, None, 1, 31, 0),
        (104, Some(A), 2, 32, 0),
    ] {
        token(pool, "matic", P1, id, owner, Some(item), None, block, log).await;
    }
    let pair = |owner: &str, item: &str| [owner, "urn", "matic", P1, item].map(str::to_string);
    let pairs = [
        pair(A, "1"),
        pair(A, "1"),
        pair(A, "2"),
        pair(B, "1"),
        pair(A, "3"),
        pair(C, "1"),
    ];
    let cols: Vec<Vec<String>> = (0..5)
        .map(|i| pairs.iter().map(|p| p[i].clone()).collect())
        .collect();
    let old = rows(pool, OLD_TOKENS_V2_SQL, &cols).await;
    let new = rows(pool, TOKENS_V2_SQL, &cols).await;
    assert_eq!(new, old);
    assert_eq!(new.len(), 8, "{new:?}");
    db.drop().await;
}

/// On a fixture where an item's copies are spread over many holders, both
/// profile statements read `nft_owner_items_idx` (v2 index-only); the
/// inventory read and an owner page cannot, whatever the planner prefers,
/// as they do not state its predicate.
#[tokio::test]
async fn the_profile_reads_use_the_owner_items_index_and_other_owner_reads_cannot() {
    let Some(db) = OwnDb::create("owneditemsplans").await else {
        return;
    };
    let pool = &db.pool;
    collection(pool, "ethereum", E1, U1).await;
    sql(
        pool,
        &format!(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, wearable_id, minted_block, minted_at, \
                 transferred_block, transferred_log, transferred_at) \
             SELECT 'matic', '{P1}', g, '0x' || lpad(to_hex(g % 20000), 40, '0'), g % 3, NULL, 1, 0, g, 0, 0 FROM generate_series(1, 60000) g; \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, wearable_id, minted_block, minted_at, \
                 transferred_block, transferred_log, transferred_at) \
             SELECT 'ethereum', '{E1}', g, '0x' || lpad(to_hex(g % 5000), 40, '0'), NULL, 'w' || (g % 7), 1, 0, g, 0, 0 FROM generate_series(1, 20000) g; \
             ANALYZE shop.nft, shop.collections;"
        ),
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(&mut *tx)
        .await
        .unwrap();
    let owner = format!("0x{:0>40x}", 42);
    let explain = |statement: &str| format!("EXPLAIN (COSTS OFF) {statement}");
    let plan = |lines: Vec<String>| lines.join("\n");
    let v2 = plan(
        sqlx::query_scalar(sqlx::AssertSqlSafe(explain(TOKENS_V2_SQL)))
            .bind(vec![owner.clone()])
            .bind(vec!["urn".to_string()])
            .bind(vec!["matic".to_string()])
            .bind(vec![P1.to_string()])
            .bind(vec!["1".to_string()])
            .fetch_all(&mut *tx)
            .await
            .unwrap(),
    );
    assert!(
        v2.contains("Index Only Scan using nft_owner_items_idx"),
        "{v2}"
    );
    let v1 = plan(
        sqlx::query_scalar(sqlx::AssertSqlSafe(explain(TOKENS_V1_SQL)))
            .bind(vec![owner.clone()])
            .bind(vec![format!("{U1}:w1")])
            .bind(vec![U1.to_string()])
            .bind(vec!["w1".to_string()])
            .fetch_all(&mut *tx)
            .await
            .unwrap(),
    );
    assert!(v1.contains("nft_owner_items_idx"), "{v1}");
    let copies = plan(
        sqlx::query_scalar(sqlx::AssertSqlSafe(explain(COPIES_SQL)))
            .bind(owner.clone())
            .bind(vec!["wearable_v2".to_string()])
            .bind(vec!["matic".to_string(), "ethereum".to_string()])
            .bind(E2)
            .bind(true)
            .bind(137_i32)
            .bind(1_i32)
            .fetch_all(&mut *tx)
            .await
            .unwrap(),
    );
    assert!(!copies.contains("nft_owner_items_idx"), "{copies}");
    let page = plan(
        sqlx::query_scalar("EXPLAIN (COSTS OFF) SELECT count(*) > $2 FROM (SELECT 1 FROM shop.nft WHERE owner = $1 LIMIT $2 + 1) t")
            .bind(owner.clone())
            .bind(100_i64)
            .fetch_all(&mut *tx)
            .await
            .unwrap(),
    );
    assert!(!page.contains("nft_owner_items_idx"), "{page}");
    drop(tx);
    db.drop().await;
}
