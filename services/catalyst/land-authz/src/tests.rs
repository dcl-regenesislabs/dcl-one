//! The land_authz contracts on a scratch database per test (created on the
//! `CATALYST_TEST_DATABASE_URL` cluster with the real schema, dropped at the
//! end; skipped without the variable): the fold semantics, the rights
//! reading, the readiness rule, and the indexer against a fake JSON-RPC
//! chain (the 10,000-log refusal with a range hint, the request budget, a
//! kill between passes, the head-lag publish rule, the freshness window,
//! the stop block and the replay), then the routes and `can_deploy` over
//! the result. One live probe against a real endpoint runs only with
//! `LAND_AUTHZ_LIVE_RPC_URL`.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "test fixtures use small literal values"
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use chrono::Utc;
use parking_lot::Mutex;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tower::ServiceExt;

use super::events::*;
use super::indexer::{
    self, ReplayStart, begin_replay, cursor, fold, insert_events, mark_folded, set_cursor,
};
use super::routes::SOURCE_HEADER;
use super::*;
use crate::chain_index::rpc::{HEADER_BATCH, Rpc, hex_to_i64};
use crate::jobs::{JobContext, Jobs};

const LAND: &str = LAND_REGISTRY_MAINNET;
const ESTATE: &str = ESTATE_REGISTRY_MAINNET;
const ZERO_ADDR: &str = "0x0000000000000000000000000000000000000000";
const ALICE: &str = "0xaaaa000000000000000000000000000000000001";
const BOB: &str = "0xbbbb000000000000000000000000000000000002";
const CARL: &str = "0xcccc000000000000000000000000000000000003";
const DANA: &str = "0xdddd000000000000000000000000000000000004";
const OWNER: &str = "0x1111000000000000000000000000000000000003";
/// LAND (37, 55) and (1, 1), (2, 2), (3, 3), (4, 4) as the registry packs them.
const TOKEN_37_55: &str = "12590447576074723148144860474975423823927";
const START: u64 = LAND_START_BLOCK_MAINNET;

/// The decimal token id of LAND (x, y): the two 128-bit two's-complement
/// halves as the registry packs them, converted from the hex form (they
/// exceed u128).
fn land_token(x: i32, y: i32) -> String {
    let hex = format!("{:032x}{:032x}", x as i128 as u128, y as i128 as u128);
    let mut digits: Vec<u8> = vec![0];
    for c in hex.chars() {
        let mut carry = c.to_digit(16).unwrap();
        for d in digits.iter_mut() {
            let v = (*d as u32) * 16 + carry;
            *d = (v % 10) as u8;
            carry = v / 10;
        }
        while carry > 0 {
            digits.push((carry % 10) as u8);
            carry /= 10;
        }
    }
    while digits.len() > 1 && *digits.last().unwrap() == 0 {
        digits.pop();
    }
    digits.iter().rev().map(|d| (b'0' + d) as char).collect()
}

struct ScratchDb {
    name: String,
    pub pool: PgPool,
    admin: PgPool,
}

impl ScratchDb {
    /// `None` (skip) without `CATALYST_TEST_DATABASE_URL`.
    async fn create() -> Option<Self> {
        let Ok(base) = std::env::var("CATALYST_TEST_DATABASE_URL") else {
            eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
            return None;
        };
        let opts: PgConnectOptions = base
            .parse()
            .expect("CATALYST_TEST_DATABASE_URL must be a postgres DSN");
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(opts.clone().database("postgres"))
            .await
            .unwrap();
        let name = format!(
            "catalyst_test_laz_{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        );
        crate::db::scratch::create_database_with_schema(&admin, &name).await;
        let mut url = url::Url::parse(&base).unwrap();
        url.set_path(&format!("/{name}"));
        let pool = crate::db::connect_pool(
            url.as_str(),
            &crate::db::PoolSettings {
                max_connections: 4,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        Some(Self { name, pool, admin })
    }

    async fn drop(self) {
        self.pool.close().await;
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE \"{}\" WITH (FORCE)",
            self.name
        )))
        .execute(&self.admin)
        .await;
    }
}

fn state_over(pool: PgPool, settings: Settings) -> SharedState {
    Arc::new(LandAuthzState::new(
        pool,
        crate::http::Outbound::for_tests(),
        settings,
    ))
}

#[tokio::test]
async fn estate_membership_uses_only_the_configured_fresh_publication_on_the_callers_connection() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    seed_rights(&db.pool).await;
    let state = state_over(db.pool.clone(), Settings::for_tests());
    let mut conn = db.pool.acquire().await.unwrap();
    assert!(state.estate_at(&mut conn, 2, 2).await.unwrap().is_none());
    sqlx::query("INSERT INTO land_authz.index_cursor (network,land_registry,estate_registry,last_block,folded_block,folded_at,full_replay_started) VALUES ($1,$2,$3,1,1,timezone('UTC',now()),true)")
        .bind(NETWORK_MAINNET).bind(LAND).bind(ESTATE).execute(&mut *conn).await.unwrap();
    assert_eq!(
        state
            .estate_at(&mut conn, 2, 2)
            .await
            .unwrap()
            .unwrap()
            .estate_id
            .as_deref(),
        Some("500")
    );
    assert!(
        state
            .estate_at(&mut conn, 1, 1)
            .await
            .unwrap()
            .unwrap()
            .estate_id
            .is_none()
    );
    sqlx::query("DELETE FROM land_authz.estate_land WHERE land_token_id=$1::numeric")
        .bind(land_token(2, 2))
        .execute(&mut *conn)
        .await
        .unwrap();
    assert!(
        state
            .estate_at(&mut conn, 2, 2)
            .await
            .unwrap()
            .unwrap()
            .estate_id
            .is_none()
    );
    for assignment in [
        "folded_at=timezone('UTC',now())-interval '31 minutes'",
        "last_block=2",
        "full_replay_started=false",
        "land_registry='other'",
    ] {
        sqlx::query("UPDATE land_authz.index_cursor SET folded_at=timezone('UTC',now()),last_block=1,full_replay_started=true,land_registry=$1").bind(LAND).execute(&mut *conn).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE land_authz.index_cursor SET {assignment}"
        )))
        .execute(&mut *conn)
        .await
        .unwrap();
        assert!(
            state.estate_at(&mut conn, 2, 2).await.unwrap().is_none(),
            "{assignment}"
        );
    }
    drop(conn);
    db.drop().await;
}

/// `data` as the ABI encodes the one `string` of a data log.
fn abi_string(document: &str) -> String {
    let bytes = document.as_bytes();
    let mut padded = bytes.to_vec();
    padded.resize(bytes.len().div_ceil(32) * 32, 0);
    let body: String = padded.iter().map(|b| format!("{b:02x}")).collect();
    format!("0x{:064x}{:064x}{body}", 32, bytes.len())
}

fn create_estate(block: u64, index: u32, owner: &str, estate: &str, document: &str) -> Log {
    Log {
        block,
        index,
        address: ESTATE,
        topics: vec![
            TOPIC_CREATE_ESTATE.into(),
            topic_addr(owner),
            topic_uint(estate),
        ],
        data: abi_string(document),
    }
}

fn data_update(block: u64, index: u32, address: &'static str, asset: &str, document: &str) -> Log {
    Log {
        block,
        index,
        address,
        topics: vec![
            TOPIC_UPDATE.into(),
            topic_token(asset),
            topic_addr(ALICE),
            topic_addr(ALICE),
        ],
        data: abi_string(document),
    }
}

async fn estate_data_rows(pool: &PgPool) -> Vec<(String, Option<String>)> {
    sqlx::query_as(
        "SELECT estate_id::text, name FROM land_authz.estate_data_event ORDER BY block_number, log_index",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// A rights reset between a pass's fold and its publication is not
/// published over. The pass read `rewrites` with its fold's lower bound and
/// the reset raised it, so the publication refuses and the cursor stays
/// unpublished; the next pass folds every right from the log and publishes.
#[tokio::test]
async fn a_rights_reset_between_fold_and_publication_waits_for_the_rebuild() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let s = START;
    let chain = FakeChain::new(
        s + 50,
        vec![
            transfer(s + 10, 0, LAND, ZERO_ADDR, ALICE, TOKEN_37_55),
            transfer(s + 11, 0, ESTATE, ZERO_ADDR, ALICE, "500"),
        ],
        1_000,
        1_000_000,
    );
    let url = serve(chain.clone()).await;
    let state = state_over(
        db.pool.clone(),
        Settings {
            rpc_url: Some(url),
            index_enabled: true,
            ..Settings::for_tests()
        },
    );
    let (_jobs, ctx) = job_ctx().await;
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published, "{out:?}");
    let rights = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM land_authz.token_right WHERE owner IS NOT NULL",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap()
    };
    assert_eq!(rights().await, 2);

    // The next pass: its first eth_blockNumber is answered, the one after
    // its fold is held while the rights are reset offline.
    *chain.block_number_hold.lock() = Some(1);
    let (out, ()) = tokio::join!(indexer::run_pass(&state, &ctx), async {
        chain.block_number_held.notified().await;
        sqlx::raw_sql(
            "BEGIN; SET LOCAL land_authz.offline_reset = on; TRUNCATE land_authz.token_right; COMMIT;",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        chain.block_number_release.notify_one();
    });
    let out = out.unwrap();
    assert!(out.folded.is_some(), "{out:?}");
    assert!(!out.published, "a fold chosen before the reset: {out:?}");
    let folded: Option<i64> =
        sqlx::query_scalar("SELECT folded_block FROM land_authz.index_cursor")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(folded, None, "the cursor stays unpublished");
    assert_eq!(rights().await, 0);

    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published, "{out:?}");
    assert_eq!(rights().await, 2, "the rebuild restored every right");
    db.drop().await;
}

/// The indexer keeps the Estate registry's version-0 data documents (and
/// not the LAND registry's, which share the `Update` topic, nor one that
/// does not parse); a minted estate holding no LAND answers its latest
/// document's name and description, or empty strings without one.
#[tokio::test]
async fn a_dissolved_estate_answers_its_latest_data_document() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let s = START;
    let chain = FakeChain::new(
        s + 50,
        vec![
            transfer(s + 10, 0, ESTATE, ZERO_ADDR, ALICE, "501"),
            create_estate(s + 10, 1, ALICE, "501", "0,\"First\",\"first words\""),
            transfer(s + 11, 0, ESTATE, ZERO_ADDR, ALICE, "502"),
            transfer(s + 12, 0, ESTATE, ZERO_ADDR, ALICE, "500"),
            add_land(s + 12, 1, "500", TOKEN_37_55),
            data_update(
                s + 20,
                0,
                ESTATE,
                "501",
                "0,\"Dissolved\",\"Once an estate\"",
            ),
            data_update(s + 21, 0, ESTATE, "501", "not a document"),
            data_update(s + 22, 0, LAND, TOKEN_37_55, "0,\"A parcel\",\"\""),
            data_update(s + 23, 0, ESTATE, "500", "0,\"Kept\","),
        ],
        1_000,
        1_000_000,
    );
    let url = serve(chain.clone()).await;
    let state = state_over(
        db.pool.clone(),
        Settings {
            rpc_url: Some(url),
            index_enabled: true,
            ..Settings::for_tests()
        },
    );
    assert_eq!(
        state.dissolved_estate("501").await,
        DissolvedEstate::Unknown,
        "unready"
    );
    let (_jobs, ctx) = job_ctx().await;
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published, "{out:?}");
    assert_eq!(
        estate_data_rows(&db.pool).await,
        vec![
            ("501".into(), Some("First".into())),
            ("501".into(), Some("Dissolved".into())),
            ("500".into(), Some("Kept".into())),
        ],
        "the estates' version-0 documents only"
    );
    assert_eq!(
        state.dissolved_estate("501").await,
        DissolvedEstate::Dissolved(EstateData {
            name: "Dissolved".into(),
            description: "Once an estate".into(),
        })
    );
    assert_eq!(
        state.dissolved_estate("502").await,
        DissolvedEstate::Dissolved(EstateData::default()),
        "no document: empty strings"
    );
    assert_eq!(
        state.dissolved_estate("500").await,
        DissolvedEstate::NotDissolved,
        "holds LAND"
    );
    assert_eq!(
        state.dissolved_estate("999").await,
        DissolvedEstate::NotDissolved,
        "never minted"
    );

    // A reorg past the documents drops them with the log.
    reorg_from(&chain, s + 20, vec![]);
    chain.head.store(s + 55, Ordering::SeqCst);
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.reorg_rewound_to.is_some(), "{out:?}");
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published, "{out:?}");
    assert_eq!(
        estate_data_rows(&db.pool).await,
        vec![("501".into(), Some("First".into()))]
    );
    assert_eq!(
        state.dissolved_estate("501").await,
        DissolvedEstate::Dissolved(EstateData {
            name: "First".into(),
            description: "first words".into(),
        })
    );
    db.drop().await;
}

/// A registry switch keeps the old registry's documents and never reads
/// them: an estate id the configured registry minted without a document
/// answers empty strings, not the name the old registry's estate of that id
/// carried.
#[tokio::test]
async fn a_registry_switch_leaves_the_old_registrys_documents_unread() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    const OLD_ESTATE: &str = "0x00000000000000000000000000000000000000bb";
    let s = START;
    let chain = FakeChain::new(
        s + 50,
        vec![
            transfer(s + 10, 0, ESTATE, ZERO_ADDR, ALICE, "501"),
            transfer(s + 11, 0, ESTATE, ZERO_ADDR, ALICE, "502"),
            create_estate(s + 11, 1, ALICE, "502", "0,\"New\",\"new words\""),
        ],
        1_000,
        1_000_000,
    );
    let configured = Settings {
        rpc_url: Some(serve(chain).await),
        index_enabled: true,
        replay_from_block: Some(START),
        ..Settings::for_tests()
    };
    // A published index of other registries, whose estates 501 and 502 are
    // dissolved and named.
    let old = Settings {
        land_registry: "0x00000000000000000000000000000000000000aa".into(),
        estate_registry: OLD_ESTATE.into(),
        replay_from_block: None,
        ..configured.clone()
    };
    let old_last = (s + 40) as i64;
    indexer::ensure_cursor(pool, &old).await.unwrap();
    sqlx::query(
        "UPDATE land_authz.index_cursor SET last_block = $2, folded_block = $2, \
         folded_at = timezone('UTC', now()), history_timestamps_ready = true, \
         full_replay_started = true WHERE network = $1",
    )
    .bind(NETWORK_MAINNET)
    .bind(old_last)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO land_authz.token_right (token_address, token_id, updated_block, updated_log) \
         VALUES ($1, 501, $2, 0), ($1, 502, $2, 1)",
    )
    .bind(OLD_ESTATE)
    .bind(old_last - 2)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO land_authz.estate_data_event \
             (block_number, log_index, token_address, estate_id, name, description) \
         VALUES ($2, 0, $1, 501, 'Old 501', 'old words'), ($2, 1, $1, 502, 'Old 502', 'old words')",
    )
    .bind(OLD_ESTATE)
    .bind(old_last - 1)
    .execute(pool)
    .await
    .unwrap();
    let old_state = state_over(pool.clone(), old);
    assert_eq!(
        old_state.dissolved_estate("501").await,
        DissolvedEstate::Dissolved(EstateData {
            name: "Old 501".into(),
            description: "old words".into(),
        }),
        "the old registries' reader answers its own document"
    );

    let state = state_over(pool.clone(), configured);
    assert_eq!(
        state.dissolved_estate("501").await,
        DissolvedEstate::Unknown,
        "not its cursor"
    );
    let (_jobs, ctx) = job_ctx().await;
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published, "{out:?}");
    let kept: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT token_address, estate_id::text, name FROM land_authz.estate_data_event \
         ORDER BY block_number, log_index",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        kept,
        vec![
            (ESTATE.into(), "502".into(), Some("New".into())),
            (OLD_ESTATE.into(), "501".into(), Some("Old 501".into())),
            (OLD_ESTATE.into(), "502".into(), Some("Old 502".into())),
        ],
        "the old registry's rows stay"
    );
    assert_eq!(
        state.dissolved_estate("501").await,
        DissolvedEstate::Dissolved(EstateData::default()),
        "the old registry's later document names no estate of this one"
    );
    assert_eq!(
        state.dissolved_estate("502").await,
        DissolvedEstate::Dissolved(EstateData {
            name: "New".into(),
            description: "new words".into(),
        }),
        "its own document, though the old registry's is later"
    );
    assert_eq!(
        old_state.dissolved_estate("501").await,
        DissolvedEstate::Unknown
    );
    db.drop().await;
}

async fn job_ctx() -> (Jobs, JobContext) {
    let jobs = Jobs::new();
    let (tx, rx) = tokio::sync::oneshot::channel();
    jobs.spawn("probe", move |ctx| async move {
        let _ = tx.send(ctx.clone());
        ctx.cancel.cancelled().await;
        Ok(())
    });
    let ctx = rx.await.unwrap();
    (jobs, ctx)
}

fn ev(
    block: i64,
    index: i32,
    kind: &'static str,
    token: Option<&str>,
    account: Option<&str>,
    operator: Option<&str>,
    approved: Option<bool>,
) -> AuthzEvent {
    AuthzEvent {
        block_number: block,
        log_index: index,
        block_time: block * 12,
        token_address: LAND.to_string(),
        kind,
        token_id: token.map(|t| t.to_string()),
        estate_id: None,
        account: account.map(|a| a.to_string()),
        operator: operator.map(|o| o.to_string()),
        approved,
        // As the indexer writes a transfer: its sender and transaction.
        from_address: (kind == KIND_TRANSFER).then(|| ZERO_ADDR.to_string()),
        tx_hash: (kind == KIND_TRANSFER).then(|| tx_hash(block as u64, index as u32)),
    }
}

fn estate_ev(block: i64, index: i32, kind: &'static str, estate: &str, land: &str) -> AuthzEvent {
    AuthzEvent {
        token_address: ESTATE.to_string(),
        estate_id: Some(estate.to_string()),
        ..ev(block, index, kind, Some(land), None, None, None)
    }
}

async fn insert(pool: &PgPool, events: &[AuthzEvent]) -> usize {
    let mut conn = pool.acquire().await.unwrap();
    insert_events(&mut conn, events).await.unwrap()
}

/// The rebuild fold, under the cursor of the configured registries that a
/// pass always holds before it folds (created here when the test has none).
async fn fold_all(pool: &PgPool) -> indexer::FoldCounts {
    let settings = Settings::for_tests();
    indexer::ensure_cursor(pool, &settings).await.unwrap();
    fold(pool, &settings, None).await.unwrap()
}

async fn token_leg(pool: &PgPool, token: &str, column: &str) -> Option<String> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT {column} FROM land_authz.token_right WHERE token_id = $1::numeric"
    )))
    .bind(token)
    .fetch_optional(pool)
    .await
    .unwrap()
    .flatten()
}

async fn account_leg(pool: &PgPool, account: &str, kind: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT operator FROM land_authz.account_right WHERE account = $1 AND kind = $2 AND is_approved ORDER BY operator",
    )
    .bind(account)
    .bind(kind)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn estate_of(pool: &PgPool, land: &str) -> Option<String> {
    sqlx::query_scalar("SELECT estate_token_id::text FROM land_authz.estate_land WHERE land_token_id = $1::numeric")
        .bind(land)
        .fetch_optional(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_granted_then_revoked_update_operator_ends_revoked() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    insert(
        &db.pool,
        &[
            ev(
                10,
                0,
                KIND_UPDATE_OPERATOR,
                Some("1"),
                None,
                Some(ALICE),
                None,
            ),
            ev(
                20,
                0,
                KIND_UPDATE_OPERATOR,
                Some("1"),
                None,
                Some(ZERO_ADDR),
                None,
            ),
        ],
    )
    .await;
    fold_all(&db.pool).await;
    assert_eq!(
        token_leg(&db.pool, "1", "update_operator").await.as_deref(),
        Some(ZERO_ADDR),
        "a cleared leg keeps the zero address, as the land-manager subgraph \
         stores it (captures/lambdas-land/LL-18-*.json)"
    );
    db.drop().await;
}

/// The land-manager subgraph stores `null` for a leg never set and the zero
/// address for one cleared on chain; lamb2 passes both through
/// (`captures/lambdas-land/LL-18-*.json`). A transfer still clears to NULL.
/// The deploy check reads a cleared leg as no leg: the zero address is
/// never granted, and a parcel's cleared update operator falls back to its
/// estate's, as before.
#[tokio::test]
async fn a_cleared_leg_answers_the_zero_address_and_never_grants() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    insert(
        &db.pool,
        &[
            ev(
                10,
                0,
                KIND_APPROVAL,
                Some("6"),
                Some(OWNER),
                Some(BOB),
                None,
            ),
            ev(
                11,
                0,
                KIND_APPROVAL,
                Some("6"),
                Some(OWNER),
                Some(ZERO_ADDR),
                None,
            ),
            ev(
                12,
                0,
                KIND_APPROVAL,
                Some("7"),
                Some(OWNER),
                Some(ZERO_ADDR),
                None,
            ),
            ev(
                12,
                1,
                KIND_UPDATE_OPERATOR,
                Some("7"),
                None,
                Some(ZERO_ADDR),
                None,
            ),
            ev(13, 0, KIND_TRANSFER, Some("7"), Some(BOB), None, None),
        ],
    )
    .await;
    fold_all(&db.pool).await;
    assert_eq!(
        token_leg(&db.pool, "6", "operator").await.as_deref(),
        Some(ZERO_ADDR)
    );
    assert_eq!(
        token_leg(&db.pool, "6", "update_operator").await,
        None,
        "never set"
    );
    assert_eq!(
        token_leg(&db.pool, "7", "operator").await,
        None,
        "transferred"
    );
    assert_eq!(token_leg(&db.pool, "7", "update_operator").await, None);

    seed_rights(&db.pool).await;
    sqlx::query("UPDATE land_authz.token_right SET update_operator = $2 WHERE token_address = $1 AND x = 2 AND y = 2")
        .bind(LAND)
        .bind(ZERO_ADDR)
        .execute(&db.pool)
        .await
        .unwrap();
    let store = Store::new(db.pool.clone(), LAND, ESTATE);
    let rights = store.rights(2, 2).await.unwrap().unwrap();
    assert_eq!(
        rights.subject.update_operator.as_deref(),
        Some(ZERO_ADDR),
        "lamb2's `parcel.updateOperator ?? estate.updateOperator` keeps the parcel's zero"
    );
    assert!(!rights.flags_for(CARL).update_operator);
    assert!(
        rights.flags_for(ZERO_ADDR).update_operator,
        "lamb2's comparison"
    );
    assert_eq!(
        rights.deploy_flags_for(CARL).granting_leg(),
        Some(LandRightLeg::Operator),
        "the estate's operator"
    );
    assert!(
        rights.deploy_flags_for(CARL).update_operator,
        "the estate's update operator still reaches the parcel"
    );
    assert!(!rights.deploy_flags_for(ZERO_ADDR).grants_deploy());
    let updatable = store.parcels_updatable_by(CARL).await.unwrap();
    assert_eq!(
        updatable.iter().map(|p| (p.x, p.y)).collect::<Vec<_>>(),
        vec![(2, 2)]
    );
    db.drop().await;
}

/// `schemas/migrations/0027_land_authz_cleared_legs.sql` rewrites the legs
/// the old fold stored as NULL for a grant to the zero address, once, and
/// leaves a leg a later transfer cleared.
#[tokio::test]
async fn the_cleared_legs_step_backfills_the_zero_address() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    insert(
        &db.pool,
        &[
            ev(
                10,
                0,
                KIND_UPDATE_OPERATOR,
                Some("1"),
                None,
                Some(ALICE),
                None,
            ),
            ev(
                11,
                0,
                KIND_UPDATE_OPERATOR,
                Some("1"),
                None,
                Some(ZERO_ADDR),
                None,
            ),
            ev(
                11,
                1,
                KIND_APPROVAL,
                Some("1"),
                Some(OWNER),
                Some(ZERO_ADDR),
                None,
            ),
            ev(
                12,
                0,
                KIND_UPDATE_OPERATOR,
                Some("2"),
                None,
                Some(ZERO_ADDR),
                None,
            ),
            ev(13, 0, KIND_TRANSFER, Some("2"), Some(BOB), None, None),
            ev(
                14,
                0,
                KIND_UPDATE_OPERATOR,
                Some("3"),
                None,
                Some(CARL),
                None,
            ),
        ],
    )
    .await;
    fold_all(&db.pool).await;
    sqlx::query("UPDATE land_authz.token_right SET operator = NULL, update_operator = NULL WHERE token_id IN (1, 2)")
        .execute(&db.pool)
        .await
        .unwrap();
    let step = include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/schemas/migrations/0027_land_authz_cleared_legs.sql"
    ));
    for _ in 0..2 {
        sqlx::raw_sql(step).execute(&db.pool).await.unwrap();
    }
    assert_eq!(
        token_leg(&db.pool, "1", "update_operator").await.as_deref(),
        Some(ZERO_ADDR)
    );
    assert_eq!(
        token_leg(&db.pool, "1", "operator").await.as_deref(),
        Some(ZERO_ADDR)
    );
    assert_eq!(token_leg(&db.pool, "2", "update_operator").await, None);
    assert_eq!(
        token_leg(&db.pool, "3", "update_operator").await.as_deref(),
        Some(CARL)
    );
    db.drop().await;
}

#[tokio::test]
async fn the_later_grant_wins_regardless_of_insertion_order_and_log_index_breaks_ties() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    insert(
        &db.pool,
        &[
            ev(
                99,
                0,
                KIND_UPDATE_OPERATOR,
                Some("7"),
                None,
                Some(BOB),
                None,
            ),
            ev(
                5,
                0,
                KIND_UPDATE_OPERATOR,
                Some("7"),
                None,
                Some(ALICE),
                None,
            ),
            ev(
                42,
                3,
                KIND_UPDATE_OPERATOR,
                Some("9"),
                None,
                Some(BOB),
                None,
            ),
            ev(
                42,
                1,
                KIND_UPDATE_OPERATOR,
                Some("9"),
                None,
                Some(ALICE),
                None,
            ),
        ],
    )
    .await;
    fold_all(&db.pool).await;
    assert_eq!(
        token_leg(&db.pool, "7", "update_operator").await.as_deref(),
        Some(BOB)
    );
    assert_eq!(
        token_leg(&db.pool, "9", "update_operator").await.as_deref(),
        Some(BOB)
    );
    db.drop().await;
}

#[tokio::test]
async fn a_transfer_clears_both_per_token_legs_and_settles_the_owner() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    insert(
        &db.pool,
        &[
            ev(9, 0, KIND_TRANSFER, Some("3"), Some(OWNER), None, None),
            ev(
                10,
                0,
                KIND_UPDATE_OPERATOR,
                Some("3"),
                None,
                Some(ALICE),
                None,
            ),
            ev(
                10,
                1,
                KIND_APPROVAL,
                Some("3"),
                Some(OWNER),
                Some(BOB),
                None,
            ),
            ev(30, 0, KIND_TRANSFER, Some("3"), Some(BOB), None, None),
            ev(30, 0, KIND_TRANSFER, Some("3"), Some(CARL), None, None),
        ],
    )
    .await;
    fold_all(&db.pool).await;
    assert_eq!(token_leg(&db.pool, "3", "update_operator").await, None);
    assert_eq!(token_leg(&db.pool, "3", "operator").await, None);
    assert_eq!(
        token_leg(&db.pool, "3", "owner").await.as_deref(),
        Some(BOB),
        "the duplicate (30, 0) row was dropped"
    );
    let (block, log): (i64, i32) = sqlx::query_as(
        "SELECT updated_block, updated_log FROM land_authz.token_right WHERE token_id = 3",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        (block, log),
        (30, 0),
        "the row names the event that last wrote it"
    );
    db.drop().await;
}

#[tokio::test]
async fn a_grant_after_a_transfer_survives_it_and_a_burn_clears_the_owner() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    insert(
        &db.pool,
        &[
            ev(30, 0, KIND_TRANSFER, Some("4"), Some(BOB), None, None),
            ev(
                31,
                0,
                KIND_UPDATE_OPERATOR,
                Some("4"),
                None,
                Some(ALICE),
                None,
            ),
            ev(32, 0, KIND_TRANSFER, Some("8"), Some(ZERO_ADDR), None, None),
        ],
    )
    .await;
    fold_all(&db.pool).await;
    assert_eq!(
        token_leg(&db.pool, "4", "update_operator").await.as_deref(),
        Some(ALICE)
    );
    assert_eq!(
        token_leg(&db.pool, "4", "owner").await.as_deref(),
        Some(BOB)
    );
    assert_eq!(token_leg(&db.pool, "8", "owner").await, None);
    db.drop().await;
}

#[tokio::test]
async fn account_wide_legs_are_revocable_and_do_not_bleed_into_each_other_or_out_of_token_grants() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    insert(
        &db.pool,
        &[
            ev(
                10,
                0,
                KIND_APPROVED_FOR_ALL,
                None,
                Some(OWNER),
                Some(ALICE),
                Some(true),
            ),
            ev(
                11,
                0,
                KIND_APPROVED_FOR_ALL,
                None,
                Some(OWNER),
                Some(BOB),
                Some(true),
            ),
            ev(
                12,
                0,
                KIND_APPROVED_FOR_ALL,
                None,
                Some(OWNER),
                Some(ALICE),
                Some(false),
            ),
            ev(
                13,
                0,
                KIND_UPDATE_MANAGER,
                None,
                Some(OWNER),
                Some(ALICE),
                Some(true),
            ),
            ev(
                14,
                0,
                KIND_UPDATE_MANAGER,
                None,
                Some(OWNER),
                Some(ALICE),
                Some(false),
            ),
            ev(
                15,
                0,
                KIND_UPDATE_OPERATOR,
                Some("5"),
                None,
                Some(ALICE),
                None,
            ),
        ],
    )
    .await;
    fold_all(&db.pool).await;
    assert_eq!(
        account_leg(&db.pool, OWNER, KIND_APPROVED_FOR_ALL).await,
        vec![BOB.to_string()]
    );
    assert!(
        account_leg(&db.pool, OWNER, KIND_UPDATE_MANAGER)
            .await
            .is_empty()
    );
    assert!(
        account_leg(&db.pool, ALICE, KIND_UPDATE_MANAGER)
            .await
            .is_empty()
    );
    assert!(
        account_leg(&db.pool, ALICE, KIND_APPROVED_FOR_ALL)
            .await
            .is_empty()
    );
    db.drop().await;
}

