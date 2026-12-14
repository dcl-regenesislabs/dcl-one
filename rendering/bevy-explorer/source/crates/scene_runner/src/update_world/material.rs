use std::{
    hash::{Hash, Hasher},
    sync::OnceLock,
    time::Duration,
};

use alloy_core::primitives::Address;
use bevy::{
    asset::{AssetPath, RenderAssetUsages},
    ecs::system::SystemParam,
    gltf::GltfImageSettings,
    image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor},
    math::Affine2,
    pbr::NotShadowCaster,
    platform::collections::HashMap,
    prelude::*,
    render::{primitives::Aabb, view::DynamicSkinnedMeshBounds},
};
use common::{structs::AppConfig, util::AsH160};
use comms::profile::{ProfileCache, ProfileManager};
use ipfs::{ipfs_path::IpfsPath, IpfsAssetServer};

use crate::{
    gltf_resolver::GltfMaterialResolver,
    renderer_context::RendererSceneContext,
    scene_spawn_slice::{mark_waiting, InstantiationBudget},
    update_scene::pointer_results::ResolveCursor,
    ContainerEntity, SceneEntity, SceneSets,
};
use dcl_component::{
    proto_components::{
        common::{
            texture_union::{self, Tex},
            TextureFilterMode, TextureUnion, TextureWrapMode, Vector2,
        },
        sdk::components::{pb_material, MaterialTransparencyMode, PbMaterial},
        Color3BevyToDcl, Color3DclToBevy, Color4BevyToDcl, Color4DclToBevy,
    },
    SceneComponentId, SceneEntityId,
};
use dcl_types::interface::{ComponentPosition, CrdtType};
use scene_material::{SceneBound, SceneMaterial};

use super::{
    mesh_renderer::{update_mesh, PendingPrimitive},
    scene_ui::UiTextureOutput,
    AddCrdtInterfaceExt,
};

pub struct MaterialDefinitionPlugin;

#[derive(Component, Clone)]
pub struct BaseMaterial {
    pub material: StandardMaterial,
    pub gltf: String,
    pub name: String,
}

#[derive(Debug, Default, Clone)]
pub struct MaterialDefinition {
    pub material: StandardMaterial,
    pub shadow_caster: bool,
    /// An SDK PBR material without a glTF base, which has emissive rules of its own
    /// (`SCENE_PLAIN_EMISSIVE`).
    pub plain_emissive: bool,
    pub base_color_texture: Option<TextureUnion>,
    pub emmissive_texture: Option<TextureUnion>,
    pub normal_map: Option<TextureUnion>,
    pub alpha_texture: Option<TextureUnion>,
}

#[derive(Component, Clone)]
pub struct PbMaterialComponent(pub PbMaterial);

impl From<PbMaterial> for PbMaterialComponent {
    fn from(value: PbMaterial) -> Self {
        Self(value)
    }
}

static DEFAULT_BASE: OnceLock<StandardMaterial> = OnceLock::new();

fn tex_is_present(tex: &Option<TextureUnion>) -> bool {
    tex.as_ref().is_some_and(|tex| {
        match &tex.tex {
            Some(Tex::Texture(inner_texture)) => {
                // creator hub likes to emit textures with empty sources,
                // then we have to pretend they are not specified
                !inner_texture.src.is_empty()
            }
            Some(_) => true,
            None => false,
        }
    })
}

fn content_src(image: &Handle<Image>) -> Option<String> {
    let ipfs_path = IpfsPath::new_from_path(image.path()?.path()).ok()??;
    ipfs_path.content_path().map(ToOwned::to_owned)
}

/// `bound_material.wgsl` multiplies every emissive by 5; an SDK emissive of 1 is as bright as a
/// white surface under a light of intensity 1.
const SDK_EMISSIVE_SCALE: f32 = 0.2;

/// The uv transform of a material, from its main texture's tiling and offset: `offset + uv *
/// tiling` with the texture's origin at its bottom left. The meshes' v runs down from the top
/// (`1 - v`), which moves the offset's sign and the tiling's anchor.
fn texture_uv_transform(texture: &Option<TextureUnion>) -> Affine2 {
    let Some(TextureUnion {
        tex: Some(texture_union::Tex::Texture(texture)),
    }) = texture
    else {
        return Affine2::IDENTITY;
    };
    let tiling = texture.tiling.map(|t| Vec2::from(&t)).unwrap_or(Vec2::ONE);
    let offset = texture.offset.map(|o| Vec2::from(&o)).unwrap_or(Vec2::ZERO);
    Affine2 {
        matrix2: Mat2::from_diagonal(tiling),
        translation: Vec2::new(offset.x, 1.0 - tiling.y - offset.y),
    }
}

