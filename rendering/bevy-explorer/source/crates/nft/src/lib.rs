#![forbid(unsafe_code)]

pub mod asset_source;
mod diagnostics;
mod extended_image_loader;
mod media;

use std::{
    f32::consts::{FRAC_PI_2, PI},
    path::PathBuf,
    time::Duration,
};

use asset_source::{Nft, NftLoader};
use av::{EngineVideo, VideoPlayer};
use bevy::{
    asset::{LoadState, RenderAssetTransferPriority},
    gltf::{Gltf, GltfMaterialName},
    math::FloatOrd,
    platform::collections::{hash_map::Entry, HashMap, HashSet},
    prelude::*,
    scene::InstanceId,
};
use common::{
    sets::SceneSets,
    structs::{AppConfig, PrimaryUser},
    util::TryPushChildrenEx,
};
use dcl_component::{
    proto_components::{
        sdk::components::{NftFrameType, PbNftShape, PbVideoPlayer},
        Color3DclToBevy,
    },
    SceneComponentId,
};
use dcl_types::interface::ComponentPosition;
use extended_image_loader::ExtendedImageLoader;
use ipfs::ipfs_path::{IpfsKey, IpfsPath};
use media::{AnimatedFrames, AnimationBudget, NftAnimation, NftMediaKind};
use once_cell::sync::Lazy;
use scene_material::{SceneBound, SceneMaterial};
use scene_runner::{
    renderer_context::RendererSceneContext,
    update_world::{material::VideoTextureOutput, AddCrdtInterfaceExt},
    ContainerEntity, SceneEntity,
};

const NFT_SHAPE_DEFAULT_COLOR: Color = Color::srgb(0.6404918, 0.611472, 0.8584906);

pub struct NftShapePlugin;

impl Plugin for NftShapePlugin {
    fn build(&self, app: &mut App) {
        app.register_asset_loader(NftLoader);
        app.preregister_asset_loader::<ExtendedImageLoader>(extended_image_loader::EXTENSIONS);
        app.init_asset::<Nft>();
        app.init_resource::<AnimationBudget>();
        app.init_resource::<AnimationPlayback>();
        app.init_asset::<NftMediaKind>();
        app.init_asset::<NftAnimation>();
        app.register_asset_loader(media::NftMediaKindLoader);
        app.init_asset_loader::<media::NftAnimationLoader>();
        app.add_plugins(diagnostics::NftDiagnosticsPlugin);
        app.add_crdt_lww_component::<PbNftShape, NftShape>(
            SceneComponentId::NFT_SHAPE,
            ComponentPosition::EntityOnly,
        );
        app.add_systems(
            Update,
            (
                update_nft_shapes,
                load_frame,
                process_frame,
                load_nft,
                apply_nft_media,
                show_animations,
                bind_nft_video,
                animate_nft_images,
                resize_nft,
            )
                .in_set(SceneSets::PostLoop),
        );
    }

    fn finish(&self, app: &mut App) {
        app.init_asset_loader::<ExtendedImageLoader>();
    }
}

#[derive(Component)]
pub struct NftShape(pub PbNftShape);

impl From<PbNftShape> for NftShape {
    fn from(value: PbNftShape) -> Self {
        Self(value)
    }
}

#[derive(Component)]
pub struct NftShapeMarker;

#[derive(Component)]
pub struct RetryNftShape;

