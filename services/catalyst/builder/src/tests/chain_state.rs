//! The chain-state reader over the shop's copy of the Polygon collections
//! subgraph, the published and approved state it derives with the node's
//! own publication records, and the 503 every route answers while the copy
//! can't tell.

use axum::Router;
use axum::http::StatusCode;
use chrono::{SubsecRound, TimeDelta, Utc};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::chain_state::{self, CollectionFacts, STALE_AFTER};

use super::support::{CHAIN, OWNER_KEY, address};

fn random_address() -> String {
    format!("0x{}", Uuid::new_v4().simple().to_string()[..20].repeat(2))
}

async fn set_window(
    conn: &mut PgConnection,
    completed: Option<chrono::NaiveDateTime>,
    started: Option<chrono::NaiveDateTime>,
    cursor: Option<&str>,
) {
    sqlx::query(
        "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at, pass_started_at, cursor_id) \
         VALUES ('collections', 'matic', 'https://subgraph.example', $1, $2, $3) \
         ON CONFLICT (mirror, network) DO UPDATE SET last_complete_pass_at = EXCLUDED.last_complete_pass_at, \
           pass_started_at = EXCLUDED.pass_started_at, cursor_id = EXCLUDED.cursor_id",
    )
    .bind(completed)
    .bind(started)
    .bind(cursor)
    .execute(conn)
    .await
    .unwrap();
}

async fn set_pass(conn: &mut PgConnection, at: Option<chrono::NaiveDateTime>) {
    set_window(conn, at, at, None).await;
}

fn ago(minutes: i64) -> chrono::NaiveDateTime {
    Utc::now().naive_utc() - TimeDelta::minutes(minutes)
}

async fn fresh_pass(conn: &mut PgConnection) {
    set_pass(conn, Some(Utc::now().naive_utc())).await;
}

async fn copy_row(
    conn: &mut PgConnection,
    network: &str,
    contract: &str,
    approved: bool,
    managers: &[&str],
) {
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, \
           is_completed, is_approved, is_editable, managers, minters, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ($1, $2, 137, 'Copy', '0x00000000000000000000000000000000000000c0', \
           '0x00000000000000000000000000000000000000c1', 'urn:c', true, $3, true, $4, \
           ARRAY['0x00000000000000000000000000000000000000AB'], 1, 1, 1700000000, timezone('UTC', now()))",
    )
    .bind(network)
    .bind(contract)
    .bind(approved)
    .bind(managers)
    .execute(conn)
    .await
    .unwrap();
}

/// A database of the test's own. These tests write the copy's one
/// `shop.mirror_state` row inside transactions that also write other rows,
/// and concurrent ones over one database deadlock.
async fn pool() -> Option<PgPool> {
    let pool = crate::db::scratch::isolated_pool(4).await?;
    super::support::publish_registry_index(&mut pool.acquire().await.unwrap(), false).await;
    Some(pool)
}

#[tokio::test]
async fn the_copy_answers_approval_and_roles_of_a_polygon_collection() {
    let Some(pool) = pool().await else {
        return;
    };
    let mut tx = pool.begin().await.unwrap();
    fresh_pass(&mut tx).await;
    let (approved, unapproved, absent, ethereum) = (
        random_address(),
        random_address(),
        random_address(),
        random_address(),
    );
    copy_row(
        &mut tx,
        "matic",
        &approved,
        true,
        &["0x00000000000000000000000000000000000000Aa"],
    )
    .await;
    copy_row(&mut tx, "matic", &unapproved, false, &[]).await;
    copy_row(&mut tx, "ethereum", &ethereum, true, &[]).await;
    let view = chain_state::for_decision(&mut tx, &crate::chain_state::Clock::default(), CHAIN)
        .await
        .unwrap();
    let facts =
        chain_state::collection(&mut tx, &view, &approved.to_uppercase().replace("0X", "0x"))
            .await
            .unwrap()
            .expect("an approved collection on chain, looked up in any case");
    assert_eq!(
        facts,
        CollectionFacts {
            is_approved: true,
            creator: "0x00000000000000000000000000000000000000c0".into(),
            owner: "0x00000000000000000000000000000000000000c1".into(),
            managers: vec!["0x00000000000000000000000000000000000000aa".into()],
            minters: vec!["0x00000000000000000000000000000000000000ab".into()],
            reviewed_at: 1_700_000_000,
            mirrored_at: facts.mirrored_at,
        },
        "role lists come back lowercase whatever case the subgraph sent"
    );
    assert!(Utc::now() - facts.mirrored_at < TimeDelta::minutes(1));
    assert!(Utc::now() - view.as_of() < TimeDelta::minutes(1));
    let facts = chain_state::collection(&mut tx, &view, &unapproved)
        .await
        .unwrap()
        .expect("an unapproved collection is on chain too");
    assert!(!facts.is_approved);
    assert_eq!(
        chain_state::collection(&mut tx, &view, &absent)
            .await
            .unwrap(),
        None,
        "an absent row after a complete pass is not on chain"
    );
    assert_eq!(
        chain_state::collection(&mut tx, &view, &ethereum)
            .await
            .unwrap(),
        None,
        "an Ethereum row is not the Polygon collection"
    );
    tx.rollback().await.unwrap();
}

