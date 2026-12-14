// The signed-in wallet's platform ban, relayed to the page.
//   from: SystemApi.getPlatformBanStream (the engine's ban_block answer, whole on every change)
//         SystemApi.checkPlatformBan (a check the page asks for, answered once it ends)
//   to:   the page, as `platformBan` and `platformBanChecked`
import { BevyApi } from '../bevy-api'
import { relay } from '../system-helpers'
import type { Ctx } from '../bridge'
import type { PlatformBanNotice } from '@explorer-core/engine/generated'

export function registerPlatformBan(ctx: Ctx): void {
  let latest: PlatformBanNotice | null = null
  const send = (): void => {
    if (latest != null) ctx.send({ kind: 'platformBan', ban: latest })
  }
  // Re-sends the last notice on every `hello`.
  ctx.on('hello', send)

  ctx.on('checkPlatformBan', async (msg) => {
    const ban = await (BevyApi.checkPlatformBan?.() ?? Promise.resolve(null)).catch((e: unknown) => {
      console.error('[platformBan] check failed', e)
      return null
    })
    if (ban != null) latest = ban
    ctx.send({ kind: 'platformBanChecked', requestId: msg.requestId, ban })
  })

  const open = BevyApi.getPlatformBanStream
  if (open == null) return
  relay('platformBan', async () => await open(), (ban) => {
    latest = ban
    send()
  })
}
