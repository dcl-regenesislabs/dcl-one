import * as BABYLON from '@babylonjs/core';
import type { Entity } from '@dcl/ecs';
import { Engine } from '@dcl/ecs';
import * as components from '@dcl/ecs/dist/components';

import type { SceneContext } from '../SceneContext';
import { EcsEntity } from '../EcsEntity';
import { putAvatarShapeComponent } from './avatar-shape';

describe('putAvatarShapeComponent', () => {
  const entityId = 512 as Entity;
  let entity: EcsEntity;
  let AvatarShape: ReturnType<typeof components.AvatarShape>;

  beforeEach(() => {
    const engine = Engine();
    AvatarShape = components.AvatarShape(engine);
    const context = {
      deref: () => ({
        engine: { PlayerEntity: 1 as Entity },
        editorComponents: {
          Hide: { getOrNull: () => null },
          Selection: { has: () => false },
        },
      }),
    } as unknown as SceneContext;
    const scene = new BABYLON.Scene(new BABYLON.NullEngine());
    entity = new EcsEntity(entityId, context as never, scene);
  });

  describe('when only the name or the skin colour changes', () => {
    it('should keep the mannequin and recolour it', () => {
      AvatarShape.create(entityId, { id: 'npc', wearables: [], emotes: [] });
      putAvatarShapeComponent(entity, AvatarShape);
      const mannequin = entity.avatarShape;
      expect(mannequin).toBeDefined();

      AvatarShape.getMutable(entityId).name = 'Ada';
      AvatarShape.getMutable(entityId).skinColor = { r: 1, g: 0, b: 0 };
      putAvatarShapeComponent(entity, AvatarShape);

      expect(entity.avatarShape).toBe(mannequin);
      const material = mannequin!.material as BABYLON.StandardMaterial;
      expect(material.diffuseColor.asArray()).toEqual([1, 0, 0]);
    });
  });

  describe('when the component is removed', () => {
    it('should drop the mannequin', () => {
      AvatarShape.create(entityId, { id: 'npc', wearables: [], emotes: [] });
      putAvatarShapeComponent(entity, AvatarShape);
      AvatarShape.deleteFrom(entityId);
      putAvatarShapeComponent(entity, AvatarShape);
      expect(entity.avatarShape).toBeUndefined();
    });
  });
});
