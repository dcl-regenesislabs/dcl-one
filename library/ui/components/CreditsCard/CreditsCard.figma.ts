// url=<DCL_FIGMA_FILE>?node-id=18079-303742
// source=components/CreditsCard/CreditsCard.tsx
// component=CreditsCard
// contract=1
import figma from 'figma'

const instance = figma.selectedInstance
const amount = instance.getString('amount#3367:0')
const price = instance.getString('price#3367:13')
const recommended = instance.getBoolean('recommended#3367:26', {
  true: ' recommendedLabel={recommendedLabel}',
  false: ''
})
const platform = instance.getEnum('platform', { web: 'web', explorer: 'explorer' })
const size = instance.getEnum('size', { md: 'md', lg: 'lg' })
const viewport = instance.getEnum('viewport', { desktop: 'desktop', mobile: 'mobile' })
const selected = instance.getEnum('state', { default: 'false', hover: 'false', selected: 'true' })
const action = instance.getEnum('actions', {
  button: 'purchaseAction',
  stepper: 'quantityAction'
})

export default {
  example: figma.tsx`<CreditsCard platform="${platform}" size="${size}" viewport="${viewport}" selected={${selected}} action={${action}} name={groupName} value={packId} onSelect={selectPack} amount="${amount}" creditsLabel={creditsLabel} price="${price}" image={image}${recommended} />`,
  imports: ["import { CreditsCard } from '@dcl/one-ui'"],
  id: 'credits-card'
}
