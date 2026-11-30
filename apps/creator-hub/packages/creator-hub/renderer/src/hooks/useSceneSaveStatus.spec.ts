import { act, renderHook } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { ProjectSceneSavedEvent } from '/shared/types/ipc';

const { editor } = await import('#preload');
const { MIN_SAVING_MS, SAVE_EVENT_TIMEOUT_MS, useSceneSaveStatus } = await import(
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
    it('should show the scene as saved', () => {
      const { result } = render();
      expect(result.current.status).toBe('saved');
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
    it('should show saved at once', () => {
      const { result } = render();
      act(() => result.current.markEdited());
      act(() => vi.advanceTimersByTime(MIN_SAVING_MS + 200));
      act(() => emitSaved({ path: PROJECT }));
      act(() => vi.advanceTimersByTime(0));
      expect(result.current.status).toBe('saved');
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
    it('should show saved after the timeout', () => {
      const { result } = render();
      act(() => result.current.markEdited());
      act(() => vi.advanceTimersByTime(SAVE_EVENT_TIMEOUT_MS));
      expect(result.current.status).toBe('saved');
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
