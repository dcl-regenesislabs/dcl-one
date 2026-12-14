// url=<DCL_FIGMA_FILE>?node-id=16321-172
// source=components/FriendEntry/FriendEntry.tsx
// component=FriendEntry
// contract=1
// The host composes each row type from its own actions and aside, and the row draws hover itself.
// states=type,state
import figma from 'figma'

export default {
  example: figma.tsx`<FriendEntry appearance="hud" avatar={avatar} name={name} onOpen={onOpen} onAvatarMenu={onAvatarMenu} actions={actions} />`,
  imports: ["import { FriendEntry } from '@dcl/one-ui'"],
  id: 'friend-entry',
  metadata: { nestable: true }
}
