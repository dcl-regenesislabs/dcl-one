// Leave the Explorer. On the desktop the engine quits, asked directly (the page's `quit` envelope,
// src/react_hud_cef.rs): that needs no session, and the launch gate is up before there is one. A
// tab the user opened themselves can't be closed by script, so send them somewhere safe instead:
// the host's fixed exit, never an address a link chose. Inside the shell, the shell does it: from
// here it would only navigate the app's iframe.
import { cefQuit } from '@explorer-core/lib/cefNativeBridge'
import { inShell, postToShell } from '@explorer-core/lib/shell'
import { exitUrl, isNativeHud } from '@hud-host'

export function exitApplication(): void {
  if (isNativeHud()) {
    if (!cefQuit()) console.warn('[exit] no engine to quit')
    return
  }
  if (inShell) return postToShell({ type: 'bevy-shell:exit' })
  window.close()
  window.location.replace(exitUrl())
}
