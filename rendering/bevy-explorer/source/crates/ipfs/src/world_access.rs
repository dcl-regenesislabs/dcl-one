//! Entry check for worlds. A world (a `/world/<name>` realm on the configured worlds server)
//! can restrict who gets in: its `/permissions` record names an access type — unrestricted, an
//! allow-list of wallets and communities, or a shared secret (a password). The worlds server
//! enforces this at the comms handshake, so an unchecked realm change lands the player in the
//! world's scenes but outside its rooms. [`check_world_access`] runs the same check the unity
//! explorer does before the realm change is accepted, and for a password world validates the
//! password with that very handshake, so the change only goes ahead when the comms login will.

use std::{future::Future, time::Duration};

use bevy::prelude::*;
use common::{
    base_domain::{self, Service},
    structs::{WorldPasswordPrompt, WorldPasswordPrompter},
};
use http::Uri;
use serde::Deserialize;
use tokio::sync::{oneshot, watch};
use wallet::{sign_service_request, SignedLoginMeta, Wallet};

use super::RealmChangeError;

pub const SUPERSEDED: &str = "superseded by a later realm change";

/// The latest issued realm change id, and the answer of every earlier change that stands down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Issued {
    pub id: u64,
    pub refusal: &'static str,
}

/// Whether a later id has been issued since the change this belongs to.
pub struct Superseded {
    pub latest: watch::Receiver<Issued>,
    pub id: u64,
}

impl Superseded {
    pub fn is_superseded(&self) -> bool {
        self.latest.borrow().id != self.id
    }

    /// What this change answers once superseded.
    pub fn refusal(&self) -> String {
        self.latest.borrow().refusal.to_owned()
    }

    /// Resolves once superseded (or once nothing issues changes any more), with the refusal of
    /// the id that superseded it.
    pub async fn wait(&mut self) -> String {
        let id = self.id;
        match self.latest.wait_for(|latest| latest.id != id).await {
            Ok(latest) => latest.refusal.to_owned(),
            Err(_) => SUPERSEDED.to_owned(),
        }
    }
}

/// The world's name when `realm` (a realm url, see `map_realm_name`) is a world on the configured
/// worlds server.
pub fn world_name(realm: &str) -> Option<String> {
    let worlds = base_domain::service(Service::WorldsServer);
    let name = realm
        .strip_prefix(worlds.as_str())?
        .strip_prefix("/world/")?
        .split(['/', '?', '#'])
        .next()
        .filter(|name| !name.is_empty())?;
    Some(name.to_owned())
}

/// The validated password of the world being entered, for its signed comms login; `None` on
/// any other realm.
#[derive(Resource, Default)]
pub struct WorldCommsSecret(pub Option<String>);

/// `GET /world/<name>/permissions`, the parts that decide entry.
#[derive(Deserialize, Default)]
struct WorldPermissions {
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    permissions: Permissions,
}

#[derive(Deserialize, Default)]
struct Permissions {
    access: Option<AccessPermission>,
}

#[derive(Deserialize, Default)]
struct AccessPermission {
    #[serde(rename = "type", default)]
    ty: String,
    #[serde(default)]
    wallets: Option<Vec<String>>,
    #[serde(default)]
    communities: Option<Vec<String>>,
}

/// `GET /v2/communities/<id>`, the local user's role in it.
#[derive(Deserialize)]
struct Community {
    data: CommunityData,
}

#[derive(Deserialize)]
struct CommunityData {
    role: Option<String>,
}

/// A `{"error": ...}` body.
#[derive(Deserialize)]
struct ErrorBody {
    error: String,
}

/// What a world's rule says about the local user, before any password is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorldEntry {
    /// No rule, or the user owns the name.
    Open,
    /// On the allow-list, by wallet or by a community.
    Listed,
    NotListed,
    /// A shared secret, and the user is not the owner.
    Password,
}

/// The rule's answer, or the communities that still have to be asked.
#[derive(Debug, PartialEq)]
enum Judged {
    Entry(WorldEntry),
    Communities(Vec<String>),
}

