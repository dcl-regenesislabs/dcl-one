// The purchase dialog over the app, in the shell's dialog (../dialogOverlay): ShopPurchaseDialog, with the buyer's
// confirmation taken there, where the wallet is, not in the app. Escape cancels unless the purchase is processing; a press
// outside closes Insufficient Funds, the one step with nothing under way.

import emotesIcon from '@hud/assets/backpack/icon-emotes.webp'
import { CategoryIcon } from '@hud/features/backpack/categoryIcons'
import { ShopPurchaseDialog, type ShopPurchaseItem, type ShopPurchaseStep } from '@dcl/one-ui/apps/shop/ui'
import { createShellDialogHost, ShellDialog } from '../dialogOverlay'
import type { ShellPurchaseItem, ShellPurchaseView, ShellShopUi } from './purchase'
import { MaskIcon } from '@dcl/one-ui'
import { explorerTxUrl } from '@shop/checkout/chain/explorer'
import { CHAIN } from '@shop/model/chain'

function withIcon(item: ShellPurchaseItem): ShopPurchaseItem {
  const { category, ...rest } = item
  const categoryIcon = category === 'emote' ? <MaskIcon src={emotesIcon} size={16} /> : category ? <CategoryIcon category={category} size={16} /> : undefined
  return { ...rest, categoryIcon }
}

function toStep(view: ShellPurchaseView): ShopPurchaseStep {
  return 'items' in view ? ({ ...view, items: view.items.map(withIcon) } as ShopPurchaseStep) : view
}

/** The dialog's host, mounted once in the shell page; `restoreFocus` gives the focus back to the app. */
export function createShopOverlay(restoreFocus: () => void): ShellShopUi {
  const host = createShellDialogHost(restoreFocus)
  return {
    show(view, handlers, how) {
      host.show(
        (quiet) => (
          <ShellDialog
            step={view.step}
            view={view}
            quiet={quiet}
            onEscape={view.step === 'processing' ? undefined : handlers.onClose}
            onOutside={view.step === 'insufficient' ? handlers.onClose : undefined}
          >
            <ShopPurchaseDialog view={toStep(view)} {...handlers} txUrl={hash => explorerTxUrl(CHAIN.ETHEREUM, hash)} />
          </ShellDialog>
        ),
        how
      )
    },
    hide: () => host.hide()
  }
}
