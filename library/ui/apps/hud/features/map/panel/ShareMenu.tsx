// The share menu of a place or an event: post on X, or copy its link. Opened from the keyboard its first item
// takes the focus, which goes back to the Share button when the menu closes from the keyboard; opened with the
// pointer, or closed by a pointer press on one of its rows, none. While open it is a cancel layer, so the engine's Cancel closes it wherever the focus is.

import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { ShareLinks } from '@explorer-core/features/map/shareLinks'
import { registerCancelLayer } from '@explorer-core/lib/cancelLayers'
import { ContextMenu, showToast } from '../../../design'
import { PANEL_ART } from '../mapArt'
import styles from './MapPanel.module.css'
import { MaskIcon } from '@dcl/one-ui'
import { pressedWith, releasePointerFocus, type PressedWith } from '../../../lib/pressedWith'

/** A Share button's menu: how the button last pressed it (null while it is closed) and how many keyboard presses it
 *  took, each of which moves the focus into the menu, also while it is open. A pointer press leaves the button
 *  unfocused, as it leaves the menu. */
export interface ShareMenuState {
  openedWith: PressedWith | null
  keyboardPresses: number
  press: (event: React.MouseEvent<HTMLElement>) => void
  close: () => void
}

export function useShareMenu(): ShareMenuState {
  const [state, setState] = useState<{ openedWith: PressedWith | null; keyboardPresses: number }>({ openedWith: null, keyboardPresses: 0 })
  const press = useCallback((event: React.MouseEvent<HTMLElement>): void => {
    releasePointerFocus(event)
    const by = pressedWith(event)
    setState((was) => ({ openedWith: by, keyboardPresses: was.keyboardPresses + (by === 'keyboard' ? 1 : 0) }))
  }, [])
  const close = useCallback((): void => setState((was) => ({ ...was, openedWith: null })), [])
  return { ...state, press, close }
}

export function ShareMenu({ links, menu }: { links: ShareLinks; menu: ShareMenuState }): React.JSX.Element {
  const ref = useRef<HTMLDivElement>(null)
  // the latest `close`, so a parent drawing again does not take the focus back to the first item
  const close = useRef(menu.close)
  close.current = menu.close
  // The Share button a keyboard press came from, to give the focus back to when the menu closes with it inside.
  const opener = useRef<HTMLElement | null>(null)
  // The keyboard press that first moves the focus in: the one that opened the menu, or the next one.
  const firstPress = useRef(menu.openedWith === 'keyboard' ? menu.keyboardPresses : menu.keyboardPresses + 1)
  useEffect(() => {
    if (menu.keyboardPresses < firstPress.current) return
    if (document.activeElement instanceof HTMLElement && !ref.current?.contains(document.activeElement)) opener.current = document.activeElement
    ref.current?.querySelector('button')?.focus()
  }, [menu.keyboardPresses])
  // Before the menu leaves the page, while the focus can still be found inside it. A pointer press inside it,
  // with no key since, closes it with no focus on Share: the next key is the game's.
  useLayoutEffect(() => {
    const node = ref.current
    let pointerPressed = false
    const onPointerDown = (): void => {
      pointerPressed = true
    }
    const onKeyDown = (): void => {
      pointerPressed = false
    }
    node?.addEventListener('pointerdown', onPointerDown)
    node?.addEventListener('keydown', onKeyDown)
    return () => {
      node?.removeEventListener('pointerdown', onPointerDown)
      node?.removeEventListener('keydown', onKeyDown)
      if (pointerPressed) return
      if (node?.contains(document.activeElement) && opener.current?.isConnected) opener.current.focus()
    }
  }, [])
  useEffect(() => {
    const onDown = (e: PointerEvent): void => {
      if (ref.current != null && !ref.current.contains(e.target as Node)) close.current()
    }
    document.addEventListener('pointerdown', onDown, true)
    const off = registerCancelLayer(() => close.current())
    return () => {
      document.removeEventListener('pointerdown', onDown, true)
      off()
    }
  }, [])
  return (
    <div ref={ref} className={styles.shareMenu}>
      <ContextMenu
        items={[
          {
            label: 'Share on X',
            icon: <MaskIcon src={PANEL_ART.twitter} size={18} />,
            onClick: () => {
              window.open(links.x, '_blank', 'noopener')
              menu.close()
            }
          },
          {
            label: 'Copy Link',
            icon: <MaskIcon src={PANEL_ART.link} size={18} />,
            onClick: () => {
              void navigator.clipboard?.writeText(links.copy)
              showToast('Link copied!', { duration: 1000 })
              menu.close()
            }
          }
        ]}
      />
    </div>
  )
}
