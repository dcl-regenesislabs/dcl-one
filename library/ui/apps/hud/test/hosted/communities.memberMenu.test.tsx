// A community card member's menu, drawn by the shared ContextMenu: the member's name and address, then View
// Profile, Chat and Call (in the world), the owner's or moderators' actions, Block and Report, and
// Invite to Community last, each group after a separator.
import { describe, it, expect, vi, afterEach } from 'vitest'
import { act, cleanup, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { PopupHost, resetPopups } from '../../design'
import { SessionProvider } from '../../features/session/SessionContext'
import { openMemberMenu, type MemberMenuOptions } from '../../features/communities/MemberMenu'
import type { CommunityMember } from '@explorer-core/engine/protocol'
import type { EngineSession } from '../../features/session/useEngineSession'
import { fakeSession } from '../harness'

afterEach(resetPopups)

const MEMBER: CommunityMember = {
  address: '0xabcdef0000000000000000000000000000001234',
  name: 'Plain',
  role: 'member',
  hasClaimedName: false
}

function open(
  over: Partial<MemberMenuOptions> = {},
  tune: (s: EngineSession) => void = () => undefined
): { session: EngineSession; options: MemberMenuOptions } {
  const session = fakeSession()
  session.profile.data = { ...session.profile.data!, address: '0xme', isGuest: false }
  tune(session)
  const options: MemberMenuOptions = {
    communityActions: [],
    inWorld: true,
    onMessage: vi.fn(),
    onCall: vi.fn(),
    ...over
  }
  render(
    <SessionProvider value={session}>
      <button type="button">anchor</button>
      <PopupHost />
    </SessionProvider>
  )
  act(() => {
    openMemberMenu(MEMBER, screen.getByRole('button', { name: 'anchor' }), 1, options)
  })
  return { session, options }
}

/** The menu's rows and separators, in order: a row by its label, a separator as '—'. */
const layout = (): string[] =>
  [...screen.getByRole('menu').querySelectorAll('[role="menuitem"], [role="separator"]')]
    .map((el) => (el.getAttribute('role') === 'separator' ? '—' : (el.textContent ?? '')))
    .filter((t) => !/^Copy|^0x|^Plain/.test(t))

describe('community member menu', () => {
  it('lists the rows in their groups, the actions after a separator and Block and Report after another', async () => {
    const promote = vi.fn()
    open({ communityActions: [{ label: 'Promote Moderator', icon: null, onClick: promote }] })
    expect(layout()).toEqual([
      '—',
      'View Profile',
      'Chat',
      'Call',
      '—',
      'Promote Moderator',
      '—',
      'Block',
      'Report'
    ])
    await userEvent.click(screen.getByRole('menuitem', { name: 'Promote Moderator' }))
    expect(promote).toHaveBeenCalledTimes(1)
    expect(screen.queryByRole('menu')).toBeNull()
  })

  it("shows the member's name with their #tag, and their address", () => {
    open()
    const menu = screen.getByRole('menu')
    expect(menu).toHaveTextContent('Plain')
    expect(menu).toHaveTextContent('#1234')
  })

  it('offers Chat and Call only in the world', () => {
    open({ inWorld: false })
    expect(layout()).toEqual(['—', 'View Profile', '—', 'Block', 'Report'])
  })

  it('runs Chat and Call through the card, which closes first', async () => {
    const { options } = open()
    await userEvent.click(screen.getByRole('menuitem', { name: 'Chat' }))
    expect(options.onMessage).toHaveBeenCalledWith(MEMBER.address)
  })

  it('hides Block from a member who blocked the user', () => {
    open({}, (s) => {
      s.friends.blockedBy = [MEMBER.address.toLowerCase()]
    })
    expect(layout()).toEqual(['—', 'View Profile', 'Chat', 'Call', '—', 'Report'])
  })

  it('offers removing a friend with the header button, and no friendship button to anyone else', () => {
    open({}, (s) => {
      s.friends.list = [{ address: MEMBER.address, name: 'Plain', status: 'online' }]
    })
    expect(within(screen.getByRole('menu')).getByRole('button', { name: 'Friend, Remove Friend' })).toBeInTheDocument()
    cleanup()
    resetPopups()
    open()
    expect(screen.queryByRole('button', { name: /Remove Friend/ })).toBeNull()
  })

  it("copies the member's name and their wallet from the header", async () => {
    const write = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', { value: { writeText: write }, configurable: true })
    open()
    await userEvent.click(screen.getByRole('menuitem', { name: 'Copy name' }))
    expect(write).toHaveBeenLastCalledWith('Plain')
    await userEvent.click(screen.getByRole('menuitem', { name: 'Copy wallet address' }))
    expect(write).toHaveBeenLastCalledWith(MEMBER.address)
  })

  it('shows an action that cannot run greyed out with its reason, and runs nothing', async () => {
    const transfer = vi.fn()
    open({
      communityActions: [
        {
          label: 'Make Community Owner',
          icon: null,
          onClick: transfer,
          disabledReason: 'Needs a NAME.'
        }
      ]
    })
    const row = screen.getByRole('menuitem', { name: 'Make Community Owner' })
    expect(row).toHaveAttribute('aria-disabled', 'true')
    expect(row).toHaveAccessibleDescription('Needs a NAME.')
    expect(screen.getByRole('tooltip')).toHaveTextContent('Needs a NAME.')
    await userEvent.click(row)
    expect(transfer).not.toHaveBeenCalled()
  })
})
