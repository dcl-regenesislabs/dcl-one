import { useEffect, useSyncExternalStore } from 'react'
import { useQuery } from '@tanstack/react-query'
import { track } from '@/data/lib/creators/analytics'
import { measureDownlinkMbps } from '@web-core/connection-speed'
import { FeatureFlag, getIsFeatureEnabled } from '@/data/lib/creators/featureFlags'
import { pickRenderer, type CreatorsRenderer, type RendererDecision } from '@/data/lib/creators/pickRenderer'

// Whether a Bevy preview failed to start on this page load, and who is waiting to hear it.
let bevyFailed = false
const listeners = new Set<() => void>()
let bevyReported = false

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => listeners.delete(listener)
}

function report(decision: RendererDecision, measuredMbps: number | null): void {
  try {
    track('bd_preview_renderer_picked', {
      renderer: decision.renderer,
      reason: decision.reason,
      measured_mbps: measuredMbps === null ? null : Math.round(measuredMbps * 10) / 10
    })
  } catch {
    // Reporting never holds the preview back.
  }
}

/** The renderer after Bevy failed: the flag first, then the link, which is only measured when it is what is left to decide. */
async function decideAfterBevy(): Promise<RendererDecision> {
  // An unreadable flag counts as off, and an unreadable link as unknown.
  const unityEnabled = await getIsFeatureEnabled(FeatureFlag.UNITY_WEARABLE_PREVIEW).catch(() => false)
  // A flag that is off, data saver or a device below the bar has already settled on no renderer, and that user should
  // not pay for the download.
  let decision = pickRenderer({ bevyFailed: true, unityEnabled, measuredMbps: null })
  let measuredMbps: number | null = null
  if (decision.renderer === 'unity') {
    measuredMbps = await measureDownlinkMbps().catch(() => null)
    decision = pickRenderer({ bevyFailed: true, unityEnabled, measuredMbps })
  }
  report(decision, measuredMbps)
  return decision
}

/** Called by a preview whose Bevy frame failed: every preview on the page mounts again under the next renderer. */
export function reportBevyFailed(): void {
  if (bevyFailed) return
  bevyFailed = true
  for (const listener of listeners) listener()
}

/**
 * The renderer every preview mounts with. Bevy at once, reading neither the flag nor the link. Once a Bevy preview
 * failed on this page load, `undefined` while the `unity-wearable-preview` flag and the link probe are pending
 * (callers render nothing for the preview then), then Unity or `none`. Each pick is reported once per page load.
 */
export function usePreviewRenderer(): CreatorsRenderer | undefined {
  const failed = useSyncExternalStore(subscribe, () => bevyFailed, () => false)
  const fallback = useQuery({
    queryKey: ['preview-renderer', 'after-bevy'],
    queryFn: decideAfterBevy,
    enabled: failed,
    staleTime: Infinity,
    gcTime: Infinity,
    retry: false
  })
  useEffect(() => {
    if (failed || bevyReported) return
    bevyReported = true
    report(pickRenderer({ bevyFailed: false, unityEnabled: false, measuredMbps: null }), null)
  }, [failed])
  return failed ? fallback.data?.renderer : 'bevy'
}
