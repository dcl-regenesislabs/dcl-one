//! The preview server's commands for one model of a live scene: it sends them when the model's
//! file changes or is deleted, and the rest of the scene keeps running.

use bevy::{
    asset::AssetLoadFailedEvent,
    gltf::{Gltf, GltfMesh},
    platform::collections::HashSet,
    prelude::*,
};

use crate::{
    update_world::gltf_container::{
        reload_gltf_container, GltfDefinitionGeneration, SceneResourceLookup,
    },
    SceneEntity,
};

/// A container whose file is being loaded again: it loads its value again once the asset is.
#[derive(Component, Debug, PartialEq)]
pub(super) struct ModelReloadPending {
    asset_id: AssetId<Gltf>,
    generation: usize,
}

/// A reload is over when the asset is loaded with its dependencies, or replaced (`source` is set
/// again: dropping it after a load is a modification too), or failed. Runs before the reloads are
/// requested in a frame, so a container waits only for events sent after its request.
pub(super) fn finish_model_reloads(
    mut commands: Commands,
    mut asset_events: EventReader<AssetEvent<Gltf>>,
    mut failures: EventReader<AssetLoadFailedEvent<Gltf>>,
    pending: Query<(
        Entity,
        &SceneEntity,
        &GltfDefinitionGeneration,
        &ModelReloadPending,
    )>,
    gltfs: Res<Assets<Gltf>>,
    gltf_meshes: Res<Assets<GltfMesh>>,
    mut lookups: Query<&mut SceneResourceLookup>,
) {
    let mut done: HashSet<AssetId<Gltf>> = asset_events
        .read()
        .filter_map(|event| match event {
            AssetEvent::LoadedWithDependencies { id } => Some(*id),
            AssetEvent::Modified { id }
                if gltfs.get(*id).is_some_and(|gltf| gltf.source.is_some()) =>
            {
                Some(*id)
            }
            _ => None,
        })
        .collect();
    done.extend(failures.read().map(|failure| failure.id));
    if done.is_empty() {
        return;
    }

    let mut forgotten = HashSet::new();
    for (
        entity,
        scene_ent,
        definition_generation,
        ModelReloadPending {
            asset_id: id,
            generation,
        },
    ) in &pending
    {
        if **definition_generation == *generation {
            if !done.contains(id) {
                continue;
            }
            if forgotten.insert((scene_ent.root, *id)) {
                if let (Some(gltf), Ok(mut lookup)) =
                    (gltfs.get(*id), lookups.get_mut(scene_ent.root))
                {
                    lookup.forget_gltf(gltf, &gltf_meshes);
                }
            }
            reload_gltf_container(&mut commands, entity);
        }
        commands.entity(entity).try_remove::<ModelReloadPending>();
    }
}

#[cfg(test)]
mod tests;
