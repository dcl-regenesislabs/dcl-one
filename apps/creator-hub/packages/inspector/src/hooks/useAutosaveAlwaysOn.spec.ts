import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, renderHook } from '@testing-library/react';

import { setInspectorPreferences } from '../redux/data-layer';
import { useAutosaveAlwaysOn } from './useAutosaveAlwaysOn';

const mocks = vi.hoisted(() => ({
  dispatch: vi.fn(),
  rendererId: 'bevy' as string | undefined,
  autosaveEnabled: undefined as boolean | undefined,
}));

vi.mock('../redux/hooks', () => ({
  useAppDispatch: () => mocks.dispatch,
  useAppSelector: (selector: (state: unknown) => unknown) =>
    selector({ app: { preferences: { autosaveEnabled: mocks.autosaveEnabled } } }),
}));

vi.mock('./sdk/useSdk', () => ({
  useSdk: () => (mocks.rendererId ? { currentRendererId: mocks.rendererId } : undefined),
}));

describe('useAutosaveAlwaysOn', () => {
  beforeEach(() => {
    mocks.dispatch.mockClear();
  });

  afterEach(cleanup);

  describe('when autosave was turned off and the renderer is Bevy', () => {
    beforeEach(() => {
      mocks.rendererId = 'bevy';
      mocks.autosaveEnabled = false;
      renderHook(() => useAutosaveAlwaysOn());
    });

    it('should turn autosave back on', () => {
      expect(mocks.dispatch).toHaveBeenCalledWith(
        setInspectorPreferences({ autosaveEnabled: true }),
      );
    });
  });

  describe('when autosave was turned off and the preferences load before the SDK context', () => {
    let rerender: () => void;

    beforeEach(() => {
      mocks.rendererId = undefined;
      mocks.autosaveEnabled = false;
      ({ rerender } = renderHook(() => useAutosaveAlwaysOn()));
    });

    it('should wait for the renderer', () => {
      expect(mocks.dispatch).not.toHaveBeenCalled();
    });

    describe('and the SDK context then mounts Bevy', () => {
      beforeEach(() => {
        mocks.rendererId = 'bevy';
        rerender();
      });

      it('should turn autosave back on', () => {
        expect(mocks.dispatch).toHaveBeenCalledWith(
          setInspectorPreferences({ autosaveEnabled: true }),
        );
      });
    });
  });

  describe('when autosave was turned off and the renderer is Babylon', () => {
    beforeEach(() => {
      mocks.rendererId = 'babylon';
      mocks.autosaveEnabled = false;
      renderHook(() => useAutosaveAlwaysOn());
    });

    it('should leave the preference as it is', () => {
      expect(mocks.dispatch).not.toHaveBeenCalled();
    });
  });

  describe.each([true, undefined])('when autosave is %s under Bevy', autosaveEnabled => {
    beforeEach(() => {
      mocks.rendererId = 'bevy';
      mocks.autosaveEnabled = autosaveEnabled;
      renderHook(() => useAutosaveAlwaysOn());
    });

    it('should not write the preference', () => {
      expect(mocks.dispatch).not.toHaveBeenCalled();
    });
  });
});
