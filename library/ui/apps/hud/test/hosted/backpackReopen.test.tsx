import { describe, it, expect, vi } from 'vitest'
import { fireEvent, render, screen } from '@testing-library/react'
import { BackpackPage } from '../../features/backpack/BackpackPage'
import { SessionProvider } from '../../features/session/SessionContext'
import { fakeProfileState, fakeSession } from '../harness'

const EMOTES = Array.from({ length: 40 }, (_, i) => ({ urn: `urn:emote:${i}`, name: `Emote ${String(i).padStart(2, '0')}`, rarity: i % 2 === 0 ? 'epic' : 'base' }))

function renderBackpack(initialTab: 'wearables' | 'emotes' = 'wearables') {
  const s = fakeSession()
  const list = [{ urn: 'urn:hat', name: 'Cap', rarity: 'epic', category: 'hat', equipped: false }]
  const backpack = { ...s.backpack, open: true, list, total: 80, query: vi.fn() }
  const emotes = { ...s.emotes, list: EMOTES }
  const page = (open: boolean) => (
    <SessionProvider value={s}>
      <BackpackPage backpack={{ ...backpack, open }} emotes={emotes} profile={fakeProfileState()} onNavigate={vi.fn()} setEngineViewport={vi.fn()} initialTab={initialTab} />
    </SessionProvider>
  )
  const view = render(page(true))
  return {
    query: backpack.query,
    reopen: () => {
      view.rerender(page(false))
      view.rerender(page(true))
    }
  }
}

const search = (): HTMLElement => screen.getByPlaceholderText('Search item')
const pick = (option: string): void => {
  if (screen.queryByRole('menuitemradio', { name: option }) == null) fireEvent.click(screen.getByRole('button', { name: /filter & sort/i }))
  fireEvent.click(screen.getByRole('menuitemradio', { name: option }))
}
const onPage = (n: number): void => {
  expect(screen.getByRole('button', { name: String(n) })).toHaveAttribute('aria-current', 'page')
}

describe('backpack reopening', () => {
  it('opens on the Categories, every category, the first page, no search, newest first and all items', () => {
    const { query, reopen } = renderBackpack()
    pick('Name A-Z')
    pick('Collectibles only')
    fireEvent.click(screen.getByRole('button', { name: 'Hat' }))
    fireEvent.change(search(), { target: { value: 'cap' } })
    fireEvent.click(screen.getByRole('button', { name: '2' }))
    fireEvent.click(screen.getByRole('tab', { name: 'Saved Outfits' }))

    reopen()

    expect(screen.getByRole('tab', { name: 'Categories' })).toHaveAttribute('aria-selected', 'true')
    expect(search()).toHaveValue('')
    onPage(1)
    expect(query).toHaveBeenLastCalledWith({ page: 0, pageSize: 16, category: undefined, search: undefined, orderBy: 'date', direction: 'desc', collectiblesOnly: false, smartOnly: false })
    fireEvent.click(screen.getByRole('button', { name: /filter & sort/i }))
    expect(screen.getByRole('menuitemradio', { name: 'Newest' })).toHaveAttribute('aria-checked', 'true')
    expect(screen.getByRole('menuitemradio', { name: 'All Items' })).toHaveAttribute('aria-checked', 'true')
  })

  it('opens on the tab its opener asked for', () => {
    const { reopen } = renderBackpack('emotes')
    fireEvent.click(screen.getByRole('tab', { name: 'Wearables' }))
    reopen()
    expect(screen.getByRole('tab', { name: 'Emotes' })).toHaveAttribute('aria-selected', 'true')
  })

  it('a search does not follow to the other tab', () => {
    renderBackpack()
    fireEvent.change(search(), { target: { value: 'jacket' } })
    fireEvent.click(screen.getByRole('tab', { name: 'Emotes' }))
    expect(search()).toHaveValue('')
    expect(screen.getByRole('button', { name: 'Emote 00' })).toBeInTheDocument()
  })

  it('Newest and Oldest order the owned emotes by when they were acquired', () => {
    const s = fakeSession()
    const list = [
      { urn: 'urn:base', name: 'Wave', rarity: 'base' },
      { urn: 'urn:old', name: 'Old', rarity: 'epic', firstAcquiredAt: 100, lastAcquiredAt: 100 },
      { urn: 'urn:new', name: 'New', rarity: 'common', firstAcquiredAt: 300, lastAcquiredAt: 300 }
    ]
    render(<BackpackPage backpack={{ ...s.backpack, open: true }} emotes={{ ...s.emotes, list }} profile={fakeProfileState()} onNavigate={vi.fn()} setEngineViewport={vi.fn()} initialTab="emotes" />)
    const cards = (): string[] => screen.getAllByRole('button', { name: /^(Wave|Old|New)$/ }).map((card) => card.getAttribute('aria-label') ?? card.textContent ?? '')
    expect(cards()).toEqual(['New', 'Old', 'Wave'])
    pick('Oldest')
    expect(cards()).toEqual(['Old', 'New', 'Wave'])
  })

  it.each([
    ['the sort', () => pick('Name Z-A')],
    ['the view', () => pick('Collectibles only')],
    ['the search', () => fireEvent.change(search(), { target: { value: 'Emote' } })]
  ])('the emotes go back to the first page when %s changes', (_what, change) => {
    renderBackpack('emotes')
    fireEvent.click(screen.getByRole('button', { name: '2' }))
    onPage(2)
    change()
    onPage(1)
  })
})
