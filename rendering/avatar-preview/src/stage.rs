//! The stage the avatar stands on: the light rig, matched to the Explorer's lobby preview (its
//! noon sun and the ambient its camera layer overrides to), and a shadow catcher floor that
//! shows only the avatar's shadow, so a transparent canvas still grounds it on the host page.

use bevy::{
    pbr::{CascadeShadowConfigBuilder, NotShadowCaster},
    prelude::*,
    render::{
        render_resource::{AsBindGroup, ShaderRef},
        view::RenderLayers,
    },
};

use crate::host::OrbitCamera;

/// The light rig and the floor shadow; the page tunes it with the `light` command.
#[derive(Resource, Debug, Clone)]
pub struct StageLight {
    /// the key light, lux (the Explorer's noon sun is about 7000)
    pub illuminance: f32,
    /// ambient brightness (the lobby preview's layer override comes to 2000)
    pub ambient: f32,
    /// the key light's direction relative to the camera: yaw to the side, pitch down, radians
    pub yaw: f32,
    pub pitch: f32,
    /// how dark the floor shadow gets, 0 for none
    pub shadow: f32,
    /// metres from the feet where the floor shadow has faded out
    pub shadow_reach: f32,
    /// exposure in stops above bevy's default (EV100 9.7): the toon shading ignores ambient
    /// light and scales with exposure, so this is what brightens or darkens the avatar
    pub exposure: f32,
    /// the floor glow around the feet, as a factor of the Unity renderer's (0 for none)
    pub glow: f32,
    /// the authentication platform's base colour and emission, as factors of its Unity material's:
    /// this camera's light rig and ACES tonemapping are calibrated for the toon avatar, so the
    /// platform's lit material is matched to the Unity renderer's captures with these
    pub platform_base: f32,
    pub platform_emission: f32,
}

impl Default for StageLight {
    fn default() -> Self {
        Self {
            illuminance: 8000.0,
            ambient: 2000.0,
            // from the camera's right, fairly high: the shadow falls behind to the left, as in
            // wearable-preview's Unity renderer (compared with web/compare.html)
            yaw: 0.46,
            pitch: 0.6,
            shadow: 0.35,
            shadow_reach: 6.0,
            // where the toon avatar and wearables come out as bright as in the Unity renderer
            exposure: 0.1,
            glow: 1.0,
            platform_base: 0.36,
            platform_emission: 1.18,
        }
    }
}

#[derive(Component)]
pub struct KeyLight;

/// The render layer of the floors (the shadow catchers) and the scene boundaries. The live camera
/// draws it as well as the default layer; a sized screenshot's camera draws the default layer
/// alone, so the capture holds the subject (and the authentication platform under an avatar)
/// with nothing under it, transparent around it. Other Explorer crates' layers: `common` 1, 3
/// and 4, `visuals` 2 and 7, `imposters` 5; the last two are not linked into the preview.
pub const STAGE_LAYER: usize = 5;

/// The layers the live camera draws: the subject's and the stage's.
pub fn live_layers() -> RenderLayers {
    RenderLayers::from_layers(&[0, STAGE_LAYER])
}

#[derive(Asset, TypePath, AsBindGroup, Clone)]
pub struct ShadowCatcherMaterial {
    /// x: the darkest the shadow gets (0..1), y: metres from the centre where the floor fades out
    #[uniform(0)]
    pub params: Vec4,
    /// xy: the world xz the shadow and glow centre on
    #[uniform(1)]
    pub centre: Vec4,
}

impl Material for ShadowCatcherMaterial {
    fn fragment_shader() -> ShaderRef {
        "embedded://dcl_avatar_preview/shadow_catcher.wgsl".into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Blend
    }
}

pub struct StagePlugin;

impl Plugin for StagePlugin {
    fn build(&self, app: &mut App) {
        bevy::asset::embedded_asset!(app, "shadow_catcher.wgsl");
        bevy::asset::embedded_asset!(app, "grid_01.png");
        bevy::asset::embedded_asset!(app, "platform/platform.glb");
        bevy::asset::embedded_asset!(app, "platform/base_color.png");
        bevy::asset::embedded_asset!(app, "platform/emission.png");
        bevy::asset::embedded_asset!(app, "platform/normal.png");
        app.add_plugins(MaterialPlugin::<ShadowCatcherMaterial>::default())
            .init_resource::<StageLight>()
            .insert_resource(bevy::pbr::DirectionalLightShadowMap { size: 2048 })
            .add_systems(Startup, spawn_stage)
            .add_systems(Update, (apply_light, place_floors, turn_platform));
    }
}

