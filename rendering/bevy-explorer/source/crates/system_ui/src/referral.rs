//! Referral attribution for new accounts once their first profile is deployed:
//! `POST /v1/referral-progress {"referrer"}` attributes a launch's inviter, then
//! `PATCH /v1/referral-progress` marks the account signed up.

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use bevy::{
    prelude::*,
    tasks::{IoTaskPool, Task},
};
use common::{
    base_domain::{self, Service},
    util::{reqwest_client, TaskCompat, TaskExt},
};
use comms::profile::CurrentUserProfile;
use wallet::Wallet;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const RETRY_DELAY: Duration = Duration::from_secs(2);
const HOLD_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_CONFIRM_BODY_BYTES: usize = 1024 * 1024;
const REFERRAL_PATH: &str = "/v1/referral-progress";

pub(crate) struct ReferralPlugin;

impl Plugin for ReferralPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<LaunchReferrer>()
            .init_resource::<ReferralRegistration>()
            .add_systems(Update, drive);
    }
}

/// Validated inviter address from `--referrer`, a `decentraland://` deep link, or web `?referrer=`.
#[derive(Resource, Default, Clone, Debug, PartialEq, Eq)]
pub struct LaunchReferrer(Option<String>);

impl LaunchReferrer {
    pub fn from_option(raw: Option<&str>) -> Self {
        Self(raw.and_then(parse_referrer))
    }
}

fn parse_referrer(raw: &str) -> Option<String> {
    let hex = raw.strip_prefix("0x")?;
    (hex.len() == 40 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| raw.to_ascii_lowercase())
}

#[cfg(not(target_arch = "wasm32"))]
async fn read_capped_body(mut response: reqwest::Response, limit: usize) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len().saturating_add(chunk.len()) > limit {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some(body)
}

#[cfg(target_arch = "wasm32")]
async fn read_capped_body(response: reqwest::Response, limit: usize) -> Option<Vec<u8>> {
    let bytes = response.bytes().await.ok()?;
    (bytes.len() <= limit).then(|| bytes.to_vec())
}

/// Confirm the catalyst holds no active profile entity for `address`. Fails closed on any error
/// because `/lambdas/profiles` returns `[]` on lookup errors while `/content/entities/active`
/// returns 5xx.
pub(crate) async fn confirm_new(address: &str) -> bool {
    let catalyst = base_domain::service(Service::Catalyst);
    confirm_new_at(&catalyst, address, &reqwest_client(), REQUEST_TIMEOUT).await
}

async fn confirm_new_at(
    catalyst: &str,
    address: &str,
    client: &reqwest::Client,
    timeout: Duration,
) -> bool {
    let url = format!("{}/content/entities/active", catalyst.trim_end_matches('/'));
    async_std::future::timeout(timeout, async {
        let response = client
            .post(url)
            .header("accept", "application/json")
            .header("content-type", "application/json")
            .body(serde_json::json!({ "pointers": [address] }).to_string())
            .send()
            .await
            .ok()?;
        if response.status() != reqwest::StatusCode::OK {
            crate::login::client_login::drain(response).await;
            return Some(false);
        }
        let Some(bytes) = read_capped_body(response, MAX_CONFIRM_BODY_BYTES).await else {
            return Some(false);
        };
        let body: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        Some(body.as_array().is_some_and(Vec::is_empty))
    })
    .await
    .ok()
    .flatten()
    .unwrap_or(false)
}

#[derive(Clone)]
struct Awaiting {
    address: String,
    referrer: Option<String>,
}

#[derive(Resource, Default)]
pub(crate) struct ReferralRegistration {
    awaiting: Option<Awaiting>,
    task: Option<Task<()>>,
    hold_until: Option<web_time::Instant>,
    gone: Arc<AtomicBool>,
}

impl ReferralRegistration {
    pub(crate) fn login_completed(
        &mut self,
        wallet: &Wallet,
        guest_account: bool,
        confirmed_new: bool,
        referrer: &LaunchReferrer,
    ) {
        self.login_completed_at(
            wallet,
            guest_account,
            confirmed_new,
            referrer,
            web_time::Instant::now(),
        );
    }

