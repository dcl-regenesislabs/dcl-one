//! Measurements completed by runtime systems. Events carry counts, elapsed time and bounded
//! categories so producers never forward request URLs, headers, errors, or profile addresses.

use std::time::Duration;

use bevy::{platform::time::Instant, prelude::*};

/// A permitted navigation from the old player parcel through to final placement.
#[derive(Clone, Copy, Component, Debug)]
pub struct TravelTiming {
    pub source: IVec2,
    pub started: Instant,
}

impl TravelTiming {
    pub fn from_position(position: Vec3) -> Self {
        Self {
            source: crate::partition::vec3_to_parcel(position),
            started: Instant::now(),
        }
    }

    pub fn arrived(self, position: Vec3) -> RuntimeAnalytics {
        RuntimeAnalytics::TeleportFinished {
            source: self.source,
            destination: crate::partition::vec3_to_parcel(position),
            elapsed: self.started.elapsed(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MediaSourceType {
    Http,
    Https,
    SceneContent,
    Other,
}

#[derive(Clone, Debug, Event, PartialEq, Eq)]
pub enum RuntimeAnalytics {
    NearbyVoicePtt,
    HomePositionSet {
        home: Option<(String, IVec2)>,
    },
    MediaStreamOpened {
        video: bool,
        source_type: MediaSourceType,
    },
    SceneLoadFinished {
        scene_hash: String,
        elapsed: Duration,
        success: bool,
    },
    TeleportFinished {
        source: IVec2,
        destination: IVec2,
        elapsed: Duration,
    },
    RealmChangeFailed,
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
    AvatarResolved {
        wearables_count: usize,
        visible_wearables_count: usize,
        wearables_resolved: Duration,
        instantiated: Duration,
    },
}
