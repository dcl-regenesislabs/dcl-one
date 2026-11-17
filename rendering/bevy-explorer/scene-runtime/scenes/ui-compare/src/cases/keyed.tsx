// A keyed list that is reordered, inserted into and removed from, between siblings that have
// no key. One key changes the type of element it names, and some keys are numbers.
import ReactEcs, { Label, ReactEcsRenderer, UiEntity } from '@dcl/sdk/react-ecs'
import { clock, turn } from '../clock'

const orders: (string | number)[][] = [
  ['a', 'b', 'c', 'd'],
  ['d', 'a', 'b', 'c'],
  ['b', 'a', 'd', 'c'],
  ['c', 'd', 'a', 'b'],
  ['a', 'c'],
  ['e', 'a', 'c', 'f'],
  ['f', 'e', 'c', 'a', 'g'],
  ['g', 'a', 'c', 'e', 'f'],
  ['c'],
  [],
  [1, 2, 'h'],
  ['h', 2, 1],
  [2, 'x', 'h', 1],
  ['a', 2, 'x', 'h', 'b'],
  ['b', 'x', 'a'],
  ['a', 'b', 'x'],
  ['x', 'y', 'z', 'a', 'b'],
  ['z', 'y', 'x', 'b', 'a']
]

// An item that is a component over two entities, one inside the other.
function Item(props: { key?: string | number; name: string | number }) {
  return (
    <UiEntity uiTransform={{ width: 120, height: 24 }}>
      <Label value={`item ${props.name}`} />
    </UiEntity>
  )
}

function Ui() {
  const order = turn(orders)
  // every third tick, the item called `a` is a bare label under the same key
  const bare = clock.t % 3 === 0
  return (
    <UiEntity uiTransform={{ width: '100%', height: '100%', flexDirection: 'column' }}>
      <Label value="before the list" />
      {order.map((name) =>
        name === 'a' && bare ? <Label key={name} value="a, bare" /> : <Item key={name} name={name} />
      )}
      <Label value={`after ${order.length}`} />
      {order.map((name) => (
        <UiEntity key={name} uiTransform={{ width: 10, height: 10 }} />
      ))}
    </UiEntity>
  )
}

export function keyed() {
  ReactEcsRenderer.setUiRenderer(Ui)
}
