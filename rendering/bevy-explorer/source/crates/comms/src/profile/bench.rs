//! Times `request_missing_profiles` over foreign players whose profile is held and does not
//! change. Run in release:
//! `cargo test --release -p comms --features livekit --lib -- --ignored --nocapture --test-threads=1 profile::bench::`

use bevy::{asset::io::memory::MemoryAssetReader, platform::time::Instant};
use common::structs::{CurrentRealm, NoRenderApp, PreviewMode};
use ipfs::IpfsResource;

use super::*;
use crate::{
    chat_reaction::ChatReactionEvent,
    global_crdt::{CrdtContexts, GlobalCrdtPlugin, PlayerMessage, PlayerUpdate},
    scene_messages::SceneMessageTraffic,
    SceneRoomConnection, ServerSceneRooms,
};

pub(super) fn address(index: usize) -> Address {
    Address::left_padding_from(&(index as u32 + 1).to_be_bytes())
}

/// The profile the catalyst holds for `address`, at version 1.
pub(super) fn profile(address: Address) -> UserProfile {
    UserProfile {
        version: 1,
        content: SerializedProfile {
            eth_address: format!("{address:#x}"),
            name: format!("player-{address:#x}"),
            has_connected_web3: Some(true),
            ..Default::default()
        },
        base_url: "https://peer.example/content/contents/".to_owned(),
    }
}

/// An app with the profile cache, the resources its readers take, and `players` foreign players
/// that a transport announced. It is updated once, to make the players.
pub(super) fn app(players: usize) -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .insert_resource(NoRenderApp)
        .init_resource::<CurrentRealm>()
        .init_resource::<PreviewMode>()
        .init_resource::<SceneRoomConnection>()
        .init_resource::<ServerSceneRooms>()
        .init_resource::<SceneMessageTraffic>()
        .init_resource::<Wallet>()
        .init_resource::<ProfileCache>()
        .insert_resource(IpfsResource {
            inner: Arc::new(IpfsIo::new(
                false,
                Box::new(MemoryAssetReader {
                    root: Default::default(),
                }),
                None,
                Default::default(),
                1,
                tokio::sync::mpsc::unbounded_channel().0,
            )),
        })
        .add_event::<RpcCallEvent>()
        .add_event::<ChatReactionEvent>()
        .add_event::<SystemApi>()
        .add_event::<RuntimeAnalytics>()
        .add_plugins(GlobalCrdtPlugin);

    let context = app.world().resource::<CrdtContexts>().shared();
    let sender = app
        .world()
        .get::<GlobalCrdtState>(context)
        .unwrap()
        .get_sender();
    let (transport_sender, _) = tokio::sync::mpsc::channel(1);
    let transport = app
        .world_mut()
        .spawn(Transport {
            transport_type: TransportType::WebsocketRoom,
            sender: transport_sender,
            control: None,
            context,
        })
        .id();
    for player in 0..players {
        let update = PlayerUpdate {
            transport_id: transport,
            message: PlayerMessage::Joined,
            address: address(player),
        };
        sender.try_send(update.into()).unwrap();
    }
    app.update();
    app
}

/// Prints the mean time of one run of `system`, after a warm-up of a tenth of `runs`.
fn report<M>(case: &str, world: &mut World, system: impl IntoSystem<(), (), M>, runs: u32) {
    let mut system = IntoSystem::into_system(system);
    system.initialize(world);
    for _ in 0..runs / 10 {
        system.run((), world);
    }
    let start = Instant::now();
    for _ in 0..runs {
        system.run((), world);
    }
    let nanos = start.elapsed().as_secs_f64() * 1e9 / f64::from(runs);
    println!("bench comms | {case} | {nanos:.1} ns per run");
}

fn foreign_players(case: &str, players: usize, runs: u32) {
    let mut app = app(players);
    let world = app.world_mut();
    for player in 0..players {
        world
            .resource_mut::<ProfileCache>()
            .update(profile(address(player)));
    }
    report(case, world, request_missing_profiles, runs);
    let synced = world
        .query::<(&ForeignPlayer, &UserProfile)>()
        .iter(world)
        .filter(|(player, held)| **held == profile(player.address))
        .count();
    assert_eq!(synced, players);
}

#[test]
#[ignore = "benchmark"]
fn request_missing_profiles_frames() {
    foreign_players(
        "request_missing_profiles, 200 foreign players with a held profile, steady",
        200,
        50_000,
    );
    foreign_players(
        "request_missing_profiles, 1 foreign player with a held profile, steady",
        1,
        2_000_000,
    );
}
