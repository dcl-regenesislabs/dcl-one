//! Draws a wearable or an emote that exists only as local files, headless, for the wearable
//! validator: worn by a bare base avatar or on its own, at several yaws, held in a pose or sampled
//! along an emote, to transparent PNGs.
//!
//! ```text
//! item_render --out <dir> (--job <job.json> | --serve) [--realm <catalyst root>]
//!             [--settle-frames N] [--max-frames N] [--job-timeout-ms N]
//! ```
//!
//! `--job` runs one job and exits; `--serve` reads one job per stdin line, answers one result line
//! per job on stdout and exits 0 at the end of its input. A job that fails is answered and the next
//! one runs. Only lines that start with `{` on stdout are results. Between jobs `--serve` runs 20
//! frames a second instead of uncapped.
//!
//! The base body and the eyes, eyebrows and mouth it always wears come from `--realm`, else
//! `DCL_PEER_BASE`; one of them is required, so a renderer never falls back to a public catalyst.
//! The item's own files are read from disk only: each file's folder is registered as a `file://`
//! root and the item's urn points at them; a uri inside the item that its files do not list is
//! not fetched. No scene of the realm runs: the process ends if one spawns.
//!
//! A job, one JSON object:
//!
//! - `id`: names the job's folder, `<out>/<id>`, which receives the pictures (letters, digits, `.`,
//!   `_` and `-`, at most 128).
//! - `entity` or `urn`, one of them. `entity` is the item from local files:
//!   `{"data": {"category", "hides", "replaces", "representations"}}` for a wearable or
//!   `{"emoteDataADR74": {"category", "loop", "representations"}}` for an emote, where each
//!   representation is `{"bodyShapes", "mainFile", "contents": [{"key", "url"}], "overrideHides",
//!   "overrideReplaces"}` and every `url` is a `file://` url. `urn` is a published wearable the
//!   realm serves (a probe of the renderer).
//! - `bodyShapes`: `"male"` and/or `"female"`, drawn one after the other.
//! - `view`: `"avatar"` (the default: the item worn) or `"wearable"` (the item on its own, the body
//!   hidden, the camera fitted to the item's bounds). An emote is drawn in the avatar view.
//! - `yaws`: degrees the camera turns around the subject from its front, counter-clockwise seen
//!   from above.
//! - `pose`: for a wearable, the emote the avatar holds: a base emote's name (`dab`, `clap`,
//!   `fist-pump`, `head-explode`, `run`, `jump`; hyphens are dropped) or an emote urn. Without it
//!   the avatar stands still in the first frame of a standing idle.
//! - `times`: fractions 0 to 1 of the pose's or the emote's length to draw; `[0]` by default. Not
//!   allowed without a pose on a wearable.
//! - `skin`: the skin colour, `rrggbb`.
//! - `size`: the side of the square pictures in pixels; 512 by default.
//! - `deadlineMs`: the job's deadline; `--job-timeout-ms` by default.
//!
//! A result, one line: `{"id", "ok": true, "files": [{"path", "bodyShape", "yaw", "time",
//! "opaquePixels"}], "ms", "frames"}`, `time` only when the job has a pose or is an emote, `path`
//! absolute; or `{"id", "ok": false, "error", "retryable", "ms", "frames"}`. `retryable` is false
//! when the job or the item is at fault (a bad job, a file that is missing or does not parse, no
//! representation for a body shape, an item that draws nothing) and true when another run may pass
//! (the realm failed to answer, a download failed, the deadline or the frame cap passed). `id` is
//! null for a line that has none.
//!
//! `--job` exits 0 when the job succeeds, 2 when the job or the item is at fault, 1 otherwise.
//!
//! Every frame advances the clock by 1/60 s, whatever it took, so poses, emotes and spring bones
//! come out the same on a fast and a slow machine. Each moment is held `--settle-frames` frames
//! before it is drawn, which lets spring bones come to rest. The cameras render only on the frame
//! of their pictures. The lens, light and picture are `avatar_render`'s: orthographic, flat ambient
//! light, rendered four times as large and shrunk in linear light.

#[path = "avatar_render/picture.rs"]
mod picture;

use std::{
    collections::HashSet,
    io::BufRead,
    path::{Path, PathBuf},
    sync::{
        mpsc::{Receiver, TryRecvError},
        Arc, Mutex,
    },
    time::Duration,
};

use avatar::{
    animate::{EmoteControl, FrozenPoseFailed},
    avatar_texture::{BoothInstance, PhotoBooth},
    AvatarBodyMesh, AvatarDefinition, AvatarFailedImages, AvatarLoadFailures, AvatarProcessed,
    AvatarShape,
};
use bevy::{
    diagnostic::FrameCount,
    ecs::system::SystemParam,
    platform::time::Instant,
    prelude::*,
    render::{
        camera::RenderTarget,
        render_resource::Extent3d,
        view::{
            screenshot::{Screenshot, ScreenshotCaptured},
            RenderLayers,
        },
    },
    time::TimeUpdateStrategy,
};
use collectibles::{
    emotes::EmoteUrn,
    wearables::{Wearable, WearableUrn},
    CollectibleError, CollectibleManager, CollectibleType, Collectibles, Emote,
};
use common::{
    profile::{AvatarWireFormat, SerializedProfile},
    runtime_analytics::RuntimeAnalytics,
    structs::{
        AppConfig, EmoteCommand, EmoteMask, GraphicsSettings, PrimaryCamera, SceneImposterBake,
    },
    sync::MutexExt,
};
use comms::profile::UserProfile;
use dcl_deno_ipc::init_runtime;
use platform::default_camera_components;
use scene_runner::initialize_scene::SceneHash;
use serde::Deserialize;
use serde_json::{json, Value};
use webgpu_build::{offline_app::offline_app_with_comms, serialized_app_config};

const EXIT_FAILED: u8 = 1;
const EXIT_BAD_INPUT: u8 = 2;

const LAYER: usize = 3;
const FRAME_SECONDS: f64 = 1.0 / 60.0;
/// Far enough that the depth range below spans any item in front of the eye.
const CAMERA_DISTANCE: f32 = 10.0;
/// A short depth range keeps the depth test able to order an avatar's centimetre-thin layers.
const DEPTH_HALF_RANGE: f32 = 4.0;
/// The avatar view's square frame: an avatar with room above the head for a raised arm.
const AVATAR_FRAME: f32 = 2.5;
const AVATAR_CENTRE_Y: f32 = 0.9;
/// The probe frame that measures a subject before its fitted shots: 6 m around the avatar.
const PROBE_FRAME: f32 = 6.0;
const PROBE_CENTRE_Y: f32 = 1.0;
const PROBE_SIDE: u32 = 1024;
const FIT_MARGIN: f32 = 1.3;
const MIN_FIT_FRAME: f32 = 0.05;
const READBACK_FRAMES: u32 = 60;
const DEFAULT_SIZE: u32 = 512;
const DEFAULT_TIMEOUT_MS: u64 = 180_000;
/// The frame rate of a `--serve` process waiting for a job: enough to pick one up promptly.
const IDLE_FPS: usize = 20;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct JobSpec {
    id: String,
    entity: Option<Value>,
    urn: Option<String>,
    body_shapes: Vec<String>,
    view: Option<String>,
    yaws: Vec<f32>,
    pose: Option<String>,
    times: Option<Vec<f32>>,
    skin: Option<String>,
    size: Option<u32>,
    deadline_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Wearable,
    Emote,
}

#[derive(Debug)]
enum Item {
    /// the entity definition, and each content key with its file
    Local {
        definition: Value,
        files: Vec<(String, PathBuf)>,
    },
    Published(String),
}

#[derive(Debug)]
struct Job {
    id: String,
    dir: PathBuf,
    kind: Kind,
    item: Item,
    shapes: Vec<&'static str>,
    hide_body: bool,
    yaws: Vec<f32>,
    pose: Option<String>,
    /// `None` for a still avatar
    times: Vec<Option<f32>>,
    skin: Option<[f32; 3]>,
    size: u32,
    deadline: Duration,
}

