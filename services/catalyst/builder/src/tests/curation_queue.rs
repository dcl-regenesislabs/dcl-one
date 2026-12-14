//! The curation queue of `GET /v1/collections/curation`: the completed,
//! unapproved Polygon collections of the shop's catalogue, each with the
//! newest committee curation the collections index has settled at its
//! published fold, and the committee alone while that index does not serve
//! the catalogue.

use axum::Router;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::support::{self, CHAIN, FakeCommittee, address, call, own_pool, temp_storage};

const ADMIN_KEY: &str = "0x8888888888888888888888888888888888888888888888888888888888888888";
const COMMITTEE_KEY: &str = "0x3333333333333333333333333333333333333333333333333333333333333333";
const CURATOR: &str = "0x00000000000000000000000000000000000000aa";
const CREATOR: &str = "0x00000000000000000000000000000000000000c0";
const PATH: &str = "/v1/collections/curation";
/// A fold every curation in these tests lies at or below.
const FOLD: i64 = 1000;
/// `onchain::MAX_REVIEW_ROWS`, written out so the queue's bound is pinned
/// here and not by the constant under test.
const BOUND: i64 = 1000;

struct Node {
    pool: PgPool,
    app: Router,
}

async fn node() -> Option<Node> {
    let pool = own_pool(4).await?;
    let committee = FakeCommittee::with(&[&address(COMMITTEE_KEY)]);
    let support::Node { pool, app, .. } = support::node_over(
        pool,
        temp_storage().await,
        None,
        crate::Settings {
            admin_addresses: vec![address(ADMIN_KEY)],
            ..crate::Settings::default()
        },
        |_| {},
    )
    .await;
    committee.publish(&pool).await;
    let app = committee.published(&pool, app);
    Some(Node { pool, app })
}

/// The route's `data`, which always lists the committee.
async fn queue(node: &Node) -> Value {
    let (status, answer) = call(&node.app, Some(ADMIN_KEY), "GET", PATH, None).await;
    assert_eq!(status, 200, "{answer}");
    let data = answer["data"].clone();
    assert_eq!(
        data["committee"],
        json!([{ "address": address(COMMITTEE_KEY), "name": short(&address(COMMITTEE_KEY)) }])
    );
    data
}

fn short(address: &str) -> String {
    format!("{}\u{2026}{}", &address[..6], &address[address.len() - 4..])
}

fn contract() -> String {
    format!("0x{}", Uuid::new_v4().simple().to_string()[..20].repeat(2))
}

fn iso(secs: i64) -> String {
    crate::http::iso(&chrono::DateTime::from_timestamp(secs, 0).unwrap())
}

/// Hands the Polygon catalogue to the collections index, published at
/// [`FOLD`].
async fn index_owns(pool: &PgPool) {
    index_owns_at(pool, CHAIN, 0).await;
}

/// [`index_owns`] by an index walking `chain`, published `age_secs` ago.
async fn index_owns_at(pool: &PgPool, chain: i64, age_secs: i64) {
    crate::chain_index::catalogue::owning::own(pool, "matic", chain, FOLD, age_secs).await;
}

/// A change to the collections index's cursor on `matic`.
async fn cursor(pool: &PgPool, set: &str) {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE shop.chain_cursor SET {set} WHERE indexer = 'collections' AND network = 'matic'"
    )))
    .execute(pool)
    .await
    .unwrap();
}

/// A collection of the shop's catalogue, as the index projects it.
async fn catalogue(
    pool: &PgPool,
    contract: &str,
    network: &str,
    created_at: i64,
    completed: bool,
    approved: bool,
) {
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, \
           is_completed, is_approved, is_editable, items_count, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ($1, $2, 137, 'Hats', $3, $3, 'urn:c', $4, $5, true, 3, $6, $6, 0, timezone('UTC', now()))",
    )
    .bind(network)
    .bind(contract)
    .bind(CREATOR)
    .bind(completed)
    .bind(approved)
    .bind(created_at)
    .execute(pool)
    .await
    .unwrap();
}

/// A completed, unapproved Polygon collection: a row of the queue.
async fn under_review(pool: &PgPool, created_at: i64) -> String {
    let contract = contract();
    catalogue(pool, &contract, "matic", created_at, true, false).await;
    contract
}

