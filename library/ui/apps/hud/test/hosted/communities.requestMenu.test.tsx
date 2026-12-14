// A join request card's menu: the member menu with no picture, its header offering every friendship step,
// Gift where the host can gift, and Invite to Community right after Call. Other member menus keep their layout.
import { describe, it, expect, vi, afterEach, beforeEach } from 'vitest'
import { act, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { HostGifting } from '@explorer-core/hostContract'
import { PopupHost, resetPopups } from '../../design'
import { SessionProvider } from '../../features/session/SessionContext'
import { openMemberMenu, type MemberMenuOptions } from '../../features/communities/MemberMenu'
import type { CommunityMember } from '@explorer-core/engine/protocol'
import type { EngineSession } from '../../features/session/useEngineSession'
import { fakeSession } from '../harness'

let host: HostGifting | null = null
vi.mock('@hud-host', async (importOriginal) => ({
  ...(await importOriginal<object>()),
  get gifting() {
    return host
  }
}))

beforeEach(() => {
  host = { available: async () => true, pending: async () => [], open: vi.fn(async () => undefined), onSent: () => () => undefined, onTransfer: () => () => undefined }
})
afterEach(() => {
  act(() => resetPopups())
})

const MEMBER: CommunityMember = {
  address: '0xabcdef0000000000000000000000000000001234',
  name: 'Plain',
  role: 'member',
  hasClaimedName: false
}

const REQUEST_CARD: Partial<MemberMenuOptions> = { friendshipSteps: true, inviteAfterCall: true }

function open(over: Partial<MemberMenuOptions> = {}, tune: (s: EngineSession) => void = () => undefined): EngineSession {
  const session = fakeSession()
  session.profile.data = { ...session.profile.data!, address: '0xme', isGuest: false }
  session.communities.invitable = { kind: 'invitableCommunities', address: MEMBER.address, communities: [{ id: 'c8', name: 'Builders' }] }
  tune(session)
  render(
    <SessionProvider value={session}>
      <button type="button">anchor</button>
      <PopupHost />
    </SessionProvider>
  )
  act(() => {
    openMemberMenu(MEMBER, screen.getByRole('button', { name: 'anchor' }), 1, { communityActions: [], inWorld: true, onMessage: vi.fn(), onCall: vi.fn(), ...over })
  })
  return session
}

/** The menu's rows and separators, in order: a row by its label, a separator as '—'. */
const layout = (): string[] =>
  [...screen.getByRole('menu').querySelectorAll('[role="menuitem"], [role="separator"]')]
    .map((el) => (el.getAttribute('role') === 'separator' ? '—' : (el.textContent ?? '').trim()))
    .filter((t) => !/^Copy|^0x|^Plain/.test(t))

describe("a join request card's menu", () => {
  it('puts Invite to Community right after Call, then Gift, and draws no picture', async () => {
    open(REQUEST_CARD)
    await screen.findByRole('menuitem', { name: 'Gift' })
    expect(layout()).toEqual(['—', 'View Profile', 'Chat', 'Call', 'Invite to Community', 'Gift', '—', 'Block', 'Report'])
    expect(screen.getByRole('menu').querySelector('img')).toBeNull()
  })

  it.each([
    ['none', 'ADD FRIEND'],
    ['incoming', 'ACCEPT FRIEND'],
    ['requested', 'Request Sent, Cancel Request']
  ] as const)('offers a %s member the friendship step %s in its header', (rel, name) => {
    open(REQUEST_CARD, (s) => {
      if (rel === 'incoming') s.friends.received = [{ address: MEMBER.address, name: 'Plain' } as never]
      if (rel === 'requested') s.friends.sent = [{ address: MEMBER.address, name: 'Plain' } as never]
    })
    expect(within(screen.getByRole('menu')).getByRole('button', { name })).toBeInTheDocument()
  })

  it('cancels a sent friend request from the header', async () => {
    const s = open(REQUEST_CARD, (s) => {
      s.friends.sent = [{ address: MEMBER.address, name: 'Plain' } as never]
    })
    await userEvent.click(screen.getByRole('button', { name: 'Request Sent, Cancel Request' }))
    expect(s.friends.act).toHaveBeenCalledWith('cancel', MEMBER.address)
    expect(screen.queryByRole('menu')).toBeNull()
  })

  it('offers no friendship step while the friendships load', () => {
    open(REQUEST_CARD, (s) => {
      s.friends.loading = true
    })
    expect(screen.queryByRole('button', { name: /ADD FRIEND/ })).toBeNull()
  })
})

describe("a community card member's menu", () => {
  it('keeps Invite to Community last and no friendship step but removing a friend', async () => {
    open()
    await screen.findByRole('menuitem', { name: 'Gift' })
    expect(layout()).toEqual(['—', 'View Profile', 'Chat', 'Call', 'Gift', '—', 'Block', 'Report', 'Invite to Community'])
    expect(screen.queryByRole('button', { name: /ADD FRIEND/ })).toBeNull()
  })
})
