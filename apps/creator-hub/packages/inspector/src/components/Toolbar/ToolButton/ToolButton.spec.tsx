import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';

import ToolButton from './ToolButton';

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
        <ToolButton
          icon="undo"
          label="Undo"
        />,
      );
      fireEvent.mouseEnter(screen.getByRole('button', { name: 'Undo' }).parentElement!);
      act(() => {
        vi.advanceTimersByTime(500);
      });
    });

    it('should show its hover hint', () => {
      expect(screen.getByRole('tooltip').textContent).toBe('Undo');
    });
  });
});
