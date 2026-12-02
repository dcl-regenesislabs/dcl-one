// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import FlowMapPage from './FlowMapPage'
import type { FlowSection } from '../../../../web-core/flow-map'

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
})

const ASCII = 'home -> /play'

const SECTIONS: FlowSection[] = [
  {
    id: 'entry',
    num: '01',
    title: 'Entry',
    machines: ['Gate'],
    blurb: 'How a visit starts.',
    tracks: [
      {
        chain: 'arrive',
        items: [
          { t: 'node', kind: 'state', label: 'LOBBY' },
          { t: 'edge', kind: 'click', label: 'Jump in' },
          { t: 'node', kind: 'state', label: 'LOADING' }
        ],
        branches: [
          {
            chain: 'skip',
            items: [
              { t: 'edge', kind: 'auto', label: 'stored identity' },
              { t: 'node', kind: 'outcome', label: 'WORLD' }
            ]
          }
        ]
      }
    ]
  },
  { id: 'boot', num: '02', title: 'Boot', blurb: 'Loading.', tracks: [] }
]

function renderPage(sections: FlowSection[] = []) {
  render(
    <FlowMapPage
      sections={sections}
      stats={{ routes: 1, states: 0, clicks: 1, loads: 0 }}
      ascii={ASCII}
      copy={{
        backHref: '/',
        backLabel: 'Back',
        crumb: 'Map',
        lede: 'The map.',
        asciiLabel: 'The map as text',
        honesty: 'Measured by hand.',
        machineTitle: (m) => `library/${m}.tsx`
      }}
    />
  )
}

