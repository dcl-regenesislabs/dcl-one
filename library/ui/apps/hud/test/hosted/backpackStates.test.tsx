import { describe, it, expect, vi } from 'vitest'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { BackpackPage } from '../../features/backpack/BackpackPage'
import styles from '../../features/backpack/BackpackPage.module.css'
import { fakeProfileState, fakeSession } from '../harness'

function renderBackpack(over: Record<string, unknown> = {}) {
  const s = fakeSession()
  const backpack = { ...s.backpack, open: true, list: [], total: 0, ...over }
  render(<BackpackPage backpack={backpack} emotes={s.emotes} profile={fakeProfileState()} onNavigate={vi.fn()} setEngineViewport={vi.fn()} />)
}

describe('backpack empty and loading states', () => {
  it('an empty category says so and links to the marketplace, with no detail panel', () => {
    renderBackpack()
    fireEvent.click(screen.getByRole('button', { name: 'Hat' }))
    expect(screen.getByText(/There are no items in this category\./)).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'Marketplace' })).toHaveAttribute('href', 'https://decentraland.org/marketplace')
    expect(screen.queryByText('No item selected')).toBeNull()
  })

  it('an empty search has its own message', async () => {
    renderBackpack()
    fireEvent.change(screen.getByPlaceholderText('Search item'), { target: { value: 'zzqq' } })
    expect(await screen.findByText(/meets this category or search criteria/, {}, { timeout: 2000 })).toBeInTheDocument()
  })

  it('shows a skeleton tile per slot while a page loads', () => {
    renderBackpack({ loading: true })
    expect(document.querySelectorAll('[aria-busy="true"] > span')).toHaveLength(16)
  })

  it('the catalogue says it is loading while its page is in flight', () => {
    renderBackpack({ loading: true })
    expect(screen.getByRole('region', { name: 'Catalog' })).toHaveAttribute('aria-busy', 'true')
  })

  it('the catalogue says it is loading while the search waits out its debounce, the old page still shown', async () => {
    renderBackpack({ list: [{ urn: 'urn:t', name: 'Blue Shirt', rarity: 'base', category: 'upper_body', equipped: false }], total: 1 })
    const catalog = screen.getByRole('region', { name: 'Catalog' })
    expect(catalog).toHaveAttribute('aria-busy', 'false')
    fireEvent.change(screen.getByPlaceholderText('Search item'), { target: { value: 'Shirt' } })
    expect(catalog).toHaveAttribute('aria-busy', 'true')
    expect(screen.getByRole('button', { name: 'Blue Shirt' })).toBeInTheDocument()
    await waitFor(() => expect(catalog).toHaveAttribute('aria-busy', 'false'), { timeout: 2000 })
  })
})

describe('backpack wearables that fail to load', () => {
  it('says the wearables could not be loaded and offers Retry, not an empty category', () => {
    const retry = vi.fn()
    renderBackpack({ failed: true, retry })
    expect(screen.getByText("Couldn't load your wearables")).toBeInTheDocument()
    expect(screen.queryByText(/There are no items in this category/)).toBeNull()
    expect(screen.queryByRole('link', { name: 'Marketplace' })).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }))
    expect(retry).toHaveBeenCalledTimes(1)
  })

  it('shows the skeleton, not the error, while Retry is in flight', () => {
    renderBackpack({ failed: true, loading: true })
    expect(screen.queryByText("Couldn't load your wearables")).toBeNull()
    expect(document.querySelectorAll('[aria-busy="true"] > span')).toHaveLength(16)
  })

  it('a category that loaded with no items still says there are none, with no Retry', () => {
    renderBackpack({ failed: false })
    fireEvent.click(screen.getByRole('button', { name: 'Hat' }))
    expect(screen.getByText(/There are no items in this category\./)).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull()
  })

  it('picking another slot while the page is failing asks for that category', () => {
    const query = vi.fn()
    const retry = vi.fn()
    renderBackpack({ failed: true, query, retry })
    query.mockClear()
    fireEvent.click(screen.getByRole('button', { name: 'Hat' }))
    expect(query).toHaveBeenLastCalledWith(expect.objectContaining({ category: 'hat', page: 0 }))
    expect(retry).not.toHaveBeenCalled()
  })
})

