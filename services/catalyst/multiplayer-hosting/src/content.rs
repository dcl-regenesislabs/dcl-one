//! The scene entity and whether it is still the one active at its base parcel, read from the
//! content servers with a 5 s deadline. Genesis City: `POST <content>/entities/active` by id
//! (metadata) and by pointer (activity). A world: `GET <worlds>/contents/{hash}` (metadata) and
//! `POST <worlds>/world/{name}/scenes` by the base parcel (activity, per scene: the worlds
//! `/entities/active` answers only a world's newest scene).

use std::time::Duration;

use serde_json::{Value, json};

use crate::assignment::{GENESIS_REALM, Parcel};

pub const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
#[error("content server unavailable: {0}")]
pub struct Unavailable(pub String);

/// What the controller reads of a scene entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneEntity {
    pub multiplayer: bool,
    /// `metadata.worldConfiguration.name`, lowercase.
    pub world_name: Option<String>,
    pub base_parcel: Parcel,
    pub parcels: Vec<Parcel>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Activity {
    Active,
    /// Another entity is active at the scene's base parcel.
    Superseded {
        current: String,
    },
    /// Nothing is active there (a 404 or an empty answer): an undeployed scene or a content
    /// server that lost its view, never read as a supersession.
    Vacant,
}

#[derive(Clone)]
pub struct ContentClient {
    http: reqwest::Client,
    content_url: String,
    worlds_url: String,
    genesis_about_url: String,
}

impl ContentClient {
    pub fn new(content_url: &str, worlds_url: &str) -> anyhow::Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            content_url: content_url.trim_end_matches('/').to_owned(),
            worlds_url: worlds_url.trim_end_matches('/').to_owned(),
            genesis_about_url: format!(
                "{}/about",
                content_url
                    .trim_end_matches('/')
                    .trim_end_matches("/content")
            ),
        })
    }

    /// The node's `/about`, which names Genesis City's realm; by default the content URL's
    /// node (`<node>/content` → `<node>/about`).
    pub fn with_genesis_about(mut self, url: &str) -> Self {
        self.genesis_about_url = url.to_owned();
        self
    }

    /// The realm name players read from the realm's `/about` (`configurations.realmName`) and
    /// announce to Pulse: a world's `<worlds>/world/{name}/about`, Genesis City's node
    /// `/about`. Genesis City without one is `main`; a world without one is an error.
    pub async fn realm_name(&self, location: &str) -> Result<String, Unavailable> {
        let genesis = location == GENESIS_REALM;
        let url = if genesis {
            self.genesis_about_url.clone()
        } else {
            format!(
                "{}/world/{}/about",
                self.worlds_url,
                urlencoding_path(location)
            )
        };
        let about = self
            .get(&url)
            .await?
            .ok_or_else(|| Unavailable("the realm has no about".into()))?;
        match about
            .pointer("/configurations/realmName")
            .and_then(Value::as_str)
            .filter(|n| is_realm_name(n))
        {
            Some(name) => Ok(name.to_owned()),
            None if genesis => Ok(GENESIS_REALM.to_owned()),
            None => Err(Unavailable("the world's about names no realm".into())),
        }
    }

    /// The content base a scene of `realm` loads from.
    pub fn base_for(&self, realm: &str) -> &str {
        if realm == GENESIS_REALM {
            &self.content_url
        } else {
            &self.worlds_url
        }
    }

    /// The entity, `None` when the server does not have it (or, for Genesis City, it is not
    /// active).
    pub async fn entity(
        &self,
        realm: &str,
        hash: &str,
    ) -> Result<Option<SceneEntity>, Unavailable> {
        let raw = if realm == GENESIS_REALM {
            let list = self
                .post(
                    &format!("{}/entities/active", self.content_url),
                    &json!({ "ids": [hash] }),
                )
                .await?;
            list.and_then(|v| {
                v.as_array()?
                    .iter()
                    .find(|e| e.get("id").and_then(Value::as_str) == Some(hash))
                    .cloned()
            })
        } else {
            self.get(&format!("{}/contents/{hash}", self.worlds_url))
                .await?
        };
        Ok(raw.as_ref().and_then(scene_entity))
    }

    /// Whether `hash` is still the entity active at `base` in `realm`.
    pub async fn activity(
        &self,
        realm: &str,
        hash: &str,
        base: Parcel,
    ) -> Result<Activity, Unavailable> {
        let current = if realm == GENESIS_REALM {
            self.post(
                &format!("{}/entities/active", self.content_url),
                &json!({ "pointers": [base.to_string()] }),
            )
            .await?
            .and_then(|v| {
                v.as_array()?
                    .first()?
                    .get("id")?
                    .as_str()
                    .map(str::to_owned)
            })
        } else {
            let url = format!(
                "{}/world/{}/scenes",
                self.worlds_url,
                urlencoding_path(realm)
            );
            self.post(&url, &json!({ "coordinates": [base.to_string()] }))
                .await?
                .and_then(|v| {
                    v.get("scenes")?
                        .as_array()?
                        .iter()
                        .filter_map(|s| s.get("entityId")?.as_str())
                        .find(|id| *id == hash)
                        .or_else(|| {
                            v.get("scenes")?
                                .as_array()?
                                .first()?
                                .get("entityId")?
                                .as_str()
                        })
                        .map(str::to_owned)
                })
        };
        Ok(match current {
            Some(id) if id == hash => Activity::Active,
            Some(current) => Activity::Superseded { current },
            None => Activity::Vacant,
        })
    }

    async fn get(&self, url: &str) -> Result<Option<Value>, Unavailable> {
        let response = self.http.get(url).send().await;
        read(response).await
    }

    async fn post(&self, url: &str, body: &Value) -> Result<Option<Value>, Unavailable> {
        let response = self.http.post(url).json(body).send().await;
        read(response).await
    }
}

