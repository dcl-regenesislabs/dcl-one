use bevy::prelude::*;
use scene_material::{SceneBounds, SceneBoundsKey};

// cache keys for derived avatar materials. identical avatars should share
// material assets so they can batch: bindless is disabled, so every material
// asset is its own bind group and a batch break. keys hash exactly the fields
// the derived materials are built from, with f32s taken as raw bits.

pub type BoundsBits = SceneBoundsKey;

#[derive(PartialEq, Eq, Hash, Clone)]
pub struct AvatarMatKey {
    source: Option<AssetId<StandardMaterial>>,
    texture: Option<AssetId<Image>>,
    base_color: [u32; 4],
    emissive: [u32; 4],
    depth_bias: u32,
    bounds: BoundsBits,
    oob: u32,
}

/// An emote prop's scene material: the glb material it copies, and its avatar's bounds. The
/// capsule dither and base opacity are the same for every prop, and the player's own prop skips
/// the dither by its mesh tag, so they are not part of the key.
///
/// The key names the glb material by its asset id, not by its contents: the scene material copies
/// it once, when the first prop that draws it is shown. A later change to the glb material does
/// not reach that copy: every prop with the same key, one shown after the change included, draws
/// the old copy until no prop holds it.
#[derive(PartialEq, Eq, Hash, Clone)]
pub(crate) struct PropMatKey {
    source: AssetId<StandardMaterial>,
    bounds: BoundsBits,
    oob: u32,
}

impl PropMatKey {
    pub(crate) fn new(source: AssetId<StandardMaterial>, bounds: BoundsBits, oob: f32) -> Self {
        Self {
            source,
            bounds,
            oob: oob.to_bits(),
        }
    }
}

#[derive(PartialEq, Eq, Hash, Clone)]
pub struct AvatarMaskKey {
    texture: AssetId<Image>,
    mask: AssetId<Image>,
    color: [u32; 4],
    bounds: BoundsBits,
    oob: u32,
}

pub(super) fn color_bits(color: Color) -> [u32; 4] {
    linear_bits(color.to_linear())
}

fn linear_bits(color: LinearRgba) -> [u32; 4] {
    color.to_vec4().to_array().map(f32::to_bits)
}

pub fn bounds_bits(bounds: &SceneBounds) -> BoundsBits {
    bounds.key()
}

impl AvatarMatKey {
    pub fn new(
        source: Option<AssetId<StandardMaterial>>,
        texture: Option<AssetId<Image>>,
        base_color: Color,
        emissive: LinearRgba,
        depth_bias: f32,
        bounds: BoundsBits,
        oob: f32,
    ) -> Self {
        Self {
            source,
            texture,
            base_color: color_bits(base_color),
            emissive: linear_bits(emissive),
            depth_bias: depth_bias.to_bits(),
            bounds,
            oob: oob.to_bits(),
        }
    }
}

impl AvatarMaskKey {
    pub fn new(
        texture: AssetId<Image>,
        mask: AssetId<Image>,
        color: Color,
        bounds: BoundsBits,
        oob: f32,
    ) -> Self {
        Self {
            texture,
            mask,
            color: color_bits(color),
            bounds,
            oob: oob.to_bits(),
        }
    }
}
