import { describe, it, expect, afterEach } from 'vitest'
import type { BindingEntry } from '@explorer-core/engine/protocol'
import {
  bindingsForAction,
  keyHintFor,
  setBindingsSnapshot,
  type BindingsSnapshot
} from '../lib/bindingLabels'
import { applyCapture, conflictsFor } from '../features/settings/KeyBindingsTab'

afterEach(() => setBindingsSnapshot([]))

describe('bindingsForAction and keyHintFor', () => {
  it('indexes both System and Scene variants on arbitrary snapshots without collision', () => {
    const snap: BindingsSnapshot = {
      bindings: [
        [{ System: 'Map' }, ['KeyM']],
        [{ Scene: 'IaPrimary' }, ['KeyE', 'Mouse Left']],
        [{ Scene: 'IaPointer' }, ['Mouse Left']],
        [{ System: 'SharedName' }, ['KeyA']],
        [{ Scene: 'SharedName' }, ['KeyB']]
      ],
      defaults: [],
      layout: null
    }

    expect(bindingsForAction(snap, { System: 'Map' })).toEqual(['KeyM'])
    expect(bindingsForAction(snap, { Scene: 'IaPrimary' })).toEqual(['KeyE', 'Mouse Left'])
    expect(bindingsForAction(snap, { Scene: 'IaPointer' })).toEqual(['Mouse Left'])
    expect(bindingsForAction(snap, { System: 'SharedName' })).toEqual(['KeyA'])
    expect(bindingsForAction(snap, { Scene: 'SharedName' })).toEqual(['KeyB'])
    expect(bindingsForAction(snap, { System: 'Missing' })).toEqual([])
    expect(bindingsForAction(snap, { Scene: 'Missing' })).toEqual([])

    expect(keyHintFor(snap, 'Map')).toBe('M')
    expect(keyHintFor(snap, { Scene: 'IaPrimary' })).toBe('E')
    expect(keyHintFor(snap, { Scene: 'IaPointer' })).toBeUndefined()
  })

  it('preserves first-match semantics when duplicate action rows appear in a snapshot', () => {
    const snap: BindingsSnapshot = {
      bindings: [
        [{ Scene: 'IaJump' }, ['Space']],
        [{ Scene: 'IaJump' }, ['KeyJ']],
        [{ System: 'Map' }, ['KeyM']],
        [{ System: 'Map' }, ['KeyN']]
      ],
      defaults: [],
      layout: null
    }

    expect(bindingsForAction(snap, { Scene: 'IaJump' })).toEqual(['Space'])
    expect(bindingsForAction(snap, { System: 'Map' })).toEqual(['KeyM'])
  })

  it('reflects updated snapshots independently across distinct array instances', () => {
    const snapA: BindingsSnapshot = { bindings: [[{ Scene: 'IaForward' }, ['KeyW']]], defaults: [], layout: null }
    const snapB: BindingsSnapshot = { bindings: [[{ Scene: 'IaForward' }, ['ArrowUp']]], defaults: [], layout: null }

    expect(bindingsForAction(snapA, { Scene: 'IaForward' })).toEqual(['KeyW'])
    expect(bindingsForAction(snapB, { Scene: 'IaForward' })).toEqual(['ArrowUp'])
    expect(bindingsForAction(snapA, { Scene: 'IaForward' })).toEqual(['KeyW'])
  })
})