fn past_the_bound() -> chrono::DateTime<Utc> {
    Utc::now() + STALE_AFTER + TimeDelta::minutes(1)
}

/// The copy's age is read by the node's clock, not the wall clock: a pass
/// that just ended is too old for a decision once the node's clock is past
/// the bound.
#[tokio::test]
async fn a_decision_reads_the_copys_age_by_the_nodes_clock() {
    let Some(pool) = pool().await else {
        return;
    };
    let mut tx = pool.begin().await.unwrap();
    fresh_pass(&mut tx).await;
    let wall = crate::chain_state::Clock::default();
    let mut late = crate::chain_state::Clock::default();
    late.now = past_the_bound;
    let decided = (
        chain_state::for_decision(&mut tx, &wall, CHAIN)
            .await
            .is_ok(),
        chain_state::for_decision(&mut tx, &late, CHAIN)
            .await
            .map(|_| ())
            .map_err(|e| e.status()),
    );
    tx.rollback().await.unwrap();
    assert_eq!(decided, (true, Err(503)));
}

#[tokio::test]
async fn the_copy_cannot_tell_without_a_complete_pass_and_a_decision_needs_a_fresh_one() {
    let Some(pool) = pool().await else {
        return;
    };
    let mut tx = pool.begin().await.unwrap();
    set_pass(&mut tx, None).await;
    assert_eq!(
        chain_state::for_read(&mut tx, &crate::chain_state::Clock::default(), CHAIN)
            .await
            .unwrap_err()
            .status(),
        503,
        "a pass that never completed"
    );
    assert_eq!(
        chain_state::for_decision(&mut tx, &crate::chain_state::Clock::default(), CHAIN)
            .await
            .unwrap_err()
            .status(),
        503
    );
    sqlx::query("DELETE FROM shop.mirror_state WHERE mirror = 'collections' AND network = 'matic'")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        chain_state::for_read(&mut tx, &crate::chain_state::Clock::default(), CHAIN)
            .await
            .unwrap_err()
            .status(),
        503,
        "no mirror state at all"
    );
    sqlx::query(
        "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at) \
         VALUES ('collections', 'ethereum', 'https://subgraph.example', timezone('UTC', now())), \
                ('items', 'matic', 'https://subgraph.example', timezone('UTC', now())) \
         ON CONFLICT (mirror, network) DO UPDATE SET last_complete_pass_at = EXCLUDED.last_complete_pass_at",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        chain_state::for_read(&mut tx, &crate::chain_state::Clock::default(), CHAIN)
            .await
            .unwrap_err()
            .status(),
        503,
        "another mirror's or network's pass says nothing about Polygon collections"
    );
    let stale = (Utc::now().naive_utc() - STALE_AFTER - TimeDelta::minutes(1)).trunc_subsecs(6);
    set_pass(&mut tx, Some(stale)).await;
    let view = chain_state::for_read(&mut tx, &crate::chain_state::Clock::default(), CHAIN)
        .await
        .expect("a stale copy still serves reads");
    assert_eq!(view.as_of().naive_utc(), stale);
    assert_eq!(
        chain_state::for_decision(&mut tx, &crate::chain_state::Clock::default(), CHAIN)
            .await
            .unwrap_err()
            .status(),
        503,
        "a stale copy grants nothing"
    );
    set_pass(
        &mut tx,
        Some(Utc::now().naive_utc() - STALE_AFTER + TimeDelta::minutes(1)),
    )
    .await;
    chain_state::for_decision(&mut tx, &crate::chain_state::Clock::default(), CHAIN)
        .await
        .expect("a pass inside the bound decides");
    tx.rollback().await.unwrap();
}

struct Collection {
    id: Uuid,
    contract: Option<String>,
}

async fn builder_collection(
    conn: &mut PgConnection,
    third_party: bool,
    contract: Option<&str>,
) -> Collection {
    let id = Uuid::new_v4();
    let (urn, provider) = if third_party {
        (
            Some(format!(
                "urn:decentraland:matic:collections-thirdparty:p{}:c",
                id.simple()
            )),
            Some(format!(
                "urn:decentraland:matic:collections-thirdparty:p{}",
                id.simple()
            )),
        )
    } else {
        (None, None)
    };
    sqlx::query(
        "INSERT INTO builder.collections (id, name, eth_address, contract_address, urn_suffix, third_party_id) \
         VALUES ($1, 'Derived', '0x00000000000000000000000000000000000000d0', $2, $3, $4)",
    )
    .bind(id)
    .bind(contract)
    .bind(urn)
    .bind(provider)
    .execute(conn)
    .await
    .unwrap();
    Collection {
        id,
        contract: contract.map(str::to_string),
    }
}

