//! The scene entity and whether it is still the one active at its base parcel, read from the
//! content servers with a 5 s deadline. Genesis City: `POST <content>/entities/active` by id
//! (metadata) and by pointer (activity). A world: `GET <worlds>/contents/{hash}` (metadata) and
//! `POST <worlds>/world/{name}/scenes` by the base parcel (its footprint and activity, per
//! scene: the worlds `/entities/active` answers only a world's newest scene).
//!
//! A scene's parcels are its footprint, the parcels the server holds it at (Genesis City: the
//! entity's `pointers`; a world: its scene entry's `parcels`), never the metadata's own list. Its
//! base is `scene.base`, else the first metadata parcel; a base outside the footprint names no
//! scene. The scene insights server derives a scene's key by the same rule.

use std::time::Duration;

use serde_json::{Value, json};

use crate::assignment::{GENESIS_REALM, GenesisRoomRealm, Parcel};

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
    /// The footprint.
    pub parcels: Vec<Parcel>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Activity {
    /// The scene is active at its base, held at `footprint`.
    Active { footprint: Vec<Parcel> },
    /// Another entity is active at the scene's base parcel.
    Superseded { current: String },
    /// Nothing is active there (a 404 or an empty answer): an undeployed scene or a content
    /// server that lost its view, never read as a supersession.
    Vacant,
    /// The scene is active, but the server does not hold it at the base the pod was given.
    Misplaced,
}

/// The node's `/about` by default: the content URL's node (`<node>/content` → `<node>/about`).
pub fn default_genesis_about(content_url: &str) -> String {
    format!(
        "{}/about",
        content_url
            .trim_end_matches('/')
            .trim_end_matches("/content")
    )
}

