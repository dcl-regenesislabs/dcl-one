import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import {
  SCENE_EDIT_NOTIFY_INTERVAL_MS,
  notifySceneEdited,
  resetSceneEditNotifier,
} from './scene-edit-notifier';

const mocks = vi.hoisted(() => ({
  client: undefined as { notifySceneEdited: ReturnType<typeof vi.fn> } | undefined,
}));

vi.mock('.', () => ({ getSceneClient: () => mocks.client }));

describe('notifySceneEdited', () => {
  beforeEach(() => {
    resetSceneEditNotifier();
    mocks.client = { notifySceneEdited: vi.fn().mockResolvedValue(undefined) };
  });

  afterEach(() => {
    mocks.client = undefined;
  });

  describe('when the scene is edited', () => {
    beforeEach(() => {
      notifySceneEdited(1000);
    });

    it('should tell the host', () => {
      expect(mocks.client?.notifySceneEdited).toHaveBeenCalledTimes(1);
    });
  });

  describe('when edits keep coming during a drag', () => {
    beforeEach(() => {
      notifySceneEdited(1000);
      notifySceneEdited(1000 + SCENE_EDIT_NOTIFY_INTERVAL_MS / 2);
      notifySceneEdited(1000 + SCENE_EDIT_NOTIFY_INTERVAL_MS);
    });

    it('should tell the host once per interval', () => {
      expect(mocks.client?.notifySceneEdited).toHaveBeenCalledTimes(2);
    });
  });

  describe('when the host lacks the method', () => {
    beforeEach(() => {
      mocks.client = { notifySceneEdited: vi.fn().mockRejectedValue(new Error('unknown method')) };
    });

    it('should not throw', () => {
      expect(() => notifySceneEdited(1000)).not.toThrow();
    });
  });

  describe('when there is no host', () => {
    beforeEach(() => {
      mocks.client = undefined;
    });

    it('should do nothing', () => {
      expect(() => notifySceneEdited(1000)).not.toThrow();
    });
  });
});