async fn item(conn: &mut PgConnection, collection: Uuid, minted: bool) {
    sqlx::query(
        "INSERT INTO builder.items (id, collection_id, eth_address, name, type, blockchain_item_id) \
         VALUES ($1, $2, '0x00000000000000000000000000000000000000d0', 'Hat', 'wearable', $3)",
    )
    .bind(Uuid::new_v4())
    .bind(collection)
    .bind(minted.then_some("0"))
    .execute(conn)
    .await
    .unwrap();
}

async fn standard_receipt(conn: &mut PgConnection, c: &Collection) {
    sqlx::query(
        "INSERT INTO builder.collection_publications (collection_id, preparation, status, tx_hash, contract_address) \
         VALUES ($1, '{\"revision\":\"r\"}', 'published', $2, $3)",
    )
    .bind(c.id)
    .bind(format!("0x{}", Uuid::new_v4().simple()))
    .bind(c.contract.as_deref().unwrap_or("0x00000000000000000000000000000000000000ee"))
    .execute(conn)
    .await
    .unwrap();
}

async fn submitted(conn: &mut PgConnection, c: &Collection) {
    sqlx::query(
        "INSERT INTO builder.item_curations (id, item_id, status, content_hash) \
         SELECT $1, i.id, 'pending', repeat('ab', 32) FROM builder.items i WHERE i.collection_id = $2 LIMIT 1",
    )
    .bind(Uuid::new_v4())
    .bind(c.id)
    .execute(conn)
    .await
    .unwrap();
}

async fn derived(conn: &mut PgConnection, id: Uuid) -> (bool, bool) {
    let view = chain_state::for_read(&mut *conn, &crate::chain_state::Clock::default(), CHAIN)
        .await
        .unwrap();
    let listed: (bool, bool) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {}, {} FROM {} WHERE c.id = $1",
        view.published(),
        view.approved(),
        view.collections()
    )))
    .bind(id)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let decision =
        chain_state::for_decision(&mut *conn, &crate::chain_state::Clock::default(), CHAIN)
            .await
            .unwrap();
    assert_eq!(
        chain_state::published(&mut *conn, &decision, id)
            .await
            .unwrap(),
        listed.0,
        "the guard and the listing agree"
    );
    listed
}

#[tokio::test]
async fn a_collection_is_published_by_the_copy_its_own_receipt_or_a_minted_item() {
    let Some(pool) = pool().await else {
        return;
    };
    let mut tx = pool.begin().await.unwrap();
    fresh_pass(&mut tx).await;

    let draft = builder_collection(&mut tx, false, Some(&random_address())).await;
    item(&mut tx, draft.id, false).await;
    assert_eq!(
        derived(&mut tx, draft.id).await,
        (false, false),
        "a draft with a computed contract the copy doesn't hold"
    );

    let contract = random_address();
    let copied = builder_collection(&mut tx, false, Some(&contract)).await;
    copy_row(&mut tx, "matic", &contract, false, &[]).await;
    assert_eq!(
        derived(&mut tx, copied.id).await,
        (true, false),
        "on chain by the copy alone"
    );
    let approved_contract = random_address();
    let approved = builder_collection(&mut tx, false, Some(&approved_contract)).await;
    copy_row(&mut tx, "matic", &approved_contract, true, &[]).await;
    assert_eq!(derived(&mut tx, approved.id).await, (true, true));
    let on_ethereum_contract = random_address();
    let on_ethereum = builder_collection(&mut tx, false, Some(&on_ethereum_contract)).await;
    copy_row(&mut tx, "ethereum", &on_ethereum_contract, true, &[]).await;
    assert_eq!(
        derived(&mut tx, on_ethereum.id).await,
        (false, false),
        "an Ethereum row publishes nothing"
    );

    let received = builder_collection(&mut tx, false, Some(&random_address())).await;
    standard_receipt(&mut tx, &received).await;
    assert_eq!(
        derived(&mut tx, received.id).await,
        (true, false),
        "the node's verified receipt alone, while the copy lags"
    );

    let minted = builder_collection(&mut tx, false, None).await;
    item(&mut tx, minted.id, false).await;
    item(&mut tx, minted.id, true).await;
    assert_eq!(
        derived(&mut tx, minted.id).await,
        (true, false),
        "an item with an on-chain id alone"
    );

    let every_signal_contract = random_address();
    let every_signal = builder_collection(&mut tx, false, Some(&every_signal_contract)).await;
    copy_row(&mut tx, "matic", &every_signal_contract, true, &[]).await;
    standard_receipt(&mut tx, &every_signal).await;
    item(&mut tx, every_signal.id, true).await;
    assert_eq!(derived(&mut tx, every_signal.id).await, (true, true));

    let pending = builder_collection(&mut tx, false, None).await;
    sqlx::query("UPDATE builder.collections SET publication_pending = true WHERE id = $1")
        .bind(pending.id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO builder.collection_publications (collection_id, preparation, status, tx_hash) \
         VALUES ($1, '{\"revision\":\"r\"}', 'submitted', $2)",
    )
    .bind(pending.id)
    .bind(format!("0x{}", Uuid::new_v4().simple()))
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        derived(&mut tx, pending.id).await,
        (false, false),
        "a submitted, unverified publication is pending, not published"
    );

    let linked = builder_collection(&mut tx, true, None).await;
    item(&mut tx, linked.id, false).await;
    assert_eq!(
        derived(&mut tx, linked.id).await,
        (false, false),
        "a third-party collection with no item submitted is a draft"
    );
    submitted(&mut tx, &linked).await;
    assert_eq!(
        derived(&mut tx, linked.id).await,
        (true, false),
        "a third-party collection with an item submitted is published; it is never approved, as upstream's"
    );
    item(&mut tx, linked.id, false).await;
    assert_eq!(
        derived(&mut tx, linked.id).await,
        (true, false),
        "one item still under review"
    );
    tx.rollback().await.unwrap();
}

