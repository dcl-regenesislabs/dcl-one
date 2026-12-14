import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { ShopCreditsCardArt } from './ShopCreditsCardArt'
import styles from './ShopCreditsCardArt.module.css'

const art = () => screen.getByTestId('credits-card-art')
const picture = () => art().querySelector<HTMLImageElement>(`.${styles.image}`)

describe('ShopCreditsCardArt', () => {
  it('draws the pack picture, then the Credits flap, then the frame, hidden from assistive technology', () => {
    render(<ShopCreditsCardArt image="/pack-chest.webp" />)
    expect(art()).toHaveAttribute('aria-hidden', 'true')
    expect(Array.from(art().children).map((child) => child.className)).toEqual([styles.image, styles.flap, styles.frame])
    expect(picture()).toHaveAttribute('src', '/pack-chest.webp')
  })

  it('keeps the flap and frame when the picture fails or there is none, and tries another picture again', () => {
    const { rerender } = render(<ShopCreditsCardArt image="/missing.webp" />)
    fireEvent.error(picture()!)
    expect(picture()).toBeNull()
    expect(art().querySelector(`.${styles.flap}`)).not.toBeNull()
    rerender(<ShopCreditsCardArt image="/pack-coins.webp" />)
    expect(picture()).toHaveAttribute('src', '/pack-coins.webp')
    rerender(<ShopCreditsCardArt />)
    expect(picture()).toBeNull()
    expect(art().querySelector(`.${styles.frame}`)).not.toBeNull()
  })
})
