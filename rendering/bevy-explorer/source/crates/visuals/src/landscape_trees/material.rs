//! The surfaces of the trees, bushes and stones: their authored values on bevy's lit material, the
//! leaves swaying in the wind, and the stones taking the ground's colour and moss.

use bevy::{
    image::{
        ImageAddressMode, ImageFilterMode, ImageLoaderSettings, ImageSampler,
        ImageSamplerDescriptor,
    },
    pbr::{ExtendedMaterial, MaterialExtension, MaterialExtensionKey, MaterialExtensionPipeline},
    prelude::*,
    render::{
        mesh::MeshVertexBufferLayoutRef,
        render_resource::{
            AsBindGroup, Face, RenderPipelineDescriptor, ShaderRef, SpecializedMeshPipelineError,
        },
    },
};
use boimp::{bake::ImposterBakeMaterialExtension, Imposter};

use super::ASSET_DIR;

/// A material slot of the models, which name their slots after these variants.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Surface {
    LeafYellow,
    LeafPink,
    LeafGreen,
    LeafBushGreen,
    LeafBushGreenDark,
    Trunk,
    Rock01,
    Rock02,
    Rock03,
}

/// Wind on a surface, in the layout's frame (x east, z north).
pub(crate) struct Wind {
    pub speed: f32,
    pub strength: f32,
    pub frequency: f32,
    pub turbulence: f32,
    pub direction: Vec3,
    pub flutter_speed: f32,
    pub flutter_strength: f32,
    pub flutter_frequency: f32,
}

pub(crate) struct SurfaceSpec {
    /// In sRGB, multiplied with the texture.
    pub base_color: Color,
    /// Under `landscape/trees/`.
    pub texture: &'static str,
    /// The texture's stored values are used as they are, not decoded from sRGB.
    pub linear: bool,
    /// Under `landscape/trees/`.
    pub normal_map: Option<&'static str>,
    /// Texels whose alpha is below this are cut out, and both faces are drawn; without it the
    /// surface is opaque and drawn from the front.
    pub cutoff: Option<f32>,
    pub perceptual_roughness: f32,
    pub wind: Option<Wind>,
    pub stone: Option<StoneSpec>,
}

/// How a stone blends the ground's colour over its foot and moss over its upward faces.
pub(crate) struct StoneSpec {
    /// In sRGB.
    pub moss: Color,
    /// Faces turned up at least this far (the height of their unit normal) are fully mossed; the
    /// moss thins over the steeper faces, and a little stays even on the undersides.
    pub moss_mask: f32,
}

/// Under `landscape/trees/`: the ground colour the stones take near the ground.
pub(crate) const TERRAIN_TEXTURE: &str = "terrain_color.jpg";
/// Repeats of the terrain texture per 10 m of world.
const TERRAIN_TILING: f32 = 0.6;
/// The shift of the terrain texture's coordinates, in repeats.
const TERRAIN_OFFSET: f32 = 0.5;

/// The tree leaves' wind; the bushes' is gentler and slower to flutter.
const LEAF_WIND: Wind = Wind {
    speed: 1.0,
    strength: 0.5,
    frequency: 0.0,
    turbulence: 1.3,
    direction: Vec3::X,
    flutter_speed: 0.8,
    flutter_strength: 0.1,
    flutter_frequency: 5.0,
};
const BUSH_WIND: Wind = Wind {
    speed: 1.5,
    strength: 0.05,
    frequency: 0.0,
    turbulence: 1.5,
    direction: Vec3::X,
    flutter_speed: 0.35,
    flutter_strength: 0.1,
    flutter_frequency: 5.0,
};
const LEAF_CUTOFF: f32 = 0.8;
/// Leaves under bevy's image-based light: a glossy leaf mirrors the sky, so they stay fully rough.
const LEAF_ROUGHNESS: f32 = 1.0;

const fn leaf(base_color: Color, texture: &'static str, wind: Wind) -> SurfaceSpec {
    SurfaceSpec {
        base_color,
        texture,
        linear: true,
        normal_map: None,
        cutoff: Some(LEAF_CUTOFF),
        perceptual_roughness: LEAF_ROUGHNESS,
        wind: Some(wind),
        stone: None,
    }
}

/// Smoothness 0.209 as roughness.
const fn rock(
    texture: &'static str,
    normal_map: &'static str,
    moss: Color,
    moss_mask: f32,
) -> SurfaceSpec {
    SurfaceSpec {
        base_color: Color::WHITE,
        texture,
        linear: false,
        normal_map: Some(normal_map),
        cutoff: None,
        perceptual_roughness: 1.0 - 0.209,
        wind: None,
        stone: Some(StoneSpec { moss, moss_mask }),
    }
}

