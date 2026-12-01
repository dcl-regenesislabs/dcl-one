import type { Setting } from '../../engine/protocol'

/** Comparable saved values from the engine's settings reply and its bridge's preset. */
export function qualitySettingsReport(settings: readonly Setting[]): Record<string, string | number | boolean> | undefined {
  const active = new Map(settings.filter((s) => !s.disabled).map((s) => [s.name, s]))
  const choice = (name: string) => {
    const setting = active.get(name)
    return setting?.namedVariants[setting.value]?.name
  }
  const number = (name: string) => {
    const setting = active.get(name)
    return setting && setting.namedVariants.length === 0 && Number.isFinite(setting.value) ? setting.value : undefined
  }
  const toggle = (name: string) => {
    const value = choice(name)
    return value === 'On' ? true : value === 'Off' ? false : undefined
  }

  const preset = choice('Graphics Preset')
  if (preset === undefined) return undefined

  const frameRate = choice('Target Frame Rate')
  const fps = frameRate?.match(/^(\d+) fps$/)?.[1]
  const resolution = number('Render Resolution')
  const antialiasing = choice('Anti-aliasing')
  const samples = antialiasing?.match(/^MSAA ([248])x$/)?.[1]
  const shadows = choice('Shadow settings')
  const values = {
    fps_limit: fps === undefined ? undefined : Number(fps),
    vsync: toggle('VSync'),
    resolution_scale: resolution === undefined ? undefined : resolution / 100,
    msaa: samples === undefined ? (antialiasing === undefined ? undefined : 'Off') : `X${samples}`,
    anti_aliasing: antialiasing,
    bloom: toggle('Bloom'),
    avatar_outline: toggle('Avatar Outline'),
    sun_shadows: shadows === undefined ? undefined : shadows !== 'Off',
    sun_lens_flare: toggle('Lens Flare'),
    max_scene_lights: number('Light Count'),
    shadow_quality: shadows === 'Off' ? undefined : shadows,
    shadow_distance: number('Shadow Distance'),
    spring_bone_simulation: toggle('Jiggle Bones')
  }
  const measured = Object.entries(values).filter((entry): entry is [string, string | number | boolean] => entry[1] !== undefined)
  if (measured.length === 0 && frameRate !== 'Max') return undefined
  return { preset, ...Object.fromEntries(measured) }
}