fn update_nft_shapes(
    mut commands: Commands,
    query: Query<(Entity, &NftShape, &SceneEntity), Changed<NftShape>>,
    existing: Query<(Entity, &ChildOf), With<NftShapeMarker>>,
    mut removed: RemovedComponents<NftShape>,
    asset_server: Res<AssetServer>,
) {
    // remove changed and deleted nodes
    let old_parents = query
        .iter()
        .map(|(e, ..)| e)
        .chain(removed.read())
        .collect::<HashSet<_>>();
    for (ent, par) in existing.iter() {
        if old_parents.contains(&par.parent()) {
            commands.entity(ent).despawn();
        }
    }

    // add new nodes
    for (ent, nft_shape, scene_ent) in query.iter() {
        // spawn parent
        let nft_ent = commands
            .spawn((
                Transform::from_scale(Vec3::new(0.5, 0.5, 1.0)),
                Visibility::default(),
                NftShapeMarker,
            ))
            .try_with_children(|c| {
                // spawn frame
                c.spawn((
                    Transform::default(),
                    Visibility::default(),
                    FrameLoading {
                        frame_type: nft_shape.0.style(),
                        color: nft_shape
                            .0
                            .color
                            .map(|color| color.convert_srgb())
                            .unwrap_or(NFT_SHAPE_DEFAULT_COLOR),
                    },
                    scene_ent.clone(),
                ));

                // spawn content
                c.spawn((
                    Transform::default(),
                    Visibility::default(),
                    NftLoading(asset_server.load(format!(
                        "nft://{}.nft",
                        urlencoding::encode(&nft_shape.0.urn)
                    ))),
                    scene_ent.clone(),
                ));
            })
            .id();

        commands.entity(ent).try_push_children(&[nft_ent]);
    }
}

#[derive(Component)]
pub struct FrameLoading {
    frame_type: NftFrameType,
    color: Color,
}

#[derive(Component)]
pub struct FrameProcess {
    instance: InstanceId,
    color: Color,
}

fn load_frame(
    mut commands: Commands,
    q: Query<(Entity, &FrameLoading)>,
    asset_server: Res<AssetServer>,
    mut gltf_handles: Local<HashMap<NftFrameType, Handle<Gltf>>>,
    gltfs: Res<Assets<Gltf>>,
    mut scene_spawner: ResMut<SceneSpawner>,
) {
    for (ent, frame) in q.iter() {
        // get frame
        let h_gltf = match gltf_handles.entry(frame.frame_type) {
            Entry::Vacant(vacancy) => {
                if let Some(path) = NFTSHAPE_LOOKUP.get(&frame.frame_type).unwrap() {
                    vacancy.insert(asset_server.load(*path)).clone()
                } else {
                    commands.entity(ent).remove::<FrameLoading>();
                    continue;
                }
            }
            Entry::Occupied(occupancy) => occupancy.get().clone(),
        };
        let Some(gltf) = gltfs.get(h_gltf.id()) else {
            debug!("waiting for frame");
            continue;
        };

        // \o/
        let transform = if frame.frame_type == NftFrameType::NftClassic {
            Transform::from_rotation(Quat::from_rotation_x(PI))
        } else {
            Transform::from_rotation(Quat::from_rotation_x(-FRAC_PI_2))
        };

        let child = commands.spawn((transform, Visibility::default())).id();

        let instance = scene_spawner.spawn_as_child(gltf.default_scene.clone().unwrap(), child);
        commands
            .entity(ent)
            .remove::<FrameLoading>()
            .try_insert(FrameProcess {
                instance,
                color: frame.color,
            })
            .try_push_children(&[child]);
    }
}

fn process_frame(
    mut commands: Commands,
    q: Query<(Entity, &FrameProcess, &SceneEntity)>,
    scene_spawner: Res<SceneSpawner>,
    mat_nodes: Query<(&MeshMaterial3d<StandardMaterial>, Option<&GltfMaterialName>)>,
    mats: ResMut<Assets<StandardMaterial>>,
    mut new_mats: ResMut<Assets<SceneMaterial>>,
    scenes: Query<&RendererSceneContext>,
    config: Res<AppConfig>,
) {
    for (ent, frame, scene_ent) in q.iter() {
        if scene_spawner.instance_is_ready(frame.instance) {
            commands.entity(ent).remove::<FrameProcess>();
            let Ok(bounds) = scenes
                .get(scene_ent.root)
                .map(|ctx| ctx.scene_bounds.clone())
            else {
                continue;
            };
            for spawned_ent in scene_spawner.iter_instance_entities(frame.instance) {
                if let Some((mat, maybe_name)) = mat_nodes
                    .get(spawned_ent)
                    .ok()
                    .and_then(|(h_mat, name)| mats.get(h_mat).map(|mat| (mat, name)))
                {
                    let maybe_name = maybe_name.map(|name| name.0.to_lowercase());
                    let mut mat_clone = mat.clone();
                    if maybe_name
                        .iter()
                        .any(|name| name.contains("pictureframe") || name.contains("mat_ck"))
                    {
                        mat_clone.base_color = frame.color;
                    }
                    if maybe_name.iter().any(|name| {
                        name.contains("pictureframe")
                            || name.contains("mat_ck")
                            || name.contains("ground")
                    }) {
                        mat_clone.double_sided = true;
                        mat_clone.cull_mode = None;
                    }
                    commands
                        .entity(spawned_ent)
                        .remove::<MeshMaterial3d<StandardMaterial>>()
                        .try_insert(MeshMaterial3d(new_mats.add(SceneMaterial {
                            base: mat_clone,
                            extension: SceneBound::new(&bounds, config.graphics.oob),
                        })));
                }
            }
        }
    }
}

