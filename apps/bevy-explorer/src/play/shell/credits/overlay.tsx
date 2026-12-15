// The Buy Credits panel over the app, in the shell's dialog (../dialogOverlay): the pack is picked there, in the page
// that signs the order and opens the payment page. Escape closes it, as its CLOSE does (a payment made in the other
// tab is still granted).

import { CreditsTopUpPanel } from '@hud/features/credits/CreditsTopUpPanel'
import { createShellDialogHost, ShellDialog } from '../dialogOverlay'
import type { ShellTopUpUi } from './topUp'

/** The panel's host, mounted once in the shell page; `restoreFocus` gives the focus back to the app. */
export function createTopUpOverlay(restoreFocus: () => void): ShellTopUpUi {
  const host = createShellDialogHost(restoreFocus)
  return {
    show(view, handlers, how) {
      host.show(
        (quiet) => (
          <ShellDialog title="Buy Credits" step={view.step} view={view} quiet={quiet} onEscape={handlers.onClose}>
            <CreditsTopUpPanel view={view} handlers={handlers} />
          </ShellDialog>
        ),
        how
      )
    },
    hide: () => host.hide()
  }
}
