//! Baking the landscape's impostors: each prototype that has one is dressed in its surfaces,
//! held still, and photographed from around the upper hemisphere into its two atlases
//! (`impostor`).
//!
//! Every view is shot twice by one orthographic camera, off screen: a copy of the model that
//! writes its base colour, then a copy that writes its normal and depth. A shot is several times
//! the size of its tile and is averaged down into it, so a texel holds its coverage. The normal
//! and depth atlas holds half the colour atlas's texels a side.
//!
//! `/bake_landscape_impostors <out_dir>` runs it in the client; the `bake_landscape_impostors`
//! test runs it in a renderer with no window, which is how the embedded files are made.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

use bevy::{
    asset::RenderAssetUsages,
    core_pipeline::tonemapping::{DebandDither, Tonemapping},
    pbr::{ExtendedMaterial, MaterialExtension},
    prelude::*,
    render::{
        camera::{RenderTarget, ScalingMode},
        render_resource::{
            AsBindGroup, Extent3d, ShaderRef, TextureDimension, TextureFormat, TextureUsages,
        },
        view::screenshot::{Screenshot, ScreenshotCaptured},
    },
};
use bevy_console::ConsoleCommand;
use common::rpc::RpcResultSender;
use console::{DoAddConsoleCommand, PendingConsoleResponses};
use serde_json::json;

use super::{
    add_texture_mips, apply_tree_wind,
    impostor::{
        atlas_files, frame_radius, view_axes, view_direction, view_up_hint, GRID_SIZE,
        IMPOSTOR_CUTOFF,
    },
    material::{SurfaceMaterial, TreeMaterial},
    prototypes::PROTOTYPES,
    LandscapeTreeAssets, TreeMaterials, TreeWind,
};

/// The side of a shot in pixels: a view before it is averaged down into its tile.
const SHOT: u32 = 512;
/// Where the models stand while they are baked: far below the landscape, apart enough that no
/// view of one reaches another.
const ORIGIN: Vec3 = Vec3::new(0.0, -5000.0, 0.0);
const SPACING: f32 = 200.0;
/// The bake fails rather than run past this.
const DEADLINE: Duration = Duration::from_secs(300);
/// A pass starts once its first view has drawn the same for this long: its pipelines compile in
/// the background, and until they have, a surface is missing from the shot.
const SETTLE: Duration = Duration::from_millis(400);

/// The side of a view's tile in texels: the trees', which take over from their models while
/// they still stand tall on screen, are twice the bushes'.
pub(crate) fn tile_size(prototype: usize) -> u32 {
    if PROTOTYPES[prototype].size().y > 5.0 {
        128
    } else {
        64
    }
}

/// The side of a view's tile in the normal and depth atlas: half the colour's. The colour atlas
/// holds an impostor's outline and its detail; the light on it and its depth vary more slowly.
pub(crate) fn normal_tile_size(prototype: usize) -> u32 {
    tile_size(prototype) / 2
}

/// The prototypes with an impostor, in prototype order.
pub(crate) fn baked_prototypes() -> impl Iterator<Item = usize> {
    (0..PROTOTYPES.len()).filter(|index| PROTOTYPES[*index].lod.impostor.is_some())
}

pub(crate) type TreeBakeMaterial = ExtendedMaterial<TreeBake>;

/// What a surface writes while it is baked (`landscape_tree_bake.wgsl`).
#[derive(Asset, TypePath, AsBindGroup, Clone)]
pub(crate) struct TreeBake {
    /// x: 0 writes the base colour, 1 the normal and the depth.
    #[uniform(100)]
    output: Vec4,
}

impl TreeBake {
    pub(crate) fn new(pass: Pass) -> Self {
        Self {
            output: Vec4::X * pass as u32 as f32,
        }
    }
}

impl MaterialExtension for TreeBake {
    type Base = StandardMaterial;

    fn fragment_shader() -> ShaderRef {
        super::tree_bake_shader()
    }
}

/// The two shots of a view.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Pass {
    Colour,
    Normal,
}

