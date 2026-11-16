// Every prop of a text, where a text can be given: `Label`, `Button` and the `uiText` of a
// `UiEntity`. And what is `Button`'s alone: its variants, being disabled, and the height,
// background and colours it has without being given any.
import { Color4 } from '@dcl/sdk/math'
import { Button, Label, ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs'
import { ABSENT, Row, given, sweep } from '../sweep'

const some = Color4.create(0.2, 0.4, 0.6, 0.8)
const press = () => {}

const texts = ['', 'other', 'two\nlines', 'héllo ✓ 😀', '<b>bold</b>', ' '.repeat(3), 'x'.repeat(300)]
const colors = [ABSENT, undefined, Color4.Red(), Color4.Clear(), Color4.create(0.5, 0.25, 0.125, 0.3)]
// sizes that are something; 0 and the like are in `sizesThatAreNothing`
const sizes = [
  ABSENT,
  undefined,
  14,
  12.5,
  1,
  -3,
  100,
  '2vw',
  '3vh',
  '1.5vw',
  '0.5vh',
  '-1vw',
  '14',
  '14px',
  'abc',
  'vw',
  '10 vw'
]
// These are taken for no size at all by every component but `UiEntity`, whose `uiText` is
// written with them (`differs: a UiEntity's text`).
const sizesThatAreNothing = [0, '', NaN, null]
const fonts = [ABSENT, undefined, 'sans-serif', 'serif', 'monospace', 'comic']
const aligns = [
  ABSENT,
  undefined,
  'top-left',
  'top-center',
  'top-right',
  'middle-left',
  'middle-center',
  'middle-right',
  'bottom-left',
  'bottom-center',
  'bottom-right',
  'nowhere'
]
const wraps = [ABSENT, undefined, null, '', 'wrap', 'nowrap']
const sources = [ABSENT, undefined, '', 'fonts/a.ttf', 'Roboto']
const outlines = [ABSENT, undefined, 0, 1, 2.5]

// one prop of a `Label` or a `Button`
const flat = (component: unknown, kind: string, name: string, base: unknown, values: unknown[]): Row => ({
  name: `${kind} ${name}`,
  component,
  base,
  values,
  props: (value) => ({ value: 'text', ...given(name, value) })
})

// one prop of a `UiEntity`'s `uiText`
const nested = (name: string, base: unknown, values: unknown[]): Row => ({
  name: `uiText ${name}`,
  component: UiEntity,
  base,
  values,
  props: (value) => ({ uiText: { value: 'text', ...given(name, value) } })
})

function textRows(row: (name: string, base: unknown, values: unknown[]) => Row, nothing: unknown[]): Row[] {
  return [
    row('value', 'text', texts),
    row('color', some, colors),
    row('fontSize', 20, [...sizes, ...nothing]),
    row('font', 'serif', [...fonts, ...(nothing.length ? [''] : [])]),
    row('textAlign', 'middle-center', [...aligns, ...(nothing.length ? [''] : [])]),
    row('textWrap', 'nowrap', wraps),
    row('fontSrc', 'fonts/b.ttf', sources),
    row('outlineWidth', 3, outlines),
    row('outlineColor', some, colors)
  ]
}

export const textRowsOfAll: Row[] = [
  ...textRows((name, base, values) => flat(Label, 'Label', name, base, values), sizesThatAreNothing),
  ...textRows((name, base, values) => flat(Button, 'Button', name, base, values), sizesThatAreNothing),
  ...textRows(nested, []),
  {
    name: 'uiText, the whole prop',
    component: UiEntity,
    base: { value: 'text' },
    values: [ABSENT, undefined, null, { value: '' }, { value: 'other', fontSize: 12, color: some }],
    props: (value) => given('uiText', value)
  },
  // what a label has besides its text, and what is given to it and not used
  {
    name: 'Label, the rest',
    component: Label,
    base: { uiTransform: { width: 100 }, uiBackground: { color: some } },
    values: [
      {},
      { uiTransform: undefined, uiBackground: undefined },
      { uiTransform: { height: '50%', margin: 4 } },
      { uiBackground: { texture: { src: 'images/a.png' }, textureMode: 'stretch' } },
      { uiBackground: {} },
      { children: [] },
      { uiInputBinding: { actions: [1] } },
      { onMouseDown: press, onMouseEnter: press },
      { onMouseUp: press, onMouseLeave: undefined }
    ],
    props: (value) => ({ value: 'text', ...value })
  },
  flat(Button, 'Button', 'variant', 'secondary', [ABSENT, undefined, null, '', 'primary', 'secondary', 'bogus']),
  flat(Button, 'Button', 'disabled', true, [ABSENT, undefined, null, false, true, 0, 1, '', 'yes']),
  {
    name: 'Button, the rest',
    component: Button,
    base: { uiTransform: { width: 80 }, uiBackground: { color: some } },
    values: [
      {},
      { uiTransform: undefined, uiBackground: undefined },
      { uiTransform: {} },
      { uiTransform: { height: 40 } },
      { uiTransform: { height: 'auto', width: '50%' } },
      { uiTransform: { height: 0 } },
      // given as nothing, which is not the same as not given: no height, no colour
      { uiTransform: { height: undefined } },
      { uiBackground: { color: undefined } },
      { color: undefined, uiBackground: { color: undefined, texture: { src: 'images/a.png' } } },
      { disabled: true, color: undefined, uiBackground: { color: undefined } },
      { uiBackground: {} },
      { uiBackground: { color: Color4.Gray() } },
      { uiBackground: { texture: { src: 'images/a.png' } } },
      { uiBackground: { textureMode: 'nine-slices', uvs: [0, 0, 1, 1] } },
      { variant: 'secondary', uiBackground: { texture: { src: 'images/a.png' } } },
      { variant: 'secondary', color: Color4.Yellow() },
      { disabled: true },
      { disabled: true, variant: 'secondary' },
      { disabled: true, color: Color4.Yellow() },
      { disabled: true, color: Color4.create(1, 1, 1, 0) },
      { disabled: true, uiBackground: { color: Color4.create(0.3, 0.3, 0.3, 0.6) } },
      { disabled: true, uiBackground: { texture: { src: 'images/a.png' } } },
      { disabled: true, onMouseDown: press, onMouseUp: press, onMouseEnter: press, onMouseLeave: press },
      { disabled: false, onMouseDown: press, onMouseUp: press, onMouseEnter: press, onMouseLeave: press },
      { onMouseLeave: press, onMouseDown: press },
      { children: [] }
    ],
    props: (value) => ({ value: 'press', ...value })
  }
]

export function sweepText() {
  ReactEcsRenderer.setUiRenderer(sweep(textRowsOfAll))
}
