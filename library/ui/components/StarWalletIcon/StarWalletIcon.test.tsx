import { render } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { StarWalletIcon } from './StarWalletIcon'

describe('StarWalletIcon', () => {
  it('is decorative: hidden from assistive technology, with no title', () => {
    const { container } = render(<StarWalletIcon />)
    const svg = container.querySelector('svg')!
    expect(svg).toHaveAttribute('aria-hidden', 'true')
    expect(svg.querySelector('title')).toBeNull()
  })

  it('keeps its outline class and appends the caller class', () => {
    const { container } = render(<StarWalletIcon className="caller" />)
    const classes = container.querySelector('svg')!.getAttribute('class')!.split(' ')
    expect(classes).toContain('caller')
    expect(classes).toHaveLength(2)
  })

  it('leaves no trailing space without a caller class', () => {
    const { container } = render(<StarWalletIcon />)
    expect(container.querySelector('svg')!.getAttribute('class')).toMatch(/^\S+$/)
  })
})
