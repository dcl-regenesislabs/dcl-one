import '@testing-library/jest-dom/vitest'
import { act, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from 'vitest'
import { ContextMenu } from './ContextMenu'

const WALLET = '0x10e7f2a3b4c5d6e7f8a9b0c1d2e3f4a5b6ca7a92'
const LINK = 'https://decentraland.example/invite/0x10e7'

describe('the profile type of the menu header', () => {
  let write: Mock<(value: string) => Promise<void>>

  beforeEach(() => {
    vi.useFakeTimers()
    write = vi.fn<(value: string) => Promise<void>>().mockResolvedValue(undefined)
    vi.stubGlobal('navigator', { clipboard: { writeText: write } })
  })

  afterEach(() => {
    vi.unstubAllGlobals()
    vi.useRealTimers()
  })

  const menu = (header: { address?: string; inviteLink?: string; verified?: boolean; nameColor?: string } = {}) =>
    render(
      <ContextMenu
        aria-label="Profile menu"
        items={[
          { kind: 'header', type: 'profile', name: 'Mojito', ...header },
          { kind: 'separator' },
          { label: 'Profile' },
          { label: 'Exit', danger: true }
        ]}
      />
    )

  it("shows the name in the player's colour, the badge only when verified, and the wallet's first and last five characters", () => {
    menu({ address: WALLET, verified: true, nameColor: 'rgb(92, 199, 199)' })
    const name = screen.getByText('Mojito')
    expect(name.parentElement?.style.getPropertyValue('--menu-header-name')).toBe('rgb(92, 199, 199)')
    expect(screen.getByRole('img', { name: 'Verified' })).toBeInTheDocument()
    expect(screen.getByText('0x10e...a7a92')).toBeInTheDocument()
  })

  it('draws neither copy button, nor the badge, without a wallet, a link or a claimed name', () => {
    menu()
    expect(screen.getByText('Mojito')).toBeInTheDocument()
    expect(screen.queryByRole('img', { name: 'Verified' })).toBeNull()
    expect(screen.getAllByRole('menuitem').map((row) => row.textContent)).toEqual(['Profile', 'Exit'])
  })

  it('copies the whole wallet, says so in its label and to a screen reader, and goes back', async () => {
    menu({ address: WALLET })
    const copy = screen.getByRole('menuitem', { name: 'Copy wallet address' })
    await act(async () => void fireEvent.click(copy))
    expect(write).toHaveBeenCalledWith(WALLET)
    expect(copy).toHaveTextContent('Wallet copied!')
    expect(screen.getByRole('status')).toHaveTextContent('Wallet copied!')
    act(() => vi.advanceTimersByTime(1200))
    expect(copy).toHaveTextContent('0x10e...a7a92')
  })

  it('keeps the wallet in its label and reports the failure when the clipboard refuses', async () => {
    write.mockRejectedValue(new Error('denied'))
    menu({ address: WALLET })
    const copy = screen.getByRole('menuitem', { name: 'Copy wallet address' })
    await act(async () => void fireEvent.click(copy))
    expect(copy).toHaveTextContent('0x10e...a7a92')
    expect(screen.getByRole('status')).toHaveTextContent('Could not copy the wallet address')
  })

  it('copies the invite link from INVITE FRIENDS, drawn only with a link', async () => {
    menu({ inviteLink: LINK })
    const invite = screen.getByRole('menuitem', { name: 'Invite Friends' })
    await act(async () => void fireEvent.click(invite))
    expect(write).toHaveBeenCalledWith(LINK)
    expect(invite).toHaveTextContent('Link copied!')
    expect(screen.getByRole('status')).toHaveTextContent('Link copied!')
  })

  it('leaves the Tab stop on the first row, and the arrow keys reach the copy buttons', () => {
    menu({ address: WALLET, inviteLink: LINK })
    const rows = screen.getAllByRole('menuitem')
    expect(rows.map((row) => row.getAttribute('tabindex'))).toEqual(['-1', '-1', '0', '-1'])
    const profile = screen.getByRole('menuitem', { name: 'Profile' })
    profile.focus()
    fireEvent.keyDown(profile, { key: 'ArrowUp' })
    expect(screen.getByRole('menuitem', { name: 'Invite Friends' })).toHaveFocus()
    fireEvent.keyDown(document.activeElement!, { key: 'Home' })
    expect(screen.getByRole('menuitem', { name: 'Copy wallet address' })).toHaveFocus()
  })
  it('treats an empty wallet as none: no copy button that would copy nothing', () => {
    menu({ address: '' })
    expect(screen.queryByRole('menuitem', { name: 'Copy wallet address' })).toBeNull()
  })

  it('makes the first copy button the Tab stop when the menu has no enabled row', () => {
    render(
      <ContextMenu
        aria-label="Profile menu"
        items={[
          { kind: 'header', type: 'profile', name: 'Mojito', address: WALLET, inviteLink: LINK },
          { label: 'Profile', disabled: true }
        ]}
      />
    )
    expect(screen.getByRole('menuitem', { name: 'Copy wallet address' })).toHaveAttribute('tabindex', '0')
    expect(screen.getByRole('menuitem', { name: 'Invite Friends' })).toHaveAttribute('tabindex', '-1')
  })

  it('makes INVITE FRIENDS the Tab stop when there is no wallet and no enabled row', () => {
    render(<ContextMenu aria-label="Profile menu" items={[{ kind: 'header', type: 'profile', name: 'Mojito', inviteLink: LINK }]} />)
    expect(screen.getByRole('menuitem', { name: 'Invite Friends' })).toHaveAttribute('tabindex', '0')
  })
})

describe('the panel surface and its footer', () => {
  it('draws the footer after the rows on the same surface, outside the menu and its arrow keys', () => {
    render(
      <ContextMenu
        aria-label="Profile menu"
        surface="panel"
        items={[{ label: 'Profile' }, { label: 'Exit' }]}
        footer={<a href="/terms">Terms of Service</a>}
      />
    )
    const menu = screen.getByRole('menu', { name: 'Profile menu' })
    const link = screen.getByRole('link', { name: 'Terms of Service' })
    expect(menu).not.toContainElement(link)
    expect(menu.parentElement).toContainElement(link)
    const exit = screen.getByRole('menuitem', { name: 'Exit' })
    expect(exit.compareDocumentPosition(link) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
    link.focus()
    fireEvent.keyDown(link, { key: 'ArrowDown' })
    expect(link).toHaveFocus()
  })

  it('keeps the surface on the menu itself without a footer', () => {
    render(<ContextMenu aria-label="Plain" surface="panel" width={270} items={[{ label: 'Profile' }]} />)
    expect(screen.getByRole('menu', { name: 'Plain' }).style.getPropertyValue('--menu-width')).toBe('270px')
  })
})

describe("the Explorer's header on another player", () => {
  let write: Mock<(value: string) => Promise<void>>

  beforeEach(() => {
    vi.useFakeTimers()
    write = vi.fn<(value: string) => Promise<void>>().mockResolvedValue(undefined)
    vi.stubGlobal('navigator', { clipboard: { writeText: write } })
  })

  afterEach(() => {
    vi.unstubAllGlobals()
    vi.useRealTimers()
  })

  const menu = (action?: React.ReactNode) =>
    render(
      <ContextMenu
        aria-label="Player menu"
        items={[
          { kind: 'header', type: 'profile', name: 'Mojito', tag: '#a7a9', address: WALLET, copyName: 'Mojito#a7a9', addressLook: 'line', action },
          { kind: 'separator' },
          { label: 'View Profile' }
        ]}
      />
    )

  it('copies the name and the wallet, each from its own line, and says so in its place', async () => {
    menu()
    fireEvent.click(screen.getByRole('menuitem', { name: 'Copy name' }))
    await act(async () => {})
    expect(write).toHaveBeenLastCalledWith('Mojito#a7a9')
    expect(screen.getByRole('menuitem', { name: 'Copy name' })).toHaveTextContent('Name copied!')
    fireEvent.click(screen.getByRole('menuitem', { name: 'Copy wallet address' }))
    await act(async () => {})
    expect(write).toHaveBeenLastCalledWith(WALLET)
    expect(screen.getByRole('menuitem', { name: 'Copy wallet address' })).toHaveTextContent('Wallet copied!')
  })

  it("draws the host's action under the wallet", () => {
    menu(<button type="button">Remove Friend</button>)
    expect(screen.getByRole('button', { name: 'Remove Friend' })).toBeInTheDocument()
  })

  it("draws the player's picture before the name, and none without one", () => {
    const head = (avatar?: React.ReactNode) => (
      <ContextMenu
        aria-label="Player menu"
        items={[{ kind: 'header', type: 'profile', name: 'Mojito', address: WALLET, copyName: 'Mojito', addressLook: 'line', avatar }]}
      />
    )
    const view = render(head())
    expect(screen.queryByRole('img')).not.toBeInTheDocument()
    view.rerender(head(<img alt="Mojito's picture" src="mojito.png" />))
    const picture = screen.getByRole('img', { name: "Mojito's picture" })
    const name = screen.getByRole('menuitem', { name: 'Copy name' })
    expect(picture.compareDocumentPosition(name) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
  })

  it('keeps the name, its tag and its badge together, apart from the copy icon', () => {
    render(
      <ContextMenu
        aria-label="Player menu"
        items={[{ kind: 'header', type: 'profile', name: 'Mojito', tag: '#a7a9', verified: true, copyName: 'Mojito#a7a9', addressLook: 'line' }]}
      />
    )
    const run = screen.getByText('Mojito').parentElement as HTMLElement
    expect(run).toHaveTextContent('Mojito#a7a9')
    expect(run).toContainElement(screen.getByRole('img', { name: 'Verified' }))
    expect(run.parentElement).toBe(screen.getByRole('menuitem', { name: 'Copy name' }))
  })
})