/// A `SetApproved` of `contract` the walk read, with the transaction the
/// collections gate resolved for it when `curator` names one; the curation's
/// id as the index answers it.
async fn curation(
    pool: &PgPool,
    contract: &str,
    block: i64,
    log_index: i32,
    approved: bool,
    curator: Option<&str>,
) -> String {
    let id = event(pool, contract, block, log_index, approved).await;
    if let Some(curator) = curator {
        sqlx::query(
            "INSERT INTO shop.collection_event_tx \
               (network, block_number, log_index, tx_hash, tx_index, resolved, curator) \
             VALUES ('matic', $1, $2, $3, 0, true, $4)",
        )
        .bind(block)
        .bind(log_index)
        .bind(tx_hash(block, log_index))
        .bind(curator)
        .execute(pool)
        .await
        .unwrap();
    }
    id
}

/// A `SetApproved` of `contract` the walk read, without the transaction the
/// gate resolves for it.
async fn event(
    pool: &PgPool,
    contract: &str,
    block: i64,
    log_index: i32,
    approved: bool,
) -> String {
    sqlx::query(
        "INSERT INTO shop.collection_event \
           (network, block_number, log_index, block_time, kind, contract_address, flag) \
         VALUES ('matic', $1, $2, $3, 'set_approved', $4, $5)",
    )
    .bind(block)
    .bind(log_index)
    .bind(block_time(block))
    .bind(contract)
    .bind(approved)
    .execute(pool)
    .await
    .unwrap();
    format!("{contract}-{}-{log_index}", tx_hash(block, log_index))
}

/// The transaction row the gate wrote for an event, left unsettled by a
/// repair still running: unresolved while the gate is still reading it, or
/// resolved with a NULL curator before the strict rule.
async fn gate_row(pool: &PgPool, block: i64, log_index: i32, resolved: bool) {
    sqlx::query(
        "INSERT INTO shop.collection_event_tx \
           (network, block_number, log_index, tx_hash, tx_index, resolved, curator, strict) \
         VALUES ('matic', $1, $2, $3, 0, $4, NULL, false)",
    )
    .bind(block)
    .bind(log_index)
    .bind(tx_hash(block, log_index))
    .bind(resolved)
    .execute(pool)
    .await
    .unwrap();
}

fn tx_hash(block: i64, log_index: i32) -> String {
    format!("0x{:064x}", block * 100 + i64::from(log_index))
}

fn block_time(block: i64) -> i64 {
    1_700_000_000 + block
}

/// The queue carries the row the catalogue holds and the newest curation the
/// index settled for it, in the shape the curation console reads.
#[tokio::test]
async fn the_queue_names_a_collections_newest_settled_curation() {
    let Some(n) = node().await else {
        return;
    };
    let contract = under_review(&n.pool, 1_700_000_500).await;
    curation(&n.pool, &contract, 10, 0, false, Some(CURATOR)).await;
    let newest = curation(&n.pool, &contract, 20, 1, true, Some(CURATOR)).await;
    index_owns(&n.pool).await;

    let data = queue(&n).await;
    assert_eq!(
        data["collections"],
        json!([{
            "id": contract,
            "name": "Hats",
            "type": "standard",
            "is_programmatic": false,
            "status": "under_review",
            "is_approved": false,
            "has_reviews": true,
            "item_count": 3,
            "owner": CREATOR,
            "created_at": iso(1_700_000_500),
            "reviewed_at": Value::Null,
            "curation": {
                "id": newest,
                "collection_id": contract,
                "assignee": CURATOR,
                "status": "approved",
                "created_at": iso(block_time(20)),
                "updated_at": iso(block_time(20)),
            },
        }])
    );
}

