// url=<DCL_FIGMA_FILE>?node-id=16809-46167
// source=components/SearchBar/SearchBar.tsx
// component=SearchBar
// contract=1
// states=state
import figma from 'figma'
const instance = figma.selectedInstance

// The web product's field. `state` (idle, hover, focused, filled and the panels) is the field's own state and the
// caller's results, not a prop; `size` is `fieldSize`, with `md/mobile` the 40px phone size.
const fieldSize = instance.getEnum('size', {
  lg: 'lg',
  'md/mobile': 'md',
  sm: 'sm',
  xs: 'xs'
})

export default {
  example: figma.tsx`<SearchBar appearance="semiTransparent" fieldSize="${fieldSize}" label="Search" placeholder="Search" value={value} onValueChange={setValue} onClear={clear} leading={<GeneralSearch />} />`,
  imports: ["import { GeneralSearch, SearchBar } from '@dcl/one-ui'"],
  id: 'search-bar-semi-transparent'
}
