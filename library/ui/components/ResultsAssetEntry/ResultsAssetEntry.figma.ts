// url=<DCL_FIGMA_FILE>?node-id=15714-19
// source=components/ResultsAssetEntry/ResultsAssetEntry.tsx
// component=ResultsAssetEntry
// contract=1
// `state` (default, hover) is the host option's hover or keyboard focus, not a prop.
// states=state
import figma from 'figma'
const instance = figma.selectedInstance

const product = instance.getEnum('product', {
  white: 'white',
  'semi-transparent': 'semiTransparent'
})
const creator = instance.getString('creator#15714:0')

export default {
  example: figma.tsx`<ResultsAssetEntry product="${product}" name={name} creator="${creator}" image={image} rarity={rarity} />`,
  imports: ["import { ResultsAssetEntry } from '@dcl/one-ui'"],
  id: 'results-asset-entry',
  metadata: { nestable: true }
}