impl MaterialDefinition {
    pub fn from_base_and_material(base: Option<&BaseMaterial>, pb_material: &PbMaterial) -> Self {
        // a material that names a glTF keeps the glTF's alpha and emissive rules: what
        // `dcl_material_from_standard_material` writes for one has to draw the same read back
        let gltf_backed = base.is_some();
        let base = base
            .map(|b| &b.material)
            .unwrap_or(DEFAULT_BASE.get_or_init(|| StandardMaterial {
                base_color: Color::WHITE,
                emissive: LinearRgba::BLACK,
                perceptual_roughness: 0.5,
                metallic: 0.5,
                reflectance: 0.5,
                ..Default::default()
            }));

        let (material, base_color_texture, emmissive_texture, normal_map) = match &pb_material
            .material
        {
            Some(pb_material::Material::Unlit(unlit)) => {
                let base_color = unlit
                    .diffuse_color
                    .map(Color4DclToBevy::convert_srgba)
                    .unwrap_or(base.base_color);

                let alpha_mode = match unlit.alpha_test {
                    Some(alpha_test) if gltf_backed => AlphaMode::Mask(alpha_test),
                    _ if tex_is_present(&unlit.alpha_texture) => AlphaMode::Blend,
                    _ if gltf_backed && base_color.alpha() < 1.0 => AlphaMode::Blend,
                    // `alpha_test` and the diffuse alpha leave an SDK unlit material opaque
                    _ => AlphaMode::Opaque,
                };

                let uv_transform = texture_uv_transform(&unlit.texture);

                (
                    StandardMaterial {
                        base_color,
                        unlit: true,
                        alpha_mode,
                        uv_transform,
                        ..base.clone()
                    },
                    unlit.texture.clone(),
                    None,
                    None,
                )
            }
            Some(pb_material::Material::Pbr(pbr)) => {
                let base_color = pbr
                    .albedo_color
                    .map(Color4DclToBevy::convert_srgba)
                    .unwrap_or(base.base_color);

                let alpha_mode = match pbr
                    .transparency_mode
                    .map(MaterialTransparencyMode::from_i32)
                    .unwrap_or(None)
                {
                    Some(MaterialTransparencyMode::MtmOpaque) => AlphaMode::Opaque,
                    Some(MaterialTransparencyMode::MtmAlphaTest) => {
                        AlphaMode::Mask(pbr.alpha_test.unwrap_or(0.5))
                    }
                    Some(MaterialTransparencyMode::MtmAlphaBlend) => AlphaMode::Blend,
                    // blended without a cutoff (bound_material.wgsl)
                    Some(MaterialTransparencyMode::MtmAlphaTestAndAlphaBlend) => {
                        AlphaMode::Premultiplied
                    }
                    // `alpha_test` applies in the alpha-test mode only, and the deprecated
                    // alpha texture never
                    Some(MaterialTransparencyMode::MtmAuto) | None => {
                        if base_color.alpha() < 1.0 {
                            AlphaMode::Blend
                        } else {
                            AlphaMode::Opaque
                        }
                    }
                };

                // HDR, so linear, unlike the other colours. an emissive texture alone emits
                // nothing: the unset colour is black
                let emissive = pbr
                    .emissive_color
                    .map(|color| {
                        color.convert_linear_rgb().to_linear()
                            * pbr.emissive_intensity.unwrap_or(2.0)
                            * SDK_EMISSIVE_SCALE
                    })
                    .unwrap_or(LinearRgba::BLACK);
                let emits = emissive.red > 0.0 || emissive.green > 0.0 || emissive.blue > 0.0;

                let uv_transform = texture_uv_transform(&pbr.texture);

                // the glTF's own normal map comes back as a bump texture with its green channel up
                let own_normal_map = gltf_backed
                    && matches!(
                        pbr.bump_texture.as_ref().and_then(|t| t.tex.as_ref()),
                        Some(Tex::Texture(texture))
                            if base.normal_map_texture.as_ref().and_then(content_src).as_deref()
                                == Some(texture.src.as_str())
                    );

                (
                    StandardMaterial {
                        base_color,
                        emissive,
                        // TODO what is pbr.reflectivity_color?
                        metallic: pbr.metallic.unwrap_or(base.metallic),
                        perceptual_roughness: pbr.roughness.unwrap_or(base.perceptual_roughness),
                        // TODO specular intensity
                        alpha_mode,
                        // a bump texture's green channel points down the image
                        flip_normal_map_y: if own_normal_map || !tex_is_present(&pbr.bump_texture) {
                            base.flip_normal_map_y
                        } else {
                            true
                        },
                        uv_transform,
                        ..base.clone()
                    },
                    pbr.texture.clone(),
                    // the shader reads a black emissive with a texture as "use the texture"
                    // (glTF materials rely on it), so a material that emits nothing binds none
                    pbr.emissive_texture
                        .clone()
                        .filter(|_| emits || gltf_backed),
                    pbr.bump_texture.clone(),
                )
            }
            None => {
                // use base defaults
                (base.clone(), None, None, None)
            }
        };

        let shadow_caster = match &pb_material.material {
            // an unlit material casts no shadow, whatever `cast_shadows` says
            Some(pb_material::Material::Unlit(_)) => false,
            Some(pb_material::Material::Pbr(pbr)) => pbr.cast_shadows.unwrap_or(true),
            None => !base.unlit,
        };

        let alpha_texture = match &pb_material.material {
            Some(pb_material::Material::Unlit(unlit)) => unlit
                .alpha_texture
                .clone()
                // a glTF's alpha is its texture's own, not the brightness of one
                .filter(|_| !gltf_backed && tex_is_present(&unlit.alpha_texture)),
            _ => None,
        };

        Self {
            material,
            shadow_caster,
            alpha_texture,
            plain_emissive: !gltf_backed
                && matches!(&pb_material.material, Some(pb_material::Material::Pbr(_))),
            base_color_texture,
            emmissive_texture,
            normal_map,
        }
    }
}

impl Plugin for MaterialDefinitionPlugin {
    fn build(&self, app: &mut App) {
        app.add_crdt_lww_component::<PbMaterial, PbMaterialComponent>(
            SceneComponentId::MATERIAL,
            ComponentPosition::EntityOnly,
        );

        app.add_systems(
            Update,
            (
                init_cache,
                remove_freed_cached_materials,
                follow_avatar_faces,
                update_materials,
                add_missing_tangents,
                update_bias,
                update_loading_materials,
            )
                .chain()
                .in_set(SceneSets::PostLoop)
                // we must run after update_mesh as that inserts a default material if none is present,
                // and marks the first materials it paid for (`MaterialPrepaid`) and the primitives
                // that wait (`PendingPrimitive`): the command flush between the two shows them here
                .after(update_mesh),
        );
        app.init_resource::<CachedMaterialOwners>();
    }
}

