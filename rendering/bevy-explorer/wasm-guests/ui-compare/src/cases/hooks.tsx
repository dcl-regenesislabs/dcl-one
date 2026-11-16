// `useState` and `useEffect` as `ReactEcs` gives them: state set from a system, state set from
// an effect, state that stays with a keyed item as the list is reordered, and effects with no
// dependencies, with none that change, and with some that do, each with a cleanup.
//
// Effects log, and the order of those lines is part of the comparison. Nothing here logs while
// rendering, and no effect that logs depends on state a system sets: how many times a component
// function runs, and when an effect runs after a change made outside the interface's own
// system, are where an implementation may differ from React.
import { engine } from '@dcl/sdk/ecs'
import ReactEcs, { Label, ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs'
import { BEFORE_UI, clock, turn } from '../clock'

const { useState, useEffect } = ReactEcs

let bump: (() => void) | undefined
let made = 0

// React runs a tick's effects once the tick's messages have left, so their lines reach the
// engine with the next tick; an implementation that runs them as the render ends logs them a
// tick sooner. The lines and their order are the same. So that two runs of a fixed number of
// ticks end on the same line, nothing is logged in the last few.
const QUIET_FROM = 36
function log(line: string) {
  if (clock.t < QUIET_FROM) console.log(line)
}

// State that only a system changes.
function Counter() {
  const [count, setCount] = useState(0)
  const [steps, setSteps] = useState(() => 100)
  bump = () => {
    setCount(count + 1)
    setSteps((before) => before + 1)
    setSteps((before) => before * 2)
  }
  return <Label value={`count ${count}, steps ${steps}`} />
}

function Child(props: { name: string; dep: number }) {
  useEffect(() => {
    log(`effect: ${props.name} ${props.dep}`)
    return () => log(`cleanup: ${props.name} ${props.dep}`)
  }, [props.dep])
  return <Label value={`${props.name} ${props.dep}`} />
}

function Once(props: { name: string }) {
  useEffect(() => {
    log(`effect: ${props.name}, once`)
    return () => log(`cleanup: ${props.name}, once`)
  }, [])
  return <Label value={props.name} />
}

function Every() {
  useEffect(() => {
    const at = clock.t
    log(`effect: every render, ${at}`)
    return () => log(`cleanup: every render, ${at}`)
  })
  return null
}

function Parent(props: { dep: number; both: boolean }) {
  const [seen, setSeen] = useState(-1)
  useEffect(() => {
    log(`effect: parent ${props.dep}`)
    // shows a tick after `dep` does
    setSeen(props.dep)
    return () => log(`cleanup: parent ${props.dep}`)
  }, [props.dep])
  return (
    <UiEntity uiTransform={{ flexDirection: 'column' }}>
      <Label value={`parent has ${props.dep}, saw ${seen}`} />
      <Child name="first" dep={props.dep} />
      {props.both && <Child name="second" dep={Math.floor(props.dep / 2)} />}
      <Once name="inside" />
    </UiEntity>
  )
}

// An item numbered when it is made: the number stays with its key.
function Numbered(props: { key?: string; name: string }) {
  const [number] = useState(() => ++made)
  const [ticks, setTicks] = useState(0)
  useEffect(() => {
    setTicks(ticks + 1)
  }, [clock.t])
  return <Label value={`${props.name} is number ${number}, seen ${ticks}`} />
}

const orders = [['a', 'b', 'c'], ['c', 'a', 'b'], ['b', 'c'], ['b', 'd', 'c', 'a'], ['a']]

function Ui() {
  const t = clock.t
  return (
    <UiEntity uiTransform={{ width: '100%', height: '100%', flexDirection: 'column' }}>
      <Counter />
      <Every />
      {t % 12 < 9 && <Parent dep={Math.floor(t / 2)} both={t % 5 < 3} />}
      {turn(orders, 2).map((name) => (
        <Numbered key={name} name={name} />
      ))}
      {t % 8 < 4 ? <Once name="one or the other" /> : <Child name="one or the other" dep={0} />}
    </UiEntity>
  )
}

export function hooks() {
  engine.addSystem(() => {
    if (clock.t % 3 === 0 && bump) bump()
  }, BEFORE_UI - 1)
  ReactEcsRenderer.setUiRenderer(Ui)
}