async fn send(app: &Router, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
    let body = (!body.is_null()).then_some(body);
    let (status, body) = super::support::call(app, Some(OWNER_KEY), method, path, body).await;
    (StatusCode::from_u16(status).unwrap(), body)
}

/// Every route that reads derived state, on a database whose copy never
/// completed a pass, then on one whose pass is stale: 503 with nothing
/// written while the copy can't tell, reads served from a stale copy, writes
/// refused until the pass is fresh.
#[tokio::test]
async fn no_route_reads_or_writes_derived_state_while_the_copy_cannot_tell() {
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    super::support::publish_registry_index(&mut pool.acquire().await.unwrap(), false).await;
    let owner = address(OWNER_KEY);
    let (collection, item, created, created_item) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    sqlx::query("INSERT INTO builder.collections (id, name, eth_address) VALUES ($1, 'Kept', $2)")
        .bind(collection)
        .bind(&owner)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO builder.items (id, collection_id, eth_address, name, type) VALUES ($1, $2, $3, 'Kept', 'wearable')",
    )
    .bind(item)
    .bind(collection)
    .bind(&owner)
    .execute(&pool)
    .await
    .unwrap();
    let state = std::sync::Arc::new(
        super::support::state(
            pool.clone(),
            Some(super::support::index_without_subgraphs().await),
            crate::Settings {
                writes_enabled: true,
                ..crate::Settings::default()
            },
        )
        .await,
    );
    let app = crate::router(state);
    let reads = [
        "/v1/drafts/collections".to_string(),
        "/v1/drafts/items".to_string(),
    ];
    let decision_reads = [
        format!("/v1/collections/{collection}"),
        format!("/v1/collections/{collection}/items"),
        format!("/v1/collections/{collection}/publication"),
    ];
    let owner = address(OWNER_KEY);
    let new_collection =
        super::support::collection_body(json!({ "id": created, "name": "Created" }), &owner);
    let item_body = |id: Uuid, name: &str| {
        json!({ "item": {
            "id": id, "name": name, "description": "", "type": "wearable", "eth_address": owner,
            "collection_id": collection,
            "contents": { "model.glb": dcl_auth::hash_bytes_v1(b"model") },
            "metrics": { "meshes": 1, "bodies": 1, "materials": 1, "textures": 1, "triangles": 1, "entities": 1 },
            "data": {
                "category": "hat", "replaces": [], "hides": [], "tags": [],
                "representations": [{
                    "bodyShapes": ["urn:decentraland:off-chain:base-avatars:BaseMale"],
                    "mainFile": "model.glb", "contents": ["model.glb"],
                    "overrideHides": [], "overrideReplaces": []
                }]
            }
        } })
    };
    let new_item = item_body(created_item, "Created");
    let kept_item = item_body(item, "Renamed");
    let writes = [
        (
            "PUT",
            format!("/v1/collections/{created}"),
            new_collection.clone(),
        ),
        (
            "PUT",
            format!("/v1/collections/{collection}"),
            super::support::collection_body(json!({ "id": collection, "name": "Renamed" }), &owner),
        ),
        ("PUT", format!("/v1/items/{created_item}"), new_item.clone()),
        ("PUT", format!("/v1/items/{item}"), kept_item.clone()),
        ("DELETE", format!("/v1/items/{item}"), Value::Null),
    ];
    let unchanged = async || {
        let rows: (i64, i64, String, String) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM builder.collections), (SELECT count(*) FROM builder.items), \
                    (SELECT name FROM builder.collections WHERE id = $1), (SELECT name FROM builder.items WHERE id = $2)",
        )
        .bind(collection)
        .bind(item)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(rows, (1, 1, "Kept".to_string(), "Kept".to_string()));
    };
    for path in reads.iter().chain(&decision_reads) {
        let (status, body) = send(&app, "GET", path, Value::Null).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}: {body}");
        assert_eq!(body["ok"], false, "{path}: the upstream envelope");
    }
    for (method, path, body) in &writes {
        let (status, answer) = send(&app, method, path, body.clone()).await;
        assert_eq!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{method} {path}: {answer}"
        );
    }
    unchanged().await;

    let mut conn = pool.acquire().await.unwrap();
    set_pass(
        &mut conn,
        Some(Utc::now().naive_utc() - STALE_AFTER - TimeDelta::minutes(1)),
    )
    .await;
    for path in &reads {
        let (status, body) = send(&app, "GET", path, Value::Null).await;
        assert_ne!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{path}: a stale copy serves reads: {body}"
        );
    }
    for path in &decision_reads[..2] {
        let (status, body) = send(&app, "GET", path, Value::Null).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{path}: the owner reads its own draft and its items from a stale copy, as its own listing does: {body}"
        );
    }
    for path in &decision_reads[2..] {
        let (status, body) = send(&app, "GET", path, Value::Null).await;
        assert_eq!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{path}: a preparation guards against a published collection, so a stale copy refuses it: {body}"
        );
    }
    for (method, path, body) in &writes {
        let (status, answer) = send(&app, method, path, body.clone()).await;
        assert_eq!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{method} {path}: {answer}"
        );
    }
    unchanged().await;

    fresh_pass(&mut conn).await;
    let (_, body) = send(
        &app,
        "GET",
        &format!("/v1/collections/{collection}"),
        Value::Null,
    )
    .await;
    assert_eq!(body["data"]["is_published"], false, "{body}");
    for (method, path, body) in &writes {
        let (status, answer) = send(&app, method, path, body.clone()).await;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {answer}");
    }
    drop(conn);
    pool.close().await;
}

