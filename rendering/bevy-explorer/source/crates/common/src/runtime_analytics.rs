//! Measurements completed by runtime systems. Events carry counts, elapsed time and bounded
//! categories so producers never forward request URLs, headers, errors, or profile addresses.

use std::time::Duration;

use bevy::{platform::time::Instant, prelude::*};
use dcl_component::proto_components::sdk::components::common::LoadingState;

use crate::structs::ReturnedToWorld;

/// When the runtime accepted a movement, before it changed the player's placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadingOrigin {
    pub player: Entity,
    pub source: IVec2,
    pub started: Instant,
}

impl LoadingOrigin {
    pub fn now(player: Entity, position: Vec3) -> Self {
        Self {
            player,
            source: crate::partition::vec3_to_parcel(position),
            started: Instant::now(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RealmLoadResult {
    Applied,
    Refused,
    Failed,
}

/// Ordered navigation and placement facts. The settling console and the loading screen both
/// observe the same release, even when another teleport starts in that frame.
#[derive(Clone, Copy, Debug, Event, PartialEq, Eq)]
pub enum LoadingEvent {
    ParcelRequested(LoadingOrigin),
    RealmRequested {
        id: u64,
        origin: Option<LoadingOrigin>,
        held: bool,
    },
    RealmResolved {
        id: u64,
        result: RealmLoadResult,
    },
    Returned {
        player: Entity,
        destination: IVec2,
        at: Instant,
        outcome: ReturnedToWorld,
        inspected: bool,
    },
}

impl LoadingEvent {
    pub fn returned(
        player: Entity,
        position: Vec3,
        outcome: ReturnedToWorld,
        inspected: bool,
    ) -> Self {
        Self::Returned {
            player,
            destination: crate::partition::vec3_to_parcel(position),
            at: Instant::now(),
            outcome,
            inspected,
        }
    }
}

/// One step of an avatar build. The existing scene-facing states drive SDK load reports,
/// and observers can correlate assembly and completion by the renderer entity.
#[derive(Clone, Debug, Event)]
pub struct AvatarLoadReport {
    pub owner: Entity,
    pub at: Instant,
    pub stage: AvatarLoadStage,
}

#[derive(Clone, Debug)]
pub enum AvatarLoadStage {
    Resolving,
    Unchanged,
    Cancelled,
    Retry {
        build: Entity,
    },
    Loading {
        build: Entity,
        /// In-process identity of the rendered profile outfit. Scene selections have no key.
        outfit_key: Option<u64>,
        body_shape: String,
        wearables_count: usize,
        visible_wearables_count: usize,
    },
    Finished {
        build: Entity,
        body_shape: String,
    },
    Failed {
        body_shape: String,
    },
}

impl AvatarLoadReport {
    pub fn now(owner: Entity, stage: AvatarLoadStage) -> Self {
        Self {
            owner,
            at: Instant::now(),
            stage,
        }
    }

    pub fn scene_state(&self) -> Option<(LoadingState, &str)> {
        match &self.stage {
            AvatarLoadStage::Loading { body_shape, .. } => {
                Some((LoadingState::Loading, body_shape))
            }
            AvatarLoadStage::Finished { body_shape, .. } => {
                Some((LoadingState::Finished, body_shape))
            }
            AvatarLoadStage::Failed { body_shape } => {
                Some((LoadingState::FinishedWithError, body_shape))
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaSourceType {
    Http,
    Https,
    SceneContent,
    Other,
}

#[derive(Clone, Debug, Event, PartialEq, Eq)]
pub enum RuntimeAnalytics {
    NearbyVoicePtt,
    MediaStreamOpened {
        scene: Entity,
        video: bool,
        source_type: MediaSourceType,
    },
    SceneLoadFinished {
        scene_hash: String,
        elapsed: Duration,
        success: bool,
    },
    ProfileFetched {
        compact: bool,
        elapsed: Duration,
        found: bool,
    },
    SceneEntitiesRetrieved {
        count: usize,
        failed_count: usize,
        elapsed: Duration,
        success: bool,
    },
    AvatarAttachmentRetrieved {
        count: usize,
        failed_count: usize,
        elapsed: Duration,
        success: bool,
    },
}
