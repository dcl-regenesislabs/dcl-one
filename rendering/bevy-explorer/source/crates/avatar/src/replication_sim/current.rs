//! The client's own receive path behind [`Receiver`]: the position and animation events
//! `global_crdt` makes of what arrives, the snapshot-interpolation playback of `foreign_dynamics`
//! (ingest, scene animation, playhead, sample, write) and the clip selection of `animate`, in a
//! Bevy app of their own, one update a frame. Its real clock is the rig's virtual clock, and each
//! Pulse state's receipt is read at its arrival on that clock. The silence probes the playback
//! asks for go back to the rig, which sends them up to the Pulse server.

use std::time::Duration;

use alloy_core::primitives::Address;
use bevy::{platform::time::Instant, prelude::*, time::TimeUpdateStrategy};
use common::structs::{EmoteLifecycleEvent, ForeignAvatar, PlayerAddress, PrimaryUser};
use comms::{
    global_crdt::{
        position_event, scene_anim_event, PlayerPositionEvent, PlayerSceneAnimEvent,
        PulseCarriesSceneAnimation, RemoteAnimState,
    },
    pulse::plugin::SilenceProbe,
};
use scene_runner::initialize_scene::{LiveScenes, PortableScenes, ScenePointers};

use super::{
    source::{LANDING_TAIL, START},
    Arrival, Clip, Receiver, RemotePose,
};
use crate::{
    animate::{animate, ActiveEmote},
    foreign_dynamics::{add_flat_ground, add_playback_systems, RemoteTimeline},
};

/// What arrived since the last frame, for the transport stand-in to raise as events.
#[derive(Resource)]
struct Inbox {
    avatar: Entity,
    sender: Address,
    /// The instant the rig's clock reads zero at: the real clock's first update.
    clock: Instant,
    /// What arrived, each with its arrival on the rig's clock.
    arrivals: Vec<(f64, Arrival)>,
    anim_state: RemoteAnimState,
}

