//! Who may read a scene's telemetry (docs "Who Can Read the Data?"), and how far back:
//! - the World's current owner, or the owner of the Genesis City base parcel: every row under
//!   the scene key, within retention;
//! - an address in the deployed scene's root `logsPermissions`, a World deployment collaborator
//!   whose grant covers the whole World or every parcel of the scene, or the operator, update
//!   operator, update manager or approved-for-all of the base parcel: only the rows of the
//!   currently deployed entity, so an earlier deployer's logs under the same key stay out.
//!
//! Scenes are cached by target and World permissions by World, so many wallets asking about one
//! scene make one upstream read; each decision is cached by (target, address). A decision is
//! built from those entries, so each cache keeps half of `cache_ttl` (60 s by default) and no
//! answer is older than `cache_ttl`. An upstream failure is never cached and answers 503.

use std::sync::Arc;
use std::time::Duration;

use moka::future::Cache;

use crate::error::ApiError;
use crate::queries::Scope;
use crate::scene::{Scene, SceneTarget};
use crate::upstream::{Unavailable, Upstream, WorldPermissions};

const CAPACITY: u64 = 20_000;

/// Why a scene cannot be read; cached like a grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NotFound(String),
    Forbidden(String),
}

impl From<Refusal> for ApiError {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::NotFound(m) => ApiError::not_found(m),
            Refusal::Forbidden(m) => ApiError::forbidden(m),
        }
    }
}

/// How much of a scene's telemetry a grant reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// Every row under the scene key: the World or base-parcel owner.
    Retention,
    /// Only the rows of the deployed entity.
    Deployment,
}

/// A scene an address may read, and how far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub scene: Arc<Scene>,
    pub reach: Reach,
}

impl Grant {
    /// The scope every query of this grant binds.
    pub fn scope<'a>(&'a self, key: &'a str) -> Scope<'a> {
        match self.reach {
            Reach::Retention => Scope::all(key),
            Reach::Deployment => Scope::entity(key, &self.scene.entity_id),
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
type Decided = Result<Grant, Refusal>;

#[derive(Clone)]
pub struct Access {
    upstream: Upstream,
    scenes: Cache<SceneTarget, Resolved>,
    worlds: Cache<String, Arc<WorldPermissions>>,
    decisions: Cache<(SceneTarget, String), Decided>,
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

    /// The scene `address` may read and how far, or why not.
    pub async fn authorize(&self, target: &SceneTarget, address: &str) -> Result<Grant, ApiError> {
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

    /// The node answers the access checks.
    pub async fn probe(&self) -> bool {
        self.upstream.probe().await
    }

    async fn decide(&self, target: &SceneTarget, address: &str) -> Result<Decided, Unavailable> {
        let scene = match self.scene(target).await? {
            Ok(scene) => scene,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let listed = scene.logs_permissions.iter().any(|a| a == address);
        let reach = match &scene.world {
            Some(world) => {
                let permissions = self.world_permissions(world).await?;
                if permissions.owner.as_deref() == Some(address) {
                    Some(Reach::Retention)
                } else if listed {
                    Some(Reach::Deployment)
                } else {
                    let covers = match permissions.deployment.get(address) {
                        Some(true) => true,
                        Some(false) => {
                            let granted = self
                                .upstream
                                .granted_parcels(world, address, &scene.parcels)
                                .await?;
                            scene.parcels.iter().all(|p| granted.contains(p))
                        }
                        None => false,
                    };
                    covers.then_some(Reach::Deployment)
                }
            }
            None => {
                let flags = self.upstream.land_flags(address, scene.base).await?;
                if flags.owner {
                    Some(Reach::Retention)
                } else {
                    (listed || flags.any()).then_some(Reach::Deployment)
                }
            }
        };
        let Some(reach) = reach else {
            return Ok(Err(Refusal::Forbidden(format!(
                "{address} has no access to {}: it is not in the scene's logsPermissions{}",
                scene.key(),
                if scene.world.is_some() {
                    ", the World's owner, or a deployment collaborator covering the whole scene"
                } else {
                    ", nor the owner or a LAND manager of its base parcel"
                }
            ))));
        };
        // A grant limited to the deployment needs its entity to filter on.
        if reach == Reach::Deployment && scene.entity_id.is_empty() {
            return Ok(Err(Refusal::Forbidden(format!(
                "The deployed entity of {} is unknown, so its logs cannot be scoped to it",
                scene.key()
            ))));
        }
        Ok(Ok(Grant { scene, reach }))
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
            Some(scene) => Ok(Arc::new(scene)),
            None => Err(Refusal::NotFound(format!(
                "{name} has no scene deployed at {parcel}"
            ))),
        },
    })
}
