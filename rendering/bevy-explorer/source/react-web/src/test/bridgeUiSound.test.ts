// The bridge scene's UI sound domain: each sound the page names has a clip in the scene's content,
// played from its start at the sound's own volume through an audio source with no position.
import { existsSync } from 'node:fs'
import { resolve } from 'node:path'
import { beforeEach, describe, it, expect, vi } from 'vitest'

const ecs = vi.hoisted(() => {
  const sources = new Map<number, { audioClipUrl: string; volume: number; global: boolean; pitch?: number }>()
  let next = 0
  return {
    sources,
    engine: { addEntity: vi.fn(() => ++next) },
    AudioSource: {
      create: vi.fn((entity: number, value: { audioClipUrl: string; volume: number; global: boolean }) => sources.set(entity, { ...value })),
      getMutable: vi.fn((entity: number) => sources.get(entity)!),
      playSound: vi.fn()
    }
  }
})
vi.mock('../../bridge-scene/node_modules/@dcl/sdk/ecs.js', () => ecs)

const { CLIPS, registerUiSound } = await import('../../bridge-scene/src/domains/uiSound')

type Sound = keyof typeof CLIPS

function bridge(): (sound: Sound) => void {
  const on = new Map<string, (msg: unknown) => void>()
  registerUiSound({ on: (kind: string, handler: (msg: unknown) => void) => on.set(kind, handler) } as never)
  return (sound) => on.get('playUiSound')?.({ kind: 'playUiSound', sound })
}

describe('bridge scene UI sounds', () => {
  beforeEach(() => {
    ecs.sources.clear()
    ecs.AudioSource.create.mockClear()
    ecs.AudioSource.playSound.mockClear()
  })

  it("every sound's clip is in the scene's content", () => {
    const missing = Object.values(CLIPS)
      .map((c) => c.url)
      .filter((url) => !existsSync(resolve(process.cwd(), 'bridge-scene', url)))
    expect(missing).toEqual([])
  })

  it('a sound plays its clip from the start, with no position, at its own volume', () => {
    const play = bridge()
    play('menuOpen')
    const [[entity, source]] = ecs.AudioSource.create.mock.calls
    expect(source).toMatchObject({ audioClipUrl: 'sounds/menu_widget_open.wav', volume: 0.6, global: true, loop: false })
    expect(ecs.AudioSource.playSound).toHaveBeenCalledWith(entity, 'sounds/menu_widget_open.wav', true)
    // a second play uses the same source
    play('menuOpen')
    expect(ecs.AudioSource.create).toHaveBeenCalledTimes(1)
    expect(ecs.AudioSource.playSound).toHaveBeenCalledTimes(2)
  })

  it('two sounds on one clip each keep their own volume and pitch', () => {
    const play = bridge()
    play('toggleOn')
    play('friendsOpen')
    play('buttonPress')
    play('tabSelect')
    const created = ecs.AudioSource.create.mock.calls.map(([, s]) => [s.audioClipUrl, s.volume])
    expect(created).toEqual([
      ['sounds/toggle_enable.wav', 1],
      ['sounds/toggle_enable.wav', 1],
      ['sounds/button_press.wav', 1],
      ['sounds/button_press.wav', 1]
    ])
    const [, friends, , tab] = [...ecs.sources.values()]
    // the panel's and the tab's presses do not vary in pitch
    expect(friends.pitch).toBe(1)
    expect(tab.pitch).toBe(1)
  })
})
