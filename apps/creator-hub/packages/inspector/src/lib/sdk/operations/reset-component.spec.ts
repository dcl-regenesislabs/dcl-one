import type { Entity, IEngine } from '@dcl/ecs';
import { Engine } from '@dcl/ecs';

import type { EditorComponents, SdkComponents } from '../components';
import { createComponents, createEditorComponents } from '../components';
import { PLAYER } from '../tree';
import { addComponent } from './add-component';
import { isResettable, resetComponent, resetScript } from './reset-component';

const scriptSource = (params: string) => `
import { Entity } from '@dcl/sdk/ecs'

export class TestScript {
  constructor(
    public src: string,
    public entity: Entity,
    ${params}
  ) {}
}
`;

describe('resetComponent', () => {
  let engine: IEngine;
  let components: SdkComponents & EditorComponents;
  let entity: Entity;

  beforeEach(() => {
    engine = Engine();
    components = { ...createComponents(engine), ...createEditorComponents(engine) };
    entity = engine.addEntity();
  });

  describe('when the component was edited after being added', () => {
    let fresh: unknown;

    beforeEach(() => {
      addComponent(engine)(entity, components.Billboard.componentId);
      fresh = structuredClone(components.Billboard.get(entity));
      components.Billboard.getMutable(entity).billboardMode = 2;
      resetComponent(engine)(entity, components.Billboard);
    });

    it('should hold the values a freshly added component has', () => {
      expect(components.Billboard.get(entity)).toEqual(fresh);
    });
  });

  describe('when the Player has an edited AvatarShape', () => {
    beforeEach(() => {
      addComponent(engine)(PLAYER, components.AvatarShape.componentId);
      components.AvatarShape.getMutable(PLAYER).name = 'Edited';
      resetComponent(engine)(PLAYER, components.AvatarShape);
    });

    it('should return it to the Player starting value, not the NPC outfit', () => {
      const value = components.AvatarShape.get(PLAYER);
      expect(value.wearables).toEqual([]);
      expect(value.name).not.toBe('Edited');
      expect(value.name).not.toBe('NPC');
    });
  });

  describe('when the entity does not have the component', () => {
    beforeEach(() => {
      resetComponent(engine)(entity, components.Billboard);
    });

    it('should not add it', () => {
      expect(components.Billboard.has(entity)).toBe(false);
    });
  });

  describe('when the component is a Transform under a parent', () => {
    let parent: Entity;

    beforeEach(() => {
      parent = engine.addEntity();
      components.Transform.create(entity, {
        parent,
        position: { x: 4, y: 5, z: 6 },
        scale: { x: 2, y: 3, z: 4 },
      });
      components.CameraModeArea.create(entity, { mode: 0, area: { x: 2, y: 3, z: 4 } });
      resetComponent(engine)(entity, components.Transform);
    });

    it('should return position and scale to their defaults', () => {
      const transform = components.Transform.get(entity);
      expect(transform.position).toEqual({ x: 0, y: 0, z: 0 });
      expect(transform.scale).toEqual({ x: 1, y: 1, z: 1 });
    });

    it('should keep the parent', () => {
      expect(components.Transform.get(entity).parent).toBe(parent);
    });

    it('should mirror the reset scale into the area components', () => {
      expect(components.CameraModeArea.get(entity).area).toEqual({ x: 1, y: 1, z: 1 });
    });
  });

  describe('when the component is an area component', () => {
    beforeEach(() => {
      components.Transform.create(entity, { scale: { x: 2, y: 3, z: 4 } });
      components.AvatarModifierArea.create(entity, {
        modifiers: [0, 1],
        excludeIds: ['0x1'],
        area: { x: 9, y: 9, z: 9 },
      });
      resetComponent(engine)(entity, components.AvatarModifierArea);
    });

    it('should hold the values the Add Component menu seeds it with', () => {
      const value = components.AvatarModifierArea.get(entity);
      expect(value.modifiers).toEqual([0]);
      expect(value.excludeIds).toEqual([]);
    });

    it('should size its area from the entity scale', () => {
      expect(components.AvatarModifierArea.get(entity).area).toEqual({ x: 2, y: 3, z: 4 });
    });
  });

  describe('when the component carries an id other items reference', () => {
    let id: number;

    beforeEach(() => {
      addComponent(engine)(entity, components.Counter.componentId);
      id = components.Counter.get(entity).id;
      components.Counter.getMutable(entity).value = 7;
      resetComponent(engine)(entity, components.Counter);
    });

    it('should reset the value', () => {
      expect(components.Counter.get(entity).value).toBe(0);
    });

    it('should keep the id', () => {
      expect(components.Counter.get(entity).id).toBe(id);
    });
  });

  describe.each([
    ['TextShape', { font: 2, text: 'Hello' }],
    ['CameraModeArea', { mode: 1 }],
  ] as const)('when a %s added from the menu is edited', (name, edit) => {
    let fresh: unknown;

    beforeEach(() => {
      const component = components[name];
      addComponent(engine)(entity, component.componentId);
      fresh = structuredClone(component.get(entity));
      Object.assign(component.getMutable(entity), edit);
      resetComponent(engine)(entity, component);
    });

    it('should hold the values a freshly added component has', () => {
      expect(components[name].get(entity)).toEqual(fresh);
    });
  });

  describe('when the component is a GltfContainer with edited collisions', () => {
    const src = 'assets/models/door.glb';

    beforeEach(() => {
      components.GltfContainer.create(entity, { src, visibleMeshesCollisionMask: 3 });
      resetComponent(engine)(entity, components.GltfContainer);
    });

    it('should keep the model', () => {
      expect(components.GltfContainer.get(entity).src).toBe(src);
    });

    it('should return the collisions to their defaults', () => {
      expect(components.GltfContainer.get(entity).visibleMeshesCollisionMask).toBeUndefined();
    });
  });

  describe('when the component is a Placeholder', () => {
    const src = 'assets/trigger/trigger-area.glb';

    beforeEach(() => {
      components.Placeholder.create(entity, { src });
      resetComponent(engine)(entity, components.Placeholder);
    });

    it('should keep the model', () => {
      expect(components.Placeholder.get(entity).src).toBe(src);
    });
  });

  describe('when several entities are reset', () => {
    let other: Entity;

    beforeEach(() => {
      other = engine.addEntity();
      for (const target of [entity, other]) {
        components.TextShape.create(target, { text: 'Edited', font: 2 });
        resetComponent(engine)(target, components.TextShape);
      }
    });

    it('should reset every one of them', () => {
      expect(components.TextShape.get(entity)).toMatchObject({ text: '', font: 0 });
      expect(components.TextShape.get(other)).toMatchObject({ text: '', font: 0 });
    });
  });

  describe.each(['Actions', 'Triggers', 'States'] as const)(
    'when the component is %s, which other items reference by name',
    name => {
      let before: unknown;

      beforeEach(() => {
        const component = components[name];
        addComponent(engine)(entity, component.componentId);
        before = structuredClone(component.get(entity));
        resetComponent(engine)(entity, component);
      });

      it('should not be resettable', () => {
        expect(isResettable(components[name].componentName)).toBe(false);
      });

      it('should leave it as it was', () => {
        expect(components[name].get(entity)).toEqual(before);
      });
    },
  );

  describe('when the component is a Script with edited parameters', () => {
    const path = 'assets/scripts/Door.tsx';

    beforeEach(() => {
      components.Script.create(entity, {
        value: [
          {
            path,
            priority: 2,
            layout: JSON.stringify({
              params: { speed: { type: 'number', value: 9, optional: true } },
              actions: [],
            }),
          },
        ],
      });
      resetScript(engine)([entity], new Map([[path, scriptSource('public speed: number = 3,')]]));
    });

    it('should keep the script', () => {
      const scripts = components.Script.get(entity).value;
      expect(scripts).toHaveLength(1);
      expect(scripts[0]).toMatchObject({ path, priority: 2 });
    });

    it('should return its parameters to the defaults the script declares', () => {
      const [script] = components.Script.get(entity).value;
      expect(JSON.parse(script.layout!).params.speed.value).toBe(3);
    });

    describe('and its source no longer parses', () => {
      const broken = scriptSource('public speed: number = 3,') + '\n}{';

      it('should throw and leave the parameters as they were', () => {
        expect(() => resetScript(engine)([entity], new Map([[path, broken]]))).toThrow(path);
        const [script] = components.Script.get(entity).value;
        expect(JSON.parse(script.layout!).params.speed.value).toBe(3);
      });
    });

    describe('and a second entity runs a script whose source does not parse', () => {
      const otherPath = 'assets/scripts/Broken.tsx';
      let other: Entity;

      beforeEach(() => {
        components.Script.getMutable(entity).value[0].priority = 7;
        other = engine.addEntity();
        components.Script.create(other, {
          value: [{ path: otherPath, priority: 0, layout: '{}' }],
        });
      });

      it('should leave the first entity as it was too', () => {
        const sources = new Map([
          [path, scriptSource('public speed: number = 3,')],
          [otherPath, '}{'],
        ]);
        const before = structuredClone(components.Script.get(entity));
        expect(() => resetScript(engine)([entity, other], sources)).toThrow(otherPath);
        expect(components.Script.get(entity)).toEqual(before);
      });
    });

    it('should not be reset by the generic reset, which has no script sources', () => {
      components.Script.getMutable(entity).value[0].priority = 5;
      resetComponent(engine)(entity, components.Script);
      expect(components.Script.get(entity).value[0]).toMatchObject({ path, priority: 5 });
    });
  });

  describe('when the component is a Trigger Area script set to a sphere', () => {
    const path = 'assets/trigger/TriggerArea.tsx';

    beforeEach(() => {
      components.Placeholder.create(entity, { src: 'assets/trigger/trigger-area-sphere.glb' });
      components.Script.create(entity, {
        value: [
          {
            path,
            priority: 0,
            layout: JSON.stringify({
              params: { shape: { type: 'enum', value: 'sphere', options: ['box', 'sphere'] } },
              actions: [],
            }),
          },
        ],
      });
      resetScript(engine)(
        [entity],
        new Map([[path, scriptSource("public shape: 'box' | 'sphere' = 'box',")]]),
      );
    });

    it('should swap the placeholder back to the box model', () => {
      expect(components.Placeholder.get(entity).src).toBe('assets/trigger/trigger-area.glb');
    });
  });
});