/// The explicit ANALYZEs of `land_authz.authz_event`. Autoanalyze counts
/// apart (`autoanalyze_count`), so only a fold moves this one.
async fn authz_event_analyzes(pool: &PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT analyze_count FROM pg_stat_user_tables WHERE relid = 'land_authz.authz_event'::regclass",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A rebuild analyzes the log; an incremental fold leaves the statistics to
/// autovacuum and still arrives at the rebuild's rows.
#[tokio::test]
async fn folding_twice_is_idempotent_and_the_incremental_fold_matches_the_rebuild() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let settings = Settings::for_tests();
    indexer::ensure_cursor(&db.pool, &settings).await.unwrap();
    let analyzed = authz_event_analyzes(&db.pool).await;
    insert(
        &db.pool,
        &[
            ev(
                10,
                0,
                KIND_UPDATE_OPERATOR,
                Some("6"),
                None,
                Some(ALICE),
                None,
            ),
            ev(
                11,
                0,
                KIND_APPROVED_FOR_ALL,
                None,
                Some(OWNER),
                Some(BOB),
                Some(true),
            ),
            estate_ev(12, 0, KIND_ADD_LAND, "500", "6"),
        ],
    )
    .await;
    let first = fold(&db.pool, &settings, None).await.unwrap();
    assert_eq!(
        first,
        indexer::FoldCounts {
            tokens: 1,
            accounts: 1,
            estate_lands: 1
        }
    );
    fold(&db.pool, &settings, None).await.unwrap();
    assert_eq!(
        authz_event_analyzes(&db.pool).await,
        analyzed + 2,
        "each rebuild analyzes the log"
    );
    let tokens: i64 = sqlx::query_scalar("SELECT count(*) FROM land_authz.token_right")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(tokens, 1);
    assert_eq!(
        token_leg(&db.pool, "6", "update_operator").await.as_deref(),
        Some(ALICE)
    );

    // New events past block 12: the incremental fold touches only their keys ...
    insert(
        &db.pool,
        &[
            ev(
                20,
                0,
                KIND_UPDATE_OPERATOR,
                Some("6"),
                None,
                Some(CARL),
                None,
            ),
            ev(21, 0, KIND_TRANSFER, Some("7"), Some(DANA), None, None),
            estate_ev(22, 0, KIND_REMOVE_LAND, "500", "6"),
        ],
    )
    .await;
    let incremental = fold(&db.pool, &settings, Some(12)).await.unwrap();
    assert_eq!(
        incremental,
        indexer::FoldCounts {
            tokens: 2,
            accounts: 0,
            estate_lands: 0
        }
    );
    assert_eq!(
        authz_event_analyzes(&db.pool).await,
        analyzed + 2,
        "an incremental fold does not analyze the log"
    );
    assert_eq!(
        token_leg(&db.pool, "6", "update_operator").await.as_deref(),
        Some(CARL)
    );
    assert_eq!(
        token_leg(&db.pool, "7", "owner").await.as_deref(),
        Some(DANA)
    );
    assert_eq!(
        estate_of(&db.pool, "6").await,
        None,
        "the RemoveLand deleted the membership"
    );
    // ... and arrives at the rows the rebuild produces.
    type TokenRow = (
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        i64,
        i32,
    );
    let snapshot = |pool: PgPool| async move {
        let tokens: Vec<TokenRow> = sqlx::query_as(
            "SELECT token_id::text, owner, operator, update_operator, updated_block, updated_log FROM land_authz.token_right ORDER BY token_address, token_id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let accounts: Vec<(String, String, bool)> = sqlx::query_as(
            "SELECT account, operator, is_approved FROM land_authz.account_right ORDER BY 1, 2",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let estates: Vec<(String, String)> =
            sqlx::query_as("SELECT land_token_id::text, estate_token_id::text FROM land_authz.estate_land ORDER BY 1").fetch_all(&pool).await.unwrap();
        (tokens, accounts, estates)
    };
    let after_incremental = snapshot(db.pool.clone()).await;
    // Online, the folded rights cannot be truncated: a reader's older
    // snapshot would lose them under a published cursor.
    let refused = sqlx::query("TRUNCATE land_authz.token_right")
        .execute(&db.pool)
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("offline reset"), "{refused}");
    let published: (i64, Option<i64>) =
        sqlx::query_as("SELECT rewrites, folded_block FROM land_authz.index_cursor")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    // Offline, the reset unpublishes the cursor and raises its rewrites; the
    // rebuild fold restores the same rights.
    sqlx::raw_sql(
        "BEGIN; SET LOCAL land_authz.offline_reset = on; \
         TRUNCATE land_authz.token_right, land_authz.account_right, land_authz.estate_land; COMMIT;",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let reset: (i64, Option<i64>) =
        sqlx::query_as("SELECT rewrites, folded_block FROM land_authz.index_cursor")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert!(reset.0 > published.0, "a reset raises rewrites");
    assert_eq!(reset.1, None, "a reset unpublishes the cursor");
    fold(&db.pool, &settings, None).await.unwrap();
    assert_eq!(snapshot(db.pool.clone()).await, after_incremental);
    assert_eq!(
        authz_event_analyzes(&db.pool).await,
        analyzed + 3,
        "the rebuild after the reset analyzes the log"
    );
    db.drop().await;
}

/// Every fold statement is planned for its own `since`, however often one
/// connection runs it. A statement prepared there would otherwise switch to
/// a generic plan after five runs, and the membership check's generic plan
/// scans the whole log on a pass with no estate event.
#[tokio::test]
async fn repeated_incremental_folds_on_one_connection_keep_custom_plans() {
    use sqlx::Connection;
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let settings = Settings::for_tests();
    indexer::ensure_cursor(&db.pool, &settings).await.unwrap();
    insert(
        &db.pool,
        &[
            ev(10, 0, KIND_TRANSFER, Some("6"), Some(ALICE), None, None),
            estate_ev(11, 0, KIND_ADD_LAND, "500", "6"),
        ],
    )
    .await;
    fold(&db.pool, &settings, None).await.unwrap();
    let mut conn = db.pool.acquire().await.unwrap();
    for _ in 0..7 {
        let mut tx = conn.begin().await.unwrap();
        indexer::fold_in_tx(&mut tx, &settings, Some(11))
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    // A statement without parameters has only its generic plan: this one,
    // and the rebuild's ANALYZE if it ran on this connection.
    let plans: Vec<(String, i64, i64)> = sqlx::query_as(
        "SELECT statement, generic_plans, custom_plans FROM pg_prepared_statements \
         WHERE statement LIKE '%land_authz.authz_event%' AND cardinality(parameter_types) > 0",
    )
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    let generic: Vec<_> = plans
        .iter()
        .filter(|(_, generic, _)| *generic > 0)
        .collect();
    assert!(generic.is_empty(), "generic plans: {generic:?}");
    let membership = plans
        .iter()
        .find(|(statement, ..)| {
            statement.starts_with("SELECT EXISTS (SELECT 1 FROM land_authz.authz_event")
        })
        .unwrap_or_else(|| panic!("the membership check ran on this connection: {plans:?}"));
    assert!(
        membership.2 >= 7,
        "seven folds planned the membership check: {membership:?}"
    );
    drop(conn);
    db.drop().await;
}

#[tokio::test]
async fn coordinates_come_back_out_of_the_token_id_and_estate_tokens_have_none() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    insert(
        &db.pool,
        &[
            ev(
                10,
                0,
                KIND_UPDATE_OPERATOR,
                Some(TOKEN_37_55),
                None,
                Some(ALICE),
                None,
            ),
            AuthzEvent {
                token_address: ESTATE.into(),
                ..ev(11, 0, KIND_TRANSFER, Some("500"), Some(ALICE), None, None)
            },
        ],
    )
    .await;
    fold_all(&db.pool).await;
    let xy: (Option<i32>, Option<i32>) =
        sqlx::query_as("SELECT x, y FROM land_authz.token_right WHERE token_id = $1::numeric")
            .bind(TOKEN_37_55)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(xy, (Some(37), Some(55)));
    assert_eq!(land_token(37, 55), TOKEN_37_55);
    let estate_xy: (Option<i32>, Option<i32>) = sqlx::query_as(
        "SELECT x, y FROM land_authz.token_right WHERE token_address = $1 AND token_id = 500",
    )
    .bind(ESTATE)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(estate_xy, (None, None));
    db.drop().await;
}

#[tokio::test]
async fn estate_membership_follows_the_latest_add_or_remove_land() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    insert(
        &db.pool,
        &[
            estate_ev(10, 0, KIND_ADD_LAND, "500", "12"),
            estate_ev(11, 0, KIND_ADD_LAND, "500", "13"),
            estate_ev(12, 0, KIND_REMOVE_LAND, "500", "12"),
            estate_ev(13, 0, KIND_ADD_LAND, "501", "12"),
            estate_ev(14, 0, KIND_ADD_LAND, "501", "14"),
            estate_ev(15, 0, KIND_REMOVE_LAND, "501", "14"),
        ],
    )
    .await;
    fold_all(&db.pool).await;
    assert_eq!(estate_of(&db.pool, "12").await.as_deref(), Some("501"));
    assert_eq!(estate_of(&db.pool, "13").await.as_deref(), Some("500"));
    assert_eq!(estate_of(&db.pool, "14").await, None);
    db.drop().await;
}

/// The old fixture: parcel (1,1) owned by BOB with CARL as operator; (2,2)
/// and (3,3) in estate 500 owned by ALICE with CARL as its operator and
/// update operator, (3,3) with its own update operator DANA; (4,4) minted
/// to nobody (burned). BOB granted DANA and CARL update-manager on LAND,
/// ALICE granted DANA approved-for-all on the Estate registry.
async fn seed_rights(pool: &PgPool) {
    let sql = format!(
        "INSERT INTO land_authz.token_right (token_address, token_id, x, y, owner, operator, update_operator, updated_block, updated_log) VALUES \
            ('{LAND}', {t11}, 1, 1, '{BOB}', '{CARL}', NULL, 1, 0), \
            ('{LAND}', {t22}, 2, 2, '{ESTATE}', NULL, NULL, 1, 1), \
            ('{LAND}', {t33}, 3, 3, '{ESTATE}', NULL, '{DANA}', 1, 2), \
            ('{LAND}', {t44}, 4, 4, NULL, NULL, NULL, 1, 3), \
            ('{ESTATE}', 500, NULL, NULL, '{ALICE}', '{CARL}', '{CARL}', 1, 4); \
         INSERT INTO land_authz.estate_land VALUES ({t22}, 500, 1, 1), ({t33}, 500, 1, 2); \
         INSERT INTO land_authz.account_right VALUES \
            ('{LAND}', '{BOB}', '{DANA}', 'update_manager', true, 1, 3), \
            ('{LAND}', '{BOB}', '{CARL}', 'update_manager', true, 1, 4), \
            ('{LAND}', '{BOB}', '{ALICE}', 'update_manager', false, 1, 5), \
            ('{ESTATE}', '{ALICE}', '{DANA}', 'approved_for_all', true, 1, 6)",
        t11 = land_token(1, 1),
        t22 = land_token(2, 2),
        t33 = land_token(3, 3),
        t44 = land_token(4, 4),
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(pool)
        .await
        .unwrap();
}

/// lamb2 folds the owner's authorization log into a JS `Map`
/// (`parcel-rights-fetcher.ts`): the legs list operators by the approval
/// that opened their current grant, a repeated approval keeps its place and
/// a revoke then approve moves the operator to the end.
#[tokio::test]
async fn grant_legs_keep_lamb2s_map_order() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let grant = |block, index, kind, operator, approved| {
        ev(
            block,
            index,
            kind,
            None,
            Some(BOB),
            Some(operator),
            Some(approved),
        )
    };
    insert(
        &db.pool,
        &[
            ev(
                10,
                0,
                KIND_TRANSFER,
                Some(TOKEN_37_55),
                Some(BOB),
                None,
                None,
            ),
            grant(11, 0, KIND_UPDATE_MANAGER, DANA, true),
            grant(12, 0, KIND_UPDATE_MANAGER, CARL, true),
            grant(13, 0, KIND_UPDATE_MANAGER, ALICE, true),
            grant(14, 0, KIND_UPDATE_MANAGER, DANA, true),
            grant(15, 0, KIND_UPDATE_MANAGER, CARL, false),
            grant(16, 0, KIND_UPDATE_MANAGER, CARL, true),
            grant(17, 0, KIND_APPROVED_FOR_ALL, CARL, true),
            grant(17, 1, KIND_APPROVED_FOR_ALL, ALICE, true),
            grant(18, 0, KIND_APPROVED_FOR_ALL, DANA, true),
            grant(18, 1, KIND_APPROVED_FOR_ALL, DANA, false),
        ],
    )
    .await;
    fold_all(&db.pool).await;
    let store = Store::new(db.pool.clone(), LAND, ESTATE);
    let rights = store.rights(37, 55).await.unwrap().unwrap();
    assert_eq!(rights.subject.owner, BOB);
    assert_eq!(rights.operators.update_managers, vec![DANA, ALICE, CARL]);
    assert_eq!(rights.operators.approved_for_all, vec![CARL, ALICE]);
    assert_eq!(
        store
            .account_grants(LAND, BOB, KIND_UPDATE_MANAGER)
            .await
            .unwrap(),
        vec![DANA, ALICE, CARL]
    );
    db.drop().await;
}

#[tokio::test]
async fn rights_batch_matches_the_per_leg_reading() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    seed_rights(&db.pool).await;
    let store = Store::new(db.pool.clone(), LAND, ESTATE);

    let parcels = [(1, 1), (2, 2), (9, 9), (3, 3), (4, 4), (1, 1)];
    let batch = store.rights_batch(&parcels).await.unwrap();
    assert_eq!(batch.len(), parcels.len(), "positional by input");

    for (i, &(x, y)) in parcels.iter().enumerate() {
        let subject = store.parcel_subject(x, y).await.unwrap();
        let got = batch[i].as_ref().map(|r| r.subject.clone());
        assert_eq!(got, subject, "subject of ({x},{y})");
        let Some(subject) = subject else { continue };
        let rights = batch[i].as_ref().unwrap();
        let managers = store
            .account_grants(&subject.registry, &subject.owner, KIND_UPDATE_MANAGER)
            .await
            .unwrap();
        let approved = store
            .account_grants(&subject.registry, &subject.owner, KIND_APPROVED_FOR_ALL)
            .await
            .unwrap();
        assert_eq!(rights.operators.update_managers, managers, "({x},{y})");
        assert_eq!(rights.operators.approved_for_all, approved, "({x},{y})");
        assert_eq!(rights.operators.operator, subject.operator);
        assert_eq!(rights.operators.update_operator, subject.update_operator);
    }

    let p1 = batch[0].as_ref().unwrap();
    assert_eq!(p1.subject.owner, BOB);
    assert_eq!(p1.subject.operator.as_deref(), Some(CARL));
    assert_eq!(p1.operators.update_managers, vec![CARL, DANA]);
    assert!(p1.operators.approved_for_all.is_empty());

    let p2 = batch[1].as_ref().unwrap();
    assert!(p2.subject.belongs_to_estate);
    assert_eq!(p2.subject.owner, ALICE);
    assert_eq!(p2.subject.registry, ESTATE);
    assert_eq!(p2.subject.operator.as_deref(), Some(CARL));
    assert_eq!(p2.subject.update_operator.as_deref(), Some(CARL));
    assert_eq!(p2.operators.approved_for_all, vec![DANA]);
    assert!(p2.operators.update_managers.is_empty());

    assert!(batch[2].is_none(), "unindexed parcel");
    let p3 = batch[3].as_ref().unwrap();
    assert_eq!(
        p3.subject.update_operator.as_deref(),
        Some(DANA),
        "a per-parcel update operator wins over the estate's"
    );
    let p4 = batch[4].as_ref().unwrap();
    assert_eq!(p4.subject.owner, "");
    assert_eq!(p4.subject.registry, LAND);
    assert!(store.rights_batch(&[]).await.unwrap().is_empty());

    let deploy = store.deploy_rights_batch(&parcels).await.unwrap();
    for (ordered, deploy) in batch.iter().zip(&deploy) {
        let sorted = |r: &Option<ParcelRights>| {
            r.clone().map(|mut r| {
                r.operators.update_managers.sort();
                r.operators.approved_for_all.sort();
                r
            })
        };
        assert_eq!(
            sorted(ordered),
            sorted(deploy),
            "the deploy batch only drops the order"
        );
    }

    assert_eq!(p1.flags_for(BOB).granting_leg(), Some(LandRightLeg::Owner));
    assert_eq!(
        p1.flags_for(DANA).granting_leg(),
        Some(LandRightLeg::UpdateManager)
    );
    assert_eq!(
        p2.flags_for(ALICE).granting_leg(),
        Some(LandRightLeg::Owner),
        "the estate's owner owns the parcel"
    );
    assert_eq!(
        p2.flags_for(DANA).granting_leg(),
        Some(LandRightLeg::ApprovedForAll)
    );
    assert!(!p4.flags_for("").grants_deploy());

    assert!(
        store.owns_land_at(ALICE, &[(2, 2)]).await.unwrap(),
        "through the estate"
    );
    assert!(store.owns_land_at(BOB, &[(9, 9), (1, 1)]).await.unwrap());
    assert!(!store.owns_land_at(CARL, &[(1, 1), (2, 2)]).await.unwrap());
    assert!(
        !store
            .owns_land_at("not-an-address", &[(1, 1)])
            .await
            .unwrap()
    );
    let owned = store.parcels_owned_by(ALICE, 10).await.unwrap();
    assert_eq!(
        owned
            .iter()
            .map(|p| (p.x, p.y, p.via_estate))
            .collect::<Vec<_>>(),
        vec![(2, 2, true), (3, 3, true)]
    );

    let updatable = store.parcels_updatable_by(CARL).await.unwrap();
    assert_eq!(
        updatable
            .iter()
            .map(|p| (p.x, p.y, p.via_estate, p.owner.as_str()))
            .collect::<Vec<_>>(),
        vec![(2, 2, true, ALICE)],
        "(3,3) has its own update operator, so the estate grant does not reach it"
    );
    db.drop().await;
}

/// The land-manager subgraph's `Parcel.id` is the token id as lower-case
/// hex without leading zeros, and lamb2 lists `lands-permissions` in its
/// string order (`captures/lambdas-land/LL-17-*.json`): (9, 0) sorts after
/// (22, -19).
#[tokio::test]
async fn update_operator_page_answers_the_subgraph_parcel_id_in_string_order() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    for (i, (x, y)) in [
        (16, 9),
        (16, 65),
        (22, -19),
        (0, 0),
        (0, 1),
        (-47, 111),
        (17, 147),
        (9, 0),
        (0, -1),
        (-1, -1),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            "INSERT INTO land_authz.token_right (token_address, token_id, x, y, owner, update_operator, updated_block, updated_log) \
             VALUES ($1, $2::numeric, $3, $4, $5, $6, 1, $7)",
        )
        .bind(LAND)
        .bind(land_token(x, y))
        .bind(x)
        .bind(y)
        .bind(BOB)
        .bind(DANA)
        .bind(i as i32)
        .execute(&db.pool)
        .await
        .unwrap();
    }
    let store = Store::new(db.pool.clone(), LAND, ESTATE);
    let (page, total) = store
        .parcels_with_update_operator_page(DANA, 100, 0)
        .await
        .unwrap();
    assert_eq!(total, 10);
    assert_eq!(
        page.iter()
            .map(|p| (p.id.as_str(), p.x, p.y))
            .collect::<Vec<_>>(),
        vec![
            ("0x0", 0, 0),
            ("0x1", 0, 1),
            ("0x1000000000000000000000000000000009", 16, 9),
            ("0x1000000000000000000000000000000041", 16, 65),
            ("0x1100000000000000000000000000000093", 17, 147),
            ("0x16ffffffffffffffffffffffffffffffed", 22, -19),
            ("0x900000000000000000000000000000000", 9, 0),
            (
                "0xffffffffffffffffffffffffffffffd10000000000000000000000000000006f",
                -47,
                111
            ),
            ("0xffffffffffffffffffffffffffffffff", 0, -1),
            (
                "0xffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
                -1,
                -1
            ),
        ]
    );
    let (page, _) = store
        .parcels_with_update_operator_page(DANA, 2, 6)
        .await
        .unwrap();
    assert_eq!(
        page.iter().map(|p| (p.x, p.y)).collect::<Vec<_>>(),
        vec![(9, 0), (-47, 111)]
    );
    db.drop().await;
}

#[tokio::test]
async fn update_operator_page_carries_the_total() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    seed_rights(&db.pool).await;
    let store = Store::new(db.pool.clone(), LAND, ESTATE);
    sqlx::query("UPDATE land_authz.token_right SET update_operator = $2 WHERE token_address = $1 AND x IN (2, 4)")
        .bind(LAND)
        .bind(DANA)
        .execute(&db.pool)
        .await
        .unwrap();

    // (16, 0) and (0, 5) sort apart in numeric and in string order.
    for (i, (x, y)) in [(16, 0), (0, 5)].into_iter().enumerate() {
        sqlx::query(
            "INSERT INTO land_authz.token_right (token_address, token_id, x, y, owner, update_operator, updated_block, updated_log) \
             VALUES ($1, $2::numeric, $3, $4, $5, $6, 2, $7)",
        )
        .bind(LAND)
        .bind(land_token(x, y))
        .bind(x)
        .bind(y)
        .bind(BOB)
        .bind(DANA)
        .bind(i as i32)
        .execute(&db.pool)
        .await
        .unwrap();
    }

    let all = [(16, 0), (2, 2), (3, 3), (4, 4), (0, 5)];
    let coords = |page: Vec<resolve::OperatedParcel>| -> Vec<(i32, i32)> {
        page.iter().map(|p| (p.x, p.y)).collect()
    };
    let (page, total) = store
        .parcels_with_update_operator_page(DANA, 2, 0)
        .await
        .unwrap();
    assert_eq!((total, coords(page)), (5, all[..2].to_vec()));
    let (page, total) = store
        .parcels_with_update_operator_page(DANA, 2, 2)
        .await
        .unwrap();
    assert_eq!((total, coords(page)), (5, all[2..4].to_vec()));
    let (page, total) = store
        .parcels_with_update_operator_page(DANA, 2, 4)
        .await
        .unwrap();
    assert_eq!((total, coords(page)), (5, all[4..].to_vec()));
    let (page, total) = store
        .parcels_with_update_operator_page(DANA, 2, 10)
        .await
        .unwrap();
    assert_eq!(
        (page.len(), total),
        (0, 5),
        "past the end still reports the total"
    );
    let (page, total) = store
        .parcels_with_update_operator_page(ALICE, 2, 0)
        .await
        .unwrap();
    assert_eq!((page.len(), total), (0, 0));
    db.drop().await;
}

async fn present(pool: &PgPool) -> bool {
    indexer::ready_cursor(pool, NETWORK_MAINNET, LAND, ESTATE)
        .await
        .is_some()
}

async fn set(pool: &PgPool, block: i64) {
    let mut conn = pool.acquire().await.unwrap();
    set_cursor(&mut conn, &Settings::for_tests(), None, block, None)
        .await
        .unwrap();
}

#[tokio::test]
async fn local_rights_are_used_only_after_a_recent_complete_fold() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let settings = Settings::for_tests();
    let base = START as i64;
    assert!(!present(pool).await, "a new table is not a ready index");
    assert!(cursor(pool, NETWORK_MAINNET).await.unwrap().is_none());

    // The old server's cursor had no full-replay record: a row planted by hand.
    sqlx::query("INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, full_replay_started) VALUES ($1, $2, $3, $4, false)")
        .bind(NETWORK_MAINNET).bind(LAND).bind(ESTATE).bind(base + 100)
        .execute(pool).await.unwrap();
    assert!(
        !present(pool).await,
        "an unfolded cursor cannot grant rights"
    );
    assert!(
        !mark_folded(pool, &Settings::for_tests(), (base + 101) as u64)
            .await
            .unwrap(),
        "partial sync cannot publish readiness"
    );
    assert!(!present(pool).await);
    assert!(
        !mark_folded(pool, &Settings::for_tests(), (base + 100) as u64)
            .await
            .unwrap(),
        "an existing cursor does not prove its full history was scanned"
    );

    let rewrites = || async {
        sqlx::query_scalar::<_, i64>("SELECT rewrites FROM land_authz.index_cursor")
            .fetch_one(pool)
            .await
            .unwrap()
    };
    let before = rewrites().await;
    begin_replay(pool, &settings, START).await.unwrap();
    assert_eq!(
        cursor(pool, NETWORK_MAINNET)
            .await
            .unwrap()
            .unwrap()
            .last_block,
        base - 1
    );
    begin_replay(pool, &settings, (base + 95) as u64)
        .await
        .unwrap();
    assert_eq!(
        rewrites().await,
        before + 2,
        "each replay rewind counts the log's rewrite in its own statement"
    );
    assert_eq!(
        cursor(pool, NETWORK_MAINNET)
            .await
            .unwrap()
            .unwrap()
            .last_block,
        base - 1,
        "a second repair cannot skip the earlier gap"
    );
    assert!(
        !present(pool).await,
        "repair must disable stale rights immediately"
    );
    assert!(
        !mark_folded(pool, &Settings::for_tests(), (base + 100) as u64)
            .await
            .unwrap()
    );
    set(pool, base + 100).await;
    sqlx::query("UPDATE land_authz.index_cursor SET history_timestamps_ready = true")
        .execute(pool)
        .await
        .unwrap();
    assert!(
        mark_folded(pool, &Settings::for_tests(), (base + 100) as u64)
            .await
            .unwrap()
    );
    assert!(present(pool).await);

    set(pool, base + 101).await;
    assert!(
        present(pool).await,
        "a walk past the fold with no authorization event keeps the fold current"
    );
    insert(
        pool,
        &[ev(
            base + 101,
            0,
            KIND_TRANSFER,
            Some(TOKEN_37_55),
            Some(ALICE),
            None,
            None,
        )],
    )
    .await;
    assert!(
        !present(pool).await,
        "a walked event invalidates the old fold"
    );
    assert!(
        mark_folded(pool, &Settings::for_tests(), (base + 101) as u64)
            .await
            .unwrap()
    );
    assert!(present(pool).await);

    sqlx::query("UPDATE land_authz.index_cursor SET folded_at = folded_at - interval '31 minutes'")
        .execute(pool)
        .await
        .unwrap();
    assert!(
        !present(pool).await,
        "a stopped indexer answers no LAND right"
    );

    // A fresh database starts from the deployment block and records the full replay.
    sqlx::query("DELETE FROM land_authz.index_cursor")
        .execute(pool)
        .await
        .unwrap();
    let row = indexer::ensure_cursor(pool, &settings).await.unwrap();
    assert_eq!((row.last_block, row.full_replay_started), (base - 1, true));
    let other = Settings {
        land_registry: LAND_REGISTRY_SEPOLIA.into(),
        ..settings.clone()
    };
    let err = indexer::ensure_cursor(pool, &other)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("LAND_AUTHZ_REPLAY_FROM_BLOCK"), "{err}");
    db.drop().await;
}

fn topic_addr(a: &str) -> String {
    format!("0x{:0>64}", a.trim_start_matches("0x"))
}

fn topic_uint(decimal: &str) -> String {
    let n: u128 = decimal.parse().unwrap_or(0);
    format!("0x{n:0>64x}")
}

fn topic_token(decimal: &str) -> String {
    // The packed LAND ids exceed u128: rebuild the hex from the decimal digits.
    let mut digits: Vec<u32> = decimal.bytes().map(|b| (b - b'0') as u32).collect();
    let mut hex = Vec::new();
    while !(digits.is_empty() || digits.iter().all(|&d| d == 0)) {
        let mut rem = 0u32;
        for d in digits.iter_mut() {
            let v = rem * 10 + *d;
            *d = v / 16;
            rem = v % 16;
        }
        hex.push(std::char::from_digit(rem, 16).unwrap());
        while digits.first() == Some(&0) {
            digits.remove(0);
        }
    }
    let body: String = hex.iter().rev().collect();
    format!("0x{body:0>64}")
}

/// The transaction a fake log was emitted in: one per log.
fn tx_hash(block: u64, index: u32) -> String {
    format!("0x{:064x}", (block << 16) | index as u64)
}

struct Log {
    block: u64,
    index: u32,
    address: &'static str,
    topics: Vec<String>,
    data: String,
}

impl Log {
    fn json(&self) -> Value {
        json!({
            "address": self.address,
            "topics": self.topics,
            "data": self.data,
            "blockNumber": format!("0x{:x}", self.block),
            "logIndex": format!("0x{:x}", self.index),
            "blockTimestamp": format!("0x{:x}", 1_500_000_000 + self.block * 12),
            "transactionHash": tx_hash(self.block, self.index), "transactionIndex": "0x0", "blockHash": format!("0x{:064x}", self.block), "removed": false
        })
    }
}

fn transfer(
    block: u64,
    index: u32,
    address: &'static str,
    from: &str,
    to: &str,
    token: &str,
) -> Log {
    let topic0 = if address == LAND {
        TOPIC_TRANSFER_5
    } else {
        TOPIC_TRANSFER_3
    };
    Log {
        block,
        index,
        address,
        topics: vec![
            topic0.into(),
            topic_addr(from),
            topic_addr(to),
            topic_token(token),
        ],
        data: "0x".into(),
    }
}

fn update_operator(
    block: u64,
    index: u32,
    address: &'static str,
    token: &str,
    operator: &str,
) -> Log {
    Log {
        block,
        index,
        address,
        topics: vec![
            TOPIC_UPDATE_OPERATOR.into(),
            topic_token(token),
            topic_addr(operator),
        ],
        data: "0x".into(),
    }
}

fn account_grant(
    block: u64,
    index: u32,
    address: &'static str,
    topic0: &str,
    owner: &str,
    operator: &str,
    approved: bool,
) -> Log {
    let data = format!("0x{:0>64}", if approved { "1" } else { "0" });
    let mut topics = vec![topic0.to_string(), topic_addr(owner), topic_addr(operator)];
    if topic0 == TOPIC_UPDATE_MANAGER {
        topics.push(topic_addr(owner));
    }
    Log {
        block,
        index,
        address,
        topics,
        data,
    }
}

fn add_land(block: u64, index: u32, estate: &str, land: &str) -> Log {
    Log {
        block,
        index,
        address: ESTATE,
        topics: vec![TOPIC_ADD_LAND.into(), topic_uint(estate), topic_token(land)],
        data: "0x".into(),
    }
}

/// A JSON-RPC endpoint with a fixed log set: `eth_blockNumber` answers
/// `head` (moving by `head_step` per call), `eth_getLogs` refuses a range
/// holding more than `cap` logs with the public endpoints' hint (the range
/// that fits) and a range wider than `max_span` blocks without a hint.
struct FakeChain {
    head: AtomicU64,
    head_step: AtomicU64,
    logs: Mutex<Vec<Value>>,
    cap: usize,
    max_span: u64,
    calls: Mutex<Vec<(u64, u64)>>,
    requests: AtomicUsize,
    header_time: AtomicU64,
    headers_missing: AtomicBool,
    batch_limit: AtomicUsize,
    reject_batches: AtomicBool,
    batch_reverse: AtomicBool,
    batch_omit: AtomicU64,
    logs_reverse: AtomicBool,
    hold_next_logs: AtomicBool,
    logs_held: tokio::sync::Notify,
    release_logs: tokio::sync::Notify,
    /// Header requests for blocks in `header_block_from..header_block_until`
    /// wait for `header_release`.
    header_block_from: AtomicU64,
    header_block_until: AtomicU64,
    /// Blocks from this one on are of another fork: their headers answer
    /// [`forked_hash`] (a reorg).
    fork_from: AtomicU64,
    /// A reorg ([`reorg_from`]) applied right after the next `eth_getLogs`
    /// answer whose range reaches its block: the chain moves under a read.
    reorg_after_logs: Mutex<Option<(u64, Vec<Log>)>>,
    /// `(block, fork, logs)`: a reorg from `fork` applied just before the
    /// first single header request for `block` is answered.
    reorg_on_header: Mutex<Option<(u64, u64, Vec<Log>)>>,
    header_started: tokio::sync::Notify,
    header_release: tokio::sync::Notify,
    /// `eth_blockNumber` calls to answer before one is held: that call
    /// notifies `block_number_held`, then waits for `block_number_release`.
    block_number_hold: Mutex<Option<usize>>,
    block_number_held: tokio::sync::Notify,
    block_number_release: tokio::sync::Notify,
}

