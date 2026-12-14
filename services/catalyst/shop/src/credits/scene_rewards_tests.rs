//! Scene reward programs: the admin rules over a program, the calendar, and
//! a grant paid, answered again and refused against the scratch database
//! (`CATALYST_TEST_DATABASE_URL`; without it the database test skips).

use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{Map, Value, json};

use super::scene_rewards::*;
use crate::shared::authoritative_delegation::DelegationScope;

const DEPLOYER: &str = "0x00000000000000000000000000000000000000d1";
const OTHER: &str = "0x00000000000000000000000000000000000000d2";

#[derive(Clone, Default)]
struct Logs(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Logs {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn world_program() -> Program {
    let mut program = parse_new_program(
        &object(json!({
            "studioId": "0b5f1b1e-6a59-4c4f-9a3e-2f5d3c1b7e01",
            "name": "Daily quest",
            "world": "Quest.dcl.eth",
            "parcel": "0,-01",
            "deployers": [DEPLOYER.to_uppercase().replace("0X", "0x")],
            "creditsPerReward": 5,
            "ceilingCredits": 100,
        })),
        "0xadmin",
    )
    .unwrap();
    program.id = "p".into();
    program
}

fn genesis_program() -> Program {
    let mut program = world_program();
    program.world = GENESIS.into();
    program.requires_name = true;
    program
}

fn at(rfc3339: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(rfc3339)
        .unwrap()
        .with_timezone(&Utc)
}

#[test]
fn a_new_program_is_paused_canonical_and_refuses_unknown_fields() {
    let program = world_program();
    assert_eq!(program.world, "quest.dcl.eth");
    assert_eq!(program.base_parcel, "0,-1");
    assert_eq!(program.deployers, vec![DEPLOYER.to_string()]);
    assert_eq!(program.usd_cents_per_reward, 50);
    assert_eq!(program.ceiling_cents, 1000);
    assert_eq!((program.status.as_str(), program.revision), ("paused", 1));
    assert!(!program.requires_name);

    let body = |extra: Value| {
        let mut b = object(json!({
            "studioId": "0b5f1b1e-6a59-4c4f-9a3e-2f5d3c1b7e01", "name": "x", "world": "main",
            "parcel": "1,1", "creditsPerReward": 1, "ceilingCredits": 1,
        }));
        b.extend(object(extra));
        parse_new_program(&b, "0xadmin")
    };
    assert!(
        body(json!({})).unwrap().requires_name,
        "Genesis City requires a NAME by default"
    );
    for bad in [
        json!({ "status": "active" }),
        json!({ "world": "plain.eth" }),
        json!({ "ceilingCredits": 0 }),
        json!({ "creditsPerReward": 1001 }),
        json!({ "deployers": ["0x0000000000000000000000000000000000000000"] }),
        json!({ "calendar": { "start": "2026-12-01", "days": 24, "door": 1 } }),
    ] {
        assert!(
            matches!(body(bad.clone()), Err(ProgramError::Invalid(_))),
            "{bad}"
        );
    }
}

#[test]
fn an_update_bumps_the_revision_and_a_new_pin_pauses_and_clears_the_approval() {
    let mut program = genesis_program();
    program.denylist = vec![OTHER.into()];
    apply_approval(
        &mut program,
        &object(json!({
            "expectedRevision": 1, "parcel": "0,-1", "deployers": [DEPLOYER], "parcels": ["0,-1", "0,-2"],
            "denylist": [OTHER], "requiresName": true, "validatorProfile": VALIDATOR_PROFILE,
        })),
        "0xadmin",
        1,
    )
    .unwrap();
    assert!(program.approval_describes());
    assert_eq!(
        program.approval.as_ref().unwrap().parcels,
        vec!["0,-2", "0,-1"]
    );
    apply_status(
        &mut program,
        &object(json!({ "status": "active", "expectedRevision": 2 })),
    )
    .unwrap();
    assert_eq!((program.status.as_str(), program.revision), ("active", 3));

    // The same deployers in another case and a new name keep both.
    apply_update(
        &mut program,
        &object(json!({ "expectedRevision": 3, "name": "Renamed", "deployers": [DEPLOYER.to_uppercase().replace("0X", "0x")] })),
    )
    .unwrap();
    assert_eq!((program.status.as_str(), program.revision), ("active", 4));
    assert!(program.approval_describes());

    assert_eq!(
        apply_update(
            &mut program,
            &object(json!({ "expectedRevision": 3, "name": "Stale" }))
        ),
        Err(ProgramError::RevisionConflict(4))
    );
    apply_update(
        &mut program,
        &object(json!({ "expectedRevision": 4, "deployers": [DEPLOYER, OTHER] })),
    )
    .unwrap();
    assert_eq!(program.status, "paused");
    assert!(program.approval.is_none());
    assert_eq!(
        apply_status(
            &mut program,
            &object(json!({ "status": "active", "expectedRevision": 5 }))
        ),
        Err(ProgramError::GenesisApprovalRequired)
    );
    assert!(matches!(
        apply_update(
            &mut program,
            &object(json!({ "expectedRevision": 5, "status": "active" }))
        ),
        Err(ProgramError::Invalid(_))
    ));
}

#[test]
fn activation_needs_a_deployer_and_approval_needs_the_program_as_it_stands() {
    let mut program = world_program();
    program.deployers.clear();
    assert_eq!(
        apply_status(
            &mut program,
            &object(json!({ "status": "active", "expectedRevision": 1 }))
        ),
        Err(ProgramError::DeployersRequired)
    );
    let mut genesis = genesis_program();
    let approval = |deployers: Value| {
        object(json!({
            "expectedRevision": 1, "parcel": "0,-1", "deployers": deployers, "parcels": ["0,-1"],
            "denylist": [], "requiresName": true, "validatorProfile": VALIDATOR_PROFILE,
        }))
    };
    assert!(matches!(
        apply_approval(&mut genesis, &approval(json!([OTHER])), "a", 1),
        Err(ProgramError::Invalid(_))
    ));
    assert!(matches!(
        apply_approval(&mut program, &approval(json!([])), "a", 1),
        Err(ProgramError::Invalid(_))
    ));
    let mut body = approval(json!([DEPLOYER]));
    body.insert("sceneId".into(), json!("bafk"));
    assert!(matches!(
        apply_approval(&mut genesis, &body, "a", 1),
        Err(ProgramError::Invalid(_))
    ));
}

#[test]
fn a_calendar_door_is_payable_from_its_midnight_until_the_next_plus_grace() {
    let calendar = Calendar {
        start: NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
        days: 24,
        grace_seconds: 900,
    };
    let door = NaiveDate::from_ymd_opt(2026, 12, 5);
    assert_eq!(
        calendar_door(&calendar, "2026-12-05", at("2026-12-05T00:00:00Z")),
        door
    );
    assert_eq!(
        calendar_door(&calendar, "2026-12-05", at("2026-12-06T00:14:59Z")),
        door
    );
    assert_eq!(
        calendar_door(&calendar, "2026-12-05", at("2026-12-06T00:15:00Z")),
        None
    );
    assert_eq!(
        calendar_door(&calendar, "2026-12-05", at("2026-12-04T23:59:59Z")),
        None
    );
    assert_eq!(
        calendar_door(&calendar, "2026-12-25", at("2026-12-25T10:00:00Z")),
        None
    );
    assert_eq!(
        calendar_door(&calendar, "2026-12-5", at("2026-12-05T10:00:00Z")),
        None
    );
}

#[test]
fn the_wallet_digest_ignores_order_case_and_repeats() {
    let a = wallet_set_digest(&[DEPLOYER.into(), OTHER.into()]);
    let b = wallet_set_digest(&[
        OTHER.to_uppercase().replace("0X", "0x"),
        DEPLOYER.into(),
        DEPLOYER.into(),
    ]);
    assert_eq!(a, b);
    assert_eq!(GrantRefusal::NotAuthorized.status(), 403);
    assert_eq!(GrantRefusal::BudgetExhausted.code(), "BUDGET_EXHAUSTED");
}

/// A world scene row: entity, deployer, base, parcels, published here.
type SceneRow = (String, String, Option<String>, Vec<String>, bool);

/// Evidence as the tests set it: a world's scene read from its table (as
/// the worlds core reads it), the rest as each test says.
#[derive(Default)]
struct Evidence {
    genesis: std::sync::Mutex<Option<SceneSeen>>,
    roles: std::sync::Mutex<Vec<String>>,
    names: std::sync::Mutex<std::collections::HashMap<String, Vec<NameToken>>>,
    unknown: std::sync::atomic::AtomicBool,
}

impl Evidence {
    fn known(&self) -> Result<(), EvidenceUnknown> {
        if self.unknown.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(EvidenceUnknown("the test's index is not current".into()));
        }
        Ok(())
    }

    fn hold(&self, wallet: &str, tokens: &[&str]) {
        self.names.lock().unwrap().insert(
            wallet.into(),
            tokens
                .iter()
                .map(|t| NameToken {
                    contract: NAMES.into(),
                    token_id: (*t).into(),
                })
                .collect(),
        );
    }
}

const NAMES: &str = "0x2a187453064356c898cae034eaed119e1663acb8";

#[async_trait::async_trait]
impl SceneEvidence for Evidence {
    async fn world_scene(
        &self,
        conn: &mut sqlx::PgConnection,
        world: &str,
        parcel: &str,
    ) -> Result<Option<SceneSeen>, EvidenceUnknown> {
        let row: Option<SceneRow> = sqlx::query_as(
            "SELECT entity_id, lower(deployer), entity->'metadata'->'scene'->>'base', parcels, mirror_source IS NULL \
             FROM worlds.world_scenes WHERE world_name = $1 AND $2 = ANY(parcels) ORDER BY created_at DESC LIMIT 1",
        )
        .bind(world)
        .bind(parcel)
        .fetch_optional(conn)
        .await
        .map_err(|e| EvidenceUnknown(e.to_string()))?;
        Ok(
            row.map(|(scene_id, deployer, base, parcels, local)| SceneSeen {
                scene_id,
                deployer,
                base,
                parcels,
                local,
            }),
        )
    }

    async fn genesis_scene(
        &self,
        _conn: &mut sqlx::PgConnection,
        _parcel: &str,
    ) -> Result<Option<SceneSeen>, EvidenceUnknown> {
        Ok(self.genesis.lock().unwrap().clone())
    }

    async fn world_role(
        &self,
        _conn: &mut sqlx::PgConnection,
        _world: &str,
        wallet: &str,
    ) -> Result<bool, EvidenceUnknown> {
        self.known()?;
        Ok(self.roles.lock().unwrap().iter().any(|r| r == wallet))
    }

    async fn land_role(
        &self,
        _conn: &mut sqlx::PgConnection,
        parcels: &[(i32, i32)],
        wallet: &str,
        lookback: chrono::Duration,
    ) -> Result<bool, EvidenceUnknown> {
        self.known()?;
        assert_eq!(lookback, chrono::Duration::minutes(5));
        assert_eq!(parcels, [(10, 10), (10, 11)], "the approved footprint");
        Ok(self.roles.lock().unwrap().iter().any(|r| r == wallet))
    }

    async fn held_names(
        &self,
        _conn: &mut sqlx::PgConnection,
        wallet: &str,
    ) -> Result<HeldNames, EvidenceUnknown> {
        self.known()?;
        Ok(HeldNames {
            tokens: self
                .names
                .lock()
                .unwrap()
                .get(wallet)
                .cloned()
                .unwrap_or_default(),
            observed_block: Some(21_000_000),
        })
    }
}

/// A funded studio and its credits state over `pool`, scene rewards on.
async fn reward_state(pool: &sqlx::PgPool) -> (super::SharedState, String) {
    let mut state = super::tests::grant_state(pool.clone(), Some(10_000));
    std::sync::Arc::get_mut(&mut state)
        .unwrap()
        .settings
        .scene_rewards_enabled = true;
    let studio: String = sqlx::query_scalar(
        "INSERT INTO credits.studios (name, created_by) VALUES ($1, 'test') RETURNING id::text",
    )
    .bind(format!("scene-rewards-{}", uuid::Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO credits.studio_budget_entries (studio_id, usd_cents, kind, created_by) VALUES ($1::uuid, 1000, 'deposit', 'test')")
        .bind(&studio)
        .execute(pool)
        .await
        .unwrap();
    (state, studio)
}

/// Prepares and pays as the grant route does.
async fn pay(credits: &super::store::Credits, ask: GrantAsk) -> Result<Paid, GrantRefusal> {
    match credits.prepare_scene_reward(ask, true, Utc::now()).await? {
        Prepare::Answered(paid) => Ok(paid),
        Prepare::Ready(prepared) => credits.pay_scene_reward(&prepared).await,
    }
}

/// A world with one scene a program's deployer published at `0,0`, and an
/// active program there that requires a NAME and lets a player earn five
/// rewards a day.
async fn named_world_program(
    pool: &sqlx::PgPool,
    credits: &super::store::Credits,
    studio: &str,
) -> (String, String) {
    let world = format!(
        "n{}.dcl.eth",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    );
    sqlx::query("INSERT INTO worlds.worlds (name) VALUES ($1)")
        .bind(&world)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size) \
         VALUES ($1, 'bafknamed', '[]', $2, $3, ARRAY['0,0'], 1)",
    )
    .bind(&world)
    .bind(json!({ "metadata": { "scene": { "base": "0,0", "parcels": ["0,0"] } } }))
    .bind(DEPLOYER)
    .execute(pool)
    .await
    .unwrap();
    let program = parse_new_program(
        &object(json!({
            "studioId": studio, "name": "Named", "world": world, "parcel": "0,0", "deployers": [DEPLOYER],
            "creditsPerReward": 1, "ceilingCredits": 100, "requiresName": true, "playerDailyLimit": 5,
        })),
        "0xadmin",
    )
    .unwrap();
    let program = credits.create_scene_reward_program(&program).await.unwrap();
    credits
        .change_scene_reward_program(&program.id, "0xadmin", |p| {
            apply_status(
                p,
                &object(json!({ "status": "active", "expectedRevision": 1 })),
            )
        })
        .await
        .unwrap();
    (program.id, world)
}

fn world_ask(program: &str, world: &str, outcome: &str, recipient: &str) -> GrantAsk {
    GrantAsk {
        program_id: program.into(),
        claim: DelegationScope {
            world: world.into(),
            scene_id: "bafknamed".into(),
            parcel: "0,0".into(),
        },
        recipient: recipient.into(),
        outcome_id: outcome.into(),
        recipient_connected: true,
    }
}

#[tokio::test]
async fn missing_name_and_private_flags_have_the_public_grant_responses() {
    let logs = Logs::default();
    // With one live dispatcher, tracing caches first-use interest from the
    // calling thread. Keep a second alive so concurrent tests registering
    // callsites without our thread-local subscriber cannot disable them.
    let _other_dispatch = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::new());
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .json()
            .with_writer(logs.clone())
            .finish(),
    );
    let Some(pool) = crate::db::scratch::pool(8).await else {
        return;
    };
    let (mut state, studio) = reward_state(&pool).await;
    let root = crate::auth::wallet::Wallet::random().unwrap();
    std::sync::Arc::get_mut(&mut state)
        .unwrap()
        .settings
        .scene_rewards_trusted_roots = vec![root.address()];
    let credits = &state.credits;
    let evidence = std::sync::Arc::new(Evidence::default());
    credits.attach_scene_evidence(evidence.clone());
    let (program, world) = named_world_program(&pool, credits, &studio).await;
    let player = "0x00000000000000000000000000000000000000f1";
    let app = super::tests::app(state.clone());
    let path = format!("/credits/scene-rewards/programs/{program}/grants");
    // A parallel test can reach the refusal callsite without a subscriber
    // before this test does. Exercise that registration order explicitly.
    {
        use tracing::instrument::WithSubscriber as _;

        let (status, _, _) =
            crate::outfits::testkit::send(&app, "POST", &path, axum::http::HeaderMap::new(), None)
                .with_subscriber(tracing::Dispatch::none())
                .await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN);
    }
    let scope = world_ask(&program, &world, "o1", player).claim;
    let request = |outcome: &str, recipient: &str| {
        let body =
            json!({ "recipient": recipient, "outcomeId": outcome, "recipientConnected": true });
        let headers = delegated_grant_headers(&root, &scope, &path, &body);
        let (app, path) = (app.clone(), path.clone());
        async move { crate::outfits::testkit::send(&app, "POST", &path, headers, Some(body)).await }
    };
    let (status, _, response) = request("o1", player).await;
    assert_eq!(status, axum::http::StatusCode::CONFLICT);
    assert_eq!(
        response,
        json!({ "ok": false, "code": "REQUIREMENT_NOT_MET" })
    );

    evidence.hold(player, &["51", "52"]);
    sqlx::query("INSERT INTO credits.wallet_flags (address, source) VALUES ($1, 'test')")
        .bind(player)
        .execute(&pool)
        .await
        .unwrap();
    let (status, _, flagged) = request("o1", player).await;
    assert_eq!(status, axum::http::StatusCode::CONFLICT);
    assert_eq!(
        flagged,
        json!({ "ok": false, "code": "RECIPIENT_NOT_ELIGIBLE" })
    );
    let (_, _, deployer) = request("o1", DEPLOYER).await;
    assert_eq!(
        flagged, deployer,
        "private reasons never enter the response"
    );
    let mut refusal_bytes = Vec::new();
    for recipient in [player, DEPLOYER] {
        let body = json!({ "recipient": recipient, "outcomeId": "o1", "recipientConnected": true });
        let headers = delegated_grant_headers(&root, &scope, &path, &body);
        let (_, _, bytes) = crate::outfits::testkit::send_raw(
            &app,
            "POST",
            &path,
            headers,
            Some((body.to_string().into_bytes(), "application/json")),
        )
        .await;
        refusal_bytes.push(bytes);
    }
    assert_eq!(refusal_bytes[0], refusal_bytes[1]);
    evidence.roles.lock().unwrap().push(OTHER.into());
    let (_, _, controller) = request("o1", OTHER).await;
    assert_eq!(flagged, controller);
    evidence.roles.lock().unwrap().clear();
    credits
        .change_scene_reward_program(&program, "0xadmin", |p| {
            let body = object(json!({ "expectedRevision": p.revision, "denylist": [OTHER] }));
            apply_update(p, &body)
        })
        .await
        .unwrap();
    let (_, _, denied) = request("o1", OTHER).await;
    assert_eq!(flagged, denied);
    let writes: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM credits.scene_reward_receipts WHERE program_id = $1::uuid), \
                (SELECT count(*) FROM credits.ledger WHERE address = $2 AND kind = 'grant'), \
                (SELECT count(*) FROM credits.studio_budget_entries WHERE studio_id = $3::uuid AND kind = 'grant'), \
                (SELECT count(*) FROM credits.scene_reward_name_days WHERE program_id = $1::uuid)"
    ).bind(&program).bind(player).bind(&studio).fetch_one(&pool).await.unwrap();
    assert_eq!(writes, (0, 0, 0, 0));
    assert_eq!(
        credits
            .scene_reward_program(&program)
            .await
            .unwrap()
            .unwrap()
            .issued_cents,
        0
    );

    // An exhausted studio answers alike for flagged and unflagged players.
    sqlx::query(
        "DELETE FROM credits.studio_budget_entries WHERE studio_id = $1::uuid AND kind = 'deposit'",
    )
    .bind(&studio)
    .execute(&pool)
    .await
    .unwrap();
    let other = "0x00000000000000000000000000000000000000f2";
    evidence.hold(other, &["53"]);
    for recipient in [player, other] {
        let (_, _, response) = request("o2", recipient).await;
        assert_eq!(response, json!({ "ok": false, "code": "BUDGET_EXHAUSTED" }));
    }
    sqlx::query("INSERT INTO credits.studio_budget_entries (studio_id, usd_cents, kind, created_by) VALUES ($1::uuid, 1000, 'deposit', 'test')")
        .bind(&studio).execute(&pool).await.unwrap();
    let (_, _, paid) = request("o1", other).await;
    assert_eq!(paid["ok"], true);
    evidence.hold(other, &["53", "54"]);
    credits
        .change_scene_reward_program(&program, "0xadmin", |p| {
            let body = object(json!({ "expectedRevision": p.revision, "dailyLimit": 1 }));
            apply_update(p, &body)
        })
        .await
        .unwrap();
    for recipient in [player, other] {
        let (_, _, response) = request("o2", recipient).await;
        assert_eq!(
            response,
            json!({ "ok": false, "code": "PROGRAM_CAP_REACHED" })
        );
    }
    sqlx::query("INSERT INTO credits.wallet_flags (address, source) VALUES ($1, 'test')")
        .bind(other)
        .execute(&pool)
        .await
        .unwrap();
    let (_, _, replay) = request("o1", other).await;
    assert_eq!(replay["replayed"], true);
    assert_eq!(replay["receiptId"], paid["receiptId"]);

    for cap in [
        json!({ "playerDailyLimit": 1 }),
        json!({ "playerDailyLimit": 5, "playerTotalLimit": 1 }),
    ] {
        credits
            .change_scene_reward_program(&program, "0xadmin", |p| {
                let mut body = object(cap);
                body.insert("expectedRevision".into(), json!(p.revision));
                body.insert("dailyLimit".into(), Value::Null);
                apply_update(p, &body)
            })
            .await
            .unwrap();
        let (_, _, response) = request("o2", other).await;
        assert_eq!(
            response,
            json!({ "ok": false, "code": "PLAYER_CAP_REACHED" })
        );
    }

    let disconnected =
        json!({ "recipient": player, "outcomeId": "o3", "recipientConnected": false });
    let headers = delegated_grant_headers(&root, &scope, &path, &disconnected);
    let (_, _, response) =
        crate::outfits::testkit::send(&app, "POST", &path, headers, Some(disconnected)).await;
    assert_eq!(
        response,
        json!({ "ok": false, "code": "RECIPIENT_NOT_CONNECTED" })
    );

    let body = json!({ "recipient": player, "outcomeId": "o3", "recipientConnected": true });
    let (status, _, _) = crate::outfits::testkit::send(
        &app,
        "POST",
        &path,
        axum::http::HeaderMap::new(),
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::FORBIDDEN);
    let mut headers = delegated_grant_headers(&root, &scope, &path, &body);
    headers.insert("x-authoritative-scope", "invalid-claim".parse().unwrap());
    let (status, _, _) =
        crate::outfits::testkit::send(&app, "POST", &path, headers, Some(body)).await;
    assert_eq!(status, axum::http::StatusCode::FORBIDDEN);
    let (status, _, _) = crate::outfits::testkit::send_raw(
        &app,
        "POST",
        &path,
        axum::http::HeaderMap::new(),
        Some((vec![b' '; MAX_GRANT_BODY_BYTES + 1], "application/json")),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::PAYLOAD_TOO_LARGE);

    let lines = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    let refusals: Vec<Value> = lines
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|line| line["fields"]["message"] == "scene reward refused")
        .map(|line| line["fields"].clone())
        .collect();
    for (code, reason, recipient, outcome) in [
        ("REQUIREMENT_NOT_MET", "REQUIREMENT_NOT_MET", player, "o1"),
        ("RECIPIENT_NOT_ELIGIBLE", "wallet_flag", player, "o1"),
        ("RECIPIENT_NOT_ELIGIBLE", "program_deployer", DEPLOYER, "o1"),
        ("RECIPIENT_NOT_ELIGIBLE", "program_denylist", OTHER, "o1"),
        ("RECIPIENT_NOT_ELIGIBLE", "location_controller", OTHER, "o1"),
        ("BUDGET_EXHAUSTED", "BUDGET_EXHAUSTED", player, "o2"),
        ("PROGRAM_CAP_REACHED", "PROGRAM_CAP_REACHED", player, "o2"),
        ("PLAYER_CAP_REACHED", "PLAYER_CAP_REACHED", other, "o2"),
        (
            "RECIPIENT_NOT_CONNECTED",
            "RECIPIENT_NOT_CONNECTED",
            player,
            "o3",
        ),
        ("NOT_AUTHORIZED", "signature_invalid", player, "o3"),
        ("NOT_AUTHORIZED", "scope header is not base64", player, "o3"),
        ("INVALID_REQUEST", "body_too_large", "", ""),
    ] {
        assert!(
            refusals.iter().any(|line| line["program_id"] == program
                && line["outcome_id"] == outcome
                && line["recipient"] == recipient
                && line["code"] == code
                && line["reason"] == reason),
            "missing {reason}: {refusals:?}"
        );
    }
    assert!(!lines.contains("invalid-claim"));
    assert!(!lines.contains("x-identity"));
}