#[derive(Component)]
pub struct NftLoading(Handle<Nft>);

/// An NFT's media kind, read from the first bytes of its `image_url`, and that URL.
#[derive(Component)]
pub(crate) struct NftMediaLoading {
    kind: Handle<NftMediaKind>,
    image_url: String,
}

/// An NFT not drawing an animation: its `image_url` drawn as a still image, or nothing while a
/// GIF's frames decode.
#[derive(Component)]
pub(crate) struct NftStill;

/// An NFT whose `image_url` is a video, played by an engine video player on this entity.
#[derive(Component)]
pub(crate) struct NftVideo;

/// An NFT showing the animation of its `image_url`: one asset for every NFT with that URL.
#[derive(Component)]
pub(crate) struct ShowsAnimation(Handle<NftAnimation>);

/// Where each animation is in its loop, shared by every NFT showing it.
#[derive(Resource, Default)]
pub(crate) struct AnimationPlayback(HashMap<AssetId<NftAnimation>, (usize, Duration)>);

/// Asks for the first bytes of the NFT's `image_url`, which tell what it holds, before anything
/// else is loaded: a video is never downloaded whole to draw it.
fn load_nft(
    mut commands: Commands,
    q: Query<(Entity, &NftLoading)>,
    asset_server: Res<AssetServer>,
    nfts: Res<Assets<Nft>>,
) {
    for (ent, nft) in q.iter() {
        let Some(nft) = nfts.get(nft.0.id()) else {
            if let LoadState::Failed(_) = asset_server.load_state(nft.0.id()) {
                debug!("nft failed");
                commands.entity(ent).remove::<NftLoading>();
            } else {
                debug!("waiting for nft");
            }
            continue;
        };
        let kind_path = IpfsPath::new_from_url(&nft.image_url, media::MEDIA_KIND_EXTENSION)
            .with_keyvalue(IpfsKey::Prefix, media::MEDIA_PREFIX_BYTES.to_string());
        commands
            .entity(ent)
            .remove::<NftLoading>()
            .try_insert(NftMediaLoading {
                kind: asset_server.load(PathBuf::from(&kind_path)),
                image_url: nft.image_url.clone(),
            });
    }
}

