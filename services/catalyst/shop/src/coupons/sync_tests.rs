//! The coupon import against PostgreSQL (`CATALYST_TEST_DATABASE_URL`;
//! skipped without it): a fake upstream of discounted listings and a fake
//! CouponManager whose answer is set per signer.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{
    Budget, CouponUpstream, SyncError, SyncState, Tick, load_state, signed_time, signed_word,
};
use crate::coupons::component_tests::{NOW_FOR_DB, signed_for, signed_with_salt};
use crate::coupons::types::{CouponChainIndexes, CouponChainState, CouponCreation};
use crate::coupons::{ChainReadError, CouponChainReader, CouponsComponent};
use crate::market::listings::checks_json;

const UPSTREAM: &str = "https://marketplace-api.example";
const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;

struct Db {
    pool: PgPool,
    db: crate::db::scratch::OwnedDatabase,
}

impl Db {
    async fn create() -> Option<Self> {
        let Some(db) =
            crate::db::scratch::OwnedDatabase::new("cps", crate::db::scratch::Schema::Full, 4)
                .await
        else {
            eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
            return None;
        };
        Some(Self {
            pool: db.pool.clone(),
            db,
        })
    }

    async fn drop(self) {
        self.db.drop().await;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Accepts,
    /// The signature indexes moved past the coupon's: refused.
    StaleIndex,
    /// The read fails: retried next pass.
    ReadFails,
}

type Hook = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

#[derive(Default)]
struct Manager {
    by_signer: Mutex<HashMap<String, Answer>>,
    asked: AtomicUsize,
    /// Run once, inside the first index read: what happens between the import's held lookup and its insert.
    before_answer: tokio::sync::Mutex<Option<Hook>>,
}

impl Manager {
    fn set(&self, signer: &str, answer: Answer) {
        self.by_signer
            .lock()
            .unwrap()
            .insert(signer.to_lowercase(), answer);
    }
    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl CouponChainReader for Manager {
    async fn read_coupon_allowed(
        &self,
        _chain: i64,
        _manager: &str,
        _coupon: &str,
    ) -> Result<bool, ChainReadError> {
        Ok(true)
    }
    async fn read_indexes(
        &self,
        _chain: i64,
        _manager: &str,
        signer: &str,
    ) -> Result<CouponChainIndexes, ChainReadError> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let hook = self.before_answer.lock().await.take();
        if let Some(hook) = hook {
            hook.await;
        }
        let answer = self
            .by_signer
            .lock()
            .unwrap()
            .get(&signer.to_lowercase())
            .copied()
            .unwrap_or(Answer::Accepts);
        match answer {
            Answer::Accepts => Ok(CouponChainIndexes {
                contract_signature_index: 0,
                signer_signature_index: 0,
            }),
            Answer::StaleIndex => Ok(CouponChainIndexes {
                contract_signature_index: 0,
                signer_signature_index: 1,
            }),
            Answer::ReadFails => Err(ChainReadError::Rpc("the manager read timed out".into())),
        }
    }
    async fn read_state(
        &self,
        _chain: i64,
        _manager: &str,
        _keys: &[String],
    ) -> Result<CouponChainState, ChainReadError> {
        Ok(CouponChainState {
            uses: 0,
            cancelled: false,
        })
    }
}

/// The upstream's listings, paged as asked; `ignore_skip` answers the first
/// page whatever the offset.
#[derive(Default)]
struct Feed {
    rows: Mutex<Vec<Value>>,
    ignore_skip: bool,
    pages: AtomicUsize,
    /// Every offset asked for, in order.
    skips: Mutex<Vec<u64>>,
}

impl Feed {
    fn of(rows: Vec<Value>) -> Self {
        Self {
            rows: Mutex::new(rows),
            ..Self::default()
        }
    }
}

#[async_trait]
impl CouponUpstream for Feed {
    async fn page(&self, skip: u64, first: usize) -> Result<Vec<Value>, String> {
        self.pages.fetch_add(1, Ordering::SeqCst);
        self.skips.lock().unwrap().push(skip);
        let rows = self.rows.lock().unwrap();
        let start = if self.ignore_skip {
            0
        } else {
            usize::try_from(skip).unwrap()
        };
        Ok(rows.iter().skip(start).take(first).cloned().collect())
    }
}

/// A listing the upstream answers for `coupon`, with the metadata only its
/// GET carries (id, root, uses so far, proof, manager) beside the nine
/// creation fields.
fn listing(trade: &str, coupon: &CouponCreation) -> Value {
    json!({
        "tradeId": trade,
        "listingType": "primary",
        "chainId": coupon.chain_id,
        "network": coupon.network,
        "contractAddress": coupon.collections[0],
        "itemId": "0",
        "priceCredits": 14,
        "compareAtCredits": 20,
        "coupon": {
            "id": "61ea7c2a-6ccd-423b-a8cb-e666707d9066",
            "root": format!("0x{}", "ab".repeat(32)),
            "used": 2,
            "proof": [],
            "couponManager": "0x655fdfa91d69ea49f4ce1a8f7f7e2622c8630813",
            "signer": coupon.signer,
            "checks": checks_json(&coupon.checks),
            "couponAddress": coupon.coupon_address,
            "discountType": coupon.discount_type,
            "discount": coupon.discount,
            "collections": coupon.collections,
            "signature": coupon.signature,
        }
    })
}

/// `seed`'s coupon for its own collection (`0x00…<seed>`), registered as
/// that wallet's in the collections mirror.
async fn creator_coupon(pool: &PgPool, seed: u8, effective: i64) -> CouponCreation {
    let collection = format!("0x{:040x}", 0xc0_0000 + u32::from(seed));
    let (coupon, signer) = signed_for(seed, &collection, 300_000, effective);
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ('matic', $1, 137, 'Mine', $2, $2, 'urn:x', true, true, false, 1, 1, 1, timezone('UTC', now())) \
         ON CONFLICT DO NOTHING",
    )
    .bind(&collection)
    .bind(&signer)
    .execute(pool)
    .await
    .unwrap();
    coupon
}

