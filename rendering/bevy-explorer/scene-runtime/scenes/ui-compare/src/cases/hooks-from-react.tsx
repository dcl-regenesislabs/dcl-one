// Hooks a scene reaches by importing `react` itself, which `ReactEcs` does not hand out:
// `useRef`, `useMemo`, `useCallback`, `useReducer`, and `useContext` under a provider.
import { engine } from '@dcl/sdk/ecs'
import { createContext, useCallback, useContext, useEffect, useMemo, useReducer, useRef, useState } from 'react'
import ReactEcs, { Label, ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs'
import { BEFORE_UI, clock, turn } from '../clock'

const Theme = createContext('plain')

function Themed(props: { name: string }) {
  const theme = useContext(Theme)
  return <Label value={`${props.name} is ${theme}`} />
}

let add: ((amount: number) => void) | undefined

function Total() {
  const [total, dispatch] = useReducer((before: number, amount: number) => before + amount, 10)
  add = dispatch
  return <Label value={`total ${total}`} />
}

function Remembering() {
  const t = clock.t
  // what the tick was when this last rendered, kept without rendering again
  const last = useRef(0)
  const shown = last.current
  useEffect(() => {
    last.current = t
  })
  const third = Math.floor(t / 3)
  const memo = useMemo(() => ({ made: t }), [third])
  const callback = useCallback(() => `made at ${t}`, [Math.floor(t / 4)])
  const [first] = useState(t)
  return (
    <UiEntity uiTransform={{ flexDirection: 'column' }}>
      <Label value={`last rendered at ${shown}, first at ${first}`} />
      <Label value={`memo made at ${memo.made}`} />
      <Label value={`callback ${callback()}`} />
    </UiEntity>
  )
}

function Ui() {
  const t = clock.t
  return (
    <UiEntity uiTransform={{ width: '100%', height: '100%', flexDirection: 'column' }}>
      <Themed name="outside" />
      <Theme.Provider value={turn(['dark', 'light'], 3)}>
        <Themed name="inside" />
        <Theme.Provider value={`inner ${t % 2}`}>
          <Themed name="innermost" />
        </Theme.Provider>
        <Themed name="inside again" />
      </Theme.Provider>
      <Themed name="outside again" />
      <Total />
      {t % 9 < 7 && <Remembering />}
    </UiEntity>
  )
}

export function hooksFromReact() {
  engine.addSystem(() => {
    if (clock.t % 2 === 0 && add) add(clock.t)
  }, BEFORE_UI - 1)
  ReactEcsRenderer.setUiRenderer(Ui)
}
