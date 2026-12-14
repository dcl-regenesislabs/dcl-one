//! Renders profile avatars to PNGs, headless: the node's `social::profile_images`
//! runs one per entity when a profile's own snapshot files are not in its store.
//! The payload file is the one the Godot client's `--avatar-renderer` reads:
//!
//! ```text
//! avatar_render --avatars <payload.json> [--realm <catalyst root>] [--content-server <catalyst root>]
//!               [--settle-frames N] [--max-frames N]
//! ```
//!
//! `payload.json` is `{"baseUrl": <content url>, "payload": [{"entity", "destPath",
//! "width", "height", "faceDestPath", "faceWidth", "faceHeight", "faceZoom", "avatar"}]}`,
//! where `avatar` is the profile metadata's `avatars[0].avatar`. As the Godot client's
//! `--avatar-renderer` reads it, only `destPath` and `avatar` are required: `entity` is a
//! label (default `avatar-<n>`), `width` and `height` default to 2048 x 2048, `faceWidth` and
//! `faceHeight` to 256 x 256, `faceZoom` (the head frame's height in metres) to 0.55, and a
//! destination without `.png` gets it appended. Each entry writes a body picture to
//! `destPath` and, when `faceDestPath` is present and not empty, a head picture to it; both on
//! a transparent background.
//!
//! The pictures: each side of a picture is 1 to 4096 pixels. Each shot is rendered 4 times as
//! large on a side (less for a large picture: each side of a render stays within 4096 pixels)
//! and shrunk to the size asked for with a Lanczos-3 filter, in linear
//! light (`picture::picture_from_render`). The render holds premultiplied colour, since the
//! target starts transparent black; the PNG has straight alpha, as the format specifies. At a
//! silhouette the pixel takes the colour of the opaque pixels beside it, so it composites on any
//! background without a dark fringe. The bloom of a bright wearable (white glasses frames, say)
//! is kept where it falls on the avatar; where it falls outside the silhouette the render's
//! alpha is 0, so it is not in the picture.
//!
//! Framing, as production's pictures have it: both cameras are orthographic, on the
//! avatar's front. The head camera is level at y = 1.70, 1.25 m away, and sees `faceZoom`
//! metres vertically. The body camera sits at (0, 1.25, -3.5), pitched 5 degrees down, and
//! sees 2.5 m vertically. The width follows the picture's aspect.
//!
//! Pose, as production's pictures have it: the avatar stands still, feet level, in the first
//! frame of a standing idle clip (`BoothInstance::frozen`), so two runs of one payload
//! frame the same silhouette. The in-world idle shifts its weight to one leg and is not used.
//!
//! Lighting is flat, as the Backpack preview's is, not the photo booth's: no directional or
//! spot light, no sky, no fog; the cameras carry a flat ambient light (the brightness
//! `texture_camera` gives a scene's camera layer with an ambient override of 5) and the
//! engine's tonemapping, grading and bloom, which the Backpack's camera leaves out. The toon
//! shader then draws the body in its base colour, flat, with a faint rim light and a shade
//! only on surfaces turning down and away from the camera; the eyes, eyebrows and mouth take
//! the shader's fixed facial ambient (see `toon.wgsl`).
//!
//! The realm defaults to `DCL_PEER_BASE`, else `baseUrl` without its `/content`; the content
//! server (where wearables resolve) defaults to that same root, not the realm's advertised
//! public URL, so a node renders from itself even behind a proxy.
//!
//! A picture is taken only of a complete avatar. The engine builds an avatar without what
//! failed to load: the default body takes the place of a body whose model failed, a wearable
//! whose fetch or model failed is left out, and a face or a material is drawn without a texture
//! or a mask that failed. Each of these is a failure here, for a wearable of the profile and
//! for a default wearable alike, for a texture of a mesh the avatar shows (the textures of a
//! mesh another wearable hides are not looked at; the face's textures and masks, those of the
//! eyes, eyebrows and mouth, are, even when a wearable hides the head). It is one also when a
//! second run may pass (the exit says so, below), and when another wearable would hide the
//! failed one or take its category (a profile wearable whose fetch failed does not give its
//! category, and defaults are fetched before the merge). A wearable that the content server
//! does not hold, or that has no model for the body, is left out and is not a failure.
//!
//! The pictures are taken `--settle-frames` frames after the first frame at which every
//! avatar is built, a build being done once its models and the textures of their materials
//! have loaded. `--max-frames` caps the whole wait, and the wait for the pictures after it
//! starts (the later of `--max-frames` and 30 frames after the pictures were requested). Exits
//! 0 once every file is written, and:
//! - 3 ([`EXIT_INCOMPLETE_AVATAR`]), writing no file, when an avatar could not be drawn
//!   complete for a reason a retry cannot fix: a failure listed above that is not one of exit
//!   4's (stderr names the entity and what failed). Among them: a status that `ipfs`'s
//!   `failed_remotes::is_definitive` counts as definitive for a file, a file that downloaded to
//!   its end and does not hash to its name or does not parse, a model with no scene, a body with
//!   no bones. A body cut short on a response that gives neither its length nor chunks reads to
//!   an end, so it is one of these.
//! - 4 ([`EXIT_DOWNLOAD_FAILED`]), writing no file, when an avatar could not be drawn complete
//!   and every failure is a file that could not be downloaded for a reason that may pass on a
//!   later run: a connection error, a timeout or stall, a body that could not be read, any other
//!   status (a 5xx, a 429). Stderr names them as for 3, with "could not be downloaded". Before a
//!   download counts as failed the engine asks again, up to four attempts in all, for a body or
//!   connection that broke mid-transfer, a 502 to 504 or 520 to 524, a timeout or a stall. A file
//!   a glTF loader reads for itself (an external buffer) reports 3 whatever failed, since the
//!   loader's error hides the download's.
//!
//!   For 3 and 4 the run ends at the first frame at which an avatar has failed, before a
//!   screenshot is requested, and it ends for every entry: one failed avatar in a payload of
//!   several leaves them all without pictures, and stderr names each avatar that failed by then.
//!   When one of those failures is one a retry cannot fix, the run exits 3, whichever avatar it
//!   is: a later run would fail again. A run that exits 4 may not have seen a failure that came
//!   later; the next run reports it. These are the only exits that say an avatar, not the run,
//!   is the problem; the exit does not say which avatar, so a caller with several tells them
//!   apart by running each alone.
//! - 1 ([`EXIT_FAILED`]) when the avatars never finish loading within `--max-frames` (no file
//!   is written), when the standing idle clip cannot be loaded (no file is written: the build
//!   is at fault, not the avatar), when the pictures were not all read back in time (stderr
//!   names the missing ones), and when a picture cannot be saved. The other shots were
//!   requested together and are written by then, so their files stay on disk beside the
//!   failure; a picture is written through a temporary file and renamed, so none is partial.
//! - 2 ([`EXIT_BAD_ARGUMENTS`]) on bad arguments.

