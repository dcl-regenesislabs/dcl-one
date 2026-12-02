import { reloadPage } from '@explorer-core/lib/reloadPage'
import { inShell, postToShell } from '@explorer-core/lib/shell'
import { dropDestination } from '@explorer-core/lib/startScreenUrl'

// Back to the lobby from a failed entry, keeping the sign-in: the place goes from the address bar
// and the page loads again, so the engine session ends and the new page opens on the lobby with the
// stored sign-in. Inside the shell, the shell does it: from
// here a reload would only load the app's iframe. The web only: the desktop engine can't return to
// the lobby once a world is entered.
export function returnToLobby(): void {
  if (inShell) return postToShell({ type: 'bevy-shell:lobby' })
  dropDestination()
  reloadPage()
}
