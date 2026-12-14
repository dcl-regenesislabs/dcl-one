import '@testing-library/jest-dom/vitest'
import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { Chip } from './Chip'

describe('Chip', () => {
  describe('when it has no clear action', () => {
    it('is one toggle named by its label, not pressed, in the light variant', () => {
      render(<Chip label="All" />)
      const buttons = screen.getAllByRole('button')
      expect(buttons).toHaveLength(1)
      expect(buttons[0]).toHaveAccessibleName('All')
      expect(buttons[0]).toHaveAttribute('type', 'button')
      expect(buttons[0]).toHaveAttribute('aria-pressed', 'false')
      expect(buttons[0]!.parentElement!.className).not.toMatch(/dark|selected/)
    })

    it('reports a selected chip as pressed and takes the dark variant', () => {
      render(<Chip label="Wearables" variant="dark" selected />)
      const toggle = screen.getByRole('button', { name: 'Wearables' })
      expect(toggle).toHaveAttribute('aria-pressed', 'true')
      expect(toggle.parentElement!.className).toMatch(/dark/)
      expect(toggle.parentElement!.className).toMatch(/selected/)
    })

    it('should keep the small capitals unless asked for the plain label', () => {
      render(
        <>
          <Chip label="Wearables" variant="dark" />
          <Chip label="Explorer" variant="dark" labelStyle="plain" selected />
        </>
      )
      expect(screen.getByRole('button', { name: 'Wearables' }).parentElement!.className).not.toMatch(/plain/)
      const plain = screen.getByRole('button', { name: 'Explorer' })
      expect(plain.parentElement!.className).toMatch(/plain/)
      expect(plain.parentElement!.className).toMatch(/dark/)
      expect(plain).toHaveAttribute('aria-pressed', 'true')
    })

    it('should keep the plain label to the dark pill', () => {
      render(
        <>
          <Chip label="Rare" variant="filter" labelStyle="plain" />
          <Chip label="Hats" labelStyle="plain" />
        </>
      )
      expect(screen.getByRole('button', { name: 'Rare' }).parentElement!.className).not.toMatch(/plain/)
      expect(screen.getByRole('button', { name: 'Hats' }).parentElement!.className).not.toMatch(/plain/)
    })

    it('draws its icon inside the toggle and calls onClick', () => {
      const onClick = vi.fn()
      render(<Chip label="Hats" icon={<i data-testid="icon" />} onClick={onClick} />)
      const toggle = screen.getByRole('button', { name: 'Hats' })
      expect(toggle).toContainElement(screen.getByTestId('icon'))
      fireEvent.click(toggle)
      expect(onClick).toHaveBeenCalledTimes(1)
    })

    it('takes the filter variant, removed whole with its own close icon', () => {
      const onClear = vi.fn()
      render(<Chip label="Deals" variant="filter" clearOnly onClear={onClear} clearLabel="Remove Deals" clearIcon={<i data-testid="close" />} />)
      const chip = screen.getByRole('button', { name: 'Remove Deals' })
      expect(chip.className).toMatch(/filter/)
      expect(chip.className).not.toMatch(/dark/)
      expect(chip).toContainElement(screen.getByTestId('close'))
      fireEvent.click(chip)
      expect(onClear).toHaveBeenCalledTimes(1)
    })

    it('does nothing on a click without onClick', () => {
      render(<Chip label="Hats" />)
      expect(() => fireEvent.click(screen.getByRole('button', { name: 'Hats' }))).not.toThrow()
    })
  })

  describe('when it has a clear action', () => {
    it('exposes one action for a removable filter, including its label and glyph', () => {
      const onClear = vi.fn()
      render(<Chip label="Hats" clearOnly onClear={onClear} clearLabel="Remove Hats" />)
      const [clear] = screen.getAllByRole('button')
      expect(screen.getAllByRole('button')).toHaveLength(1)
      expect(clear).toHaveAccessibleName('Remove Hats')
      expect(clear).not.toHaveAttribute('aria-pressed')
      fireEvent.click(screen.getByText('Hats'))
      expect(onClear).toHaveBeenCalledOnce()
    })

    it('adds a second button with the default name and a cross', () => {
      render(<Chip label="Hats" selected onClear={() => {}} />)
      const clear = screen.getByRole('button', { name: 'Clear' })
      expect(clear).toHaveAttribute('type', 'button')
      expect(clear.querySelector('svg')).not.toBeNull()
    })

    it('clears without toggling', () => {
      const onClick = vi.fn()
      const onClear = vi.fn()
      render(<Chip label="Hats" selected onClick={onClick} onClear={onClear} clearLabel="Clear Hats" />)
      fireEvent.click(screen.getByRole('button', { name: 'Clear Hats' }))
      expect(onClear).toHaveBeenCalledTimes(1)
      expect(onClick).not.toHaveBeenCalled()
    })

    it("draws the caller's glyph in place of the cross", () => {
      render(<Chip label="Hats" onClear={() => {}} clearIcon={<i data-testid="glyph" />} />)
      const clear = screen.getByRole('button', { name: 'Clear' })
      expect(clear).toContainElement(screen.getByTestId('glyph'))
      expect(clear.querySelector('svg')).toBeNull()
    })
  })

  describe('when it carries a campaign accent', () => {
    it("gives a campaign's chip the campaign's two colours as its gradient", () => {
      render(<Chip label="JollyDays" variant="dark" selected clearOnly accent="campaign" accentColors={['#ff3355', '#ffd166']} clearLabel="Show the whole Shop" onClear={() => {}} />)
      const chip = screen.getByRole('button', { name: 'Show the whole Shop' })
      expect(chip).toHaveAttribute('data-accent', 'campaign')
      expect(chip.style.getPropertyValue('--chip-campaign-gradient')).toBe('linear-gradient(90deg, #ff3355, #ffd166, #ff3355)')
    })

    it('leaves the gradient to the rainbow for colours that are not two hex colours', () => {
      render(<Chip label="JollyDays" accent="campaign" accentColors={['red', '#ffd166']} onClick={() => {}} />)
      const chip = screen.getByRole('button', { name: 'JollyDays' }).parentElement!
      expect(chip).toHaveAttribute('data-accent', 'campaign')
      expect(chip.style.getPropertyValue('--chip-campaign-gradient')).toBe('')
    })

    it('marks the holiday look, which draws no campaign gradient of its own', () => {
      render(<Chip label="JollyDays" variant="dark" selected clearOnly accent="holidays" accentColors={['#ff3355', '#ffd166']} clearLabel="Show the whole Shop" onClear={() => {}} />)
      const chip = screen.getByRole('button', { name: 'Show the whole Shop' })
      expect(chip).toHaveAttribute('data-accent', 'holidays')
      expect(chip.style.getPropertyValue('--chip-campaign-gradient')).toBe('')
    })

    it('carries no accent unless asked', () => {
      render(<Chip label="All" onClick={() => {}} />)
      expect(screen.getByRole('button', { name: 'All' }).parentElement).not.toHaveAttribute('data-accent')
    })
  })
})
