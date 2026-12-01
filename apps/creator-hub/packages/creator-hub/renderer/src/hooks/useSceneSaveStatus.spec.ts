import { act, renderHook } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { ProjectSceneSavedEvent } from '/shared/types/ipc';

const { editor } = await import('#preload');
const { MIN_SAVING_MS, SAVE_EVENT_TIMEOUT_MS, SAVE_QUIET_MS, useSceneSaveStatus } = await import(
  './useSceneSaveStatus'
);

const PROJECT = '/scenes/demo';

describe('useSceneSaveStatus', () => {
  let emitSaved: (event: ProjectSceneSavedEvent) => void;
  let unsubscribe: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    vi.useFakeTimers();
    unsubscribe = vi.fn();
    vi.mocked(editor.onProjectSceneSaved).mockImplementation(callback => {
      emitSaved = callback;
      return unsubscribe;
    });
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  const render = () => renderHook(() => useSceneSaveStatus(PROJECT));

  describe('when the project opens', () => {
    it('should show no save status', () => {
      const { result } = render();
      expect(result.current.status).toBe('idle');
    });
  });

  describe('when the inspector reports an edit', () => {
    it('should show the scene as saving', () => {
      const { result } = render();
      act(() => result.current.markEdited());
      expect(result.current.status).toBe('saving');
    });
  });

  describe('when the write lands right after the edit', () => {
    it('should keep saving shown for the minimum time, then show saved', () => {
      const { result } = render();
      act(() => result.current.markEdited());
      act(() => emitSaved({ path: PROJECT }));
      act(() => vi.advanceTimersByTime(MIN_SAVING_MS - 1));
      expect(result.current.status).toBe('saving');
      act(() => vi.advanceTimersByTime(1));
      expect(result.current.status).toBe('saved');
    });
  });

  describe('when the write lands after the minimum time', () => {
    it('should show saved once no other write follows it', () => {
      const { result } = render();
      act(() => result.current.markEdited());
      act(() => vi.advanceTimersByTime(MIN_SAVING_MS + 200));
      act(() => emitSaved({ path: PROJECT }));
      act(() => vi.advanceTimersByTime(SAVE_QUIET_MS - 1));
      expect(result.current.status).toBe('saving');
      act(() => vi.advanceTimersByTime(1));
      expect(result.current.status).toBe('saved');
    });
  });

  describe('when a write lands before the write of a later edit', () => {
    it('should keep saving shown until the later write lands', () => {
      const { result } = render();
      act(() => result.current.markEdited());
      act(() => vi.advanceTimersByTime(MIN_SAVING_MS + 200));
      act(() => emitSaved({ path: PROJECT }));
      act(() => vi.advanceTimersByTime(100));
      act(() => emitSaved({ path: PROJECT }));
      act(() => vi.advanceTimersByTime(SAVE_QUIET_MS - 1));
      expect(result.current.status).toBe('saving');
      act(() => vi.advanceTimersByTime(1));
      expect(result.current.status).toBe('saved');
    });
  });

  describe('when the user edits again after a write landed', () => {
    it('should keep saving shown', () => {
      const { result } = render();
      act(() => result.current.markEdited());
      act(() => vi.advanceTimersByTime(MIN_SAVING_MS + 200));
      act(() => emitSaved({ path: PROJECT }));
      act(() => result.current.markEdited());
      act(() => vi.advanceTimersByTime(SAVE_QUIET_MS));
      expect(result.current.status).toBe('saving');
    });
  });

  describe('when another project is written', () => {
    it('should keep saving shown', () => {
      const { result } = render();
      act(() => result.current.markEdited());
      act(() => emitSaved({ path: '/scenes/other' }));
      act(() => vi.advanceTimersByTime(MIN_SAVING_MS));
      expect(result.current.status).toBe('saving');
    });
  });

  describe('when an edit is followed by no write', () => {
    it('should show no save status after the timeout, never saved', () => {
      const { result } = render();
      act(() => result.current.markEdited());
      act(() => vi.advanceTimersByTime(SAVE_EVENT_TIMEOUT_MS - 1));
      expect(result.current.status).toBe('saving');
      act(() => vi.advanceTimersByTime(1));
      expect(result.current.status).toBe('idle');
    });
  });

  describe('when the editor closes the project', () => {
    it('should stop listening for saves', () => {
      const { unmount } = render();
      unmount();
      expect(unsubscribe).toHaveBeenCalled();
    });
  });
});
