// What a player does to a user interface, said by the engine: `interaction` with the scene no
// longer playing the player. The engine in the tests (`tests/input.rs`) sends the pointer results
// of presses on the buttons and of the pointer crossing the box, and the `UiInputResult` and
// `UiDropdownResult` of typing and choosing, each at a tick of its own.
//
// The entities are numbered in the order they are made, children before their parents, from
// 512: the input is 512, the dropdown 513, the button with state 514, the plain button 515 and
// the box 516.
import ReactEcs, { Button, Dropdown, Input, Label, ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs'
import { clock } from '../clock'

let typed = 'start'
let submitted = ''
let chosen = 0
let released = 0
let over = false

function Counting() {
  const [pressed, setPressed] = ReactEcs.useState(0)
  return (
    <Button
      value={`pressed ${pressed}`}
      onMouseDown={() => {
        console.log(`t${clock.t} pressed ${pressed + 1}`)
        setPressed(pressed + 1)
      }}
    />
  )
}

function Ui() {
  const t = clock.t
  return (
    <UiEntity uiTransform={{ width: '100%', height: '100%', flexDirection: 'column' }}>
      <Input
        placeholder="type"
        disabled={false}
        value={t === 20 ? 'set for a tick' : typed}
        onChange={(value) => {
          console.log(`t${clock.t} typed ${value}`)
          typed = value
        }}
        onSubmit={(value) => {
          console.log(`t${clock.t} submitted ${value}`)
          submitted = value
        }}
      />
      <Dropdown
        options={['one', 'two', 'three']}
        selectedIndex={chosen}
        onChange={(index) => {
          console.log(`t${clock.t} chose ${index}`)
          chosen = index
        }}
      />
      <Counting />
      <Button
        value="press"
        onMouseDown={t % 8 < 6 ? () => console.log(`t${clock.t} down on the plain button`) : undefined}
        onMouseUp={
          t < 12
            ? undefined
            : () => {
                released += 1
                console.log(`t${clock.t} released ${released}`)
              }
        }
      />
      <UiEntity
        uiTransform={{ width: 40, height: 40 }}
        uiBackground={{ color: over ? { r: 1, g: 0, b: 0, a: 1 } : { r: 0, g: 0, b: 1, a: 1 } }}
        onMouseEnter={() => {
          over = true
          console.log(`t${clock.t} entered`)
        }}
        onMouseLeave={() => {
          over = false
          console.log(`t${clock.t} left`)
        }}
      />
      <Label value={`typed ${typed}, submitted ${submitted}, chosen ${chosen}, released ${released}`} />
    </UiEntity>
  )
}

export function inputUi() {
  ReactEcsRenderer.setUiRenderer(Ui)
}
