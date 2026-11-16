// A user interface of a chosen size, for timing react-ecs: `rows` rows, each a panel holding a
// swatch, a label and a button (four UI entities), of which the first `changing` show a number
// that changes every tick and the rest never change. Both come from `ui` in `scene.json`.
import { Color4 } from '@dcl/sdk/math'
import ReactEcs, { Button, Label, ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs'
import { engine } from '@dcl/sdk/ecs'
import { readFile } from '~system/Runtime'

let rows = 0
let changing = 0
let tick = 0
let pressed = -1

function Row(props: { key?: number; index: number; value: number }) {
  return (
    <UiEntity
      uiTransform={{ width: 300, height: 24, flexDirection: 'row', alignItems: 'center', margin: { bottom: 2 } }}
      uiBackground={{ color: Color4.create(0.1, 0.1, 0.1, 0.8) }}
    >
      <UiEntity
        uiTransform={{ width: 20, height: 20 }}
        uiBackground={{ color: props.index % 2 ? Color4.Red() : Color4.Blue() }}
      />
      <Label value={`row ${props.index}: ${props.value}`} fontSize={14} uiTransform={{ width: 200, height: 20 }} />
      <Button
        value={pressed === props.index ? 'went' : 'go'}
        variant="primary"
        uiTransform={{ width: 60, height: 20 }}
        onMouseDown={() => {
          pressed = props.index
        }}
      />
    </UiEntity>
  )
}

function Ui() {
  const list = []
  for (let index = 0; index < rows; index++) {
    list.push(<Row key={index} index={index} value={index < changing ? tick : 0} />)
  }
  return (
    <UiEntity uiTransform={{ width: '100%', height: '100%', flexDirection: 'column', flexWrap: 'wrap' }}>
      {list}
    </UiEntity>
  )
}

export async function main() {
  const file = await readFile({ fileName: 'scene.json' })
  const ui = JSON.parse(String.fromCharCode(...file.content)).ui ?? {}
  rows = ui.rows ?? 50
  changing = ui.changing ?? 0
  console.log(`ui bench: ${rows} rows, ${changing} changing`)
  engine.addSystem(() => {
    tick += 1
  })
  ReactEcsRenderer.setUiRenderer(Ui)
}
