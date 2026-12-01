use std::sync::Arc;

use anyhow::anyhow;
use bevy::{
    app::Propagate,
    diagnostic::FrameCount,
    ecs::system::SystemParam,
    prelude::*,
    render::{
        camera::RenderTarget,
        render_resource::{
            Extent3d, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages,
        },
        view::RenderLayers,
    },
};
use bevy_dui::{DuiRegistry, DuiTemplate};
use collectibles::{urn::CollectibleUrn, Emote};
use common::{
    sets::SetupSets,
    sky_preset::LIGHT_UNIT_LUX,
    structs::{
        AppConfig, AvatarDynamicState, EmoteCommand, EmoteMask, GraphicsSettings, ShadowlessLight,
        StageLight,
    },
    util::TryPushChildrenEx,
};
use platform::default_camera_components;
use system_bridge::settings::sync_prepasses;
use ui_core::ui_actions::{DragData, Dragged, On};

use crate::{animate::FrozenPose, mask_material::MaskMaterial, AvatarSelection, AvatarShape};
use scene_material::SceneMaterial;

pub struct AvatarTexturePlugin;

impl Plugin for AvatarTexturePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<LiveBooths>();
        app.add_systems(Startup, setup.in_set(SetupSets::Main));
        app.add_systems(Update, (update_booth_image, clean_booths));
    }
}

#[derive(Component)]
pub struct BoothAvatar;

/// What the load states of an avatar's material textures say.
#[derive(Default, Debug, PartialEq)]
pub struct TextureLoads {
    /// how many are still loading: the picture waits for them
    pub loading: usize,
    /// the paths of those that failed. The engine draws such a material without the texture, so
    /// the avatar is not the one that was asked for
    pub failed: Vec<String>,
}

/// The textures in `handles`, each counted once, by their load state. A handle the asset server
/// does not know (a texture made in memory) is not loading and has not failed.
fn texture_loads<'a>(
    handles: impl IntoIterator<Item = &'a Handle<Image>>,
    load_state: impl Fn(&Handle<Image>) -> Option<bevy::asset::LoadState>,
) -> TextureLoads {
    let mut seen = bevy::platform::collections::HashSet::new();
    let mut loads = TextureLoads::default();
    for handle in handles {
        if !seen.insert(handle.id()) {
            continue;
        }
        match load_state(handle) {
            Some(bevy::asset::LoadState::Loading) => loads.loading += 1,
            Some(bevy::asset::LoadState::Failed(_)) => loads.failed.push(match handle.path() {
                Some(path) => path.to_string(),
                None => format!("{:?}", handle.id()),
            }),
            _ => (),
        }
    }
    loads
}

fn standard_textures(material: &StandardMaterial) -> impl Iterator<Item = &Handle<Image>> {
    [
        &material.base_color_texture,
        &material.emissive_texture,
        &material.metallic_roughness_texture,
        &material.normal_map_texture,
        &material.occlusion_texture,
        &material.depth_map,
    ]
    .into_iter()
    .flatten()
}

/// The load state of every texture that the materials on an avatar's meshes use: the body's and
/// the wearables' (`SceneMaterial`), the face's (`MaskMaterial`) and any a mesh still has from its
/// glTF (`StandardMaterial`). An avatar counts as built (`AvatarProcessed`) when its models are in
/// and its face images have loaded; the textures its glTF materials name load apart from the
/// model and can still be on their way, or have failed, then.
#[derive(SystemParam)]
pub struct AvatarTextures<'w, 's> {
    children: Query<'w, 's, &'static Children>,
    scene_materials: Query<'w, 's, &'static MeshMaterial3d<SceneMaterial>>,
    mask_materials: Query<'w, 's, &'static MeshMaterial3d<MaskMaterial>>,
    standard_materials: Query<'w, 's, &'static MeshMaterial3d<StandardMaterial>>,
    scene_assets: Res<'w, Assets<SceneMaterial>>,
    mask_assets: Res<'w, Assets<MaskMaterial>>,
    standard_assets: Res<'w, Assets<StandardMaterial>>,
    asset_server: Res<'w, AssetServer>,
}

