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
    chain::resolve(pool, &s).await.unwrap();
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
    delivery::finish(pool, &s, batch, at, delivery::Outcome::Refused(45))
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
        &s,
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
    let keys = delivery::reserve(pool, s, at, None).await?;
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
    e.data["payment"] = json!("Payment details unavailable");
    e.data["block"] = json!(122);
    e.data["hash"] = json!(hash);
    e.data["lines"] = json!([{"contract":ADDRESS,"item":"42","label":"Wearable"}]);
    e.data["funding"] = json!({"manager":ADDRESS,"buyer":ADDRESS,"topup":"10000000000000000000","coverage":"40","salts":[salt]});
    admit(pool, &s, &e).await.unwrap();
    sqlx::query("INSERT INTO credits.usages(chain_id,block_number,log_index,contract,tx_hash,sender,credit_id,salt,credit_value,credit_expires_at,value_wei)
        VALUES(137,123,1,$1,$2,$1,$3,$3,50,12345678,40)")
        .bind(ADDRESS).bind(&hash).bind(&salt).execute(pool).await.unwrap();
    chain::resolve(pool, &s).await.unwrap();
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
    chain::resolve(pool, &s).await.unwrap();
    assert_eq!(method().await.unwrap(), "unknown");
    sqlx::query("INSERT INTO credits.authorizations(id,address,usd_cents,amount_wei,status,expires_at) VALUES($1,$2,500,40,'consumed',now())")
        .bind(&salt).bind(ADDRESS).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO credits.authorization_lines(authorization_id,position,quoted_cents,charged_cents,sale_kind,asset_kind,asset_chain_id,asset_contract,asset_item_id)
       VALUES($1,0,500,500,'primary_mint','wearable',137,$2,42)")
        .bind(&salt).bind(ADDRESS).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO credits.authorization_lines(authorization_id,position,quoted_cents,charged_cents,sale_kind,asset_kind,asset_chain_id,asset_contract,asset_item_id,trade_id)
       VALUES($1,1,500,500,'primary_mint','wearable',137,$2,43,'unmatched')")
        .bind(&salt).bind(ADDRESS).execute(pool).await.unwrap();
    chain::resolve(pool, &s).await.unwrap();
    assert_eq!(method().await.unwrap(), "unknown");
    sqlx::query("DELETE FROM credits.authorization_lines WHERE authorization_id=$1 AND position=1")
        .bind(&salt)
        .execute(pool)
        .await
        .unwrap();
    // Older signatures can be matched only by the verified chain-state digest.
    let venue = "0xcccccccccccccccccccccccccccccccccccccccc";
    let digest = format!("0x{:064x}", 11);
    let id=sqlx::query_scalar::<_,uuid::Uuid>("INSERT INTO shop.trades(network,chain_id,signature,hashed_signature,checks,signer,type,expires_at,effective_since,contract)
         VALUES('matic',137,'example','legacy','{}',$1,'public_item_order',now(),now(),$2) RETURNING id")
         .bind(ADDRESS).bind(venue).fetch_one(pool).await.unwrap();
    sqlx::query("INSERT INTO shop.trade_chain_state(trade_id,network,digest,status,folded_block) VALUES($1,'matic',$2,'sold',123)")
        .bind(id).bind(&digest).execute(pool).await.unwrap();
    sqlx::query("UPDATE credits.authorization_lines SET trade_id=$1 WHERE authorization_id=$2")
        .bind(id.to_string())
        .bind(&salt)
        .execute(pool)
        .await
        .unwrap();
    // The original location cannot use a valid settlement at 123.
    sqlx::query("UPDATE credits.shop_activity SET data=data||$1 WHERE identity='purchase'")
        .bind(json!({"signer":ADDRESS,"marketplace":venue,"signature":digest}))
        .execute(pool)
        .await
        .unwrap();
    chain::resolve(pool, &s).await.unwrap();
    assert_eq!(method().await.unwrap(), "unknown");
    e.data["block"] = json!(123);
    admit(pool, &s, &e).await.unwrap();
    for (signer, marketplace, signature, expected) in [
        (venue, venue, digest.as_str(), "unknown"),
        (ADDRESS, ADDRESS, &digest, "unknown"),
        (ADDRESS, venue, "wrong", "unknown"),
        (ADDRESS, venue, &digest, "Credits + MANA"),
    ] {
        sqlx::query("UPDATE credits.shop_activity SET data=data||$1 WHERE identity='purchase'")
            .bind(json!({"signer":signer,"marketplace":marketplace,"signature":signature}))
            .execute(pool)
            .await
            .unwrap();
        chain::resolve(pool, &s).await.unwrap();
        assert_eq!(method().await.unwrap(), expected);
    }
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
    // The previously valid debit cannot be reused at another block,
    // even if the purchase itself and manager split remain unchanged.
    e.data["block"] = json!(124);
    admit(pool, &s, &e).await.unwrap();
    chain::resolve(pool, &s).await.unwrap();
    let pending: Value =
        sqlx::query_scalar("SELECT data FROM credits.shop_activity WHERE identity='purchase'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(pending["method"], "unknown");
    assert_eq!(pending["payment"], "Payment details unavailable");
    assert!(pending["address"].is_null() && pending["profile"].is_null());
    assert!(pending["funding"].is_object());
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
        sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload,created_at) VALUES('pack_credited',$1,$2,to_timestamp($3::bigint) AT TIME ZONE 'UTC')")
            .bind(event).bind(json!({"stripeEvent":event,"activityKey":key,"credits":"50","quantity":1,"chargedCents":500,"currency":"usd","address":ADDRESS})).bind(at).execute(pool).await.unwrap();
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
            sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload,created_at) VALUES('repeated_expiry',$1,$2,to_timestamp($3::bigint) AT TIME ZONE 'UTC')").bind(&id)
 .bind(json!({"address":ADDRESS,"item":format!("{ADDRESS}:42"),"newest":id})).bind(at).execute(pool).await.unwrap();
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
            .bind(event).bind(json!({"stripeEvent":"late_grant","activityKey":event,"paymentIntent":payment,"currency":"usd","amount":300,"reversalKind":"refund","cumulative":300})).execute(pool).await.unwrap();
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
        &s,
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

fn simulated_live(at: i64) -> Arc<Settings> {
    let mut s = config();
    let settings = Arc::get_mut(&mut s).unwrap();
    settings.activation = at;
    settings.live = true;
    settings.channels = ["activity".into(), "ops".into()];
    s
}

#[tokio::test]
async fn handoff_fences_a_paused_intake_and_a_late_rate_limit() {
    let Some(db) = OwnDatabase::create("activity_pause").await else {
        return;
    };
    let pool = &db.pool;
    let at = Utc::now().timestamp();
    let old = simulated_live(at - 10);
    let new = simulated_live(at);
    handoff(pool, &old, at).await.unwrap();
    let mut pack = event("grant", at - 6);
    pack.kind = "pack_credited".into();
    admit(pool, &old, &pack).await.unwrap();
    let id = reserve(pool, &old, at - 2).await.unwrap()[0].batch.unwrap();
    assert!(handoff(pool, &new, at).await.is_err());
    delivery::finish(pool, &old, id, at, delivery::Outcome::Uncertain)
        .await
        .unwrap();
    handoff(pool, &new, at).await.unwrap();
    assert!(
        delivery::finish(pool, &old, id, at, delivery::Outcome::Refused(1))
            .await
            .is_err()
    );
    assert!(admit(pool, &old, &event("paused", at - 5)).await.is_err());
    assert!(ledger::intake(pool, &old, at - 10, at).await.is_err());
    admit(pool, &new, &pack).await.unwrap();
    assert!(reserve(pool, &new, at + 10).await.unwrap().is_empty());
    let states: Vec<String> =
        sqlx::query_scalar("SELECT state FROM credits.shop_activity WHERE live")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(states, ["uncertain"]);
    db.drop().await;
}

#[tokio::test]
async fn late_evidence_cannot_reopen_a_terminal_payment_through_either_reader() {
    let Some(db) = OwnDatabase::create("activity_evidence_deadline").await else {
        return;
    };
    let pool = &db.pool;
    let credits = super::super::Credits::new(pool.clone());
    let now = Utc::now().timestamp();
    let at = now - 86400;
    let time = |stamp| {
        chrono::DateTime::from_timestamp(stamp, 0)
            .unwrap()
            .naive_utc()
    };
    let mut s = simulated_live(at - 1);
    Arc::get_mut(&mut s).unwrap().test_endpoint = Some("http://127.0.0.1:1/".into());
    let sender =
        alerts::Delivery::new(None, "", Outbound::for_tests()).with_activity(Some(s.clone()));
    sender.activate(&credits, at).await.unwrap();
    let payload = json!({"activityKey":"expired","reversalKind":"chargeback","paymentIntent":"expired","disputeId":"expired"});
    sqlx::query(
        "INSERT INTO credits.alerts(kind,dedupe_key,payload,created_at,next_attempt_at)
       VALUES('pack_reversed','deadline',$1,$2,$2)",
    )
    .bind(&payload)
    .bind(time(at))
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        sender.run_pass(&credits, time(now)).await.unwrap().failed,
        1
    );
    let proof = json!({"created":now,"livemode":true,"data":{"object":{"payment_intent":"expired","id":"expired","status":"needs_response","amount":500}}});
    sqlx::query(
        "INSERT INTO credits.stripe_events(event_id,type,payload,processed_at)
        VALUES('late','charge.dispute.funds_withdrawn',$1,now())",
    )
    .bind(proof)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO credits.alerts(kind,dedupe_key,payload) VALUES('pack_reversed','sibling',$1)",
    )
    .bind(payload)
    .execute(pool)
    .await
    .unwrap();
    ledger::intake(pool, &s, s.activation, now + 5)
        .await
        .unwrap();
    assert_eq!(
        sender
            .run_pass(&credits, time(now + 5))
            .await
            .unwrap()
            .skipped,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM credits.shop_activity")
            .fetch_one(pool)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        delivery::dispatch(pool, &s, &Outbound::for_tests())
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT status FROM credits.alerts WHERE dedupe_key='deadline'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        "failed"
    );
    db.drop().await;
}

#[tokio::test]
async fn dispute_uses_the_first_actionable_provider_time_in_both_arrival_orders() {
    let Some(db) = OwnDatabase::create("activity_dispute").await else {
        return;
    };
    let pool = &db.pool;
    let at = Utc::now().timestamp();
    let s = simulated_live(at - 10);
    let start = handoff(pool, &s, at).await.unwrap();
    for (id, reverse, inquiry) in [
        ("early", false, false),
        ("late", true, false),
        ("inquiry", true, true),
    ] {
        for created in [true, false] {
            let kind = if created {
                "charge.dispute.created"
            } else {
                "charge.dispute.funds_withdrawn"
            };
            let status = if inquiry && created {
                "warning_needs_response"
            } else {
                "needs_response"
            };
            let proof = json!({"created":if created{at-100}else{at-2},"livemode":true,"data":{"object":{"payment_intent":id,"id":id,"status":status,"amount":500}}});
            sqlx::query("INSERT INTO credits.stripe_events(event_id,type,payload,received_at,processed_at) VALUES($1,$2,$3,now()-$4::bigint*interval '1 second',now())")
        .bind(format!("{id}-{created}")).bind(kind).bind(proof).bind(i64::from(created!=reverse)).execute(pool).await.unwrap();
        }
        sqlx::query(
            "INSERT INTO credits.alerts(kind,dedupe_key,payload) VALUES('pack_reversed',$1,$2)",
        )
        .bind(id)
        .bind(
            json!({"activityKey":id,"reversalKind":"chargeback","paymentIntent":id,"disputeId":id}),
        )
        .execute(pool)
        .await
        .unwrap();
    }
    ledger::intake(pool, &s, start, at + 1).await.unwrap();
    let rows: Vec<(String, i64)> =
        sqlx::query_as("SELECT identity,occurred FROM credits.shop_activity WHERE live")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(rows, vec![("pack_reversed:inquiry".to_string(), at - 2)]);
    db.drop().await;
}

