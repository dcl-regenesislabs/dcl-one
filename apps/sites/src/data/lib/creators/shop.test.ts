// @vitest-environment jsdom
import './test/setup'
import { describe, expect, it } from 'vitest'
import { shopCollectionUrl, shopCreatorUrl, shopItemUrl } from './shop'

describe('shop urls', () => {
  it('points at the Shop item and collection pages of this site', () => {
    expect(shopItemUrl('0xabc', '3')).toBe('/shop/item/0xabc/3')
    expect(shopCollectionUrl('0xabc')).toBe('/shop/collection/0xabc')
    expect(shopCreatorUrl('0xABC')).toBe('/shop/items/creator/0xabc')
  })
})
