use common::sync::MutexExt;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use base64::{prelude::BASE64_URL_SAFE_NO_PAD, Engine};
use bevy::{
    prelude::*,
    tasks::{IoTaskPool, Task},
};
use bevy_console::{ConsoleCommand, PrintConsoleLine};
use common::{
    runtime_analytics::LoadingEvent,
    structs::{
        AvatarDynamicState, EngineMovementControl, Landing, OutOfWorld, PreviewCommand, PrimaryUser,
    },
    util::{JoinRelativeExt, TaskExt},
};
use console::{DoAddConsoleCommand, PendingConsoleResponses};
use futures_lite::AsyncReadExt;
use ipfs::{
    ipfs_path::{IpfsPath, IpfsType},
    EntityDefinition, IpfsAssetServer,
};
use multihash_codetable::MultihashDigest;

use crate::{
    initialize_scene::{LiveScenes, ScenePointers, SuperUserScene},
    renderer_context::RendererSceneContext,
    ContainingScene, Toaster,
};

pub struct SceneUtilPlugin;
mod rapid_reload;
pub mod settle;
#[cfg(test)]
mod tests;

impl Plugin for SceneUtilPlugin {
    fn build(&self, app: &mut App) {
        let (send, recv) = tokio::sync::mpsc::unbounded_channel();
        app.insert_resource(ConsoleRelay { send, recv });
        app.add_preview_console_command::<DebugDumpScene, _>(debug_dump_scene);
        app.add_console_command::<ReloadCommand, _>(reload_command);
        app.init_resource::<settle::SceneWaits>();
        app.add_event::<LoadingEvent>();
        app.add_plugins(rapid_reload::RapidReloadPlugin);
        app.add_preview_console_command::<ClearStoreCommand, _>(clear_store_command);
        app.add_systems(
            Update,
            (console_relay, handle_preview_command, settle::settle_scenes),
        );
    }
}

#[derive(Resource)]
pub struct ConsoleRelay {
    pub send: tokio::sync::mpsc::UnboundedSender<String>,
    recv: tokio::sync::mpsc::UnboundedReceiver<String>,
}

fn console_relay(mut write: EventWriter<PrintConsoleLine>, mut relay: ResMut<ConsoleRelay>) {
    while let Ok(line) = relay.recv.try_recv() {
        write.write(PrintConsoleLine { line });
    }
}

#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/debug_dump_scene")]
struct DebugDumpScene;

fn debug_dump_scene(
    mut input: ConsoleCommand<DebugDumpScene>,
    containing_scene: ContainingScene,
    player: Query<Entity, With<PrimaryUser>>,
    scene: Query<&RendererSceneContext>,
    ipfas: IpfsAssetServer,
    scene_definitions: Res<Assets<EntityDefinition>>,
    mut tasks: Local<Vec<Task<()>>>,
    console_relay: Res<ConsoleRelay>,
) {
    if let Some(Ok(_)) = input.take() {
        let scenes = player
            .single()
            .ok()
            .map(|p| containing_scene.get(p))
            .unwrap_or_default()
            .into_iter()
            .flat_map(|s| scene.get(s).ok())
            .collect::<Vec<_>>();

        if scenes.is_empty() {
            input.reply_failed("no scenes");
            return;
        };

        for scene in scenes {
            let h_scene = ipfas.load_hash::<EntityDefinition>(&scene.hash);
            let Some(def) = scene_definitions.get(&h_scene) else {
                input.reply_failed("can't resolve scene handle");
                return;
            };

            if ipfas.ipfs().cache_path().is_none() {
                warn!("no cache");
                return;
            }

            let dump_folder = ipfas
                .ipfs()
                .cache_path()
                .unwrap()
                .to_owned()
                .join("scene_dump")
                .join(&*scene.hash);
            std::fs::create_dir_all(&dump_folder).unwrap();

            // total / succeed / fail
            let count = Arc::new(Mutex::new((0, 0, 0)));

            for content_file in def.content.files() {
                count.lock_ignore_poison().0 += 1;
                let ipfs_path = IpfsPath::new(IpfsType::new_content_file(
                    scene.hash.to_string(),
                    content_file.to_owned(),
                ));

                let path = PathBuf::from(&ipfs_path);

                let ipfs = ipfas.ipfs().clone();
                let content_file = content_file.clone();
                let dump_folder = dump_folder.clone();
                let count = count.clone();
                let send = console_relay.send.clone();
                tasks.push(IoTaskPool::get().spawn(async move {
                    let report = |fail: Option<String>| {
                        let mut count = count.lock_ignore_poison();
                        if let Some(fail) = fail {
                            count.2 += 1;
                            let _ = send.send(fail);
                        } else {
                            count.1 += 1;
                        }
                        if count.0 == count.1 + count.2 {
                            if count.2 == 0 {
                                let _ = send.send(format!("[ok] {} files downloaded", count.0));
                            } else {
                                let _ = send.send(format!(
                                    "[failed] {}/{} files downloaded",
                                    count.1, count.0
                                ));
                            }
                        }
                    };

                    let Ok(mut reader) = ipfs.read(&path).await else {
                        report(Some(format!(
                            "{content_file} failed: couldn't load bytes\n"
                        )));
                        return;
                    };
                    let mut bytes = Vec::default();
                    if let Err(e) = reader.read_to_end(&mut bytes).await {
                        report(Some(format!("{content_file} failed: {e}")));
                        return;
                    }

                    // the key is the deployer's string and may still carry `..`
                    let Some(file) = dump_folder.join_relative(&content_file) else {
                        report(Some(format!(
                            "{content_file} failed: escapes the dump folder"
                        )));
                        return;
                    };
                    if let Some(parent) = file.parent() {
                        if let Err(e) = std::fs::create_dir_all(parent) {
                            report(Some(format!(
                                "{content_file} failed: couldn't create parent: {e}"
                            )));
                            return;
                        }
                    }
                    if let Err(e) = std::fs::write(file, bytes) {
                        report(Some(format!("{content_file} failed: {e}")));
                        return;
                    }

                    report(None);
                }));
            }

            input.reply(format!(
                "scene hash {}, downloading {} files",
                scene.hash,
                tasks.len()
            ));
        }
    }

    tasks.retain_mut(|t| t.complete().is_none());
}