/// Why a job failed, and whether another run may pass.
#[derive(Debug, PartialEq)]
struct Failure {
    message: String,
    retryable: bool,
}

impl Failure {
    fn input(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
        }
    }
    fn retry(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: true,
        }
    }
}

fn body_urn(shape: &str) -> &'static str {
    if shape == "female" {
        "urn:decentraland:off-chain:base-avatars:BaseFemale"
    } else {
        "urn:decentraland:off-chain:base-avatars:BaseMale"
    }
}

fn parse_hex(colour: &str) -> Option<[f32; 3]> {
    let colour = colour.strip_prefix('#').unwrap_or(colour);
    if colour.len() != 6 || !colour.is_ascii() {
        return None;
    }
    let channel = |i: usize| u8::from_str_radix(&colour[i..i + 2], 16).ok();
    Some([
        f32::from(channel(0)?) / 255.0,
        f32::from(channel(2)?) / 255.0,
        f32::from(channel(4)?) / 255.0,
    ])
}

fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id != "."
        && id != ".."
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// A pose's emote urn: a base emote's name without its hyphens (`fist-pump` is `fistpump`), or an
/// urn as given.
fn pose_urn(pose: &str) -> String {
    if pose.contains(':') {
        pose.to_owned()
    } else {
        pose.replace('-', "").to_lowercase()
    }
}

/// The job's item as an entity definition the collectibles loader reads, with its files.
fn local_item(entity: &Value) -> Result<(Kind, Item), String> {
    let (kind, key) = if entity.get("data").is_some() {
        (Kind::Wearable, "data")
    } else if entity.get("emoteDataADR74").is_some() {
        (Kind::Emote, "emoteDataADR74")
    } else {
        return Err("entity: neither `data` (a wearable) nor `emoteDataADR74` (an emote)".into());
    };
    let mut data = entity[key].clone();
    let representations = data
        .get_mut("representations")
        .and_then(Value::as_array_mut)
        .filter(|r| !r.is_empty())
        .ok_or("entity: no representations")?;
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for representation in representations.iter_mut() {
        let contents = representation
            .get_mut("contents")
            .and_then(Value::as_array_mut)
            .ok_or("entity: a representation has no contents")?;
        let mut keys = Vec::new();
        for content in contents.iter() {
            let (Some(key), Some(url)) = (
                content
                    .get("key")
                    .and_then(Value::as_str)
                    .filter(|k| !k.is_empty()),
                content.get("url").and_then(Value::as_str),
            ) else {
                return Err("entity: a content is not {\"key\", \"url\"}".into());
            };
            let path = url::Url::parse(url)
                .ok()
                .filter(|u| u.scheme() == "file")
                .and_then(|u| u.to_file_path().ok())
                .ok_or_else(|| format!("entity: `{key}` is not a file:// url"))?;
            match files.iter().find(|(k, _)| k == key) {
                Some((_, known)) if *known != path => {
                    return Err(format!("entity: `{key}` names two files"));
                }
                Some(_) => (),
                None => files.push((key.to_owned(), path)),
            }
            keys.push(Value::String(key.to_owned()));
        }
        *contents = keys;
    }
    if data.get("tags").is_none() {
        data["tags"] = json!([]);
    }
    let mut metadata = json!({ "name": "item", "description": "", "thumbnail": "", "image": "" });
    metadata[key] = data;
    Ok((
        kind,
        Item::Local {
            definition: json!({ "content": [], "metadata": metadata }),
            files,
        },
    ))
}

/// A job line, checked; the error carries the job's id when the line has one.
fn parse_job(line: &str, out: &Path, default_deadline: Duration) -> Result<Job, (Value, String)> {
    let value: Value = serde_json::from_str(line).map_err(|e| (Value::Null, e.to_string()))?;
    let id = value.get("id").cloned().unwrap_or(Value::Null);
    let fail = |message: String| (id.clone(), message);
    let spec: JobSpec = serde_json::from_value(value).map_err(|e| fail(e.to_string()))?;
    if !valid_id(&spec.id) {
        return Err(fail(format!(
            "id `{}`: letters, digits, `.`, `_` and `-`",
            spec.id
        )));
    }
    let (kind, item) = match (&spec.entity, &spec.urn) {
        (Some(entity), None) => local_item(entity).map_err(fail)?,
        (None, Some(urn)) => {
            WearableUrn::new(urn).map_err(|_| fail(format!("urn `{urn}`")))?;
            (Kind::Wearable, Item::Published(urn.clone()))
        }
        _ => return Err(fail("give `entity` or `urn`, one of them".into())),
    };
    let mut shapes = Vec::new();
    for shape in &spec.body_shapes {
        let shape = match shape.as_str() {
            "male" => "male",
            "female" => "female",
            other => return Err(fail(format!("bodyShape `{other}`: male or female"))),
        };
        if !shapes.contains(&shape) {
            shapes.push(shape);
        }
    }
    if shapes.is_empty() {
        return Err(fail("bodyShapes is empty".into()));
    }
    let hide_body = match spec.view.as_deref().unwrap_or("avatar") {
        "avatar" => false,
        "wearable" if kind == Kind::Wearable => true,
        "wearable" => return Err(fail("an emote is drawn in the avatar view".into())),
        other => return Err(fail(format!("view `{other}`: avatar or wearable"))),
    };
    if spec.yaws.is_empty() || spec.yaws.iter().any(|y| !y.is_finite()) {
        return Err(fail("yaws: one or more finite angles".into()));
    }
    if kind == Kind::Emote && spec.pose.is_some() {
        return Err(fail("an emote plays itself: no pose".into()));
    }
    if let Some(pose) = &spec.pose {
        EmoteUrn::new(&pose_urn(pose)).map_err(|_| fail(format!("pose `{pose}`")))?;
    }
    let animated = kind == Kind::Emote || spec.pose.is_some();
    let times = match (spec.times, animated) {
        (None, true) => vec![Some(0.0)],
        (None, false) => vec![None],
        (Some(_), false) => return Err(fail("times need a pose or an emote".into())),
        (Some(times), true) => {
            if times.is_empty() || times.iter().any(|t| !(0.0..=1.0).contains(t)) {
                return Err(fail("times: one or more fractions from 0 to 1".into()));
            }
            times.into_iter().map(Some).collect()
        }
    };
    let skin = match &spec.skin {
        Some(skin) => Some(parse_hex(skin).ok_or_else(|| fail(format!("skin `{skin}`: rrggbb")))?),
        None => None,
    };
    let size = spec.size.unwrap_or(DEFAULT_SIZE);
    if !(1..=picture::MAX_SIDE).contains(&size) {
        return Err(fail(format!("size {size}: 1 to {}", picture::MAX_SIDE)));
    }
    Ok(Job {
        dir: out.join(&spec.id),
        id: spec.id,
        kind,
        item,
        shapes,
        hide_body,
        yaws: spec.yaws,
        pose: spec.pose,
        times,
        skin,
        size,
        deadline: spec
            .deadline_ms
            .map(Duration::from_millis)
            .unwrap_or(default_deadline),
    })
}

fn file_name(shape: &str, view: &str, pose: Option<&str>, yaw: f32, time: Option<f32>) -> String {
    // an urn's last segment names the pose without the colons
    let pose = pose
        .and_then(|p| p.rsplit(':').next())
        .map(|p| format!("-{p}"))
        .unwrap_or_default();
    let time = time.map(|t| format!("-t{t}")).unwrap_or_default();
    format!("{shape}-{view}{pose}-{yaw:03}{time}.png")
}

/// The opaque pixels' box in a square probe of `side` pixels: min x, min y, max x, max y.
fn opaque_box(rgba: &[u8], side: u32) -> Option<[u32; 4]> {
    let mut found: Option<[u32; 4]> = None;
    for (i, &alpha) in rgba.iter().skip(3).step_by(4).enumerate() {
        if alpha == 0 {
            continue;
        }
        let (x, y) = (i as u32 % side, i as u32 / side);
        let b = found.get_or_insert([x, y, x, y]);
        *b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
    }
    found
}

