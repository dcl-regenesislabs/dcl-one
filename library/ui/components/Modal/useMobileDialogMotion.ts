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

// A detail URL replaces the list. Slide its snapshot over the restored list, including the header.
function dismissPage(close: () => void, settled: () => void) {
  const root = document.documentElement
  root.dataset.leavingDetail = ''
  let release: () => void
  const restored = new Promise<void>((resolve) => {
    release = resolve
  })
  const transition = document.startViewTransition(() => {
    close()
    return restored
  })
  // A cancelled navigation must never leave the page frozen.
  const timeout = window.setTimeout(() => {
    transition.skipTransition()
    release()
  }, 1000)
  const reset = () => {
    clearTimeout(timeout)
    delete root.dataset.leavingDetail
    settled()
  }
  void transition.finished.then(reset, reset)
  return () => {
    clearTimeout(timeout)
    release()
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
        panel.matches('dialog[data-page][data-mobile-navigation]') &&
        typeof document.startViewTransition === 'function'
      ) {
        pending.current = dismissPage(close, () => {
          pending.current = null
        })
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