#[path = "avatar_render/picture.rs"]
mod picture;

/// The exit code of a run that ends because an avatar could not be drawn complete, for a reason
/// a retry cannot fix (see the module doc). The node reads it: do not renumber.
const EXIT_INCOMPLETE_AVATAR: u8 = 3;
/// The exit code of a run that ends because an avatar could not be drawn complete, where every
/// failure is a file that could not be downloaded for a reason that may pass on a retry (see the
/// module doc). The node reads it: do not renumber.
const EXIT_DOWNLOAD_FAILED: u8 = 4;
/// The exit code of every other failure of a run: avatars that never finish loading, a clip
/// that cannot be loaded, pictures not read back, a picture that cannot be saved.
const EXIT_FAILED: u8 = 1;
/// The exit code of bad arguments.
const EXIT_BAD_ARGUMENTS: u8 = 2;

/// The frames the pictures may take to come back once they are requested, if `--max-frames` has
/// passed by then.
const READBACK_FRAMES: u32 = 30;

use common::sync::MutexExt;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use avatar::{
    avatar_texture::{BoothInstance, PhotoBooth},
    AvatarDefinition, AvatarFailedImages, AvatarLoadFailures, AvatarProcessed, AvatarShape,
};
use bevy::{
    app::HierarchyPropagatePlugin,
    asset::RenderAssetUsages,
    diagnostic::FrameCount,
    prelude::*,
    render::{
        camera::{RenderTarget, ScalingMode},
        render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages},
        view::{
            screenshot::{Screenshot, ScreenshotCaptured},
            RenderLayers,
        },
    },
};
use common::{
    profile::{AvatarWireFormat, SerializedProfile},
    structs::{AppConfig, GraphicsSettings, SceneDrivenAnimationFeedback, SceneImposterBake},
};
use comms::profile::UserProfile;
use dcl_deno_ipc::init_runtime;
use platform::default_camera_components;
use serde::Deserialize;
use webgpu_build::{offline_app::offline_app, serialized_app_config};

