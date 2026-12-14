//! Baking the landscape's impostors: each prototype that has one is dressed in its surfaces,
//! held still, and photographed from all around into a `.boimp` file.
//!
//! Only the `bake_landscape_impostors` test runs it, in a renderer with no window: that is how the
//! embedded files are made, and the client carries none of it.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

use bevy::prelude::*;
use boimp::{
    bake::{BakeState, ImposterBakeBundle, ImposterBakeCamera},
    GridMode, PaletteWeights,
};

use super::{
    add_texture_mips, apply_tree_wind, material::TreeMaterial, prototypes::PROTOTYPES,
    LandscapeTreeAssets, TreeMaterials, TreeWind,
};

/// Views from all around: a player standing under a tree looks up at it, which the upper
/// hemisphere's views leave out.
pub(crate) const GRID_MODE: GridMode = GridMode::Spherical;
/// 13 by 13 views of 128 by 128 texels. A view frames the model's bounding sphere.
pub(crate) const GRID_SIZE: u32 = 13;
pub(crate) const TILE_SIZE: u32 = 128;
/// The RGB error (0 to 255) above which boimp stores its larger palette (4096 entries, the depth
/// per texel): none, so every impostor takes it. In 256 entries Tree03's trunk takes its leaves'
/// green.
const PALETTE_RMSE: f32 = 0.0;
/// How the palette weighs each channel: colour and coverage over normals. A tree's impostor is
/// mostly leaf edges that the bake's samples leave partly covered, and a lighter weight on
/// coverage merges them into opaque groups and flattens the crowns' colours. These equal boimp's
/// defaults and are stated here so that a change of those leaves the trees' files as they are.
const PALETTE_WEIGHTS: PaletteWeights = PaletteWeights {
    rgb: 2.0,
    alpha: 4.0,
    roughness: 1.0,
    metallic: 1.0,
    normal: 0.5,
    depth: 3.0,
};
/// Samples per texel along each axis.
pub(crate) const MULTISAMPLE: u32 = 8;

/// Where the models stand while they are baked: far below the landscape, apart enough that no
/// view of one reaches another.
const ORIGIN: Vec3 = Vec3::new(0.0, -5000.0, 0.0);
const SPACING: f32 = 200.0;
/// How long a bake may take before it gives up (a headless bake of all five takes seconds).
const DEADLINE: Duration = Duration::from_secs(300);

/// The radius a bake frames: the model's bounds seen from any side.
pub(crate) fn bake_radius(prototype: usize) -> f32 {
    (PROTOTYPES[prototype].size() * 0.5).length()
}

/// The prototypes with an impostor, in prototype order.
pub(crate) fn baked_prototypes() -> impl Iterator<Item = usize> {
    (0..PROTOTYPES.len()).filter(|index| PROTOTYPES[*index].lod.impostor.is_some())
}

/// A bake under way. Insert it to start one; it ends `Finished`.
#[derive(Resource)]
pub(crate) struct ImpostorBake {
    out_dir: PathBuf,
    stage: Stage,
    /// The prototypes and their models, in baking order.
    subjects: Vec<(usize, Entity)>,
    /// The wind as it was before the bake held the trees still.
    wind: bool,
    /// When the bake started, on the clock and on the file system's.
    started: Option<(Instant, SystemTime)>,
    /// Why the bake failed.
    error: Option<String>,
    /// Per baked prototype, the height in metres its silhouette covers in the side views.
    pub(crate) heights: Arc<Mutex<Vec<(usize, f32)>>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Stage {
    Start,
    Dressing,
    Baking { next: usize, camera: Option<Entity> },
    Finished,
}

impl ImpostorBake {
    pub(crate) fn new(out_dir: PathBuf) -> Self {
        Self {
            out_dir,
            stage: Stage::Start,
            subjects: Vec::new(),
            wind: true,
            started: None,
            error: None,
            heights: Default::default(),
        }
    }

    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// End the bake: the models and any bake camera go, the wind comes back, and the log says
    /// what was written or why nothing was.
    fn finish(
        &mut self,
        commands: &mut Commands,
        wind: &mut TreeWind,
        result: Result<Vec<String>, String>,
    ) {
        for (_, root) in self.subjects.drain(..) {
            commands.entity(root).despawn();
        }
        if let Stage::Baking {
            camera: Some(camera),
            ..
        } = self.stage
        {
            commands.entity(camera).despawn();
        }
        wind.0 = self.wind;
        match result {
            Ok(written) => info!("landscape impostors baked: {written:?}"),
            Err(error) => {
                warn!("landscape impostor bake failed: {error}");
                self.error = Some(error);
            }
        }
        self.stage = Stage::Finished;
    }

    /// The files this bake wrote: each must exist, be newer than the bake's start and read as an
    /// archive (boimp's writer only logs its errors).
    fn written(&self) -> Result<Vec<String>, String> {
        let since = self
            .started
            .map_or(SystemTime::UNIX_EPOCH, |(_, since)| since);
        baked_prototypes()
            .map(|prototype| {
                let path = self.path(prototype);
                check_written(&path, since).map(|()| path.display().to_string())
            })
            .collect()
    }

    pub(crate) fn stage(&self) -> Stage {
        self.stage
    }