fn clock() -> i64 {
    NOW_FOR_DB
}

fn serves_all(_: i64) -> bool {
    true
}

fn serves_none(_: i64) -> bool {
    false
}

struct Run<'a> {
    pool: &'a PgPool,
    component: &'a CouponsComponent,
    feed: &'a Feed,
    page_size: usize,
    budget: Budget,
    serves: &'a (dyn Fn(i64) -> bool + Sync),
    ctx: Option<&'a crate::jobs::JobContext>,
}

impl Run<'_> {
    async fn tick(&self) -> Result<super::TickReport, SyncError> {
        Tick {
            component: self.component,
            pool: self.pool,
            upstream: self.feed,
            upstream_url: UPSTREAM,
            page_size: self.page_size,
            serves_chain: self.serves,
            budget: self.budget,
            ctx: self.ctx,
            now_ms: &clock,
        }
        .run()
        .await
    }
}

async fn stored(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM shop.coupons")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn stored_for(pool: &PgPool, signer: &str) -> bool {
    sqlx::query_scalar::<_, i64>("SELECT count(*) FROM shop.coupons WHERE signer = $1")
        .bind(signer.to_lowercase())
        .fetch_one(pool)
        .await
        .unwrap()
        == 1
}

/// A job context under a lease this process holds, its namespace.
async fn leased_ctx(pool: &PgPool) -> (crate::jobs::Jobs, crate::jobs::JobContext, String) {
    let namespace = format!("test-{}", uuid::Uuid::new_v4().simple());
    let jobs = crate::jobs::Jobs::with_leases(
        pool.clone(),
        crate::jobs::LeaseSettings {
            namespace: namespace.clone(),
            ..Default::default()
        },
    );
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    jobs.spawn_leased("coupon-sync", move |ctx: crate::jobs::JobContext| {
        let tx = tx.clone();
        async move {
            let _ = tx.send(ctx.clone());
            ctx.cancel.cancelled().await;
            Ok(())
        }
    });
    let ctx = rx.recv().await.expect("the leased body ran");
    (jobs, ctx, namespace)
}

