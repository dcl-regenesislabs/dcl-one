import { useCallback, useEffect, useRef, type RefObject } from 'react'

function canSlide(panel: HTMLElement) {
  return (
    document.body.hasAttribute('data-mobile-dialog-motion') &&
    typeof panel.animate === 'function' &&
    window.matchMedia?.('(max-width: 767px) and (prefers-reduced-motion: no-preference)').matches
  )
}

const right = { translate: '100vw 0' }
const rest = { translate: '0px 0px' }

// Navigation removes a page dialog. Keep its inert surface over the restored list for the exit.
// Android can resize the viewport during Back, which cancels document view transitions.
function pageExit(panel: HTMLDialogElement) {
  const offsets = [panel, ...panel.children].map((element) => [element, element.scrollTop] as const)
  return () => {
    if (panel.isConnected || !canSlide(panel)) return
    panel.inert = true
    panel.dataset.exiting = ''
    panel.open = true
    document.body.append(panel)
    for (const [element, offset] of offsets) element.scrollTop = offset
    const exit = panel.animate([rest, right], {
      duration: 190,
      easing: 'ease-in',
      fill: 'forwards'
    })
    const remove = () => panel.remove()
    void exit.finished.then(remove, remove)
  }
}

export function useMobileDialogMotion(
  target: RefObject<HTMLElement | null> | HTMLDialogElement | null,
  enabled = true,
  blocked = false
) {
  const motion = useRef<Animation | null>(null)
  const pending = useRef<(() => void) | null>(null)
  useEffect(() => {
    const panel = target && 'current' in target ? target.current : target
    if (!enabled) return
    if (
      panel &&
      canSlide(panel) &&
      !(panel instanceof HTMLDialogElement && !panel.matches(':modal')) &&
      !panel.matches('dialog[data-page][data-mobile-navigation]')
    ) {
      motion.current = panel.animate([right, rest], { duration: 240, easing: 'ease-out' })
    }
    return () => {
      pending.current?.()
      pending.current = null
      motion.current?.cancel()
      motion.current = null
    }
  }, [target, enabled])

  useEffect(() => {
    if (blocked) {
      pending.current?.()
      pending.current = null
    }
  }, [blocked])

  return useCallback(
    (close: () => void) => {
      if (pending.current || blocked) return
      const panel = target && 'current' in target ? target.current : target
      if (
        !enabled ||
        !panel ||
        !canSlide(panel) ||
        (panel instanceof HTMLDialogElement && !panel.open)
      ) {
        close()
        return
      }
      if (
        panel instanceof HTMLDialogElement &&
        panel.matches(':modal[data-page][data-mobile-navigation]')
      ) {
        const leave = pageExit(panel)
        const timer = window.setTimeout(() => {
          pending.current = null
        }, 1500)
        pending.current = () => {
          clearTimeout(timer)
          leave()
        }
        close()
        return
      }
      if (panel instanceof HTMLDialogElement && !panel.matches(':modal')) {
        close()
        return
      }
      const start = getComputedStyle(panel).translate
      motion.current?.cancel()
      const exit = panel.animate([start === 'none' ? rest : { translate: start }, right], {
        duration: 190,
        easing: 'ease-in',
        fill: 'forwards'
      })
      motion.current = exit
      // Hold the final frame until the owner removes the dialog. A veto restores it.
      const restore = window.setTimeout(() => {
        exit.cancel()
        pending.current = null
      }, 1200)
      pending.current = () => {
        clearTimeout(restore)
        exit.cancel()
      }
      exit.onfinish = () => {
        if (pending.current && panel.isConnected && motion.current === exit) close()
      }
    },
    [target, enabled, blocked]
  )
}
