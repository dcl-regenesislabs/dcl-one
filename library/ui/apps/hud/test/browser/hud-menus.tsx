// The chat's conversation options and the gallery's photo options for the real-browser test
// (library/ui/test/hud-menus.browser.build.test.ts): the real Chat, idle-open on Nearby with one line, and the real
// ReelGrid with one photo. `?view=gallery` draws the grid instead of the chat. Escape stands in for the engine's
// Cancel action, which peels the cancel layers; every keydown and keyup (`<key> up`) that reaches the window, as the
// engine page's forwarding would hear it, is recorded in `window.engineKeys`.
import { createRoot } from 'react-dom/client'
import { dispatchCancelLayer } from '@explorer-core/lib/cancelLayers'
import type { GalleryPhoto } from '@explorer-core/engine/protocol'
import '../../../../foundations/foundations.css'
import '../../styles/tokens.css'
import '../../styles/page.css'
import { Chat } from '../../features/chat/Chat'
import { ReelGrid } from '../../features/gallery/ReelGrid'
import type { ChatLine, ChatState } from '../../features/session/useEngineSession'

declare global {
  interface Window {
    engineKeys: string[]
  }
}

window.engineKeys = []
window.addEventListener('keydown', (event) => {
  window.engineKeys.push(event.key)
  if (event.key === 'Escape') dispatchCancelLayer()
})
window.addEventListener('keyup', (event) => {
  window.engineKeys.push(`${event.key} up`)
})

const none = (): void => undefined
const line: ChatLine = { sender: '0xabc', message: 'gm everyone', channel: 'Nearby', messageId: 'm1', id: 1, ts: 1_700_000_000_000 }
const chat: ChatState = {
  messages: [line],
  send: none,
  playSound: none,
  react: none,
  sendReaction: none,
  onReaction: () => none,
  nearby: [line],
  bubbleText: none,
  channel: 'Nearby',
  select: none,
  conversations: [],
  openConversation: none,
  closeConversation: none,
  deleteHistory: none,
  communities: [],
  openCommunity: none,
  closeCommunity: none,
  open: true,
  toggle: none,
  members: [],
  speaking: new Set(),
  mention: none,
  pendingMention: null,
  consumeMention: none,
  unread: 0,
  setActive: none,
  nearbyUnread: 0,
  focusTick: 0,
  requestFocus: none
}

const pixel =
  'data:image/svg+xml,' +
  encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="4" height="3"><rect width="4" height="3" fill="#888"/></svg>')
const photo: GalleryPhoto = { id: 'p1', url: pixel, dateTime: '1707000000', isPublic: false }

const view = new URLSearchParams(location.search).get('view')

createRoot(document.getElementById('root')!).render(
  <div style={{ position: 'fixed', inset: 0, display: 'flex', alignItems: 'flex-end', gap: 24, padding: 24 }}>
    <button type="button">Before</button>
    {view === 'gallery' ? (
      <div style={{ width: 640, height: 480 }}>
        <ReelGrid
          photos={[photo]}
          layout={{
            columns: 2,
            tileWidth: 306,
            tileHeight: 230,
            groupByMonth: false,
            paddingTop: 30,
            paddingBottom: 30,
            paddingLeft: 30,
            monthSpacing: 20,
            optionButtonHeight: 41
          }}
          menu={{ showDelete: true, onSetPublic: async () => true, onDelete: none }}
          onOpen={none}
          onVisibleIndex={none}
          aria-label="Photos"
        />
      </div>
    ) : (
      <div style={{ position: 'relative', width: 400, height: 600 }}>
        <Chat chat={chat} me={{ address: '0xme', name: 'me' }} />
      </div>
    )}
    <button type="button">After</button>
  </div>
)
