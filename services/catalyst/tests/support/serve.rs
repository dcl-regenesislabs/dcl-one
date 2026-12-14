//! Launch a loopback serve process and verify that its own listener is healthy.
use std::{path::Path, time::Duration};

use reqwest::StatusCode;
use tokio::process::{Child, Command};

pub fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

pub fn tail(log: &Path) -> String {
    let text = std::fs::read(log)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(20)..].join("\n")
}

/// Each attempt needs a fresh log so a previous bind cannot satisfy startup.
pub fn configure_attempt(cmd: &mut Command, log: &Path, port: u16) {
    let file = std::fs::File::create(log).unwrap();
    cmd.env("HTTP_SERVER_PORT", port.to_string())
        .stdout(file.try_clone().unwrap())
        .stderr(file)
        .kill_on_drop(true);
}

/// Retry only an HTTP bind collision, within one deadline across all attempts.
pub async fn start(mut cmd: Command, name: &str, log: &Path, mut port: u16) -> (Child, String) {
    let client = reqwest::Client::new();
    tokio::time::timeout(Duration::from_secs(60), async {
        for _ in 0..5 {
            let addr = format!("127.0.0.1:{port}");
            let url = format!("http://{addr}");
            configure_attempt(&mut cmd, log, port);
            let mut child = cmd.spawn().unwrap();
            loop {
                if child.try_wait().unwrap().is_some() {
                    let last = tail(log);
                    assert!(
                        last.contains(&format!(
                            "binding {addr} (HTTP_SERVER_HOST + HTTP_SERVER_PORT)"
                        )) && last.contains("Address already in use"),
                        "serve {name} exited during startup: {last}"
                    );
                    port = free_port();
                    break;
                }
                // The port was free only at selection time. Read this child's
                // bind confirmation before asking any listener for health.
                let listening = std::fs::read_to_string(log).is_ok_and(|text| {
                    text.lines()
                        .any(|line| line.contains("catalyst listening") && line.contains(&addr))
                });
                if listening
                    && let Ok(resp) = client.get(format!("{url}/health")).send().await
                    && resp.status() == StatusCode::OK
                    && child.try_wait().unwrap().is_none()
                {
                    return (child, url);
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
        panic!("serve {name} lost the port race 5 times: {}", tail(log));
    })
    .await
    .unwrap_or_else(|_| panic!("serve {name} did not become healthy: {}", tail(log)))
}