/// A job context under a lease another process has since claimed.
async fn superseded_ctx(pool: &PgPool) -> (crate::jobs::Jobs, crate::jobs::JobContext) {
    let namespace = format!("test-{}", uuid::Uuid::new_v4().simple());
    let jobs = crate::jobs::Jobs::with_leases(
        pool.clone(),
        crate::jobs::LeaseSettings {
            namespace: namespace.clone(),
            ..Default::default()
        },
    );
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    jobs.spawn_leased("coupon-sync", move |ctx: crate::jobs::JobContext| {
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
    .bind("coupon-sync")
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(claimed.rows_affected(), 1);
    (jobs, ctx)
}

const UNBOUNDED: Budget = Budget {
    pages: None,
    validations: None,
};

#[tokio::test]
async fn a_valid_coupon_is_imported_once_and_the_next_pass_holds_it_without_asking_the_manager() {
    let Some(db) = Db::create().await else { return };
    let a = creator_coupon(&db.pool, 1, NOW_FOR_DB).await;
    let manager = Arc::new(Manager::default());
    let component = CouponsComponent::new(db.pool.clone(), manager.clone());
    // three listings of one coupon: asked about once
    let feed = Feed::of(vec![
        listing("t1", &a),
        listing("t2", &a),
        listing("t3", &a),
    ]);
    let run = Run {
        pool: &db.pool,
        component: &component,
        feed: &feed,
        page_size: 10,
        budget: UNBOUNDED,
        serves: &serves_all,
        ctx: None,
    };
    let first = run.tick().await.unwrap();
    assert_eq!(
        (first.imported, first.duplicates, first.completed),
        (1, 2, true)
    );
    assert_eq!(manager.asked(), 1);
    assert!(stored_for(&db.pool, &a.signer).await);
    let state: SyncState = load_state(&db.pool).await.unwrap().unwrap();
    assert_eq!((state.pass, state.next_row, state.imported), (1, 3, 1));

    let second = run.tick().await.unwrap();
    assert_eq!((second.held, second.imported), (1, 0));
    assert_eq!(manager.asked(), 1, "a held coupon costs no manager read");
    assert_eq!(load_state(&db.pool).await.unwrap().unwrap().pass, 2);
    db.drop().await;
}

/// Budget one: a coupon the manager refuses is recorded and left behind the
/// cursor, so the next tick (another worker, after a lease handoff) reaches
/// the valid one after it; the next pass asks about the refused one again.
#[tokio::test]
async fn a_refused_coupon_never_stalls_the_rows_after_it_and_the_next_pass_asks_again() {
    for failure in [Answer::StaleIndex, Answer::ReadFails] {
        let Some(db) = Db::create().await else { return };
        let a = creator_coupon(&db.pool, 2, NOW_FOR_DB).await;
        let b = creator_coupon(&db.pool, 3, NOW_FOR_DB).await;
        let manager = Arc::new(Manager::default());
        manager.set(&a.signer, failure);
        let component = CouponsComponent::new(db.pool.clone(), manager.clone());
        let feed = Feed::of(vec![listing("ta", &a), listing("tb", &b)]);
        let run = Run {
            pool: &db.pool,
            component: &component,
            feed: &feed,
            page_size: 10,
            budget: Budget {
                pages: None,
                validations: Some(1),
            },
            serves: &serves_all,
            ctx: None,
        };
        let tick1 = run.tick().await.unwrap();
        assert!(tick1.partial, "{failure:?}");
        assert_eq!(manager.asked(), 1);
        assert_eq!(load_state(&db.pool).await.unwrap().unwrap().next_row, 1);
        assert!(!stored_for(&db.pool, &a.signer).await);

        // the successor, after the handoff: resumes at row 1
        let tick2 = run.tick().await.unwrap();
        assert_eq!((tick2.imported, tick2.completed), (1, true), "{failure:?}");
        assert_eq!(manager.asked(), 2, "one manager call per tick");
        assert!(stored_for(&db.pool, &b.signer).await, "B before A recovers");

        manager.set(&a.signer, Answer::Accepts);
        let pass2 = run.tick().await.unwrap();
        assert_eq!(pass2.imported, 1, "{failure:?}");
        assert!(stored_for(&db.pool, &a.signer).await);
        db.drop().await;
    }
}

/// Two full pages of distinct listings that all carry coupon A, then B on
/// the third: the fingerprints differ, A is asked about once, B is reached.
#[tokio::test]
async fn distinct_listings_sharing_a_coupon_are_new_pages_and_the_coupon_is_asked_once() {
    let Some(db) = Db::create().await else { return };
    let a = creator_coupon(&db.pool, 4, NOW_FOR_DB).await;
    let b = creator_coupon(&db.pool, 5, NOW_FOR_DB).await;
    let manager = Arc::new(Manager::default());
    let component = CouponsComponent::new(db.pool.clone(), manager.clone());
    let feed = Feed::of(vec![
        listing("a1", &a),
        listing("a2", &a),
        listing("a3", &a),
        listing("a4", &a),
        listing("b1", &b),
    ]);
    let run = Run {
        pool: &db.pool,
        component: &component,
        feed: &feed,
        page_size: 2,
        budget: UNBOUNDED,
        serves: &serves_all,
        ctx: None,
    };
    let report = run.tick().await.unwrap();
    assert_eq!(
        (
            report.pages,
            report.imported,
            report.duplicates,
            report.completed
        ),
        (3, 2, 3, true)
    );
    assert_eq!(manager.asked(), 2);
    db.drop().await;
}

/// An upstream that answers the same page at every offset fails the pass,
/// also when one page a tick spreads the two reads over two ticks.
#[tokio::test]
async fn an_upstream_that_ignores_skip_fails_the_pass() {
    for pages_per_tick in [None, Some(1)] {
        let Some(db) = Db::create().await else { return };
        let a = creator_coupon(&db.pool, 6, NOW_FOR_DB).await;
        let b = creator_coupon(&db.pool, 7, NOW_FOR_DB).await;
        let manager = Arc::new(Manager::default());
        let component = CouponsComponent::new(db.pool.clone(), manager.clone());
        let feed = Feed {
            ignore_skip: true,
            ..Feed::of(vec![listing("a", &a), listing("b", &b), listing("c", &a)])
        };
        let run = Run {
            pool: &db.pool,
            component: &component,
            feed: &feed,
            page_size: 2,
            budget: Budget {
                pages: pages_per_tick,
                validations: None,
            },
            serves: &serves_all,
            ctx: None,
        };
        let outcome = match run.tick().await {
            Ok(first) => {
                assert!(first.partial);
                run.tick().await
            }
            failed => failed,
        };
        assert!(
            matches!(outcome, Err(SyncError::Failed(_))),
            "{pages_per_tick:?}: {outcome:?}"
        );
        let state = load_state(&db.pool).await.unwrap().unwrap();
        assert!(state.failed && state.completed_at.is_some());
        assert!(state.last_error.unwrap().contains("ignores skip"));
        db.drop().await;
    }
}

/// On one page: malformed creations beside valid ones (a field the signature doesn't cover is dropped), and a malformed copy
/// of a coupon before a valid copy of it. Only valid candidates reach the
/// manager, and the valid copy is not taken for a duplicate.
#[tokio::test]
async fn malformed_rows_are_refused_locally_and_never_shadow_a_valid_copy() {
    let Some(db) = Db::create().await else { return };
    let a = creator_coupon(&db.pool, 8, NOW_FOR_DB).await;
    let b = creator_coupon(&db.pool, 9, NOW_FOR_DB).await;
    let manager = Arc::new(Manager::default());
    let component = CouponsComponent::new(db.pool.clone(), manager.clone());
    let mut repeated = listing("r", &b);
    let collection = b.collections[0].clone();
    repeated["coupon"]["collections"] = json!([collection, collection]);
    let mut unknown_check = listing("u", &b);
    unknown_check["coupon"]["checks"]["surprise"] = json!(true);
    let mut unsigned = listing("s", &b);
    unsigned["coupon"]
        .as_object_mut()
        .unwrap()
        .remove("signature");
    let mut tampered_a = listing("ta", &a);
    tampered_a["coupon"]["discount"] = json!(700_000);
    let feed = Feed::of(vec![
        repeated,
        unknown_check,
        unsigned,
        tampered_a,
        listing("a", &a),
        json!({ "tradeId": "no-coupon", "chainId": 137 }),
    ]);
    let run = Run {
        pool: &db.pool,
        component: &component,
        feed: &feed,
        page_size: 10,
        budget: UNBOUNDED,
        serves: &serves_all,
        ctx: None,
    };
    let report = run.tick().await.unwrap();
    // A field the signature doesn't cover is dropped, not stored: B's copy with one is B as signed.
    assert_eq!(
        (report.refused, report.imported, report.no_coupon),
        (3, 2, 1)
    );
    assert_eq!(
        manager.asked(),
        2,
        "only the valid candidates reached the manager"
    );
    assert!(stored_for(&db.pool, &a.signer).await);
    assert!(stored_for(&db.pool, &b.signer).await);
    assert!(
        stored_checks(&db.pool, &b.signer)
            .await
            .get("surprise")
            .is_none()
    );
    db.drop().await;
}

#[tokio::test]
async fn a_chain_no_endpoint_serves_is_counted_and_never_asked() {
    let Some(db) = Db::create().await else { return };
    let a = creator_coupon(&db.pool, 10, NOW_FOR_DB).await;
    let manager = Arc::new(Manager::default());
    let component = CouponsComponent::new(db.pool.clone(), manager.clone());
    let feed = Feed::of(vec![listing("a", &a)]);
    let run = Run {
        pool: &db.pool,
        component: &component,
        feed: &feed,
        page_size: 10,
        budget: UNBOUNDED,
        serves: &serves_none,
        ctx: None,
    };
    let report = run.tick().await.unwrap();
    assert_eq!((report.no_rpc, report.imported), (1, 0));
    assert_eq!(manager.asked(), 0);
    db.drop().await;
}

/// The collections the creator check reads are unavailable: the tick stops
/// at that row without moving past it, and once they are back the same row
/// is read again and imported.
#[tokio::test]
async fn a_dependency_outage_stops_at_the_row_and_recovery_reads_it_again() {
    let Some(db) = Db::create().await else { return };
    let a = creator_coupon(&db.pool, 11, NOW_FOR_DB).await;
    let manager = Arc::new(Manager::default());
    let component = CouponsComponent::new(db.pool.clone(), manager.clone());
    let feed = Feed::of(vec![listing("a", &a)]);
    let run = Run {
        pool: &db.pool,
        component: &component,
        feed: &feed,
        page_size: 10,
        budget: UNBOUNDED,
        serves: &serves_all,
        ctx: None,
    };
    sqlx::query("ALTER TABLE shop.collections RENAME TO collections_away")
        .execute(&db.pool)
        .await
        .unwrap();
    let down = run.tick().await;
    assert!(matches!(down, Err(SyncError::Outage(_))), "{down:?}");
    assert_eq!(load_state(&db.pool).await.unwrap().unwrap().next_row, 0);
    assert_eq!(stored(&db.pool).await, 0);
    assert_eq!(manager.asked(), 0);
    sqlx::query("ALTER TABLE shop.collections_away RENAME TO collections")
        .execute(&db.pool)
        .await
        .unwrap();
    let back = run.tick().await.unwrap();
    assert_eq!((back.imported, back.completed), (1, true));
    db.drop().await;
}

/// A pass whose lease another process took stores nothing: no admitted
/// coupon, no checkpoint, no completion and no failure over the successor's
/// state.
#[tokio::test]
async fn a_superseded_pass_writes_nothing_over_its_successor() {
    let Some(db) = Db::create().await else { return };
    let a = creator_coupon(&db.pool, 12, NOW_FOR_DB).await;
    let manager = Arc::new(Manager::default());
    let component = CouponsComponent::new(db.pool.clone(), manager.clone());
    let (_jobs, stale) = superseded_ctx(&db.pool).await;

    // the successor's checkpoint: a pass in progress at row 0
    let empty = Feed::default();
    Run {
        pool: &db.pool,
        component: &component,
        feed: &empty,
        page_size: 10,
        budget: Budget {
            pages: Some(0),
            validations: None,
        },
        serves: &serves_all,
        ctx: None,
    }
    .tick()
    .await
    .unwrap();
    let before = load_state(&db.pool).await.unwrap().unwrap();
    assert!(before.started_at.is_some() && before.completed_at.is_none());

    // admission: the coupon is not stored, the cursor not moved
    let feed = Feed::of(vec![listing("a", &a)]);
    let run = Run {
        pool: &db.pool,
        component: &component,
        feed: &feed,
        page_size: 10,
        budget: UNBOUNDED,
        serves: &serves_all,
        ctx: Some(&stale),
    };
    assert!(matches!(run.tick().await, Err(SyncError::Fenced(_))));
    assert_eq!(stored(&db.pool).await, 0);
    assert_eq!(load_state(&db.pool).await.unwrap().unwrap(), before);

    // completion: a short page with nothing to admit
    let nothing = Feed::of(vec![json!({ "tradeId": "no-coupon" })]);
    let run = Run {
        feed: &nothing,
        ..run
    };
    assert!(matches!(run.tick().await, Err(SyncError::Fenced(_))));
    assert_eq!(load_state(&db.pool).await.unwrap().unwrap(), before);

    // failure: the same page answered at another offset
    let print = super::fingerprint(&[json!({ "tradeId": "no-coupon" })]);
    sqlx::query("UPDATE shop.coupon_sync_state SET next_row = 10, last_page_skip = 0, last_page_fingerprint = $1")
        .bind(&print)
        .execute(&db.pool)
        .await
        .unwrap();
    let before = load_state(&db.pool).await.unwrap().unwrap();
    let repeat = Feed {
        ignore_skip: true,
        ..Feed::of(vec![json!({ "tradeId": "no-coupon" })])
    };
    let run = Run {
        feed: &repeat,
        ..run
    };
    assert!(matches!(run.tick().await, Err(SyncError::Fenced(_))));
    let after = load_state(&db.pool).await.unwrap().unwrap();
    assert_eq!(after, before);
    assert!(!after.failed);
    db.drop().await;
}

/// History is never announced: a coupon that took effect three days before
/// its import has its announcement closed with it; one that took effect two
/// hours before is left to the producer.
#[tokio::test]
async fn an_imported_coupon_from_before_the_announcement_window_is_closed_with_it() {
    let Some(db) = Db::create().await else { return };
    let old = creator_coupon(&db.pool, 13, NOW_FOR_DB - 3 * DAY).await;
    let recent = creator_coupon(&db.pool, 14, NOW_FOR_DB - 2 * HOUR).await;
    let manager = Arc::new(Manager::default());
    let component = CouponsComponent::new(db.pool.clone(), manager.clone());
    let feed = Feed::of(vec![listing("old", &old), listing("recent", &recent)]);
    let run = Run {
        pool: &db.pool,
        component: &component,
        feed: &feed,
        page_size: 10,
        budget: UNBOUNDED,
        serves: &serves_all,
        ctx: None,
    };
    assert_eq!(run.tick().await.unwrap().imported, 2);
    let closed = |signer: String| {
        let pool = db.pool.clone();
        async move {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM shop.coupon_favorites_announcement a \
                 JOIN shop.coupons c ON c.id = a.coupon_id \
                 WHERE c.signer = $1 AND a.notified_at IS NOT NULL)",
            )
            .bind(signer.to_lowercase())
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert!(
        closed(old.signer.clone()).await,
        "three days old: closed at import"
    );
    assert!(
        !closed(recent.signer.clone()).await,
        "two hours old: the producer's to announce"
    );
    db.drop().await;
}

/// When the public POST stores the coupon first, the import finds it held.
#[tokio::test]
async fn a_coupon_the_post_stored_first_is_held_for_the_import() {
    let Some(db) = Db::create().await else { return };
    let a = creator_coupon(&db.pool, 15, NOW_FOR_DB).await;
    let manager = Arc::new(Manager::default());
    let component = CouponsComponent::new(db.pool.clone(), manager.clone());
    let row = listing("a", &a);
    let posted: CouponCreation = serde_json::from_value(super::project(&row).unwrap()).unwrap();
    let signer = posted.signer.clone();
    component
        .add_coupon(posted, &signer, NOW_FOR_DB)
        .await
        .unwrap();
    let feed = Feed::of(vec![row]);
    let run = Run {
        pool: &db.pool,
        component: &component,
        feed: &feed,
        page_size: 10,
        budget: UNBOUNDED,
        serves: &serves_all,
        ctx: None,
    };
    let report = run.tick().await.unwrap();
    assert_eq!((report.held, report.imported), (1, 0));
    assert_eq!(stored(&db.pool).await, 1);
    db.drop().await;
}

/// With the validation budget spent on a full page, the tick stops before asking for the next page; the
/// next tick asks from the cursor. A tick that spends it on the last row of a short page completes.
#[tokio::test]
async fn a_spent_validation_budget_stops_before_the_next_page_and_a_short_page_still_completes() {
    let Some(db) = Db::create().await else { return };
    let a = creator_coupon(&db.pool, 16, NOW_FOR_DB).await;
    let b = creator_coupon(&db.pool, 17, NOW_FOR_DB).await;
    let manager = Arc::new(Manager::default());
    let component = CouponsComponent::new(db.pool.clone(), manager.clone());
    let feed = Feed::of(vec![listing("a", &a), listing("b", &b)]);
    let run = Run {
        pool: &db.pool,
        component: &component,
        feed: &feed,
        page_size: 1,
        budget: Budget {
            pages: None,
            validations: Some(1),
        },
        serves: &serves_all,
        ctx: None,
    };
    let skips = || feed.skips.lock().unwrap().clone();
    assert!(run.tick().await.unwrap().partial);
    assert_eq!(
        skips(),
        vec![0],
        "no page asked for after the budget was spent"
    );
    assert_eq!(load_state(&db.pool).await.unwrap().unwrap().next_row, 1);
    assert!(run.tick().await.unwrap().partial);
    assert_eq!(skips(), vec![0, 1]);
    assert!(stored_for(&db.pool, &b.signer).await);
    let last = run.tick().await.unwrap();
    assert!(last.completed);
    assert_eq!(skips(), vec![0, 1, 2]);

    // the last validation spent on the last row of a short page: the pass completes in that tick
    let Some(db2) = Db::create().await else {
        return;
    };
    let c = creator_coupon(&db2.pool, 18, NOW_FOR_DB).await;
    let component2 = CouponsComponent::new(db2.pool.clone(), manager.clone());
    let short = Feed::of(vec![listing("c", &c)]);
    let run2 = Run {
        pool: &db2.pool,
        component: &component2,
        feed: &short,
        page_size: 10,
        budget: Budget {
            pages: None,
            validations: Some(1),
        },
        serves: &serves_all,
        ctx: None,
    };
    let done = run2.tick().await.unwrap();
    assert!(done.completed && !done.partial);
    assert_eq!(short.skips.lock().unwrap().clone(), vec![0]);
    db.drop().await;
    db2.drop().await;
}

/// Budget one, listings A, A, B, A's manager read failing: the successor skips the second A (asked this
/// pass already), reaches B, and the next pass asks about A again.
#[tokio::test]
async fn a_coupon_asked_about_this_pass_is_not_asked_again_by_the_successor() {
    let Some(db) = Db::create().await else { return };
    let a = creator_coupon(&db.pool, 19, NOW_FOR_DB).await;
    let b = creator_coupon(&db.pool, 20, NOW_FOR_DB).await;
    let manager = Arc::new(Manager::default());
    manager.set(&a.signer, Answer::ReadFails);
    let component = CouponsComponent::new(db.pool.clone(), manager.clone());
    let feed = Feed::of(vec![listing("a1", &a), listing("a2", &a), listing("b", &b)]);
    let run = Run {
        pool: &db.pool,
        component: &component,
        feed: &feed,
        page_size: 10,
        budget: Budget {
            pages: None,
            validations: Some(1),
        },
        serves: &serves_all,
        ctx: None,
    };
    let first = run.tick().await.unwrap();
    assert_eq!((first.retry, first.partial), (1, true));
    assert_eq!(manager.asked(), 1);
    // the successor (a new worker: only what was stored)
    let second = run.tick().await.unwrap();
    assert_eq!(
        (second.duplicates, second.imported, second.completed),
        (1, 1, true)
    );
    assert_eq!(
        manager.asked(),
        2,
        "the second A is not asked about again this pass"
    );
    assert!(stored_for(&db.pool, &b.signer).await);
    manager.set(&a.signer, Answer::Accepts);
    let pass2 = run.tick().await.unwrap();
    assert_eq!(pass2.imported, 1);
    assert_eq!(manager.asked(), 3);
    assert!(stored_for(&db.pool, &a.signer).await);
    db.drop().await;
}

/// A fence check that fails (the database, not another acquisition) rolls the write back and is
/// reported as the database's error, on a checkpoint and on an admission: never as a handoff.
#[tokio::test]
async fn a_failed_fence_read_rolls_back_and_is_an_error_not_a_handoff() {
    let Some(db) = Db::create().await else { return };
    let a = creator_coupon(&db.pool, 21, NOW_FOR_DB).await;
    let manager = Arc::new(Manager::default());
    let component = CouponsComponent::new(db.pool.clone(), manager.clone());
    let (_jobs, ctx, _) = leased_ctx(&db.pool).await;
    let feed = Feed::of(vec![listing("a", &a)]);
    let run = Run {
        pool: &db.pool,
        component: &component,
        feed: &feed,
        page_size: 10,
        budget: UNBOUNDED,
        serves: &serves_all,
        ctx: Some(&ctx),
    };
    sqlx::query("ALTER TABLE ops.job_lease_fence RENAME TO job_lease_fence_away")
        .execute(&db.pool)
        .await
        .unwrap();
    // the checkpoint that starts the pass
    let checkpoint = run.tick().await;
    assert!(
        matches!(checkpoint, Err(SyncError::Db(_))),
        "{checkpoint:?}"
    );
    assert!(load_state(&db.pool).await.unwrap().is_none(), "rolled back");

    // the admission, on a pass a successor started
    let empty = Feed::default();
    Run {
        feed: &empty,
        budget: Budget {
            pages: Some(0),
            validations: None,
        },
        ctx: None,
        ..run
    }
    .tick()
    .await
    .unwrap();
    let before = load_state(&db.pool).await.unwrap().unwrap();
    let admission = run.tick().await;
    assert!(matches!(admission, Err(SyncError::Db(_))), "{admission:?}");
    assert_eq!(stored(&db.pool).await, 0, "the coupon's insert rolled back");
    assert_eq!(load_state(&db.pool).await.unwrap().unwrap(), before);
    sqlx::query("ALTER TABLE ops.job_lease_fence_away RENAME TO job_lease_fence")
        .execute(&db.pool)
        .await
        .unwrap();
    db.drop().await;
}

/// The public POST commits between the import's held lookup and its insert: one coupon and one state
/// row, the import's outcome held after the one manager read it paid for, and the coupon announced as
/// a POST's is (the import closes nothing it didn't store).
#[tokio::test]
async fn the_post_committing_between_the_held_lookup_and_the_insert_wins_and_the_import_holds() {
    let Some(db) = Db::create().await else { return };
    let a = creator_coupon(&db.pool, 22, NOW_FOR_DB - 3 * DAY).await;
    let row = listing("a", &a);
    let manager = Arc::new(Manager::default());
    let post = CouponsComponent::new(db.pool.clone(), Arc::new(Manager::default()));
    let creation: CouponCreation = serde_json::from_value(super::project(&row).unwrap()).unwrap();
    let signer = creation.signer.clone();
    *manager.before_answer.lock().await = Some(Box::pin(async move {
        post.add_coupon(creation, &signer, NOW_FOR_DB)
            .await
            .unwrap();
    }));
    let component = CouponsComponent::new(db.pool.clone(), manager.clone());
    let feed = Feed::of(vec![row]);
    let run = Run {
        pool: &db.pool,
        component: &component,
        feed: &feed,
        page_size: 10,
        budget: UNBOUNDED,
        serves: &serves_all,
        ctx: None,
    };
    let report = run.tick().await.unwrap();
    assert_eq!(
        (report.held, report.imported, report.validations),
        (1, 0, 1)
    );
    assert_eq!(stored(&db.pool).await, 1);
    let states: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.coupon_state")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(states, 1);
    let announced: i64 =
        sqlx::query_scalar("SELECT count(*) FROM shop.coupon_favorites_announcement")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        announced, 0,
        "the POST's coupon is the producer's to judge, as any POST's"
    );
    db.drop().await;
}

async fn stored_checks(pool: &PgPool, signer: &str) -> Value {
    sqlx::query_scalar("SELECT checks FROM shop.coupons WHERE signer = $1")
        .bind(signer.to_lowercase())
        .fetch_one(pool)
        .await
        .unwrap()
}

/// What the upstream adds to `checks` beyond what the coupon signs, or how it spells a signed value,
/// never reaches storage: only the signed fields are kept, each in its signed form.
#[tokio::test]
async fn only_what_the_coupon_signed_is_stored_whatever_the_upstream_adds_or_respells() {
    let Some(db) = Db::create().await else { return };
    let collection = format!("0x{:040x}", 0xc0_0000 + 23u32);
    let salt = format!("0x{}11", "00".repeat(31));
    let (coupon, signer) = signed_with_salt(23, &collection, &salt);
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ('matic', $1, 137, 'Mine', $2, $2, 'urn:x', true, true, false, 1, 1, 1, timezone('UTC', now()))",
    )
    .bind(&collection)
    .bind(&signer)
    .execute(&db.pool)
    .await
    .unwrap();
    let mut row = listing("a", &coupon);
    // an unsigned proof of any size, a short and upper-case salt, and a time off by 999 ms
    row["coupon"]["checks"]["allowedProof"] = json!(vec![format!("0x{}", "ab".repeat(32)); 500]);
    row["coupon"]["checks"]["salt"] = json!("0X11");
    let effective = row["coupon"]["checks"]["effective"].as_i64().unwrap();
    row["coupon"]["checks"]["effective"] = json!(effective + 999);
    let manager = Arc::new(Manager::default());
    let component = CouponsComponent::new(db.pool.clone(), manager.clone());
    let feed = Feed::of(vec![row]);
    let run = Run {
        pool: &db.pool,
        component: &component,
        feed: &feed,
        page_size: 10,
        budget: UNBOUNDED,
        serves: &serves_all,
        ctx: None,
    };
    assert_eq!(run.tick().await.unwrap().imported, 1);
    let checks = stored_checks(&db.pool, &signer).await;
    assert!(checks.get("allowedProof").is_none(), "{checks}");
    assert_eq!(checks["salt"], json!(salt));
    assert_eq!(checks["effective"], json!(effective));
    db.drop().await;
}