/// Booth avatars start on this layer, one layer per payload entry, so each entry's
/// cameras see only its own avatar.
const FIRST_LAYER: usize = 3;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Payload {
    base_url: String,
    payload: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    /// a label for messages; `avatar-<n>` when absent
    entity: Option<String>,
    dest_path: PathBuf,
    width: Option<u32>,
    height: Option<u32>,
    /// no head picture when absent or empty
    face_dest_path: Option<PathBuf>,
    face_width: Option<u32>,
    face_height: Option<u32>,
    /// the head frame's height in metres
    face_zoom: Option<f32>,
    avatar: serde_json::Value,
}

struct Shot {
    path: PathBuf,
    /// the render, `picture::supersample_factor` times the picture on a side
    target: Handle<Image>,
    /// the picture's size
    size: (u32, u32),
    transform: Transform,
    /// the camera's lens: orthographic, as production's
    projection: Projection,
}

struct Job {
    entity: String,
    shape: AvatarShape,
    layer: RenderLayers,
    /// the body picture, then the head picture when the entry has one
    shots: Vec<Shot>,
}

#[derive(Resource)]
struct Jobs {
    jobs: Vec<Job>,
    settle_frames: u32,
    max_frames: u32,
}

#[derive(Resource)]
struct Booths {
    live: Vec<LiveBooth>,
}

/// A job's booth avatar, with the entity of the job it photographs.
struct LiveBooth {
    entity: String,
    booth: BoothInstance,
}

#[derive(Resource, Default)]
struct RenderState {
    ready_at: Option<u32>,
    captured: bool,
    /// the frame the pictures were requested at
    captured_at: u32,
    written: Arc<Mutex<Vec<Result<PathBuf, String>>>>,
}

/// The profile's avatar as the explorer reads it, with the explorer's defaults for
/// absent colours and body shape. `snapshots` is dropped: it is what this renders,
/// and a deployed profile may carry keys the wire format does not model.
fn shape_of(entity: &str, avatar: &serde_json::Value) -> Result<AvatarShape, String> {
    let mut avatar = avatar.clone();
    if let Some(obj) = avatar.as_object_mut() {
        obj.remove("snapshots");
    }
    let avatar: AvatarWireFormat =
        serde_json::from_value(avatar).map_err(|e| format!("{entity}: avatar: {e}"))?;
    let profile = UserProfile {
        content: SerializedProfile {
            eth_address: entity.to_owned(),
            avatar,
            ..Default::default()
        },
        ..Default::default()
    };
    Ok(AvatarShape::from(&profile))
}

/// Metres the depth range reaches before and behind the avatar's plane. The range must stay
/// short: with an orthographic lens's default 0 to 1000 m the depth test no longer orders the
/// centimetres between an avatar's layers, and the back of a long hair mesh draws over the face
/// skin. 3 m either side spans the avatar with room to spare.
const DEPTH_HALF_RANGE: f32 = 3.0;

/// An orthographic lens whose frame is `height` metres tall, at the target's aspect, for an
/// eye `distance` metres from the avatar's plane.
fn ortho(height: f32, distance: f32) -> Projection {
    OrthographicProjection {
        scaling_mode: ScalingMode::FixedVertical {
            viewport_height: height,
        },
        near: distance - DEPTH_HALF_RANGE,
        far: distance + DEPTH_HALF_RANGE,
        ..OrthographicProjection::default_3d()
    }
    .into()
}

/// The pictures' flat ambient light, as a camera layer's ambient brightness override. Turned
/// into a brightness as `texture_camera` does for a scene's layer, it is far above one light
/// unit, so the toon shader lights the avatar flat.
const AMBIENT_OVERRIDE: f32 = 5.0;