/// The first and third stones' moss.
const MOSS: Color = Color::srgb(0.043137256, 0.42745098, 0.3019608);

/// Indexed by `Surface`.
pub(crate) const SURFACES: [SurfaceSpec; 9] = [
    leaf(
        Color::srgb(1.0, 0.7611569, 0.28773582),
        "leaf.png",
        LEAF_WIND,
    ),
    leaf(Color::srgb(1.0, 0.5224057, 0.504717), "leaf.png", LEAF_WIND),
    leaf(
        Color::srgb(0.27367392, 0.7735849, 0.5473779),
        "leaf.png",
        LEAF_WIND,
    ),
    leaf(
        Color::srgb(0.1699448, 0.6320754, 0.42576712),
        "bush_leaves.png",
        BUSH_WIND,
    ),
    leaf(
        Color::srgb(0.11320755, 0.43626308, 0.4528302),
        "bush_leaves.png",
        BUSH_WIND,
    ),
    // smoothness 0.33 as roughness
    SurfaceSpec {
        base_color: Color::WHITE,
        texture: "trunk_color.jpg",
        linear: false,
        normal_map: Some("trunk_normal.jpg"),
        cutoff: None,
        perceptual_roughness: 1.0 - 0.33,
        wind: None,
        stone: None,
    },
    rock("stone01_color.jpg", "stone01_normal.jpg", MOSS, 0.9),
    rock(
        "stone02_color.jpg",
        "stone02_normal.jpg",
        Color::srgb(0.042052332, 0.4245283, 0.3003053),
        0.734,
    ),
    rock("stone03_color.jpg", "stone03_normal.jpg", MOSS, 0.886),
];

pub(crate) const ALL_SURFACES: [Surface; 9] = [
    Surface::LeafYellow,
    Surface::LeafPink,
    Surface::LeafGreen,
    Surface::LeafBushGreen,
    Surface::LeafBushGreenDark,
    Surface::Trunk,
    Surface::Rock01,
    Surface::Rock02,
    Surface::Rock03,
];

impl Surface {
    pub(crate) fn spec(self) -> &'static SurfaceSpec {
        &SURFACES[self as usize]
    }
}

pub(crate) type TreeMaterial = ExtendedMaterial<TreeSway>;

/// The wind of `landscape_tree.wgsl`.
#[derive(Asset, TypePath, AsBindGroup, Clone, Default)]
pub(crate) struct TreeSway {
    /// Speed, strength, frequency and turbulence of the sway.
    #[uniform(100)]
    sway: Vec4,
    /// Direction in the layout's frame (x east, z north).
    #[uniform(101)]
    direction: Vec4,
    /// Speed, strength and frequency of the flutter; w is 1 while the surface sways, else 0.
    #[uniform(102)]
    flutter: Vec4,
    /// The shares of a model's range over which its sway fades out ([`super::lod::wind_rest`]).
    #[uniform(103)]
    rest: Vec4,
}

impl TreeSway {
    pub(crate) fn new(wind: Option<&Wind>, enabled: bool) -> Self {
        let Some(wind) = wind else {
            return Self::default();
        };
        let (fading, still) = super::lod::wind_rest();
        Self {
            sway: Vec4::new(wind.speed, wind.strength, wind.frequency, wind.turbulence),
            direction: wind.direction.extend(0.0),
            flutter: Vec4::new(
                wind.flutter_speed,
                wind.flutter_strength,
                wind.flutter_frequency,
                f32::from(u8::from(enabled)),
            ),
            rest: Vec4::new(fading, still, 0.0, 0.0),
        }
    }
}

impl MaterialExtension for TreeSway {
    type Base = StandardMaterial;

    fn vertex_shader() -> ShaderRef {
        super::tree_vertex_shader()
    }
    fn prepass_vertex_shader() -> ShaderRef {
        super::tree_vertex_shader()
    }
    fn deferred_vertex_shader() -> ShaderRef {
        super::tree_vertex_shader()
    }
    fn fragment_shader() -> ShaderRef {
        super::soft_shadows_fragment()
    }
}

pub(crate) type TreeImpostor = ExtendedMaterial<ImpostorLight>;

/// boimp's impostor material, lit as the trees' surfaces are and dithered over its visibility
/// range (`landscape_tree_impostor.wgsl`).
#[derive(Asset, TypePath, AsBindGroup, Clone, Default)]
pub(crate) struct ImpostorLight {}

