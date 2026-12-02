// Performance issues: each freeze or sustained low frame rate the engine detects while the player
// is in world, relayed as the engine reports it. The page decides whether to offer a report.
//   from: BevyApi.getPerformanceIssueStream.
import { BevyApi } from '../bevy-api'
import { relay } from '../system-helpers'
import type { Ctx } from '../bridge'

export function registerPerformanceIssue(ctx: Ctx): void {
  const open = BevyApi.getPerformanceIssueStream
  if (open == null) return
  relay('performanceIssue', async () => await open.call(BevyApi), (issue) => {
    ctx.send({ kind: 'performanceIssue', issue })
  })
}
