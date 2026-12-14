use std::{f32::consts::FRAC_PI_2, time::Duration};

use bevy::{
    platform::collections::HashMap,
    prelude::*,
    render::mesh::{skinning::SkinnedMesh, VertexAttributeValues},
};

use common::{sets::SceneSets, structs::AppConfig};

use dcl_component::{
    proto_components::sdk::components::{pb_mesh_renderer, PbMeshRenderer},
    SceneComponentId,
};
use dcl_types::interface::ComponentPosition;
use scene_material::{SceneBound, SceneMaterial};

use crate::{
    gltf_resolver::GltfMeshResolver,
    renderer_context::RendererSceneContext,
    scene_spawn_slice::{mark_waiting, InstantiationBudget},
    update_world::{
        gltf_container::{SceneResourceLookup, SharedMeshes},
        material::{
            MaterialPrepaid, MeshMaterial3dLoading, PbMaterialComponent, NEW_MATERIAL_COST,
        },
    },
    SceneEntity,
};

use self::truncated_cone::TruncatedCone;

use super::AddCrdtInterfaceExt;

pub mod truncated_cone;
pub struct MeshDefinitionPlugin;

#[derive(Component, Debug)]
pub enum MeshDefinition {
    Box { uvs: Vec<[f32; 2]> },
    Cylinder { radius_top: f32, radius_bottom: f32 },
    Plane { uvs: Vec<[f32; 2]> },
    Sphere,
    Gltf { src: String, name: String },
}

/// What attaching an entity's first mesh (a shared default one) and the default material
/// costs the frame, mostly after `update_mesh` returns: measured with a stress scene of 1,000
/// primitives added in one tick (`docs/adr/2026-11-10-explorer-budgeted-primitives-and-materials.md`).
pub const PRIMITIVE_COST: Duration = Duration::from_micros(7);

/// On top of [`PRIMITIVE_COST`]: a mesh built for the entity (custom texture coordinates, a
/// tapered cylinder) or a glTF mesh sent to the GPU.
pub const NEW_MESH_COST: Duration = Duration::from_micros(10);

/// The entity's first mesh waits for the next frame's instantiation slice.
#[derive(Component)]
#[component(storage = "SparseSet")]
pub struct PendingPrimitive;

#[derive(Resource)]
pub struct MeshPrimitiveDefaults {
    boxx: Handle<Mesh>,
    plane: Handle<Mesh>,
    cylinder: Handle<Mesh>,
    sphere: Handle<Mesh>,
}

impl From<PbMeshRenderer> for MeshDefinition {
    fn from(value: PbMeshRenderer) -> Self {
        match value.mesh {
            Some(pb_mesh_renderer::Mesh::Box(pb_mesh_renderer::BoxMesh { uvs })) => Self::Box {
                uvs: uvs
                    .chunks(2)
                    .map(|chunk| <[f32; 2]>::try_from(chunk).unwrap_or_default())
                    .collect(),
            },
            Some(pb_mesh_renderer::Mesh::Cylinder(pb_mesh_renderer::CylinderMesh {
                radius_bottom,
                radius_top,
            })) => Self::Cylinder {
                radius_top: radius_top.unwrap_or(0.5),
                radius_bottom: radius_bottom.unwrap_or(0.5),
            },
            Some(pb_mesh_renderer::Mesh::Plane(pb_mesh_renderer::PlaneMesh { uvs })) => {
                Self::Plane {
                    uvs: uvs
                        .chunks(2)
                        .map(|chunk| <[f32; 2]>::try_from(chunk).unwrap_or_default())
                        .collect(),
                }
            }
            Some(pb_mesh_renderer::Mesh::Sphere(pb_mesh_renderer::SphereMesh {})) => Self::Sphere,
            Some(pb_mesh_renderer::Mesh::Gltf(pb_mesh_renderer::GltfMesh { gltf_src, name })) => {
                Self::Gltf {
                    src: gltf_src,
                    name,
                }
            }
            _ => Self::Box {
                uvs: Vec::default(),
            },
        }
    }
}