/// A prototype being baked: its two models, and its atlases as they fill.
struct Subject {
    prototype: usize,
    /// The model that writes its colour, and the one that writes its normal and depth.
    models: [Entity; 2],
    colour: Vec<u8>,
    normal: Vec<u8>,
    /// Per view, the colour shot's coverage, which the normal shot is averaged under.
    masks: Vec<Vec<u8>>,
}

/// A bake under way. Insert it to start one; it ends `Finished`.
#[derive(Resource)]
pub(crate) struct ImpostorBake {
    out_dir: PathBuf,
    stage: Stage,
    subjects: Vec<Subject>,
    camera: Option<(Entity, Handle<Image>)>,
    /// The shot asked for, once it has been taken.
    shot: Arc<Mutex<Option<Image>>>,
    /// A pass's first view as last drawn, and since when it has drawn the same.
    settled: Option<(Vec<u8>, Instant)>,
    /// The wind as it was before the bake held the trees still.
    wind: bool,
    reply: Option<RpcResultSender<Result<String, String>>>,
    /// When the bake started, on the clock and on the file system's.
    started: Option<(Instant, SystemTime)>,
    /// Why the bake failed.
    error: Option<String>,
    /// Per baked prototype, the height in metres its silhouette covers in the side views.
    pub(crate) heights: Vec<(usize, f32)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Stage {
    Start,
    Dressing,
    /// The camera moves to a view of a subject; `view` is one past the last for the check that
    /// the first view still draws as it did.
    Aim {
        subject: usize,
        pass: Pass,
        view: u32,
    },
    /// The view is asked for, a frame after the camera moved.
    Shoot {
        subject: usize,
        pass: Pass,
        view: u32,
    },
    /// The shot is awaited.
    Develop {
        subject: usize,
        pass: Pass,
        view: u32,
    },
    Finished,
}

impl ImpostorBake {
    pub(crate) fn new(out_dir: PathBuf) -> Self {
        Self {
            out_dir,
            stage: Stage::Start,
            subjects: Vec::new(),
            camera: None,
            shot: Default::default(),
            settled: None,
            wind: true,
            reply: None,
            started: None,
            error: None,
            heights: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// End the bake: the models and the camera go, the wind comes back, and the reply says what
    /// was written or why nothing was.
    fn finish(
        &mut self,
        commands: &mut Commands,
        wind: &mut TreeWind,
        result: Result<Vec<String>, String>,
    ) {
        for subject in self.subjects.drain(..) {
            for model in subject.models {
                commands.entity(model).despawn();
            }
        }
        if let Some((camera, _)) = self.camera.take() {
            commands.entity(camera).despawn();
        }
        wind.0 = self.wind;
        let reply = match result {
            Ok(written) => {
                info!("landscape impostors baked: {written:?}");
                Ok(json!({ "written": written }).to_string())
            }
            Err(error) => {
                warn!("landscape impostor bake failed: {error}");
                self.error = Some(error.clone());
                Err(error)
            }
        };
        if let Some(sender) = self.reply.take() {
            sender.send(reply);
        }
        self.stage = Stage::Finished;
    }

    #[cfg(test)]
    pub(crate) fn stage(&self) -> Stage {
        self.stage
    }

    /// The colour atlas's path for a prototype, and the normal and depth atlas's.
    pub(crate) fn paths(&self, prototype: usize) -> [PathBuf; 2] {
        atlas_files(PROTOTYPES[prototype].asset).map(|file| self.out_dir.join(file))
    }

    /// Write a subject's atlases, and note its silhouette's height.
    fn write(&mut self, subject: usize) -> Result<(), String> {
        let prototype = self.subjects[subject].prototype;
        let [colour_path, normal_path] = self.paths(prototype);
        let Subject { colour, normal, .. } = &mut self.subjects[subject];
        let tile = tile_size(prototype);
        let height = side_height(colour, tile, frame_radius(prototype));
        save_atlas(&colour_path, std::mem::take(colour), GRID_SIZE * tile)?;
        let side = GRID_SIZE * normal_tile_size(prototype);
        save_atlas(&normal_path, std::mem::take(normal), side)?;
        self.heights.push((prototype, height));
        Ok(())
    }
}

/// Write `side` by `side` RGBA8 texels as a lossless WebP, as they are: the file holds no colour
/// space.
fn save_atlas(path: &Path, texels: Vec<u8>, side: u32) -> Result<(), String> {
    let fail = |why: String| format!("{}: {why}", path.display());
    let image = Image::new(
        Extent3d {
            width: side,
            height: side,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        texels,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    );
    image
        .try_into_dynamic()
        .map_err(|error| fail(error.to_string()))?
        .save(path)
        .map_err(|error| fail(error.to_string()))
}

/// A WebP file written at or after `since`.
pub(crate) fn check_written(path: &Path, since: SystemTime) -> Result<(), String> {
    let fail = |why: String| format!("{}: {why}", path.display());
    let modified = std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .map_err(|error| fail(error.to_string()))?;
    if modified < since {
        return Err(fail("not written by this bake".to_owned()));
    }
    let bytes = std::fs::read(path).map_err(|error| fail(error.to_string()))?;
    if !(bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP".as_slice())) {
        return Err(fail("not an impostor atlas".to_owned()));
    }
    Ok(())
}

pub(crate) fn add_bake_command(app: &mut App) {
    app.add_console_command::<BakeCommand, _>(bake_command);
    add_bake_systems(app);
}

pub(crate) fn add_bake_systems(app: &mut App) {
    app.add_plugins(MaterialPlugin::<TreeBakeMaterial> {
        prepass_enabled: false,
        shadows_enabled: false,
        ..default()
    })
    .add_systems(
        Update,
        drive_bake.after(add_texture_mips).before(apply_tree_wind),
    );
}

/// Bake the impostors of the landscape's trees and bushes into `<out_dir>/<model>.colour.webp`
/// and `<out_dir>/<model>.normal.webp`.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/bake_landscape_impostors")]
struct BakeCommand {
    out_dir: PathBuf,
}

fn bake_command(
    mut cmd: ConsoleCommand<BakeCommand>,
    mut commands: Commands,
    bake: Option<Res<ImpostorBake>>,
    mut pending: ResMut<PendingConsoleResponses>,
) {
    let Some(Ok(args)) = cmd.take() else { return };
    if bake.is_some_and(|bake| bake.stage != Stage::Finished) {
        cmd.reply_failed("a bake is under way");
        return;
    }
    if let Err(error) = std::fs::create_dir_all(&args.out_dir) {
        cmd.reply_failed(format!("{}: {error}", args.out_dir.display()));
        return;
    }
    let (sender, receiver) = RpcResultSender::channel();
    let mut bake = ImpostorBake::new(args.out_dir);
    bake.reply = Some(sender);
    commands.insert_resource(bake);
    pending.push_receiver(receiver, |result| result, cmd.take_responder());
}

/// What an sRGB byte stands for in linear light.
fn linear_bytes() -> [f32; 256] {
    std::array::from_fn(|byte| Srgba::gamma_function(byte as f32 / 255.0))
}

fn unorm(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// A colour shot averaged down into its tile, in linear light: sRGB base colour premultiplied by
/// coverage, and coverage. `shot` is `SHOT` pixels a side, `tile` texels divide it.
pub(crate) fn colour_tile(shot: &[u8], tile: u32) -> Vec<u8> {
    let linear = linear_bytes();
    let (side, step) = (SHOT as usize, (SHOT / tile) as usize);
    let samples = (step * step) as f32;
    let mut texels = Vec::with_capacity((tile * tile * 4) as usize);
    for y in 0..tile as usize {
        for x in 0..tile as usize {
            let mut sum = Vec4::ZERO;
            for row in y * step..(y + 1) * step {
                for column in x * step..(x + 1) * step {
                    let pixel = &shot[(row * side + column) * 4..][..4];
                    let alpha = pixel[3] as f32 / 255.0;
                    sum += Vec4::new(
                        linear[pixel[0] as usize] * alpha,
                        linear[pixel[1] as usize] * alpha,
                        linear[pixel[2] as usize] * alpha,
                        alpha,
                    );
                }
            }
            let mean = sum / samples;
            texels.extend([
                unorm(Srgba::gamma_function_inverse(mean.x)),
                unorm(Srgba::gamma_function_inverse(mean.y)),
                unorm(Srgba::gamma_function_inverse(mean.z)),
                unorm(mean.w),
            ]);
        }
    }
    texels
}

/// A normal shot averaged down into its tile under the colour shot's coverage `mask` (its alpha
/// per pixel): the normal premultiplied by coverage, stored about 0.5, and the covered pixels'
/// mean depth, 0.5 where nothing is covered. The shot's colour channels went through the
/// target's sRGB encoding.
pub(crate) fn normal_tile(shot: &[u8], mask: &[u8], tile: u32) -> Vec<u8> {
    let linear = linear_bytes();
    let (side, step) = (SHOT as usize, (SHOT / tile) as usize);
    let samples = (step * step) as f32;
    let mut texels = Vec::with_capacity((tile * tile * 4) as usize);
    for y in 0..tile as usize {
        for x in 0..tile as usize {
            let (mut normal, mut depth, mut covered) = (Vec3::ZERO, 0.0, 0.0);
            for row in y * step..(y + 1) * step {
                for column in x * step..(x + 1) * step {
                    let index = row * side + column;
                    if mask[index] == 0 {
                        continue;
                    }
                    let pixel = &shot[index * 4..][..4];
                    normal += Vec3::new(
                        linear[pixel[0] as usize],
                        linear[pixel[1] as usize],
                        linear[pixel[2] as usize],
                    ) * 2.0
                        - 1.0;
                    depth += pixel[3] as f32 / 255.0;
                    covered += 1.0;
                }
            }
            let normal = normal / samples * 0.5 + 0.5;
            let depth = if covered > 0.0 { depth / covered } else { 0.5 };
            texels.extend([
                unorm(normal.x),
                unorm(normal.y),
                unorm(normal.z),
                unorm(depth),
            ]);
        }
    }
    texels
}

/// Put a view's tile into its atlas.
fn place_tile(atlas: &mut [u8], texels: &[u8], view: u32, tile: u32) {
    let (tile, side) = (tile as usize, (GRID_SIZE * tile) as usize);
    let (column, row) = ((view % GRID_SIZE) as usize, (view / GRID_SIZE) as usize);
    for y in 0..tile {
        let from = y * tile * 4;
        let to = ((row * tile + y) * side + column * tile) * 4;
        atlas[to..to + tile * 4].copy_from_slice(&texels[from..from + tile * 4]);
    }
}

/// The silhouette's height in metres in the views from the side: the rows with any texel the
/// impostor draws, in the tiles whose view is level.
pub(crate) fn side_height(colour: &[u8], tile: u32, radius: f32) -> f32 {
    let side = (GRID_SIZE * tile) as usize;
    let cutoff = (IMPOSTOR_CUTOFF * 255.0) as u8;
    let mut tallest = 0;
    for y in 0..GRID_SIZE {
        for x in 0..GRID_SIZE {
            if view_direction(UVec2::new(x, y), GRID_SIZE).y.abs() > 1e-3 {
                continue;
            }
            let rows = (0..tile as usize).filter(|row| {
                (0..tile as usize).any(|column| {
                    let texel = (y as usize * tile as usize + row) * side
                        + x as usize * tile as usize
                        + column;
                    colour[texel * 4 + 3] >= cutoff
                })
            });
            let (first, last) = rows.fold((usize::MAX, 0), |(first, last), row| {
                (first.min(row), last.max(row))
            });
            if first <= last {
                tallest = tallest.max(last + 1 - first);
            }
        }
    }
    tallest as f32 * radius * 2.0 / tile as f32
}

/// Where a subject's model for a pass stands.
fn model_position(subject: usize, pass: Pass) -> Vec3 {
    ORIGIN + Vec3::X * SPACING * (subject * 2 + pass as usize) as f32
}

/// The camera of a view of a prototype's model at `position`: outside the model's sphere, which
/// lies between its near and far planes and fills its frame.
fn view_camera(prototype: usize, position: Vec3, view: u32) -> (Transform, Projection) {
    let radius = frame_radius(prototype);
    let centre = position + PROTOTYPES[prototype].centre();
    let direction = view_direction(UVec2::new(view % GRID_SIZE, view / GRID_SIZE), GRID_SIZE);
    let transform = Transform::from_translation(centre + direction * radius * 2.0)
        .looking_at(centre, view_up_hint(direction));
    debug_assert!(transform.right().abs_diff_eq(view_axes(direction).0, 1e-4));
    let projection = Projection::Orthographic(OrthographicProjection {
        near: radius,
        far: radius * 3.0,
        scaling_mode: ScalingMode::Fixed {
            width: radius * 2.0,
            height: radius * 2.0,
        },
        ..OrthographicProjection::default_3d()
    });
    (transform, projection)
}

/// Whether a model's mesh wears its surface's material, and whether it still wears its own.
type Dressing = (
    Entity,
    Option<&'static MeshMaterial3d<TreeMaterial>>,
    Has<MeshMaterial3d<StandardMaterial>>,
);

#[allow(clippy::too_many_arguments)]
fn drive_bake(
    mut commands: Commands,
    bake: Option<ResMut<ImpostorBake>>,
    (assets, materials, asset_server): (
        Option<Res<LandscapeTreeAssets>>,
        Option<Res<TreeMaterials>>,
        Res<AssetServer>,
    ),
    (tree_materials, mut bake_materials, mut images): (
        Res<Assets<TreeMaterial>>,
        ResMut<Assets<TreeBakeMaterial>>,
        ResMut<Assets<Image>>,
    ),
    mut wind: ResMut<TreeWind>,
    children: Query<&Children>,
    meshes: Query<Dressing, With<Mesh3d>>,
    mut cameras: Query<(&mut Transform, &mut Projection), With<Camera>>,
) {
    let Some(mut bake) = bake else { return };
    let (Some(assets), Some(materials)) = (assets, materials) else {
        return;
    };
    let bake = &mut *bake;
    if let Some((started, _)) = bake.started {
        if bake.stage != Stage::Finished && started.elapsed() > DEADLINE {
            let stage = bake.stage;
            bake.finish(
                &mut commands,
                &mut wind,
                Err(format!("no bake after {DEADLINE:?}, at {stage:?}")),
            );
            return;
        }
    }
    match bake.stage {
        Stage::Start => {
            bake.started = Some((Instant::now(), SystemTime::now()));
            // held before anything can end the bake, which puts it back
            bake.wind = wind.0;
            // the files this bake writes replace the old ones, so none can pass for new
            for path in baked_prototypes().flat_map(|prototype| bake.paths(prototype)) {
                if let Err(error) = std::fs::remove_file(&path) {
                    if error.kind() != std::io::ErrorKind::NotFound {
                        let error = format!("{}: {error}", path.display());
                        bake.finish(&mut commands, &mut wind, Err(error));
                        return;
                    }
                }
            }
            wind.0 = false;
            bake.subjects = baked_prototypes()
                .enumerate()
                .map(|(subject, prototype)| {
                    let models = [Pass::Colour, Pass::Normal].map(|pass| {
                        commands
                            .spawn((
                                Name::new(format!(
                                    "impostor bake {} {pass:?}",
                                    PROTOTYPES[prototype].name
                                )),
                                SceneRoot(assets.scenes[prototype].clone()),
                                Transform::from_translation(model_position(subject, pass)),
                            ))
                            .id()
                    });
                    let texels = |tile: u32| ((GRID_SIZE * tile).pow(2) * 4) as usize;
                    Subject {
                        prototype,
                        models,
                        colour: vec![0; texels(tile_size(prototype))],
                        normal: vec![0; texels(normal_tile_size(prototype))],
                        masks: vec![Vec::new(); (GRID_SIZE * GRID_SIZE) as usize],
                    }
                })
                .collect();
            bake.stage = Stage::Dressing;
        }
        Stage::Dressing => {
            // every model wears its surfaces, and every texture is in with its mips
            let textures = materials
                .textures
                .iter()
                .all(|texture| asset_server.is_loaded_with_dependencies(texture));
            let dressed = bake.subjects.iter().all(|subject| {
                subject.models.iter().all(|root| {
                    let (mut worn, mut bare) = (0, 0);
                    for (_, tree, standard) in meshes.iter_many(children.iter_descendants(*root)) {
                        worn += usize::from(tree.is_some());
                        bare += usize::from(standard);
                    }
                    worn == PROTOTYPES[subject.prototype].surfaces.len() && bare == 0
                })
            });
            if !(textures && dressed) {
                return;
            }
            // each surface's material, as it writes each pass
            let outputs: Vec<_> = materials
                .surfaces
                .iter()
                .filter_map(|surface| {
                    let SurfaceMaterial::Tree(handle) = surface else {
                        return None;
                    };
                    let base = tree_materials.get(handle)?.base.clone();
                    let passes = [Pass::Colour, Pass::Normal].map(|pass| {
                        bake_materials.add(TreeBakeMaterial {
                            base: base.clone(),
                            extension: TreeBake::new(pass),
                        })
                    });
                    Some((handle.id(), passes))
                })
                .collect();
            for subject in &bake.subjects {
                for (root, pass) in subject.models.iter().zip([Pass::Colour, Pass::Normal]) {
                    for (mesh, tree, _) in meshes.iter_many(children.iter_descendants(*root)) {
                        let output = tree.and_then(|tree| {
                            outputs.iter().find(|(surface, _)| *surface == tree.id())
                        });
                        let Some((_, passes)) = output else {
                            let error = "a model's surface has no material to bake".to_owned();
                            bake.finish(&mut commands, &mut wind, Err(error));
                            return;
                        };
                        commands
                            .entity(mesh)
                            .remove::<MeshMaterial3d<TreeMaterial>>()
                            .insert(MeshMaterial3d(passes[pass as usize].clone()));
                    }
                }
            }
            let mut target = Image::new_fill(
                Extent3d {
                    width: SHOT,
                    height: SHOT,
                    depth_or_array_layers: 1,
                },
                TextureDimension::D2,
                &[0, 0, 0, 0],
                TextureFormat::Rgba8UnormSrgb,
                RenderAssetUsages::all(),
            );
            target.texture_descriptor.usage |= TextureUsages::RENDER_ATTACHMENT;
            let target = images.add(target);
            let (transform, projection) = view_camera(
                bake.subjects[0].prototype,
                model_position(0, Pass::Colour),
                0,
            );
            let camera = commands
                .spawn((
                    Name::new("impostor bake camera"),
                    Camera3d::default(),
                    Camera {
                        target: RenderTarget::Image(target.clone().into()),
                        clear_color: ClearColorConfig::Custom(Color::NONE),
                        ..default()
                    },
                    projection,
                    transform,
                    Msaa::Off,
                    Tonemapping::None,
                    DebandDither::Disabled,
                ))
                .id();
            bake.camera = Some((camera, target));
            bake.settled = None;
            bake.stage = Stage::Aim {
                subject: 0,
                pass: Pass::Colour,
                view: 0,
            };
        }
        Stage::Aim {
            subject,
            pass,
            view,
        } => {
            let Some((transform, projection)) = bake
                .camera
                .as_ref()
                .and_then(|(camera, _)| cameras.get_mut(*camera).ok())
            else {
                // the camera spawns at the end of the frame it was asked for in
                return;
            };
            let (mut transform, mut projection) = (transform, projection);
            (*transform, *projection) = view_camera(
                bake.subjects[subject].prototype,
                model_position(subject, pass),
                view % (GRID_SIZE * GRID_SIZE),
            );
            bake.stage = Stage::Shoot {
                subject,
                pass,
                view,
            };
        }
        Stage::Shoot {
            subject,
            pass,
            view,
        } => {
            let Some((_, target)) = &bake.camera else {
                return;
            };
            let shot = bake.shot.clone();
            commands.spawn(Screenshot::image(target.clone())).observe(
                move |captured: Trigger<ScreenshotCaptured>| {
                    *shot.lock().unwrap() = Some(captured.event().0.clone());
                },
            );
            bake.stage = Stage::Develop {
                subject,
                pass,
                view,
            };
        }
        Stage::Develop {
            subject,
            pass,
            view,
        } => {
            let Some(shot) = bake.shot.lock().unwrap().take() else {
                return;
            };
            let shot = match shot.try_into_dynamic() {
                Ok(shot) => shot.to_rgba8().into_raw(),
                Err(error) => {
                    bake.finish(&mut commands, &mut wind, Err(error.to_string()));
                    return;
                }
            };
            if shot.len() != (SHOT * SHOT * 4) as usize {
                let error = format!("a shot of {} bytes", shot.len());
                bake.finish(&mut commands, &mut wind, Err(error));
                return;
            }
            let views = GRID_SIZE * GRID_SIZE;
            let again = Stage::Aim {
                subject,
                pass,
                view,
            };
            if view == 0 {
                // the pass starts once this view has held still
                let drawn = shot.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0);
                match &bake.settled {
                    Some((last, since)) if drawn && *last == shot => {
                        if since.elapsed() < SETTLE {
                            bake.stage = again;
                            return;
                        }
                    }
                    _ => {
                        bake.settled = Some((shot, Instant::now()));
                        bake.stage = again;
                        return;
                    }
                }
            } else if view == views {
                // the pass ends if its first view still draws what it held
                if bake.settled.take().is_none_or(|(first, _)| first != shot) {
                    let error = format!(
                        "{}: the {pass:?} views changed while they were taken",
                        PROTOTYPES[bake.subjects[subject].prototype].name
                    );
                    bake.finish(&mut commands, &mut wind, Err(error));
                    return;
                }
                bake.stage = match pass {
                    Pass::Colour => Stage::Aim {
                        subject,
                        pass: Pass::Normal,
                        view: 0,
                    },
                    Pass::Normal => {
                        if let Err(error) = bake.write(subject) {
                            bake.finish(&mut commands, &mut wind, Err(error));
                            return;
                        }
                        if subject + 1 == bake.subjects.len() {
                            let since = bake
                                .started
                                .map_or(SystemTime::UNIX_EPOCH, |(_, since)| since);
                            let written = baked_prototypes()
                                .flat_map(|prototype| bake.paths(prototype))
                                .map(|path| {
                                    check_written(&path, since).map(|()| path.display().to_string())
                                })
                                .collect();
                            bake.finish(&mut commands, &mut wind, written);
                            return;
                        }
                        Stage::Aim {
                            subject: subject + 1,
                            pass: Pass::Colour,
                            view: 0,
                        }
                    }
                };
                return;
            }
            let baking = &mut bake.subjects[subject];
            let tile = tile_size(baking.prototype);
            match pass {
                Pass::Colour => {
                    place_tile(&mut baking.colour, &colour_tile(&shot, tile), view, tile);
                    baking.masks[view as usize] = shot
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|pixel| pixel[3])
                        .collect();
                }
                Pass::Normal => {
                    let tile = normal_tile_size(baking.prototype);
                    let texels = normal_tile(&shot, &baking.masks[view as usize], tile);
                    place_tile(&mut baking.normal, &texels, view, tile);
                }
            }
            bake.stage = Stage::Aim {
                subject,
                pass,
                view: view + 1,
            };
        }
        Stage::Finished => {}
    }
}
