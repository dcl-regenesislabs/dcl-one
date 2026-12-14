// Children that are there on a condition: `cond && <X/>`, `null`, `undefined`, booleans,
// arrays inside arrays, fragments with and without a key, and components that return each of
// those. A child that is not there still holds its position among its siblings.
import React from 'react'
import ReactEcs, { Label, ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs'
import { clock } from '../clock'

function Nothing() {
  return null
}

// One element on even ticks, an array of two on odd ones.
function OneOrTwo(props: { name: string }): any {
  if (clock.t % 2 === 0) return <Label value={`${props.name} alone`} />
  return [<Label key="first" value={`${props.name} first`} />, <Label key="second" value={`${props.name} second`} />]
}

// A fragment at the top of what a component returns.
function Several(props: { count: number }) {
  return (
    <React.Fragment>
      <Label value="several: 0" />
      {props.count > 1 && <Label value="several: 1" />}
      {props.count > 2 ? <Label value="several: 2" /> : null}
    </React.Fragment>
  )
}

function Ui() {
  const t = clock.t
  return (
    <UiEntity uiTransform={{ width: '100%', height: '100%', flexDirection: 'column' }}>
      {t % 2 === 0 && <Label value="even" />}
      {t % 3 === 0 ? <Label value="third" /> : null}
      {t % 4 === 0 ? undefined : <Label value="not a fourth" />}
      {true}
      {false}
      {[
        <Label key="x" value="in an array" />,
        t % 5 < 2 && <Label key="y" value="sometimes in an array" />,
        [
          <Label key="z" value="in an array in an array" />,
          t % 3 === 1 ? <Label key="w" value="sometimes, two arrays deep" /> : null,
          t % 4 === 1 ? [<Label key="v" value="three arrays deep" />] : []
        ]
      ]}
      <React.Fragment>
        {t % 2 === 1 ? <Label value="in a fragment, odd" /> : null}
        <Label value="in a fragment" />
      </React.Fragment>
      {t % 6 < 3 ? (
        ReactEcs.createElement(React.Fragment, { key: 'keyed' } as any, <Label value="in a fragment with a key" />)
      ) : (
        <UiEntity key="keyed" uiTransform={{ width: 5, height: 5 }} />
      )}
      <Nothing />
      <OneOrTwo name="one or two" />
      <Several count={t % 4} />
      {t % 7 === 0 ? <Nothing /> : <Several count={1} />}
      <Label value="last" />
    </UiEntity>
  )
}

export function conditional() {
  ReactEcsRenderer.setUiRenderer(Ui as any)
}
