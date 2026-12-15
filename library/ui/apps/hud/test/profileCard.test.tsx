import { describe, it, expect, vi, afterEach } from 'vitest'
import { fireEvent, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { ProfileCardPresentation } from '../features/chat/ProfileCardPresentation'
import { PopupHost, resetPopups } from '../design'

// The popup store is a module singleton — clear it between tests so open dialogs don't leak.
afterEach(resetPopups)

// DOMAIN: profile-card — the shared popover (chat / friends / world avatar click): the
// relationship-driven friendship button and the menu items.
const ALICE = { address: '0xalice', name: 'Alice' }

const EVERY_ROW = {
  onMention: vi.fn(),
  onViewProfile: vi.fn(),
  onMessage: vi.fn(),
  onCall: vi.fn(),
  onSetHushed: vi.fn(),
  onGift: vi.fn(),
  onJump: vi.fn(),
  onReport: vi.fn(),
  onBlock: vi.fn(),
  inviteItems: [{ label: 'Builders' }]
}

/** The menu's rows in order, without the head's copy buttons (they carry a name of their own). */
function rowLabels(): (string | null)[] {
  return within(screen.getByRole('menu', { name: 'Options for Alice' }))
    .getAllByRole('menuitem')
    .filter((row) => !row.hasAttribute('aria-label'))
    .map((row) => row.textContent)
}

function renderCard(props: Partial<React.ComponentProps<typeof ProfileCardPresentation>> = {}): { onClose: () => void } {
  const onClose = vi.fn()
  // PopupHost renders the imperative confirm (Block) opened via showConfirm.
  render(
    <>
      <ProfileCardPresentation user={ALICE} x={20} y={20} me={{ address: '0xme' }} onClose={onClose} {...props} />
      <PopupHost />
    </>
  )
  return { onClose }
}

describe('profile-card actions', () => {
  it("draws the user's picture with no online dot", () => {
    renderCard({ user: { ...ALICE, picture: 'alice.png' } })
    expect(screen.getByRole('img', { name: 'Alice' }).parentElement?.querySelector('[class*="hudDot"]')).toBeNull()
  })

  it('an incoming request offers a single Accept Friend', async () => {
    const onAcceptRequest = vi.fn()
    renderCard({ relationship: 'incoming', onAcceptRequest, onAddFriend: vi.fn() })
    expect(screen.queryByRole('button', { name: /Add Friend/i })).toBeNull()
    await userEvent.click(screen.getByRole('button', { name: 'Accept Friend' }))
    expect(onAcceptRequest).toHaveBeenCalledWith(expect.objectContaining({ address: '0xalice' }))
  })

  it('a blocked user gets no friendship button and no Block', () => {
    renderCard({ relationship: 'blocked', onAddFriend: vi.fn(), onBlock: vi.fn() })
    expect(screen.queryByRole('button', { name: /Add Friend/i })).toBeNull()
    expect(screen.queryByRole('menuitem', { name: 'Block' })).toBeNull()
  })

  it('lists its rows in the user menu\'s order, Report and Block past a separator', () => {
    renderCard({ relationship: 'friend', ...EVERY_ROW })
    expect(rowLabels()).toEqual(['Mention', 'View Profile', 'Chat', 'Call', 'Hush', 'Gift', 'Jump to Location', 'Invite to Community', 'Report', 'Block'])
    const menu = screen.getByRole('menu', { name: 'Options for Alice' })
    const separators = within(menu).getAllByRole('separator')
    expect(separators).toHaveLength(2)
    const report = within(menu).getByRole('menuitem', { name: 'Report' })
    expect(separators[1].compareDocumentPosition(report) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
    expect(separators[1].nextElementSibling).toBe(report)
  })

  it("a friend request's menu offers the profile and, past a separator, Block and Report", () => {
    renderCard({ relationship: 'incoming', context: 'request', onAcceptRequest: vi.fn(), ...EVERY_ROW })
    expect(rowLabels()).toEqual(['View Profile', 'Block', 'Report'])
    expect(screen.getByRole('button', { name: 'Accept Friend' })).toBeInTheDocument()
  })

  it("a blocked list's menu offers the profile alone, with no friendship button", () => {
    renderCard({ relationship: 'blocked', context: 'blocked', onAddFriend: vi.fn(), ...EVERY_ROW })
    expect(rowLabels()).toEqual(['View Profile'])
    expect(within(screen.getByRole('dialog', { name: 'Profile' })).queryByRole('button')).toBeNull()
  })

  it("the user's own card is the head alone", () => {
    renderCard({ me: { address: '0xALICE' }, onAddFriend: vi.fn(), ...EVERY_ROW })
    expect(rowLabels()).toEqual([])
    expect(screen.queryByRole('separator')).toBeNull()
    expect(screen.getByRole('menuitem', { name: 'Copy name' })).toBeInTheDocument()
  })

  it.each([
    ['none', 'Add Friend', 'onAddFriend'],
    ['incoming', 'Accept Friend', 'onAcceptRequest'],
    ['requested', 'Request Sent Cancel Request', 'onCancelRequest'],
    ['friend', 'Friend Remove Friend', 'onUnfriend']
  ] as const)('a %s user gets the friendship button %s, which closes the card and runs its step', async (relationship, name, step) => {
    const run = vi.fn()
    const { onClose } = renderCard({ relationship, [step]: run })
    await userEvent.click(screen.getByRole('button', { name }))
    expect(onClose).toHaveBeenCalled()
    expect(run).toHaveBeenCalledWith(expect.objectContaining({ address: '0xalice' }))
  })

  it('moves between its rows with the arrow keys, and keeps them from the page', () => {
    renderCard({ relationship: 'friend', ...EVERY_ROW })
    const heard = vi.fn()
    document.addEventListener('keydown', heard)
    const mention = screen.getByRole('menuitem', { name: 'Mention' })
    mention.focus()
    fireEvent.keyDown(mention, { key: 'ArrowDown' })
    expect(screen.getByRole('menuitem', { name: 'View Profile' })).toHaveFocus()
    fireEvent.keyDown(document.activeElement as HTMLElement, { key: 'End' })
    expect(screen.getByRole('menuitem', { name: 'Block' })).toHaveFocus()
    document.removeEventListener('keydown', heard)
    expect(heard).not.toHaveBeenCalled()
  })

  it('View Profile opens the passport for the user', async () => {
    const onViewProfile = vi.fn()
    renderCard({ onViewProfile })
    await userEvent.click(screen.getByRole('menuitem', { name: 'View Profile' }))
    expect(onViewProfile).toHaveBeenCalledWith(expect.objectContaining({ address: '0xalice' }))
  })

  it('Block closes the card and hands the user to onBlock', async () => {
    const onBlock = vi.fn()
    const { onClose } = renderCard({ onBlock })
    await userEvent.click(screen.getByRole('menuitem', { name: 'Block' }))
    expect(onClose).toHaveBeenCalled()
    expect(onBlock).toHaveBeenCalledWith(expect.objectContaining({ address: '0xalice' }))
  })
})