    fn login_completed_at(
        &mut self,
        wallet: &Wallet,
        guest_account: bool,
        confirmed_new: bool,
        referrer: &LaunchReferrer,
        now: web_time::Instant,
    ) {
        self.reset();
        if !confirmed_new || guest_account || wallet.is_guest() {
            return;
        }
        let Some(address) = wallet.address() else {
            return;
        };
        let address = format!("{address:#x}");
        let referrer = referrer.0.clone().filter(|inviter| inviter != &address);
        self.hold_until = referrer.is_some().then(|| now + HOLD_TIMEOUT);
        self.awaiting = Some(Awaiting { address, referrer });
    }

    pub(crate) fn reset(&mut self) {
        self.gone.store(true, Ordering::Relaxed);
        if let Some(task) = self.task.take() {
            task.detach();
        }
        *self = Self::default();
    }

    /// Hold the first client-login report while a launch-referred new account finishes profile
    /// deployment and referral registration so Day 1 is counted, bounded by [`HOLD_TIMEOUT`] so
    /// queued login events cannot expire waiting on an idle welcome screen.
    pub(crate) fn holds_login_report(&self) -> bool {
        self.holds_login_report_at(web_time::Instant::now())
    }

    fn holds_login_report_at(&self, now: web_time::Instant) -> bool {
        self.hold_until.is_some_and(|deadline| now < deadline)
    }

    fn drive_at(
        &mut self,
        wallet: &Wallet,
        current: &CurrentUserProfile,
        endpoint: &str,
        retry_delay: Duration,
        now: web_time::Instant,
    ) {
        if self.hold_until.is_some_and(|deadline| now >= deadline) {
            self.hold_until = None;
        }
        if let Some(mut task) = self.task.take() {
            if task.complete().is_some() {
                self.hold_until = None;
            } else {
                self.task = Some(task);
            }
        }
        let Some(awaiting) = self.awaiting.clone() else {
            return;
        };
        let active = wallet
            .address()
            .filter(|_| !wallet.is_guest())
            .map(|a| format!("{a:#x}"));
        if active.as_deref() != Some(awaiting.address.as_str()) {
            self.awaiting = None;
            self.hold_until = None;
            return;
        }
        let published = current.peer_profile().is_some_and(|profile| {
            profile
                .content
                .eth_address
                .eq_ignore_ascii_case(&awaiting.address)
        });
        if !published {
            // An automatic first deploy that failed leaves `is_deployed` true while `peer_profile()`
            // stays None until the user saves manually: stop holding client-login so Day 1 is not
            // deadlocked, while keeping `awaiting` for a later deploy.
            if current.is_deployed && !current.deploy_held && current.peer_profile().is_none() {
                self.hold_until = None;
            }
            return;
        }
        self.awaiting = None;
        let wallet = wallet.snapshot();
        let endpoint = endpoint.to_owned();
        let gone = self.gone.clone();
        self.task = Some(IoTaskPool::get().spawn_compat(async move {
            let client = reqwest_client();
            register(
                &wallet,
                awaiting.referrer.as_deref(),
                &endpoint,
                &gone,
                retry_delay,
                &client,
            )
            .await;
        }));
    }
}

fn endpoint() -> &'static str {
    static ENDPOINT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ENDPOINT.get_or_init(|| base_domain::url(Service::SocialApi, REFERRAL_PATH))
}

