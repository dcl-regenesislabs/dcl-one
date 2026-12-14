import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { CampaignBanner } from './CampaignBanner'

const art = { desktop: '/desktop.webp', mobile: '/mobile.webp', inWorld: '/in-world.webp' }

describe('when the CampaignBanner draws the web hero', () => {
  it('should give the art its text once, on the picture, and paint it eagerly at its final size', () => {
    const { container } = render(<CampaignBanner art={art} alt="JollyDays: get your backpack ready" />)
    const img = screen.getByRole('img', { name: 'JollyDays: get your backpack ready' })
    expect(img).toHaveAttribute('src', '/desktop.webp')
    expect(img).toHaveAttribute('width', '1920')
    expect(img).toHaveAttribute('height', '300')
    expect(img).toHaveAttribute('fetchpriority', 'high')
    expect(img).not.toHaveAttribute('loading')
    expect(container.querySelector('source')).toHaveAttribute('srcset', '/mobile.webp')
    expect(screen.getByTestId('campaign-banner')).not.toHaveAttribute('aria-label')
    expect(screen.queryByRole('link')).toBeNull()
    expect(screen.queryByRole('button')).toBeNull()
  })

  it('should hand its stylesheet the desktop art, which fills the sides past the art\'s own width', () => {
    render(<CampaignBanner art={art} alt="JollyDays" background="#1a0b2e" />)
    const banner = screen.getByTestId('campaign-banner')
    expect(banner.style.getPropertyValue('--campaign-art')).toBe('url("/desktop.webp")')
    expect(banner.style.getPropertyValue('--campaign-bg')).toBe('#1a0b2e')
  })

  it('should draw a link CTA with the host target and rel, on the side asked', () => {
    const { container } = render(
      <CampaignBanner
        art={{ desktop: '/d.webp' }}
        alt="Sale"
        ctaSide="left"
        cta={{ label: 'Explore', href: 'https://decentraland.org/blog', target: '_blank', rel: 'noopener noreferrer' }}
      />
    )
    expect(container.querySelector('source')).toHaveAttribute('srcset', '/d.webp')
    expect(screen.getByTestId('campaign-banner')).toHaveAttribute('data-side', 'left')
    const link = screen.getByRole('link', { name: 'Explore' })
    expect(link).toHaveAttribute('href', 'https://decentraland.org/blog')
    expect(link).toHaveAttribute('target', '_blank')
    expect(link.getAttribute('rel')).toContain('noopener')
    expect(link.getAttribute('rel')).toContain('noreferrer')
  })

  it('should hand a link press to the host, which may route it', () => {
    const onPress = vi.fn((event) => event.preventDefault())
    render(<CampaignBanner art={{ desktop: '/d.webp' }} alt="Sale" cta={{ label: 'Explore', href: '/shop/event', onPress }} />)
    fireEvent.click(screen.getByRole('link', { name: 'Explore' }))
    expect(onPress).toHaveBeenCalledTimes(1)
  })
})

describe('when the CampaignBanner draws the in-world banner', () => {
  it('should use the in-world art at the design size and the HUD button at the right', () => {
    const onPress = vi.fn()
    render(
      <CampaignBanner art={art} alt="JollyDays" variant="inWorld" background="#1a0b2e" cta={{ label: 'Explore collection', onPress }} />
    )
    const banner = screen.getByTestId('campaign-banner')
    expect(banner).toHaveAttribute('data-side', 'right')
    expect(banner.style.getPropertyValue('--campaign-bg')).toBe('#1a0b2e')
    expect(banner.style.getPropertyValue('--campaign-art')).toBe('')
    const img = screen.getByRole('img', { name: 'JollyDays' })
    expect(img).toHaveAttribute('src', '/in-world.webp')
    expect(img).toHaveAttribute('width', '1321')
    expect(img).toHaveAttribute('height', '228')
    expect(banner.querySelector('picture')).toBeNull()
    const button = screen.getByRole('button', { name: 'Explore collection' })
    expect(button).toHaveAttribute('data-size', 'dialog')
    expect(button.querySelector('svg')).toHaveAttribute('aria-hidden', 'true')
    fireEvent.click(button)
    expect(onPress).toHaveBeenCalledTimes(1)
  })

  it('should ignore a fill that is not a #rrggbb colour', () => {
    render(<CampaignBanner art={{ desktop: '/d.webp' }} alt="X" variant="inWorld" background="url(x)" />)
    expect(screen.getByTestId('campaign-banner').style.getPropertyValue('--campaign-bg')).toBe('')
  })
})
