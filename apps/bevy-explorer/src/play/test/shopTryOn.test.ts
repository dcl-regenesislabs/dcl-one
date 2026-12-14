// What the avatar wears to try a wearable on (library/ui/apps/shop/tryOn), in the Shop's TRY ON and the purchase dialog's avatar alike.
import { describe, expect, it } from 'vitest'
import { wornTryingOn } from '@dcl/one-ui/apps/shop/tryOn'

const hat = { urn: 'urn:hat', category: 'hat' }
const shirt = { urn: 'urn:shirt', category: 'upper_body' }
const helmet = { urn: 'urn:helmet', category: 'helmet', hides: ['hat', 'hair'] }
const skin = { urn: 'urn:skin', category: 'skin', hides: ['hat', 'upper_body', 'lower_body', 'feet'] }

describe('trying a wearable on', () => {
  it('takes off what is worn in its category and puts it on last', () => {
    expect(wornTryingOn([hat, shirt], [], 'hat', 'urn:new-hat')).toEqual(['urn:shirt', 'urn:new-hat'])
  })

  it('takes off what would hide it, keeping the rest', () => {
    expect(wornTryingOn([helmet, shirt], [], 'hat', 'urn:new-hat')).toEqual(['urn:shirt', 'urn:new-hat'])
    expect(wornTryingOn([skin], [], 'feet', 'urn:boots')).toEqual(['urn:boots'])
  })

  it('keeps a hider on when the look forces the category to show', () => {
    expect(wornTryingOn([helmet], ['hat'], 'hat', 'urn:new-hat')).toEqual(['urn:helmet', 'urn:new-hat'])
  })

  it('only adds an item of unknown category', () => {
    expect(wornTryingOn([helmet, shirt], [], null, 'urn:thing')).toEqual(['urn:helmet', 'urn:shirt', 'urn:thing'])
  })
})
