// A sweep: one element for each prop of a component, each walking through the values that
// prop accepts, a new one every second tick. In the ticks between, the element shows a plain
// value of the prop (`base`), so every value is arrived at from that one and left for it.
//
// The plain value in between is there for the SDK's adapter, which compares one tick's props
// with the last and takes any two of 0, `undefined`, `''`, `false` and `NaN` for the same
// (`differs: zero then absent` in `differences.tsx`). A `base` is none of those once parsed, so
// what React sends for a value is what that value alone is written as.
import ReactEcs, { UiEntity } from '@dcl/sdk/react-ecs'
import { clock } from './clock'

/** In a row's `values`: the prop is not given at all, which is not the same as `undefined`. */
export const ABSENT = { absent: true }

export type Row = {
  /** What the row is of, which is also the element's key. */
  name: string
  component: unknown
  base: unknown
  values: unknown[]
  /** The element's props for one of the values. */
  props: (value: any) => Record<string, unknown>
}

/** `{ [name]: value }`, or nothing for `ABSENT`. */
export function given(name: string, value: unknown): Record<string, unknown> {
  return value === ABSENT ? {} : { [name]: value }
}

/** The value a row shows at the tick: `base` at odd ticks, the next of `values` at even ones. */
export function shown(row: Pick<Row, 'base' | 'values'>): unknown {
  const t = clock.t
  return t % 2 === 1 ? row.base : row.values[(t >> 1) % row.values.length]
}

/** How many ticks show every value of every row once. */
export function ticksFor(rows: Row[]): number {
  return 2 * Math.max(...rows.map((row) => row.values.length)) + 2
}

export function sweep(rows: Row[]) {
  console.log(`sweep: ${rows.length} rows, ${ticksFor(rows)} ticks to show every value`)
  return function Ui() {
    return (
      <UiEntity uiTransform={{ width: '100%', height: '100%', flexDirection: 'column' }}>
        {rows.map((row) => ReactEcs.createElement(row.component as any, { ...row.props(shown(row)), key: row.name }))}
      </UiEntity>
    )
  }
}
