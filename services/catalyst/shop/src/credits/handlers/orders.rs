// from: catalyrst/crates/catalyrst-credits/src/handlers/orders.rs, credits-server src/controllers/handlers/create-checkout-session.ts, credits-server src/logic/checkout-return-url.ts
//! The explorer's order flow: `POST /credits/checkout` opens a Stripe
//! Checkout Session for `quantity` (1..=5, default 1) of one pack (the
//! idempotency key derived from the signer, the pack, the quantity and the
//! signed-fetch timestamp) and records the pending order with its totals and
//! the surface that opened it (`source`), which also picks where Stripe
//! returns the buyer (the builder's pages for a builder checkout);
//! `GET /credits/orders/{id}` answers the client's status vocabulary.

use axum::Json;
use axum::extract::{OriginalUri, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use super::{random_32_hex, signer_from};
use crate::credits::SharedState;
use crate::credits::errors::ApiError;
use crate::credits::packs::{MAX_PACK_QUANTITY, PackRow, parse_marketplace_source};
use crate::shared::signed_fetch::AUTH_TIMESTAMP_HEADER;

/// What an order lookup answers when the order has no record for this signer. The shop UI tells "no such order" from
/// any other 404 (a gateway's route) by it (library/ui/apps/shop `credits/payments-stripe.ts`, `isOrderNotFound`), so the two
/// must change together; `order_not_found_wire_body` pins it.
const ORDER_NOT_FOUND: &str = "order not found";

#[derive(Debug, Deserialize)]
pub struct CheckoutRequestBody {
    #[serde(rename = "packId")]
    pack_id: String,
    #[serde(default)]
    quantity: Option<serde_json::Value>,
    #[serde(default)]
    source: Option<serde_json::Value>,
}

/// The number of packs. Unlike `source` this moves money (it multiplies the
/// charge and the grant), so a malformed value is refused, never read as one:
/// absent or null is 1, anything but a whole number in `1..=max` is a 400.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the float is checked whole and in 1..=max first"
)]
fn parse_pack_quantity(value: Option<&serde_json::Value>, max: u32) -> Result<u32, ApiError> {
    let refuse = || {
        ApiError::bad_request(format!(
            "quantity must be a whole number between 1 and {max}"
        ))
    };
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(1);
    };
    let whole = match value.as_u64() {
        Some(n) => n,
        None => match value.as_f64() {
            Some(f) if f.fract() == 0.0 && f >= 1.0 && f <= f64::from(max) => f as u64,
            _ => return Err(refuse()),
        },
    };
    match u32::try_from(whole) {
        Ok(n) if (1..=max).contains(&n) => Ok(n),
        _ => Err(refuse()),
    }
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "credits/"))]
pub struct CheckoutSessionOut {
    #[serde(rename = "orderId")]
    pub order_id: String,
    pub url: String,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "credits/"))]
pub struct CreditsOrderStatusOut {
    pub status: String,
    #[serde(rename = "creditsGranted")]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub credits_granted: i64,
    #[serde(rename = "newBalance")]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub new_balance: i64,
    pub error: String,
}

fn checkout_idempotency_key(
    signer: &str,
    pack: &PackRow,
    quantity: u32,
    return_to: Option<&str>,
    auth_ts: &str,
) -> String {
    let mut h = Sha256::new();
    let quantity = quantity.to_string();
    let quantity = if quantity == "1" {
        None
    } else {
        Some(quantity.as_str())
    };
    for field in [
        signer,
        pack.sku.as_str(),
        pack.credits.as_str(),
        &pack.price_cents.to_string(),
        pack.currency.as_str(),
        auth_ts,
    ]
    .into_iter()
    .chain(quantity)
    .chain(return_to)
    {
        h.update(field.as_bytes());
        h.update([0u8]);
    }
    format!("landiler-checkout-{}", hex::encode(h.finalize()))
}

