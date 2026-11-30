import type { IEngine } from '@dcl/ecs';
import { Engine } from '@dcl/ecs';

import type { EditorComponents } from '../components';
import { createEditorComponents } from '../components';
import { GizmoType } from '../../utils/gizmo';
import { setPreferredGizmo, updateSelectedEntity } from './update-selected-entity';

vi.mock('../../../redux/store', () => ({ store: { dispatch: vi.fn() } }));

describe('updateSelectedEntity', () => {
  let engine: IEngine;
  let Selection: EditorComponents['Selection'];

  beforeEach(() => {
    engine = Engine();
    Selection = createEditorComponents(engine).Selection;
  });

  describe('when the scene has no Nodes root', () => {
    it('should select the entity instead of throwing', () => {
      const entity = engine.addEntity();
      expect(() => updateSelectedEntity(engine)(entity, true)).not.toThrow();
      expect(Selection.has(entity)).toBe(true);
    });
  });

  describe('when a tool was picked while nothing was selected', () => {
    let entity: ReturnType<IEngine['addEntity']>;

    beforeEach(() => {
      setPreferredGizmo(engine)(GizmoType.ROTATION);
      entity = engine.addEntity();
      updateSelectedEntity(engine)(entity);
    });

    it('should select the entity with that tool', () => {
      expect(Selection.get(entity).gizmo).toBe(GizmoType.ROTATION);
    });
  });

  describe('when an entity is already selected', () => {
    let next: ReturnType<IEngine['addEntity']>;

    beforeEach(() => {
      setPreferredGizmo(engine)(GizmoType.ROTATION);
      const current = engine.addEntity();
      Selection.create(current, { gizmo: GizmoType.SCALE });
      next = engine.addEntity();
      updateSelectedEntity(engine)(next);
    });

    it('should carry the current tool over', () => {
      expect(Selection.get(next).gizmo).toBe(GizmoType.SCALE);
    });
  });
});
