// /play's Credits balance for the shared HUD (`@hud-host`'s `credits`): the app asks the web shell, which signs the
// read as the login's account (the in-world Shop's own balance read). Outside the shell (a credentialless embed)
// there is no login to sign with, so no balance shows.
import type { HostCredits } from '@explorer-core/hostContract'
import { inShell, onShellMessage, shellRequest } from '@explorer-core/lib/shell'
import { CREDITS_EVENT, CREDITS_METHODS, CREDITS_PROTOCOL, isCreditsEvent, parseCreditsCapabilities } from '@dcl/one-ui/apps/shop/creditsProtocol'
import { parseOperationEvent, SHOP_EVENT } from '@dcl/one-ui/apps/shop/shopProtocol'

/** The shell loads its Buy Credits code on the first request; it answers as soon as its dialog is up. */
const OPEN_TIMEOUT_MS = 30_000

export const credits: HostCredits | null = inShell
  ? {
      async balance() {
        try {
          // The Shop's own read, loaded when first asked for: none of the Shop's reads load with the host.
          const { readBalance } = await import('@dcl/one-ui/apps/shop/balance')
          const answer = await readBalance()
          return answer != null && Number.isFinite(answer.credits) ? answer.credits : null
        } catch {
          return null
        }
      },
      onChange(fn) {
        // A purchase that succeeded spent Credits: once for each, however often the shell repeats its event, and
        // not for a NAME's rehearsal, which spends none.
        const spent = new Set<string>()
        const stopSpent = onShellMessage(SHOP_EVENT, (m) => {
          const op = parseOperationEvent(m)
          if (op?.state !== 'succeeded' || (op.name !== undefined && op.mode === 'simulation') || spent.has(op.operation)) return
          spent.add(op.operation)
          fn()
        })
        // A pack order that was granted added some.
        const stopBought = onShellMessage(CREDITS_EVENT, (m) => {
          if (isCreditsEvent(m)) fn()
        })
        // Credits bought on the site's page, in another tab, show once the player is back on this one.
        const back = (): void => {
          if (document.visibilityState === 'visible') fn()
        }
        document.addEventListener('visibilitychange', back)
        return () => {
          stopSpent()
          stopBought()
          document.removeEventListener('visibilitychange', back)
        }
      },
      async canBuy() {
        try {
          return parseCreditsCapabilities(await shellRequest(CREDITS_METHODS.capabilities)).available
        } catch {
          return false
        }
      },
      async buy(input) {
        await shellRequest(CREDITS_METHODS.open, { v: CREDITS_PROTOCOL, ...(input ? { input } : {}) }, OPEN_TIMEOUT_MS)
      }
    }
  : null