impl FakeChain {
    fn new(head: u64, logs: Vec<Log>, cap: usize, max_span: u64) -> Arc<Self> {
        Arc::new(Self {
            head: AtomicU64::new(head),
            head_step: AtomicU64::new(0),
            logs: Mutex::new(logs.iter().map(Log::json).collect()),
            cap,
            max_span,
            calls: Mutex::new(Vec::new()),
            requests: AtomicUsize::new(0),
            header_time: AtomicU64::new(u64::MAX),
            headers_missing: AtomicBool::new(false),
            batch_limit: AtomicUsize::new(usize::MAX),
            reject_batches: AtomicBool::new(false),
            batch_reverse: AtomicBool::new(false),
            batch_omit: AtomicU64::new(u64::MAX),
            logs_reverse: AtomicBool::new(false),
            hold_next_logs: AtomicBool::new(false),
            logs_held: Default::default(),
            release_logs: Default::default(),
            header_block_from: AtomicU64::new(u64::MAX),
            header_block_until: AtomicU64::new(u64::MAX),
            fork_from: AtomicU64::new(u64::MAX),
            reorg_after_logs: Mutex::new(None),
            reorg_on_header: Mutex::new(None),
            header_started: tokio::sync::Notify::new(),
            header_release: tokio::sync::Notify::new(),
            block_number_hold: Mutex::new(None),
            block_number_held: tokio::sync::Notify::new(),
            block_number_release: tokio::sync::Notify::new(),
        })
    }

    fn push(&self, log: Log) {
        self.logs.lock().push(log.json());
    }

    fn answered_logs(&self) -> Vec<(u64, u64)> {
        self.calls.lock().clone()
    }

    fn header_gated(&self, number: u64) -> bool {
        (self.header_block_from.load(Ordering::SeqCst)
            ..self.header_block_until.load(Ordering::SeqCst))
            .contains(&number)
    }

    fn header_hash(&self, number: u64) -> String {
        if number >= self.fork_from.load(Ordering::SeqCst) {
            forked_hash(number)
        } else {
            format!("0x{number:064x}")
        }
    }
}

/// A block's hash on the fork a reorg switches to.
fn forked_hash(number: u64) -> String {
    format!("0x{:064x}", number | 1 << 60)
}

fn block_of(v: &Value) -> u64 {
    u64::from_str_radix(
        v["blockNumber"].as_str().unwrap().trim_start_matches("0x"),
        16,
    )
    .unwrap()
}

async fn rpc(
    State(chain): State<Arc<FakeChain>>,
    axum::Json(body): axum::Json<Value>,
) -> axum::response::Response {
    chain.requests.fetch_add(1, Ordering::SeqCst);
    if let Some(batch) = body.as_array() {
        if batch.iter().any(|request| {
            chain.header_gated(hex_to_i64(request["params"][0].as_str().unwrap()).unwrap() as u64)
        }) {
            chain.header_started.notify_one();
            chain.header_release.notified().await;
        }
        if chain.reject_batches.load(Ordering::SeqCst) {
            return (StatusCode::BAD_REQUEST, "batch unsupported").into_response();
        }
        if chain.headers_missing.load(Ordering::SeqCst) {
            return axum::Json(json!([])).into_response();
        }
        let mut replies: Vec<Value> = batch
            .iter()
            .filter(|request| hex_to_i64(request["params"][0].as_str().unwrap()).unwrap() as u64 != chain.batch_omit.load(Ordering::SeqCst))
            .take(chain.batch_limit.load(Ordering::SeqCst))
            .map(|request| {
                let number = hex_to_i64(request["params"][0].as_str().unwrap()).unwrap();
                json!({"jsonrpc": "2.0", "id": request["id"], "result": {
                    "number": format!("0x{number:x}"), "hash": chain.header_hash(number as u64),
                    "timestamp": format!("0x{:x}", if chain.header_time.load(Ordering::SeqCst) == u64::MAX { 1_500_000_000 + number as u64 * 12 } else { chain.header_time.load(Ordering::SeqCst) })
                }})
            })
            .collect();
        if chain.batch_reverse.load(Ordering::SeqCst) {
            replies.reverse();
        }
        return axum::Json(replies).into_response();
    }
    let reply =
        |result: Value| axum::Json(json!({ "jsonrpc": "2.0", "id": body["id"], "result": result }));
    match body["method"].as_str() {
        Some("eth_getBlockByNumber") => {
            if chain.headers_missing.load(Ordering::SeqCst) {
                return reply(Value::Null).into_response();
            }
            let number = hex_to_i64(body["params"][0].as_str().unwrap()).unwrap();
            let pending = {
                let mut pending = chain.reorg_on_header.lock();
                if pending
                    .as_ref()
                    .is_some_and(|(block, _, _)| *block == number as u64)
                {
                    pending.take()
                } else {
                    None
                }
            };
            if let Some((_, fork, logs)) = pending {
                reorg_from(&chain, fork, logs);
            }
            if chain.header_gated(number as u64) {
                chain.header_started.notify_one();
                chain.header_release.notified().await;
            }
            reply(json!({"number": format!("0x{number:x}"), "hash": chain.header_hash(number as u64),
                "timestamp": format!("0x{:x}", if chain.header_time.load(Ordering::SeqCst) == u64::MAX { 1_500_000_000 + number as u64 * 12 } else { chain.header_time.load(Ordering::SeqCst) })
            })).into_response()
        }

        Some("eth_blockNumber") => {
            let hold = {
                let mut left = chain.block_number_hold.lock();
                match *left {
                    Some(0) => {
                        *left = None;
                        true
                    }
                    Some(n) => {
                        *left = Some(n - 1);
                        false
                    }
                    None => false,
                }
            };
            if hold {
                chain.block_number_held.notify_one();
                chain.block_number_release.notified().await;
            }
            let head = chain
                .head
                .fetch_add(chain.head_step.load(Ordering::SeqCst), Ordering::SeqCst);
            reply(json!(format!("0x{head:x}"))).into_response()
        }
        Some("eth_getLogs") => {
            if chain.hold_next_logs.swap(false, Ordering::SeqCst) {
                chain.logs_held.notify_one();
                chain.release_logs.notified().await;
            }
            let filter = &body["params"][0];
            let from = u64::from_str_radix(
                filter["fromBlock"]
                    .as_str()
                    .unwrap()
                    .trim_start_matches("0x"),
                16,
            )
            .unwrap();
            let to = u64::from_str_radix(
                filter["toBlock"].as_str().unwrap().trim_start_matches("0x"),
                16,
            )
            .unwrap();
            assert_eq!(filter["address"], json!([LAND, ESTATE]));
            // The walk asks for every topic, the transfer repair for the
            // three `Transfer` shapes.
            let topics: Vec<String> = filter["topics"][0]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t.as_str().unwrap().to_string())
                .collect();
            assert!(
                topics.len() == ALL_TOPICS.len()
                    || topics == [TOPIC_TRANSFER_3, TOPIC_TRANSFER_5, TOPIC_TRANSFER_6],
                "{topics:?}"
            );
            if to - from + 1 > chain.max_span {
                return axum::Json(json!({ "jsonrpc": "2.0", "id": body["id"], "error": { "code": -32602, "message": "block range too wide" } }))
                    .into_response();
            }
            let logs = chain.logs.lock();
            let mut hits: Vec<&Value> = logs
                .iter()
                .filter(|l| (from..=to).contains(&block_of(l)))
                .filter(|l| topics.iter().any(|t| l["topics"][0] == json!(t)))
                .collect();
            hits.sort_by_key(|l| (block_of(l), l["logIndex"].as_str().unwrap().to_string()));
            if hits.len() > chain.cap {
                let hi = block_of(hits[chain.cap]).saturating_sub(1).max(from);
                let message = format!(
                    "Log response size exceeded. You can make eth_getLogs requests with up to a 2K block range and no limit on the response size, or you can request any block range with a cap of 10K logs in the response. Based on your parameters and the response size limit, this block range should work: [0x{from:x}, 0x{hi:x}]"
                );
                return axum::Json(json!({ "jsonrpc": "2.0", "id": body["id"], "error": { "code": -32602, "message": message } })).into_response();
            }
            chain.calls.lock().push((from, to));
            if chain.logs_reverse.load(Ordering::SeqCst) {
                hits.reverse();
            }
            let hits: Vec<Value> = hits.into_iter().cloned().collect();
            drop(logs);
            let pending = {
                let mut pending = chain.reorg_after_logs.lock();
                if pending.as_ref().is_some_and(|(block, _)| to >= *block) {
                    pending.take()
                } else {
                    None
                }
            };
            if let Some((block, logs)) = pending {
                reorg_from(&chain, block, logs);
            }
            reply(Value::Array(hits)).into_response()
        }
        other => (
            StatusCode::BAD_REQUEST,
            format!("unexpected method {other:?}"),
        )
            .into_response(),
    }
}

async fn serve(chain: Arc<FakeChain>) -> String {
    let app = Router::new().route("/", post(rpc)).with_state(chain);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/")
}

async fn get_json(app: &Router, path: &str) -> (StatusCode, axum::http::HeaderMap, Value) {
    let resp = app
        .clone()
        .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        headers,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn post_json(
    app: &Router,
    path: &str,
    body: Value,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(path)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        headers,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn event_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM land_authz.authz_event")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The fixture chain: the LAND (37,55) minted to ALICE with BOB as update
/// operator and CARL approved-for-all on LAND; estate 500 minted to ALICE
/// holding LAND (2,2) with DANA as update manager on the Estate registry;
/// 40 filler mints so a 12-log cap forces the range hints.
fn fixture_chain() -> (Arc<FakeChain>, usize) {
    let s = START;
    let mut logs = vec![
        transfer(s + 10, 0, LAND, ZERO_ADDR, ALICE, TOKEN_37_55),
        update_operator(s + 20, 0, LAND, TOKEN_37_55, BOB),
        account_grant(s + 30, 0, LAND, TOPIC_APPROVAL_FOR_ALL, ALICE, CARL, true),
        transfer(s + 40, 0, ESTATE, ZERO_ADDR, ALICE, "500"),
        transfer(s + 40, 1, LAND, ZERO_ADDR, ESTATE, &land_token(2, 2)),
        add_land(s + 40, 2, "500", &land_token(2, 2)),
        account_grant(s + 50, 0, ESTATE, TOPIC_UPDATE_MANAGER, ALICE, DANA, true),
    ];
    for i in 0..40u64 {
        logs.push(transfer(
            s + 100 + i * 10,
            0,
            LAND,
            ZERO_ADDR,
            OWNER,
            &land_token(10 + i as i32, -10),
        ));
    }
    let n = logs.len();
    (FakeChain::new(s + 1_000, logs, 12, 1_000_000), n)
}

#[tokio::test]
async fn the_indexer_catches_up_under_a_budget_resumes_after_a_kill_and_publishes_within_the_head_lag()
 {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let (chain, total_logs) = fixture_chain();
    let url = serve(chain.clone()).await;
    let settings = |budget: usize| Settings {
        rpc_url: Some(url.clone()),
        index_enabled: true,
        requests_per_pass: budget,
        ..Settings::for_tests()
    };
    let (_jobs, ctx) = job_ctx().await;

    // Pass 1, budget 2: the first request is refused with a hint (12 logs
    // fit), so one answered range lands, the cursor is durable, nothing is
    // published, and every reader is on the fallback.
    let s1 = state_over(db.pool.clone(), settings(2));
    let app1 = router(s1.clone());
    let out = indexer::run_pass(&s1, &ctx).await.unwrap();
    assert!(
        out.paused && out.requests == 2 && out.folded.is_none() && !out.published,
        "{out:?}"
    );
    let row = cursor(&db.pool, NETWORK_MAINNET).await.unwrap().unwrap();
    assert_eq!(row.last_block, out.indexed_to);
    assert!(
        (START as i64..(START + 1_000) as i64).contains(&row.last_block),
        "{row:?}"
    );
    assert_eq!(chain.answered_logs().len(), 1);
    assert!(row.folded_block.is_none() && row.full_replay_started);
    let written_after_pass_1 = event_count(&db.pool).await;
    assert_eq!(written_after_pass_1, out.events_written as i64);
    assert!(written_after_pass_1 > 0);
    let (status, _, body) = get_json(&app1, "/lambdas/parcels/37/55/operators").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        (body["source"].as_str(), body["configure"].as_str()),
        (Some("land-authz-index"), Some("LAND_AUTHZ_INDEX_ENABLED"))
    );
    let (status, _, body) = get_json(&app1, "/lambdas/land-authz/status").await;
    assert_eq!(
        (status, body["ready"].as_bool()),
        (StatusCode::OK, Some(false))
    );
    assert_eq!(body["cursor"]["lastBlock"].as_i64(), Some(row.last_block));
    assert!(matches!(
        can_deploy(&s1, (37, 55), ALICE).await,
        Err(Unavailable::NotReady)
    ));

    // "kill -9": a new process (new state) resumes at the persisted cursor
    // and, with budget to spare, reaches the head, folds and publishes.
    let s2 = state_over(db.pool.clone(), settings(50));
    let out = indexer::run_pass(&s2, &ctx).await.unwrap();
    assert!(!out.paused && out.published, "{out:?}");
    assert_eq!(out.indexed_to, (START + 1_000) as i64);
    let counts = out.folded.unwrap();
    assert_eq!(
        (counts.tokens, counts.accounts, counts.estate_lands),
        (43, 2, 1)
    );
    assert_eq!(
        event_count(&db.pool).await,
        total_logs as i64,
        "every log once, no duplicates"
    );
    let ranges = chain.answered_logs();
    assert_eq!(ranges[0].0, START);
    assert_eq!(
        ranges[1].0,
        ranges[0].1 + 1,
        "the second process resumed right after the persisted cursor"
    );
    for w in ranges.windows(2) {
        assert_eq!(w[1].0, w[0].1 + 1, "contiguous ranges: {ranges:?}");
    }
    assert_eq!(ranges.last().unwrap().1, START + 1_000);
    let row = cursor(&db.pool, NETWORK_MAINNET).await.unwrap().unwrap();
    assert_eq!(row.folded_block, Some(row.last_block));
    assert!(index_ready(&row, Utc::now()));

    // The readers now use the index.
    let app = router(s2.clone());
    let (status, _, body) = get_json(&app, "/lambdas/parcels/37/55/operators").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "owner": ALICE, "operator": null, "updateOperator": BOB, "updateManagers": [], "approvedForAll": [CARL] })
    );
    let (status, _, body) = get_json(&app, "/lambdas/parcels/2/2/operators").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "owner": ALICE, "operator": null, "updateOperator": null, "updateManagers": [DANA], "approvedForAll": [] })
    );
    let (status, _, body) = get_json(&app, "/lambdas/parcels/99/99/operators").await;
    assert_eq!(
        (status, body["message"].as_str()),
        (
            StatusCode::NOT_FOUND,
            Some("Parcel or estate rights not found for x: 99, y: 99")
        )
    );
    let (status, _, body) = get_json(&app, "/lambdas/parcels/151/0/operators").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        "Coordinates X and Y must be valid numbers in a valid range"
    );
    // Past ±150 but inside an exception block: a parcel lamb2 looks up.
    let (status, _, body) = get_json(&app, "/lambdas/parcels/160/100/operators").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    let (status, _, body) = get_json(
        &app,
        &format!("/lambdas/users/{BOB}/lands-permissions?pageSize=10"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["totalAmount"], 1);
    assert_eq!(
        body["elements"][0],
        json!({ "id": "0x2500000000000000000000000000000037", "x": "37", "y": "55", "owner": ALICE, "updateOperator": BOB }),
        "the land-manager subgraph's Parcel.id"
    );
    // lamb2's `paginationObject` and `slice`: nothing is clamped, a
    // negative bound counts from the end, `NaN` is answered `null`.
    for (query, page_size, page_num, elements) in [
        ("pageSize=0&pageNum=-1", json!(0), json!(-1), 0),
        ("pageSize=1&pageNum=0", json!(1), json!(0), 0),
        ("pageSize=-1&pageNum=0", json!(-1), json!(0), 0),
        ("pageSize=abc", Value::Null, json!(1), 0),
        ("pageSize=1.9&pageNum=1x", json!(1), json!(1), 1),
    ] {
        let (status, _, body) = get_json(
            &app,
            &format!("/lambdas/users/{BOB}/lands-permissions?{query}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{query}");
        assert_eq!(
            (
                &body["pageSize"],
                &body["pageNum"],
                body["elements"].as_array().unwrap().len(),
                body["totalAmount"].as_i64()
            ),
            (&page_size, &page_num, elements, Some(1)),
            "{query}"
        );
    }
    let (_, _, body) = get_json(&app, &format!("/lambdas/users/{CARL}/lands-permissions")).await;
    assert_eq!(
        (
            body["elements"].as_array().unwrap().len(),
            body["totalAmount"].as_i64()
        ),
        (0, Some(0))
    );

    let (status, headers, body) = get_json(
        &app,
        &format!("/lambdas/users/{BOB}/parcels/37/55/permissions"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[SOURCE_HEADER], "land-authz-index");
    assert_eq!(
        body,
        json!({ "owner": false, "operator": false, "updateOperator": true, "updateManager": false, "approvedForAll": false })
    );
    let (_, _, body) = get_json(
        &app,
        &format!(
            "/lambdas/users/{}/parcels/37/55/permissions",
            ALICE.to_uppercase().replace("0X", "0x")
        ),
    )
    .await;
    assert_eq!(body["owner"], true, "case-insensitive address");
    // `EthAddress.validate` wants a lower-case `0x`.
    let (status, _, body) = get_json(
        &app,
        &format!("/lambdas/users/0X{}/parcels/37/55/permissions", &ALICE[2..]),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], "Address must be a valid Ethereum address");
    // `parseInt`: a fraction, a suffix and a hex prefix all read.
    for parcel in ["37.9/55", "37abc/55", "0x25/55", "%2037/+55"] {
        let (status, _, body) = get_json(
            &app,
            &format!("/lambdas/users/{BOB}/parcels/{parcel}/permissions"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{parcel}: {body}");
        assert_eq!(body["updateOperator"], true, "{parcel}");
    }
    let (status, _, _) = get_json(
        &app,
        &format!("/lambdas/users/{DANA}/parcels/99/99/permissions"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    for (parcel, expected) in [
        ("62/158", StatusCode::NOT_FOUND),
        ("163/59", StatusCode::NOT_FOUND),
        ("164/100", StatusCode::BAD_REQUEST),
    ] {
        let (status, _, body) = get_json(
            &app,
            &format!("/lambdas/users/{DANA}/parcels/{parcel}/permissions"),
        )
        .await;
        assert_eq!(status, expected, "{parcel}: {body}");
    }
    let (status, _, body) = get_json(&app, "/lambdas/users/nobody/parcels/1/1/permissions").await;
    assert_eq!(
        (status, body["message"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("Address must be a valid Ethereum address")
        )
    );

    let (status, headers, body) = post_json(
        &app,
        &format!("/lambdas/users/{DANA}/parcels/permissions"),
        json!({ "parcels": ["2,2", "37,55", "99,99", "2,2", "151,144"] }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(headers[SOURCE_HEADER], "land-authz-index");
    assert_eq!(
        body["elements"].as_array().unwrap().len(),
        4,
        "duplicates collapse"
    );
    assert_eq!(body["elements"][0]["permissions"]["updateManager"], true);
    assert_eq!(
        body["elements"][1]["permissions"],
        json!({ "owner": false, "operator": false, "updateOperator": false, "updateManager": false, "approvedForAll": false })
    );
    assert_eq!(body["elements"][2]["permissions"], Value::Null);
    assert_eq!(
        (
            &body["elements"][3]["x"],
            &body["elements"][3]["permissions"]
        ),
        (&json!(151), &Value::Null),
        "an exception-block parcel is looked up, not refused"
    );
    let (status, _, body) = post_json(
        &app,
        &format!("/lambdas/users/{DANA}/parcels/permissions"),
        json!({ "parcels": ["2,2", "x,1"] }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .starts_with("Invalid parcel \"x,1\"")
    );

    // can_deploy: the write paths' decision, every leg from the index.
    let d = can_deploy(&s2, (37, 55), BOB).await.unwrap();
    assert_eq!(d.verdict, Verdict::Granted(LandRightLeg::UpdateOperator));
    assert_eq!(
        d.source,
        DecisionSource::Index {
            folded_block: (START + 1_000) as i64
        }
    );
    assert_eq!(
        can_deploy(&s2, (37, 55), CARL).await.unwrap().verdict,
        Verdict::Granted(LandRightLeg::ApprovedForAll)
    );
    assert_eq!(
        can_deploy(&s2, (2, 2), DANA).await.unwrap().verdict,
        Verdict::Granted(LandRightLeg::UpdateManager)
    );
    assert_eq!(
        can_deploy(&s2, (2, 2), ALICE).await.unwrap().verdict,
        Verdict::Granted(LandRightLeg::Owner)
    );
    assert_eq!(
        can_deploy(&s2, (2, 2), BOB).await.unwrap().verdict,
        Verdict::Denied
    );
    assert_eq!(
        can_deploy(&s2, (99, 99), ALICE).await.unwrap().verdict,
        Verdict::Unknown
    );
    let batch = can_deploy_batch(&s2, &[(37, 55), (10, -10), (2, 2)], OWNER)
        .await
        .unwrap();
    assert_eq!(
        batch.iter().map(|d| d.verdict.allows()).collect::<Vec<_>>(),
        vec![false, true, false]
    );
    assert!(
        owns_land_at(&s2, ALICE, &[(5, 5), (2, 2)]).await.unwrap(),
        "through the estate"
    );
    assert!(!owns_land_at(&s2, BOB, &[(37, 55)]).await.unwrap());

    // A new event past the fold: the next pass folds incrementally, and
    // publishes only when the head has not run more than 25 blocks ahead.
    chain.push(update_operator(
        START + 1_050,
        0,
        LAND,
        TOKEN_37_55,
        ZERO_ADDR,
    ));
    chain.head.store(START + 1_100, Ordering::SeqCst);
    chain.head_step.store(30, Ordering::SeqCst);
    let out = indexer::run_pass(&s2, &ctx).await.unwrap();
    assert_eq!(
        (out.indexed_to, out.published),
        ((START + 1_100) as i64, false),
        "{out:?}"
    );
    assert_eq!(
        out.folded.unwrap().tokens,
        1,
        "only the touched token was refolded"
    );
    assert_eq!(
        token_leg(&db.pool, TOKEN_37_55, "update_operator")
            .await
            .as_deref(),
        Some(ZERO_ADDR),
        "the cleared leg"
    );
    let row = cursor(&db.pool, NETWORK_MAINNET).await.unwrap().unwrap();
    assert_eq!(
        row.folded_block,
        Some((START + 1_000) as i64),
        "the old marker stays; the cursor moved past it"
    );
    assert!(!index_ready(&row, Utc::now()));
    assert_eq!(
        get_json(&app, "/lambdas/parcels/37/55/operators").await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    chain.head_step.store(0, Ordering::SeqCst);
    let out = indexer::run_pass(&s2, &ctx).await.unwrap();
    assert!(out.published, "{out:?}");
    assert!(index_ready(
        &cursor(&db.pool, NETWORK_MAINNET).await.unwrap().unwrap(),
        Utc::now()
    ));
    let (_, _, body) = get_json(&app, "/lambdas/parcels/37/55/operators").await;
    assert_eq!(
        body["updateOperator"], ZERO_ADDR,
        "lamb2 answers the cleared leg"
    );
    assert_eq!(
        can_deploy(&s2, (37, 55), BOB).await.unwrap().verdict,
        Verdict::Denied
    );

    // The freshness window: the deploy reader falls back after 30 minutes,
    // and a pass with nothing new re-publishes.
    sqlx::query("UPDATE land_authz.index_cursor SET folded_at = folded_at - interval '31 minutes'")
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(matches!(
        can_deploy(&s2, (37, 55), ALICE).await,
        Err(Unavailable::NotReady)
    ));
    let requests_before = chain.requests.load(Ordering::SeqCst);
    let out = indexer::run_pass(&s2, &ctx).await.unwrap();
    assert!(out.published && out.requests == 0, "{out:?}");
    assert_eq!(
        chain.requests.load(Ordering::SeqCst) - requests_before,
        5,
        "the cursor block's header, the checkpoint's header between it and a \
         second read of it, and two eth_blockNumber calls; no eth_getLogs"
    );
    let requests_before = chain.requests.load(Ordering::SeqCst);
    let out = indexer::run_pass(&s2, &ctx).await.unwrap();
    assert!(out.published && out.requests == 0, "{out:?}");
    assert_eq!(
        chain.requests.load(Ordering::SeqCst) - requests_before,
        3,
        "with a current checkpoint: the cursor block's header and two eth_blockNumber calls"
    );
    assert!(
        can_deploy(&s2, (37, 55), ALICE)
            .await
            .unwrap()
            .verdict
            .allows()
    );

    // A stop block holds the index short of the head: folded, never published.
    let held = state_over(
        db.pool.clone(),
        Settings {
            stop_block: Some(START + 1_250),
            ..settings(50)
        },
    );
    chain.head.store(START + 1_400, Ordering::SeqCst);
    chain.push(transfer(START + 1_300, 0, LAND, ALICE, BOB, TOKEN_37_55));
    let out = indexer::run_pass(&held, &ctx).await.unwrap();
    assert_eq!(
        (out.indexed_to, out.published),
        ((START + 1_250) as i64, false),
        "{out:?}"
    );
    assert!(!index_ready(
        &cursor(&db.pool, NETWORK_MAINNET).await.unwrap().unwrap(),
        Utc::now()
    ));
    assert_eq!(
        token_leg(&db.pool, TOKEN_37_55, "owner").await.as_deref(),
        Some(ALICE),
        "the transfer past the stop block is not indexed yet"
    );

    // A replay from the start: the marker is cleared at once, the log is
    // re-read without duplicates, and the head is reached and published.
    let replay = state_over(
        db.pool.clone(),
        Settings {
            replay_from_block: Some(START),
            ..settings(50)
        },
    );
    let out = indexer::run_pass(&replay, &ctx).await.unwrap();
    assert!(out.published, "{out:?}");
    assert_eq!(out.indexed_to, (START + 1_400) as i64);
    assert_eq!(event_count(&db.pool).await, total_logs as i64 + 2);
    assert_eq!(
        token_leg(&db.pool, TOKEN_37_55, "owner").await.as_deref(),
        Some(BOB)
    );
    assert_eq!(
        chain.answered_logs()[ranges.len()..]
            .iter()
            .filter(|r| r.0 == START)
            .count(),
        1,
        "the replay re-read from the start once"
    );
    let again = indexer::run_pass(&replay, &ctx).await.unwrap();
    assert!(
        again.published && again.requests == 0,
        "the replay flag is consumed by the first pass"
    );

    // Shutdown between requests: the pass returns paused with its cursor durable.
    let (jobs2, ctx2) = job_ctx().await;
    chain.head.store(START + 5_000, Ordering::SeqCst);
    for i in 0..30u64 {
        chain.push(transfer(
            START + 2_000 + i * 50,
            0,
            LAND,
            ZERO_ADDR,
            CARL,
            &land_token(-20, i as i32),
        ));
    }
    ctx2.cancel.cancel();
    let out = indexer::run_pass(&replay, &ctx2).await.unwrap();
    assert!(out.paused && out.requests == 0, "{out:?}");
    jobs2.shutdown(std::time::Duration::from_secs(1)).await;
    db.drop().await;
}

#[tokio::test]
async fn the_index_stays_the_confirmation_depth_behind_the_head_and_publishes_there() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let (chain, total_logs) = fixture_chain();
    let url = serve(chain.clone()).await;
    let state = state_over(
        db.pool.clone(),
        Settings {
            rpc_url: Some(url),
            index_enabled: true,
            confirmations: 12,
            ..Settings::for_tests()
        },
    );
    let (_jobs, ctx) = job_ctx().await;
    // The last filler mint sits at START + 490; one more log lands within
    // the confirmation depth and stays out of the log until confirmed.
    chain.push(transfer(START + 995, 0, LAND, ALICE, BOB, TOKEN_37_55));
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published, "{out:?}");
    assert_eq!(out.indexed_to, (START + 1_000 - 12) as i64);
    assert_eq!(event_count(&db.pool).await, total_logs as i64);
    assert_eq!(
        token_leg(&db.pool, TOKEN_37_55, "owner").await.as_deref(),
        Some(ALICE)
    );
    chain.head.store(START + 1_010, Ordering::SeqCst);
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published, "{out:?}");
    assert_eq!(
        token_leg(&db.pool, TOKEN_37_55, "owner").await.as_deref(),
        Some(BOB)
    );
    db.drop().await;
}

/// Replaces every log from `block` on with `logs`, on the fork whose
/// headers answer [`forked_hash`].
fn reorg_from(chain: &FakeChain, block: u64, logs: Vec<Log>) {
    chain.fork_from.store(block, Ordering::SeqCst);
    let mut held = chain.logs.lock();
    held.retain(|log| block_of(log) < block);
    for log in logs {
        let mut value = log.json();
        value["blockHash"] = json!(forked_hash(log.block));
        held.push(value);
    }
}

#[tokio::test]
async fn a_reorg_past_the_confirmation_depth_rewinds_and_the_canonical_event_is_folded() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let (chain, total_logs) = fixture_chain();
    let url = serve(chain.clone()).await;
    let state = state_over(
        db.pool.clone(),
        Settings {
            rpc_url: Some(url),
            index_enabled: true,
            ..Settings::for_tests()
        },
    );
    let (_jobs, ctx) = job_ctx().await;
    // The head block carries a transfer to BOB and a grant only it ever made.
    chain.push(transfer(START + 1_000, 0, LAND, ALICE, BOB, TOKEN_37_55));
    chain.push(account_grant(
        START + 1_000,
        1,
        LAND,
        TOPIC_APPROVAL_FOR_ALL,
        BOB,
        DANA,
        true,
    ));
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published, "{out:?}");
    assert_eq!(
        token_leg(&db.pool, TOKEN_37_55, "owner").await.as_deref(),
        Some(BOB)
    );
    assert_eq!(
        account_leg(&db.pool, BOB, "approved_for_all").await,
        vec![DANA]
    );
    let row = cursor(&db.pool, NETWORK_MAINNET).await.unwrap().unwrap();
    assert_eq!(row.last_block, (START + 1_000) as i64);
    // A pass that finds the cursor hash on the chain records the checkpoint.
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published && out.reorg_rewound_to.is_none(), "{out:?}");
    let checkpoint = START + 1_000 - indexer::CHECKPOINT_DEPTH_BLOCKS;
    assert_eq!(
        cursor_hashes(&db.pool).await,
        (
            Some(format!("0x{:064x}", START + 1_000)),
            Some(checkpoint as i64),
            Some(format!("0x{checkpoint:064x}"))
        )
    );

    // The chain replaces that block: the same position now holds a transfer
    // to CARL, and the grant was never mined.
    reorg_from(
        &chain,
        START + 1_000,
        vec![transfer(START + 1_000, 0, LAND, ALICE, CARL, TOKEN_37_55)],
    );
    chain.head.store(START + 1_005, Ordering::SeqCst);
    let rewrites = || async {
        sqlx::query_scalar::<_, i64>("SELECT rewrites FROM land_authz.index_cursor")
            .fetch_one(&db.pool)
            .await
            .unwrap()
    };
    assert_eq!(rewrites().await, 0);
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    let rewound = checkpoint as i64;
    assert_eq!(out.reorg_rewound_to, Some(rewound), "{out:?}");
    assert_eq!(
        rewrites().await,
        1,
        "the rewind counts the log's rewrite in its own statement"
    );
    let row = cursor(&db.pool, NETWORK_MAINNET).await.unwrap().unwrap();
    assert_eq!(row.last_block, rewound);
    assert_eq!(
        cursor_hashes(&db.pool).await,
        (Some(format!("0x{checkpoint:064x}")), None, None),
        "the rewind stands on the verified checkpoint and keeps its hash"
    );
    assert!(
        !index_ready(&row, Utc::now()),
        "readers fall back until the refold publishes"
    );
    assert_eq!(
        account_leg(&db.pool, BOB, "approved_for_all").await,
        Vec::<String>::new(),
        "a right only the abandoned fork decided is gone"
    );

    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published && out.reorg_rewound_to.is_none(), "{out:?}");
    assert_eq!(out.indexed_to, (START + 1_005) as i64);
    assert_eq!(event_count(&db.pool).await, total_logs as i64 + 1);
    assert_eq!(
        token_leg(&db.pool, TOKEN_37_55, "owner").await.as_deref(),
        Some(CARL),
        "the canonical event at the same position is folded"
    );
    assert_eq!(
        can_deploy(&state, (37, 55), CARL).await.unwrap().verdict,
        Verdict::Granted(LandRightLeg::Owner)
    );
    assert_eq!(
        can_deploy(&state, (37, 55), BOB).await.unwrap().verdict,
        Verdict::Denied
    );
    // The next pass finds the recorded hash on the chain and goes on.
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published && out.reorg_rewound_to.is_none(), "{out:?}");
    db.drop().await;
}

/// The cursor row's `(last_block_hash, checkpoint_block, checkpoint_hash)`.
async fn cursor_hashes(pool: &PgPool) -> (Option<String>, Option<i64>, Option<String>) {
    sqlx::query_as(
        "SELECT last_block_hash, checkpoint_block, checkpoint_hash FROM land_authz.index_cursor WHERE network = $1",
    )
    .bind(NETWORK_MAINNET)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_range_refuses_to_build_on_a_committed_block_the_chain_replaced() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let s = START;
    let chain = FakeChain::new(
        s + 200,
        vec![
            transfer(s + 10, 0, LAND, ZERO_ADDR, ALICE, TOKEN_37_55),
            account_grant(s + 160, 0, LAND, TOPIC_APPROVAL_FOR_ALL, BOB, DANA, true),
        ],
        1_000,
        1_000_000,
    );
    let url = serve(chain.clone()).await;
    let state = state_over(
        db.pool.clone(),
        Settings {
            rpc_url: Some(url),
            index_enabled: true,
            ..Settings::for_tests()
        },
    );
    let (_jobs, ctx) = job_ctx().await;
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published, "{out:?}");
    assert_eq!(
        account_leg(&db.pool, BOB, "approved_for_all").await,
        vec![DANA]
    );

    // The chain replaces the committed tail after this pass found the
    // cursor hash on it and before the next range's first read: the new
    // range's own bracket sees one fork throughout.
    chain.head.store(s + 300, Ordering::SeqCst);
    *chain.reorg_on_header.lock() = Some((s + 300, s + 150, vec![]));
    let error = indexer::run_pass(&state, &ctx).await.unwrap_err();
    assert!(
        format!("{error:#}").contains("changed since it was indexed"),
        "{error:#}"
    );
    let row = cursor(&db.pool, NETWORK_MAINNET).await.unwrap().unwrap();
    assert_eq!(
        row.last_block,
        (s + 200) as i64,
        "nothing is committed on top"
    );

    // The next pass finds the cursor hash gone, rewinds to the checkpoint
    // below the fork point and drops the abandoned grant.
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert_eq!(
        out.reorg_rewound_to,
        Some((s + 200 - indexer::CHECKPOINT_DEPTH_BLOCKS) as i64),
        "{out:?}"
    );
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published && out.reorg_rewound_to.is_none(), "{out:?}");
    assert_eq!(out.indexed_to, (s + 300) as i64);
    assert_eq!(
        account_leg(&db.pool, BOB, "approved_for_all").await,
        Vec::<String>::new()
    );
    assert_eq!(
        token_leg(&db.pool, TOKEN_37_55, "owner").await.as_deref(),
        Some(ALICE)
    );
    db.drop().await;
}

