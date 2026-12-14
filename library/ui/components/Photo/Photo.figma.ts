// url=<DCL_FIGMA_FILE>?node-id=16447-59129
// source=components/Photo/Photo.tsx
// component=Photo
// contract=1
// states=state
import figma from 'figma'

const instance = figma.selectedInstance
const state = instance.getEnum('state', {
  loading: '',
  default: ' src={src} onOpen={onOpen}',
  hover: ' src={src} onOpen={onOpen} menu={menu}'
})

export default {
  example: figma.tsx`<Photo label={label}${state} />`,
  imports: ["import { Photo } from '@dcl/one-ui'"],
  id: 'photo'
}
