// `Input` and `Dropdown` with props that change, appear and disappear, and both mounting and
// unmounting. Nothing is typed or chosen here: the engine in these tests does not answer.
import { Color4 } from '@dcl/sdk/math'
import ReactEcs, { Dropdown, Input, ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs'
import { clock, turn } from '../clock'

let typed = ''
let chosen = 0

function Ui() {
  const t = clock.t
  return (
    <UiEntity uiTransform={{ width: '100%', height: '100%', flexDirection: 'column' }}>
      <Input
        placeholder={turn(['name', 'your name'], 4)}
        placeholderColor={turn([undefined, Color4.Gray()], 3)}
        color={turn([undefined, Color4.White(), Color4.Black()])}
        disabled={t % 5 === 4}
        fontSize={turn([undefined, 16, '2vw' as const])}
        font={turn([undefined, 'monospace' as const])}
        textAlign={turn([undefined, 'middle-left' as const, 'middle-center' as const])}
        uiTransform={{ width: 200, height: 30 + (t % 2) }}
        uiBackground={turn([undefined, { color: Color4.Black() }], 2)}
        onChange={t % 3 === 0 ? undefined : (value) => (typed = value)}
        onSubmit={t % 4 === 0 ? undefined : (value) => (typed = `${value}!`)}
      />
      <Input
        placeholder="with a value"
        value={turn(['abc', 'abcd', 'abcd', 'x'], 2)}
        onChange={(value) => (typed = value)}
        disabled={false}
      />
      {t % 6 < 4 && <Input placeholder={`comes and goes ${t}`} disabled={false} onSubmit={() => {}} />}
      <Dropdown
        options={turn([['one', 'two'], ['one', 'two', 'three'], [], ['only']], 2)}
        selectedIndex={t % 2}
        disabled={t % 7 === 6}
        color={turn([undefined, Color4.Red()], 3)}
        fontSize={turn([undefined, 12])}
        font={turn([undefined, 'serif' as const], 2)}
        textAlign={turn([undefined, 'top-center' as const], 4)}
        uiTransform={{ width: 150, height: 30 }}
        onChange={t % 3 === 1 ? undefined : (index) => (chosen = index)}
      />
      <Dropdown options={['a', 'b']} acceptEmpty={t % 4 < 2} emptyLabel={turn([undefined, 'choose', 'pick one'])} />
      {t % 5 < 2 ? (
        <Dropdown options={[`chosen ${chosen}`, `typed ${typed}`]} selectedIndex={1} onChange={() => {}} />
      ) : (
        <Input placeholder="in the dropdown's place" disabled={true} />
      )}
    </UiEntity>
  )
}

export function inputs() {
  ReactEcsRenderer.setUiRenderer(Ui)
}
