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
  it('lists each pack with its Credits, its price and BUY, marks the best value, and shows the balance', () => {
    show({ step: 'packs', packs: [SMALL, BIG], balance: 12 })
    const dialog = within(screen.getByRole('dialog', { name: 'Choose your Credits Pack' }))
    expect(dialog.getByText('My credits balance:').textContent).toBe('My credits balance:12')
    const packs = dialog.getAllByRole('listitem')
    expect(packs.map((p) => p.textContent)).toEqual(['40CREDITS$5.99BUY', 'BEST VALUE100CREDITS$10BUY'])
    expect(within(packs[1]!).getByRole('button', { name: 'Buy 100 Credits for $10' })).toBeTruthy()
    expect(packs[1]!.querySelector('img')?.getAttribute('src')).toBe('https://img.test/pack10.webp')
  })

  it('leaves the balance out when it could not be read', () => {
    show({ step: 'packs', packs: [SMALL], balance: null })
    expect(screen.queryByText('My credits balance:')).toBeNull()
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

  it('offers RETRY when the packs could not be loaded', () => {
    const handlers = show({ step: 'packsFailed' })
    act(() => screen.getByRole('button', { name: 'RETRY' }).click())
    expect(handlers.onRetry).toHaveBeenCalledTimes(1)
  })

  it('waits for the payment in the other tab, with a way back to its page', () => {
    const handlers = show({ step: 'waiting', pack: SMALL, url: 'https://pay.test/c/1' })
    expect(screen.getByText('COMPLETE YOUR TRANSACTION IN THE BROWSER WINDOW')).toBeTruthy()
    const link = screen.getByRole('link', { name: 'Open the payment page' })
    expect(link.getAttribute('href')).toBe('https://pay.test/c/1')
    expect(link.getAttribute('target')).toBe('_blank')
    expect(link.getAttribute('rel')).toBe('noopener noreferrer')
    act(() => screen.getByRole('button', { name: 'CLOSE' }).click())
    expect(handlers.onClose).toHaveBeenCalledTimes(1)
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
    expect(status.textContent).toContain('My credits balance:52')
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

  it('writes a price in dollars, with cents only when it has them', () => {
    expect([5.99, 10, 11.5, 0.1 + 0.2].map(packPrice)).toEqual(['$5.99', '$10', '$11.5', '$0.3'])
  })
})
