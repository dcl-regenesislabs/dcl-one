import type { Entity, IEngine } from '@dcl/ecs';
import { Engine } from '@dcl/ecs';

import { createComponents } from '../components';
import { PLAYER } from '../tree';
import { CoreComponents } from '../components/types';
import { DEFAULT_BODY_SHAPE, getBaseOutfitUrns } from '../../logic/wearables';
import addComponent, { getInitialValue } from './add-component';

describe('addComponent', () => {
  let engine: IEngine;
  const getComponentMock = vi.fn();
  beforeEach(() => {
    engine = {
      getComponent: getComponentMock,
    } as unknown as IEngine;
  });
  afterEach(() => {
    getComponentMock.mockReset();
  });
  describe('When creating the addComponent operation', () => {
    it('should return a function', () => {
      const addComponentOperation = addComponent(engine);
      expect(addComponentOperation).toBeInstanceOf(Function);
    });
    describe('and then passing the entity and the component id to the addComponent operation', () => {
      let entity: Entity;
      let componentId: number;
      let defaultValue: any;
      let addComponentOperation: ReturnType<typeof addComponent>;
      const createMock = vi.fn();
      const componentMock = {
        createOrReplace: vi.fn(),
        create: createMock,
      } as unknown;
      beforeEach(() => {
        entity = 0 as Entity;
        componentId = 0;
        addComponentOperation = addComponent(engine);
        getComponentMock.mockReturnValue(componentMock);
      });
      afterEach(() => {
        getComponentMock.mockReset();
        createMock.mockReset();
      });
      it('should add the component to the entity', () => {
        addComponentOperation(entity, componentId, defaultValue);
        expect(createMock).toHaveBeenCalledWith(entity, defaultValue);
      });
      describe('and the component is not an LWW component', () => {
        beforeEach(() => {
          getComponentMock.mockReturnValue({});
        });
        afterEach(() => {
          getComponentMock.mockReset();
        });
        it('should throw an error', () => {
          expect(() => addComponentOperation(entity, componentId, defaultValue)).toThrowError();
        });
      });
    });
  });

  describe('when a component that needs a starting value is added without one', () => {
    let engine: IEngine;
    let components: ReturnType<typeof createComponents>;
    let entity: Entity;

    beforeEach(() => {
      engine = Engine();
      components = createComponents(engine);
      entity = engine.addEntity();
      addComponent(engine)(entity, components.TextShape.componentId);
    });

    it('should start with the value the Add Component menu gives it', () => {
      expect(components.TextShape.get(entity)).toMatchObject({ font: 0, text: '' });
    });
  });

  describe('when a component that needs a starting value is added with one', () => {
    let engine: IEngine;
    let components: ReturnType<typeof createComponents>;
    let entity: Entity;

    beforeEach(() => {
      engine = Engine();
      components = createComponents(engine);
      entity = engine.addEntity();
      addComponent(engine)(entity, components.TextShape.componentId, { text: 'Hello', font: 2 });
    });

    it('should keep the given value', () => {
      expect(components.TextShape.get(entity)).toMatchObject({ font: 2, text: 'Hello' });
    });
  });
});

describe('getInitialValue', () => {
  describe('when an AvatarShape is added to the Player', () => {
    it('should leave every visitor their own look', () => {
      expect(getInitialValue(CoreComponents.AVATAR_SHAPE, PLAYER)).toEqual({
        id: '',
        wearables: [],
        emotes: [],
      });
    });
  });

  describe('when an AvatarShape is added to any other entity', () => {
    it('should start an NPC in the base outfit', () => {
      expect(getInitialValue(CoreComponents.AVATAR_SHAPE, 512 as Entity)).toEqual({
        id: '',
        name: 'NPC',
        bodyShape: DEFAULT_BODY_SHAPE,
        wearables: getBaseOutfitUrns(DEFAULT_BODY_SHAPE),
        emotes: [],
      });
    });
  });

  describe('when an InputModifier is added', () => {
    it('should start in the standard mode', () => {
      expect(getInitialValue(CoreComponents.INPUT_MODIFIER)).toEqual({
        mode: { $case: 'standard', standard: {} },
      });
    });
  });
});

describe('when an AvatarShape is added without a value', () => {
  let engine: IEngine;
  let components: ReturnType<typeof createComponents>;

  beforeEach(() => {
    engine = Engine();
    components = createComponents(engine);
  });

  describe('and the entity is the Player', () => {
    beforeEach(() => {
      addComponent(engine)(PLAYER, components.AvatarShape.componentId);
    });

    it('should start with the Player starting value', () => {
      expect(components.AvatarShape.get(PLAYER)).toMatchObject(
        getInitialValue(CoreComponents.AVATAR_SHAPE, PLAYER)!,
      );
    });
  });

  describe('and the entity is any other entity', () => {
    let entity: Entity;

    beforeEach(() => {
      entity = engine.addEntity();
      addComponent(engine)(entity, components.AvatarShape.componentId);
    });

    it('should start as an NPC in the base outfit', () => {
      expect(components.AvatarShape.get(entity)).toMatchObject({
        name: 'NPC',
        wearables: getBaseOutfitUrns(DEFAULT_BODY_SHAPE),
      });
    });
  });
});