/// What an entity's first material costs the frame when the scene's cache already holds it.
pub const MATERIAL_COST: Duration = Duration::from_micros(1);

/// What an entity's first material costs the frame when it is created: mostly the render world
/// preparing it. Measured with the same stress scene as
/// [`PRIMITIVE_COST`](super::mesh_renderer::PRIMITIVE_COST).
pub const NEW_MATERIAL_COST: Duration = Duration::from_micros(8);

/// The entity's first material was paid for with its primitive (`update_mesh`): it is created
/// in the same frame, without asking the slice again.
#[derive(Component)]
#[component(storage = "SparseSet")]
pub struct MaterialPrepaid;

/// The entity's first material waits: for the next frame's instantiation slice, for its
/// primitive, or for a texture source.
#[derive(Component)]
#[component(storage = "SparseSet")]
pub struct PendingMaterial;

#[derive(Component)]
pub struct RetryMaterial(pub Vec<Handle<Image>>);

#[derive(Component)]
pub struct MaterialSource(pub Entity);

/// The avatar textures of the entity's material, so it can be made again when a profile's
/// face is another. Public only for being named in [`update_materials`]' queries.
#[derive(Component)]
pub struct AvatarMaterialSource {
    /// each avatar with the face url the material was made with: empty for none, and for a
    /// face whose image waits while the entity keeps the material it had (`keeps`)
    faces: Vec<(Address, String)>,
    /// The material was made again for another face of the same avatars, its `PbMaterial`
    /// unchanged. Should that face's image fail and wait to be asked for again, the entity
    /// keeps the material it shows, with the face before, instead of one without a face.
    keeps: bool,
}

impl AvatarMaterialSource {
    /// Whether a material made again with `faces`, for an unchanged `PbMaterial`, shows
    /// another face of the avatars this one was made for.
    fn replaced_by(&self, faces: &[(Address, String)]) -> bool {
        let pairs = || self.faces.iter().zip(faces);
        self.faces.len() == faces.len()
            && pairs().all(|(old, new)| old.0 == new.0)
            && (self.keeps
                || pairs()
                    .any(|(old, new)| !old.1.is_empty() && !new.1.is_empty() && old.1 != new.1))
    }
}

/// The addresses of the avatar textures a material names, in the texture fields a
/// [`MaterialDefinition`] can take one from.
fn avatar_addresses(material: &PbMaterial) -> impl Iterator<Item = Address> + '_ {
    let textures = match &material.material {
        Some(pb_material::Material::Unlit(unlit)) => [&unlit.texture, &unlit.alpha_texture, &None],
        Some(pb_material::Material::Pbr(pbr)) => {
            [&pbr.texture, &pbr.emissive_texture, &pbr.bump_texture]
        }
        None => [&None; 3],
    };
    textures
        .into_iter()
        .filter_map(|texture| match texture.as_ref()?.tex.as_ref()? {
            Tex::AvatarTexture(avatar) => avatar.user_id.as_h160(),
            _ => None,
        })
}

#[derive(Component)]
pub struct VideoTextureOutput(pub Handle<Image>);

#[derive(Debug)]
pub enum TextureResolveError {
    SourceNotAvailable,
    SourceNotReady,
    SceneNotFound,
    AvatarNotFound,
    NoTexture,
    NotImplemented,
}

#[derive(SystemParam)]
pub struct TextureResolver<'w, 's> {
    ipfas: IpfsAssetServer<'w, 's>,
    videos: Query<'w, 's, &'static VideoTextureOutput>,
    uis: Query<'w, 's, &'static UiTextureOutput>,
    profiles: ProfileManager<'w, 's>,
}

#[derive(Debug)]
pub struct ResolvedTexture {
    pub image: Handle<Image>,
    pub source_entity: Option<Entity>,
    pub camera_target: Option<ResolveCursor>,
    /// override for the material uv_transform (used to sample a sub-rect of a shared
    /// ui-canvas atlas); `None` leaves the definition's uv_transform unchanged
    pub uv_transform: Option<Affine2>,
}

pub fn texture_image_settings(
    wrap_mode: Option<i32>,
    filter_mode: Option<i32>,
    is_srgb: bool,
) -> GltfImageSettings {
    let filter_mode = match filter_mode
        .and_then(TextureFilterMode::from_i32)
        .unwrap_or(TextureFilterMode::TfmBilinear)
    {
        TextureFilterMode::TfmPoint => ImageFilterMode::Nearest,
        TextureFilterMode::TfmBilinear => ImageFilterMode::Linear,
        TextureFilterMode::TfmTrilinear => ImageFilterMode::Linear,
    };
    let wrap_mode = match wrap_mode
        .and_then(TextureWrapMode::from_i32)
        .unwrap_or(TextureWrapMode::TwmClamp)
    {
        TextureWrapMode::TwmRepeat => ImageAddressMode::Repeat,
        TextureWrapMode::TwmClamp => ImageAddressMode::ClampToEdge,
        TextureWrapMode::TwmMirror => ImageAddressMode::MirrorRepeat,
    };
    GltfImageSettings {
        is_srgb,
        sampler: ImageSamplerDescriptor {
            address_mode_u: wrap_mode,
            address_mode_v: wrap_mode,
            mag_filter: filter_mode,
            min_filter: filter_mode,
            mipmap_filter: filter_mode,
            ..default()
        },
        asset_usage: RenderAssetUsages::RENDER_WORLD,
    }
}

impl TextureResolver<'_, '_> {
    pub fn resolve_texture(
        &mut self,
        scene: &RendererSceneContext,
        texture: &texture_union::Tex,
    ) -> Result<ResolvedTexture, TextureResolveError> {
        self.resolve_texture_as(scene, texture, true)
    }

