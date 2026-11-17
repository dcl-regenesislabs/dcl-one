// A transport for peers given to the engine as this module loads, which is before the SDK
// gives the engine its own: `index.ts` loads this ahead of everything else. A scene that
// imports the SDK's code for peers (`@dcl/sdk/network`) has that SDK's transport for peers in
// that place. The engine then waits for this transport's send before it sends the engine's own.
//
// It is of the kind the SDK's own is, with its filter, and is waited for as that one is. What
// it does once it has been waited for is a case's to say (`peers.ts`).
import { engine } from '@dcl/sdk/ecs'
import { syncFilter } from '@dcl/sdk/network/filter'
import { whileSending } from './peers'

engine.addTransport({
  type: 'network',
  filter: syncFilter(engine) as (message: any) => boolean,
  send: async () => {
    await null
    whileSending.changes?.()
  }
})