#[tokio::test]
async fn a_reorg_below_the_checkpoint_replays_from_the_start_block() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let (chain, total_logs) = fixture_chain();
    chain.push(transfer(START + 600, 0, LAND, ALICE, BOB, TOKEN_37_55));
    let url = serve(chain.clone()).await;
    let state = state_over(
        db.pool.clone(),
        Settings {
            rpc_url: Some(url),
            index_enabled: true,
            ..Settings::for_tests()
        },
    );
    let (_jobs, ctx) = job_ctx().await;
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published, "{out:?}");
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published && out.reorg_rewound_to.is_none(), "{out:?}");
    let checkpoint = START + 1_000 - indexer::CHECKPOINT_DEPTH_BLOCKS;
    assert_eq!(cursor_hashes(&db.pool).await.1, Some(checkpoint as i64));
    assert_eq!(
        token_leg(&db.pool, TOKEN_37_55, "owner").await.as_deref(),
        Some(BOB)
    );

    // The fork point is below the checkpoint: the chain no longer has the
    // checkpoint's hash, so no indexed block above the start is trusted.
    reorg_from(
        &chain,
        START + 600,
        vec![transfer(START + 600, 0, LAND, ALICE, CARL, TOKEN_37_55)],
    );
    chain.head.store(START + 1_005, Ordering::SeqCst);
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert_eq!(out.reorg_rewound_to, Some(START as i64 - 1), "{out:?}");
    assert_eq!(event_count(&db.pool).await, 0);
    assert_eq!(cursor_hashes(&db.pool).await, (None, None, None));
    let row = cursor(&db.pool, NETWORK_MAINNET).await.unwrap().unwrap();
    assert!(!index_ready(&row, Utc::now()));

    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published && out.reorg_rewound_to.is_none(), "{out:?}");
    assert_eq!(event_count(&db.pool).await, total_logs as i64 + 1);
    assert_eq!(
        token_leg(&db.pool, TOKEN_37_55, "owner").await.as_deref(),
        Some(CARL),
        "the canonical transfer below the old checkpoint is folded"
    );
    db.drop().await;
}

#[tokio::test]
async fn a_fork_change_while_a_range_is_read_commits_nothing_from_the_abandoned_fork() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    // No log in the range's last block: only the header bracket can tell
    // that the chain moved between the log read and the cursor's hash.
    let s = START;
    let chain = FakeChain::new(
        s + 200,
        vec![
            transfer(s + 10, 0, LAND, ZERO_ADDR, ALICE, TOKEN_37_55),
            add_land(s + 50, 0, "500", &land_token(2, 2)),
            account_grant(s + 60, 0, LAND, TOPIC_APPROVAL_FOR_ALL, BOB, DANA, true),
        ],
        1_000,
        1_000_000,
    );
    *chain.reorg_after_logs.lock() =
        Some((s + 50, vec![add_land(s + 50, 0, "600", &land_token(2, 2))]));
    let url = serve(chain.clone()).await;
    let state = state_over(
        db.pool.clone(),
        Settings {
            rpc_url: Some(url),
            index_enabled: true,
            ..Settings::for_tests()
        },
    );
    let (_jobs, ctx) = job_ctx().await;
    let error = indexer::run_pass(&state, &ctx).await.unwrap_err();
    assert!(format!("{error:#}").contains("changed while"), "{error:#}");
    assert_eq!(
        event_count(&db.pool).await,
        0,
        "the abandoned fork's logs are not committed"
    );

    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published && out.reorg_rewound_to.is_none(), "{out:?}");
    assert_eq!(event_count(&db.pool).await, 2);
    assert_eq!(
        estate_of(&db.pool, &land_token(2, 2)).await.as_deref(),
        Some("600")
    );
    assert_eq!(
        account_leg(&db.pool, BOB, "approved_for_all").await,
        Vec::<String>::new()
    );
    let row = cursor(&db.pool, NETWORK_MAINNET).await.unwrap().unwrap();
    assert_eq!(row.last_block, (s + 200) as i64);
    db.drop().await;
}

#[tokio::test]
async fn a_reorg_near_the_start_block_rewinds_to_it_and_drops_the_abandoned_estate_membership() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let s = START;
    let chain = FakeChain::new(
        s + 100,
        vec![
            transfer(s + 10, 0, LAND, ZERO_ADDR, ALICE, TOKEN_37_55),
            add_land(s + 100, 0, "500", &land_token(2, 2)),
        ],
        1_000,
        1_000_000,
    );
    let url = serve(chain.clone()).await;
    let state = state_over(
        db.pool.clone(),
        Settings {
            rpc_url: Some(url),
            index_enabled: true,
            ..Settings::for_tests()
        },
    );
    let (_jobs, ctx) = job_ctx().await;
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published, "{out:?}");
    assert_eq!(
        estate_of(&db.pool, &land_token(2, 2)).await.as_deref(),
        Some("500")
    );

    // The block holding the AddLand is replaced by one without it, less
    // than CHECKPOINT_DEPTH_BLOCKS above the start block (no checkpoint).
    reorg_from(&chain, s + 100, vec![]);
    chain.head.store(s + 105, Ordering::SeqCst);
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert_eq!(out.reorg_rewound_to, Some(s as i64 - 1), "{out:?}");
    let row = cursor(&db.pool, NETWORK_MAINNET).await.unwrap().unwrap();
    assert_eq!(
        row.last_block,
        s as i64 - 1,
        "never rewound before the start block"
    );
    assert_eq!(estate_of(&db.pool, &land_token(2, 2)).await, None);
    assert_eq!(event_count(&db.pool).await, 0);

    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published && out.reorg_rewound_to.is_none(), "{out:?}");
    assert_eq!(event_count(&db.pool).await, 1);
    assert_eq!(estate_of(&db.pool, &land_token(2, 2)).await, None);
    assert_eq!(
        token_leg(&db.pool, TOKEN_37_55, "owner").await.as_deref(),
        Some(ALICE)
    );
    db.drop().await;
}

#[tokio::test]
async fn a_full_replay_rebinds_a_cursor_indexed_from_other_registries() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let (chain, _) = fixture_chain();
    let url = serve(chain.clone()).await;
    let configured = |replay_from_block: Option<u64>| Settings {
        rpc_url: Some(url.clone()),
        index_enabled: true,
        requests_per_pass: 50,
        replay_from_block,
        ..Settings::for_tests()
    };
    let (_jobs, ctx) = job_ctx().await;

    // A published index of other registries (a testnet stack before a
    // redeploy), holding an estate link the configured estate registry never
    // made: LAND (37, 55) in estate 500, which that registry gives ALICE.
    const OLD_LAND: &str = "0x00000000000000000000000000000000000000aa";
    const OLD_ESTATE: &str = "0x00000000000000000000000000000000000000bb";
    let old = Settings {
        land_registry: OLD_LAND.into(),
        estate_registry: OLD_ESTATE.into(),
        ..configured(None)
    };
    let old_last = (START + 5_000) as i64;
    indexer::ensure_cursor(pool, &old).await.unwrap();
    sqlx::query(
        "UPDATE land_authz.index_cursor SET last_block = $2, folded_block = $2, \
         folded_at = timezone('UTC', now()), history_timestamps_ready = true WHERE network = $1",
    )
    .bind(NETWORK_MAINNET)
    .bind(old_last)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO land_authz.estate_land (land_token_id, estate_token_id, updated_block, updated_log) \
         VALUES ($1::numeric, 500, $2, 0)",
    )
    .bind(TOKEN_37_55)
    .bind(old_last - 1)
    .execute(pool)
    .await
    .unwrap();
    // A pass of the old registries synced that link's event and stopped
    // before its fold (it resumes below, after the rebind).
    insert(
        pool,
        &[AuthzEvent {
            token_address: OLD_ESTATE.to_string(),
            ..estate_ev(old_last - 1, 0, KIND_ADD_LAND, "500", TOKEN_37_55)
        }],
    )
    .await;
    let links = || async {
        sqlx::query_as::<_, (String, String)>(
            "SELECT land_token_id::text, estate_token_id::text FROM land_authz.estate_land ORDER BY 1",
        )
        .fetch_all(pool)
        .await
        .unwrap()
    };
    let kept = |why: &'static str| async move {
        let row = cursor(pool, NETWORK_MAINNET).await.unwrap().unwrap();
        assert_eq!(
            (
                row.land_registry.as_str(),
                row.estate_registry.as_str(),
                row.last_block
            ),
            (OLD_LAND, OLD_ESTATE, old_last),
            "{why}"
        );
        assert_eq!(links().await.len(), 1, "{why}");
    };

    // Without a replay, or with a partial one, the configured registries are
    // refused with the remedy named, and nothing is rewound or consumed.
    for replay_from_block in [None, Some(START + 100)] {
        let state = state_over(pool.clone(), configured(replay_from_block));
        let err = format!("{:#}", indexer::run_pass(&state, &ctx).await.unwrap_err());
        assert!(
            err.contains(&format!("LAND_AUTHZ_REPLAY_FROM_BLOCK={START}")),
            "{err}"
        );
        assert!(!state.replay_requested.load(Ordering::SeqCst));
        kept("a refused pass rewinds nothing").await;
    }

    // A full replay whose rewind fails is not consumed: the same state
    // retries it, and the failed write changed nothing.
    let full = state_over(pool.clone(), configured(Some(START)));
    sqlx::query(
        "CREATE FUNCTION land_authz.refuse_cursor_update() RETURNS trigger LANGUAGE plpgsql \
         AS $$ BEGIN RAISE EXCEPTION 'cursor write refused by the test'; END $$",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER refuse_cursor_update BEFORE UPDATE ON land_authz.index_cursor \
         FOR EACH ROW EXECUTE FUNCTION land_authz.refuse_cursor_update()",
    )
    .execute(pool)
    .await
    .unwrap();
    let err = format!("{:#}", indexer::run_pass(&full, &ctx).await.unwrap_err());
    assert!(err.contains("cursor write refused by the test"), "{err}");
    assert!(!full.replay_requested.load(Ordering::SeqCst));
    kept("the failed rewind changed nothing").await;
    sqlx::query("DROP TRIGGER refuse_cursor_update ON land_authz.index_cursor")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DROP FUNCTION land_authz.refuse_cursor_update()")
        .execute(pool)
        .await
        .unwrap();

    // The retry rebinds the cursor to the configured registries, re-reads
    // their log from the start and publishes; the old estate link is gone
    // and only the configured estate registry's own link is folded.
    let out = indexer::run_pass(&full, &ctx).await.unwrap();
    assert!(out.published, "{out:?}");
    assert!(full.replay_requested.load(Ordering::SeqCst));
    let row = cursor(pool, NETWORK_MAINNET).await.unwrap().unwrap();
    assert_eq!(
        (
            row.land_registry.as_str(),
            row.estate_registry.as_str(),
            row.last_block
        ),
        (LAND, ESTATE, (START + 1_000) as i64)
    );
    assert_eq!(links().await, vec![(land_token(2, 2), "500".to_string())]);
    assert_eq!(
        token_leg(pool, TOKEN_37_55, "owner").await.as_deref(),
        Some(ALICE)
    );
    // The decisions at LAND (37, 55), which ALICE holds directly; DANA
    // manages ALICE's estates, not her LAND. A stale link from it into estate
    // 500 would turn both into Unknown, locking the owner out.
    let at_37_55 = || async {
        let mut verdicts = Vec::new();
        for actor in [ALICE, DANA] {
            let decision = can_deploy(&full, (37, 55), actor).await.unwrap();
            assert!(
                matches!(decision.source, DecisionSource::Index { .. }),
                "{:?}",
                decision.source
            );
            verdicts.push(decision.verdict);
        }
        verdicts
    };
    let decisions = vec![Verdict::Granted(LandRightLeg::Owner), Verdict::Denied];
    assert_eq!(at_37_55().await, decisions);

    // The old pass resumes its fold: the cursor no longer names its
    // registries, so it writes nothing, publishes nothing, and the new
    // authorization stands.
    let stale = fold(pool, &old, None).await;
    assert_eq!(links().await, vec![(land_token(2, 2), "500".to_string())]);
    assert_eq!(at_37_55().await, decisions);
    assert!(matches!(stale, Err(sqlx::Error::RowNotFound)), "{stale:?}");
    assert!(!mark_folded(pool, &old, old_last as u64).await.unwrap());
    let row = cursor(pool, NETWORK_MAINNET).await.unwrap().unwrap();
    assert_eq!(row.folded_block, Some((START + 1_000) as i64));

    // A node still configured with the old registries (a rolling deploy)
    // never reads the published index as its own: its rights rows are of
    // the old registries, the estate links of the new one. Its LAND rights
    // are unavailable, and its status shows why.
    assert!(full.ready().await.is_some());
    let stale_reader = state_over(pool.clone(), old.clone());
    assert!(stale_reader.ready().await.is_none());
    let answer = can_deploy(&stale_reader, (37, 55), ALICE).await;
    assert!(matches!(answer, Err(Unavailable::NotReady)), "{answer:?}");
    let (_, _, body) = get_json(&router(stale_reader), "/lambdas/land-authz/status").await;
    assert_eq!(body["ready"], false);
    assert_eq!(
        (
            body["landRegistry"].as_str(),
            body["cursor"]["landRegistry"].as_str(),
            body["cursor"]["estateRegistry"].as_str(),
        ),
        (Some(OLD_LAND), Some(LAND), Some(ESTATE))
    );
    let (_, _, body) = get_json(&router(full.clone()), "/lambdas/land-authz/status").await;
    assert_eq!(body["ready"], true);
    db.drop().await;
}

/// The other order: an old registries' fold already running when a full
/// replay rebinds the cursor. Its transaction holds the cursor row, so the
/// rebind waits for it, and the links it wrote are deleted after it.
#[tokio::test]
async fn a_fold_in_flight_holds_the_rebind_until_it_commits_and_its_links_are_dropped() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let configured = Settings::for_tests();
    let old = Settings {
        land_registry: "0x00000000000000000000000000000000000000aa".into(),
        estate_registry: "0x00000000000000000000000000000000000000bb".into(),
        ..Settings::for_tests()
    };
    indexer::ensure_cursor(pool, &old).await.unwrap();
    insert(
        pool,
        &[AuthzEvent {
            token_address: old.estate_registry.clone(),
            ..estate_ev((START + 10) as i64, 0, KIND_ADD_LAND, "500", TOKEN_37_55)
        }],
    )
    .await;
    let links = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM land_authz.estate_land")
            .fetch_one(pool)
            .await
            .unwrap()
    };

    let mut folding = pool.begin().await.unwrap();
    let fold_pid = backend_pid(&mut folding).await;
    let counts = indexer::fold_in_tx(&mut folding, &old, None).await.unwrap();
    assert_eq!(counts.estate_lands, 1);
    // The cursor's ordinary writers do not wait on a running fold (one left
    // by a lost lease can run for many minutes).
    let advanced = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut conn = pool.acquire().await.unwrap();
        set_cursor(&mut conn, &old, None, (START + 20) as i64, None).await
    })
    .await;
    assert!(
        matches!(advanced, Ok(Ok(()))),
        "set_cursor waited on the fold: {advanced:?}"
    );
    let rebind = {
        let (pool, configured) = (pool.clone(), configured.clone());
        tokio::spawn(async move { begin_replay(&pool, &configured, START).await })
    };
    wait_until_blocked_by(pool, fold_pid).await;
    assert!(!rebind.is_finished(), "the rebind waits for the fold");
    folding.commit().await.unwrap();
    assert_eq!(rebind.await.unwrap().unwrap(), ReplayStart::Begun);

    // The rebind's deletion landed after the old link, and the old
    // registries can no longer fold.
    assert_eq!(links().await, 0);
    let row = cursor(pool, NETWORK_MAINNET).await.unwrap().unwrap();
    assert_eq!(
        (row.land_registry.as_str(), row.estate_registry.as_str()),
        (LAND, ESTATE)
    );
    let stale = fold(pool, &old, None).await;
    assert_eq!(links().await, 0);
    assert!(matches!(stale, Err(sqlx::Error::RowNotFound)), "{stale:?}");
    db.drop().await;
}

/// A request of a node still configured with the old registries that
/// checked readiness before a rebind, then stalled while the new registries
/// were rebound, folded and published, answers from the old registries'
/// coherent state when it resumes, never from their rights joined to the
/// new registries' estate links.
#[tokio::test]
async fn a_reader_that_checked_before_a_rebind_answers_from_its_registries_alone() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let (chain, _) = fixture_chain();
    let url = serve(chain.clone()).await;
    let configured = Settings {
        rpc_url: Some(url.clone()),
        index_enabled: true,
        requests_per_pass: 50,
        replay_from_block: Some(START),
        ..Settings::for_tests()
    };
    let old = Settings {
        land_registry: "0x00000000000000000000000000000000000000aa".into(),
        estate_registry: "0x00000000000000000000000000000000000000bb".into(),
        ..Settings::for_tests()
    };
    let (_jobs, ctx) = job_ctx().await;

    // The old registries' published index: CARL holds LAND (2, 2) directly,
    // and BOB holds their estate 500, which holds no LAND.
    indexer::ensure_cursor(pool, &old).await.unwrap();
    let old_block = (START + 10) as i64;
    insert(
        pool,
        &[
            AuthzEvent {
                token_address: old.land_registry.clone(),
                ..ev(
                    old_block - 2,
                    0,
                    KIND_TRANSFER,
                    Some(&land_token(2, 2)),
                    Some(CARL),
                    None,
                    None,
                )
            },
            AuthzEvent {
                token_address: old.estate_registry.clone(),
                ..ev(
                    old_block - 1,
                    0,
                    KIND_TRANSFER,
                    Some("500"),
                    Some(BOB),
                    None,
                    None,
                )
            },
        ],
    )
    .await;
    fold(pool, &old, None).await.unwrap();
    sqlx::query(
        "UPDATE land_authz.index_cursor SET last_block = $2, folded_block = $2, \
         folded_at = timezone('UTC', now()) WHERE network = $1",
    )
    .bind(NETWORK_MAINNET)
    .bind(old_block)
    .execute(pool)
    .await
    .unwrap();

    // The old node's request passes readiness and stalls there.
    let stale = state_over(pool.clone(), old.clone());
    let mut held = stale
        .ready_snapshot()
        .await
        .expect("the old registries' index is published");

    // Meanwhile the configured node rebinds, folds its registries (its
    // estate 500 holds LAND (2, 2)) and publishes.
    let full = state_over(pool.clone(), configured);
    let out = indexer::run_pass(&full, &ctx).await.unwrap();
    assert!(out.published, "{out:?}");

    // The stalled request resumes on its snapshot: CARL holds the LAND
    // directly, as the old registries say, and BOB holds nothing on it.
    let rights = stale
        .store()
        .deploy_rights_batch_on(&mut held.tx, &[(2, 2)])
        .await
        .unwrap()
        .pop()
        .flatten()
        .expect("the old registries' LAND (2, 2)");
    assert_eq!(
        (
            rights.subject.belongs_to_estate,
            rights.subject.owner.as_str()
        ),
        (false, CARL)
    );
    assert_eq!(
        rights.deploy_flags_for(CARL).granting_leg(),
        Some(LandRightLeg::Owner)
    );
    assert_eq!(rights.deploy_flags_for(BOB).granting_leg(), None);
    drop(held);

    // A new request of the old node is not ready, and the configured node
    // answers from its own registries.
    let answer = can_deploy(&stale, (2, 2), BOB).await;
    assert!(matches!(answer, Err(Unavailable::NotReady)), "{answer:?}");
    assert_eq!(
        can_deploy(&full, (2, 2), ALICE).await.unwrap().verdict,
        Verdict::Granted(LandRightLeg::Owner)
    );
    db.drop().await;
}

#[tokio::test]
async fn a_registry_switch_starts_the_new_log_at_its_start_and_a_partial_rewind_never_crosses_one()
{
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let configured = Settings::for_tests();
    let other = Settings {
        land_registry: "0x00000000000000000000000000000000000000aa".into(),
        estate_registry: "0x00000000000000000000000000000000000000bb".into(),
        ..Settings::for_tests()
    };
    let base = START as i64;
    let row = || async { cursor(pool, NETWORK_MAINNET).await.unwrap().unwrap() };
    let timestamps_ready = || async {
        sqlx::query_scalar::<_, bool>(
            "SELECT history_timestamps_ready FROM land_authz.index_cursor WHERE network = $1",
        )
        .bind(NETWORK_MAINNET)
        .fetch_one(pool)
        .await
        .unwrap()
    };

    // Another registries' cursor standing BEFORE the configured start: a
    // switch still starts the new log exactly at the start, owes the
    // timestamps again and drops the estate links.
    indexer::ensure_cursor(pool, &other).await.unwrap();
    sqlx::query(
        "UPDATE land_authz.index_cursor SET last_block = $2, history_timestamps_ready = true WHERE network = $1",
    )
    .bind(NETWORK_MAINNET)
    .bind(base - 50)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO land_authz.estate_land (land_token_id, estate_token_id, updated_block, updated_log) \
         VALUES ($1::numeric, 7, 1, 0)",
    )
    .bind(TOKEN_37_55)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        begin_replay(pool, &configured, START).await.unwrap(),
        ReplayStart::Begun
    );
    let r = row().await;
    assert_eq!(
        (
            r.land_registry.as_str(),
            r.estate_registry.as_str(),
            r.last_block,
            r.folded_block
        ),
        (LAND, ESTATE, base - 1, None)
    );
    assert!(r.full_replay_started);
    assert!(
        !timestamps_ready().await,
        "the new registries' timestamps are owed"
    );
    let estate_links: i64 = sqlx::query_scalar("SELECT count(*) FROM land_authz.estate_land")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(estate_links, 0);

    // On the same registries a rewind never moves the cursor forward, and the
    // timestamps already repaired stay so.
    sqlx::query("UPDATE land_authz.index_cursor SET history_timestamps_ready = true")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        begin_replay(pool, &configured, START + 95).await.unwrap(),
        ReplayStart::Begun
    );
    assert_eq!(
        row().await.last_block,
        base - 1,
        "a later rewind skips no block"
    );
    set(pool, base + 500).await;
    assert_eq!(
        begin_replay(pool, &configured, START + 95).await.unwrap(),
        ReplayStart::Begun
    );
    assert_eq!(
        row().await.last_block,
        base + 94,
        "a rewind goes back to the block asked"
    );
    assert!(timestamps_ready().await);

    // A partial rewind for other registries writes nothing.
    assert_eq!(
        begin_replay(pool, &other, START + 95).await.unwrap(),
        ReplayStart::Refused
    );
    let r = row().await;
    assert_eq!((r.land_registry.as_str(), r.last_block), (LAND, base + 94));

    // Nor can a pass for other registries advance or publish this cursor.
    let mut conn = pool.acquire().await.unwrap();
    assert!(matches!(
        set_cursor(&mut conn, &other, None, base + 900, None).await,
        Err(sqlx::Error::RowNotFound)
    ));
    drop(conn);
    assert!(!mark_folded(pool, &other, (base + 94) as u64).await.unwrap());
    assert_eq!(row().await.last_block, base + 94);
    db.drop().await;
}

/// Before the index is ready no source answers LAND rights: no subgraph
/// stands in for it. A write is refused (`Unavailable::NotReady`, which the
/// callers turn into a refusal), and every route answers the unavailable
/// envelope naming the index.
#[tokio::test]
async fn before_the_index_is_ready_nothing_answers_land_rights() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let state = state_over(db.pool.clone(), Settings::for_tests());
    let app = router(state.clone());

    assert!(matches!(
        can_deploy(&state, (1, 1), ALICE).await,
        Err(Unavailable::NotReady)
    ));
    assert!(matches!(
        owns_land_at(&state, BOB, &[(2, 2)]).await,
        Err(Unavailable::NotReady)
    ));
    for (method, path) in [
        (
            "GET",
            format!("/lambdas/users/{ALICE}/parcels/1/1/permissions"),
        ),
        ("POST", format!("/lambdas/users/{BOB}/parcels/permissions")),
        ("GET", "/lambdas/parcels/1/1/operators".to_string()),
        ("GET", format!("/lambdas/users/{ALICE}/lands-permissions")),
    ] {
        let (status, _, body) = if method == "POST" {
            post_json(&app, &path, json!({ "parcels": ["2,2", "3,3"] })).await
        } else {
            get_json(&app, &path).await
        };
        assert_eq!(
            (status, body["source"].as_str()),
            (StatusCode::SERVICE_UNAVAILABLE, Some("land-authz-index")),
            "{method} {path}: {body}"
        );
    }
    // An empty batch reads no row and still waits for the index.
    let (status, _, body) = post_json(
        &app,
        &format!("/lambdas/users/{BOB}/parcels/permissions"),
        json!({ "parcels": [] }),
    )
    .await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("land-authz-index")),
        "empty batch: {body}"
    );
    let (_, _, body) = get_json(&app, "/lambdas/land-authz/status").await;
    assert_eq!(body["ready"].as_bool(), Some(false));
    assert!(body.get("fallback").is_none(), "{body}");
    assert!(body["cursor"].is_null());
    db.drop().await;
}

#[tokio::test]
async fn spawn_jobs_attaches_the_indexer_only_when_enabled_with_an_rpc_url() {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://127.0.0.1:1/never")
        .unwrap();
    let jobs = Jobs::new();
    state_over(pool.clone(), Settings::for_tests()).spawn_jobs(&jobs);
    state_over(
        pool.clone(),
        Settings {
            index_enabled: true,
            ..Settings::for_tests()
        },
    )
    .spawn_jobs(&jobs);
    assert!(jobs.report().is_empty());
    let on = Settings {
        index_enabled: true,
        rpc_url: Some("https://rpc.example/x".into()),
        interval: std::time::Duration::from_secs(3600),
        ..Settings::for_tests()
    };
    state_over(pool, on).spawn_jobs(&jobs);
    assert_eq!(
        jobs.report()
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        vec!["land-authz-index"]
    );
    jobs.shutdown(std::time::Duration::from_secs(1)).await;
}

/// The real endpoint, two or three requests: the head and the first blocks
/// of the LAND registry's history decode with this decoder. Runs only with
/// `LAND_AUTHZ_LIVE_RPC_URL` (an https JSON-RPC endpoint to a public host).
#[tokio::test]
async fn live_rpc_reads_and_decodes_the_first_land_logs() {
    let Ok(url) = std::env::var("LAND_AUTHZ_LIVE_RPC_URL") else {
        eprintln!("skipping: LAND_AUTHZ_LIVE_RPC_URL not set");
        return;
    };
    let http = crate::http::Outbound::new(crate::http::HttpClientCfg::default()).unwrap();
    let settings = Settings::for_tests();
    let rpc = Rpc::at(&http, &url);
    let head = rpc.head_block().await.unwrap();
    assert!(head > START + 1_000_000, "head {head}");
    let (logs, reached, requests) = rpc
        .get_logs_matching(
            START,
            START + 20_000,
            &json!([settings.land_registry, settings.estate_registry]),
            &json!([ALL_TOPICS]),
        )
        .await
        .unwrap();
    assert!(
        reached >= START && requests <= 3,
        "reached {reached} in {requests} requests"
    );
    let events = indexer::decode_logs(&logs).unwrap();
    eprintln!(
        "live: {} logs in [{START}, {reached}] -> {} events, {requests} requests",
        logs.len(),
        events.len()
    );
    let rights_logs = logs
        .iter()
        .filter(|log| {
            !log.topics
                .first()
                .is_some_and(|t| crate::events::is_data_topic(t))
        })
        .count();
    assert_eq!(
        events.len(),
        rights_logs,
        "every log of the rights topics decodes"
    );
}