/// Draws the NFT once its media kind is known: a still image through the image loader, which an
/// animation also shows until its frames are decoded, or a black frame for a video until it plays.
/// A kind that can't be read is drawn as a still.
#[allow(clippy::too_many_arguments)]
fn apply_nft_media(
    mut commands: Commands,
    q: Query<(Entity, &SceneEntity, &NftMediaLoading)>,
    asset_server: Res<AssetServer>,
    kinds: Res<Assets<NftMediaKind>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<SceneMaterial>>,
    mut mesh: Local<Option<Handle<Mesh>>>,
    scenes: Query<&RendererSceneContext>,
    config: Res<AppConfig>,
) {
    for (ent, scene_ent, loading) in q.iter() {
        let kind = match kinds.get(loading.kind.id()) {
            Some(kind) => *kind,
            None => match asset_server.load_state(loading.kind.id()) {
                LoadState::Failed(e) => {
                    debug!(
                        "nft media {}: {e}; drawn as a still image",
                        loading.image_url
                    );
                    NftMediaKind::Still
                }
                _ => continue,
            },
        };
        let Ok(bounds) = scenes
            .get(scene_ent.root)
            .map(|ctx| ctx.scene_bounds.clone())
        else {
            continue;
        };
        let mut entity = commands.entity(ent);
        entity.remove::<NftMediaLoading>();

        let (texture, base_color) = match kind {
            NftMediaKind::Still | NftMediaKind::Animated | NftMediaKind::Gif => {
                entity.try_insert(NftStill);
                if kind != NftMediaKind::Still {
                    let path =
                        IpfsPath::new_from_url(&loading.image_url, media::ANIMATION_EXTENSION);
                    entity.try_insert(ShowsAnimation(asset_server.load(PathBuf::from(&path))));
                }
                // the image loader reads no GIF: its animation's first frame is its still
                if kind == NftMediaKind::Gif {
                    (None, Color::BLACK)
                } else {
                    let still_path = IpfsPath::new_from_url(&loading.image_url, "image");
                    let h_image: Handle<Image> = asset_server.load(PathBuf::from(&still_path));
                    entity.try_insert(NftResize(h_image.clone()));
                    (Some(h_image), Color::WHITE)
                }
            }
            NftMediaKind::Video => {
                // an NFT plays looped at full volume; the player keeps it silent outside its scene
                entity.try_insert((
                    VideoPlayer::from(PbVideoPlayer {
                        src: loading.image_url.clone(),
                        playing: Some(true),
                        r#loop: Some(true),
                        volume: Some(1.0),
                        ..Default::default()
                    }),
                    ContainerEntity {
                        container: ent,
                        root: scene_ent.root,
                        container_id: scene_ent.id,
                    },
                    EngineVideo,
                    NftVideo,
                ));
                (None, Color::BLACK)
            }
        };

        entity.try_insert((
            Transform::from_translation(Vec3::Z * 0.03),
            Mesh3d(
                mesh.get_or_insert_with(|| meshes.add(Rectangle::default()))
                    .clone(),
            ),
            MeshMaterial3d(materials.add(SceneMaterial {
                base: StandardMaterial {
                    base_color,
                    base_color_texture: texture,
                    alpha_mode: AlphaMode::Blend,
                    ..Default::default()
                },
                extension: SceneBound::new(&bounds, config.graphics.oob),
            })),
        ));
    }
}

/// Draws each NFT showing an animation from the animation's image once it is decoded, and keeps
/// the still image of one whose animation can't be decoded.
fn show_animations(
    mut commands: Commands,
    viewers: Query<(Entity, &ShowsAnimation, &MeshMaterial3d<SceneMaterial>), With<NftStill>>,
    animations: Res<Assets<NftAnimation>>,
    asset_server: Res<AssetServer>,
    mut materials: ResMut<Assets<SceneMaterial>>,
) {
    for (ent, shows, material) in viewers.iter() {
        let Some(animation) = animations.get(shows.0.id()) else {
            if let LoadState::Failed(e) = asset_server.load_state(shows.0.id()) {
                debug!("nft animation: {e}; kept as a still image");
                commands.entity(ent).remove::<ShowsAnimation>();
            }
            continue;
        };
        if let Some(material) = materials.get_mut(material.id()) {
            // a GIF waits drawn black
            material.base.base_color = Color::WHITE;
            material.base.base_color_texture = Some(animation.image.clone());
        }
        commands
            .entity(ent)
            .remove::<NftStill>()
            .try_insert(NftResize(animation.image.clone()));
    }
}

/// Draws a video NFT's player output once the video has told its size, and sizes the frame each
/// time that changes. Until then the frame stays black rather than showing the player's
/// placeholder.
fn bind_nft_video(
    mut commands: Commands,
    q: Query<
        (Entity, &VideoTextureOutput, &MeshMaterial3d<SceneMaterial>),
        (With<NftVideo>, Changed<VideoTextureOutput>),
    >,
    mut materials: ResMut<Assets<SceneMaterial>>,
    images: Res<Assets<Image>>,
) {
    for (ent, output, material) in q.iter() {
        // the player's placeholder is 8x8; a video is never drawn smaller than 16x16
        if images
            .get(output.0.id())
            .is_none_or(|image| image.width() < 16 || image.height() < 16)
        {
            continue;
        }
        if let Some(material) = materials.get_mut(material.id()) {
            material.base.base_color = Color::WHITE;
            material.base.base_color_texture = Some(output.0.clone());
        }
        commands.entity(ent).try_insert(NftResize(output.0.clone()));
    }
}