/// A probe's box in metres from its centre: along the camera's right, then its up.
fn box_metres(b: [u32; 4], side: u32, frame: f32) -> ([f32; 2], [f32; 2]) {
    let at = |px: u32| px as f32 / side as f32 * frame - frame / 2.0;
    ([at(b[0]), at(b[2] + 1)], [-at(b[3] + 1), -at(b[1])])
}

/// The centre and square frame that hold a subject measured from its front and its side: its
/// height, and across it the widest it can turn to (the circumradius of its footprint).
fn fit(
    front: ([f32; 2], [f32; 2]),
    side: ([f32; 2], [f32; 2]),
    probe_centre: Vec3,
    front_right: Vec3,
    side_right: Vec3,
) -> (Vec3, f32) {
    let mid = |r: [f32; 2]| (r[0] + r[1]) / 2.0;
    let (bottom, top) = (front.1[0].min(side.1[0]), front.1[1].max(side.1[1]));
    let centre = probe_centre
        + front_right * mid(front.0)
        + side_right * mid(side.0)
        + Vec3::Y * (bottom + top) / 2.0;
    let radius = 0.5 * Vec2::new(front.0[1] - front.0[0], side.0[1] - side.0[0]).length();
    let frame = ((top - bottom).max(2.0 * radius) * FIT_MARGIN).max(MIN_FIT_FRAME);
    (centre, frame)
}

/// Whether a subject's fit lies inside the avatar view's default frame.
fn within_avatar_frame(centre: Vec3, frame: f32) -> bool {
    let half = frame / 2.0;
    centre.xz().length() + half <= AVATAR_FRAME / 2.0
        && centre.y - half >= AVATAR_CENTRE_Y - AVATAR_FRAME / 2.0
        && centre.y + half <= AVATAR_CENTRE_Y + AVATAR_FRAME / 2.0
}

fn eye(centre: Vec3, yaw_degrees: f32) -> Transform {
    let eye =
        centre + Quat::from_rotation_y(yaw_degrees.to_radians()) * Vec3::NEG_Z * CAMERA_DISTANCE;
    Transform::from_translation(eye).looking_at(centre, Vec3::Y)
}

fn print_result(value: &Value) {
    println!("{value}");
}

fn usage(message: &str) -> AppExit {
    eprintln!("item_render: {message}");
    AppExit::from_code(EXIT_BAD_INPUT)
}

#[derive(Resource)]
struct Settings {
    out: PathBuf,
    settle_frames: u32,
    max_frames: u32,
    default_deadline: Duration,
    one_shot: bool,
}

#[derive(Resource)]
/// Job lines, or why a line could not be read as one.
struct Inbox(Mutex<Receiver<Result<String, String>>>);

/// The exit of a `--job` run, set by its result; `--serve` exits 0.
#[derive(Resource, Default)]
struct ExitWith(u8);

#[derive(Default)]
struct Readbacks(Arc<Mutex<Vec<(usize, Result<Vec<u8>, String>)>>>);

enum Stage {
    Load,
    Hold { time: usize, until: u32 },
    Arm { time: usize },
    Probe { asked_at: u32 },
    Capture { time: usize, asked_at: u32 },
}

struct Shot {
    yaw: f32,
    camera: Entity,
    target: Handle<Image>,
}

/// The body shape being drawn.
struct Unit {
    shape: &'static str,
    booth: BoothInstance,
    shots: Vec<Shot>,
    probes: Vec<(Entity, Handle<Image>, Transform)>,
    probed: bool,
    stage: Stage,
    readbacks: Readbacks,
}

impl Unit {
    fn cameras(&self, probes: bool) -> Vec<Entity> {
        if probes {
            self.probes.iter().map(|(camera, ..)| *camera).collect()
        } else {
            self.shots.iter().map(|shot| shot.camera).collect()
        }
    }
}

#[derive(Resource)]
struct Active {
    job: Job,
    started: Instant,
    started_frame: u32,
    item_urn: String,
    next_shape: usize,
    unit: Option<Unit>,
    files: Vec<Value>,
}

/// Registers the job's local files and points a urn of its own at them.
fn register_item(
    job: &Job,
    seq: u64,
    ipfs: &ipfs::IpfsResource,
    wearables: &mut Collectibles<Wearable>,
    emotes: &mut Collectibles<Emote>,
) -> Result<String, Failure> {
    let (definition, files) = match &job.item {
        Item::Published(urn) => return Ok(urn.clone()),
        Item::Local { definition, files } => (definition, files),
    };
    let urn = match job.kind {
        Kind::Wearable => format!("urn:decentraland:off-chain:base-avatars:item-render-{seq}"),
        Kind::Emote => format!("urn:decentraland:off-chain:base-emotes:item-render-{seq}"),
    };
    let mut definition = definition.clone();
    definition["id"] = json!(urn);
    definition["pointers"] = json!([urn]);
    definition["metadata"]["id"] = json!(urn);
    let definition_path = job.dir.join("entity.json");
    std::fs::write(&definition_path, definition.to_string())
        .map_err(|e| Failure::retry(format!("{}: {e}", definition_path.display())))?;

    let mut content = Vec::new();
    let mut roots = HashSet::new();
    let mut local = |path: &Path| -> Result<String, Failure> {
        let canonical = std::fs::canonicalize(path)
            .map_err(|e| Failure::input(format!("{}: {e}", path.display())))?;
        if !canonical.is_file() {
            return Err(Failure::input(format!("{}: not a file", path.display())));
        }
        roots.insert(canonical.parent().unwrap_or(Path::new("/")).to_path_buf());
        url::Url::from_file_path(&canonical)
            .map(String::from)
            .map_err(|()| Failure::input(format!("{}: not an absolute path", path.display())))
    };
    for (key, path) in files {
        content.push((key.clone(), local(path)?));
    }
    let definition_url = local(&definition_path)?;
    for data in [false, true] {
        content.push((
            format!("collectible.{}", extension(job.kind, data)),
            definition_url.clone(),
        ));
    }
    for root in roots {
        ipfs.add_allowed_file_root(root);
    }
    let id = format!("item-render-{seq}");
    ipfs.add_collection(
        id.clone(),
        ipfs::ContentMap::from_content(content),
        Some(ipfs::IpfsModifier {
            base_url: Some(String::new()),
        }),
        None,
    );
    match job.kind {
        Kind::Wearable => wearables.insert_inline(WearableUrn::new(&urn).unwrap(), id),
        Kind::Emote => emotes.insert_inline(EmoteUrn::new(&urn).unwrap(), id),
    }
    Ok(urn)
}

fn extension(kind: Kind, data: bool) -> &'static str {
    match (kind, data) {
        (Kind::Wearable, false) => Wearable::extension(),
        (Kind::Wearable, true) => Wearable::data_extension(),
        (Kind::Emote, false) => Emote::extension(),
        (Kind::Emote, true) => Emote::data_extension(),
    }
}

