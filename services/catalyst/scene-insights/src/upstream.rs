//! What the access check reads from the node, over its public routes, each with a 5 s deadline
//! and no redirects. This process holds no database credentials, so it asks the routes that
//! run the node's own code: the content server's active entities, the worlds server's scenes and
//! permissions (`worlds::core::permissions`, its owner from `worlds::policy`), and the LAND
//! permission flags of the land-authz index. A 404 or 400 is an answer (nothing there); any
//! other failure is [`Unavailable`], never a refusal.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use serde_json::{Value, json};

use crate::scene::{Parcel, Scene, normalize_address, parcels_of};

pub const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_BODY: usize = 8 * 1024 * 1024;
/// The worlds server's page size cap.
const PAGE: usize = 100;
/// The most parcels a collaborator's grant is paged through for one scene.
const MAX_GRANT_PARCELS: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("upstream unavailable: {0}")]
pub struct Unavailable(pub String);

/// The scene a World request resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorldScene {
    Found(Scene),
    /// The World has several scenes and the request named no parcel.
    Ambiguous,
    NotFound,
}

/// The World's current owner and its deployment collaborators.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorldPermissions {
    pub owner: Option<String>,
    /// Lowercase address → whether its deployment grant covers the whole World.
    pub deployment: BTreeMap<String, bool>,
}

/// The LAND rights of one address on one parcel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LandFlags {
    pub owner: bool,
    pub operator: bool,
    pub update_operator: bool,
    pub update_manager: bool,
    pub approved_for_all: bool,
}

impl LandFlags {
    pub fn any(&self) -> bool {
        self.owner
            || self.operator
            || self.update_operator
            || self.update_manager
            || self.approved_for_all
    }
}

#[derive(Debug, Clone)]
pub struct UpstreamUrls {
    /// The content server (`<node>/content`).
    pub content: String,
    /// The worlds content server (`<node>/worlds-content-server`).
    pub worlds: String,
    /// The lambdas root (`<node>/lambdas`).
    pub lambdas: String,
}

#[derive(Clone)]
pub struct Upstream {
    http: reqwest::Client,
    urls: UpstreamUrls,
}

/// A path segment, escaped outside the unreserved set.
fn segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `base` with `pairs` as its query string.
fn with_query<K: AsRef<str>, V: AsRef<str>>(
    base: &str,
    pairs: &[(K, V)],
) -> Result<reqwest::Url, Unavailable> {
    let mut url = reqwest::Url::parse(base).map_err(|e| Unavailable(format!("URL: {e}")))?;
    url.query_pairs_mut().extend_pairs(pairs);
    Ok(url)
}