impl Plugin for MeshDefinitionPlugin {
    fn build(&self, app: &mut App) {
        app.add_crdt_lww_component::<PbMeshRenderer, MeshDefinition>(
            SceneComponentId::MESH_RENDERER,
            ComponentPosition::EntityOnly,
        );

        let generate_tangents = |mut mesh: Mesh| {
            mesh.generate_tangents().unwrap();
            mesh
        };
        let cube_uvs = |mut mesh: Mesh| {
            let Some(VertexAttributeValues::Float32x2(ref mut uvs)) =
                mesh.attribute_mut(Mesh::ATTRIBUTE_UV_0)
            else {
                panic!()
            };
            let mut uvs = uvs.iter_mut();
            for uv in uvs.by_ref().take(4) {
                *uv = [uv[0], 1.0 - uv[1]];
            }
            for uv in uvs.by_ref().take(4) {
                *uv = [1.0 - uv[0], 1.0 - uv[1]];
            }
            for uv in uvs.by_ref().take(4) {
                *uv = [uv[0], 1.0 - uv[1]];
            }
            for uv in uvs.by_ref().take(4) {
                *uv = [1.0 - uv[0], 1.0 - uv[1]];
            }
            for uv in uvs.by_ref().take(4) {
                *uv = [1.0 - uv[1], uv[0]];
            }
            for uv in uvs.by_ref().take(4) {
                *uv = [uv[1], uv[0]];
            }
            mesh
        };
        let plane_uvs = |mut mesh: Mesh| {
            let Some(VertexAttributeValues::Float32x2(ref mut uvs)) =
                mesh.attribute_mut(Mesh::ATTRIBUTE_UV_0)
            else {
                panic!()
            };
            uvs[0] = [0.0, 1.0];
            uvs[1] = [1.0, 1.0];
            uvs[2] = [1.0, 0.0];
            uvs[3] = [0.0, 0.0];
            uvs[4] = [0.0, 0.0];
            uvs[5] = [1.0, 0.0];
            uvs[6] = [1.0, 1.0];
            uvs[7] = [0.0, 1.0];
            mesh
        };
        let yflip_uvs = |mut mesh: Mesh| {
            let Some(VertexAttributeValues::Float32x2(ref mut uvs)) =
                mesh.attribute_mut(Mesh::ATTRIBUTE_UV_0)
            else {
                panic!()
            };
            for uv in uvs.iter_mut() {
                uv[1] = 1.0 - uv[1];
            }
            mesh
        };
        let xyflip_uvs = |mut mesh: Mesh| {
            let Some(VertexAttributeValues::Float32x2(ref mut uvs)) =
                mesh.attribute_mut(Mesh::ATTRIBUTE_UV_0)
            else {
                panic!()
            };
            for uv in uvs.iter_mut() {
                uv[0] = 1.0 - uv[0];
                uv[1] = 1.0 - uv[1];
            }
            mesh
        };
        let mut assets = app.world_mut().resource_mut::<Assets<Mesh>>();
        let boxx = assets.add(generate_tangents(cube_uvs(Cuboid::default().into())));
        let cylinder = assets.add(generate_tangents(yflip_uvs(Cylinder::default().into())));
        let plane = assets.add(generate_tangents(plane_uvs(
            Cuboid::default()
                .mesh()
                .build()
                .scaled_by(Vec3::new(1.0, 1.0, 0.0)),
        )));
        // tangents follow the uvs, so they are generated last
        let sphere = assets.add(generate_tangents(xyflip_uvs(
            Sphere::new(0.5)
                .mesh()
                .uv(36, 18)
                .rotated_by(Quat::from_rotation_x(-FRAC_PI_2)),
        )));
        app.insert_resource(MeshPrimitiveDefaults {
            boxx,
            plane,
            cylinder,
            sphere,
        });

        app.add_systems(Update, update_mesh.in_set(SceneSets::PostLoop));
    }
}

#[derive(Component)]
pub struct RetryMeshDefinition;

impl MeshDefinition {
    /// The shared default mesh the entity uses, or `None` when it gets one of its own: custom
    /// texture coordinates, a tapered cylinder, a glTF mesh. Both what an entity is charged and
    /// what is built follow from it.
    fn shared_mesh(&self, defaults: &MeshPrimitiveDefaults) -> Option<Handle<Mesh>> {
        match self {
            Self::Box { uvs } if uvs.is_empty() => Some(defaults.boxx.clone()),
            Self::Plane { uvs } if uvs.is_empty() => Some(defaults.plane.clone()),
            Self::Cylinder {
                radius_top,
                radius_bottom,
            } if *radius_bottom == 0.5 && *radius_top == 0.5 => Some(defaults.cylinder.clone()),
            Self::Sphere => Some(defaults.sphere.clone()),
            _ => None,
        }
    }
}

type PrimitiveData = (
    Entity,
    &'static SceneEntity,
    &'static MeshDefinition,
    Option<&'static MeshMaterial3d<SceneMaterial>>,
    Option<&'static MeshMaterial3dLoading>,
    Option<&'static Mesh3d>,
    Has<PbMaterialComponent>,
    Has<PendingPrimitive>,
);