/// The size of a picture as the payload gives it, else `default`.
fn picture_size(
    entity: &str,
    what: &str,
    width: Option<u32>,
    height: Option<u32>,
    default: (u32, u32),
) -> Result<(u32, u32), String> {
    let (width, height) = (width.unwrap_or(default.0), height.unwrap_or(default.1));
    if (1..=picture::MAX_SIDE).contains(&width) && (1..=picture::MAX_SIDE).contains(&height) {
        Ok((width, height))
    } else {
        Err(format!(
            "{entity}: the {what} picture is {width} x {height}, each side must be 1 to {}",
            picture::MAX_SIDE
        ))
    }
}

/// A shot of a picture of `size`: its render target is the picture's size times the
/// supersample factor.
fn shot(
    images: &mut Assets<Image>,
    path: PathBuf,
    size: (u32, u32),
    transform: Transform,
    projection: Projection,
) -> Shot {
    let factor = picture::supersample_factor(size.0, size.1);
    Shot {
        path: picture::png_path(&path),
        target: target_image(images, size.0 * factor, size.1 * factor),
        size,
        transform,
        projection,
    }
}

fn target_image(images: &mut Assets<Image>, width: u32, height: u32) -> Handle<Image> {
    let mut image = Image::new_fill(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        &[0, 0, 0, 0],
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::all(),
    );
    image.texture_descriptor.usage |= TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC;
    images.add(image)
}

/// The exit of a frame in which the avatars of `failed` failed, each given as whether one of its
/// failures is one a retry cannot fix: none when no avatar failed, [`EXIT_INCOMPLETE_AVATAR`]
/// when one avatar has such a failure, whichever it is, else [`EXIT_DOWNLOAD_FAILED`].
fn failure_exit(failed: impl IntoIterator<Item = bool>) -> Option<u8> {
    failed
        .into_iter()
        .reduce(|one, other| one || other)
        .map(|definitive| {
            if definitive {
                EXIT_INCOMPLETE_AVATAR
            } else {
                EXIT_DOWNLOAD_FAILED
            }
        })
}

fn usage(message: &str) -> AppExit {
    eprintln!("avatar_render: {message}");
    AppExit::from_code(EXIT_BAD_ARGUMENTS)
}