/// A world name in a path segment: the names `comms::world_identity` admits carry no `/`, but
/// anything else outside the unreserved set is escaped.
fn urlencoding_path(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for b in segment.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A realm name a claim line can carry as is: 1 to 255 bytes, no control characters.
pub fn is_realm_name(name: &str) -> bool {
    (1..=255).contains(&name.len()) && !name.chars().any(char::is_control)
}

async fn read(
    response: Result<reqwest::Response, reqwest::Error>,
) -> Result<Option<Value>, Unavailable> {
    let response = response.map_err(|e| Unavailable(e.without_url().to_string()))?;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(Unavailable(format!("status {status}")));
    }
    response
        .json::<Value>()
        .await
        .map(Some)
        .map_err(|e| Unavailable(e.without_url().to_string()))
}

/// `true` as JavaScript reads a value: the legacy service checks `metadata.authoritativeMultiplayer`
/// for truthiness.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// The entity's multiplayer flag, world and parcels. The base is `scene.base`, else the first
/// parcel; an entity without a parseable base reads as nothing.
pub fn scene_entity(entity: &Value) -> Option<SceneEntity> {
    let metadata = entity.get("metadata")?;
    let scene = metadata.get("scene");
    let parcels: Vec<Parcel> = scene
        .and_then(|s| s.get("parcels"))
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|p| p.as_str().and_then(Parcel::parse))
                .collect()
        })
        .unwrap_or_default();
    let base_parcel = scene
        .and_then(|s| s.get("base"))
        .and_then(Value::as_str)
        .and_then(Parcel::parse)
        .or_else(|| parcels.first().copied())?;
    let parcels = if parcels.is_empty() {
        vec![base_parcel]
    } else {
        parcels
    };
    Some(SceneEntity {
        multiplayer: truthy(metadata.get("authoritativeMultiplayer")),
        world_name: metadata
            .pointer("/worldConfiguration/name")
            .and_then(Value::as_str)
            .map(|n| n.trim().to_lowercase())
            .filter(|n| !n.is_empty()),
        base_parcel,
        parcels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_flag_base_and_world() {
        let entity = json!({
            "metadata": {
                "authoritativeMultiplayer": true,
                "worldConfiguration": { "name": "Boedo.dcl.eth" },
                "scene": { "base": " 0, 01", "parcels": ["0,1", "0,0", "junk"] }
            }
        });
        assert_eq!(
            scene_entity(&entity),
            Some(SceneEntity {
                multiplayer: true,
                world_name: Some("boedo.dcl.eth".into()),
                base_parcel: Parcel { x: 0, y: 1 },
                parcels: vec![Parcel { x: 0, y: 1 }, Parcel { x: 0, y: 0 }],
            })
        );
        let plain = json!({ "metadata": { "scene": { "parcels": ["3,4"] } } });
        let read = scene_entity(&plain).unwrap();
        assert!(!read.multiplayer);
        assert_eq!(read.base_parcel, Parcel { x: 3, y: 4 });
        assert_eq!(scene_entity(&json!({ "metadata": {} })), None);
    }

    #[test]
    fn the_flag_is_read_for_truthiness() {
        for (v, t) in [
            (json!(true), true),
            (json!(1), true),
            (json!("yes"), true),
            (json!({}), true),
            (json!(false), false),
            (json!(0), false),
            (json!(""), false),
            (Value::Null, false),
        ] {
            assert_eq!(truthy(Some(&v)), t, "{v}");
        }
    }

    #[test]
    fn world_names_are_escaped_in_paths() {
        assert_eq!(urlencoding_path("boedo.dcl.eth"), "boedo.dcl.eth");
        assert_eq!(urlencoding_path("a?b#c"), "a%3Fb%23c");
    }
}