fn spawn_stage(
    mut commands: Commands,
    light: Res<StageLight>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut catchers: ResMut<Assets<ShadowCatcherMaterial>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    assets: Res<AssetServer>,
) {
    commands.spawn((
        DirectionalLight {
            illuminance: light.illuminance,
            shadows_enabled: true,
            ..default()
        },
        // one tight cascade around the avatar: its shadow at full map resolution
        CascadeShadowConfigBuilder {
            num_cascades: 1,
            minimum_distance: 0.1,
            maximum_distance: 14.0,
            first_cascade_far_bound: 14.0,
            overlap_proportion: 0.0,
        }
        .build(),
        Transform::default(),
        KeyLight,
    ));
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(12.0, 12.0))),
        MeshMaterial3d(catchers.add(ShadowCatcherMaterial {
            params: Vec4::new(light.shadow, light.shadow_reach, light.glow, 2.5),
            centre: Vec4::ZERO,
        })),
        Transform::from_xyz(0.0, 0.002, 0.0),
        NotShadowCaster,
        RenderLayers::layer(STAGE_LAYER),
        ShadowCatcher { item: false },
    ));
    // the item view's floor: its glow alone (nothing casts onto it), under the item
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(6.0, 6.0))),
        MeshMaterial3d(catchers.add(ShadowCatcherMaterial {
            params: Vec4::new(0.0, light.shadow_reach, light.glow, 2.5),
            centre: Vec4::ZERO,
        })),
        Transform::from_xyz(0.0, 0.002, 0.0),
        Visibility::Hidden,
        NotShadowCaster,
        RenderLayers::layer(STAGE_LAYER),
        ShadowCatcher { item: true },
    ));
    // the scene boundaries (the builder's animation reference, as the Unity renderer draws it): a
    // translucent cylinder, 1 m round and 3 m tall, the space an emote has to stay in, on a 4 m
    // grid floor whose inner ring is the cylinder's
    commands.spawn((
        Mesh3d(meshes.add(Cylinder::new(1.0, 3.0))),
        MeshMaterial3d(materials.add(StandardMaterial {
            // the renderer's (1, 0.18, 0.33) at 30%, raised so it reads the same through this
            // camera's tonemapping: measured over a dark background against the renderer's
            base_color: Color::srgba(1.0, 0.32, 0.45, 0.4),
            alpha_mode: AlphaMode::Blend,
            unlit: true,
            ..default()
        })),
        Transform::from_xyz(0.0, 1.5, 0.0),
        Visibility::Hidden,
        NotShadowCaster,
        RenderLayers::layer(STAGE_LAYER),
        Boundaries,
    ));
    // the authentication platform, as the Unity renderer places it under the avatar: 0.7 of the
    // model's size, 0.0813 m down, its material `Platform_MAT` (no metal, smoothness 0, the
    // emission map times an HDR orange)
    commands.spawn((
        Mesh3d(assets.load("embedded://dcl_avatar_preview/platform/platform.glb#Mesh0/Primitive0")),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color_texture: Some(
                assets.load("embedded://dcl_avatar_preview/platform/base_color.png"),
            ),
            normal_map_texture: Some(assets.load_with_settings(
                "embedded://dcl_avatar_preview/platform/normal.png",
                |s: &mut bevy::image::ImageLoaderSettings| s.is_srgb = false,
            )),
            emissive_texture: Some(
                assets.load("embedded://dcl_avatar_preview/platform/emission.png"),
            ),
            emissive: platform_emissive(light.platform_emission),
            metallic: 0.0,
            perceptual_roughness: 1.0,
            ..default()
        })),
        Transform::from_xyz(0.0, -0.0813, 0.0).with_scale(Vec3::splat(0.7)),
        Visibility::Hidden,
        NotShadowCaster,
        Platform,
    ));
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(4.0, 4.0))),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color_texture: Some(assets.load("embedded://dcl_avatar_preview/grid_01.png")),
            unlit: true,
            cull_mode: None,
            ..default()
        })),
        Transform::default(),
        Visibility::Hidden,
        NotShadowCaster,
        RenderLayers::layer(STAGE_LAYER),
        Boundaries,
    ));
}

/// The platform material's HDR emission colour (`Platform_MAT`), times `factor`.
fn platform_emissive(factor: f32) -> LinearRgba {
    LinearRgba::rgb(32.0, 7.525_279, 0.0) * factor
}

/// The authentication platform, shown with `platform`.
#[derive(Component)]
pub struct Platform;