/// Reload a scene by hash, the parcel scene under the player (--current), or every scene
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/reload")]
struct ReloadCommand {
    hash: Option<String>,
    /// Reload only the non-portable parcel scene under the player.
    #[arg(long, conflicts_with = "hash")]
    current: bool,
    /// Reply once the new scene runs, shows its content (past tick 5, nothing blocking it) and a
    /// frame with it was drawn: JSON with `settled`, `sceneState`, `ticksWaited`,
    /// `renderedFrames`, `settleMs` (needs a scene).
    #[arg(long)]
    wait: bool,
    /// How long --wait waits, in seconds (60 by default).
    #[arg(long, requires = "wait")]
    timeout_seconds: Option<f32>,
}

fn reload_command(
    mut commands: Commands,
    mut input: ConsoleCommand<ReloadCommand>,
    mut live_scenes: ResMut<LiveScenes>,
    targets: ParcelReloadTarget,
    mut waits: ResMut<settle::SceneWaits>,
    mut pending: ResMut<PendingConsoleResponses>,
) {
    if let Some(Ok(ReloadCommand {
        mut hash,
        current,
        wait,
        timeout_seconds,
    })) = input.take()
    {
        let timeout =
            match settle::wait_timeout(wait, timeout_seconds, settle::DEFAULT_TIMEOUT_SECONDS) {
                Ok(timeout) => timeout,
                Err(e) => return input.reply_failed(e),
            };
        if current {
            let Some(current) = targets.running_hash(&live_scenes) else {
                input.reply_failed("No running parcel scene under the player");
                return;
            };
            hash = Some(current.to_owned());
        }
        match hash {
            Some(hash) => {
                let Some(replaced) = reload_hash(&mut live_scenes, &targets, &mut commands, &hash)
                else {
                    input.reply_failed(format!("{hash} not found"));
                    return;
                };
                if let Some(timeout) = timeout {
                    let rx = waits.reload(hash, replaced, timeout);
                    pending.push_oneshot(rx, |r| r, input.take_responder());
                } else {
                    input.reply_ok(format!("{hash} reloaded"));
                }
            }
            None if timeout.is_some() => {
                input.reply_failed("--wait waits for one scene: give its hash or --current")
            }
            None => {
                reload_all(&mut live_scenes, &targets, &mut commands);
                input.reply_ok("all scenes reloaded");
            }
        }
    }
}

/// The parcel scene under the player, for the commands that restart it. Not a
/// [`ContainingScene`]: their systems write [`LiveScenes`], which it reads.
#[derive(bevy::ecs::system::SystemParam)]
struct ParcelReloadTarget<'w, 's> {
    pointers: Res<'w, ScenePointers>,
    player: Query<'w, 's, (Entity, &'static GlobalTransform), With<PrimaryUser>>,
    scenes: Query<'w, 's, &'static RendererSceneContext, Without<SuperUserScene>>,
}

impl ParcelReloadTarget<'_, '_> {
    fn parcel_hash(&self) -> Option<&str> {
        let (_, player) = self.player.single().ok()?;
        self.pointers
            .scene_hash(crate::vec3_to_parcel(player.translation()))
            .ok()
    }

    /// The hash of the parcel scene under the player while its worker runs: what
    /// `/reload --current` and the rapid reload restart. This is not the readiness the settling
    /// waits reply on ([`crate::stage::Stage::is_ready`]): a scene that is still starting, blocked on
    /// its glTFs or frozen can be reloaded, and the rapid reload reads a live worker as its
    /// target running, so a scene that blocks again on a model it loads later is not taken for
    /// one that stopped.
    fn running_hash(&self, live: &LiveScenes) -> Option<&str> {
        let hash = self.parcel_hash()?;
        let scene = self.scenes.get(*live.scenes.get(hash)?).ok()?;
        (!scene.is_portable && scene.sender().is_some() && scene.hash.as_ref() == hash)
            .then_some(hash)
    }