async fn age_row(conn: &mut PgConnection, contract: &str, minutes: i64) {
    sqlx::query("UPDATE shop.collections SET mirrored_at = $2 WHERE network = 'matic' AND contract_address = $1")
        .bind(contract)
        .bind(ago(minutes))
        .execute(conn)
        .await
        .unwrap();
}

/// A decision dates what it read: a row by its own `mirrored_at`, an absence
/// by the start of the pass that walked past it.
#[tokio::test]
async fn a_decision_needs_the_row_or_the_absence_it_read_to_be_recent() {
    let Some(pool) = pool().await else {
        return;
    };
    let mut tx = pool.begin().await.unwrap();
    let (old_row, absent) = (random_address(), random_address());
    copy_row(
        &mut tx,
        "matic",
        &old_row,
        true,
        &["0x00000000000000000000000000000000000000aa"],
    )
    .await;
    age_row(&mut tx, &old_row, 31).await;
    let draft = builder_collection(&mut tx, false, Some(&absent)).await;
    let published_by_old_row = builder_collection(&mut tx, false, Some(&old_row)).await;

    set_window(&mut tx, Some(ago(0)), Some(ago(1)), None).await;
    let view = chain_state::for_decision(&mut tx, &crate::chain_state::Clock::default(), CHAIN)
        .await
        .unwrap();
    assert_eq!(
        chain_state::collection(&mut tx, &view, &old_row)
            .await
            .unwrap_err()
            .status(),
        503,
        "a fresh pass whose walk left this row 31 minutes old grants nothing from it"
    );
    assert!(
        chain_state::published(&mut tx, &view, published_by_old_row.id)
            .await
            .unwrap(),
        "an old row still proves publication: published only grows"
    );
    assert_eq!(
        chain_state::collection(&mut tx, &view, &absent)
            .await
            .unwrap(),
        None
    );
    assert!(
        !chain_state::published(&mut tx, &view, draft.id)
            .await
            .unwrap()
    );

    set_window(&mut tx, Some(ago(0)), Some(ago(31)), None).await;
    let view = chain_state::for_decision(&mut tx, &crate::chain_state::Clock::default(), CHAIN)
        .await
        .unwrap();
    assert_eq!(
        chain_state::collection(&mut tx, &view, &absent)
            .await
            .unwrap_err()
            .status(),
        503,
        "an absence is as old as the start of the pass that saw it"
    );
    assert_eq!(
        chain_state::published(&mut tx, &view, draft.id)
            .await
            .unwrap_err()
            .status(),
        503,
        "a write guard on a draft with a contract dates its absence too"
    );
    let no_contract = builder_collection(&mut tx, false, None).await;
    assert!(
        !chain_state::published(&mut tx, &view, no_contract.id)
            .await
            .unwrap(),
        "a draft without a contract consults no copy row"
    );

    let (below, above) = (
        format!("0x0{}", &absent[3..]),
        format!("0xf{}", &absent[3..]),
    );
    let cursor = format!("0x8{}", &absent[3..]);
    set_window(&mut tx, Some(ago(20)), Some(ago(1)), Some(&cursor)).await;
    let view = chain_state::for_decision(&mut tx, &crate::chain_state::Clock::default(), CHAIN)
        .await
        .unwrap();
    assert_eq!(
        chain_state::collection(&mut tx, &view, &below)
            .await
            .unwrap(),
        None,
        "the pass in progress walked past this contract a minute ago"
    );
    assert_eq!(
        chain_state::collection(&mut tx, &view, &above)
            .await
            .unwrap_err()
            .status(),
        503,
        "beyond the cursor, the absence dates from a pass whose start is gone"
    );

    set_window(&mut tx, Some(ago(0)), None, None).await;
    let view = chain_state::for_decision(&mut tx, &crate::chain_state::Clock::default(), CHAIN)
        .await
        .unwrap();
    assert_eq!(
        chain_state::collection(&mut tx, &view, &absent)
            .await
            .unwrap_err()
            .status(),
        503,
        "a pass with no recorded start dates no absence"
    );
    tx.rollback().await.unwrap();
}

