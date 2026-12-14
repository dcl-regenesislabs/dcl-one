// url=<DCL_FIGMA_FILE>?node-id=17818-189
// source=components/VideoCard/VideoCard.tsx
// component=VideoCard
// contract=1
// states=state,viewport
import figma from 'figma'

const instance = figma.selectedInstance
// The card follows the clip itself (default, hover, loading, playing, paused) and its width (desktop, mobile).
const state = instance.getEnum('state', { default: '', hover: '', loading: '', playing: '', paused: '' })
const viewport = instance.getEnum('viewport', { desktop: '', mobile: '' })

export default {
  example: figma.tsx`<VideoCard item={item} labels={labels}${state}${viewport} />`,
  imports: ["import { VideoCard } from '@dcl/one-ui'"],
  id: 'video-card'
}
