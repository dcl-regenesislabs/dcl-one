//! The plain listener answers `/health` with `OK` while the process is up.
//! Its own test binary: a process installs one global recorder.
#![allow(clippy::unwrap_used, reason = "test support")]
#![cfg(unix)]

use axum::http::StatusCode;
use dcl_metrics::{PrometheusBuilder, Registry};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_plain_listener_answers_health_with_ok() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    Registry::new(&[])
        .unwrap()
        .listen(
            PrometheusBuilder::new(),
            format!("127.0.0.1:{port}").parse().unwrap(),
        )
        .unwrap();
    let response = reqwest::Client::new()
        .get(format!("http://127.0.0.1:{port}/health"))
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), "OK");
}
