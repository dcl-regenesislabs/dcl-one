use anyhow::anyhow;
use bevy::{
    asset::RenderAssetTransferPriority,
    ecs::system::SystemParam,
    gltf::{Gltf, GltfLoaderSettings, GltfMesh, GltfNode},
    platform::collections::HashMap,
    prelude::*,
};
use common::structs::NoRenderApp;
use ipfs::IpfsAssetServer;

use crate::update_world::gltf_container::scene_gltf_loader_settings;

#[derive(SystemParam)]
pub struct GltfResolver<'w, 's> {
    prev_pending_gltfs: Local<'s, HashMap<String, Handle<Gltf>>>,
    pending_gltfs: Local<'s, HashMap<String, Handle<Gltf>>>,
    ipfas: IpfsAssetServer<'w, 's>,
    gltfs: Res<'w, Assets<Gltf>>,
    no_render_app: Option<Res<'w, NoRenderApp>>,
}

impl GltfResolver<'_, '_> {
    pub fn begin_frame(&mut self) {
        *self.prev_pending_gltfs = std::mem::take(&mut *self.pending_gltfs);
    }

    fn resolve_gltf(
        &mut self,
        gltf_src: &str,
        scene_hash: &str,
    ) -> Result<Option<Handle<Gltf>>, anyhow::Error> {
        match self.settled_gltf(gltf_src, scene_hash) {
            None => Ok(None),
            Some((h_gltf, true)) => Ok(Some(h_gltf)),
            Some((_, false)) => Err(anyhow!("failed to load gltf for mesh")),
        }
    }

    /// The glTF's handle and whether it loaded, or `None` while it loads.
    fn settled_gltf(&mut self, gltf_src: &str, scene_hash: &str) -> Option<(Handle<Gltf>, bool)> {
        let lookup = format!("{gltf_src}##{scene_hash}");
        let no_render_app = self.no_render_app.is_some();
        let h_gltf = self.prev_pending_gltfs.remove(&lookup).unwrap_or_else(|| {
            self.ipfas
                .load_content_file_with_settings::<Gltf, GltfLoaderSettings>(
                    gltf_src,
                    scene_hash,
                    // same settings as GltfContainer: assets are keyed by path and the
                    // first load's settings win, so whichever path reaches a file first
                    // decides for the other. Background priority, as for preloads —
                    // these meshes are not needed the frame they resolve.
                    scene_gltf_loader_settings(
                        RenderAssetTransferPriority::Priority(0),
                        no_render_app,
                    ),
                )
                .unwrap()
        });
        match self.ipfas.asset_server().load_state(h_gltf.id()) {
            bevy::asset::LoadState::Loading => {
                self.pending_gltfs.insert(lookup, h_gltf.clone());
                None
            }
            bevy::asset::LoadState::Loaded => Some((h_gltf, true)),
            bevy::asset::LoadState::NotLoaded | bevy::asset::LoadState::Failed(_) => {
                warn!("failed to load gltf for mesh");
                Some((h_gltf, false))
            }
        }
    }
}

#[derive(SystemParam)]
pub struct GltfMeshResolver<'w, 's> {
    gltf_resolver: GltfResolver<'w, 's>,
    gltf_meshes: Res<'w, Assets<GltfMesh>>,
    gltf_nodes: Res<'w, Assets<GltfNode>>,
}

impl GltfMeshResolver<'_, '_> {
    pub fn begin_frame(&mut self) {
        self.gltf_resolver.begin_frame();
    }

    pub fn resolve_mesh(
        &mut self,
        gltf_src: &str,
        scene_hash: &str,
        name: &str,
    ) -> Result<Option<Handle<Mesh>>, anyhow::Error> {
        Ok(self
            .resolve_mesh_with_skin(gltf_src, scene_hash, name)?
            .map(|(mesh, _)| mesh))
    }

    /// The mesh, and whether a node of the glTF skins it.
    pub fn resolve_mesh_with_skin(
        &mut self,
        gltf_src: &str,
        scene_hash: &str,
        name: &str,
    ) -> Result<Option<(Handle<Mesh>, bool)>, anyhow::Error> {
        self.resolve_mesh_and_gltf(gltf_src, scene_hash, name).0
    }

    /// The mesh as [`Self::resolve_mesh_with_skin`] gives it, and the glTF's handle once its
    /// load has ended, with whether it loaded: the file stays loaded while the caller keeps the
    /// handle. A failed load is warned by the resolver; a mesh missing from the glTF is not.
    pub(crate) fn resolve_mesh_and_gltf(
        &mut self,
        gltf_src: &str,
        scene_hash: &str,
        name: &str,
    ) -> (
        Result<Option<(Handle<Mesh>, bool)>, anyhow::Error>,
        Option<(Handle<Gltf>, bool)>,
    ) {
        let Some((h_gltf, loaded)) = self.gltf_resolver.settled_gltf(gltf_src, scene_hash) else {
            return (Ok(None), None);
        };
        let mesh = if loaded {
            match self.gltf_resolver.gltfs.get(h_gltf.id()) {
                Some(gltf) => self.mesh_in(gltf, gltf_src, name).map(Some),
                None => Ok(None),
            }
        } else {
            Err(anyhow!("failed to load gltf for mesh"))
        };
        (mesh, Some((h_gltf, loaded)))
    }

