//! The players standing in a scene that refuses the local player.
//!
//! A scene or world ban unloads the scene for the banned player (`process_scene_lifecycle`), and
//! the people in it go with the place: they reach this client through the island, not through the
//! scene room that refused it, so nothing else would hide them. This marks them; their avatar is
//! hidden while the mark stands (`update_world::avatar_modifier_area`), their voice and Nearby
//! chat are not.

use bevy::prelude::*;
use common::structs::{PlayerAddress, PrimaryUser};
use comms::InRefusedScene;

use crate::{
    initialize_scene::{NoParcelScene, ScenePointers},
    vec3_to_parcel,
};

/// Keeps [`InRefusedScene`] on exactly the remote players whose parcel belongs to a scene that
/// refuses the local player as banned. It follows the player and the ban: walking out of the
/// scene, or a fresh admission, takes the mark off.
pub(crate) fn mark_players_in_refused_scenes(
    mut commands: Commands,
    bans: comms::SceneBanGate,
    pointers: Res<ScenePointers>,
    players: Query<
        (Entity, &GlobalTransform, Has<InRefusedScene>),
        (With<PlayerAddress>, Without<PrimaryUser>),
    >,
) {
    // no refusal, the usual case: nothing to look up, only marks to take off
    let any = bans.any_retained();
    for (entity, transform, marked) in &players {
        let refused = any
            && pointers.admitted_hash(vec3_to_parcel(transform.translation()), &bans)
                == Err(NoParcelScene::Refused);
        match (refused, marked) {
            (true, false) => {
                commands.entity(entity).try_insert(InRefusedScene);
            }
            (false, true) => {
                commands.entity(entity).try_remove::<InRefusedScene>();
            }
            _ => (),
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;
    use common::structs::{CurrentRealm, PreviewMode};

    use super::*;
    use crate::initialize_scene::{PointerResult, PARCEL_SIZE};

    /// The guest wallet made from `seed`, and its address carried in the component, so that
    /// this crate need not name the address type.
    fn guest(seed: u8) -> (wallet::Wallet, PlayerAddress) {
        let mut wallet = wallet::Wallet::default();
        wallet.finalize_as_guest_with_seed([seed; 32]);
        let address = PlayerAddress(wallet.address().unwrap());
        (wallet, address)
    }

    /// A remote player standing in `parcel`.
    fn remote_player(world: &mut World, seed: u8, parcel: IVec2) -> Entity {
        world.spawn((guest(seed).1, standing_in(parcel))).id()
    }

    fn standing_in(parcel: IVec2) -> GlobalTransform {
        GlobalTransform::from_xyz(
            parcel.x as f32 * PARCEL_SIZE + 8.0,
            0.0,
            -(parcel.y as f32 * PARCEL_SIZE + 8.0),
        )
    }

    fn marked(world: &World, player: Entity) -> bool {
        world.get::<InRefusedScene>(player).is_some()
    }

    /// The banned scene on parcel 0,0, another scene on 1,0, and the local player's address.
    fn world() -> (World, PlayerAddress) {
        let mut world = World::new();
        world.init_resource::<PreviewMode>();
        world.init_resource::<CurrentRealm>();
        world.init_resource::<comms::SceneAdmission>();
        let (wallet, local) = guest(1);
        world.insert_resource(wallet);
        let mut pointers = ScenePointers::default();
        pointers.set_realm(IVec2::splat(-10), IVec2::splat(10));
        for (x, hash) in [(0, "banned"), (1, "other")] {
            pointers.insert(
                IVec2::new(x, 0),
                PointerResult::Exists {
                    hash: hash.to_owned(),
                    urn: None,
                },
            );
        }
        world.insert_resource(pointers);
        (world, local)
    }

    fn refuse(world: &mut World, local: PlayerAddress) {
        world.insert_resource(
            comms::SceneAdmission::from_refusal(
                403,
                Some("User is banned from this scene"),
                false,
                "banned",
            )
            .for_session("", local.0),
        );
    }

    #[test]
    fn players_in_a_refused_scene_are_marked_and_those_outside_are_not() {
        let (mut world, local) = world();
        let inside = remote_player(&mut world, 2, IVec2::ZERO);
        let next_door = remote_player(&mut world, 3, IVec2::new(1, 0));
        let on_empty_land = remote_player(&mut world, 4, IVec2::new(5, 5));
        let local_player = world
            .spawn((local, PrimaryUser::default(), standing_in(IVec2::ZERO)))
            .id();

        // no ban: no one is marked
        world
            .run_system_once(mark_players_in_refused_scenes)
            .unwrap();
        assert!(!marked(&world, inside));

        refuse(&mut world, local);
        world
            .run_system_once(mark_players_in_refused_scenes)
            .unwrap();
        assert!(marked(&world, inside));
        assert!(!marked(&world, next_door));
        assert!(!marked(&world, on_empty_land));
        assert!(
            !marked(&world, local_player),
            "the local player is never marked"
        );
    }

    #[test]
    fn the_mark_follows_the_player_and_the_ban() {
        let (mut world, local) = world();
        let player = remote_player(&mut world, 2, IVec2::ZERO);
        refuse(&mut world, local);
        world
            .run_system_once(mark_players_in_refused_scenes)
            .unwrap();
        assert!(marked(&world, player));

        // walks out of the scene, and back in
        world
            .entity_mut(player)
            .insert(standing_in(IVec2::new(1, 0)));
        world
            .run_system_once(mark_players_in_refused_scenes)
            .unwrap();
        assert!(!marked(&world, player));
        world.entity_mut(player).insert(standing_in(IVec2::ZERO));
        world
            .run_system_once(mark_players_in_refused_scenes)
            .unwrap();
        assert!(marked(&world, player));

        // a fresh admission lifts the ban
        world.insert_resource(comms::SceneAdmission::allowed("banned").for_session("", local.0));
        world
            .run_system_once(mark_players_in_refused_scenes)
            .unwrap();
        assert!(!marked(&world, player));
    }
}
