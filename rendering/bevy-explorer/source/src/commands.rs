use bevy::prelude::*;
use bevy_console::ConsoleCommand;
use common::{
    rpc::{RpcCall, RpcCallEvent, RpcResultSender},
    structs::{
        AppConfig, ParcelGrassSetting, PreviewMode, PrimaryUser, SceneLoadDistance, SessionGraphics,
    },
};
use console::PendingConsoleResponses;
use scene_runner::{
    initialize_scene::{parcels_in_range, ScenePointers},
    util::settle::{self, SceneWaits},
};
use serde_json::json;

/// set location
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/teleport")]
pub struct ChangeLocationCommand {
    #[arg(allow_hyphen_values(true))]
    x: i32,
    #[arg(allow_hyphen_values(true))]
    y: i32,
    /// realm the parcel is in (a world name or realm url): change realm, then land on the parcel
    realm: Option<String>,
    /// name of the spawn point of the parcel's scene to land on
    #[arg(long)]
    spawn: Option<String>,
    /// Reply once the player has landed and the parcel's scene runs, shows its content (past tick
    /// 5, nothing blocking it) and a frame with it was drawn: JSON with `arrived`, `sceneReady`,
    /// `sceneHash`, `ticksWaited`, `settled`.
    #[arg(long)]
    wait: bool,
    /// How long --wait waits, a realm change included, in seconds (60 by default).
    #[arg(long, requires = "wait")]
    timeout_seconds: Option<f32>,
}

pub fn change_location(
    mut commands: Commands,
    mut input: ConsoleCommand<ChangeLocationCommand>,
    mut pending: ResMut<PendingConsoleResponses>,
    mut waits: ResMut<SceneWaits>,
) {
    if let Some(Ok(command)) = input.take() {
        let timeout = match settle::wait_timeout(
            command.wait,
            command.timeout_seconds,
            settle::DEFAULT_TIMEOUT_SECONDS,
        ) {
            Ok(timeout) => timeout,
            Err(e) => return input.reply_failed(e),
        };
        // the teleport scenes use, sent by the engine itself: with a realm a realm change (a full
        // reconnect) landing on the parcel, without one a move inside the realm the player is in
        let (response, rx) = RpcResultSender::channel();
        let parcel = IVec2::new(command.x, command.y);
        let location = (command.x, command.y);
        let (reply, json_reply) = match &command.realm {
            Some(realm) => (
                format!("new location: {location:?} in {realm}"),
                json!({ "location": [parcel.x, parcel.y], "realm": realm }),
            ),
            None => (
                format!("new location: {location:?}"),
                json!({ "location": [parcel.x, parcel.y] }),
            ),
        };
        commands.send_event(RpcCallEvent::engine(RpcCall::TeleportPlayer {
            to: Some(parcel),
            realm: command.realm,
            spawn_point: command.spawn,
            response,
        }));
        if let Some(timeout) = timeout {
            let rx = waits.arrival(parcel, timeout, rx, json_reply);
            pending.push_oneshot(rx, |r| r, input.take_responder());
            return;
        }
        pending.push_receiver(
            rx,
            move |result| result.map(|()| reply.clone()),
            input.take_responder(),
        );
    }
}

/// set scene load distance (defaults to 75.0m) and additional unload distance (defaults to 25.0m)
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/scene_distance")]
pub struct SceneDistanceCommand {
    distance: Option<f32>,
    unload: Option<f32>,
}

pub fn scene_distance(
    mut input: ConsoleCommand<SceneDistanceCommand>,
    mut scene_load_distance: ResMut<SceneLoadDistance>,
    config: Res<AppConfig>,
) {
    if let Some(Ok(command)) = input.take() {
        let distance = command.distance.unwrap_or(75.0);
        scene_load_distance.load = distance;
        // a negative distance turns the rings off with it
        scene_load_distance.set_ring(&config);
        if let Some(unload) = command.unload {
            scene_load_distance.unload = unload;
        }
        input.reply_ok(format!(
            "set scene load distance to +{distance} -{}",
            scene_load_distance.load + scene_load_distance.unload
        ));
    }
}

/// Locks the preview mode to the current parcel
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/lock_preview")]
pub struct LockPreviewCommand;

