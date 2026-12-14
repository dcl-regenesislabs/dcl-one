import { describe, it, expect } from 'vitest'
import type { Emote } from '@explorer-core/engine/protocol'
import { orderEmotes } from '../../features/backpack/emoteOrder'

const owned = (id: string, rarity: string, first?: number, last = first): Emote => ({ urn: `urn:${id}`, name: id, rarity, firstAcquiredAt: first, lastAcquiredAt: last })
const base = (id: string): Emote => ({ urn: `urn:base:${id}`, name: id, rarity: 'base' })
const names = (list: Emote[]): string[] => list.map((e) => e.name)

describe('the emotes grid order', () => {
  const list = [base('wave'), base('clap'), owned('rare', 'rare', 200), owned('twice', 'common', 100, 400), owned('epic', 'epic', 300)]

  it('newest first reads the newest copy of each emote, the base emotes after them as received', () => {
    expect(names(orderEmotes(list, 'date', 'desc'))).toEqual(['twice', 'epic', 'rare', 'wave', 'clap'])
  })

  it('oldest first reads the oldest copy of each emote', () => {
    expect(names(orderEmotes(list, 'date', 'asc'))).toEqual(['twice', 'rare', 'epic', 'wave', 'clap'])
  })

  it('an owned emote with no date is last when newest first and first when oldest first', () => {
    const undated = [owned('none', 'epic'), owned('dated', 'epic', 100)]
    expect(names(orderEmotes(undated, 'date', 'desc'))).toEqual(['dated', 'none'])
    expect(names(orderEmotes(undated, 'date', 'asc'))).toEqual(['none', 'dated'])
  })

  it('emotes acquired at the same time are told apart by urn', () => {
    const same = [owned('b', 'epic', 100), owned('a', 'epic', 100)]
    expect(names(orderEmotes(same, 'date', 'desc'))).toEqual(['a', 'b'])
    expect(names(orderEmotes(same, 'date', 'asc'))).toEqual(['b', 'a'])
  })

  it('ranks exotic between legendary and mythic', () => {
    const rarities = ['common', 'unique', 'legendary', 'exotic', 'mythic', 'uncommon', 'epic', 'rare'].map((r) => owned(r, r, 1))
    expect(names(orderEmotes([base('wave'), ...rarities], 'rarity', 'desc'))).toEqual(['unique', 'mythic', 'exotic', 'legendary', 'epic', 'rare', 'uncommon', 'common', 'wave'])
    expect(names(orderEmotes([base('wave'), ...rarities], 'rarity', 'asc'))).toEqual(['common', 'uncommon', 'rare', 'epic', 'legendary', 'exotic', 'mythic', 'unique', 'wave'])
  })

  it('a name sort orders the owned emotes, then the base emotes, each by name', () => {
    expect(names(orderEmotes(list, 'name', 'asc'))).toEqual(['epic', 'rare', 'twice', 'clap', 'wave'])
    expect(names(orderEmotes(list, 'name', 'desc'))).toEqual(['twice', 'rare', 'epic', 'wave', 'clap'])
  })

  it('leaves the list it was given as it was', () => {
    const before = names(list)
    orderEmotes(list, 'name', 'asc')
    expect(names(list)).toEqual(before)
  })
})