fn main() -> AppExit {
    let mut args = pico_args::Arguments::from_env();
    let job_path: Option<PathBuf> = args.opt_value_from_str("--job").ok().flatten();
    let serve = args.contains("--serve");
    let out: Option<PathBuf> = args.opt_value_from_str("--out").ok().flatten();
    let realm: Option<String> = args.opt_value_from_str("--realm").ok().flatten();
    let settle_frames: u32 = args.value_from_str("--settle-frames").unwrap_or(120);
    let max_frames: u32 = args.value_from_str("--max-frames").unwrap_or(3600);
    let timeout_ms: u64 = args
        .value_from_str("--job-timeout-ms")
        .unwrap_or(DEFAULT_TIMEOUT_MS);
    let rest = args.finish();
    if !rest.is_empty() {
        return usage(&format!("unexpected arguments {rest:?}"));
    }
    if serve == job_path.is_some() {
        return usage("give --job <job.json> or --serve, one of them");
    }
    let Some(out) = out else {
        return usage("--out <dir> is required");
    };
    let Some(realm) = realm
        .or_else(|| std::env::var("DCL_PEER_BASE").ok())
        .map(|r| r.trim_end_matches('/').to_owned())
        .filter(|r| !r.is_empty())
    else {
        return usage("--realm <catalyst root> or DCL_PEER_BASE is required");
    };
    if let Err(e) = std::fs::create_dir_all(&out) {
        return usage(&format!("{}: {e}", out.display()));
    }
    // base wearables resolve on the Catalyst service, not the realm: point both at one node
    if let Err(e) = common::base_domain::set_services([(
        common::base_domain::Service::Catalyst,
        realm.as_str(),
    )]) {
        return usage(&e.to_string());
    }

    let (sender, receiver) = std::sync::mpsc::channel();
    match &job_path {
        Some(path) => match std::fs::read_to_string(path) {
            Ok(text) => {
                let _ = sender.send(Ok(text));
                drop(sender);
            }
            Err(e) => return usage(&format!("{}: {e}", path.display())),
        },
        None => {
            std::thread::spawn(move || {
                for line in std::io::stdin().lock().split(b'\n') {
                    let Ok(line) = line else { break };
                    let line =
                        String::from_utf8(line).map_err(|_| "the job is not UTF-8".to_owned());
                    if line.as_ref().is_ok_and(|line| line.trim().is_empty()) {
                        continue;
                    }
                    if sender.send(line).is_err() {
                        break;
                    }
                }
            });
        }
    }

    if let Err(error) = init_runtime() {
        eprintln!("item_render: failed to start the scene runtime: {error:#}");
        return AppExit::from_code(EXIT_FAILED);
    }
    let base_config: AppConfig = serialized_app_config();
    let final_config = AppConfig {
        graphics: GraphicsSettings {
            vsync: false,
            log_fps: false,
            fps_target: common::structs::UNCAPPED_FPS,
            spring_bones: true,
            ..base_config.graphics
        },
        scene_imposter_bake: SceneImposterBake::Off,
        // a negative distance turns loading by position and by ring off; `no_scenes` ends the
        // process if a scene still spawns, so none runs beside a hostile item
        scene_load_distance: -1.0,
        scene_unload_extra_distance: 0.0,
        ..base_config
    };
    let mut app = offline_app_with_comms(
        final_config,
        &realm,
        realm.clone(),
        comms::LocalSceneCommsPlugin,
    );
    pin_to_content_maps(app.world().resource::<ipfs::IpfsResource>());
    picture::add_avatar_plugins(&mut app);
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
        FRAME_SECONDS,
    )));
    app.insert_resource(Settings {
        out,
        settle_frames,
        max_frames,
        default_deadline: Duration::from_millis(timeout_ms),
        one_shot: job_path.is_some(),
    });
    app.insert_resource(Inbox(Mutex::new(receiver)));
    app.init_resource::<ExitWith>();
    // spring bones simulate only for avatars in front of a primary camera
    app.world_mut().spawn((
        PrimaryCamera::default(),
        eye(Vec3::Y * AVATAR_CENTRE_Y, 0.0),
    ));
    log_panics::init();
    app.add_systems(
        Update,
        (no_scenes, take_job, drive, hide_body_meshes, pace).chain(),
    );
    app.run()
}

/// A glTF's uri missing from the item's content map is not fetched as a url or a file of its own.
fn pin_to_content_maps(ipfs: &ipfs::IpfsIo) {
    ipfs.require_scene_content_map();
}

fn no_scenes(scenes: Query<&SceneHash>, mut exit: EventWriter<AppExit>) {
    if let Some(SceneHash(hash)) = scenes.iter().next() {
        eprintln!("item_render: scene {hash} spawned; stopping");
        exit.write(AppExit::from_code(EXIT_FAILED));
    }
}

#[derive(SystemParam)]
struct Registry<'w> {
    ipfs: Res<'w, ipfs::IpfsResource>,
    wearables: ResMut<'w, Collectibles<Wearable>>,
    emotes: ResMut<'w, Collectibles<Emote>>,
}

#[allow(clippy::too_many_arguments)]
fn take_job(
    mut commands: Commands,
    active: Option<Res<Active>>,
    inbox: Res<Inbox>,
    settings: Res<Settings>,
    mut registry: Registry,
    frame: Res<FrameCount>,
    mut exit_with: ResMut<ExitWith>,
    mut exit: EventWriter<AppExit>,
    mut seq: Local<u64>,
) {
    if active.is_some() {
        return;
    }
    let line = match inbox.0.lock_ignore_poison().try_recv() {
        Ok(line) => line,
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => {
            exit.write(if !settings.one_shot || exit_with.0 == 0 {
                AppExit::Success
            } else {
                AppExit::from_code(exit_with.0)
            });
            return;
        }
    };
    let started = Instant::now();
    let job = match line
        .map_err(|error| (Value::Null, error))
        .and_then(|line| parse_job(&line, &settings.out, settings.default_deadline))
    {
        Ok(job) => job,
        Err((id, error)) => {
            eprintln!("item_render: bad job: {error}");
            print_result(
                &json!({"id": id, "ok": false, "error": error, "retryable": false, "ms": 0, "frames": 0}),
            );
            exit_with.0 = EXIT_BAD_INPUT;
            return;
        }
    };
    let failed = |exit_with: &mut ExitWith, job: &Job, failure: Failure| {
        print_result(
            &json!({"id": job.id, "ok": false, "error": failure.message, "retryable": failure.retryable, "ms": 0, "frames": 0}),
        );
        exit_with.0 = if failure.retryable {
            EXIT_FAILED
        } else {
            EXIT_BAD_INPUT
        };
    };
    if let Err(e) = std::fs::create_dir_all(&job.dir) {
        failed(
            &mut exit_with,
            &job,
            Failure::retry(format!("{}: {e}", job.dir.display())),
        );
        return;
    }
    *seq += 1;
    let item_urn = match register_item(
        &job,
        *seq,
        &registry.ipfs,
        &mut registry.wearables,
        &mut registry.emotes,
    ) {
        Ok(urn) => urn,
        Err(failure) => {
            failed(&mut exit_with, &job, failure);
            return;
        }
    };
    commands.insert_resource(Active {
        job,
        started,
        started_frame: frame.0,
        item_urn,
        next_shape: 0,
        unit: None,
        files: Vec::new(),
    });
}

/// Runs frames uncapped only while a job is active; the scene loop's limiter sleeps the rest.
fn pace(active: Option<Res<Active>>, mut config: ResMut<AppConfig>) {
    let fps = if active.is_some() {
        common::structs::UNCAPPED_FPS
    } else {
        IDLE_FPS
    };
    // the scene loop reads the target every frame; systems that react to a changed config
    // (settings, caches) must not see a pacing change
    if config.graphics.fps_target != fps {
        config.bypass_change_detection().graphics.fps_target = fps;
    }
}

#[derive(SystemParam)]
struct Loaders<'w, 's> {
    wearables: CollectibleManager<'w, 's, Wearable>,
    emotes: CollectibleManager<'w, 's, Emote>,
    gltfs: Res<'w, Assets<Gltf>>,
    clips: Res<'w, Assets<AnimationClip>>,
    server: Res<'w, AssetServer>,
    analytics: EventReader<'w, 's, RuntimeAnalytics>,
}

#[derive(SystemParam)]
struct Avatars<'w, 's> {
    builds: Query<
        'w,
        's,
        (
            &'static ChildOf,
            Has<AvatarProcessed>,
            Option<&'static AvatarFailedImages>,
        ),
        With<AvatarDefinition>,
    >,
    failures: Query<'w, 's, &'static AvatarLoadFailures>,
    frozen: Query<'w, 's, &'static FrozenPoseFailed>,
    controls: Query<'w, 's, &'static mut EmoteControl>,
}

#[derive(SystemParam)]
struct Stage3d<'w, 's> {
    booth: PhotoBooth<'w, 's>,
    cameras: Query<
        'w,
        's,
        (
            &'static mut Camera,
            &'static mut Transform,
            &'static mut Projection,
        ),
    >,
    config: Res<'w, AppConfig>,
}