describe('conflictsFor', () => {
  // The engine's default pairs of quick emotes and scene actions (`InputMap::default()`)
  const DEFAULTS: BindingEntry[] = [
    ...[1, 2, 3, 4].map((n): BindingEntry => [{ Scene: `IaAction${n + 2}` }, [`Digit${n}`]]),
    ...[1, 2, 3, 4].map((n): BindingEntry => [{ System: `QuickEmote${n}` }, [`Numpad${n}`, `Digit${n}`]])
  ]

  it('detects conflicts across both Scene and System actions in listed order and excludes self', () => {
    const table: BindingEntry[] = [
      [{ Scene: 'IaForward' }, ['KeyW']],
      [{ Scene: 'IaJump' }, ['KeyW', 'Space']],
      [{ System: 'Map' }, ['KeyW']],
      [{ System: 'Places' }, ['KeyP']]
    ]

    expect(conflictsFor(table, DEFAULTS, { Scene: 'IaForward' }, 'KeyW')).toEqual(['Jump', 'Map'])
    expect(conflictsFor(table, DEFAULTS, { Scene: 'IaJump' }, 'KeyW')).toEqual(['Move Forward', 'Map'])
    expect(conflictsFor(table, DEFAULTS, { System: 'Map' }, 'KeyW')).toEqual(['Move Forward', 'Jump'])
    expect(conflictsFor(table, DEFAULTS, { Scene: 'IaJump' }, 'Space')).toEqual([])
    expect(conflictsFor(table, DEFAULTS, { System: 'Places' }, 'KeyP')).toEqual([])
  })

  it('exempts Scroll context actions from both reporting and being reported as conflicts', () => {
    const table: BindingEntry[] = [
      [{ System: 'ScrollUp' }, ['MouseWheel Up', 'KeyU']],
      [{ System: 'ScrollDown' }, ['MouseWheel Down']],
      [{ System: 'CameraZoomIn' }, ['MouseWheel Up', 'KeyU']],
      [{ System: 'Map' }, ['KeyU']]
    ]

    expect(conflictsFor(table, DEFAULTS, { System: 'ScrollUp' }, 'MouseWheel Up')).toEqual([])
    expect(conflictsFor(table, DEFAULTS, { System: 'ScrollUp' }, 'KeyU')).toEqual([])
    expect(conflictsFor(table, DEFAULTS, { System: 'CameraZoomIn' }, 'MouseWheel Up')).toEqual([])
    expect(conflictsFor(table, DEFAULTS, { System: 'CameraZoomIn' }, 'KeyU')).toEqual(['Map'])
    expect(conflictsFor(table, DEFAULTS, { System: 'Map' }, 'KeyU')).toEqual(['Camera Zoom In'])
  })

  it('a quick emote shares its default digit with the scene action that holds it, without a warning', () => {
    const table: BindingEntry[] = [
      [{ Scene: 'IaAction3' }, ['Digit1']],
      [{ Scene: 'IaAction6' }, ['Digit4']],
      [{ System: 'QuickEmote1' }, ['Numpad1', 'Digit1']],
      [{ System: 'QuickEmote4' }, ['Numpad4', 'Digit4']]
    ]

    expect(conflictsFor(table, DEFAULTS, { System: 'QuickEmote1' }, 'Digit1')).toEqual([])
    expect(conflictsFor(table, DEFAULTS, { Scene: 'IaAction3' }, 'Digit1')).toEqual([])
    expect(conflictsFor(table, DEFAULTS, { System: 'QuickEmote4' }, 'Digit4')).toEqual([])
    expect(conflictsFor(table, DEFAULTS, { Scene: 'IaAction6' }, 'Digit4')).toEqual([])
  })

  it("lets through only the pairs the engine's default table makes", () => {
    const table: BindingEntry[] = [
      [{ Scene: 'IaAction3' }, ['Digit1']],
      [{ System: 'QuickEmote1' }, ['Numpad1', 'Digit1']]
    ]
    const otherDefaults: BindingEntry[] = [
      [{ Scene: 'IaAction3' }, ['Digit9']],
      [{ System: 'QuickEmote1' }, ['Numpad1', 'Digit9']]
    ]

    expect(conflictsFor(table, otherDefaults, { System: 'QuickEmote1' }, 'Digit1')).toEqual(['Action 3'])
    expect(conflictsFor(table, otherDefaults, { Scene: 'IaAction3' }, 'Digit1')).toEqual(['Quick Emote 1'])
  })

  it('a quick emote on any other shared input is a conflict', () => {
    const table: BindingEntry[] = [
      // a scene action moved onto a quick emote's digit
      [{ Scene: 'IaPrimary' }, ['Digit2']],
      [{ System: 'QuickEmote2' }, ['Numpad2', 'Digit2']],
      // a quick emote moved onto another slot's default pair, and onto a scene action's own key
      [{ Scene: 'IaAction5' }, ['Digit3']],
      [{ Scene: 'IaSecondary' }, ['KeyF']],
      [{ System: 'QuickEmote7' }, ['Digit3', 'KeyF']],
      // two system actions
      [{ System: 'QuickEmote5' }, ['Numpad5', 'Digit5']],
      [{ System: 'Map' }, ['Digit5']]
    ]

    expect(conflictsFor(table, DEFAULTS, { System: 'QuickEmote2' }, 'Digit2')).toEqual(['Primary Action'])
    expect(conflictsFor(table, DEFAULTS, { Scene: 'IaPrimary' }, 'Digit2')).toEqual(['Quick Emote 2'])
    expect(conflictsFor(table, DEFAULTS, { System: 'QuickEmote7' }, 'Digit3')).toEqual(['Action 5'])
    expect(conflictsFor(table, DEFAULTS, { Scene: 'IaAction5' }, 'Digit3')).toEqual(['Quick Emote 7'])
    expect(conflictsFor(table, DEFAULTS, { System: 'QuickEmote7' }, 'KeyF')).toEqual(['Secondary Action'])
    expect(conflictsFor(table, DEFAULTS, { System: 'QuickEmote5' }, 'Digit5')).toEqual(['Map'])
    expect(conflictsFor(table, DEFAULTS, { System: 'Map' }, 'Digit5')).toEqual(['Quick Emote 5'])
  })

  it('ignores unlisted actions and deduplicates repeated inputs on the same action', () => {
    const table: BindingEntry[] = [
      [{ Scene: 'IaAny' }, ['KeyE']],
      [{ System: 'InternalOnly' }, ['KeyE']],
      [{ Scene: 'IaPrimary' }, ['KeyE', 'KeyE']],
      [{ System: 'Events' }, ['KeyE']]
    ]

    expect(conflictsFor(table, DEFAULTS, { Scene: 'IaPrimary' }, 'KeyE')).toEqual(['Events'])
    expect(conflictsFor(table, DEFAULTS, { System: 'Events' }, 'KeyE')).toEqual(['Primary Action'])
  })

  it('uses the first matching table row for an action when duplicates exist', () => {
    const table: BindingEntry[] = [
      [{ System: 'Map' }, ['KeyM']],
      [{ System: 'Map' }, ['KeyX']],
      [{ Scene: 'IaJump' }, ['Space']],
      [{ Scene: 'IaJump' }, ['KeyX']],
      [{ System: 'Places' }, ['KeyX']]
    ]

    expect(conflictsFor(table, DEFAULTS, { System: 'Places' }, 'KeyX')).toEqual([])
  })

  it('reads the table of the call after a rebind makes a new table', () => {
    const table: BindingEntry[] = [
      [{ System: 'Map' }, ['KeyM']],
      [{ System: 'Places' }, ['KeyM']],
      [{ System: 'Events' }, ['KeyE']]
    ]
    expect(conflictsFor(table, DEFAULTS, { System: 'Map' }, 'KeyM')).toEqual(['Places'])

    // The player gives Places the key of Events.
    const rebound = applyCapture(table, { System: 'Places' }, 0, 'KeyE')
    expect(rebound).not.toBe(table)
    expect(conflictsFor(rebound, DEFAULTS, { System: 'Map' }, 'KeyM')).toEqual([])
    expect(conflictsFor(rebound, DEFAULTS, { System: 'Events' }, 'KeyE')).toEqual(['Places'])
    // The table from before the rebind keeps its answers.
    expect(conflictsFor(table, DEFAULTS, { System: 'Map' }, 'KeyM')).toEqual(['Places'])
    expect(conflictsFor(table, DEFAULTS, { System: 'Events' }, 'KeyE')).toEqual([])
  })

  it('keeps System and Scene action namespaces distinct during conflict indexing', () => {
    const table: BindingEntry[] = [
      [{ Scene: 'Map' }, ['KeyM']],
      [{ System: 'Map' }, ['KeyK']],
      [{ System: 'IaForward' }, ['KeyK']],
      [{ Scene: 'IaForward' }, ['KeyW']],
      [{ System: 'Places' }, ['KeyK']]
    ]

    expect(conflictsFor(table, DEFAULTS, { System: 'Map' }, 'KeyK')).toEqual(['Places'])
    expect(conflictsFor(table, DEFAULTS, { System: 'Places' }, 'KeyK')).toEqual(['Map'])
    expect(conflictsFor(table, DEFAULTS, { Scene: 'IaForward' }, 'KeyW')).toEqual([])
    expect(conflictsFor(table, DEFAULTS, { System: 'Map' }, 'KeyM')).toEqual([])
  })
})