/// A mesh a normal map can be drawn on: the renderer skips the map on a mesh without tangents.
/// Uvs that span no area (a scene may give any) have no tangents; the mesh then stays as it is.
fn with_tangents(mut mesh: Mesh) -> Mesh {
    let _ = mesh.generate_tangents();
    mesh
}

pub(crate) fn update_mesh(
    mut commands: Commands,
    pending_primitives: Query<PrimitiveData, With<PendingPrimitive>>,
    new_primitives: Query<
        PrimitiveData,
        (
            Or<(Changed<MeshDefinition>, With<RetryMeshDefinition>)>,
            Without<PendingPrimitive>,
        ),
    >,
    mut removed_primitives: RemovedComponents<MeshDefinition>,
    has_definition: Query<(), With<MeshDefinition>>,
    mut meshes: ResMut<Assets<Mesh>>,
    defaults: Res<MeshPrimitiveDefaults>,
    mut default_material: Local<HashMap<Entity, Handle<SceneMaterial>>>,
    mut materials: ResMut<Assets<SceneMaterial>>,
    scenes: Query<&RendererSceneContext>,
    config: Res<AppConfig>,
    mut gltf_mesh_resolver: GltfMeshResolver,
    mut shared_meshes: ResMut<SharedMeshes>,
    mut lookups: Query<&mut SceneResourceLookup>,
    asset_server: Res<AssetServer>,
    mut budget: InstantiationBudget,
) {
    // removals first: a renderer removed and added again in one tick is attached below, and
    // keeps its place if it was waiting
    for ent in removed_primitives.read() {
        if let Ok(mut e) = commands.get_entity(ent) {
            e.remove::<Mesh3d>();
            if !has_definition.contains(ent) {
                e.remove::<PendingPrimitive>();
            }
        }
    }

    let gate = budget.gate();
    // what waited goes before what is new. Once the slice is spent the walk leaves the rest of
    // the waiting as they are, untouched: a waiting primitive never has a mesh, so there is
    // nothing left to do for it. What is new is still gone through, to mark it and apply changes.
    let waiting = pending_primitives.iter().take_while(|_| !gate.is_spent());
    for (
        ent,
        scene_ent,
        prim,
        maybe_material,
        maybe_material_loading,
        maybe_existing_mesh,
        has_material,
        pending,
    ) in waiting.chain(new_primitives.iter())
    {
        // the slice is spent: a new primitive joins the waiting
        if maybe_existing_mesh.is_none() && gate.is_spent() {
            mark_waiting(&mut commands, ent, PendingPrimitive, pending);
            continue;
        }

        commands.entity(ent).remove::<RetryMeshDefinition>();

        let mut gltf_mesh = match prim {
            MeshDefinition::Gltf { src, name } => {
                let Ok(scene) = scenes.get(scene_ent.root) else {
                    commands.entity(ent).remove::<PendingPrimitive>();
                    continue;
                };
                let maybe_mesh =
                    match gltf_mesh_resolver.resolve_mesh_with_skin(src, &scene.hash, name) {
                        Ok(maybe_mesh) => maybe_mesh,
                        Err(e) => {
                            warn!("{e}");
                            commands.entity(ent).remove::<PendingPrimitive>();
                            continue;
                        }
                    };
                let Some((h_mesh, skinned_by_node)) = maybe_mesh else {
                    commands.entity(ent).try_insert(RetryMeshDefinition);
                    continue;
                };
                // its joints belong to the node's skin, which a MeshRenderer does not have
                if skinned_by_node {
                    warn!("mesh {name} of {src} is skinned by a node; a MeshRenderer does not draw it");
                    commands.entity(ent).remove::<PendingPrimitive>();
                    continue;
                }
                Some(h_mesh)
            }
            _ => None,
        };

        let shared_mesh = prim.shared_mesh(&defaults);

        // only an entity's first mesh waits for the slice; a changed one is attached at once,
        // uncharged
        if maybe_existing_mesh.is_none() {
            // a new primitive and its first material come in one frame: it pays for both
            let first_material =
                has_material && maybe_material.is_none() && maybe_material_loading.is_none();
            let mut cost = PRIMITIVE_COST;
            if shared_mesh.is_none() {
                cost += NEW_MESH_COST;
            }
            if first_material {
                cost += NEW_MATERIAL_COST;
            }
            if !gate.admit(cost) {
                mark_waiting(&mut commands, ent, PendingPrimitive, pending);
                continue;
            }
            commands.entity(ent).remove::<PendingPrimitive>();
            if first_material {
                commands.entity(ent).try_insert(MaterialPrepaid);
            }
        }

        let handle = match (shared_mesh, prim) {
            (Some(shared), _) => shared,
            (None, MeshDefinition::Box { uvs }) => {
                let len = uvs.len();
                let mut mesh = Mesh::from(bevy::math::primitives::Cuboid::default());
                let Some(VertexAttributeValues::Float32x2(mesh_uvs)) =
                    mesh.attribute_mut(Mesh::ATTRIBUTE_UV_0)
                else {
                    panic!("uvs are not f32x2")
                };
                for (from, to) in [
                    (0, 17),
                    (1, 16),
                    (2, 19),
                    (3, 18),
                    (4, 22),
                    (5, 23),
                    (6, 20),
                    (7, 21),
                    (8, 14),
                    (9, 13),
                    (10, 12),
                    (11, 15),
                    (12, 9),
                    (13, 10),
                    (14, 11),
                    (15, 8),
                    (16, 4),
                    (17, 5),
                    (18, 6),
                    (19, 7),
                    (20, 3),
                    (21, 2),
                    (22, 1),
                    (23, 0),
                ] {
                    mesh_uvs[to][0] = uvs[from % len][0];
                    mesh_uvs[to][1] = 1.0 - uvs[from % len][1];
                }
                meshes.add(with_tangents(mesh))
            }
            (
                None,
                MeshDefinition::Cylinder {
                    radius_bottom,
                    radius_top,
                },
            ) => meshes.add(with_tangents(Mesh::from(TruncatedCone {
                base_radius: *radius_bottom,
                tip_radius: *radius_top,
                ..Default::default()
            }))),
            (None, MeshDefinition::Plane { uvs }) => {
                let len = uvs.len();
                let mut mesh = Cuboid::default()
                    .mesh()
                    .build()
                    .scaled_by(Vec3::new(1.0, 1.0, 0.0));
                let Some(VertexAttributeValues::Float32x2(mesh_uvs)) =
                    mesh.attribute_mut(Mesh::ATTRIBUTE_UV_0)
                else {
                    panic!("uvs are not f32x2")
                };
                for (from, to) in [
                    (0, 0),
                    (1, 3),
                    (2, 2),
                    (3, 1),
                    (4, 6),
                    (5, 5),
                    (6, 4),
                    (7, 7),
                ] {
                    mesh_uvs[to][0] = uvs[from % len][0];
                    mesh_uvs[to][1] = 1.0 - uvs[from % len][1];
                }
                meshes.add(with_tangents(mesh))
            }
            // a sphere always uses the shared one
            (None, MeshDefinition::Sphere) => defaults.sphere.clone(),
            (None, MeshDefinition::Gltf { .. }) => {
                // resolved before the gate, so a mesh still loading costs nothing
                let Some(h_mesh) = gltf_mesh.take() else {
                    continue;
                };
                let mut no_lookup = SceneResourceLookup::default();
                let lookup = match lookups.get_mut(scene_ent.root) {
                    Ok(lookup) => lookup.into_inner(),
                    Err(_) => &mut no_lookup,
                };
                let Some((mesh, ..)) = shared_meshes.get_or_convert(
                    &h_mesh,
                    false,
                    true,
                    lookup,
                    false,
                    &mut meshes,
                    &asset_server,
                ) else {
                    warn!("gltf mesh is not loaded");
                    continue;
                };
                // remove skin if mesh changed
                if maybe_existing_mesh.map(|me| &me.0) != Some(mesh.handle()) {
                    commands.entity(ent).remove::<SkinnedMesh>();
                }
                mesh.handle().clone()
            }
        };
        commands.entity(ent).try_insert(Mesh3d(handle));

        if maybe_material.is_none() && maybe_material_loading.is_none() {
            let mat = default_material.entry(scene_ent.root).or_insert_with(|| {
                let bounds = scenes
                    .get(scene_ent.root)
                    .map(|c| c.scene_bounds.clone())
                    .unwrap_or_default();
                materials.add(SceneMaterial {
                    base: StandardMaterial {
                        ..Default::default()
                    },
                    extension: SceneBound::new(&bounds, config.graphics.oob),
                })
            });

            commands.entity(ent).try_insert(MeshMaterial3d(mat.clone()));
        }
    }

    default_material.retain(|scene, _| scenes.get(*scene).is_ok());
    gate.report("primitives");
}

#[cfg(test)]
pub(crate) mod tests;
