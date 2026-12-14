//! Upgrade regression for pending Stripe dispute identities.
//! The configured DSN is used only to create and destroy this test's database.
#![allow(clippy::unwrap_used, reason = "test support")]
use catalyst_db::{MIGRATIONS_SQL, SCHEMA_SQL, schema_migrate};
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};

struct OwnedDatabase {
    pool: PgPool,
    admin: PgPool,
    name: String,
}

impl OwnedDatabase {
    async fn new() -> Option<Self> {
        let url = match std::env::var("CATALYST_TEST_DATABASE_URL") {
            Ok(url) => url,
            Err(_) if std::env::var_os("GITHUB_ACTIONS").is_some() => {
                panic!("Stripe dispute upgrade requires CATALYST_TEST_DATABASE_URL in CI")
            }
            Err(_) => return None,
        };
        let options: PgConnectOptions = url.parse().unwrap();
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone().database("postgres"))
            .await
            .unwrap();
        let name = format!(
            "catalyst_test_lib_{}_dispute_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        );
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
            .execute(&admin)
            .await
            .unwrap();
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(
                options
                    .database(&name)
                    .options([("TimeZone", "UTC"), ("search_path", "content,meta")]),
            )
            .await
            .unwrap();
        catalyst_db::apply_schema(&pool).await.unwrap();
        Some(Self { pool, admin, name })
    }

    async fn close(self) {
        self.pool.close().await;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE \"{}\" WITH (FORCE)",
            self.name
        )))
        .execute(&self.admin)
        .await
        .unwrap();
        self.admin.close().await;
    }
}

const STEP: &str = "0120_stripe_dispute_identity";

#[tokio::test]
async fn pending_dispute_identity_upgrade_preserves_unknown_reversals() {
    let Some(db) = OwnedDatabase::new().await else {
        return;
    };
    let pool = &db.pool;
    // Only this test's owned database is changed to model the older layout.
    sqlx::raw_sql(
        "ALTER TABLE credits.payment_reversals DROP COLUMN dispute_id;
         INSERT INTO credits.payment_reversals(payment_intent, refunded_cents, disputed)
         VALUES ('pi_before_identity', 123, true);",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("DELETE FROM meta.schema_steps WHERE step = $1")
        .bind(STEP)
        .execute(pool)
        .await
        .unwrap();

    let migrated = schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert!(
        migrated.steps.iter().any(|step| step == STEP),
        "{migrated:?}"
    );
    let reversal: (i64, bool, Option<String>) = sqlx::query_as(
        "SELECT refunded_cents, disputed, dispute_id FROM credits.payment_reversals
         WHERE payment_intent = 'pi_before_identity'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(reversal, (123, true, None));
    assert!(
        schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap()
            .is_empty()
    );
    for step in ["0119_shop_trade_item_contract", STEP] {
        let recorded: i64 =
            sqlx::query_scalar("SELECT count(*) FROM meta.schema_steps WHERE step = $1")
                .bind(step)
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(
            recorded, 1,
            "the existing main step and the identity step each remain recorded once"
        );
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM credits.payment_reversals")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
    db.close().await;
}

#[tokio::test]
async fn card_admission_upgrade_preserves_purchase_rows_and_replays() {
    let Some(db) = OwnedDatabase::new().await else {
        return;
    };
    sqlx::raw_sql(
        "ALTER TABLE credits.purchases DROP COLUMN card_request_key;
         ALTER TABLE credits.purchases DROP COLUMN card_checkout;
         ALTER TABLE credits.purchases DROP COLUMN paid_at;
         ALTER TABLE credits.purchases DROP COLUMN card_provider_params;
         ALTER TABLE credits.purchases DROP COLUMN card_provider_attempts;
         ALTER TABLE credits.wallets DROP COLUMN enrolled_at;
         INSERT INTO credits.purchases(address,sku,credits,amount_cents,currency,status,stripe_payment_intent)
         VALUES ('0x0000000000000000000000000000000000000001','legacy',50,500,'usd','disputed','pi_legacy_card');
         DELETE FROM meta.schema_steps WHERE step IN ('0126_credits_card_admission','0127_credits_card_evidence');"
    ).execute(&db.pool).await.unwrap();
    let result = schema_migrate::migrate(&db.pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert!(
        result
            .steps
            .iter()
            .any(|step| step == "0126_credits_card_admission")
    );
    let row: (String, Option<String>, Option<bool>) = sqlx::query_as(
        "SELECT status,card_request_key,card_checkout FROM credits.purchases WHERE stripe_payment_intent='pi_legacy_card'"
    ).fetch_one(&db.pool).await.unwrap();
    assert_eq!(row, ("disputed".into(), None, None));
    let unknown: bool = sqlx::query_scalar("SELECT paid_at IS NULL AND card_provider_params IS NULL AND card_provider_attempts IS NULL FROM credits.purchases WHERE stripe_payment_intent='pi_legacy_card'").fetch_one(&db.pool).await.unwrap();
    assert!(
        unknown,
        "upgrade never guesses historical payment dates or provider requests"
    );
    assert!(
        schema_migrate::migrate(&db.pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap()
            .is_empty()
    );
    db.close().await;
}