#[tokio::test]
async fn the_operator_gets_the_financial_report_separately_from_the_public_recap() {
    let Some(db) = OwnDatabase::create("activity_report").await else {
        return;
    };
    let pool = &db.pool;
    let at = Utc::now().timestamp();
    let day = at.div_euclid(86400) * 86400 - 86400;
    let date = chrono::DateTime::from_timestamp(day, 0)
        .unwrap()
        .format("%Y-%m-%d")
        .to_string();
    let s = simulated_live(day - 30);
    let start = handoff(pool, &s, day - 30).await.unwrap();
    let report = json!({"day":date,"integrity":{"expired":18}});
    sqlx::query(
        "INSERT INTO credits.alerts(kind,dedupe_key,payload) VALUES('daily_summary',$1,$2)",
    )
    .bind(&date)
    .bind(&report)
    .execute(pool)
    .await
    .unwrap();
    for _ in 0..2 {
        ledger::intake(pool, &s, start, at + 2).await.unwrap();
    }
    let rows = sqlx::query_as::<_, Event>(
        "SELECT identity,kind,occurred,due,data,batch FROM credits.shop_activity ORDER BY kind",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    let ops = cards::render(&s, &rows[..1]);
    let public = cards::render(&s, &rows[1..]);
    assert_eq!(ops["channel"], "ops");
    assert_eq!(ops["text"], super::super::daily_summary::message(&report));
    assert!(ops.to_string().contains("expired unused"));
    assert_eq!(public["channel"], "activity");
    assert!(!public.to_string().contains("expired unused"));
    assert!(public.to_string().contains("Incomplete chain coverage"));
    // The operator must still get a fresh report during the first partial
    // day, before this activation has a complete day of activity to share.
    let shadow = config();
    ledger::start(pool, false, at - 60, 0).await.unwrap();
    ledger::intake(pool, &shadow, at - 60, at + 2)
        .await
        .unwrap();
    let partial: Vec<String> =
        sqlx::query_scalar("SELECT kind FROM credits.shop_activity WHERE NOT live")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(partial, ["daily_financial"]);
    db.drop().await;
}

#[tokio::test]
async fn either_lane_can_arrive_after_freezing_without_reopening_the_post() {
    let Some(db) = OwnDatabase::create("activity_overlap").await else {
        return;
    };
    let pool = &db.pool;
    let s = config();
    let at = Utc::now().timestamp();
    ledger::start(pool, false, at - 30, 0).await.unwrap();
    for (i, (a, b)) in [("raw", "sale"), ("sale", "raw"), ("both", "both")]
        .into_iter()
        .enumerate()
    {
        let mut e = event(a, at);
        e.data["sourceKind"] = json!(a);
        admit(pool, &s, &e).await.unwrap();
        let now = at + i64::try_from(i).unwrap() * 10;
        let group = reserve(pool, &s, now).await.unwrap();
        assert_eq!(group.len(), 1);
        delivery::finish(
            pool,
            &s,
            group[0].batch.unwrap(),
            now,
            delivery::Outcome::Shadow,
        )
        .await
        .unwrap();
        e.data["sourceKind"] = json!(b);
        admit(pool, &s, &e).await.unwrap();
        assert!(reserve(pool, &s, now + 3).await.unwrap().is_empty());
    }
    let n:i64=sqlx::query_scalar("SELECT count(*) FROM credits.shop_activity WHERE saw_sale AND saw_raw AND state='shadow' AND data->>'sourceKind'=identity").fetch_one(pool).await.unwrap();
    assert_eq!(n, 3);
    db.drop().await;
}

#[tokio::test]
async fn recap_excludes_a_removed_sale_and_counts_a_missed_delivery() {
    let Some(db) = OwnDatabase::create("activity_canonical").await else {
        return;
    };
    let pool = &db.pool;
    let at = Utc::now().timestamp();
    let s = config();
    inspect_sql(pool, at - 1000).await;
    sqlx::query("INSERT INTO shop.sale_payment(network,block_number,log_index,ordinal,currency,gross,payer,settled)
 SELECT 'matic',120,i,0,$1,100,$1,true FROM generate_series(1,2) i").bind(ADDRESS).execute(pool).await.unwrap();
    for (i, venue) in [(1, "order"), (2, "bid")] {
        let mut e = event(venue, at - 1000);
        e.data["block"] = json!(120);
        e.data["venue"] = json!(venue);
        e.data["index"] = json!(i);
        e.data["hash"] = json!(format!("0x{:048x}{i:016x}", 120));
        admit(pool, &s, &e).await.unwrap();
    }
    let day = at - 1100;
    assert_eq!(
        ledger::recap(pool, false, day).await.unwrap()["incomplete"],
        true
    );
    test_support::publish(pool, ChainNet::Matic, 120).await;
    assert_eq!(ledger::recap(pool, false, day).await.unwrap()["sales"], 2);
    sqlx::query("DELETE FROM shop.sale_execution WHERE network='matic' AND block_number=120 AND log_index=1").execute(pool).await.unwrap();
    test_support::publish(pool, ChainNet::Matic, 120).await;
    assert_eq!(ledger::recap(pool, false, day).await.unwrap()["sales"], 1);
    db.drop().await;
}

#[tokio::test]
async fn an_empty_recap_needs_both_trade_and_sale_publications_and_polygon_completions() {
    let Some(db) = OwnDatabase::create("activity_empty_day").await else {
        return;
    };
    let pool = &db.pool;
    for net in [ChainNet::Ethereum, ChainNet::Matic] {
        test_support::publish(pool, net, 42).await;
    }
    sqlx::query("INSERT INTO shop.chain_cursor (indexer,network,chain_id,start_block,last_block,last_block_hash,full_history,folded_block,folded_at)
      VALUES($1,'matic',137,1,42,'0x'||repeat('0',64),true,42,timezone('UTC', now()))")
      .bind(crate::market::chain_walk::INDEXER_COLLECTIONS).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO shop.collection_projection(network,owned_at,projected_through) VALUES('matic',now(),42)").execute(pool).await.unwrap();
    let incomplete =
        || async { ledger::recap(pool, false, 0).await.unwrap()["incomplete"].clone() };
    let s = config();
    assert_eq!(incomplete().await, true);
    for net in [ChainNet::Ethereum, ChainNet::Matic] {
        chain::observe(pool, &s, net, 0, 42, 42).await.unwrap();
    }
    assert_eq!(incomplete().await, false);
    // Proof still in flight at close belongs to its own UTC day.
    sqlx::query("INSERT INTO credits.shop_activity_proof(live,network,block_number,log_index,observed,due,fact,epoch)
        VALUES(false,'matic',42,1,1,1,'{\"block_time\":86400,\"facts\":{\"payment\":true}}',0)").execute(pool).await.unwrap();
    assert_eq!(incomplete().await, false);
    assert_eq!(
        ledger::recap(pool, false, 86400).await.unwrap()["incomplete"],
        true
    );
    sqlx::query("DELETE FROM credits.shop_activity_proof")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE shop.collection_projection SET owned_at=NULL WHERE network='matic'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(incomplete().await, true);
    sqlx::query("UPDATE shop.collection_projection SET owned_at=now() WHERE network='matic'")
        .execute(pool)
        .await
        .unwrap();
    for net in [ChainNet::Ethereum, ChainNet::Matic] {
        sqlx::query("DELETE FROM shop.sale_publication WHERE network=$1")
            .bind(net.db_name())
            .execute(pool)
            .await
            .unwrap();
        assert_eq!(incomplete().await, true);
        test_support::publish(pool, net, 42).await;
        sqlx::query("UPDATE shop.chain_cursor SET folded_at=NULL WHERE indexer='trade_events' AND network=$1").bind(net.db_name()).execute(pool).await.unwrap();
        assert_eq!(incomplete().await, true);
        test_support::publish(pool, net, 42).await;
        assert_eq!(incomplete().await, true);
        chain::observe(pool, &s, net, 0, 42, 42).await.unwrap();
        assert_eq!(incomplete().await, false);
        // Isolate the raw lane lag. Mutating the chain cursor itself
        // invalidates the dependent sale publication as well.
        sqlx::query("UPDATE credits.shop_activity_progress SET revision='older' WHERE NOT live AND source=$1")
            .bind(format!("{}:raw",net.db_name())).execute(pool).await.unwrap();
        assert_eq!(incomplete().await, true);
        chain::observe(pool, &s, net, 0, 42, 42).await.unwrap();
        assert_eq!(incomplete().await, false);
    }
    db.drop().await;
}

#[tokio::test]
async fn receipt_siblings_move_independently_of_their_frozen_cards() {
    let Some(db) = OwnDatabase::create("activity_relocation").await else {
        return;
    };
    let pool = &db.pool;
    let s = config();
    let at = Utc::now().timestamp();
    ledger::start(pool, false, at - 20, 0).await.unwrap();
    let hash = format!("0x{:064x}", 9);
    test_support::publish(pool, ChainNet::Matic, 42).await;
    chain::observe(pool, &s, ChainNet::Matic, at - 20, 40, at)
        .await
        .unwrap();
    chain::observe(pool, &s, ChainNet::Matic, at - 20, 42, at)
        .await
        .unwrap();
    let purchase = |pos, block, index| {
        let mut e = event(&format!("sale:137:{hash}:{pos}"), at);
        e.data["block"] = json!(block);
        e.data["index"] = json!(index);
        e.data["venue"] = json!("order");
        e.data["sourceKind"] = json!("sale");
        e.data["hash"] = json!(hash);
        e
    };
    for pos in [1, 2] {
        admit(pool, &s, &purchase(pos, 41, pos)).await.unwrap();
    }
    let group = reserve(pool, &s, at).await.unwrap();
    assert_eq!(group.len(), 2);
    delivery::finish(
        pool,
        &s,
        group[0].batch.unwrap(),
        at,
        delivery::Outcome::Shadow,
    )
    .await
    .unwrap();
    sqlx::query("INSERT INTO shop.sale_execution(network,block_number,log_index,tx_hash,venue,kind,block_time) VALUES('matic',42,5,$1,$2,'order',$3)")
       .bind(&hash).bind(ADDRESS).bind(at).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO shop.sale_payment(network,block_number,log_index,ordinal,currency,gross,payer,settled) VALUES('matic',42,5,0,$1,100,$1,true)")
       .bind(ADDRESS).execute(pool).await.unwrap();
    test_support::publish(pool, ChainNet::Matic, 42).await;
    chain::observe(pool, &s, ChainNet::Matic, at - 20, 42, at + 1)
        .await
        .unwrap();
    let fact: Value = sqlx::query_scalar("SELECT fact FROM credits.shop_activity_proof")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(fact["facts"]["relocation"], true);
    assert_eq!(fact["block_number"], 42);
    assert_eq!(fact["log_index"], 5);
    // Stand in for the successful receipt RPC with the same ordinal.
    chain::consume(
        pool,
        &s,
        ChainNet::Matic,
        &fact,
        at + 1,
        Some(&purchase(1, 42, 5)),
    )
    .await
    .unwrap();
    assert!(reserve(pool, &s, at + 10).await.unwrap().is_empty());
    let saved: Vec<(String, String)> = sqlx::query_as(
        "SELECT data->>'block',canonical->>'block' FROM credits.shop_activity ORDER BY identity",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        saved,
        [
            ("41".to_owned(), "42".to_owned()),
            ("41".to_owned(), "41".to_owned())
        ]
    );
    assert_eq!(
        ledger::recap(pool, false, at - 20).await.unwrap()["sales"],
        1
    );
    // Move again onto the other sibling's former location. Only ordinal
    // one survived, so ordinal two can no longer own the same index.
    sqlx::query(
        "DELETE FROM shop.sale_execution WHERE network='matic' AND block_number=42 AND log_index=5",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO shop.sale_execution(network,block_number,log_index,tx_hash,venue,kind,block_time) VALUES('matic',41,2,$1,$2,'order',$3)")
       .bind(&hash).bind(ADDRESS).bind(at).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO shop.sale_payment(network,block_number,log_index,ordinal,currency,gross,payer,settled) VALUES('matic',41,2,0,$1,100,$1,true)")
       .bind(ADDRESS).execute(pool).await.unwrap();
    test_support::publish(pool, ChainNet::Matic, 42).await;
    chain::observe(pool, &s, ChainNet::Matic, at - 20, 42, at + 2)
        .await
        .unwrap();
    let moved: Value = sqlx::query_scalar("SELECT fact FROM credits.shop_activity_proof")
        .fetch_one(pool)
        .await
        .unwrap();
    chain::consume(
        pool,
        &s,
        ChainNet::Matic,
        &moved,
        at + 2,
        Some(&purchase(1, 41, 2)),
    )
    .await
    .unwrap();
    assert_eq!(
        ledger::recap(pool, false, at - 20).await.unwrap()["sales"],
        1
    );
    assert!(reserve(pool, &s, at + 20).await.unwrap().is_empty());
    db.drop().await;
}

async fn put_order(pool: &PgPool, hash: &str, block: i64, index: i32, at: i64, price: i64) {
    sqlx::query("INSERT INTO shop.nft_event(network,block_number,log_index,block_time,kind,emitter,contract_address,token_id,tx_hash,detail)
       VALUES('matic',$1,$2,$3,'order_successful',$4,$4,42,$5,$6)
       ON CONFLICT(network,block_number,log_index) DO UPDATE SET tx_hash=excluded.tx_hash,detail=excluded.detail")
       .bind(block).bind(index).bind(at).bind(ADDRESS).bind(hash).bind(format!("0x{:064x}",9)).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO shop.sale_execution(network,block_number,log_index,tx_hash,venue,kind,block_time) VALUES('matic',$1,$2,$3,$4,'order',$5)")
        .bind(block).bind(index).bind(hash).bind(ADDRESS).bind(at).execute(pool).await.unwrap();
    let buyer = format!("0x{:040x}", 2);
    let seller = format!("0x{:040x}", 1);
    sqlx::query("INSERT INTO shop.sale_payment(network,block_number,log_index,ordinal,currency,gross,payer,beneficiary,settled) VALUES('matic',$1,$2,0,$3,$4::bigint,$5,$6,true)")
        .bind(block).bind(index).bind(ADDRESS).bind(price).bind(&buyer).bind(&seller).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO shop.sale_asset(network,block_number,log_index,ordinal,public_id,beneficiary,kind,contract_address,token_id,seller,buyer)
        VALUES('matic',$1,$2,0,$3,$4,'order',$4,42,$5,$4)")
        .bind(block).bind(index).bind(format!("{block}-{index}")).bind(&buyer).bind(&seller).execute(pool).await.unwrap();
}

fn proven_order(hash: &str, ordinal: usize, fact: &Value) -> Event {
    let mut e = event(
        &format!("sale:137:{hash}:{ordinal}"),
        fact["block_time"].as_i64().unwrap(),
    );
    e.data["block"] = fact["block_number"].clone();
    e.data["index"] = fact["log_index"].clone();
    e.data["venue"] = json!("order");
    e.data["sourceKind"] = json!("sale");
    e.data["hash"] = json!(hash);
    e
}

#[tokio::test]
async fn a_rewrite_before_first_proof_requires_an_unambiguous_purchase() {
    let Some(db) = OwnDatabase::create("activity_delayed").await else {
        return;
    };
    let pool = &db.pool;
    let s = config();
    let at = Utc::now().timestamp();
    let net = ChainNet::Matic;
    ledger::start(pool, false, at - 20, 0).await.unwrap();
    test_support::publish(pool, net, 45).await;
    chain::observe(pool, &s, net, at - 20, 40, at)
        .await
        .unwrap();
    let hashes = [1, 2, 3].map(|n| format!("0x{n:064x}"));
    for (i, hash) in (1..).zip(&hashes) {
        put_order(pool, hash, 41, i, at, 100).await;
    }
    // The vanished sibling must not occupy the survivor's new coordinates.
    put_order(pool, &hashes[0], 42, 5, at, 250).await;
    chain::observe(pool, &s, net, at - 20, 45, at)
        .await
        .unwrap();
    let old: Value =
        sqlx::query_scalar("SELECT fact FROM credits.shop_activity_proof WHERE log_index=1")
            .fetch_one(pool)
            .await
            .unwrap();
    sqlx::query("DELETE FROM shop.sale_execution")
        .execute(pool)
        .await
        .unwrap();
    // Only the second transaction has a distinguishable new earlier buy.
    put_order(pool, &hashes[0], 42, 5, at, 100).await;
    put_order(pool, &hashes[1], 42, 6, at, 200).await;
    put_order(pool, &hashes[1], 42, 7, at, 100).await;
    put_order(pool, &hashes[2], 42, 8, at, 100).await;
    put_order(pool, &hashes[2], 42, 9, at, 100).await;
    test_support::publish(pool, net, 45).await;
    chain::observe(pool, &s, net, at - 20, 45, at + 1)
        .await
        .unwrap();
    chain::consume(
        pool,
        &s,
        net,
        &old,
        at,
        Some(&proven_order(&hashes[0], 0, &old)),
    )
    .await
    .unwrap();
    let facts: Vec<Value> = sqlx::query_scalar(
        "SELECT fact FROM credits.shop_activity_proof ORDER BY block_number,log_index",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(facts[0]["facts"]["unresolved"], true);
    assert_eq!(facts[0]["tx_hash"], hashes[2]);
    assert_eq!(
        facts
            .iter()
            .filter(|v| v["facts"]["unresolved"] == true)
            .count(),
        2
    );
    for fact in facts.iter().filter(|v| v["facts"]["unresolved"] != true) {
        let i = fact["log_index"].as_u64().unwrap();
        assert_eq!(fact["facts"]["relocation"], !matches!(i, 5 | 7));
        if matches!(i, 5 | 7) {
            assert!(fact["facts"]["observedDays"].is_object());
        }
        let hash = fact["tx_hash"].as_str().unwrap();
        let ordinal = usize::from(matches!(i, 7 | 9));
        let e = proven_order(hash, ordinal, fact);
        chain::consume(pool, &s, net, fact, at + 1, Some(&e))
            .await
            .unwrap();
    }
    let ids: Vec<String> =
        sqlx::query_scalar("SELECT identity FROM credits.shop_activity ORDER BY identity")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(
        ids,
        [
            format!("sale:137:{}:0", hashes[0]),
            format!("sale:137:{}:1", hashes[1])
        ]
    );
    assert_eq!(reserve(pool, &s, at + 2).await.unwrap().len(), 2);
    assert!(reserve(pool, &s, at + 3).await.unwrap().is_empty());
    db.drop().await;
}

#[tokio::test]
async fn recap_waits_for_scans_and_rechecks_the_day_at_unchanged_coordinates() {
    let Some(db) = OwnDatabase::create("activity_midnight").await else {
        return;
    };
    let pool = &db.pool;
    let s = config();
    let day = Utc::now().timestamp().div_euclid(86400) * 86400;
    let old = day - 86400;
    let net = ChainNet::Matic;
    let hash = format!("0x{:064x}", 7);
    for n in [net, ChainNet::Ethereum] {
        test_support::publish(pool, n, 42).await;
        chain::observe(pool, &s, n, old, 42, day).await.unwrap();
    }
    sqlx::query("INSERT INTO shop.chain_cursor (indexer,network,chain_id,start_block,last_block,last_block_hash,full_history,folded_block,folded_at)
      VALUES($1,'matic',137,1,42,'0x'||repeat('0',64),true,42,timezone('UTC', now()))")
      .bind(crate::market::chain_walk::INDEXER_COLLECTIONS).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO shop.collection_projection(network,owned_at,projected_through) VALUES('matic',now(),42)").execute(pool).await.unwrap();
    put_order(pool, &hash, 42, 5, day - 1, 100).await;
    let e = proven_order(
        &hash,
        1,
        &json!({"block_number":42,"log_index":5,"block_time":day-1}),
    );
    admit(pool, &s, &e).await.unwrap();
    assert_eq!(
        ledger::recap(pool, false, old).await.unwrap()["incomplete"],
        false
    );
    for at in [day - 1, day + 1] {
        sqlx::query("UPDATE shop.sale_execution SET block_time=$1")
            .bind(at)
            .execute(pool)
            .await
            .unwrap();
        test_support::publish(pool, net, 42).await;
        // Publication is visible before a proof target exists.
        assert_eq!(
            ledger::recap(pool, false, old).await.unwrap()["incomplete"],
            true
        );
        chain::observe(pool, &s, net, old, 42, day + 2)
            .await
            .unwrap();
        let fact: Value = sqlx::query_scalar("SELECT fact FROM credits.shop_activity_proof")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(fact["block_time"], at);
        assert_eq!(fact["facts"]["relocation"], true);
        assert_eq!(
            ledger::recap(pool, false, day).await.unwrap()["incomplete"],
            at >= day
        );
        assert_eq!(
            ledger::recap(pool, false, old).await.unwrap()["incomplete"],
            true
        );
        chain::consume(
            pool,
            &s,
            net,
            &fact,
            day + 2,
            Some(&proven_order(&hash, 1, &fact)),
        )
        .await
        .unwrap();
        let previous = ledger::recap(pool, false, old).await.unwrap();
        assert_eq!(previous["sales"], i32::from(at < day));
        assert_eq!(previous["incomplete"], false);
        assert_eq!(
            ledger::recap(pool, false, day).await.unwrap()["sales"],
            i32::from(at >= day)
        );
    }
    let saved: Vec<(i64, i64, Value)> =
        sqlx::query_as("SELECT occurred,canonical_time,data FROM credits.shop_activity")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(saved, [(day - 1, day + 1, e.data)]);
    db.drop().await;
}
#[tokio::test]
async fn recap_append_with_stationary_revision() {
    let Some(db) = OwnDatabase::create("activity_recap_lag").await else {
        return;
    };
    let pool = &db.pool;
    let s = config();
    let day = Utc::now().timestamp().div_euclid(86400) * 86400;
    let old = day - 86400;
    for n in [ChainNet::Ethereum, ChainNet::Matic] {
        test_support::publish(pool, n, 45).await;
        chain::observe(pool, &s, n, old, 40, day).await.unwrap();
        chain::observe(pool, &s, n, old, 45, day).await.unwrap();
    }
    sqlx::query("INSERT INTO shop.chain_cursor (indexer,network,chain_id,start_block,last_block,last_block_hash,full_history,folded_block,folded_at) VALUES($1,'matic',137,1,45,'0x'||repeat('0',64),true,45,timezone('UTC', now()))").bind(crate::market::chain_walk::INDEXER_COLLECTIONS).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO shop.collection_projection(network,owned_at,projected_through) VALUES('matic',now(),45)").execute(pool).await.unwrap();
    assert_eq!(
        ledger::recap(pool, false, old).await.unwrap()["incomplete"],
        true
    );
    chain::observe(pool, &s, ChainNet::Matic, old, 45, day)
        .await
        .unwrap();
    let before = ledger::recap(pool, false, old).await.unwrap();
    assert_eq!(before["incomplete"], false);
    let g: uuid::Uuid =
        sqlx::query_scalar("SELECT generation FROM shop.sale_publication WHERE network='matic'")
            .fetch_one(pool)
            .await
            .unwrap();
    put_order(pool, &format!("0x{:064x}", 19), 46, 1, day - 100, 100).await;
    sqlx::query("UPDATE shop.chain_cursor SET last_block=46,folded_block=46 WHERE network='matic' AND indexer IN ('sales','trade_events','nft')").execute(pool).await.unwrap();
    test_support::publish(pool, ChainNet::Matic, 46).await;
    sqlx::query("UPDATE shop.sale_publication SET generation=$1 WHERE network='matic'")
        .bind(g)
        .execute(pool)
        .await
        .unwrap();
    let closed = ledger::recap(pool, false, old).await.unwrap();
    chain::observe(pool, &s, ChainNet::Matic, old, 46, day + 2)
        .await
        .unwrap();
    let queued: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM credits.shop_activity_proof WHERE block_number=46",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    db.drop().await;

    assert_eq!(queued, 1);
    assert_eq!(closed["sales"], 0);
    assert_eq!(closed["incomplete"], true);
}

#[tokio::test]
async fn changed_ordinal_with_same_coordinates_and_time() {
    let Some(db) = OwnDatabase::create("activity_replaced").await else {
        return;
    };
    let pool = &db.pool;
    let s = config();
    let at = Utc::now().timestamp();
    let net = ChainNet::Matic;
    test_support::publish(pool, net, 45).await;
    chain::observe(pool, &s, net, at - 20, 45, at)
        .await
        .unwrap();
    let hash = format!("0x{:064x}", 87);
    put_order(pool, &hash, 42, 5, at, 100).await;
    let mut orig = proven_order(
        &hash,
        1,
        &json!({"block_number":42,"log_index":5,"block_time":at}),
    );
    orig.data["blockHash"] = json!(format!("0x{:064x}", 1));
    admit(pool, &s, &orig).await.unwrap();
    test_support::publish(pool, net, 45).await;
    chain::observe(pool, &s, net, at - 20, 45, at + 1)
        .await
        .unwrap();
    let q: Value = sqlx::query_scalar("SELECT fact FROM credits.shop_activity_proof")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(q["facts"]["relocation"], true);
    let mut new = proven_order(&hash, 0, &q);
    new.data["blockHash"] = json!(format!("0x{:064x}", 2));
    chain::consume(pool, &s, net, &q, at + 1, Some(&new))
        .await
        .unwrap();
    let rec = ledger::recap(pool, false, at - 10).await.unwrap();
    let (active,queued):(i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM credits.shop_activity WHERE canonical IS NOT NULL), (SELECT count(*) FROM credits.shop_activity_proof)").fetch_one(pool).await.unwrap();

    db.drop().await;
    assert_eq!((active, queued), (0, 0));
    assert_eq!(rec["sales"], 0);
}

#[tokio::test]
async fn idle_activation_and_send_locks() {
    use std::time::Duration;
    let Some(db) = OwnDatabase::create("activity_quiet_locks").await else {
        return;
    };
    let pool = &db.pool;
    let at = Utc::now().timestamp();
    ledger::start(pool, true, at, at).await.unwrap();
    let mut s = config();
    let inner = Arc::get_mut(&mut s).unwrap();
    inner.live = true;
    inner.activation = at;
    for key in ["epoch", "send"] {
        let mut reader = pool.begin().await.unwrap();
        sqlx::query("SELECT position FROM credits.shop_activity_progress WHERE live AND source=$1 FOR SHARE").bind(key).fetch_one(&mut *reader).await.unwrap();
        let blocked = if key == "epoch" {
            tokio::time::timeout(
                Duration::from_millis(300),
                ledger::start(pool, true, at + 1, at),
            )
            .await
            .is_err()
        } else {
            tokio::time::timeout(
                Duration::from_millis(300),
                delivery::reserve(pool, &s, at + 1, None),
            )
            .await
            .is_err()
        };
        reader.rollback().await.unwrap();
        assert!(!blocked);
    }
    let due = event("live-purchase", at);
    admit(pool, &s, &due).await.unwrap();
    let ids = [due];
    let (a, b) = tokio::join!(
        delivery::reserve(pool, &s, at, Some(&ids)),
        delivery::reserve(pool, &s, at, Some(&ids))
    );
    assert_eq!(a.unwrap().len() + b.unwrap().len(), 1);
    db.drop().await;
}

#[tokio::test]
async fn sibling_rpc_reads_in_one_pass() {
    use std::sync::Mutex;
    let Some(db) = OwnDatabase::create("activity_rpc_siblings").await else {
        return;
    };
    let pool = &db.pool;
    let s = config();
    let at = Utc::now().timestamp();
    let net = ChainNet::Matic;
    ledger::start(pool, false, at - 20, 0).await.unwrap();
    test_support::publish(pool, net, 45).await;
    chain::observe(pool, &s, net, at - 20, 40, at)
        .await
        .unwrap();
    let hash = format!("0x{:064x}", 7);
    for ord in [1, 2] {
        put_order(pool, &hash, 41, ord, at, 100).await;
    }
    let venue = crate::market::nft_index::deployments::Deployments::mainnet(net).markets[0].0;
    sqlx::query("UPDATE shop.sale_execution SET venue=$1")
        .bind(venue)
        .execute(pool)
        .await
        .unwrap();
    let block = format!("0x{:064x}", 1);
    let logs:Vec<_>=[1,2].into_iter().map(|i|json!({"address":venue,
        "topics":[crate::market::nft_index::TOPIC_ORDER_SUCCESSFUL,format!("0x{:064x}",42),format!("0x{:064x}",1),format!("0x{:064x}",2)],"data":format!("0x{:064x}{:064x}{:064x}",9,2,100),"blockNumber":"0x29",
        "blockHash":block,"transactionHash":hash,"logIndex":format!("0x{i:x}")})).collect();
    let success = json!({"status":"0x1","blockNumber":"0x29","transactionHash":hash,"blockHash":block,"logs":logs});
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let capture = calls.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let app=axum::Router::new().route("/",axum::routing::post(move |axum::Json(q):axum::Json<Value>| {
        let c=capture.clone(); let success=success.clone(); async move {
            let method=q["method"].as_str().unwrap();
            c.lock().unwrap().push(format!("{method} {}",q["params"]));
            let result=match method{
                "eth_chainId"=>json!("0x89"),
                "eth_getBlockByNumber"=>json!({"number":if q["params"][0]=="finalized"{"0x2d"}else{"0x29"},"timestamp":format!("0x{at:x}"),"hash":format!("0x{:064x}",1)}),
                "eth_getTransactionReceipt" if c.lock().unwrap().iter().filter(|s|s.starts_with("eth_getTransactionReceipt")).count()>1 =>success,
                _=>Value::Null,
            };
            axum::Json(json!({"result":result,"jsonrpc":"2.0","id":q["id"]}))
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = crate::http::Outbound::for_tests();
    let rpc = crate::chain_index::rpc::Rpc::at(&http, &url);
    chain::scan(pool, &s, net, &rpc, at - 20).await.unwrap();
    assert_eq!(
        calls
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.starts_with("eth_getTransactionReceipt"))
            .count(),
        1
    );
    sqlx::query("UPDATE credits.shop_activity_proof SET due=0")
        .execute(pool)
        .await
        .unwrap();
    chain::scan(pool, &s, net, &rpc, at - 20).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM credits.shop_activity")
            .fetch_one(pool)
            .await
            .unwrap(),
        2
    );
    let seen = calls.lock().unwrap().clone();
    server.abort();
    db.drop().await;

    assert_eq!(
        seen.iter()
            .filter(|s| s.starts_with("eth_getTransactionReceipt"))
            .count(),
        2
    );
    assert_eq!(
        seen.iter()
            .filter(|s| s.starts_with("eth_getBlockByNumber") && s.contains("0x29"))
            .count(),
        2
    );
}
#[tokio::test]
async fn revision_pages_survive_cancellation_and_restart_with_a_new_publication() {
    let now = Utc::now().timestamp();
    let day = now.div_euclid(86400) * 86400;
    let old = day - 86400;
    let mut baseline = None;
    let hash = |n: i32| format!("0x{n:064x}");
    for interrupted in [false, true] {
        let Some(db) = OwnDatabase::create("activity_pages").await else {
            return;
        };
        let pool = &db.pool;
        let s = config();
        ledger::start(pool, false, old, 0).await.unwrap();
        let net = ChainNet::Matic;
        for n in [net, ChainNet::Ethereum] {
            test_support::publish(pool, n, 90).await;
            chain::observe(pool, &s, n, old, if n == net { 40 } else { 90 }, now)
                .await
                .unwrap();
        }
        sqlx::query("INSERT INTO shop.chain_cursor (indexer,network,chain_id,start_block,last_block,last_block_hash,full_history,folded_block,folded_at)
            VALUES($1,'matic',137,1,90,'0x'||repeat('0',64),true,90,timezone('UTC', now()))")
            .bind(crate::market::chain_walk::INDEXER_COLLECTIONS).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO shop.collection_projection(network,owned_at,projected_through) VALUES('matic',now(),90)").execute(pool).await.unwrap();
        let install = |round: i64| async move {
            sqlx::query("DELETE FROM shop.sale_execution")
                .execute(pool)
                .await
                .unwrap();
            for n in 1..=33 {
                let t = if round == 2 { now } else { day - 1 };
                let block = if round == 1 {
                    80 - i64::from(n)
                } else {
                    40 + i64::from(n)
                };
                put_order(pool, &hash(n), block, 1, t, 100).await;
                if n == 16 || n == 17 {
                    put_order(pool, &hash(n), block, 2, t, 200).await;
                }
            }
            test_support::publish(pool, net, 90).await;
        };
        let pass = || chain::observe(pool, &s, net, old, 90, now);
        let cursor = || {
            sqlx::query_scalar::<_, Option<String>>(
                "SELECT repair_after FROM credits.shop_activity_progress WHERE source='matic:sale'",
            )
            .fetch_one(pool)
        };
        let mut longest = std::time::Duration::ZERO;
        if interrupted {
            install(0).await;
            pass().await.unwrap();
            install(1).await;
            // Hash 16 moves onto hash 24's position on another page.
            let mut target = pool.begin().await.unwrap();
            sqlx::query(
                "SELECT id FROM credits.shop_activity_proof WHERE fact->>'tx_hash'=$1 FOR UPDATE",
            )
            .bind(hash(24))
            .fetch_one(&mut *target)
            .await
            .unwrap();
            sqlx::query("UPDATE credits.shop_activity_progress SET position=88 WHERE source='matic:collection'").execute(pool).await.unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(5), pass())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(cursor().await.unwrap(), None);
            assert_eq!(sqlx::query_scalar::<_,i64>("SELECT position FROM credits.shop_activity_progress WHERE source='matic:collection'").fetch_one(pool).await.unwrap(),90);
            target.rollback().await.unwrap();
            let tick = std::time::Instant::now();
            pass().await.unwrap();
            longest = tick.elapsed();
            assert_eq!(cursor().await.unwrap(), Some(hash(16)));
            let mut blocker = pool.begin().await.unwrap();
            sqlx::query(
                "SELECT id FROM credits.shop_activity_proof WHERE fact->>'tx_hash'=$1 FOR UPDATE",
            )
            .bind(hash(17))
            .fetch_one(&mut *blocker)
            .await
            .unwrap();
            sqlx::query("UPDATE credits.shop_activity_progress SET position=88 WHERE source='matic:collection'").execute(pool).await.unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(5), pass())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(sqlx::query_scalar::<_,i64>("SELECT position FROM credits.shop_activity_progress WHERE source='matic:collection'").fetch_one(pool).await.unwrap(),90);
            assert_eq!(cursor().await.unwrap(), Some(hash(16)));
            let ready = chain::due_proofs(pool, &s, net, now).await.unwrap();
            assert!(!ready.is_empty());
            assert!(ready.iter().all(|fact| fact["tx_hash"] != hash(17)));
            blocker.rollback().await.unwrap();
            assert_eq!(cursor().await.unwrap(), Some(hash(16)));
            pass().await.unwrap();
            assert_eq!(cursor().await.unwrap(), Some(hash(32)));
            assert_eq!(
                ledger::recap(pool, false, old).await.unwrap()["incomplete"],
                true
            );
        }
        install(2).await;
        if interrupted {
            for next in [Some(hash(16)), Some(hash(32)), None] {
                let tick = std::time::Instant::now();
                pass().await.unwrap();
                longest = longest.max(tick.elapsed());
                assert_eq!(cursor().await.unwrap(), next);
            }
            eprintln!("largest repair pass {longest:?}");
            assert!(longest < std::time::Duration::from_secs(20));
        } else {
            pass().await.unwrap();
        }
        let writes = || {
            sqlx::query_scalar::<_, Vec<String>>(
                "SELECT array_agg(v ORDER BY v) FROM (
            SELECT xmin::text v FROM credits.shop_activity_proof UNION ALL
            SELECT xmin::text FROM credits.shop_activity_progress) AS stamps",
            )
            .fetch_one(pool)
        };
        let before = writes().await.unwrap();
        pass().await.unwrap();
        assert_eq!(writes().await.unwrap(), before);
        let work: Vec<Value> =
            sqlx::query_scalar("UPDATE credits.shop_activity_proof SET due=$1 RETURNING fact")
                .bind(now + 60)
                .fetch_all(pool)
                .await
                .unwrap();
        assert_eq!(work.len(), 35);
        for f in work {
            assert_eq!(f["block_time"], now);
            let tx = f["tx_hash"].as_str().unwrap();
            let index = f["log_index"].as_u64().unwrap();
            let mut e = proven_order(tx, usize::try_from(index - 1).unwrap(), &f);
            e.data["generation"] = f["facts"]["generation"].clone();
            chain::consume(pool, &s, net, &f, now + 60, Some(&e))
                .await
                .unwrap();
        }
        let mut batches = Vec::new();
        for n in 0..8 {
            let at = now + 60 + 3 * n;
            let rows = reserve(pool, &s, at).await.unwrap();
            if rows.is_empty() {
                break;
            }
            batches.push(rows.iter().map(|r| r.identity.clone()).collect::<Vec<_>>());
            delivery::finish(
                pool,
                &s,
                rows[0].batch.unwrap(),
                at,
                delivery::Outcome::Shadow,
            )
            .await
            .unwrap();
        }
        assert_eq!(batches.len(), 7);
        let mut totals = Vec::new();
        for date in [old, day] {
            let recap = ledger::recap(pool, false, date).await.unwrap();
            assert_eq!(recap["incomplete"], false);
            totals.push(recap["sales"].as_i64().unwrap());
        }
        assert_eq!(totals, [0, 35]);
        if let Some(clean) = &baseline {
            assert_eq!(clean, &batches);
        } else {
            baseline = Some(batches);
        }
        db.drop().await;
    }
}

#[tokio::test]
async fn replay_across_cursor_and_midnight_matches_the_original_observations() {
    // Deterministic final receipts. The last move lands beyond the next
    // 512-block pass, after the new generation has already been seen.
    for target in [42_i64, 46, 600] {
        let Some(db) = OwnDatabase::create("activity_replay").await else {
            return;
        };
        let pool = &db.pool;
        let s = config();
        let net = ChainNet::Matic;
        let now = Utc::now().timestamp();
        let day = now.div_euclid(86400) * 86400;
        let old = day - 86400;
        let hash = format!("0x{target:064x}");
        let other = format!("0x{:064x}", target + 1);
        ledger::start(pool, false, old, 0).await.unwrap();
        for n in [net, ChainNet::Ethereum] {
            test_support::publish(pool, n, 45).await;
            chain::observe(pool, &s, n, old, 40, now).await.unwrap();
        }
        sqlx::query("INSERT INTO shop.chain_cursor (indexer,network,chain_id,start_block,last_block,last_block_hash,full_history,folded_block,folded_at)
        VALUES($1,'matic',137,1,45,'0x'||repeat('0',64),true,45,timezone('UTC', now()))")
          .bind(crate::market::chain_walk::INDEXER_COLLECTIONS).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO shop.collection_projection(network,owned_at,projected_through) VALUES('matic',now(),45)").execute(pool).await.unwrap();
        let original = 100_i64;
        put_order(pool, &hash, 41, 1, day - 1, original).await;
        for n in [net, ChainNet::Ethereum] {
            chain::observe(pool, &s, n, old, 45, now).await.unwrap();
        }
        let report = |date| ledger::recap(pool, false, date);
        assert_eq!(report(old).await.unwrap()["incomplete"], true);
        sqlx::query("DELETE FROM shop.sale_execution")
            .execute(pool)
            .await
            .unwrap();
        let canonical = [200, original];
        for (index, price) in (6..).zip(canonical) {
            put_order(pool, &hash, target, index, now, price).await;
        }
        let tip = target.max(46) + 1;
        put_order(pool, &other, tip, 8, now, 300).await;
        sqlx::query("UPDATE shop.chain_cursor SET last_block=$1,folded_block=$1 WHERE network='matic' AND indexer IN ('sales','trade_events','nft')")
            .bind(tip).execute(pool).await.unwrap();
        test_support::publish(pool, net, tip).await;
        assert_eq!(report(old).await.unwrap()["incomplete"], true);
        for pass in 1..=2 {
            chain::observe(pool, &s, net, old, tip, now + pass)
                .await
                .unwrap();
            assert_eq!(report(old).await.unwrap()["incomplete"], true);
            assert_eq!(report(day).await.unwrap()["incomplete"], true);
        }
        // A retry can straddle the day before any identity is known.
        sqlx::query("UPDATE credits.shop_activity_proof SET due=$1")
            .bind(now + 60)
            .execute(pool)
            .await
            .unwrap();
        assert_eq!(report(old).await.unwrap()["incomplete"], true);
        assert_eq!(report(old - 86400).await.unwrap()["incomplete"], false);
        let work: Vec<Value> = sqlx::query_scalar(
            "SELECT fact FROM credits.shop_activity_proof ORDER BY block_number,log_index",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        for f in work {
            let tx = f["tx_hash"].as_str().unwrap();
            let index = f["log_index"].as_u64().unwrap();
            let ordinal = if tx == hash {
                usize::try_from(index - 6).unwrap()
            } else {
                0
            };
            let e = proven_order(tx, ordinal, &f);
            chain::consume(pool, &s, net, &f, now + 60, Some(&e))
                .await
                .unwrap();
        }
        // Independent reference from original price and final receipt,
        // never from queue order, cursor position or the relocation flag.
        let ord = canonical.iter().position(|&p| p == original).unwrap();
        let expected = [
            format!("sale:137:{hash}:{ord}"),
            format!("sale:137:{other}:0"),
        ];
        let first = reserve(pool, &s, now + 60).await.unwrap();
        let mut keys = first.iter().map(|e| e.identity.clone()).collect::<Vec<_>>();
        keys.sort();
        assert_eq!(keys, expected);
        delivery::finish(
            pool,
            &s,
            first[0].batch.unwrap(),
            now + 60,
            delivery::Outcome::Shadow,
        )
        .await
        .unwrap();
        assert!(reserve(pool, &s, now + 61).await.unwrap().is_empty());
        let parents:Vec<(String,i64,String,String)>=sqlx::query_as("SELECT identity,canonical_time,data->>'address',data->>'method'
          FROM credits.shop_activity WHERE canonical IS NOT NULL AND batch IS NOT NULL ORDER BY identity").fetch_all(pool).await.unwrap();
        assert_eq!(
            parents,
            expected.map(|key| (key, now, ADDRESS.to_string(), "Credits + MANA".to_owned()))
        );
        for (date, total) in [(old, 0), (day, 2)] {
            let recap = report(date).await.unwrap();
            assert_eq!(recap["incomplete"], false);
            assert_eq!(recap["sales"], total);
        }
        db.drop().await;
    }
}

#[tokio::test]
async fn prior_raw_signature_cannot_mask_an_order_or_admit_a_replacement_swap() {
    let Some(db) = OwnDatabase::create("activity_lanes").await else {
        return;
    };
    let pool = &db.pool;
    let s = config();
    let net = ChainNet::Matic;
    let at = Utc::now().timestamp();
    let hash = format!("0x{:064x}", 7);
    test_support::publish(pool, net, 45).await;
    chain::observe(pool, &s, net, at - 20, 40, at)
        .await
        .unwrap();
    let mut raw = proven_order(
        &hash,
        0,
        &json!({"block_number":42,"log_index":2,"block_time":at}),
    );
    raw.data["venue"] = json!("trade");
    raw.data["sourceKind"] = json!("raw");
    raw.data["signature"] = json!(format!("0x{:064x}", 8));
    admit(pool, &s, &raw).await.unwrap();
    put_order(pool, &hash, 42, 3, at, 100).await;
    let venue = crate::market::trade_events::marketplaces(net)[0].0;
    sqlx::query("INSERT INTO shop.trade_event(network,block_number,log_index,block_time,marketplace_address,kind,caller,hashed_signature,tx_hash,assets)
          VALUES('matic',42,2,$1,$2,'traded',$3,$4,$5,$6)")
        .bind(at).bind(venue).bind(ADDRESS).bind(format!("0x{:064x}",9)).bind(&hash)
        .bind(json!({"sent":[{"assetType":"3","contractAddress":ADDRESS,"value":"1"}],"received":[{"assetType":"1","value":"1"}]})).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO shop.nft_contract(network,contract_address,walked_from_block) VALUES('matic',$1,41)").bind(ADDRESS).execute(pool).await.unwrap();
    chain::observe(pool, &s, net, at - 20, 45, at + 1)
        .await
        .unwrap();
    let queued: Vec<Value> = sqlx::query_scalar("SELECT fact FROM credits.shop_activity_proof")
        .fetch_all(pool)
        .await
        .unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0]["kind"], "order");
    assert_ne!(queued[0]["facts"]["relocation"], true);
    assert_eq!(
        ledger::recap(pool, false, at - 20).await.unwrap()["sales"],
        0
    );
    db.drop().await;
}

#[tokio::test]
async fn both_lanes_retain_the_original_trade_until_matching_is_complete() {
    for late in ["none", "sale", "raw", "absent"] {
        rewind_shared_trade(late).await;
    }
}

async fn rewind_shared_trade(late: &str) {
    let Some(db) = OwnDatabase::create("activity_both_rewind").await else {
        return;
    };
    let pool = &db.pool;
    let s = config();
    let at = Utc::now().timestamp();
    let net = ChainNet::Matic;
    test_support::publish(pool, net, 45).await;
    chain::observe(pool, &s, net, at - 20, 40, at)
        .await
        .unwrap();
    let hash = format!("0x{:064x}", 7);
    let venue = crate::market::trade_events::marketplaces(net)[0].0;
    ledger::start(pool, false, at - 20, 0).await.unwrap();
    for (block, orders) in [(41, vec![(1, 8)]), (557, vec![(6, 9), (7, 8)])] {
        sqlx::query("DELETE FROM shop.sale_execution")
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM shop.trade_event")
            .execute(pool)
            .await
            .unwrap();
        for (index, sig) in orders {
            sqlx::query("INSERT INTO shop.trade_event(network,block_number,log_index,block_time,marketplace_address,kind,caller,hashed_signature,tx_hash,assets)
              VALUES('matic',$1,$2,$3,$4,'traded',$5,$6,$7,$8)")
             .bind(i64::from(block)).bind(index).bind(at).bind(venue).bind(ADDRESS).bind(format!("0x{sig:064x}")).bind(&hash)
             .bind(json!({"sent":[],"received":[]})).execute(pool).await.unwrap();
            put_order(pool, &hash, block.into(), index, at, 100).await;
        }
        sqlx::query("UPDATE shop.sale_execution SET kind='trade',venue=$1")
            .bind(venue)
            .execute(pool)
            .await
            .unwrap();
        if block == 557 {
            sqlx::query("UPDATE shop.chain_cursor SET last_block=557,folded_block=557 WHERE network='matic'").execute(pool).await.unwrap();
            if late == "absent" {
                sqlx::query("DELETE FROM shop.sale_publication WHERE network='matic'")
                    .execute(pool)
                    .await
                    .unwrap();
                chain::observe(pool, &s, net, at - 20, 557, at)
                    .await
                    .unwrap();
            } else if late != "none" {
                sqlx::query(
                    "UPDATE credits.shop_activity_progress SET position=44 WHERE source=$1",
                )
                .bind(format!("matic:{late}"))
                .execute(pool)
                .await
                .unwrap();
            }
            test_support::publish(pool, net, 557).await;
        }
        chain::observe(pool, &s, net, at - 20, 557, at)
            .await
            .unwrap();
        if block == 557 && matches!(late, "raw" | "sale") {
            let first: Value = sqlx::query_scalar(
                "SELECT fact FROM credits.shop_activity_proof WHERE log_index=7",
            )
            .fetch_one(pool)
            .await
            .unwrap();
            assert_eq!(
                first["facts"]["sourceKind"],
                if late == "sale" { "raw" } else { "sale" }
            );
            assert_eq!(first["facts"]["trackedBoth"], true);
            chain::observe(pool, &s, net, at - 20, 557, at)
                .await
                .unwrap();
        }
    }
    let queue: Vec<Value> =
        sqlx::query_scalar("SELECT fact FROM credits.shop_activity_proof ORDER BY log_index")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(queue.len(), 2);
    assert_eq!(queue[0]["facts"]["relocation"], true);
    assert_eq!(queue[1]["facts"]["relocation"], false);
    assert_eq!(queue[1]["facts"]["sourceKind"], "both");
    assert_eq!(queue[1]["facts"]["trackedBoth"], true);
    let mut e = proven_order(&hash, 1, &queue[1]);
    e.data = queue[1]["facts"].clone();
    e.data["block"] = json!(557);
    e.data["index"] = json!(7);
    e.data["hash"] = json!(hash);
    e.data["venue"] = json!("trade");
    e.data["network"] = json!("matic");
    e.data["method"] = json!("unknown");
    chain::consume(pool, &s, net, &queue[1], at, Some(&e))
        .await
        .unwrap();
    let mut sibling = proven_order(
        &hash,
        2,
        &json!({"block_number":557,"log_index":8,"block_time":at}),
    );
    sibling.data["sourceKind"] = json!("sale");
    admit(pool, &s, &sibling).await.unwrap();
    let flags: Vec<(bool, bool)> =
        sqlx::query_as("SELECT saw_sale,saw_raw FROM credits.shop_activity ORDER BY identity")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(flags, [(true, true), (true, false)]);
    db.drop().await;
}

#[tokio::test]
async fn fresh_admitted_repaired_purchase_dispatches_once() {
    for case in [
        "repaired",
        "header_first",
        "publication_first",
        "transient",
        "expired",
        "checkout",
        "checkout_late",
        "shared_slow_header",
        "replaced",
        "bad_order",
        "bad_bid",
        "bid",
    ] {
        replay_order(case).await;
    }
}
#[tokio::test]
async fn activation_gap_includes_ties_and_retries_a_missing_header_once() {
    replay_order("cutover").await;
    replay_order("lagging").await;
}

async fn replay_order(case: &'static str) {
    let cutover = matches!(case, "cutover" | "lagging");
    let replaced = case == "replaced";
    let bid = matches!(case, "bad_bid" | "bid");
    let wrong = matches!(case, "bad_order" | "bad_bid");
    use std::sync::atomic::{AtomicU64, Ordering};
    let Some(db) = OwnDatabase::create("activity_repaired_send").await else {
        return;
    };
    let pool = &db.pool;
    let mut s = config();
    let at = Utc::now().timestamp() - if cutover { 10 } else { 0 };
    let net = ChainNet::Matic;
    let h = format!("0x{:064x}", 7);
    let venue = crate::market::nft_index::deployments::Deployments::mainnet(net).markets[0].0;
    let venue = if bid {
        crate::market::sales_index::BID_V2_MATIC
    } else {
        venue
    };
    let height = Arc::new(AtomicU64::new(41));
    let choice = height.clone();
    let header_count = Arc::new(AtomicU64::new(0));
    let calls = header_count.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let settings = Arc::get_mut(&mut s).unwrap();
    settings.endpoints[1] = url.clone();
    settings.manager = Some(ADDRESS.into());
    if cutover {
        settings.live = true;
        settings.activation = at;
        settings.test_endpoint = Some(format!("{url}send"));
        settings.channels = ["activity".into(), "ops".into()];
    }
    let sends = Arc::new(AtomicU64::new(0));
    let sent = sends.clone();
    let buyer = format!("0x{:040x}", 2);
    let seller = format!("0x{:040x}", 1);
    let mana = crate::market::listings::mana_token(net.chain_id()).unwrap();
    let txhash = h.clone();
    let app=axum::Router::new().route("/", axum::routing::post(move |axum::Json(q):axum::Json<Value>| {
        let n=choice.load(Ordering::SeqCst); let hash=txhash.clone(); let calls=calls.clone(); async move {
            if case=="shared_slow_header" && q["method"]=="eth_getBlockByNumber" && q["params"][0]=="0x29" {
                calls.fetch_add(1,Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(2300)).await;
            }
            if case=="shared_slow_header" && q["method"]=="eth_getBlockByNumber" && q["params"][0]=="0x2a" {
                tokio::time::sleep(Duration::from_secs(8)).await;
            }
            let id=if wrong || (replaced && n==42) {10_u8} else {9_u8};
            let b=format!("0x{n:x}"); let bh=format!("0x{n:064x}"); let block_time=format!("0x{at:x}");
            let result=match q["method"].as_str().unwrap() {
                "eth_chainId"=>json!("0x89"),
                "eth_getBlockByNumber" if cutover=>{
                    let tag=q["params"][0].as_str().unwrap();
                    let block=if tag=="finalized"{if n==40{40}else{45}}else{u64::from_str_radix(&tag[2..],16).unwrap()};
                    if case=="cutover" && tag!="finalized" && block==40 && calls.fetch_add(1,Ordering::SeqCst)==0 {Value::Null}
                    else {
                        let time=if block<41 {at-1} else if block<=42 {at} else {at+1};
                        json!({"number":format!("0x{block:x}"),"timestamp":format!("0x{time:x}"),"hash":format!("0x{block:064x}"),"parentHash":format!("0x{:064x}",block.saturating_sub(1))})
                    }
                },
                "eth_getBlockByNumber"=>json!({"number":if q["params"][0]=="finalized"{"0x2d"}else{q["params"][0].as_str().unwrap()},"timestamp":block_time,"hash":bh}),
                _ if bid=>{
                    let addr=format!("0x{:040x}",2);
                    let log=crate::market::sales_index::tests::bid_accepted_log(&addr,alloy_primitives::U256::from(42),&addr,&format!("0x{:040x}",1),id,100,n,5);
                    json!({"transactionHash":hash,"blockNumber":b,"blockHash":bh,"status":"0x1","logs":[{"address":venue,"blockNumber":b,"blockHash":bh,"transactionHash":hash,"logIndex":"0x5","topics":log.topics,"data":log.data}]})
                }
                _=>json!({"transactionHash":hash,"blockNumber":b,"blockHash":bh,"status":"0x1","logs":[{"address":venue,"blockNumber":b,"blockHash":bh,"transactionHash":hash,"logIndex":"0x5","topics":[crate::market::nft_index::TOPIC_ORDER_SUCCESSFUL,format!("0x{:064x}",42),format!("0x{:064x}",1),format!("0x{:064x}",2)],"data":format!("0x{id:064x}{:064x}{:064x}",2,100)}]})
            };
            axum::Json(json!({"jsonrpc":"2.0","id":q["id"],"result":result}))
        }
    }));
    let app = app.route(
        "/send",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            assert_eq!(body["channel"], "activity");
            sent.fetch_add(1, Ordering::SeqCst);
            async { axum::Json(json!({"ok":true,"ts":"101.234"})) }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = crate::http::Outbound::for_tests();
    let rpc = crate::chain_index::rpc::Rpc::at(&http, &url);
    if cutover {
        handoff(pool, &s, at + 9).await.unwrap();
        test_support::publish(pool, net, 39).await;

        let positions = || {
            sqlx::query_scalar::<_,i64>("SELECT position FROM credits.shop_activity_progress WHERE live AND source LIKE 'matic:%'").fetch_all(pool)
        };
        // A saved branch that changed cannot expose its candidate cursor.
        sqlx::query("INSERT INTO credits.shop_activity_progress(live,source,position,revision,seek_height,seek_hash,seek_time)
                VALUES(true,'seed:matic',43,'orphan',43,'orphan',$1)").bind(at+1).execute(pool).await.unwrap();
        assert!(chain::scan(pool, &s, net, &rpc, at).await.is_err());
        assert!(positions().await.unwrap().is_empty());
        // Restore the refused-header control for a clean search.
        header_count.store(0, Ordering::SeqCst);
        if case == "lagging" {
            height.store(40, Ordering::SeqCst);
        } else {
            assert!(chain::scan(pool, &s, net, &rpc, at).await.is_err());
            assert!(positions().await.unwrap().is_empty());
        }
        chain::scan(pool, &s, net, &rpc, at).await.unwrap();
        assert_eq!(positions().await.unwrap(), vec![40; 3]);
        assert_eq!(handoff(pool, &s, at + 10).await.unwrap(), at);
        sqlx::query(
            "UPDATE shop.chain_cursor SET last_block=45,folded_block=45 WHERE network='matic'",
        )
        .execute(pool)
        .await
        .unwrap();
        assert_eq!(test_support::publish(pool, net, 45).await, 45);
    } else {
        ledger::start(pool, false, at - 20, 0).await.unwrap();
        test_support::publish(pool, net, 45).await;
        chain::observe(pool, &s, net, at - 20, 40, at)
            .await
            .unwrap();
    }
    let mut stale = Vec::new();
    for n in [41, 42] {
        height.store(n, Ordering::SeqCst);
        sqlx::query("DELETE FROM shop.sale_execution")
            .execute(pool)
            .await
            .unwrap();
        put_order(pool, &h, i64::try_from(n).unwrap(), 5, at, 100).await;
        sqlx::query("UPDATE shop.sale_execution SET venue=$1")
            .bind(venue)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("UPDATE shop.sale_payment SET payer=$1,beneficiary=$2,currency=$3")
            .bind(&buyer)
            .bind(&seller)
            .bind(mana)
            .execute(pool)
            .await
            .unwrap();
        if matches!(case, "checkout" | "checkout_late") {
            if n == 41 && case == "checkout_late" {
                chain::observe(pool, &s, net, at - 20, 45, at)
                    .await
                    .unwrap();
            }
            // The checkout provider receives the item first. Only the
            // delivered buyer changes when the fold sees its later transfer.
            sqlx::query("UPDATE shop.sale_asset SET buyer=$1")
                .bind(ADDRESS)
                .execute(pool)
                .await
                .unwrap();
            if n == 41 && case == "checkout_late" {
                test_support::publish(pool, net, 45).await;
            }
        }
        if bid {
            sqlx::query("UPDATE shop.sale_execution SET kind='bid'")
                .execute(pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO shop.sale_event(network,block_number,log_index,block_time,kind,emitter,contract_address,token_id,bid_id,buyer,seller,price,tx_hash)
              VALUES('matic',$1,5,$2,'bid_accepted',$3,$4,42,$5,$4,$6,100,$7)")
              .bind(i64::try_from(n).unwrap()).bind(at).bind(venue).bind(&buyer)
              .bind(format!("0x{}","09".repeat(32))).bind(&seller).bind(&h).execute(pool).await.unwrap();
        }
        if n == 42 {
            if replaced {
                sqlx::query("UPDATE shop.nft_event SET detail=$1 WHERE block_number=42")
                    .bind(format!("0x{:064x}", 10))
                    .execute(pool)
                    .await
                    .unwrap();
            }
            test_support::publish(pool, net, 45).await;
        }
        if cutover {
            for _ in 0..2 {
                chain::scan(pool, &s, net, &rpc, at).await.unwrap();
                sqlx::query("UPDATE credits.shop_activity SET due=$1")
                    .bind(at)
                    .execute(pool)
                    .await
                    .unwrap();
                delivery::dispatch(pool, &s, &http).await.unwrap();
            }
            assert_eq!(sends.load(Ordering::SeqCst), 1);
            let posts: Vec<(String, String, bool)> = sqlx::query_as(
                "SELECT state,slack_ts,batch IS NOT NULL FROM credits.shop_activity",
            )
            .fetch_all(pool)
            .await
            .unwrap();
            assert_eq!(posts, vec![("sent".into(), "101.234".into(), true)]);
            server.abort();
            db.drop().await;
            return;
        }
        if case == "shared_slow_header" {
            sqlx::query("INSERT INTO credits.shop_activity (epoch,live,identity,kind,state,occurred,observed,due,data,canonical,canonical_time)
              SELECT $1,false,'held-expired','sale','expired',$2,$2,0,jsonb_build_object('network','matic','block',41),
              jsonb_build_object('block',41,'blockTime',$2::bigint,'blockHash',$3::text,'sourceKind','sale','generation',generation,'pendingHeader',true),$2
              FROM shop.sale_publication WHERE network='matic'").bind(s.activation).bind(at).bind(format!("0x{:064x}",41)).execute(pool).await.unwrap();
            // A second slow height blocks the remaining ordinary backlog.
            // Shorten the caller deadline to exercise cancellation.
            for block in 42..=45 {
                put_order(pool, &format!("0x{block:064x}"), block, 5, at, 100).await;
            }
            assert!(
                tokio::time::timeout(
                    Duration::from_secs(5),
                    chain::scan(pool, &s, net, &rpc, at - 20)
                )
                .await
                .is_err()
            );
            let counts:(i64,i64,i64)=sqlx::query_as("SELECT
               count(*) FILTER(WHERE identity='held-expired' AND state='expired' AND batch IS NULL AND NOT canonical?'pendingHeader'),
               count(*) FILTER(WHERE identity<>'held-expired' AND state='pending'),
               (SELECT count(*) FROM credits.shop_activity_proof) FROM credits.shop_activity")
               .fetch_one(pool).await.unwrap();
            assert_eq!(counts, (1, 1, 4));
            assert_eq!(header_count.load(Ordering::SeqCst), 1);
            let due = delivery::reserve(pool, &s, at + 301, None).await.unwrap();
            assert_eq!(due.len(), 1);
            assert_ne!(due[0].identity, "held-expired");
            server.abort();
            db.drop().await;
            return;
        }
        chain::scan(pool, &s, net, &rpc, at - 20).await.unwrap();
        if wrong {
            assert_eq!(delivery::dispatch(pool, &s, &http).await.unwrap(), 0);
            let counts:(i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM credits.shop_activity),(SELECT count(*) FROM credits.shop_activity_proof)").fetch_one(pool).await.unwrap();
            assert_eq!(counts, (0, 1));
            server.abort();
            db.drop().await;
            return;
        }
        if replaced && n == 42 {
            assert_eq!(delivery::dispatch(pool, &s, &http).await.unwrap(), 0);
            let unchanged:(bool,String)=sqlx::query_as("SELECT canonical IS NULL,data->>'executionId' FROM credits.shop_activity WHERE kind='sale'").fetch_one(pool).await.unwrap();
            assert_eq!(unchanged, (true, format!("0x{:064x}", 9)));
            server.abort();
            db.drop().await;
            return;
        }
        let loc:String=sqlx::query_scalar("SELECT canonical->>'block' FROM credits.shop_activity WHERE kind='sale' AND state='pending' AND batch IS NULL").fetch_one(pool).await.unwrap();
        assert_eq!(loc, n.to_string());
        if n == 41 {
            sqlx::query("UPDATE credits.shop_activity SET due=$1")
                .bind(at)
                .execute(pool)
                .await
                .unwrap();
            stale = delivery::reserve(pool, &s, at, None).await.unwrap();
            assert_eq!(stale.len(), 1);
            if case == "expired" {
                let day = at.div_euclid(86400) * 86400;
                assert_eq!(ledger::recap(pool, false, day).await.unwrap()["sales"], 1);
                height.store(77, Ordering::SeqCst);
                assert_eq!(delivery::dispatch(pool, &s, &http).await.unwrap(), 0);
                assert!(
                    delivery::reserve(pool, &s, at + FRESH + 1, None)
                        .await
                        .unwrap()
                        .is_empty()
                );
                chain::scan(pool, &s, net, &rpc, at - 20).await.unwrap();
                assert_eq!(ledger::recap(pool, false, day).await.unwrap()["sales"], 0);
                height.store(41, Ordering::SeqCst);
                // Advance the scheduled header check without waiting a tick.
                sqlx::query("UPDATE credits.shop_activity SET due=0 WHERE state='expired'")
                    .execute(pool)
                    .await
                    .unwrap();
                for _ in 0..2 {
                    chain::scan(pool, &s, net, &rpc, at - 20).await.unwrap();
                    assert_eq!(delivery::dispatch(pool, &s, &http).await.unwrap(), 0);
                }
                assert_eq!(ledger::recap(pool, false, day).await.unwrap()["sales"], 1);
                let recovered:bool=sqlx::query_scalar("SELECT state='expired' AND batch IS NULL AND NOT canonical?'pendingHeader' FROM credits.shop_activity").fetch_one(pool).await.unwrap();
                assert!(recovered);
                server.abort();
                db.drop().await;
                return;
            }
            if matches!(case, "header_first" | "transient" | "publication_first") {
                if case == "publication_first" {
                    test_support::publish(pool, net, 45).await;
                } else {
                    height.store(42, Ordering::SeqCst);
                }
                assert_eq!(delivery::dispatch(pool, &s, &http).await.unwrap(), 0);
                let awaiting:bool=sqlx::query_scalar("SELECT canonical?'pendingHeader' AND batch IS NULL AND state='pending' FROM credits.shop_activity")
                    .fetch_one(pool).await.unwrap();
                assert!(awaiting);
                if case == "transient" {
                    height.store(41, Ordering::SeqCst);
                    sqlx::query("UPDATE credits.shop_activity SET due=$1")
                        .bind(at)
                        .execute(pool)
                        .await
                        .unwrap();
                    assert_eq!(delivery::dispatch(pool, &s, &http).await.unwrap(), 1);
                    assert_eq!(delivery::dispatch(pool, &s, &http).await.unwrap(), 0);
                    server.abort();
                    db.drop().await;
                    return;
                }
            }
        } else {
            assert!(
                delivery::reserve(pool, &s, at, Some(&stale))
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
    }
    let dispatched = delivery::dispatch(pool, &s, &http).await.unwrap();
    assert_eq!(dispatched, 1);
    let before: (String, Value, uuid::Uuid) =
        sqlx::query_as("SELECT state,data,batch FROM credits.shop_activity WHERE kind='sale'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(before.0, "shadow");
    assert_eq!(before.1["block"], 41);
    assert_eq!(before.1["address"], buyer);
    assert_eq!(before.1["method"], "MANA");
    if matches!(case, "checkout" | "checkout_late") {
        assert_eq!(before.1["lines"][0]["recipient"], buyer);
        assert_eq!(before.1["lines"][0]["deliveredTo"], ADDRESS);
    }
    test_support::publish(pool, net, 45).await;
    chain::scan(pool, &s, net, &rpc, at - 20).await.unwrap();
    assert_eq!(delivery::dispatch(pool, &s, &http).await.unwrap(), 0);
    let after: (String, Value, uuid::Uuid) =
        sqlx::query_as("SELECT state,data,batch FROM credits.shop_activity WHERE kind='sale'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(before, after);
    server.abort();
    db.drop().await;
}

#[tokio::test]
async fn historical_overlap_survives_a_single_current_source_and_does_not_reopen_delivery() {
    let Some(db) = OwnDatabase::create("activity_historical_overlap").await else {
        return;
    };
    let pool = &db.pool;
    let s = config();
    let at = Utc::now().timestamp();
    ledger::start(pool, false, at - 20, 0).await.unwrap();
    test_support::publish(pool, ChainNet::Matic, 45).await;
    for (i, lane) in ["sale", "raw"].into_iter().enumerate() {
        let hash = format!("0x{i:064x}");
        let fact = json!({"block_number":42,"log_index":i,"block_time":at,"facts":{"sourceKind":lane,"trackedBoth":true}});
        let mut e = proven_order(&hash, 0, &fact);
        e.data = json!({"sourceKind":lane,"trackedBoth":true,"network":"matic","block":42,"index":i,
            "venue":"trade","hash":hash,"window":at,"method":"unknown","payment":"Payment details unavailable"});
        sqlx::query("INSERT INTO credits.shop_activity_proof(epoch,live,network,block_number,log_index,observed,due,fact) VALUES(0,false,'matic',42,$1,$2,$2,$3)")
            .bind(i32::try_from(i).unwrap()).bind(at).bind(&fact).execute(pool).await.unwrap();
        chain::consume(pool, &s, ChainNet::Matic, &fact, at, Some(&e))
            .await
            .unwrap();
        let flags: (bool, bool, String) = sqlx::query_as(
            "SELECT saw_sale,saw_raw,data->>'method' FROM credits.shop_activity WHERE identity=$1",
        )
        .bind(&e.identity)
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(flags, (true, true, "unknown".into()));
        let rows = reserve(pool, &s, at + 10 * i64::try_from(i).unwrap())
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        delivery::finish(
            pool,
            &s,
            rows[0].batch.unwrap(),
            at,
            delivery::Outcome::Shadow,
        )
        .await
        .unwrap();
        e.data["block"] = json!(43);
        admit(pool, &s, &e).await.unwrap();
        assert!(reserve(pool, &s, at + 20).await.unwrap().is_empty());
    }
    db.drop().await;
}

#[tokio::test]
async fn repeated_rejection_only_clears_the_current_occupant() {
    let Some(db) = OwnDatabase::create("activity_repeat_orphan").await else {
        return;
    };
    let pool = &db.pool;
    let at = Utc::now().timestamp();
    let s = config();
    let hash = format!("0x{:064x}", 7);
    let loc = json!({"block_number":41,"log_index":1,"block_time":at});
    let mut original = proven_order(&hash, 0, &loc);
    original.data["eventDigest"] = json!("first");
    admit(pool, &s, &original).await.unwrap();
    let mut replacement = original.clone();
    replacement.data["eventDigest"] = json!("replacement");
    admit(pool, &s, &replacement).await.unwrap();
    let version = || {
        sqlx::query_scalar::<_,String>("SELECT xmin::text FROM credits.shop_activity WHERE identity=$1 AND canonical IS NULL AND data->>'eventDigest'='first'").bind(&original.identity).fetch_one(pool)
    };
    let cleared = version().await.unwrap();
    admit(pool, &s, &replacement).await.unwrap();
    assert_eq!(version().await.unwrap(), cleared);
    let mut sibling = proven_order(&hash, 1, &loc);
    sibling.data["eventDigest"] = json!("sibling");
    admit(pool, &s, &sibling).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM credits.shop_activity WHERE canonical IS NOT NULL"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        1
    );
    admit(pool, &s, &replacement).await.unwrap();
    assert_eq!(version().await.unwrap(), cleared);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM credits.shop_activity WHERE canonical IS NOT NULL OR data->>'eventDigest'='replacement'").fetch_one(pool).await.unwrap(),0);
    db.drop().await;
}

#[tokio::test]
async fn record_a_known_reply_after_epoch_contention_without_reposting() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    for limited in [false, true] {
        let Some(db) = OwnDatabase::create("activity_finish_lock").await else {
            return;
        };
        let pool = &db.pool;
        let now = Utc::now().timestamp();
        let mut s = simulated_live(now - 10);
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        Arc::get_mut(&mut s).unwrap().test_endpoint =
            Some(format!("http://{}/", socket.local_addr().unwrap()));
        handoff(pool, &s, now).await.unwrap();
        // Force queue time to differ from reservation time, even on a fast runner.
        let mut first = event("a", now - 3);
        first.kind = "pack_credited".into();
        admit(pool, &s, &first).await.unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let posted = calls.clone();
        let p = pool.clone();
        let app=axum::Router::new().route("/", axum::routing::post(move || {
            posted.fetch_add(1,Ordering::SeqCst);
            let p=p.clone();
            async move {
                let mut held=p.begin().await.unwrap();
                sqlx::query("SELECT position FROM credits.shop_activity_progress WHERE live AND source='epoch' FOR UPDATE")
                  .fetch_one(&mut *held).await.unwrap();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(350)).await;
                    held.rollback().await.unwrap();
                });
                if limited {
                    (axum::http::StatusCode::TOO_MANY_REQUESTS,[("retry-after","60")],axum::Json(json!({"ok":false})))
                } else {
                    (axum::http::StatusCode::OK,[("retry-after","0")],axum::Json(json!({"ok":true,"ts":"123.456"})))
                }
            }
        }));
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        assert_eq!(
            delivery::dispatch(pool, &s, &Outbound::for_tests())
                .await
                .unwrap(),
            1
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let (state, ts, batch): (String, Option<String>, uuid::Uuid) = sqlx::query_as(
            "SELECT state,slack_ts,batch FROM credits.shop_activity WHERE identity='a'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if limited {
            assert_eq!(state, "pending");
            let until: i64 = sqlx::query_scalar(
                "SELECT position FROM credits.shop_activity_progress WHERE live AND source='send'",
            )
            .fetch_one(pool)
            .await
            .unwrap();
            assert!(until >= now + 60);
            first.identity = "b".into();
            admit(pool, &s, &first).await.unwrap();
            assert!(
                delivery::reserve(pool, &s, until - 1, None)
                    .await
                    .unwrap()
                    .is_empty()
            );
            let next = delivery::reserve(pool, &s, until, None).await.unwrap();
            assert_eq!(next.len(), 1);
            assert_eq!(next[0].batch, Some(batch));
        } else {
            assert_eq!(state, "sent");
            assert_eq!(ts.as_deref(), Some("123.456"));
        }
        server.abort();
        db.drop().await;
    }
}

#[tokio::test]
async fn transient_startup_error_keeps_the_committed_sender_and_alarm_claims() {
    let Some(db) = OwnDatabase::create("activity_start_retry").await else {
        return;
    };
    let pool = &db.pool;
    let credits = super::super::Credits::new(pool.clone());
    let now = Utc::now().timestamp();
    let time = chrono::DateTime::from_timestamp(now + 10, 0)
        .unwrap()
        .naive_utc();
    let s = simulated_live(now - 10);
    handoff(pool, &s, now).await.unwrap();
    let mut sender =
        alerts::Delivery::new(None, "", Outbound::for_tests()).with_activity(Some(s.clone()));
    let name = sender.job_name();
    sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload) VALUES ('daily_summary','closing','{}'),('unpaid_consumption','alarm','{}')").execute(pool).await.unwrap();
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE credits.shop_activity_progress IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), sender.prepare(&credits, now))
        .await
        .unwrap();
    assert_eq!(sender.job_name(), name);
    let pass = tokio::time::timeout(Duration::from_secs(2), sender.run_pass(&credits, time))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pass.skipped, 1);
    assert_eq!(
        sqlx::query_scalar::<_, i32>(
            "SELECT attempts FROM credits.alerts WHERE kind='daily_summary'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        0
    );
    lock.rollback().await.unwrap();
    assert_eq!(sender.run_pass(&credits, time).await.unwrap().skipped, 1);
    assert_eq!(handoff(pool, &s, now + 3600).await.unwrap(), s.activation);
    assert_eq!(sender.job_name(), name);
    db.drop().await;
}

#[tokio::test]
async fn a_locked_sale_cursor_does_not_hold_raw_or_claim_an_idle_cursor() {
    let Some(db) = OwnDatabase::create("activity_busy_lane").await else {
        return;
    };
    let pool = &db.pool;
    let s = config();
    let net = ChainNet::Matic;
    let now = Utc::now().timestamp();
    test_support::publish(pool, net, 45).await;
    chain::observe(pool, &s, net, now - 30, 40, now)
        .await
        .unwrap();
    let mut held = pool.begin().await.unwrap();
    sqlx::query(
        "SELECT position FROM credits.shop_activity_progress WHERE source='matic:sale' FOR UPDATE",
    )
    .fetch_one(&mut *held)
    .await
    .unwrap();
    let pass = || chain::observe(pool, &s, net, now - 30, 45, now);
    let heights = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT position FROM credits.shop_activity_progress
           WHERE source IN ('matic:raw','matic:sale') ORDER BY source",
        )
        .fetch_all(pool)
    };
    tokio::time::timeout(Duration::from_secs(2), pass())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(heights().await.unwrap(), [45, 40]);
    held.rollback().await.unwrap();
    pass().await.unwrap();
    assert_eq!(heights().await.unwrap(), [45, 45]);
    db.drop().await;
}

#[tokio::test]
async fn reservation_rechecks_sale_and_raw_coverage_after_the_header_reply() {
    for (lane, indexer) in [("sale", "sales"), ("raw", "trade_events")] {
        let Some(db) = OwnDatabase::create("activity_withdrawal").await else {
            return;
        };
        let pool = &db.pool;
        let now = Utc::now().timestamp();
        let mut s = simulated_live(now - 30);
        let net = ChainNet::Matic;
        let hash = format!("0x{:064x}", 41);
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        Arc::get_mut(&mut s).unwrap().endpoints[1] =
            format!("http://{}/", socket.local_addr().unwrap());
        handoff(pool, &s, now).await.unwrap();
        test_support::publish(pool, net, 45).await;
        sqlx::query("INSERT INTO credits.shop_activity_progress(live,source,position)
                     VALUES(true,'matic:sale',40),(true,'matic:raw',40),(true,'matic:collection',40)").execute(pool).await.unwrap();
        chain::observe(pool, &s, net, s.activation, 45, now)
            .await
            .unwrap();
        let revision: String = sqlx::query_scalar(
            "SELECT revision FROM credits.shop_activity_progress WHERE source=$1",
        )
        .bind(format!("matic:{lane}"))
        .fetch_one(pool)
        .await
        .unwrap();
        let mut e = proven_order(
            &hash,
            0,
            &json!({"block_number":41,"log_index":1,"block_time":now}),
        );
        e.data["blockHash"] = json!(hash);
        e.data["sourceKind"] = json!(lane);
        e.data[if lane == "raw" {
            "rawRevision"
        } else {
            "generation"
        }] = json!(revision);
        admit(pool, &s, &e).await.unwrap();
        let p = pool.clone();
        let header = json!({"number":"0x29","timestamp":format!("0x{now:x}"),"hash":hash});
        let app=axum::Router::new().route("/", axum::routing::post(move |axum::Json(q):axum::Json<Value>| {
            let p=p.clone();
            let header=header.clone();
            async move {
                sqlx::query("UPDATE shop.chain_cursor SET folded_block=NULL WHERE network='matic' AND indexer=$1").bind(indexer).execute(&p).await.unwrap();
                axum::Json(json!({"jsonrpc":"2.0","id":q["id"],"result":header}))
            }
        }));
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let picked = delivery::reserve(pool, &s, now, None).await.unwrap();
        assert_eq!(picked.len(), 1);
        assert_eq!(
            chain::current(pool, &s, &Outbound::for_tests(), &picked[0])
                .await
                .unwrap(),
            Some(true)
        );
        assert!(
            delivery::reserve(pool, &s, now, Some(&picked))
                .await
                .unwrap()
                .is_empty()
        );
        sqlx::query(
            "UPDATE shop.chain_cursor SET folded_block=45 WHERE network='matic' AND indexer=$1",
        )
        .bind(indexer)
        .execute(pool)
        .await
        .unwrap();
        for lock in [
            "SELECT position FROM credits.shop_activity_progress WHERE live AND source='send' FOR UPDATE",
            "SELECT identity FROM credits.shop_activity WHERE live AND state='pending' FOR UPDATE",
        ] {
            let mut held = pool.begin().await.unwrap();
            sqlx::query(lock).fetch_one(&mut *held).await.unwrap();
            let attempt = tokio::time::timeout(
                Duration::from_secs(2),
                delivery::reserve(pool, &s, now, Some(&picked)),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(attempt.is_empty());
            held.rollback().await.unwrap();
        }
        assert_eq!(
            delivery::reserve(pool, &s, now, Some(&picked))
                .await
                .unwrap()
                .len(),
            1
        );
        server.abort();
        db.drop().await;
    }
}

async fn handback(pool: &PgPool, expected: i64) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT set_config('shop.expected_epoch',$1,true)")
        .bind(expected.to_string())
        .execute(&mut *tx)
        .await?;
    if let Err(error) = sqlx::query(include_str!("handback.sql"))
        .execute(&mut *tx)
        .await
    {
        // The next simulated sender tries the epoch lock with NOWAIT.
        // Finish the failed operator transaction before starting that pass.
        tx.rollback().await?;
        return Err(error.into());
    }
    tx.commit().await?;
    Ok(())
}

#[tokio::test]
async fn default_webhook_survives_preinstall_but_never_assumes_ownership_on_a_fault() {
    let Some(db) = OwnDatabase::create("shop_preinstall").await else {
        return;
    };
    let pool = &db.pool;
    let credits = super::super::Credits::new(pool.clone());
    let at = Utc::now().timestamp();
    let now = chrono::DateTime::from_timestamp(at + 10, 0)
        .unwrap()
        .naive_utc();
    let (url, calls, task) = delivery_probe(false).await;
    let sender = alerts::Delivery::new(Some(url), "", Outbound::for_tests());
    sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload) SELECT k,i::text,'{}'
          FROM unnest(ARRAY['pack_credited','pack_reversed','purchase_settled','purchase_settled',
              'daily_summary','repeated_expiry','dispute_won','unpaid_consumption']) WITH ORDINALITY t(k,i)")
        .execute(pool).await.unwrap();
    let mut busy = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE credits.shop_activity_progress IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *busy)
        .await
        .unwrap();
    assert_eq!(sender.run_pass(&credits, now).await.unwrap().sent, 1);
    busy.rollback().await.unwrap();
    sqlx::query(
        "INSERT INTO credits.shop_activity_progress(live,source,position) VALUES(true,'start',$1)",
    )
    .bind(at)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        sender.run_pass(&credits, now).await.unwrap(),
        alerts::PassOutcome::default()
    );
    assert!(handoff(pool, &simulated_live(at - 5), at).await.is_err());
    sqlx::query("DELETE FROM credits.shop_activity_progress WHERE live")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE credits.shop_activity_progress RENAME TO preinstall_progress")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        sender.run_pass(&credits, now).await.unwrap(),
        alerts::PassOutcome::default()
    );
    // Simulate the prior schema using the pre-existing alert table.
    sqlx::raw_sql("DROP TABLE credits.preinstall_progress,credits.shop_activity_input,credits.shop_activity,credits.shop_activity_proof;
        DROP INDEX credits.alerts_activity_created_idx,credits.alerts_activity_sent_idx,credits.shop_activity_reversal_source_idx")
        .execute(pool).await.unwrap();
    let mut claim = pool.begin().await.unwrap();
    assert_eq!(sender.claim_epoch(&mut claim).await.unwrap(), Some(0));
    // The absence check must fence the entire outer claim, even
    // after its savepoint has been released.
    let exclusive = "SELECT pg_try_advisory_xact_lock(hashtextextended('shop-alert-activation',0))";
    assert!(
        !sqlx::query_scalar::<_, bool>(exclusive)
            .fetch_one(pool)
            .await
            .unwrap()
    );
    claim.commit().await.unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>(exclusive)
            .fetch_one(pool)
            .await
            .unwrap()
    );
    let result = sender.run_pass(&credits, now).await.unwrap();
    assert_eq!((result.sent, result.skipped), (6, 1));
    assert_eq!(*calls.lock().unwrap(), [0, 6]); // the two settlements share one POST
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT kind FROM credits.alerts WHERE status='skipped'")
            .fetch_one(pool)
            .await
            .unwrap(),
        "dispute_won"
    );
    assert_eq!(
        sender.run_pass(&credits, now).await.unwrap(),
        alerts::PassOutcome::default()
    );
    task.abort();
    db.drop().await;
}

#[tokio::test]
async fn replacement_waits_for_a_financial_decision_before_and_after_admission() {
    let Some(db) = OwnDatabase::create("shop_forward").await else {
        return;
    };
    let pool = &db.pool;
    let credits = super::super::Credits::new(pool.clone());
    let at = Utc::now().timestamp();
    let now = chrono::DateTime::from_timestamp(at + 10, 0)
        .unwrap()
        .naive_utc();
    let (url, calls, task) = delivery_probe(false).await;
    let sender = alerts::Delivery::new(Some(url), "", Outbound::for_tests());
    let old = simulated_live(at - 100);
    let next = simulated_live(at - 10);
    handoff(pool, &old, at).await.unwrap();
    sqlx::query("INSERT INTO credits.stripe_events(event_id,type,payload,processed_at)
        VALUES('refund','charge.refunded',$1,now())")
        .bind(json!({"created":at-40,"livemode":true,"data":{"object":{"payment_intent":"pi","amount_refunded":300}}}))
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload)
        VALUES('pack_reversed','refund',$1),('unpaid_consumption','separate','{}')")
        .bind(json!({"reversalKind":"refund","paymentIntent":"pi","cumulative":"300","activityKey":"refund"}))
        .execute(pool).await.unwrap();
    let writer = sender.clone().with_activity(Some(old.clone()));
    let result = writer.run_pass(&credits, now).await.unwrap();
    assert_eq!((result.skipped, result.sent), (1, 1));
    assert!(handoff(pool, &next, at).await.is_err());
    assert_eq!(handoff(pool, &old, at).await.unwrap(), at - 100);
    ledger::intake(pool, &old, at - 100, at + 1).await.unwrap();
    let batch = reserve(pool, &old, at + 2).await.unwrap()[0].batch.unwrap();
    assert!(handoff(pool, &next, at).await.is_err());
    delivery::finish(pool, &old, batch, at + 2, delivery::Outcome::Refused(300))
        .await
        .unwrap();
    assert!(handoff(pool, &next, at).await.is_err());
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT state FROM credits.shop_activity WHERE batch=$1")
            .bind(batch)
            .fetch_one(pool)
            .await
            .unwrap(),
        "pending"
    );
    handback(pool, at - 100).await.unwrap();
    assert_eq!(sender.run_pass(&credits, now).await.unwrap().sent, 1);
    handoff(pool, &simulated_live(at + 12), at + 12)
        .await
        .unwrap();
    assert_eq!(*calls.lock().unwrap(), [0, 2]);
    task.abort();
    db.drop().await;
}

#[tokio::test]
async fn uncovered_debits_go_to_the_webhook_and_cannot_reenter_a_late_card() {
    let Some(db) = OwnDatabase::create("shop_fallback").await else {
        return;
    };
    let pool = &db.pool;
    let credits = super::super::Credits::new(pool.clone());
    let at = Utc::now().timestamp();
    let epoch = at - 800;
    let spent = at - 600;
    let time = |t| chrono::DateTime::from_timestamp(t, 0).unwrap().naive_utc();
    let (url, calls, task) = delivery_probe(false).await;
    let mut live = simulated_live(epoch);
    Arc::get_mut(&mut live).unwrap().test_endpoint = Some(url.clone());
    let http = Outbound::for_tests();
    let writer =
        alerts::Delivery::new(Some(url), "", http.clone()).with_activity(Some(live.clone()));
    let hash = format!("0x{}", "fa".repeat(32));
    let salt = |n: i32| format!("0x{n:064x}");
    handoff(pool, &live, at).await.unwrap();
    for n in 1..=4 {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO credits.authorizations(id,address,usd_cents,amount_wei,status,expires_at)
            VALUES($1,$2,500,40,'consumed',now())",
        )
        .bind(salt(n))
        .bind(ADDRESS)
        .execute(&mut *tx)
        .await
        .unwrap();
        if n == 1 {
            sqlx::query(
                "INSERT INTO credits.authorization_lines(authorization_id,position,quoted_cents,
                charged_cents,sale_kind,asset_kind,asset_chain_id,asset_contract)
                VALUES($1,0,500,500,'publication_fee','collection',137,$2)",
            )
            .bind(salt(n))
            .bind(ADDRESS)
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        settled_usage(&mut tx, &hash, &salt(n), n, spent).await;
        alerts::record_purchase_settled(&mut tx, &salt(n), 137, &hash, "0", false)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let first = writer.run_pass(&credits, time(at + 5)).await.unwrap();
    assert_eq!((first.sent, first.retried), (1, 3));
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM credits.alerts WHERE attempts=0 AND status='pending'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        3
    );
    // Two venue events without payment evidence never own a financial line.
    for key in ["one", "two"] {
        let mut card = event(key, spent);
        card.data["hash"] = json!(hash);
        card.data["method"] = json!("unknown");
        card.data["payment"] = json!("Payment details unavailable");
        admit(pool, &live, &card).await.unwrap();
    }
    assert_eq!(delivery::dispatch(pool, &live, &http).await.unwrap(), 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM credits.shop_activity WHERE state='sent'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        2
    );
    let mut held = event("held", spent);
    held.data["hash"] = json!(hash);
    held.data["funding"] = json!({"salts":[salt(3),salt(4)]});
    admit(pool, &live, &held).await.unwrap();
    let batch = reserve(pool, &live, at + 10).await.unwrap()[0]
        .batch
        .unwrap();
    let deadline = spent + FRESH;
    let during = writer.run_pass(&credits, time(deadline)).await.unwrap();
    assert_eq!((during.sent, during.retried), (1, 2));
    delivery::finish(pool, &live, batch, deadline, delivery::Outcome::Refused(60))
        .await
        .unwrap();
    let retry = writer
        .run_pass(&credits, time(deadline + 31))
        .await
        .unwrap();
    assert_eq!(retry.sent, 2);
    assert_eq!(handoff(pool, &live, deadline + 60).await.unwrap(), epoch);
    let mut late = event("relocated", deadline + 40);
    late.data["hash"] = json!(hash);
    late.data["funding"] = json!({"salts":[salt(2),salt(3)]});
    admit(pool, &live, &late).await.unwrap();
    let rows = reserve(pool, &live, deadline + 62).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].data["settlementSalts"], json!([]));
    assert_eq!(rows[0].field("method"), "unknown");
    let shadow = config();
    ledger::start(pool, false, at, 0).await.unwrap();
    admit(pool, &shadow, &late).await.unwrap();
    let observed = reserve(pool, &shadow, deadline + 62).await.unwrap();
    assert_eq!(
        observed[0].data["settlementSalts"],
        json!([salt(2), salt(3)])
    );
    assert_eq!(*calls.lock().unwrap(), [1, 3]);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM credits.alerts WHERE status='sent'")
            .fetch_one(pool)
            .await
            .unwrap(),
        4
    );
    task.abort();
    db.drop().await;
}

#[tokio::test]
async fn retired_card_cannot_release_an_active_settlement_before_or_after_dispatch() {
    let Some(db) = OwnDatabase::create("active_salts").await else {
        return;
    };
    let pool = &db.pool;
    let at = Utc::now().timestamp();
    let (url, calls, task) = delivery_probe(false).await;
    let http = Outbound::for_tests();
    let hash = format!("0x{}", "cb".repeat(32));
    let salt = |n: i32| format!("0x{n:064x}");
    let retired = simulated_live(at - 100);
    handoff(pool, &retired, at).await.unwrap();
    let mut previous = event("retired", at - 90);
    previous.data["hash"] = json!(hash);
    previous.data["funding"] = json!({"salts":[salt(1)]});
    admit(pool, &retired, &previous).await.unwrap();
    let batch = reserve(pool, &retired, at - 80).await.unwrap()[0]
        .batch
        .unwrap();
    delivery::finish(
        pool,
        &retired,
        batch,
        at - 80,
        delivery::Outcome::Sent("first".into()),
    )
    .await
    .unwrap();
    handback(pool, at - 100).await.unwrap();

    let mut active = simulated_live(at - 50);
    Arc::get_mut(&mut active).unwrap().test_endpoint = Some(url.clone());
    handoff(pool, &active, at).await.unwrap();
    let mut current = event("current", at - 40);
    current.data["hash"] = json!(hash);
    current.data["funding"] = json!({"salts":[salt(2),salt(3)]});
    admit(pool, &active, &current).await.unwrap();
    let sender =
        alerts::Delivery::new(Some(url), "", http.clone()).with_activity(Some(active.clone()));
    let credits = super::super::Credits::new(pool.clone());
    let now = chrono::DateTime::from_timestamp(at + 10, 0)
        .unwrap()
        .naive_utc();
    for n in [2, 3] {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO credits.authorizations(id,address,usd_cents,amount_wei,status,expires_at)
            VALUES($1,$2,500,40,'consumed',now())",
        )
        .bind(salt(n))
        .bind(ADDRESS)
        .execute(&mut *tx)
        .await
        .unwrap();
        settled_usage(&mut tx, &hash, &salt(n), n, at - 40).await;
        alerts::record_purchase_settled(&mut tx, &salt(n), 137, &hash, "0", false)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let result = sender.run_pass(&credits, now).await.unwrap();
        if n == 2 {
            assert_eq!((result.sent, result.skipped, result.retried), (0, 0, 1));
            assert_eq!(delivery::dispatch(pool, &active, &http).await.unwrap(), 1);
        } else {
            assert_eq!((result.sent, result.skipped), (0, 1));
        }
    }
    assert_eq!(
        sender
            .run_pass(&credits, now + chrono::Duration::minutes(1))
            .await
            .unwrap()
            .skipped,
        1
    );
    assert_eq!(*calls.lock().unwrap(), [1, 0]);
    task.abort();
    db.drop().await;
}

async fn settled_usage(conn: &mut sqlx::PgConnection, hash: &str, salt: &str, index: i32, at: i64) {
    sqlx::query("INSERT INTO credits.usages(chain_id,block_number,log_index,contract,tx_hash,sender,
        credit_id,salt,credit_value,credit_expires_at,value_wei,block_time)
        VALUES(137,123,$1,$2,$3,$2,$4,$4,50,12345678,40,to_timestamp($5::bigint) AT TIME ZONE 'UTC')")
        .bind(index).bind(ADDRESS).bind(hash).bind(salt).bind(at).execute(conn).await.unwrap();
}

#[tokio::test]
async fn commit_delay_settles_unposted_refunds_against_the_original_deadline() {
    let Some(db) = OwnDatabase::create("shop_dispatch_clock").await else {
        return;
    };
    let pool = &db.pool;
    let at = Utc::now().timestamp();
    let epoch = at - FINANCIAL_WINDOW - 600;
    let mut live = simulated_live(epoch);
    let (url, calls, task) = delivery_probe(false).await;
    Arc::get_mut(&mut live).unwrap().test_endpoint = Some(url);
    let http = Outbound::for_tests();
    handoff(pool, &live, epoch).await.unwrap();
    let mut row = event("unposted", at - FINANCIAL_WINDOW + 30);
    row.kind = alerts::PACK_REVERSED.into();
    admit(pool, &live, &row).await.unwrap();
    let first = reserve(pool, &live, at - 107).await.unwrap();
    let batch = first[0].batch.unwrap();
    assert_eq!(
        delivery::deliver_reserved(pool, &live, &http, &first, at - 107)
            .await
            .unwrap(),
        0
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT state='pending' AND data->>'rejection'='dispatch_deadline'
        FROM credits.shop_activity WHERE batch=$1"
        )
        .bind(batch)
        .fetch_one(pool)
        .await
        .unwrap()
    );
    row.identity = "deadline".into();
    row.occurred = at - FINANCIAL_WINDOW + 300;
    row.due = row.occurred;
    admit(pool, &live, &row).await.unwrap();
    sqlx::query("UPDATE credits.shop_activity SET occurred=$1 WHERE identity='deadline'")
        .bind(at - FINANCIAL_WINDOW - 1)
        .execute(pool)
        .await
        .unwrap();
    let end = reserve(pool, &live, at - 4).await.unwrap();
    assert_eq!(end[0].identity, "deadline");
    assert_eq!(
        delivery::deliver_reserved(pool, &live, &http, &end, at - 4)
            .await
            .unwrap(),
        0
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT state='expired' AND data->>'terminalReason'=$1
        FROM credits.shop_activity WHERE identity='deadline'"
        )
        .bind(DEADLINE_REASON)
        .fetch_one(pool)
        .await
        .unwrap()
    );
    assert_eq!(*calls.lock().unwrap(), [0, 0]);
    // No HTTP request was made. A provider backoff would lose this refund.
    let retry = reserve(pool, &live, Utc::now().timestamp()).await.unwrap();
    assert_eq!(retry[0].batch, Some(batch));
    assert_ne!(
        first[0].field("dispatchAttempt"),
        retry[0].field("dispatchAttempt")
    );
    delivery::finish_attempt(
        pool,
        &live,
        batch,
        first[0].field("dispatchAttempt"),
        at,
        delivery::Outcome::Rejected("is_archived", 60),
    )
    .await
    .unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT state='reserved' FROM credits.shop_activity WHERE batch=$1"
        )
        .bind(batch)
        .fetch_one(pool)
        .await
        .unwrap()
    );
    assert_eq!(
        delivery::deliver_reserved(pool, &live, &http, &retry, at)
            .await
            .unwrap(),
        1
    );
    assert_eq!(*calls.lock().unwrap(), [1, 0]);
    task.abort();
    db.drop().await;
}

