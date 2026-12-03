import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it } from 'vitest'
import { ShopGlyph } from './ShopGlyph'

describe('ShopGlyph', () => {
  it('renders a wearable category with the shared icon', () => {
    const html = renderToStaticMarkup(<ShopGlyph name="cat-feet" size={16} />)
    expect(html).toContain('<svg')
    expect(html).toContain('aria-hidden="true"')
    expect(html).toContain('width:16px')
  })

  it.each(['carousel-arrow', 'play-loop', 'play-once'] as const)(
    'keeps the artwork for %s as a mask',
    (name) => {
      const html = renderToStaticMarkup(<ShopGlyph name={name} />)
      expect(html).toContain('mask-image:url(')
    }
  )

  it('lets the host size an icon through its chip when no size is supplied', () => {
    const html = renderToStaticMarkup(<ShopGlyph name="gender-male" />)
    expect(html.split('>')[0]).not.toContain('width:')
  })

  it('preserves the accessible name of a standalone icon', () => {
    const html = renderToStaticMarkup(<ShopGlyph name="heart" role="img" aria-label="Favorites" />)
    expect(html).toMatch(/<span role="img" aria-label="Favorites"/)
  })
})
