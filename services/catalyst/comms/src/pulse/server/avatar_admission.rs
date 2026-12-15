//! Keeps decisions off the packet loop and ties each reply to an authenticated placement.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use futures::FutureExt;
use futures::stream::{FuturesUnordered, StreamExt};
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::Instant;

use crate::gatekeeper::admission::avatar_policy::{Lease, Request};
use crate::protocol::pulse::decentraland::pulse::{PlayerInitialState, TeleportRequest};

const CHECK_TIMEOUT: Duration = Duration::from_secs(1);
const RETRY_INTERVAL: Duration = Duration::from_secs(2);
const DENIAL_RETRY_INTERVAL: Duration = Duration::from_secs(5);
const LEASE_DURATION: Duration = Duration::from_secs(10);
const MAX_IN_FLIGHT: usize = 32;

/// The policy backend resolves the announced realm before judging the authenticated session.
/// An unavailable backend leaves the last decision valid only until its original expiry.
#[async_trait::async_trait]
pub trait AvatarAuthority: Send + Sync {
    fn is_public_realm(&self, _realm: &str) -> bool {
        false
    }

    async fn admit(&self, realm: &str, wallet: &str, session: &str) -> Verdict;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verdict {
    Allowed(Duration),
    Denied,
    Unavailable,
}

pub(crate) struct HttpAvatarAuthority {
    client: reqwest::Client,
    url: reqwest::Url,
    authorization: reqwest::header::HeaderValue,
    genesis: Option<String>,
}

impl HttpAvatarAuthority {
    pub(crate) fn new(raw_url: &str, token: &str, genesis: Option<String>) -> anyhow::Result<Self> {
        let url = reqwest::Url::parse(raw_url)
            .map_err(|_| anyhow::anyhow!("invalid avatar admission URL"))?;
        let loopback = url
            .host_str()
            .and_then(|host| {
                host.trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .ok()
            })
            .is_some_and(|ip| ip.is_loopback());
        anyhow::ensure!(
            (url.scheme() == "https" || (url.scheme() == "http" && loopback))
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "avatar admission URL requires HTTPS or loopback HTTP"
        );
        anyhow::ensure!(
            !token.trim().is_empty(),
            "avatar admission requires a moderator token"
        );
        let mut authorization = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| anyhow::anyhow!("invalid avatar admission bearer"))?;
        authorization.set_sensitive(true);
        let client = crate::http::HttpClientCfg::default()
            .with_total_timeout(CHECK_TIMEOUT)
            .builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()?;
        Ok(Self {
            client,
            url,
            authorization,
            genesis,
        })
    }
}

#[async_trait::async_trait]
impl AvatarAuthority for HttpAvatarAuthority {
    fn is_public_realm(&self, realm: &str) -> bool {
        crate::world_identity::is_public_avatar_realm(realm, self.genesis.as_deref())
    }

