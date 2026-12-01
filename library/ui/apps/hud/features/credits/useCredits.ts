// The player's Credits, where the host's page can read the balance (`@hud-host`'s `credits`; Sites /play). The
// host signs the read as the account that is signed in, so there is nothing to show for a guest or nobody.
import { useCallback, useEffect, useState } from 'react'
import { checkoutSiteUrl, credits } from '@hud-host'
import { withUtm } from '@explorer-core/lib/utm'
import { useOptionalSession } from '../session/SessionContext'

/** The amount as the design writes it: whole, with no thousands separator. */
const WHOLE = new Intl.NumberFormat('en-US', { maximumFractionDigits: 0, useGrouping: false })
export const wholeCredits = (amount: number): string => WHOLE.format(amount)

/** Opens the page that sells Credits, in a new tab: the site whose node the in-world checkout reads its balance from (the host's checkoutSiteUrl). */
export function openCreditsPage(): void {
  window.open(withUtm(checkoutSiteUrl('/shop/credits')), '_blank', 'noopener')
}

/**
 * The signed-in account's whole Credits while `shown`, or undefined where there is none to show: no host that can
 * read it, a guest, and until the first answer. Read as the surface shows and again whenever the host says the
 * balance may have changed, one read at a time: a change while one is on its way is read once more after it. An
 * amount already shown stays while it is read again and when that read answers none (the host's answer for a read
 * that failed too), and goes with the account it was read for.
 */
export function useCredits(shown: boolean): number | undefined {
  const account = useOptionalSession()?.login.account ?? ''
  const [balance, setBalance] = useState<{ account: string; credits: number | null } | null>(null)
  useEffect(() => {
    const host = credits
    if (!host || !shown) return
    let live = true
    let reading = false
    let again = false
    const read = (): void => {
      if (reading) {
        again = true
        return
      }
      reading = true
      void host
        .balance()
        .then((amount) => {
          if (live) setBalance((had) => (amount == null && had?.account === account && had.credits != null ? had : { account, credits: amount }))
        })
        // The contract answers none on a failure; a host that throws instead leaves what is shown as it is.
        .catch(() => undefined)
        .finally(() => {
          reading = false
          if (live && again) {
            again = false
            read()
          }
        })
    }
    read()
    const stop = host.onChange(read)
    return () => {
      // An answer still on its way is for a surface that is gone, or for another account.
      live = false
      stop()
    }
  }, [shown, account])
  return credits != null && balance?.account === account ? (balance.credits ?? undefined) : undefined
}

/**
 * BUY CREDITS: the host's own dialog where this session can buy there (asked once per account), else the credits
 * page of the site in a new tab. The answer is known before the press, so the tab opens in the press itself.
 */
export function useBuyCredits(): (input?: 'pointer' | 'keyboard') => void {
  const account = useOptionalSession()?.login.account ?? ''
  const [inHost, setInHost] = useState(false)
  useEffect(() => {
    setInHost(false)
    const host = credits
    if (!host) return
    let live = true
    void host.canBuy().then(
      (yes) => live && setInHost(yes),
      () => {}
    )
    return () => {
      live = false
    }
  }, [account])
  return useCallback(
    (input) => {
      if (credits && inHost) {
        credits.buy(input).catch((e: unknown) => console.warn('[credits] could not open', e))
        return
      }
      openCreditsPage()
    },
    [inHost]
  )
}