/// A tick resuming inside a page reads an overlapping window: listings added ahead can make it read the
/// same listings as the page before at another offset, which is not an upstream ignoring skip.
#[tokio::test]
async fn listings_added_ahead_of_a_page_left_midway_do_not_fail_the_pass() {
    let Some(db) = Db::create().await else { return };
    let a = creator_coupon(&db.pool, 24, NOW_FOR_DB).await;
    let b = creator_coupon(&db.pool, 25, NOW_FOR_DB).await;
    let x = creator_coupon(&db.pool, 26, NOW_FOR_DB).await;
    let manager = Arc::new(Manager::default());
    let component = CouponsComponent::new(db.pool.clone(), manager.clone());
    let feed = Feed::of(vec![listing("a", &a), listing("b", &b)]);
    let run = Run {
        pool: &db.pool,
        component: &component,
        feed: &feed,
        page_size: 2,
        budget: Budget {
            pages: None,
            validations: Some(1),
        },
        serves: &serves_all,
        ctx: None,
    };
    assert!(run.tick().await.unwrap().partial);
    assert_eq!(load_state(&db.pool).await.unwrap().unwrap().next_row, 1);
    // one listing added ahead: the window from row 1 reads [a, b] again
    feed.rows.lock().unwrap().insert(0, listing("x", &x));
    let resumed = run.tick().await.unwrap();
    assert_eq!(resumed.imported, 1, "{resumed:?}");
    assert!(stored_for(&db.pool, &b.signer).await);
    let state = load_state(&db.pool).await.unwrap().unwrap();
    assert!(!state.failed, "{state:?}");
    assert_eq!(state.next_row, 3);
    db.drop().await;
}