/// The platform turns with the avatar, as the Unity renderer's is a child of its avatar root.
fn turn_platform(
    avatars: Query<&Transform, (With<crate::PreviewAvatar>, Without<Platform>)>,
    mut platforms: Query<&mut Transform, With<Platform>>,
) {
    let Ok(avatar) = avatars.single() else {
        return;
    };
    for mut transform in platforms.iter_mut() {
        transform.rotation = avatar.rotation;
    }
}

/// The scene boundaries' cylinder and grid floor, shown with `boundaries`.
#[derive(Component)]
pub struct Boundaries;

/// A floor: the avatar's (its shadow and the glow around its feet), or the item view's (a glow
/// under the item). Each shows in its own view, as the Unity renderer swaps them.
#[derive(Component)]
pub struct ShadowCatcher {
    item: bool,
}

/// The key light stands fixed in the world, in front of the subject as the camera is; the
/// subject turns under it.
#[allow(clippy::type_complexity)]
fn apply_light(
    light: Res<StageLight>,
    mut keys: Query<(&mut DirectionalLight, &mut Transform), With<KeyLight>>,
    mut cameras: Query<&mut bevy::render::camera::Exposure, With<crate::host::PreviewCamera>>,
    mut ambient: ResMut<AmbientLight>,
    catchers: Query<(&MeshMaterial3d<ShadowCatcherMaterial>, &ShadowCatcher)>,
    mut materials: ResMut<Assets<ShadowCatcherMaterial>>,
    (platforms, mut standard): (
        Query<&MeshMaterial3d<StandardMaterial>, With<Platform>>,
        ResMut<Assets<StandardMaterial>>,
    ),
) {
    for (mut directional, mut transform) in keys.iter_mut() {
        directional.illuminance = light.illuminance;
        // the light shines along -Z and stays put, as the camera does: the subject turns under it,
        // as in the Unity renderer
        transform.rotation = Quat::from_rotation_y(light.yaw) * Quat::from_rotation_x(-light.pitch);
    }
    if light.is_changed() {
        ambient.brightness = light.ambient;
        for mut exposure in cameras.iter_mut() {
            exposure.ev100 = bevy::render::camera::Exposure::EV100_BLENDER - light.exposure;
        }
        for handle in platforms.iter() {
            if let Some(material) = standard.get_mut(&handle.0) {
                material.base_color = Color::linear_rgb(
                    light.platform_base,
                    light.platform_base,
                    light.platform_base,
                );
                material.emissive = platform_emissive(light.platform_emission);
            }
        }
        for (handle, catcher) in catchers.iter() {
            if let Some(material) = materials.get_mut(&handle.0) {
                material.params.x = if catcher.item { 0.0 } else { light.shadow };
                material.params.y = light.shadow_reach.max(0.1);
                material.params.z = light.glow.max(0.0);
            }
        }
    }
}

/// Shows the floor of the view on screen, the item's under the item, as the Unity renderer swaps
/// its avatar and item floors with the view.
#[allow(clippy::type_complexity)]
fn place_floors(
    orbit: Res<OrbitCamera>,
    mut catchers: Query<
        (
            &ShadowCatcher,
            &MeshMaterial3d<ShadowCatcherMaterial>,
            &mut Transform,
            &mut Visibility,
        ),
        Without<Boundaries>,
    >,
    mut boundaries: Query<&mut Visibility, (With<Boundaries>, Without<ShadowCatcher>)>,
    mut platforms: Query<
        &mut Visibility,
        (With<Platform>, Without<Boundaries>, Without<ShadowCatcher>),
    >,
    mut materials: ResMut<Assets<ShadowCatcherMaterial>>,
) {
    if !orbit.is_changed() {
        return;
    }
    let shown = |yes: bool| {
        if yes {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        }
    };
    for mut visibility in boundaries.iter_mut() {
        visibility.set_if_neq(shown(orbit.boundaries));
    }
    for mut visibility in platforms.iter_mut() {
        visibility.set_if_neq(shown(orbit.platform && !orbit.item_view));
    }
    for (catcher, handle, mut transform, mut visibility) in catchers.iter_mut() {
        // the grid floor stands in for the avatar's shadow and glow, as in the renderer
        visibility.set_if_neq(shown(if catcher.item {
            orbit.item_view
        } else {
            !orbit.item_view && !orbit.boundaries
        }));
        if catcher.item {
            let at = Vec3::new(
                orbit.item_target.x,
                orbit.item_floor + 0.002,
                orbit.item_target.z,
            );
            if transform.translation != at {
                transform.translation = at;
                if let Some(material) = materials.get_mut(&handle.0) {
                    material.centre = Vec4::new(at.x, at.z, 0.0, 0.0);
                }
            }
        }
    }
}