/// How many animations advance at once: those seen nearest the player. Each frame change
/// uploads its texture, so this bounds the uploads the way the video cap bounds decoders.
pub(crate) const MAX_ADVANCING_ANIMATIONS: usize = 4;

/// Shows each frame of an animation for its delay, looping, while the camera sees one of the
/// NFTs showing it and it is among the [`MAX_ADVANCING_ANIMATIONS`] nearest the player. Any other
/// animation holds its frame. A frame change uploads at a low priority, as video frames do.
fn animate_nft_images(
    viewers: Query<(&ShowsAnimation, &ViewVisibility, &GlobalTransform), Without<NftStill>>,
    player: Query<&GlobalTransform, With<PrimaryUser>>,
    animations: Res<Assets<NftAnimation>>,
    mut playback: ResMut<AnimationPlayback>,
    mut images: ResMut<Assets<Image>>,
    time: Res<Time>,
    mut nearest: Local<HashMap<AssetId<NftAnimation>, FloatOrd>>,
    mut order: Local<Vec<(FloatOrd, AssetId<NftAnimation>)>>,
) {
    playback.0.retain(|id, _| animations.contains(*id));
    let player = player
        .single()
        .map(GlobalTransform::translation)
        .unwrap_or_default();
    nearest.clear();
    for (shows, visible, transform) in viewers.iter() {
        if !visible.get() {
            continue;
        }
        let distance = FloatOrd(transform.translation().distance(player));
        nearest
            .entry(shows.0.id())
            .and_modify(|nearest| *nearest = (*nearest).min(distance))
            .or_insert(distance);
    }
    order.clear();
    order.extend(nearest.iter().map(|(id, distance)| (*distance, *id)));
    order.sort_unstable();
    order.truncate(MAX_ADVANCING_ANIMATIONS);

    for (_, id) in order.iter() {
        let Some(animation) = animations.get(*id) else {
            continue;
        };
        if !animation.animates() {
            continue;
        }
        let (index, shown_for) = playback.0.entry(*id).or_default();
        let start = *index;
        *index = advance(&animation.frames, *index, shown_for, time.delta());
        if *index == start {
            continue;
        }
        let Some(image) = images.get_mut(animation.image.id()) else {
            continue;
        };
        let frame = animation.frames.frame(*index);
        match image.data.as_mut() {
            Some(data) if data.len() == frame.len() => data.copy_from_slice(frame),
            _ => image.data = Some(frame.to_vec()),
        }
        image.transfer_priority = RenderAssetTransferPriority::Priority(-2);
    }
}

/// The frame shown after `delta` more time, from `index` shown for `shown_for`. A hitch longer
/// than the whole loop restarts the current frame rather than replaying every frame it missed.
fn advance(
    frames: &AnimatedFrames,
    mut index: usize,
    shown_for: &mut Duration,
    delta: Duration,
) -> usize {
    *shown_for += delta;
    for _ in 0..frames.len() {
        if *shown_for < frames.delay(index) {
            return index;
        }
        *shown_for -= frames.delay(index);
        index = (index + 1) % frames.len();
    }
    *shown_for = Duration::ZERO;
    index
}

#[derive(Component)]
pub struct NftResize(Handle<Image>);

fn resize_nft(
    mut commands: Commands,
    q: Query<(Entity, &ChildOf, &NftResize)>,
    images: Res<Assets<Image>>,
    mut transforms: Query<&mut Transform, With<NftShapeMarker>>,
) {
    for (ent, parent, resize) in q.iter() {
        if let Some(image) = images.get(resize.0.id()) {
            let max_dim = image.width().max(image.height()) as f32 * 2.0;
            let w = image.width() as f32 / max_dim;
            let h = image.height() as f32 / max_dim;

            if let Ok(mut transform) = transforms.get_mut(parent.parent()) {
                transform.scale = Vec3::new(w, h, 1.0);
            }

            commands.entity(ent).remove::<NftResize>();
        }
    }
}

