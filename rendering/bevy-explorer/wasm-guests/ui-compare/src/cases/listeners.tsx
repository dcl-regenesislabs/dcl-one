// The four pointer listeners appearing and disappearing, alone and together, on `UiEntity`,
// `Label` and `Button`. Each is a new function every tick, as a scene's are. What the engine
// sees of them is the entity's `PointerEvents`.
import ReactEcs, { Button, Label, ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs'
import { clock } from '../clock'

let pressed = 0

function Ui() {
  const t = clock.t
  const press = () => {
    pressed += 1
  }
  return (
    <UiEntity uiTransform={{ width: '100%', height: '100%', flexDirection: 'column' }}>
      <UiEntity uiTransform={{ width: 20, height: 20 }} onMouseDown={t % 2 === 0 ? press : undefined} />
      <UiEntity
        uiTransform={{ width: 20, height: 20 }}
        onMouseUp={t % 3 === 0 ? press : undefined}
        onMouseDown={t % 4 < 2 ? press : undefined}
        onMouseLeave={t % 5 < 3 ? press : undefined}
        onMouseEnter={t % 6 < 3 ? press : undefined}
      />
      <UiEntity uiTransform={{ width: 20, height: 20 }} onMouseEnter={press} onMouseLeave={press} />
      {t % 7 < 4 && <UiEntity uiTransform={{ width: 20, height: 20 }} onMouseDown={press} onMouseUp={press} />}
      <Label value={`pressed ${pressed}`} onMouseDown={t % 3 === 1 ? press : undefined} />
      <Button value="always" onMouseDown={press} />
      <Button value="sometimes" onMouseDown={t % 2 === 1 ? press : undefined} onMouseUp={press} />
      <Button value="disabled at times" disabled={t % 4 === 3} onMouseDown={press} onMouseUp={press} onMouseEnter={press} />
    </UiEntity>
  )
}

export function listeners() {
  ReactEcsRenderer.setUiRenderer(Ui)
}
