import { afterEach, describe, expect, it, vi } from 'vitest';
import { fetchFlags } from '@dcl/feature-flags';

import { createTestStore } from '../../../../tests/utils/testStore';
import { FeatureFlag } from './types';
import { fetchFeatureFlags, usesAbgenRegistry, type FeatureFlagsState } from './slice';

vi.mock('@dcl/feature-flags', () => ({ fetchFlags: vi.fn() }));

const state = (flags: Record<string, boolean>, answered: string[]): FeatureFlagsState => ({
  flags,
  variants: {},
  answered,
  status: 'succeeded',
  error: null,
});

describe('fetchFeatureFlags', () => {
  afterEach(() => {
    vi.mocked(fetchFlags).mockReset();
  });

  describe("when the explorer's namespace fails and the app's own answers", () => {
    it('should record only the namespace that answered', async () => {
      vi.mocked(fetchFlags).mockImplementation(async ({ applicationName }) =>
        applicationName === 'explorer'
          ? { flags: {}, variants: {}, error: new Error('Request to features server failed') }
          : { flags: { [FeatureFlag.ANALYTICS]: true }, variants: {} },
      );
      const store = createTestStore();

      await store.dispatch(fetchFeatureFlags());

      expect(store.getState().featureFlags.answered).toEqual(['creatorhub']);
    });
  });
});

describe('usesAbgenRegistry', () => {
  describe('when the abgen pipeline flag is on', () => {
    it('should read from the abgen registry', () => {
      expect(
        usesAbgenRegistry(
          state({ [FeatureFlag.ABGEN_PIPELINE]: true }, ['creatorhub', 'explorer']),
        ),
      ).toBe(true);
    });
  });

  describe("when the explorer's flags arrived without it", () => {
    it('should read from the previous registry', () => {
      expect(usesAbgenRegistry(state({}, ['creatorhub', 'explorer']))).toBe(false);
    });
  });

  describe("when the explorer's flags did not arrive", () => {
    it('should read from the abgen registry', () => {
      expect(usesAbgenRegistry(state({}, ['creatorhub']))).toBe(true);
    });
  });

  describe('when no flags have arrived yet', () => {
    it('should read from the abgen registry', () => {
      expect(usesAbgenRegistry(state({}, []))).toBe(true);
    });
  });
});
