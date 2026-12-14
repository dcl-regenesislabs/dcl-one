import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Notification } from '/@/modules/store/snackbar/types';

import { Snackbar } from '.';

const dismissed = vi.fn();
const closed = vi.fn();
const notifications: Notification[] = [];

vi.mock('/@/hooks/useSnackbar', () => ({
  useSnackbar: () => ({
    notifications,
    close: (id: string) => () => closed(id),
    dismiss: (id: string) => (reason: string) => dismissed(id, reason),
    hold: () => () => {},
  }),
}));

vi.mock('/@/hooks/useEditor', () => ({ useEditor: () => ({ isInstallingProject: false }) }));

vi.mock('/@/hooks/useExternalAgentAccess', () => ({ useExternalAgentAccess: vi.fn() }));

const wait = (ms: number) =>
  act(() => {
    vi.advanceTimersByTime(ms);
  });

describe('Snackbar', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    dismissed.mockClear();
    notifications.length = 0;
    notifications.push({
      id: 'saved',
      type: 'generic',
      severity: 'success',
      message: 'Scene saved',
      duration: 4_000,
    });
    render(<Snackbar />);
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  describe('when a notice reaches its duration', () => {
    it('should ask to close with the timeout reason', () => {
      wait(3_900);
      expect(dismissed).not.toHaveBeenCalled();

      wait(200);

      expect(dismissed).toHaveBeenCalledTimes(1);
      expect(dismissed).toHaveBeenCalledWith('saved', 'timeout');
    });
  });

  describe('when the window is not the active one', () => {
    beforeEach(() => {
      wait(3_000);
      fireEvent.blur(window);
      wait(60_000);
    });

    it('should keep the notice', () => {
      expect(dismissed).not.toHaveBeenCalled();
      expect(screen.getByText('Scene saved')).toBeTruthy();
    });

    describe('and the window is active again', () => {
      beforeEach(() => {
        fireEvent.focus(window);
      });

      it('should ask to close after half of the duration', () => {
        wait(1_900);
        expect(dismissed).not.toHaveBeenCalled();

        wait(200);

        expect(dismissed).toHaveBeenCalledTimes(1);
        expect(dismissed).toHaveBeenCalledWith('saved', 'timeout');
      });
    });
  });

  // The Creator Hub's editor is a frame of the page: focus moving into it blurs the window.
  describe('when focus moves into a frame of the page', () => {
    let frame: HTMLIFrameElement;
    let pageHasFocus: boolean;

    beforeEach(() => {
      frame = document.createElement('iframe');
      pageHasFocus = true;
      vi.spyOn(document, 'activeElement', 'get').mockImplementation(() => frame);
      vi.spyOn(document, 'hasFocus').mockImplementation(() => pageHasFocus);
      wait(1_000);
      fireEvent.blur(window);
    });

    afterEach(() => {
      vi.restoreAllMocks();
    });

    it('should still ask to close after its duration', () => {
      wait(2_900);
      expect(dismissed).not.toHaveBeenCalled();

      wait(200);

      expect(dismissed).toHaveBeenCalledWith('saved', 'timeout');
    });

    describe('and another app takes over', () => {
      beforeEach(() => {
        pageHasFocus = false;
        wait(60_000);
      });

      it('should keep the notice', () => {
        expect(dismissed).not.toHaveBeenCalled();
      });

      describe('and the page has focus again', () => {
        beforeEach(() => {
          pageHasFocus = true;
          wait(1_000);
        });

        it('should ask to close after half of the duration', () => {
          wait(1_900);
          expect(dismissed).not.toHaveBeenCalled();

          wait(200);

          expect(dismissed).toHaveBeenCalledWith('saved', 'timeout');
        });
      });
    });
  });

  describe('when the pointer leaves a notice with little time left', () => {
    beforeEach(() => {
      wait(3_900);
      fireEvent.mouseEnter(screen.getByText('Scene saved'));
      wait(60_000);
      fireEvent.mouseLeave(screen.getByText('Scene saved'));
    });

    it('should ask to close after half of the duration', () => {
      wait(1_900);
      expect(dismissed).not.toHaveBeenCalled();

      wait(200);

      expect(dismissed).toHaveBeenCalledTimes(1);
      expect(dismissed).toHaveBeenCalledWith('saved', 'timeout');
    });
  });
});