#[allow(clippy::too_many_arguments)]
fn drive(
    mut commands: Commands,
    active: Option<ResMut<Active>>,
    settings: Res<Settings>,
    frame: Res<FrameCount>,
    mut loaders: Loaders,
    mut avatars: Avatars,
    mut stage3d: Stage3d,
    mut exit_with: ResMut<ExitWith>,
) {
    // the catalogue's answers are read every frame, so a failure is never one of an earlier job
    let catalogue_failed = loaders
        .analytics
        .read()
        .filter(|event| {
            matches!(
                event,
                RuntimeAnalytics::AvatarAttachmentRetrieved { success: false, .. }
            )
        })
        .count()
        > 0;
    let Some(mut active) = active else {
        return;
    };
    let active = &mut *active;
    let outcome = step(
        &mut commands,
        active,
        &settings,
        frame.0,
        catalogue_failed,
        &mut loaders,
        &mut avatars,
        &mut stage3d,
    );
    if matches!(outcome, Ok(false)) {
        return;
    }
    if let Some(unit) = active.unit.take() {
        end_unit(&mut commands, unit);
    }
    let ms = active.started.elapsed().as_millis() as u64;
    let frames = frame.0 - active.started_frame;
    match outcome {
        Ok(_) => {
            eprintln!(
                "item_render: {} drew {} pictures in {ms} ms, {frames} frames",
                active.job.id,
                active.files.len()
            );
            print_result(
                &json!({"id": active.job.id, "ok": true, "files": active.files, "ms": ms, "frames": frames}),
            );
            exit_with.0 = 0;
        }
        Err(failure) => {
            eprintln!("item_render: {} failed: {}", active.job.id, failure.message);
            print_result(
                &json!({"id": active.job.id, "ok": false, "error": failure.message, "retryable": failure.retryable, "ms": ms, "frames": frames}),
            );
            exit_with.0 = if failure.retryable {
                EXIT_FAILED
            } else {
                EXIT_BAD_INPUT
            };
        }
    }
    commands.remove_resource::<Active>();
}

fn end_unit(commands: &mut Commands, unit: Unit) {
    for shot in &unit.shots {
        commands.entity(shot.camera).despawn();
    }
    for (camera, ..) in &unit.probes {
        commands.entity(*camera).despawn();
    }
    commands.entity(unit.booth.camera).despawn();
    // the booth's avatar goes once its last handle drops (`clean_booths`)
}

/// One frame of the job: `Ok(true)` once every picture is written.
#[allow(clippy::too_many_arguments)]
fn step(
    commands: &mut Commands,
    active: &mut Active,
    settings: &Settings,
    frame: u32,
    catalogue_failed: bool,
    loaders: &mut Loaders,
    avatars: &mut Avatars,
    stage3d: &mut Stage3d,
) -> Result<bool, Failure> {
    if catalogue_failed {
        return Err(Failure::retry(
            "the realm did not answer for the avatar's wearables or emotes",
        ));
    }
    if active.started.elapsed() > active.job.deadline {
        return Err(Failure::retry(format!(
            "not done within {} ms",
            active.job.deadline.as_millis()
        )));
    }
    if frame - active.started_frame > settings.max_frames {
        return Err(Failure::retry(format!(
            "not done within {} frames",
            settings.max_frames
        )));
    }

    let Active {
        job,
        item_urn,
        next_shape,
        unit: slot,
        files,
        ..
    } = active;
    let Some(unit) = slot.as_mut() else {
        let Some(&shape) = job.shapes.get(*next_shape) else {
            return Ok(true);
        };
        *next_shape += 1;
        *slot = Some(start_unit(commands, job, item_urn, shape, stage3d));
        return Ok(false);
    };
    // the engine keys a builtin emote's representations by the lowercase urn
    let body = body_urn(unit.shape).to_lowercase();
    let body = body.as_str();
    let avatar = *unit.booth.avatar;

    if let Ok(FrozenPoseFailed(reason)) = avatars.frozen.get(avatar) {
        return Err(Failure::retry(format!("no standing pose: {reason}")));
    }
    failed_files(avatars, avatar)?;

    match unit.stage {
        Stage::Load => {
            if !item_ready(job, item_urn, body, loaders)? {
                return Ok(false);
            }
            let built = avatars
                .builds
                .iter()
                .any(|(parent, processed, _)| parent.parent() == avatar && processed);
            if !built {
                return Ok(false);
            }
            if let Some(urn) = played_urn(job, item_urn) {
                if !emote_ready(&urn, body, job.kind == Kind::Emote, loaders)? {
                    return Ok(false);
                }
                let duration = avatars
                    .controls
                    .get(avatar)
                    .map(|c| c.duration)
                    .unwrap_or(0.0);
                if duration <= 0.0 {
                    return Ok(false);
                }
            }
            seek(avatars, avatar, job.times[0]);
            unit.stage = Stage::Hold {
                time: 0,
                until: frame + settings.settle_frames,
            };
        }
        Stage::Hold { time, until } => {
            if frame < until {
                return Ok(false);
            }
            // a camera draws nothing on the first frame it is active
            for camera in unit.cameras(!unit.probed) {
                if let Ok((mut camera, ..)) = stage3d.cameras.get_mut(camera) {
                    camera.is_active = true;
                }
            }
            unit.stage = Stage::Arm { time };
        }
        Stage::Arm { time } => {
            let probe = !unit.probed;
            let targets: Vec<Handle<Image>> = if probe {
                unit.probes.iter().map(|(_, t, _)| t.clone()).collect()
            } else {
                unit.shots.iter().map(|s| s.target.clone()).collect()
            };
            request(commands, &unit.readbacks, &targets);
            unit.stage = if probe {
                Stage::Probe { asked_at: frame }
            } else {
                Stage::Capture {
                    time,
                    asked_at: frame,
                }
            };
        }
        Stage::Probe { asked_at } => {
            let Some(renders) =
                take_readbacks(&unit.readbacks, unit.probes.len(), asked_at, frame)?
            else {
                return Ok(false);
            };
            let mut measured = Vec::new();
            for (ix, render) in renders.iter().enumerate() {
                let (camera, _, transform) = &unit.probes[ix];
                if let Ok((mut camera, ..)) = stage3d.cameras.get_mut(*camera) {
                    camera.is_active = false;
                }
                measured.push(
                    opaque_box(render, PROBE_SIDE)
                        .map(|b| (box_metres(b, PROBE_SIDE, PROBE_FRAME), transform.right())),
                );
            }
            let (centre, frame_size) = match (&measured[0], &measured[1]) {
                (Some((front, front_right)), Some((side, side_right))) => {
                    let (centre, size) = fit(
                        *front,
                        *side,
                        Vec3::Y * PROBE_CENTRE_Y,
                        **front_right,
                        **side_right,
                    );
                    if job.hide_body || !within_avatar_frame(centre, size) {
                        (centre, size)
                    } else {
                        (Vec3::Y * AVATAR_CENTRE_Y, AVATAR_FRAME)
                    }
                }
                _ if job.hide_body => {
                    return Err(Failure::input("the item draws nothing on its own"));
                }
                _ => (Vec3::Y * AVATAR_CENTRE_Y, AVATAR_FRAME),
            };
            for shot in &unit.shots {
                if let Ok((_, mut transform, mut projection)) = stage3d.cameras.get_mut(shot.camera)
                {
                    *transform = eye(centre, shot.yaw);
                    *projection = picture::ortho(frame_size, CAMERA_DISTANCE, DEPTH_HALF_RANGE);
                }
            }
            unit.probed = true;
            // the cameras' new transforms propagate this frame and render the next
            unit.stage = Stage::Hold {
                time: 0,
                until: frame + 1,
            };
        }
        Stage::Capture { time, asked_at } => {
            let Some(renders) = take_readbacks(&unit.readbacks, unit.shots.len(), asked_at, frame)?
            else {
                return Ok(false);
            };
            let view = if job.hide_body { "wearable" } else { "avatar" };
            let moment = job.times[time];
            for (shot, render) in unit.shots.iter().zip(renders) {
                if let Ok((mut camera, ..)) = stage3d.cameras.get_mut(shot.camera) {
                    camera.is_active = false;
                }
                let path = job.dir.join(file_name(
                    unit.shape,
                    view,
                    job.pose.as_deref(),
                    shot.yaw,
                    moment,
                ));
                let opaque = save_picture(&render, job.size, &path)?;
                if job.hide_body && opaque == 0 {
                    return Err(Failure::input(format!(
                        "the item draws nothing on its own at yaw {}",
                        shot.yaw
                    )));
                }
                let mut file = json!({
                    "path": path.display().to_string(),
                    "bodyShape": unit.shape,
                    "yaw": shot.yaw,
                    "opaquePixels": opaque,
                });
                if let Some(moment) = moment {
                    file["time"] = json!(moment);
                }
                files.push(file);
            }
            if let Some(&next) = job.times.get(time + 1) {
                seek(avatars, avatar, next);
                unit.stage = Stage::Hold {
                    time: time + 1,
                    until: frame + settings.settle_frames,
                };
            } else if let Some(unit) = slot.take() {
                end_unit(commands, unit);
            }
        }
    }
    Ok(false)
}