    /// `name`'s mesh in `gltf`, and whether a node of the glTF skins it.
    fn mesh_in(
        &self,
        gltf: &Gltf,
        gltf_src: &str,
        name: &str,
    ) -> Result<(Handle<Mesh>, bool), anyhow::Error> {
        let (mesh_index, primitive_index) = name.split_once('/').unwrap_or((name, ""));
        let h_gltf_mesh = match gltf.named_meshes.get(name) {
            Some(h_gm) => h_gm,
            None => {
                let Some(h_gm) = mesh_index
                    .strip_prefix("Mesh")
                    .and_then(|ix_str| ix_str.parse::<usize>().ok())
                    .and_then(|ix| gltf.meshes.get(ix))
                else {
                    return Err(anyhow!("mesh {name:?} not found in gltf {gltf_src}"));
                };

                h_gm
            }
        };
        let Some(gltf_mesh) = self.gltf_meshes.get(h_gltf_mesh) else {
            return Err(anyhow!("no gltf mesh"));
        };
        let primitive = primitive_index
            .strip_prefix("Primitive")
            .and_then(|ix_str| ix_str.parse::<usize>().ok())
            .unwrap_or(0);
        let Some(primitive) = gltf_mesh.primitives.get(primitive) else {
            return Err(anyhow!(
                "primitive index {primitive} out of bounds, count was {}",
                gltf_mesh.primitives.len()
            ));
        };

        let skinned = skinned_by_node(gltf, &self.gltf_nodes, h_gltf_mesh);
        Ok((primitive.mesh.clone(), skinned))
    }
}

/// Whether a node of `gltf` skins `mesh`.
fn skinned_by_node(gltf: &Gltf, nodes: &Assets<GltfNode>, mesh: &Handle<GltfMesh>) -> bool {
    gltf.nodes.iter().any(|h_node| {
        nodes
            .get(h_node)
            .is_some_and(|node| node.skin.is_some() && node.mesh.as_ref() == Some(mesh))
    })
}

#[derive(SystemParam)]
pub struct GltfMaterialResolver<'w, 's> {
    gltf_resolver: GltfResolver<'w, 's>,
    std_materials: Res<'w, Assets<StandardMaterial>>,
}

impl GltfMaterialResolver<'_, '_> {
    pub fn begin_frame(&mut self) {
        self.gltf_resolver.begin_frame();
    }

    pub fn resolve_material(
        &mut self,
        gltf_src: &str,
        scene_hash: &str,
        name: &str,
    ) -> Result<Option<&StandardMaterial>, anyhow::Error> {
        let Some(gltf) = self
            .gltf_resolver
            .resolve_gltf(gltf_src, scene_hash)?
            .and_then(|h_gltf| self.gltf_resolver.gltfs.get(h_gltf.id()))
        else {
            return Ok(None);
        };

        let h_gltf_material = match gltf.named_materials.get(name) {
            Some(h_gm) => h_gm,
            None => {
                let Some(h_gm) = name
                    .strip_prefix("Material")
                    .and_then(|ix_str| ix_str.parse::<usize>().ok())
                    .and_then(|ix| gltf.materials.get(ix))
                else {
                    return Err(anyhow!("mesh {name:?} not found in gltf {gltf_src}"));
                };

                h_gm
            }
        };
        Ok(self.std_materials.get(h_gltf_material))
    }
}

#[cfg(test)]
mod tests {
    use bevy::gltf::GltfSkin;

    use super::*;

    fn node(mesh: &Handle<GltfMesh>, skin: Option<Handle<GltfSkin>>) -> GltfNode {
        GltfNode {
            index: 0,
            name: String::new(),
            children: Vec::new(),
            mesh: Some(mesh.clone()),
            skin,
            transform: Transform::default(),
            is_animation_root: false,
            extras: None,
        }
    }

    fn gltf(nodes: Vec<Handle<GltfNode>>) -> Gltf {
        Gltf {
            scenes: Vec::new(),
            named_scenes: HashMap::default(),
            meshes: Vec::new(),
            named_meshes: HashMap::default(),
            materials: Vec::new(),
            named_materials: HashMap::default(),
            nodes,
            named_nodes: HashMap::default(),
            skins: Vec::new(),
            named_skins: HashMap::default(),
            default_scene: None,
            animations: Vec::new(),
            named_animations: HashMap::default(),
            source: None,
        }
    }

    #[test]
    fn a_mesh_is_skinned_only_when_a_node_with_a_skin_draws_it() {
        let mut meshes = Assets::<GltfMesh>::default();
        let mut skins = Assets::<GltfSkin>::default();
        let mut nodes = Assets::<GltfNode>::default();
        let empty_mesh = || GltfMesh {
            index: 0,
            name: String::new(),
            primitives: Vec::new(),
            extras: None,
        };
        let skinned = meshes.add(empty_mesh());
        let unskinned = meshes.add(empty_mesh());
        let skin = skins.add(GltfSkin {
            index: 0,
            name: String::new(),
            joints: Vec::new(),
            inverse_bind_matrices: Handle::default(),
            extras: None,
        });
        let gltf = gltf(vec![
            nodes.add(node(&skinned, Some(skin))),
            nodes.add(node(&unskinned, None)),
        ]);

        assert!(skinned_by_node(&gltf, &nodes, &skinned));
        assert!(!skinned_by_node(&gltf, &nodes, &unskinned));
    }
}