impl Upstream {
    pub fn new(urls: UpstreamUrls) -> anyhow::Result<Self> {
        let trim = |s: &str| s.trim_end_matches('/').to_owned();
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            urls: UpstreamUrls {
                content: trim(&urls.content),
                worlds: trim(&urls.worlds),
                lambdas: trim(&urls.lambdas),
            },
        })
    }

    async fn read(&self, request: reqwest::RequestBuilder) -> Result<Option<Value>, Unavailable> {
        let response = request
            .send()
            .await
            .map_err(|e| Unavailable(e.without_url().to_string()))?;
        let status = response.status();
        // A 400 refuses the name or address asked about (a World name the worlds server does
        // not accept): nothing there, which every caller reads as no scene or no grant.
        if matches!(
            status,
            reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::BAD_REQUEST
        ) {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(Unavailable(format!("status {status}")));
        }
        let body = dcl_http::read_body_capped(response, MAX_BODY)
            .await
            .map_err(|e| Unavailable(e.to_string()))?;
        serde_json::from_slice(&body)
            .map(Some)
            .map_err(|e| Unavailable(format!("unreadable answer: {e}")))
    }

    /// The scene entity active at a Genesis City parcel.
    pub async fn genesis_scene(&self, parcel: Parcel) -> Result<Option<Scene>, Unavailable> {
        let url = format!("{}/entities/active", self.urls.content);
        let answer = self
            .read(
                self.http
                    .post(url)
                    .json(&json!({ "pointers": [parcel.to_string()] })),
            )
            .await?;
        Ok(answer.and_then(|list| {
            list.as_array()?
                .iter()
                .find(|e| e.get("type").and_then(Value::as_str) == Some("scene"))
                .and_then(|entity| {
                    Scene::from_entity(None, entity, &parcels_of(entity.get("pointers")))
                })
        }))
    }

    /// The World scene at `parcel`, or its only scene.
    pub async fn world_scene(
        &self,
        world: &str,
        parcel: Option<Parcel>,
    ) -> Result<WorldScene, Unavailable> {
        let url = format!("{}/world/{}/scenes", self.urls.worlds, segment(world));
        let answer = match parcel {
            Some(parcel) => {
                self.read(
                    self.http
                        .post(url)
                        .json(&json!({ "coordinates": [parcel.to_string()] })),
                )
                .await?
            }
            None => {
                self.read(self.http.get(with_query(&url, &[("limit", "2")])?))
                    .await?
            }
        };
        let Some(answer) = answer else {
            return Ok(WorldScene::NotFound);
        };
        let scenes = answer
            .get("scenes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let total = answer
            .get("total")
            .and_then(Value::as_u64)
            .unwrap_or(scenes.len() as u64);
        if parcel.is_none() && total > 1 {
            return Ok(WorldScene::Ambiguous);
        }
        let found = scenes.iter().find_map(|entry| {
            let entity = entry.get("entity")?;
            let footprint = parcels_of(entry.get("parcels"));
            let mut scene = Scene::from_entity(Some(world), entity, &footprint)?;
            if scene.entity_id.is_empty() {
                scene.entity_id = entry
                    .get("entityId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
            }
            // The scene must hold the parcel asked for.
            match parcel {
                Some(p) if !scene.parcels.contains(&p) => None,
                _ => Some(scene),
            }
        });
        Ok(found.map_or(WorldScene::NotFound, WorldScene::Found))
    }

    /// `GET <worlds>/world/{name}/permissions`: the owner and the deployment grants.
    pub async fn world_permissions(&self, world: &str) -> Result<WorldPermissions, Unavailable> {
        let url = format!("{}/world/{}/permissions", self.urls.worlds, segment(world));
        let Some(answer) = self.read(self.http.get(url)).await? else {
            return Ok(WorldPermissions::default());
        };
        Ok(parse_world_permissions(&answer))
    }

    /// The parcels `address`'s deployment grant covers inside `parcels`' bounding box.
    pub async fn granted_parcels(
        &self,
        world: &str,
        address: &str,
        parcels: &[Parcel],
    ) -> Result<HashSet<Parcel>, Unavailable> {
        let (Some(x1), Some(x2), Some(y1), Some(y2)) = (
            parcels.iter().map(|p| p.x).min(),
            parcels.iter().map(|p| p.x).max(),
            parcels.iter().map(|p| p.y).min(),
            parcels.iter().map(|p| p.y).max(),
        ) else {
            return Ok(HashSet::new());
        };
        let url = format!(
            "{}/world/{}/permissions/deployment/address/{}/parcels",
            self.urls.worlds,
            segment(world),
            segment(address)
        );
        let mut granted = HashSet::new();
        let mut offset = 0usize;
        while offset < MAX_GRANT_PARCELS {
            let query = [
                ("x1", x1.to_string()),
                ("y1", y1.to_string()),
                ("x2", x2.to_string()),
                ("y2", y2.to_string()),
                ("limit", PAGE.to_string()),
                ("offset", offset.to_string()),
            ];
            let Some(answer) = self.read(self.http.get(with_query(&url, &query)?)).await? else {
                break;
            };
            let page: Vec<Parcel> = answer
                .get("parcels")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(|p| p.as_str().and_then(Parcel::parse))
                        .collect()
                })
                .unwrap_or_default();
            let len = page.len();
            granted.extend(page);
            let total = answer
                .get("total")
                .and_then(Value::as_u64)
                .and_then(|t| usize::try_from(t).ok())
                .unwrap_or(0);
            offset += PAGE;
            if len < PAGE || offset >= total {
                break;
            }
        }
        Ok(granted)
    }

    /// `GET <lambdas>/users/{address}/parcels/{x}/{y}/permissions`: the land-authz index's
    /// five rights. A parcel with no rights (404) or outside Genesis City (400) has none.
    pub async fn land_flags(
        &self,
        address: &str,
        parcel: Parcel,
    ) -> Result<LandFlags, Unavailable> {
        let url = format!(
            "{}/users/{}/parcels/{}/{}/permissions",
            self.urls.lambdas,
            segment(address),
            parcel.x,
            parcel.y
        );
        let response = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|e| Unavailable(e.without_url().to_string()))?;
        match response.status() {
            reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::BAD_REQUEST => {
                Ok(LandFlags::default())
            }
            status if status.is_success() => {
                let body = dcl_http::read_body_capped(response, MAX_BODY)
                    .await
                    .map_err(|e| Unavailable(e.to_string()))?;
                serde_json::from_slice(&body)
                    .map_err(|e| Unavailable(format!("unreadable LAND rights: {e}")))
            }
            status => Err(Unavailable(format!("LAND rights: status {status}"))),
        }
    }
}

/// The owner and the deployment grants of a `/world/{name}/permissions` answer: `summary` maps
/// each address to its grants (`permission`, `world_wide`).
pub fn parse_world_permissions(answer: &Value) -> WorldPermissions {
    let owner = answer
        .get("owner")
        .and_then(Value::as_str)
        .and_then(normalize_address);
    let mut deployment = BTreeMap::new();
    if let Some(summary) = answer.get("summary").and_then(Value::as_object) {
        for (address, grants) in summary {
            let Some(address) = normalize_address(address) else {
                continue;
            };
            for grant in grants.as_array().into_iter().flatten() {
                if grant.get("permission").and_then(Value::as_str) == Some("deployment") {
                    let world_wide = grant
                        .get("world_wide")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let entry = deployment.entry(address.clone()).or_insert(false);
                    *entry |= world_wide;
                }
            }
        }
    }
    WorldPermissions { owner, deployment }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_permissions_read_the_summary() {
        let a = "0x00000000000000000000000000000000000000aa";
        let b = "0x00000000000000000000000000000000000000bb";
        let answer = json!({
            "permissions": {"deployment": {"type": "allow-list", "wallets": [a, b]}},
            "owner": "0x00000000000000000000000000000000000000CC",
            "summary": {
                a: [{"permission": "deployment", "world_wide": true}],
                b: [{"permission": "streaming", "world_wide": true},
                    {"permission": "deployment", "world_wide": false, "parcel_count": 2}],
            }
        });
        let parsed = parse_world_permissions(&answer);
        assert_eq!(
            parsed.owner.as_deref(),
            Some("0x00000000000000000000000000000000000000cc")
        );
        assert_eq!(parsed.deployment.get(a), Some(&true));
        assert_eq!(parsed.deployment.get(b), Some(&false));
        assert_eq!(
            parse_world_permissions(&json!({"permissions": {}, "summary": {}})),
            WorldPermissions::default()
        );
    }

    #[test]
    fn path_segments_are_escaped() {
        assert_eq!(segment("boedo.dcl.eth"), "boedo.dcl.eth");
        assert_eq!(segment("a/../b?c"), "a%2F..%2Fb%3Fc");
    }
}