/// What each reader requires: the facts and the guard answer only through a
/// decision view, which a stale copy never yields; the listing SQL through a
/// read view, which it does. That the facts and the guard can't take a read
/// view, and that no view can be built outside the module, is checked by the
/// `compile_fail` examples in `chain_state`.
#[tokio::test]
async fn facts_and_guards_need_a_decision_view_and_listings_a_read_view() {
    let Some(pool) = pool().await else {
        return;
    };
    let mut tx = pool.begin().await.unwrap();
    let contract = random_address();
    copy_row(&mut tx, "matic", &contract, true, &[]).await;
    let collection = builder_collection(&mut tx, false, Some(&contract)).await;

    set_pass(&mut tx, Some(ago(0))).await;
    let decision = chain_state::for_decision(&mut tx, &crate::chain_state::Clock::default(), CHAIN)
        .await
        .unwrap();
    assert!(
        chain_state::collection(&mut tx, &decision, &contract)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        chain_state::published(&mut tx, &decision, collection.id)
            .await
            .unwrap()
    );

    set_pass(&mut tx, Some(ago(31))).await;
    assert_eq!(
        chain_state::for_decision(&mut tx, &crate::chain_state::Clock::default(), CHAIN)
            .await
            .unwrap_err()
            .status(),
        503,
        "no decision view, so neither the facts nor the guard answer"
    );
    let read = chain_state::for_read(&mut tx, &crate::chain_state::Clock::default(), CHAIN)
        .await
        .unwrap();
    let listed: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT {} FROM {} WHERE c.id = $1",
        read.published(),
        read.collections()
    )))
    .bind(collection.id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert!(listed, "a listing still reads the stale copy");
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn an_admitted_catalogue_read_keeps_its_rows_when_the_mirror_withdraws() {
    let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
        return;
    };
    let contract = random_address();
    let mut writer = pool.begin().await.unwrap();
    fresh_pass(&mut writer).await;
    copy_row(&mut writer, "matic", &contract, true, &[]).await;
    writer.commit().await.unwrap();

    let clock = chain_state::Clock::default();
    let (mut reader, view) = chain_state::read_catalogue(&pool, &clock, CHAIN)
        .await
        .unwrap();
    let mut writer = pool.begin().await.unwrap();
    no_mirror_state(&mut writer).await;
    sqlx::query("DELETE FROM shop.collections WHERE network='matic' AND contract_address=$1")
        .bind(&contract)
        .execute(&mut *writer)
        .await
        .unwrap();
    writer.commit().await.unwrap();

    assert!(
        chain_state::holds(&mut reader, &view, &contract)
            .await
            .unwrap()
    );
    reader.commit().await.unwrap();
    assert!(
        chain_state::read_catalogue(&pool, &clock, CHAIN)
            .await
            .is_err()
    );
}

