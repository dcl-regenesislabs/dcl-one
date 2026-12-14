// url=<DCL_FIGMA_FILE>?node-id=4731-91007
// source=components/CreditsPack/CreditsPack.tsx
// component=CreditsPack
// contract=1
// states=viewport

// Hand-written component: viewport is CSS media queries (64px tall below 600px) and hover is CSS, so the mapping keeps
// only what changes the API: whether the pack is the picked one, and its USD price. The Credits figure is the pack's.
import figma from 'figma'

const instance = figma.selectedInstance
const usd = instance.getString('usd#18100:0')
const checked = instance.getEnum('state', { default: 'false', hover: 'false', selected: 'true' })

export default {
  example: figma.tsx`<CreditsPack name={groupName} value={packId} checked={${checked}} onSelect={selectPack} credits={credits} usd="${usd}" />`,
  imports: ["import { CreditsPack } from '@dcl/one-ui'"],
  id: 'credits-pack'
}
