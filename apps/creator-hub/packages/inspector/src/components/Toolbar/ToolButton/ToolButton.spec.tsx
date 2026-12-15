import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';

import ToolButton from './ToolButton';
import styles from './ToolButton.module.css';

describe('ToolButton', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  describe('when the pointer rests on the button', () => {
    beforeEach(() => {
      render(
        <ToolButton label="Undo">
          <svg />
        </ToolButton>,
      );
      fireEvent.mouseEnter(screen.getByRole('button', { name: 'Undo' }).parentElement!);
      act(() => {
        vi.advanceTimersByTime(500);
      });
    });

    it('should show its hover hint', () => {
      expect(screen.getByRole('tooltip').textContent).toBe('Undo');
    });

    it('should draw the hint at the small size for a tip on a button', () => {
      expect(styles.hint).toBeTruthy();
      expect(screen.getByRole('tooltip').classList.contains(styles.hint)).toBe(true);
    });
  });
});
