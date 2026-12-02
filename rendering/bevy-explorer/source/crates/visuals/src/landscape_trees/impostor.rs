//! The landscape's impostors: a tree or bush photographed from a grid of directions over the upper
//! hemisphere into two atlases, and the material that draws them.
//!
//! The colour atlas holds each view's base colour, premultiplied by its coverage in alpha; the
//! other holds the surface normal, premultiplied the same way, and in alpha the surface's depth
//! along the view, at half the colour atlas's texels a side. Both are plain 8 bit textures with
//! mips, read with the sampler's own filter, so an impostor keeps its model's colours and thin
//! parts up close to where it takes over. The files are lossless WebP.
//!
//! An impostor draws on the box of its model's bounds, in the main pass only: it blends the three
//! views nearest the camera's, each shifted by its depth, lights the result like the model and
//! writes the surface's own depth, so it meets the scene's depth where the model would.

use bevy::{
    image::{ImageFilterMode, ImageLoaderSettings, ImageSampler, ImageSamplerDescriptor},
    prelude::*,
    render::render_resource::{AsBindGroup, ShaderRef},
};

use super::prototypes::PROTOTYPES;

/// Texels covered less than this are cut out (the impostor shader's `CUTOFF`).
pub(crate) const IMPOSTOR_CUTOFF: f32 = 0.5;

/// Views along each side of the grid.
pub(crate) const GRID_SIZE: u32 = 8;

/// The direction from the model to the camera of the view at `cell` of a `grid` by `grid` grid:
/// the grid folds the upper hemisphere into a square, the zenith at its centre and the horizon
/// along its edges. `landscape_tree_impostor.wgsl` has the same mapping.
#[cfg(any(test, not(target_arch = "wasm32")))]
pub(crate) fn view_direction(cell: UVec2, grid: u32) -> Vec3 {
    let e = cell.as_vec2() / (grid - 1) as f32 * 2.0 - 1.0;
    let t = Vec2::new(e.x + e.y, e.x - e.y) * 0.5;
    Vec3::new(t.x, 1.0 - t.x.abs() - t.y.abs(), t.y).normalize()
}

/// Where `direction` (upwards or level) falls on the grid, in cells: the inverse of
/// [`view_direction`].
#[cfg(test)]
pub(crate) fn grid_position(direction: Vec3, grid: u32) -> Vec2 {
    let t = direction.xz() / (direction.x.abs() + direction.y.abs() + direction.z.abs());
    (Vec2::new(t.x + t.y, t.x - t.y) * 0.5 + 0.5) * (grid - 1) as f32
}

/// The image axes of the view from `direction`: to the right and up, as a camera there looking
/// back at the model holds them.
#[cfg(any(test, not(target_arch = "wasm32")))]
pub(crate) fn view_axes(direction: Vec3) -> (Vec3, Vec3) {
    let right = view_up_hint(direction).cross(direction).normalize();
    (right, direction.cross(right))
}

/// The up a camera looking along `-direction` is given: the world's, or north for a view from
/// straight above.
#[cfg(any(test, not(target_arch = "wasm32")))]
pub(crate) fn view_up_hint(direction: Vec3) -> Vec3 {
    if direction.y.abs() > 0.9999 {
        Vec3::NEG_Z
    } else {
        Vec3::Y
    }
}

/// The radius of the sphere a prototype's views frame, in metres at scale 1: its model's reach
/// and a margin, which keeps the model off its tiles' edges.
pub(crate) fn frame_radius(prototype: usize) -> f32 {
    PROTOTYPES[prototype].reach * 1.04
}

/// The centre of a prototype's bounds in the space of the box its impostor draws on: the box
/// stands at the instance's own origin, a unit of it as large as the bounds.
pub(crate) fn box_centre(prototype: usize) -> Vec3 {
    PROTOTYPES[prototype].centre() / PROTOTYPES[prototype].size()
}

/// An impostor's two atlases, of [`GRID_SIZE`] views a side.
#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
pub(crate) struct TreeImpostor {
    /// The views along a side of the grid, in x; in y, the radius of the sphere they frame over
    /// the half diagonal of the model's bounds, the box the impostor draws on.
    #[uniform(0)]
    pub grid: Vec4,
    /// The centre of the model's bounds in the box's own space ([`box_centre`]).
    #[uniform(0)]
    pub centre: Vec4,
    /// sRGB base colour premultiplied by coverage, and coverage.
    #[texture(1)]
    #[sampler(2)]
    pub colour: Handle<Image>,
    /// The normal in the model's space premultiplied by coverage (0.5 is none), and the surface's
    /// depth along the view, from the far side of the model's sphere (0) to the near side (1).
    /// Half the colour atlas's texels a side.
    #[texture(3)]
    pub normal_depth: Handle<Image>,
}

/// The main pass only: no depth prepass and no shadows.
pub(crate) fn tree_impostor_plugin() -> MaterialPlugin<TreeImpostor> {
    MaterialPlugin {
        prepass_enabled: false,
        shadows_enabled: false,
        ..default()
    }
}

impl Material for TreeImpostor {
    fn fragment_shader() -> ShaderRef {
        super::tree_impostor_shader()
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Mask(IMPOSTOR_CUTOFF)
    }
}

impl TreeImpostor {
    pub(crate) fn new(
        prototype: usize,
        colour: Handle<Image>,
        normal_depth: Handle<Image>,
    ) -> Self {
        let half_diagonal = (PROTOTYPES[prototype].size() * 0.5).length();
        Self {
            grid: Vec4::new(
                GRID_SIZE as f32,
                frame_radius(prototype) / half_diagonal,
                0.0,
                0.0,
            ),
            centre: box_centre(prototype).extend(0.0),
            colour,
            normal_depth,
        }
    }
}

/// How an atlas loads: filtered between its texels and its mips, never wrapped. `srgb` for the
/// colour atlas.
pub(crate) fn atlas_settings(srgb: bool) -> impl Fn(&mut ImageLoaderSettings) + Send + Sync {
    move |settings| {
        settings.is_srgb = srgb;
        settings.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
            mag_filter: ImageFilterMode::Linear,
            min_filter: ImageFilterMode::Linear,
            mipmap_filter: ImageFilterMode::Linear,
            ..default()
        });
    }
}

/// The colour atlas's file name for a model, and the normal and depth atlas's.
pub(crate) fn atlas_files(asset: &str) -> [String; 2] {
    [
        format!("{asset}.colour.webp"),
        format!("{asset}.normal.webp"),
    ]
}