    /// `is_srgb` is false for data the shader reads as numbers, a normal map.
    fn resolve_texture_as(
        &mut self,
        scene: &RendererSceneContext,
        texture: &texture_union::Tex,
        is_srgb: bool,
    ) -> Result<ResolvedTexture, TextureResolveError> {
        match texture {
            texture_union::Tex::Texture(texture) => {
                if texture.src.is_empty() {
                    return Err(TextureResolveError::NoTexture);
                }
                Ok(ResolvedTexture {
                    image: self
                        .ipfas
                        .load_image_variant(
                            &texture.src,
                            &scene.hash,
                            texture_image_settings(texture.wrap_mode, texture.filter_mode, is_srgb),
                        )
                        .unwrap(),
                    source_entity: None,
                    camera_target: None,
                    uv_transform: None,
                })
            }
            texture_union::Tex::AvatarTexture(at) => {
                let h160 = at
                    .user_id
                    .as_h160()
                    .ok_or(TextureResolveError::AvatarNotFound)?;
                let image = self
                    .profiles
                    .get_image(h160)
                    .map_err(|_| TextureResolveError::AvatarNotFound)?
                    .ok_or(TextureResolveError::SourceNotReady)?;

                Ok(ResolvedTexture {
                    image,
                    source_entity: None,
                    camera_target: None,
                    uv_transform: None,
                })
            }
            texture_union::Tex::VideoTexture(vt) => {
                let Some(video_entity) =
                    scene.bevy_entity(SceneEntityId::from_proto_u32(vt.video_player_entity))
                else {
                    warn!("failed to look up video source entity");
                    return Err(TextureResolveError::SourceNotAvailable);
                };

                if let Ok(vt) = self.videos.get(video_entity) {
                    debug!("adding video texture {:?}", vt.0);
                    Ok(ResolvedTexture {
                        image: vt.0.clone(),
                        source_entity: Some(video_entity),
                        camera_target: None,
                        uv_transform: None,
                    })
                } else {
                    debug!("video source entity not ready, retrying ...");
                    Err(TextureResolveError::SourceNotReady)
                }
            }
            texture_union::Tex::UiTexture(uit) => {
                let Some(ui_entity) =
                    scene.bevy_entity(SceneEntityId::from_proto_u32(uit.ui_canvas_entity))
                else {
                    warn!("failed to look up ui source entity");
                    return Err(TextureResolveError::SourceNotAvailable);
                };

                match self.uis.get(ui_entity) {
                    Ok(ui_t) => Ok(ResolvedTexture {
                        image: ui_t.image.clone(),
                        // track the canvas entity (which carries UiTextureOutput) so atlas
                        // slot changes re-resolve the material; the camera carries none
                        source_entity: Some(ui_entity),
                        camera_target: Some(ResolveCursor {
                            camera: ui_t.camera,
                            texture_size: ui_t.px_size,
                            px_offset: ui_t.px_offset,
                        }),
                        // sample only this canvas's slot within the shared atlas
                        uv_transform: Some(Affine2 {
                            matrix2: Mat2::from_diagonal(ui_t.uv_scale),
                            translation: ui_t.uv_offset,
                        }),
                    }),
                    Err(_) => {
                        debug!("ui source entity not ready, retrying ...");
                        Err(TextureResolveError::SourceNotReady)
                    }
                }
            }
        }
    }
}

#[derive(Component)]
pub struct MeshMaterial3dLoading(Handle<SceneMaterial>);

/// explicit shadow casting (from a gltf node modifier), takes precedence over the material's setting
#[derive(Component)]
pub struct ShadowCasterOverride(pub bool);

// hash of the material and of its avatars' face urls -> (material id, shadow caster)
#[derive(Component, Default)]
pub struct CachedMaterials(HashMap<u64, (AssetId<SceneMaterial>, bool)>);

// cached material id -> (scene root, material hash), to remove cache entries when materials are freed
#[derive(Resource, Default)]
pub struct CachedMaterialOwners(HashMap<AssetId<SceneMaterial>, (Entity, u64)>);

fn remove_freed_cached_materials(
    mut events: EventReader<AssetEvent<SceneMaterial>>,
    mut owners: ResMut<CachedMaterialOwners>,
    mut caches: Query<&mut CachedMaterials>,
) {
    for ev in events.read() {
        let AssetEvent::Removed { id } = ev else {
            continue;
        };
        let Some((root, hash)) = owners.0.remove(id) else {
            continue;
        };
        let Ok(mut cache) = caches.get_mut(root) else {
            continue;
        };
        // the hash may already have been rebuilt with a new material
        if cache.0.get(&hash).is_some_and(|(cached, _)| cached == id) {
            cache.0.remove(&hash);
        }
    }
}

fn init_cache(
    q: Query<Entity, (With<RendererSceneContext>, Without<CachedMaterials>)>,
    mut commands: Commands,
) {
    for ent in q.iter() {
        commands.entity(ent).try_insert(CachedMaterials::default());
    }
}

/// Has a material made again when a profile recorded since the last run gave one of its
/// avatars another face. Without such a record no entity is looked at.
fn follow_avatar_faces(
    mut commands: Commands,
    profiles: Res<ProfileCache>,
    sourced: Query<(Entity, &AvatarMaterialSource), With<PbMaterialComponent>>,
    mut seen: Local<u64>,
) {
    let revision = profiles.revision();
    if std::mem::replace(&mut *seen, revision) == revision {
        return;
    }
    for (ent, source) in &sourced {
        let stale = source
            .faces
            .iter()
            .any(|(address, face)| profiles.face_url(*address).is_some_and(|held| held != face));
        if stale {
            commands
                .entity(ent)
                .try_insert(RetryMaterial(Vec::default()));
        }
    }
}