/// The grant follows the signed deployment time, across the complete scene
/// footprint. Approval churn is deliberately independent of ownership history.
#[tokio::test]
async fn scene_collaborators_require_known_current_ownership_history() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let settings = Settings::for_tests();
    let entity_time = chrono::DateTime::from_timestamp(Utc::now().timestamp() - 3600, 0)
        .unwrap()
        .naive_utc();
    let cutoff = entity_time.and_utc().timestamp() - 900;
    let parcel = land_token(1, 1);
    let other = land_token(2, 2);
    let mut initial = vec![
        ev(1, 0, KIND_TRANSFER, Some(&parcel), Some(ALICE), None, None),
        ev(1, 1, KIND_TRANSFER, Some(&other), Some(BOB), None, None),
    ];
    for event in &mut initial {
        event.block_time = cutoff - 1;
    }
    insert(pool, &initial).await;
    fold_all(pool).await;
    indexer::ensure_cursor(pool, &settings).await.unwrap();
    sqlx::query("UPDATE land_authz.index_cursor SET last_block = 100, folded_block = 100, folded_at = timezone('UTC', now()), full_replay_started = true, history_timestamps_ready = true")
        .execute(pool).await.unwrap();
    async fn allowed(pool: &PgPool, pointers: &[&str], at: chrono::NaiveDateTime) -> bool {
        sqlx::query_scalar("SELECT land_authz.scene_collaborators_current($1,$2,$3,$4,$5)")
            .bind(NETWORK_MAINNET)
            .bind(LAND)
            .bind(ESTATE)
            .bind(pointers)
            .bind(at)
            .fetch_one(pool)
            .await
            .unwrap()
    }
    assert!(allowed(pool, &["1,1", "2,2"], entity_time).await);
    for pointers in [
        vec![],
        vec!["nope"],
        vec!["1,1", "9,9"],
        vec!["2147483648,1"],
        vec!["01,1"],
    ] {
        assert!(!allowed(pool, &pointers, entity_time).await, "{pointers:?}");
    }
    assert!(
        !allowed(
            pool,
            &["1,1"],
            Utc::now().naive_utc() + chrono::Duration::minutes(1)
        )
        .await
    );
    for update in [
        "folded_at = timezone('UTC', now()) - interval '31 minutes'",
        "folded_at = timezone('UTC', now()) + interval '1 minute'",
        "folded_block = NULL",
        "full_replay_started = false",
        "history_timestamps_ready = false",
        "land_registry = 'wrong'",
        "estate_registry = 'wrong'",
        "network = 'ethereum-sepolia'",
    ] {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE land_authz.index_cursor SET {update}"
        )))
        .execute(&mut *tx)
        .await
        .unwrap();
        let grant: bool =
            sqlx::query_scalar("SELECT land_authz.scene_collaborators_current($1,$2,$3,$4,$5)")
                .bind(NETWORK_MAINNET)
                .bind(LAND)
                .bind(ESTATE)
                .bind(vec!["1,1"])
                .bind(entity_time)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert!(!grant, "{update}");
        tx.rollback().await.unwrap();
    }
    let mut approval = ev(2, 0, KIND_APPROVAL, Some(&parcel), None, Some(CARL), None);
    approval.block_time = cutoff + 10;
    insert(pool, &[approval]).await;
    fold_all(pool).await;
    assert!(
        allowed(pool, &["1,1"], entity_time).await,
        "approvals do not revoke"
    );
    let mut away = ev(3, 0, KIND_TRANSFER, Some(&other), Some(CARL), None, None);
    away.block_time = cutoff;
    insert(pool, &[away]).await;
    fold_all(pool).await;
    assert!(
        !allowed(pool, &["1,1", "2,2"], entity_time).await,
        "strict bound on every parcel"
    );
    let mut back = ev(4, 0, KIND_TRANSFER, Some(&other), Some(BOB), None, None);
    back.block_time = cutoff + 1;
    insert(pool, &[back]).await;
    fold_all(pool).await;
    assert!(
        !allowed(pool, &["2,2"], entity_time).await,
        "returning owner cannot revive deployment"
    );
    for bad_time in [0, -1, Utc::now().timestamp() + 60] {
        sqlx::query("UPDATE land_authz.authz_event SET block_time = $1 WHERE block_number = 1 AND log_index = 0")
            .bind(bad_time).execute(pool).await.unwrap();
        assert!(!allowed(pool, &["1,1"], entity_time).await);
    }
    sqlx::query("UPDATE land_authz.authz_event SET block_time = $1 WHERE block_number = 1 AND log_index = 0")
        .bind(cutoff - 1).execute(pool).await.unwrap();
    let mut estate_owner = ev(5, 0, KIND_TRANSFER, Some("42"), Some(ALICE), None, None);
    estate_owner.token_address = ESTATE.into();
    estate_owner.block_time = cutoff - 2;
    let mut membership = estate_ev(5, 1, KIND_ADD_LAND, "42", &parcel);
    membership.block_time = cutoff - 1;
    let mut escrow = ev(5, 2, KIND_TRANSFER, Some(&parcel), Some(ESTATE), None, None);
    escrow.block_time = cutoff - 1;
    insert(pool, &[estate_owner, membership, escrow]).await;
    fold_all(pool).await;
    assert!(allowed(pool, &["1,1"], entity_time).await);
    sqlx::query(
        "UPDATE land_authz.token_right SET owner = NULL WHERE token_address = $1 AND token_id = 42",
    )
    .bind(ESTATE)
    .execute(pool)
    .await
    .unwrap();
    assert!(
        !allowed(pool, &["1,1"], entity_time).await,
        "unknown estate owner"
    );
    fold_all(pool).await;
    let mut estate_transfer = ev(6, 0, KIND_TRANSFER, Some("42"), Some(BOB), None, None);
    estate_transfer.token_address = ESTATE.into();
    estate_transfer.block_time = cutoff;
    insert(pool, &[estate_transfer]).await;
    fold_all(pool).await;
    assert!(
        !allowed(pool, &["1,1"], entity_time).await,
        "estate transfer revokes"
    );
    let mut removed = estate_ev(7, 0, KIND_REMOVE_LAND, "42", &parcel);
    removed.block_time = cutoff;
    let mut released = ev(7, 1, KIND_TRANSFER, Some(&parcel), Some(ALICE), None, None);
    released.block_time = cutoff;
    insert(pool, &[removed, released]).await;
    fold_all(pool).await;
    assert!(
        !allowed(pool, &["1,1"], entity_time).await,
        "membership removal revokes"
    );
    assert!(
        allowed(pool, &["1,1"], entity_time + chrono::Duration::seconds(1)).await,
        "a later signed deployment can grant"
    );
    sqlx::query("DELETE FROM land_authz.authz_event WHERE token_address = $1 AND token_id = $2::numeric AND kind = 'transfer'")
        .bind(LAND).bind(&parcel).execute(pool).await.unwrap();
    assert!(
        !allowed(pool, &["1,1"], entity_time).await,
        "missing transfer never grants"
    );
    db.drop().await;
}

#[tokio::test]
async fn indexer_repairs_omitted_and_legacy_zero_timestamps_before_collaborator_eligibility() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let token = land_token(1, 1);
    let chain = FakeChain::new(
        START + 1,
        vec![transfer(START, 0, LAND, ZERO_ADDR, ALICE, &token)],
        100,
        u64::MAX,
    );
    chain.logs.lock()[0]
        .as_object_mut()
        .unwrap()
        .remove("blockTimestamp");
    let url = serve(chain.clone()).await;
    let mut settings = Settings::for_tests();
    settings.rpc_url = Some(url);
    let state = state_over(db.pool.clone(), settings);
    let (jobs, ctx) = job_ctx().await;
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published);
    let time: i64 = sqlx::query_scalar("SELECT block_time FROM land_authz.authz_event")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(time, 1_500_000_000 + START as i64 * 12);
    sqlx::query("UPDATE land_authz.authz_event SET block_time = 0")
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE land_authz.index_cursor SET history_timestamps_ready = false")
        .execute(&db.pool)
        .await
        .unwrap();
    chain.header_time.store(0, Ordering::SeqCst);
    chain.push(transfer(START + 2, 0, LAND, ALICE, BOB, &token));
    chain.head.store(START + 2, Ordering::SeqCst);
    let continued = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(
        continued.published && continued.events_written == 1,
        "ordinary indexing continues while historical timestamp repair fails"
    );
    assert_eq!(
        token_leg(&db.pool, &token, "owner").await.as_deref(),
        Some(BOB)
    );
    let rewrites = || async {
        sqlx::query_scalar::<_, i64>("SELECT rewrites FROM land_authz.index_cursor")
            .fetch_one(&db.pool)
            .await
            .unwrap()
    };
    let before = rewrites().await;
    chain.header_time.store(u64::MAX, Ordering::SeqCst);
    let repair = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(repair.published);
    assert!(
        rewrites().await > before,
        "the repair rewrote published times in place, and counts it in the same statement"
    );
    let ready: bool =
        sqlx::query_scalar("SELECT history_timestamps_ready FROM land_authz.index_cursor")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert!(
        ready,
        "the final repaired batch establishes readiness in the same pass"
    );
    let repaired: i64 = sqlx::query_scalar(
        "SELECT block_time FROM land_authz.authz_event ORDER BY block_number LIMIT 1",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(repaired, time);
    assert!(indexer::run_pass(&state, &ctx).await.unwrap().published);
    jobs.shutdown(std::time::Duration::from_secs(1)).await;
    db.drop().await;
}

#[tokio::test]
async fn timestamp_batches_bound_prefixes_and_minimum_budget_retries_make_progress() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let token = land_token(1, 1);
    let logs = (0..201)
        .map(|offset| transfer(START + offset, 0, LAND, ZERO_ADDR, ALICE, &token))
        .collect();
    let chain = FakeChain::new(START + 200, logs, 1000, u64::MAX);
    for log in chain.logs.lock().iter_mut() {
        log.as_object_mut().unwrap().remove("blockTimestamp");
    }
    let mut settings = Settings::for_tests();
    settings.rpc_url = Some(serve(chain.clone()).await);
    settings.requests_per_pass = 1; // Normalized to the useful minimum: two.
    let state = state_over(db.pool.clone(), settings);
    let (jobs, ctx) = job_ctx().await;
    for expected in [100, 200, 201] {
        let outcome = indexer::run_pass(&state, &ctx).await.unwrap();
        assert_eq!(outcome.requests, 2);
        assert_eq!(event_count(&db.pool).await, expected);
        assert_eq!(outcome.indexed_to, START as i64 + expected - 1);
        assert_eq!(outcome.published, expected == 201);
    }
    // A separate cursor rewind exercises provider range refusals with the
    // minimum budget. Narrowed in-memory retry hints retain useful progress.
    begin_replay(&db.pool, &state.settings, START)
        .await
        .unwrap();
    let refusing = FakeChain::new(
        START + 200,
        vec![transfer(START, 0, LAND, ZERO_ADDR, ALICE, &token)],
        1000,
        10,
    );
    refusing.logs.lock()[0]
        .as_object_mut()
        .unwrap()
        .remove("blockTimestamp");
    let mut retry_settings = state.settings.clone();
    retry_settings.rpc_url = Some(serve(refusing.clone()).await);
    let retry = state_over(db.pool.clone(), retry_settings);
    let mut progressed = false;
    for _ in 0..8 {
        let outcome = indexer::run_pass(&retry, &ctx).await.unwrap();
        assert!(outcome.requests <= 2);
        if outcome.indexed_to >= START as i64 {
            progressed = true;
            break;
        }
    }
    assert!(progressed, "refusal hints must survive budget pauses");
    jobs.shutdown(std::time::Duration::from_secs(1)).await;
    db.drop().await;
}

#[tokio::test]
async fn invalid_header_does_not_advance_the_cursor_or_persist_unknown_times() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let token = land_token(1, 1);
    let chain = FakeChain::new(
        START,
        vec![transfer(START, 0, LAND, ZERO_ADDR, ALICE, &token)],
        1000,
        u64::MAX,
    );
    chain.logs.lock()[0]
        .as_object_mut()
        .unwrap()
        .remove("blockTimestamp");
    chain.header_time.store(0, Ordering::SeqCst);
    let mut settings = Settings::for_tests();
    settings.rpc_url = Some(serve(chain.clone()).await);
    let state = state_over(db.pool.clone(), settings);
    let (jobs, ctx) = job_ctx().await;
    assert!(indexer::run_pass(&state, &ctx).await.unwrap().paused);
    assert_eq!(event_count(&db.pool).await, 0);
    assert_eq!(
        cursor(&db.pool, NETWORK_MAINNET)
            .await
            .unwrap()
            .unwrap()
            .last_block,
        START as i64 - 1
    );
    chain.header_time.store(u64::MAX, Ordering::SeqCst);
    chain.headers_missing.store(true, Ordering::SeqCst);
    assert!(indexer::run_pass(&state, &ctx).await.unwrap().paused);
    assert_eq!(event_count(&db.pool).await, 0);
    chain.headers_missing.store(false, Ordering::SeqCst);
    assert!(indexer::run_pass(&state, &ctx).await.unwrap().published);
    jobs.shutdown(std::time::Duration::from_secs(1)).await;
    db.drop().await;
}

#[tokio::test]
async fn timestamp_migration_preserves_existing_history_and_requires_repair() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    // Model a stamped database from before the additive timestamp repair gate.
    sqlx::raw_sql("DROP FUNCTION land_authz.scene_collaborators_current(text,text,text,text[],timestamp); DROP INDEX land_authz.authz_event_ownership_idx; DROP INDEX land_authz.authz_event_missing_time_idx; ALTER TABLE land_authz.index_cursor DROP COLUMN history_timestamps_ready; DELETE FROM meta.schema_steps WHERE step = '0011_land_history_timestamps';")
        .execute(&db.pool).await.unwrap();
    let mut event = ev(
        1,
        0,
        KIND_TRANSFER,
        Some(&land_token(1, 1)),
        Some(ALICE),
        None,
        None,
    );
    event.block_time = 0;
    insert(&db.pool, &[event]).await;
    indexer::ensure_cursor(&db.pool, &Settings::for_tests())
        .await
        .unwrap();
    crate::db::schema_migrate::migrate(&db.pool, crate::db::SCHEMA_SQL, crate::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    let (time, ready): (i64, bool) = sqlx::query_as("SELECT e.block_time, c.history_timestamps_ready FROM land_authz.authz_event e CROSS JOIN land_authz.index_cursor c")
        .fetch_one(&db.pool).await.unwrap();
    assert_eq!((time, ready), (0, false));
    let indexes: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_indexes WHERE schemaname = 'land_authz' AND indexname IN ('authz_event_ownership_idx', 'authz_event_missing_time_idx')").fetch_one(&db.pool).await.unwrap();
    assert_eq!(indexes, 2, "new indexes are added by the object pass");
    // Restarting migrate does not replay or discard the legacy history.
    crate::db::schema_migrate::migrate(&db.pool, crate::db::SCHEMA_SQL, crate::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    assert_eq!(event_count(&db.pool).await, 1);
    db.drop().await;
}

#[tokio::test]
async fn partial_and_rejected_header_batches_resume_with_the_minimum_budget() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let token = land_token(1, 1);
    let chain = FakeChain::new(
        START + 2,
        (0..3)
            .map(|i| transfer(START + i, 0, LAND, ZERO_ADDR, ALICE, &token))
            .collect(),
        1000,
        u64::MAX,
    );
    for log in chain.logs.lock().iter_mut() {
        log.as_object_mut().unwrap().remove("blockTimestamp");
    }
    chain.batch_limit.store(1, Ordering::SeqCst);
    let mut settings = Settings::for_tests();
    settings.requests_per_pass = 1;
    settings.rpc_url = Some(serve(chain.clone()).await);
    let state = state_over(db.pool.clone(), settings.clone());
    let (jobs, ctx) = job_ctx().await;
    for expected in 1..=3 {
        let out = indexer::run_pass(&state, &ctx).await.unwrap();
        assert!(out.requests <= 2);
        assert_eq!(out.indexed_to, START as i64 + expected - 1);
    }
    // A new endpoint rejects batches entirely. Its first attempt may pause,
    // but the next pass must spend its one header call on a single block.
    let rejected = FakeChain::new(
        START + 3,
        vec![transfer(START + 3, 0, LAND, ALICE, BOB, &token)],
        1000,
        u64::MAX,
    );
    rejected.reject_batches.store(true, Ordering::SeqCst);
    rejected.logs.lock()[0]
        .as_object_mut()
        .unwrap()
        .remove("blockTimestamp");
    settings.rpc_url = Some(serve(rejected).await);
    let resumed = state_over(db.pool.clone(), settings);
    assert!(indexer::run_pass(&resumed, &ctx).await.unwrap().paused);
    let out = indexer::run_pass(&resumed, &ctx).await.unwrap();
    assert!(out.published && out.requests <= 2);
    assert_eq!(out.indexed_to, START as i64 + 3);
    jobs.shutdown(std::time::Duration::from_secs(1)).await;
    db.drop().await;
}

/// A job context under a lease another process has since claimed: what a
/// pass still running after its lease moved holds.
async fn superseded_ctx(pool: &PgPool, name: &'static str) -> (Jobs, JobContext) {
    let namespace = format!("test-{}", uuid::Uuid::new_v4().simple());
    let jobs = Jobs::with_leases(
        pool.clone(),
        crate::jobs::LeaseSettings {
            namespace: namespace.clone(),
            ..Default::default()
        },
    );
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    jobs.spawn_leased(name, move |ctx: JobContext| {
        let tx = tx.clone();
        async move {
            let _ = tx.send(ctx.clone());
            ctx.cancel.cancelled().await;
            Ok(())
        }
    });
    let ctx = rx.recv().await.expect("the leased body ran");
    let claimed = sqlx::query(
        "UPDATE ops.job_lease_fence SET generation = generation + 1 WHERE namespace = $1 AND name = $2",
    )
    .bind(&namespace)
    .bind(name)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(claimed.rows_affected(), 1);
    (jobs, ctx)
}

/// A pass still running after another process took its lease commits no
/// range and no fold; the holder's pass then indexes and publishes.
#[tokio::test]
async fn a_pass_whose_lease_was_taken_commits_no_range_and_no_fold() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let token = format!("{}", 7);
    let chain = FakeChain::new(
        START + 5,
        vec![transfer(START + 3, 0, LAND, ALICE, BOB, &token)],
        1000,
        u64::MAX,
    );
    let mut settings = Settings::for_tests();
    settings.rpc_url = Some(serve(chain.clone()).await);
    let state = state_over(db.pool.clone(), settings.clone());
    let standing = indexer::ensure_cursor(&db.pool, &settings)
        .await
        .unwrap()
        .last_block;
    let events = async || -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM land_authz.authz_event")
            .fetch_one(&db.pool)
            .await
            .unwrap()
    };

    let (leased, stale) = superseded_ctx(&db.pool, "land-authz-index").await;
    let refused = format!("{:#}", indexer::run_pass(&state, &stale).await.unwrap_err());
    assert!(refused.contains("was taken again"), "{refused}");
    let row = indexer::cursor(&db.pool, &settings.network)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (row.last_block, row.folded_block),
        (standing, None),
        "nothing was committed"
    );
    assert_eq!(events().await, 0);

    // A fold of the stale pass alone is refused too: the cursor stands at
    // the target, so the pass goes straight to its fold.
    let mut conn = db.pool.acquire().await.unwrap();
    set_cursor(&mut conn, &settings, None, START as i64 + 5, None)
        .await
        .unwrap();
    drop(conn);
    let refused = format!("{:#}", indexer::run_pass(&state, &stale).await.unwrap_err());
    assert!(refused.contains("was taken again"), "{refused}");
    let row = indexer::cursor(&db.pool, &settings.network)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.folded_block, None, "no fold was published");
    let mut conn = db.pool.acquire().await.unwrap();
    set_cursor(&mut conn, &settings, None, standing, None)
        .await
        .unwrap();
    drop(conn);

    let (jobs, ctx) = job_ctx().await;
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(out.published && out.events_written == 1, "{out:?}");
    assert_eq!(out.indexed_to, START as i64 + 5);
    leased.shutdown(std::time::Duration::from_secs(5)).await;
    jobs.shutdown(std::time::Duration::from_secs(1)).await;
    db.drop().await;
}

/// A range is committed only on top of the block it was read after: a cursor
/// a replay or a reorg rewound, or another pass advanced, refuses it.
#[tokio::test]
async fn a_range_read_before_the_cursor_moved_does_not_advance_it() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let settings = Settings::for_tests();
    indexer::ensure_cursor(&db.pool, &settings).await.unwrap();
    let at = async || -> i64 {
        indexer::cursor(&db.pool, &settings.network)
            .await
            .unwrap()
            .unwrap()
            .last_block
    };
    let base = START as i64;
    let mut conn = db.pool.acquire().await.unwrap();
    set_cursor(&mut conn, &settings, None, base + 100, None)
        .await
        .unwrap();
    // The pass read 101..=120; meanwhile the cursor was rewound to 40.
    set_cursor(&mut conn, &settings, None, base + 40, None)
        .await
        .unwrap();
    assert!(matches!(
        set_cursor(&mut conn, &settings, Some(base + 100), base + 120, None).await,
        Err(sqlx::Error::RowNotFound)
    ));
    assert_eq!(at().await, base + 40);
    set_cursor(&mut conn, &settings, Some(base + 40), base + 60, None)
        .await
        .unwrap();
    assert_eq!(at().await, base + 60);
    drop(conn);
    db.drop().await;
}

/// One fold of a network at a time: a second waits for the first to end.
#[tokio::test]
async fn a_second_fold_waits_for_the_one_in_flight() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let settings = Settings::for_tests();
    indexer::ensure_cursor(&db.pool, &settings).await.unwrap();
    let mut first = db.pool.begin().await.unwrap();
    indexer::fold_in_tx(&mut first, &settings, None)
        .await
        .unwrap();
    let second = tokio::spawn({
        let (pool, settings) = (db.pool.clone(), settings.clone());
        async move { indexer::fold(&pool, &settings, None).await }
    });
    for attempt in 0.. {
        let queued: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND NOT granted \
               AND database = (SELECT oid FROM pg_database WHERE datname = current_database()))",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        if queued {
            break;
        }
        assert!(attempt < 1000, "the second fold never asked for the lock");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(!second.is_finished(), "the second fold waits");
    first.commit().await.unwrap();
    second.await.unwrap().unwrap();
    db.drop().await;
}

#[tokio::test]
async fn repair_uses_spare_batches_scopes_registries_and_never_starves_live_headers() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let token = land_token(1, 1);
    let mut history: Vec<AuthzEvent> = (0..205)
        .map(|i| {
            let mut event = ev(
                START as i64 + i,
                0,
                KIND_TRANSFER,
                Some(&token),
                Some(ALICE),
                None,
                None,
            );
            event.block_time = 0;
            event
        })
        .collect();
    let mut foreign = history[0].clone();
    foreign.block_number += 500;
    foreign.token_address = "0xffffffffffffffffffffffffffffffffffffffff".into();
    history.push(foreign);
    insert(&db.pool, &history).await;
    let chain = FakeChain::new(
        START + 205,
        vec![transfer(START + 205, 0, LAND, ALICE, BOB, &token)],
        1000,
        u64::MAX,
    );
    chain.logs.lock()[0]
        .as_object_mut()
        .unwrap()
        .remove("blockTimestamp");
    let mut settings = Settings::for_tests();
    settings.rpc_url = Some(serve(chain.clone()).await);
    settings.requests_per_pass = 1;
    indexer::ensure_cursor(&db.pool, &settings).await.unwrap();
    let mut conn = db.pool.acquire().await.unwrap();
    set_cursor(
        &mut conn,
        &Settings::for_tests(),
        None,
        START as i64 + 204,
        None,
    )
    .await
    .unwrap();
    drop(conn);
    let state = state_over(db.pool.clone(), settings.clone());
    let (jobs, ctx) = job_ctx().await;
    let live = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(live.published && live.requests == 2 && live.events_written == 1);
    let remaining: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM land_authz.authz_event WHERE block_time=0 AND token_address=$1",
    )
    .bind(LAND)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(remaining, 205, "live hydration reserves the minimum budget");
    chain.push(transfer(START + 206, 0, LAND, BOB, CARL, &token));
    chain
        .logs
        .lock()
        .last_mut()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("blockTimestamp");
    chain.head.store(START + 206, Ordering::SeqCst);
    let next_live = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(next_live.published && next_live.requests == 2 && next_live.events_written == 1);
    assert_eq!(next_live.indexed_to, START as i64 + 206);
    let remaining: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM land_authz.authz_event WHERE block_time=0 AND token_address=$1",
    )
    .bind(LAND)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        remaining, 205,
        "continued live traffic cannot be starved by the repair backlog"
    );
    settings.requests_per_pass = 8;
    let repair = state_over(db.pool.clone(), settings);
    let out = indexer::run_pass(&repair, &ctx).await.unwrap();
    assert_eq!(out.requests, 3, "all three repair batches fit this pass");
    let ready: bool =
        sqlx::query_scalar("SELECT history_timestamps_ready FROM land_authz.index_cursor")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert!(ready);
    let remaining: i64 =
        sqlx::query_scalar("SELECT count(*) FROM land_authz.authz_event WHERE block_time=0")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        remaining, 1,
        "another registry's history is neither repaired nor trusted"
    );
    jobs.shutdown(std::time::Duration::from_secs(1)).await;
    db.drop().await;
}

#[tokio::test]
async fn header_identity_and_clock_tolerance_are_enforced_before_cursor_advance() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let token = land_token(1, 1);
    let chain = FakeChain::new(
        START,
        vec![transfer(START, 0, LAND, ZERO_ADDR, ALICE, &token)],
        1000,
        u64::MAX,
    );
    chain.logs.lock()[0]
        .as_object_mut()
        .unwrap()
        .remove("blockTimestamp");
    chain.logs.lock()[0]["blockHash"] = json!(format!("0x{:064x}", START + 1));
    let mut settings = Settings::for_tests();
    settings.rpc_url = Some(serve(chain.clone()).await);
    let state = state_over(db.pool.clone(), settings);
    let (jobs, ctx) = job_ctx().await;
    assert!(indexer::run_pass(&state, &ctx).await.unwrap().paused);
    assert_eq!(event_count(&db.pool).await, 0);
    chain.logs.lock()[0]["blockHash"] = json!(format!("0x{START:064x}"));
    chain
        .header_time
        .store((Utc::now().timestamp() + 120) as u64, Ordering::SeqCst);
    assert!(indexer::run_pass(&state, &ctx).await.unwrap().paused);
    chain
        .header_time
        .store((Utc::now().timestamp() + 30) as u64, Ordering::SeqCst);
    assert!(indexer::run_pass(&state, &ctx).await.unwrap().published);
    let at: bool = sqlx::query_scalar("SELECT folded_at BETWEEN timezone('UTC',now())-interval '5 seconds' AND timezone('UTC',now()) FROM land_authz.index_cursor").fetch_one(&db.pool).await.unwrap();
    assert!(at, "publish timestamps use the database clock");
    jobs.shutdown(std::time::Duration::from_secs(1)).await;
    db.drop().await;
}

#[tokio::test]
async fn published_history_survives_unrelated_ingest_and_revokes_pending_subject_changes() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let entity_time = chrono::DateTime::from_timestamp(Utc::now().timestamp() - 3600, 0)
        .unwrap()
        .naive_utc();
    let cutoff = entity_time.and_utc().timestamp() - 900;
    let token = land_token(1, 1);
    let mut parcel = ev(1, 0, KIND_TRANSFER, Some(&token), Some(ESTATE), None, None);
    parcel.block_time = cutoff - 100;
    let mut estate = ev(2, 0, KIND_TRANSFER, Some("42"), Some(ALICE), None, None);
    estate.token_address = ESTATE.into();
    estate.block_time = cutoff - 100;
    let mut membership = estate_ev(3, 0, KIND_ADD_LAND, "42", &token);
    membership.block_time = cutoff - 100;
    insert(pool, &[parcel, estate, membership]).await;
    fold_all(pool).await;
    indexer::ensure_cursor(pool, &Settings::for_tests())
        .await
        .unwrap();
    sqlx::query("UPDATE land_authz.index_cursor SET last_block=100, folded_block=100, folded_at=timezone('UTC',now())-interval '29 minutes', history_timestamps_ready=true")
        .execute(pool).await.unwrap();
    async fn allowed(pool: &PgPool, at: chrono::NaiveDateTime) -> bool {
        sqlx::query_scalar(
            "SELECT land_authz.scene_collaborators_current($1,$2,$3,ARRAY['1,1'],$4)",
        )
        .bind(NETWORK_MAINNET)
        .bind(LAND)
        .bind(ESTATE)
        .bind(at)
        .fetch_one(pool)
        .await
        .unwrap()
    }
    assert!(allowed(pool, entity_time).await);
    // Existing databases already have this function: the additive migration
    // must replace its body, not rely on missing-object creation.
    sqlx::raw_sql("CREATE OR REPLACE FUNCTION land_authz.scene_collaborators_current(configured_network text, configured_land text, configured_estate text, pointers text[], entity_timestamp timestamp without time zone) RETURNS boolean LANGUAGE sql STABLE AS $$ SELECT false $$; DELETE FROM meta.schema_steps WHERE step='0012_land_history_published_readiness';")
        .execute(pool).await.unwrap();
    assert!(!allowed(pool, entity_time).await);
    crate::db::schema_migrate::migrate(pool, crate::db::SCHEMA_SQL, crate::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    assert!(
        allowed(pool, entity_time).await,
        "0012 replaces the already-installed function"
    );
    let mut approval = ev(101, 0, KIND_APPROVAL, Some(&token), None, Some(CARL), None);
    approval.block_time = cutoff + 1;
    insert(pool, &[approval]).await;
    sqlx::query("UPDATE land_authz.index_cursor SET last_block=101")
        .execute(pool)
        .await
        .unwrap();
    assert!(
        allowed(pool, entity_time).await,
        "unfolded approvals do not cause a blanket outage"
    );
    sqlx::query(
        "UPDATE land_authz.index_cursor SET folded_at=timezone('UTC',now())-interval '31 minutes'",
    )
    .execute(pool)
    .await
    .unwrap();
    assert!(
        !allowed(pool, entity_time).await,
        "the published snapshot still expires"
    );
    sqlx::query("UPDATE land_authz.index_cursor SET folded_at=timezone('UTC',now())")
        .execute(pool)
        .await
        .unwrap();
    // Isolate membership history: no paired LAND transfer accompanies these
    // events, so a passing result cannot come from the LAND-transfer check.
    let mut removed = estate_ev(102, 0, KIND_REMOVE_LAND, "42", &token);
    removed.block_time = cutoff - 10;
    insert(pool, &[removed]).await;
    sqlx::query("UPDATE land_authz.index_cursor SET last_block=102")
        .execute(pool)
        .await
        .unwrap();
    assert!(
        !allowed(pool, entity_time).await,
        "pending removal cannot use stale membership"
    );
    let mut new_estate = ev(103, 0, KIND_TRANSFER, Some("43"), Some(BOB), None, None);
    new_estate.token_address = ESTATE.into();
    new_estate.block_time = cutoff - 10;
    let mut added = estate_ev(103, 1, KIND_ADD_LAND, "43", &token);
    added.block_time = cutoff - 10;
    insert(pool, &[new_estate, added]).await;
    sqlx::query("UPDATE land_authz.index_cursor SET last_block=103")
        .execute(pool)
        .await
        .unwrap();
    assert!(
        !allowed(pool, entity_time).await,
        "pending addition cannot hide the new estate subject"
    );
    fold_all(pool).await;
    assert!(
        !allowed(pool, entity_time).await,
        "fold commit alone is not publication"
    );
    mark_folded(pool, &Settings::for_tests(), 103)
        .await
        .unwrap();
    assert!(allowed(pool, entity_time).await);
    let mut recent_membership = estate_ev(104, 0, KIND_ADD_LAND, "43", &token);
    recent_membership.block_time = cutoff;
    insert(pool, &[recent_membership]).await;
    sqlx::query("UPDATE land_authz.index_cursor SET last_block=104")
        .execute(pool)
        .await
        .unwrap();
    fold_all(pool).await;
    mark_folded(pool, &Settings::for_tests(), 104)
        .await
        .unwrap();
    assert!(
        !allowed(pool, entity_time).await,
        "membership timestamp independently revokes at the strict boundary"
    );
    sqlx::query("UPDATE land_authz.authz_event SET block_time=$1 WHERE block_number=104")
        .bind(cutoff - 1)
        .execute(pool)
        .await
        .unwrap();
    assert!(allowed(pool, entity_time).await);
    let mut transferred = ev(105, 0, KIND_TRANSFER, Some("43"), Some(CARL), None, None);
    transferred.token_address = ESTATE.into();
    transferred.block_time = cutoff - 1;
    insert(pool, &[transferred]).await;
    sqlx::query("UPDATE land_authz.index_cursor SET last_block=105")
        .execute(pool)
        .await
        .unwrap();
    assert!(
        !allowed(pool, entity_time).await,
        "even an old timestamp cannot bypass the pending estate transfer fence"
    );
    fold_all(pool).await;
    mark_folded(pool, &Settings::for_tests(), 105)
        .await
        .unwrap();
    assert!(allowed(pool, entity_time).await);
    let mut transferred = ev(
        106,
        0,
        KIND_TRANSFER,
        Some(&token),
        Some(ESTATE),
        None,
        None,
    );
    transferred.block_time = cutoff - 1;
    insert(pool, &[transferred]).await;
    sqlx::query("UPDATE land_authz.index_cursor SET last_block=106")
        .execute(pool)
        .await
        .unwrap();
    assert!(
        !allowed(pool, entity_time).await,
        "pending LAND transfer fails closed before folding"
    );
    db.drop().await;
}