#[tokio::test]
async fn late_refusal_rechecks_the_exact_debit_before_and_after_a_skipped_claim() {
    for case in 0..3 {
        let Some(db) = OwnDatabase::create("shop_declined").await else {
            return;
        };
        let pool = &db.pool;
        let credits = super::super::Credits::new(pool.clone());
        let at = Utc::now().timestamp();
        let time = |t| chrono::DateTime::from_timestamp(t, 0).unwrap().naive_utc();
        let epoch = at - 100;
        let live = simulated_live(epoch);
        handoff(pool, &live, at).await.unwrap();
        let hash = format!("0x{}", "ae".repeat(32));
        let salt = |n: u32| format!("0x{n:064x}");
        let mut sale = event("covered", at - 10);
        sale.data["hash"] = json!(hash);
        admit(pool, &live, &sale).await.unwrap();
        sqlx::query("UPDATE credits.shop_activity SET canonical=$1 WHERE identity='covered'")
            .bind(json!({"funding":{"salts":[salt(1)]}}))
            .execute(pool)
            .await
            .unwrap();
        let batch = reserve(pool, &live, at).await.unwrap()[0].batch.unwrap();
        let (url, calls, task) = delivery_probe(false).await;
        let legacy = alerts::Delivery::new(Some(url), "", Outbound::for_tests());
        let writer = legacy.clone().with_activity(Some(live.clone()));
        let record = |n| {
            let hash = hash.clone();
            async move {
                let mut tx = pool.begin().await.unwrap();
                sqlx::query("INSERT INTO credits.authorizations(id,address,usd_cents,amount_wei,status,expires_at)
                VALUES($1,$2,500,40,'consumed',now())")
                .bind(salt(n)).bind(ADDRESS).execute(&mut *tx).await.unwrap();
                settled_usage(&mut tx, &hash, &salt(n), i32::try_from(n).unwrap(), at - 10).await;
                alerts::record_purchase_settled(&mut tx, &salt(n), 137, &hash, "0", false)
                    .await
                    .unwrap();
                tx.commit().await.unwrap();
            }
        };
        record(1).await;
        assert!(reserve(pool, &live, at + 120).await.unwrap().is_empty());
        if case != 0 {
            assert_eq!(
                writer
                    .run_pass(&credits, time(at + 121))
                    .await
                    .unwrap()
                    .skipped,
                1
            );
        }
        let sender = if case == 2 {
            handback(pool, epoch).await.unwrap();
            assert_eq!(
                legacy
                    .run_pass(&credits, time(at + 122))
                    .await
                    .unwrap()
                    .skipped,
                1
            );
            &legacy
        } else {
            &writer
        };
        let refusal = if case == 2 {
            delivery::Outcome::Rejected("is_archived", 60)
        } else {
            delivery::Outcome::Refused(60)
        };
        delivery::finish(pool, &live, batch, at + 125, refusal)
            .await
            .unwrap();
        assert_eq!(
            sender
                .run_pass(&credits, time(at + 1000))
                .await
                .unwrap()
                .sent,
            1
        );
        assert_eq!(
            sender.run_pass(&credits, time(at + 1100)).await.unwrap(),
            alerts::PassOutcome::default()
        );
        assert_eq!(*calls.lock().unwrap(), [0, 1]);
        task.abort();
        db.drop().await;
    }
}

#[tokio::test]
async fn abandoned_activity_keeps_salts_closed_through_handback_and_accepts_late_ack() {
    let Some(db) = OwnDatabase::create("shop_abandoned").await else {
        return;
    };
    let pool = &db.pool;
    let credits = super::super::Credits::new(pool.clone());
    let at = Utc::now().timestamp();
    let time = |t| chrono::DateTime::from_timestamp(t, 0).unwrap().naive_utc();
    let epoch = at - 100;
    let live = simulated_live(epoch);
    handoff(pool, &live, at).await.unwrap();
    let hash = format!("0x{}", "ae".repeat(32));
    let salt = |n: u32| format!("0x{n:064x}");
    let mut sale = event("covered", at - 10);
    sale.data["hash"] = json!(hash);
    admit(pool, &live, &sale).await.unwrap();
    sqlx::query("UPDATE credits.shop_activity SET canonical=$1 WHERE identity='covered'")
        .bind(json!({"funding":{"salts":[salt(1)]}}))
        .execute(pool)
        .await
        .unwrap();
    let batch = reserve(pool, &live, at).await.unwrap()[0].batch.unwrap();
    let mut unrelated = event("no-salt", at - 1);
    unrelated.kind = "collection".into();
    admit(pool, &live, &unrelated).await.unwrap();
    let other = reserve(pool, &live, at + 10).await.unwrap()[0]
        .batch
        .unwrap();
    let (url, calls, task) = delivery_probe(false).await;
    let legacy = alerts::Delivery::new(Some(url), "", Outbound::for_tests());
    let writer = legacy.clone().with_activity(Some(live.clone()));
    let record = |n| {
        let hash = hash.clone();
        async move {
            let mut tx = pool.begin().await.unwrap();
            sqlx::query("INSERT INTO credits.authorizations(id,address,usd_cents,amount_wei,status,expires_at)
                VALUES($1,$2,500,40,'consumed',now())")
                .bind(salt(n)).bind(ADDRESS).execute(&mut *tx).await.unwrap();
            settled_usage(&mut tx, &hash, &salt(n), i32::try_from(n).unwrap(), at - 10).await;
            alerts::record_purchase_settled(&mut tx, &salt(n), 137, &hash, "0", false)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
    };
    record(1).await;
    assert_eq!(
        writer
            .run_pass(&credits, time(at + 12))
            .await
            .unwrap()
            .retried,
        1
    );
    assert!(reserve(pool, &live, at + 119).await.unwrap().is_empty());
    let before: (String, i64, String, bool) = sqlx::query_as(
        "SELECT state,due,data->>'reservedAt',data->'settlementSalts' ? $2
        FROM credits.shop_activity WHERE batch=$1",
    )
    .bind(batch)
    .bind(salt(1))
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(before, ("reserved".into(), at - 10, at.to_string(), true));
    assert!(
        handback(pool, epoch)
            .await
            .unwrap_err()
            .to_string()
            .contains("reservations")
    );
    assert!(reserve(pool, &live, at + 120).await.unwrap().is_empty());
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT state='uncertain' AND data?'terminalReason' AND data->'settlementSalts' ? $2
        FROM credits.shop_activity WHERE batch=$1"
        )
        .bind(batch)
        .bind(salt(1))
        .fetch_one(pool)
        .await
        .unwrap()
    );
    assert_eq!(
        writer
            .run_pass(&credits, time(at + 121))
            .await
            .unwrap()
            .skipped,
        1
    );
    // The salt-free batch is still fenced until its own grace period passes.
    assert!(
        handback(pool, epoch)
            .await
            .unwrap_err()
            .to_string()
            .contains("reservations")
    );
    assert!(reserve(pool, &live, at + 130).await.unwrap().is_empty());
    record(2).await;
    sqlx::query(
        "INSERT INTO credits.alerts(kind,dedupe_key,payload,created_at,next_attempt_at)
        VALUES('daily_summary','report','{}',$1,$1)",
    )
    .bind(time(at - 1))
    .execute(pool)
    .await
    .unwrap();
    ledger::intake(pool, &live, epoch, at + 130).await.unwrap();
    handback(pool, epoch).await.unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT status='pending' FROM credits.alerts WHERE dedupe_key=$1"
        )
        .bind(salt(1))
        .fetch_one(pool)
        .await
        .unwrap()
    );
    let pass = legacy.run_pass(&credits, time(at + 140)).await.unwrap();
    assert_eq!((pass.sent, pass.skipped), (2, 1));
    assert_eq!(
        legacy.run_pass(&credits, time(at + 150)).await.unwrap(),
        alerts::PassOutcome::default()
    );
    let states: Vec<(String, String)> =
        sqlx::query_as("SELECT dedupe_key,status FROM credits.alerts ORDER BY dedupe_key")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(
        states,
        [
            (salt(1), "skipped".into()),
            (salt(2), "sent".into()),
            ("report".into(), "sent".into())
        ]
    );
    assert_eq!(*calls.lock().unwrap(), [0, 2]);
    for key in [batch, other] {
        delivery::finish(
            pool,
            &live,
            key,
            at + 155,
            delivery::Outcome::Sent("later".into()),
        )
        .await
        .unwrap();
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT state='sent' AND slack_ts='later' AND NOT data?'terminalReason'
            FROM credits.shop_activity WHERE batch=$1"
            )
            .bind(key)
            .fetch_one(pool)
            .await
            .unwrap()
        );
    }
    task.abort();
    db.drop().await;
}

