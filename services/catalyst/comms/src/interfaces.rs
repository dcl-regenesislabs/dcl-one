//! The traits `catalyst-comms` needs from the crates above it: comms declares
//! the question, the higher layer answers it, and `serve` hands the answer in.
//!
//! - [`AccessPolicy`]: the worlds permission core (who may join which world or
//!   scene, who is operator-blocked, who administers a scene, whom a scene ban may not
//!   target). Implemented by worlds' `policy::Policy`; the archipelago
//!   connector's ban check and the gatekeeper take it.
//! - [`SceneIdentity`]: the ONE room resolver over worlds' and content's
//!   rows (a request to its active deployment and room). Implemented by
//!   worlds' `rooms::SceneResolver`; the gatekeeper and its relay authority
//!   take it.
//! - [`LoginRecorder`]: social's referral login days, credited for a wallet
//!   that completed the `/ws` challenge handshake.

use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::NaiveDateTime;

use crate::access::{Access, AccessType, LandOperators, SceneRef, WorldAdmission};
use crate::rooms::{ActiveDeployment, ResolveError, ResolvedRoom, RoomRequest};
use crate::shared::identity::{Address, AuthorityNotEstablished, PermissionDecision};
use crate::world_identity::{Parcel, ParcelSet, SceneId, WorldName};

/// The worlds permission core as comms asks it; every method is the worlds
/// `Policy` method of the same name.
#[async_trait::async_trait]
pub trait AccessPolicy: Send + Sync {
    /// The access setting of `world`, `None` when it is unknown.
    async fn access_type(
        &self,
        world: &WorldName,
    ) -> Result<Option<AccessType>, AuthorityNotEstablished>;
    /// Whether `world` exists and is past no block's grace (WCS `isWorldValid`), with its
    /// access setting. The default derives it from [`Self::access_type`] (no block known).
    async fn world_admission(
        &self,
        world: &WorldName,
        _now: NaiveDateTime,
    ) -> Result<WorldAdmission, AuthorityNotEstablished> {
        Ok(match self.access_type(world).await? {
            Some(access_type) => WorldAdmission::Open(access_type),
            None => WorldAdmission::Unknown,
        })
    }
    /// The world's current holder (the name authority's briefly memoized
    /// answer). `None` when nobody holds it; an authority fault or a failed
    /// row read is unavailable, never the stored owner.
    async fn world_owner(
        &self,
        world: &WorldName,
    ) -> Result<Option<Address>, AuthorityNotEstablished>;
    /// The LAND manager document of a Genesis parcel, `None` without a reader.
    async fn land_document(
        &self,
        parcel: Parcel,
    ) -> Result<Option<Arc<Option<LandOperators>>>, AuthorityNotEstablished>;
    /// Whether `actor` may join `world` (and `scene` in it).
    async fn can_access(
        &self,
        world: &WorldName,
        actor: &Address,
        secret: Option<&str>,
        scene: Option<&SceneId>,
        device_id: Option<&str>,
        now: NaiveDateTime,
    ) -> Result<Access, AuthorityNotEstablished>;
    /// Whether the worlds operator block list holds `actor` out.
    async fn is_blocked(&self, actor: &Address) -> Result<bool, AuthorityNotEstablished>;
    /// Whether `actor` administers `scene`.
    async fn is_admin(&self, scene: &SceneRef<'_>, actor: &Address) -> PermissionDecision;
    /// The owner and every deployment/streaming grantee of `world` whose
    /// grant is world-wide or touches `parcels`: the wallets a scene ban may
    /// not target.
    async fn protected_addresses(
        &self,
        world: &WorldName,
        parcels: &ParcelSet,
    ) -> Result<BTreeSet<Address>, AuthorityNotEstablished>;
    /// The deployment/streaming grantees of `world` whose grant is
    /// world-wide or touches `parcels`, without the owner: an authorization
    /// question, so no owner fallback widens it on a fault.
    async fn world_grantees(
        &self,
        world: &WorldName,
        parcels: &ParcelSet,
    ) -> Result<BTreeSet<Address>, AuthorityNotEstablished>;
}

/// The ONE room resolver as comms asks it; every method is the worlds
/// `rooms` function of the same name over the ONE pool.
#[async_trait::async_trait]
pub trait SceneIdentity: Send + Sync {
    /// Classify a Pulse realm by its world key. An ambiguous alias has no authority.
    async fn avatar_world(&self, _realm: &str) -> Result<AvatarWorld, ResolveError> {
        Err(ResolveError::AvatarCatalogueUnavailable)
    }
    /// Classify complete room bytes. Refusal is distinct from unrelated rooms;
    /// catalogue failures remain errors. Implementations must not infer lobbies.
    async fn classify_room(
        &self,
        room: &str,
    ) -> Result<crate::rooms::RoomClassification, ResolveError>;