    /// Keeps the player still where they stand until the parcel scene under them can hold them
    /// again, unless a landing is already under way: the engine takes avatar physics for the
    /// hold, and the landing gives it back.
    fn hold_player(&self, commands: &mut Commands) {
        if let Ok((player, transform)) = self.player.single() {
            let stood = transform.translation();
            commands.queue(move |world: &mut World| hold_in_place(world, player, stood));
        }
    }
}

fn hold_in_place(world: &mut World, player: Entity, stood: Vec3) {
    let Ok(mut player) = world.get_entity_mut(player) else {
        return;
    };
    if player.contains::<OutOfWorld>() {
        return;
    }
    player.insert(OutOfWorld {
        landing: Landing::Stay(stood),
    });
    if let Some(mut dynamics) = player.get_mut::<AvatarDynamicState>() {
        dynamics.velocity = Vec3::ZERO;
    }
    world
        .resource_mut::<EngineMovementControl>()
        .suppress_avatar_physics
        .insert(EngineMovementControl::RELOAD_HOLD);
}

fn reload_hash(
    scenes: &mut LiveScenes,
    targets: &ParcelReloadTarget,
    commands: &mut Commands,
    hash: &str,
) -> Option<Entity> {
    let replaced = scenes.scenes.remove(hash)?;
    if targets.parcel_hash() == Some(hash) {
        targets.hold_player(commands);
    }
    Some(replaced)
}

fn reload_all(scenes: &mut LiveScenes, targets: &ParcelReloadTarget, commands: &mut Commands) {
    scenes.scenes.clear();
    if targets.parcel_hash().is_some() {
        targets.hold_player(commands);
    }
}

#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/clear_store")]
struct ClearStoreCommand {
    hash: Option<String>,
}

fn clear_store_command(
    mut commands: Commands,
    mut input: ConsoleCommand<ClearStoreCommand>,
    mut live_scenes: ResMut<LiveScenes>,
    targets: ParcelReloadTarget,
    contexts: Query<&RendererSceneContext>,
    mut clear_task: Local<Option<Task<()>>>,
) {
    if let Some(mut task) = clear_task.take() {
        if task.complete().is_some() {
            live_scenes.block_new_scenes = false;
        } else {
            *clear_task = Some(task);
            return;
        }
    }

    let mut remove = |parent: &Path, file: &str| {
        let storage_folder = parent.join(file);

        if std::fs::exists(&storage_folder).unwrap_or_default() {
            let temp = parent.join(format!("{file}_delete"));
            *clear_task = Some(IoTaskPool::get().spawn(async move {
                while let Err(e) = std::fs::rename(&storage_folder, &temp) {
                    warn!("can't rename {temp:?}: {e}");
                    async_std::task::sleep(Duration::from_millis(500)).await;
                }

                while let Err(e) = std::fs::remove_dir_all(&temp) {
                    warn!("can't delete {temp:?}: {e}");
                    async_std::task::sleep(Duration::from_millis(500)).await;
                }
            }));
        }
    };

    if let Some(Ok(ClearStoreCommand { hash })) = input.take() {
        let Some(project_directories) = platform::project_directories() else {
            warn!("not implemented");
            return;
        };

        if let Some(hash) = hash {
            if let Some(ctx) = reload_hash(&mut live_scenes, &targets, &mut commands, &hash)
                .and_then(|e| contexts.get(e).ok())
            {
                let storage_digest =
                    multihash_codetable::Code::Sha2_256.digest(ctx.storage_root.as_bytes());
                let storage_hash = BASE64_URL_SAFE_NO_PAD.encode(storage_digest.digest());
                remove(
                    &project_directories.data_local_dir().join("LocalStorage"),
                    &storage_hash,
                );
            }
            live_scenes.block_new_scenes = clear_task.is_some();
        } else {
            reload_all(&mut live_scenes, &targets, &mut commands);
            remove(project_directories.data_local_dir(), "LocalStorage");
            live_scenes.block_new_scenes = clear_task.is_some();
        }
    }
}

fn handle_preview_command(
    mut commands: Commands,
    mut events: EventReader<PreviewCommand>,
    mut live_scenes: ResMut<LiveScenes>,
    targets: ParcelReloadTarget,
    scenes: Query<&RendererSceneContext>,
    mut toaster: Toaster,
) {
    for command in events.read() {
        match command {
            PreviewCommand::ReloadScene { hash }
            // TODO properly handle model commands
            | PreviewCommand::ReloadModel {
                hash: _,
                src: _,
                scene_id: hash,
            }
            | PreviewCommand::RemoveModel {
                hash: _,
                src: _,
                scene_id: hash,
            } => {
                if let Some(ctx) = live_scenes
                    .scenes
                    .get(hash)
                    .and_then(|e| scenes.get(*e).ok())
                {
                    if ctx.inspected {
                        toaster.add_toast("reload-inspected", "Scene has updated but an inspector is attached. To force the reload type \"/reload\" in the chat window");
                        continue;
                    }
                };
                reload_hash(&mut live_scenes, &targets, &mut commands, hash);
            }
        }
    }
}