fn judge(permissions: WorldPermissions, address: &str) -> Result<Judged, String> {
    // the name's owner is let in whatever the rule, as the worlds server does
    if permissions
        .owner
        .as_deref()
        .is_some_and(|owner| owner.eq_ignore_ascii_case(address))
    {
        return Ok(Judged::Entry(WorldEntry::Open));
    }
    let access = permissions.permissions.access.unwrap_or_default();
    match access.ty.to_ascii_lowercase().as_str() {
        "" | "unrestricted" => Ok(Judged::Entry(WorldEntry::Open)),
        "allow-list" => {
            if access
                .wallets
                .iter()
                .flatten()
                .any(|wallet| wallet.eq_ignore_ascii_case(address))
            {
                return Ok(Judged::Entry(WorldEntry::Listed));
            }
            Ok(Judged::Communities(access.communities.unwrap_or_default()))
        }
        "shared-secret" => Ok(Judged::Entry(WorldEntry::Password)),
        other => Err(format!("unsupported world access type `{other}`")),
    }
}

/// What `world`'s rule says about the local user. `Err` is why it could not be told, in words
/// for the player.
pub async fn world_entry(
    world: &str,
    wallet: &Wallet,
    client: &reqwest::Client,
) -> Result<WorldEntry, String> {
    let worlds = base_domain::service(Service::WorldsServer);
    let permissions = client
        .get(format!("{worlds}/world/{world}/permissions"))
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .and_then(|res| res.error_for_status())
        .map_err(|e| format!("couldn't check who may enter: {e}"))?
        .json::<WorldPermissions>()
        .await
        .map_err(|e| format!("couldn't check who may enter: {e}"))?;

    let address = wallet
        .address()
        .map(|address| format!("{address:#x}"))
        .unwrap_or_default();
    match judge(permissions, &address)? {
        Judged::Entry(entry) => Ok(entry),
        Judged::Communities(_) if address.is_empty() => Ok(WorldEntry::NotListed),
        Judged::Communities(communities) => {
            community_entry(&communities, |community| {
                is_community_member(community, wallet, client)
            })
            .await
        }
    }
}

async fn community_entry<'a, F>(
    communities: &'a [String],
    mut member: impl FnMut(&'a str) -> F,
) -> Result<WorldEntry, String>
where
    F: Future<Output = Result<bool, &'static str>>,
{
    let mut lookup_failure = None;
    for community in communities {
        match member(community).await {
            Ok(true) => return Ok(WorldEntry::Listed),
            Ok(false) => {}
            Err(category) => {
                lookup_failure.get_or_insert(category);
            }
        }
    }
    // A failed lookup leaves membership unknown even if other communities confirmed absence.
    if let Some(category) = lookup_failure {
        warn!(category, "failed to determine world community access");
        Err("couldn't check community access".to_owned())
    } else {
        Ok(WorldEntry::NotListed)
    }
}

/// Whether the local user may enter `world`, and with what password. `known_secret` is a password
/// that got them in before, tried before asking. `Err` is the reason they may not, in words for
/// the player.
pub(super) async fn check_world_access(
    realm: &str,
    world: &str,
    wallet: &Wallet,
    known_secret: Option<String>,
    client: &reqwest::Client,
    prompter: Option<&WorldPasswordPrompter>,
    superseded: &mut Superseded,
) -> Result<Option<String>, RealmChangeError> {
    match world_entry(world, wallet, client)
        .await
        .map_err(RealmChangeError::Load)?
    {
        WorldEntry::Open | WorldEntry::Listed => Ok(None),
        WorldEntry::NotListed => Err(RealmChangeError::Refused(
            "you are not on this world's access list".to_owned(),
        )),
        WorldEntry::Password => {
            if let Some(password) = known_secret {
                if validate_password(realm, world, &password, wallet, client)
                    .await
                    .is_ok()
                {
                    return Ok(Some(password));
                }
            }
            let Some(prompter) = prompter else {
                return Err(RealmChangeError::Refused(
                    "this world needs a password, and there is no way to ask for one".to_owned(),
                ));
            };
            let mut error = None;
            loop {
                let (answer, answered) = oneshot::channel();
                let prompt = WorldPasswordPrompt {
                    world: world.to_owned(),
                    error: error.take(),
                    answer,
                };
                let password = match prompter.0.send(prompt) {
                    Ok(()) => tokio::select! {
                        answer = answered => answer.ok().flatten(),
                        // drops the prompt unanswered, which withdraws it from the HUD
                        refusal = superseded.wait() => return Err(RealmChangeError::Refused(refusal)),
                    },
                    Err(_) => None,
                };
                let Some(password) = password else {
                    return Err(RealmChangeError::Refused(
                        "this world needs a password to enter".to_owned(),
                    ));
                };
                match validate_password(realm, world, &password, wallet, client).await {
                    Ok(()) => return Ok(Some(password)),
                    Err(e) => error = Some(e),
                }
            }
        }
    }
}