fn main() -> AppExit {
    let mut args = pico_args::Arguments::from_env();
    let Ok(payload_path) = args.value_from_str::<_, PathBuf>("--avatars") else {
        return usage("--avatars <payload.json> is required");
    };
    let realm: Option<String> = args.opt_value_from_str("--realm").ok().flatten();
    let content_server: Option<String> = args.opt_value_from_str("--content-server").ok().flatten();
    let settle_frames: u32 = args.value_from_str("--settle-frames").unwrap_or(30);
    let max_frames: u32 = args.value_from_str("--max-frames").unwrap_or(3600);
    let rest = args.finish();
    if !rest.is_empty() {
        return usage(&format!("unexpected arguments {rest:?}"));
    }

    let payload: Payload = match std::fs::read(&payload_path)
        .map_err(|e| e.to_string())
        .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
    {
        Ok(payload) => payload,
        Err(e) => return usage(&format!("{}: {e}", payload_path.display())),
    };
    if payload.payload.is_empty() {
        return usage("the payload lists no avatars");
    }
    let content_base = payload.base_url.trim_end_matches('/');
    let root = content_base
        .strip_suffix("/content")
        .unwrap_or(content_base)
        .to_owned();
    let realm = realm
        .or_else(|| std::env::var("DCL_PEER_BASE").ok())
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| root.clone());

    if let Err(error) = init_runtime() {
        eprintln!("avatar_render: failed to start the scene runtime: {error:#}");
        return AppExit::from_code(EXIT_FAILED);
    }

    let base_config: AppConfig = serialized_app_config();
    let final_config = AppConfig {
        graphics: GraphicsSettings {
            vsync: false,
            log_fps: false,
            fps_target: common::structs::UNCAPPED_FPS,
            ..base_config.graphics
        },
        scene_imposter_bake: SceneImposterBake::Off,
        ..base_config
    };

    let mut app = offline_app(final_config, &realm, content_server.unwrap_or(root));
    // the standing idle of the frozen pose ships with this binary, not with every build
    app.world_mut()
        .resource_mut::<bevy::asset::io::embedded::EmbeddedAssetRegistry>()
        .insert_asset(
            PathBuf::from("src/bin/avatar_render/idle_standing.glb"),
            std::path::Path::new(avatar::animate::STANDING_IDLE_ASSET),
            include_bytes!("avatar_render/idle_standing.glb").as_slice(),
        );

    app.add_plugins((
        bevy_kira_audio::AudioPlugin,
        livestream_manager::plugin::LivestreamManagerPlugin,
        media::plugin::MediaPlugin,
    ));
    app.add_plugins((
        collectibles::CollectiblesPlugin,
        av::plugin::AVPlayerPlugin,
        avatar::AvatarPlugin,
    ));
    app.init_resource::<SceneDrivenAnimationFeedback>();
    // the booth's layer reaches every wearable mesh under the avatar
    app.add_plugins(HierarchyPropagatePlugin::<RenderLayers>::default());

    let mut jobs = Vec::new();
    for (ix, entry) in payload.payload.into_iter().enumerate() {
        let entity = entry.entity.unwrap_or_else(|| format!("avatar-{ix}"));
        let shape = match shape_of(&entity, &entry.avatar) {
            Ok(shape) => shape,
            Err(e) => return usage(&e),
        };
        if entry.dest_path.as_os_str().is_empty() {
            return usage(&format!("{entity}: destPath is empty"));
        }
        let body_size = match picture_size(
            &entity,
            "body",
            entry.width,
            entry.height,
            picture::DEFAULT_BODY_SIZE,
        ) {
            Ok(size) => size,
            Err(e) => return usage(&e),
        };
        // the face is checked only when the entry asks for one
        let face = match entry
            .face_dest_path
            .filter(|path| !path.as_os_str().is_empty())
        {
            Some(path) => {
                let size = match picture_size(
                    &entity,
                    "face",
                    entry.face_width,
                    entry.face_height,
                    picture::DEFAULT_FACE_SIZE,
                ) {
                    Ok(size) => size,
                    Err(e) => return usage(&e),
                };
                let zoom = entry.face_zoom.unwrap_or(picture::DEFAULT_FACE_ZOOM);
                if !(zoom.is_finite() && zoom > 0.0) {
                    return usage(&format!("{entity}: faceZoom must be above 0, not {zoom}"));
                }
                Some((path, size, zoom))
            }
            None => None,
        };
        for path in std::iter::once(&entry.dest_path).chain(face.as_ref().map(|(path, ..)| path)) {
            if let Some(dir) = path.parent() {
                if let Err(e) = std::fs::create_dir_all(dir) {
                    return usage(&format!("{}: {e}", dir.display()));
                }
            }
        }
        let mut images = app.world_mut().resource_mut::<Assets<Image>>();
        let mut shots = vec![shot(
            &mut images,
            entry.dest_path,
            body_size,
            // eye at (0, 1.25, -3.5) pitched 5 degrees down: the centre line meets the
            // avatar's plane at y = 1.25 - 3.5 * tan 5 degrees
            Transform::from_xyz(0.0, 1.25, -3.5)
                .looking_at(Vec3::Y * (1.25 - 3.5 * 5.0_f32.to_radians().tan()), Vec3::Y),
            ortho(2.5, 3.5 / 5.0_f32.to_radians().cos()),
        )];
        if let Some((path, size, zoom)) = face {
            shots.push(shot(
                &mut images,
                path,
                size,
                Transform::from_xyz(0.0, 1.70, -1.25).looking_at(Vec3::Y * 1.70, Vec3::Y),
                ortho(zoom, 1.25),
            ));
        }
        jobs.push(Job {
            entity,
            shape,
            layer: RenderLayers::layer(FIRST_LAYER + ix),
            shots,
        });
    }

    app.insert_resource(Jobs {
        jobs,
        settle_frames,
        max_frames,
    });
    app.init_resource::<RenderState>();
    app.add_systems(Startup, setup);
    log_panics::init();
    app.add_systems(Update, (drive_capture, end_on_frozen_pose_failure));
    app.run()
}