impl AvatarTextures<'_, '_> {
    /// The textures under `avatar` (its entity and everything below it).
    pub fn loads(&self, avatar: Entity) -> TextureLoads {
        let mut handles: Vec<&Handle<Image>> = Vec::new();
        for entity in std::iter::once(avatar).chain(self.children.iter_descendants(avatar)) {
            if let Some(material) = self
                .scene_materials
                .get(entity)
                .ok()
                .and_then(|handle| self.scene_assets.get(&handle.0))
            {
                handles.extend(standard_textures(&material.base));
            }
            if let Some(material) = self
                .mask_materials
                .get(entity)
                .ok()
                .and_then(|handle| self.mask_assets.get(&handle.0))
            {
                handles.push(&material.base_texture);
                handles.push(&material.mask_texture);
            }
            if let Some(material) = self
                .standard_materials
                .get(entity)
                .ok()
                .and_then(|handle| self.standard_assets.get(&handle.0))
            {
                handles.extend(standard_textures(material));
            }
        }
        texture_loads(handles, |handle| self.asset_server.get_load_state(handle))
    }
}

#[derive(SystemParam)]
pub struct PhotoBooth<'w, 's> {
    pub images: ResMut<'w, Assets<Image>>,
    commands: Commands<'w, 's>,
    selections: Query<'w, 's, &'static mut AvatarSelection, With<BoothAvatar>>,
    frame: Res<'w, FrameCount>,
    live_booths: ResMut<'w, LiveBooths>,
    config: Res<'w, AppConfig>,
}

#[derive(Component, Clone)]
pub struct BoothInstance {
    pub avatar: Arc<Entity>,
    pub avatar_texture: Handle<Image>,
    pub camera: Entity,
}

#[derive(Resource, Default)]
pub struct LiveBooths(Vec<Arc<Entity>>);

impl PhotoBooth<'_, '_> {
    pub fn spawn_booth(
        &mut self,
        render_layers: RenderLayers,
        shape: AvatarShape,
        size: Extent3d,
    ) -> BoothInstance {
        self.spawn_booth_lit(render_layers, shape, size, true)
    }

    /// A booth without its key light and spot light, for a caller that lights the avatar by
    /// its own cameras (flat ambient light on them, as the Backpack preview does).
    pub fn spawn_unlit_booth(
        &mut self,
        render_layers: RenderLayers,
        shape: AvatarShape,
        size: Extent3d,
    ) -> BoothInstance {
        self.spawn_booth_lit(render_layers, shape, size, false)
    }

    fn spawn_booth_lit(
        &mut self,
        render_layers: RenderLayers,
        shape: AvatarShape,
        size: Extent3d,
        lit: bool,
    ) -> BoothInstance {
        let avatar = self
            .commands
            .spawn((
                Transform::default(),
                Visibility::default(),
                AvatarSelection {
                    scene: None,
                    shape,
                    automatic_delete: false,
                    disable_dither: true,
                },
                Propagate(render_layers.clone()),
                AvatarDynamicState::default(),
                BoothAvatar,
            ))
            .id();

        let (avatar_texture, camera) = add_booth_camera(
            &mut self.commands,
            &mut self.images,
            avatar,
            size,
            render_layers.clone(),
            &self.config.graphics,
            lit,
        );

        let avatar = Arc::new(avatar);
        self.live_booths.0.push(avatar.clone());

        BoothInstance {
            avatar,
            avatar_texture,
            camera,
        }
    }

    pub fn update_shape(&mut self, instance: &BoothInstance, new_shape: AvatarShape) {
        if let Ok(mut selection) = self.selections.get_mut(*instance.avatar) {
            selection.shape = new_shape;
        } else {
            error!("no booth avatar to update?");
        }
    }

