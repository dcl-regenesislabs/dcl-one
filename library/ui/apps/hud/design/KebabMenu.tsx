// KebabMenu — the shared KebabMenu. While open it is a cancel layer, so the engine's Cancel action closes it. A
// pointer press on its button keeps no focus there, as for every HUD control (lib/pressedWith.ts), so the next key is
// the game's; a keyboard press keeps it, and the menu's own rules move it. The menu opens right after its button, so a
// Tab after a pointer press still enters it: the browser moves on from where the released focus was.

import { KebabMenu as SharedKebabMenu, type KebabMenuProps } from '@dcl/one-ui'
import { registerCancelLayer } from '@explorer-core/lib/cancelLayers'
import { pressedWith } from '../lib/pressedWith'

export function KebabMenu(props: Omit<KebabMenuProps, 'whileOpen'>): React.JSX.Element {
  return (
    // `display: contents` keeps the box out of the layout: the menu's button sits where the caller puts it.
    <div
      style={{ display: 'contents' }}
      onClick={(event) => {
        if (pressedWith(event) !== 'pointer' || !(event.target instanceof Element)) return
        const button = event.target.closest('button[aria-haspopup="menu"]')
        // The menu's own rows (a submenu's opener among them) keep their rules.
        if (button instanceof HTMLElement && button.closest('[role="menu"]') == null) button.blur()
      }}
    >
      <SharedKebabMenu {...props} whileOpen={registerCancelLayer} />
    </div>
  )
}