type MaterialData = (
    Entity,
    Ref<'static, PbMaterialComponent>,
    &'static ContainerEntity,
    Option<&'static SceneEntity>,
    Option<&'static BaseMaterial>,
    Option<&'static ShadowCasterOverride>,
    Option<&'static AvatarMaterialSource>,
    Has<PendingMaterial>,
    Has<MaterialPrepaid>,
    Has<PendingPrimitive>,
);

pub fn update_materials(
    mut commands: Commands,
    prepaid_materials: Query<MaterialData, With<MaterialPrepaid>>,
    // one waiting for its primitive is left out: it comes back prepaid once `update_mesh` admits
    // the primitive, so a flood of waiting primitives is not walked here every frame
    pending_materials: Query<
        MaterialData,
        (
            With<PendingMaterial>,
            Without<PendingPrimitive>,
            Without<MaterialPrepaid>,
        ),
    >,
    new_materials: Query<
        MaterialData,
        (
            Or<(
                Changed<PbMaterialComponent>,
                Changed<BaseMaterial>,
                With<RetryMaterial>,
            )>,
            Without<PendingMaterial>,
            Without<MaterialPrepaid>,
        ),
    >,
    mut removed_materials: RemovedComponents<PbMaterialComponent>,
    has_material: Query<(), With<PbMaterialComponent>>,
    mut materials: ResMut<Assets<SceneMaterial>>,
    sourced: Query<(Entity, &MeshMaterial3d<SceneMaterial>, &MaterialSource)>,
    // ui-canvas atlas slot changes are applied to the material in place by
    // `update_canvas_material_uvs`, so only video sources need to trigger a re-resolve here
    sources: Query<Option<Ref<VideoTextureOutput>>>,
    mut resolver: TextureResolver,
    mut scenes: Query<(&mut RendererSceneContext, &mut CachedMaterials)>,
    mut owners: ResMut<CachedMaterialOwners>,
    config: Res<AppConfig>,
    mut gltf_resolver: GltfMaterialResolver,
    images: Res<Assets<Image>>,
    mut budget: InstantiationBudget,
) {
    gltf_resolver.begin_frame();

    // a material removed and added again in one tick keeps its place if it was waiting
    for ent in removed_materials.read() {
        if has_material.contains(ent) {
            continue;
        }
        if let Ok(mut e) = commands.get_entity(ent) {
            e.remove::<(PendingMaterial, MaterialPrepaid)>();
        }
    }

    let gate = budget.gate();
    // prepaid ones first: they come with their primitive, whatever stops the walk below. Then
    // what waited, before what is new; once the slice is spent the walk leaves the rest of the
    // waiting as they are, untouched. What is new is still gone through, to mark it and apply
    // changes.
    let waiting = pending_materials.iter().take_while(|_| !gate.is_spent());
    for (
        ent,
        mat,
        container,
        maybe_scene_ent,
        base,
        shadow_override,
        avatars,
        pending,
        prepaid,
        primitive_pending,
    ) in prepaid_materials
        .iter()
        .chain(waiting)
        .chain(new_materials.iter())
    {
        let Ok((mut scene, mut cache)) = scenes.get_mut(container.root) else {
            commands
                .entity(ent)
                .remove::<(PendingMaterial, MaterialPrepaid)>();
            continue;
        };

        // only an entity's first material waits for the slice; a changed one (a texture tween
        // rewrites it every frame) is created at once, uncharged. A prepaid one came with its
        // primitive.
        let first = mat.is_added() || pending || prepaid;
        let gated = first && !prepaid;
        // a new one whose primitive waits is admitted with it, which pays for both; once the
        // slice is spent, a new one joins the waiting
        if gated && (primitive_pending || gate.is_spent()) {
            mark_waiting(&mut commands, ent, PendingMaterial, pending);
            continue;
        }

        let hasher = &mut std::hash::DefaultHasher::new();
        mat.0.hash(hasher);
        // an avatar texture is the face its profile holds now: with the url in the key, a new
        // face is one new material for every entity that shows it, and the one made for the
        // previous face leaves the cache when its last entity lets go of it
        let mut faces = Vec::new();
        let mut faces_held = true;
        for address in avatar_addresses(&mat.0) {
            let face = resolver.profiles.face_url(address);
            face.hash(hasher);
            faces_held &= face.is_some();
            faces.push((address, face.unwrap_or_default().to_owned()));
        }
        let hash = hasher.finish();
        // made again for another face of the same avatars, and not for another `PbMaterial`
        let keeps = !mat.is_changed() && avatars.is_some_and(|made| made.replaced_by(&faces));

        let cached_data = cache
            .0
            .get(&hash)
            .and_then(|(cached_handle, shadow_caster)| {
                materials
                    .get_strong_handle(*cached_handle)
                    .map(|h| (h, *shadow_caster))
            });

        let (material, shadow_caster) = match cached_data {
            Some(data) => {
                if gated && !gate.admit(MATERIAL_COST) {
                    mark_waiting(&mut commands, ent, PendingMaterial, pending);
                    continue;
                }
                data
            }
            None => {
                let new_base;
                let base = if let Some(gltf_def) = mat.0.gltf.as_ref() {
                    if base.is_some_and(|b| b.gltf == gltf_def.gltf_src && b.name == gltf_def.name)
                    {
                        base
                    } else {
                        match gltf_resolver.resolve_material(
                            &gltf_def.gltf_src,
                            &scene.hash,
                            &gltf_def.name,
                        ) {
                            Err(e) => {
                                warn!("base not found: {e:?}");
                                None
                            }
                            Ok(None) => {
                                // retry
                                commands
                                    .entity(ent)
                                    .try_insert(RetryMaterial(Vec::default()));
                                if first {
                                    mark_waiting(&mut commands, ent, PendingMaterial, pending);
                                }
                                // waiting for its source, it no longer comes with its primitive
                                if prepaid {
                                    commands.entity(ent).remove::<MaterialPrepaid>();
                                }
                                continue;
                            }
                            Ok(Some(mat)) => {
                                new_base = BaseMaterial {
                                    material: mat.clone(),
                                    gltf: gltf_def.gltf_src.clone(),
                                    name: gltf_def.name.clone(),
                                };
                                // kept even if the material then waits (a texture's source, the
                                // slice), so a retry finds its base without resolving it again
                                commands.entity(ent).try_insert(new_base.clone());
                                Some(&new_base)
                            }
                        }
                    }
                } else {
                    None
                };

                let defn = MaterialDefinition::from_base_and_material(base, &mat.0);
                let textures: Result<Vec<_>, _> = [
                    (&defn.base_color_texture, true),
                    (&defn.emmissive_texture, true),
                    (&defn.normal_map, false),
                    (&defn.alpha_texture, true),
                ]
                .into_iter()
                .map(
                    |(texture, is_srgb)| match texture.as_ref().and_then(|t| t.tex.as_ref()) {
                        // No face, or one whose image waits to be asked for again: the
                        // material is keyed as one without it, and is made so. Only this
                        // caller follows the wait; the resolver's other callers ask as before.
                        Some(Tex::AvatarTexture(avatar))
                            if avatar.user_id.as_h160().is_some_and(|address| {
                                resolver.profiles.face_url(address) == Some("")
                            }) =>
                        {
                            Ok(None)
                        }
                        Some(texture) => {
                            match resolver.resolve_texture_as(&scene, texture, is_srgb) {
                                Ok(resolved) => Ok(Some(resolved)),
                                Err(TextureResolveError::SourceNotReady) => Err(()),
                                Err(_) => Ok(None),
                            }
                        }
                        None => Ok(None),
                    },
                )
                .collect();

                let textures = match textures {
                    Ok(textures) => textures,
                    _ => {
                        commands
                            .entity(ent)
                            .try_insert(RetryMaterial(Vec::default()));
                        if first {
                            mark_waiting(&mut commands, ent, PendingMaterial, pending);
                        }
                        if prepaid {
                            commands.entity(ent).remove::<MaterialPrepaid>();
                        }
                        continue;
                    }
                };

                let source = textures
                    .iter()
                    .flatten()
                    .filter_map(|t| t.source_entity)
                    .next();

                let [mut base_color_texture, emissive_texture, normal_map_texture, alpha_texture]: [Option<ResolvedTexture>; 4] =
                    textures.try_into().unwrap();

                let cursor = base_color_texture
                    .as_mut()
                    .and_then(|bct| bct.camera_target.take());
                // a profile that is not held has no url to key on
                let can_cache = source.is_none() && cursor.is_none() && faces_held;

                if gated && !gate.admit(NEW_MATERIAL_COST) {
                    mark_waiting(&mut commands, ent, PendingMaterial, pending);
                    continue;
                }
                if let Some(source) = source {
                    commands.entity(ent).try_insert(MaterialSource(source));
                }
                if let Some(cursor) = cursor {
                    commands.entity(ent).try_insert(cursor);
                }

                // ui-canvas atlas sub-rect transform (from the base-colour texture);
                // applies to the whole material's uv, fine since nametags sample the same
                // canvas for base + emissive
                let ui_uv_transform = base_color_texture.as_ref().and_then(|t| t.uv_transform);

                let bounds = scene.scene_bounds.clone();

                let material = materials.add(SceneMaterial {
                    base: StandardMaterial {
                        base_color_texture: base_color_texture
                            .map(|t| t.image)
                            .or(base.and_then(|b| b.material.base_color_texture.clone())),
                        emissive_texture: emissive_texture
                            .map(|t| t.image)
                            .or(base.and_then(|b| b.material.emissive_texture.clone())),
                        normal_map_texture: normal_map_texture
                            .map(|t| t.image)
                            .or(base.and_then(|b| b.material.normal_map_texture.clone())),
                        uv_transform: ui_uv_transform.unwrap_or(defn.material.uv_transform),
                        ..defn.material.clone()
                    },
                    extension: {
                        let mut extension = SceneBound::new(&bounds, config.graphics.oob);
                        if defn.plain_emissive {
                            extension = extension.with_plain_emissive();
                        }
                        if let Some(alpha_texture) = alpha_texture {
                            extension = extension.with_alpha_texture(alpha_texture.image);
                        }
                        extension
                    },
                });

                if can_cache {
                    cache.0.insert(hash, (material.id(), defn.shadow_caster));
                    owners.0.insert(material.id(), (container.root, hash));
                }
                (material, defn.shadow_caster)
            }
        };

        let mut commands = commands.entity(ent);
        commands
            .remove::<(RetryMaterial, PendingMaterial, MaterialPrepaid)>()
            .try_insert(MeshMaterial3dLoading(material));
        if !faces.is_empty() {
            commands.try_insert(AvatarMaterialSource { faces, keeps });
        } else if avatars.is_some() {
            commands.remove::<AvatarMaterialSource>();
        }
        if shadow_override.map_or(shadow_caster, |shadows| shadows.0) {
            commands.remove::<NotShadowCaster>();
        } else {
            commands.try_insert(NotShadowCaster);
        }

        // write material back if required
        if mat.0.material.is_none() {
            if let Some(scene_ent) = maybe_scene_ent {
                if let Some(base) = base.as_ref() {
                    scene.update_crdt(
                        SceneComponentId::MATERIAL,
                        CrdtType::LWW_ANY,
                        scene_ent.id,
                        &PbMaterial {
                            material: Some(dcl_material_from_standard_material(
                                &base.material,
                                &images,
                            )),
                            gltf: mat.0.gltf.clone(),
                        },
                    );
                }
            }
        }
    }

    for (ent, _touch, source) in sourced.iter() {
        let changed = sources
            .get(source.0)
            .map(|maybe_video| maybe_video.is_some_and(|v| v.is_changed()))
            .unwrap_or(true);

        if changed {
            commands
                .entity(ent)
                .try_insert(RetryMaterial(Vec::default()))
                .remove::<MaterialSource>();
        }
    }
    gate.report("materials");
}