#[test]
fn the_unavailable_condition_is_logged_once_per_change() {
    let log = chain_state::ConditionLog::default();
    let seen: Vec<bool> = [
        chain_state::Condition::NoPass,
        chain_state::Condition::NoPass,
        chain_state::Condition::Stale,
        chain_state::Condition::Stale,
        chain_state::Condition::Fresh,
        chain_state::Condition::Fresh,
        chain_state::Condition::NoPass,
        chain_state::Condition::Published,
        chain_state::Condition::Published,
        chain_state::Condition::CannotTell("quarantined"),
        chain_state::Condition::CannotTell("recovering"),
        chain_state::Condition::Published,
    ]
    .into_iter()
    .map(|condition| log.changed(condition))
    .collect();
    assert_eq!(
        seen,
        [
            true, false, true, false, true, false, true, true, false, true, false, true
        ],
        "each source's condition is its own, and one refusal does not repeat"
    );
}

/// Hands the catalogue of the builder's network to the collections index,
/// published at `block` `age_secs` ago, in the test's own transaction.
async fn index_owns(conn: &mut PgConnection, chain: i64, block: i64, age_secs: i64) {
    crate::chain_index::catalogue::owning::own_on(conn, "matic", chain, block, age_secs).await;
}

async fn no_mirror_state(conn: &mut PgConnection) {
    sqlx::query("DELETE FROM shop.mirror_state WHERE mirror = 'collections' AND network = 'matic'")
        .execute(conn)
        .await
        .unwrap();
}

/// On mainnet's posture the collections index owns the catalogue and the
/// mirrors are off, so nothing writes a collections pass. The builder reads
/// and decides from the index's published fold, and dates a row and an
/// absence by that fold: a copy row the fold left untouched for half an hour
/// still grants, and a contract the catalogue lacks is absent as of the
/// fold, with no mirror pass to date it by.
#[tokio::test]
async fn the_collections_index_serves_the_catalogue_with_no_mirror_pass() {
    let Some(pool) = pool().await else {
        return;
    };
    let mut tx = pool.begin().await.unwrap();
    no_mirror_state(&mut tx).await;
    assert_eq!(
        chain_state::for_read(&mut tx, &crate::chain_state::Clock::default(), CHAIN)
            .await
            .unwrap_err()
            .status(),
        503,
        "with neither source serving it, the catalogue tells nothing"
    );

    let (held, absent) = (random_address(), random_address());
    copy_row(
        &mut tx,
        "matic",
        &held,
        true,
        &["0x00000000000000000000000000000000000000aa"],
    )
    .await;
    age_row(&mut tx, &held, 31).await;
    let published = builder_collection(&mut tx, false, Some(&held)).await;
    let draft = builder_collection(&mut tx, false, Some(&absent)).await;
    index_owns(&mut tx, CHAIN, 100, 0).await;

    let read = chain_state::for_read(&mut tx, &crate::chain_state::Clock::default(), CHAIN)
        .await
        .unwrap();
    assert!(
        Utc::now() - read.as_of() < TimeDelta::minutes(1),
        "the view dates from the index's published fold"
    );
    let view = chain_state::for_decision(&mut tx, &crate::chain_state::Clock::default(), CHAIN)
        .await
        .unwrap();
    let facts = chain_state::collection(&mut tx, &view, &held)
        .await
        .unwrap()
        .expect("the catalogue holds the contract");
    assert!(facts.is_approved);
    assert_eq!(
        chain_state::collection(&mut tx, &view, &absent)
            .await
            .unwrap(),
        None,
        "an absence from the published catalogue dates from the fold"
    );
    assert!(
        chain_state::published(&mut tx, &view, published.id)
            .await
            .unwrap()
    );
    assert!(
        !chain_state::published(&mut tx, &view, draft.id)
            .await
            .unwrap()
    );
    assert_eq!(derived(&mut tx, published.id).await, (true, true));
    assert_eq!(derived(&mut tx, draft.id).await, (false, false));
    tx.rollback().await.unwrap();
}

/// A Sepolia node's builder reads the Polygon catalogue from the index
/// bound to Amoy, as a mainnet node reads one bound to Polygon: the chain
/// it asks for is its own ([`crate::network`]), never mainnet's.
#[tokio::test]
async fn the_collections_index_serves_an_amoy_builder() {
    let Some(pool) = pool().await else {
        return;
    };
    let mut tx = pool.begin().await.unwrap();
    no_mirror_state(&mut tx).await;
    let amoy = crate::network::AMOY.chain_id;
    index_owns(&mut tx, amoy, 100, 0).await;
    let held = random_address();
    copy_row(&mut tx, "matic", &held, true, &[]).await;
    let view = chain_state::for_decision(&mut tx, &crate::chain_state::Clock::default(), amoy)
        .await
        .unwrap();
    assert!(
        chain_state::collection(&mut tx, &view, &held)
            .await
            .unwrap()
            .is_some_and(|facts| facts.is_approved),
        "the Amoy publication serves the catalogue"
    );
    tx.rollback().await.unwrap();
}