/// The emote the avatar plays: the item when it is an emote, else the pose.
fn played_urn(job: &Job, item_urn: &str) -> Option<String> {
    match job.kind {
        Kind::Emote => Some(item_urn.to_owned()),
        Kind::Wearable => job.pose.as_deref().map(pose_urn),
    }
}

fn start_unit(
    commands: &mut Commands,
    job: &Job,
    item_urn: &str,
    shape: &'static str,
    stage3d: &mut Stage3d,
) -> Unit {
    let wearables = match job.kind {
        Kind::Wearable => vec![item_urn.to_owned()],
        Kind::Emote => Vec::new(),
    };
    let mut avatar = json!({ "bodyShape": body_urn(shape), "wearables": wearables });
    if let Some([r, g, b]) = job.skin {
        avatar["skin"] = json!({ "color": { "r": r, "g": g, "b": b } });
    }
    let wire: AvatarWireFormat =
        serde_json::from_value(avatar).expect("the avatar json is well formed");
    let shape_of = AvatarShape::from(&UserProfile {
        content: SerializedProfile {
            eth_address: "item-render".to_owned(),
            avatar: wire,
            ..Default::default()
        },
        ..Default::default()
    });
    let layer = RenderLayers::layer(LAYER);
    let placeholder = Extent3d {
        width: 16,
        height: 16,
        depth_or_array_layers: 1,
    };
    let mut booth = stage3d
        .booth
        .spawn_booth(layer.clone(), shape_of, placeholder);
    match played_urn(job, item_urn) {
        Some(urn) => {
            commands.entity(*booth.avatar).insert((
                EmoteCommand {
                    urn,
                    timestamp: 1,
                    r#loop: false,
                    mask: EmoteMask::FullBody,
                },
                EmoteControl {
                    paused: true,
                    seek: Some(0.0),
                    ..default()
                },
            ));
        }
        None => booth = booth.frozen(commands),
    }
    if let Ok((mut camera, ..)) = stage3d.cameras.get_mut(booth.camera) {
        camera.is_active = false;
    }

    let ambient = texture_camera::layer_ambient_brightness(
        Some(picture::AMBIENT_OVERRIDE),
        1.0,
        stage3d.config.graphics.ambient_brightness,
    );
    let camera =
        |commands: &mut Commands, target: Handle<Image>, transform: Transform, frame: f32| {
            commands
                .spawn((
                    Camera3d::default(),
                    Camera {
                        hdr: true,
                        is_active: false,
                        clear_color: ClearColorConfig::Custom(Color::NONE),
                        target: RenderTarget::Image(target.into()),
                        ..default()
                    },
                    picture::ortho(frame, CAMERA_DISTANCE, DEPTH_HALF_RANGE),
                    default_camera_components(),
                    AmbientLight {
                        color: Color::WHITE,
                        brightness: ambient,
                        affects_lightmapped_meshes: false,
                    },
                    layer.clone(),
                    transform,
                ))
                .id()
        };
    let factor = picture::supersample_factor(job.size, job.size);
    let shots = job
        .yaws
        .iter()
        .map(|&yaw| {
            let target = picture::target_image(
                &mut stage3d.booth.images,
                job.size * factor,
                job.size * factor,
            );
            Shot {
                yaw,
                camera: camera(
                    commands,
                    target.clone(),
                    eye(Vec3::Y * AVATAR_CENTRE_Y, yaw),
                    AVATAR_FRAME,
                ),
                target,
            }
        })
        .collect();
    let probes = [0.0, 90.0]
        .into_iter()
        .map(|yaw| {
            let target = picture::target_image(&mut stage3d.booth.images, PROBE_SIDE, PROBE_SIDE);
            let transform = eye(Vec3::Y * PROBE_CENTRE_Y, yaw);
            (
                camera(commands, target.clone(), transform, PROBE_FRAME),
                target,
                transform,
            )
        })
        .collect();
    Unit {
        shape,
        booth,
        shots,
        probes,
        probed: false,
        stage: Stage::Load,
        readbacks: Readbacks::default(),
    }
}

/// Reads `targets` back after this frame renders them.
fn request(commands: &mut Commands, readbacks: &Readbacks, targets: &[Handle<Image>]) {
    readbacks.0.lock_ignore_poison().clear();
    for (ix, target) in targets.iter().enumerate() {
        let sink = readbacks.0.clone();
        commands.spawn(Screenshot::image(target.clone())).observe(
            move |mut trigger: Trigger<ScreenshotCaptured>| {
                let image = std::mem::take(&mut trigger.0);
                let (w, h) = (
                    image.texture_descriptor.size.width,
                    image.texture_descriptor.size.height,
                );
                let data = image
                    .data
                    .filter(|data| data.len() == w as usize * h as usize * 4)
                    .ok_or_else(|| "no image data".to_owned());
                sink.lock_ignore_poison().push((ix, data));
            },
        );
    }
}

/// The renders in camera order once all `count` are back.
fn take_readbacks(
    readbacks: &Readbacks,
    count: usize,
    asked_at: u32,
    frame: u32,
) -> Result<Option<Vec<Vec<u8>>>, Failure> {
    let mut back = readbacks.0.lock_ignore_poison();
    if back.len() < count {
        if frame > asked_at + READBACK_FRAMES {
            return Err(Failure::retry("pictures not read back"));
        }
        return Ok(None);
    }
    let mut renders = vec![Vec::new(); count];
    for (ix, result) in back.drain(..) {
        renders[ix] = result.map_err(Failure::retry)?;
    }
    Ok(Some(renders))
}

/// Writes the picture of a render and counts its opaque pixels.
fn save_picture(render: &[u8], size: u32, path: &Path) -> Result<usize, Failure> {
    let factor = picture::supersample_factor(size, size);
    let side = size * factor;
    let rgba = picture::picture_from_render(render, (side, side), (size, size));
    let picture = image::RgbaImage::from_raw(size, size, rgba)
        .ok_or_else(|| Failure::retry(format!("{}: no image data", path.display())))?;
    let opaque = picture.pixels().filter(|p| p[3] > 0).count();
    picture::save_png(picture, path)
        .map_err(|e| Failure::retry(format!("{}: {e}", path.display())))?;
    Ok(opaque)
}

fn seek(avatars: &mut Avatars, avatar: Entity, moment: Option<f32>) {
    let (Some(fraction), Ok(mut control)) = (moment, avatars.controls.get_mut(avatar)) else {
        return;
    };
    // a one-shot clip at its very end has finished and gives way to the idle
    let end = (control.duration - 1e-3).max(0.0);
    control.paused = true;
    control.seek = Some((fraction * control.duration).min(end));
}

