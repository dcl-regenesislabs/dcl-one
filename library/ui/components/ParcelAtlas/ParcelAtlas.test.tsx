import { render } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import { ParcelAtlasImage } from './ParcelAtlas'

describe('ParcelAtlasImage', () => {
  it('requests the host map with the sale overlay selected by the caller', () => {
    const view = render(<ParcelAtlasImage mapBase="/map" onSale />)
    const image = view.container.querySelector('img')!
    const url = new URL(image.src)
    expect(url.pathname).toBe('/map/v1/map.png')
    expect(Object.fromEntries(url.searchParams)).toEqual({
      width: '2040',
      height: '2040',
      size: '6',
      center: '-1,0',
      'on-sale': 'true'
    })
    view.rerender(<ParcelAtlasImage mapBase="https://map.example" onSale={false} />)
    expect(image.src).toBe(
      'https://map.example/v1/map.png?width=2040&height=2040&size=6&center=-1,0&on-sale=false'
    )
  })
})