#[test]
fn land_index_retry_waits_fit_inside_the_public_fold_window() {
    let schedule = index_schedule(Duration::from_secs(240));
    let after_two_failures =
        schedule.interval + schedule.wait_after_failure(1) + schedule.wait_after_failure(2);
    assert_eq!(
        LAMBDAS_FOLD_WINDOW.to_std().unwrap() - after_two_failures,
        Duration::from_secs(60)
    );
    assert_eq!(schedule.wait_after_failure(10), Duration::from_secs(150));
}

#[tokio::test]
async fn readiness_and_status_use_database_freshness_boundaries() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let settings = Settings::for_tests();
    indexer::ensure_cursor(&db.pool, &settings).await.unwrap();
    sqlx::query("UPDATE land_authz.index_cursor SET last_block=100, folded_block=100, folded_at=timezone('UTC',now())").execute(&db.pool).await.unwrap();
    assert!(
        indexer::ready_cursor(&db.pool, NETWORK_MAINNET, LAND, ESTATE)
            .await
            .is_some()
    );
    seed_rights(&db.pool).await;
    let state = state_over(db.pool.clone(), settings);
    assert!(state.ready().await.is_some());
    let app = router(state.clone());
    let (_, _, body) = get_json(&app, "/lambdas/land-authz/status").await;
    assert_eq!(body["ready"], true);
    assert!(
        body["cursor"]["foldAgeSecs"]
            .as_i64()
            .is_some_and(|age| (0..5).contains(&age))
    );
    sqlx::query(
        "UPDATE land_authz.index_cursor SET folded_at=timezone('UTC',now())+interval '1 minute'",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    assert!(
        indexer::ready_cursor(&db.pool, NETWORK_MAINNET, LAND, ESTATE)
            .await
            .is_none()
    );
    assert!(state.ready().await.is_none());
    let (_, _, body) = get_json(&app, "/lambdas/land-authz/status").await;
    assert_eq!(body["ready"], false);
    assert!(body["cursor"]["foldAgeSecs"].as_i64().unwrap() < 0);
    for (minutes, expected) in [(9, true), (11, false), (31, false)] {
        sqlx::query("UPDATE land_authz.index_cursor SET folded_at=timezone('UTC',now())-make_interval(mins=>$1)").bind(minutes).execute(&db.pool).await.unwrap();
        assert_eq!(
            indexer::ready_cursor(&db.pool, NETWORK_MAINNET, LAND, ESTATE)
                .await
                .is_some(),
            minutes < 30
        );
        assert_eq!(state.ready().await.is_some(), minutes < 30);
        let (_, _, body) = get_json(&app, "/lambdas/land-authz/status").await;
        assert_eq!(body["ready"], expected);
        assert_eq!(body["readyWindowSecs"], 600);
        assert!(body["cursor"]["foldAgeSecs"].as_i64().unwrap() >= minutes as i64 * 60);
        let (status, _, _) = get_json(&app, "/lambdas/parcels/1/2/operators").await;
        assert_eq!(
            status,
            if expected {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::SERVICE_UNAVAILABLE
            }
        );
    }
    sqlx::query("UPDATE land_authz.index_cursor SET folded_at = timezone('UTC',now()) - interval '11 minutes'")
        .execute(&db.pool).await.unwrap();
    let actor = DANA;
    let decision = can_deploy(&state, (1, 1), actor).await.unwrap();
    assert_eq!(
        decision.verdict,
        Verdict::Granted(LandRightLeg::UpdateManager)
    );
    let (status, headers, body) = post_json(
        &app,
        &format!("/lambdas/users/{actor}/parcels/permissions"),
        json!({ "parcels": ["1,1"] }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[crate::routes::SOURCE_HEADER], "land-authz-index");
    assert_eq!(body["elements"][0]["permissions"]["updateManager"], true);
    db.drop().await;
}

/// The public LAND routes read folds up to ten minutes old; past that they
/// answer the unavailable envelope (no subgraph stands in) until the next
/// fold publishes.
#[tokio::test]
async fn public_land_routes_answer_the_envelope_once_the_fold_expires() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let settings = Settings::for_tests();
    indexer::ensure_cursor(&db.pool, &settings).await.unwrap();
    sqlx::query(
        "UPDATE land_authz.index_cursor SET last_block=100, folded_block=100, folded_at=timezone('UTC',now())",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    seed_rights(&db.pool).await;
    let app = router(state_over(db.pool.clone(), settings));
    let operators = "/lambdas/parcels/1/1/operators";
    let permissions = format!("/lambdas/users/{ALICE}/parcels/1/1/permissions");
    let lands = format!("/lambdas/users/{DANA}/lands-permissions");

    let (status, _, body) = get_json(&app, operators).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["owner"], BOB);
    let (status, headers, body) = get_json(&app, &permissions).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[SOURCE_HEADER], "land-authz-index");
    assert_eq!(body["owner"], false);
    let (status, _, body) = get_json(&app, &lands).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["elements"][0]["x"], "3");

    sqlx::query(
        "UPDATE land_authz.index_cursor SET folded_at=timezone('UTC',now())-interval '11 minutes'",
    )
    .execute(&db.pool)
    .await
    .unwrap();

    for path in [operators.to_string(), permissions, lands] {
        let (status, _, body) = get_json(&app, &path).await;
        assert_eq!(
            (status, body["source"].as_str()),
            (StatusCode::SERVICE_UNAVAILABLE, Some("land-authz-index")),
            "{path}: {body}"
        );
    }
    db.drop().await;
}

#[tokio::test]
async fn transient_partial_batches_recover_without_restarting_the_indexer() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let token = land_token(1, 1);
    let chain = FakeChain::new(
        START + 200,
        (0..201)
            .map(|i| transfer(START + i, 0, LAND, ZERO_ADDR, ALICE, &token))
            .collect(),
        1000,
        u64::MAX,
    );
    for log in chain.logs.lock().iter_mut() {
        log.as_object_mut().unwrap().remove("blockTimestamp");
    }
    chain.batch_limit.store(1, Ordering::SeqCst);
    let mut settings = Settings::for_tests();
    settings.rpc_url = Some(serve(chain.clone()).await);
    settings.requests_per_pass = 1;
    let state = state_over(db.pool.clone(), settings);
    let (jobs, ctx) = job_ctx().await;
    assert_eq!(
        indexer::run_pass(&state, &ctx)
            .await
            .unwrap()
            .events_written,
        1
    );
    chain.batch_limit.store(usize::MAX, Ordering::SeqCst);
    for _ in 0..indexer::HEADER_BATCH_RETRY_FETCHES {
        let out = indexer::run_pass(&state, &ctx).await.unwrap();
        assert_eq!(
            out.events_written, 1,
            "fallback still progresses at the minimum budget"
        );
        assert_eq!(out.requests, 2);
    }
    let recovered = indexer::run_pass(&state, &ctx).await.unwrap();
    assert_eq!(recovered.events_written, HEADER_BATCH);
    assert_eq!(
        recovered.requests, 2,
        "batch throughput recovers on the same state"
    );
    jobs.shutdown(std::time::Duration::from_secs(1)).await;
    db.drop().await;
}

#[tokio::test]
async fn unordered_headers_and_logs_commit_only_before_the_earliest_missing_or_mismatched_block() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let token = land_token(1, 1);
    let chain = FakeChain::new(
        START + 2,
        (0..3)
            .map(|i| transfer(START + i, 0, LAND, ZERO_ADDR, ALICE, &token))
            .collect(),
        1000,
        u64::MAX,
    );
    for log in chain.logs.lock().iter_mut() {
        log.as_object_mut().unwrap().remove("blockTimestamp");
    }
    chain.batch_reverse.store(true, Ordering::SeqCst);
    chain.logs_reverse.store(true, Ordering::SeqCst);
    chain.logs.lock()[1]["blockHash"] = json!(format!("0x{:064x}", START + 99));
    let mut settings = Settings::for_tests();
    settings.rpc_url = Some(serve(chain.clone()).await);
    settings.requests_per_pass = 1;
    let state = state_over(db.pool.clone(), settings);
    let (jobs, ctx) = job_ctx().await;
    let prefix = indexer::run_pass(&state, &ctx).await.unwrap();
    assert_eq!(
        (prefix.indexed_to, prefix.events_written),
        (START as i64, 1)
    );
    assert_eq!(
        event_count(&db.pool).await,
        1,
        "valid blocks after the mismatch cannot leap over it"
    );
    chain.logs.lock()[1]["blockHash"] = json!(format!("0x{:064x}", START + 1));
    chain.batch_omit.store(START + 1, Ordering::SeqCst);
    let missing = indexer::run_pass(&state, &ctx).await.unwrap();
    assert_eq!(
        (missing.indexed_to, missing.events_written),
        (START as i64, 0)
    );
    assert_eq!(event_count(&db.pool).await, 1);
    chain.batch_omit.store(u64::MAX, Ordering::SeqCst);
    let resumed = indexer::run_pass(&state, &ctx).await.unwrap();
    assert_eq!(
        (resumed.indexed_to, resumed.events_written),
        (START as i64 + 1, 1)
    );
    assert!(indexer::run_pass(&state, &ctx).await.unwrap().published);
    assert_eq!(event_count(&db.pool).await, 3);
    jobs.shutdown(std::time::Duration::from_secs(1)).await;
    db.drop().await;
}

#[tokio::test]
async fn slow_repair_publishes_first_and_keeps_committed_chunks_on_cancel_or_deadline() {
    for cancel in [true, false] {
        let Some(db) = ScratchDb::create().await else {
            return;
        };
        let token = land_token(1, 1);
        let history: Vec<AuthzEvent> = (0..205)
            .map(|i| {
                let mut event = ev(
                    START as i64 + i,
                    0,
                    KIND_TRANSFER,
                    Some(&token),
                    Some(ALICE),
                    None,
                    None,
                );
                event.block_time = 0;
                event
            })
            .collect();
        insert(&db.pool, &history).await;
        let chain = FakeChain::new(
            START + 205,
            vec![transfer(START + 205, 0, LAND, ALICE, BOB, &token)],
            1000,
            u64::MAX,
        );
        chain.header_block_from.store(START + 100, Ordering::SeqCst);
        // Only the legacy repair waits; the cursor-block headers answer.
        chain
            .header_block_until
            .store(START + 200, Ordering::SeqCst);
        let mut settings = Settings::for_tests();
        settings.rpc_url = Some(serve(chain.clone()).await);
        settings.requests_per_pass = 8;
        indexer::ensure_cursor(&db.pool, &settings).await.unwrap();
        sqlx::query("UPDATE land_authz.index_cursor SET last_block=$1")
            .bind(START as i64 + 204)
            .execute(&db.pool)
            .await
            .unwrap();
        let state = state_over(db.pool.clone(), settings);
        let (jobs, ctx) = job_ctx().await;
        let task_state = state.clone();
        let task_ctx = ctx.clone();
        let task = tokio::spawn(async move { indexer::run_pass(&task_state, &task_ctx).await });
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            chain.header_started.notified(),
        )
        .await
        .unwrap();
        let published = indexer::ready_cursor(&db.pool, NETWORK_MAINNET, LAND, ESTATE)
            .await
            .unwrap();
        assert_eq!(
            published.folded_block,
            Some(START as i64 + 205),
            "publication is visible while repair is blocked"
        );
        assert_eq!(
            token_leg(&db.pool, &token, "owner").await.as_deref(),
            Some(BOB)
        );
        if cancel {
            ctx.cancel.cancel();
        } else {
            tokio::time::pause();
            tokio::time::advance(
                indexer::LEGACY_REPAIR_TIME_LIMIT + std::time::Duration::from_secs(1),
            )
            .await;
            tokio::time::resume();
        }
        let out = tokio::time::timeout(std::time::Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(out.published && out.requests <= 8);
        assert_eq!(out.paused, cancel);
        let remaining: i64 =
            sqlx::query_scalar("SELECT count(*) FROM land_authz.authz_event WHERE block_time=0")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(
            remaining, 105,
            "the first repaired chunk survives interruption"
        );
        let ready: bool =
            sqlx::query_scalar("SELECT history_timestamps_ready FROM land_authz.index_cursor")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert!(!ready, "partial history must not enable collaborators");
        chain.header_release.notify_waiters();
        jobs.shutdown(std::time::Duration::from_secs(1)).await;
        db.drop().await;
    }
}

async fn backend_pid(conn: &mut sqlx::PgConnection) -> i32 {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(conn)
        .await
        .unwrap()
}

/// Until a backend of `pool` waits on a lock `holder` (a backend pid) holds.
async fn wait_until_blocked_by(pool: &PgPool, holder: i32) {
    for _ in 0..500 {
        let blocked: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))",
        )
        .bind(holder)
        .fetch_one(pool)
        .await
        .unwrap();
        if blocked {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("nothing waited on backend {holder}");
}

/// What the lock-timeout tests wait instead of the production five seconds.
const SHORT_LOCK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

/// A fold of the old registries left running (by a lost lease, say) holds
/// their cursor row: a switch waits for it at most `rebind_lock_timeout`,
/// then defers without writing, and the pass ends without an error, so it
/// is retried at the next interval, not after the error backoff. A rewind
/// on the same registries never waits for the fold.
#[tokio::test]
async fn a_switch_defers_behind_a_fold_left_running_and_a_same_registries_rewind_never_waits() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let configured = Settings {
        // Never asked: a deferred replay ends the pass before any request.
        rpc_url: Some("http://127.0.0.1:9".into()),
        index_enabled: true,
        replay_from_block: Some(START),
        rebind_lock_timeout: SHORT_LOCK_TIMEOUT,
        ..Settings::for_tests()
    };
    let old = Settings {
        land_registry: "0x00000000000000000000000000000000000000aa".into(),
        estate_registry: "0x00000000000000000000000000000000000000bb".into(),
        ..Settings::for_tests()
    };
    let (_jobs, ctx) = job_ctx().await;
    indexer::ensure_cursor(pool, &old).await.unwrap();
    insert(
        pool,
        &[AuthzEvent {
            token_address: old.estate_registry.clone(),
            ..estate_ev((START + 10) as i64, 0, KIND_ADD_LAND, "500", TOKEN_37_55)
        }],
    )
    .await;
    let links = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM land_authz.estate_land")
            .fetch_one(pool)
            .await
            .unwrap()
    };
    let registries = || async {
        let row = cursor(pool, NETWORK_MAINNET).await.unwrap().unwrap();
        (row.land_registry, row.estate_registry)
    };
    let old_registries = (old.land_registry.clone(), old.estate_registry.clone());

    let mut folding = pool.begin().await.unwrap();
    indexer::fold_in_tx(&mut folding, &old, None).await.unwrap();

    // A rewind on the same registries completes beside it.
    let rewound = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        begin_replay(pool, &old, START + 5),
    )
    .await;
    assert!(
        matches!(rewound, Ok(Ok(ReplayStart::Begun))),
        "the rewind waited on the fold: {rewound:?}"
    );

    // The switch gives up after the lock timeout and writes nothing.
    let asked = std::time::Instant::now();
    assert_eq!(
        begin_replay(pool, &configured, START).await.unwrap(),
        ReplayStart::Deferred
    );
    // It waited out the lock timeout (no other branch deferred it at once),
    // and no longer than that.
    let waited = asked.elapsed();
    assert!(
        waited >= SHORT_LOCK_TIMEOUT && waited < std::time::Duration::from_secs(30),
        "{waited:?}"
    );
    assert_eq!(registries().await, old_registries);

    // A pass asked for that switch ends without an error and keeps the
    // replay requested.
    let state = state_over(pool.clone(), configured.clone());
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(!out.published && out.folded.is_none(), "{out:?}");
    assert!(!state.replay_requested.load(Ordering::SeqCst));
    assert_eq!(registries().await, old_registries);

    // Once the fold commits, its link stands, and the switch goes through.
    folding.commit().await.unwrap();
    assert_eq!(links().await, 1);
    assert_eq!(
        begin_replay(pool, &configured, START).await.unwrap(),
        ReplayStart::Begun
    );
    assert_eq!(
        registries().await,
        (
            configured.land_registry.clone(),
            configured.estate_registry.clone()
        )
    );
    assert_eq!(links().await, 0);
    db.drop().await;
}

/// A rewind on the same registries takes no lock, so a switch can commit
/// between its read and its write: the write then matches no row of its
/// registries, and the switch, links deleted, is never undone.
#[tokio::test]
async fn a_same_registries_rewind_never_undoes_a_switch_committed_under_it() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let configured = Settings::for_tests();
    let other = (
        "0x00000000000000000000000000000000000000aa",
        "0x00000000000000000000000000000000000000bb",
    );
    indexer::ensure_cursor(pool, &configured).await.unwrap();

    let mut switching = pool.begin().await.unwrap();
    let switch_pid = backend_pid(&mut switching).await;
    sqlx::query(
        "UPDATE land_authz.index_cursor SET land_registry = $2, estate_registry = $3 WHERE network = $1",
    )
    .bind(NETWORK_MAINNET)
    .bind(other.0)
    .bind(other.1)
    .execute(&mut *switching)
    .await
    .unwrap();
    let rewind = {
        let (pool, configured) = (pool.clone(), configured.clone());
        tokio::spawn(async move { begin_replay(&pool, &configured, START + 95).await })
    };
    wait_until_blocked_by(pool, switch_pid).await;
    switching.commit().await.unwrap();
    assert_eq!(rewind.await.unwrap().unwrap(), ReplayStart::Deferred);
    let row = cursor(pool, NETWORK_MAINNET).await.unwrap().unwrap();
    assert_eq!(
        (row.land_registry.as_str(), row.estate_registry.as_str()),
        other
    );
    db.drop().await;
}

/// `estate_land` holds one network's links (it is keyed by the LAND token
/// alone), so a switch refuses to run beside another network's cursor,
/// whose links it would delete; the pass names why.
#[tokio::test]
async fn a_switch_refuses_a_database_shared_with_another_network() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let configured = Settings {
        rpc_url: Some("http://127.0.0.1:9".into()),
        index_enabled: true,
        replay_from_block: Some(START),
        ..Settings::for_tests()
    };
    let old = Settings {
        land_registry: "0x00000000000000000000000000000000000000aa".into(),
        estate_registry: "0x00000000000000000000000000000000000000bb".into(),
        ..Settings::for_tests()
    };
    let (_jobs, ctx) = job_ctx().await;
    indexer::ensure_cursor(pool, &old).await.unwrap();
    sqlx::query(
        "INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, full_replay_started) \
         VALUES ($1, $2, $3, 1, false)",
    )
    .bind(NETWORK_SEPOLIA)
    .bind("0x00000000000000000000000000000000000000cc")
    .bind("0x00000000000000000000000000000000000000dd")
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO land_authz.estate_land (land_token_id, estate_token_id, updated_block, updated_log) \
         VALUES ($1::numeric, 7, 1, 0)",
    )
    .bind(TOKEN_37_55)
    .execute(pool)
    .await
    .unwrap();

    assert_eq!(
        begin_replay(pool, &configured, START).await.unwrap(),
        ReplayStart::SharedDatabase {
            other: NETWORK_SEPOLIA.to_string()
        }
    );
    let state = state_over(pool.clone(), configured.clone());
    let refused = indexer::run_pass(&state, &ctx).await.unwrap_err();
    assert!(
        format!("{refused:#}").contains("shares this database"),
        "{refused:#}"
    );
    assert!(!state.replay_requested.load(Ordering::SeqCst));
    let row = cursor(pool, NETWORK_MAINNET).await.unwrap().unwrap();
    assert_eq!(row.land_registry, old.land_registry);
    let links: i64 = sqlx::query_scalar("SELECT count(*) FROM land_authz.estate_land")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(links, 1, "the other network's links are kept");
    db.drop().await;
}

/// The networks whose cursor this database holds, in order.
async fn cursor_networks(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar("SELECT network FROM land_authz.index_cursor ORDER BY network")
        .fetch_all(pool)
        .await
        .unwrap()
}

/// Until a backend of this test's database waits on an advisory lock.
async fn wait_until_an_advisory_lock_is_awaited(pool: &PgPool) {
    for _ in 0..500 {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock' AND wait_event = 'advisory')",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if waiting {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("nothing waited on an advisory lock");
}

/// A switch admitted to the database, and still waiting on the old
/// registries' fold, holds the admission: another network's cursor created
/// meanwhile waits for it, then is refused, so the switch never deletes a
/// link of a network that joined under it.
#[tokio::test]
async fn a_network_created_while_a_switch_waits_is_refused_once_the_switch_lands() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let configured = Settings::for_tests();
    let old = Settings {
        land_registry: "0x00000000000000000000000000000000000000aa".into(),
        estate_registry: "0x00000000000000000000000000000000000000bb".into(),
        ..Settings::for_tests()
    };
    let sepolia = Settings::for_network("sepolia", None).unwrap();
    indexer::ensure_cursor(pool, &old).await.unwrap();
    insert(
        pool,
        &[AuthzEvent {
            token_address: old.estate_registry.clone(),
            ..estate_ev((START + 10) as i64, 0, KIND_ADD_LAND, "500", TOKEN_37_55)
        }],
    )
    .await;

    let mut folding = pool.begin().await.unwrap();
    let fold_pid = backend_pid(&mut folding).await;
    indexer::fold_in_tx(&mut folding, &old, None).await.unwrap();
    let switch = {
        let (pool, configured) = (pool.clone(), configured.clone());
        tokio::spawn(async move { begin_replay(&pool, &configured, START).await })
    };
    wait_until_blocked_by(pool, fold_pid).await;
    let create = {
        let (pool, sepolia) = (pool.clone(), sepolia.clone());
        tokio::spawn(async move { indexer::ensure_cursor(&pool, &sepolia).await })
    };
    wait_until_an_advisory_lock_is_awaited(pool).await;
    assert!(!create.is_finished(), "the creation waits on the switch");

    folding.commit().await.unwrap();
    assert_eq!(switch.await.unwrap().unwrap(), ReplayStart::Begun);
    let refused = create.await.unwrap().unwrap_err();
    assert!(
        format!("{refused:#}").contains("shares this database"),
        "{refused:#}"
    );
    assert_eq!(
        cursor_networks(pool).await,
        vec![NETWORK_MAINNET.to_string()]
    );
    let row = cursor(pool, NETWORK_MAINNET).await.unwrap().unwrap();
    assert_eq!(row.land_registry, configured.land_registry);
    db.drop().await;
}

/// Two networks creating the first cursor of an empty database: whichever
/// is admitted first holds it, and the other, whether through
/// `ensure_cursor` or a replay that would create it, is refused.
#[tokio::test]
async fn the_first_cursor_of_an_empty_database_admits_one_network() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let configured = Settings::for_tests();
    let sepolia = Settings::for_network("sepolia", None).unwrap();

    // Mainnet's creation is admitted and holds the admission until it commits.
    let mut creating = pool.begin().await.unwrap();
    let creating_pid = backend_pid(&mut creating).await;
    assert_eq!(
        indexer::admit_network(&mut creating, NETWORK_MAINNET, indexer::REBIND_LOCK_TIMEOUT)
            .await
            .unwrap(),
        None
    );
    sqlx::query(
        "INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, full_replay_started) \
         VALUES ($1, $2, $3, $4, true)",
    )
    .bind(NETWORK_MAINNET)
    .bind(&configured.land_registry)
    .bind(&configured.estate_registry)
    .bind(START as i64 - 1)
    .execute(&mut *creating)
    .await
    .unwrap();

    let create = {
        let (pool, sepolia) = (pool.clone(), sepolia.clone());
        tokio::spawn(async move { indexer::ensure_cursor(&pool, &sepolia).await })
    };
    let replay = {
        let (pool, sepolia) = (pool.clone(), sepolia.clone());
        tokio::spawn(async move { begin_replay(&pool, &sepolia, sepolia.start_block).await })
    };
    wait_until_blocked_by(pool, creating_pid).await;
    creating.commit().await.unwrap();

    let refused = create.await.unwrap().unwrap_err();
    assert!(
        format!("{refused:#}").contains("shares this database"),
        "{refused:#}"
    );
    assert_eq!(
        replay.await.unwrap().unwrap(),
        ReplayStart::SharedDatabase {
            other: NETWORK_MAINNET.to_string()
        }
    );
    assert_eq!(
        cursor_networks(pool).await,
        vec![NETWORK_MAINNET.to_string()]
    );
    db.drop().await;
}

/// A pass whose network has no cursor yet waits on another pass's
/// admission at most the lock timeout, then ends without an error (no
/// error backoff), and creates the cursor once the admission is free.
#[tokio::test]
async fn a_pass_whose_new_cursor_waits_on_the_admission_ends_without_an_error() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let configured = Settings {
        // Never asked: the pass ends before any request.
        rpc_url: Some("http://127.0.0.1:9".into()),
        index_enabled: true,
        rebind_lock_timeout: SHORT_LOCK_TIMEOUT,
        ..Settings::for_tests()
    };
    let (_jobs, ctx) = job_ctx().await;
    let mut admitting = pool.begin().await.unwrap();
    assert_eq!(
        indexer::admit_network(
            &mut admitting,
            NETWORK_MAINNET,
            indexer::REBIND_LOCK_TIMEOUT
        )
        .await
        .unwrap(),
        None
    );

    let state = state_over(pool.clone(), configured.clone());
    let out = indexer::run_pass(&state, &ctx).await.unwrap();
    assert!(!out.published && out.folded.is_none(), "{out:?}");
    assert!(cursor(pool, NETWORK_MAINNET).await.unwrap().is_none());

    admitting.rollback().await.unwrap();
    let row = indexer::ensure_cursor(pool, &configured).await.unwrap();
    assert_eq!(row.land_registry, configured.land_registry);
    db.drop().await;
}

/// Two nodes overlapping after a lost lease both ask for the same switch.
/// The second, admitted after the first committed, finds the cursor already
/// of its registries under the row lock: it begins the replay without a
/// second rewind, and keeps the links the first one's replay rebuilt.
#[tokio::test]
async fn a_switch_another_pass_already_made_is_begun_without_a_second_rewind() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let configured = Settings::for_tests();
    let old = Settings {
        land_registry: "0x00000000000000000000000000000000000000aa".into(),
        estate_registry: "0x00000000000000000000000000000000000000bb".into(),
        ..Settings::for_tests()
    };
    indexer::ensure_cursor(pool, &old).await.unwrap();
    let progressed = (START + 50) as i64;

    // The first node is admitted and switches: the cursor of the configured
    // registries, its replay already past its start, and a link of theirs.
    let mut first = pool.begin().await.unwrap();
    let first_pid = backend_pid(&mut first).await;
    assert_eq!(
        indexer::admit_network(&mut first, NETWORK_MAINNET, indexer::REBIND_LOCK_TIMEOUT)
            .await
            .unwrap(),
        None
    );
    sqlx::query(
        "UPDATE land_authz.index_cursor SET land_registry = $2, estate_registry = $3, last_block = $4, \
         folded_block = NULL, folded_at = NULL, full_replay_started = true WHERE network = $1",
    )
    .bind(NETWORK_MAINNET)
    .bind(&configured.land_registry)
    .bind(&configured.estate_registry)
    .bind(progressed)
    .execute(&mut *first)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO land_authz.estate_land (land_token_id, estate_token_id, updated_block, updated_log) \
         VALUES ($1::numeric, 7, 1, 0)",
    )
    .bind(TOKEN_37_55)
    .execute(&mut *first)
    .await
    .unwrap();

    // The second node read the old registries and waits for the admission.
    let second = {
        let (pool, configured) = (pool.clone(), configured.clone());
        tokio::spawn(async move { begin_replay(&pool, &configured, START).await })
    };
    wait_until_blocked_by(pool, first_pid).await;
    first.commit().await.unwrap();
    assert_eq!(second.await.unwrap().unwrap(), ReplayStart::Begun);

    let row = cursor(pool, NETWORK_MAINNET).await.unwrap().unwrap();
    assert_eq!(
        (row.land_registry.as_str(), row.last_block),
        (configured.land_registry.as_str(), progressed),
        "no second rewind"
    );
    let links: i64 = sqlx::query_scalar("SELECT count(*) FROM land_authz.estate_land")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(links, 1, "the first replay's link is kept");
    db.drop().await;
}

/// A lock timeout on the replay's write, not only on its admission or the
/// cursor row, defers it: here the cursor it creates waits behind another
/// writer's uncommitted row of the same network.
#[tokio::test]
async fn a_replay_whose_write_waits_past_the_lock_timeout_defers() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let configured = Settings {
        rebind_lock_timeout: SHORT_LOCK_TIMEOUT,
        ..Settings::for_tests()
    };
    let mut writer = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, full_replay_started) \
         VALUES ($1, $2, $3, $4, true)",
    )
    .bind(NETWORK_MAINNET)
    .bind(&configured.land_registry)
    .bind(&configured.estate_registry)
    .bind(START as i64 - 1)
    .execute(&mut *writer)
    .await
    .unwrap();

    let asked = std::time::Instant::now();
    assert_eq!(
        begin_replay(pool, &configured, START).await.unwrap(),
        ReplayStart::Deferred
    );
    assert!(
        asked.elapsed() >= SHORT_LOCK_TIMEOUT,
        "{:?}",
        asked.elapsed()
    );
    writer.rollback().await.unwrap();
    assert!(cursor(pool, NETWORK_MAINNET).await.unwrap().is_none());
    db.drop().await;
}

/// The same publication can answer one reader after another reader's
/// deadline. PostgreSQL fixes now() at transaction start, so the writer and
/// all three checks see exactly the same age, even at an inclusive boundary.
#[tokio::test]
async fn an_empty_walk_preserves_each_readers_own_publication_window() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let state = state_over(pool.clone(), Settings::for_tests());
    let token = land_token(3, 4);
    let minted = ev(10, 0, KIND_TRANSFER, Some(&token), Some(ALICE), None, None);
    insert(pool, &[minted]).await;
    fold_all(pool).await;
    let mut tx = pool.begin().await.unwrap();
    for last_block in [10_i64, 15] {
        for age in [-1_i32, 0, 329, 330, 331, 599, 600, 601, 1799, 1800, 1801] {
            sqlx::query(
                "UPDATE land_authz.index_cursor SET last_block = $1, folded_block = 10, \
                 folded_at = timezone('UTC', now()) - $2::integer * interval '1 second', \
                 history_timestamps_ready = true",
            )
            .bind(last_block)
            .bind(age)
            .execute(&mut *tx)
            .await
            .unwrap();
            let observation = indexer::cursor_observed(&mut *tx, NETWORK_MAINNET)
                .await
                .unwrap()
                .unwrap();
            assert!(!observation.events_past_fold);
            let public =
                indexer::observation_ready_within(&observation, LAND, ESTATE, LAMBDAS_FOLD_WINDOW);
            let deploy = indexer::observation_ready(&observation, LAND, ESTATE);
            let reward = state
                .holds_role_on(&mut tx, &[(3, 4)], ALICE, chrono::Duration::minutes(5))
                .await
                .unwrap();
            assert_eq!(
                (public, deploy, reward),
                (
                    (0..=600).contains(&age),
                    (0..=1800).contains(&age),
                    (0..=330).contains(&age).then_some(true),
                ),
                "walked through {last_block}, publication age {age}s"
            );
        }
    }
    tx.rollback().await.unwrap();
    db.drop().await;
}