/// A face's image that is not there yet is asked for again: tells the profiles of `avatars`
/// that the image at `path` failed to load. The material is made again when a profile reads
/// as having its face.
fn report_failed_face(
    profiles: &mut ProfileManager,
    avatars: Option<&AvatarMaterialSource>,
    path: Option<&AssetPath>,
) {
    let (Some(avatars), Some(path)) = (avatars, path) else {
        return;
    };
    for (address, _) in &avatars.faces {
        profiles.face_failed(*address, path.path());
    }
}

fn update_loading_materials(
    mut commands: Commands,
    mut mats: ResMut<Assets<SceneMaterial>>,
    asset_server: Res<AssetServer>,
    mut q: Query<(
        Entity,
        &MeshMaterial3dLoading,
        Option<&mut AvatarMaterialSource>,
    )>,
    mut profiles: ProfileManager,
) {
    for (entity, loading, mut avatars) in q.iter_mut() {
        let h_mat = loading.0.id();
        let Some(mat) = mats.get(h_mat) else {
            continue;
        };

        #[derive(PartialEq, Eq, PartialOrd, Ord, Debug)]
        pub enum State {
            Ok,
            Failed,
            Pending,
        }

        // An unlit material's alpha texture is in the extension. An avatar material's is
        // waited for as the others are, so that a face's image that fails there is reported.
        let face_alpha = avatars.as_ref().and(mat.extension.alpha_texture.as_ref());
        let state = [
            &mat.base.base_color_texture,
            &mat.base.normal_map_texture,
            &mat.base.metallic_roughness_texture,
            &mat.base.emissive_texture,
        ]
        .into_iter()
        .map(Option::as_ref)
        .chain([face_alpha])
        .map(|maybe_texture| {
            let Some(h_texture) = maybe_texture else {
                return State::Ok;
            };
            match asset_server.load_state(h_texture.id()) {
                bevy::asset::LoadState::NotLoaded => State::Ok, // video or avatar texture
                bevy::asset::LoadState::Loading => State::Pending,
                bevy::asset::LoadState::Loaded => State::Ok,
                bevy::asset::LoadState::Failed(_) => State::Failed,
            }
        })
        .reduce(State::max)
        .unwrap();

        let ready = match state {
            State::Ok => true,
            State::Pending => false,
            State::Failed => {
                let mat = mats.get_mut(h_mat).unwrap();

                for item in [
                    &mut mat.base.base_color_texture,
                    &mut mat.base.normal_map_texture,
                    &mut mat.base.metallic_roughness_texture,
                    &mut mat.base.emissive_texture,
                ]
                .into_iter()
                {
                    let Some(h_texture) = item.as_ref() else {
                        continue;
                    };
                    if asset_server.load_state(h_texture.id()).is_failed() {
                        let path = asset_server.get_path(h_texture);
                        warn!("{:?} removing missing texture {:?}", h_mat, path);
                        report_failed_face(&mut profiles, avatars.as_deref(), path.as_ref());
                        *item = None;
                    }
                }
                // the alpha texture stays on the material, as it does on one with no avatar
                if let Some(h_texture) = mat.extension.alpha_texture.as_ref().filter(|alpha| {
                    avatars.is_some() && asset_server.load_state(alpha.id()).is_failed()
                }) {
                    let path = asset_server.get_path(h_texture);
                    report_failed_face(&mut profiles, avatars.as_deref(), path.as_ref());
                }
                true
            }
        };
        if !ready {
            continue;
        }
        let Ok(mut commands) = commands.get_entity(entity) else {
            continue;
        };

        // A material made for another face, whose image then failed and waits to be asked for
        // again, is not put on the entity: it keeps the one it shows, with the face before.
        // It is recorded as made with no face, which the end of the wait makes stale.
        let waits =
            |(address, face): &(Address, String)| !face.is_empty() && profiles.face_waits(*address);
        if avatars
            .as_deref()
            .is_some_and(|avatars| avatars.keeps && avatars.faces.iter().any(waits))
        {
            if let Some(avatars) = avatars.as_deref_mut() {
                for entry in &mut avatars.faces {
                    if waits(entry) {
                        entry.1.clear();
                    }
                }
            }
            commands.remove::<MeshMaterial3dLoading>();
            continue;
        }

        commands
            .remove::<MeshMaterial3dLoading>()
            .try_insert(MeshMaterial3d(loading.0.clone()));
    }
}

