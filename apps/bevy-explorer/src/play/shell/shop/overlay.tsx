// The purchase dialog over the app, in the shell's dialog (../dialogOverlay): ShopPurchaseDialog, with the buyer's
// confirmation taken there, where the wallet is, not in the app. Escape cancels unless the purchase is processing; a press
// outside closes Insufficient Funds, the one step with nothing under way. One wearable or emote shows beside the buyer's
// avatar wearing or playing it (./purchaseAvatar), where the page has a line to the app.

import emotesIcon from '@hud/assets/backpack/icon-emotes.webp'
import { CategoryIcon } from '@hud/features/backpack/categoryIcons'
import { ShopPurchaseDialog, type ShopPurchaseItem, type ShopPurchaseStep } from '@dcl/one-ui/apps/shop/ui'
import { createShellDialogHost, ShellDialog } from '../dialogOverlay'
import type { ShellPurchaseItem, ShellPurchaseView, ShellShopUi } from './purchase'
import { MaskIcon } from '@dcl/one-ui'
import { explorerTxUrl } from '@shop/checkout/chain/explorer'
import { CHAIN } from '@shop/model/chain'
import { PurchaseAvatar, type ShopPreviewLink } from './purchaseAvatar'

function withIcon(item: ShellPurchaseItem): ShopPurchaseItem {
  const { category, ...rest } = item
  const categoryIcon = category === 'emote' ? <MaskIcon src={emotesIcon} size={16} /> : category ? <CategoryIcon category={category} size={16} /> : undefined
  return { ...rest, categoryIcon }
}

function toStep(view: ShellPurchaseView): ShopPurchaseStep {
  return 'items' in view ? ({ ...view, items: view.items.map(withIcon) } as ShopPurchaseStep) : view
}

/** Whether Escape may close this step: not while a purchase is processing, nor while the wallet is asked on a step with
 *  no way out (its CLOSE does nothing), so a close the browser forces cannot leave the app blocked under a closed dialog. */
function closes(view: ShellPurchaseView): boolean {
  if (view.step === 'processing') return false
  return view.step !== 'wallet' || view.close !== undefined
}

/** The avatar beside a step's one wearable or emote, where the page can ask the app to draw it. */
function avatarFor(view: ShellPurchaseView, preview: ShopPreviewLink | undefined): React.ReactNode {
  if (preview == null || !('items' in view) || view.items.length !== 1) return undefined
  const one = view.items[0]
  if (one == null || one.kind === 'name' || one.urn == null || one.category == null) return undefined
  return <PurchaseAvatar link={preview} urn={one.urn} category={one.category} />
}

/** The dialog's host, mounted once in the shell page; `restoreFocus` gives the focus back to the app, `preview` is the
 *  line to it the avatar is drawn through. */
export function createShopOverlay(restoreFocus: () => void, preview?: ShopPreviewLink): ShellShopUi {
  const host = createShellDialogHost(restoreFocus)
  return {
    show(view, handlers, how) {
      host.show(
        (quiet) => (
          <ShellDialog
            title="Purchase"
            step={view.step}
            view={view}
            quiet={quiet}
            onEscape={closes(view) ? handlers.onClose : undefined}
            onOutside={view.step === 'insufficient' ? handlers.onClose : undefined}
          >
            <ShopPurchaseDialog view={toStep(view)} {...handlers} txUrl={hash => explorerTxUrl(CHAIN.ETHEREUM, hash)} avatar={avatarFor(view, preview)} />
          </ShellDialog>
        ),
        how
      )
    },
    hide: () => host.hide()
  }
}
