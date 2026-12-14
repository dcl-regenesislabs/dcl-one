import type {
  Entity,
  IEngine,
  LastWriteWinElementSetComponentDefinition,
  Vector3Type,
} from '@dcl/ecs';
import { COMPONENTS_WITH_ID, ComponentName } from '@dcl/asset-packs';
import type { PlaceholderComponent, ScriptComponent } from '@dcl/asset-packs';
import { CoreComponents } from '../components/types';
import { getScriptParams } from '../script-params';
import { isTriggerAreaScript, triggerAreaPlaceholderSrc } from '../script-params/trigger-area';
import { getInitialValue } from './add-component';
import { getEntityScale, isAreaComponent, syncAreaWithScale } from './area-size';

type Resettable = {
  id?: number;
  area?: Vector3Type;
  parent?: Entity;
  scale?: Vector3Type;
  src?: string;
};

// Resetting these must not take the model away: removing it is what Remove does.
const KEEPS_MODEL: readonly string[] = [CoreComponents.GLTF_CONTAINER, ComponentName.PLACEHOLDER];

// Triggers on other entities point at actions and states by name, so emptying these lists
// would break them without warning.
const NOT_RESETTABLE: readonly string[] = [
  ComponentName.ACTIONS,
  ComponentName.TRIGGERS,
  ComponentName.STATES,
];

export function isResettable(componentName: string): boolean {
  return !NOT_RESETTABLE.includes(componentName);
}

/**
 * Returns a component to the values it has right after "Add Component". What ties the
 * entity to the rest of the scene stays: the id other items reference it by, a Transform's
 * parent, and the model of a GltfContainer or Placeholder. A Script is reset with
 * `resetScript`, which needs the sources.
 */
export function resetComponent(engine: IEngine) {
  return function resetComponent<T>(
    entity: Entity,
    component: LastWriteWinElementSetComponentDefinition<T>,
  ) {
    const lww = component as unknown as LastWriteWinElementSetComponentDefinition<Resettable>;
    if (!isResettable(lww.componentName) || lww.componentName === ComponentName.SCRIPT) return;
    const current = lww.getOrNull(entity);
    if (current === null) return;
    const { id, parent, src } = current;

    const value = lww.createOrReplace(
      entity,
      getInitialValue(lww.componentName, entity) as Resettable,
    );

    if (COMPONENTS_WITH_ID.includes(lww.componentName)) {
      value.id = id;
    }
    if (KEEPS_MODEL.includes(lww.componentName)) {
      value.src = src;
    }
    if (isAreaComponent(lww.componentName) && !value.area) {
      value.area = getEntityScale(engine, entity);
    }
    if (lww.componentName === CoreComponents.TRANSFORM) {
      value.parent = parent;
      // Area components mirror the scale, as on every other Transform write.
      if (value.scale) syncAreaWithScale(engine, entity, value.scale);
    }
  };
}

/**
 * Returns every script on the entities to the parameter values its source declares. The
 * scripts themselves stay. `sources` maps each script path to its source text. Every
 * script is read before anything is written, so a missing or unparsable source throws
 * and leaves all the entities as they were.
 */
export function resetScript(engine: IEngine) {
  return function resetScript(entities: readonly Entity[], sources: ReadonlyMap<string, string>) {
    const Script = engine.getComponent(ComponentName.SCRIPT) as ScriptComponent;
    const Placeholder = engine.getComponent(ComponentName.PLACEHOLDER) as PlaceholderComponent;

    const layouts = new Map<string, string>();
    const layoutOf = (path: string) => {
      const cached = layouts.get(path);
      if (cached !== undefined) return cached;
      const source = sources.get(path);
      if (source === undefined) throw new Error(`No source for script "${path}"`);
      // A parse error comes with the parameters read before it; writing those would drop the rest.
      const { params, actions, events, error } = getScriptParams(source);
      if (error) throw new Error(`Cannot read the parameters of "${path}": ${error}`);
      const layout = JSON.stringify({ params, actions, events });
      layouts.set(path, layout);
      return layout;
    };

    const resets = entities.flatMap(entity => {
      const current = Script.getOrNull(entity);
      if (current === null) return [];
      const value = current.value.map(script => ({ ...script, layout: layoutOf(script.path) }));
      return [{ entity, value }];
    });

    for (const { entity, value } of resets) {
      Script.createOrReplace(entity, { value });

      const triggerArea = value.find(script => isTriggerAreaScript(script.path));
      const placeholder = triggerArea && Placeholder.getMutableOrNull(entity);
      if (triggerArea && placeholder) {
        const shape = JSON.parse(triggerArea.layout).params.shape?.value;
        placeholder.src = triggerAreaPlaceholderSrc(placeholder.src, shape);
      }
    }
  };
}

export default resetComponent;