/// The signer reads a time as whole seconds and anything before the epoch as 0,
/// and a hex word left-padded, `0x` alone being the zero word: each is stored so.
#[test]
fn times_and_words_are_kept_as_the_signer_reads_them() {
    let number = |text: &str| serde_json::from_str::<Value>(text).unwrap();
    for (sent, kept) in [
        ("1800000000999", json!(1_800_000_000_000_u64)),
        ("1800000000999.0", json!(1_800_000_000_000_u64)),
        ("1.800000000999e12", json!(1_800_000_000_000_u64)),
        ("-1500", json!(0)),
        ("-9223372036854775808", json!(0)),
        ("-9.223372036854775808e18", json!(0)),
    ] {
        assert_eq!(signed_time(&number(sent)), kept, "{sent}");
    }
    // a fraction, a value past i64 and a string stay as sent, for the schema check to refuse
    for sent in ["1800000000999.5", "1e19", "-1e19", "\"1800000000000\""] {
        assert_eq!(signed_time(&number(sent)), number(sent), "{sent}");
    }
    let zero = json!(format!("0x{}", "00".repeat(32)));
    for sent in ["0x", "0X", ""] {
        assert_eq!(signed_word(&json!(sent)), zero, "{sent:?}");
    }
    let wide = format!("0x{}", "11".repeat(33));
    for sent in ["0xzz", "0x0x11", wide.as_str()] {
        assert_eq!(signed_word(&json!(sent)), json!(sent), "{sent}");
    }
}