/// What the engine left out of the avatar because it failed to load: a failure the item's or
/// the node's, retryable when every file may pass on another run.
fn failed_files(avatars: &Avatars, avatar: Entity) -> Result<(), Failure> {
    let files = avatars.failures.get(avatar).ok();
    let images: Vec<&AvatarFailedImages> = avatars
        .builds
        .iter()
        .filter(|(parent, ..)| parent.parent() == avatar)
        .flat_map(|(_, _, images)| images)
        .collect();
    let failed: Vec<String> = files
        .map(AvatarLoadFailures::sorted)
        .into_iter()
        .flatten()
        .flatten()
        .chain(images.iter().flat_map(|i| i.paths.iter().cloned()))
        .collect();
    if failed.is_empty() {
        return Ok(());
    }
    let definitive = files.is_some_and(AvatarLoadFailures::definitive)
        || images.iter().any(|images| images.definitive);
    let message = format!("failed to load: {}", failed.join(", "));
    Err(if definitive {
        Failure::input(message)
    } else {
        Failure::retry(message)
    })
}

/// Whether the item has resolved with a model for the body. The engine leaves out a missing or
/// unfit wearable without counting it as a failure, so the item is checked itself.
fn item_ready(job: &Job, urn: &str, body: &str, loaders: &mut Loaders) -> Result<bool, Failure> {
    if job.kind == Kind::Emote {
        return Ok(true);
    }
    let parsed = WearableUrn::new(urn).map_err(|_| Failure::input(format!("urn {urn}")))?;
    match loaders.wearables.get_representation(&parsed, body) {
        Ok(item) if item.model.is_some() => Ok(true),
        Ok(_) => Err(Failure::input("the item has no model")),
        Err(error) => collectible_error(error, "the item", body, true),
    }
}

/// Whether the emote the avatar plays has its clip; `own` when it is the job's item.
fn emote_ready(urn: &str, body: &str, own: bool, loaders: &mut Loaders) -> Result<bool, Failure> {
    let what = if own {
        "the emote".to_owned()
    } else {
        format!("the pose {urn}")
    };
    let parsed = EmoteUrn::new(urn).map_err(|_| Failure::input(format!("emote urn {urn}")))?;
    let emote = match loaders.emotes.get_representation(&parsed, body) {
        Ok(emote) => emote.clone(),
        Err(error) => return collectible_error(error, &what, body, own),
    };
    if emote.load_failed(&loaders.server) {
        return Err(if own {
            Failure::input(format!("{what} does not load"))
        } else {
            Failure::retry(format!("{what} does not load"))
        });
    }
    match emote.avatar_animation(&loaders.gltfs) {
        Ok(Some(clip)) => clip_ready(
            loaders.clips.get(clip.id()).map(AnimationClip::duration),
            &what,
            own,
        ),
        Ok(None) => Err(Failure::input(format!("{what} has no avatar animation"))),
        Err(_) => Ok(false),
    }
}

/// A clip not loaded yet is waited for; one loaded with no length never plays, so the frames
/// that seek through it would never come.
fn clip_ready(duration: Option<f32>, what: &str, own: bool) -> Result<bool, Failure> {
    match duration {
        None => Ok(false),
        Some(duration) if duration > 0.0 => Ok(true),
        Some(_) if own => Err(Failure::input(format!("{what} has no length"))),
        Some(_) => Err(Failure::retry(format!("{what} has no length"))),
    }
}

/// A collectible that did not resolve: the job's fault for its own item, else the node's.
fn collectible_error(
    error: CollectibleError,
    what: &str,
    body: &str,
    own: bool,
) -> Result<bool, Failure> {
    let failure = |message: String, input: bool| {
        if input {
            Failure::input(message)
        } else {
            Failure::retry(message)
        }
    };
    match error {
        CollectibleError::Loading => Ok(false),
        CollectibleError::Missing => Err(failure(format!("{what} is not found"), own)),
        CollectibleError::NoRepresentation => Err(failure(
            format!("{what} has no representation for {body}"),
            own,
        )),
        CollectibleError::Failed { may_pass } => {
            Err(failure(format!("{what} did not load"), own && !may_pass))
        }
    }
}