/// A pass commits its walk before it folds and publishes. While no
/// authorization event lies past the published fold, that fold is every
/// token's current state, so LAND answers keep coming from it; an event past
/// it withdraws them until the next publish.
#[tokio::test]
async fn a_walk_past_the_fold_without_authorization_events_keeps_answering() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let state = state_over(pool.clone(), Settings::for_tests());
    let app = router(state.clone());
    sqlx::query("INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, folded_block, folded_at, full_replay_started) VALUES ($1, $2, $3, 100, 100, timezone('UTC', now()), true)")
        .bind(NETWORK_MAINNET).bind(LAND).bind(ESTATE)
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO land_authz.token_right (token_address, token_id, x, y, owner, updated_block, updated_log) VALUES ($1, $2::numeric, 1, 1, $3, 90, 0)")
        .bind(LAND).bind(land_token(1, 1)).bind(ALICE)
        .execute(pool).await.unwrap();
    let operators = "/lambdas/parcels/1/1/operators";

    // The walk moved on with nothing to fold.
    sqlx::query("UPDATE land_authz.index_cursor SET last_block = 105")
        .execute(pool)
        .await
        .unwrap();
    assert!(matches!(
        can_deploy(&state, (1, 1), ALICE).await,
        Ok(Decision {
            verdict: Verdict::Granted(_),
            ..
        })
    ));
    let (status, _, _) = get_json(&app, operators).await;
    assert_eq!(status, StatusCode::OK);

    // A walked transfer the fold has not seen yet.
    sqlx::query("INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) VALUES (103, 0, 0, $1, 'transfer', $2::numeric, $3)")
        .bind(LAND).bind(land_token(1, 1)).bind(BOB)
        .execute(pool).await.unwrap();
    assert!(matches!(
        can_deploy(&state, (1, 1), ALICE).await,
        Err(Unavailable::NotReady)
    ));
    let (status, _, body) = get_json(&app, operators).await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("land-authz-index"))
    );

    // Published at the walk's head: it answers again.
    sqlx::query(
        "UPDATE land_authz.index_cursor SET folded_block = 105, folded_at = timezone('UTC', now())",
    )
    .execute(pool)
    .await
    .unwrap();
    assert!(can_deploy(&state, (1, 1), ALICE).await.is_ok());
    db.drop().await;
}

/// The publication check reads the log's newest event, not the log. Its
/// answer in each state: no cursor; an empty log, folded or not; events and
/// no fold yet; a fold at the newest event, with another event at the same
/// block; an event past the fold. A caught-up fold over a long log costs a
/// few buffers: the newest event's index probe and the cursor's row.
#[tokio::test]
async fn the_publication_check_reads_only_the_newest_event() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let past = || async {
        crate::indexer::cursor_observed(pool, NETWORK_MAINNET)
            .await
            .unwrap()
            .map(|o| o.events_past_fold)
    };
    let fold = |block: Option<i64>| async move {
        sqlx::query("UPDATE land_authz.index_cursor SET folded_block = $1")
            .bind(block)
            .execute(pool)
            .await
            .unwrap();
    };
    assert_eq!(past().await, None, "no cursor");
    sqlx::query("INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, full_replay_started) VALUES ($1, $2, $3, 20000, true)")
        .bind(NETWORK_MAINNET).bind(LAND).bind(ESTATE)
        .execute(pool).await.unwrap();
    assert_eq!(past().await, Some(false), "an empty log, never folded");
    fold(Some(5)).await;
    assert_eq!(past().await, Some(false), "an empty log, folded");
    sqlx::query("INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) SELECT g, 0, g, $1, 'transfer', g::numeric, $2 FROM generate_series(1, 20000) g")
        .bind(LAND).bind(ALICE)
        .execute(pool).await.unwrap();
    fold(None).await;
    assert_eq!(past().await, Some(true), "events, never folded");
    fold(Some(20_000)).await;
    assert_eq!(past().await, Some(false), "folded at the newest event");
    sqlx::query("INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) VALUES (20000, 1, 20000, $1, 'transfer', 1, $2)")
        .bind(LAND).bind(ALICE)
        .execute(pool).await.unwrap();
    assert_eq!(
        past().await,
        Some(false),
        "another event at the folded block"
    );
    sqlx::raw_sql("VACUUM ANALYZE land_authz.authz_event, land_authz.index_cursor")
        .execute(pool)
        .await
        .unwrap();
    let plan: serde_json::Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {}",
        crate::indexer::cursor_observed_sql()
    )))
    .bind(NETWORK_MAINNET)
    .fetch_one(pool)
    .await
    .unwrap();
    let root = &plan[0]["Plan"];
    // Both counters must be in the plan: a missing one is not a zero.
    let counter = |name: &str| {
        root[name]
            .as_u64()
            .unwrap_or_else(|| panic!("the plan reports {name}: {plan}"))
    };
    let buffers = counter("Shared Hit Blocks") + counter("Shared Read Blocks");
    assert!(
        buffers <= 12,
        "a caught-up check over 20,001 events reads the newest one: {buffers} buffers, {plan}"
    );
    fold(Some(19_999)).await;
    assert_eq!(past().await, Some(true), "an event past the fold");
    db.drop().await;
}

/// Step 0132 adds the rights' time columns without rewriting the table: the
/// relation keeps its file, the rows written before it keep their rights and
/// read NULLs, and a second migrate applies nothing.
#[tokio::test]
async fn the_token_time_step_adds_its_columns_without_a_rewrite() {
    use crate::db::scratch::{OwnedDatabase, Schema};
    let Some(db) = OwnedDatabase::new("land_time_step", Schema::Full, 4).await else {
        return;
    };
    let pool = &db.pool;
    sqlx::raw_sql(
        "ALTER TABLE land_authz.token_right DROP COLUMN updated_time, DROP COLUMN updated_time_block; \
         DELETE FROM meta.schema_steps WHERE step = '0132_land_authz_token_right_time';",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO land_authz.token_right (token_address, token_id, owner, updated_block, updated_log) \
         SELECT $1, g, $2, 100 + g, 0 FROM generate_series(1, 50) g",
    )
    .bind(LAND)
    .bind(ALICE)
    .execute(pool)
    .await
    .unwrap();
    let file = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT pg_relation_filenode('land_authz.token_right')::bigint",
        )
        .fetch_one(pool)
    };
    let before = file().await.unwrap();
    let done =
        crate::db::schema_migrate::migrate(pool, crate::db::SCHEMA_SQL, crate::db::MIGRATIONS_SQL)
            .await
            .unwrap();
    assert_eq!(done.steps, ["0132_land_authz_token_right_time"]);
    assert_eq!(file().await.unwrap(), before, "the step rewrites no row");
    let rows: (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), count(updated_time), count(updated_time_block) FROM land_authz.token_right \
         WHERE owner = $1 AND updated_block = 100 + token_id",
    )
    .bind(ALICE)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(rows, (50, 0, 0));
    let again =
        crate::db::schema_migrate::migrate(pool, crate::db::SCHEMA_SQL, crate::db::MIGRATIONS_SQL)
            .await
            .unwrap();
    assert!(again.steps.is_empty(), "{:?}", again.steps);
    assert_eq!(file().await.unwrap(), before);
    db.drop().await;
}

/// The fold stores each right's event time with its position. The fill walks
/// the table in batches of [`indexer::TOKEN_TIME_FILL_BATCH`] keys and stores
/// the time of the rows that lack their position's: the rows written before
/// step 0132 and a row an older binary moved. It leaves a row whose event has
/// no time, resumes from its last key, stops at its deadline, and once it has
/// reached the end runs no batch in the same process. A new process walks
/// again and writes nothing.
#[tokio::test]
async fn token_times_are_stored_by_the_fold_and_filled_in_batches() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    const TOKENS: i64 = 2_500;
    // One mint a token, block 100 + token, time 12 per block; token 7's
    // event has no time yet.
    sqlx::query(
        "INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) \
         SELECT 100 + g, 0, CASE WHEN g = 7 THEN 0 ELSE (100 + g) * 12 END, $1, 'transfer', g, $2 \
         FROM generate_series(1, $3) g",
    )
    .bind(LAND)
    .bind(ALICE)
    .bind(TOKENS)
    .execute(pool)
    .await
    .unwrap();
    fold_all(pool).await;
    let stored = || {
        sqlx::query_as::<_, (i64, i64, i64)>(
            "SELECT count(*) FILTER (WHERE updated_time_block = updated_block AND updated_time = updated_block * 12), \
                    count(*) FILTER (WHERE updated_time_block = updated_block AND updated_time = 0), \
                    count(*) FILTER (WHERE updated_time_block IS DISTINCT FROM updated_block) \
             FROM land_authz.token_right",
        )
        .fetch_one(pool)
    };
    assert_eq!(
        stored().await.unwrap(),
        (TOKENS - 1, 1, 0),
        "the fold stores each event's time, 0 included"
    );
    // A later transfer moves token 1: the fold's update stores the new
    // event's time with the new position.
    insert(
        pool,
        &[ev(
            3_000,
            0,
            KIND_TRANSFER,
            Some("1"),
            Some(BOB),
            None,
            None,
        )],
    )
    .await;
    fold(pool, &Settings::for_tests(), Some(2_600))
        .await
        .unwrap();
    let moved: (i64, Option<i64>, Option<i64>) = sqlx::query_as(
        "SELECT updated_block, updated_time, updated_time_block FROM land_authz.token_right WHERE token_id = 1",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(moved, (3_000, Some(36_000), Some(3_000)));
    assert_eq!(stored().await.unwrap(), (TOKENS - 1, 1, 0));

    // As the step leaves the rows, and token 9 moved by an older binary past
    // its stored time.
    sqlx::query("UPDATE land_authz.token_right SET updated_time = NULL, updated_time_block = NULL")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE land_authz.token_right SET updated_time = 5, updated_time_block = 50 WHERE token_id = 9")
        .execute(pool)
        .await
        .unwrap();
    let state = state_over(pool.clone(), Settings::for_tests());
    let far = || tokio::time::Instant::now() + std::time::Duration::from_secs(120);

    // A spent deadline runs no batch.
    let none = indexer::fill_token_times(&state, tokio::time::Instant::now())
        .await
        .unwrap();
    assert_eq!(none, indexer::TokenTimeFillPass::default());

    // Resumed past token 1,000: only the keys after it.
    state.token_time_fill.lock().after = Some((LAND.to_owned(), "1000".to_owned()));
    let rest = indexer::fill_token_times(&state, far()).await.unwrap();
    assert_eq!((rest.batches, rest.filled, rest.done), (2, 1_500, true));
    assert_eq!(stored().await.unwrap(), (TOKENS - 1_000, 0, 1_000));

    // Done in this process: no batch. A new process walks from the start,
    // fills the first 1,000 but token 7, and leaves token 7 to its event.
    assert_eq!(
        indexer::fill_token_times(&state, far()).await.unwrap(),
        indexer::TokenTimeFillPass::default()
    );
    let restarted = state_over(pool.clone(), Settings::for_tests());
    let walk = indexer::fill_token_times(&restarted, far()).await.unwrap();
    assert_eq!((walk.batches, walk.filled, walk.done), (3, 999, true));
    assert_eq!(stored().await.unwrap(), (TOKENS - 1, 0, 1));
    let unfilled: (Option<i64>, Option<i64>) = sqlx::query_as(
        "SELECT updated_time, updated_time_block FROM land_authz.token_right WHERE token_id = 7",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        unfilled,
        (None, None),
        "an event without a time fills nothing"
    );

    // Once the repair sets the event's time, a new process fills it; the
    // others match nothing.
    sqlx::query("UPDATE land_authz.authz_event SET block_time = 107 * 12 WHERE token_id = 7")
        .execute(pool)
        .await
        .unwrap();
    let again = state_over(pool.clone(), Settings::for_tests());
    let walk = indexer::fill_token_times(&again, far()).await.unwrap();
    assert_eq!((walk.batches, walk.filled, walk.done), (3, 1, true));
    assert_eq!(stored().await.unwrap(), (TOKENS, 0, 0));
    db.drop().await;
}

/// `tokens` LAND rights, each minted at block 100 + token with time 12 per
/// block (`untimed`'s event with none), folded.
async fn folded_rights(pool: &PgPool, tokens: i64, untimed: Option<i64>) {
    sqlx::query(
        "INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) \
         SELECT 100 + g, 0, CASE WHEN g = $4 THEN 0 ELSE (100 + g) * 12 END, $1, 'transfer', g, $2 \
         FROM generate_series(1, $3) g",
    )
    .bind(LAND)
    .bind(ALICE)
    .bind(tokens)
    .bind(untimed.unwrap_or(0))
    .execute(pool)
    .await
    .unwrap();
    fold_all(pool).await;
}

/// The rights' stored times as step 0132 leaves them: none.
async fn unfilled_rights(pool: &PgPool) {
    sqlx::query("UPDATE land_authz.token_right SET updated_time = NULL, updated_time_block = NULL")
        .execute(pool)
        .await
        .unwrap();
}

/// A right the fold stored while its event had no time (`0` with its
/// position) is filled by a walk once the block-time repair sets the time.
#[tokio::test]
async fn a_right_folded_before_its_event_had_a_time_is_filled_once_it_has_one() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    folded_rights(pool, 3, Some(2)).await;
    let token_2 = || {
        sqlx::query_as::<_, (Option<i64>, Option<i64>)>(
            "SELECT updated_time, updated_time_block FROM land_authz.token_right WHERE token_id = 2",
        )
        .fetch_one(pool)
    };
    assert_eq!(token_2().await.unwrap(), (Some(0), Some(102)));
    let far = || tokio::time::Instant::now() + std::time::Duration::from_secs(120);
    let walk = indexer::fill_token_times(&state_over(pool.clone(), Settings::for_tests()), far())
        .await
        .unwrap();
    assert_eq!((walk.filled, walk.done), (0, true), "no time to store yet");
    sqlx::query("UPDATE land_authz.authz_event SET block_time = 102 * 12 WHERE token_id = 2")
        .execute(pool)
        .await
        .unwrap();
    let walk = indexer::fill_token_times(&state_over(pool.clone(), Settings::for_tests()), far())
        .await
        .unwrap();
    assert_eq!((walk.filled, walk.done), (1, true));
    assert_eq!(token_2().await.unwrap(), (Some(1_224), Some(102)));
    db.drop().await;
}

/// A batch that waits past [`indexer::TOKEN_TIME_FILL_LOCK_TIMEOUT`] for a
/// row lock commits nothing and defers the walk, which the next pass resumes
/// from the same key.
#[tokio::test]
async fn a_token_time_batch_behind_a_held_row_lock_defers_the_walk() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    folded_rights(pool, 3, None).await;
    unfilled_rights(pool).await;
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM land_authz.token_right WHERE token_id = 2 FOR UPDATE")
        .execute(&mut *holder)
        .await
        .unwrap();
    let state = state_over(pool.clone(), Settings::for_tests());
    let far = || tokio::time::Instant::now() + std::time::Duration::from_secs(120);
    let started = std::time::Instant::now();
    let pass = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        indexer::fill_token_times(&state, far()),
    )
    .await
    .expect("the batch's lock timeout ends the wait")
    .unwrap();
    assert_eq!(
        pass,
        indexer::TokenTimeFillPass {
            deferred: true,
            ..Default::default()
        }
    );
    assert!(started.elapsed() >= indexer::TOKEN_TIME_FILL_LOCK_TIMEOUT);
    {
        let fill = state.token_time_fill.lock();
        assert_eq!((fill.after.clone(), fill.done), (None, false));
    }
    let filled: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM land_authz.token_right WHERE updated_time IS NOT NULL",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(filled, 0, "the deferred batch committed nothing");
    holder.rollback().await.unwrap();
    let pass = indexer::fill_token_times(&state, far()).await.unwrap();
    assert_eq!(
        (pass.batches, pass.filled, pass.done, pass.deferred),
        (1, 3, true, false)
    );
    db.drop().await;
}

/// A walk its deadline stops between two batches resumes, in the next pass,
/// from the last key it read.
#[tokio::test]
async fn a_token_time_walk_stopped_between_batches_resumes_from_its_last_key() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    folded_rights(pool, 2 * indexer::TOKEN_TIME_FILL_BATCH + 1, None).await;
    unfilled_rights(pool).await;
    let state = state_over(pool.clone(), Settings::for_tests());
    let mut starts = 0;
    let first = indexer::fill_token_times_while(&state, || {
        starts += 1;
        starts == 1
    })
    .await
    .unwrap();
    assert_eq!((first.batches, first.filled, first.done), (1, 1_000, false));
    assert_eq!(
        state.token_time_fill.lock().after,
        Some((LAND.to_owned(), "1000".to_owned()))
    );
    let far = tokio::time::Instant::now() + std::time::Duration::from_secs(120);
    let rest = indexer::fill_token_times(&state, far).await.unwrap();
    assert_eq!((rest.batches, rest.filled, rest.done), (2, 1_001, true));
    db.drop().await;
}

/// An installation published before the rank: the migration backfills each
/// right's first transfer and each active estate's size (0 with no member),
/// builds the rank indexes, and seeds the rank row with the cursor's
/// identity and the counts, so the first read after it ranks without a new
/// event.
#[tokio::test]
async fn the_migration_ranks_an_installation_without_a_new_event() {
    use crate::db::scratch::{OwnedDatabase, Schema};
    let Some(db) = OwnedDatabase::new("land_rank_upgrade", Schema::Full, 4).await else {
        return;
    };
    let pool = &db.pool;
    // A stamped database before the rank: neither the table, the indexes,
    // the columns nor the step, nor the name rank built on them.
    sqlx::raw_sql(
        "DROP TRIGGER lock_right_name_rank ON land_authz.token_right; \
         DROP TRIGGER rank_right_for_name ON land_authz.token_right; \
         DROP TRIGGER clear_rights_for_name ON land_authz.token_right; \
         DROP TRIGGER lock_metadata_name_rank ON shop.land_data; \
         DROP TRIGGER rank_land_name ON shop.land_data; \
         DROP TRIGGER clear_land_names ON shop.land_data; \
         DROP TRIGGER order_inserted_long_names ON shop.land_data; \
         DROP TRIGGER order_updated_long_names ON shop.land_data; \
         DROP TRIGGER land_data_offline_truncate ON shop.land_data; \
         DROP TABLE land_authz.token_name_rank; \
         DROP TABLE land_authz.token_rank; \
         DROP INDEX land_authz.token_right_owned_rank_idx; \
         DROP INDEX land_authz.token_right_estate_rank_idx; \
         ALTER TABLE land_authz.token_right DROP COLUMN minted_block, DROP COLUMN minted_log, DROP COLUMN estate_size;",
    )
    .execute(pool)
    .await
    .unwrap();
    let step = "0117_land_authz_token_rank";
    let removed = sqlx::query("DELETE FROM meta.schema_steps WHERE step = $1")
        .bind(step)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(removed.rows_affected(), 1);
    // Published at 30 after a rewind (`rewrites` 2): parcels 1 and 2, an
    // estate 7 holding parcel 1 and an empty estate 8.
    sqlx::query("INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, folded_block, folded_at, full_replay_started, history_timestamps_ready, rewrites) VALUES ($1, $2, $3, 30, 30, timezone('UTC', now()), true, true, 2)")
        .bind(NETWORK_MAINNET).bind(LAND).bind(ESTATE)
        .execute(pool).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) VALUES \
           (10, 1, 10, '{LAND}', 'transfer', 1, '{ALICE}'), (10, 0, 10, '{LAND}', 'transfer', 2, '{ALICE}'), \
           (20, 0, 20, '{LAND}', 'transfer', 1, '{BOB}'), \
           (11, 0, 11, '{ESTATE}', 'transfer', 7, '{ALICE}'), (12, 0, 12, '{ESTATE}', 'transfer', 8, '{ALICE}'); \
         INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, estate_id) VALUES \
           (13, 0, 13, '{ESTATE}', 'add_land', 1, 7); \
         INSERT INTO land_authz.token_right (token_address, token_id, owner, updated_block, updated_log) VALUES \
           ('{LAND}', 1, '{BOB}', 20, 0), ('{LAND}', 2, '{ALICE}', 10, 0), \
           ('{ESTATE}', 7, '{ALICE}', 11, 0), ('{ESTATE}', 8, '{ALICE}', 12, 0); \
         INSERT INTO land_authz.estate_land (land_token_id, estate_token_id, updated_block, updated_log) VALUES (1, 7, 13, 0);"
    )))
    .execute(pool)
    .await
    .unwrap();
    let upgrade =
        crate::db::schema_migrate::migrate(pool, crate::db::SCHEMA_SQL, crate::db::MIGRATIONS_SQL)
            .await
            .unwrap();
    assert_eq!(upgrade.steps, [step]);
    type Right = (String, String, Option<i64>, Option<i32>, Option<i32>);
    let rights: Vec<Right> = sqlx::query_as(
        "SELECT token_address::text, token_id::text, minted_block, minted_log, estate_size \
         FROM land_authz.token_right ORDER BY token_address, token_id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let want: Vec<Right> = vec![
        (ESTATE.into(), "7".into(), Some(11), Some(0), Some(1)),
        (ESTATE.into(), "8".into(), Some(12), Some(0), Some(0)),
        (LAND.into(), "1".into(), Some(10), Some(1), None),
        (LAND.into(), "2".into(), Some(10), Some(0), None),
    ];
    assert_eq!(rights, want);
    let rank: (String, String, String, i64, Option<i64>, i64, i64) = sqlx::query_as(
        "SELECT network, land_registry, estate_registry, rewrites, ranked_through, owned_parcels, owned_nonempty_estates \
         FROM land_authz.token_rank",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        rank,
        (
            NETWORK_MAINNET.into(),
            LAND.into(),
            ESTATE.into(),
            2,
            Some(30),
            2,
            1
        )
    );
    let indexes: Vec<String> = sqlx::query_scalar(
        "SELECT indexname FROM pg_indexes WHERE schemaname = 'land_authz' AND indexname LIKE 'token_right_%rank_idx' ORDER BY indexname",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        indexes,
        ["token_right_estate_rank_idx", "token_right_owned_rank_idx"]
    );
    // A second migrate keeps the rank row the folds wrote since.
    sqlx::query("UPDATE land_authz.token_rank SET owned_parcels = 99")
        .execute(pool)
        .await
        .unwrap();
    let again =
        crate::db::schema_migrate::migrate(pool, crate::db::SCHEMA_SQL, crate::db::MIGRATIONS_SQL)
            .await
            .unwrap();
    assert!(again.steps.is_empty());
    let parcels: i64 = sqlx::query_scalar("SELECT owned_parcels FROM land_authz.token_rank")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(parcels, 99, "the seed runs once");
    db.drop().await;
}

/// The seed names every cursor, a registry pair with no rights at zero, and
/// a fresh bootstrap, with no cursor, has no rank row.
#[tokio::test]
async fn the_rank_seed_counts_zero_and_skips_a_fresh_database() {
    use crate::db::scratch::{OwnedDatabase, Schema};
    let Some(db) = OwnedDatabase::new("land_rank_seed", Schema::Full, 4).await else {
        return;
    };
    let pool = &db.pool;
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM land_authz.token_rank")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(rows, 0, "a fresh bootstrap has no rank");
    sqlx::raw_sql(
        "DROP TRIGGER lock_right_name_rank ON land_authz.token_right; \
         DROP TRIGGER rank_right_for_name ON land_authz.token_right; \
         DROP TRIGGER clear_rights_for_name ON land_authz.token_right; \
         DROP TRIGGER lock_metadata_name_rank ON shop.land_data; \
         DROP TRIGGER rank_land_name ON shop.land_data; \
         DROP TRIGGER clear_land_names ON shop.land_data; \
         DROP TRIGGER order_inserted_long_names ON shop.land_data; \
         DROP TRIGGER order_updated_long_names ON shop.land_data; \
         DROP TRIGGER land_data_offline_truncate ON shop.land_data; \
         DROP TABLE land_authz.token_name_rank; \
         DROP TABLE land_authz.token_rank; \
         DROP INDEX land_authz.token_right_owned_rank_idx; \
         DROP INDEX land_authz.token_right_estate_rank_idx; \
         ALTER TABLE land_authz.token_right DROP COLUMN minted_block, DROP COLUMN minted_log, DROP COLUMN estate_size; \
         DELETE FROM meta.schema_steps WHERE step = '0117_land_authz_token_rank';",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, folded_block, folded_at, full_replay_started, history_timestamps_ready) VALUES ($1, $2, $3, 5, 5, timezone('UTC', now()), true, true)")
        .bind(NETWORK_MAINNET).bind(LAND).bind(ESTATE)
        .execute(pool).await.unwrap();
    crate::db::schema_migrate::migrate(pool, crate::db::SCHEMA_SQL, crate::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    let rank: (i64, Option<i64>, i64, i64) = sqlx::query_as(
        "SELECT rewrites, ranked_through, owned_parcels, owned_nonempty_estates FROM land_authz.token_rank WHERE network = $1",
    )
    .bind(NETWORK_MAINNET)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(rank, (0, Some(5), 0, 0));
    db.drop().await;
}

/// The rank row lives apart from the cursor: a fold held open after writing
/// it leaves the walk's cursor write free, as before.
#[tokio::test]
async fn a_fold_holding_its_rank_row_leaves_the_cursor_writable() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    sqlx::query("INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, full_replay_started, history_timestamps_ready) VALUES ($1, $2, $3, 10, true, true)")
        .bind(NETWORK_MAINNET).bind(LAND).bind(ESTATE)
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) VALUES (10, 0, 10, $1, 'transfer', 1, $2)")
        .bind(LAND).bind(ALICE)
        .execute(pool).await.unwrap();
    let settings = Settings::for_tests();
    let mut fold = pool.begin().await.unwrap();
    crate::indexer::fold_in_tx(&mut fold, &settings, None)
        .await
        .unwrap();
    let ranked: i64 = sqlx::query_scalar("SELECT count(*) FROM land_authz.token_rank")
        .fetch_one(&mut *fold)
        .await
        .unwrap();
    assert_eq!(ranked, 1, "the open fold wrote its rank row");
    let mut walk = pool.acquire().await.unwrap();
    sqlx::query("SET lock_timeout = '2s'")
        .execute(&mut *walk)
        .await
        .unwrap();
    crate::indexer::set_cursor(&mut walk, &settings, Some(10), 11, None)
        .await
        .expect("the walk writes the cursor while a fold holds its rank row");
    drop(walk);
    fold.rollback().await.unwrap();
    db.drop().await;
}

/// A fold the pass left unpublished (the head moved on, a stop block, a
/// failed head request) is extended by the next fold from the same published
/// height, which re-folds every token touched past it: the other rights'
/// first transfers are not recomputed. A rank row below the fold's `since`
/// (an older writer published past it) or above the history's last block
/// is not extended. A first transfer poisoned on a token no fold touches
/// shows which.
#[tokio::test]
async fn a_fold_left_unpublished_is_extended_by_the_next() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let settings = Settings::for_tests();
    sqlx::query("INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, full_replay_started, history_timestamps_ready) VALUES ($1, $2, $3, 10, true, true)")
        .bind(NETWORK_MAINNET).bind(LAND).bind(ESTATE)
        .execute(pool).await.unwrap();
    let transfer = |block: i64, token: i64| async move {
        sqlx::query("INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) VALUES ($1, 0, $1, $2, 'transfer', $3, $4)")
            .bind(block).bind(LAND).bind(token).bind(ALICE)
            .execute(pool).await.unwrap();
    };
    let walk_to = |block: i64| async move {
        sqlx::query("UPDATE land_authz.index_cursor SET last_block = $1")
            .bind(block)
            .execute(pool)
            .await
            .unwrap();
    };
    let minted = |token: i64| async move {
        sqlx::query_scalar::<_, Option<i64>>(
            "SELECT minted_block FROM land_authz.token_right WHERE token_address = $1 AND token_id = $2",
        )
        .bind(LAND)
        .bind(token)
        .fetch_one(pool)
        .await
        .unwrap()
    };
    let poison = || async move {
        sqlx::query("UPDATE land_authz.token_right SET minted_block = 1 WHERE token_address = $1 AND token_id = 1")
            .bind(LAND)
            .execute(pool)
            .await
            .unwrap();
    };
    let rank = || async move {
        sqlx::query_as::<_, (Option<i64>, i64)>(
            "SELECT ranked_through, owned_parcels FROM land_authz.token_rank",
        )
        .fetch_one(pool)
        .await
        .unwrap()
    };
    let set_ranked_through = |block: i64| async move {
        sqlx::query("UPDATE land_authz.token_rank SET ranked_through = $1")
            .bind(block)
            .execute(pool)
            .await
            .unwrap();
    };
    transfer(5, 1).await;
    transfer(10, 2).await;
    crate::indexer::fold(pool, &settings, None).await.unwrap();
    assert!(
        crate::indexer::mark_folded(pool, &settings, 10)
            .await
            .unwrap()
    );
    assert_eq!(minted(1).await, Some(5));

    // A fold at 11, not published.
    transfer(11, 3).await;
    walk_to(11).await;
    crate::indexer::fold(pool, &settings, Some(10))
        .await
        .unwrap();
    assert_eq!(rank().await, (Some(11), 3));

    // The next pass folds from 10 again, to 12: it extends the row at 11.
    poison().await;
    transfer(12, 4).await;
    walk_to(12).await;
    crate::indexer::fold(pool, &settings, Some(10))
        .await
        .unwrap();
    assert_eq!(minted(1).await, Some(1), "no recompute of every right");
    assert_eq!((minted(3).await, minted(4).await), (Some(11), Some(12)));
    assert_eq!(rank().await, (Some(12), 4));

    // A row above the history's last block is not this history's.
    set_ranked_through(13).await;
    crate::indexer::fold(pool, &settings, Some(10))
        .await
        .unwrap();
    assert_eq!(minted(1).await, Some(5), "re-initialised from above");
    assert_eq!(rank().await, (Some(12), 4));

    // A row below the fold's height: an older writer published past it.
    assert!(
        crate::indexer::mark_folded(pool, &settings, 12)
            .await
            .unwrap()
    );
    poison().await;
    set_ranked_through(11).await;
    crate::indexer::fold(pool, &settings, Some(12))
        .await
        .unwrap();
    assert_eq!(minted(1).await, Some(5), "re-initialised from below");
    assert_eq!(rank().await, (Some(12), 4));
    db.drop().await;
}

