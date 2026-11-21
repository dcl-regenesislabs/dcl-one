// User interfaces for comparing what a scene sends the engine in the guest and in V8. Each
// case is a function of the tick count alone, so two runs of it send the same things tick for
// tick. `case` in `scene.json` picks one.
import { engine } from '@dcl/sdk/ecs'
import { readFile } from '~system/Runtime'
import { BEFORE_UI, asked, clock } from './clock'
import { mount } from './cases/mount'
import { keyed } from './cases/keyed'
import { unkeyed } from './cases/unkeyed'
import { conditional } from './cases/conditional'
import { props } from './cases/props'
import { listeners } from './cases/listeners'
import { inputs } from './cases/inputs'
import { hooks } from './cases/hooks'
import { hooksFromReact } from './cases/hooks-from-react'
import { renderers } from './cases/renderers'
import { systems } from './cases/systems'
import { raw } from './cases/raw'
import { interaction } from './cases/interaction'
import { sweepTransform } from './cases/sweep-transform'
import { sweepBackground } from './cases/sweep-background'
import { sweepText } from './cases/sweep-text'
import { sweepInputs } from './cases/sweep-inputs'
import { sweepAreas } from './cases/sweep-areas'
import { sweepLeftToTheSdk, unknownTextureMode } from './cases/sweep-left-to-the-sdk'
import { pointerCallbacks } from './cases/pointer-callbacks'
import { pointerRegistrations } from './cases/pointer-registrations'
import { inputPolling } from './cases/input-polling'
import { inputUi } from './cases/input-ui'
import { inputOddValues } from './cases/input-odd-values'
import { inputFlood } from './cases/input-flood'
import { inputTwoSystems } from './cases/input-two-systems'
import { tweenOne } from './cases/tween-one'
import { tweenChanged } from './cases/tween-changed'
import { tweenSequences } from './cases/tween-sequences'
import { tweenOrder } from './cases/tween-order'
import { tweenRemoved } from './cases/tween-removed'
import { tweenMany } from './cases/tween-many'
import { tweenOddEntities, tweenOddFraction, tweenOddValues } from './cases/tween-odd-values'
import { oddValuesSent } from './cases/odd-values-sent'
import { benchInput, benchTweens } from './cases/bench'
import { tweenTwoSystems } from './cases/tween-two-systems'
import { tweenYoyoThrows } from './cases/tween-yoyo-throws'
import { tweenStaleReference } from './cases/tween-stale-reference'
import { storeOrder } from './cases/store-order'
import { storeLoops } from './cases/store-loops'
import { storeQueries } from './cases/store-queries'
import { storeByName } from './cases/store-by-name'
import { storeOddKeys } from './cases/store-odd-keys'
import { storeErrors, storeValues } from './cases/store-values'
import { storeGetter } from './cases/store-getter'
import { storeBeforeCore } from './cases/store-before-core'
import { storeReceived } from './cases/store-received'
import { differences } from './cases/differences'
import { unsupported } from './cases/unsupported'
import { storeChurn } from './cases/store-churn'
import { storeDiffers } from './cases/store-differs'
import { storeReuse, storeReuseDiffers } from './cases/store-reuse'
import { receiveCommon, receiveDealt } from './cases/receive-common'
import { decode, decodeDiffers } from './cases/decode'
import { notText } from './cases/not-text'
import { notTextUi } from './cases/not-text-ui'
import { touched } from './cases/touched'
import { sendShared } from './cases/send-shared'
import { authoritative } from './cases/authoritative'
import { changedByACallback } from './cases/changed-by-a-callback'
// (last: loading it gives the engine its transport, which the other cases are loaded before)
import { storeWhich } from './cases/store-which'

const cases: Record<string, () => void> = {
  mount,
  keyed,
  unkeyed,
  conditional,
  props,
  listeners,
  inputs,
  hooks,
  'hooks-from-react': hooksFromReact,
  renderers,
  systems,
  raw,
  interaction,
  'sweep-transform': sweepTransform,
  'sweep-background': sweepBackground,
  'sweep-text': sweepText,
  'sweep-inputs': sweepInputs,
  'sweep-areas': sweepAreas,
  'sweep-left-to-the-sdk': sweepLeftToTheSdk,
  'unknown-texture-mode': unknownTextureMode,
  'pointer-callbacks': pointerCallbacks,
  'pointer-registrations': pointerRegistrations,
  'input-polling': inputPolling,
  'input-ui': inputUi,
  'input-odd-values': inputOddValues,
  'input-flood': inputFlood,
  'input-two-systems': inputTwoSystems,
  'tween-one': tweenOne,
  'tween-changed': tweenChanged,
  'tween-sequences': tweenSequences,
  'tween-order': tweenOrder,
  'tween-removed': tweenRemoved,
  'tween-many': tweenMany,
  'tween-odd-values': tweenOddValues,
  'tween-odd-entities': tweenOddEntities,
  'tween-odd-fraction': tweenOddFraction,
  'tween-two-systems': tweenTwoSystems,
  'tween-yoyo-throws': tweenYoyoThrows,
  // a known difference, like those of `differences`: held to what it says, not compared
  'tween-stale-reference': tweenStaleReference,
  'store-order': storeOrder,
  'store-loops': storeLoops,
  'store-queries': storeQueries,
  'store-by-name': storeByName,
  'store-odd-keys': storeOddKeys,
  'store-values': storeValues,
  'store-errors': storeErrors,
  'store-getter': storeGetter,
  'store-before-core': storeBeforeCore,
  'store-received': storeReceived,
  'store-reuse': storeReuse,
  'receive-common': receiveCommon,
  'send-shared': sendShared,
  // held to what they say in the guest, not compared
  'store-which': storeWhich,
  'store-churn': storeChurn,
  'receive-dealt': receiveDealt,
  // known differences, like those of `differences`: held to what they say, not compared
  'differs: stores': storeDiffers,
  'differs: reuse': storeReuseDiffers,
  // loads for timing, not compared
  'bench-tweens': benchTweens,
  'bench-input': benchInput,
  unsupported,
  ...differences,
  ...oddValuesSent,
  ...decode,
  ...decodeDiffers,
  ...notText,
  ...touched,
  ...authoritative,
  'changed-by-a-callback': changedByACallback,
  'differs: not text in the ui': notTextUi
}

export async function main() {
  const file = await readFile({ fileName: 'scene.json' })
  const scene = JSON.parse(String.fromCharCode(...file.content))
  const name: string = scene.case
  asked.values = scene.values
  asked.readOnly = scene.readOnly
  const start = cases[name]
  if (!start) throw new Error(`no case called ${name}`)
  // ahead of the user interface's system: the greater number runs sooner
  engine.addSystem(() => {
    clock.t += 1
  }, BEFORE_UI)
  start()
}
