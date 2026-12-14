// What the native core does not render, and has to say so rather than render something else:
// React's `memo` here, standing for everything of React's that is not a function component, a
// fragment, a context provider or an `entity`. Not compared in the tests, since React renders
// it: for looking at. In the guest every tick is a scene error that names `react.memo`, nothing
// is sent, and the engine ends the scene for that.
import { memo } from 'react'
import ReactEcs, { Label, ReactEcsRenderer } from '@dcl/sdk/react-ecs'

const Memoised = memo(function Plain() {
  return <Label value="memoised" />
})

export function unsupported() {
  ReactEcsRenderer.setUiRenderer(() => ReactEcs.createElement(Memoised as any))
}
