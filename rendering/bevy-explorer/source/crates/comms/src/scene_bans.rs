use alloy_core::primitives::Address;
use bevy::prelude::*;
use common::structs::{server_mode, CurrentRealm, PreviewMode};
use wallet::Wallet;

use crate::{
    room_connection::{
        AdmissionError, BanRecheck, CredentialRequest, CredentialTask, FailureKind, NeedsAdapter,
        RoomRecovery, RoomSuspended, BAN_RECHECK_SECS,
    },
    SceneAdmission, SceneRoomModeration, SceneRoomTarget,
};

/// Local-player scene lifetime policy, shared by loading, room targeting and teleport arrival.
#[derive(bevy::ecs::system::SystemParam)]
pub struct SceneBanGate<'w> {
    admission: Res<'w, SceneAdmission>,
    realm: Res<'w, CurrentRealm>,
    wallet: Res<'w, Wallet>,
    preview: Res<'w, PreviewMode>,
}

impl SceneBanGate<'_> {
    pub fn is_banned(&self, scene_id: &str) -> bool {
        !server_mode()
            && !self.preview.is_preview
            && !self.realm.is_local()
            && self.wallet.address().is_some_and(|address| {
                self.admission
                    .is_scene_banned(&self.realm.about_url, address, scene_id)
            })
    }

    /// Whether a scene or world refusal is retained at all: false means [`Self::is_banned`]
    /// answers false for every scene, so a caller with many lookups can skip them.
    pub fn any_retained(&self) -> bool {
        self.admission.retained_refusals().next().is_some()
    }
}

/// A retry may predate the latest metadata ban for this wallet.
#[derive(Component)]
pub(crate) struct MetadataSceneBan(pub(crate) Address);

pub(crate) fn apply_scene_bans(
    mut commands: Commands,
    rooms: Query<
        (
            Entity,
            &SceneRoomTarget,
            &SceneRoomModeration,
            Option<&MetadataSceneBan>,
        ),
        (Changed<SceneRoomModeration>, Without<RoomSuspended>),
    >,
    mut recovery: Query<&mut RoomRecovery, With<CredentialRequest>>,
    mut admission: ResMut<SceneAdmission>,
    (realm, wallet, preview, time): (Res<CurrentRealm>, Res<Wallet>, Res<PreviewMode>, Res<Time>),
) {
    if server_mode() || preview.is_preview || realm.is_local() {
        return;
    }
    let Some(address) = wallet.address() else {
        return;
    };
    for (entity, target, metadata, observed_ban) in &rooms {
        if target.scene.realm_about_url != realm.about_url {
            continue;
        }
        if metadata.is_banned(address) {
            // An unchanged room ban must not hide a later platform-scoped admission refusal.
            if !admission.is_scene_banned(&realm.about_url, address, &target.scene.scene_id) {
                admission.observe(
                    SceneAdmission::from_room_ban(&target.scene.scene_id)
                        .for_session(&realm.about_url, address),
                );
            }
            if observed_ban.map(|ban| ban.0) != Some(address) {
                commands
                    .entity(entity)
                    .try_insert(MetadataSceneBan(address));
                if let Ok(mut recovery) = recovery.get_mut(entity) {
                    let mut error = AdmissionError::new(FailureKind::Denied);
                    error.retry_after = Some(BAN_RECHECK_SECS);
                    let due = recovery.retry.due;
                    recovery.fail(time.elapsed_secs_f64(), error);
                    recovery.retry.due = recovery.retry.due.max(due);
                    commands
                        .entity(entity)
                        .try_remove::<CredentialTask>()
                        .try_insert((NeedsAdapter, BanRecheck));
                }
            }
        } else if observed_ban.is_some() {
            commands.entity(entity).try_remove::<MetadataSceneBan>();
        }
        // Only a fresh successful admission clears a ban. Missing metadata is not an unban.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_metadata_ban_is_session_bound_and_needs_fresh_admission_to_clear() {
        for mode in ["current", "stale_realm", "preview"] {
            let mut app = App::new();
            let mut wallet = Wallet::default();
            wallet.finalize_as_guest_with_seed([7; 32]);
            let address = wallet.address().unwrap();
            app.insert_resource(wallet)
                .init_resource::<SceneAdmission>()
                .init_resource::<Time>()
                .init_resource::<CurrentRealm>()
                .init_resource::<PreviewMode>()
                .add_systems(Update, apply_scene_bans);
            app.world_mut().resource_mut::<PreviewMode>().is_preview = mode == "preview";
            let mut metadata = SceneRoomModeration::default();
            metadata.banned_addresses.insert(address);
            let room = app
                .world_mut()
                .spawn((
                    SceneRoomTarget {
                        scene: crate::SetCurrentScene {
                            realm_name: "realm".into(),
                            realm_about_url: if mode == "stale_realm" { "old" } else { "" }.into(),
                            scene_id: "scene".into(),
                        },
                        is_world: false,
                    },
                    metadata,
                    CredentialRequest {
                        method: "POST",
                        url: "https://rooms.example/adapter".into(),
                        metadata: "{}".into(),
                    },
                ))
                .id();
            app.update();
            let expected = (mode == "current").then_some("scene");
            assert_eq!(
                app.world()
                    .resource::<SceneAdmission>()
                    .banned_scene("", address),
                expected
            );
            assert_eq!(
                app.world().get::<BanRecheck>(room).is_some(),
                mode == "current"
            );
            if mode == "current" {
                app.world_mut().resource_mut::<SceneAdmission>().observe(
                    SceneAdmission::from_refusal(
                        403,
                        Some("Access denied, platform-banned user"),
                        false,
                        "scene",
                    )
                    .for_session("", address),
                );
                app.world_mut()
                    .get_mut::<SceneRoomModeration>(room)
                    .unwrap()
                    .scene_admins
                    .insert(Address::repeat_byte(2));
                app.update();
                assert!(matches!(
                    app.world().resource::<SceneAdmission>().view(),
                    crate::AdmissionView::Refused {
                        scope: crate::BanScope::Platform,
                        ..
                    }
                ));
                assert!(app
                    .world()
                    .resource::<SceneAdmission>()
                    .is_scene_banned("", address, "scene"));
            }
            app.world_mut()
                .get_mut::<SceneRoomModeration>(room)
                .unwrap()
                .banned_addresses
                .clear();
            app.update();
            assert_eq!(
                app.world()
                    .resource::<SceneAdmission>()
                    .banned_scene("", address),
                expected
            );
        }
    }
}