/// The realm an `/about` URL answers for, `<realm>/about` → `<realm>`; `None` for a URL that
/// does not end in `/about`, since the engine appends it itself.
pub fn realm_of_about(about_url: &str) -> Option<&str> {
    about_url
        .trim_end_matches('/')
        .strip_suffix("/about")
        .filter(|realm| !realm.is_empty())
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
            genesis_about_url: default_genesis_about(content_url),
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
    /// `/about` (read once, at startup: it also names Genesis City's rooms). An about without
    /// one is an error, never a guess.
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
            None => Err(Unavailable("the realm's about names no realm".into())),
        }
    }

    /// The node's realm name, which names Genesis City's rooms and which its scene pods
    /// announce: the node `/about`'s, asked up to `attempts` times `wait` apart while it cannot
    /// be read. A name no Genesis room can carry is refused at once.
    pub async fn genesis_room_realm(
        &self,
        attempts: u32,
        wait: Duration,
    ) -> anyhow::Result<GenesisRoomRealm> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            match self.realm_name(GENESIS_REALM).await {
                Ok(name) => return Ok(GenesisRoomRealm::new(&name)?),
                Err(error) if attempt >= attempts => {
                    anyhow::bail!("reading the node's realm name from its /about: {error}")
                }
                Err(error) => {
                    tracing::warn!(%error, attempt, "reading the node's realm name; retrying");
                    tokio::time::sleep(wait).await;
                }
            }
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
        if realm == GENESIS_REALM {
            let list = self
                .post(
                    &format!("{}/entities/active", self.content_url),
                    &json!({ "ids": [hash] }),
                )
                .await?;
            let entity = list.and_then(|v| {
                v.as_array()?
                    .iter()
                    .find(|e| e.get("id").and_then(Value::as_str) == Some(hash))
                    .cloned()
            });
            return Ok(entity.and_then(|e| scene_entity(&e, &parcels_of(e.get("pointers")))));
        }
        let Some(entity) = self
            .get(&format!("{}/contents/{hash}", self.worlds_url))
            .await?
        else {
            return Ok(None);
        };
        let Some(base) = metadata_base(&entity) else {
            return Ok(None);
        };
        let footprint = self
            .world_entry(realm, base, hash)
            .await?
            .map(|entry| parcels_of(entry.get("parcels")))
            .unwrap_or_default();
        Ok(scene_entity(&entity, &footprint))
    }

    /// The entries of `realm`'s scenes holding `base`.
    async fn world_entries(&self, realm: &str, base: Parcel) -> Result<Vec<Value>, Unavailable> {
        let url = format!(
            "{}/world/{}/scenes",
            self.worlds_url,
            urlencoding_path(realm)
        );
        Ok(self
            .post(&url, &json!({ "coordinates": [base.to_string()] }))
            .await?
            .and_then(|v| v.get("scenes")?.as_array().cloned())
            .unwrap_or_default())
    }

    /// `hash`'s entry among the world scenes holding `base`.
    async fn world_entry(
        &self,
        realm: &str,
        base: Parcel,
        hash: &str,
    ) -> Result<Option<Value>, Unavailable> {
        Ok(self
            .world_entries(realm, base)
            .await?
            .into_iter()
            .find(|e| e.get("entityId").and_then(Value::as_str) == Some(hash)))
    }

    /// Whether `hash` is still the entity active at `base` in `realm`, and its footprint.
    pub async fn activity(
        &self,
        realm: &str,
        hash: &str,
        base: Parcel,
    ) -> Result<Activity, Unavailable> {
        // The entity held at `base`: its id and footprint.
        let current: Option<(String, Vec<Parcel>)> = if realm == GENESIS_REALM {
            self.post(
                &format!("{}/entities/active", self.content_url),
                &json!({ "pointers": [base.to_string()] }),
            )
            .await?
            .and_then(|v| {
                let first = v.as_array()?.first()?.clone();
                let id = first.get("id")?.as_str()?.to_owned();
                Some((id, parcels_of(first.get("pointers"))))
            })
        } else {
            let entries = self.world_entries(realm, base).await?;
            let id_of = |e: &Value| e.get("entityId").and_then(Value::as_str).map(str::to_owned);
            entries
                .iter()
                .find(|e| id_of(e).as_deref() == Some(hash))
                .or_else(|| entries.first())
                .and_then(|e| Some((id_of(e)?, parcels_of(e.get("parcels")))))
        };
        Ok(match current {
            Some((id, footprint)) if id == hash => {
                if footprint.contains(&base) {
                    Activity::Active { footprint }
                } else {
                    Activity::Misplaced
                }
            }
            Some((current, _)) => Activity::Superseded { current },
            None => Activity::Vacant,
        })
    }

    async fn get(&self, url: &str) -> Result<Option<Value>, Unavailable> {
        let response = self.http.get(url).send().await;
        counted(read(response).await)
    }

    async fn post(&self, url: &str, body: &Value) -> Result<Option<Value>, Unavailable> {
        let response = self.http.post(url).json(body).send().await;
        counted(read(response).await)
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

fn counted<T>(result: Result<T, Unavailable>) -> Result<T, Unavailable> {
    if result.is_err() {
        crate::metrics::read_failure("content");
    }
    result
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

/// The base the metadata names: `scene.base`, else its first parcel.
fn metadata_base(entity: &Value) -> Option<Parcel> {
    let scene = entity.get("metadata")?.get("scene");
    scene
        .and_then(|s| s.get("base"))
        .and_then(Value::as_str)
        .and_then(Parcel::parse)
        .or_else(|| {
            scene
                .and_then(|s| s.get("parcels"))
                .and_then(Value::as_array)
                .and_then(|list| list.first())
                .and_then(Value::as_str)
                .and_then(Parcel::parse)
        })
}

/// The parcels of a server-side list (`pointers`, a scene entry's `parcels`), each once; anything
/// else in it is skipped.
pub fn parcels_of(list: Option<&Value>) -> Vec<Parcel> {
    let mut parcels: Vec<Parcel> = Vec::new();
    for p in list
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_str().and_then(Parcel::parse))
    {
        if !parcels.contains(&p) {
            parcels.push(p);
        }
    }
    parcels
}

/// The entity's multiplayer flag, world and base over `footprint`, the parcels the server holds
/// it at. A base outside the footprint, or no footprint, reads as nothing.
pub fn scene_entity(entity: &Value, footprint: &[Parcel]) -> Option<SceneEntity> {
    let metadata = entity.get("metadata")?;
    let base_parcel = metadata_base(entity)?;
    if !footprint.contains(&base_parcel) {
        return None;
    }
    Some(SceneEntity {
        multiplayer: truthy(metadata.get("authoritativeMultiplayer")),
        world_name: metadata
            .pointer("/worldConfiguration/name")
            .and_then(Value::as_str)
            .map(|n| n.trim().to_lowercase())
            .filter(|n| !n.is_empty()),
        base_parcel,
        parcels: footprint.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_genesis_about_is_the_content_urls_node_and_names_its_realm() {
        let about = default_genesis_about("https://node.example.org/content/");
        assert_eq!(about, "https://node.example.org/about");
        assert_eq!(realm_of_about(&about), Some("https://node.example.org"));
        assert_eq!(
            realm_of_about("https://node.example.org/about/"),
            Some("https://node.example.org")
        );
        assert_eq!(realm_of_about("https://node.example.org/realm"), None);
        assert_eq!(realm_of_about("/about"), None);
    }

    #[test]
    fn reads_the_flag_base_and_world_over_the_footprint() {
        let entity = json!({
            "metadata": {
                "authoritativeMultiplayer": true,
                "worldConfiguration": { "name": "Boedo.dcl.eth" },
                "scene": { "base": " 0, 01", "parcels": ["0,1", "0,0", "junk"] }
            }
        });
        let footprint = parcels_of(Some(&json!(["0,1", "0,2", "0,1", "junk"])));
        assert_eq!(
            scene_entity(&entity, &footprint),
            Some(SceneEntity {
                multiplayer: true,
                world_name: Some("boedo.dcl.eth".into()),
                base_parcel: Parcel { x: 0, y: 1 },
                // The server's parcels, never the metadata's.
                parcels: vec![Parcel { x: 0, y: 1 }, Parcel { x: 0, y: 2 }],
            })
        );
        let plain = json!({ "metadata": { "scene": { "parcels": ["3,4"] } } });
        let read = scene_entity(&plain, &[Parcel { x: 3, y: 4 }]).unwrap();
        assert!(!read.multiplayer);
        assert_eq!(read.base_parcel, Parcel { x: 3, y: 4 });
        assert_eq!(scene_entity(&json!({ "metadata": {} }), &footprint), None);
    }

    /// Metadata naming a base the server does not hold the scene at names no scene, so it can
    /// never take another scene's key (`genesis:<base>`, `world:<world>:<base>`).
    #[test]
    fn a_base_outside_the_footprint_names_no_scene() {
        let entity = json!({
            "metadata": { "scene": { "base": "5,5", "parcels": ["5,5", "0,0"] } }
        });
        assert_eq!(scene_entity(&entity, &[Parcel { x: 0, y: 0 }]), None);
        assert_eq!(scene_entity(&entity, &[]), None);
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
