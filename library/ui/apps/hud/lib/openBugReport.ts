import type { NavAction } from '@explorer-core/engine/protocol'
import { bugReportUrl } from '@explorer-core/lib/bugReport'
import { isNativeHud } from '@hud-host'

/** Opens the bug report entry: the engine's support page on the native HUD (through `nav`, which
 *  closes the open panels), the help page in a new tab on the web. */
export function openBugReport(nav: (action: NavAction) => void): void {
  if (isNativeHud()) nav('support')
  else window.open(bugReportUrl(), '_blank', 'noopener')
}
