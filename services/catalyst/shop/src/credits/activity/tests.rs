use super::*;
use crate::{
    market::{
        chain_walk::ChainNet,
        sale_fold::test_support::{self, Sale},
    },
    test_db::OwnDatabase,
};
use serde_json::json;
use sqlx::PgPool;

const ADDRESS: &str = "0x12345678901234567890123456789012345678ab";
pub(super) fn config() -> Arc<Settings> {
    Settings::load(
        "shadow",
        0,
        300,
        Some("https://shop.example".into()),
        None,
        None,
        None,
        [Some("eth".into()), Some("poly".into())],
        Some(ADDRESS.into()),
    )
    .unwrap()
    .unwrap()
}

fn event(key: &str, at: i64) -> Event {
    Event {
        identity: key.into(),
        kind: "sale".into(),
        occurred: at,
        due: at,
        data: json!({"network":"matic","address":ADDRESS,"window":at,"venue":"store","payment":"50 Credits + 10 MANA","method":"Credits + MANA","lines":[{"name":"Cloudline","label":"Wearable"}]}),
        batch: None,
    }
}

#[test]
fn config_is_off_by_default_and_rejects_bad_origins_and_shared_destinations() {
    assert!(
        Settings::load("off", 0, 300, None, None, None, None, [None, None], None)
            .unwrap()
            .is_none()
    );
    for origin in [
        "http://shop.example",
        "https://user@shop.example",
        "https://shop.example/path",
        "https://shop.example/#x",
    ] {
        assert!(
            Settings::load(
                "shadow",
                0,
                300,
                Some(origin.into()),
                None,
                None,
                None,
                [Some("eth".into()), Some("poly".into())],
                None
            )
            .is_err()
        );
    }
    assert!(
        Settings::load(
            "live",
            0,
            300,
            Some("https://shop.example".into()),
            Some("C123456".into()),
            Some("C123456".into()),
            None,
            [Some("eth".into()), Some("poly".into())],
            None
        )
        .is_err()
    );
    for n in [0, -1, 900] {
        assert!(
            Settings::load(
                "shadow",
                0,
                n,
                Some("https://shop.example".into()),
                None,
                None,
                None,
                [Some("eth".into()), Some("poly".into())],
                None
            )
            .is_err()
        );
    }
}

#[test]
fn profile_links_use_the_account_not_the_display_name_and_cover_private_alerts() {
    let s = config();
    let mut e = event("one", 300);
    let rich = |e: &Event| cards::render(&s, std::slice::from_ref(e))["blocks"].to_string();
    assert!(rich(&e).contains(&format!("/shop/accounts/{ADDRESS}|0x12…ab>")));
    e.data["profile"] = json!("Nova|><!channel> @everyone *_\n\u{202e}");
    for kind in [
        "sale",
        "pack_credited",
        "collection",
        "dispute_won",
        "pack_reversed",
        "repeated_expiry",
    ] {
        e.kind = kind.into();
        let text = rich(&e);
        assert!(text.contains(&format!(
            "/shop/accounts/{ADDRESS}|Nova¦&gt;&lt;!channel&gt; ＠everyone"
        )));
        assert!(!text.contains("<!channel>"));
        assert!(!text.contains("@everyone"));
        assert!(
            !cards::render(&s, &[e.clone()])["text"]
                .as_str()
                .unwrap()
                .contains(ADDRESS)
        );
    }
    e.data["profile"] = json!("雪".repeat(90));
    assert_eq!(rich(&e).matches('雪').count(), 32);
    e.kind = "sale".into();
    e.data["address"] = Value::Null;
    assert!(rich(&e).contains("Buyer unavailable"));
    assert!(!rich(&e).contains("/accounts/"));
}