/// Only the Polygon collections the catalogue holds as completed and not
/// approved are under review.
#[tokio::test]
async fn the_queue_leaves_out_approved_incomplete_and_ethereum_collections() {
    let Some(n) = node().await else {
        return;
    };
    let under_review = under_review(&n.pool, 1_700_000_500).await;
    catalogue(&n.pool, &contract(), "matic", 1_700_000_600, true, true).await;
    catalogue(&n.pool, &contract(), "matic", 1_700_000_600, false, false).await;
    catalogue(&n.pool, &contract(), "ethereum", 1_700_000_600, true, false).await;
    index_owns(&n.pool).await;

    let data = queue(&n).await;
    let listed: Vec<&str> = data["collections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect();
    assert_eq!(listed, [under_review.as_str()]);
}

/// A curation the index has walked past its published fold is not read, so
/// the row carries the newest curation the fold covers.
#[tokio::test]
async fn a_curation_past_the_published_fold_does_not_count() {
    let Some(n) = node().await else {
        return;
    };
    let contract = under_review(&n.pool, 1_700_000_500).await;
    let folded = curation(&n.pool, &contract, 10, 0, true, Some(CURATOR)).await;
    curation(&n.pool, &contract, FOLD + 1, 0, false, Some(CURATOR)).await;
    index_owns(&n.pool).await;

    let data = queue(&n).await;
    assert_eq!(data["collections"][0]["curation"]["id"], json!(folded));
    assert_eq!(
        data["collections"][0]["curation"]["status"],
        json!("approved")
    );
}

/// A collection with a curation the gate has not settled keeps its row: the
/// queue cannot name a curation it does not know.
#[tokio::test]
async fn a_collection_whose_curations_are_unknown_keeps_its_row_without_one() {
    let Some(n) = node().await else {
        return;
    };
    let contract = under_review(&n.pool, 1_700_000_500).await;
    curation(&n.pool, &contract, 10, 0, true, Some(CURATOR)).await;
    curation(&n.pool, &contract, 20, 0, true, None).await;
    index_owns(&n.pool).await;

    let data = queue(&n).await;
    assert_eq!(
        data["collections"],
        json!([{
            "id": contract,
            "name": "Hats",
            "type": "standard",
            "is_programmatic": false,
            "status": "under_review",
            "is_approved": false,
            "has_reviews": false,
            "item_count": 3,
            "owner": CREATOR,
            "created_at": iso(1_700_000_500),
            "reviewed_at": Value::Null,
            "curation": Value::Null,
        }])
    );
}

/// A collection no committee transaction has curated is listed without one.
#[tokio::test]
async fn an_uncurated_collection_is_listed_without_a_curation() {
    let Some(n) = node().await else {
        return;
    };
    let contract = under_review(&n.pool, 1_700_000_500).await;
    index_owns(&n.pool).await;

    let data = queue(&n).await;
    assert_eq!(data["collections"][0]["id"], json!(contract));
    assert_eq!(data["collections"][0]["curation"], Value::Null);
    assert_eq!(data["collections"][0]["has_reviews"], json!(false));
}

/// While the collections mirror serves the catalogue the queue has no fold
/// to read curations at: the committee is listed and the queue is `null`,
/// never an empty queue. So it is while the index that walks has published
/// no current fold.
#[tokio::test]
async fn the_mirror_serving_the_catalogue_answers_no_queue() {
    let Some(n) = node().await else {
        return;
    };
    under_review(&n.pool, 1_700_000_500).await;

    assert_eq!(queue(&n).await["collections"], Value::Null);

    index_owns(&n.pool).await;
    sqlx::query("UPDATE shop.collection_projection SET owned_at = NULL WHERE network = 'matic'")
        .execute(&n.pool)
        .await
        .unwrap();
    assert_eq!(
        queue(&n).await["collections"],
        Value::Null,
        "an index that walks and publishes lists nothing until it owns the catalogue"
    );

    index_owns(&n.pool).await;
    sqlx::query(
        "UPDATE shop.chain_cursor SET folded_block = NULL, folded_at = NULL \
         WHERE indexer = 'collections' AND network = 'matic'",
    )
    .execute(&n.pool)
    .await
    .unwrap();
    assert_eq!(
        queue(&n).await["collections"],
        Value::Null,
        "an index without a current publication lists no queue either"
    );
}

/// The collections gate settles an event only once it has proven what its
/// transaction is, and the repair of pre-upgrade history runs collection by
/// collection. A collection whose repair has not finished — a row the gate
/// is still reading, or one resolved with no curator before the strict rule
/// — reads unknown and keeps its row without a curation, never with the
/// verdict of an event the repair has not proven.
#[tokio::test]
async fn a_collection_whose_repair_is_unfinished_is_listed_without_a_curation() {
    let Some(n) = node().await else {
        return;
    };
    let unresolved = under_review(&n.pool, 1_700_000_500).await;
    curation(&n.pool, &unresolved, 10, 0, false, Some(CURATOR)).await;
    event(&n.pool, &unresolved, 20, 0, true).await;
    gate_row(&n.pool, 20, 0, false).await;

    let unchecked = under_review(&n.pool, 1_700_000_400).await;
    curation(&n.pool, &unchecked, 11, 0, false, Some(CURATOR)).await;
    event(&n.pool, &unchecked, 21, 0, true).await;
    gate_row(&n.pool, 21, 0, true).await;
    index_owns(&n.pool).await;

    let data = queue(&n).await;
    let listed: Vec<(&str, &Value)> = data["collections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["id"].as_str().unwrap(), &row["curation"]))
        .collect();
    assert_eq!(
        listed,
        [
            (unresolved.as_str(), &Value::Null),
            (unchecked.as_str(), &Value::Null)
        ],
        "an unfinished repair costs the collection its curation, and never its row"
    );
}

/// The queue says `[]` only where the index serves the catalogue and the
/// backlog is empty: "nothing to curate" is not "this node cannot tell".
#[tokio::test]
async fn a_current_publication_with_no_backlog_answers_an_empty_queue() {
    let Some(n) = node().await else {
        return;
    };
    catalogue(&n.pool, &contract(), "matic", 1_700_000_600, true, true).await;
    index_owns(&n.pool).await;

    assert_eq!(queue(&n).await["collections"], json!([]));
}

/// The queue is read for what a page shows, so a publication of any age
/// serves it: the shared readiness rule bounds a publication's age for a
/// price or a write, never for this listing.
#[tokio::test]
async fn a_publication_past_the_freshness_window_still_lists_the_queue() {
    let Some(n) = node().await else {
        return;
    };
    let contract = under_review(&n.pool, 1_700_000_500).await;
    index_owns_at(&n.pool, CHAIN, 7200).await;

    assert_eq!(queue(&n).await["collections"][0]["id"], json!(contract));
}

/// An index that cannot describe the catalogue for the builder's chain
/// lists no queue: one bound to another chain, one quarantined, and one
/// recovering from a divergence each answer the committee alone.
#[tokio::test]
async fn an_index_that_cannot_describe_the_catalogue_answers_no_queue() {
    let Some(n) = node().await else {
        return;
    };
    under_review(&n.pool, 1_700_000_500).await;

    index_owns_at(&n.pool, CHAIN + 1, 0).await;
    assert_eq!(
        queue(&n).await["collections"],
        Value::Null,
        "an index bound to another chain lists no queue"
    );

    index_owns(&n.pool).await;
    for (why, set, clear) in [
        (
            "quarantined",
            "quarantined_at = timezone('UTC', now()), quarantine_reason = 'a test'",
            "quarantined_at = NULL, quarantine_reason = NULL",
        ),
        (
            "recovering from a divergence",
            "diverged_at = timezone('UTC', now())",
            "diverged_at = NULL",
        ),
    ] {
        cursor(&n.pool, set).await;
        assert_eq!(
            queue(&n).await["collections"],
            Value::Null,
            "an index {why} lists no queue"
        );
        cursor(&n.pool, clear).await;
        assert_eq!(
            queue(&n).await["collections"].as_array().map(Vec::len),
            Some(1),
            "and lists it again once it is not {why}"
        );
    }
}

/// A failed curations read answers the committee with `collections: null`,
/// as a chain the index does not walk would: the route never turns a read
/// it could not finish into an empty queue or a 500.
#[tokio::test]
async fn a_failed_curations_read_answers_no_queue() {
    let Some(n) = node().await else {
        return;
    };
    under_review(&n.pool, 1_700_000_500).await;
    index_owns(&n.pool).await;
    sqlx::query("ALTER TABLE shop.collection_event_tx RENAME TO collection_event_tx_gone")
        .execute(&n.pool)
        .await
        .unwrap();

    assert_eq!(queue(&n).await["collections"], Value::Null);
}

/// The queue is newest first, ties broken by contract address, and stops
/// at `onchain::MAX_REVIEW_ROWS` rows: the oldest collections past it are
/// left out.
#[tokio::test]
async fn the_queue_is_newest_first_and_stops_at_its_bound() {
    let Some(n) = node().await else {
        return;
    };
    let oldest = under_review(&n.pool, 1_600_000_000).await;
    let (first, second) = {
        let (a, b) = (contract(), contract());
        if a < b { (a, b) } else { (b, a) }
    };
    for tied in [&first, &second] {
        catalogue(&n.pool, tied, "matic", 1_700_000_500, true, false).await;
    }
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, \
           is_completed, is_approved, is_editable, items_count, created_at, updated_at, reviewed_at, mirrored_at) \
         SELECT 'matic', '0x' || lpad(to_hex(n), 40, '0'), 137, 'Bulk', $1, $1, 'urn:c', true, false, true, 0, \
                1650000000 + n, 0, 0, timezone('UTC', now()) \
         FROM generate_series(1, $2) AS n",
    )
    .bind(CREATOR)
    .bind(BOUND)
    .execute(&n.pool)
    .await
    .unwrap();
    index_owns(&n.pool).await;

    let data = queue(&n).await;
    let listed: Vec<&str> = data["collections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect();
    assert_eq!(listed.len(), usize::try_from(BOUND).unwrap());
    assert_eq!(
        &listed[..2],
        [first.as_str(), second.as_str()],
        "newest first, ties by contract address"
    );
    assert!(
        !listed.contains(&oldest.as_str()),
        "the oldest collection past the bound is left out"
    );
}
