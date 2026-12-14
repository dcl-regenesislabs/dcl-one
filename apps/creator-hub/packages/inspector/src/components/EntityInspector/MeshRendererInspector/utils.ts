import type { PBMeshRenderer } from '@dcl/ecs';
import { mapSelectFieldOptions } from '../../ui/Dropdown/utils';
import type { MeshRendererInput } from './types';
import { MeshType } from './types';

export const fromMeshRenderer = (value: PBMeshRenderer): MeshRendererInput => {
  // uvs are not typed for box/plane
  // TODO: add types for them in @dcl/ecs
  switch (value.mesh?.$case) {
    case 'sphere':
      return { mesh: MeshType.MT_SPHERE };
    case 'cylinder':
      return {
        mesh: MeshType.MT_CYLINDER,
        radiusTop: String(value.mesh.cylinder.radiusTop ?? 0.5),
        radiusBottom: String(value.mesh.cylinder.radiusBottom ?? 0.5),
      };
    case 'plane':
      return { mesh: MeshType.MT_PLANE, uvs: getUvs(value.mesh.plane) };
    case 'box':
      return { mesh: MeshType.MT_BOX, uvs: getUvs(value.mesh.box) };
    case 'gltf':
      return {
        mesh: MeshType.MT_GLTF,
        gltfSrc: value.mesh.gltf.gltfSrc,
        name: value.mesh.gltf.name,
      };
    default:
      return { mesh: MeshType.MT_BOX, uvs: getUvs(undefined) };
  }
};

export const toMeshRenderer = (value: MeshRendererInput): PBMeshRenderer => {
  switch (value.mesh) {
    case MeshType.MT_SPHERE:
      return { mesh: { $case: MeshType.MT_SPHERE, sphere: {} } };
    case MeshType.MT_CYLINDER:
      return {
        mesh: {
          $case: MeshType.MT_CYLINDER,
          cylinder: {
            radiusTop: Number(value.radiusTop ?? 0.5),
            radiusBottom: Number(value.radiusBottom ?? 0.5),
          },
        },
      };
    case MeshType.MT_PLANE:
      return {
        mesh: {
          $case: MeshType.MT_PLANE,
          plane: { uvs: [] },
        },
      };
    case MeshType.MT_GLTF:
      return {
        mesh: {
          $case: MeshType.MT_GLTF,
          gltf: { gltfSrc: value.gltfSrc ?? '', name: value.name ?? '' },
        },
      };
    case MeshType.MT_BOX:
    default:
      return {
        mesh: {
          $case: MeshType.MT_BOX,
          box: { uvs: [] },
        },
      };
  }
};

export function isValidInput(): boolean {
  return true;
}

// A glTF mesh has no editor: the shape is listed only for an entity that already has one.
export const GLTF_SHAPE = { value: MeshType.MT_GLTF, label: 'Gltf' };
export const SHAPES = mapSelectFieldOptions(MeshType).filter(
  shape => shape.value !== MeshType.MT_GLTF,
);

function getUvs(value?: Record<string, unknown> & { uvs?: number[] }) {
  return (value?.uvs || []).join(',');
}

export function hasUvs(value: unknown) {
  return typeof value === 'string' && (value === MeshType.MT_PLANE || value === MeshType.MT_BOX);
}