/// The coupon the Shop's creator page builds signs a zero `allowedRoot` and `salt`, which
/// the feed may spell `0x`, and a time may come as an integral float: what is
/// stored is the signed word and the signed time.
#[tokio::test]
async fn integral_float_times_and_an_empty_word_are_stored_as_signed() {
    let Some(db) = Db::create().await else { return };
    let collection = format!("0x{:040x}", 0xc0_0000 + 27u32);
    let zero = format!("0x{}", "00".repeat(32));
    let (coupon, signer) = signed_with_salt(27, &collection, &zero);
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ('matic', $1, 137, 'Mine', $2, $2, 'urn:x', true, true, false, 1, 1, 1, timezone('UTC', now()))",
    )
    .bind(&collection)
    .bind(&signer)
    .execute(&db.pool)
    .await
    .unwrap();
    let mut row = listing("a", &coupon);
    let checks = &mut row["coupon"]["checks"];
    let effective = checks["effective"].as_i64().unwrap();
    let expiration = checks["expiration"].as_i64().unwrap();
    checks["effective"] = serde_json::from_str(&format!("{}.0", effective + 999)).unwrap();
    checks["expiration"] = serde_json::from_str(&format!("{expiration}.0")).unwrap();
    checks["salt"] = json!("0x");
    checks["allowedRoot"] = json!("0x");
    let manager = Arc::new(Manager::default());
    let component = CouponsComponent::new(db.pool.clone(), manager.clone());
    let feed = Feed::of(vec![row]);
    let run = Run {
        pool: &db.pool,
        component: &component,
        feed: &feed,
        page_size: 10,
        budget: UNBOUNDED,
        serves: &serves_all,
        ctx: None,
    };
    assert_eq!(run.tick().await.unwrap().imported, 1);
    let stored = stored_checks(&db.pool, &signer).await;
    assert_eq!(stored["effective"], json!(effective), "{stored}");
    assert_eq!(stored["expiration"], json!(expiration), "{stored}");
    assert_eq!(stored["salt"], json!(zero));
    assert_eq!(stored["allowedRoot"], json!(zero));
    db.drop().await;
}
