//! The read scope of the market's read routes ([`crate::db::read_scope`]):
//! every statement of a GET, a HEAD or a POST that only reads runs under the
//! request's statement bound, on every connection the route takes.
use std::time::Duration;

use axum::{
    extract::{MatchedPath, Request},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header::HeaderName},
    middleware::Next,
    response::Response,
};

use crate::db::read_scope::{self, ReadScope};

/// The POST routes that only read: the profile reads, the signature check,
/// the historical holdings reads and the profile faces read. Compared with
/// the end of the matched template, which carries the mount's prefix.
const READ_POSTS: &[&str] = &[
    "/lambdas/profiles",
    "/lambdas/profiles/metadata",
    "/lambdas/crypto/validate-signature",
    super::historical::READ_PATHS[0],
    super::historical::READ_PATHS[1],
    super::historical::READ_PATHS[2],
    super::historical::READ_PATHS[3],
    super::historical::READ_PATHS[4],
    super::profiles::faces::PATH,
];

/// The request id a read request echoes and its log lines carry.
const REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");
/// Cloudflare's id of the request, used when the client sent none.
const CF_RAY: HeaderName = HeaderName::from_static("cf-ray");
const REQUEST_ID_MAX: usize = 64;

/// Whether a request with `method` on the matched `template` only reads.
fn read_route(method: &Method, template: &str) -> bool {
    match *method {
        Method::GET | Method::HEAD => true,
        Method::POST => READ_POSTS.iter().any(|path| template.ends_with(path)),
        _ => false,
    }
}