static NFTSHAPE_LOOKUP: Lazy<HashMap<NftFrameType, Option<&'static str>>> = Lazy::new(|| {
    use NftFrameType::*;
    HashMap::from_iter([
        (NftClassic, Some("embedded://nft_shapes/Classic.glb")),
        (
            NftBaroqueOrnament,
            Some("embedded://nft_shapes/Baroque_Ornament.glb"),
        ),
        (
            NftDiamondOrnament,
            Some("embedded://nft_shapes/Diamond_Ornament.glb"),
        ),
        (
            NftMinimalWide,
            Some("embedded://nft_shapes/Minimal_Wide.glb"),
        ),
        (
            NftMinimalGrey,
            Some("embedded://nft_shapes/Minimal_Grey.glb"),
        ),
        (NftBlocky, Some("embedded://nft_shapes/Blocky.glb")),
        (NftGoldEdges, Some("embedded://nft_shapes/Gold_Edges.glb")),
        (NftGoldCarved, Some("embedded://nft_shapes/Gold_Carved.glb")),
        (NftGoldWide, Some("embedded://nft_shapes/Gold_Wide.glb")),
        (
            NftGoldRounded,
            Some("embedded://nft_shapes/Gold_Rounded.glb"),
        ),
        (
            NftMetalMedium,
            Some("embedded://nft_shapes/Metal_Medium.glb"),
        ),
        (NftMetalWide, Some("embedded://nft_shapes/Metal_Wide.glb")),
        (NftMetalSlim, Some("embedded://nft_shapes/Metal_Slim.glb")),
        (
            NftMetalRounded,
            Some("embedded://nft_shapes/Metal_Rounded.glb"),
        ),
        (NftPins, Some("embedded://nft_shapes/Pins.glb")),
        (
            NftMinimalBlack,
            Some("embedded://nft_shapes/Minimal_Black.glb"),
        ),
        (
            NftMinimalWhite,
            Some("embedded://nft_shapes/Minimal_White.glb"),
        ),
        (NftTape, Some("embedded://nft_shapes/Tape.glb")),
        (NftWoodSlim, Some("embedded://nft_shapes/Wood_Slim.glb")),
        (NftWoodWide, Some("embedded://nft_shapes/Wood_Wide.glb")),
        (NftWoodTwigs, Some("embedded://nft_shapes/Wood_Twigs.glb")),
        (NftCanvas, Some("embedded://nft_shapes/Canvas.glb")),
        (NftNone, None),
    ])
});

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::platform::collections::HashSet;
    use dcl_types::SceneId;
    use image::{codecs::gif::GifEncoder, Delay, Frame, Rgba, RgbaImage};

    /// Three 4x4 frames showing 100, 200 and 300 ms.
    fn frames() -> AnimatedFrames {
        let mut gif = Vec::new();
        GifEncoder::new(&mut gif)
            .encode_frames([100, 200, 300].into_iter().enumerate().map(|(i, ms)| {
                Frame::from_parts(
                    RgbaImage::from_pixel(4, 4, Rgba([i as u8 * 80, 0, 0, 255])),
                    0,
                    0,
                    Delay::from_numer_denom_ms(ms, 1),
                )
            }))
            .unwrap();
        media::decode_or_first_frame(&gif, media::ANIMATION_FRAME_BUDGET)
            .unwrap()
            .0
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        app.init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_asset::<SceneMaterial>()
            .init_asset::<NftMediaKind>()
            .init_asset::<NftAnimation>()
            .init_resource::<AnimationBudget>()
            .init_resource::<AnimationPlayback>()
            .insert_resource(AppConfig::default());
        app
    }

    fn scene_root(app: &mut App) -> Entity {
        app.world_mut()
            .spawn(RendererSceneContext::new(
                SceneId::DUMMY,
                "hash".to_owned(),
                "storage_root".to_owned(),
                false,
                0,
                "title".to_owned(),
                IVec2::ZERO,
                HashSet::from_iter([IVec2::ZERO]),
                vec![],
                Default::default(),
                vec![],
                Entity::PLACEHOLDER,
                0.,
                false,
                "sdk_version",
                false,
                false,
            ))
            .id()
    }

    /// An NFT whose media kind is `kind`, or still being read with `None`.
    fn nft_of_kind(app: &mut App, kind: Option<NftMediaKind>) -> Entity {
        let root = scene_root(app);
        let kind = match kind {
            Some(kind) => app
                .world_mut()
                .resource_mut::<Assets<NftMediaKind>>()
                .add(kind),
            None => Handle::default(),
        };
        app.world_mut()
            .spawn((
                SceneEntity {
                    root,
                    scene_id: SceneId::DUMMY,
                    id: dcl_component::SceneEntityId::ROOT,
                },
                NftMediaLoading {
                    kind,
                    image_url: "https://example.org/a.gif".to_owned(),
                },
            ))
            .id()
    }

    fn material(app: &App, nft: Entity) -> &SceneMaterial {
        let id = app
            .world()
            .get::<MeshMaterial3d<SceneMaterial>>(nft)
            .unwrap()
            .id();
        app.world()
            .resource::<Assets<SceneMaterial>>()
            .get(id)
            .unwrap()
    }

    #[test]
    fn a_still_or_an_animation_draws_the_still_and_an_animation_also_loads_its_frames() {
        let mut app = app();
        let still = nft_of_kind(&mut app, Some(NftMediaKind::Still));
        let animated = nft_of_kind(&mut app, Some(NftMediaKind::Animated));
        app.world_mut().run_system_cached(apply_nft_media).unwrap();

        for nft in [still, animated] {
            let entity = app.world().entity(nft);
            assert!(entity.contains::<NftStill>() && !entity.contains::<NftMediaLoading>());
            assert!(material(&app, nft).base.base_color_texture.is_some());
        }
        assert!(!app.world().entity(still).contains::<ShowsAnimation>());
        assert!(app.world().entity(animated).contains::<ShowsAnimation>());
    }

    #[test]
    fn a_gif_loads_only_its_frames_and_draws_black_until_they_decode() {
        let mut app = app();
        let nft = nft_of_kind(&mut app, Some(NftMediaKind::Gif));
        app.world_mut().run_system_cached(apply_nft_media).unwrap();

        let entity = app.world().entity(nft);
        assert!(entity.contains::<NftStill>() && entity.contains::<ShowsAnimation>());
        assert!(!entity.contains::<NftResize>());
        let material = material(&app, nft);
        assert_eq!(material.base.base_color, Color::BLACK);
        assert!(material.base.base_color_texture.is_none());
    }

    #[test]
    fn a_video_draws_black_and_plays_on_an_engine_player() {
        let mut app = app();
        let nft = nft_of_kind(&mut app, Some(NftMediaKind::Video));
        app.world_mut().run_system_cached(apply_nft_media).unwrap();

        let entity = app.world().entity(nft);
        assert!(entity.contains::<NftVideo>() && entity.contains::<EngineVideo>());
        assert!(!entity.contains::<NftStill>());
        let material = material(&app, nft);
        assert_eq!(material.base.base_color, Color::BLACK);
        assert!(material.base.base_color_texture.is_none());
    }

    #[test]
    fn nothing_is_drawn_while_the_kind_is_read() {
        let mut app = app();
        let nft = nft_of_kind(&mut app, None);
        app.world_mut().run_system_cached(apply_nft_media).unwrap();
        let entity = app.world().entity(nft);
        assert!(entity.contains::<NftMediaLoading>());
        assert!(!entity.contains::<MeshMaterial3d<SceneMaterial>>());
    }

    fn add_animation(app: &mut App) -> Handle<NftAnimation> {
        let frames = frames();
        let image = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(media::frame_image(&frames, 0));
        app.world_mut()
            .resource_mut::<Assets<NftAnimation>>()
            .add(NftAnimation::for_test(frames, image))
    }

    #[test]
    fn a_decoded_animation_replaces_the_still_or_the_gifs_black() {
        for kind in [NftMediaKind::Animated, NftMediaKind::Gif] {
            let mut app = app();
            let nft = nft_of_kind(&mut app, Some(kind));
            app.world_mut().run_system_cached(apply_nft_media).unwrap();
            let animation = add_animation(&mut app);
            app.world_mut()
                .entity_mut(nft)
                .insert(ShowsAnimation(animation.clone()));
            app.world_mut().run_system_cached(show_animations).unwrap();

            let image = app
                .world()
                .resource::<Assets<NftAnimation>>()
                .get(animation.id())
                .unwrap()
                .image
                .id();
            let material = material(&app, nft);
            assert_eq!(
                material.base.base_color_texture.as_ref().map(Handle::id),
                Some(image)
            );
            assert_eq!(material.base.base_color, Color::WHITE);
            let entity = app.world().entity(nft);
            assert!(!entity.contains::<NftStill>() && entity.contains::<NftResize>());
        }
    }

    #[test]
    fn an_animation_that_fails_to_load_keeps_the_still() {
        let mut app = app();
        let nft = nft_of_kind(&mut app, Some(NftMediaKind::Animated));
        app.world_mut().run_system_cached(apply_nft_media).unwrap();
        // a path no loader reads fails to load
        let missing: Handle<NftAnimation> = app
            .world()
            .resource::<AssetServer>()
            .load("missing.nftanim");
        app.world_mut()
            .entity_mut(nft)
            .insert(ShowsAnimation(missing.clone()));
        for _ in 0..100 {
            app.update();
            if matches!(
                app.world()
                    .resource::<AssetServer>()
                    .load_state(missing.id()),
                LoadState::Failed(_)
            ) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        app.world_mut().run_system_cached(show_animations).unwrap();
        let entity = app.world().entity(nft);
        assert!(entity.contains::<NftStill>());
        assert!(!entity.contains::<ShowsAnimation>());
    }

    #[test]
    fn only_the_nearest_seen_animations_advance_once_each() {
        let mut app = app();
        app.world_mut()
            .spawn((PrimaryUser::default(), GlobalTransform::default()));
        let mut time = Time::<()>::default();
        time.advance_by(Duration::from_millis(150));
        app.insert_resource(time);

        let viewer = |app: &mut App, animation: &Handle<NftAnimation>, distance: f32, seen| {
            let mut visibility = ViewVisibility::default();
            if seen {
                visibility.set();
            }
            app.world_mut().spawn((
                ShowsAnimation(animation.clone()),
                visibility,
                GlobalTransform::from_translation(Vec3::X * distance),
            ));
        };
        // one more seen animation than advance at once, nearest first; the nearest is shown by
        // two frames and still advances once; one more is shown only by an unseen frame
        let seen: Vec<Handle<NftAnimation>> = (0..=MAX_ADVANCING_ANIMATIONS)
            .map(|i| {
                let animation = add_animation(&mut app);
                viewer(&mut app, &animation, 1.0 + i as f32, true);
                animation
            })
            .collect();
        viewer(&mut app, &seen[0], 2.5, true);
        let unseen = add_animation(&mut app);
        viewer(&mut app, &unseen, 0.5, false);

        app.world_mut()
            .run_system_cached(animate_nft_images)
            .unwrap();
        let index = |app: &App, animation: &Handle<NftAnimation>| {
            app.world()
                .resource::<AnimationPlayback>()
                .0
                .get(&animation.id())
                .map(|(index, _)| *index)
                .unwrap_or(0)
        };
        assert!(seen[..MAX_ADVANCING_ANIMATIONS]
            .iter()
            .all(|animation| index(&app, animation) == 1));
        assert_eq!(index(&app, &seen[MAX_ADVANCING_ANIMATIONS]), 0);
        assert_eq!(index(&app, &unseen), 0);
    }

    #[test]
    fn each_frame_shows_for_its_delay_and_the_animation_loops() {
        let frames = frames();
        let mut shown_for = Duration::ZERO;
        let ms = Duration::from_millis;
        assert_eq!(advance(&frames, 0, &mut shown_for, ms(99)), 0);
        assert_eq!(advance(&frames, 0, &mut shown_for, ms(1)), 1);
        assert_eq!(advance(&frames, 1, &mut shown_for, ms(450)), 2);
        assert_eq!(shown_for, ms(250));
        assert_eq!(advance(&frames, 2, &mut shown_for, ms(50)), 0);
    }

    #[test]
    fn a_hitch_longer_than_the_loop_restarts_the_frame_it_reached() {
        let frames = frames();
        let mut shown_for = Duration::ZERO;
        let index = advance(&frames, 1, &mut shown_for, Duration::from_secs(5));
        assert_eq!(index, 1);
        assert_eq!(shown_for, Duration::ZERO);
    }
}