/// What the rank maintenance writes on a changed fold, over 20,000 parcels
/// with an owner each and 400 estates: the size recompute and the recount,
/// bounded. One owner for every parcel would let the owner index deduplicate
/// to a few pages and understate the recount.
#[tokio::test]
async fn the_rank_maintenance_of_a_changed_fold_is_bounded() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    sqlx::query("INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, full_replay_started, history_timestamps_ready) VALUES ($1, $2, $3, 100000, true, true)")
        .bind(NETWORK_MAINNET).bind(LAND).bind(ESTATE)
        .execute(pool).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) \
         SELECT g, 0, g, '{LAND}', 'transfer', g, '0x' || lpad(to_hex(g), 40, '0') FROM generate_series(1, 20000) g; \
         INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) \
         SELECT g * 50, 1, g * 50, '{ESTATE}', 'transfer', g, '{ALICE}' FROM generate_series(1, 400) g; \
         INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, estate_id) \
         SELECT g * 50, 2, g * 50, '{ESTATE}', 'add_land', g, g FROM generate_series(1, 400) g WHERE g % 2 = 0;"
    )))
    .execute(pool)
    .await
    .unwrap();
    let settings = Settings::for_tests();
    crate::indexer::fold(pool, &settings, None).await.unwrap();
    sqlx::raw_sql("VACUUM ANALYZE land_authz.token_right, land_authz.estate_land")
        .execute(pool)
        .await
        .unwrap();
    let buffers = |plan: &Value| -> u64 {
        let root = &plan[0]["Plan"];
        let counter = |name: &str| {
            root[name]
                .as_u64()
                .unwrap_or_else(|| panic!("the plan reports {name}: {plan}"))
        };
        counter("Shared Hit Blocks") + counter("Shared Read Blocks")
    };
    let mut tx = pool.begin().await.unwrap();
    let sizes: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {}",
        crate::indexer::ESTATE_SIZES_SQL
    )))
    .bind(ESTATE)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let recount: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {}",
        crate::indexer::RANK_UPSERT_SQL
    )))
    .bind(NETWORK_MAINNET)
    .bind(LAND)
    .bind(ESTATE)
    .bind(0_i64)
    .bind(100_000_i64)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    let (sizes, recount) = (buffers(&sizes), buffers(&recount));
    eprintln!("rank maintenance buffers: estate sizes {sizes}, recount {recount}");
    assert!(sizes <= 1_500, "the size recompute touches {sizes} buffers");
    assert!(recount <= 1_500, "the recount touches {recount} buffers");
    db.drop().await;
}

/// A replay that switches registries ranks the new pair alone: numeric ids
/// the old registries also used get the new registries' mints and sizes,
/// and the rank row names the new pair and counts their rights.
#[tokio::test]
async fn a_registry_switch_ranks_the_new_registries() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    sqlx::query("INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, full_replay_started, history_timestamps_ready) VALUES ($1, $2, $3, 20, true, true)")
        .bind(NETWORK_MAINNET).bind(LAND).bind(ESTATE)
        .execute(pool).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) VALUES \
           (10, 0, 10, '{LAND}', 'transfer', 1, '{ALICE}'), (11, 0, 11, '{ESTATE}', 'transfer', 5, '{ALICE}'); \
         INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, estate_id) VALUES \
           (12, 0, 12, '{ESTATE}', 'add_land', 1, 5);"
    )))
    .execute(pool)
    .await
    .unwrap();
    let settings = Settings::for_tests();
    crate::indexer::fold(pool, &settings, None).await.unwrap();
    let other = Settings {
        land_registry: "0x00000000000000000000000000000000000000aa".into(),
        estate_registry: "0x00000000000000000000000000000000000000bb".into(),
        ..Settings::for_tests()
    };
    assert_eq!(
        crate::indexer::begin_replay(pool, &other, other.start_block)
            .await
            .unwrap(),
        crate::indexer::ReplayStart::Begun
    );
    sqlx::query("UPDATE land_authz.index_cursor SET history_timestamps_ready = true")
        .execute(pool)
        .await
        .unwrap();
    // The new registries reuse parcel 1 and estate 5; estate 5 stays empty.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) VALUES \
           (30, 0, 30, '{l}', 'transfer', 1, '{ALICE}'), (31, 0, 31, '{e}', 'transfer', 5, '{ALICE}'), \
           (32, 0, 32, '{l}', 'transfer', 2, '{ALICE}');",
        l = other.land_registry,
        e = other.estate_registry,
    )))
    .execute(pool)
    .await
    .unwrap();
    crate::indexer::fold(pool, &other, None).await.unwrap();
    let rights: Vec<(String, String, Option<i64>, Option<i32>)> = sqlx::query_as(
        "SELECT token_address::text, token_id::text, minted_block, estate_size FROM land_authz.token_right \
         WHERE token_address IN ($1, $2) ORDER BY token_address, token_id",
    )
    .bind(&other.land_registry)
    .bind(&other.estate_registry)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        rights,
        vec![
            (other.land_registry.clone(), "1".into(), Some(30), None),
            (other.land_registry.clone(), "2".into(), Some(32), None),
            (other.estate_registry.clone(), "5".into(), Some(31), Some(0)),
        ]
    );
    let rank: (String, String, i64, i64) = sqlx::query_as(
        "SELECT land_registry, estate_registry, owned_parcels, owned_nonempty_estates FROM land_authz.token_rank",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        rank,
        (
            other.land_registry.clone(),
            other.estate_registry.clone(),
            2,
            0
        )
    );
    db.drop().await;
}

/// The Creator Hub's LAND list over a published index: each list filtered as
/// the land-manager subgraph filtered it, estates with their parcels and
/// data, the grantors' land per registry, the current authorizations, and
/// the envelope while the index is not ready.
#[tokio::test]
async fn lands_access_answers_the_creator_hubs_lists_from_the_index() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let app = router(state_over(pool.clone(), Settings::for_tests()));
    let path = format!(
        "/lambdas/users/{}/lands-access",
        ALICE.to_uppercase().replace("0X", "0x")
    );

    let (status, _, body) = post_json(&app, &path, json!({})).await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("land-authz-index")),
        "before the index is ready: {body}"
    );

    sqlx::query("INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, folded_block, folded_at, full_replay_started) VALUES ($1, $2, $3, 1, 1, timezone('UTC', now()), true)")
        .bind(NETWORK_MAINNET).bind(LAND).bind(ESTATE)
        .execute(pool).await.unwrap();
    /// (x, y, owner, operator, update_operator)
    type ParcelRow<'a> = (i32, i32, &'a str, Option<&'a str>, Option<&'a str>);
    let parcels: [ParcelRow; 7] = [
        (1, 1, ALICE, None, None),        // owned outright
        (2, 2, ESTATE, None, None),       // in Alice's estate 500
        (2, 3, ESTATE, None, Some(DANA)), // in Alice's estate 500
        (3, 3, BOB, None, Some(ALICE)),   // Alice operates it
        (4, 4, BOB, Some(ALICE), None),   // approved to Alice
        (5, 5, BOB, None, None),          // Bob granted Alice on LAND
        (6, 6, CARL, None, None),         // rented to Alice
    ];
    for (x, y, owner, operator, update_operator) in parcels {
        sqlx::query("INSERT INTO land_authz.token_right (token_address, token_id, x, y, owner, operator, update_operator, updated_block, updated_log) VALUES ($1, $2::numeric, $3, $4, $5, $6, $7, 1, 0)")
            .bind(LAND).bind(land_token(x, y)).bind(x).bind(y).bind(owner).bind(operator).bind(update_operator)
            .execute(pool).await.unwrap();
    }
    for (estate, owner) in [("500", ALICE), ("600", CARL)] {
        sqlx::query("INSERT INTO land_authz.token_right (token_address, token_id, owner, updated_block, updated_log) VALUES ($1, $2::numeric, $3, 1, 0)")
            .bind(ESTATE).bind(estate).bind(owner)
            .execute(pool).await.unwrap();
    }
    for (x, y) in [(2, 2), (2, 3)] {
        sqlx::query("INSERT INTO land_authz.estate_land (land_token_id, estate_token_id, updated_block, updated_log) VALUES ($1::numeric, 500, 1, 0)")
            .bind(land_token(x, y)).execute(pool).await.unwrap();
    }
    sqlx::query("INSERT INTO land_authz.estate_data_event (block_number, log_index, token_address, estate_id, name, description) VALUES (1, 9, $1, 500, 'Plaza', 'An estate')")
        .bind(ESTATE).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO shop.land_data (token_address, token_id, name, description, updated_block, updated_log) VALUES ($1, $2::numeric, 'Corner', NULL, 1, 0)")
        .bind(LAND).bind(land_token(1, 1)).execute(pool).await.unwrap();
    // (registry, account, operator, kind, approved, block)
    for (registry, account, operator, kind, approved, block) in [
        (LAND, BOB, ALICE, "update_manager", true, 7_i64),
        (ESTATE, CARL, ALICE, "approved_for_all", true, 8),
        (ESTATE, OWNER, ALICE, "approved_for_all", false, 9),
        (LAND, ALICE, DANA, "update_manager", true, 10),
        // The Estate registry, an address too, holds the estate parcels.
        (LAND, ESTATE, ALICE, "update_manager", true, 11),
    ] {
        sqlx::query("INSERT INTO land_authz.account_right (token_address, account, operator, kind, is_approved, updated_block, updated_log) VALUES ($1, $2, $3, $4, $5, $6, 2)")
            .bind(registry).bind(account).bind(operator).bind(kind).bind(approved).bind(block)
            .execute(pool).await.unwrap();
    }
    sqlx::query("INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, account, operator, approved) VALUES (10, 2, 1700000000, $1, 'update_manager', $2, $3, true)")
        .bind(LAND).bind(ALICE).bind(DANA).execute(pool).await.unwrap();

    let (status, headers, body) = post_json(
        &app,
        &path,
        json!({ "tenantTokenIds": [land_token(6, 6)], "lessorTokenIds": ["600"] }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(headers[SOURCE_HEADER], "land-authz-index");
    let coords = |list: &str| -> Vec<String> {
        body[list]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| format!("{},{}", p["x"].as_str().unwrap(), p["y"].as_str().unwrap()))
            .collect()
    };
    let ids = |list: &str| -> Vec<&str> {
        body[list]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["id"].as_str().unwrap())
            .collect()
    };
    assert_eq!(
        coords("ownerParcels"),
        ["1,1"],
        "estate parcels are not owned outright"
    );
    assert_eq!(
        body["ownerParcels"][0]["data"],
        json!({"name": "Corner", "description": null})
    );
    assert_eq!(body["ownerParcels"][0]["tokenId"], land_token(1, 1));
    assert_eq!(body["ownerParcels"][0]["owner"]["address"], ALICE);
    assert_eq!(ids("ownerEstates"), ["500"]);
    let estate = &body["ownerEstates"][0];
    assert_eq!(estate["size"], 2);
    assert_eq!(
        estate["data"],
        json!({"name": "Plaza", "description": "An estate"})
    );
    assert_eq!(
        estate["parcels"],
        json!([
            {"x": "2", "y": "2", "tokenId": land_token(2, 2), "updateOperator": null},
            {"x": "2", "y": "3", "tokenId": land_token(2, 3), "updateOperator": DANA},
        ])
    );
    assert_eq!(coords("updateOperatorParcels"), ["3,3"]);
    assert_eq!(coords("approvedParcels"), ["4,4"]);
    assert_eq!(
        body["approvedParcels"][0]["data"],
        Value::Null,
        "no land data row"
    );
    assert_eq!(coords("tenantParcels"), ["6,6"]);
    assert_eq!(ids("lessorEstates"), ["600"]);
    assert_eq!(
        coords("grantorParcels"),
        ["3,3", "4,4", "5,5"],
        "Bob's land, per the LAND grant; not the estate parcels the registry's grant reaches"
    );
    assert_eq!(
        ids("grantorEstates"),
        ["600"],
        "Carl's approved estates; a revoked grant gives none"
    );
    for list in [
        "updateOperatorEstates",
        "approvedEstates",
        "tenantEstates",
        "lessorParcels",
    ] {
        assert_eq!(body[list], json!([]), "{list}");
    }
    let bob = body["operatorAuthorizations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["owner"]["address"] == BOB)
        .unwrap();
    assert_eq!(
        bob["timestamp"], "0",
        "no event row: no block time to report"
    );
    assert_eq!(
        body["ownerAuthorizations"],
        json!([{"type": "UpdateManager", "operator": DANA, "isApproved": true, "tokenAddress": LAND, "timestamp": "1700000000000002"}])
    );
    let grants: Vec<(String, String, bool)> = body["operatorAuthorizations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| {
            (
                a["type"].as_str().unwrap().to_string(),
                a["owner"]["address"].as_str().unwrap().to_string(),
                a["isApproved"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        grants,
        [
            ("ApprovalForAll".to_string(), OWNER.to_string(), false),
            ("ApprovalForAll".to_string(), CARL.to_string(), true),
            ("UpdateManager".to_string(), ESTATE.to_string(), true),
            ("UpdateManager".to_string(), BOB.to_string(), true),
        ],
        "every grant naming Alice, revoked ones included, so the client sees the latest state"
    );

    for (request, why) in [
        (
            json!({ "tenantTokenIds": ["12a"] }),
            "a non-decimal token id",
        ),
        (
            json!({ "lessorTokenIds": vec!["1"; 1001] }),
            "too many token ids",
        ),
    ] {
        let (status, _, _) = post_json(&app, &path, request).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}");
    }
    let (status, _, _) = post_json(&app, "/lambdas/users/0x123/lands-access", json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a bad address");

    // The Estate registry's own list: the estate parcels are the estate's.
    let (status, _, body) = post_json(
        &app,
        &format!("/lambdas/users/{ESTATE}/lands-access"),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["ownerParcels"],
        json!([]),
        "estate members are not owned outright"
    );

    // A bare POST asks for no rentals.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(&path)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "an absent body is no rentals"
    );
    db.drop().await;
}

/// A transfer's sender and transaction, as the log holds them.
async fn parties(pool: &PgPool, block: u64) -> (Option<String>, Option<String>) {
    sqlx::query_as(
        "SELECT from_address, tx_hash FROM land_authz.authz_event \
         WHERE block_number = $1 AND log_index = 0 AND kind = 'transfer'",
    )
    .bind(block as i64)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn transfer_repair_retries_the_same_missing_row_with_a_smaller_window() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let logs = || {
        vec![transfer(
            START,
            0,
            LAND,
            ZERO_ADDR,
            ALICE,
            &land_token(1, 1),
        )]
    };
    let mut settings = Settings::for_tests();
    settings.rpc_url = Some(serve(FakeChain::new(START + 300, logs(), 1000, u64::MAX)).await);
    let state = state_over(db.pool.clone(), settings);
    let (jobs, ctx) = job_ctx().await;
    assert!(indexer::run_pass(&state, &ctx).await.unwrap().published);
    sqlx::query("UPDATE land_authz.authz_event SET from_address = NULL, tx_hash = NULL")
        .execute(&db.pool)
        .await
        .unwrap();

    // One log request between the two checkpoint reads per pass.
    let limited = FakeChain::new(START + 300, logs(), 1000, 32);
    let mut settings = Settings::for_tests();
    settings.rpc_url = Some(serve(limited.clone()).await);
    settings.requests_per_pass = 3;
    let repair = state_over(db.pool.clone(), settings);
    // A hint for another first block must not shrink this request. Drop
    // the pass while the log call is outstanding, as the repair timer does.
    *repair.transfer_retry.lock() = Some((START + 1, START + 1));
    limited.hold_next_logs.store(true, Ordering::SeqCst);
    tokio::select! {
        result = indexer::run_pass(&repair, &ctx) => panic!("pass ended before cancellation: {result:?}"),
        _ = limited.logs_held.notified() => {}
        _ = tokio::time::sleep(std::time::Duration::from_secs(10)) => panic!("no transfer request"),
    }
    limited.release_logs.notify_one();
    assert!(parties(&db.pool, START).await.0.is_none());
    let (from, mut previous) = repair.transfer_retry.lock().expect("cancelled retry");
    assert_eq!(from, START);
    assert!(previous > START + 1 && previous < START + 300);
    for _ in 0..8 {
        let pass = indexer::run_pass(&repair, &ctx).await.unwrap();
        assert!(pass.published);
        assert!(pass.requests <= 3);
        assert_eq!(repair.retry_upper.load(Ordering::SeqCst), u64::MAX);
        if parties(&db.pool, START).await.0.is_some() {
            break;
        }
        let (from, upper) = repair.transfer_retry.lock().expect("retry bound");
        assert_eq!(from, START);
        assert!(
            upper < previous,
            "retry {upper} did not narrow from {previous}"
        );
        previous = upper;
    }
    assert_eq!(
        parties(&db.pool, START).await,
        (Some(ZERO_ADDR.to_string()), Some(tx_hash(START, 0)))
    );
    assert!(repair.transfer_retry.lock().is_none());
    let answered = limited.answered_logs();
    assert_eq!(answered, [(START, previous)]);
    jobs.shutdown(std::time::Duration::from_secs(1)).await;
    db.drop().await;
}

/// The walk keeps each transfer's sender and transaction. Transfers indexed
/// before it did are repaired from the chain's logs, oldest first, at or
/// below the verified checkpoint; one window commits whole or not at all:
/// a row whose log no longer matches the chain leaves its window unfilled,
/// and so does a checkpoint the endpoint no longer answers.
#[tokio::test]
async fn transfers_indexed_without_their_parties_are_repaired_up_to_the_checkpoint() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let token = land_token(1, 1);
    let chain = FakeChain::new(
        START + 300,
        vec![
            transfer(START, 0, LAND, ZERO_ADDR, ALICE, &token),
            transfer(START + 1, 0, LAND, ALICE, BOB, &token),
            transfer(START + 2, 0, ESTATE, ALICE, BOB, "5"),
            update_operator(START + 3, 0, LAND, &token, CARL),
            transfer(START + 250, 0, LAND, BOB, CARL, &token),
        ],
        1000,
        u64::MAX,
    );
    let mut settings = Settings::for_tests();
    settings.rpc_url = Some(serve(chain.clone()).await);
    let state = state_over(pool.clone(), settings);
    let (jobs, ctx) = job_ctx().await;
    let pass = || async { indexer::run_pass(&state, &ctx).await.unwrap() };
    assert!(pass().await.published);
    let walked = [
        (START, ZERO_ADDR),
        (START + 1, ALICE),
        (START + 2, ALICE),
        (START + 250, BOB),
    ];
    for (block, from) in walked {
        assert_eq!(
            parties(pool, block).await,
            (Some(from.to_string()), Some(tx_hash(block, 0))),
            "the walk keeps block {block}'s parties"
        );
    }
    let operator: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT from_address, tx_hash FROM land_authz.authz_event WHERE kind = 'update_operator'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(operator, (None, None), "only a transfer keeps them");

    // As an older writer left them; the next pass verifies the cursor and
    // sets the checkpoint 128 blocks below it.
    let forget = |blocks: &'static [u64]| async move {
        sqlx::query(
            "UPDATE land_authz.authz_event SET from_address = NULL, tx_hash = NULL \
             WHERE kind = 'transfer' AND block_number = ANY($1)",
        )
        .bind(blocks.iter().map(|b| *b as i64).collect::<Vec<_>>())
        .execute(pool)
        .await
        .unwrap();
    };
    forget(&[START, START + 1, START + 2, START + 250]).await;
    let first_requests = chain.requests.load(Ordering::SeqCst);
    assert!(pass().await.published);
    assert!(chain.requests.load(Ordering::SeqCst) > first_requests);
    for (block, from) in &walked[..3] {
        assert_eq!(
            parties(pool, *block).await,
            (Some(from.to_string()), Some(tx_hash(*block, 0))),
            "block {block} is repaired"
        );
    }
    assert_eq!(
        parties(pool, START + 250).await,
        (None, None),
        "above the checkpoint a row waits for it"
    );

    // A row whose receiver the chain does not have keeps its whole window
    // unfilled, the matching row beside it included, until it matches.
    forget(&[START, START + 1]).await;
    sqlx::query("UPDATE land_authz.authz_event SET account = $1 WHERE block_number = $2")
        .bind(CARL)
        .bind((START + 1) as i64)
        .execute(pool)
        .await
        .unwrap();
    assert!(pass().await.published, "the repair never holds the index");
    assert_eq!(parties(pool, START).await, (None, None));
    assert_eq!(parties(pool, START + 1).await, (None, None));
    sqlx::query("UPDATE land_authz.authz_event SET account = $1 WHERE block_number = $2")
        .bind(BOB)
        .bind((START + 1) as i64)
        .execute(pool)
        .await
        .unwrap();

    // Nor while the endpoint answers another hash at the checkpoint.
    let checkpoint: String =
        sqlx::query_scalar("SELECT checkpoint_hash FROM land_authz.index_cursor")
            .fetch_one(pool)
            .await
            .unwrap();
    sqlx::query("UPDATE land_authz.index_cursor SET checkpoint_hash = $1")
        .bind(format!("0x{:064x}", 7))
        .execute(pool)
        .await
        .unwrap();
    assert!(pass().await.published);
    assert_eq!(parties(pool, START).await, (None, None));
    sqlx::query("UPDATE land_authz.index_cursor SET checkpoint_hash = $1")
        .bind(&checkpoint)
        .execute(pool)
        .await
        .unwrap();
    assert!(pass().await.published);
    assert_eq!(
        parties(pool, START + 1).await,
        (Some(ALICE.to_string()), Some(tx_hash(START + 1, 0)))
    );

    // Once the cursor is twice the depth past the checkpoint, the checkpoint
    // moves up and the last row is repaired; none is left.
    chain.head.store(START + 450, Ordering::SeqCst);
    assert!(pass().await.published);
    assert!(pass().await.published);
    assert_eq!(
        parties(pool, START + 250).await,
        (Some(BOB.to_string()), Some(tx_hash(START + 250, 0)))
    );
    let due: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM land_authz.authz_event \
         WHERE kind = 'transfer' AND (from_address IS NULL OR tx_hash IS NULL)",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(due, 0);
    jobs.shutdown(std::time::Duration::from_secs(1)).await;
    db.drop().await;
}

/// A scene reward's LAND evidence: who holds a role now, who gave one up
/// inside the lookback, and an index that cannot answer, which is no answer.
#[tokio::test]
async fn a_role_given_up_inside_the_lookback_still_holds_and_an_unready_index_answers_none() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let state = state_over(pool.clone(), Settings::for_tests());
    let token = land_token(3, 4);
    let now = Utc::now().timestamp();
    let mut minted = ev(9, 0, KIND_TRANSFER, Some(&token), Some(ALICE), None, None);
    minted.block_time = now - 3600;
    let mut operated = ev(
        9,
        1,
        KIND_UPDATE_OPERATOR,
        Some(&token),
        None,
        Some(CARL),
        None,
    );
    operated.block_time = now - 3600;
    let mut sold = ev(10, 0, KIND_TRANSFER, Some(&token), Some(BOB), None, None);
    sold.block_time = now - 120;
    let mut approved = ev(9, 2, KIND_APPROVAL, Some(&token), None, Some(CARL), None);
    approved.block_time = now - 3600;
    insert(pool, &[minted, operated, approved, sold]).await;
    let five = chrono::Duration::minutes(5);
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(
        state
            .holds_role_on(&mut conn, &[(3, 4)], BOB, five)
            .await
            .unwrap(),
        None,
        "no published fold: unknown, never a refusal or a pass"
    );
    fold_all(pool).await;
    sqlx::query(
        "UPDATE land_authz.index_cursor SET last_block = 10, folded_block = 10, \
         folded_at = timezone('UTC', now()), full_replay_started = true WHERE network = $1",
    )
    .bind(NETWORK_MAINNET)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        state
            .holds_role_on(&mut conn, &[(3, 4)], BOB, five)
            .await
            .unwrap(),
        None,
        "block times not repaired yet: the past cannot be read"
    );
    sqlx::query(
        "UPDATE land_authz.index_cursor SET history_timestamps_ready = true WHERE network = $1",
    )
    .bind(NETWORK_MAINNET)
    .execute(pool)
    .await
    .unwrap();
    let holds = |wallet: &'static str, lookback: chrono::Duration, parcels: Vec<(i32, i32)>| {
        let state = state.clone();
        let pool = pool.clone();
        async move {
            let mut conn = pool.acquire().await.unwrap();
            state
                .holds_role_on(&mut conn, &parcels, wallet, lookback)
                .await
                .unwrap()
        }
    };
    assert_eq!(
        holds(BOB, five, vec![(3, 4)]).await,
        Some(true),
        "the owner now"
    );
    assert_eq!(
        holds(ALICE, five, vec![(3, 4)]).await,
        Some(true),
        "the owner five minutes ago"
    );
    assert_eq!(
        holds(CARL, five, vec![(3, 4)]).await,
        Some(true),
        "the update operator five minutes ago, cleared by the sale since"
    );
    assert_eq!(
        holds(ALICE, chrono::Duration::minutes(1), vec![(3, 4)]).await,
        Some(false),
        "sold before the lookback"
    );
    assert_eq!(
        holds(CARL, chrono::Duration::minutes(1), vec![(3, 4)]).await,
        Some(false),
        "the sale before the cutoff cleared the former update operator"
    );
    assert_eq!(holds(DANA, five, vec![(3, 4)]).await, Some(false));
    assert_eq!(
        holds(DANA, five, vec![(3, 4), (90, 90)]).await,
        None,
        "a parcel the index holds no token for"
    );
    let mut estate = ev(8, 0, KIND_TRANSFER, Some("501"), Some(DANA), None, None);
    estate.token_address = ESTATE.into();
    estate.block_time = now - 3600;
    let mut added = estate_ev(8, 1, KIND_ADD_LAND, "501", &token);
    added.block_time = now - 3600;
    let mut removed = estate_ev(10, 1, KIND_REMOVE_LAND, "501", &token);
    removed.block_time = now - 120;
    insert(pool, &[estate, added, removed]).await;
    fold_all(pool).await;
    assert_eq!(
        holds(DANA, five, vec![(3, 4)]).await,
        Some(true),
        "the estate owner at the historical membership"
    );
    assert_eq!(
        holds(DANA, chrono::Duration::minutes(1), vec![(3, 4)]).await,
        Some(false),
        "the parcel already left that estate before this cutoff"
    );
    // A healthy producer can pause for 240 seconds, spend up to 60 seconds
    // refreshing the publication, and run 30 seconds of legacy repair.
    for seconds in [120.0, 240.0, SCENE_REWARD_FOLD_WINDOW.as_secs_f64() - 1.0] {
        sqlx::query("UPDATE land_authz.index_cursor SET folded_at = timezone('UTC', now()) - make_interval(secs => $1)")
            .bind(seconds).execute(pool).await.unwrap();
        assert_eq!(
            holds(DANA, five, vec![(3, 4)]).await,
            Some(true),
            "a healthy publication remains usable at {seconds} seconds"
        );
    }
    sqlx::query("UPDATE land_authz.index_cursor SET folded_at = timezone('UTC', now()) - make_interval(secs => $1)")
        .bind(SCENE_REWARD_FOLD_WINDOW.as_secs_f64() + 1.0)
        .execute(pool).await.unwrap();
    assert_eq!(
        holds(DANA, five, vec![(3, 4)]).await,
        None,
        "stale financial evidence is unknown"
    );
    sqlx::query("UPDATE land_authz.index_cursor SET folded_at = timezone('UTC', now())")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE land_authz.index_cursor SET folded_block = NULL")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        holds(DANA, five, vec![(3, 4)]).await,
        None,
        "an offline reset cannot leave usable financial evidence"
    );
    sqlx::query("UPDATE land_authz.index_cursor SET folded_block = 10")
        .execute(pool)
        .await
        .unwrap();
    let mut pending = ev(11, 0, KIND_APPROVAL, Some(&token), None, Some(DANA), None);
    pending.block_time = now;
    insert(pool, &[pending]).await;
    assert_eq!(
        holds(DANA, five, vec![(3, 4)]).await,
        None,
        "unpublished authorization changes are unknown"
    );
    drop(conn);
    db.drop().await;
}

/// The consumer's allowance must cover the producer at its slowest supported
/// healthy cadence, including repair after the previous publication.
#[test]
fn scene_reward_freshness_covers_the_healthy_publication_gap() {
    let schedule = index_schedule(index_interval(u64::MAX));
    assert_eq!(schedule.interval.as_secs(), MAX_INDEX_INTERVAL_SECS);
    assert!(
        schedule.interval + LIVE_PASS_TIME_LIMIT + indexer::LEGACY_REPAIR_TIME_LIMIT
            <= SCENE_REWARD_FOLD_WINDOW,
        "the reward freshness bound must cover every healthy publication gap"
    );
}

/// A cancelled live pass keeps committed ranges, releases server-side fold
/// locks and permits a successor to publish, whether RPC or SQL stalls.
#[tokio::test]
async fn live_pass_timeouts_keep_progress_release_locks_and_resume_publication() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let chain = FakeChain::new(
        START + 100,
        vec![transfer(START + 10, 0, LAND, ZERO_ADDR, ALICE, TOKEN_37_55)],
        100,
        1_000_000,
    );
    let url = serve(chain.clone()).await;
    let settings = Settings {
        rpc_url: Some(url),
        index_enabled: true,
        requests_per_pass: 100,
        ..Settings::for_tests()
    };
    let state = state_over(db.pool.clone(), settings);
    let (_jobs, ctx) = job_ctx().await;
    // Bootstrap is allowed to exceed the live budget before its first fold.
    sqlx::raw_sql("CREATE FUNCTION public.bootstrap_land_fold() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_sleep(0.05); RETURN NEW; END $$;
        CREATE TRIGGER bootstrap_land_fold BEFORE INSERT ON land_authz.token_right FOR EACH ROW EXECUTE FUNCTION public.bootstrap_land_fold();")
        .execute(&db.pool).await.unwrap();
    assert!(
        indexer::run_pass_with_budget(&state, &ctx, std::time::Duration::from_millis(1))
            .await
            .unwrap()
            .published
    );
    sqlx::raw_sql("DROP TRIGGER bootstrap_land_fold ON land_authz.token_right; DROP FUNCTION public.bootstrap_land_fold();")
        .execute(&db.pool).await.unwrap();
    for sql_stall in [false, true] {
        let previous = cursor(&db.pool, NETWORK_MAINNET)
            .await
            .unwrap()
            .unwrap()
            .folded_block;
        let next = chain.head.fetch_add(100, Ordering::SeqCst) + 50;
        chain.push(transfer(
            next,
            0,
            LAND,
            ALICE,
            if sql_stall { CARL } else { BOB },
            TOKEN_37_55,
        ));
        if sql_stall {
            sqlx::raw_sql("CREATE FUNCTION public.slow_land_fold() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_sleep(5); RETURN NEW; END $$;
                CREATE TRIGGER slow_land_fold BEFORE INSERT OR UPDATE ON land_authz.token_right FOR EACH ROW EXECUTE FUNCTION public.slow_land_fold();")
                .execute(&db.pool).await.unwrap();
        } else {
            // The second head request is after durable ingest and fold.
            *chain.block_number_hold.lock() = Some(1);
        }
        let pass =
            indexer::run_pass_with_budget(&state, &ctx, std::time::Duration::from_millis(800));
        let result = tokio::time::timeout(std::time::Duration::from_secs(2), pass)
            .await
            .unwrap();
        let error = format!("{:#}", result.unwrap_err());
        let row = cursor(&db.pool, NETWORK_MAINNET).await.unwrap().unwrap();
        assert!(
            row.last_block >= next as i64,
            "ingest progress must survive"
        );
        assert_eq!(row.folded_block, previous, "timeout must not publish");
        assert_eq!(event_count(&db.pool).await, if sql_stall { 3 } else { 2 });
        // A server still executing the abandoned fold would retain this
        // transaction lock (and prevent the next pass from folding).
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let mut tx = db.pool.begin().await.unwrap();
                let free: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended('land-authz-fold:' || $1, 0))")
                    .bind(NETWORK_MAINNET).fetch_one(&mut *tx).await.unwrap();
                tx.rollback().await.unwrap();
                if free { break; }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }).await.expect("abandoned SQL must release fold lock within the live budget");
        if sql_stall {
            assert!(error.contains("folding the log"), "{error}");
        } else {
            assert!(error.contains("publication deadline"), "{error}");
        }
        if sql_stall {
            sqlx::raw_sql("DROP TRIGGER slow_land_fold ON land_authz.token_right; DROP FUNCTION public.slow_land_fold();").execute(&db.pool).await.unwrap();
        } else {
            chain.block_number_release.notify_one();
        }
        assert!(indexer::run_pass(&state, &ctx).await.unwrap().published);
        assert!(
            cursor(&db.pool, NETWORK_MAINNET)
                .await
                .unwrap()
                .unwrap()
                .folded_block
                > previous
        );
    }
    db.drop().await;
}
