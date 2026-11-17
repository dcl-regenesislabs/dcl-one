// Props of the SDK's own components that the core does not read itself: what the component
// makes of them is not what the props plainly say, so the core asks the component and writes
// what it answers with. Each of these has to send what React and the component send.
import ReactEcs, {
  Button,
  InteractableArea,
  Label,
  ReactEcsRenderer,
  ScreenInsetArea,
  UiEntity
} from '@dcl/sdk/react-ecs'
import { Row, given, sweep } from '../sweep'

const of = (component: unknown, name: string, base: unknown, values: unknown[], rest: object = {}): Row => ({
  name: `${(component as { name: string }).name} ${name}`,
  component,
  base,
  values,
  props: (value) => ({ ...rest, ...given(name, value) })
})

// Fields of the `UiTransform` component given under the component's own names, which the SDK's
// components pass on as they are: not scaled, a number and its unit apart, and under whatever
// the props of the same field say.
const ownNames = [
  { positionTop: 7, positionTopUnit: 1 },
  { positionTop: 7 },
  { width: 50, widthUnit: 2 },
  { widthUnit: 2 },
  { marginLeft: 4, marginLeftUnit: 1, margin: { top: 2 } },
  { borderTopWidth: 3, borderTopWidthUnit: 1 },
  { borderTopLeftRadius: 5, borderTopLeftRadiusUnit: 2, borderRadius: 2 },
  { position: { top: 5 }, positionTop: 9, positionType: 'absolute' }
]

const rows: Row[] = [
  of(UiEntity, 'uiTransform', { width: 100 }, ownNames),
  of(Label, 'uiTransform', { width: 100 }, ownNames, { value: 'text' }),
  of(Button, 'uiTransform', { width: 100 }, ownNames, { value: 'press' }),
  of(ScreenInsetArea, 'uiTransform', { width: 100 }, ownNames),
  of(InteractableArea, 'uiTransform', { width: 100 }, ownNames),

  // A string that is none of a prop's choices, where the component leaves the field out for
  // one: `pointerFilter` and `textWrap`.
  {
    ...of(UiEntity, 'pointerFilter', 'block', ['bogus']),
    props: (value) => ({ uiTransform: { pointerFilter: value } })
  },
  of(Label, 'textWrap', 'nowrap', ['bogus'], { value: 'text' }),

  // A font size, a font or an alignment of a `UiEntity`'s `uiText` that JavaScript counts as
  // false: the component leaves the value where it was, and it is written as 0.
  of(UiEntity, 'uiText', { value: 'text', fontSize: 20, font: 'serif', textAlign: 'middle-center' }, [
    { value: 'text', fontSize: 0 },
    { value: 'text', fontSize: '' },
    { value: 'text', fontSize: NaN },
    { value: 'text', font: '' },
    { value: 'text', textAlign: '' }
  ]),

  // A border's radius or width given whole as 0, as NaN or as a string: the component drops
  // all three.
  {
    ...of(UiEntity, 'borderRadius', 4, [0, '10px', '50%', NaN, '']),
    props: (value) => ({ uiTransform: { borderRadius: value } })
  },
  {
    ...of(UiEntity, 'borderWidth', 1, [0, '2px', NaN, '']),
    props: (value) => ({ uiTransform: { borderWidth: value } })
  }
]

export function sweepLeftToTheSdk() {
  ReactEcsRenderer.setUiRenderer(sweep(rows))
}

// A `textureMode` that is none of the choices. The component looks it up, finds nothing, and
// that is written as the first of the choices, `nine-slices`: not `center`, which is its
// choice for a background that names none. The core asks the component, so it says the same.
// The bytes are not the same: the SDK's encoder writes the 0 out, and the core leaves a 0 to
// be understood, as it does for a field of an `entity`. So this one is compared by what the
// bytes mean.
export function unknownTextureMode() {
  ReactEcsRenderer.setUiRenderer(
    sweep([
      of(UiEntity, 'uiBackground', { textureMode: 'stretch' }, [{ textureMode: 'bogus' }, { textureMode: 5 }, {}]),
      of(Button, 'uiBackground', { textureMode: 'stretch' }, [{ textureMode: 'bogus' }], { value: 'press' }),
      of(InteractableArea, 'uiBackground', { textureMode: 'center' }, [{ textureMode: 'bogus' }])
    ])
  )
}