pub fn lock_preview(
    mut input: ConsoleCommand<LockPreviewCommand>,
    mut preview_mode: ResMut<PreviewMode>,
    focus: Single<&GlobalTransform, With<PrimaryUser>>,
    pointers: Res<ScenePointers>,
) {
    if let Some(Ok(_command)) = input.take() {
        let Some((parcel, _)) = parcels_in_range(&focus, 0.0, pointers.min(), pointers.max()).pop()
        else {
            unreachable!("Player should never be in a invalid parcel.");
        };
        let Some(_current_scene) = pointers.get(parcel) else {
            input.reply_failed(format!("failed to locked preview to parcel {}", parcel));
            return;
        };
        preview_mode.preview_parcel = Some(parcel);

        input.reply_ok(format!("locked preview to parcel {}", parcel));
    }
}

/// Unlocks the preview mode to the current parcel
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/unlock_preview")]
pub struct UnlockPreviewCommand;

pub fn unlock_preview(
    mut input: ConsoleCommand<UnlockPreviewCommand>,
    mut preview_mode: ResMut<PreviewMode>,
) {
    if let Some(Ok(_command)) = input.take() {
        let parcel = preview_mode.preview_parcel.take();

        if let Some(parcel) = parcel {
            input.reply_ok(format!("unlocked preview to parcel {}", parcel));
        } else {
            input.reply("Preview was not locked to a parcel.");
        }
    }
}

/// set thread count
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/scene_threads")]
pub struct SceneThreadsCommand {
    threads: Option<usize>,
}

pub fn scene_threads(
    mut input: ConsoleCommand<SceneThreadsCommand>,
    mut config: ResMut<AppConfig>,
) {
    if let Some(Ok(command)) = input.take() {
        let threads = command.threads.unwrap_or(4);
        config.scene_threads = threads;
        input.reply_ok("scene simultaneous thread count set to {threads}");
    }
}

/// set fps
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/fps")]
pub struct FpsCommand {
    fps: usize,
}

pub fn set_fps(mut input: ConsoleCommand<FpsCommand>, mut config: ResMut<AppConfig>) {
    if let Some(Ok(command)) = input.take() {
        let fps = command.fps;
        config.graphics.fps_target = fps;
        input.reply_ok("target frame rate set to {fps}");
    }
}

/// set graphics for this session only, without saving them: `fps <n>`, `grass <off|low|mid|high>`,
/// `render_scale <0.25-1>` (below the player setting's 50% floor, see
/// `SessionGraphics::MIN_RENDER_SCALE`); without a value, that one goes back to the player's setting
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/session_graphics")]
pub struct SessionGraphicsCommand {
    setting: String,
    value: Option<String>,
}

pub fn session_graphics(
    mut input: ConsoleCommand<SessionGraphicsCommand>,
    mut session: ResMut<SessionGraphics>,
) {
    let Some(Ok(command)) = input.take() else {
        return;
    };
    let value = command.value.as_deref();
    let valid = match command.setting.as_str() {
        "fps" => match value.map(str::parse::<usize>) {
            None => {
                session.fps_target = None;
                true
            }
            Some(Ok(fps)) if fps > 0 => {
                session.fps_target = Some(fps);
                true
            }
            Some(_) => false,
        },
        "grass" => match value.map(parse_grass) {
            None => {
                session.parcel_grass = None;
                true
            }
            Some(Some(grass)) => {
                session.parcel_grass = Some(grass);
                true
            }
            Some(None) => false,
        },
        "render_scale" => match value.map(str::parse::<f32>) {
            None => {
                session.render_scale = None;
                true
            }
            Some(Ok(scale)) if (SessionGraphics::MIN_RENDER_SCALE..=1.0).contains(&scale) => {
                session.render_scale = Some(scale);
                true
            }
            Some(_) => false,
        },
        other => {
            input.reply_failed(format!(
                "unknown setting {other}: use fps, grass or render_scale"
            ));
            return;
        }
    };
    let setting = &command.setting;
    match value {
        Some(value) if !valid => input.reply_failed(format!("invalid {setting} value {value}")),
        Some(value) => input.reply_ok(format!("{setting} set to {value} for this session")),
        None => input.reply_ok(format!("{setting} back to the player's setting")),
    }
}

fn parse_grass(value: &str) -> Option<ParcelGrassSetting> {
    match value {
        "off" => Some(ParcelGrassSetting::Off),
        "low" => Some(ParcelGrassSetting::Low),
        "mid" => Some(ParcelGrassSetting::Mid),
        "high" => Some(ParcelGrassSetting::High),
        _ => None,
    }
}
