// Benchmark of the key binding lookups: `bindingsForAction`, the conflict checks of one Settings render, and a render
// of the key bindings tab. `vitest run` does not read this file. Run in library/ui:
//   pnpm exec vitest bench --run --project hud apps/hud/test/bindingLabels.bench.ts
import { createElement } from 'react'
import { render, type RenderResult } from '@testing-library/react'
import { bench, describe } from 'vitest'
import type { ActionWire, BindingEntry } from '@explorer-core/engine/protocol'
import { bindingsForAction, setBindingsSnapshot, type BindingsSnapshot } from '../lib/bindingLabels'
import { KeyBindingsTab, conflictsFor } from '../features/settings/KeyBindingsTab'
import type { BindingsState } from '../features/session/useEngineSession'

// A copy of the actions that the key bindings tab lists: `ALL_LISTED` of `KeyBindingsTab.tsx` is not an export.
const SCENE =
  'IaForward IaBackward IaLeft IaRight IaJump IaWalk IaModifier IaPointer IaPrimary IaSecondary IaAction3 IaAction4 IaAction5 IaAction6'
const SYSTEM =
  'PointAt Microphone Map Places Events Communities Backpack Gallery Settings Friends ChatPanel Chat HideUi HideNames Cancel Emote CameraLock CameraUp CameraDown CameraLeft CameraRight CameraZoomIn CameraZoomOut CameraSwitchLevel CameraSwapShoulder RollLeft RollRight PointerUp PointerDown PointerLeft PointerRight ScrollUp ScrollDown ScrollLeft ScrollRight PhotoMode TakePhoto PhotoCameraUp PhotoCameraDown PhotoTiltLeft PhotoTiltRight'
const LISTED: ActionWire[] = [
  ...SCENE.split(' ').map((name) => ({ Scene: name })),
  ...SYSTEM.split(' ').map((name) => ({ System: name }))
]
const UNLISTED: ActionWire[] = Array.from({ length: 10 }, (_, index) => ({ System: `Unlisted${index}` }))

// 65 entries: the 55 listed actions, then 10 actions that the tab does not list. Each action has a key of its own;
// every second action also has an input that it shares with a neighbour, so some checks find a conflict.
const TABLE: BindingEntry[] = [...LISTED, ...UNLISTED].map((action, index) => [
  action,
  index % 2 === 0 ? [`Key${index}`, `Gamepad ${index >> 2}`] : [`Key${index}`]
])
const LOOKUPS = TABLE.filter((_, index) => index % 2 === 0)
  .slice(0, 32)
  .map(([action]) => action)
const TIMED_FIRST_USES = 2000
const SPARES = 50

function lookups(bindings: BindingEntry[]): number {
  const snap: BindingsSnapshot = { bindings, defaults: [], layout: null }
  let found = 0
  for (const action of LOOKUPS) found += bindingsForAction(snap, action).length
  return found
}

const LISTED_ROWS = TABLE.slice(0, LISTED.length)

/** The conflict checks of one render of the tab: every input of every listed action. */
function conflictChecks(bindings: BindingEntry[]): number {
  let found = 0
  for (const [action, inputs] of LISTED_ROWS) {
    for (const input of inputs) found += conflictsFor(bindings, [], action, input).length
  }
  return found
}

// Each call gets a table that no call has read before. The copies are made outside the timed calls, with spares: the
// runner calls the function a few more times than the timed count.
function onFirstUse(work: (bindings: BindingEntry[]) => number): [() => void, Parameters<typeof bench>[2]] {
  let unread: BindingEntry[][] = []
  return [
    () => {
      const fresh = unread.pop()
      if (!fresh) throw new Error('no unread table left')
      work(fresh)
    },
    {
      time: 0,
      iterations: TIMED_FIRST_USES,
      warmupTime: 0,
      warmupIterations: TIMED_FIRST_USES,
      setup: () => {
        unread = Array.from({ length: TIMED_FIRST_USES + SPARES }, () => [...TABLE])
      }
    }
  ]
}

describe('bindingsForAction, 32 lookups on a table of 65 entries', () => {
  bench('later uses of the table', () => {
    lookups(TABLE)
  })
  bench('first use of the table', ...onFirstUse(lookups))
})

describe('conflictsFor, the checks of one Settings render on a table of 65 entries', () => {
  bench('later uses of the table', () => {
    conflictChecks(TABLE)
  })
  bench('first use of the table', ...onFirstUse(conflictChecks))
})

describe('KeyBindingsTab', () => {
  const bindings: BindingsState = {
    list: TABLE,
    set: () => {},
    reset: () => {},
    capture: () => ({ input: new Promise<string>(() => {}), cancel: () => {} })
  }
  let view: RenderResult | undefined

  bench(
    'render with a table of 65 entries',
    () => {
      view!.rerender(createElement(KeyBindingsTab, { bindings }))
    },
    {
      setup: () => {
        setBindingsSnapshot(TABLE)
        view ??= render(createElement(KeyBindingsTab, { bindings }))
      },
      teardown: (_task, mode) => {
        if (mode === 'run') view?.unmount()
      }
    }
  )
})