async fn inspect_sql(pool: &PgPool, at: i64) {
    let net = ChainNet::Matic;
    for (i, kind) in ["store", "order", "bid", "trade"].into_iter().enumerate() {
        test_support::insert(
            pool,
            &Sale {
                net,
                block: 120,
                log: i32::try_from(i).unwrap(),
                ordinal: 0,
                time: at,
                execution: kind,
                kind: test_support::asset_kind(kind),
                contract: ADDRESS.into(),
                item_id: Some("1".into()),
                token_id: Some("42".into()),
                price: "10".into(),
                currency: None,
                buyer: ADDRESS.into(),
                seller: None,
            },
        )
        .await;
    }
    let rows = chain::rows(&mut pool.acquire().await.unwrap(), net, 119, 120, "sale")
        .await
        .unwrap();
    assert_eq!(rows.len(), 4);
    for lane in ["raw", "collection"] {
        assert!(
            chain::rows(&mut pool.acquire().await.unwrap(), net, 119, 120, lane)
                .await
                .unwrap()
                .is_empty()
        )
    }
}

#[tokio::test]
async fn five_per_batch_with_a_crash_retry_refusal_and_no_shadow_promotion() {
    let Some(db) = OwnDatabase::create("shop_activity").await else {
        return;
    };
    let pool = &db.pool;
    let s = config();
    let at = Utc::now().timestamp();
    inspect_sql(pool, at).await;
    assert_eq!(
        ledger::start(pool, false, at - 20, 0).await.unwrap(),
        at - 20
    );
    assert_eq!(ledger::start(pool, false, at, 0).await.unwrap(), at - 20);
    for i in 0..7 {
        let mut e = event(&format!("tx:{i}"), at);
        if i == 0 {
            e.data["address"] = Value::Null
        }
        admit(pool, &s, &e).await.unwrap();
        e.data["address"] = json!("0x1000000000000000000000000000000000000000");
        admit(pool, &s, &e).await.unwrap();
    }
    let mut stale = event("late", at - 901);
    stale.occurred = at - 901;
    admit(pool, &s, &stale).await.unwrap();
    ledger::intake(pool, &s, at - 20, at).await.unwrap();
    chain::resolve(pool, false).await.unwrap();
    let (a, b) = tokio::join!(reserve(pool, &s, at), reserve(pool, &s, at));
    let mut first = a.unwrap();
    first.extend(b.unwrap());
    assert_eq!(first.len(), 5);
    assert!(first[0].wallet().is_none());
    let card = cards::render(&s, &first);
    assert_eq!(
        card["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| b["type"] == "section")
            .count(),
        5
    );
    let batch = first[0].batch.unwrap();
    delivery::finish(pool, false, batch, at, delivery::Outcome::Refused(45))
        .await
        .unwrap();
    assert!(reserve(pool, &s, at + 44).await.unwrap().is_empty());
    let replay = reserve(pool, &s, at + 45).await.unwrap();
    assert_eq!(replay.len(), 5);
    assert!(replay.iter().all(|e| e.batch == Some(batch)));
    // No acknowledgement. A later worker sees only the two untouched rows.
    let rest = reserve(pool, &s, at + 60).await.unwrap();
    assert_eq!(rest.len(), 2);
    delivery::finish(
        pool,
        false,
        rest[0].batch.unwrap(),
        at + 60,
        delivery::Outcome::Uncertain,
    )
    .await
    .unwrap();
    assert!(reserve(pool, &s, at + 120).await.unwrap().is_empty());
    let recap = ledger::recap(pool, false, at - 100).await.unwrap();
    assert_eq!(recap["sales"], 7);
    assert_eq!(recap["buyers"], 1);
    assert_eq!(recap["unknownBuyers"], 1);
    assert_eq!(
        ledger::recap(pool, true, at - 100).await.unwrap()["sales"],
        0
    );
    db.drop().await;
}

async fn reserve(pool: &PgPool, s: &Settings, at: i64) -> Result<Vec<Event>> {
    let keys = delivery::reserve(pool, s, at, None)
        .await?
        .into_iter()
        .map(|e| e.identity)
        .collect::<Vec<_>>();
    delivery::reserve(pool, s, at, Some(&keys)).await
}

#[tokio::test]
async fn activity_requires_settled_credit_evidence_and_resolves_local_names() {
    let Some(db) = OwnDatabase::create("shop_funding").await else {
        return;
    };
    let pool = &db.pool;
    let s = config();
    let at = Utc::now().timestamp();
    let salt = format!("0x{:064x}", 7);
    let hash = format!("0x{:064x}", 8);
    let mut e = event("purchase", at);
    e.data["address"] = Value::Null;
    e.data["method"] = json!("unknown");
    e.data["block"] = json!(123);
    e.data["hash"] = json!(hash);
    e.data["lines"] = json!([{"contract":ADDRESS,"item":"42","label":"Wearable"}]);
    e.data["funding"] = json!({"manager":ADDRESS,"buyer":ADDRESS,"topup":"10000000000000000000","coverage":"40","salts":[salt]});
    admit(pool, &s, &e).await.unwrap();
    sqlx::query("INSERT INTO credits.usages(chain_id,block_number,log_index,contract,tx_hash,sender,credit_id,salt,credit_value,credit_expires_at,value_wei)
        VALUES(137,123,1,$1,$2,$1,$3,$3,50,12345678,40)")
        .bind(ADDRESS).bind(&hash).bind(&salt).execute(pool).await.unwrap();
    chain::resolve(pool, false).await.unwrap();
    let method = || {
        sqlx::query_scalar::<_, String>(
            "SELECT data->>'method' FROM credits.shop_activity WHERE identity='purchase'",
        )
        .fetch_one(pool)
    };
    assert_eq!(method().await.unwrap(), "unknown");
    sqlx::query("INSERT INTO credits.usage_settlements(chain_id,block_number,log_index,authorization_id,address,kind,value_wei,debited_credits,tx_ref)
        VALUES (137,123,1,$1,$2,'purchase',40,50,$3)")
        .bind(&salt).bind(ADDRESS).bind(&hash).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO content.deployments(deployer_address,version,entity_type,entity_id,entity_metadata,entity_timestamp,entity_pointers,local_timestamp,auth_chain)
       VALUES($1,'v3','profile','profile-id',$2,now(),ARRAY[$1],now(),'[]')")
        .bind(ADDRESS).bind(json!({"v":{"avatars":[{"name":"Sky"}]}})).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO content.active_pointers(pointer,entity_id,entity_type) VALUES($1,'profile-id','profile')").bind(ADDRESS).execute(pool).await.unwrap();
    chain::resolve(pool, false).await.unwrap();
    assert_eq!(method().await.unwrap(), "unknown");
    sqlx::query("INSERT INTO credits.authorizations(id,address,usd_cents,amount_wei,status,expires_at) VALUES($1,$2,500,40,'consumed',now())")
        .bind(&salt).bind(ADDRESS).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO credits.authorization_lines(authorization_id,position,quoted_cents,charged_cents,sale_kind,asset_kind,asset_chain_id,asset_contract,asset_item_id)
       VALUES($1,0,500,500,'primary_mint','wearable',137,$2,42)")
        .bind(&salt).bind(ADDRESS).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO credits.authorization_lines(authorization_id,position,quoted_cents,charged_cents,sale_kind,asset_kind,asset_chain_id,asset_contract,asset_item_id,trade_id)
       VALUES($1,1,500,500,'primary_mint','wearable',137,$2,43,'unmatched')")
        .bind(&salt).bind(ADDRESS).execute(pool).await.unwrap();
    chain::resolve(pool, false).await.unwrap();
    assert_eq!(method().await.unwrap(), "unknown");
    sqlx::query("DELETE FROM credits.authorization_lines WHERE authorization_id=$1 AND position=1")
        .bind(&salt)
        .execute(pool)
        .await
        .unwrap();
    chain::resolve(pool, false).await.unwrap();
    assert_eq!(method().await.unwrap(), "Credits + MANA");
    sqlx::query("SELECT 1").execute(pool).await.unwrap();
    tokio::time::sleep(Duration::from_millis(10)).await;
    cards::decorate(pool.clone(), false, "purchase".into(), ADDRESS.into());
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let value: Value = sqlx::query_scalar(
                "SELECT data FROM credits.shop_activity WHERE identity='purchase'",
            )
            .fetch_one(pool)
            .await
            .unwrap();
            if value["profile"] == "Sky" {
                assert_eq!(value["payment"], "50 Credits + 10 MANA");
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    db.drop().await;
}

#[tokio::test]
async fn stripe_intake_uses_the_original_time_and_the_grant_identity() {
    let Some(db) = OwnDatabase::create("activity_stripe").await else {
        return;
    };
    let pool = &db.pool;
    let at = Utc::now().timestamp();
    let s = config();
    ledger::start(pool, false, at - 20, 0).await.unwrap();
    sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload,created_at)
        SELECT 'pack_credited',i::text,'{}',timezone('UTC', now())-interval '2 seconds' FROM generate_series(1,100) i")
        .execute(pool).await.unwrap();
    for (event, key, time) in [
        ("first", "one", at - 1),
        ("second", "one", at - 1),
        ("old", "two", at - 3000),
    ] {
        sqlx::query("INSERT INTO credits.stripe_events(event_id,type,payload,processed_at) VALUES($1,'payment_intent.succeeded',$2,now())")
            .bind(event).bind(json!({"created":time})).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload) VALUES('pack_credited',$1,$2)")
            .bind(event).bind(json!({"stripeEvent":event,"activityKey":key,"credits":"50","quantity":1,"chargedCents":500,"currency":"usd","address":ADDRESS})).execute(pool).await.unwrap();
    }
    for _ in 0..3 {
        ledger::intake(pool, &s, at - 20, at).await.unwrap()
    }
    let summary = ledger::recap(pool, false, at - 20).await.unwrap();
    assert_eq!(summary["packs"], 1);
    assert_eq!(summary["gross"], 500);
    assert_eq!(
        delivery::dispatch(pool, &s, &Outbound::for_tests())
            .await
            .unwrap(),
        1
    );
    let status: String = sqlx::query_scalar("SELECT state FROM credits.shop_activity")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(status, "shadow");
    db.drop().await;
}

#[tokio::test]
async fn live_restarts_preserve_the_boundary_and_a_new_handoff_expires_old_work() {
    let Some(db) = OwnDatabase::create("activity_handoff").await else {
        return;
    };
    let pool = &db.pool;
    let at = Utc::now().timestamp();
    assert!(ledger::start(pool, true, at, at - FRESH - 1).await.is_err());
    assert_eq!(ledger::start(pool, true, at, at).await.unwrap(), at);
    sqlx::query("INSERT INTO credits.shop_activity (live,identity,kind,state,occurred,due,data,observed) VALUES(true,'old','sale','pending',$1,$1,'{}',$1)").bind(at).execute(pool).await.unwrap();
    assert_eq!(ledger::start(pool, true, at + 1000, at).await.unwrap(), at);
    assert_eq!(
        ledger::start(pool, true, at + 1001, at + 1000)
            .await
            .unwrap(),
        at + 1000
    );
    assert!(ledger::start(pool, true, at + 1002, at).await.is_err());
    let state: String =
        sqlx::query_scalar("SELECT state FROM credits.shop_activity WHERE identity='old'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(state, "expired");
    db.drop().await;
}

#[tokio::test]
async fn expiry_uses_the_first_threshold_and_a_success_rearms_the_wallet() {
    let Some(db) = OwnDatabase::create("activity_expiry").await else {
        return;
    };
    let pool = &db.pool;
    let s = config();
    let at = Utc::now().timestamp();
    let start = at - 400;
    ledger::start(pool, false, start, 0).await.unwrap();
    for i in 1..=8 {
        let id = format!("attempt{i}");
        sqlx::query("INSERT INTO credits.authorizations(id,address,usd_cents,amount_wei,contract_address,item_id,status,expires_at,created_at)
 VALUES($1,$2,500,40,$2,'42',$3,to_timestamp($4::bigint) AT TIME ZONE 'UTC', (to_timestamp($4::bigint) AT TIME ZONE 'UTC')-interval '5 seconds')")
 .bind(&id).bind(ADDRESS).bind(if i==5{"consumed"}else{"expired"}).bind(start+10*i).execute(pool).await.unwrap();
        if i >= 3 && i != 5 {
            sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload) VALUES('repeated_expiry',$1,$2)").bind(&id)
 .bind(json!({"address":ADDRESS,"item":format!("{ADDRESS}:42"),"newest":id})).execute(pool).await.unwrap();
            ledger::intake(pool, &s, start, at).await.unwrap();
        }
    }
    let rows = sqlx::query_as::<_, Event>(
        "SELECT identity,kind,occurred,due,data,batch FROM credits.shop_activity ORDER BY occurred",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].occurred, start + 30);
    assert!(!ledger::unresolved(pool, &rows[0]).await.unwrap());
    assert!(ledger::unresolved(pool, &rows[1]).await.unwrap());
    db.drop().await;
}

#[tokio::test]
async fn a_delayed_grant_cannot_refresh_an_earlier_refund_or_promote_test_data() {
    let Some(db) = OwnDatabase::create("activity_late_refund").await else {
        return;
    };
    let pool = &db.pool;
    let at = Utc::now().timestamp();
    let mut s = config();
    let live = Arc::get_mut(&mut s).unwrap();
    live.live = true;
    live.activation = at - 10;
    let start = handoff(pool, live, at).await.unwrap();
    for (event, occurred, mode) in [
        ("before", at - 100, true),
        ("after", at - 3, true),
        ("test", at - 1, false),
    ] {
        let payment = format!("payment_{event}");
        let proof = json!({"created":occurred,"livemode":mode,"data":{"object":{"payment_intent":payment,"amount_refunded":300}}});
        sqlx::query("INSERT INTO credits.stripe_events(event_id,type,payload,processed_at) VALUES($1,'charge.refunded',$2,now())")
            .bind(event).bind(proof).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload) VALUES('pack_reversed',$1,$2)")
            .bind(event).bind(json!({"stripeEvent":"late_grant","activityKey":event,"paymentIntent":payment,"currency":"usd","amount":300,"reason":"refund","cumulative":300})).execute(pool).await.unwrap();
    }
    ledger::intake(pool, live, start, at + 1).await.unwrap();
    let rows: Vec<(String, i64)> =
        sqlx::query_as("SELECT identity,occurred FROM credits.shop_activity WHERE live")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(rows, vec![("pack_reversed:after".to_owned(), at - 3)]);
    db.drop().await;
}

#[tokio::test]
async fn refused_batches_keep_source_order_and_expire_as_one() {
    let Some(db) = OwnDatabase::create("activity_batch_expiry").await else {
        return;
    };
    let pool = &db.pool;
    let s = config();
    let at = Utc::now().timestamp();
    ledger::start(pool, false, at - 800, 0).await.unwrap();
    let mut earlier = event("z", at);
    earlier.occurred = at - 799;
    admit(pool, &s, &event("a", at)).await.unwrap();
    admit(pool, &s, &earlier).await.unwrap();
    let first = reserve(pool, &s, at).await.unwrap();
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].identity, "z");
    delivery::finish(
        pool,
        false,
        first[0].batch.unwrap(),
        at,
        delivery::Outcome::Refused(120),
    )
    .await
    .unwrap();
    assert!(reserve(pool, &s, at + 120).await.unwrap().is_empty());
    assert_eq!(
        ledger::recap(pool, false, at - 800).await.unwrap()["sales"],
        2
    );
    db.drop().await;
}
