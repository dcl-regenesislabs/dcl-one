//! Relay policy regressions at the HTTP and RPC boundaries.
use super::*;
use axum::extract::ConnectInfo;
use std::net::SocketAddr;

async fn client_request(
    app: &axum::Router,
    path: &str,
    peer: &str,
    claimed: &str,
) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(path)
                .extension(ConnectInfo(peer.parse::<SocketAddr>().unwrap()))
                .header("x-real-ip", claimed)
                .header("x-forwarded-for", claimed)
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn relay_policy_throttles_before_parsing_across_aliases_and_ignores_spoofed_headers() {
    let state = state(lazy_pool(), Settings::for_tests());
    let app =
        super::super::router(state.clone()).nest("/transactions-api", super::super::router(state));
    for n in 0..30 {
        let path = if n % 2 == 0 {
            "/v1/transactions"
        } else {
            "/transactions-api/v1/transactions"
        };
        let response =
            client_request(&app, path, "203.0.113.1:1234", &format!("198.51.100.{n}")).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    let response = client_request(
        &app,
        "/v1/transactions",
        "203.0.113.1:5678",
        "198.51.100.200",
    )
    .await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(response.headers().contains_key("retry-after"));
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body["not_sent"], true);
    assert_eq!(body["code"], "rate_limited");
    assert!(body.get("quota").is_none());
    assert_eq!(
        client_request(
            &app,
            "/v1/transactions",
            "203.0.113.2:1234",
            "198.51.100.200"
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn relay_policy_trusts_only_configured_proxies_and_groups_ipv6_sources() {
    let app = router(state(
        lazy_pool(),
        Settings {
            trusted_proxy_cidrs: vec!["10.0.0.0/8".parse().unwrap()],
            ..Settings::for_tests()
        },
    ));
    for n in 0..30 {
        assert_eq!(
            client_request(
                &app,
                "/v1/transactions",
                "10.0.0.1:1234",
                &format!("2001:db8:1:1::{n:x}")
            )
            .await
            .status(),
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        client_request(
            &app,
            "/v1/transactions",
            "10.0.0.2:1234",
            "2001:db8:1:1::ffff"
        )
        .await
        .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        client_request(&app, "/v1/transactions", "10.0.0.1:1234", "2001:db8:1:2::1")
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
}

type RpcRequests = Arc<Mutex<Vec<Value>>>;
async fn recording_rpc(chain: String) -> (String, RpcRequests) {
    let requests: RpcRequests = Arc::default();
    let seen = requests.clone();
    let app = axum::Router::new().route(
        "/",
        post(move |Json(request): Json<Value>| {
            let chain = chain.clone();
            let seen = seen.clone();
            async move {
                seen.lock().unwrap().push(request.clone());
                Json(
                    reqwest::Client::new()
                        .post(chain)
                        .json(&request)
                        .send()
                        .await
                        .unwrap()
                        .json::<Value>()
                        .await
                        .unwrap(),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{address}"), requests)
}

#[tokio::test]
async fn relay_policy_simulates_the_selected_direct_and_oz_broadcasters() {
    let _mirror_rows = crate::market::tests::support::MIRROR_STATE_LOCK
        .lock()
        .await;
    let Some(pool) = scratch_pool().await else {
        return;
    };
    seed_collection(&pool, COLLECTION).await;
    for direct in [false, true] {
        let (chain, _) = spawn_fake_chain().await;
        let (rpc, seen) = recording_rpc(chain).await;
        let relayer_key = PrivateKeySigner::random();
        let state = state(
            pool.clone(),
            Settings {
                polygon_rpc_url: Some(rpc),
                oz_relayer_url: Some(spawn_fake_relayer().await),
                oz_relayer_id: Some("relayer-under-test".into()),
                oz_relayer_api_key: Some("api-key-under-test".into()),
                meta_tx_broadcast_enabled: true,
                relayer_private_key: Some(hex::encode(relayer_key.to_bytes())),
                ..Settings::for_tests()
            },
        );
        state
            .relayer_control
            .set_signer(
                if direct {
                    super::super::admin::SignerPreference::Direct
                } else {
                    super::super::admin::SignerPreference::Oz
                },
                "token:economy-admin",
            )
            .await
            .unwrap();
        let key = PrivateKeySigner::random();
        let user = format!("{:#x}", key.address());
        let (status, body) = post_transaction(
            &router(state),
            &user,
            COLLECTION,
            &signed_split_calldata(&key, FS),
        )
        .await;
        assert_eq!(status, 200, "{body}");
        let expected = if direct {
            format!("{:#x}", relayer_key.address())
        } else {
            OZ_BROADCASTER.into()
        };
        {
            let requests = seen.lock().unwrap();
            let estimates: Vec<_> = requests
                .iter()
                .filter(|r| r["method"] == "eth_estimateGas")
                .collect();
            assert!(!estimates.is_empty());
            for request in estimates {
                assert_eq!(request["params"][0]["from"], expected);
            }
        }
        cleanup_user(&pool, &user).await;
    }
    RelayerControl::new(pool)
        .set_signer(
            super::super::admin::SignerPreference::Auto,
            "token:economy-admin",
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn relay_policy_gas_flag_precedes_configuration_and_updates_without_rebuilding_state() {
    let _mirror_rows = crate::market::tests::support::MIRROR_STATE_LOCK
        .lock()
        .await;
    let Some(pool) = scratch_pool().await else {
        return;
    };
    seed_collection(&pool, COLLECTION).await;
    let (chain, raws) = spawn_fake_chain().await;
    let flags = crate::market::features::DappsFlags::for_tests(&[]);
    let relayer_key = PrivateKeySigner::random();
    let state = State::new(
        pool.clone(),
        Outbound::for_tests(),
        Settings {
            polygon_rpc_url: Some(chain),
            max_gas_price_allowed_in_wei: Some(500_000_000),
            meta_tx_broadcast_enabled: true,
            relayer_private_key: Some(hex::encode(relayer_key.to_bytes())),
            ..Settings::for_tests()
        },
    )
    .unwrap()
    .with_flags(flags.clone());
    let app = router(Arc::new(state));
    let key = PrivateKeySigner::random();
    let user = format!("{:#x}", key.address());
    let calldata = signed_split_calldata(&key, FS);
    let (status, body) = post_transaction(&app, &user, COLLECTION, &calldata).await;
    assert_eq!(status, 503, "fallback: {body}");
    assert_eq!(body["code"], "high_congestion");
    flags.set_variant_for_tests("max-gas-price-allowed", json!("2000000000"));
    assert_eq!(
        post_transaction(&app, &user, COLLECTION, &calldata).await.0,
        200
    );
    flags.set_variant_for_tests("max-gas-price-allowed", json!("100000000"));
    assert_eq!(
        post_transaction(&app, &user, COLLECTION, &calldata).await.0,
        503
    );
    flags.set_for_tests("max-gas-price-allowed", false);
    assert_eq!(
        post_transaction(&app, &user, COLLECTION, &calldata).await.0,
        503
    );
    // A variant switched off, or one without a payload value, falls back to configuration:
    // even a generous variant value is ignored then.
    for variant in [
        json!({ "enabled": false, "payload": { "value": "2000000000" } }),
        json!({ "payload": { "value": "2000000000" } }),
        json!({ "name": "no-payload", "enabled": true }),
        json!({ "payload": { "value": null } }),
        json!(null),
    ] {
        flags.set_variant_object_for_tests("max-gas-price-allowed", true, variant.clone());
        let (status, body) = post_transaction(&app, &user, COLLECTION, &calldata).await;
        assert_eq!(status, 503, "{variant}: {body}");
        assert_eq!(body["code"], "high_congestion", "{variant}: config applies");
    }
    flags.set_variant_object_for_tests(
        "max-gas-price-allowed",
        false,
        json!({ "payload": { "value": "not-a-number" } }),
    );
    let (status, body) = post_transaction(&app, &user, COLLECTION, &calldata).await;
    assert_eq!(
        body["code"], "high_congestion",
        "a disabled flag is never read: {body}"
    );
    assert_eq!(status, 503);
    for malformed in [
        json!("not-a-number"),
        json!(""),
        json!("-1"),
        json!(1.5),
        json!(2_000_000_000u64),
        json!({}),
    ] {
        flags.set_variant_for_tests("max-gas-price-allowed", malformed.clone());
        let (status, body) = post_transaction(&app, &user, COLLECTION, &calldata).await;
        assert_eq!(status, 503, "{malformed}: {body}");
        assert_ne!(
            body["code"], "high_congestion",
            "{malformed} refuses: {body}"
        );
        assert_eq!(body["not_sent"], true);
    }
    assert_eq!(raws.lock().unwrap().len(), 1, "no refused request was sent");
    cleanup_user(&pool, &user).await;
}

/// Store-minter setup on a proven collection passes the network gas ceiling, and
/// nothing else does: a wider minter list keeps the ceiling, and the allowlist,
/// the wallet quota and the direct signer's fee cap still apply.
#[tokio::test]
async fn relay_policy_exempts_only_genuine_creator_setup_from_the_gas_ceiling() {
    use super::super::creator_gas::setMintersCall;
    let _mirror_rows = crate::market::tests::support::MIRROR_STATE_LOCK
        .lock()
        .await;
    let Some(pool) = scratch_pool().await else {
        return;
    };
    seed_collection(&pool, COLLECTION).await;
    let (chain, raws) = spawn_fake_chain().await;
    let relayer_key = PrivateKeySigner::random();
    let app = |fee_cap| {
        let relay_state = state(
            pool.clone(),
            Settings {
                polygon_rpc_url: Some(chain.clone()),
                max_gas_price_allowed_in_wei: Some(500_000_000),
                max_transactions_per_day: 1,
                meta_tx_broadcast_enabled: true,
                relayer_private_key: Some(hex::encode(relayer_key.to_bytes())),
                relayer_max_fee_per_gas_wei: fee_cap,
                ..Settings::for_tests()
            },
        );
        router(relay_state.clone()).nest("/transactions-api", router(relay_state))
    };
    let store = crate::policy_entry::manager_routes(crate::types::ChainId::POLYGON)
        .unwrap()
        .collection_store;
    let set_minters = |minters: Vec<Address>| {
        let values = vec![true; minters.len()];
        setMintersCall {
            _minters: minters,
            _values: values,
        }
        .abi_encode()
    };
    let mut users = Vec::new();
    let mut user = || {
        let key = PrivateKeySigner::random();
        users.push(format!("{:#x}", key.address()));
        key
    };

    let capped = user();
    let (status, body) = post_transaction(
        &app(Some(1)),
        &format!("{:#x}", capped.address()),
        COLLECTION,
        &signed_split_calldata(&capped, &set_minters(vec![store])),
    )
    .await;
    assert_eq!(status, 503, "{body}");
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|m| m.contains("RELAYER_MAX_FEE_PER_GAS_WEI")),
        "the direct signer's fee cap still applies: {body}"
    );
    assert!(raws.lock().unwrap().is_empty());

    let app = app(None);
    let creator = user();
    let from = format!("{:#x}", creator.address());
    let other = Address::repeat_byte(0x22);
    let (status, body) = post_transaction(
        &app,
        &from,
        COLLECTION,
        &signed_split_calldata(&creator, &set_minters(vec![store, other])),
    )
    .await;
    assert_eq!(status, 503, "{body}");
    assert_eq!(
        body["code"], "high_congestion",
        "a wider minter list: {body}"
    );
    let setup = signed_split_calldata(&creator, &set_minters(vec![store]));
    let (status, body) = post_transaction(&app, &from, COLLECTION, &setup).await;
    assert_eq!(status, 200, "store-minter setup passes the ceiling: {body}");
    assert_eq!(raws.lock().unwrap().len(), 1);
    let (status, body) = post_transaction(&app, &from, COLLECTION, &setup).await;
    assert_eq!(status, 429, "the wallet quota still applies: {body}");

    let outsider = user();
    let (status, body) = post_transaction(
        &app,
        &format!("{:#x}", outsider.address()),
        "0x00000000000000000000000000000000000b0b00",
        &signed_split_calldata(&outsider, &set_minters(vec![store])),
    )
    .await;
    assert_eq!(status, 400, "the allowlist still applies: {body}");
    assert_eq!(raws.lock().unwrap().len(), 1);
    for path in ["/v1/transactions", "/transactions-api/v1/transactions"] {
        let revoker = user();
        let from = format!("{:#x}", revoker.address());
        let revoke = setMintersCall {
            _minters: vec![store],
            _values: vec![false],
        }
        .abi_encode();
        let (status, text) = send(
            &app,
            "POST",
            path,
            Some(tx_body(
                &from,
                COLLECTION,
                &signed_split_calldata(&revoker, &revoke),
            )),
            &[],
        )
        .await;
        assert_eq!(
            status, 200,
            "revocation passes congestion on {path}: {text}"
        );
        let (status, text) = send(
            &app,
            "POST",
            path,
            Some(tx_body(
                &from,
                COLLECTION,
                &signed_split_calldata(&revoker, &revoke),
            )),
            &[],
        )
        .await;
        assert_eq!(
            status, 429,
            "revocation still spends wallet quota on {path}: {text}"
        );
    }
    assert_eq!(
        raws.lock().unwrap().len(),
        3,
        "only the grant and two revocations were sent"
    );
    for user in users {
        cleanup_user(&pool, &user).await;
    }
}

#[tokio::test]
async fn relay_policy_diagnoses_neighboring_nonces_without_accepting_them() {
    let _mirror_rows = crate::market::tests::support::MIRROR_STATE_LOCK
        .lock()
        .await;
    let Some(pool) = scratch_pool().await else {
        return;
    };
    seed_collection(&pool, COLLECTION).await;
    let nonce = Arc::new(std::sync::atomic::AtomicU64::new(7));
    let (chain, raws) = spawn_fake_chain_with_nonce(nonce.clone()).await;
    let relayer_key = PrivateKeySigner::random();
    let app = router(state(
        pool.clone(),
        Settings {
            polygon_rpc_url: Some(chain),
            meta_tx_broadcast_enabled: true,
            relayer_private_key: Some(hex::encode(relayer_key.to_bytes())),
            ..Settings::for_tests()
        },
    ));
    let key = PrivateKeySigner::random();
    let user = format!("{:#x}", key.address());
    for combined in [false, true] {
        for signed in [6_u64, 8] {
            let calldata = if combined {
                signed_combined_calldata_at(&key, FS, U256::from(signed))
            } else {
                signed_split_calldata_at(&key, FS, U256::from(signed))
            };
            let (status, body) = post_transaction(&app, &user, COLLECTION, &calldata).await;
            assert_eq!(status, 400, "{body}");
            assert_eq!(body["code"], "invalid_transaction");
            assert_eq!(body["reason"], "stale_meta_transaction_nonce");
            assert_eq!(body["expectedNonce"], "7");
            assert_eq!(body["signedNonce"], signed.to_string());
            assert_eq!(body["not_sent"], true);
        }
    }
    nonce.store(0, std::sync::atomic::Ordering::SeqCst);
    let (status, body) = post_transaction(
        &app,
        &user,
        COLLECTION,
        &signed_split_calldata_at(&key, FS, U256::MAX),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert!(body.get("reason").is_none(), "zero must not wrap: {body}");
    let attacker = PrivateKeySigner::random();
    let (_, body) = post_transaction(
        &app,
        &user,
        COLLECTION,
        &signed_split_calldata_as(key.address(), &attacker, FS),
    )
    .await;
    assert!(
        body.get("reason").is_none(),
        "an invalid signature is not a nonce diagnosis: {body}"
    );
    assert_eq!(row_count(&pool, &user).await, 0);
    assert!(raws.lock().unwrap().is_empty());
}

#[tokio::test]
async fn relay_policy_refuses_exhausted_wallets_before_gas_work() {
    let _mirror_rows = crate::market::tests::support::MIRROR_STATE_LOCK
        .lock()
        .await;
    let Some(pool) = scratch_pool().await else {
        return;
    };
    seed_collection(&pool, COLLECTION).await;
    let (chain, raws) = spawn_fake_chain().await;
    let (rpc, seen) = recording_rpc(chain).await;
    let relayer_key = PrivateKeySigner::random();
    let app = router(state(
        pool.clone(),
        Settings {
            polygon_rpc_url: Some(rpc),
            max_transactions_per_day: 1,
            max_gas_price_allowed_in_wei: Some(2_000_000_000),
            meta_tx_broadcast_enabled: true,
            relayer_private_key: Some(hex::encode(relayer_key.to_bytes())),
            ..Settings::for_tests()
        },
    ));
    let key = PrivateKeySigner::random();
    let user = format!("{:#x}", key.address());
    assert_eq!(
        post_transaction(&app, &user, COLLECTION, &signed_split_calldata(&key, FS))
            .await
            .0,
        200
    );
    seen.lock().unwrap().clear();
    let (status, body) =
        post_transaction(&app, &user, COLLECTION, &signed_split_calldata(&key, FS)).await;
    assert_eq!(status, 429, "{body}");
    assert_eq!(body["code"], "quota_reached");
    assert_eq!(body["quota"], 1);
    assert_eq!(body["not_sent"], true);
    assert!(
        !seen
            .lock()
            .unwrap()
            .iter()
            .any(|r| r["method"] == "eth_estimateGas" || r["method"] == "eth_gasPrice")
    );
    assert_eq!(raws.lock().unwrap().len(), 1);
    assert_eq!(row_count(&pool, &user).await, 1);
    assert!(body["retryAt"].is_i64());
    cleanup_user(&pool, &user).await;
}

#[tokio::test]
async fn relay_policy_throttled_named_requests_never_claim_the_previous_call_was_not_sent() {
    let app = router(state(lazy_pool(), Settings::for_tests()));
    for _ in 0..30 {
        client_request(&app, "/v1/transactions", "203.0.113.9:1234", "203.0.113.9").await;
    }
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/transactions")
                .extension(ConnectInfo(
                    "203.0.113.9:1234".parse::<SocketAddr>().unwrap(),
                ))
                .header(
                    crate::shared::auth_relays::HEADER,
                    Uuid::new_v4().to_string(),
                )
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(body.get("not_sent").is_none(), "{body}");
}

#[test]
fn relay_policy_metrics_count_real_handler_refusals_with_bounded_labels() {
    let registry = dcl_metrics::Registry::new(&[super::super::metrics::FAMILIES]).unwrap();
    let recorder = registry
        .build_recorder(dcl_metrics::PrometheusBuilder::new())
        .unwrap();
    let handle = recorder.handle();
    dcl_metrics::with_local_recorder(&recorder, || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let app = router(state(lazy_pool(), Settings::for_tests()));
                for _ in 0..31 {
                    client_request(&app, "/v1/transactions", "203.0.113.5:1234", "203.0.113.5")
                        .await;
                }
            });
    });
    let scrape = handle.render();
    assert!(
        scrape.contains("catalyst_relay_requests_total{result=\"not_sent\"} 30"),
        "{scrape}"
    );
    assert!(
        scrape.contains("catalyst_relay_requests_total{result=\"rate_limited\"} 1"),
        "{scrape}"
    );
    assert!(
        scrape.contains("catalyst_relay_validation_total{reason=\"schema\"} 30"),
        "{scrape}"
    );
    assert!(
        scrape.contains("catalyst_relay_request_duration_seconds_count{result=\"rate_limited\"} 1"),
        "{scrape}"
    );
    assert!(!scrape.contains("203.0.113.5"));
}

#[tokio::test]
async fn relay_policy_missing_oz_broadcaster_is_unavailable_before_quota() {
    let _mirror_rows = crate::market::tests::support::MIRROR_STATE_LOCK
        .lock()
        .await;
    let Some(pool) = scratch_pool().await else {
        return;
    };
    seed_collection(&pool, COLLECTION).await;
    let oz = axum::Router::new()
        .route(
            "/api/v1/relayers/",
            axum::routing::get(|| async { Json(json!({"data": [{"address": OZ_BROADCASTER}]})) }),
        )
        .route(
            "/api/v1/relayers/{id}",
            axum::routing::get(|| async { Json(json!({"data": {"network_type": "evm"}})) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, oz).await.unwrap();
    });
    let (chain, raws) = spawn_fake_chain().await;
    let (rpc, seen) = recording_rpc(chain).await;
    let app = oz_app_over_chain(&pool, format!("http://{address}"), rpc);
    let key = PrivateKeySigner::random();
    let user = format!("{:#x}", key.address());
    let (status, body) =
        post_transaction(&app, &user, COLLECTION, &signed_split_calldata(&key, FS)).await;
    assert_eq!(status, 503, "{body}");
    assert_eq!(body["not_sent"], true);
    assert!(
        !seen
            .lock()
            .unwrap()
            .iter()
            .any(|r| r["method"] == "eth_estimateGas")
    );
    assert_eq!(row_count(&pool, &user).await, 0);
    assert!(raws.lock().unwrap().is_empty());
}
