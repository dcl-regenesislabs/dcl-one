// url=<DCL_FIGMA_FILE>?node-id=17135-296
// source=components/CommunityCard/CommunityCard.tsx
// component=CommunityCard
// contract=1
import figma from 'figma'
const instance = figma.selectedInstance

const name = instance.getString('name#17135:0')
const ownerName = instance.getString('owner#17135:8')
const description = instance.getString('description#17135:24')
const privacy = instance.getEnum('access', { public: 'public', private: 'private' })
const request = instance.getEnum('request', { none: '', sent: ' requestPending' })
const loading = instance.getEnum('state', { default: '', hover: '', loading: ' loading' })

export default {
  example: figma.tsx`<CommunityCard name="${name}" href={href} image={image} ownerName="${ownerName}" privacy="${privacy}" membersLabel={membersLabel} description="${description}"${request}${loading} />`,
  imports: ["import { CommunityCard } from '@dcl/one-ui'"],
  id: 'community-card'
}
