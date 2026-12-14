// The Buy Credits panel (features/credits/CreditsTopUpPanel): what each step shows, and what the buyer's presses
// call back. The host that draws it decides every step.
import { act, render, screen, within } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ARM_MS } from '../design/ArmedButton'
import { CreditsTopUpPanel } from '../features/credits/CreditsTopUpPanel'
import { packPrice, type CreditsTopUpHandlers, type CreditsTopUpView, type TopUpPack } from '../features/credits/topUpTypes'

const SMALL: TopUpPack = { id: 'pack_5', usd: 5.99, credits: 40 }
const BIG: TopUpPack = { id: 'pack_10', usd: 10, credits: 100, bestValue: true, artUrl: 'https://img.test/pack10.webp' }

function show(view: CreditsTopUpView, over: Partial<CreditsTopUpHandlers> = {}): CreditsTopUpHandlers {
  const handlers: CreditsTopUpHandlers = { onClose: vi.fn(), onBuy: vi.fn(), onRetry: vi.fn(), ...over }
  render(<CreditsTopUpPanel view={view} handlers={handlers} />)
  return handlers
}

beforeEach(() => vi.useFakeTimers())
afterEach(() => vi.useRealTimers())

describe('the Buy Credits panel', () => {
  it('lists each pack with its Credits and its price on the button that buys it, marks the recommended one, and shows the balance', () => {
    show({ step: 'packs', packs: [SMALL, BIG], balance: 12 })
    const dialog = within(screen.getByRole('dialog', { name: 'Choose your Credits Pack' }))
    expect(dialog.getByRole('heading', { name: 'Choose your Credits Pack' })).toBeInTheDocument()
    expect(dialog.getByText('My Credits Balance:').textContent).toBe('My Credits Balance:12')
    const packs = dialog.getAllByRole('listitem')
    expect(packs.map((p) => p.textContent)).toEqual(['40CREDITS$5.99', 'Recommended100CREDITS$10'])
    expect(within(packs[1]!).getByRole('button', { name: 'Buy 100 Credits for $10' }).textContent).toBe('$10')
    // The catalogue's own picture wins; its pack art is the card's image (the Credits mark is an icon).
    expect([...packs[1]!.querySelectorAll('img')].at(-1)?.getAttribute('src')).toBe('https://img.test/pack10.webp')
  })

  it.each([
    [[40, 100], ['stack3', 'chest']],
    [[40, 100, 260], ['stack1', 'stack3', 'chest']],
    // the design's four packs (Figma credits-pack-image): the glowing coins, the pair, the pile and the chest
    [[40, 100, 260, 540], ['coins', 'stack1', 'stack3', 'chest']]
  ])('gives the largest of %j packs the chest, and the others the pictures before it', (sizes, art) => {
    show({ step: 'packs', packs: sizes.map((credits, i) => ({ id: `p${i}`, usd: i + 1, credits })), balance: 0 })
    const drawn = screen.getAllByRole('listitem').map((li) => [...li.querySelectorAll('img')].at(-1)?.getAttribute('src')?.match(/pack-(stack\d|chest|coins)/)?.[1])
    expect(drawn).toEqual(art)
  })

  it('draws a pack the catalogue has no picture for by its place among the packs by size, the chest for the largest', () => {
    const packs: TopUpPack[] = [
      { id: 'c', usd: 25, credits: 260 },
      { id: 'a', usd: 5, credits: 40 },
      { id: 'd', usd: 50, credits: 540 },
      { id: 'b', usd: 10, credits: 100 },
      { id: 'e', usd: 99, credits: 1100 }
    ]
    show({ step: 'packs', packs, balance: 0 })
    const art = screen.getAllByRole('listitem').map((li) => [...li.querySelectorAll('img')].at(-1)?.getAttribute('src') ?? '')
    expect(art.map((src) => src.match(/pack-(stack\d|chest|coins)/)?.[1])).toEqual(['stack3', 'coins', 'chest', 'stack1', 'chest'])
  })

  it('closes the packs from the close-button at its corner, in the wide Explorer modal', () => {
    const handlers = show({ step: 'packs', packs: [SMALL, BIG], balance: 0 })
    const dialog = screen.getByRole('dialog', { name: 'Choose your Credits Pack' })
    expect(dialog).toHaveAttribute('data-size', 'wide')
    act(() => within(dialog).getByRole('button', { name: 'Close' }).click())
    expect(handlers.onClose).toHaveBeenCalledTimes(1)
    expect(handlers.onBuy).not.toHaveBeenCalled()
  })

  it('leaves the balance out when it could not be read', () => {
    show({ step: 'packs', packs: [SMALL], balance: null })
    expect(screen.queryByText('My Credits Balance:')).toBeNull()
  })

  it('BUY names its pack, and answers only once the packs have been up a moment', () => {
    const handlers = show({ step: 'packs', packs: [SMALL, BIG], balance: 12 })
    const buy = screen.getByRole('button', { name: 'Buy 100 Credits for $10' })
    act(() => buy.click())
    expect(handlers.onBuy).not.toHaveBeenCalled()
    act(() => vi.advanceTimersByTime(ARM_MS))
    act(() => buy.click())
    expect(handlers.onBuy).toHaveBeenCalledExactlyOnceWith('pack_10')
  })

  it('buys a pack pressed anywhere on its card, also only once the packs have been up a moment', () => {
    const handlers = show({ step: 'packs', packs: [SMALL, BIG], balance: 12 })
    const card = screen.getAllByRole('listitem')[0]!
    const art = [...card.querySelectorAll('img')].at(-1)!
    act(() => art.click())
    expect(handlers.onBuy).not.toHaveBeenCalled()
    expect(within(card).getByRole('button', { name: 'Buy 40 Credits for $5.99' }).getAttribute('aria-disabled')).toBe('true')
    act(() => vi.advanceTimersByTime(ARM_MS))
    expect(within(card).getByRole('button', { name: 'Buy 40 Credits for $5.99' }).hasAttribute('aria-disabled')).toBe(false)
    act(() => art.click())
    expect(handlers.onBuy).toHaveBeenCalledExactlyOnceWith('pack_5')
  })

  it('offers RETRY when the packs could not be loaded', () => {
    const handlers = show({ step: 'packsFailed' })
    act(() => screen.getByRole('button', { name: 'RETRY' }).click())
    expect(handlers.onRetry).toHaveBeenCalledTimes(1)
  })

  it('waits for the payment in the other tab, with a way back to its page', () => {
    const handlers = show({ step: 'waiting', pack: SMALL, url: 'https://pay.test/c/1' })
    expect(screen.getByRole('heading', { name: 'Complete your transaction in the browser window' })).toBeTruthy()
    const link = screen.getByRole('link', { name: 'Open the payment page' })
    expect(link.getAttribute('href')).toBe('https://pay.test/c/1')
    expect(link.getAttribute('target')).toBe('_blank')
    expect(link.getAttribute('rel')).toBe('noopener noreferrer')
    act(() => screen.getByRole('button', { name: 'CLOSE' }).click())
    expect(handlers.onClose).toHaveBeenCalledTimes(1)
  })

  it('is busy only while the payment page is asked for: waiting, its instruction and link are announced', () => {
    const view = render(<CreditsTopUpPanel view={{ step: 'creating', pack: SMALL }} handlers={{ onClose: vi.fn() }} />)
    expect(screen.getByRole('dialog')).toHaveAttribute('aria-busy', 'true')
    view.rerender(<CreditsTopUpPanel view={{ step: 'waiting', pack: SMALL, url: 'https://pay.test/c/1' }} handlers={{ onClose: vi.fn() }} />)
    // the step's status, the one around its text (the spinner in its header is a status of its own)
    const status = screen.getAllByRole('status').find((el) => el.textContent?.includes('Continue the purchase in your browser.'))!
    expect(status).toBeTruthy()
    expect(within(status).getByRole('link', { name: 'Open the payment page' })).toBeTruthy()
    expect(status.closest('[aria-busy="true"]')).toBeNull()
  })

  it('has no link while the payment page is being asked for, or when there is none', () => {
    const view = render(<CreditsTopUpPanel view={{ step: 'creating', pack: SMALL }} handlers={{ onClose: vi.fn() }} />)
    expect(screen.queryByRole('link')).toBeNull()
    view.rerender(<CreditsTopUpPanel view={{ step: 'waiting', pack: SMALL }} handlers={{ onClose: vi.fn() }} />)
    expect(screen.queryByRole('link')).toBeNull()
  })

  it('says no payment was seen yet, without saying one was made', () => {
    show({ step: 'unsettled', pack: SMALL })
    expect(screen.getByRole('status').textContent).toBe("We haven't seen your payment yetIf you completed it, your 40 Credits are added to your balance as soon as it is confirmed. You can close this window.")
  })

  it('shows the Credits granted and the new balance, and DONE closes it', () => {
    const handlers = show({ step: 'credited', credits: 40, balance: 52 })
    const status = screen.getByRole('status')
    expect(status.textContent).toContain("You're stocked up!")
    expect(status.textContent).toContain('+40 Credits')
    expect(status.textContent).toContain('My Credits Balance:52')
    act(() => screen.getByRole('button', { name: 'DONE' }).click())
    expect(handlers.onClose).toHaveBeenCalledTimes(1)
  })

  it('says what went wrong, with RETRY only where it can help', () => {
    const view = render(<CreditsTopUpPanel view={{ step: 'failed', message: 'Card payments are not available right now.', retry: false }} handlers={{ onClose: vi.fn() }} />)
    const alert = within(screen.getByRole('alertdialog', { name: 'Something Went Wrong' }))
    expect(alert.getByText('Card payments are not available right now.')).toBeTruthy()
    expect(alert.queryByRole('button', { name: 'RETRY' })).toBeNull()
    const onRetry = vi.fn()
    view.rerender(<CreditsTopUpPanel view={{ step: 'failed', message: 'Purchase cancelled. You were not charged.', retry: true }} handlers={{ onClose: vi.fn(), onRetry }} />)
    act(() => screen.getByRole('button', { name: 'RETRY' }).click())
    expect(onRetry).toHaveBeenCalledTimes(1)
  })

  it("draws every step in the Explorer modal the Shop's steps use, the close-button at its corner", () => {
    const views: CreditsTopUpView[] = [
      { step: 'loading' },
      { step: 'packsFailed' },
      { step: 'creating', pack: SMALL },
      { step: 'waiting', pack: SMALL, url: 'https://pay.test/c/1' },
      { step: 'unsettled', pack: SMALL },
      { step: 'credited', credits: 40, balance: 52 },
      { step: 'failed', message: 'Card payments are not available right now.', retry: true }
    ]
    for (const view of views) {
      const onClose = vi.fn()
      const { unmount } = render(<CreditsTopUpPanel view={view} handlers={{ onClose, onRetry: vi.fn() }} />)
      const dialog = screen.getByRole(view.step === 'failed' ? 'alertdialog' : 'dialog')
      // ShopModal's card: md, or wide for the loading step, which the packs replace in place
      expect(dialog.getAttribute('data-size'), view.step).toBe(view.step === 'loading' ? 'wide' : 'md')
      expect(within(dialog).getByRole('heading', { level: 2 }), view.step).toBeTruthy()
      act(() => within(dialog).getByRole('button', { name: 'Close' }).click())
      expect(onClose, view.step).toHaveBeenCalledTimes(1)
      unmount()
    }
  })

  it('loads the packs in their own wide card, under their title, busy', () => {
    show({ step: 'loading' })
    const dialog = screen.getByRole('dialog', { name: 'Choose your Credits Pack' })
    expect(dialog).toHaveAttribute('aria-busy', 'true')
    expect(within(dialog).getByRole('heading', { name: 'Choose your Credits Pack' })).toBeTruthy()
    expect(within(dialog).getByRole('status', { name: 'Loading the Credits packs' })).toBeTruthy()
  })

  it('writes a price in dollars, with cents only when it has them', () => {
    expect([5.99, 10, 11.5, 0.1 + 0.2].map(packPrice)).toEqual(['$5.99', '$10', '$11.5', '$0.3'])
  })
})