/// In the wearable view the item floats on its own: the body is hidden.
fn hide_body_meshes(
    active: Option<Res<Active>>,
    children: Query<&Children>,
    mut bodies: Query<&mut Visibility, With<AvatarBodyMesh>>,
) {
    let Some(active) = active else {
        return;
    };
    let (true, Some(unit)) = (active.job.hide_body, &active.unit) else {
        return;
    };
    for entity in children.iter_descendants(*unit.booth.avatar) {
        if let Ok(mut visibility) = bodies.get_mut(entity) {
            visibility.set_if_neq(Visibility::Hidden);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(line: &str) -> Result<Job, (Value, String)> {
        parse_job(line, Path::new("/out"), Duration::from_secs(1))
    }

    const ENTITY: &str = r#"{"data": {"category": "upper_body", "hides": [], "replaces": [],
        "representations": [{"bodyShapes": ["urn:decentraland:off-chain:base-avatars:BaseMale"],
        "mainFile": "male/a.glb", "contents": [{"key": "male/a.glb", "url": "file:///items/male/a%20b.glb"}],
        "overrideHides": [], "overrideReplaces": []}]}}"#;

    #[test]
    fn a_local_wearable_becomes_an_entity_definition_with_its_files() {
        let job = job(&format!(
            r#"{{"id": "j-1", "entity": {ENTITY}, "bodyShapes": ["male", "female", "male"], "yaws": [0, 90]}}"#
        ))
        .unwrap();
        assert_eq!(job.dir, Path::new("/out/j-1"));
        assert_eq!(job.kind, Kind::Wearable);
        assert_eq!(job.shapes, ["male", "female"]);
        assert!(!job.hide_body);
        assert_eq!(job.times, [None]);
        assert_eq!(job.size, 512);
        let Item::Local { definition, files } = job.item else {
            panic!("a local item");
        };
        assert_eq!(
            files,
            [(
                "male/a.glb".to_owned(),
                PathBuf::from("/items/male/a b.glb")
            )]
        );
        let representation = &definition["metadata"]["data"]["representations"][0];
        assert_eq!(representation["contents"], json!(["male/a.glb"]));
        assert_eq!(definition["metadata"]["data"]["category"], "upper_body");
    }

    #[test]
    fn an_emote_samples_its_length_and_a_pose_needs_times_to_mean_anything() {
        let emote = r#"{"emoteDataADR74": {"category": "dance", "loop": false, "representations": [
            {"bodyShapes": [], "mainFile": "e.glb", "contents": [{"key": "e.glb", "url": "file:///e/e.glb"}]}]}}"#;
        let job = job(&format!(
            r#"{{"id": "e", "entity": {emote}, "bodyShapes": ["female"], "yaws": [0], "times": [0, 0.5, 1]}}"#
        ))
        .unwrap();
        assert_eq!(job.kind, Kind::Emote);
        assert_eq!(job.times, [Some(0.0), Some(0.5), Some(1.0)]);

        let posed = self::job(&format!(
            r#"{{"id": "p", "entity": {ENTITY}, "bodyShapes": ["male"], "yaws": [0], "pose": "fist-pump"}}"#
        ))
        .unwrap();
        assert_eq!(posed.times, [Some(0.0)]);
        assert_eq!(pose_urn("fist-pump"), "fistpump");
        assert_eq!(pose_urn("head-explode"), "headexplode");
        assert_eq!(
            pose_urn("urn:decentraland:off-chain:base-emotes:wave"),
            "urn:decentraland:off-chain:base-emotes:wave"
        );
    }

    #[test]
    fn a_bad_job_names_its_id_and_what_is_wrong() {
        let bad = |line: &str| job(line).unwrap_err();
        assert_eq!(bad("not json").0, Value::Null);
        let (id, error) = bad(r#"{"id": "x", "urn": "nope", "bodyShapes": ["male"], "yaws": [0]}"#);
        assert_eq!(id, json!("x"));
        assert!(error.contains("urn"), "{error}");
        for (line, needle) in [
            (
                r#"{"id": "../x", "urn": "urn:decentraland:off-chain:base-avatars:blue_bandana", "bodyShapes": ["male"], "yaws": [0]}"#,
                "id",
            ),
            (
                r#"{"id": "x", "bodyShapes": ["male"], "yaws": [0]}"#,
                "entity",
            ),
            (
                r#"{"id": "x", "urn": "urn:decentraland:off-chain:base-avatars:blue_bandana", "bodyShapes": ["other"], "yaws": [0]}"#,
                "bodyShape",
            ),
            (
                r#"{"id": "x", "urn": "urn:decentraland:off-chain:base-avatars:blue_bandana", "bodyShapes": [], "yaws": [0]}"#,
                "bodyShapes",
            ),
            (
                r#"{"id": "x", "urn": "urn:decentraland:off-chain:base-avatars:blue_bandana", "bodyShapes": ["male"], "yaws": []}"#,
                "yaws",
            ),
            (
                r#"{"id": "x", "urn": "urn:decentraland:off-chain:base-avatars:blue_bandana", "bodyShapes": ["male"], "yaws": [0], "times": [0.5]}"#,
                "times",
            ),
            (
                r#"{"id": "x", "urn": "urn:decentraland:off-chain:base-avatars:blue_bandana", "bodyShapes": ["male"], "yaws": [0], "pose": "dab", "times": [1.5]}"#,
                "times",
            ),
            (
                r#"{"id": "x", "urn": "urn:decentraland:off-chain:base-avatars:blue_bandana", "bodyShapes": ["male"], "yaws": [0], "skin": "green"}"#,
                "skin",
            ),
            (
                r#"{"id": "x", "urn": "urn:decentraland:off-chain:base-avatars:blue_bandana", "bodyShapes": ["male"], "yaws": [0], "view": "top"}"#,
                "view",
            ),
            (
                r#"{"id": "x", "urn": "urn:decentraland:off-chain:base-avatars:blue_bandana", "bodyShapes": ["male"], "yaws": [0], "params": "a=b"}"#,
                "params",
            ),
        ] {
            let (_, error) = bad(line);
            assert!(error.contains(needle), "{line}: {error}");
        }
        let http = ENTITY.replace("file:///items/male/a%20b.glb", "https://example.com/a.glb");
        let (_, error) = bad(&format!(
            r#"{{"id": "x", "entity": {http}, "bodyShapes": ["male"], "yaws": [0]}}"#
        ));
        assert!(error.contains("file://"), "{error}");
    }

    #[test]
    fn pictures_are_named_by_shape_view_pose_yaw_and_time() {
        assert_eq!(
            file_name("male", "avatar", None, 0.0, None),
            "male-avatar-000.png"
        );
        assert_eq!(
            file_name("female", "avatar", Some("dab"), 90.0, Some(0.5)),
            "female-avatar-dab-090-t0.5.png"
        );
        assert_eq!(
            file_name(
                "male",
                "avatar",
                Some("urn:decentraland:off-chain:base-emotes:wave"),
                0.0,
                Some(0.0)
            ),
            "male-avatar-wave-000-t0.png"
        );
        assert_eq!(
            file_name("male", "wearable", None, 180.0, None),
            "male-wearable-180.png"
        );
    }

    #[test]
    fn a_fit_holds_the_subject_at_any_yaw_with_a_margin() {
        // 100 px of a 1000 px probe that sees 10 m is 1 m
        let side = 1000;
        let mut rgba = vec![0u8; (side * side * 4) as usize];
        for (x, y) in [(400, 300), (599, 499)] {
            rgba[((y * side + x) * 4 + 3) as usize] = 255;
        }
        let b = opaque_box(&rgba, side).unwrap();
        assert_eq!(b, [400, 300, 599, 499]);
        let (across, up) = box_metres(b, side, 10.0);
        assert_eq!(across, [-1.0, 1.0]);
        assert_eq!(up, [0.0, 2.0]);
        let front = eye(Vec3::ZERO, 0.0).right();
        let side_right = eye(Vec3::ZERO, 90.0).right();
        assert!(front.dot(*side_right).abs() < 1e-6);
        // 2 m across from the front, 2 m deep from the side: the footprint's diagonal is 2.83 m
        let (centre, frame) = fit((across, up), (across, up), Vec3::Y, *front, *side_right);
        assert!(
            (centre - Vec3::new(0.0, 2.0, 0.0)).length() < 1e-5,
            "{centre}"
        );
        assert!(
            (frame - 8.0_f32.sqrt() * FIT_MARGIN).abs() < 1e-5,
            "{frame}"
        );
        assert!(opaque_box(&[0; 16], 2).is_none());
    }

    #[test]
    fn an_ordinary_avatar_keeps_the_default_frame() {
        assert!(within_avatar_frame(Vec3::Y * 0.9, 2.0));
        assert!(!within_avatar_frame(Vec3::Y * 1.5, 2.0));
        assert!(!within_avatar_frame(Vec3::new(0.5, 0.9, 0.0), 2.0));
    }

    #[test]
    fn a_collectible_that_does_not_resolve_is_the_items_fault_unless_it_may_pass() {
        assert_eq!(
            collectible_error(CollectibleError::Loading, "x", "b", true),
            Ok(false)
        );
        let fault = |error, own| {
            collectible_error(error, "x", "b", own)
                .unwrap_err()
                .retryable
        };
        assert!(!fault(CollectibleError::Missing, true));
        assert!(fault(CollectibleError::Missing, false));
        assert!(!fault(CollectibleError::NoRepresentation, true));
        assert!(!fault(CollectibleError::Failed { may_pass: false }, true));
        assert!(fault(CollectibleError::Failed { may_pass: true }, true));
        assert!(fault(CollectibleError::Failed { may_pass: false }, false));
    }

    #[test]
    fn frames_run_uncapped_only_while_a_job_is_active() {
        let mut app = App::new();
        let mut config = AppConfig::default();
        config.graphics.fps_target = common::structs::UNCAPPED_FPS;
        app.insert_resource(config);
        app.add_systems(Update, pace);
        let fps = |app: &App| app.world().resource::<AppConfig>().graphics.fps_target;
        let changed = |app: &App| app.world().resource_ref::<AppConfig>().last_changed();
        let inserted = changed(&app);

        app.update();
        assert_eq!(fps(&app), IDLE_FPS);

        let job = job(&format!(
            r#"{{"id": "j", "entity": {ENTITY}, "bodyShapes": ["male"], "yaws": [0]}}"#
        ))
        .unwrap();
        app.insert_resource(Active {
            job,
            started: Instant::now(),
            started_frame: 0,
            item_urn: String::new(),
            next_shape: 0,
            unit: None,
            files: Vec::new(),
        });
        app.update();
        assert_eq!(fps(&app), common::structs::UNCAPPED_FPS);

        app.world_mut().remove_resource::<Active>();
        app.update();
        assert_eq!(fps(&app), IDLE_FPS);
        assert_eq!(changed(&app), inserted);
    }

    #[test]
    fn a_clip_with_no_length_is_the_items_fault_and_one_not_loaded_is_waited_for() {
        assert_eq!(clip_ready(None, "x", true), Ok(false));
        assert_eq!(clip_ready(Some(1.5), "x", true), Ok(true));
        let own = clip_ready(Some(0.0), "the emote", true).unwrap_err();
        assert_eq!(
            (own.message.as_str(), own.retryable),
            ("the emote has no length", false)
        );
        assert!(
            clip_ready(Some(0.0), "the pose p", false)
                .unwrap_err()
                .retryable
        );
    }

    #[test]
    fn the_renderer_reads_only_the_files_an_item_maps() {
        let ipfs = ipfs::IpfsIo::new(
            false,
            Box::new(bevy::asset::io::memory::MemoryAssetReader {
                root: Default::default(),
            }),
            None,
            Default::default(),
            1,
            tokio::sync::mpsc::unbounded_channel().0,
        );
        assert!(!ipfs.requires_scene_content_map());
        pin_to_content_maps(&ipfs);
        assert!(ipfs.requires_scene_content_map());
    }

    #[test]
    fn a_skin_is_six_hex_digits() {
        assert_eq!(parse_hex("ff0000"), Some([1.0, 0.0, 0.0]));
        assert_eq!(parse_hex("#00ff00"), Some([0.0, 1.0, 0.0]));
        assert_eq!(parse_hex("fff"), None);
        assert_eq!(parse_hex("gg0000"), None);
    }
}