/// Raise the events `global_crdt::process_transport_updates` raises for what arrived, stamped
/// with this frame's time as it stamps them; a Pulse state's receipt is read at its arrival, as
/// the transport reads it.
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
        clock,
        arrivals,
        anim_state,
    } = &mut *inbox;
    for (at, arrival) in arrivals.drain(..) {
        match arrival {
            Arrival::Movement {
                movement,
                timestamp,
                teleport,
                mut receipt,
            } => {
                receipt.received_at = *clock + Duration::from_secs_f64(at);
                positions.write(position_event(
                    &movement,
                    *avatar,
                    timestamp,
                    teleport,
                    Some(receipt),
                ));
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
    clock: Instant,
    placed: bool,
}

impl CurrentReceiver {
    /// The receive path for the player of wallet `sender`.
    pub fn new(sender: Address) -> Self {
        let clock = Instant::now();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualInstant(clock))
            .init_resource::<ScenePointers>()
            .init_resource::<LiveScenes>()
            .init_resource::<PortableScenes>()
            .add_event::<PlayerPositionEvent>()
            .add_event::<PlayerSceneAnimEvent>()
            .add_event::<EmoteLifecycleEvent>()
            // the transport's events before the playback, the clip selection after it, as in
            // production (`process_transport_updates`, then `foreign_dynamics`, then `animate`
            // in `SceneSets::PostLoop`)
            .add_systems(PreUpdate, deliver)
            .add_systems(PostUpdate, (animate, end_landing).chain());
        add_playback_systems(&mut app);
        // the ground the source stands on, where the Explorer finds its scenes' colliders
        add_flat_ground(&mut app, START.y);
        app.world_mut()
            .resource_mut::<Time<Virtual>>()
            .set_max_delta(Duration::from_secs(10));
        // the observer's own player, whose jump `animate` takes for every avatar's
        app.world_mut().spawn(PrimaryUser::default());
        let avatar = app
            .world_mut()
            .spawn((
                ForeignAvatar,
                PlayerAddress(sender),
                Transform::default(),
                GlobalTransform::default(),
            ))
            .id();
        app.insert_resource(Inbox {
            avatar,
            sender,
            clock,
            arrivals: Vec::new(),
            anim_state: RemoteAnimState::default(),
        });
        // the first update sets the real clock's zero at `clock`
        app.update();
        Self {
            app,
            avatar,
            clock,
            placed: false,
        }
    }

    /// This receive path on a Pulse server that carries the scene-driven animation: it takes the
    /// clips its Pulse states bring.
    pub fn with_pulse_clips(mut self) -> Self {
        self.app.insert_resource(PulseCarriesSceneAnimation(true));
        self
    }
}

impl Receiver for CurrentReceiver {
    fn receive(&mut self, at: f64, arrival: Arrival) {
        self.placed |= matches!(arrival, Arrival::Movement { .. });
        self.app
            .world_mut()
            .resource_mut::<Inbox>()
            .arrivals
            .push((at, arrival));
    }

    fn frame(&mut self, now: f64) -> Option<RemotePose> {
        self.app.insert_resource(TimeUpdateStrategy::ManualInstant(
            self.clock + Duration::from_secs_f64(now),
        ));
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
            playback: world
                .get::<RemoteTimeline>(self.avatar)
                .map(RemoteTimeline::probe),
        })
    }

    fn probes(&mut self) -> Vec<SilenceProbe> {
        self.app
            .world_mut()
            .resource_mut::<Events<SilenceProbe>>()
            .drain()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use comms::pulse::PulseSampleKind;

    use super::*;
    use crate::{
        link_sim::Net,
        replication_sim::{
            rig::{run, Frames, SOURCE_WALLET},
            source::Scenario,
        },
    };

    /// A Pulse state as it came in: its kind, sequence, clock epoch and time of receipt, seconds.
    type Receipt = (PulseSampleKind, u32, u32, f64);

    /// What the playback took in, as the transport's events carry it, with each receipt read on the
    /// receiver's real clock.
    #[derive(Resource, Default)]
    struct Taken(Vec<Receipt>);

    fn take(
        mut positions: EventReader<PlayerPositionEvent>,
        real: Res<Time<Real>>,
        mut taken: ResMut<Taken>,
    ) {
        for ev in positions.read() {
            let receipt = ev.receipt.expect("a Pulse state carries its receipt");
            taken.0.push((
                receipt.kind,
                receipt.seq,
                receipt.clock_epoch,
                receipt.received_secs(&real),
            ));
        }
    }

    /// The receive path behind the seam, and what reached it: each state's receipt with its
    /// arrival on the rig's clock. The instant each receipt names is moved 10 s on, as if the
    /// network's clock had started elsewhere.
    struct Tapped {
        receiver: CurrentReceiver,
        arrived: Vec<Receipt>,
    }

    impl Receiver for Tapped {
        fn receive(&mut self, at: f64, mut arrival: Arrival) {
            if let Arrival::Movement { receipt, .. } = &mut arrival {
                self.arrived
                    .push((receipt.kind, receipt.seq, receipt.clock_epoch, at));
                receipt.received_at += Duration::from_secs(10);
            }
            self.receiver.receive(at, arrival);
        }

        fn frame(&mut self, now: f64) -> Option<RemotePose> {
            self.receiver.frame(now)
        }

        fn probes(&mut self) -> Vec<SilenceProbe> {
            self.receiver.probes()
        }
    }

    /// Each Pulse state reaches the playback as the decoder took it in (the join, the full states
    /// that answer resyncs, the deltas, each with its sequence and clock epoch), read at its
    /// arrival on the rig's clock by the receiver's own real clock, whatever instant the network's
    /// clock started at.
    #[test]
    fn each_state_reaches_the_playback_as_the_decoder_took_it_in() {
        let mut receiver = CurrentReceiver::new(SOURCE_WALLET);
        receiver
            .app
            .init_resource::<Taken>()
            .add_systems(PreUpdate, take.after(deliver));
        let mut tapped = Tapped {
            receiver,
            arrived: Vec::new(),
        };
        run(
            &Scenario::jog_start_stop(false),
            &Net::N3,
            Frames::at(60.0),
            1,
            &mut tapped,
        );
        let taken = &tapped.receiver.app.world().resource::<Taken>().0;
        assert_eq!(taken.len(), tapped.arrived.len());
        for (taken, arrived) in taken.iter().zip(&tapped.arrived) {
            assert_eq!(taken.0, arrived.0);
            assert_eq!((taken.1, taken.2), (arrived.1, arrived.2));
            assert!((taken.3 - arrived.3).abs() < 1e-6, "{taken:?} {arrived:?}");
        }
        let kinds: Vec<PulseSampleKind> = taken.iter().map(|taken| taken.0).collect();
        assert_eq!(kinds[0], PulseSampleKind::Join, "{kinds:?}");
        assert!(kinds.contains(&PulseSampleKind::Full), "{kinds:?}");
        assert!(kinds.contains(&PulseSampleKind::Delta), "{kinds:?}");
    }
}