/// A normal map is drawn only on a mesh with tangents. A glTF mesh has none unless its own
/// material has a normal map, so one given a bump texture by a scene gets them here. A mesh
/// whose uvs span no area has none to give, and stays as it is.
fn add_missing_tangents(
    drawn: Query<
        (&Mesh3d, &MeshMaterial3d<SceneMaterial>),
        Or<(Changed<Mesh3d>, Changed<MeshMaterial3d<SceneMaterial>>)>,
    >,
    materials: Res<Assets<SceneMaterial>>,
    mut meshes: ResMut<Assets<Mesh>>,
) {
    for (mesh, material) in &drawn {
        let mapped = materials
            .get(material)
            .is_some_and(|material| material.base.normal_map_texture.is_some());
        // read first: `get_mut` marks the mesh changed, which uploads it again
        let bare = meshes
            .get(mesh)
            .is_some_and(|mesh| !mesh.contains_attribute(Mesh::ATTRIBUTE_TANGENT));
        if mapped && bare {
            if let Some(mesh) = meshes.get_mut(mesh) {
                let _ = mesh.generate_tangents();
            }
        }
    }
}

fn update_bias(
    mut materials: ResMut<Assets<SceneMaterial>>,
    query: Query<
        (&Aabb, &MeshMaterial3d<SceneMaterial>),
        Or<(
            Changed<MeshMaterial3d<SceneMaterial>>,
            // a box rebuilt from the mesh's joints changes every frame: its bias stays as it was
            // first set
            (Changed<Aabb>, Without<DynamicSkinnedMeshBounds>),
        )>,
    >,
) {
    for (aabb, h_material) in query.iter() {
        // add a bias based on the aabb size, to force an explicit transparent order which is
        // hopefully correct, but should be better than nothing even if not always perfect
        let bias = aabb.half_extents.length() * 1e-5;
        // read first: `get_mut` marks the material changed, which prepares it again
        let stale = materials.get(h_material).is_some_and(|material| {
            material.base.alpha_mode == AlphaMode::Blend && material.base.depth_bias != bias
        });
        if stale {
            if let Some(material) = materials.get_mut(h_material) {
                material.base.depth_bias = bias;
            }
        }
    }
}

