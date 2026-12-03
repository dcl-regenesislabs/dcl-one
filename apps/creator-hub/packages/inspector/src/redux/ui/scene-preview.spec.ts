import { describe, expect, it } from 'vitest';

import reducer, { initialState, setSceneRunIntent, stopScenePreview } from './index';

describe('ui scene preview state', () => {
  describe('when Run is requested from the stopped state', () => {
    const state = reducer(initialState, setSceneRunIntent({ running: true }));

    it('should start the preview', () => {
      expect(state.scenePreviewStarted).toBe(true);
    });

    it('should count the run', () => {
      expect(state.scenePreviewRuns).toBe(1);
    });
  });

  describe('when a paused preview resumes', () => {
    const running = reducer(initialState, setSceneRunIntent({ running: true }));
    const paused = reducer(running, setSceneRunIntent({ running: false }));
    const resumed = reducer(paused, setSceneRunIntent({ running: true }));

    it('should keep the preview started while paused', () => {
      expect(paused.scenePreviewStarted).toBe(true);
    });

    it('should not count a new run', () => {
      expect(resumed.scenePreviewRuns).toBe(1);
    });
  });

  describe('when the preview is stopped', () => {
    const running = reducer(initialState, setSceneRunIntent({ running: true }));
    const stopped = reducer(running, stopScenePreview());

    it('should clear the started flag and the run intent', () => {
      expect(stopped.scenePreviewStarted).toBe(false);
      expect(stopped.sceneRunIntent).toBe(false);
    });

    it('should count the next Run as a new run', () => {
      expect(reducer(stopped, setSceneRunIntent({ running: true })).scenePreviewRuns).toBe(2);
    });
  });
});
