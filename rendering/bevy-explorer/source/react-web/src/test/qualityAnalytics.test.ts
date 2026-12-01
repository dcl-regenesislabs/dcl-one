import { describe, expect, it } from 'vitest'
import type { Setting } from '@explorer-core/engine/protocol'
import { qualitySettingsReport } from '@explorer-core/features/session/qualityAnalytics'

function setting(name: string, value: number, names: string[] = [], disabled = false): Setting {
  return {
    name,
    category: 'Graphics',
    description: '',
    minValue: 0,
    maxValue: 150,
    namedVariants: names.map((variant) => ({ name: variant, description: '' })),
    value,
    default: value,
    stepSize: 1,
    disabled
  }
}

describe('quality settings analytics', () => {
  it('uses the confirmed preset and comparable fields with their units', () => {
    expect(qualitySettingsReport([
      setting('Graphics Preset', 3, ['Low', 'Medium', 'High', 'Custom']),
      setting('Target Frame Rate', 1, ['30 fps', '60 fps', 'Max']),
      setting('Render Resolution', 70),
      setting('VSync', 1, ['Off', 'On'], true),
      setting('Anti-aliasing', 2, ['Off', 'FXAA (Low)', 'FXAA (High)']),
      setting('Bloom', 1, ['Off', 'On']),
      setting('Avatar Outline', 1, ['Off', 'On']),
      setting('Shadow Distance', 20),
      setting('Light Count', 6),
      setting('Jiggle Bones', 0, ['Off', 'On'])
    ])).toEqual({
      preset: 'Custom',
      fps_limit: 60,
      resolution_scale: 0.7,
      msaa: 'Off',
      anti_aliasing: 'FXAA (High)',
      bloom: true,
      avatar_outline: true,
      max_scene_lights: 6,
      shadow_distance: 20,
      spring_bone_simulation: false
    })
  })

  it('distinguishes multisampling from FXAA and a disabled sun from shadow quality', () => {
    expect(qualitySettingsReport([
      setting('Graphics Preset', 0, ['Custom']),
      setting('Anti-aliasing', 1, ['Off', 'MSAA 4x']),
      setting('Shadow settings', 0, ['Off', 'Low', 'High'])
    ])).toEqual({ preset: 'Custom', msaa: 'X4', anti_aliasing: 'MSAA 4x', sun_shadows: false })
  })

  it('waits for the bridge to publish a preset and omits unavailable settings', () => {
    const fps = setting('Target Frame Rate', 1, ['60 fps', 'Max'])
    const preset = setting('Graphics Preset', 0, ['Low'])
    expect(qualitySettingsReport([fps])).toBeUndefined()
    expect(qualitySettingsReport([preset])).toBeUndefined()
    expect(qualitySettingsReport([preset, fps])).toEqual({ preset: 'Low' })
  })
})
