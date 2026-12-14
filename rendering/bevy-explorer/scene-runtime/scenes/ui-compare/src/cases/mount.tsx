// Subtrees that mount and unmount: a branch that comes and goes, one whose depth changes, a
// position whose element changes type, and the whole interface going away and coming back.
import ReactEcs, { Label, ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs'
import { clock } from '../clock'

function Leaf(props: { name: string }) {
  return <Label value={props.name} uiTransform={{ width: 100, height: 20 }} />
}

function Branch(props: { depth: number; name: string }) {
  return (
    <UiEntity uiTransform={{ flexDirection: 'column', margin: { left: 8 } }}>
      <Leaf name={props.name} />
      {props.depth > 0 && <Branch depth={props.depth - 1} name={`${props.name}.${props.depth}`} />}
      <Leaf name={`${props.name} end`} />
    </UiEntity>
  )
}

// A component that is only other components: it makes no entity of its own.
function Pair(props: { name: string }) {
  return <Branch depth={0} name={props.name} />
}

function Ui() {
  const t = clock.t
  if (t % 10 === 9) return null
  return (
    <UiEntity uiTransform={{ width: '100%', height: '100%', flexDirection: 'column' }}>
      {t % 4 < 2 ? <Branch depth={2} name="a" /> : <Leaf name="in place of a" />}
      {t % 6 < 3 && <Branch depth={1} name="b" />}
      <Branch depth={t % 3} name="c" />
      {t % 5 === 0 ? (
        <UiEntity>
          <Leaf name="d" />
        </UiEntity>
      ) : (
        <Pair name="d" />
      )}
      <Leaf name="last" />
    </UiEntity>
  )
}

export function mount() {
  ReactEcsRenderer.setUiRenderer(Ui)
}