    /// Resolves `request`: the room and, when this node
    /// holds one, the active deployment behind it.
    async fn resolve(&self, request: RoomRequest<'_>) -> Result<ResolvedRoom, ResolveError>;
    /// A named scene of a world, when deployed there.
    async fn world_scene(
        &self,
        world: &WorldName,
        scene: &SceneId,
    ) -> Result<Option<ActiveDeployment>, ResolveError>;
    /// A retired scene and its active successors, while the existing retention window lasts.
    async fn replaced_world_scene(
        &self,
        _world: &WorldName,
        _scene: &SceneId,
    ) -> Result<Option<crate::rooms::ReplacedScene>, ResolveError> {
        Ok(None)
    }
    /// The world's active scene, `None` when the world has no scene here.
    async fn world_active_scene(
        &self,
        world: &WorldName,
    ) -> Result<Option<ActiveDeployment>, ResolveError>;
    /// How many scenes the world has here, counted up to two: a Cast watcher
    /// needs a parcel in a world with several.
    async fn world_scene_count(&self, world: &WorldName) -> Result<usize, ResolveError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AvatarWorld {
    OtherRealm,
    World(WorldName),
    Ambiguous,
}

/// Name ownership is supplied by Shop, which owns both its NFT index and
/// the configured subgraph fallback. Missing evidence is an error; a known
/// absent name is `Ok(None)`.
#[async_trait::async_trait]
pub trait NameOwnerReader: Send + Sync {
    async fn name_owner(&self, name: &str) -> Result<Option<Address>, String>;
}

/// A streaming lifecycle notification, retried with the same event key.
#[derive(Clone, Debug)]
pub struct StreamingNotification {
    pub event_key: String,
    pub recipient: Address,
    pub kind: StreamingNotificationKind,
    pub metadata: serde_json::Value,
    pub occurred_at: NaiveDateTime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamingNotificationKind {
    KeyReset,
    KeyRevoke,
    KeyExpired,
    TimeExceeded,
    PlaceUpdated,
}

impl StreamingNotificationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::KeyReset => "streaming_key_reset",
            Self::KeyRevoke => "streaming_key_revoke",
            Self::KeyExpired => "streaming_key_expired",
            Self::TimeExceeded => "streaming_time_exceeded",
            Self::PlaceUpdated => "streaming_place_updated",
        }
    }
}

/// One accepted moderation transition. `source_id` names its durable row/version,
/// so retrying notification persistence cannot create another recipient notice.
#[derive(Clone, Debug)]
pub struct ModerationNotification {
    pub source_id: String,
    pub recipient: Address,
    pub occurred_at: NaiveDateTime,
    pub event: ModerationNotificationKind,
}

#[derive(Clone, Debug)]
pub enum ModerationNotificationKind {
    Banned {
        reason: String,
        banned_at: i64,
        expires_at: Option<i64>,
        custom_message: Option<String>,
    },
    BanLifted {
        lifted_at: i64,
    },
    BanWarning {
        reason: String,
        warned_at: i64,
    },
    UserBannedFromScene {
        place_title: String,
    },
    UserUnbannedFromScene {
        place_title: String,
    },
}

pub use crate::shared::notifications::NotificationAlias as UserNotificationAlias;

/// How a producer retains a notice when its source identity repeats.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UserNotificationPersistence {
    Refresh,
    InsertOnce { aliases: Vec<UserNotificationAlias> },
}