    pub fn play_emote(&mut self, instance: &BoothInstance, emote: CollectibleUrn<Emote>) {
        self.commands
            .entity(*instance.avatar)
            .try_insert(EmoteCommand {
                urn: emote.to_string(),
                r#loop: false,
                timestamp: self.frame.0 as i64,
                mask: EmoteMask::FullBody,
            });
    }
}

impl BoothInstance {
    /// Hold this booth's avatar in its idle clip at time 0, as production's pictures show it
    /// (`FrozenPose`). Off unless asked for.
    pub fn frozen(self, commands: &mut Commands) -> Self {
        commands.entity(*self.avatar).try_insert(FrozenPose);
        self
    }

    pub fn image_bundle(&self) -> impl Bundle {
        (
            Node {
                width: Val::Percent(30.0),
                height: Val::Percent(100.0),
                ..Default::default()
            },
            ImageNode::new(self.avatar_texture.clone()),
            Interaction::default(),
            BoothImage,
            self.clone(),
            On::<Dragged>::new(Self::drag_system),
        )
    }

    pub fn set_transform_for_distance(transform: &mut Transform, distance: f32) {
        let height = 1.8 - 0.9 * (distance - 0.75) / 3.25;
        transform.translation = (transform.translation * Vec3::new(1.0, 0.0, 1.0)).normalize()
            * distance
            + Vec3::Y * height;
        transform.look_at(Vec3::Y * height, Vec3::Y);
    }

    fn drag_system(
        mut transform: Query<&mut Transform>,
        q: Query<(&BoothInstance, &DragData), With<BoothImage>>,
    ) {
        let Ok((instance, drag)) = q.single() else {
            return;
        };
        let drag = drag.delta_pixels;
        let Ok(mut transform) = transform.get_mut(instance.camera) else {
            return;
        };

        let offset = transform.translation * Vec3::new(1.0, 0.0, 1.0);
        let new_offset = Quat::from_rotation_y(-drag.x / 50.0) * offset;

        let initial_distance = offset.length();
        let distance = (initial_distance * 1.0 + 0.01 * drag.y).clamp(0.75, 4.0);

        let target_height = 1.8 - 0.9 * (distance - 0.75) / 3.25;

        let expected_start_height = 1.8 - 0.9 * (initial_distance - 0.75) / 3.25;
        let height_error = transform.translation.y - expected_start_height;
        let height = if height_error.abs() > 0.02 {
            if distance > 3.0 {
                target_height
                    + height_error * (1.0 - ((initial_distance - distance).abs() * 2.0).min(1.0))
            } else {
                transform.translation.y
            }
        } else {
            target_height
        };

        transform.translation = new_offset.normalize() * distance + Vec3::Y * height;
        transform.look_at(Vec3::Y * height, Vec3::Y);
    }
}

fn setup(mut dui: ResMut<DuiRegistry>) {
    dui.register_template("photobooth", DuiBooth);
}

