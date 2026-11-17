// `entity` elements written directly, with props already in the components' shape: only some
// of a component's fields given, components that come and go, listeners, and entities inside
// one another and beside the SDK's components.
//
// Each element gives the same fields of a component every tick. One that stops giving a field
// is left by the SDK's adapter holding `undefined` there, which no schema describes.
import ReactEcs, { Label, ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs'
import { clock } from '../clock'

// the units a size is given in: `YGUnit` 1 is points, 2 a percentage
const POINTS = 1
const PERCENT = 2

const entity = (props: Record<string, unknown>, ...children: ReactEcs.JSX.ReactNode[]) =>
  ReactEcs.createElement('entity', props, ...children)

function Ui() {
  const t = clock.t
  const press = () => {}
  return entity(
    { uiTransform: { width: 100, widthUnit: PERCENT, height: 100, heightUnit: PERCENT, flexDirection: 1 } },
    // a size that changes, and a text that comes and goes
    entity({
      uiTransform: { width: 50 + t, widthUnit: POINTS, height: 20, heightUnit: POINTS },
      uiText: t % 3 === 0 ? undefined : { value: `raw ${t}`, fontSize: 10 + (t % 2) }
    }),
    // no transform of its own, and a background with only a colour
    entity({ uiBackground: { color: { r: 1, g: (t % 5) / 5, b: 0, a: 1 } } }),
    // an optional field that comes and goes
    entity({
      uiTransform:
        t % 2 === 0
          ? { width: 10, widthUnit: POINTS, opacity: 1, alignItems: 2 }
          : { width: 10, widthUnit: POINTS, opacity: 1 },
      uiBackground:
        t % 4 === 0 ? undefined : { textureMode: 2, uvs: t % 4 === 1 ? [] : [0, 0, 0, 1, 1, 1, 1, 0] },
      onMouseDown: t % 3 === 1 ? press : undefined
    }),
    // entities inside one another, the inner ones coming and going
    entity(
      { uiTransform: { opacity: 1 } },
      t % 4 < 2 && entity({ uiText: { value: 'inner' } }, entity({ uiText: { value: 'innermost' } })),
      <Label value="a label inside" />,
      entity({ key: 'kept', uiText: { value: `kept ${t % 2}` }, onMouseUp: press, onMouseEnter: press })
    ),
    <UiEntity uiTransform={{ width: 20, height: 20 }}>{entity({ uiText: { value: 'under a UiEntity' } })}</UiEntity>,
    // an input and a dropdown without the SDK's components around them
    entity({
      uiInput: { placeholder: `raw input ${t % 3}`, disabled: t % 2 === 0 },
      uiTransform: { height: 30, heightUnit: POINTS }
    }),
    entity({ uiDropdown: { options: ['a', 'b'], acceptEmpty: false, disabled: false, selectedIndex: t % 2 } })
  )
}

export function raw() {
  ReactEcsRenderer.setUiRenderer(Ui as any)
}