/// What the index owes before the builder answers from it, and that a fresh
/// mirror pass never stands in for it once the index owns the network.
#[tokio::test]
async fn an_index_that_cannot_tell_refuses_every_derived_answer() {
    let Some(pool) = pool().await else {
        return;
    };
    let window = crate::chain_index::catalogue::READY_WINDOW.num_seconds();
    for (why, refuse_reads) in [
        ("rewound", true),
        ("quarantined", true),
        ("another chain", true),
        ("stale fold", false),
        ("walked past the fold", false),
    ] {
        let mut tx = pool.begin().await.unwrap();
        fresh_pass(&mut tx).await;
        let chain = if why == "another chain" {
            crate::network::AMOY.chain_id
        } else {
            CHAIN
        };
        let age = if why == "stale fold" { window + 60 } else { 0 };
        index_owns(&mut tx, chain, 100, age).await;
        match why {
            "rewound" => {
                sqlx::query(
                    "UPDATE shop.chain_cursor SET folded_block = NULL, folded_at = NULL \
                     WHERE indexer = 'collections' AND network = 'matic'",
                )
                .execute(&mut *tx)
                .await
                .unwrap();
            }
            "quarantined" => {
                sqlx::query(
                    "UPDATE shop.chain_cursor SET quarantined_at = timezone('UTC', now()), \
                         quarantine_reason = 'a test' \
                     WHERE indexer = 'collections' AND network = 'matic'",
                )
                .execute(&mut *tx)
                .await
                .unwrap();
            }
            "walked past the fold" => {
                sqlx::query(
                    "UPDATE shop.chain_cursor SET last_block = 101 \
                     WHERE indexer = 'collections' AND network = 'matic'",
                )
                .execute(&mut *tx)
                .await
                .unwrap();
                sqlx::query(
                    "INSERT INTO shop.collection_event (network, block_number, log_index, block_time, kind, contract_address) \
                     VALUES ('matic', 101, 0, 0, 'set_approved', $1)",
                )
                .bind(random_address())
                .execute(&mut *tx)
                .await
                .unwrap();
            }
            _ => {}
        }
        assert_eq!(
            chain_state::for_decision(&mut tx, &crate::chain_state::Clock::default(), CHAIN)
                .await
                .unwrap_err()
                .status(),
            503,
            "{why}: a fresh collections pass never decides for an index-owned network"
        );
        let read =
            chain_state::for_read(&mut tx, &crate::chain_state::Clock::default(), CHAIN).await;
        assert_eq!(
            read.is_err(),
            refuse_reads,
            "{why}: what the index can still describe"
        );
        tx.rollback().await.unwrap();
    }
}

#[tokio::test]
async fn a_standard_collection_this_node_published_waits_in_the_committees_queue() {
    let Some(pool) = super::validator::own_pool().await else {
        return;
    };
    let member = super::support::address(OWNER_KEY);
    let mut queued = Vec::new();
    for urn_suffix in [false, true] {
        let mut conn = pool.acquire().await.unwrap();
        let c = builder_collection(&mut conn, false, None).await;
        let contract = super::support::on_chain(&pool, c.id, false).await;
        if urn_suffix {
            sqlx::query("UPDATE builder.collections SET urn_suffix = $2 WHERE id = $1")
                .bind(c.id)
                .bind(format!("urn:decentraland:matic:collections-v2:{contract}"))
                .execute(&pool)
                .await
                .unwrap();
        }
        sqlx::query(
            "INSERT INTO builder.collection_curations (id, collection_id, status) VALUES ($1, $2, 'pending')",
        )
        .bind(Uuid::new_v4())
        .bind(c.id)
        .execute(&pool)
        .await
        .unwrap();
        queued.push(c.id.to_string());
    }
    let fake = super::support::FakeCommittee::with(&[&member]);
    fake.publish(&pool).await;
    let committee = super::support::index_without_subgraphs().await;
    let app = super::limits::app_over(pool, |state| {
        state.market = Some(committee);
        state.limits = crate::limits::Limits::unbounded();
    })
    .await;
    for status in ["to_review", "pending"] {
        let (code, body, _) = super::limits::send(
            &app,
            &super::limits::Call {
                key: Some(OWNER_KEY),
                ..super::limits::Call::get(format!(
                    "/v1/collections?status={status}&page=1&limit=50"
                ))
            },
        )
        .await;
        assert_eq!(code, 200, "{status}: {body}");
        let listed: Value = serde_json::from_str(&body).unwrap();
        let mut ids: Vec<String> = listed["data"]["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap().to_string())
            .collect();
        ids.sort();
        let mut expected = queued.clone();
        expected.sort();
        assert_eq!(ids, expected, "{status}");
    }
}
