// `ScreenInsetArea` and `InteractableArea` with each prop they take, and what the SDK's
// components do with children: an area and a `UiEntity` hold theirs, the rest drop them. The
// areas themselves are zero without the canvas the tests' engine can describe.
import { engine } from '@dcl/sdk/ecs'
import { Color4 } from '@dcl/sdk/math'
import ReactEcs, {
  Button,
  Dropdown,
  Input,
  InteractableArea,
  Label,
  ReactEcsRenderer,
  ScreenInsetArea,
  UiEntity
} from '@dcl/sdk/react-ecs'
import { clock } from '../clock'
import { ABSENT, Row, given, shown, sweep } from '../sweep'

const some = Color4.create(0.2, 0.4, 0.6, 0.8)
const press = () => {}

const transforms = [
  ABSENT,
  undefined,
  {},
  { height: 50 },
  { width: '50%', margin: 4, padding: '1px 2px' },
  // the area's own, whatever is given
  { positionType: 'relative', position: 5 },
  { position: { top: '10%' }, zIndex: 4, opacity: 0.5 },
  { flexDirection: 'column', alignItems: 'center', borderRadius: 3 }
]

const rest = [
  {},
  { uiBackground: { color: Color4.Red() } },
  { uiBackground: undefined, uiText: undefined },
  { uiText: { value: 'in an area', fontSize: 12 } },
  { onMouseDown: press },
  { onMouseEnter: press, onMouseLeave: press, uiBackground: { texture: { src: 'images/a.png' } } },
  { uiInputBinding: { actions: [1] } }
]

function areaRows(component: unknown, kind: string): Row[] {
  return [
    {
      name: `${kind} uiTransform`,
      component,
      base: { width: 100 },
      values: transforms,
      props: (value) => given('uiTransform', value)
    },
    {
      name: `${kind}, the rest`,
      component,
      base: { uiBackground: { color: some } },
      values: rest,
      props: (value) => value
    }
  ]
}

// What is put inside each component: nothing, one, several, a list with keys. Not a string or
// a number, which React makes a text node of (`differs: text child`).
const inside: unknown[] = [
  ABSENT,
  undefined,
  null,
  false,
  [],
  <Label value="one" />,
  [<Label key="a" value="a" />, <UiEntity key="b" uiTransform={{ width: 5 }} />],
  [<Label key="b" value="b" />, <Label key="a" value="a" />, <Label key="c" value="c" />]
]

const holding = (component: unknown, kind: string, props: Record<string, unknown>): Row => ({
  name: `${kind} children`,
  component,
  base: <Label value="base" />,
  values: inside,
  props: (value) => ({ ...props, ...given('children', value) })
})

// a component of the scene's around the SDK's, which is how most are used
function Framed(props: { title: string; children?: ReactEcs.JSX.ReactNode }) {
  return (
    <ScreenInsetArea uiTransform={{ flexDirection: 'column' }}>
      <Label value={props.title} fontSize={18} />
      <InteractableArea uiBackground={{ color: some }}>{props.children}</InteractableArea>
    </ScreenInsetArea>
  )
}

export const areaRowsOfBoth: Row[] = [
  ...areaRows(ScreenInsetArea, 'ScreenInsetArea'),
  ...areaRows(InteractableArea, 'InteractableArea'),
  holding(UiEntity, 'UiEntity', {}),
  holding(ScreenInsetArea, 'ScreenInsetArea', {}),
  holding(InteractableArea, 'InteractableArea', {}),
  holding(Label, 'Label', { value: 'text' }),
  holding(Button, 'Button', { value: 'press' }),
  holding(Input, 'Input', {}),
  holding(Dropdown, 'Dropdown', { options: ['one'] }),
  {
    name: 'a component around them',
    component: Framed,
    base: { title: 'base' },
    values: [{ title: 'no children' }, { title: 'one', children: <Button value="in" /> }],
    props: (value) => value
  }
]

export function sweepAreas() {
  const Rows = sweep(areaRowsOfBoth)
  // the same under each kind of area a renderer can be given, which wraps it in one
  ReactEcsRenderer.setUiRenderer(Rows, { screenInset: 'interactable', zIndex: 2 })
  ReactEcsRenderer.addUiRenderer(
    engine.addEntity(),
    () => <Label value={`second ${shown({ base: 'base', values: ['a', 'b'] })} at ${clock.t % 3}`} />,
    { screenInset: 'device' }
  )
}