fn drive(
    mut state: ResMut<ReferralRegistration>,
    wallet: Res<Wallet>,
    current: Res<CurrentUserProfile>,
) {
    if state.awaiting.is_none() && state.task.is_none() {
        return;
    }
    state.drive_at(
        &wallet,
        &current,
        endpoint(),
        RETRY_DELAY,
        web_time::Instant::now(),
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StepOutcome {
    Accepted,
    Refused,
    Transient,
}

async fn send_step(
    wallet: &Wallet,
    method: reqwest::Method,
    endpoint: &str,
    body: Option<String>,
    client: &reqwest::Client,
) -> StepOutcome {
    let what = method.clone();
    let result = async_std::future::timeout(
        REQUEST_TIMEOUT,
        crate::login::client_login::send_signed(
            wallet,
            method,
            endpoint,
            serde_json::json!({ "signer": "dcl:explorer" }).to_string(),
            body,
            client,
        ),
    )
    .await;

    match result {
        Ok(Ok(200..=299)) => StepOutcome::Accepted,
        // 404 on PATCH means no referral row exists ("Referral progress not found"); treat 404/405
        // as final refusals while sharing the remaining retryable status rules with client_login.
        Ok(Ok(status))
            if !matches!(status, 404 | 405) && common::client_login::retryable_status(status) =>
        {
            warn!(status, "referral {what} returned retryable status");
            StepOutcome::Transient
        }
        Ok(Ok(_)) => StepOutcome::Refused,
        Ok(Err(error)) => {
            warn!("referral {what} failed: {error}");
            StepOutcome::Transient
        }
        Err(_) => {
            warn!("referral {what} failed: timed out");
            StepOutcome::Transient
        }
    }
}

async fn send_with_retry(
    wallet: &Wallet,
    method: reqwest::Method,
    endpoint: &str,
    body: Option<String>,
    max_attempts: u32,
    retry_delay: Duration,
    gone: &AtomicBool,
    client: &reqwest::Client,
) -> StepOutcome {
    let mut outcome = StepOutcome::Transient;
    for attempt in 0..max_attempts {
        if attempt > 0 {
            async_std::task::sleep(retry_delay).await;
        }
        if gone.load(Ordering::Relaxed) {
            return StepOutcome::Refused;
        }
        outcome = send_step(wallet, method.clone(), endpoint, body.clone(), client).await;
        if outcome != StepOutcome::Transient {
            return outcome;
        }
    }
    outcome
}

async fn register(
    wallet: &Wallet,
    referrer: Option<&str>,
    endpoint: &str,
    gone: &AtomicBool,
    retry_delay: Duration,
    client: &reqwest::Client,
) {
    if let Some(referrer) = referrer {
        let body = serde_json::json!({ "referrer": referrer }).to_string();
        let post = send_with_retry(
            wallet,
            reqwest::Method::POST,
            endpoint,
            Some(body),
            2,
            retry_delay,
            gone,
            client,
        )
        .await;
        if post == StepOutcome::Transient || gone.load(Ordering::Relaxed) {
            return;
        }
        // Send PATCH after both an accepted POST and a refused POST (e.g. 400 when Sites already
        // attributed a pending row for another inviter); the node guards PATCH on status='pending'.
        send_with_retry(
            wallet,
            reqwest::Method::PATCH,
            endpoint,
            None,
            2,
            retry_delay,
            gone,
            client,
        )
        .await;
    } else if !gone.load(Ordering::Relaxed) {
        // Best-effort mark for an account attributed during web sign-in whose launch dropped --referrer.
        let _ = send_step(wallet, reqwest::Method::PATCH, endpoint, None, client).await;
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use comms::profile::UserProfile;
    use std::io::{Read, Write};

    const INVITER: &str = "0xabcdef0123456789abcdef0123456789abcdef01";
    const FAST_RETRY: Duration = Duration::from_millis(5);

    fn signed_wallet() -> Wallet {
        let now_ms = web_time::SystemTime::now()
            .duration_since(web_time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        let root = wallet::local_guest::new_root_key();
        let (ephemeral, delegates) = wallet::local_guest::sign_identity(&root, now_ms).unwrap();
        let mut wallet = Wallet::default();
        wallet.finalize(root.address(), ephemeral, delegates, false);
        wallet
    }

    fn published(wallet: &Wallet) -> CurrentUserProfile {
        let mut current = CurrentUserProfile::default();
        current.profile = Some(UserProfile {
            version: 1,
            content: common::profile::SerializedProfile {
                eth_address: format!("{:#x}", wallet.address().unwrap()),
                ..Default::default()
            },
            base_url: String::new(),
        });
        current.is_deployed = true;
        current
    }

    fn mock_server(
        responses: Vec<(u16, &'static str)>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            responses
                .into_iter()
                .map(|(status, body)| {
                    let (mut stream, _) = listener.accept().unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let mut req = Vec::new();
                    let mut buf = [0; 4096];
                    loop {
                        let n = stream.read(&mut buf).unwrap();
                        req.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&req);
                        if let Some((head, rest)) = text.split_once("\r\n\r\n") {
                            let len = head
                                .lines()
                                .find_map(|line| {
                                    let (k, v) = line.split_once(':')?;
                                    k.eq_ignore_ascii_case("content-length")
                                        .then(|| v.trim().parse::<usize>().ok())
                                        .flatten()
                                })
                                .unwrap_or(0);
                            if rest.len() >= len {
                                break;
                            }
                        }
                        if n == 0 {
                            break;
                        }
                    }
                    write!(
                        stream,
                        "HTTP/1.1 {status} OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                    String::from_utf8_lossy(&req).into_owned()
                })
                .collect()
        });
        (base, handle)
    }

    fn drive_to_completion(
        state: &mut ReferralRegistration,
        wallet: &Wallet,
        current: &CurrentUserProfile,
        endpoint: &str,
    ) {
        IoTaskPool::get_or_init(Default::default);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        state.drive_at(
            wallet,
            current,
            endpoint,
            FAST_RETRY,
            web_time::Instant::now(),
        );
        while state.awaiting.is_some() || state.task.is_some() {
            assert!(std::time::Instant::now() < deadline, "registration stalled");
            std::thread::sleep(Duration::from_millis(2));
            state.drive_at(
                wallet,
                current,
                endpoint,
                FAST_RETRY,
                web_time::Instant::now(),
            );
        }
    }

    #[test]
    fn parse_referrer_validates_and_lowercases_eth_addresses() {
        assert_eq!(
            parse_referrer("0xAbCdEf0123456789abcdef0123456789ABCDEF01").as_deref(),
            Some(INVITER)
        );
        for bad in [
            "",
            "0x123",
            "0Xabcdef0123456789abcdef0123456789abcdef01",
            "alice.dcl.eth",
        ] {
            assert_eq!(parse_referrer(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn confirm_new_requires_200_empty_array() {
        IoTaskPool::get_or_init(Default::default);
        let check = |status: u16, body: &'static str| {
            let (base, server) = mock_server(vec![(status, body)]);
            let got = bevy::tasks::block_on(IoTaskPool::get().spawn_compat(async move {
                confirm_new_at(&base, INVITER, &reqwest_client(), REQUEST_TIMEOUT).await
            }));
            server.join().unwrap();
            got
        };
        assert!(check(200, "[]"));
        assert!(!check(200, "[{\"id\":\"bafk\"}]"));
        assert!(!check(500, "[]"));
        assert!(!check(404, "[]"));
        assert!(!check(200, "{}"));
    }

    #[test]
    fn confirm_new_rejects_oversized_response_body() {
        IoTaskPool::get_or_init(Default::default);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut buf = [0; 4096];
            let _ = stream.read(&mut buf);
            let body = format!("[{}]", " ".repeat(MAX_CONFIRM_BODY_BYTES));
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        });
        let got = bevy::tasks::block_on(IoTaskPool::get().spawn_compat(async move {
            confirm_new_at(&base, INVITER, &reqwest_client(), REQUEST_TIMEOUT).await
        }));
        let _ = server.join();
        assert!(!got);
    }

    #[test]
    fn new_referred_account_posts_then_patches_after_profile_deploy_and_releases_login_hold() {
        let wallet = signed_wallet();
        let referrer = LaunchReferrer::from_option(Some(INVITER));
        let (base, server) = mock_server(vec![(204, ""), (204, "")]);
        let endpoint = format!("{base}{REFERRAL_PATH}");

        let mut state = ReferralRegistration::default();
        state.login_completed(&wallet, false, true, &referrer);
        assert!(state.holds_login_report());

        // Nothing sent before the profile is actually deployed.
        state.drive_at(
            &wallet,
            &CurrentUserProfile::default(),
            &endpoint,
            FAST_RETRY,
            web_time::Instant::now(),
        );
        assert!(state.task.is_none() && state.awaiting.is_some());

        drive_to_completion(&mut state, &wallet, &published(&wallet), &endpoint);
        assert!(!state.holds_login_report());

        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].starts_with("POST /v1/referral-progress HTTP/1.1"));
        let body: serde_json::Value =
            serde_json::from_str(requests[0].split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(body, serde_json::json!({ "referrer": INVITER }));
        assert!(requests[1].starts_with("PATCH /v1/referral-progress HTTP/1.1"));
    }

    #[test]
    fn post_refusal_still_patches_and_transient_failure_skips_patch() {
        let wallet = signed_wallet();
        let referrer = LaunchReferrer::from_option(Some(INVITER));

        // 400 refusal on POST still sends best-effort PATCH (Sites may have attributed another inviter).
        let (base, server) = mock_server(vec![(400, ""), (204, "")]);
        let mut state = ReferralRegistration::default();
        state.login_completed(&wallet, false, true, &referrer);
        drive_to_completion(
            &mut state,
            &wallet,
            &published(&wallet),
            &format!("{base}{REFERRAL_PATH}"),
        );
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].starts_with("POST "));
        assert!(requests[1].starts_with("PATCH "));
        assert!(!state.holds_login_report());

        // Persistent transient POST failure retries once and skips PATCH.
        let (base, server) = mock_server(vec![(503, ""), (503, "")]);
        let mut state = ReferralRegistration::default();
        state.login_completed(&wallet, false, true, &referrer);
        drive_to_completion(
            &mut state,
            &wallet,
            &published(&wallet),
            &format!("{base}{REFERRAL_PATH}"),
        );
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].starts_with("POST "));
        assert!(requests[1].starts_with("POST "));
        assert!(!state.holds_login_report());

        // 503 then 204 retries POST once, then sends PATCH.
        let (base, server) = mock_server(vec![(503, ""), (204, ""), (204, "")]);
        let mut state = ReferralRegistration::default();
        state.login_completed(&wallet, false, true, &referrer);
        drive_to_completion(
            &mut state,
            &wallet,
            &published(&wallet),
            &format!("{base}{REFERRAL_PATH}"),
        );
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 3);
        assert!(requests[0].starts_with("POST "));
        assert!(requests[1].starts_with("POST "));
        assert!(requests[2].starts_with("PATCH "));
    }

    #[test]
    fn new_account_without_launch_referrer_patches_after_deploy_without_holding_login() {
        let wallet = signed_wallet();
        let (base, server) = mock_server(vec![(404, "")]);
        let mut state = ReferralRegistration::default();
        state.login_completed(&wallet, false, true, &LaunchReferrer::default());
        assert!(!state.holds_login_report());

        drive_to_completion(
            &mut state,
            &wallet,
            &published(&wallet),
            &format!("{base}{REFERRAL_PATH}"),
        );
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].starts_with("PATCH /v1/referral-progress HTTP/1.1"));
    }

    #[test]
    fn guests_existing_accounts_and_logout_send_nothing() {
        let wallet = signed_wallet();
        let referrer = LaunchReferrer::from_option(Some(INVITER));
        let mut state = ReferralRegistration::default();

        state.login_completed(&wallet, true, true, &referrer);
        assert!(state.awaiting.is_none() && !state.holds_login_report());

        state.login_completed(&wallet, false, false, &referrer);
        assert!(state.awaiting.is_none() && !state.holds_login_report());

        state.login_completed(&wallet, false, true, &referrer);
        state.reset();
        assert!(state.awaiting.is_none() && !state.holds_login_report());

        // Self-referral does not hold login or POST a referrer.
        let own = format!("{:#x}", wallet.address().unwrap());
        state.login_completed(
            &wallet,
            false,
            true,
            &LaunchReferrer::from_option(Some(&own)),
        );
        assert!(!state.holds_login_report());
        assert_eq!(state.awaiting.as_ref().unwrap().referrer, None);
    }

    #[test]
    fn failed_initial_deploy_releases_login_hold_without_dropping_registration() {
        let wallet = signed_wallet();
        let referrer = LaunchReferrer::from_option(Some(INVITER));
        let now = web_time::Instant::now();
        let mut state = ReferralRegistration::default();
        state.login_completed_at(&wallet, false, true, &referrer, now);
        assert!(state.holds_login_report_at(now));

        // Pending deploy (is_deployed=false): keep holding.
        let mut current = CurrentUserProfile::default();
        state.drive_at(
            &wallet,
            &current,
            "http://127.0.0.1:9/v1/referral-progress",
            FAST_RETRY,
            now,
        );
        assert!(state.holds_login_report_at(now));

        // Failed unheld deploy (is_deployed=true, peer_profile()=None): release hold, keep awaiting.
        current.is_deployed = true;
        state.drive_at(
            &wallet,
            &current,
            "http://127.0.0.1:9/v1/referral-progress",
            FAST_RETRY,
            now,
        );
        assert!(!state.holds_login_report_at(now));
        assert!(state.awaiting.is_some());
    }

    #[test]
    fn hold_timeout_releases_login_hold_without_dropping_registration() {
        let wallet = signed_wallet();
        let referrer = LaunchReferrer::from_option(Some(INVITER));
        let start = web_time::Instant::now();
        let mut state = ReferralRegistration::default();
        state.login_completed_at(&wallet, false, true, &referrer, start);
        assert!(state.holds_login_report_at(start));

        let mut current = CurrentUserProfile::default();
        current.deploy_held = true;
        let expired = start + HOLD_TIMEOUT;
        state.drive_at(
            &wallet,
            &current,
            "http://127.0.0.1:9/v1/referral-progress",
            FAST_RETRY,
            expired,
        );
        assert!(!state.holds_login_report_at(expired));
        assert!(state.awaiting.is_some());
    }

    #[test]
    fn wallet_switch_while_awaiting_clears_registration_and_login_hold() {
        let wallet_a = signed_wallet();
        let wallet_b = signed_wallet();
        let referrer = LaunchReferrer::from_option(Some(INVITER));
        let now = web_time::Instant::now();

        for other in [wallet_b, Wallet::default()] {
            let mut state = ReferralRegistration::default();
            state.login_completed_at(&wallet_a, false, true, &referrer, now);
            assert!(state.awaiting.is_some() && state.holds_login_report_at(now));

            state.drive_at(
                &other,
                &published(&wallet_a),
                "http://127.0.0.1:9/v1/referral-progress",
                FAST_RETRY,
                now,
            );
            assert!(state.awaiting.is_none());
            assert!(state.task.is_none());
            assert!(!state.holds_login_report_at(now));
        }
    }

    #[test]
    fn reset_while_task_in_flight_cancels_retry_and_skips_patch() {
        IoTaskPool::get_or_init(Default::default);
        let wallet = signed_wallet();
        let referrer = LaunchReferrer::from_option(Some(INVITER));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}{REFERRAL_PATH}", listener.local_addr().unwrap());
        let (first_done_tx, first_done_rx) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_server = stop.clone();

        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut buf = [0; 4096];
            let _ = stream.read(&mut buf);
            let _ = write!(
                stream,
                "HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            );
            let _ = first_done_tx.send(());

            listener.set_nonblocking(true).unwrap();
            let mut extra_requests = 0usize;
            while !stop_server.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        extra_requests += 1;
                        let _ = write!(
                            stream,
                            "HTTP/1.1 204 No Content\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                        );
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            extra_requests
        });

        let retry_delay = Duration::from_millis(80);
        let mut state = ReferralRegistration::default();
        state.login_completed(&wallet, false, true, &referrer);
        state.drive_at(
            &wallet,
            &published(&wallet),
            &endpoint,
            retry_delay,
            web_time::Instant::now(),
        );
        assert!(state.task.is_some());

        first_done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first POST should reach mock server");
        state.reset();
        assert!(state.task.is_none() && !state.holds_login_report());

        // Wait past retry_delay so the detached task wakes up, sees `gone`, and exits without retrying.
        std::thread::sleep(retry_delay * 2);
        stop.store(true, Ordering::Relaxed);
        assert_eq!(server.join().unwrap(), 0);
    }
}
