// url=<DCL_FIGMA_FILE>?node-id=15715-13
// source=components/ResultsBlogEntry/ResultsBlogEntry.tsx
// component=ResultsBlogEntry
// contract=1
// states=state
import figma from 'figma'
const instance = figma.selectedInstance

// `state` (default, hover) is the pointer or the list's selection (`active`), not a prop. product=white is the
// Explorer's light background; semi-transparent is the web and Creator Tools dark one. The older capture names the
// same two variants explorer and web.
const product = instance.getEnum('product', {
  white: 'explorer',
  'semi-transparent': 'web',
  explorer: 'explorer',
  web: 'web'
})

export default {
  example: figma.tsx`<ResultsBlogEntry product="${product}" title={title} summary={summary} term={term} image={image} />`,
  imports: ["import { ResultsBlogEntry } from '@dcl/one-ui'"],
  id: 'results-blog-entry'
}