#[tokio::test]
async fn locked_overdue_financial_rows_do_not_take_a_refunds_last_pass() {
    let Some(db) = OwnDatabase::create("shop_expiry_locks").await else {
        return;
    };
    let pool = &db.pool;
    let at = Utc::now().timestamp();
    let deadline = at - FINANCIAL_WINDOW;
    let (url, calls, task) = delivery_probe(false).await;
    let http = Outbound::for_tests();
    let mut live = simulated_live(deadline - 100);
    Arc::get_mut(&mut live).unwrap().test_endpoint = Some(url);
    handoff(pool, &live, deadline - 100).await.unwrap();
    let mut pack = event("in-flight", deadline + 120);
    pack.kind = alerts::PACK_CREDITED.into();
    admit(pool, &live, &pack).await.unwrap();
    let held = reserve(pool, &live, at - 20).await.unwrap();
    let batch = held[0].batch.unwrap();
    pack.identity = "waiting".into();
    admit(pool, &live, &pack).await.unwrap();
    // Age both packs to their deadline while preserving the original attempt.
    sqlx::query("UPDATE credits.shop_activity SET occurred=$1,due=$1 WHERE kind='pack_credited'")
        .bind(deadline)
        .execute(pool)
        .await
        .unwrap();
    let mut refund = event("refund", deadline + 30);
    refund.kind = alerts::PACK_REVERSED.into();
    admit(pool, &live, &refund).await.unwrap();
    let mut lock = pool.begin().await.unwrap();
    let locked = sqlx::query(
        "SELECT identity FROM credits.shop_activity WHERE kind='pack_credited' FOR UPDATE",
    )
    .fetch_all(&mut *lock)
    .await
    .unwrap();
    assert_eq!(locked.len(), 2);
    let send = || {
        tokio::time::timeout(
            Duration::from_secs(3),
            delivery::dispatch(pool, &live, &http),
        )
    };
    assert_eq!(send().await.unwrap().unwrap(), 1);
    assert_eq!(send().await.unwrap().unwrap(), 0);
    assert_eq!(*calls.lock().unwrap(), [1, 0]);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT state='sent' FROM credits.shop_activity WHERE identity='refund'"
        )
        .fetch_one(pool)
        .await
        .unwrap()
    );
    let states = || {
        sqlx::query_as::<_,(String,String,Option<String>)>(
        "SELECT identity,state,data->>'terminalReason' FROM credits.shop_activity WHERE kind='pack_credited' ORDER BY identity")
        .fetch_all(pool)
    };
    assert_eq!(
        states().await.unwrap(),
        [
            ("in-flight".into(), "reserved".into(), None),
            ("waiting".into(), "pending".into(), None)
        ]
    );
    lock.rollback().await.unwrap();
    assert_eq!(send().await.unwrap().unwrap(), 0);
    assert_eq!(
        states().await.unwrap(),
        [
            (
                "in-flight".into(),
                "uncertain".into(),
                Some(DEADLINE_REASON.into())
            ),
            (
                "waiting".into(),
                "expired".into(),
                Some(DEADLINE_REASON.into())
            )
        ]
    );
    assert!(reserve(pool, &live, at + 120).await.unwrap().is_empty());
    assert_eq!(*calls.lock().unwrap(), [1, 0]);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT batch=$1 AND data->>'dispatchAttempt'=$2
        FROM credits.shop_activity WHERE identity='in-flight'"
        )
        .bind(batch)
        .bind(held[0].field("dispatchAttempt"))
        .fetch_one(pool)
        .await
        .unwrap()
    );
    task.abort();
    db.drop().await;
}

