import { useCallback, useEffect, useId, useState, type KeyboardEvent } from 'react'
import { isComposingKey } from './isComposingKey'

/** Keyboard navigation for search results whose options are destination links. Focus stays in the field. */
export function useSearchOptions(count: number) {
  const listId = useId()
  const [active, setActive] = useState(-1)
  const reset = useCallback(() => setActive(-1), [])
  const activeId = active >= 0 && active < count ? `${listId}-${active}` : undefined

  useEffect(() => {
    if (activeId) document.getElementById(activeId)?.scrollIntoView?.({ block: 'nearest' })
  }, [activeId])

  function onKeyDown(
    event: KeyboardEvent<HTMLInputElement>,
    open: boolean,
    searchable: boolean,
    show: () => void,
    close: () => void
  ) {
    if (isComposingKey(event.nativeEvent)) return
    if (event.key === 'Escape' && open) {
      event.preventDefault()
      close()
    } else if (event.key === 'Enter' && open && activeId) {
      event.preventDefault()
      event.currentTarget.ownerDocument.getElementById(activeId)?.click()
    } else if (searchable && (event.key === 'ArrowDown' || event.key === 'ArrowUp')) {
      event.preventDefault()
      if (!open) show()
      if (event.key === 'ArrowDown') setActive(count > 0 ? (active + 1) % count : 0)
      else if (count > 0) setActive(active <= 0 || active >= count ? count - 1 : active - 1)
    }
  }
  return { listId, active, activeId, reset, onKeyDown }
}
