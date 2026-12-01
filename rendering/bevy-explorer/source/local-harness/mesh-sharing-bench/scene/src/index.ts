import { ColliderLayer, engine, GltfContainer, Transform } from '@dcl/sdk/ecs'
import { Vector3 } from '@dcl/sdk/math'

// The benchmark writes both files into each scene (generate.mts): `shared.glb` holds the meshes
// every scene of a cell has byte for byte, `unique.glb` this scene's own. Visible-mesh physics
// colliders make the engine build a collision shape from each mesh. The marker scene ships
// neither file, so its containers end as not found.
export function main() {
  for (const src of ['assets/shared.glb', 'assets/unique.glb']) {
    const model = engine.addEntity()
    Transform.create(model, { position: Vector3.create(0, 0, 0) })
    GltfContainer.create(model, { src, visibleMeshesCollisionMask: ColliderLayer.CL_PHYSICS })
  }
}
