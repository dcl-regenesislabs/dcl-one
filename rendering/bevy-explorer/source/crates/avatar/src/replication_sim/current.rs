//! The client's own receive path behind [`Receiver`]: the position and animation events
//! `global_crdt` makes of what arrives, the interpolation and animation hold of `foreign_dynamics`,
//! and the clip selection of `animate`, in a Bevy app of their own, one update a frame.

use std::time::Duration;

use alloy_core::primitives::Address;
use bevy::{prelude::*, time::TimeUpdateStrategy};
use common::structs::{EmoteLifecycleEvent, ForeignAvatar, PrimaryUser};
use comms::global_crdt::{
    position_event, scene_anim_event, PlayerPositionEvent, PlayerSceneAnimEvent, RemoteAnimState,
};
use scene_runner::initialize_scene::{LiveScenes, PortableScenes, ScenePointers};

use super::{source::LANDING_TAIL, Arrival, Clip, Receiver, RemotePose};
use crate::{
    animate::{animate, ActiveEmote},
    foreign_dynamics::{
        update_foreign_scene_anim, update_foreign_user_actual_position,
        update_foreign_user_target_position,
    },
};

/// What arrived since the last frame, for the transport stand-in to raise as events.
#[derive(Resource)]
struct Inbox {
    avatar: Entity,
    sender: Address,
    arrivals: Vec<Arrival>,
    anim_state: RemoteAnimState,
}

/// Raise the events `global_crdt::process_transport_updates` raises for what arrived, stamped
/// with this frame's time as it stamps them.
fn deliver(
    mut inbox: ResMut<Inbox>,
    time: Res<Time>,
    mut positions: EventWriter<PlayerPositionEvent>,
    mut anims: EventWriter<PlayerSceneAnimEvent>,
) {
    let now = time.elapsed_secs_f64();
    let Inbox {
        avatar,
        sender,
        arrivals,
        anim_state,
    } = &mut *inbox;
    for arrival in arrivals.drain(..) {
        match arrival {
            Arrival::Movement {
                movement,
                timestamp,
                teleport,
            } => {
                positions.write(position_event(&movement, *avatar, now, timestamp, teleport));
            }
            Arrival::SceneAnim(anim) => {
                if let Some(event) = scene_anim_event(anim_state, *avatar, *sender, anim, now) {
                    anims.write(event);
                }
            }
        }
    }
}

/// Stand-in for the clip player's end of a clip: the velocity fallback keeps the jump clip, no
/// longer looping, on a landed avatar until it ends.
fn end_landing(
    mut avatars: Query<&mut ActiveEmote>,
    time: Res<Time>,
    mut since: Local<Option<f64>>,
) {
    let now = time.elapsed_secs_f64();
    for mut emote in &mut avatars {
        let landing = !emote.repeat && Clip::of_urn(&emote.urn) == Some(Clip::Air);
        if !landing {
            *since = None;
            continue;
        }
        let started = *since.get_or_insert(now);
        if now - started >= LANDING_TAIL {
            emote.finished = true;
        }
    }
}

pub struct CurrentReceiver {
    app: App,
    avatar: Entity,
    rendered_at: f64,
    placed: bool,
}

impl CurrentReceiver {
    /// The receive path for the player of wallet `sender`.
    pub fn new(sender: Address) -> Self {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO))
            .init_resource::<ScenePointers>()
            .init_resource::<LiveScenes>()
            .init_resource::<PortableScenes>()
            .add_event::<PlayerPositionEvent>()
            .add_event::<PlayerSceneAnimEvent>()
            .add_event::<EmoteLifecycleEvent>()
            .add_systems(
                Update,
                (
                    deliver,
                    update_foreign_user_target_position,
                    update_foreign_scene_anim,
                    update_foreign_user_actual_position,
                    animate,
                    end_landing,
                )
                    .chain(),
            );
        app.world_mut()
            .resource_mut::<Time<Virtual>>()
            .set_max_delta(Duration::from_secs(10));
        // the observer's own player, whose jump `animate` takes for every avatar's
        app.world_mut().spawn(PrimaryUser::default());
        let avatar = app
            .world_mut()
            .spawn((
                ForeignAvatar,
                Transform::default(),
                GlobalTransform::default(),
            ))
            .id();
        app.insert_resource(Inbox {
            avatar,
            sender,
            arrivals: Vec::new(),
            anim_state: RemoteAnimState::default(),
        });
        // the clock reads zero until its second update
        app.update();
        Self {
            app,
            avatar,
            rendered_at: 0.0,
            placed: false,
        }
    }
}

impl Receiver for CurrentReceiver {
    fn receive(&mut self, _at: f64, arrival: Arrival) {
        self.placed |= matches!(arrival, Arrival::Movement { .. });
        self.app
            .world_mut()
            .resource_mut::<Inbox>()
            .arrivals
            .push(arrival);
    }

    fn frame(&mut self, now: f64) -> Option<RemotePose> {
        let dt = Duration::from_secs_f64((now - self.rendered_at).max(0.0));
        self.rendered_at = now;
        self.app
            .insert_resource(TimeUpdateStrategy::ManualDuration(dt));
        self.app.update();
        if !self.placed {
            return None;
        }
        let world = self.app.world();
        let transform = world.get::<Transform>(self.avatar)?;
        let anim = world.get::<ActiveEmote>(self.avatar).map(|emote| {
            (
                Clip::of_urn(&emote.urn).unwrap_or(Clip::Other),
                emote.transition_seconds(),
            )
        });
        Some(RemotePose {
            pos: transform.translation,
            yaw: transform.rotation.to_euler(EulerRot::YXZ).0,
            anim,
        })
    }
}
