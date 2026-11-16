// Where the native core's rendering is known to differ from React's, each as small as it can
// be made. These are not compared in the tests: they are for looking at, in the guest and in
// V8 (`DCL_LOOK_SENT=1` with `look_at_a_scene` prints what each tick sent).
import { engine } from '@dcl/sdk/ecs'
import ReactEcs, { Button, Dropdown, Input, Label, ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs'
import { clock } from '../clock'
import { ABSENT, Row, given, sweep } from '../sweep'

const { useState, useEffect } = ReactEcs

// State set by a system that runs after the interface was rendered, which is where a system
// added without a priority runs. React renders the component again there and then, so the
// engine has the new value that tick; the core renders it with the next tick's interface.
function lateState() {
  let set: ((value: number) => void) | undefined
  ReactEcsRenderer.setUiRenderer(() => {
    const [value, setValue] = useState(0)
    set = setValue
    return <Label value={`value ${value}`} />
  })
  engine.addSystem(() => {
    if (clock.t % 3 === 0 && set) set(clock.t)
  })
}

// An effect that follows state a system set before the interface was rendered, and sets state
// of its own. React has rendered the first change by the time the interface is, runs the
// effect ahead of that render, and shows both in one tick. The core renders once, runs the
// effect as that render ends, and shows the second change a tick later.
function effectAfterASystem() {
  let set: ((value: number) => void) | undefined
  ReactEcsRenderer.setUiRenderer(() => {
    const [value, setValue] = useState(0)
    const [seen, setSeen] = useState(0)
    set = setValue
    useEffect(() => setSeen(value), [value])
    return <Label value={`value ${value}, seen ${seen}`} />
  })
  engine.addSystem(() => {
    if (clock.t % 3 === 0 && set) set(clock.t)
  }, 200e3)
}

// How many times a component function runs, and an effect without dependencies with it: once
// a tick in the core; in React once more for each state change made outside a render.
function renderCount() {
  let set: ((value: number) => void) | undefined
  let renders = 0
  ReactEcsRenderer.setUiRenderer(() => {
    const [value, setValue] = useState(0)
    set = setValue
    renders += 1
    useEffect(() => {
      console.log(`effect at ${clock.t}, value ${value}, after ${renders} renders`)
    })
    return <Label value={`value ${value}`} />
  })
  engine.addSystem(() => {
    if (clock.t % 3 === 0 && set) set(clock.t)
  }, 200e3)
}

// An optional prop whose value is written as 0, then left out. The SDK's adapter takes 0 and
// nothing for the same and goes on sending the 0; the core sends what the props say.
function zeroThenAbsent() {
  ReactEcsRenderer.setUiRenderer(() => (
    <Label value="label" font={clock.t % 4 < 2 ? 'sans-serif' : undefined} textAlign={clock.t % 4 < 2 ? 'top-left' : undefined} />
  ))
}

// A number among an element's children, which is what `count && <X/>` leaves when the count
// is 0. React makes a text node of it, and the SDK's adapter gives that node a `UiTransform`
// on an entity it does not have. The core makes nothing of text.
function textChild() {
  const count = 0
  ReactEcsRenderer.setUiRenderer(() => (
    <UiEntity>
      {count && <Label value="some" />}
      <Label value="after" />
    </UiEntity>
  ))
}

// An `entity` written directly whose `uiTransform` goes away and comes back. The adapter
// deletes the component, parent and all, and the one that comes back says nothing of where
// the entity is. The core's `UiTransform` always says where the entity is.
function transformGoesAway() {
  ReactEcsRenderer.setUiRenderer(() =>
    ReactEcs.createElement(
      'entity',
      { uiTransform: { width: 10, widthUnit: 1 } },
      ReactEcs.createElement('entity', {
        uiTransform: clock.t % 4 < 2 ? { height: 10, heightUnit: 1 } : undefined
      })
    )
  )
}

// An `entity` written directly that stops giving a field of a component. The adapter leaves
// `undefined` in the field, which is then written as whatever the encoder makes of it; the
// core writes the component from the props alone.
function fieldGoesAway() {
  ReactEcsRenderer.setUiRenderer(() =>
    ReactEcs.createElement('entity', {
      uiTransform: clock.t % 4 < 2 ? { width: 10, widthUnit: 1, zIndex: 3 } : { widthUnit: 1 }
    })
  )
}

// From here on: values of the SDK's own components' props that the two engines write
// differently. Each case is a sweep (`../sweep.tsx`) of a row or a few: the value at even
// ticks, a plain one at odd ticks.
const rows =
  (...rows: Row[]) =>
  () =>
    ReactEcsRenderer.setUiRenderer(sweep(rows.map((row, index) => ({ ...row, name: `${index} ${row.name}` }))))

const transform = (name: string, base: unknown, values: unknown[]): Row => ({
  name,
  component: UiEntity,
  base,
  values,
  props: (value) => ({ uiTransform: given(name, value) })
})

const of = (component: unknown, name: string, base: unknown, values: unknown[], rest: object = {}): Row => ({
  name,
  component,
  base,
  values,
  props: (value) => ({ ...rest, ...given(name, value) })
})

const partial = { r: 1, g: 0.5, b: 0.25 }

// A string that is none of the choices, where the component's field is always written. The
// SDK's components look the string up and get `undefined`, which its encoder writes as the
// field with the value 0. The core asks the component, gets the same `undefined`, and leaves
// the field out, which an engine reads as the same 0. (`sweep-left-to-the-sdk.tsx` has the
// props where the core and the SDK's components then send the same bytes, and `textureMode`,
// where they mean the same.)
const unknownChoice = rows(
  transform('display', 'none', ['weird', 1]),
  transform('alignSelf', 'center', ['', 'bogus']),
  transform('justifyContent', 'center', ['bogus']),
  transform('flexDirection', 'column', ['bogus']),
  transform('overflow', 'hidden', ['bogus']),
  transform('positionType', 'absolute', ['bogus'])
)

// `flexGrow` or `flexBasis` given as `undefined`. The SDK's components take the `undefined`
// for the value, and its encoder writes that as NaN, there being no leaving these fields out.
// The core takes it for the prop not being given. (Where a field can be left out, `undefined`
// is that in both: `opacity`, `zIndex`, a button's `color`. The sweeps have those.)
const undefinedGiven = rows(transform('flexGrow', 1, [undefined]), transform('flexBasis', 30, [undefined]))

// `null` where a number goes. The SDK's encoder writes it as 0; the core reads it as it does
// `undefined`: the field left out, or for `flexGrow` the prop not given.
const nullGiven = rows(
  transform('flexShrink', 1, [null]),
  transform('opacity', 0.5, [null]),
  transform('zIndex', 2, [null]),
  transform('flexGrow', 1, [null]),
  of(UiEntity, 'uiText', { value: 'text', fontSize: 20 }, [{ value: 'text', fontSize: null }])
)

// A colour without one of its four numbers, or a texture's slices without one of theirs. The
// SDK's encoder writes the missing one as NaN; the core writes none, which is 0.
const partialColour = rows(
  of(UiEntity, 'uiBackground', { color: { r: 1, g: 1, b: 1, a: 1 } }, [
    { color: partial },
    { textureSlices: { top: 0.5, left: 0.25 } }
  ]),
  transform('borderColor', { r: 1, g: 1, b: 1, a: 1 }, [partial, { top: partial }]),
  of(Label, 'color', { r: 1, g: 1, b: 1, a: 1 }, [partial], { value: 'text' })
)

// A number where a text goes. The SDK's encoder writes an empty text (it asks the number for
// its length); the core writes the number as text.
const numberForText = rows(
  of(Label, 'value', 'text', [5]),
  of(Input, 'placeholder', 'name', [5]),
  of(Input, 'value', 'typed', [5]),
  of(Dropdown, 'options', ['one'], [[1, 2]])
)

// Something that is not `true` or `false` where one of them goes, in a field that is always
// written. The SDK's encoder writes the field only for `true` itself; the core for anything
// JavaScript counts as true.
const truthyFlag = rows(
  of(Input, 'disabled', true, [1, 'yes']),
  of(Dropdown, 'acceptEmpty', true, [1], { options: ['one'] }),
  of(Dropdown, 'disabled', true, [1], { options: ['one'] })
)

// A texture that gains a way of wrapping or filtering which is written as 0 (`repeat`,
// `point`). The SDK's adapter compares the new texture with the old, takes 0 and nothing for
// the same, and does not send it; the core sends what the props say.
const zeroInsideATexture = rows(
  of(UiEntity, 'uiBackground', { texture: { src: 'images/a.png' } }, [
    { texture: { src: 'images/a.png', wrapMode: 'repeat' } },
    { texture: { src: 'images/a.png', filterMode: 'point' } }
  ])
)

// A whole number too large for the component's field, which holds 32 bits. The SDK's encoder
// writes what is left of it past 32 bits, or all 64 of a negative one; the core writes the
// largest or smallest the field holds.
const tooLarge = rows(
  transform('zIndex', 2, [5e9, -5e9, Infinity]),
  of(Label, 'fontSize', 20, [5e9, '1e12vw'], { value: 'text' })
)

export const differences: Record<string, () => void> = {
  'differs: unknown choice': unknownChoice,
  'differs: undefined given': undefinedGiven,
  'differs: null given': nullGiven,
  'differs: partial colour': partialColour,
  'differs: number for text': numberForText,
  'differs: truthy flag': truthyFlag,
  'differs: zero inside a texture': zeroInsideATexture,
  'differs: too large': tooLarge,
  'differs: late state': lateState,
  'differs: effect after a system': effectAfterASystem,
  'differs: render count': renderCount,
  'differs: zero then absent': zeroThenAbsent,
  'differs: text child': textChild,
  'differs: transform goes away': transformGoesAway,
  'differs: field goes away': fieldGoesAway
}