/// One NAME pays one reward of a program a UTC day, whoever holds it: the
/// holder's second reward and the wallet it passes to are refused until
/// another NAME is held; the receipt keeps the token. A controller of the
/// world is never paid, unknown evidence neither pays nor refuses, and a
/// node without evidence pays nothing new.
#[tokio::test]
async fn a_name_pays_once_a_day_and_controllers_and_unknown_evidence_are_not_paid() {
    let Some(pool) = crate::db::scratch::pool(8).await else {
        return;
    };
    let (state, studio) = reward_state(&pool).await;
    let credits = &state.credits;
    let (program, world) = named_world_program(&pool, credits, &studio).await;
    let ask = |outcome: &str, recipient: &str| world_ask(&program, &world, outcome, recipient);
    let (alice, bob) = (
        "0x00000000000000000000000000000000000000b1",
        "0x00000000000000000000000000000000000000b2",
    );
    assert_eq!(
        pay(credits, ask("o1", alice)).await,
        Err(GrantRefusal::NotAvailable)
    );

    let evidence = std::sync::Arc::new(Evidence::default());
    credits.attach_scene_evidence(evidence.clone());
    assert_eq!(
        pay(credits, ask("o1", alice))
            .await
            .map_err(GrantRefusal::code),
        Err("REQUIREMENT_NOT_MET"),
        "no NAME held"
    );
    evidence.hold(alice, &["7"]);
    let first = pay(credits, ask("o1", alice)).await.unwrap();
    assert!(!first.replayed);
    assert_eq!(
        pay(credits, ask("o1", alice)).await.unwrap(),
        Paid {
            replayed: true,
            ..first.clone()
        }
    );
    assert_eq!(
        pay(credits, ask("o2", alice)).await,
        Err(GrantRefusal::PlayerCapReached),
        "the only NAME already paid today"
    );
    evidence.hold(alice, &[]);
    evidence.hold(bob, &["7"]);
    assert_eq!(
        pay(credits, ask("o3", bob)).await,
        Err(GrantRefusal::PlayerCapReached),
        "the NAME passed to another wallet pays nothing more today"
    );
    evidence.hold(bob, &["7", "9"]);
    assert!(!pay(credits, ask("o3", bob)).await.unwrap().replayed);

    let carol = "0x00000000000000000000000000000000000000b3";
    let many: Vec<String> = (0..=MAX_NAME_CANDIDATES).map(|i| i.to_string()).collect();
    evidence.hold(carol, &many.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(
        pay(credits, ask("o4", carol)).await,
        Err(GrantRefusal::Unavailable),
        "a bounded incomplete NAME check cannot declare a player ineligible"
    );
    evidence.hold(carol, &["11"]);
    evidence.roles.lock().unwrap().push(carol.into());
    assert_eq!(
        pay(credits, ask("o4", carol)).await,
        Err(GrantRefusal::RecipientNotEligible),
        "the world's owner or a permission holder"
    );
    evidence.roles.lock().unwrap().clear();
    evidence
        .unknown
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        pay(credits, ask("o4", carol)).await,
        Err(GrantRefusal::Unavailable)
    );
    assert_eq!(
        pay(credits, ask("o1", alice)).await.unwrap(),
        Paid {
            replayed: true,
            ..first
        },
        "a paid reward is answered again whatever the evidence"
    );

    let (receipts, total) = credits
        .scene_reward_receipts(&program, 50, 0)
        .await
        .unwrap();
    assert_eq!(total, 2);
    let tokens: std::collections::BTreeSet<_> = receipts
        .iter()
        .map(|r| {
            (
                r["recipient"].as_str().unwrap().to_string(),
                r["nameTokenId"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        tokens,
        [
            (alice.to_string(), "7".to_string()),
            (bob.to_string(), "9".to_string())
        ]
        .into(),
    );
    assert!(receipts.iter().all(|r| r["observedBlock"] == 21_000_000));
    let days: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM credits.scene_reward_name_days WHERE program_id = $1::uuid",
    )
    .bind(&program)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(days, 2);
}

/// A Genesis City program pays the scene its deployer published over
/// exactly the approved footprint, and nobody holding a LAND role there.
#[tokio::test]
async fn a_genesis_grant_needs_the_approved_footprint_and_no_land_role() {
    let Some(pool) = crate::db::scratch::pool(8).await else {
        return;
    };
    let (state, studio) = reward_state(&pool).await;
    let credits = &state.credits;
    let evidence = std::sync::Arc::new(Evidence::default());
    credits.attach_scene_evidence(evidence.clone());
    let program = parse_new_program(
        &object(json!({
            "studioId": studio, "name": "Plaza", "world": "main", "parcel": "10,10", "deployers": [DEPLOYER],
            "creditsPerReward": 1, "ceilingCredits": 100,
        })),
        "0xadmin",
    )
    .unwrap();
    let id = credits
        .create_scene_reward_program(&program)
        .await
        .unwrap()
        .id;
    credits
        .change_scene_reward_program(&id, "0xadmin", |p| {
            apply_approval(
                p,
                &object(json!({
                    "expectedRevision": 1, "parcel": "10,10", "deployers": [DEPLOYER],
                    "parcels": ["10,10", "10,11"], "denylist": [], "requiresName": true,
                    "validatorProfile": VALIDATOR_PROFILE,
                })),
                "0xadmin",
                1,
            )?;
            apply_status(
                p,
                &object(json!({ "status": "active", "expectedRevision": 2 })),
            )
        })
        .await
        .unwrap();
    let scene = |id: &str, parcels: &[&str]| SceneSeen {
        scene_id: id.into(),
        deployer: DEPLOYER.into(),
        base: Some("10,10".into()),
        parcels: parcels.iter().map(|p| (*p).to_string()).collect(),
        local: true,
    };
    let player = "0x00000000000000000000000000000000000000c1";
    let lord = "0x00000000000000000000000000000000000000c2";
    evidence.hold(player, &["21"]);
    evidence.hold(lord, &["22"]);
    let ask = |scene: &str, recipient: &str| GrantAsk {
        program_id: id.clone(),
        claim: DelegationScope {
            world: "main".into(),
            scene_id: scene.into(),
            parcel: "10,10".into(),
        },
        recipient: recipient.into(),
        outcome_id: "door".into(),
        recipient_connected: true,
    };
    *evidence.genesis.lock().unwrap() = Some(scene("bafkplaza", &["10,10"]));
    assert_eq!(
        pay(credits, ask("bafkplaza", player)).await,
        Err(GrantRefusal::NotAvailable),
        "a footprint other than the approved one"
    );
    *evidence.genesis.lock().unwrap() = Some(scene("bafkplaza", &["10,11", "10,10"]));
    assert_eq!(
        pay(credits, ask("bafkold", player)).await,
        Err(GrantRefusal::NotAvailable),
        "a scene replaced since"
    );
    evidence.roles.lock().unwrap().push(lord.into());
    assert_eq!(
        pay(credits, ask("bafkplaza", lord)).await,
        Err(GrantRefusal::RecipientNotEligible)
    );
    evidence
        .unknown
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        pay(credits, ask("bafkplaza", player)).await,
        Err(GrantRefusal::Unavailable)
    );
    let writes: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM credits.scene_reward_receipts WHERE program_id = $1::uuid), \
                (SELECT count(*) FROM credits.ledger WHERE address = $2 AND kind = 'grant'), \
                (SELECT count(*) FROM credits.studio_budget_entries WHERE studio_id = $3::uuid AND kind = 'grant')",
    )
    .bind(&id)
    .bind(player)
    .bind(&studio)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        writes,
        (0, 0, 0),
        "unknown LAND evidence writes no reward state"
    );
    assert_eq!(
        credits
            .scene_reward_program(&id)
            .await
            .unwrap()
            .unwrap()
            .issued_cents,
        0
    );
    evidence
        .unknown
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let paid = pay(credits, ask("bafkplaza", player)).await.unwrap();
    assert!(!paid.replayed);
    *evidence.genesis.lock().unwrap() = None;
    assert_eq!(
        pay(credits, ask("bafkplaza", player)).await.unwrap(),
        Paid {
            replayed: true,
            ..paid
        },
        "the paid scene is answered again even once it is gone"
    );
}