#[tokio::test]
async fn periodic_pass_dispatches_refunds_and_expires_notices_through_sale_lookup_faults() {
    let Some(db) = OwnDatabase::create("shop_resolve").await else {
        return;
    };
    let pool = &db.pool;
    let at = Utc::now().timestamp();
    let epoch = at - 80;
    let (url, calls, task) = delivery_probe(false).await;
    let mut live = simulated_live(epoch);
    Arc::get_mut(&mut live).unwrap().test_endpoint = Some(url);
    let http = Outbound::for_tests();
    handoff(pool, &live, at).await.unwrap();
    let mut sale = event("stalled", at - 50);
    sale.data["funding"] = json!({"salts":[]});
    admit(pool, &live, &sale).await.unwrap();
    sqlx::query("UPDATE credits.shop_activity SET canonical=$1 WHERE identity='stalled'")
        .bind(json!({"funding":{"salts":[]}}))
        .execute(pool)
        .await
        .unwrap();
    let mut refund = event("refund", at - 30);
    refund.kind = alerts::PACK_REVERSED.into();
    admit(pool, &live, &refund).await.unwrap();
    refund.identity = "overdue".into();
    admit(pool, &live, &refund).await.unwrap();
    sqlx::query("UPDATE credits.shop_activity SET occurred=$1 WHERE identity='overdue'")
        .bind(at - FINANCIAL_WINDOW)
        .execute(pool)
        .await
        .unwrap();
    let tick = || tokio::time::timeout(Duration::from_secs(5), run_pass(pool, &live, &http));
    for (n, state) in ["reserved", "pending"].iter().enumerate() {
        let mut busy = event(&format!("busy-{state}"), at - 20);
        busy.data["hash"] = json!(state);
        admit(pool, &live, &busy).await.unwrap();
        sqlx::query(
            "UPDATE credits.shop_activity SET state=$1,due=$2,occurred=$2,
            batch=CASE WHEN $1='reserved' THEN $4 END WHERE identity=$3",
        )
        .bind(state)
        .bind(at - FRESH - 1)
        .bind(&busy.identity)
        .bind(uuid::Uuid::new_v4())
        .execute(pool)
        .await
        .unwrap();
        if n > 0 {
            refund.identity = "second-refund".into();
            admit(pool, &live, &refund).await.unwrap();
            sqlx::query(
                "UPDATE credits.shop_activity_progress SET position=0 WHERE live AND source='send'",
            )
            .execute(pool)
            .await
            .unwrap();
        }
        let mut held = pool.begin().await.unwrap();
        sqlx::query("SELECT identity FROM credits.shop_activity WHERE identity=$1 FOR UPDATE")
            .bind(&busy.identity)
            .execute(&mut *held)
            .await
            .unwrap();
        assert!(chain::resolve(pool, &live).await.is_err());
        assert_eq!(tick().await.unwrap().unwrap(), 1);
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT state='expired' AND data->>'terminalReason'=$1
            FROM credits.shop_activity WHERE identity='overdue'"
            )
            .bind(DEADLINE_REASON)
            .fetch_one(pool)
            .await
            .unwrap()
        );
        held.rollback().await.unwrap();
    }
    assert_eq!(tick().await.unwrap().unwrap(), 0);
    assert_eq!(*calls.lock().unwrap(), [2, 0]);
    sqlx::query("UPDATE credits.shop_activity SET canonical=$1 WHERE identity='stalled'")
        .bind(json!({"funding":{"salts":[],"buyer":ADDRESS,"coverage":"40"}}))
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE credits.shop_activity_progress SET position=0 WHERE live AND source='send'",
    )
    .execute(pool)
    .await
    .unwrap();
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE credits.authorization_lines IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    assert_eq!(tick().await.unwrap().unwrap(), 0);
    assert!(sqlx::query_scalar::<_,bool>("SELECT state='pending' AND batch IS NULL FROM credits.shop_activity WHERE identity='stalled'")
        .fetch_one(pool).await.unwrap());
    lock.rollback().await.unwrap();
    assert_eq!(tick().await.unwrap().unwrap(), 1);
    assert_eq!(*calls.lock().unwrap(), [3, 0]);
    task.abort();
    db.drop().await;
}