describe('FlowMapPage', () => {
  let user: ReturnType<typeof userEvent.setup>
  let writeText: ReturnType<typeof vi.fn<(text: string) => Promise<void>>>

  beforeEach(() => {
    user = userEvent.setup()
    writeText = vi.fn<(text: string) => Promise<void>>()
    vi.spyOn(navigator, 'clipboard', 'get').mockReturnValue({
      writeText
    } as unknown as Clipboard)
  })

  describe('when the text version is copied', () => {
    beforeEach(() => {
      writeText.mockResolvedValue(undefined)
      renderPage()
    })

    it('should copy the ascii source and say so on the button', async () => {
      const button = screen.getByRole('button', { name: 'Copy' })
      expect(button.getAttribute('type')).toBe('button')
      await user.click(button)
      expect(writeText).toHaveBeenCalledWith(ASCII)
      expect(await screen.findByRole('button', { name: 'Copied \u{2713}' })).toBeTruthy()
    })
  })

  describe('when the clipboard refuses the text', () => {
    beforeEach(() => {
      writeText.mockRejectedValue(new Error('denied'))
      renderPage()
    })

    it('should keep the button as it was', async () => {
      await user.click(screen.getByRole('button', { name: 'Copy' }))
      expect(writeText).toHaveBeenCalledOnce()
      expect(screen.getByRole('button', { name: 'Copy' })).toBeTruthy()
    })
  })

  describe('when a section is listed', () => {
    beforeEach(() => {
      renderPage(SECTIONS)
    })

    it('should link each section from the section navigation', () => {
      const nav = screen.getByRole('navigation', { name: 'Flow families' })
      const links = within(nav).getAllByRole('link')
      expect(links.map((link) => link.getAttribute('href'))).toEqual(['#entry', '#boot'])
      expect(links[0]?.textContent).toBe('01 Entry')
    })

    it('should fade only the edges of the section links that have more links beyond them', () => {
      const scroller = screen
        .getByRole('navigation', { name: 'Flow families' })
        .querySelector('a')!.parentElement!
      expect(scroller.hasAttribute('data-fade-start')).toBe(false)
      expect(scroller.hasAttribute('data-fade-end')).toBe(false)
      Object.defineProperty(scroller, 'scrollWidth', { configurable: true, value: 600 })
      Object.defineProperty(scroller, 'clientWidth', { configurable: true, value: 200 })
      fireEvent.scroll(scroller)
      expect(scroller.hasAttribute('data-fade-start')).toBe(false)
      expect(scroller.hasAttribute('data-fade-end')).toBe(true)
      scroller.scrollLeft = 400
      fireEvent.scroll(scroller)
      expect(scroller.hasAttribute('data-fade-start')).toBe(true)
      expect(scroller.hasAttribute('data-fade-end')).toBe(false)
    })

    it('should light the hovered chain and no other', async () => {
      const lobby = screen.getByLabelText('Machine state: LOBBY')
      const world = screen.getByLabelText('Outcome: WORLD')
      await user.hover(lobby)
      expect(screen.getByLabelText('Click: Jump in').className).toMatch(/lit/)
      expect(world.className).not.toMatch(/lit/)
      await user.unhover(lobby)
      expect(lobby.className).not.toMatch(/lit/)
    })

    it('should light a chain from the keyboard', async () => {
      // Back link, the two section links and the source chip come first.
      for (let i = 0; i < 5; i += 1) await user.tab()
      expect(screen.getByLabelText('Machine state: LOBBY')).toBe(document.activeElement)
      expect(screen.getByLabelText('Machine state: LOADING').className).toMatch(/lit/)
    })

    it('should show the source path of a section chip on focus', async () => {
      // Back link and the two section links come before the chip.
      for (let i = 0; i < 4; i += 1) await user.tab()
      expect(screen.getByText('Gate')).toBe(document.activeElement)
      expect(await screen.findByRole('tooltip')).toHaveTextContent('library/Gate.tsx')
    })
  })

  describe('when one source chip has keyboard focus', () => {
    beforeEach(async () => {
      renderPage([
        { ...SECTIONS[0]!, machines: ['Gate', 'Session'] },
        { ...SECTIONS[1]!, machines: ['Gate'] }
      ])
      // The back link and both section links precede the first source chip.
      for (let i = 0; i < 4; i += 1) await user.tab()
    })

    it('should show only the hovered path while leaving keyboard focus on the first chip', async () => {
      await user.hover(screen.getByText('Session'))
      expect(screen.getByRole('tooltip')).toHaveTextContent('library/Session.tsx')
      expect(screen.getAllByText('Gate')[0]).toHaveFocus()
      await user.unhover(screen.getByText('Session'))
      expect(screen.getByRole('tooltip')).toHaveTextContent('library/Gate.tsx')
      await user.hover(screen.getByText('Session'))
      await user.keyboard('{Escape}')
      await user.unhover(screen.getByText('Session'))
      expect(screen.queryByRole('tooltip')).toBeNull()
      await user.hover(screen.getByText('Session'))
      await user.unhover(screen.getByText('Session'))
      expect(screen.queryByRole('tooltip')).toBeNull()
      await user.tab()
      expect(screen.getByRole('tooltip')).toHaveTextContent('library/Session.tsx')
    })

    it('should keep a dismissed focused path closed until its chip is hovered or focused again', async () => {
      const gate = screen.getAllByText('Gate')[0]!
      const session = screen.getByText('Session')
      await user.keyboard('{Escape}')
      await user.hover(session)
      expect(screen.getByRole('tooltip')).toHaveTextContent('library/Session.tsx')
      await user.unhover(session)
      expect(gate).toHaveFocus()
      expect(screen.queryByRole('tooltip')).toBeNull()
      await user.hover(gate)
      expect(screen.getByRole('tooltip')).toHaveTextContent('library/Gate.tsx')
      await user.unhover(gate)
      expect(screen.queryByRole('tooltip')).toBeNull()
      await user.tab()
      await user.tab({ shift: true })
      expect(gate).toHaveFocus()
      expect(screen.getByRole('tooltip')).toHaveTextContent('library/Gate.tsx')
    })

    it('should distinguish chips with the same name in different sections', async () => {
      const otherSection = screen.getByRole('region', { name: 'Boot' })
      const otherChip = within(otherSection).getByText('Gate')
      await user.hover(otherChip)
      expect(screen.getByRole('tooltip')).toHaveTextContent('library/Gate.tsx')
      expect(otherChip.parentElement).toHaveAccessibleDescription('library/Gate.tsx')
      const firstChip = within(screen.getByRole('region', { name: 'Entry' })).getByText('Gate')
      expect(firstChip.parentElement).not.toHaveAttribute('aria-describedby')
    })
  })

  describe('when no source path is given for a chip', () => {
    it('should show the chip name as its tip', async () => {
      render(
        <FlowMapPage
          sections={SECTIONS}
          stats={{ routes: 0, states: 2, clicks: 1, loads: 0 }}
          ascii={ASCII}
          copy={{
            backHref: '/',
            backLabel: 'Back',
            crumb: 'Map',
            lede: 'The map.',
            asciiLabel: 'The map as text',
            honesty: 'Measured by hand.'
          }}
        />
      )
      for (let i = 0; i < 4; i += 1) await user.tab()
      expect(await screen.findByRole('tooltip')).toHaveTextContent('Gate')
    })
  })
})
