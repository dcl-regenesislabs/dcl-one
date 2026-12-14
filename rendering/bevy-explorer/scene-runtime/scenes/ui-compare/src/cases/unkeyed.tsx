// Children without keys, matched by position, whose number grows and shrinks. They are given
// to `createElement` one by one, as JSX gives the children it finds written out: an array of
// them would want keys.
import ReactEcs, { Label, ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs'
import { clock, turn } from '../clock'

const lengths = [0, 1, 3, 6, 4, 4, 2, 5, 0, 2, 7, 1]

function Row(props: { index: number }) {
  return (
    <UiEntity uiTransform={{ width: 150, height: 20, flexDirection: 'row' }}>
      <Label value={`row ${props.index}`} />
      {props.index % 2 === 1 && <Label value="odd" />}
    </UiEntity>
  )
}

function Ui() {
  const rows = []
  const labels = []
  for (let index = 0; index < turn(lengths); index++) {
    // the elements at a position alternate between two types as the tick goes by
    rows.push((index + clock.t) % 4 === 0 ? <Label value={`plain ${index}`} /> : <Row index={index} />)
    labels.push(<Label value={`label ${index} of ${turn(lengths)}`} />)
  }
  return (
    <UiEntity uiTransform={{ width: '100%', height: '100%', flexDirection: 'column' }}>
      {ReactEcs.createElement(UiEntity, { uiTransform: { flexDirection: 'column' } }, ...rows)}
      <Label value="between" />
      {ReactEcs.createElement(UiEntity, null, ...labels)}
    </UiEntity>
  )
}

export function unkeyed() {
  ReactEcsRenderer.setUiRenderer(Ui)
}
