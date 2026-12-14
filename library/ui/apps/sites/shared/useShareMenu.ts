import { useEffect, useState, type MouseEvent } from 'react'
import type { AnchoredMenuProps } from '../../../components/ContextMenu/AnchoredMenu'

/** The room between a Share button and its menu. */
const GAP = 4

type Open = { opener: HTMLElement; buttonRect: DOMRect }

/**
 * The menu sits outside the card so overflow cannot clip it. Close it when a page or rail scroll
 * moves the button away from the position captured on click.
 */
export function useShareMenu(label: string): {
  trigger: {
    'aria-label': string
    'aria-haspopup': 'menu'
    'aria-expanded': boolean
    onClick: (event: MouseEvent<HTMLElement>) => void
  }
  menu: Pick<AnchoredMenuProps, 'open' | 'anchor' | 'ignore' | 'onClose' | 'aria-label'>
} {
  const [open, setOpen] = useState<Open | null>(null)

  useEffect(() => {
    if (!open) return
    const opener = open.opener
    const { left, top } = opener.getBoundingClientRect()
    const scrolled = () => {
      const now = opener.getBoundingClientRect()
      if (Math.abs(now.left - left) > 1 || Math.abs(now.top - top) > 1) setOpen(null)
    }
    document.addEventListener('scroll', scrolled, { capture: true, passive: true })
    return () => document.removeEventListener('scroll', scrolled, { capture: true })
  }, [open?.opener])

  return {
    trigger: {
      'aria-label': label,
      'aria-haspopup': 'menu',
      'aria-expanded': open != null,
      onClick: (event) => {
        if (open) return setOpen(null)
        const opener = event.currentTarget
        setOpen({ opener, buttonRect: opener.getBoundingClientRect() })
      }
    },
    menu: {
      open: open != null,
      anchor: open ? { buttonRect: open.buttonRect, gap: GAP } : { x: 0, y: 0 },
      ignore: open?.opener,
      onClose: () => setOpen(null),
      'aria-label': label
    }
  }
}