describe('backpack tabs', () => {
  it('switching tab clears the selected item', () => {
    const s = fakeSession()
    const backpack = { ...s.backpack, open: true, list: [{ urn: 'urn:t', name: 'Blue Shirt', rarity: 'base', category: 'upper_body', equipped: false }], total: 1 }
    render(<BackpackPage backpack={backpack} emotes={s.emotes} profile={fakeProfileState()} onNavigate={vi.fn()} setEngineViewport={vi.fn()} />)
    fireEvent.click(screen.getByRole('button', { name: 'Blue Shirt' }))
    expect(screen.queryByText('No item selected')).toBeNull()
    fireEvent.click(screen.getByRole('tab', { name: /emotes/i }))
    expect(screen.getByText('No item selected')).toBeInTheDocument()
  })
})

describe('backpack outfits', () => {
  const renderOutfits = (outfitSlots: number, outfitsLoaded = true) => {
    const s = fakeSession()
    const backpack = { ...s.backpack, open: true, outfitSlots, outfitsLoaded }
    render(<BackpackPage backpack={backpack} emotes={s.emotes} profile={fakeProfileState()} onNavigate={vi.fn()} setEngineViewport={vi.fn()} />)
    fireEvent.click(screen.getByRole('tab', { name: /saved outfits/i }))
  }

  it('without a NAME, five slots and the NAME banner', () => {
    renderOutfits(5)
    expect(screen.getAllByRole('button', { name: /^Save outfit in slot/ })).toHaveLength(5)
    expect(screen.getByText('Unlock 5 more Outfit slots by getting a NAME!')).toBeInTheDocument()
  })

  it('the slots say they are loading until the saved outfits arrive', () => {
    renderOutfits(5, false)
    expect(screen.getByRole('region', { name: 'Saved outfits' })).toHaveAttribute('aria-busy', 'true')
  })

  it('the slots are ready once the saved outfits arrived', () => {
    renderOutfits(5)
    expect(screen.getByRole('region', { name: 'Saved outfits' })).toHaveAttribute('aria-busy', 'false')
  })

  it('with a NAME, ten slots and no banner', () => {
    renderOutfits(10)
    expect(screen.getAllByRole('button', { name: /^Save outfit in slot/ })).toHaveLength(10)
    expect(screen.queryByText('Unlock 5 more Outfit slots by getting a NAME!')).toBeNull()
  })
})

describe('the saved outfits prompt to save', () => {
  const grey = { color: { r: 0.5, g: 0.5, b: 0.5, a: 1 } }
  const outfit = { bodyShape: '', eyes: grey, hair: grey, skin: grey, wearables: [], forceRender: [] }
  const prompting = () =>
    screen.getAllByRole('button', { name: /^Save outfit in slot/ }).filter((b) => b.classList.contains(styles.outfitFirstEmpty))

  const renderOutfits = (outfits: { slot: number; outfit: typeof outfit }[]) => {
    const s = fakeSession()
    const backpack = { ...s.backpack, open: true, outfitSlots: 10, outfitsLoaded: true, outfits }
    render(<BackpackPage backpack={backpack} emotes={s.emotes} profile={fakeProfileState()} onNavigate={vi.fn()} setEngineViewport={vi.fn()} />)
    fireEvent.click(screen.getByRole('tab', { name: /saved outfits/i }))
  }

  describe('when no slot holds an outfit', () => {
    it('should show the prompt on the first slot only', () => {
      renderOutfits([])
      expect(prompting().map((b) => b.getAttribute('aria-label'))).toEqual(['Save outfit in slot 1'])
    })
  })

  describe('when a slot holds an outfit', () => {
    it('should show the prompt on no slot', () => {
      renderOutfits([{ slot: 2, outfit }])
      expect(prompting()).toEqual([])
    })
  })

  describe('when only a second-row slot holds an outfit', () => {
    it('should show the prompt on no slot', () => {
      renderOutfits([{ slot: 7, outfit }])
      expect(prompting()).toEqual([])
    })
  })
})

describe('backpack section tabs', () => {
  it('Categories and Saved Outfits switch back and forth', () => {
    const s = fakeSession()
    render(<BackpackPage backpack={{ ...s.backpack, open: true }} emotes={s.emotes} profile={fakeProfileState()} onNavigate={vi.fn()} setEngineViewport={vi.fn()} />)
    fireEvent.click(screen.getByRole('tab', { name: /saved outfits/i }))
    expect(screen.getByRole('tab', { name: /saved outfits/i })).toHaveAttribute('aria-selected', 'true')
    fireEvent.click(screen.getByRole('tab', { name: /categories/i }))
    expect(screen.getByRole('tab', { name: /categories/i })).toHaveAttribute('aria-selected', 'true')
  })
})
