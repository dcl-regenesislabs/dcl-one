//! Card admission and spending reservations, committed before contacting Stripe.
use chrono::{Duration, NaiveDateTime};
use sqlx::Row;

use super::{Settings, errors::ApiError, packs::PackOrder, store::Credits};

#[async_trait::async_trait]
pub trait ProfileHistory: Send + Sync {
    async fn first_profile_at(&self, address: &str) -> Option<NaiveDateTime>;
}

pub struct CanonicalProfiles(pub crate::http::Outbound);

#[async_trait::async_trait]
impl ProfileHistory for CanonicalProfiles {
    async fn first_profile_at(&self, address: &str) -> Option<chrono::NaiveDateTime> {
        let url = format!(
            "https://peer.decentraland.org/content/deployments?entityType=profile&pointer={address}&sortingField=local_timestamp&sortingOrder=ASC&limit=1"
        );
        self.read_first_profile(&url).await
    }
}

impl CanonicalProfiles {
    async fn read_first_profile(&self, url: &str) -> Option<NaiveDateTime> {
        let response = self
            .0
            .get(url)
            .timeout(std::time::Duration::from_secs(3))
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        let value: serde_json::Value = response.json().await.ok()?;
        let timestamp = value
            .get("deployments")?
            .as_array()?
            .first()?
            .get("localTimestamp")?
            .as_i64()?;
        if timestamp <= 0 {
            return None;
        }
        chrono::DateTime::from_timestamp_millis(timestamp).map(|date| date.naive_utc())
    }
}

pub struct CardRequest<'a> {
    pub key: &'a str,
    pub order_id: Option<&'a str>,
    pub provider_params: Option<&'a str>,
}

pub struct Reservation {
    pub id: i64,
    pub order_id: Option<String>,
    pub provider_params: Option<String>,
}