fn community_membership_uri(base: &str, community: &str) -> anyhow::Result<Uri> {
    // The world owner supplies this identifier. Only the membership route may be signed.
    anyhow::ensure!(
        !community.is_empty()
            && community
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "invalid community identifier"
    );
    Ok(format!("{base}/v2/communities/{community}").parse()?)
}

async fn is_community_member(
    community: &str,
    wallet: &Wallet,
    client: &reqwest::Client,
) -> Result<bool, &'static str> {
    // Keep diagnostics bounded to a category. The rule and request can contain untrusted values.
    let uri = community_membership_uri(&base_domain::service(Service::SocialApi), community)
        .map_err(|_| "invalid_route")?;
    let url = uri.to_string();
    let headers = sign_service_request("get", &url, wallet, "{}".to_owned())
        .await
        .map_err(|_| "signing")?;
    let mut request = client.get(url).timeout(Duration::from_secs(10));
    for (key, value) in headers {
        request = request.header(key, value);
    }
    let response = request.send().await.map_err(|_| "transport")?;
    // The social API returns 404 for a community unavailable to this wallet.
    if response.status() == http::StatusCode::NOT_FOUND {
        return Ok(false);
    }
    let community: Community = response
        .error_for_status()
        .map_err(|error| match error.status() {
            Some(http::StatusCode::UNAUTHORIZED | http::StatusCode::FORBIDDEN) => "authorization",
            Some(status) if status.is_server_error() => "server_error",
            _ => "http_status",
        })?
        .json()
        .await
        .map_err(|_| "invalid_response")?;
    Ok(community.data.role.is_some_and(|role| role != "none"))
}

/// The world's comms handshake with the password: it answers 2xx only to the right one, so a
/// pass here means the comms login after the realm change will pass too.
async fn validate_password(
    realm: &str,
    world: &str,
    password: &str,
    wallet: &Wallet,
    client: &reqwest::Client,
) -> Result<(), String> {
    let worlds = base_domain::service(Service::WorldsServer);
    let uri = Uri::try_from(format!("{worlds}/worlds/{world}/comms"))
        .map_err(|e| format!("bad comms address: {e}"))?;
    let origin = Uri::try_from(realm).map_err(|e| format!("bad realm address: {e}"))?;
    let meta =
        SignedLoginMeta::new(wallet.is_any_guest(), origin).with_secret(Some(password.to_owned()));
    let meta = serde_json::to_string(&meta).map_err(|e| e.to_string())?;
    let headers = sign_service_request("post", &uri.to_string(), wallet, meta)
        .await
        .map_err(|e| e.to_string())?;

    let mut request = client
        .post(uri.to_string())
        .timeout(Duration::from_secs(30));
    for (key, value) in headers {
        request = request.header(key, value);
    }
    let response = request.send().await.map_err(|e| e.to_string())?;
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    if status == reqwest::StatusCode::FORBIDDEN {
        return Err("Incorrect password".to_owned());
    }
    let body = response.text().await.unwrap_or_default();
    Err(serde_json::from_str::<ErrorBody>(&body)
        .map(|body| body.error)
        .ok()
        .filter(|error| !error.trim().is_empty())
        .unwrap_or_else(|| {
            if body.trim().is_empty() {
                format!("status: {status}")
            } else {
                body.trim().to_owned()
            }
        }))
}

#[cfg(test)]
mod tests {
    use super::{
        community_entry, community_membership_uri, judge, world_name, Judged, WorldEntry,
        WorldPermissions,
    };

    fn judged(record: &str, address: &str) -> Result<Judged, String> {
        judge(
            serde_json::from_str::<WorldPermissions>(record).unwrap(),
            address,
        )
    }