impl MaterialExtension for ImpostorLight {
    type Base = Imposter;

    fn fragment_shader() -> ShaderRef {
        super::impostor_fragment()
    }
}

/// Baked into an impostor, a surface keeps its colour, cut-out, normals and roughness.
impl ImposterBakeMaterialExtension for TreeSway {
    fn imposter_fragment_shader() -> ShaderRef {
        super::tree_bake_shader()
    }
}

/// A surface's material: a tree's or bush's, or a stone's.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SurfaceMaterial {
    Tree(Handle<TreeMaterial>),
    Stone(Handle<StoneMaterial>),
}

pub(crate) type StoneMaterial = ExtendedMaterial<StoneBlend>;

/// The ground's colour and the moss of `soft_shadows.wgsl`'s stone blend.
#[derive(Asset, TypePath, AsBindGroup, Clone)]
pub(crate) struct StoneBlend {
    /// The moss colour, linear, in rgb.
    #[uniform(100)]
    pub(crate) moss: Vec4,
    /// The moss mask, the terrain texture's tiling and its offset.
    #[uniform(101)]
    pub(crate) terrain: Vec4,
    #[texture(102)]
    #[sampler(103)]
    pub(crate) terrain_texture: Handle<Image>,
}

impl MaterialExtension for StoneBlend {
    type Base = StandardMaterial;

    fn fragment_shader() -> ShaderRef {
        super::soft_shadows_fragment()
    }

    fn specialize(
        _pipeline: &MaterialExtensionPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        _key: MaterialExtensionKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        if let Some(fragment) = descriptor.fragment.as_mut() {
            fragment.shader_defs.push("LANDSCAPE_STONE".into());
        }
        Ok(())
    }
}

/// Repeating, filtered within a mip and not between mips.
fn sampler() -> ImageSampler {
    ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Nearest,
        ..default()
    })
}

pub(crate) fn load_texture(asset_server: &AssetServer, file: &str, srgb: bool) -> Handle<Image> {
    asset_server.load_with_settings(
        format!("{ASSET_DIR}/{file}"),
        move |settings: &mut ImageLoaderSettings| {
            settings.is_srgb = srgb;
            settings.sampler = sampler();
        },
    )
}

/// The material of a tree or bush surface, with its textures loading.
pub(crate) fn surface_material(
    spec: &SurfaceSpec,
    asset_server: &AssetServer,
    wind: bool,
) -> (TreeMaterial, Vec<Handle<Image>>) {
    let (base, textures) = lit_material(spec, asset_server);
    let material = TreeMaterial {
        base,
        extension: TreeSway::new(spec.wind.as_ref(), wind),
    };
    (material, textures)
}

/// The material of a stone surface, with its textures loading.
pub(crate) fn stone_material(
    spec: &SurfaceSpec,
    stone: &StoneSpec,
    asset_server: &AssetServer,
) -> (StoneMaterial, Vec<Handle<Image>>) {
    let (base, mut textures) = lit_material(spec, asset_server);
    let terrain_texture = load_texture(asset_server, TERRAIN_TEXTURE, true);
    textures.push(terrain_texture.clone());
    let moss = stone.moss.to_linear();
    let material = StoneMaterial {
        base,
        extension: StoneBlend {
            moss: Vec4::new(moss.red, moss.green, moss.blue, 0.0),
            terrain: Vec4::new(stone.moss_mask, TERRAIN_TILING, TERRAIN_OFFSET, 0.0),
            terrain_texture,
        },
    };
    (material, textures)
}

/// A surface's values on bevy's lit material, with its textures loading.
fn lit_material(
    spec: &SurfaceSpec,
    asset_server: &AssetServer,
) -> (StandardMaterial, Vec<Handle<Image>>) {
    let texture = load_texture(asset_server, spec.texture, !spec.linear);
    let normal_map = spec
        .normal_map
        .map(|file| load_texture(asset_server, file, false));
    let textures = [Some(texture.clone()), normal_map.clone()]
        .into_iter()
        .flatten()
        .collect();
    let material = StandardMaterial {
        base_color: spec.base_color,
        base_color_texture: Some(texture),
        normal_map_texture: normal_map,
        alpha_mode: spec.cutoff.map_or(AlphaMode::Opaque, AlphaMode::Mask),
        // the leaf cards keep their normals on both faces
        cull_mode: if spec.cutoff.is_some() {
            None
        } else {
            Some(Face::Back)
        },
        double_sided: false,
        perceptual_roughness: spec.perceptual_roughness,
        ..default()
    };
    (material, textures)
}