/// A frozen pose whose clip could not be loaded ends the run: a T-pose is never photographed.
fn end_on_frozen_pose_failure(
    failed: Query<&avatar::animate::FrozenPoseFailed>,
    mut exit: EventWriter<AppExit>,
) {
    if let Some(avatar::animate::FrozenPoseFailed(reason)) = failed.iter().next() {
        eprintln!("avatar_render: no standing pose: {reason}; refusing to render a T-pose");
        exit.write(AppExit::from_code(EXIT_FAILED));
    }
}

fn setup(mut booth: PhotoBooth, jobs: Res<Jobs>, config: Res<AppConfig>, mut commands: Commands) {
    // the booth's own camera renders a placeholder; the shots have cameras of their own
    let placeholder = Extent3d {
        width: 16,
        height: 16,
        depth_or_array_layers: 1,
    };
    let mut booths = Vec::new();
    for job in jobs.jobs.iter() {
        booths.push(LiveBooth {
            entity: job.entity.clone(),
            booth: booth
                .spawn_booth(job.layer.clone(), job.shape.clone(), placeholder)
                .frozen(&mut commands),
        });
        for shot in job.shots.iter() {
            commands.spawn((
                Camera3d::default(),
                Camera {
                    // as a texture camera
                    hdr: true,
                    clear_color: ClearColorConfig::Custom(Color::NONE),
                    target: RenderTarget::Image(shot.target.clone().into()),
                    ..default()
                },
                shot.projection.clone(),
                // the engine's tonemapping, grading and bloom, and a flat ambient; no light is
                // spawned
                default_camera_components(),
                // the colour is the global ambient colour, which a layer with no colour override
                // takes and which is white unless a scene tints it. At this brightness the toon and mask shaders
                // light every channel at one (`toon_light` saturates the ambient times 4 once a
                // channel is above 0.05), so the colour does not change the picture
                AmbientLight {
                    color: Color::WHITE,
                    brightness: texture_camera::layer_ambient_brightness(
                        Some(AMBIENT_OVERRIDE),
                        1.0,
                        config.graphics.ambient_brightness,
                    ),
                    affects_lightmapped_meshes: false,
                },
                job.layer.clone(),
                shot.transform,
            ));
        }
    }
    commands.insert_resource(Booths { live: booths });
}

