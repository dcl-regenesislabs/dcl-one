// Every prop of `uiTransform`, in every form it accepts and in forms it does not, on `UiEntity`.
// With the canvas the tests' engine can describe there is a scale factor and a size for `vw`
// and `vh`; without one there is neither.
//
// What is left out is in `differences.tsx`: the values the two engines are known to write
// differently. Values that make the SDK's own components throw are in neither.
import { Color4 } from '@dcl/sdk/math'
import { ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs'
import { ABSENT, Row, given, sweep } from '../sweep'

// what a size, or one edge of a position, can be given as
export const lengths: unknown[] = [
  ABSENT,
  undefined,
  null,
  0,
  10,
  12.5,
  -5,
  '15',
  '15px',
  '12.5px',
  '-3px',
  '50%',
  '-10%',
  '0%',
  '33.333%',
  'auto',
  '5vw',
  '7.5vh',
  '-2vw',
  '0vh',
  '100',
  '',
  ' 20 ',
  '1e2',
  '0x10',
  '.5',
  '5.',
  '+5',
  '-',
  'Infinity',
  '1_000',
  'px',
  '%',
  'vw',
  'abc',
  'abcpx',
  'abc%',
  'abcvw',
  '10 px',
  '10PX',
  '5em',
  '50%px',
  '5%%',
  NaN,
  Infinity,
  true,
  {}
]

// what `position`, `margin` and `padding` can be given as
const edges: unknown[] = [
  ABSENT,
  undefined,
  null,
  5,
  0,
  -4,
  2.5,
  '8px',
  '10%',
  'auto',
  '4px 8px',
  '1 2 3',
  '1px 2% 3 4vw',
  '1 2 3 4 5',
  '',
  '   ',
  ' 6  7 ',
  'junk',
  '5 junk',
  'auto 3vh',
  { top: 1 },
  { top: '2%', left: 'auto' },
  { top: 1, right: 2, bottom: 3, left: 4 },
  { left: '4vw', bottom: '1.5px', right: '', top: ' 2 ' },
  {},
  { top: undefined, left: 3 },
  { top: null, right: 3 },
  { middle: 4, top: 2 },
  { bottom: 'junk', right: '3vh' },
  NaN
]

const red = Color4.Red()
const some = Color4.create(0.2, 0.4, 0.6, 0.8)

const field = (name: string, base: unknown, values: unknown[]): Row => ({
  name,
  component: UiEntity,
  base,
  values,
  props: (value) => ({ uiTransform: given(name, value) })
})

export const transformRows: Row[] = [
  field('width', 7, lengths),
  field('height', 7, lengths),
  field('minWidth', 7, lengths),
  field('maxWidth', 7, lengths),
  field('minHeight', 7, lengths),
  field('maxHeight', 7, lengths),
  field('position', 3, edges),
  field('margin', 3, edges),
  field('padding', 3, edges),
  field('display', 'none', [ABSENT, undefined, null, '', 'flex', 'none']),
  field('justifyContent', 'center', [
    ABSENT,
    undefined,
    null,
    '',
    'flex-start',
    'center',
    'flex-end',
    'space-between',
    'space-around',
    'space-evenly'
  ]),
  field('positionType', 'absolute', [ABSENT, undefined, null, '', 'relative', 'absolute']),
  field('alignSelf', 'center', [
    ABSENT,
    undefined,
    null,
    'auto',
    'flex-start',
    'center',
    'flex-end',
    'stretch',
    'baseline',
    'space-between',
    'space-around'
  ]),
  field('alignItems', 'center', [
    ABSENT,
    undefined,
    null,
    '',
    'auto',
    'flex-start',
    'center',
    'flex-end',
    'stretch',
    'baseline',
    'space-between',
    'space-around',
    'bogus',
    7
  ]),
  field('alignContent', 'center', [
    ABSENT,
    undefined,
    null,
    '',
    'auto',
    'flex-start',
    'center',
    'flex-end',
    'stretch',
    'baseline',
    'space-between',
    'space-around',
    'bogus'
  ]),
  field('flexDirection', 'column', [ABSENT, undefined, null, '', 'row', 'column', 'column-reverse', 'row-reverse']),
  field('flexWrap', 'wrap', [ABSENT, undefined, null, '', 'wrap', 'nowrap', 'wrap-reverse', 'bogus']),
  field('overflow', 'hidden', [ABSENT, undefined, null, '', 'visible', 'hidden', 'scroll']),
  field('pointerFilter', 'block', [ABSENT, undefined, null, '', 'none', 'block']),
  field('flex', 1, [ABSENT, undefined, 0, 2, '1']),
  field('flexBasis', 30, [ABSENT, 0, 12, -5, 2.5, '12', NaN]),
  field('flexGrow', 1, [ABSENT, 0, 2, -1, 0.5, '3', NaN]),
  field('flexShrink', 1, [ABSENT, undefined, 0, 2, -1, 0.5, '3', NaN]),
  // `undefined` is not the same as not given: nothing is written, where 1 and 0 are
  field('opacity', 0.5, [ABSENT, undefined, 0, 1, 0.25, 2, -1, '0.75', NaN]),
  field('zIndex', 2, [ABSENT, undefined, 0, 3, -1, 2.7, -2.7, '4', NaN, 1000000]),
  // not as 0, NaN or a string, which the SDK's components drop (`differs: border given whole`)
  field('borderRadius', 4, [
    ABSENT,
    undefined,
    null,
    8,
    2.5,
    -3,
    { topLeft: 2, bottomRight: '10%' },
    { topLeft: 1, topRight: 2, bottomLeft: 3, bottomRight: 4 },
    { topLeft: 'auto', topRight: '3vw', bottomLeft: '2px', bottomRight: 0 },
    {},
    { topLeft: undefined, topRight: 5 },
    { top: 5, bottomLeft: 6 },
    { topLeft: 'junk', bottomRight: 1 }
  ]),
  field('borderWidth', 1, [
    ABSENT,
    undefined,
    null,
    2,
    0.5,
    { top: 2, left: 1 },
    { top: 1, right: 2, bottom: 3, left: 4 },
    { top: '5%', bottom: 'auto', left: '1vw', right: 0 },
    {},
    { top: undefined, right: 5 },
    { middle: 5, left: 6 }
  ]),
  field('borderColor', some, [
    ABSENT,
    undefined,
    null,
    red,
    Color4.Clear(),
    { top: Color4.Green(), right: Color4.Blue(), bottom: Color4.Black(), left: Color4.White() },
    { top: red },
    { left: some, right: undefined },
    {},
    { middle: red, bottom: some }
  ]),
  // the fields of the component a creator has no prop for, given under the component's own names
  field('elementId', 'panel', [ABSENT, undefined, '', 'other']),
  field('scrollVisible', 1, [ABSENT, undefined, 0, 2, 3]),
  field('scrollPosition', { value: { $case: 'reference', reference: 'panel' } }, [
    ABSENT,
    undefined,
    { value: { $case: 'position', position: { x: 0.5, y: 1 } } },
    { value: { $case: 'position', position: { x: 0, y: 0 } } },
    { value: { $case: 'reference', reference: '' } },
    { value: undefined },
    {}
  ]),
  // several at once, and the whole prop coming and going
  {
    name: 'together',
    component: UiEntity,
    base: { width: 100, height: '50%', margin: '4px 8px', positionType: 'absolute', position: { top: 4, left: '10%' } },
    values: [
      ABSENT,
      undefined,
      {},
      { width: '10vw', height: '5vh', minWidth: 10, maxWidth: '90%', minHeight: '4px', maxHeight: 400 },
      { flexDirection: 'column', alignSelf: 'stretch', flexWrap: 'wrap', padding: 6, opacity: 0.5, zIndex: 3 },
      { borderRadius: 4, borderWidth: 1, borderColor: red, overflow: 'scroll', pointerFilter: 'block' },
      { display: 'none', flex: 1, flexGrow: 1, flexShrink: 2, flexBasis: 30, justifyContent: 'space-evenly' }
    ],
    props: (value) => given('uiTransform', value)
  }
]

export function sweepTransform() {
  ReactEcsRenderer.setUiRenderer(sweep(transformRows))
}