#[tokio::test]
async fn archived_refund_destination_recovers_or_reaches_the_original_deadline() {
    let Some(db) = OwnDatabase::create("shop_archived").await else {
        return;
    };
    let pool = &db.pool;
    let at = Utc::now().timestamp();
    let epoch = at - 4000;
    let mut live = simulated_live(epoch);
    let calls = Arc::new(std::sync::Mutex::new(0));
    let seen = calls.clone();
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move || async move {
            let mut count = seen.lock().unwrap();
            *count += 1;
            axum::Json(match *count {
                2 => json!({"ok":true,"ts":"123.45"}),
                4 => json!({"ok":false,"error":"internal_error"}),
                5 => json!({"ok":false,"error":"other"}),
                _ => json!({"ok":false,"error":"is_archived"}),
            })
        }),
    );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    Arc::get_mut(&mut live).unwrap().test_endpoint =
        Some(format!("http://{}/", socket.local_addr().unwrap()));
    let task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    handoff(pool, &live, epoch).await.unwrap();
    let http = Outbound::for_tests();
    let send = || async {
        sqlx::query(
            "UPDATE credits.shop_activity_progress SET position=0 WHERE live AND source='send'",
        )
        .execute(pool)
        .await
        .unwrap();
        delivery::dispatch(pool, &live, &http).await.unwrap()
    };
    for key in ["retry", "expiry", "internal", "unknown"] {
        let mut refund = event(key, at - 3600);
        refund.kind = alerts::PACK_REVERSED.into();
        admit(pool, &live, &refund).await.unwrap();
        assert_eq!(send().await, 1);
        let (batch, state, due): (uuid::Uuid, String, i64) =
            sqlx::query_as("SELECT batch,state,due FROM credits.shop_activity WHERE identity=$1")
                .bind(key)
                .fetch_one(pool)
                .await
                .unwrap();
        if matches!(key, "internal" | "unknown") {
            assert_eq!(state, "uncertain");
            assert_eq!(send().await, 0);
            continue;
        }
        assert_eq!(state, "pending");
        assert!(due >= at + 60);
        if key == "retry" {
            sqlx::query("UPDATE credits.shop_activity SET due=$1 WHERE batch=$2")
                .bind(at)
                .bind(batch)
                .execute(pool)
                .await
                .unwrap();
            assert_eq!(send().await, 1);
            assert!(
                sqlx::query_scalar::<_, bool>(
                    "SELECT state='sent' FROM credits.shop_activity WHERE batch=$1"
                )
                .bind(batch)
                .fetch_one(pool)
                .await
                .unwrap()
            );
        } else {
            assert!(
                reserve(pool, &live, refund.occurred + FINANCIAL_WINDOW)
                    .await
                    .unwrap()
                    .is_empty()
            );
            assert!(sqlx::query_scalar::<_,bool>("SELECT state='expired' AND data->>'terminalReason'=$2 AND data->>'rejection'='is_archived'
                FROM credits.shop_activity WHERE batch=$1").bind(batch).bind(DEADLINE_REASON).fetch_one(pool).await.unwrap());
        }
    }
    assert_eq!(*calls.lock().unwrap(), 5);
    task.abort();
    db.drop().await;
}

#[tokio::test]
async fn late_settlements_follow_frozen_salts_through_handback_and_reactivation() {
    let Some(db) = OwnDatabase::create("shop_salts").await else {
        return;
    };
    let pool = &db.pool;
    let credits = super::super::Credits::new(pool.clone());
    let at = Utc::now().timestamp();
    let epoch = at - 100;
    let live = simulated_live(epoch);
    handoff(pool, &live, at).await.unwrap();
    let hash = format!("0x{}", "ae".repeat(32));
    let unknown = format!("0x{}", "be".repeat(32));
    let salt = |n: u32| format!("0x{n:064x}");
    let mut resolved = event("known", at - 10);
    resolved.data["hash"] = json!(hash);
    admit(pool, &live, &resolved).await.unwrap();
    // The resolver already replaced raw funding with the display amount.
    sqlx::query("UPDATE credits.shop_activity SET canonical=$1 WHERE identity='known'")
        .bind(json!({"funding":{"salts":[salt(1),salt(3)]}}))
        .execute(pool)
        .await
        .unwrap();
    let batch = reserve(pool, &live, at).await.unwrap()[0].batch.unwrap();
    delivery::finish(
        pool,
        &live,
        batch,
        at,
        delivery::Outcome::Sent("123".into()),
    )
    .await
    .unwrap();
    sqlx::query("UPDATE credits.shop_activity SET canonical=NULL WHERE identity='known'")
        .execute(pool)
        .await
        .unwrap();
    let mut old = event("unknown", at - 10);
    old.data["hash"] = json!(unknown);
    admit(pool, &live, &old).await.unwrap();
    let batch = reserve(pool, &live, at + 3).await.unwrap()[0]
        .batch
        .unwrap();
    delivery::finish(pool, &live, batch, at + 3, delivery::Outcome::Uncertain)
        .await
        .unwrap();
    // Historical cards lack the explicit covered-salts array.
    sqlx::query(
        "UPDATE credits.shop_activity SET data=data-'settlementSalts' WHERE identity='unknown'",
    )
    .execute(pool)
    .await
    .unwrap();
    handback(pool, epoch).await.unwrap();
    let (url, calls, task) = delivery_probe(false).await;
    let mut sender = alerts::Delivery::new(Some(url), "", Outbound::for_tests());
    let now = chrono::DateTime::from_timestamp(at + 15, 0)
        .unwrap()
        .naive_utc();
    for n in 1..=5 {
        if n == 3 {
            let newer = simulated_live(at + 10);
            handoff(pool, &newer, at + 10).await.unwrap();
            sender = sender.with_activity(Some(newer));
        }
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO credits.authorizations(id,address,usd_cents,amount_wei,status,expires_at)
            VALUES($1,$2,500,40,'consumed',now())",
        )
        .bind(salt(n))
        .bind(ADDRESS)
        .execute(&mut *tx)
        .await
        .unwrap();
        if n == 4 {
            settled_usage(&mut tx, &hash, &salt(n), 4, at - 10).await;
        }
        alerts::record_purchase_settled(
            &mut tx,
            &salt(n),
            137,
            if n == 5 { &unknown } else { &hash },
            "0",
            false,
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let outcome = sender.run_pass(&credits, now).await.unwrap();
        assert_eq!(
            (outcome.sent, outcome.skipped, outcome.retried),
            match n {
                1 | 3 => (0, 1, 0),
                2 | 4 => (1, 0, 0),
                _ => (0, 0, 1),
            }
        );
    }
    assert_eq!(
        sender
            .run_pass(&credits, now + alerts::MAX_AGE)
            .await
            .unwrap()
            .failed,
        1
    );
    assert_eq!(*calls.lock().unwrap(), [0, 2]);
    task.abort();
    db.drop().await;
}

#[tokio::test]
async fn financial_handback_requires_the_right_epoch_and_drained_reservations() {
    for shadow in [false, true] {
        let Some(db) = OwnDatabase::create("shop_return").await else {
            return;
        };
        let pool = &db.pool;
        let credits = super::super::Credits::new(pool.clone());
        let at = Utc::now().timestamp();
        let now = chrono::DateTime::from_timestamp(at + 15, 0)
            .unwrap()
            .naive_utc();
        let epoch = at - 100;
        let (url, calls, task) = delivery_probe(false).await;
        let http = Outbound::for_tests();
        let mut live = simulated_live(epoch);
        Arc::get_mut(&mut live).unwrap().test_endpoint = Some(url.clone());
        let legacy = alerts::Delivery::new(Some(url.clone()), "", http.clone());
        let writer = legacy.clone().with_activity(Some(live.clone()));
        handoff(pool, &live, at).await.unwrap();
        sqlx::query(
            "INSERT INTO credits.stripe_events(event_id,type,payload,processed_at)
            VALUES('grant','payment_intent.succeeded',$1,now())",
        )
        .bind(json!({"created":at-5,"livemode":true}))
        .execute(pool)
        .await
        .unwrap();
        // A default created_at can cross into the second after the
        // simulated intake pass, leaving all three grants in the future.
        sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload,created_at,next_attempt_at)
            SELECT 'pack_credited',k,jsonb_build_object('stripeEvent','grant','activityKey',k,'credits','50'),$1,$1
            FROM unnest(ARRAY['a','b','c']) k")
            .bind(chrono::DateTime::from_timestamp(at-1,0).unwrap().naive_utc()).execute(pool).await.unwrap();
        ledger::intake(pool, &live, epoch, at).await.unwrap();
        assert_eq!(writer.run_pass(&credits, now).await.unwrap().skipped, 3);
        assert_eq!(delivery::dispatch(pool, &live, &http).await.unwrap(), 1);
        let batch = reserve(pool, &live, Utc::now().timestamp() + 4)
            .await
            .unwrap()[0]
            .batch
            .unwrap();
        assert!(
            handback(pool, epoch)
                .await
                .unwrap_err()
                .to_string()
                .contains("reservations")
        );
        delivery::finish(pool, &live, batch, at + 4, delivery::Outcome::Uncertain)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO credits.alerts(kind,dedupe_key,payload) VALUES
            ('daily_summary','before','{}'),('unpaid_consumption','separate','{}')",
        )
        .execute(pool)
        .await
        .unwrap();
        assert_eq!(legacy.run_pass(&credits, now).await.unwrap().sent, 1);
        assert!(handback(pool, epoch - 1).await.is_err());
        // A single card does not identify which of several settlements
        // in one receipt has already reached Slack.
        for key in ["one", "two"] {
            let mut sibling = event(key, at);
            sibling.data["hash"] = json!("partial");
            admit(pool, &live, &sibling).await.unwrap();
        }
        sqlx::query("UPDATE credits.shop_activity SET state='sent' WHERE live AND identity='one'")
            .execute(pool)
            .await
            .unwrap();
        assert!(
            handback(pool, epoch)
                .await
                .unwrap_err()
                .to_string()
                .contains("partially posted")
        );
        sqlx::query(
            "UPDATE credits.shop_activity SET state='uncertain' WHERE live AND identity='two'",
        )
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO credits.shop_activity_proof
            (epoch,live,network,block_number,log_index,observed,due,fact)
            VALUES($1,true,'matic',42,3,$2,$2,jsonb_build_object('tx_hash','partial'))",
        )
        .bind(epoch)
        .bind(at)
        .execute(pool)
        .await
        .unwrap();
        assert!(
            handback(pool, epoch)
                .await
                .unwrap_err()
                .to_string()
                .contains("partially posted")
        );
        sqlx::query("DELETE FROM credits.shop_activity_proof WHERE live AND epoch=$1")
            .bind(epoch)
            .execute(pool)
            .await
            .unwrap();
        handback(pool, epoch).await.unwrap();
        handback(pool, epoch).await.unwrap();
        assert!(handoff(pool, &live, at + 5).await.is_err());
        assert!(delivery::dispatch(pool, &live, &http).await.is_err());
        sqlx::query(
            "INSERT INTO credits.alerts(kind,dedupe_key,payload)
            SELECT kind,'copy-'||dedupe_key,payload FROM credits.alerts WHERE kind='pack_credited'",
        )
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO credits.alerts(kind,dedupe_key,payload)
            VALUES('pack_reversed','after',jsonb_build_object('reversalKind','refund','activityKey','after')),
            ('pack_reversed','after-copy',jsonb_build_object('reversalKind','refund','activityKey','after'))",
        )
        .execute(pool)
        .await
        .unwrap();
        let mut previous = legacy.clone().with_activity(Some(live.clone()));
        previous.prepare(&credits, at + 6).await;
        assert_eq!(previous.job_name(), alerts::JOB_NAME);
        let mut quiet = config();
        Arc::get_mut(&mut quiet).unwrap().test_endpoint = Some(url.clone());
        let returned = legacy.with_activity(shadow.then(|| quiet.clone()));
        if shadow {
            ledger::start(pool, false, at - 20, 0).await.unwrap();
            ledger::intake(pool, &quiet, at - 20, at).await.unwrap();
            assert_eq!(delivery::dispatch(pool, &quiet, &http).await.unwrap(), 1);
        }
        let result = returned.run_pass(&credits, now).await.unwrap();
        assert_eq!((result.sent, result.skipped), (3, 4));
        sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload,status)
            SELECT 'pack_reversed',k,jsonb_build_object('reversalKind','refund','activityKey','old'),s
            FROM (VALUES ('old','sent'),('old-copy','pending')) AS previous(k,s)")
            .execute(pool).await.unwrap();
        assert_eq!(returned.run_pass(&credits, now).await.unwrap().skipped, 1);
        assert_eq!(
            returned.run_pass(&credits, now).await.unwrap(),
            alerts::PassOutcome::default()
        );
        let states: Vec<(String, String)> = sqlx::query_as(
            "SELECT dedupe_key,status FROM credits.alerts
            WHERE dedupe_key IN ('a','b','c') ORDER BY dedupe_key",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        assert_eq!(
            states,
            [
                ("a".into(), "skipped".into()),
                ("b".into(), "skipped".into()),
                ("c".into(), "sent".into())
            ]
        );
        assert_eq!(*calls.lock().unwrap(), [1, 4]);
        handoff(pool, &simulated_live(at + 20), at + 20)
            .await
            .unwrap();
        assert!(handback(pool, epoch).await.is_err());
        task.abort();
        db.drop().await;
    }
}

#[tokio::test]
async fn busy_ownership_leaves_migrated_attempts_intact_and_drains_unrelated_alarms() {
    let Some(db) = OwnDatabase::create("shop_busy_owner").await else {
        return;
    };
    let pool = &db.pool;
    let credits = super::super::Credits::new(pool.clone());
    let at = Utc::now().timestamp();
    let epoch = at - 90000;
    let time = |t| chrono::DateTime::from_timestamp(t, 0).unwrap().naive_utc();
    let live = simulated_live(epoch);
    handoff(pool, &live, epoch).await.unwrap();
    let (url, calls, task) = delivery_probe(false).await;
    let sender =
        alerts::Delivery::new(Some(url), "", Outbound::for_tests()).with_activity(Some(live));
    let salt = format!("0x{:064x}", 1);
    let hash = format!("0x{}", "fa".repeat(32));
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO credits.authorizations(id,address,usd_cents,amount_wei,status,expires_at)
        VALUES($1,$2,500,40,'consumed',now())",
    )
    .bind(&salt)
    .bind(ADDRESS)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO credits.authorization_lines(authorization_id,position,quoted_cents,
        charged_cents,sale_kind,asset_kind,asset_chain_id,asset_contract)
        VALUES($1,0,500,500,'publication_fee','collection',137,$2)",
    )
    .bind(&salt)
    .bind(ADDRESS)
    .execute(&mut *tx)
    .await
    .unwrap();
    settled_usage(&mut tx, &hash, &salt, 1, epoch + 1).await;
    alerts::record_purchase_settled(&mut tx, &salt, 137, &hash, "0", false)
        .await
        .unwrap();
    sqlx::query("UPDATE credits.alerts SET created_at=$1,next_attempt_at=$1 WHERE dedupe_key=$2")
        .bind(time(epoch + 1))
        .bind(&salt)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    for (i,statement) in [
        "LOCK TABLE credits.shop_activity_input IN ACCESS EXCLUSIVE MODE",
        "SELECT position FROM credits.shop_activity_progress WHERE live AND source='send' FOR UPDATE",
    ].into_iter().enumerate() {
        sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload,next_attempt_at)
            VALUES('unrelated',$1,'{}',$2)").bind(i.to_string()).bind(time(at)).execute(pool).await.unwrap();
        let mut lock=pool.begin().await.unwrap();
        sqlx::query(statement).execute(&mut *lock).await.unwrap();
        let pass=tokio::time::timeout(Duration::from_secs(2),sender.run_pass(&credits,time(at+2)))
            .await.unwrap().unwrap();
        assert_eq!((pass.sent,pass.failed),(1,0));
        assert_eq!(*calls.lock().unwrap(),[0,i+1]);
        let untouched:bool=sqlx::query_scalar("SELECT attempts=0 AND status='pending' AND next_attempt_at=$2
            FROM credits.alerts WHERE dedupe_key=$1")
            .bind(&salt).bind(time(epoch+1)).fetch_one(pool).await.unwrap();
        assert!(untouched);
        lock.rollback().await.unwrap();
    }
    assert_eq!(
        sender.run_pass(&credits, time(at + 3)).await.unwrap().sent,
        1
    );
    assert_eq!(
        sender.run_pass(&credits, time(at + 4)).await.unwrap().sent,
        0
    );
    assert_eq!(*calls.lock().unwrap(), [0, 3]);
    task.abort();
    db.drop().await;
}

#[tokio::test]
async fn refused_connection_retries_the_same_financial_notice_once_the_endpoint_listens() {
    for returned in [false, true] {
        let Some(db) = OwnDatabase::create("shop_connect").await else {
            return;
        };
        let pool = &db.pool;
        let credits = super::super::Credits::new(pool.clone());
        let at = Utc::now().timestamp();
        let time = |t| chrono::DateTime::from_timestamp(t, 0).unwrap().naive_utc();
        let epoch = at - 100;
        // A bound, non-listening socket can time out on macOS. Close
        // the listener completely to exercise a refused connection.
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        drop(socket);
        let url = format!("http://{address}/");
        let mut live = simulated_live(epoch);
        Arc::get_mut(&mut live).unwrap().test_endpoint = Some(url.clone());
        handoff(pool, &live, at).await.unwrap();
        sqlx::query(
            "INSERT INTO credits.alerts(kind,dedupe_key,payload,created_at,next_attempt_at)
            VALUES('daily_summary','2024-01-01','{}',$1,$1)",
        )
        .bind(time(at - 1))
        .execute(pool)
        .await
        .unwrap();
        ledger::intake(pool, &live, epoch, at).await.unwrap();
        let http = Outbound::for_tests();
        let webhook = alerts::Delivery::new(Some(url), "", http.clone());
        let mut batch = None;
        if returned {
            handback(pool, epoch).await.unwrap();
            let pass = webhook.run_pass(&credits, time(at + 1)).await.unwrap();
            assert_eq!((pass.failed, pass.retried), (0, 1));
            assert_eq!(
                webhook.run_pass(&credits, time(at + 2)).await.unwrap().sent,
                0
            );
        } else {
            assert_eq!(delivery::dispatch(pool, &live, &http).await.unwrap(), 1);
            let retry:(uuid::Uuid,i64)=sqlx::query_as("SELECT batch,due FROM credits.shop_activity
                WHERE kind='daily_financial' AND state='pending' AND data->>'rejection'='connection_failed'")
                .fetch_one(pool).await.unwrap();
            assert!(retry.1 >= at + 60);
            batch = Some(retry.0);
            sqlx::query("UPDATE credits.shop_activity SET due=$1 WHERE batch=$2")
                .bind(at)
                .bind(retry.0)
                .execute(pool)
                .await
                .unwrap();
            sqlx::query(
                "UPDATE credits.shop_activity_progress SET position=0 WHERE live AND source='send'",
            )
            .execute(pool)
            .await
            .unwrap();
        }
        let (_, calls, server) =
            listening_probe(tokio::net::TcpListener::bind(address).await.unwrap(), false);
        if returned {
            assert_eq!(
                webhook
                    .run_pass(&credits, time(at + 3600))
                    .await
                    .unwrap()
                    .sent,
                1
            );
            assert_eq!(
                webhook
                    .run_pass(&credits, time(at + 7200))
                    .await
                    .unwrap()
                    .sent,
                0
            );
            assert_eq!(*calls.lock().unwrap(), [0, 1]);
        } else {
            assert_eq!(delivery::dispatch(pool, &live, &http).await.unwrap(), 1);
            assert!(
                sqlx::query_scalar::<_, bool>(
                    "SELECT state='sent' FROM credits.shop_activity WHERE batch=$1"
                )
                .bind(batch)
                .fetch_one(pool)
                .await
                .unwrap()
            );
            assert_eq!(*calls.lock().unwrap(), [1, 0]);
        }
        server.abort();
        db.drop().await;
    }
}

type Probe = (
    String,
    Arc<std::sync::Mutex<[usize; 2]>>,
    tokio::task::JoinHandle<()>,
);

async fn delivery_probe(refuse: bool) -> Probe {
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    listening_probe(socket, refuse)
}

fn listening_probe(socket: tokio::net::TcpListener, refuse: bool) -> Probe {
    let calls = Arc::new(std::sync::Mutex::new([0, 0]));
    let log = calls.clone();
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move |axum::Json(payload): axum::Json<Value>| {
            let bot = payload.get("channel").is_some();
            log.lock().unwrap()[usize::from(!bot)] += 1;
            async move {
                use axum::response::IntoResponse;
                if bot && refuse {
                    (
                        axum::http::StatusCode::TOO_MANY_REQUESTS,
                        [("retry-after", "86400")],
                    )
                        .into_response()
                } else {
                    axum::Json(json!({"ok":true,"ts":"123.456"})).into_response()
                }
            }
        }),
    );
    let url = format!("http://{}/", socket.local_addr().unwrap());
    (
        url,
        calls,
        tokio::spawn(async move { axum::serve(socket, app).await.unwrap() }),
    )
}

#[tokio::test]
async fn definitive_refusal_retries_one_batch_and_a_lost_reply_never_returns_to_the_webhook() {
    let Some(db) = OwnDatabase::create("private_retry").await else {
        return;
    };
    let pool = &db.pool;
    let credits = super::super::Credits::new(pool.clone());
    let at = Utc::now().timestamp();
    let epoch = at - 4000;
    let mut live = simulated_live(epoch);
    let posts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = posts.clone();
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let mut entries = log.lock().unwrap();
            entries.push(body);
            let n = entries.len();
            async move {
                use axum::response::IntoResponse;
                match n {
                    1 => axum::Json(json!({"ok":false,"error":"not_in_channel"})).into_response(),
                    2 => axum::Json(json!({"ok":true,"ts":"234"})).into_response(),
                    _ => "".into_response(),
                }
            }
        }),
    );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", socket.local_addr().unwrap());
    Arc::get_mut(&mut live).unwrap().test_endpoint = Some(url.clone());
    let task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    handoff(pool, &live, epoch).await.unwrap();
    let http = Outbound::for_tests();
    let writer = alerts::Delivery::new(Some(url.clone()), "", http.clone())
        .with_activity(Some(live.clone()));
    let time = |t| chrono::DateTime::from_timestamp(t, 0).unwrap().naive_utc();
    let issue = |key: &str| {
        let key = key.to_owned();
        async move {
            sqlx::query(
                "INSERT INTO credits.stripe_events(event_id,type,payload,processed_at)
                VALUES($1,'payment_intent.succeeded',$2,now())",
            )
            .bind(&key)
            .bind(json!({"created":at-3600,"livemode":true}))
            .execute(pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO credits.alerts(kind,dedupe_key,payload,created_at,next_attempt_at)
                VALUES('pack_credited',$1,$2,$3,$3)",
            )
            .bind(&key)
            .bind(json!({"stripeEvent":key,"activityKey":key,"credits":"50"}))
            .bind(time(at - 1))
            .execute(pool)
            .await
            .unwrap();
        }
    };
    issue("retry").await;
    ledger::intake(pool, &live, epoch, at).await.unwrap();
    assert_eq!(
        writer
            .run_pass(&credits, time(at + 2))
            .await
            .unwrap()
            .skipped,
        1
    );
    assert_eq!(delivery::dispatch(pool, &live, &http).await.unwrap(), 1);
    let (batch, due): (uuid::Uuid, i64) = sqlx::query_as(
        "SELECT batch,due FROM credits.shop_activity WHERE live
        AND state='pending' AND data->>'rejection'='not_in_channel'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(due >= at + 60);
    assert!(reserve(pool, &live, due - 1).await.unwrap().is_empty());
    // Move the test clock past the refusal without sleeping.
    sqlx::query("UPDATE credits.shop_activity SET due=$1 WHERE batch=$2")
        .bind(at)
        .bind(batch)
        .execute(pool)
        .await
        .unwrap();
    let release = || {
        sqlx::query(
            "UPDATE credits.shop_activity_progress SET position=0 WHERE live AND source='send'",
        )
        .execute(pool)
    };
    release().await.unwrap();
    assert_eq!(delivery::dispatch(pool, &live, &http).await.unwrap(), 1);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT state FROM credits.shop_activity WHERE batch=$1")
            .bind(batch)
            .fetch_one(pool)
            .await
            .unwrap(),
        "sent"
    );
    issue("lost").await;
    ledger::intake(pool, &live, epoch, at).await.unwrap();
    assert_eq!(
        writer
            .run_pass(&credits, time(at + 4))
            .await
            .unwrap()
            .skipped,
        1
    );
    release().await.unwrap();
    assert_eq!(delivery::dispatch(pool, &live, &http).await.unwrap(), 1);
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT state FROM credits.shop_activity WHERE identity='pack_credited:lost'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        "uncertain"
    );
    handback(pool, epoch).await.unwrap();
    let legacy = alerts::Delivery::new(Some(url), "", http);
    assert_eq!(
        legacy.run_pass(&credits, time(at + 5)).await.unwrap(),
        alerts::PassOutcome::default()
    );
    let sent = posts.lock().unwrap().clone();
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[0], sent[1]);
    assert!(
        sent[1]["text"]
            .as_str()
            .unwrap()
            .contains(&format!("Delayed · {} UTC", time(at - 3600)))
    );
    task.abort();
    db.drop().await;
}

#[tokio::test]
async fn a_crash_after_financial_admission_cannot_strand_ownership_or_repost_a_report() {
    for resume in [false, true] {
        let Some(db) = OwnDatabase::create("shop_resume").await else {
            return;
        };
        let pool = &db.pool;
        let credits = super::super::Credits::new(pool.clone());
        let at = Utc::now().timestamp();
        let epoch = at - 2 * FINANCIAL_WINDOW;
        let live = simulated_live(epoch);
        handoff(pool, &live, epoch).await.unwrap();
        sqlx::query(
            "INSERT INTO credits.stripe_events(event_id,type,payload,processed_at)
            VALUES('restored','charge.dispute.closed',$1,now())",
        )
        .bind(json!({"created":epoch+1,"livemode":true}))
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO credits.alerts(kind,dedupe_key,payload,created_at,next_attempt_at)
            VALUES('daily_summary','old','{}',$1,$1),('dispute_won','win',$2,$1,$1)",
        )
        .bind(
            chrono::DateTime::from_timestamp(epoch + 1, 0)
                .unwrap()
                .naive_utc(),
        )
        .bind(json!({"stripeEvent":"restored"}))
        .execute(pool)
        .await
        .unwrap();
        ledger::intake(pool, &live, epoch, epoch + 10)
            .await
            .unwrap();
        assert_eq!(sqlx::query("UPDATE credits.shop_activity_input SET processed=false WHERE live AND activity_owned")
            .execute(pool).await.unwrap().rows_affected(),2);
        if resume {
            ledger::intake(pool, &live, epoch, at).await.unwrap();
        }
        handback(pool, epoch).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM credits.shop_activity_input WHERE live AND processed"
            )
            .fetch_one(pool)
            .await
            .unwrap(),
            2
        );
        let (url, calls, task) = delivery_probe(false).await;
        let legacy = alerts::Delivery::new(Some(url), "", Outbound::for_tests());
        assert_eq!(
            legacy
                .run_pass(
                    &credits,
                    chrono::DateTime::from_timestamp(at, 0).unwrap().naive_utc()
                )
                .await
                .unwrap()
                .skipped,
            2
        );
        assert_eq!(*calls.lock().unwrap(), [0, 0]);
        handoff(pool, &simulated_live(at), at).await.unwrap();
        task.abort();
        db.drop().await;
    }
}