fn add_booth_camera(
    commands: &mut Commands<'_, '_>,
    images: &mut Assets<Image>,
    entity: Entity,
    size: Extent3d,
    render_layers: RenderLayers,
    graphics: &GraphicsSettings,
    lit: bool,
) -> (Handle<Image>, Entity) {
    let mut avatar_texture = Image {
        texture_descriptor: TextureDescriptor {
            label: None,
            size: Extent3d {
                width: size.width.max(16),
                height: size.height.max(16),
                ..size
            },
            dimension: TextureDimension::D2,
            format: TextureFormat::Bgra8UnormSrgb,
            mip_level_count: 1,
            sample_count: 1,
            usage: TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_DST
                | TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        },
        ..default()
    };
    avatar_texture.resize(Extent3d {
        width: size.width.max(16),
        height: size.height.max(16),
        ..size
    });
    avatar_texture.data = None;
    let avatar_texture = images.add(avatar_texture);

    let mut camera = None;
    commands.entity(entity).try_with_children(|c| {
        let mut cmds = c.spawn((
            Camera3d::default(),
            Transform::from_translation(Vec3::Z * -1.0 + Vec3::Y * 1.8)
                .looking_at(Vec3::Y * 1.8, Vec3::Y),
            Camera {
                // render before the "main pass" camera
                order: -1,
                target: RenderTarget::Image(avatar_texture.clone().into()),
                is_active: true,
                clear_color: ClearColorConfig::Custom(Color::NONE),
                ..default()
            },
            render_layers.clone(),
            default_camera_components(),
        ));
        // the avatar outline reads the depth and normal prepasses, which the settings only add
        // to cameras they track; each booth open spawns its own camera, so it takes the setting
        // here
        sync_prepasses(&mut cmds, graphics);
        camera = Some(cmds.id());

        if !lit {
            return;
        }

        // the key light: avatars are lit by the brightest directional light and the ambient
        // alone, and a booth has neither the world's sun nor its sky. One light unit lights the
        // avatar in full, from the spot light's side. A stage light, so the sun's cascades and
        // the sun readouts leave it alone, and shadowless, so the shadow settings never turn its
        // shadows on
        c.spawn((
            Transform::from_xyz(1.0, 2.0, -1.0).looking_at(Vec3::new(0.0, 1.8, 0.0), Vec3::Y),
            DirectionalLight {
                illuminance: LIGHT_UNIT_LUX,
                color: Color::WHITE,
                shadows_enabled: false,
                ..default()
            },
            StageLight,
            ShadowlessLight,
            render_layers.clone(),
        ));

        c.spawn((
            Transform::from_xyz(1.0, 2.0, -1.0).looking_at(Vec3::new(0.0, 1.8, 0.0), Vec3::Z),
            SpotLight {
                intensity: 30000.0,
                color: Color::WHITE,
                shadows_enabled: false,
                inner_angle: 0.6,
                outer_angle: 0.8,
                ..default()
            },
            render_layers.clone(),
        ));
    });

    (avatar_texture, camera.unwrap())
}

fn update_booth_image(
    q: Query<(&ComputedNode, &ImageNode), With<BoothImage>>,
    mut images: ResMut<Assets<Image>>,
) {
    for (node, h_image) in q.iter() {
        let node_size = node.size();
        let Some(image) = images.get(h_image.image.id()) else {
            continue;
        };
        if image.size() != node_size.as_uvec2() {
            images
                .get_mut(h_image.image.id())
                .unwrap()
                .texture_descriptor
                .size = Extent3d {
                width: (node_size.x as u32).max(16),
                height: (node_size.y as u32).max(16),
                ..Default::default()
            };
        }
    }
}

#[derive(Component)]
pub struct BoothImage;

pub struct DuiBooth;
impl DuiTemplate for DuiBooth {
    fn render(
        &self,
        commands: &mut bevy::ecs::system::EntityCommands,
        mut props: bevy_dui::DuiProps,
        _: &mut bevy_dui::DuiContext,
    ) -> Result<bevy_dui::NodeMap, anyhow::Error> {
        let booth = props
            .take::<BoothInstance>("booth-instance")?
            .ok_or(anyhow!("no booth provided"))?;

        commands.try_insert((
            Node {
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                ..Default::default()
            },
            ImageNode::new(booth.avatar_texture.clone()),
            Interaction::default(),
            BoothImage,
            booth,
            On::<Dragged>::new(BoothInstance::drag_system),
        ));

        Ok(default())
    }
}

