// A message's options: the dots in its bubble's corner and their menu, Copy and then Translate or
// See Original, in a layer of its own (the messages list clips what it paints).

import { useEffect, useLayoutEffect, useState } from 'react'
import { createPortal } from 'react-dom'
import { MenusCopy, MenusTranslate } from '@dcl/one-ui'
import type { Translation } from '@explorer-core/features/chat/translation'
import { ContextMenu, type ContextMenuItem } from '../../design'
import { MessageDots } from './ChatIcons'
import { MENU_LAYER, useAnchoredMenu } from './ConversationMenu'
import styles from './Chat.module.css'

export const MESSAGE_OPTIONS_LABEL = 'Message options'

const MENU_WIDTH = 218
const MENU_GAP = 4

export function MessageMenu({ bubble, text, translation, onTranslate, onShowOriginal }: {
  bubble: React.RefObject<HTMLElement | null>
  /** What Copy takes. */
  text: string
  translation?: Translation
  onTranslate?: () => void
  onShowOriginal?: (original: boolean) => void
}): React.JSX.Element {
  const { open, at, button, menu, toggle, close, place } = useAnchoredMenu((r, scale) => {
    const b = bubble.current?.getBoundingClientRect() ?? r
    return { left: b.right + MENU_GAP * scale, top: b.top }
  })
  // kept on the screen, by its measured (scaled) size
  const [fitted, setFitted] = useState<{ left: number; top: number } | null>(null)
  useLayoutEffect(() => {
    const layer = menu.current
    if (!open || at == null || layer == null) return setFitted(null)
    const size = layer.getBoundingClientRect()
    let left = at.left
    if (left + size.width > window.innerWidth) {
      const b = bubble.current?.getBoundingClientRect()
      if (b != null) left = b.left - (at.left - b.right) - size.width
    }
    left = Math.min(Math.max(0, left), Math.max(0, window.innerWidth - size.width))
    const top = Math.min(Math.max(0, at.top), Math.max(0, window.innerHeight - size.height))
    setFitted({ left, top })
  }, [open, at, menu, bubble])
  // the menu follows its message while the list scrolls, until the message leaves the view
  useEffect(() => {
    if (!open) return
    const onScroll = (e: Event): void => {
      const dots = button.current
      if (dots == null || !(e.target instanceof Element) || !e.target.contains(dots)) return
      const view = e.target.getBoundingClientRect()
      const r = dots.getBoundingClientRect()
      if (r.bottom < view.top || r.top > view.bottom) close()
      else place()
    }
    document.addEventListener('scroll', onScroll, true)
    return () => document.removeEventListener('scroll', onScroll, true)
  }, [open, button, close, place])

  const translated = translation?.status === 'done' && !translation.showOriginal
  const items: ContextMenuItem[] = [
    {
      label: 'Copy',
      icon: <MenusCopy size={20} />,
      onClick: () => {
        close()
        // no clipboard outside a secure context, or in a host that withholds it
        void navigator.clipboard?.writeText(text).catch(() => {})
      }
    }
  ]
  if (onTranslate != null) {
    items.push(
      translated && onShowOriginal != null
        ? { label: 'See Original', icon: <MenusTranslate size={20} />, onClick: () => { close(); onShowOriginal(true) } }
        : {
            label: 'Translate',
            icon: <MenusTranslate size={20} />,
            onClick: () => {
              close()
              if (translation?.status === 'done' && onShowOriginal != null) onShowOriginal(false)
              else onTranslate()
            }
          }
    )
  }
  return (
    <>
      <button ref={button} type="button" className={styles.optionsBtn} aria-label={MESSAGE_OPTIONS_LABEL} aria-haspopup="menu" aria-expanded={open} onClick={toggle}>
        <MessageDots />
      </button>
      {open && at != null && createPortal(
        <div ref={menu} className={styles.menuLayer} style={fitted ?? at} {...{ [MENU_LAYER]: '' }}>
          <ContextMenu items={items} width={MENU_WIDTH} aria-label={MESSAGE_OPTIONS_LABEL} />
        </div>,
        document.body
      )}
    </>
  )
}