pub fn dcl_material_from_standard_material(
    base: &StandardMaterial,
    images: &Assets<Image>,
) -> pb_material::Material {
    let dcl_texture = |h: &Handle<Image>| -> TextureUnion {
        let src = content_src(h).unwrap();
        let sampler = if let Some(Image {
            sampler: ImageSampler::Descriptor(d),
            ..
        }) = images.get(h)
        {
            d
        } else {
            &ImageSamplerDescriptor::default()
        };

        // the inverse of `texture_uv_transform`
        let (scale, _, translation) = base.uv_transform.to_scale_angle_translation();
        let tiling = (scale != Vec2::ONE).then_some(Vector2::from(scale));
        let offset = Vec2::new(translation.x, 1.0 - scale.y - translation.y);
        let offset = (offset != Vec2::ZERO).then_some(Vector2::from(offset));

        TextureUnion {
            tex: Some(dcl_component::proto_components::common::texture_union::Tex::Texture(dcl_component::proto_components::common::Texture {
                src,
                wrap_mode: Some(match sampler.address_mode_u {
                    ImageAddressMode::ClampToEdge => dcl_component::proto_components::common::TextureWrapMode::TwmClamp,
                    ImageAddressMode::Repeat => dcl_component::proto_components::common::TextureWrapMode::TwmRepeat,
                    ImageAddressMode::MirrorRepeat => dcl_component::proto_components::common::TextureWrapMode::TwmMirror,
                    ImageAddressMode::ClampToBorder => dcl_component::proto_components::common::TextureWrapMode::TwmClamp,
                } as i32),
                filter_mode: Some(match sampler.mag_filter {
                    ImageFilterMode::Nearest => dcl_component::proto_components::common::TextureFilterMode::TfmPoint,
                    ImageFilterMode::Linear => dcl_component::proto_components::common::TextureFilterMode::TfmBilinear,
                } as i32),
                offset,
                tiling,
            })),
        }
    };

    let alpha_test = if let AlphaMode::Mask(m) = base.alpha_mode {
        Some(m)
    } else {
        None
    };

    let alpha_texture = if AlphaMode::Blend == base.alpha_mode {
        base.base_color_texture.as_ref().map(dcl_texture)
    } else {
        None
    };

    // a colour holds 0 to 1, so the intensity carries what an emissive has above it
    let emissive_peak = base
        .emissive
        .red
        .max(base.emissive.green)
        .max(base.emissive.blue)
        .max(1.0);

    if base.unlit {
        pb_material::Material::Unlit(pb_material::UnlitMaterial {
            texture: base.base_color_texture.as_ref().map(dcl_texture),
            alpha_test,
            cast_shadows: Some(false),
            diffuse_color: Some(base.base_color.convert_srgba()),
            alpha_texture,
        })
    } else {
        pb_material::Material::Pbr(pb_material::PbrMaterial {
            texture: base.base_color_texture.as_ref().map(dcl_texture),
            alpha_test,
            cast_shadows: Some(true),
            alpha_texture,
            emissive_texture: base.emissive_texture.as_ref().map(dcl_texture),
            bump_texture: base.normal_map_texture.as_ref().map(dcl_texture),
            // in the form an SDK material is read: sRGB albedo, linear emissive
            albedo_color: Some(base.base_color.convert_srgba()),
            emissive_color: Some(
                Color::LinearRgba(base.emissive / emissive_peak).convert_linear_rgb(),
            ),
            reflectivity_color: None,
            transparency_mode: Some(match base.alpha_mode() {
                AlphaMode::Opaque => MaterialTransparencyMode::MtmOpaque,
                AlphaMode::Mask(_) => MaterialTransparencyMode::MtmAlphaTest,
                _ => MaterialTransparencyMode::MtmAlphaBlend,
            } as i32),
            metallic: Some(base.metallic),
            roughness: Some(base.perceptual_roughness),
            specular_intensity: None,
            emissive_intensity: Some(emissive_peak / SDK_EMISSIVE_SCALE),
            direct_intensity: None,
        })
    }
}

#[cfg(test)]
mod tests;
