// The HUD Friends panel for the real-browser test (library/ui/test/friends-panel.browser.build.test.ts): the real
// FriendsPanel with one online friend, one received and one sent request and one blocked account, at HUD scale 1.
import { createRoot } from 'react-dom/client'
import '@dcl/one-ui/foundations.css'
import '../../styles/tokens.css'
import '../../styles/page.css'
import { FriendsPanel } from '../../features/friends/FriendsPanel'
import type { FriendsState } from '../../features/session/useEngineSession'

const address = (n: number) => '0x' + String(n).padStart(40, '0')
const player = { name: 'PlayerName', claimed: true, nameColor: { r: 0.8, g: 1, b: 0.45 } }
const createdAt = Date.UTC(2026, 0, 12)
const noop = () => undefined
const friends: FriendsState = {
  open: true,
  toggle: noop,
  close: noop,
  available: true,
  loading: false,
  list: [{ ...player, address: address(1), status: 'online' }],
  received: [{ ...player, address: address(2), id: 'r', createdAt, message: 'Hi! Do you want to explore?' }],
  sent: [{ ...player, address: address(3), id: 's', createdAt, message: 'Hi! Do you want to explore?' }],
  blocked: [address(4)],
  blockedUsers: [{ ...player, address: address(4) }],
  blockedBy: [],
  pending: new Set(),
  act: noop,
  mutuals: {},
  loadMutuals: noop,
  friendCounts: {},
  loadFriendCount: noop
}

document.documentElement.style.setProperty('--ui-scale', '1')
document.documentElement.style.setProperty('--rail-panel-left', '8px')
createRoot(document.getElementById('root')!).render(
  <FriendsPanel friends={friends} onMessage={noop} onJump={async () => null} />
)
