import React, { useRef } from 'react';
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import { act, render } from '@testing-library/react';

import { usePopoverPosition } from './usePopoverPosition';

interface HarnessProps {
  rects: {
    anchor: Partial<DOMRect>;
    popover: Partial<DOMRect> | ((el: HTMLDivElement) => Partial<DOMRect>);
  };
  width?: number;
  align?: 'left' | 'right';
  side?: 'bottom' | 'left';
  gap?: number;
}

let placed: { top: number; left: number };
let popoverEl: HTMLDivElement | null;

function Harness({ rects, ...options }: HarnessProps) {
  const anchorRef = useRef<HTMLDivElement>(null);
  const popoverRef = useRef<HTMLDivElement>(null);
  placed = usePopoverPosition({
    anchorRef,
    popoverRef,
    open: true,
    onDismiss: () => {},
    ...options,
  });
  return (
    <>
      <div
        ref={el => {
          if (el) el.getBoundingClientRect = () => rects.anchor as DOMRect;
          (anchorRef as React.MutableRefObject<HTMLDivElement | null>).current = el;
        }}
      />
      <div
        ref={el => {
          if (el) {
            const { popover } = rects;
            el.getBoundingClientRect = () =>
              (typeof popover === 'function' ? popover(el) : popover) as DOMRect;
          }
          (popoverRef as React.MutableRefObject<HTMLDivElement | null>).current = el;
          popoverEl = el;
        }}
      />
    </>
  );
}

const anchorAt = (top: number, extra: Partial<DOMRect> = {}) =>
  ({ top, bottom: top + 24, left: 100, right: 260, width: 160, height: 24, ...extra }) as DOMRect;

describe('usePopoverPosition', () => {
  beforeEach(() => {
    window.innerHeight = 600;
    window.innerWidth = 1000;
    popoverEl = null;
  });

  it('places the popover below its anchor when there is room', () => {
    render(
      <Harness
        rects={{ anchor: anchorAt(100), popover: { width: 160, height: 132 } }}
        width={160}
        gap={1}
      />,
    );
    expect(placed.top).toBe(125);
    expect(placed.left).toBe(100);
  });

  it('flips above the anchor when the popover would overflow below', () => {
    render(
      <Harness
        rects={{ anchor: anchorAt(500), popover: { width: 160, height: 132 } }}
        width={160}
        gap={1}
      />,
    );
    expect(placed.top).toBe(367);
  });

  it('lines the right edges up when aligned right', () => {
    render(
      <Harness
        rects={{ anchor: anchorAt(100), popover: { width: 200, height: 100 } }}
        align="right"
        gap={1}
      />,
    );
    expect(placed.left).toBe(60);
  });

  it('keeps the popover inside the viewport when the anchor sits at the edge', () => {
    render(
      <Harness
        rects={{
          anchor: anchorAt(100, { left: 960, right: 1000 }),
          popover: { width: 200, height: 100 },
        }}
        width={200}
        gap={4}
      />,
    );
    expect(placed.left).toBe(796);
  });

  // A menu taller than the window fit nowhere and used to run off the bottom edge, unreachable.
  it('caps a popover that fits on neither side so it scrolls within the roomier one', () => {
    render(
      <Harness
        rects={{ anchor: anchorAt(200), popover: { width: 160, height: 740 } }}
        width={160}
        gap={4}
      />,
    );
    expect(popoverEl?.style.maxHeight).toBe('368px');
    expect(placed.top).toBe(228);
  });

  it('leaves the height alone when the popover fits', () => {
    render(
      <Harness
        rects={{ anchor: anchorAt(100), popover: { width: 160, height: 132 } }}
        width={160}
        gap={4}
      />,
    );
    expect(popoverEl?.style.maxHeight).toBe('');
  });

  describe('and the popover sizes to its content', () => {
    let observers: { callback: () => void; disconnected: boolean }[];

    beforeEach(() => {
      observers = [];
      vi.stubGlobal(
        'ResizeObserver',
        class {
          entry = { callback: () => {}, disconnected: false };
          constructor(callback: () => void) {
            this.entry.callback = callback;
            observers.push(this.entry);
          }
          observe() {}
          disconnect() {
            this.entry.disconnected = true;
          }
        },
      );
    });

    afterEach(() => {
      vi.unstubAllGlobals();
    });

    // A fixed popover left near the window's right edge by its last placement is squeezed to
    // the room that is left; measured there, its options would be cut off.
    it('measures it from the left edge of the window, not from the last placement', () => {
      const naturalWidth = 300;
      render(
        <Harness
          rects={{
            anchor: anchorAt(100, { left: 900, right: 1000 }),
            popover: el => ({
              width: Math.min(naturalWidth, 1000 - (parseFloat(el.style.left) || 0)),
              height: 100,
            }),
          }}
          gap={4}
        />,
      );
      expect(placed.left).toBe(696);

      popoverEl!.style.left = '900px';
      act(() => observers[0].callback());
      expect(placed.left).toBe(696);
      expect(popoverEl?.style.left).toBe('696px');
    });

    it('places it again when its size changes', () => {
      let width = 200;
      render(
        <Harness
          rects={{
            anchor: anchorAt(100, { left: 900, right: 1000 }),
            popover: () => ({ width, height: 100 }),
          }}
          gap={4}
        />,
      );
      expect(placed.left).toBe(796);

      width = 320;
      act(() => observers[0].callback());
      expect(placed.left).toBe(676);
    });

    it('is not observed when the caller gives the width', () => {
      render(
        <Harness
          rects={{ anchor: anchorAt(100), popover: { width: 160, height: 100 } }}
          width={160}
        />,
      );
      expect(observers).toHaveLength(0);
    });
  });

  it('opens on the left of the anchor, centred on it, when side is left', () => {
    render(
      <Harness
        rects={{
          anchor: anchorAt(300, { left: 500, right: 660 }),
          popover: { width: 193, height: 296 },
        }}
        side="left"
        gap={12}
      />,
    );
    expect(placed.left).toBe(500 - 12 - 193);
    expect(placed.top).toBe(300 + 12 - 148);
  });

  it('opens on the right when the left side has no room', () => {
    render(
      <Harness
        rects={{
          anchor: anchorAt(300, { left: 40, right: 200 }),
          popover: { width: 193, height: 296 },
        }}
        side="left"
        gap={12}
      />,
    );
    expect(placed.left).toBe(212);
  });

  it('keeps a side popover inside the window vertically', () => {
    render(
      <Harness
        rects={{
          anchor: anchorAt(560, { left: 500, right: 660 }),
          popover: { width: 193, height: 296 },
        }}
        side="left"
        gap={12}
      />,
    );
    expect(placed.top).toBe(600 - 296 - 12);
  });
});
