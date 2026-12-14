import { act, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { LobbyRail } from '../features/lobby/LobbyRail'

afterEach(() => {
  vi.restoreAllMocks()
})

async function renderThreePages() {
  // Six 200px cards 10px apart in a 400px viewport: three pages of two.
  vi.spyOn(HTMLElement.prototype, 'offsetLeft', 'get').mockImplementation(function (this: HTMLElement) {
    return Number(this.dataset.card ?? 0) * 210
  })
  vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(200)
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(400)
  await act(async () => {
    render(
      <LobbyRail perPage={2} label="Live Events">
        {Array.from({ length: 6 }, (_, i) => (
          <div key={i} data-card={i}>
            Event {i + 1}
          </div>
        ))}
      </LobbyRail>
    )
  })
}

describe('LobbyRail dots', () => {
  it('moves to the page of the pressed dot', async () => {
    await renderThreePages()
    expect(screen.getByRole('button', { name: 'Page 1' })).toHaveAttribute('aria-current', 'true')
    expect(screen.getByRole('button', { name: 'Page 3' })).toBeInTheDocument()
    await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Page 2' })))
    expect(screen.getByRole('button', { name: 'Page 2' })).toHaveAttribute('aria-current', 'true')
    expect(screen.getByRole('button', { name: 'Page 1' })).not.toHaveAttribute('aria-current')
    expect(screen.getByRole('button', { name: 'Page 3' })).not.toHaveAttribute('aria-current')
  })
})

describe('LobbyRail arrows', () => {
  it('draws the shared filled desktop nav arrows around the dots', async () => {
    await renderThreePages()
    for (const name of ['Previous', 'Next']) {
      const arrow = screen.getByRole('button', { name })
      expect(arrow).toHaveAttribute('type', 'button')
      expect(arrow).toHaveAttribute('data-appearance', 'filled')
      expect(arrow).toHaveAttribute('data-viewport', 'desktop')
    }
  })

  it('moves one page forward with Next and wraps to the last page with Previous on the first', async () => {
    await renderThreePages()
    await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Next' })))
    expect(screen.getByRole('button', { name: 'Page 2' })).toHaveAttribute('aria-current', 'true')
    await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Previous' })))
    expect(screen.getByRole('button', { name: 'Page 1' })).toHaveAttribute('aria-current', 'true')
    await act(async () => fireEvent.click(screen.getByRole('button', { name: 'Previous' })))
    expect(screen.getByRole('button', { name: 'Page 3' })).toHaveAttribute('aria-current', 'true')
  })

  it('draws no arrows when every card fits on one page', async () => {
    vi.spyOn(HTMLElement.prototype, 'offsetLeft', 'get').mockImplementation(function (this: HTMLElement) {
      return Number(this.dataset.card ?? 0) * 210
    })
    vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(200)
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(400)
    await act(async () => {
      render(
        <LobbyRail perPage={2} label="Live Events">
          {[0, 1].map((i) => (
            <div key={i} data-card={i}>
              Event {i + 1}
            </div>
          ))}
        </LobbyRail>
      )
    })
    expect(screen.queryByRole('button', { name: 'Previous' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Next' })).toBeNull()
  })
})