    fn path(&self, prototype: usize) -> PathBuf {
        self.out_dir
            .join(format!("{}.boimp", PROTOTYPES[prototype].asset))
    }
}

/// A file written at or after `since` that reads as a zip archive, as boimp stores an impostor.
pub(crate) fn check_written(path: &Path, since: SystemTime) -> Result<(), String> {
    let fail = |why: String| format!("{}: {why}", path.display());
    let modified = std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .map_err(|error| fail(error.to_string()))?;
    if modified < since {
        return Err(fail("not written by this bake".to_owned()));
    }
    let bytes = std::fs::read(path).map_err(|error| fail(error.to_string()))?;
    if !bytes.starts_with(b"PK\x03\x04") {
        return Err(fail("not an impostor archive".to_owned()));
    }
    Ok(())
}

pub(crate) fn add_bake_systems(app: &mut App) {
    app.add_systems(
        Update,
        drive_bake.after(add_texture_mips).before(apply_tree_wind),
    );
}

/// The silhouette's height in metres in the views from the side: the rows with any coverage in
/// the tiles whose view is level.
fn side_height(image: &Image, radius: f32) -> f32 {
    let Some(data) = image.data.as_ref() else {
        return 0.0;
    };
    let width = (GRID_SIZE * TILE_SIZE) as usize;
    let mut tallest = 0;
    for y in 0..GRID_SIZE {
        for x in 0..GRID_SIZE {
            let (normal, _) =
                boimp::oct_coords::normal_from_grid(UVec2::new(x, y), GRID_MODE, GRID_SIZE);
            if normal.y.abs() > 1e-3 {
                continue;
            }
            let rows = (0..TILE_SIZE as usize).filter(|row| {
                (0..TILE_SIZE as usize).any(|column| {
                    let texel = (y as usize * TILE_SIZE as usize + row) * width
                        + x as usize * TILE_SIZE as usize
                        + column;
                    let bytes = &data[texel * 8..texel * 8 + 4];
                    let packed = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                    // alpha: five bits from bit 15
                    (packed >> 15) & 31 > 0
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
    tallest as f32 * radius * 2.0 / TILE_SIZE as f32
}

/// Whether a model's mesh wears its surface's material, and whether it still wears its own.
type Dressing = (
    Has<MeshMaterial3d<TreeMaterial>>,
    Has<MeshMaterial3d<StandardMaterial>>,
);

fn drive_bake(
    mut commands: Commands,
    bake: Option<ResMut<ImpostorBake>>,
    (assets, materials, asset_server): (
        Option<Res<LandscapeTreeAssets>>,
        Option<Res<TreeMaterials>>,
        Res<AssetServer>,
    ),
    mut wind: ResMut<TreeWind>,
    children: Query<&Children>,
    meshes: Query<Dressing, With<Mesh3d>>,
    cameras: Query<&ImposterBakeCamera>,
) {
    let Some(mut bake) = bake else { return };
    let (Some(assets), Some(materials)) = (assets, materials) else {
        return;
    };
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
            for prototype in baked_prototypes() {
                let path = bake.path(prototype);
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
                .map(|(slot, prototype)| {
                    let entity = commands
                        .spawn((
                            Name::new(format!("impostor bake {}", PROTOTYPES[prototype].name)),
                            SceneRoot(assets.scenes[prototype].clone()),
                            Transform::from_translation(ORIGIN + Vec3::X * SPACING * slot as f32),
                        ))
                        .id();
                    (prototype, entity)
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
            let dressed = bake.subjects.iter().all(|(prototype, root)| {
                let (mut worn, mut bare) = (0, 0);
                for (tree, standard) in meshes.iter_many(children.iter_descendants(*root)) {
                    worn += usize::from(tree);
                    bare += usize::from(standard);
                }
                worn == PROTOTYPES[*prototype].surfaces.len() && bare == 0
            });
            if textures && dressed {
                bake.stage = Stage::Baking {
                    next: 0,
                    camera: None,
                };
            }
        }
        Stage::Baking { next, camera } => {
            if let Some(camera) = camera {
                if cameras
                    .get(camera)
                    .is_ok_and(|camera| camera.state == BakeState::Finished)
                {
                    commands.entity(camera).despawn();
                    bake.stage = Stage::Baking {
                        next: next + 1,
                        camera: None,
                    };
                }
                return;
            }
            let Some(&(prototype, _)) = bake.subjects.get(next) else {
                let written = bake.written();
                bake.finish(&mut commands, &mut wind, written);
                return;
            };
            let slot = Vec3::X * SPACING * next as f32;
            let radius = bake_radius(prototype);
            let mut camera = ImposterBakeCamera {
                radius,
                grid_size: GRID_SIZE,
                tile_size: TILE_SIZE,
                multisample: MULTISAMPLE,
                grid_mode: GRID_MODE,
                ..default()
            };
            let save = camera.save_asset_callback_v2_weighted(
                bake.path(prototype),
                true,
                PALETTE_RMSE,
                PALETTE_WEIGHTS,
            );
            let heights = bake.heights.clone();
            camera.set_callback(move |image| {
                heights
                    .lock()
                    .unwrap()
                    .push((prototype, side_height(&image, radius)));
                save(image);
            });
            let entity = commands
                .spawn(ImposterBakeBundle {
                    camera,
                    transform: Transform::from_translation(
                        ORIGIN + slot + PROTOTYPES[prototype].centre(),
                    ),
                    ..default()
                })
                .id();
            bake.stage = Stage::Baking {
                next,
                camera: Some(entity),
            };
        }
        Stage::Finished => {}
    }
}
