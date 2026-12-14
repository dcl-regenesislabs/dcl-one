// Two UI systems on one engine: the SDK's own `ReactEcsRenderer`, and a second made with
// `createReactBasedUiSystem`, as a library that brings its own interface makes one. Each has
// a tree of its own, with state and listeners, that changes without regard to the other.
import { engine, pointerEventsSystem } from '@dcl/sdk/ecs'
import ReactEcs, { Button, Label, ReactEcsRenderer, UiEntity, createReactBasedUiSystem } from '@dcl/sdk/react-ecs'
import { clock, turn } from '../clock'

const { useState, useEffect } = ReactEcs

function Counting(props: { key?: string; name: string }) {
  const [ticks, setTicks] = useState(0)
  useEffect(() => setTicks(clock.t), [clock.t])
  return <Label value={`${props.name} saw ${ticks}`} />
}

function First() {
  const t = clock.t
  return (
    <UiEntity uiTransform={{ width: 200 + t, height: 100 }}>
      <Counting name="first" />
      {t % 3 === 0 && <Label value="first, every third" />}
      <Button value="first" onMouseDown={() => {}} />
    </UiEntity>
  )
}

function Second() {
  const t = clock.t
  if (t % 7 === 6) return null
  return (
    <UiEntity uiTransform={{ width: 100, height: 100 }}>
      {turn([['a', 'b'], ['b', 'a'], ['b']], 2).map((name) => (
        <Counting key={name} name={`second ${name}`} />
      ))}
      <Button value="second" onMouseUp={t % 2 === 0 ? () => {} : undefined} />
    </UiEntity>
  )
}

export function systems() {
  ReactEcsRenderer.setUiRenderer(First)
  createReactBasedUiSystem(engine, pointerEventsSystem).setUiRenderer(Second, { screenInset: 'none' })
}