/// One user notice a lower domain produces; `id` is its source identity,
/// `metadata` the inbox payload and `persistence` its replay policy.
#[derive(Clone, Debug, PartialEq)]
pub struct UserNotification {
    pub id: uuid::Uuid,
    pub recipient: Address,
    pub kind: &'static str,
    pub metadata: serde_json::Value,
    pub occurred_at: NaiveDateTime,
    pub persistence: UserNotificationPersistence,
}

/// Social owns membership, privacy and notification storage.
#[async_trait::async_trait]
pub trait SocialDirectory: Send + Sync {
    async fn community_members(
        &self,
        community: crate::CommunityId,
    ) -> Result<Vec<Address>, sqlx::Error>;
    async fn private_messages_privacy(&self, address: &Address) -> Result<String, sqlx::Error>;
    async fn set_private_messages_privacy(
        &self,
        address: &Address,
        privacy: &str,
    ) -> Result<(), sqlx::Error>;
    /// Records the ended stream for community ranking, idempotent per
    /// `event_key`; it is not a member notification.
    async fn record_community_voice_ended(
        &self,
        community: crate::CommunityId,
        event_key: &str,
        event: &serde_json::Value,
        occurred_at: NaiveDateTime,
    ) -> Result<(), sqlx::Error>;
    async fn notify_streaming_notification(
        &self,
        notification: &StreamingNotification,
    ) -> Result<(), sqlx::Error>;
    /// A community voice room closed (ended, expired or finished): social
    /// tells the open voice-chat streams it ENDED, as upstream's
    /// community-voice polling does. Nothing by default.
    async fn community_voice_room_closed(&self, _community: crate::CommunityId) {}
    /// Insert only the in-app notice in the moderation owner's transaction.
    /// Implementations must perform no network work or implicit email delivery.
    async fn notify_moderation_notification(
        &self,
        transaction: &mut sqlx::PgConnection,
        notification: &ModerationNotification,
    ) -> Result<(), sqlx::Error>;
    /// Insert user notices (inbox and email delivery rows) in the producer's
    /// transaction using the producer's replay policy. No network work.
    async fn notify_user_notifications(
        &self,
        transaction: &mut sqlx::PgConnection,
        notifications: &[UserNotification],
    ) -> Result<(), sqlx::Error>;
}

/// Why a login was not recorded.
#[derive(Debug)]
pub enum LoginRecordError {
    /// Worth retrying with the same login id (contention, a database error).
    Transient(String),
    /// Refused for good (quota, invalid wallet).
    Refused(String),
}

/// Social records an authenticated login of `wallet`: comms calls it once a
/// wallet signs a fresh server challenge. `login_id` is unique per
/// handshake; recording the same id again is a no-op.
#[async_trait::async_trait]
pub trait LoginRecorder: Send + Sync {
    async fn record_login(
        &self,
        wallet: &str,
        login_id: uuid::Uuid,
    ) -> Result<(), LoginRecordError>;
}

/// Records nothing: the node's social writes are off.
pub struct NoLoginRecorder;

#[async_trait::async_trait]
impl LoginRecorder for NoLoginRecorder {
    async fn record_login(&self, _: &str, _: uuid::Uuid) -> Result<(), LoginRecordError> {
        Ok(())
    }
}

#[cfg(any(test, feature = "test-support"))]
#[allow(clippy::unwrap_used, reason = "test support")]
pub mod test_support {
    use super::*;
    use crate::access::AccessGrant;

    /// Records every login it is handed.
    #[derive(Default)]
    pub struct RecordedLogins(pub std::sync::Mutex<Vec<(String, uuid::Uuid)>>);

    #[async_trait::async_trait]
    impl LoginRecorder for RecordedLogins {
        async fn record_login(
            &self,
            wallet: &str,
            login_id: uuid::Uuid,
        ) -> Result<(), LoginRecordError> {
            self.0.lock().unwrap().push((wallet.to_string(), login_id));
            Ok(())
        }
    }