fn drive_capture(
    mut commands: Commands,
    mut state: ResMut<RenderState>,
    jobs: Res<Jobs>,
    booths: Res<Booths>,
    frame: Res<FrameCount>,
    builds: Query<
        (&ChildOf, Has<AvatarProcessed>, Option<&AvatarFailedImages>),
        With<AvatarDefinition>,
    >,
    failures: Query<&AvatarLoadFailures>,
    mut exit: EventWriter<AppExit>,
) {
    let expected: usize = jobs.jobs.iter().map(|job| job.shots.len()).sum();
    if state.captured {
        let written = state.written.lock_ignore_poison();
        if written.len() < expected {
            // a readback that never comes would hold the run until the caller gives up
            if frame.0 >= jobs.max_frames.max(state.captured_at + READBACK_FRAMES) {
                let done: Vec<String> = written
                    .iter()
                    .map(|result| match result {
                        Ok(path) => path.display().to_string(),
                        Err(e) => e.clone(),
                    })
                    .collect();
                let missing: Vec<String> = jobs
                    .jobs
                    .iter()
                    .flat_map(|job| &job.shots)
                    .map(|shot| shot.path.display().to_string())
                    .filter(|path| !done.iter().any(|d| d.contains(path.as_str())))
                    .collect();
                eprintln!(
                    "avatar_render: pictures not read back after {} frames: {}",
                    frame.0,
                    missing.join(", ")
                );
                exit.write(AppExit::from_code(EXIT_FAILED));
            }
            return;
        }
        let mut failed = false;
        for result in written.iter() {
            match result {
                Ok(path) => println!("avatar_render: wrote {}", path.display()),
                Err(e) => {
                    eprintln!("avatar_render: {e}");
                    failed = true;
                }
            }
        }
        exit.write(if failed {
            AppExit::from_code(EXIT_FAILED)
        } else {
            AppExit::Success
        });
        return;
    }

    // The engine builds an avatar without what failed to load, so such an avatar is not
    // complete. The node serves any two pictures of a plausible size, whatever the exit code: a
    // failure exits here, before a screenshot is requested.
    let mut complete = 0;
    // for each avatar that failed, whether one of its failures is one a retry cannot fix
    let mut failed = Vec::new();
    for live in &booths.live {
        let avatar = *live.booth.avatar;
        let built = builds
            .iter()
            .any(|(parent, processed, _)| parent.parent() == avatar && processed);
        // the body and the wearables whose model failed, and the wearables whose fetch failed
        let files = failures.get(avatar).ok();
        // the images that failed, face textures and masks and textures of materials: a build
        // says so when it starts and when it is done
        let images: Vec<&AvatarFailedImages> = builds
            .iter()
            .filter(|(parent, ..)| parent.parent() == avatar)
            .flat_map(|(_, _, images)| images)
            .collect();
        let names = files.map(AvatarLoadFailures::sorted);
        let failed_files: Vec<&str> = names
            .iter()
            .flatten()
            .flatten()
            .map(String::as_str)
            .chain(
                images
                    .iter()
                    .flat_map(|images| &images.paths)
                    .map(String::as_str),
            )
            .collect();
        if !failed_files.is_empty() {
            let definitive = files.is_some_and(AvatarLoadFailures::definitive)
                || images.iter().any(|images| images.definitive);
            eprintln!(
                "avatar_render: {}: {} failed to load{}",
                live.entity,
                failed_files.join(", "),
                if definitive {
                    ""
                } else {
                    " (could not be downloaded; a later run may pass)"
                }
            );
            failed.push(definitive);
            continue;
        }
        if built {
            complete += 1;
        }
    }
    if let Some(code) = failure_exit(failed) {
        exit.write(AppExit::from_code(code));
        return;
    }

    if frame.0 >= jobs.max_frames {
        let entities: Vec<&str> = jobs.jobs.iter().map(|j| j.entity.as_str()).collect();
        eprintln!(
            "avatar_render: {entities:?} still loading after {} frames",
            frame.0
        );
        exit.write(AppExit::from_code(EXIT_FAILED));
        return;
    }

    if complete < jobs.jobs.len() {
        state.ready_at = None;
        return;
    }

    let start = *state.ready_at.get_or_insert(frame.0);
    if frame.0 - start < jobs.settle_frames {
        return;
    }
    state.captured = true;
    state.captured_at = frame.0;

    for job in jobs.jobs.iter() {
        for shot in job.shots.iter() {
            let path = shot.path.clone();
            let size = shot.size;
            let written = state.written.clone();
            commands
                .spawn(Screenshot::image(shot.target.clone()))
                .observe(move |mut trigger: Trigger<ScreenshotCaptured>| {
                    let img = std::mem::take(&mut trigger.0);
                    let (w, h) = (
                        img.texture_descriptor.size.width,
                        img.texture_descriptor.size.height,
                    );
                    // the render, shrunk to the picture's size (see the module doc)
                    let result = img
                        .data
                        .filter(|data| data.len() == w as usize * h as usize * 4)
                        .map(|data| picture::picture_from_render(&data, (w, h), size))
                        .and_then(|rgba| image::RgbaImage::from_raw(size.0, size.1, rgba))
                        .ok_or_else(|| format!("{}: no image data", path.display()))
                        .and_then(|buf| {
                            picture::save_png(buf, &path)
                                .map(|()| path.clone())
                                .map_err(|e| format!("{}: {e}", path.display()))
                        });
                    written.lock_ignore_poison().push(result);
                });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The node reads these numbers; a failure a retry cannot fix wins over failed downloads,
    /// whichever avatar of the frame it belongs to.
    #[test]
    fn a_failed_avatar_exits_3_unless_every_failure_may_pass_on_a_retry() {
        assert_eq!(EXIT_INCOMPLETE_AVATAR, 3);
        assert_eq!(EXIT_DOWNLOAD_FAILED, 4);
        assert_eq!(failure_exit([]), None);
        assert_eq!(failure_exit([false]), Some(4));
        assert_eq!(failure_exit([false, false]), Some(4));
        assert_eq!(failure_exit([true]), Some(3));
        assert_eq!(failure_exit([false, true, false]), Some(3));
        assert_eq!(failure_exit([true, false]), Some(3));
    }
}