    #[test]
    fn the_owner_enters_under_any_rule() {
        for ty in [
            "unrestricted",
            "allow-list",
            "shared-secret",
            "something-new",
        ] {
            let record =
                format!(r#"{{"owner":"0xAB","permissions":{{"access":{{"type":"{ty}"}}}}}}"#);
            assert_eq!(
                judged(&record, "0xab"),
                Ok(Judged::Entry(WorldEntry::Open)),
                "{ty}"
            );
        }
    }

    #[test]
    fn a_rule_answers_or_names_the_communities_to_ask() {
        assert_eq!(judged("{}", "0xab"), Ok(Judged::Entry(WorldEntry::Open)));
        let listed = r#"{"permissions":{"access":{"type":"Allow-List","wallets":["0xAB"],"communities":["c1"]}}}"#;
        assert_eq!(
            judged(listed, "0xab"),
            Ok(Judged::Entry(WorldEntry::Listed))
        );
        assert_eq!(
            judged(listed, "0xcd"),
            Ok(Judged::Communities(vec!["c1".to_owned()]))
        );
        let secret = r#"{"owner":"0xab","permissions":{"access":{"type":"shared-secret"}}}"#;
        assert_eq!(
            judged(secret, "0xcd"),
            Ok(Judged::Entry(WorldEntry::Password))
        );
        let unknown = r#"{"permissions":{"access":{"type":"nft-ownership"}}}"#;
        assert!(judged(unknown, "0xab").is_err());
    }

    #[test]
    fn a_community_lookup_failure_does_not_report_a_policy_refusal() {
        let lookup = |community: &str| {
            std::future::ready(match community {
                "member" => Ok(true),
                "unavailable" => Err("server_error"),
                "misconfigured" => Err("invalid_route"),
                "unauthorized" => Err("authorization"),
                _ => Ok(false),
            })
        };
        let entry = |communities: &[&str]| {
            let communities: Vec<_> = communities.iter().map(|name| name.to_string()).collect();
            bevy::tasks::block_on(community_entry(&communities, lookup))
        };
        assert_eq!(entry(&["nonmember", "deleted"]), Ok(WorldEntry::NotListed));
        assert_eq!(entry(&["unavailable", "member"]), Ok(WorldEntry::Listed));
        assert_eq!(
            entry(&["nonmember", "unavailable"]),
            Err("couldn't check community access".to_owned())
        );
        assert_eq!(
            entry(&["misconfigured", "unauthorized"]),
            Err("couldn't check community access".to_owned())
        );
    }

    #[test]
    fn a_world_community_is_one_social_api_path_segment() {
        let base = "https://gateway.example.test/mount/social-api";
        for id in ["abc-123", "0a40fa82-0892-4b37-95f3-a7c16471b5bb"] {
            let uri = community_membership_uri(base, id).unwrap();
            assert_eq!(uri.to_string(), format!("{base}/v2/communities/{id}"));
        }
        for id in [
            "",
            ".",
            "..",
            "../../../auth-api/x",
            "%2e%2e%2fauth-api",
            "a/b",
            "a\\b",
            "a?query",
            "a#fragment",
        ] {
            assert!(community_membership_uri(base, id).is_err(), "{id}");
        }
    }

    #[test]
    fn permissions_tolerate_sparse_records() {
        let record: WorldPermissions = serde_json::from_str(
            r#"{"owner":"0xab","permissions":{"access":{"type":"Allow-List","wallets":null}}}"#,
        )
        .unwrap();
        let access = record.permissions.access.unwrap();
        assert_eq!(access.ty, "Allow-List");
        assert!(access.wallets.is_none() && access.communities.is_none());

        let record: WorldPermissions =
            serde_json::from_str(r#"{"owner":null,"permissions":{"access":{}}}"#).unwrap();
        assert!(record.owner.is_none());
        assert_eq!(record.permissions.access.unwrap().ty, "");

        let record: WorldPermissions = serde_json::from_str(r#"{}"#).unwrap();
        assert!(record.permissions.access.is_none());
    }

    #[test]
    fn names_a_world_on_the_worlds_server() {
        assert_eq!(
            world_name("https://worlds-content-server.decentraland.org/world/boedo.dcl.eth"),
            Some("boedo.dcl.eth".to_owned())
        );
        assert_eq!(
            world_name("https://worlds-content-server.decentraland.org/world/boedo.dcl.eth/"),
            Some("boedo.dcl.eth".to_owned())
        );
        // the current realm is known by its about url
        assert_eq!(
            world_name("https://worlds-content-server.decentraland.org/world/boedo.dcl.eth/about"),
            Some("boedo.dcl.eth".to_owned())
        );
    }

    #[test]
    fn other_realms_are_not_worlds() {
        assert_eq!(
            world_name("https://realm-provider-ea.decentraland.org/main"),
            None
        );
        assert_eq!(
            world_name("https://worlds-content-server.decentraland.org/world/"),
            None
        );
        assert_eq!(
            world_name("https://worlds-content-server.decentraland.zone/world/boedo.dcl.eth"),
            None
        );
    }
}