pub async fn create_checkout(
    State(state): State<SharedState>,
    original: OriginalUri,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<CheckoutSessionOut>, ApiError> {
    let signer = signer_from(&state, &headers, "post", "/credits/checkout", &original).await?;
    super::require_card(&state)?;
    let body: CheckoutRequestBody =
        serde_json::from_slice(&body).map_err(|_| ApiError::bad_request("invalid request body"))?;
    let auth_ts = headers
        .get(AUTH_TIMESTAMP_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();

    let Some(stripe) = state.stripe.as_ref() else {
        return Err(ApiError::service_unavailable(
            "card purchases are unavailable (payments provider not configured)",
        ));
    };
    let source = parse_marketplace_source(body.source.as_ref());
    let (success_url, cancel_url) = state.settings.checkout_return_urls(source);
    if success_url.is_empty() || cancel_url.is_empty() {
        return Err(ApiError::service_unavailable(
            "card purchases are unavailable (checkout redirect URLs not configured)",
        ));
    }
    let returns_to_builder = success_url != state.settings.checkout_success_url;

    let pack = state
        .credits
        .get_pack(&body.pack_id)
        .await?
        .ok_or_else(|| ApiError::bad_request("unknown or inactive packId"))?;
    let quantity = parse_pack_quantity(body.quantity.as_ref(), MAX_PACK_QUANTITY)?;
    let order = pack
        .order(quantity)
        .ok_or_else(|| ApiError::bad_request("the order total is out of range"))?
        .from_source(source);

    tracing::debug!(source = source.unwrap_or("unknown"), sku = %pack.sku, quantity, "credits checkout requested");

    let order_id = format!("ord_{}", random_32_hex());
    let idempotency_key = checkout_idempotency_key(
        signer.as_str(),
        &pack,
        quantity,
        returns_to_builder.then_some("builder"),
        auth_ts,
    );

    let (success_url, cancel_url) = state.settings.checkout_session_urls(source, &order_id);
    // Fixed here and saved with the purchase: a replay of this signed request sends the same form.
    let expires_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        + super::super::stripe::CHECKOUT_SESSION_TTL_SECS;
    let provider_params = super::super::stripe::StripeClient::checkout_body(
        &order,
        signer.as_str(),
        &order_id,
        &success_url,
        &cancel_url,
        expires_at,
    );
    let profile_first = if state.settings.new_account_card_age_days == 0 {
        None
    } else {
        state.card_profiles.first_profile_at(signer.as_str()).await
    };
    let reservation = state
        .credits
        .reserve_card(
            signer.as_str(),
            &order,
            super::super::card_admission::CardRequest {
                key: &idempotency_key,
                order_id: Some(&order_id),
                provider_params: Some(&provider_params),
            },
            &state.settings,
            profile_first,
        )
        .await?;
    let order_id = reservation
        .order_id
        .ok_or_else(|| ApiError::Internal("checkout reservation has no order id".into()))?;
    let provider_params = reservation
        .provider_params
        .as_deref()
        .ok_or_else(|| ApiError::conflict("This payment has no saved request; contact support"))?;
    state
        .credits
        .begin_card_provider_attempt(reservation.id)
        .await?;
    let session = stripe
        .reserved_checkout(provider_params, &idempotency_key)
        .await;
    let session = match session {
        Ok(session) => session,
        Err(error) => {
            state
                .credits
                .retire_card_failure(reservation.id, &error)
                .await?;
            return Err(error);
        }
    };
    state
        .credits
        .attach_card_provider(reservation.id, &session.id, true)
        .await?;

    Ok(Json(CheckoutSessionOut {
        order_id,
        url: session.url,
    }))
}

fn wire_status(db_status: &str) -> &'static str {
    match db_status {
        "pending" => "processing",
        "paid" | "refunded" | "disputed" => "credited",
        "failed" => "failed",
        "abandoned" => "abandoned",
        _ => "processing",
    }
}

pub async fn order_status(
    State(state): State<SharedState>,
    Path(order_id): Path<String>,
    original: OriginalUri,
    headers: HeaderMap,
) -> Result<Json<CreditsOrderStatusOut>, ApiError> {
    let path = format!("/credits/orders/{}", order_id);
    let signer = signer_from(&state, &headers, "get", &path, &original).await?;

    let (order, available) = state
        .credits
        .get_order_with_balance(&order_id, signer.as_str())
        .await?
        .ok_or_else(|| ApiError::not_found(ORDER_NOT_FOUND))?;

    let status = wire_status(&order.status);
    let credits_granted = if status == "credited" {
        crate::credits::money::whole_credits(&order.credits)
    } else {
        0
    };
    let new_balance = available;
    let error = if status == "failed" {
        order.failure_reason.clone().unwrap_or_default()
    } else {
        String::new()
    };

    Ok(Json(CreditsOrderStatusOut {
        status: status.to_string(),
        credits_granted,
        new_balance,
        error,
    }))
}

async fn order_status_out(
    state: &SharedState,
    order_id: &str,
    address: &str,
) -> Result<CreditsOrderStatusOut, ApiError> {
    let (order, available) = state
        .credits
        .get_order_with_balance(order_id, address)
        .await?
        .ok_or_else(|| ApiError::not_found(ORDER_NOT_FOUND))?;
    let status = wire_status(&order.status);
    Ok(CreditsOrderStatusOut {
        status: status.to_string(),
        credits_granted: if status == "credited" {
            crate::credits::money::whole_credits(&order.credits)
        } else {
            0
        },
        new_balance: available,
        error: if status == "failed" {
            order.failure_reason.clone().unwrap_or_default()
        } else {
            String::new()
        },
    })
}

/// `POST /credits/orders/{id}/cancel`: the buyer walked away from the hosted
/// page. The session is expired at Stripe first (outside any transaction),
/// then the order retired by one guarded UPDATE; a paid order is never
/// touched and answers its status. Idempotent: a second click finds nothing
/// pending and answers the same.
pub async fn cancel_order(
    State(state): State<SharedState>,
    Path(order_id): Path<String>,
    original: OriginalUri,
    headers: HeaderMap,
) -> Result<Json<CreditsOrderStatusOut>, ApiError> {
    let path = format!("/credits/orders/{}/cancel", order_id);
    let signer = signer_from(&state, &headers, "post", &path, &original).await?;
    let (order, session) = state
        .credits
        .get_order_with_session(&order_id, signer.as_str())
        .await?
        .ok_or_else(|| ApiError::not_found(ORDER_NOT_FOUND))?;
    if order.status == "pending"
        && let (Some(stripe), Some(session)) = (state.stripe.as_ref(), session.as_deref())
        && let Some(s) = expire_or_retrieve(stripe, session).await?
        && s.is_expired_unpaid()
    {
        state
            .credits
            .mark_order_status_by_session(session, "abandoned", Some("cancelled by the buyer"))
            .await?;
    }

    Ok(Json(
        order_status_out(&state, &order_id, signer.as_str()).await?,
    ))
}

/// A rejected or failed expiry request supplies no evidence that the checkout
/// cannot charge. Read its current state before deciding whether to retire it.
async fn expire_or_retrieve(
    stripe: &crate::credits::stripe::StripeClient,
    session: &str,
) -> Result<Option<crate::credits::orders::SessionState>, ApiError> {
    match stripe
        .expire_checkout_session(session, &format!("expire:{session}"))
        .await
    {
        Ok(Some(state)) => Ok(Some(state)),
        Ok(None) | Err(_) => stripe.retrieve_checkout_session(session).await,
    }
}

#[derive(Debug, Serialize)]
pub struct ResumeOut {
    #[serde(rename = "orderId")]
    pub order_id: String,
    pub url: String,
}

/// `POST /credits/orders/{id}/resume`: the same hosted page while Stripe
/// still has the session open (200 `{orderId, url}`); a paid or no longer
/// payable order answers 409 with its status, retiring an expired one so the
/// click cleans up after itself. The card switch gates only the hosted page:
/// paused, a session still payable answers 403 `CARD_PURCHASES_PAUSED`, and a
/// paid or ended order still answers what it is.
pub async fn resume_order(
    State(state): State<SharedState>,
    Path(order_id): Path<String>,
    original: OriginalUri,
    headers: HeaderMap,
) -> Response {
    let path = format!("/credits/orders/{}/resume", order_id);
    let signer = match signer_from(&state, &headers, "post", &path, &original).await {
        Ok(signer) => signer,
        Err(e) => return e.into_response(),
    };
    match resume(&state, &order_id, signer.as_str()).await {
        Ok(crate::credits::orders::Resume::Url(url)) => match super::require_card(&state) {
            Ok(()) => Json(ResumeOut { order_id, url }).into_response(),
            Err(e) => e.into_response(),
        },
        Ok(crate::credits::orders::Resume::Paid(status)) | Ok(crate::credits::orders::Resume::NoLongerPayable(status)) => {
            (StatusCode::CONFLICT, Json(json!({ "ok": false, "error": "order is no longer payable", "message": "order is no longer payable", "status": status }))).into_response()
        }
        Err(e) => e.into_response(),
    }
}

async fn resume(
    state: &SharedState,
    order_id: &str,
    address: &str,
) -> Result<crate::credits::orders::Resume, ApiError> {
    use crate::credits::orders::Resume;
    let (order, session) = state
        .credits
        .get_order_with_session(order_id, address)
        .await?
        .ok_or_else(|| ApiError::not_found(ORDER_NOT_FOUND))?;
    if order.status != "pending" {
        let status = wire_status(&order.status);
        return Ok(if status == "credited" {
            Resume::Paid(status)
        } else {
            Resume::NoLongerPayable(status)
        });
    }
    let (Some(stripe), Some(session)) = (state.stripe.as_ref(), session.as_deref()) else {
        return Err(ApiError::service_unavailable(
            "card purchases are unavailable (payments provider not configured)",
        ));
    };
    match stripe.retrieve_checkout_session(session).await? {
        Some(s) if s.is_payable() => Ok(Resume::Url(s.url.unwrap_or_default())),
        Some(s) if s.is_paid() => Ok(Resume::Paid("processing")),
        Some(s) if s.is_expired_unpaid() => {
            state
                .credits
                .mark_order_status_by_session(
                    session,
                    "abandoned",
                    Some("checkout session expired"),
                )
                .await?;
            Ok(Resume::NoLongerPayable("abandoned"))
        }
        _ => Err(ApiError::bad_gateway(
            "unable to confirm checkout session state",
        )),
    }
}

/// `GET /credits/orders/{id}/cancel-return`: Stripe's `cancel_url` landing,
/// unauthenticated (a browser redirect), so nothing is taken on the
/// client's word. For a pending order the session is expired at Stripe
/// first, as `cancel` does: leaving the hosted page through its cancel link
/// ends that checkout, whoever follows the link (the order id is 128-bit
/// random). The session is then read back (also when the expire fails), and
/// the order retired only when Stripe explicitly reports it expired and unpaid.
/// A complete session may still be processing its payment. An order
/// that is no longer pending costs no Stripe call. The buyer is then sent
/// to the cancel page of the surface that opened the checkout with
/// `order=<id>&canceled=1`, as credits-server sends it; an unknown order to
/// the Shop's.
pub async fn cancel_return(
    State(state): State<SharedState>,
    Path(order_id): Path<String>,
) -> Response {
    let order = state
        .credits
        .get_order_with_session_any(&order_id)
        .await
        .ok()
        .flatten();
    let has_cancel_page = !state
        .settings
        .checkout_return_urls(order.as_ref().and_then(|o| o.source.as_deref()))
        .1
        .is_empty();
    let cancel_url = state
        .settings
        .checkout_cancel_landing(order.as_ref().and_then(|o| o.source.as_deref()), &order_id);
    if let Some(stripe) = state.stripe.as_ref()
        && let Some(order) = order.as_ref()
        && order.status == "pending"
        && let Some(session) = order.session.as_deref()
        && let Some(s) = expire_or_retrieve(stripe, session).await.ok().flatten()
        && s.is_expired_unpaid()
    {
        let _ = state
            .credits
            .mark_order_status_by_session(
                session,
                "abandoned",
                Some("cancelled at the hosted page"),
            )
            .await;
    }
    if !has_cancel_page {
        return (
            StatusCode::OK,
            Json(json!({ "ok": true, "orderId": order_id })),
        )
            .into_response();
    }
    axum::response::Redirect::to(&cancel_url).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wire_identity_checkout_session() {
        let out = CheckoutSessionOut {
            order_id: "ord_abc".into(),
            url: "https://checkout.example/session/cs_test".into(),
        };
        assert_eq!(
            serde_json::to_value(&out).unwrap(),
            json!({ "orderId": "ord_abc", "url": "https://checkout.example/session/cs_test" })
        );
    }

    #[tokio::test]
    async fn order_not_found_wire_body() {
        let resp = ApiError::not_found(ORDER_NOT_FOUND).into_response();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            v,
            json!({ "ok": false, "error": "order not found", "message": "order not found" })
        );
    }

    #[test]
    fn wire_identity_order_status() {
        let out = CreditsOrderStatusOut {
            status: "credited".into(),
            credits_granted: 100,
            new_balance: 250,
            error: String::new(),
        };
        assert_eq!(
            serde_json::to_value(&out).unwrap(),
            json!({ "status": "credited", "creditsGranted": 100, "newBalance": 250, "error": "" })
        );
    }

    #[test]
    fn db_status_maps_to_the_lowercase_unity_vocabulary() {
        assert_eq!(wire_status("pending"), "processing");
        assert_eq!(wire_status("paid"), "credited");
        assert_eq!(wire_status("refunded"), "credited");
        assert_eq!(wire_status("disputed"), "credited");
        assert_eq!(wire_status("failed"), "failed");
        assert_eq!(wire_status("abandoned"), "abandoned");
    }

    #[test]
    fn checkout_key_is_deterministic_and_distinct_from_intent() {
        let pack = PackRow {
            sku: "pack_100".into(),
            title: "100 Credits".into(),
            credits: "100".into(),
            price_cents: 999,
            currency: "usd".into(),
            sort_order: 0,
        };
        let k = checkout_idempotency_key("0xabc", &pack, 1, None, "1690000000000");
        assert_eq!(
            k,
            checkout_idempotency_key("0xabc", &pack, 1, None, "1690000000000")
        );
        assert!(k.starts_with("landiler-checkout-"));
        assert_ne!(
            k,
            checkout_idempotency_key("0xabc", &pack, 2, None, "1690000000000"),
            "another quantity is another session"
        );
        assert_ne!(
            k,
            checkout_idempotency_key("0xabc", &pack, 1, Some("builder"), "1690000000000"),
            "another return page is another session"
        );
    }

    #[test]
    fn a_builder_checkout_returns_to_the_builder_only_where_one_is_configured() {
        use crate::credits::{RawSettings, Settings};
        let shop_only = Settings::parse(RawSettings {
            checkout_success_url: "https://shop/ok".into(),
            checkout_cancel_url: "https://shop/no".into(),
            checkout_success_url_builder: Some("https://builder/ok".into()),
            ..RawSettings::default()
        })
        .unwrap();
        assert_eq!(
            shop_only.checkout_return_urls(Some("builder")),
            ("https://shop/ok", "https://shop/no"),
            "half a pair is no pair"
        );
        let both = Settings::parse(RawSettings {
            checkout_success_url: "https://shop/ok".into(),
            checkout_cancel_url: "https://shop/no".into(),
            checkout_success_url_builder: Some("https://builder/ok".into()),
            checkout_cancel_url_builder: Some(" https://builder/no ".into()),
            ..RawSettings::default()
        })
        .unwrap();
        assert_eq!(
            both.checkout_return_urls(Some("builder")),
            ("https://builder/ok", "https://builder/no")
        );
        for other in [Some("website"), Some("client"), None] {
            assert_eq!(
                both.checkout_return_urls(other),
                ("https://shop/ok", "https://shop/no"),
                "{other:?}"
            );
        }
    }

    /// Stripe returns the buyer with the order: the surface's success page
    /// carries `order=<id>` (the app polls the order by it), and `cancel_url`
    /// is this node's cancel-return for the order, so an abandoned checkout is
    /// retired before the buyer goes on, as credits-server builds them.
    /// Without `PUBLIC_URL`, `cancel_url` is the surface's cancel page with
    /// `order=<id>&canceled=1`, Stripe refusing a relative one. The cancel
    /// landing is the order's surface with `order=<id>&canceled=1`.
    #[test]
    fn a_checkout_returns_the_buyer_with_its_order() {
        use crate::credits::{RawSettings, Settings};
        let settings = |public_url: Option<&str>| {
            Settings::parse(RawSettings {
                checkout_success_url: "https://shop/credits".into(),
                checkout_cancel_url: "https://shop/credits?from=stripe".into(),
                checkout_success_url_builder: Some("https://builder/ok".into()),
                checkout_cancel_url_builder: Some("https://builder/no".into()),
                public_url: public_url.map(str::to_string),
                ..RawSettings::default()
            })
            .unwrap()
        };
        let node = settings(Some("https://node.example/ "));
        assert_eq!(
            node.checkout_session_urls(None, "ord_ab12"),
            (
                "https://shop/credits?order=ord_ab12".to_string(),
                "https://node.example/shop-api/v1/pack-orders/ord_ab12/cancel-return".to_string()
            )
        );
        assert_eq!(
            node.checkout_session_urls(Some("builder"), "ord_ab12").0,
            "https://builder/ok?order=ord_ab12"
        );
        assert_eq!(
            settings(None).checkout_session_urls(None, "ord_ab12"),
            (
                "https://shop/credits?order=ord_ab12".to_string(),
                "https://shop/credits?from=stripe&order=ord_ab12&canceled=1".to_string()
            ),
            "no PUBLIC_URL: the surface's cancel page"
        );
        assert_eq!(
            node.checkout_cancel_landing(Some("builder"), "ord_ab12"),
            "https://builder/no?order=ord_ab12&canceled=1"
        );
        assert_eq!(
            node.checkout_cancel_landing(None, "a&b=c"),
            "https://shop/credits?from=stripe&order=a%26b%3Dc&canceled=1",
            "an id from the path is encoded, never a parameter of its own"
        );
        let hashed = Settings::parse(RawSettings {
            checkout_success_url: "https://x/#/credits".into(),
            checkout_cancel_url: "https://x/?tab=packs#/credits".into(),
            ..RawSettings::default()
        })
        .unwrap();
        assert_eq!(
            hashed.checkout_session_urls(None, "ord_ab12"),
            (
                "https://x/?order=ord_ab12#/credits".to_string(),
                "https://x/?tab=packs&order=ord_ab12&canceled=1#/credits".to_string()
            ),
            "a fragment stays last, so the page's server reads the query"
        );
    }

    #[test]
    fn the_pack_quantity_defaults_to_one_and_refuses_anything_malformed() {
        let q = |v: serde_json::Value| parse_pack_quantity(Some(&v), MAX_PACK_QUANTITY);
        assert_eq!(parse_pack_quantity(None, MAX_PACK_QUANTITY).unwrap(), 1);
        assert_eq!(q(json!(null)).unwrap(), 1);
        assert_eq!(q(json!(1)).unwrap(), 1);
        assert_eq!(q(json!(5)).unwrap(), 5);
        assert_eq!(
            q(json!(2.0)).unwrap(),
            2,
            "a whole number written as a float is that number"
        );
        for bad in [
            json!(0),
            json!(6),
            json!(-1),
            json!(2.5),
            json!("2"),
            json!(true),
            json!([2]),
            json!(1e300),
        ] {
            let err = q(bad.clone()).expect_err(&format!("{bad}"));
            assert!(
                format!("{err:?}").contains("between 1 and 5"),
                "{bad}: {err:?}"
            );
        }
    }
}
