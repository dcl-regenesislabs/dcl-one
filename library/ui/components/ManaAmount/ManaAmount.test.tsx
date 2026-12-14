import '@testing-library/jest-dom/vitest'
import { render, screen } from '@testing-library/react'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'
import { ManaAmount } from './ManaAmount'

const css = readFileSync(join(process.cwd(), 'components/ManaAmount/ManaAmount.module.css'), 'utf8')

describe('ManaAmount', () => {
  describe('when it renders an amount', () => {
    it('reads as the amount followed by MANA, with the mark hidden from assistive technology', () => {
      const { container } = render(<ManaAmount amount="1,250.5" />)
      const root = container.firstElementChild as HTMLElement
      expect(root).toHaveTextContent('1,250.5 MANA')
      expect(root.querySelector('svg')).toHaveAttribute('aria-hidden', 'true')
    })

    it('keeps the unit for assistive technology only by default', () => {
      render(<ManaAmount amount="3" />)
      expect(screen.getByText('MANA').className).toMatch(/hiddenUnit/)
    })

    it('shows the unit when asked', () => {
      render(<ManaAmount amount="3" unit="visible" unitClassName="extra" />)
      const unit = screen.getByText('MANA')
      expect(unit.className).not.toMatch(/hiddenUnit/)
      expect(unit).toHaveClass('extra')
    })

    it('renders a caller-built amount node', () => {
      render(<ManaAmount amount={<b title="exact">2.00</b>} />)
      expect(screen.getByTitle('exact')).toHaveTextContent('2.00')
    })
  })

  describe('when a network is given', () => {
    it('draws the Ethereum mark by default', () => {
      const { container } = render(<ManaAmount amount="1" />)
      expect(container.firstElementChild).toHaveAttribute('data-network', 'ethereum')
    })

    it('draws a different mark on Polygon', () => {
      const eth = render(<ManaAmount amount="1" />).container.querySelector('svg')!.innerHTML
      const { container } = render(<ManaAmount amount="1" network="polygon" />)
      expect(container.firstElementChild).toHaveAttribute('data-network', 'polygon')
      expect(container.querySelector('svg')!.innerHTML).not.toBe(eth)
    })
  })

  describe('when the caller styles it', () => {
    it('adds its classes to the root and the mark, and sizes the mark', () => {
      const { container } = render(<ManaAmount amount="1" className="price" iconClassName="accent" iconSize={24} title="t" />)
      const root = container.firstElementChild as HTMLElement
      expect(root).toHaveClass('price')
      expect(root).toHaveAttribute('title', 't')
      const svg = root.querySelector('svg')!
      expect(svg).toHaveClass('accent')
      expect(svg).toHaveAttribute('width', '24')
    })
  })

  it('keeps its rules in the components layer, so a consumer rule can set its gap', () => {
    expect(css).toMatch(/@layer dcl\.components \{[\s\S]*\.root \{[\s\S]*gap: var\(--dcl-space-4\)/)
  })
})
