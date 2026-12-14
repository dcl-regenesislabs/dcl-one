// What a player does. The engine in the tests cannot say it at a tick of its choosing, so the
// scene plays the player: a system writes the components the engine would, a value typed into
// the input, a choice made in the dropdown and a press on the button. The SDK tells a scene's
// callbacks of a component the scene wrote as it does of one that arrived.
//
// The scene shows each back. For the input that is the echo an input must not be sent: its
// `value` is what the engine reported until the scene sets one of its own.
//
// The entities are numbered in the order they are made, children before their parents, from
// 512: the input is 512, the dropdown 513 and the button 514.
import {
  Entity,
  InputAction,
  PointerEventType,
  PointerEventsResult,
  UiDropdownResult,
  UiInputResult,
  engine
} from '@dcl/sdk/ecs'
import ReactEcs, { Button, Dropdown, Input, Label, ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs'
import { BEFORE_UI, clock } from '../clock'

const INPUT = 512 as Entity
const DROPDOWN = 513 as Entity
const BUTTON = 514 as Entity

let typed = 'start'
let submitted = ''
let chosen = 0
let pressed = 0

function Ui() {
  const t = clock.t
  return (
    <UiEntity uiTransform={{ width: '100%', height: '100%', flexDirection: 'column' }}>
      <Input
        placeholder="type"
        disabled={false}
        value={t === 14 ? 'set for a tick' : typed}
        onChange={(value) => {
          console.log(`typed ${value}`)
          typed = value
        }}
        onSubmit={(value) => {
          console.log(`submitted ${value}`)
          submitted = value
        }}
      />
      <Dropdown
        options={['one', 'two', 'three']}
        selectedIndex={chosen}
        onChange={(index) => {
          console.log(`chose ${index}`)
          chosen = index
        }}
      />
      <Button
        value="press"
        onMouseDown={() => {
          pressed += 1
          console.log(`pressed ${pressed}`)
        }}
        onMouseUp={t < 12 ? undefined : () => console.log('released')}
      />
      <Label value={`typed ${typed}, submitted ${submitted}, chosen ${chosen}, pressed ${pressed}`} />
    </UiEntity>
  )
}

function press(state: PointerEventType, timestamp: number) {
  PointerEventsResult.addValue(BUTTON, {
    button: InputAction.IA_POINTER,
    state,
    timestamp,
    tickNumber: clock.t,
    hit: undefined,
    analog: undefined
  })
}

export function interaction() {
  ReactEcsRenderer.setUiRenderer(Ui)
  engine.addSystem(() => {
    switch (clock.t) {
      case 3:
        UiInputResult.createOrReplace(INPUT, { value: 'a' })
        break
      case 4:
        UiInputResult.createOrReplace(INPUT, { value: 'ab' })
        UiDropdownResult.createOrReplace(DROPDOWN, { value: 2 })
        break
      case 6:
        press(PointerEventType.PET_DOWN, 1)
        break
      case 7:
        UiInputResult.createOrReplace(INPUT, { value: 'abc', isSubmit: true })
        break
      case 10:
        // the scene's own value, which the engine has to be told
        typed = 'cleared by the scene'
        break
      case 13:
        press(PointerEventType.PET_DOWN, 2)
        press(PointerEventType.PET_UP, 3)
        break
      case 16:
        UiInputResult.createOrReplace(INPUT, { value: 'cleared by the scene!' })
        UiDropdownResult.createOrReplace(DROPDOWN, { value: 0 })
        break
    }
  }, BEFORE_UI - 1)
}
