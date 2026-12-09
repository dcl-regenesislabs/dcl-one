// The self-preview session: launch lists of items the Backpack shows in place of the owned
// catalogue, in a session that saves nothing.
//   from: SystemApi.getSelfPreview (the launch options, checked by the engine at launch)
//   to:   the page, as `selfPreview`; ./wearables and ./emotes read the URN lists and the builder
//         collections (./builderPreview)
import { BevyApi } from '../bevy-api'
import { builderFailures, loadBuilderCollections, registerBuilderPreview } from './builderPreview'
import type { Ctx } from '../bridge'
import type { SelfPreviewOptions } from '@explorer-core/engine/generated'

const NONE: SelfPreviewOptions = { active: false, builderCollections: [], wearables: [], emotes: [], skipped: [] }

let session: Promise<SelfPreviewOptions> | null = null

/** The session's launch lists, read once; empty when the engine lacks the call. A failed read is
 *  not kept, so the next caller asks again rather than taking a saving-off session for a normal one. */
export async function selfPreview(): Promise<SelfPreviewOptions> {
  const read = BevyApi.getSelfPreview
  if (read == null) return NONE
  session ??= read().catch((e: unknown) => {
    session = null
    throw e
  })
  return await session
}

/** The lists, or NONE when the engine cannot answer now (logged). */
async function lists(): Promise<SelfPreviewOptions> {
  try {
    return await selfPreview()
  } catch (e) {
    console.error('[selfPreview] read failed', e)
    return NONE
  }
}

/** The wearable URNs the grid lists instead of the owned catalogue, or null outside that mode. */
export async function previewWearableUrns(): Promise<string[] | null> {
  const { wearables } = await lists()
  return wearables.length > 0 ? wearables : null
}

/** The emote URNs the grid lists beside the base emotes, or null outside that mode. */
export async function previewEmoteUrns(): Promise<string[] | null> {
  const { emotes } = await lists()
  return emotes.length > 0 ? emotes : null
}

/** The builder collection ids the grids list, or null outside that mode. */
export async function previewBuilderCollections(): Promise<string[] | null> {
  const { builderCollections } = await lists()
  return builderCollections.length > 0 ? builderCollections : null
}

export function registerSelfPreview(ctx: Ctx): void {
  const send = async (): Promise<void> => {
    // an unanswered read sends nothing: the page keeps what it knows and asks again later
    const options = await selfPreview().catch((e: unknown) => {
      console.error('[selfPreview] read failed', e)
      return null
    })
    if (options == null) return
    // the notice shows at once; the builder's answers can take a while
    ctx.send({ kind: 'selfPreview', active: options.active, failures: builderFailures() })
    if (options.builderCollections.length === 0) return
    await loadBuilderCollections(options.builderCollections)
    ctx.send({ kind: 'selfPreview', active: options.active, failures: builderFailures() })
  }
  registerBuilderPreview(ctx, () => {
    send().catch((e: unknown) => console.error('[selfPreview] send failed', e))
  })
  ctx.on('hello', send)
  ctx.on('getSelfPreview', send)
}
