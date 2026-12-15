// Beside Tooltip, not Modal: Creator Hub builds Tooltip from source and serves and tracks only this folder.
import {
  createContext,
  createElement,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  type ReactNode
} from 'react'

/**
 * Where the tips and menus opened inside an overlay draw, and how its Escape reaches them: `portal` is an element of
 * the overlay outside its clipped or transformed panels, and `register` lists an open one until it closes.
 */
export type OverlayLayerValue = {
  portal: HTMLElement | null
  register: (dismiss: () => void) => () => void
}
type ModalOverlay = OverlayLayerValue

export const ModalPortalContext = createContext<ModalOverlay | null>(null)

export function useModalEscape(open: boolean, dismiss: () => void) {
  const modal = useContext(ModalPortalContext)
  const latest = useRef(dismiss)
  useEffect(() => {
    latest.current = dismiss
  }, [dismiss])
  useEffect(() => {
    if (open) return modal?.register(() => latest.current())
  }, [modal, open])
  return modal
}

/**
 * An overlay's layer, for an overlay other than Modal (a fixed shell, a native drawer): the tips and menus inside it
 * draw into `portal` and register while open. `dismissTop` closes the last one opened and says whether there was
 * one; the overlay's Escape calls it first and does its own close only when it returns `false`.
 */
export function useOverlayLayer(portal: HTMLElement | null) {
  // In opening order: Escape closes the last one first.
  const overlays = useRef(new Set<() => void>())
  const register = useCallback((dismiss: () => void) => {
    overlays.current.add(dismiss)
    return () => {
      overlays.current.delete(dismiss)
    }
  }, [])
  const layer = useMemo(() => ({ portal, register }), [portal, register])
  const dismissTop = useCallback(() => {
    const dismiss = Array.from(overlays.current).at(-1)
    if (!dismiss) return false
    // Dropped before it runs: a controlled overlay that stays open gives the next Escape to the overlay.
    overlays.current.delete(dismiss)
    dismiss()
    return true
  }, [])
  return { layer, dismissTop }
}

/** Gives `layer` (from useOverlayLayer) to the tips and menus inside. */
export function OverlayLayer({
  layer,
  children
}: {
  layer: OverlayLayerValue
  children?: ReactNode
}) {
  return createElement(ModalPortalContext.Provider, { value: layer }, children)
}

// Given by the shared Modal alone: an overlay layer gives ModalPortalContext too, without a modal dialog of its own.
const InsideModalContext = createContext(false)

/** Marks its children as inside the shared Modal's dialog. Only Modal renders it. */
export const InsideModalProvider = InsideModalContext.Provider

/** Whether this renders inside the shared Modal, whose dialog is then the modal one: a card inside it is not. */
export function useInsideModal(): boolean {
  return useContext(InsideModalContext)
}