impl Credits {
    pub async fn reserve_card(
        &self,
        address: &str,
        order: &PackOrder<'_>,
        request: CardRequest<'_>,
        settings: &Settings,
        profile_first: Option<NaiveDateTime>,
    ) -> Result<Reservation, ApiError> {
        let CardRequest {
            key,
            order_id,
            provider_params,
        } = request;
        let mut tx = self.pool.begin().await?;
        // Each read after acquiring the wallet lock must see its predecessor's reservation.
        sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
            .execute(&mut *tx)
            .await?;
        sqlx::query("SET LOCAL statement_timeout = '5000ms'")
            .execute(&mut *tx)
            .await?;
        sqlx::query("SET LOCAL lock_timeout = '2000ms'")
            .execute(&mut *tx)
            .await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 7316))")
            .bind(address)
            .execute(&mut *tx)
            .await?;
        let blocked: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                SELECT 1 FROM credits.purchases p
                LEFT JOIN credits.payment_reversals r ON r.payment_intent = p.stripe_payment_intent
                WHERE p.address = $1 AND p.method = 'card'
                  AND (p.status = 'disputed' OR r.disputed = true)
                  AND NOT EXISTS (SELECT 1 FROM credits.dispute_wins w
                      WHERE w.payment_intent = p.stripe_payment_intent
                        AND (r.dispute_id IS NULL OR w.dispute_id = r.dispute_id))
                UNION ALL
                SELECT 1 FROM credits.purchases p
                JOIN credits.imported_card_disputes d ON d.payment_intent = p.stripe_payment_intent
                WHERE p.address = $1 AND p.method = 'card' AND NOT d.inquiry
                  AND d.outcome IS DISTINCT FROM 'won'
                  AND NOT EXISTS (SELECT 1 FROM credits.dispute_wins w
                      WHERE w.payment_intent = d.payment_intent AND w.dispute_id = d.dispute_id))",
        )
        .bind(address)
        .fetch_one(&mut *tx)
        .await?;
        if blocked {
            return Err(ApiError::forbidden(
                "Card purchases are unavailable while a payment dispute is open or lost",
            ));
        }
        // Stripe retains idempotency results for at least 24 hours. Never submit
        // an old request again after that guarantee ends.
        let existing = sqlx::query("SELECT id, address, order_id, created_at, status, card_provider_params FROM credits.purchases WHERE card_request_key = $1")
            .bind(key).fetch_optional(&mut *tx).await?;
        let now: NaiveDateTime = sqlx::query_scalar("SELECT timezone('UTC', clock_timestamp())")
            .fetch_one(&mut *tx)
            .await?;
        if let Some(row) = existing {
            if row.get::<String, _>("address") != address {
                return Err(ApiError::conflict(
                    "purchase request belongs to another wallet",
                ));
            }
            if row.get::<NaiveDateTime, _>("created_at") <= now - Duration::hours(23)
                || matches!(
                    row.get::<String, _>("status").as_str(),
                    "failed" | "abandoned"
                )
            {
                return Err(ApiError::conflict(
                    "This purchase request has ended; start a new checkout",
                ));
            }
            let reservation = Reservation {
                id: row.get("id"),
                order_id: row.get("order_id"),
                provider_params: row.get("card_provider_params"),
            };
            tx.commit().await?;
            return Ok(reservation);
        }
        if settings.new_account_card_age_days > 0 {
            let local_first: Option<NaiveDateTime> = sqlx::query_scalar(
                "SELECT min(first_seen) FROM (
                    SELECT enrolled_at AS first_seen FROM credits.wallets WHERE address = $1
                    UNION ALL SELECT paid_at FROM credits.purchases
                    WHERE address = $1 AND method = 'card' AND status IN ('paid','refunded','disputed')
                ) dates")
                .bind(address).fetch_one(&mut *tx).await?;
            let established = [profile_first, local_first]
                .into_iter()
                .flatten()
                .any(|first| {
                    first <= now - Duration::days(i64::from(settings.new_account_card_age_days))
                });
            if !established {
                if order.pack.currency != "usd" {
                    return Err(ApiError::service_unavailable(
                        "New-account card limits require a USD pack",
                    ));
                }
                let (daily_spent, weekly_spent): (i64, i64) = sqlx::query_as(
                    "SELECT COALESCE(sum(amount_cents) FILTER (WHERE
                        (status IN ('paid','refunded','disputed') AND updated_at > $2 - interval '24 hours')
                        OR status = 'pending'),0)::bigint,
                     COALESCE(sum(amount_cents) FILTER (WHERE
                        (status IN ('paid','refunded','disputed') AND updated_at > $2 - interval '7 days')
                        OR status = 'pending'),0)::bigint
                     FROM credits.purchases WHERE address = $1 AND method = 'card'")
                    .bind(address).bind(now).fetch_one(&mut *tx).await?;
                let daily = i64::from(settings.new_account_card_daily_limit_usd_cents);
                let weekly = i64::from(settings.new_account_card_weekly_limit_usd_cents);
                let remaining = (daily - daily_spent).min(weekly - weekly_spent).max(0);
                if order.amount_cents > remaining {
                    return Err(ApiError::NewAccountCardLimit {
                        daily,
                        weekly,
                        remaining,
                    });
                }
            }
        }
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO credits.purchases
                (address, sku, credits, amount_cents, currency, quantity, source, order_id, card_request_key, card_checkout, card_provider_params, card_provider_attempts)
             VALUES ($1,$2,$3::numeric,$4,$5,$6,$7,$8,$9,$10,$11,0) RETURNING id")
            .bind(address).bind(&order.pack.sku).bind(&order.credits).bind(order.amount_cents)
            .bind(&order.pack.currency).bind(i32::try_from(order.quantity).map_err(|_| ApiError::bad_request("quantity out of range"))?).bind(order.source)
            .bind(order_id).bind(key).bind(order_id.is_some()).bind(provider_params).fetch_one(&mut *tx).await?;
        tx.commit().await?;
        Ok(Reservation {
            id,
            order_id: order_id.map(str::to_owned),
            provider_params: provider_params.map(str::to_owned),
        })
    }

    pub async fn attach_card_provider(
        &self,
        id: i64,
        provider_id: &str,
        checkout: bool,
    ) -> Result<(), ApiError> {
        sqlx::query(if checkout {
            "UPDATE credits.purchases SET stripe_checkout_session = $2 WHERE id = $1 AND (stripe_checkout_session IS NULL OR stripe_checkout_session = $2)"
        } else {
            "UPDATE credits.purchases SET stripe_payment_intent = $2 WHERE id = $1 AND (stripe_payment_intent IS NULL OR stripe_payment_intent = $2)"
        }).bind(id).bind(provider_id).execute(&self.pool).await?;
        Ok(())
    }

    // Advance before sending: a concurrent or uncertain earlier call may already
    // be chargeable, so a later rejection cannot release the reservation.
    pub async fn begin_card_provider_attempt(&self, id: i64) -> Result<(), ApiError> {
        let result = sqlx::query("UPDATE credits.purchases SET card_provider_attempts = card_provider_attempts + 1 WHERE id = $1 AND status IN ('pending','paid') AND card_provider_params IS NOT NULL")
            .bind(id).execute(&self.pool).await?;
        if result.rows_affected() != 1 {
            return Err(ApiError::conflict("This payment cannot be submitted again"));
        }
        Ok(())
    }

    pub async fn retire_card_failure(&self, id: i64, error: &ApiError) -> Result<(), ApiError> {
        // A timeout, server error or malformed success can still have opened a
        // chargeable payment. Keep its reservation for a retry with the same key.
        if matches!(error, ApiError::CardProviderRejected) {
            sqlx::query("UPDATE credits.purchases SET status = 'failed', updated_at = timezone('UTC',now()) WHERE id = $1 AND status = 'pending' AND card_provider_attempts = 1 AND stripe_payment_intent IS NULL AND stripe_checkout_session IS NULL")
                .bind(id).execute(&self.pool).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, http::StatusCode, routing::get};
    use serde_json::json;

    #[tokio::test]
    async fn profile_history_uses_local_timestamp_and_treats_missing_or_failed_reads_as_unknown() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let routes = Router::new()
            .route("/profile",get(||async { Json(json!({"deployments":[{"localTimestamp":1700000000000_i64,"entityTimestamp":1800000000000_i64}]})) }))
            .route("/missing",get(||async { Json(json!({"deployments":[]})) }))
            .route("/failed",get(||async { (StatusCode::SERVICE_UNAVAILABLE,Json(json!({"deployments":[{"localTimestamp":1700000000000_i64}]}))) }))
            .route("/malformed",get(||async { "unavailable" }));
        let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        let profiles = CanonicalProfiles(crate::http::Outbound::for_tests());
        assert_eq!(
            profiles
                .read_first_profile(&format!("{base}/profile"))
                .await
                .unwrap()
                .and_utc()
                .timestamp_millis(),
            1700000000000
        );
        for path in ["missing", "failed", "malformed"] {
            assert!(
                profiles
                    .read_first_profile(&format!("{base}/{path}"))
                    .await
                    .is_none()
            );
        }
        server.abort();
    }

    #[tokio::test]
    async fn admission_refuses_when_its_database_is_unavailable() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://placeholder@127.0.0.1:1/unavailable")
            .unwrap();
        pool.close().await;
        let credits = Credits::new(pool);
        let pack = super::super::packs::PackRow {
            sku: "test".into(),
            title: "Test".into(),
            credits: "10".into(),
            price_cents: 100,
            currency: "usd".into(),
            sort_order: 0,
        };
        let settings = Settings::parse(super::super::RawSettings::default()).unwrap();
        assert!(
            credits
                .reserve_card(
                    "0x0000000000000000000000000000000000000001",
                    &pack.order(1).unwrap(),
                    CardRequest {
                        key: "test",
                        order_id: None,
                        provider_params: None
                    },
                    &settings,
                    None
                )
                .await
                .is_err()
        );
    }
}
