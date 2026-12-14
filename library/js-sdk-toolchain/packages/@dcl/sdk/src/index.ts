/** @alpha THIS FILE INITIALIZES THE DECENTRALAND RUNTIME. WILL CHANGE SOON */
import type { NativeCore } from '@dcl/ecs'
import { Composite, engine, setCompositeProvider, TouchScreenControls } from '@dcl/ecs'
import * as engineApi from '~system/EngineApi'
import { crdtGetState, crdtSendToRenderer, sendBatch } from '~system/EngineApi'
import { createRendererTransport } from './internal/transports/rendererTransport'
import { pollEvents } from './observables'
import { compositeProvider } from './composite-provider'

// Attach CRDT transport
// @internal
// `ecs` is there only on a host with a native core
export const rendererTransport = createRendererTransport({
  crdtSendToRenderer,
  ecs: (engineApi as { ecs?: NativeCore }).ecs
})
engine.addTransport(rendererTransport)

// Register composite provider at module-load (pre-seal); also registers any provider.schemas on the engine.
setCompositeProvider(engine, compositeProvider)

export async function onUpdate(deltaTime: number) {
  engine.seal()
  await engine.update(deltaTime)
  await pollEvents(sendBatch)
}

/**
 * @internal
 * Function that is called before the first update and after the evaluation of the code.
 */
export async function onStart() {
  const response = await crdtGetState({ data: new Uint8Array() })

  // when this condition is true something like `main.crdt` was pre-loaded from the runtime, we don't need to instance the main.composite
  if (!response.hasEntities) {
    const mainComposite = compositeProvider.getCompositeOrNull('main.composite')
    if (mainComposite) {
      try {
        Composite.instance(engine, mainComposite, compositeProvider)
      } catch (err) {
        console.log(`Warning: main.composite couldn't be instanced.`)
        console.error(err)
      }
    }
  }

  if (!!rendererTransport.onmessage) {
    if (response && response.data && response.data.length) {
      for (const byteArray of response.data) {
        rendererTransport.onmessage(byteArray)
      }
    }
  }

  // Scenes start with the default on-screen button set unless they already chose their buttons
  // (a visibility helper ran, or the value lists a button); hideJoystick() or setMainAction()
  // alone do not count. This must stay after the composite is instanced and before the first
  // update: a value authored in main.composite is already set here, and one preloaded through the
  // transport replaces this still-unsent write.
  // applyDefaultIfUnset is @internal, so it is stripped from the @dcl/ecs typings.
  ;(TouchScreenControls as typeof TouchScreenControls & { applyDefaultIfUnset(): void }).applyDefaultIfUnset()
}