    /// In-memory social seam; records notifications for assertions.
    #[derive(Default)]
    pub struct StubDirectory {
        pub privacy: parking_lot::Mutex<std::collections::BTreeMap<Address, String>>,
        pub streaming_notifications: parking_lot::Mutex<Vec<StreamingNotification>>,
        pub fail_streaming_recipient: parking_lot::Mutex<Option<Address>>,
        pub streaming_attempts: parking_lot::Mutex<Vec<Address>>,
        pub streaming_delay_ms: std::sync::atomic::AtomicU64,
        pub community_events: parking_lot::Mutex<Vec<serde_json::Value>>,
        pub fail_community_notifications: std::sync::atomic::AtomicUsize,
        pub fail_moderation_notifications: std::sync::atomic::AtomicBool,
        pub user_notifications: parking_lot::Mutex<Vec<UserNotification>>,
        pub user_notification_keys:
            parking_lot::Mutex<std::collections::BTreeMap<(Address, uuid::Uuid), uuid::Uuid>>,
    }

    #[async_trait::async_trait]
    impl SocialDirectory for StubDirectory {
        async fn notify_moderation_notification(
            &self,
            _: &mut sqlx::PgConnection,
            _: &ModerationNotification,
        ) -> Result<(), sqlx::Error> {
            if self
                .fail_moderation_notifications
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                Err(sqlx::Error::Protocol(
                    "injected moderation notification persistence failure".into(),
                ))
            } else {
                Ok(())
            }
        }
        async fn community_members(
            &self,
            _: crate::CommunityId,
        ) -> Result<Vec<Address>, sqlx::Error> {
            Ok(Vec::new())
        }
        async fn private_messages_privacy(&self, address: &Address) -> Result<String, sqlx::Error> {
            Ok(self
                .privacy
                .lock()
                .get(address)
                .cloned()
                .unwrap_or_else(|| "all".to_string()))
        }
        async fn set_private_messages_privacy(
            &self,
            address: &Address,
            privacy: &str,
        ) -> Result<(), sqlx::Error> {
            self.privacy
                .lock()
                .insert(address.clone(), privacy.to_string());
            Ok(())
        }
        async fn record_community_voice_ended(
            &self,
            _: crate::CommunityId,
            _: &str,
            event: &serde_json::Value,
            _: NaiveDateTime,
        ) -> Result<(), sqlx::Error> {
            use std::sync::atomic::Ordering;
            if self
                .fail_community_notifications
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                    remaining.checked_sub(1)
                })
                .is_ok()
            {
                return Err(sqlx::Error::Protocol(
                    "injected notification persistence failure".into(),
                ));
            }
            let mut events = self.community_events.lock();
            if !events.iter().any(|saved| saved["key"] == event["key"]) {
                events.push(event.clone());
            }
            Ok(())
        }
        async fn notify_streaming_notification(
            &self,
            notification: &StreamingNotification,
        ) -> Result<(), sqlx::Error> {
            self.streaming_attempts
                .lock()
                .push(notification.recipient.clone());
            let delay = self
                .streaming_delay_ms
                .load(std::sync::atomic::Ordering::SeqCst);
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            let mut failure = self.fail_streaming_recipient.lock();
            if failure.as_ref() == Some(&notification.recipient) {
                failure.take();
                return Err(sqlx::Error::Protocol(
                    "injected streaming recipient failure".into(),
                ));
            }
            drop(failure);
            let mut notifications = self.streaming_notifications.lock();
            if !notifications.iter().any(|n| {
                n.event_key == notification.event_key && n.recipient == notification.recipient
            }) {
                notifications.push(notification.clone());
            }
            Ok(())
        }
        async fn notify_user_notifications(
            &self,
            _: &mut sqlx::PgConnection,
            notifications: &[UserNotification],
        ) -> Result<(), sqlx::Error> {
            let mut saved = self.user_notifications.lock();
            let mut keys = self.user_notification_keys.lock();
            keys.retain(|(wallet, _), id| {
                saved.iter().any(|n| n.id == *id && n.recipient == *wallet)
            });
            for notification in notifications {
                match &notification.persistence {
                    UserNotificationPersistence::Refresh => {
                        if let Some(previous) = saved.iter_mut().find(|n| n.id == notification.id) {
                            if previous.recipient == notification.recipient
                                && previous.kind == notification.kind
                            {
                                previous.metadata = notification.metadata.clone();
                                previous.occurred_at = notification.occurred_at;
                            }
                        } else {
                            saved.push(notification.clone());
                        }
                    }
                    UserNotificationPersistence::InsertOnce { aliases } => {
                        for alias in aliases {
                            let key = (notification.recipient.clone(), alias.daily_id);
                            let has_daily = saved.iter().any(|n| {
                                n.id == alias.daily_id && n.recipient == notification.recipient
                            });
                            if !keys.contains_key(&key)
                                && !has_daily
                                && let Some(previous) = saved.iter().find(|n| {
                                    n.id == alias.legacy_id
                                        && n.recipient == notification.recipient
                                        && n.kind == alias.kind
                                })
                                && !keys.values().any(|id| *id == previous.id)
                            {
                                keys.insert(key, previous.id);
                            }
                        }
                        let key = (notification.recipient.clone(), notification.id);
                        if !keys.contains_key(&key)
                            && !saved.iter().any(|n| n.id == notification.id)
                        {
                            saved.push(notification.clone());
                            keys.insert(key, notification.id);
                        }
                    }
                }
            }
            Ok(())
        }
    }

    /// An [`AccessPolicy`] that gives every question the answer its field
    /// holds. The default is an unknown world, access allowed, not blocked, not
    /// an admin, no LAND document, no protected wallet and no grantee.
    pub struct StubPolicy {
        pub access_type: Result<Option<AccessType>, AuthorityNotEstablished>,
        pub world_owner: Result<Option<Address>, AuthorityNotEstablished>,
        pub access: Result<Access, AuthorityNotEstablished>,
        pub blocked: Result<bool, AuthorityNotEstablished>,
        pub admin: PermissionDecision,
        pub land: Result<Option<Arc<Option<LandOperators>>>, AuthorityNotEstablished>,
        pub protected: Result<BTreeSet<Address>, AuthorityNotEstablished>,
        pub grantees: Result<BTreeSet<Address>, AuthorityNotEstablished>,
        /// `None`: the world exists with the `access_type` setting (unrestricted when unknown).
        pub admission: Option<WorldAdmission>,
    }

    impl Default for StubPolicy {
        fn default() -> Self {
            Self {
                access_type: Ok(None),
                world_owner: Ok(None),
                access: Ok(Access::Allowed(AccessGrant::Unrestricted)),
                blocked: Ok(false),
                admin: PermissionDecision::refused("stub: not an admin"),
                land: Ok(None),
                protected: Ok(BTreeSet::new()),
                grantees: Ok(BTreeSet::new()),
                admission: None,
            }
        }
    }

    #[async_trait::async_trait]
    impl AccessPolicy for StubPolicy {
        async fn access_type(
            &self,
            _world: &WorldName,
        ) -> Result<Option<AccessType>, AuthorityNotEstablished> {
            self.access_type.as_ref().copied().map_err(copy)
        }

        async fn world_admission(
            &self,
            _world: &WorldName,
            _now: NaiveDateTime,
        ) -> Result<WorldAdmission, AuthorityNotEstablished> {
            if let Some(admission) = self.admission {
                return Ok(admission);
            }
            let access_type = self.access_type.as_ref().copied().map_err(copy)?;
            Ok(WorldAdmission::Open(
                access_type.unwrap_or(AccessType::Unrestricted),
            ))
        }

        async fn world_owner(
            &self,
            _world: &WorldName,
        ) -> Result<Option<Address>, AuthorityNotEstablished> {
            self.world_owner.as_ref().cloned().map_err(copy)
        }

        async fn land_document(
            &self,
            _parcel: Parcel,
        ) -> Result<Option<Arc<Option<LandOperators>>>, AuthorityNotEstablished> {
            self.land.as_ref().cloned().map_err(copy)
        }

        async fn can_access(
            &self,
            _world: &WorldName,
            _actor: &Address,
            _secret: Option<&str>,
            _scene: Option<&SceneId>,
            _device_id: Option<&str>,
            _now: NaiveDateTime,
        ) -> Result<Access, AuthorityNotEstablished> {
            self.access.as_ref().cloned().map_err(copy)
        }

        async fn is_blocked(&self, _actor: &Address) -> Result<bool, AuthorityNotEstablished> {
            self.blocked.as_ref().copied().map_err(copy)
        }

        async fn is_admin(&self, _scene: &SceneRef<'_>, _actor: &Address) -> PermissionDecision {
            match &self.admin {
                PermissionDecision::Allowed => PermissionDecision::Allowed,
                PermissionDecision::Refused(error) => PermissionDecision::Refused(copy(error)),
            }
        }

        async fn protected_addresses(
            &self,
            _world: &WorldName,
            _parcels: &ParcelSet,
        ) -> Result<BTreeSet<Address>, AuthorityNotEstablished> {
            self.protected.as_ref().cloned().map_err(copy)
        }

        async fn world_grantees(
            &self,
            _world: &WorldName,
            _parcels: &ParcelSet,
        ) -> Result<BTreeSet<Address>, AuthorityNotEstablished> {
            self.grantees.as_ref().cloned().map_err(copy)
        }
    }

    pub async fn classify_fixture(
        scenes: &dyn SceneIdentity,
        room: &str,
    ) -> Result<crate::rooms::RoomClassification, ResolveError> {
        use crate::rooms::{ParsedRoom, RoomClassification as C, RoomRefusal as R, refused_room};
        let request = match crate::rooms::parse_room(room) {
            Some(ParsedRoom::Local(resolved)) => return Ok(C::Canonical(resolved)),
            Some(ParsedRoom::WorldScene(room)) => RoomRequest::NamedWorldScene { room },
            Some(ParsedRoom::WorldLobby(_)) => {
                let world = WorldName::parse(room.strip_prefix("world-").unwrap()).unwrap();
                return match scenes
                    .resolve(RoomRequest::WorldLobby { world: &world })
                    .await
                {
                    Ok(resolved) if resolved.room == room => Ok(C::Canonical(resolved)),
                    Ok(_)
                    | Err(ResolveError::WorldHasNoScene(_) | ResolveError::UnresolvedRoom(_)) => {
                        Ok(refused_room(room, R::Unresolved))
                    }
                    Err(error) => Err(error),
                };
            }
            None => {
                return Ok(
                    if room.starts_with("world-")
                        || room.starts_with(crate::rooms::SCENE_ROOM_PREFIX)
                        || room.starts_with("scene-")
                        || room.starts_with("scene:")
                    {
                        refused_room(room, R::Malformed)
                    } else {
                        C::Unrelated
                    },
                );
            }
        };
        match scenes.resolve(request).await {
            Ok(resolved) if resolved.room == room => Ok(C::Canonical(resolved)),
            Ok(_) | Err(ResolveError::UnresolvedRoom(_)) => Ok(refused_room(room, R::Unresolved)),
            Err(error) => Err(error),
        }
    }

    /// A [`SceneIdentity`] that knows one room (`room`) and answers every
    /// question with it, except two it honours: when that room has a
    /// deployment, a parcel of another realm or outside it stands no scene
    /// (`NoSceneAtParcel`); a world lobby is that world's room with no scene. The default is
    /// an unknown world: no room resolves (`WorldHasNoScene`) and no scene is
    /// deployed.
    pub struct StubScenes {
        pub room: Result<ResolvedRoom, ResolveError>,
        pub scene: Result<Option<ActiveDeployment>, ResolveError>,
    }

    impl Default for StubScenes {
        fn default() -> Self {
            Self {
                room: Err(ResolveError::WorldHasNoScene("stub".to_string())),
                scene: Ok(None),
            }
        }
    }

    #[async_trait::async_trait]
    impl SceneIdentity for StubScenes {
        async fn classify_room(
            &self,
            room: &str,
        ) -> Result<crate::rooms::RoomClassification, ResolveError> {
            classify_fixture(self, room).await
        }

        async fn resolve(&self, request: RoomRequest<'_>) -> Result<ResolvedRoom, ResolveError> {
            let room = self.room.as_ref().cloned().map_err(copy_resolve)?;
            match request {
                RoomRequest::Parcel { realm, parcel } => {
                    // A room without a deployment answers any parcel, as before.
                    let stands = room.deployment.as_ref().is_none_or(|deployment| {
                        *realm == room.realm && deployment.parcels.contains(&parcel)
                    });
                    if !stands {
                        return Err(ResolveError::NoSceneAtParcel {
                            realm: realm.to_string(),
                            parcel: parcel.canonical(),
                        });
                    }
                }
                RoomRequest::WorldLobby { world } => {
                    return Ok(ResolvedRoom {
                        realm: crate::world_identity::RealmId::World(world.clone()),
                        scene_id: None,
                        deployment: None,
                        room: crate::rooms::worlds_service_world_room(world),
                    });
                }
                _ => {}
            }
            Ok(room)
        }

        async fn world_scene(
            &self,
            _world: &WorldName,
            _scene: &SceneId,
        ) -> Result<Option<ActiveDeployment>, ResolveError> {
            self.scene.as_ref().cloned().map_err(copy_resolve)
        }

        async fn world_active_scene(
            &self,
            _world: &WorldName,
        ) -> Result<Option<ActiveDeployment>, ResolveError> {
            self.scene.as_ref().cloned().map_err(copy_resolve)
        }
        async fn world_scene_count(
            &self,
            world: &crate::world_identity::WorldName,
        ) -> Result<usize, crate::rooms::ResolveError> {
            Ok(usize::from(self.world_active_scene(world).await?.is_some()))
        }
    }

    /// `ResolveError` is not `Clone` (it carries a `sqlx::Error`); each call
    /// hands out a copy, a database error as a protocol error of its text.
    fn copy_resolve(error: &ResolveError) -> ResolveError {
        use ResolveError::*;
        match error {
            AvatarCatalogueUnavailable => AvatarCatalogueUnavailable,
            UnresolvedRoom(room) => UnresolvedRoom(room.clone()),
            SceneNotInWorld { world, scene } => SceneNotInWorld {
                world: world.clone(),
                scene: scene.clone(),
            },
            WorldHasNoScene(world) => WorldHasNoScene(world.clone()),
            NoSceneAtParcel { realm, parcel } => NoSceneAtParcel {
                realm: realm.clone(),
                parcel: parcel.clone(),
            },
            NoParcels { scene } => NoParcels {
                scene: scene.clone(),
            },
            Db(error) => Db(sqlx::Error::Protocol(error.to_string())),
        }
    }

    /// `AuthorityNotEstablished` is not `Clone`; each call hands out a copy.
    pub(crate) fn copy(error: &AuthorityNotEstablished) -> AuthorityNotEstablished {
        use AuthorityNotEstablished::*;
        match error {
            AuthenticationMissingOrInvalid { detail } => AuthenticationMissingOrInvalid { detail },
            PresentedSharedSecretDidNotMatch => PresentedSharedSecretDidNotMatch,
            RefusedLacksAuthority { detail } => RefusedLacksAuthority {
                detail: detail.clone(),
            },
            UndeterminedStoreUnavailable {
                store,
                reason_for_operators,
            } => UndeterminedStoreUnavailable {
                store,
                reason_for_operators: reason_for_operators.clone(),
            },
            CredentialNotConfigured {
                environment_variable,
            } => CredentialNotConfigured {
                environment_variable,
            },
        }
    }
}

/// The root's deployment lease and durable generation binding, without any room state.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PulseGenerationBinding {
    pub audience: String,
    pub epoch: u64,
    pub source_incarnation: String,
}
impl PulseGenerationBinding {
    pub fn valid(&self) -> bool {
        !self.audience.is_empty()
            && self.audience.len() <= 256
            && self.epoch > 0
            && self.epoch <= i64::MAX as u64
            && uuid::Uuid::parse_str(&self.source_incarnation)
                .is_ok_and(|source| source.to_string() == self.source_incarnation)
    }
}

/// Supplied by root/jobs. Pulse never allocates a generation or persists assignments.
pub trait PulseGeneration: Send + Sync {
    fn binding(&self) -> &PulseGenerationBinding;
    fn lost(&self) -> &tokio_util::sync::CancellationToken;
}