/// A grant on a pool of one connection finishes: the evidence reads under
/// the locks run on the grant's own transaction.
#[tokio::test]
async fn a_grant_on_a_single_connection_pool_does_not_wait_on_itself() {
    let Some(pool) = crate::db::scratch::pool(1).await else {
        return;
    };
    let (state, studio) = reward_state(&pool).await;
    let credits = &state.credits;
    let evidence = std::sync::Arc::new(Evidence::default());
    credits.attach_scene_evidence(evidence.clone());
    let (program, world) = named_world_program(&pool, credits, &studio).await;
    let player = "0x00000000000000000000000000000000000000e1";
    evidence.hold(player, &["31"]);
    let paid = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        pay(credits, world_ask(&program, &world, "o1", player)),
    )
    .await
    .expect("a grant on one connection never waits on a second");
    assert!(!paid.unwrap().replayed);
}

/// A world program pays once per outcome and player, answers a retry with
/// the same receipt, stops at the ceiling, and refuses a replaced scene.
#[tokio::test]
async fn a_world_grant_is_paid_once_and_bounded_by_the_ceiling() {
    let Some(pool) = crate::db::scratch::pool(8).await else {
        return;
    };
    let mut state = super::tests::grant_state(pool.clone(), Some(10_000));
    let root = crate::auth::wallet::Wallet::random().unwrap();
    let settings = &mut std::sync::Arc::get_mut(&mut state).unwrap().settings;
    settings.scene_rewards_enabled = true;
    settings.scene_rewards_trusted_roots = vec![root.address()];
    let credits = &state.credits;
    credits.attach_scene_evidence(std::sync::Arc::new(Evidence::default()));
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let world = format!("q{}.dcl.eth", &suffix[..12]);
    let studio: String = sqlx::query_scalar(
        "INSERT INTO credits.studios (name, created_by) VALUES ($1, 'test') RETURNING id::text",
    )
    .bind(format!("scene-rewards-{suffix}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO credits.studio_budget_entries (studio_id, usd_cents, kind, created_by) VALUES ($1::uuid, 1000, 'deposit', 'test')")
        .bind(&studio)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO worlds.worlds (name) VALUES ($1)")
        .bind(&world)
        .execute(&pool)
        .await
        .unwrap();
    let deploy = |entity: &'static str, deployer: &'static str| {
        let (pool, world) = (pool.clone(), world.clone());
        async move {
            sqlx::query("DELETE FROM worlds.world_scenes WHERE world_name = $1")
                .bind(&world)
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size) \
                 VALUES ($1, $2, '[]', $3, $4, ARRAY['0,0','0,1'], 1)",
            )
            .bind(&world)
            .bind(entity)
            .bind(json!({ "metadata": { "scene": { "base": "0,0", "parcels": ["0,0", "0,1"] } } }))
            .bind(deployer)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    deploy("bafkscene1", DEPLOYER).await;

    let mut program = parse_new_program(
        &object(json!({
            "studioId": studio, "name": "Quest", "world": world, "parcel": "0,0", "deployers": [DEPLOYER],
            "creditsPerReward": 4, "ceilingCredits": 8,
        })),
        "0xadmin",
    )
    .unwrap();
    program = credits.create_scene_reward_program(&program).await.unwrap();
    let id = program.id.clone();
    let ask = |scene: &str, outcome: &str, recipient: &str| GrantAsk {
        program_id: id.clone(),
        claim: DelegationScope {
            world: world.clone(),
            scene_id: scene.into(),
            parcel: "0,0".into(),
        },
        recipient: recipient.into(),
        outcome_id: outcome.into(),
        recipient_connected: true,
    };
    let now = Utc::now();
    let grant = |a: GrantAsk, enabled: bool| async move {
        match credits.prepare_scene_reward(a, enabled, now).await? {
            Prepare::Answered(paid) => Ok(paid),
            Prepare::Ready(prepared) => credits.pay_scene_reward(&prepared).await,
        }
    };
    let player = "0x00000000000000000000000000000000000000a1";

    assert_eq!(
        grant(ask("bafkscene1", "o1", player), true).await,
        Err(GrantRefusal::ProgramPaused)
    );
    credits
        .change_scene_reward_program(&id, "0xadmin", |p| {
            apply_status(
                p,
                &object(json!({ "status": "active", "expectedRevision": 1 })),
            )
        })
        .await
        .unwrap();
    assert_eq!(
        grant(ask("bafkscene1", "o1", player), false).await,
        Err(GrantRefusal::NotAvailable)
    );
    assert_eq!(
        grant(ask("bafkother", "o1", player), true).await,
        Err(GrantRefusal::NotAvailable)
    );
    let mut moved = ask("bafkscene1", "o1", player);
    moved.claim.parcel = "0,1".into();
    assert_eq!(grant(moved, true).await, Err(GrantRefusal::NotAuthorized));
    assert_eq!(
        grant(ask("bafkscene1", "o1", DEPLOYER), true).await,
        Err(GrantRefusal::RecipientNotEligible)
    );

    // Exercise the actual HTTP authentication and grant path with a freshly
    // minted authoritative claim and the exact request body hash.
    let app = super::tests::app(state.clone()).nest("/shop-api", super::shop_router(state.clone()));
    let body = json!({ "recipient": player, "outcomeId": "o1", "recipientConnected": true });
    let scope = ask("bafkscene1", "o1", player).claim;
    let path = format!("/credits/scene-rewards/programs/{id}/grants");
    let legacy = delegated_grant_headers_with_legacy(&root, &scope, &path, &body, true);
    let (status, _, refused) =
        crate::outfits::testkit::send(&app, "POST", &path, legacy, Some(body.clone())).await;
    assert_eq!(status, axum::http::StatusCode::FORBIDDEN);
    assert_eq!(refused["code"], "NOT_AUTHORIZED");
    let headers = delegated_grant_headers(&root, &scope, &path, &body);
    let mut changed = body.clone();
    changed["recipient"] = json!("0x00000000000000000000000000000000000000a9");
    let (status, _, response) =
        crate::outfits::testkit::send(&app, "POST", &path, headers.clone(), Some(changed)).await;
    assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{response}");
    let (status, _, response) =
        crate::outfits::testkit::send(&app, "POST", &path, headers, Some(body.clone())).await;
    assert_eq!(status, axum::http::StatusCode::CREATED, "{response}");
    let paid = Paid {
        replayed: response["replayed"].as_bool().unwrap(),
        receipt_id: response["receiptId"].as_str().unwrap().into(),
        usd_cents: response["usdCents"].as_i64().unwrap(),
    };
    let alias = format!("/shop-api/scene-rewards/programs/{id}/grants");
    let headers = delegated_grant_headers(&root, &scope, &alias, &body);
    let (status, _, response) =
        crate::outfits::testkit::send(&app, "POST", &alias, headers, Some(body)).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{response}");
    assert_eq!(response["receiptId"], paid.receipt_id);
    assert_eq!(response["replayed"], true);
    assert!(!paid.replayed);
    assert_eq!(paid.usd_cents, 40);
    let again = grant(ask("bafkscene1", "o1", player), false).await.unwrap();
    assert_eq!(
        (again.replayed, again.receipt_id.as_str()),
        (true, paid.receipt_id.as_str())
    );
    assert_eq!(
        grant(ask("bafkscene1", "o2", player), true).await,
        Err(GrantRefusal::PlayerCapReached)
    );

    // A redeploy by a named deployer answers the receipt; one by another wallet is refused.
    deploy("bafkscene2", DEPLOYER).await;
    assert_eq!(
        grant(ask("bafkscene2", "o1", player), true)
            .await
            .unwrap()
            .receipt_id,
        paid.receipt_id
    );
    let second = "0x00000000000000000000000000000000000000a2";
    assert!(
        !grant(ask("bafkscene2", "o1", second), true)
            .await
            .unwrap()
            .replayed
    );
    let third = "0x00000000000000000000000000000000000000a3";
    assert_eq!(
        grant(ask("bafkscene2", "o1", third), true).await,
        Err(GrantRefusal::BudgetExhausted)
    );
    deploy("bafkscene3", OTHER).await;
    assert_eq!(
        grant(ask("bafkscene3", "o1", third), true).await,
        Err(GrantRefusal::NotAuthorized)
    );

    let program = credits.scene_reward_program(&id).await.unwrap().unwrap();
    assert_eq!(program.issued_cents, 80);
    let balance: i64 = sqlx::query_scalar("SELECT sum(usd_cents)::bigint FROM credits.studio_budget_entries WHERE studio_id = $1::uuid")
        .bind(&studio)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(balance, 920);
    let (receipts, total) = credits.scene_reward_receipts(&id, 50, 0).await.unwrap();
    assert_eq!(total, 2);
    assert_eq!(receipts[1]["paidAt"]["sceneId"], "bafkscene1");
}

/// Both writes use this test's database, including the deliberately failing
/// audit trigger. A missing audit record must never leave a changed program.
#[tokio::test]
async fn program_writes_and_their_audit_records_commit_together() {
    let Some(db) = crate::market::tests::support::OwnDb::create("scene_reward_audit").await else {
        return;
    };
    let pool = &db.pool;
    let credits = super::store::Credits::new(pool.clone());
    let mut program = world_program();
    sqlx::query("INSERT INTO credits.studios (id, name, created_by) VALUES ($1::uuid, 'audit-test', 'setup')")
        .bind(&program.studio_id).execute(pool).await.unwrap();
    program = credits.create_scene_reward_program(&program).await.unwrap();
    credits
        .change_scene_reward_program(&program.id, "token:operator", |p| {
            apply_status(
                p,
                &object(json!({ "status": "active", "expectedRevision": 1 })),
            )
        })
        .await
        .unwrap();
    let records: Vec<(String, String)> = sqlx::query_as(
        "SELECT actor, action FROM ops.admin_audit WHERE domain = 'credits' AND target = $1 ORDER BY id"
    ).bind(&program.id).fetch_all(pool).await.unwrap();
    assert_eq!(
        records,
        vec![
            ("0xadmin".into(), "scene_reward.program.create".into()),
            (
                "token:operator".into(),
                "scene_reward.program.change".into()
            ),
        ]
    );
    sqlx::raw_sql(
        "CREATE FUNCTION public.refuse_scene_audit() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN RAISE EXCEPTION 'audit unavailable'; END $$;
        CREATE TRIGGER refuse_scene_audit BEFORE INSERT ON ops.admin_audit
        FOR EACH ROW EXECUTE FUNCTION public.refuse_scene_audit();",
    )
    .execute(pool)
    .await
    .unwrap();
    assert!(
        credits
            .change_scene_reward_program(&program.id, "token:operator", |p| {
                apply_status(
                    p,
                    &object(json!({ "status": "paused", "expectedRevision": 2 })),
                )
            })
            .await
            .is_err()
    );
    let unchanged = credits
        .scene_reward_program(&program.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(unchanged.status, "active");
    assert_eq!(unchanged.revision, 2);
    program.name = "must-not-exist".into();
    assert!(credits.create_scene_reward_program(&program).await.is_err());
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM credits.scene_reward_programs WHERE name = 'must-not-exist'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(count, 0);
    db.drop().await;
}

fn delegated_grant_headers(
    root: &crate::auth::wallet::Wallet,
    scope: &DelegationScope,
    path: &str,
    body: &Value,
) -> axum::http::HeaderMap {
    delegated_grant_headers_with_legacy(root, scope, path, body, false)
}

fn delegated_grant_headers_with_legacy(
    root: &crate::auth::wallet::Wallet,
    scope: &DelegationScope,
    path: &str,
    body: &Value,
    legacy: bool,
) -> axum::http::HeaderMap {
    use crate::shared::authoritative_delegation::mint_credits_envelope;
    use crate::shared::signed_fetch::{
        AUTH_CHAIN_HEADER_PREFIX, AUTH_METADATA_HEADER, AUTH_TIMESTAMP_HEADER, build_payload_v6,
    };
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use sha2::{Digest as _, Sha256};
    let encoded = mint_credits_envelope(
        root,
        scope,
        "wire-test",
        std::time::Duration::from_secs(900),
        Utc::now(),
    )
    .unwrap();
    let envelope: Value = serde_json::from_slice(&STANDARD.decode(encoded).unwrap()).unwrap();
    let ephemeral = crate::auth::wallet::Wallet::from_hex(
        envelope["ephemeral"]["privateKey"].as_str().unwrap(),
    )
    .unwrap();
    let timestamp = Utc::now().timestamp_millis().to_string();
    let metadata = json!({
        "hashPayload": hex::encode(Sha256::digest(body.to_string().as_bytes())),
        "signer": "dcl:authoritative-server",
        "isGuest": false,
        "realmName": scope.world,
        "sceneId": scope.scene_id,
        "parcel": scope.parcel,
    })
    .to_string();
    let payload = build_payload_v6("post", path, &timestamp, &metadata);
    let payload = if legacy {
        payload.to_lowercase()
    } else {
        payload
    };
    let chain = [
        crate::auth::AuthLink {
            link_type: crate::auth::AuthLinkType::SIGNER,
            payload: ephemeral.address(),
            signature: None,
        },
        crate::auth::AuthLink {
            link_type: crate::auth::AuthLinkType::EcdsaSignedEntity,
            signature: Some(ephemeral.sign_message(payload.as_bytes()).unwrap()),
            payload,
        },
    ];
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(AUTH_TIMESTAMP_HEADER, timestamp.parse().unwrap());
    headers.insert(AUTH_METADATA_HEADER, metadata.parse().unwrap());
    headers.insert(
        "x-authoritative-scope",
        STANDARD
            .encode(envelope["scope"].to_string())
            .parse()
            .unwrap(),
    );
    for (index, link) in chain.iter().enumerate() {
        headers.insert(
            format!("{AUTH_CHAIN_HEADER_PREFIX}{index}")
                .parse::<axum::http::HeaderName>()
                .unwrap(),
            serde_json::to_string(link).unwrap().parse().unwrap(),
        );
    }
    headers
}

/// Concurrent payouts honor each active cap while older days do not spend
/// a daily cap and disabled optional caps do not restrict the player.
#[tokio::test]
async fn concurrent_grants_keep_daily_and_lifetime_caps_atomic() {
    let Some(pool) = crate::db::scratch::pool(8).await else {
        return;
    };
    for (daily, player_daily, total, same_player, expected, refusal) in [
        (Some(1), 5, None, false, 1, GrantRefusal::ProgramCapReached),
        (None, 1, None, true, 1, GrantRefusal::PlayerCapReached),
        (None, 5, Some(2), true, 1, GrantRefusal::PlayerCapReached),
        (None, 5, None, true, 2, GrantRefusal::PlayerCapReached),
    ] {
        let (state, studio) = reward_state(&pool).await;
        let credits = &state.credits;
        credits.attach_scene_evidence(std::sync::Arc::new(Evidence::default()));
        let (program, world) = named_world_program(&pool, credits, &studio).await;
        credits
            .change_scene_reward_program(&program, "0xadmin", |p| {
                let revision = p.revision;
                apply_update(
                    p,
                    &object(json!({
                        "expectedRevision": revision,
                        "requiresName": false,
                        "dailyLimit": daily,
                        "playerDailyLimit": player_daily,
                        "playerTotalLimit": total,
                    })),
                )
            })
            .await
            .unwrap();
        let player = "0x00000000000000000000000000000000000000e1";
        let other = "0x00000000000000000000000000000000000000e2";
        pay(credits, world_ask(&program, &world, "yesterday", player))
            .await
            .unwrap();
        sqlx::query("UPDATE credits.scene_reward_receipts SET reward_day = reward_day - 1 WHERE program_id = $1::uuid")
            .bind(&program).execute(&pool).await.unwrap();
        let one = world_ask(&program, &world, "one", player);
        let two = world_ask(
            &program,
            &world,
            "two",
            if same_player { player } else { other },
        );
        let (one, two) = tokio::join!(pay(credits, one), pay(credits, two));
        let results = [one, two];
        assert_eq!(
            results.iter().filter(|result| result.is_ok()).count(),
            expected
        );
        for result in results.iter().filter(|result| result.is_err()) {
            assert_eq!(result.as_ref().unwrap_err(), &refusal);
        }
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM credits.scene_reward_receipts WHERE program_id = $1::uuid",
        )
        .bind(&program)
        .fetch_one(&pool)
        .await
        .unwrap();
        let issued = credits
            .scene_reward_program(&program)
            .await
            .unwrap()
            .unwrap()
            .issued_cents;
        assert_eq!(count, i64::try_from(expected + 1).unwrap());
        assert_eq!(issued, count * 10);
        let debits: i64 = sqlx::query_scalar("SELECT count(*) FROM credits.studio_budget_entries WHERE studio_id = $1::uuid AND kind = 'grant'")
            .bind(&studio).fetch_one(&pool).await.unwrap();
        assert_eq!(debits, count);
    }
}