    async fn admit(&self, realm: &str, wallet: &str, session: &str) -> Verdict {
        let Ok(mut response) = self
            .client
            .post(self.url.clone())
            .header(reqwest::header::AUTHORIZATION, self.authorization.clone())
            .json(&Request {
                realm,
                wallet,
                session,
            })
            .send()
            .await
        else {
            return Verdict::Unavailable;
        };
        if response.status() != reqwest::StatusCode::OK {
            return Verdict::Unavailable;
        }
        let mut body = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) if body.len().saturating_add(chunk.len()) <= 256 => {
                    body.extend_from_slice(&chunk)
                }
                Ok(None) => break,
                _ => return Verdict::Unavailable,
            }
        }
        match serde_json::from_slice::<Lease>(&body) {
            Ok(lease) if lease.valid_for_ms > 0 => {
                Verdict::Allowed(Duration::from_millis(lease.valid_for_ms))
            }
            Ok(_) => Verdict::Denied,
            Err(_) => Verdict::Unavailable,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum Placement {
    Initial(Box<PlayerInitialState>),
    Teleport(TeleportRequest),
}

impl Placement {
    fn realm(&self) -> &str {
        match self {
            Self::Initial(state) => &state.realm,
            Self::Teleport(request) => &request.realm,
        }
    }
}

struct Entry {
    registration: u64,
    wallet: String,
    session: String,
    placement: Placement,
    request: Option<(u64, AbortHandle)>,
    retry_at: Instant,
    valid_until: Option<Instant>,
    public: bool,
}

struct Reply {
    peer: u32,
    request: u64,
    issued: Instant,
    verdict: Verdict,
}

pub(super) struct AvatarAdmissions {
    authority: Arc<dyn AvatarAuthority>,
    entries: HashMap<u32, Entry>,
    jobs: FuturesUnordered<JoinHandle<Reply>>,
    next_request: u64,
}

pub(super) enum Update {
    Publish { peer: u32, placement: Placement },
    Suspend { peer: u32 },
}

impl AvatarAdmissions {
    pub(super) fn new(authority: Arc<dyn AvatarAuthority>) -> Self {
        Self {
            authority,
            entries: HashMap::new(),
            jobs: FuturesUnordered::new(),
            next_request: 0,
        }
    }

    /// A new destination supersedes the previous check, even while it is in flight.
    /// Returns true only when this exact registration already holds the destination.
    pub(super) fn place(
        &mut self,
        peer: u32,
        registration: u64,
        wallet: &str,
        session: &str,
        placement: Placement,
        now: Instant,
    ) -> bool {
        if let Some(entry) = self.entries.get_mut(&peer)
            && entry.registration == registration
            && entry.placement.realm() == placement.realm()
        {
            entry.placement = placement;
            return entry.public || entry.valid_until.is_some_and(|until| now < until);
        }
        let public = self.authority.is_public_realm(placement.realm());
        let mut retry_at = now;
        if let Some(mut previous) = self.entries.remove(&peer) {
            if let Some((_, abort)) = previous.request.take() {
                abort.abort();
            }
            if previous.registration == registration {
                retry_at = previous.retry_at;
            }
        }
        if public {
            crate::pulse::metrics::avatar_admission("public");
        }
        self.entries.insert(
            peer,
            Entry {
                registration,
                wallet: wallet.to_owned(),
                session: session.to_owned(),
                placement,
                request: None,
                retry_at,
                valid_until: None,
                public,
            },
        );
        self.schedule(now);
        public
    }

    pub(super) fn valid(&self, peer: u32, registration: u64, now: Instant) -> bool {
        self.entries.get(&peer).is_some_and(|entry| {
            entry.registration == registration
                && (entry.public || entry.valid_until.is_some_and(|until| now < until))
        })
    }

    pub(super) fn remove(&mut self, peer: u32) {
        if let Some(entry) = self.entries.remove(&peer)
            && let Some((_, abort)) = entry.request
        {
            abort.abort();
        }
    }

    pub(super) fn has_jobs(&self) -> bool {
        !self.jobs.is_empty()
    }

    pub(super) async fn completed(&mut self) -> Option<Update> {
        let reply = self.jobs.next().await?.ok()?;
        self.settle(reply, Instant::now())
    }

    fn settle(&mut self, reply: Reply, now: Instant) -> Option<Update> {
        let entry = self.entries.get_mut(&reply.peer)?;
        if entry
            .request
            .as_ref()
            .is_none_or(|(id, _)| *id != reply.request)
        {
            return None;
        }
        entry.request = None;
        crate::pulse::metrics::avatar_admission(match reply.verdict {
            Verdict::Allowed(duration) if now < reply.issued + duration.min(LEASE_DURATION) => {
                "allowed"
            }
            Verdict::Denied => "denied",
            _ => "unavailable",
        });
        match reply.verdict {
            Verdict::Allowed(duration) if now < reply.issued + duration.min(LEASE_DURATION) => {
                let until = reply.issued + duration.min(LEASE_DURATION);
                let publish = entry.valid_until.is_none();
                entry.valid_until = Some(until);
                publish.then(|| Update::Publish {
                    peer: reply.peer,
                    placement: entry.placement.clone(),
                })
            }
            Verdict::Denied => {
                entry.retry_at = now + DENIAL_RETRY_INTERVAL;
                entry
                    .valid_until
                    .take()
                    .map(|_| Update::Suspend { peer: reply.peer })
            }
            _ => None,
        }
    }

    /// Remove expired placements before the next simulation tick, even if a refresh is pending.
    pub(super) fn expire(&mut self, now: Instant) -> Vec<u32> {
        self.entries
            .iter_mut()
            .filter_map(|(&peer, entry)| {
                if entry.valid_until.is_some_and(|until| now >= until) {
                    entry.valid_until = None;
                    crate::pulse::metrics::avatar_admission("expired");
                    Some(peer)
                } else {
                    None
                }
            })
            .collect()
    }

    pub(super) fn schedule(&mut self, now: Instant) {
        let remaining = MAX_IN_FLIGHT.saturating_sub(self.jobs.len());
        if remaining == 0 {
            return;
        }
        let mut due: Vec<_> = self
            .entries
            .iter_mut()
            .filter(|(_, entry)| !entry.public && entry.request.is_none() && entry.retry_at <= now)
            .collect();
        due.sort_unstable_by_key(|(_, entry)| entry.retry_at);
        for (&peer, entry) in due.into_iter().take(remaining) {
            self.next_request += 1;
            let request = self.next_request;
            entry.retry_at = now + RETRY_INTERVAL;
            let authority = self.authority.clone();
            let realm = entry.placement.realm().to_owned();
            let wallet = entry.wallet.clone();
            let session = entry.session.clone();
            let job = crate::shared::task::spawn_with(async move {
                let verdict = tokio::time::timeout(
                    CHECK_TIMEOUT,
                    std::panic::AssertUnwindSafe(authority.admit(&realm, &wallet, &session))
                        .catch_unwind(),
                )
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or(Verdict::Unavailable);
                Reply {
                    peer,
                    request,
                    issued: now,
                    verdict,
                }
            });
            entry.request = Some((request, job.abort_handle()));
            self.jobs.push(job);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Offline;

    #[async_trait::async_trait]
    impl AvatarAuthority for Offline {
        async fn admit(&self, _: &str, _: &str, _: &str) -> Verdict {
            Verdict::Unavailable
        }
    }

    #[tokio::test]
    async fn pulse_avatar_places_public_realms_without_gatekeeper() {
        let authority = HttpAvatarAuthority::new(
            "http://127.0.0.1:1/avatar",
            "test-token",
            Some("genesis".to_owned()),
        )
        .unwrap();
        let mut admissions = AvatarAdmissions::new(Arc::new(authority));
        let now = Instant::now();
        for (peer, realm) in ["main", "genesis", "lsd:preview"].into_iter().enumerate() {
            let peer = u32::try_from(peer).unwrap();
            let placement = Placement::Teleport(TeleportRequest {
                realm: realm.to_owned(),
                ..Default::default()
            });
            assert!(admissions.place(peer, 1, "wallet", "session", placement, now));
            assert!(admissions.valid(peer, 1, now));
        }
        assert!(!admissions.has_jobs());

        let place = |realm: &str| {
            Placement::Teleport(TeleportRequest {
                realm: realm.to_owned(),
                ..Default::default()
            })
        };
        assert!(!admissions.place(0, 1, "wallet", "session", place("first.dcl.eth"), now));
        assert!(admissions.entries[&0].request.is_some());
        assert!(admissions.place(0, 1, "wallet", "session", place("main"), now));
        assert!(!admissions.place(0, 1, "wallet", "session", place("second.dcl.eth"), now));
        assert!(admissions.entries[&0].request.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn pulse_avatar_reply_cannot_admit_a_replacement_destination_or_session() {
        let mut admissions = AvatarAdmissions::new(Arc::new(Offline));
        let now = Instant::now();
        let placement = |realm: &str| {
            Placement::Teleport(TeleportRequest {
                realm: realm.to_owned(),
                ..Default::default()
            })
        };
        admissions.place(0, 1, "wallet", "first-session", placement("first"), now);
        let first = admissions.entries[&0].request.as_ref().unwrap().0;
        admissions.place(0, 1, "wallet", "first-session", placement("second"), now);
        assert!(admissions.entries[&0].request.is_none());
        assert!(
            admissions
                .settle(
                    Reply {
                        peer: 0,
                        request: first,
                        issued: now,
                        verdict: Verdict::Allowed(LEASE_DURATION)
                    },
                    now
                )
                .is_none()
        );
        assert!(!admissions.valid(0, 1, now));
        tokio::time::advance(RETRY_INTERVAL).await;
        admissions.schedule(Instant::now());
        let second = admissions.entries[&0].request.as_ref().unwrap().0;
        admissions.remove(0);
        admissions.place(0, 2, "wallet", "second-session", placement("second"), now);
        assert!(
            admissions
                .settle(
                    Reply {
                        peer: 0,
                        request: second,
                        issued: now,
                        verdict: Verdict::Allowed(LEASE_DURATION)
                    },
                    now
                )
                .is_none()
        );
        assert!(!admissions.valid(0, 2, now));
    }
}