#[tokio::test]
async fn original_deadline_survives_missing_intake_and_a_return_to_the_webhook() {
    for return_first in [false, true] {
        let Some(db) = OwnDatabase::create("payment_gap").await else {
            return;
        };
        let pool = &db.pool;
        let credits = super::super::Credits::new(pool.clone());
        let at = Utc::now().timestamp();
        let epoch = at - 83000;
        let live = simulated_live(epoch);
        handoff(pool, &live, epoch).await.unwrap();
        let (url, calls, task) = delivery_probe(false).await;
        let sender = alerts::Delivery::new(Some(url), "", Outbound::for_tests());
        let time = |t| chrono::DateTime::from_timestamp(t, 0).unwrap().naive_utc();
        sqlx::query(
            "INSERT INTO credits.stripe_events(event_id,type,payload,processed_at)
            VALUES('old','payment_intent.succeeded',$1,now())",
        )
        .bind(json!({"created":at-82000,"livemode":true}))
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO credits.alerts(kind,dedupe_key,payload)
            VALUES('pack_credited','old',$1)",
        )
        .bind(json!({"activityKey":"old","stripeEvent":"old"}))
        .execute(pool)
        .await
        .unwrap();
        assert_eq!(
            sender
                .clone()
                .with_activity(Some(live.clone()))
                .run_pass(&credits, time(at + 2))
                .await
                .unwrap()
                .skipped,
            1
        );
        if return_first {
            handback(pool, epoch).await.unwrap();
            assert_eq!(
                sender
                    .run_pass(&credits, time(at - 82000 + FINANCIAL_WINDOW))
                    .await
                    .unwrap()
                    .failed,
                1
            );
        } else {
            ledger::intake(pool, &live, epoch, at + 2 * FINANCIAL_WINDOW)
                .await
                .unwrap();
            handback(pool, epoch).await.unwrap();
        }
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                "SELECT last_error FROM credits.alerts WHERE status='failed'"
            )
            .fetch_one(pool)
            .await
            .unwrap(),
            DEADLINE_REASON
        );
        assert_eq!(*calls.lock().unwrap(), [0, 0]);
        task.abort();
        db.drop().await;
    }
}

#[tokio::test]
async fn financial_notices_keep_original_time_across_refusal_restart_and_deadline() {
    let Some(db) = OwnDatabase::create("shop_delayed").await else {
        return;
    };
    let pool = &db.pool;
    let at = Utc::now().timestamp();
    let epoch = at - FINANCIAL_WINDOW - 100;
    let mut live = simulated_live(epoch);
    let posts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = posts.clone();
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            log.lock().unwrap().push(body);
            async { axum::Json(json!({"ok":true,"ts":"234"})) }
        }),
    );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    Arc::get_mut(&mut live).unwrap().test_endpoint =
        Some(format!("http://{}/", socket.local_addr().unwrap()));
    let task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    handoff(pool, &live, epoch).await.unwrap();
    let http = Outbound::for_tests();
    for kind in FINANCIAL {
        let mut row = event(kind, at - 3600);
        row.kind = kind.into();
        let card = |age| cards::render_at(&live, std::slice::from_ref(&row), row.occurred + age);
        assert!(!card(FRESH - 1).to_string().contains("Delayed"));
        assert!(card(FRESH)["text"].as_str().unwrap().starts_with("Delayed"));
        let mut stale = row.clone();
        stale.identity = format!("stale-{kind}");
        stale.occurred = at - FINANCIAL_WINDOW;
        admit(pool, &live, &stale).await.unwrap();
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM credits.shop_activity WHERE state='expired'
        AND data->>'terminalReason'=$1"
        )
        .bind(DEADLINE_REASON)
        .fetch_one(pool)
        .await
        .unwrap(),
        5
    );
    let mut refund = event("refund", at - 3600);
    refund.kind = alerts::PACK_REVERSED.into();
    admit(pool, &live, &refund).await.unwrap();
    let first = reserve(pool, &live, at - 3500).await.unwrap()[0]
        .batch
        .unwrap();
    delivery::finish(
        pool,
        &live,
        first,
        at - 3500,
        delivery::Outcome::Refused(1800),
    )
    .await
    .unwrap();
    assert!(reserve(pool, &live, at - 1701).await.unwrap().is_empty());
    assert_eq!(handoff(pool, &live, at).await.unwrap(), epoch);
    assert_eq!(delivery::dispatch(pool, &live, &http).await.unwrap(), 1);
    assert_eq!(delivery::dispatch(pool, &live, &http).await.unwrap(), 0);
    let bodies = posts.lock().unwrap().clone();
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0]["channel"], "ops");
    let original = chrono::DateTime::from_timestamp(refund.occurred, 0)
        .unwrap()
        .format("%Y-%m-%d %H:%M:%S UTC")
        .to_string();
    assert!(bodies[0]["blocks"].to_string().contains(&original));
    assert!(
        bodies[0]["text"]
            .as_str()
            .unwrap()
            .contains(&format!("Delayed · {original}"))
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT state FROM credits.shop_activity WHERE batch=$1")
            .bind(first)
            .fetch_one(pool)
            .await
            .unwrap(),
        "sent"
    );
    let mut pack = event("unfinished", at - 1000);
    pack.kind = alerts::PACK_CREDITED.into();
    admit(pool, &live, &pack).await.unwrap();
    let end = pack.occurred + FINANCIAL_WINDOW;
    let snapshot = delivery::reserve(pool, &live, end - 1, None).await.unwrap();
    assert!(
        delivery::reserve(pool, &live, end, Some(&snapshot))
            .await
            .unwrap()
            .is_empty()
    );
    let crash = reserve(pool, &live, end - 1).await.unwrap()[0]
        .batch
        .unwrap();
    pack.identity = "waiting".into();
    admit(pool, &live, &pack).await.unwrap();
    assert!(reserve(pool, &live, end).await.unwrap().is_empty());
    let results: Vec<(String, String)> = sqlx::query_as(
        "SELECT state,data->>'terminalReason' FROM credits.shop_activity
      WHERE batch=$1 OR identity='waiting' ORDER BY state",
    )
    .bind(crash)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        results,
        [
            ("expired".into(), DEADLINE_REASON.into()),
            ("uncertain".into(), DEADLINE_REASON.into())
        ]
    );
    assert!(reserve(pool, &live, end + 10).await.unwrap().is_empty());
    assert_eq!(posts.lock().unwrap().len(), 1);
    task.abort();
    db.drop().await;
}

#[tokio::test]
async fn excessive_cooldown_expires_batches_and_allows_financial_handback() {
    let Some(db) = OwnDatabase::create("shop_paused").await else {
        return;
    };
    let pool = &db.pool;
    let at = Utc::now().timestamp();
    let epoch = at - 899;
    let (url, calls, task) = delivery_probe(true).await;
    let mut live = simulated_live(epoch);
    Arc::get_mut(&mut live).unwrap().test_endpoint = Some(url.clone());
    let other = simulated_live(epoch);
    handoff(pool, &live, at).await.unwrap();
    let http = Outbound::for_tests();
    let mut pack = event("refused", at - 750);
    pack.kind = "pack_credited".into();
    admit(pool, &live, &pack).await.unwrap();
    assert_eq!(delivery::dispatch(pool, &live, &http).await.unwrap(), 1);
    let next: i64 = sqlx::query_scalar(
        "SELECT position FROM credits.shop_activity_progress WHERE live AND source='send'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert!((at + 1800..=Utc::now().timestamp() + 1800).contains(&next));
    assert!(reserve(pool, &other, at + 150).await.unwrap().is_empty());
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT state FROM credits.shop_activity WHERE identity='refused'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        "pending"
    );
    assert!(
        reserve(pool, &other, pack.occurred + FINANCIAL_WINDOW)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT state FROM credits.shop_activity WHERE identity='refused'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        "expired"
    );
    let mut later = event("later", next);
    later.kind = "pack_reversed".into();
    admit(pool, &live, &later).await.unwrap();
    assert!(reserve(pool, &other, next + 1).await.unwrap().is_empty());
    let credits = super::super::Credits::new(pool.clone());
    let sender =
        alerts::Delivery::new(Some(url), "", http.clone()).with_activity(Some(live.clone()));
    sqlx::query(
        "INSERT INTO credits.alerts(kind,dedupe_key,payload) VALUES('daily_summary',$1,'{}')",
    )
    .bind((Utc::now().date_naive() - chrono::Days::new(1)).to_string())
    .execute(pool)
    .await
    .unwrap();
    let now = chrono::DateTime::from_timestamp(at + 5, 0)
        .unwrap()
        .naive_utc();
    ledger::intake(pool, &live, epoch, at + 5).await.unwrap();
    assert_eq!(sender.run_pass(&credits, now).await.unwrap().skipped, 1);
    assert_eq!(delivery::dispatch(pool, &live, &http).await.unwrap(), 0);
    handback(pool, epoch).await.unwrap();
    assert_eq!(sender.run_pass(&credits, now).await.unwrap().sent, 1);
    assert_eq!(*calls.lock().unwrap(), [1, 1]);
    task.abort();
    db.drop().await;
}

#[tokio::test]
async fn refused_shop_activation_keeps_legacy_and_unrelated_alarms_available() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let Some(db) = OwnDatabase::create("activity_startup").await else {
        return;
    };
    let pool = &db.pool;
    let credits = super::super::Credits::new(pool.clone());
    let at = Utc::now().timestamp();
    let time = |t| chrono::DateTime::from_timestamp(t, 0).unwrap().naive_utc();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move || {
            count.fetch_add(1, Ordering::SeqCst);
            async { "ok" }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let sender = |epoch| {
        alerts::Delivery::new(Some(url.clone()), "", Outbound::for_tests())
            .with_activity(Some(simulated_live(epoch)))
    };
    for invalid in [at + 1, at - FRESH - 1, at - 20] {
        // Old-format grant blocks the third handoff.
        sqlx::query(
            "INSERT INTO credits.alerts(kind,dedupe_key,payload,created_at,next_attempt_at)
            VALUES('pack_credited','legacy','{}',$1,$1),('unpaid_consumption','alarm','{}',$1,$1)",
        )
        .bind(time(at))
        .execute(pool)
        .await
        .unwrap();
        let mut d = sender(invalid);
        d.prepare(&credits, at).await;
        assert_eq!(d.job_name(), alerts::JOB_NAME);
        assert_eq!(d.run_pass(&credits, time(at)).await.unwrap().sent, 2);
        sqlx::query("DELETE FROM credits.alerts")
            .execute(pool)
            .await
            .unwrap();
    }
    assert_eq!(calls.load(Ordering::SeqCst), 6);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM credits.shop_activity_progress")
            .fetch_one(pool)
            .await
            .unwrap(),
        0
    );
    let epoch = at - FRESH;
    let (mut a, mut b) = (sender(epoch), sender(epoch));
    tokio::join!(a.prepare(&credits, at), b.prepare(&credits, at));
    assert_ne!(a.job_name(), alerts::JOB_NAME);
    assert_eq!(a.job_name(), b.job_name());
    // Change the epoch after preflight. The stale sender can pass a
    // backlog of migrated rows, but cannot take or suppress any of them.
    let mut healthy = sender(at);
    healthy.prepare(&credits, at).await;
    assert_ne!(healthy.job_name(), a.job_name());
    sqlx::query("INSERT INTO credits.shop_activity_progress(live,source,position) VALUES(true,'matic:sale',123)").execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO credits.alerts(kind,dedupe_key,payload,created_at,next_attempt_at)
        SELECT 'daily_summary',i::text,'{}',$1,$1 FROM generate_series(1,21) i",
    )
    .bind(time(at))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO credits.alerts(kind,dedupe_key,payload,created_at,next_attempt_at)
        VALUES('unpaid_consumption','alarm','{}',$1,$1)",
    )
    .bind(time(at + 1))
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(a.run_pass(&credits, time(at + 2)).await.unwrap().sent, 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM credits.alerts WHERE attempts=0 AND status='pending'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        21
    );
    b.prepare(&credits, at + 3600).await;
    assert_eq!(b.job_name(), alerts::JOB_NAME);
    healthy.prepare(&credits, at + 3600).await;
    let (stale, valid) = tokio::join!(
        b.run_pass(&credits, time(at + 3600)),
        healthy.run_pass(&credits, time(at + 3600))
    );
    assert_eq!(stale.unwrap(), alerts::PassOutcome::default());
    assert_eq!(valid.unwrap().skipped, 20);
    assert_eq!(
        healthy
            .run_pass(&credits, time(at + 3601))
            .await
            .unwrap()
            .skipped,
        1
    );
    assert_eq!(calls.load(Ordering::SeqCst), 7);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT position FROM credits.shop_activity_progress WHERE live AND source='matic:sale'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        123
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT position FROM credits.shop_activity_progress WHERE live AND source='epoch'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        at
    );
    server.abort();
    db.drop().await;
}

