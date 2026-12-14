import { useEffect, useLayoutEffect, useRef, useState } from 'react';

interface PopoverDismissOptions {
  popoverRef: React.RefObject<HTMLElement>;
  /** The control that opened the popover: a mousedown on it is left to its own handler. */
  anchorRef?: React.RefObject<HTMLElement>;
  open: boolean;
  onDismiss: () => void;
  /** A selector for elements outside the popover that belong to it, such as a panel it opens. */
  inside?: string;
}

/** Dismisses an open popover on a mousedown outside it, or on a scroll outside it. */
export function usePopoverDismiss({
  popoverRef,
  anchorRef,
  open,
  onDismiss,
  inside,
}: PopoverDismissOptions): void {
  const dismissRef = useRef(onDismiss);
  dismissRef.current = onDismiss;

  useEffect(() => {
    if (!open) return;
    const onScroll = (e: Event) => {
      if (popoverRef.current?.contains(e.target as Node)) return;
      dismissRef.current();
    };
    const onDoc = (e: MouseEvent) => {
      const t = e.target as Element;
      if (popoverRef.current?.contains(t) || anchorRef?.current?.contains(t)) return;
      if (inside && t.closest?.(inside)) return;
      dismissRef.current();
    };
    window.addEventListener('scroll', onScroll, { capture: true, passive: true });
    document.addEventListener('mousedown', onDoc);
    return () => {
      window.removeEventListener('scroll', onScroll, true);
      document.removeEventListener('mousedown', onDoc);
    };
  }, [open, popoverRef, anchorRef, inside]);
}

interface PopoverPositionOptions {
  anchorRef: React.RefObject<HTMLElement>;
  popoverRef: React.RefObject<HTMLElement>;
  open: boolean;
  onDismiss: () => void;
  /** Omit to measure the rendered popover instead — required when it sizes to its own content. */
  width?: number;
  /** Which popover edge lines up with the same edge of the anchor. */
  align?: 'left' | 'right';
  /**
   * `bottom` (the default) opens below the anchor, or above it when clipped. `left` opens beside
   * it, on its left (on its right when there is no room), centred on it vertically.
   */
  side?: 'bottom' | 'left';
  gap?: number;
}

/**
 * Positions a fixed popover by its anchor (below, or flipped above when clipped); dismisses on
 * outside mousedown or scroll. When the popover fits on neither side it takes the roomier one and
 * is capped to scroll within it, so a long menu can never run off the viewport.
 */
export function usePopoverPosition({
  anchorRef,
  popoverRef,
  open,
  onDismiss,
  width,
  align = 'left',
  side = 'bottom',
  gap = 4,
}: PopoverPositionOptions): { top: number; left: number } {
  const [pos, setPos] = useState({ top: 0, left: 0 });
  usePopoverDismiss({ popoverRef, anchorRef, open, onDismiss });

  useLayoutEffect(() => {
    if (!open) return;
    const place = () => {
      const a = anchorRef.current?.getBoundingClientRect();
      if (!a) return;
      // The cap and the left edge are written straight to the node rather than fed back through
      // React: measuring an already-capped popover would report it as fitting and drop the cap on
      // the next placement, and a popover that sizes to its content, measured where the last
      // placement pushed it (near the window's right edge), would come out squeezed.
      const popover = popoverRef.current;
      if (popover) {
        popover.style.maxHeight = '';
        if (width === undefined) popover.style.left = '0px';
      }
      const box = popover?.getBoundingClientRect();

      const commit = (top: number, left: number) => {
        if (popover) popover.style.left = `${left}px`;
        setPos(prev => (prev.top === top && prev.left === left ? prev : { top, left }));
      };

      const w = width ?? box?.width ?? 0;
      if (side === 'left') {
        const height = box?.height ?? 0;
        const onLeft = a.left - gap - w;
        const left = onLeft >= gap ? onLeft : Math.min(a.right + gap, window.innerWidth - w - gap);
        const centred = a.top + a.height / 2 - height / 2;
        const top = Math.max(gap, Math.min(centred, window.innerHeight - height - gap));
        commit(top, Math.max(gap, left));
        return;
      }
      const anchored = align === 'right' ? a.right - w : a.left;
      const left = Math.max(gap, Math.min(anchored, window.innerWidth - w - gap));

      const height = box?.height ?? 0;
      const roomBelow = window.innerHeight - a.bottom - gap * 2;
      const roomAbove = a.top - gap * 2;
      const fitsBelow = height <= roomBelow;
      const fitsAbove = height <= roomAbove;
      const above = !fitsBelow && (fitsAbove || roomAbove > roomBelow);
      const room = above ? roomAbove : roomBelow;
      if (popover && !fitsBelow && !fitsAbove) popover.style.maxHeight = `${Math.max(gap, room)}px`;

      const top = above ? a.top - gap - Math.min(height, room) : a.bottom + gap;
      commit(Math.max(gap, top), left);
    };
    place();
    // A popover that sizes to its content changes size while open (a searchable list filtering
    // its options), so it is placed again whenever its size changes.
    const resizeObserver =
      width === undefined && popoverRef.current && typeof ResizeObserver !== 'undefined'
        ? new ResizeObserver(place)
        : undefined;
    if (resizeObserver && popoverRef.current) resizeObserver.observe(popoverRef.current);
    window.addEventListener('resize', place);
    return () => {
      resizeObserver?.disconnect();
      window.removeEventListener('resize', place);
    };
  }, [open, anchorRef, popoverRef, width, align, side, gap]);

  return pos;
}

export default usePopoverPosition;
