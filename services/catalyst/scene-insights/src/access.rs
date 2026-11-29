//! Who may read a scene's telemetry (docs "Who Can Read the Data?"): an address in the deployed
//! scene's root `logsPermissions`; for a World, its current owner or a deployment collaborator
//! whose grant covers the whole World or every parcel of the scene; for Genesis City, the owner,
//! operator, update operator, update manager or approved-for-all of the scene's base parcel.
//!
//! Scenes are cached by target and World permissions by World, so many wallets asking about one
//! scene make one upstream read; each decision is cached by (target, address). A decision is
//! built from those entries, so each cache keeps half of `cache_ttl` (60 s by default) and no
//! answer is older than `cache_ttl`. An upstream failure is never cached and answers 503.

use std::sync::Arc;
use std::time::Duration;

use moka::future::Cache;

use crate::error::ApiError;
use crate::scene::{Scene, SceneTarget};
use crate::upstream::{Unavailable, Upstream, WorldPermissions, WorldScene};

const CAPACITY: u64 = 20_000;

/// Why a scene cannot be read; cached like a grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NotFound(String),
    /// A World with several scenes and no parcel.
    Ambiguous(String),
    Forbidden(String),
}

impl From<Refusal> for ApiError {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::NotFound(m) => ApiError::not_found(m),
            Refusal::Ambiguous(m) => ApiError::bad_request(m),
            Refusal::Forbidden(m) => ApiError::forbidden(m),
        }
    }
}

impl From<Unavailable> for ApiError {
    fn from(error: Unavailable) -> Self {
        tracing::warn!(%error, "access check could not reach the node");
        ApiError::unavailable("Cannot check access to the scene right now", 5)
    }
}

type Resolved = Result<Arc<Scene>, Refusal>;

#[derive(Clone)]
pub struct Access {
    upstream: Upstream,
    scenes: Cache<SceneTarget, Resolved>,
    worlds: Cache<String, Arc<WorldPermissions>>,
    decisions: Cache<(SceneTarget, String), Resolved>,
}

impl Access {
    pub fn new(upstream: Upstream, cache_ttl: Duration) -> Self {
        let ttl = (cache_ttl / 2).max(Duration::from_millis(1));
        Self {
            upstream,
            scenes: cache(ttl),
            worlds: cache(ttl),
            decisions: cache(ttl),
        }
    }

    /// The scene `address` may read, or why not.
    pub async fn authorize(
        &self,
        target: &SceneTarget,
        address: &str,
    ) -> Result<Arc<Scene>, ApiError> {
        let key = (target.clone(), address.to_owned());
        let decision = self
            .decisions
            .try_get_with(key, self.decide(target, address))
            .await
            .map_err(|e: Arc<Unavailable>| ApiError::from((*e).clone()))?;
        decision.map_err(ApiError::from)
    }

    async fn scene(&self, target: &SceneTarget) -> Result<Resolved, Unavailable> {
        self.scenes
            .try_get_with(target.clone(), resolve(&self.upstream, target))
            .await
            .map_err(|e| (*e).clone())
    }

    async fn world_permissions(&self, world: &str) -> Result<Arc<WorldPermissions>, Unavailable> {
        let upstream = self.upstream.clone();
        let name = world.to_owned();
        self.worlds
            .try_get_with(world.to_owned(), async move {
                upstream.world_permissions(&name).await.map(Arc::new)
            })
            .await
            .map_err(|e| (*e).clone())
    }

    async fn decide(&self, target: &SceneTarget, address: &str) -> Result<Resolved, Unavailable> {
        let scene = match self.scene(target).await? {
            Ok(scene) => scene,
            Err(refusal) => return Ok(Err(refusal)),
        };
        if scene.logs_permissions.iter().any(|a| a == address) {
            return Ok(Ok(scene));
        }
        let allowed = match &scene.world {
            Some(world) => {
                let permissions = self.world_permissions(world).await?;
                if permissions.owner.as_deref() == Some(address) {
                    true
                } else {
                    match permissions.deployment.get(address) {
                        Some(true) => true,
                        Some(false) => {
                            let granted = self
                                .upstream
                                .granted_parcels(world, address, &scene.parcels)
                                .await?;
                            scene.parcels.iter().all(|p| granted.contains(p))
                        }
                        None => false,
                    }
                }
            }
            None => self.upstream.land_flags(address, scene.base).await?.any(),
        };
        Ok(if allowed {
            Ok(scene)
        } else {
            Err(Refusal::Forbidden(format!(
                "{address} has no access to {}: it is not in the scene's logsPermissions{}",
                scene.key(),
                if scene.world.is_some() {
                    ", the World's owner, or a deployment collaborator covering the whole scene"
                } else {
                    ", nor the owner or a LAND manager of its base parcel"
                }
            )))
        })
    }
}

fn cache<K, V>(ttl: Duration) -> Cache<K, V>
where
    K: std::hash::Hash + Eq + Send + Sync + 'static,
    V: Clone + Send + Sync + 'static,
{
    Cache::builder()
        .max_capacity(CAPACITY)
        .time_to_live(ttl)
        .build()
}

async fn resolve(upstream: &Upstream, target: &SceneTarget) -> Result<Resolved, Unavailable> {
    Ok(match target {
        SceneTarget::Genesis { parcel } => match upstream.genesis_scene(*parcel).await? {
            Some(scene) => Ok(Arc::new(scene)),
            None => Err(Refusal::NotFound(format!(
                "No scene is deployed at {parcel} in Genesis City"
            ))),
        },
        SceneTarget::World { name, parcel } => match upstream.world_scene(name, *parcel).await? {
            WorldScene::Found(scene) => Ok(Arc::new(scene)),
            WorldScene::Ambiguous => Err(Refusal::Ambiguous(format!(
                "{name} has several scenes; name one of its parcels in the signed metadata (--position)"
            ))),
            WorldScene::NotFound => Err(Refusal::NotFound(match parcel {
                Some(parcel) => format!("{name} has no scene deployed at {parcel}"),
                None => format!("{name} has no scene deployed"),
            })),
        },
    })
}
