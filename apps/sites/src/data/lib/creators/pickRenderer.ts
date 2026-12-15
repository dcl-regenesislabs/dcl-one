// Chooses the creators pages' preview renderer: the Bevy avatar preview this site serves at /avatar-preview/, and
// wearable-preview's Unity renderer only after Bevy failed on the page, with the `unity-wearable-preview` flag on and a
// device and link up to it (phones included). Decided once per page load by `usePreviewRenderer`.

// Benchmark: Unity ~2.8s at ~300Mbps vs ~15.7s at ~4Mbps — require a comfortable link for the big bundle.
export const UNITY_MIN_MBPS = 10
export const UNITY_MIN_DEVICE_MEMORY = 4 // GB
// A hi-DPI screen paired with a modest core count is a proxy for a mid-tier GPU that would struggle
// to drive full-DPR Unity.
export const UNITY_MIN_DPR = 2
export const UNITY_HIDPI_MIN_HW_CONCURRENCY = 8

/** `none`: neither renderer can draw here, and the previews show their load-failed state. */
export type CreatorsRenderer = 'bevy' | 'unity' | 'none'

/** A renderer that draws in a frame. */
export type FrameRenderer = Exclude<CreatorsRenderer, 'none'>

export type RendererReason =
  | 'bevy-default'
  | 'flag-off'
  | 'save-data'
  | 'slow-connection'
  | 'low-device-memory'
  | 'gpu-capability'
  | 'connection-ok'
  | 'optimistic-default'

export type RendererDecision = { renderer: CreatorsRenderer; reason: RendererReason }

export type RendererInputs = {
  /** Whether a Bevy preview on this page load failed to start. */
  bevyFailed: boolean
  /** The `unity-wearable-preview` flag; unknown counts as off. Read only once Bevy failed. */
  unityEnabled: boolean
  /** The link as `@web-core/connection-speed` measured it; `null` when it could not, or was not measured. */
  measuredMbps: number | null
}

type NavigatorConnection = { saveData?: boolean }

function connection(): NavigatorConnection | undefined {
  if (typeof navigator === 'undefined') return undefined
  return (navigator as unknown as { connection?: NavigatorConnection }).connection
}

function deviceMemory(): number | undefined {
  if (typeof navigator === 'undefined') return undefined
  return (navigator as unknown as { deviceMemory?: number }).deviceMemory
}

function hardwareConcurrency(): number | undefined {
  if (typeof navigator === 'undefined') return undefined
  return (navigator as unknown as { hardwareConcurrency?: number }).hardwareConcurrency
}

function devicePixelRatio(): number | undefined {
  if (typeof window === 'undefined') return undefined
  return typeof window.devicePixelRatio === 'number' ? window.devicePixelRatio : undefined
}

/**
 * Bevy until it failed; then Unity when allowed and the device and link look up to it (unknown signals stay
 * optimistic), else nothing.
 */
export function pickRenderer({ bevyFailed, unityEnabled, measuredMbps }: RendererInputs): RendererDecision {
  if (!bevyFailed) return { renderer: 'bevy', reason: 'bevy-default' }
  const none = (reason: RendererReason): RendererDecision => ({ renderer: 'none', reason })

  if (!unityEnabled) return none('flag-off')

  if (connection()?.saveData) return none('save-data')
  if (measuredMbps !== null && measuredMbps < UNITY_MIN_MBPS) return none('slow-connection')

  const memory = deviceMemory()
  if (memory !== undefined && memory < UNITY_MIN_DEVICE_MEMORY) return none('low-device-memory')

  const dpr = devicePixelRatio()
  const cores = hardwareConcurrency()
  if (dpr !== undefined && dpr >= UNITY_MIN_DPR && cores !== undefined && cores < UNITY_HIDPI_MIN_HW_CONCURRENCY) {
    return none('gpu-capability')
  }

  return { renderer: 'unity', reason: measuredMbps !== null ? 'connection-ok' : 'optimistic-default' }
}