// A notice can open while focus is already in the editor frame, or while another app is active:
// no blur comes after it opens.
describe('Snackbar notice that opens while focus is in a frame of the page', () => {
  let pageHasFocus: boolean;

  beforeEach(() => {
    vi.useFakeTimers();
    dismissed.mockClear();
    const frame = document.createElement('iframe');
    pageHasFocus = true;
    vi.spyOn(document, 'activeElement', 'get').mockImplementation(() => frame);
    vi.spyOn(document, 'hasFocus').mockImplementation(() => pageHasFocus);
    notifications.length = 0;
    notifications.push({
      id: 'saved',
      type: 'generic',
      severity: 'success',
      message: 'Scene saved',
      duration: 4_000,
    });
    render(<Snackbar />);
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.useRealTimers();
  });

  it('should ask to close after its duration', () => {
    wait(3_900);
    expect(dismissed).not.toHaveBeenCalled();

    wait(200);

    expect(dismissed).toHaveBeenCalledWith('saved', 'timeout');
  });

  describe('and another app takes over', () => {
    beforeEach(() => {
      pageHasFocus = false;
      wait(60_000);
    });

    it('should keep the notice', () => {
      expect(dismissed).not.toHaveBeenCalled();
      expect(screen.getByText('Scene saved')).toBeTruthy();
    });

    describe('and the page has focus again', () => {
      beforeEach(() => {
        pageHasFocus = true;
        wait(1_000);
      });

      it('should ask to close after half of the duration', () => {
        wait(1_900);
        expect(dismissed).not.toHaveBeenCalled();

        wait(200);

        expect(dismissed).toHaveBeenCalledWith('saved', 'timeout');
      });
    });
  });
});

describe('Snackbar notice that opens while another app is active', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    dismissed.mockClear();
    vi.spyOn(document, 'hasFocus').mockReturnValue(false);
    notifications.length = 0;
    notifications.push({
      id: 'saved',
      type: 'generic',
      severity: 'success',
      message: 'Scene saved',
      duration: 4_000,
    });
    render(<Snackbar />);
    wait(60_000);
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.useRealTimers();
  });

  it('should keep the notice', () => {
    expect(dismissed).not.toHaveBeenCalled();
    expect(screen.getByText('Scene saved')).toBeTruthy();
  });

  describe('and the window is active again', () => {
    beforeEach(() => {
      fireEvent.focus(window);
    });

    it('should ask to close after half of the duration', () => {
      wait(1_900);
      expect(dismissed).not.toHaveBeenCalled();

      wait(200);

      expect(dismissed).toHaveBeenCalledWith('saved', 'timeout');
    });
  });
});

describe('Snackbar notice that closes on its own', () => {
  beforeEach(() => {
    closed.mockClear();
    notifications.length = 0;
    notifications.push({
      id: 'updatePackages',
      type: 'generic',
      severity: 'success',
      message: 'Dependencies updated',
      duration: 15_000,
    });
    render(<Snackbar />);
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
  });

  it('should also close when its close button is clicked', () => {
    expect(closed).toHaveBeenCalledWith('updatePackages');
  });
});

describe('Snackbar notice that stays until closed', () => {
  beforeEach(() => {
    closed.mockClear();
    notifications.length = 0;
    notifications.push({
      id: 'bevy-unsupported-sdk:/scene',
      type: 'generic',
      severity: 'info',
      message: 'Opens with Babylon',
      duration: 0,
    });
    render(<Snackbar />);
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
  });

  it('should close when its close button is clicked', () => {
    expect(closed).toHaveBeenCalledWith('bevy-unsupported-sdk:/scene');
  });
});