/// The client's `x-request-id`, else `cf-ray`, when it is 1 to 64 letters,
/// digits and dashes; else a new one.
fn request_id(headers: &HeaderMap) -> String {
    [REQUEST_ID, CF_RAY]
        .iter()
        .filter_map(|name| headers.get(name)?.to_str().ok())
        .find(|id| {
            (1..=REQUEST_ID_MAX).contains(&id.len())
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        .map_or_else(|| uuid::Uuid::new_v4().simple().to_string(), str::to_owned)
}

/// Runs a read request inside its read scope, whose deadline is `timeout`
/// (the node's request timeout) from now, and echoes its request id. A read
/// request that saw a statement cancelled and then failed with a 500 or a
/// 502 answers the statement bound's 503 instead, whichever error carried
/// the cut out of the handler.
pub(super) async fn scoped(timeout: Option<Duration>, req: Request, next: Next) -> Response {
    let Some(route) = req
        .extensions()
        .get::<MatchedPath>()
        .map(MatchedPath::as_str)
        .filter(|template| read_route(req.method(), template))
        .map(str::to_owned)
    else {
        return next.run(req).await;
    };
    let id = request_id(req.headers());
    let scope = ReadScope::new(route, id.as_str(), timeout);
    let request = scope.clone();
    let mut response = read_scope::scope(scope, next.run(req)).await;
    if request.cut()
        && matches!(
            response.status(),
            StatusCode::INTERNAL_SERVER_ERROR | StatusCode::BAD_GATEWAY
        )
    {
        response = super::nft_reads::timed_out();
    }
    if let Ok(value) = HeaderValue::from_str(&id) {
        response.headers_mut().insert(REQUEST_ID, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, body::Body, routing::get};
    use tower::ServiceExt;

    #[test]
    fn reads_are_gets_heads_and_the_listed_posts() {
        for (method, template, read) in [
            (Method::GET, "/v1/lists", true),
            (Method::HEAD, "/lambdas/status", true),
            (Method::POST, "/lambdas/profiles", true),
            (Method::POST, "/lambdas/profiles/metadata", true),
            (Method::POST, "/marketplace-api/v1/profiles/faces", true),
            (Method::POST, "/v1/lists", false),
            (Method::POST, "/marketplace-api/v1/trades", false),
            (Method::PUT, "/v1/lists/{id}", false),
            (Method::DELETE, "/v1/picks/{item_id}", false),
            (Method::OPTIONS, "/v1/lists", false),
        ] {
            assert_eq!(read_route(&method, template), read, "{method} {template}");
        }
        for path in super::super::historical::READ_PATHS {
            assert!(
                read_route(&Method::POST, &format!("/shop-api{path}")),
                "{path}"
            );
        }
    }

    #[test]
    fn a_request_id_is_the_clients_when_well_formed() {
        let headers = |pairs: &[(&'static str, &str)]| {
            let mut map = HeaderMap::new();
            for (name, value) in pairs {
                map.insert(*name, HeaderValue::from_str(value).unwrap());
            }
            map
        };
        assert_eq!(
            request_id(&headers(&[("x-request-id", "abc-123")])),
            "abc-123"
        );
        assert_eq!(
            request_id(&headers(&[
                ("x-request-id", "a b"),
                ("cf-ray", "8f1e2d-EZE")
            ])),
            "8f1e2d-EZE"
        );
        for bad in ["", "a b", "x;y", &"a".repeat(65)] {
            let id = request_id(&headers(&[("x-request-id", bad)]));
            assert_eq!(id.len(), 32, "{bad:?} -> {id}");
            assert!(id.bytes().all(|b| b.is_ascii_hexdigit()), "{id}");
        }
    }

    /// The scope a handler sees: its route and request id.
    async fn seen() -> String {
        read_scope::current().map_or_else(
            || "none".to_owned(),
            |scope| format!("{} {}", scope.route(), scope.request_id()),
        )
    }

    async fn call(app: Router, method: Method, uri: &str) -> (StatusCode, Option<String>, String) {
        let response = app
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("x-request-id", "req-7")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let echoed = response
            .headers()
            .get(REQUEST_ID)
            .map(|v| v.to_str().unwrap().to_owned());
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, echoed, String::from_utf8(body.to_vec()).unwrap())
    }

    fn scoped_app(inner: Router) -> Router {
        Router::new().nest(
            "/shop-api",
            inner.layer(axum::middleware::from_fn(|req, next| {
                scoped(Some(Duration::from_secs(60)), req, next)
            })),
        )
    }

    #[tokio::test]
    async fn a_read_runs_in_a_scope_named_by_its_mounted_template() {
        let app = scoped_app(Router::new().route("/v1/things/{id}", get(seen).post(seen)));
        let (status, echoed, body) = call(app.clone(), Method::GET, "/shop-api/v1/things/9").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, "/shop-api/v1/things/{id} req-7");
        assert_eq!(echoed.as_deref(), Some("req-7"));
        let (_, echoed, body) = call(app, Method::POST, "/shop-api/v1/things/9").await;
        assert_eq!(body, "none", "a write runs outside any scope");
        assert_eq!(echoed, None);
    }

    #[tokio::test]
    async fn a_failed_read_with_a_cut_answers_the_statement_bound() {
        async fn cut_then_fail() -> StatusCode {
            read_scope::count_cut();
            StatusCode::INTERNAL_SERVER_ERROR
        }
        async fn cut_then_degrade() -> StatusCode {
            read_scope::count_cut();
            StatusCode::OK
        }
        async fn fail() -> StatusCode {
            StatusCode::BAD_GATEWAY
        }
        let app = scoped_app(
            Router::new()
                .route("/cut", get(cut_then_fail))
                .route("/degraded", get(cut_then_degrade))
                .route("/failed", get(fail)),
        );
        let expected =
            axum::body::to_bytes(super::super::nft_reads::timed_out().into_body(), usize::MAX)
                .await
                .unwrap();
        let (status, echoed, body) = call(app.clone(), Method::GET, "/shop-api/cut").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body.as_bytes(), expected);
        assert_eq!(echoed.as_deref(), Some("req-7"));
        let (status, _, _) = call(app.clone(), Method::GET, "/shop-api/degraded").await;
        assert_eq!(status, StatusCode::OK, "a degraded answer is kept");
        let (status, _, _) = call(app, Method::GET, "/shop-api/failed").await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "no cut, no rewrite");
    }

    #[tokio::test]
    async fn both_market_routers_scope_their_reads() {
        let state = super::super::tests::support::state_without_db();
        let (_, echoed, _) = call(
            super::super::router(state.clone()),
            Method::GET,
            "/lambdas/not-a-route",
        )
        .await;
        assert_eq!(echoed.as_deref(), Some("req-7"), "lambdas router GET");
        let (_, echoed, _) = call(
            super::super::router(state.clone()),
            Method::POST,
            "/lambdas/not-a-route",
        )
        .await;
        assert_eq!(echoed, None, "lambdas router write");
        let (_, echoed, _) = call(
            super::super::market_router(state.clone()),
            Method::GET,
            "/v1/indexes",
        )
        .await;
        assert_eq!(echoed.as_deref(), Some("req-7"), "market router GET");
        let (_, echoed, _) = call(
            super::super::market_router(state.clone()),
            Method::POST,
            super::super::profiles::faces::PATH,
        )
        .await;
        assert_eq!(echoed.as_deref(), Some("req-7"), "market router read POST");
        let (_, echoed, _) = call(
            super::super::market_router(state),
            Method::POST,
            "/v1/lists",
        )
        .await;
        assert_eq!(echoed, None, "market router write");
    }

    /// A statement Postgres cancelled (a 20 ms transaction-local bound).
    async fn cancelled(pool: &sqlx::PgPool) -> sqlx::Error {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL statement_timeout = '20ms'")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("SELECT pg_sleep(1)")
            .execute(&mut *tx)
            .await
            .unwrap_err()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_mapping_points_count_a_cut_once_per_request() {
        use axum::response::IntoResponse;
        let Some(pool) = crate::db::scratch::pool(1).await else {
            return;
        };
        let recorder = dcl_metrics::Registry::new(&[read_scope::FAMILIES])
            .unwrap()
            .builder(dcl_metrics::PrometheusBuilder::new())
            .unwrap()
            .build_recorder();
        let metrics = recorder.handle();
        let _recording = dcl_metrics::set_default_local_recorder(&recorder);
        let request = |route: &'static str| ReadScope::new(route, "t", None);
        read_scope::scope(request("/t/index"), async {
            let response = super::super::readers::index_read_error(cancelled(&pool).await);
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        })
        .await;
        read_scope::scope(request("/t/api"), async {
            let error = super::super::wire::ApiError::from(cancelled(&pool).await);
            assert_eq!(
                error.into_response().status(),
                StatusCode::INTERNAL_SERVER_ERROR,
                "the layer answers it with the bound's 503"
            );
        })
        .await;
        read_scope::scope(request("/t/owned"), async {
            let error = super::super::owned_items::ReadError::from(cancelled(&pool).await);
            assert!(matches!(error, super::super::owned_items::ReadError::Db(_)));
        })
        .await;
        read_scope::scope(request("/t/twice"), async {
            super::super::readers::index_read_error(cancelled(&pool).await);
            super::super::readers::index_read_error(cancelled(&pool).await);
        })
        .await;
        let rendered = metrics.render();
        let mut cuts: Vec<_> = rendered
            .lines()
            .filter(|l| l.starts_with("dcl_read_statements_cancelled_total"))
            .collect();
        cuts.sort_unstable();
        assert_eq!(
            cuts,
            ["/t/api", "/t/index", "/t/owned", "/t/twice"]
                .map(|route| format!(
                    r#"dcl_read_statements_cancelled_total{{route="{route}",statement="unnamed",reason="statement_bound"}} 1"#
                )),
            "{rendered}"
        );
    }

    #[tokio::test]
    async fn the_read_timeout_never_lengthens_the_scopes_bound() {
        let Some(pool) = crate::db::scratch::pool(1).await else {
            return;
        };
        let read = ReadScope::new("/t/bounded", "t", Some(Duration::from_secs(3)));
        let bound: f64 = read_scope::scope(read, async {
            let mut tx = pool.begin().await.unwrap();
            super::super::nft_reads::set_read_timeout(&mut tx).await.unwrap();
            sqlx::query_scalar(
                "SELECT (EXTRACT(EPOCH FROM current_setting('statement_timeout')::interval) * 1000)::float8",
            )
            .fetch_one(&mut *tx)
            .await
            .unwrap()
        })
        .await;
        assert!((2_800.0..=3_000.0).contains(&bound), "{bound}");
    }

    /// Every cancelled statement a market read path answers for goes
    /// through [`read_scope::observe`] (or [`read_scope::is_cancelled`]), so
    /// none escapes the cut counter. The job-side matchers retry or back off
    /// on their own budgets and are not request reads.
    #[test]
    fn no_market_code_matches_a_cancelled_statement_by_its_code() {
        const JOBS: &[(&str, usize)] = &[
            ("curation_attestation.rs", 1),
            ("ethereum_bid_refold.rs", 2),
            ("legacy_order_rebuild.rs", 1),
        ];
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if path.is_dir() {
                    walk(&path, out);
                } else if name.ends_with(".rs")
                    && name != "tests.rs"
                    && !name.ends_with("_tests.rs")
                {
                    out.push(path);
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/market");
        let mut files = Vec::new();
        walk(&root, &mut files);
        let mut found = std::collections::BTreeMap::new();
        for path in files {
            let text = std::fs::read_to_string(&path).unwrap();
            let code = without_test_modules(&text);
            let count = code.matches("\"57014\"").count();
            if count > 0 {
                found.insert(
                    path.strip_prefix(&root)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                    count,
                );
            }
        }
        let expected: std::collections::BTreeMap<String, usize> = JOBS
            .iter()
            .map(|(file, count)| ((*file).to_owned(), *count))
            .collect();
        assert_eq!(found, expected);
    }

    /// The bound's 503 keeps the router's CORS headers: the layer runs inside
    /// CORS on both routers, so CORS decorates the replacement. Every table is
    /// held under `ACCESS EXCLUSIVE`, so each route's first read is cut at the
    /// 10 s bound and the layer rewrites its 500 or 502. The lambdas router is
    /// asked through both of its CORS policies (a `/lambdas/` path and a shared
    /// one).
    #[tokio::test]
    async fn the_bounds_503_keeps_the_routers_cors_headers() {
        const ORIGIN: &str = "https://decentraland.org";
        let Some(db) =
            crate::db::scratch::OwnedDatabase::new("readcors", crate::db::scratch::Schema::Full, 8)
                .await
        else {
            return;
        };
        let state = std::sync::Arc::new(super::super::MarketplaceState::new(
            db.pool.clone(),
            crate::http::Outbound::for_tests(),
            super::super::Settings::for_tests(),
        ));
        let mut locker = db.pool.acquire().await.unwrap().detach();
        let mut tx = sqlx::Connection::begin(&mut locker).await.unwrap();
        sqlx::query("SET LOCAL idle_in_transaction_session_timeout = 0")
            .execute(&mut *tx)
            .await
            .unwrap();
        let tables: String = sqlx::query_scalar(
            "SELECT string_agg(format('%I.%I', n.nspname, c.relname), ', ') FROM pg_class c \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE c.relkind IN ('r', 'p') \
               AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
               AND n.nspname NOT LIKE 'pg_toast%'",
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "LOCK TABLE {tables} IN ACCESS EXCLUSIVE MODE"
        )))
        .execute(&mut *tx)
        .await
        .unwrap();
        let ask = |app: Router, uri: &'static str| async move {
            let response = app
                .oneshot(
                    Request::builder()
                        .uri(uri)
                        .header(axum::http::header::ORIGIN, ORIGIN)
                        .header(REQUEST_ID, "req-7")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let headers = response.headers().clone();
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            (uri, status, headers, body)
        };
        let answers = futures::future::join_all([
            ask(
                super::super::router(state.clone()),
                "/lambdas/outfits/0x00000000000000000000000000000000000000a1",
            ),
            ask(super::super::router(state.clone()), "/v1/trades-mirror"),
            ask(super::super::market_router(state), "/v1/trades-mirror"),
        ])
        .await;
        tx.rollback().await.unwrap();
        drop(locker);
        let bound =
            axum::body::to_bytes(super::super::nft_reads::timed_out().into_body(), usize::MAX)
                .await
                .unwrap();
        for (uri, status, headers, body) in answers {
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}");
            assert_eq!(body, bound, "{uri}: the bound's 503");
            assert!(
                headers.contains_key(axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN),
                "{uri}: CORS on the bound's 503: {headers:?}"
            );
            assert_eq!(
                headers.get(REQUEST_ID).map(|v| v.to_str().unwrap()),
                Some("req-7"),
                "{uri}"
            );
        }
        db.drop().await;
    }

    /// One stalled read, many requests: twelve catalogue reads (two each of
    /// six routes) wait on the one MANA/USD rate read while
    /// `economy.price_snapshots` is held under `ACCESS EXCLUSIVE`. The request
    /// that leads the read is cut at the 10 s bound, and every request that
    /// waited on it takes that failure instead of reading again in turn: all
    /// twelve answer the bound's 503 within one bound. The leader is counted
    /// under `statement_bound`, each waiter once under `shared`, with a warn
    /// line naming the leader's request.
    #[tokio::test(flavor = "current_thread")]
    async fn a_stalled_shared_read_answers_every_waiter_within_one_bound() {
        const URIS: [&str; 6] = [
            "/v3/catalog/unified",
            "/v3/catalog/items",
            "/v3/catalog/related?itemId=1&contractAddress=0x00000000000000000000000000000000000000a1&network=MATIC",
            "/v3/catalog/trending",
            "/v3/catalog/suggested",
            "/v3/catalog/suggest?search=ab",
        ];
        let Some(db) = crate::db::scratch::OwnedDatabase::new(
            "readshared",
            crate::db::scratch::Schema::Full,
            8,
        )
        .await
        else {
            return;
        };
        let recorder = dcl_metrics::Registry::new(&[read_scope::FAMILIES])
            .unwrap()
            .builder(dcl_metrics::PrometheusBuilder::new())
            .unwrap()
            .build_recorder();
        let metrics = recorder.handle();
        let _recording = dcl_metrics::set_default_local_recorder(&recorder);
        let logs = super::super::tests::support::Logs::capture();
        let state = std::sync::Arc::new(super::super::MarketplaceState::new(
            db.pool.clone(),
            crate::http::Outbound::for_tests(),
            super::super::Settings::for_tests(),
        ));
        let mut locker = db.pool.acquire().await.unwrap().detach();
        let mut tx = sqlx::Connection::begin(&mut locker).await.unwrap();
        sqlx::query("SET LOCAL idle_in_transaction_session_timeout = 0")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("LOCK TABLE economy.price_snapshots IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await
            .unwrap();
        let started = std::time::Instant::now();
        let answers =
            futures::future::join_all(URIS.iter().chain(&URIS).enumerate().map(|(n, uri)| {
                let app = super::super::market_router(state.clone());
                async move {
                    let id = format!("census-{n}");
                    let response = app
                        .oneshot(
                            Request::builder()
                                .uri(*uri)
                                .header(REQUEST_ID, id.as_str())
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    let elapsed = started.elapsed();
                    let status = response.status();
                    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                        .await
                        .unwrap();
                    (*uri, id, status, body, elapsed)
                }
            }))
            .await;
        tx.rollback().await.unwrap();
        drop(locker);
        let bound =
            axum::body::to_bytes(super::super::nft_reads::timed_out().into_body(), usize::MAX)
                .await
                .unwrap();
        for (uri, id, status, body, elapsed) in &answers {
            assert_eq!(*status, StatusCode::SERVICE_UNAVAILABLE, "{uri} ({id})");
            assert_eq!(*body, bound, "{uri} ({id}): the bound's 503");
            assert!(
                *elapsed < read_scope::STATEMENT_BOUND + Duration::from_secs(3),
                "{uri} ({id}) answered after {elapsed:?}: one bound, not one per waiter"
            );
        }

        let text = logs.take();
        let cuts: Vec<_> = text
            .lines()
            .filter(|l| l.contains("read statement cancelled"))
            .collect();
        assert_eq!(cuts.len(), 12, "one cut line per request:\n{text}");
        let leads: Vec<_> = cuts
            .iter()
            .filter(|l| l.contains("reason=\"statement_bound\""))
            .collect();
        assert_eq!(leads.len(), 1, "one request ran the read:\n{text}");
        let field = |line: &str, name: &str| {
            let at = line.find(&format!(" {name}=")).unwrap_or_else(|| {
                panic!("no {name} in {line}");
            });
            line[at + name.len() + 2..]
                .split(' ')
                .next()
                .unwrap()
                .to_owned()
        };
        let leader = field(leads[0], "request_id");
        let leader_route = field(leads[0], "route");
        let mut waiters: Vec<_> = cuts
            .iter()
            .filter(|l| l.contains("reason=\"shared\""))
            .map(|l| {
                assert_eq!(field(l, "shared_from"), leader, "{l}");
                assert_eq!(field(l, "statement"), "\"economy.mana_usd\"", "{l}");
                assert!(!l.contains("bound_ms="), "{l}");
                field(l, "request_id")
            })
            .collect();
        waiters.sort_unstable();
        let mut others: Vec<_> = (0..12)
            .map(|n| format!("census-{n}"))
            .filter(|id| *id != leader)
            .collect();
        others.sort_unstable();
        assert_eq!(waiters, others, "every other request waited:\n{text}");

        let rendered = metrics.render();
        let mut counted: Vec<_> = rendered
            .lines()
            .filter(|l| l.starts_with("dcl_read_statements_cancelled_total"))
            .collect();
        counted.sort_unstable();
        let mut expected: Vec<_> = URIS
            .iter()
            .map(|uri| uri.split('?').next().unwrap())
            .flat_map(|route| {
                let shared = if route == leader_route { 1 } else { 2 };
                let line = |reason: &str, n: u32| {
                    format!(
                        r#"dcl_read_statements_cancelled_total{{route="{route}",statement="economy.mana_usd",reason="{reason}"}} {n}"#
                    )
                };
                let mut lines = vec![line("shared", shared)];
                if route == leader_route {
                    lines.push(line("statement_bound", 1));
                }
                lines
            })
            .collect();
        expected.sort_unstable();
        assert_eq!(counted, expected, "{rendered}");
        db.drop().await;
    }

    /// `text` up to its first inline `#[cfg(test)] mod … {`.
    fn without_test_modules(text: &str) -> &str {
        text.match_indices("\n#[cfg(test)]\nmod ")
            .find(|(at, marker)| {
                text[at + marker.len()..]
                    .lines()
                    .next()
                    .is_some_and(|line| line.trim_end().ends_with('{'))
            })
            .map_or(text, |(at, _)| &text[..at])
    }
}
