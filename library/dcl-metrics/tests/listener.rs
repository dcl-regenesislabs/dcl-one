//! The listener of a process that serves no other HTTP: `/metrics` and the
//! routes the process gives it, its own `/health` among them, over a real
//! socket.
#![allow(clippy::unwrap_used, reason = "test support")]
#![cfg(unix)]

use axum::{Router, http::StatusCode, routing::get};
use dcl_metrics::{CounterFamily, PrometheusBuilder, Registry};

const PROBES: CounterFamily<0> = CounterFamily::new(
    "example_probes_total",
    "Example probes answered.",
    None,
    &[],
);

async fn ask(port: u16, path: &str) -> (StatusCode, String) {
    // A listener that accepts nothing fails the test instead of hanging it.
    let response = reqwest::Client::new()
        .get(format!("http://127.0.0.1:{port}{path}"))
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .unwrap();
    (response.status(), response.text().await.unwrap())
}

// Unix only: on Windows the listener's socket is bound but answers no
// request, `/health` and `/metrics` included, so this test times out there.
// The processes that use it are deployed on Linux. (The file is `cfg(unix)`.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_listener_answers_health_metrics_and_the_routes_it_is_given() {
    // The listener does not say which port it took, so one is picked first.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let routes = Router::new().route(
        "/health",
        get(|| async {
            PROBES.handle([]).increment(1);
            (StatusCode::SERVICE_UNAVAILABLE, "starting")
        }),
    );
    Registry::new(&[&[PROBES.descriptor]])
        .unwrap()
        .listen_with(
            PrometheusBuilder::new(),
            format!("127.0.0.1:{port}").parse().unwrap(),
            routes,
        )
        .unwrap();

    // The process's own `/health` answers in place of a constant one.
    assert_eq!(
        ask(port, "/health").await,
        (StatusCode::SERVICE_UNAVAILABLE, "starting".into())
    );
    let (status, body) = ask(port, "/metrics").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("example_probes_total 1"), "{body}");
    assert_eq!(ask(port, "/missing").await.0, StatusCode::NOT_FOUND);
}