#[tokio::test]
async fn recap_keeps_the_producer_day_at_midnight_and_its_original_deadline() {
    let Some(db) = OwnDatabase::create("activity_late_recap").await else {
        return;
    };
    let pool = &db.pool;
    let midnight = (Utc::now().timestamp().div_euclid(86400) + 2) * 86400;
    let day = midnight - 2 * 86400;
    let key = chrono::DateTime::from_timestamp(day, 0)
        .unwrap()
        .date_naive()
        .to_string();
    let s = config();
    ledger::start(pool, false, day, 0).await.unwrap();
    for date in [&key, "invalid"] {
        sqlx::query(
            "INSERT INTO credits.alerts(kind,dedupe_key,payload,created_at)
            VALUES('daily_summary',$1,'{}',to_timestamp($2::bigint) AT TIME ZONE 'UTC')",
        )
        .bind(date)
        .bind(midnight - 15)
        .execute(pool)
        .await
        .unwrap();
    }
    admit(pool, &s, &event("closed-day-sale", day + 1))
        .await
        .unwrap();
    sqlx::query("UPDATE credits.shop_activity SET state='shadow' WHERE kind='sale'")
        .execute(pool)
        .await
        .unwrap();
    for _ in 0..2 {
        ledger::intake(pool, &s, day, midnight + 2).await.unwrap();
    }
    let recaps:Vec<(String,i64,i64)>=sqlx::query_as("SELECT data->>'day', (data->>'sales')::bigint,occurred FROM credits.shop_activity WHERE kind='daily_summary'").fetch_all(pool).await.unwrap();
    assert_eq!(recaps, vec![(key, 1, midnight - 15)]);
    assert_eq!(
        delivery::reserve(pool, &s, midnight + 2, None)
            .await
            .unwrap()
            .len(),
        1
    );
    let delayed = delivery::reserve(pool, &s, midnight - 15 + FRESH, None)
        .await
        .unwrap();
    assert_eq!(delayed[0].kind, "daily_financial");
    assert!(
        cards::render_at(&s, &delayed, midnight - 15 + FRESH)["text"]
            .as_str()
            .unwrap()
            .starts_with("Delayed")
    );
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM credits.shop_activity WHERE state='expired' AND kind='daily_summary'").fetch_one(pool).await.unwrap(),1);
    assert!(
        delivery::reserve(pool, &s, midnight - 15 + FINANCIAL_WINDOW, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM credits.shop_activity WHERE state='expired' AND kind='daily_financial'").fetch_one(pool).await.unwrap(),2);
    db.drop().await;
}

async fn stripe_input(
    state: &super::super::SharedState,
    id: &str,
    kind: &str,
    time: i64,
    object: Value,
) {
    let event =
        json!({"id":id,"type":kind,"created":time,"livemode":true,"data":{"object":object}});
    let body = serde_json::to_vec(&event).unwrap();
    let mut headers = axum::http::HeaderMap::new();
    let signature = super::super::stripe::sign_for_tests("fixture", Utc::now().timestamp(), &body);
    headers.insert("stripe-signature", signature.parse().unwrap());
    let _ = super::super::handlers::stripe::webhook(
        axum::extract::State(state.clone()),
        headers,
        Ok(body.into()),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn signed_stripe_transitions_keep_the_legacy_reason_and_the_exact_activity_amounts() {
    use super::super::{Settings as CreditSettings, Sources, State};
    let Some(db) = OwnDatabase::create("activity_stripe_e2e").await else {
        return;
    };
    let pool = &db.pool;
    let mut settings = CreditSettings::for_tests();
    settings.stripe_webhook_secret = Some("fixture".to_owned());
    assert!(settings.activity.is_none());
    let mut state = Arc::new(State::new(
        pool.clone(),
        Outbound::for_tests(),
        settings,
        Sources {
            market: None,
            price: None,
            economy: None,
        },
        None,
    ));
    let now = Utc::now().timestamp();
    let start = now - 20;
    let s = simulated_live(start);
    handoff(pool, &s, now).await.unwrap();
    let pi = "pi_fixture";
    let purchase:i64=sqlx::query_scalar("INSERT INTO credits.purchases(address,sku,credits,amount_cents,currency,stripe_payment_intent)
        VALUES($1,'pack_50',50,500,'usd',$2) RETURNING id").bind(ADDRESS).bind(pi).fetch_one(pool).await.unwrap();
    let refund = |amount| json!({"payment_intent":pi,"amount_refunded":amount});
    let dispute = |status| json!({"id":"dp_fixture","payment_intent":pi,"amount":500,"currency":"usd","status":status});
    for (id, event, when, payload) in [
        ("prior", "charge.refunded", start, refund(100)),
        (
            "paid",
            "payment_intent.succeeded",
            start + 1,
            json!({"id":pi,"amount":500,"currency":"usd","receipt_email":"private@example.org"}),
        ),
        ("more", "charge.refunded", start + 2, refund(250)),
        (
            "opened",
            "charge.dispute.created",
            start + 3,
            dispute("needs_response"),
        ),
        ("won", "charge.dispute.closed", start + 4, dispute("won")),
    ] {
        if id == "won" {
            Arc::get_mut(&mut state).unwrap().settings.activity = Some(s.clone());
        }
        for _ in 0..2 {
            stripe_input(&state, id, event, when, payload.clone()).await;
        }
    }
    let prior:Value=sqlx::query_scalar("SELECT payload FROM credits.alerts WHERE kind='pack_reversed' AND payload->>'stripeEvent'='paid'").fetch_one(pool).await.unwrap();
    assert_eq!(prior["reversalKind"], "refund");
    assert!(
        alerts::render(alerts::PACK_REVERSED, &prior, "")
            .contains("refund or chargeback received before the payment settled")
    );
    for _ in 0..2 {
        ledger::intake(pool, &s, start, now + 3).await.unwrap();
    }
    let rows = sqlx::query_as::<_, Event>(
        "SELECT identity,kind,occurred,due,data,batch FROM credits.shop_activity ORDER BY occurred",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 5);
    for (row, (identity, amount, channel, title)) in rows.iter().zip([
        (
            format!("pack_reversed:{purchase}:refund:100"),
            100,
            "ops",
            "pack refunded",
        ),
        (
            format!("pack_credited:{purchase}"),
            500,
            "activity",
            "pack purchased",
        ),
        (
            format!("pack_reversed:{purchase}:refund:250"),
            150,
            "ops",
            "pack refunded",
        ),
        (
            format!("pack_reversed:{purchase}:dispute:dp_fixture"),
            500,
            "ops",
            "Chargeback opened",
        ),
        (
            "dispute_won:dp_fixture".to_owned(),
            500,
            "ops",
            "Dispute won",
        ),
    ]) {
        assert_eq!(row.identity, identity);
        let key = if channel == "activity" {
            "chargedCents"
        } else {
            "amount"
        };
        assert_eq!(row.data[key], amount);
        let card = cards::render(&s, std::slice::from_ref(row));
        assert_eq!(card["channel"], channel);
        let rendered = card.to_string();
        assert!(rendered.contains(title));
        for secret in [
            pi,
            "dp_fixture",
            "private@example.org",
            "stripeEvent",
            "paymentIntent",
        ] {
            assert!(!rendered.contains(secret));
        }
    }
    assert_eq!(rows[0].occurred, start);
    assert_eq!(
        rows[4].data["restored"]
            .as_str()
            .unwrap()
            .parse::<f64>()
            .unwrap(),
        25.0
    );
    db.drop().await;
}

#[tokio::test]
async fn handoff_routes_delayed_webhooks_expiries_and_usage_by_transition() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let Some(db) = OwnDatabase::create("activity_boundary").await else {
        return;
    };
    let pool = &db.pool;
    let credits = super::super::Credits::new(pool.clone()).with_usage_index(137);
    sqlx::query("INSERT INTO credits.usage_index_cursor (chain_id,contract,last_block,folded_block,folded_block_time,folded_at,full_replay_started)
         VALUES(137,$1,100,100,timezone('UTC', now()),timezone('UTC', now()),true)")
         .bind(ADDRESS).execute(pool).await.unwrap();
    let now = Utc::now().timestamp();
    let start = now - 20;
    let time = |t| chrono::DateTime::from_timestamp(t, 0).unwrap().naive_utc();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move || {
            count.fetch_add(1, Ordering::SeqCst);
            async { "ok" }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let s = simulated_live(start);
    let sender =
        alerts::Delivery::new(Some(url), "", Outbound::for_tests()).with_activity(Some(s.clone()));
    sender.activate(&credits, now).await.unwrap();
    for (name, t) in [
        ("before", start - 1),
        ("equal", start),
        ("later", start + 1),
    ] {
        sqlx::query("INSERT INTO credits.stripe_events(event_id,type,payload,processed_at) VALUES($1,'payment_intent.succeeded',$2,now())")
            .bind(name).bind(json!({"created":t,"livemode":true})).execute(pool).await.unwrap();
        sqlx::query(
            "INSERT INTO credits.alerts(kind,dedupe_key,payload) VALUES('pack_credited',$1,$2)",
        )
        .bind(name)
        .bind(json!({"stripeEvent":name,"activityKey":name}))
        .execute(pool)
        .await
        .unwrap();
        for n in 0..3 {
            sqlx::query("INSERT INTO credits.authorizations(id,address,usd_cents,amount_wei,contract_address,item_id,status,expires_at,created_at)
                VALUES($1,$2,500,40,$2,$3,'authorized',$4,$5)")
                .bind(format!("{name}{n}")).bind(ADDRESS).bind(t.to_string()).bind(time(t+n-2)).bind(time(t+n-62)).execute(pool).await.unwrap();
        }
    }
    assert_eq!(credits.expire_stale_authorizations().await.unwrap(), 9);
    let hash = format!("0x{:064x}", 7);
    sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload) VALUES ('purchase_settled','usage',$1),('unpaid_consumption','alarm','{}')")
        .bind(json!({"salt":hash,"chainId":137,"txHash":hash})).execute(pool).await.unwrap();
    ledger::intake(pool, &s, start, now + 5).await.unwrap();
    let first = sender.run_pass(&credits, time(now + 5)).await.unwrap();
    assert_eq!((first.sent, first.skipped, first.retried), (3, 4, 1));
    sqlx::query("INSERT INTO credits.usages(chain_id,block_number,log_index,contract,tx_hash,block_time,sender,credit_id,salt,credit_value,credit_expires_at,value_wei)
        VALUES(137,1,1,$1,$2,$3,$1,$2,$2,5,20,1)").bind(ADDRESS).bind(&hash).bind(time(start-1)).execute(pool).await.unwrap();
    assert_eq!(
        sender
            .run_pass(&credits, time(now + 86399))
            .await
            .unwrap()
            .sent,
        1
    );
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    sqlx::query(
        "INSERT INTO credits.alerts(kind,dedupe_key,payload,created_at,next_attempt_at)
        VALUES('purchase_settled','no-block','{}',$1,$1)",
    )
    .bind(time(now))
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        sender
            .run_pass(&credits, time(now + 86360))
            .await
            .unwrap()
            .retried,
        1
    );
    let mut restarted = sender.clone();
    restarted.prepare(&credits, now + 86400).await;
    assert_eq!(
        restarted
            .run_pass(&credits, time(now + 86400))
            .await
            .unwrap()
            .failed,
        1
    );
    assert_eq!(
        sender.run_pass(&credits, time(now + 86500)).await.unwrap(),
        alerts::PassOutcome::default()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    assert_eq!(sqlx::query_scalar::<_,String>("SELECT last_error FROM credits.alerts WHERE dedupe_key='no-block' AND status='failed' AND attempts=0")
        .fetch_one(pool).await.unwrap(),"missing Shop ownership evidence after 24h");
    let times: Vec<i64> =
        sqlx::query_scalar("SELECT occurred FROM credits.shop_activity ORDER BY occurred")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(times, [start, start, start + 1, start + 1]);
    let legacy: Vec<String> =
        sqlx::query_scalar("SELECT kind FROM credits.alerts WHERE status='sent' ORDER BY kind")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(
        legacy,
        [
            "pack_credited",
            "purchase_settled",
            "repeated_expiry",
            "unpaid_consumption"
        ]
    );
    server.abort();
    db.drop().await;
}

#[tokio::test]
async fn earlier_dispute_between_readers_never_changes_the_committed_owner() {
    let Some(db) = OwnDatabase::create("activity_late_dispute").await else {
        return;
    };
    let pool = &db.pool;
    let credits = super::super::Credits::new(pool.clone());
    let now = Utc::now().timestamp();
    let start = now - 20;
    let s = simulated_live(start);
    let pass_time = chrono::DateTime::from_timestamp(now + 10, 0)
        .unwrap()
        .naive_utc();
    let sender =
        alerts::Delivery::new(None, "", Outbound::for_tests()).with_activity(Some(s.clone()));
    sender.activate(&credits, now).await.unwrap();
    for legacy_first in [true, false] {
        let id = if legacy_first {
            "legacy_first"
        } else {
            "bot_first"
        };
        sqlx::query(
            "INSERT INTO credits.alerts(kind,dedupe_key,payload) VALUES('pack_reversed',$1,$2)",
        )
        .bind(id)
        .bind(
            json!({"activityKey":id,"reversalKind":"chargeback","paymentIntent":id,"disputeId":id}),
        )
        .execute(pool)
        .await
        .unwrap();
        for (kind, at) in [
            ("charge.dispute.funds_withdrawn", start + 1),
            ("charge.dispute.created", start - 1),
        ] {
            let proof = json!({"created":at,"livemode":true,"data":{"object":{"payment_intent":id,"id":id,"amount":500}}});
            sqlx::query("INSERT INTO credits.stripe_events(event_id,type,payload,processed_at) VALUES($1,$2,$3,now())")
                .bind(format!("{id}-{kind}")).bind(kind).bind(proof).execute(pool).await.unwrap();
            if at < start {
                sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload)
                  SELECT kind,dedupe_key||'-second',payload FROM credits.alerts WHERE dedupe_key=$1")
                  .bind(id).execute(pool).await.unwrap();
            }
            if legacy_first == (at > start) {
                assert_eq!(
                    sender.run_pass(&credits, pass_time).await.unwrap().skipped,
                    if legacy_first { 1 } else { 2 }
                );
            } else {
                ledger::intake(pool, &s, start, now + 10).await.unwrap();
            }
        }
        ledger::intake(pool, &s, start, now + 10).await.unwrap();
        sender.run_pass(&credits, pass_time).await.unwrap();
        let dup:(i64,i64)=sqlx::query_as("SELECT count(*) FILTER(WHERE i.processed AND a.status='skipped'),count(i.logical_key)
           FROM credits.shop_activity_input i JOIN credits.alerts a ON i.alert_id=a.id WHERE a.payload->>'activityKey'=$1 AND i.live")
           .bind(id).fetch_one(pool).await.unwrap();
        assert_eq!(dup, (2, 1));
        let source:(i64,bool,bool)=sqlx::query_as("SELECT i.transition,i.activity_owned,i.processed FROM credits.shop_activity_input i JOIN credits.alerts a ON i.alert_id=a.id WHERE a.dedupe_key=$1 AND i.live")
            .bind(id).fetch_one(pool).await.unwrap();
        assert_eq!(source, (start + 1, true, true));
    }
    let times: Vec<i64> = sqlx::query_scalar("SELECT occurred FROM credits.shop_activity")
        .fetch_all(pool)
        .await
        .unwrap();
    assert_eq!(times, [start + 1, start + 1]);
    db.drop().await;
}

#[tokio::test]
async fn a_legacy_claim_waiting_at_the_epoch_fence_cannot_skip_for_a_replaced_writer() {
    let Some(db) = OwnDatabase::create("activity_replaced_claim").await else {
        return;
    };
    let pool = &db.pool;
    let credits = super::super::Credits::new(pool.clone());
    let now = Utc::now().timestamp();
    let sender = alerts::Delivery::new(None, "", Outbound::for_tests())
        .with_activity(Some(simulated_live(now - 50)));
    sender.activate(&credits, now).await.unwrap();
    sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload) VALUES ('daily_summary','closing','{}')").execute(pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE credits.shop_activity_progress SET position=$1 WHERE live AND source IN ('start','epoch')").bind(now).execute(&mut *tx).await.unwrap();
    let pass = sender.run_pass(
        &credits,
        chrono::DateTime::from_timestamp(now + 10, 0)
            .unwrap()
            .naive_utc(),
    );
    assert_eq!(pass.await.unwrap(), alerts::PassOutcome::default());
    tx.commit().await.unwrap();
    assert_eq!(
        sender
            .run_pass(
                &credits,
                chrono::DateTime::from_timestamp(now + 11, 0)
                    .unwrap()
                    .naive_utc()
            )
            .await
            .unwrap(),
        alerts::PassOutcome::default()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i32>("SELECT attempts FROM credits.alerts")
            .fetch_one(pool)
            .await
            .unwrap(),
        0
    );
    db.drop().await;
}

#[tokio::test]
async fn sent_grant_has_one_acknowledgement_across_both_senders_but_still_counts() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let Some(db) = OwnDatabase::create("activity_sent_handoff").await else {
        return;
    };
    let pool = &db.pool;
    let credits = super::super::Credits::new(pool.clone());
    let now = Utc::now().timestamp();
    let start = now - 20;
    let posts = Arc::new(AtomicUsize::new(0));
    let calls = posts.clone();
    let server = axum::Router::new().route(
        "/",
        axum::routing::post(move || {
            calls.fetch_add(1, Ordering::SeqCst);
            async { axum::Json(json!({"ok":true,"ts":"101.234"})) }
        }),
    );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", socket.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(socket, server).await.unwrap() });
    sqlx::query("INSERT INTO credits.stripe_events(event_id,type,payload,processed_at) VALUES('grant','payment_intent.succeeded',$1,now())")
        .bind(json!({"created":now-5,"livemode":true})).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload) VALUES('pack_credited','pack:pi',$1)")
        .bind(json!({"stripeEvent":"grant","activityKey":"123","credits":"50","quantity":1,"chargedCents":500,"currency":"usd","address":ADDRESS})).execute(pool).await.unwrap();
    let http = Outbound::for_tests();
    let legacy = alerts::Delivery::new(Some(url.clone()), "", http.clone());
    assert_eq!(
        legacy
            .run_pass(
                &credits,
                chrono::DateTime::from_timestamp(now + 3, 0)
                    .unwrap()
                    .naive_utc()
            )
            .await
            .unwrap()
            .sent,
        1
    );
    drop(legacy);
    // Intake sees the pending sibling first. The confirmed dispatch
    // still owns this grant when the webhook subsequently claims it.
    sqlx::query(
        "INSERT INTO credits.alerts(kind,dedupe_key,payload,created_at)
        SELECT kind,'pending-copy',payload,created_at-interval '1 second' FROM credits.alerts",
    )
    .execute(pool)
    .await
    .unwrap();
    let mut s = simulated_live(start);
    Arc::get_mut(&mut s).unwrap().test_endpoint = Some(url);
    handoff(pool, &s, now).await.unwrap();
    ledger::start(pool, false, start, 0).await.unwrap();
    for settings in [s.clone(), config()] {
        ledger::intake(pool, &settings, start, Utc::now().timestamp())
            .await
            .unwrap();
        let delivered = delivery::dispatch(pool, &settings, &http).await.unwrap();
        assert_eq!(delivered, usize::from(!settings.live));
        assert_eq!(
            ledger::recap(pool, settings.live, start).await.unwrap()["gross"],
            500
        );
    }
    let legacy =
        alerts::Delivery::new(s.test_endpoint.clone(), "", http).with_activity(Some(s.clone()));
    assert_eq!(
        legacy
            .run_pass(
                &credits,
                chrono::DateTime::from_timestamp(now + 8, 0)
                    .unwrap()
                    .naive_utc()
            )
            .await
            .unwrap()
            .skipped,
        1
    );
    // A prior paid grant can also have been sent outside this epoch.
    sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload,created_at,status)
        SELECT kind,'old',payload||'{\"activityKey\":\"456\",\"stripeEvent\":\"prior\"}',created_at-interval '2 hours','sent' FROM credits.alerts WHERE dedupe_key='pack:pi'")
        .execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO credits.alerts(kind,dedupe_key,payload)
        SELECT kind,'late',payload FROM credits.alerts WHERE dedupe_key='old'",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO credits.stripe_events(event_id,type,payload,processed_at) VALUES('prior','payment_intent.succeeded',$1,now())")
        .bind(json!({"created":start-8000,"livemode":true})).execute(pool).await.unwrap();
    assert_eq!(
        legacy
            .run_pass(
                &credits,
                chrono::DateTime::from_timestamp(now + 10, 0)
                    .unwrap()
                    .naive_utc()
            )
            .await
            .unwrap()
            .skipped,
        1
    );
    assert_eq!(posts.load(Ordering::SeqCst), 1);
    // Different alert IDs can refer to one pre-activation transition.
    // Exercise both claim orders and a single old source.
    for (name, offsets) in [
        ("early", vec![-2, 1]),
        ("late", vec![1, -2]),
        ("solo", vec![-2]),
    ] {
        for offset in &offsets {
            sqlx::query(
                "INSERT INTO credits.alerts(kind,dedupe_key,payload,created_at)
                VALUES('pack_credited',$1,$2,to_timestamp($3::bigint) AT TIME ZONE 'UTC')",
            )
            .bind(format!("{name}{offset}"))
            .bind(json!({"activityKey":name,"stripeEvent":"prior"}))
            .bind(start + offset)
            .execute(pool)
            .await
            .unwrap();
        }
        let pass = legacy
            .run_pass(
                &credits,
                chrono::DateTime::from_timestamp(now + 20, 0)
                    .unwrap()
                    .naive_utc(),
            )
            .await
            .unwrap();
        assert_eq!((pass.sent, pass.skipped), (1, offsets.len() - 1));
        ledger::intake(pool, &s, start, now + 20).await.unwrap();
    }
    assert_eq!(posts.load(Ordering::SeqCst), 4);
    // The provider clock is a second ahead. The sole source is older
    // than the bot's intake and must remain with the webhook.
    sqlx::query("INSERT INTO credits.stripe_events(event_id,type,payload,processed_at) VALUES('skew','payment_intent.succeeded',$1,now())")
        .bind(json!({"created":start,"livemode":true})).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO credits.alerts(kind,dedupe_key,payload,created_at)
          VALUES('pack_credited','skew',$1,to_timestamp($2::bigint) AT TIME ZONE 'UTC')",
    )
    .bind(json!({"activityKey":"skew","stripeEvent":"skew"}))
    .bind(start - 1)
    .execute(pool)
    .await
    .unwrap();
    let pass = legacy
        .run_pass(
            &credits,
            chrono::DateTime::from_timestamp(now + 25, 0)
                .unwrap()
                .naive_utc(),
        )
        .await
        .unwrap();
    assert_eq!(pass.sent, 1);
    assert_eq!(posts.load(Ordering::SeqCst), 5);
    for n in 1..=4 {
        let expiry = start - 4 + n;
        sqlx::query("INSERT INTO credits.authorizations(id,address,usd_cents,amount_wei,contract_address,item_id,status,expires_at,created_at)
            VALUES($1,$2,500,40,$2,'42','expired',to_timestamp($3::bigint) AT TIME ZONE 'UTC',(to_timestamp($3::bigint) AT TIME ZONE 'UTC')-interval '60 seconds')")
            .bind(format!("attempt{n}")).bind(ADDRESS).bind(expiry).execute(pool).await.unwrap();
        if n >= 3 {
            sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload,created_at)
             VALUES('repeated_expiry',$1,$2,to_timestamp($3::bigint) AT TIME ZONE 'UTC')")
             .bind(format!("episode{n}")).bind(json!({"address":ADDRESS,"item":format!("{ADDRESS}:42"),"newest":format!("attempt{n}")}))
             .bind(if n==3 {start-1}else{start+1}).execute(pool).await.unwrap();
        }
    }
    let pass = legacy
        .run_pass(
            &credits,
            chrono::DateTime::from_timestamp(now + 30, 0)
                .unwrap()
                .naive_utc(),
        )
        .await
        .unwrap();
    assert_eq!((pass.sent, pass.skipped), (1, 1));
    ledger::intake(pool, &s, start, now + 30).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM credits.shop_activity WHERE kind='repeated_expiry'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        0
    );
    assert_eq!(posts.load(Ordering::SeqCst), 6);
    // The old sender had already posted the third expiry. The fourth
    // source was queued after activation. Neither reader may repeat it.
    for (item, bot_first) in [("43", false), ("44", true)] {
        sqlx::query("INSERT INTO credits.authorizations(id,address,usd_cents,amount_wei,contract_address,item_id,status,expires_at,created_at)
            SELECT id||$1,address,usd_cents,amount_wei,contract_address,$1,'expired',expires_at,created_at
            FROM credits.authorizations WHERE item_id='42'").bind(item).execute(pool).await.unwrap();
        for (n, status, at) in [(3, "sent", start - 1), (4, "pending", start + 1)] {
            sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload,created_at,status)
              VALUES('repeated_expiry',$1,$2,to_timestamp($3::bigint) AT TIME ZONE 'UTC',$4)")
              .bind(format!("prior-{item}-{n}")).bind(json!({"address":ADDRESS,"item":format!("{ADDRESS}:{item}"),"newest":format!("attempt{n}{item}")}))
              .bind(at).bind(status).execute(pool).await.unwrap();
        }
        if bot_first {
            ledger::intake(pool, &s, start, now + 30).await.unwrap();
        }
        let pass = legacy
            .run_pass(
                &credits,
                chrono::DateTime::from_timestamp(now + 30, 0)
                    .unwrap()
                    .naive_utc(),
            )
            .await
            .unwrap();
        assert_eq!((pass.sent, pass.skipped), (0, 1));
        ledger::intake(pool, &s, start, now + 30).await.unwrap();
        assert_eq!(posts.load(Ordering::SeqCst), 6);
    }
    task.abort();
    db.drop().await;
}

#[tokio::test]
async fn older_writer_payloads_block_only_a_new_overlapping_handoff() {
    let Some(db) = OwnDatabase::create("activity_historic").await else {
        return;
    };
    let pool = &db.pool;
    let now = Utc::now().timestamp();
    let old = simulated_live(now - 100);
    handoff(pool, &old, now).await.unwrap();
    let credits = super::super::Credits::new(pool.clone());
    sqlx::query("INSERT INTO credits.shop_activity_progress(live,source,position) VALUES(true,'matic:sale',123)").execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO credits.alerts(kind,dedupe_key,payload,status) VALUES
          ('repeated_expiry','attempt3','{\"newest\":\"three\"}','sent'),
          ('repeated_expiry','attempt4','{\"newest\":\"four\"}','pending')",
    )
    .execute(pool)
    .await
    .unwrap();
    assert!(handoff(pool, &simulated_live(now - 10), now).await.is_err());
    sqlx::query("DELETE FROM credits.alerts")
        .execute(pool)
        .await
        .unwrap();
    for (kind, key, payload) in [
        (
            "pack_credited",
            "pack:pi",
            json!({"address":ADDRESS,"credits":"50","quantity":1,"chargedCents":500}),
        ),
        (
            "pack_reversed",
            "stripe:evt:pi",
            json!({"paymentIntent":"pi","reason":"refund","address":ADDRESS}),
        ),
    ] {
        sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload) VALUES($1,$2,$3)")
            .bind(kind)
            .bind(key)
            .bind(&payload)
            .execute(pool)
            .await
            .unwrap();
        assert!(handoff(pool, &simulated_live(now - 10), now).await.is_err());
        assert_eq!(handoff(pool, &old, now + 2000).await.unwrap(), now - 100);
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT position FROM credits.shop_activity_progress WHERE source='matic:sale'"
            )
            .fetch_one(pool)
            .await
            .unwrap(),
            123
        );
        let row = sqlx::query_scalar::<_, i64>("SELECT id FROM credits.alerts")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(
            activity_owns(
                &mut pool.acquire().await.unwrap(),
                row,
                kind,
                &payload,
                now,
                old.activation,
                now
            )
            .await
            .unwrap(),
            Some(false)
        );
        let prior =
            alerts::Delivery::new(None, "", Outbound::for_tests()).with_activity(Some(old.clone()));
        let pass = prior
            .run_pass(
                &credits,
                chrono::DateTime::from_timestamp(now + 10, 0)
                    .unwrap()
                    .naive_utc(),
            )
            .await
            .unwrap();
        assert_eq!((pass.skipped, pass.retried), (1, 0));
        sqlx::query("DELETE FROM credits.alerts")
            .execute(pool)
            .await
            .unwrap();
    }
    db.drop().await;
}

#[tokio::test]
async fn search_resumes_below_the_same_anchor_after_a_slow_tick_and_advancing_tip() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let Some(db) = OwnDatabase::create("activity_seek").await else {
        return;
    };
    let pool = &db.pool;
    let start = Utc::now().timestamp() - 800;
    let s = simulated_live(start);
    handoff(pool, &s, start + 800).await.unwrap();
    let height = Arc::new(AtomicU64::new(998));
    let current = height.clone();
    let app=axum::Router::new().route("/",axum::routing::post(move|axum::Json(q):axum::Json<Value>| {
        let tip=current.load(Ordering::SeqCst);
        async move {
            if matches!(tip,1000|1010) {tokio::time::sleep(Duration::from_millis(10250)).await;}
            let result=if q["method"]=="eth_chainId"{if tip==998 {json!("0x1")}else{json!("0x89")}}else{
                let tag=q["params"][0].as_str().unwrap();
                let n=if tag=="finalized"{tip}else{u64::from_str_radix(&tag[2..],16).unwrap()};
                if tip==1005 && tag=="0x3e8" {
                    return axum::Json(json!({"jsonrpc":"2.0","id":q["id"],"result":null}));
                }
                // This speculative read is below the correct predecessor.
                // Waiting for it would exhaust every scan's deadline.
                if tip==1010 && n==993 {std::future::pending::<()>().await;}
                let foreign=tip==999 && matches!(n,996|997);
                let first=if tip==1005 {999}else if foreign {997}else{995};
                let time=start+(i64::try_from(n).unwrap()-first)*2;
                let hash=if foreign {n+10000}else{n};
                if tip==996 && n==996 {
                    return axum::Json(json!({"jsonrpc":"2.0","id":q["id"],"result":{
                      "number":format!("0x{n:x}"),"hash":format!("0x{hash:064x}"),"timestamp":format!("0x{time:x}")}}));
                }
                let parent=if tip==997 && tag=="finalized" {12345}else{hash.saturating_sub(1)};
                json!({"number":format!("0x{n:x}"),"hash":format!("0x{hash:064x}"),"parentHash":format!("0x{parent:064x}"),"timestamp":format!("0x{time:x}")})
            };
            axum::Json(json!({"jsonrpc":"2.0","id":q["id"],"result":result}))
        }
    }));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", socket.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let http = Outbound::for_tests();
    let rpc = crate::chain_index::rpc::Rpc::at(&http, &url);
    let scan = || {
        tokio::time::timeout(
            Duration::from_secs(20),
            chain::scan(pool, &s, ChainNet::Matic, &rpc, start),
        )
    };
    // Wrong chain, missing link, then a coherent pair on another fork.
    // The pair is internally consistent but not descended from the anchor.
    for phase in [998, 996, 999] {
        height.store(phase, Ordering::SeqCst);
        assert!(scan().await.unwrap().is_err());
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM credits.shop_activity_progress WHERE source LIKE 'matic:%' OR source='seed:matic'").fetch_one(pool).await.unwrap(),0);
    }
    // The finalized tip can also contradict its direct parent.
    height.store(997, Ordering::SeqCst);
    sqlx::query("INSERT INTO credits.shop_activity_progress(live,source,position,revision,seek_height,seek_hash,seek_time)
        VALUES(true,'seed:matic',996,$1,996,$1,$2)").bind(format!("0x{:064x}",996)).bind(start+2).execute(pool).await.unwrap();
    assert!(scan().await.unwrap().is_err());
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM credits.shop_activity_progress WHERE source LIKE 'matic:%' OR source='seed:matic'").fetch_one(pool).await.unwrap(),0);
    height.store(1000, Ordering::SeqCst);
    assert!(scan().await.is_err());
    let pending: (i64, i64) = sqlx::query_as(
        "SELECT position,seek_height FROM credits.shop_activity_progress WHERE source='seed:matic'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(pending.0, 1000);
    assert_eq!(pending.1, 1000);
    // Branch B supplies a different cutoff but refuses the anchor. It
    // must not be possible to use B's answers after switching back to A.
    height.store(1005, Ordering::SeqCst);
    assert!(scan().await.unwrap().is_err());
    let saved: (i64, i64) = sqlx::query_as(
        "SELECT position,seek_height FROM credits.shop_activity_progress WHERE source='seed:matic'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(saved, (1000, 1000));
    height.store(1010, Ordering::SeqCst);
    test_support::publish(pool, ChainNet::Matic, 1000).await;
    scan().await.unwrap().unwrap();
    let rows:Vec<i64>=sqlx::query_scalar("SELECT position FROM credits.shop_activity_progress WHERE source LIKE 'matic:%' ORDER BY source").fetch_all(pool).await.unwrap();
    assert_eq!(rows, [994, 1000, 1000]);
    let newer = simulated_live(start + 1);
    handoff(pool, &newer, start + 800).await.unwrap();
    height.store(1395, Ordering::SeqCst);
    for round in 1..=7 {
        chain::scan(pool, &newer, ChainNet::Matic, &rpc, start + 1)
            .await
            .unwrap();
        let cursor: Option<i64> = sqlx::query_scalar(
            "SELECT position FROM credits.shop_activity_progress WHERE source='matic:collection'",
        )
        .fetch_optional(pool)
        .await
        .unwrap();
        assert_eq!(cursor, (round == 7).then_some(995));
    }
    task.abort();
    db.drop().await;
}

#[tokio::test]
async fn interrupted_legacy_post_and_partially_acknowledged_group_reject_handoff() {
    let Some(db) = OwnDatabase::create("activity_uncertain").await else {
        return;
    };
    let pool = &db.pool;
    let credits = super::super::Credits::new(pool.clone());
    let now = Utc::now().timestamp();
    let (posts, mut rx) = tokio::sync::mpsc::channel(2);
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let posts = posts.clone();
            async move {
                posts.send(body).await.unwrap();
                std::future::pending::<()>().await
            }
        }),
    );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", socket.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let live = simulated_live(now - 10);
    for grouped in [false, true] {
        if grouped {
            sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload) VALUES ('purchase_settled','one','{}'),('purchase_settled','two','{}')").execute(pool).await.unwrap();
        } else {
            sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload) VALUES('pack_credited','one',$1)")
                 .bind(json!({"stripeEvent":"paid","activityKey":"123"})).execute(pool).await.unwrap();
        }
        let legacy = alerts::Delivery::new(Some(url.clone()), "", Outbound::for_tests());
        tokio::select! {
            result=legacy.run_pass(&credits,chrono::DateTime::from_timestamp(now+10,0).unwrap().naive_utc())=>panic!("expected a withheld reply, got {result:?}"),
            received=rx.recv()=>assert!(received.unwrap()["text"].is_string()),
        }
        drop(legacy);
        if !grouped {
            // The first HTTP reply is still unknown. Its source predates
            // activation but a sibling for this key arrived afterwards.
            sqlx::query(
                "UPDATE credits.alerts SET created_at=to_timestamp($1::bigint) AT TIME ZONE 'UTC'",
            )
            .bind(live.activation - 1)
            .execute(pool)
            .await
            .unwrap();
            sqlx::query("INSERT INTO credits.alerts(kind,dedupe_key,payload) SELECT kind,'later-copy',payload FROM credits.alerts")
                .execute(pool).await.unwrap();
        }
        if grouped {
            sqlx::query("UPDATE credits.alerts SET status='sent' WHERE dedupe_key='one'")
                .execute(pool)
                .await
                .unwrap();
        }
        // The lease has expired. The database cannot tell whether the
        // counterpart accepted the entire message before the process died.
        assert!(handoff(pool, &live, now + 400).await.is_err());
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM credits.shop_activity_progress WHERE live"
            )
            .fetch_one(pool)
            .await
            .unwrap(),
            0
        );
        assert!(rx.try_recv().is_err());
        sqlx::query("DELETE FROM credits.alerts")
            .execute(pool)
            .await
            .unwrap();
    }
    task.abort();
    db.drop().await;
}