fn clean_booths(mut commands: Commands, mut live: ResMut<LiveBooths>) {
    let booths = std::mem::take(&mut live.0);
    for booth in booths {
        match Arc::try_unwrap(booth) {
            Ok(ent) => {
                commands.entity(ent).despawn();
                debug!("cleaning booth");
            }
            Err(arc) => live.0.push(arc),
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::asset::{AssetPlugin, LoadState};
    use scene_material::SceneBound;

    use super::*;

    fn image(id: u128) -> Handle<Image> {
        Handle::Weak(AssetId::Uuid {
            uuid: bevy::asset::uuid::Uuid::from_u128(id),
        })
    }

    /// The load state of an image by id: 1 is loading, 2 and 3 have failed, 4 is loaded, any
    /// other is unknown to the asset server.
    fn states(handle: &Handle<Image>) -> Option<LoadState> {
        let failed = || {
            LoadState::Failed(Arc::new(
                bevy::asset::AssetLoadError::RequestedHandleTypeMismatch {
                    path: "wearable.png".into(),
                    requested: std::any::TypeId::of::<Image>(),
                    actual_asset_name: "",
                    loader_name: "",
                },
            ))
        };
        (1..=4)
            .find(|id| handle.id() == image(*id).id())
            .map(|id| match id {
                1 => LoadState::Loading,
                2 | 3 => failed(),
                _ => LoadState::Loaded,
            })
    }

    #[test]
    fn a_texture_still_loading_is_counted_and_a_failed_one_is_named() {
        assert_eq!(texture_loads([], states), TextureLoads::default());
        // loaded ones, and ones the asset server does not know, hold nothing
        let loads = texture_loads(&[image(4), image(9)], states);
        assert_eq!(loads, TextureLoads::default());
        let loads = texture_loads(&[image(1), image(4)], states);
        assert_eq!((loads.loading, loads.failed.len()), (1, 0));
        let loads = texture_loads(&[image(2), image(3), image(4)], states);
        assert_eq!(loads.loading, 0);
        assert_eq!(
            loads.failed,
            [
                format!("{:?}", image(2).id()),
                format!("{:?}", image(3).id())
            ]
        );
    }

    #[test]
    fn a_texture_that_two_materials_share_counts_once() {
        let loads = texture_loads(&[image(1), image(1), image(2), image(2)], states);
        assert_eq!((loads.loading, loads.failed.len()), (1, 1));
    }

    /// A booth avatar whose body mesh holds a wearable material with one texture file.
    fn avatar_with_texture(app: &mut App, texture: &str) -> Entity {
        let server = app.world().resource::<AssetServer>().clone();
        let material = app
            .world_mut()
            .resource_mut::<Assets<SceneMaterial>>()
            .add(SceneMaterial {
                base: StandardMaterial {
                    base_color_texture: Some(server.load(texture.to_owned())),
                    ..default()
                },
                extension: SceneBound::new_unbounded(),
            });
        let mesh = app.world_mut().spawn(MeshMaterial3d(material)).id();
        let build = app.world_mut().spawn_empty().add_child(mesh).id();
        app.world_mut().spawn_empty().add_child(build).id()
    }

    fn textures_app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        app.init_asset::<Image>()
            .init_asset::<StandardMaterial>()
            .init_asset::<SceneMaterial>()
            .init_asset::<MaskMaterial>();
        app
    }

    fn loads(app: &mut App, avatar: Entity) -> TextureLoads {
        use bevy::ecs::system::RunSystemOnce;
        app.world_mut()
            .run_system_once(move |textures: AvatarTextures| textures.loads(avatar))
            .unwrap()
    }

    /// An avatar with a texture still loading is not ready, and one whose texture failed is
    /// named, both found below the booth entity through the build and the mesh.
    #[test]
    fn an_avatar_waits_for_the_textures_below_it_and_names_the_failed_one() {
        let mut app = textures_app();
        let avatar = avatar_with_texture(&mut app, "missing/wearable.png");
        let first = loads(&mut app, avatar);
        assert_eq!((first.loading, first.failed.len()), (1, 0), "{first:?}");

        // no such file exists: the load fails
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            app.update();
            let loads = loads(&mut app, avatar);
            if loads.loading == 0 {
                assert_eq!(loads.failed.len(), 1, "{loads:?}");
                assert!(
                    loads.failed[0].contains("missing/wearable.png"),
                    "{loads:?}"
                );
                break;
            }
            assert!(std::time::Instant::now() < deadline, "the load never ended");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    fn an_avatar_without_textures_is_ready() {
        let mut app = textures_app();
        let avatar = app.world_mut().spawn_empty().id();
        assert_eq!(loads(&mut app, avatar), TextureLoads::default());
    }
}
