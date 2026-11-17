// Every prop of `Input` and of `Dropdown`. Nothing is typed or chosen here; `interaction` and
// `inputs` are where a player does that and where callbacks come and go.
import { Color4 } from '@dcl/sdk/math'
import { Dropdown, Input, ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs'
import { ABSENT, Row, given, sweep } from '../sweep'

const some = Color4.create(0.2, 0.4, 0.6, 0.8)
const press = () => {}

const colors = [ABSENT, undefined, Color4.Red(), Color4.Clear(), Color4.create(0.5, 0.25, 0.125, 0.3)]
const sizes = [ABSENT, undefined, 14, 12.5, -3, '2vw', '3vh', '14', 'abc', 0, '', NaN, null]
const fonts = [ABSENT, undefined, '', 'sans-serif', 'serif', 'monospace', 'comic']
const aligns = [
  ABSENT,
  undefined,
  '',
  'top-left',
  'top-center',
  'middle-left',
  'middle-center',
  'bottom-right',
  'nowhere'
]
const sources = [ABSENT, undefined, '', 'fonts/a.ttf']
const flags = [ABSENT, undefined, false, true]

const input = (name: string, base: unknown, values: unknown[]): Row => ({
  name: `Input ${name}`,
  component: Input,
  base,
  values,
  props: (value) => given(name, value)
})

const dropdown = (name: string, base: unknown, values: unknown[]): Row => ({
  name: `Dropdown ${name}`,
  component: Dropdown,
  base,
  values,
  props: (value) => ({ options: ['one', 'two', 'three'], ...given(name, value) })
})

export const inputRows: Row[] = [
  input('placeholder', 'name', [ABSENT, '', 'your name', 'héllo ✓']),
  input('color', some, colors),
  input('placeholderColor', some, colors),
  input('disabled', true, flags),
  input('fontSize', 20, sizes),
  input('font', 'serif', fonts),
  input('textAlign', 'middle-center', aligns),
  input('fontSrc', 'fonts/b.ttf', sources),
  input('value', 'typed', [ABSENT, undefined, '', 'other', 'two\nlines']),
  input('multiLine', true, flags),
  input('clearOnSubmit', true, flags),
  {
    name: 'Input, the rest',
    component: Input,
    base: { uiTransform: { width: 100 }, uiBackground: { color: some } },
    values: [
      {},
      { uiTransform: undefined, uiBackground: undefined },
      { uiTransform: { height: '50%', margin: 4 } },
      { uiBackground: { texture: { src: 'images/a.png' }, textureMode: 'stretch' } },
      { uiBackground: {} },
      { children: [] },
      { onMouseDown: press, onMouseEnter: press },
      { onMouseUp: press, onMouseLeave: undefined },
      { placeholder: 'all of it', value: 'v', disabled: true, multiLine: true, clearOnSubmit: true, fontSize: 9 }
    ],
    props: (value) => value
  },
  {
    name: 'Dropdown options',
    component: Dropdown,
    base: ['a', 'b'],
    values: [ABSENT, [], ['only'], [''], ['héllo ✓', 'b', 'c', 'd']],
    props: (value) => given('options', value)
  },
  dropdown('acceptEmpty', true, flags),
  dropdown('emptyLabel', 'choose', [ABSENT, undefined, '', 'pick one']),
  dropdown('selectedIndex', 1, [ABSENT, undefined, 0, 2, -1, 7, 1.5]),
  dropdown('disabled', true, flags),
  dropdown('color', some, colors),
  dropdown('fontSize', 20, sizes),
  dropdown('font', 'serif', fonts),
  dropdown('textAlign', 'middle-center', aligns),
  dropdown('fontSrc', 'fonts/b.ttf', sources),
  {
    name: 'Dropdown, the rest',
    component: Dropdown,
    base: { uiTransform: { width: 100 }, uiBackground: { color: some } },
    values: [
      {},
      { uiTransform: undefined, uiBackground: undefined },
      { uiTransform: { height: '50%', margin: 4 } },
      { uiBackground: { texture: { src: 'images/a.png' }, textureMode: 'stretch' } },
      { children: [] },
      { onMouseDown: press, onMouseEnter: press },
      { acceptEmpty: true },
      { acceptEmpty: true, selectedIndex: 1 },
      { acceptEmpty: true, emptyLabel: 'nothing', options: [] },
      { acceptEmpty: false, emptyLabel: 'nothing', selectedIndex: 2, disabled: true, fontSize: 9 }
    ],
    props: (value) => ({ options: ['one', 'two'], ...value })
  },
  // the components an `Input` and a `Dropdown` are, given to a `UiEntity` as they are
  {
    name: 'UiEntity with an input',
    component: UiEntity,
    base: { placeholder: 'raw', disabled: false },
    values: [ABSENT, undefined, { placeholder: 'other', disabled: true, value: 'v' }],
    props: (value) => given('uiInput', value)
  },
  {
    name: 'UiEntity with a dropdown',
    component: UiEntity,
    base: { options: ['a', 'b'], acceptEmpty: false, disabled: false, selectedIndex: 1 },
    values: [ABSENT, undefined, { options: ['c'], acceptEmpty: true, disabled: true }],
    props: (value) => given('uiDropdown', value)
  },
  {
    name: 'UiEntity with an input binding',
    component: UiEntity,
    base: { actions: [0, 4] },
    values: [ABSENT, undefined, { actions: [] }, { actions: [5] }, { actions: [1, 2, 3] }],
    props: (value) => given('uiInputBinding', value)
  }
]

export function sweepInputs() {
  ReactEcsRenderer.setUiRenderer(sweep(inputRows))
}
