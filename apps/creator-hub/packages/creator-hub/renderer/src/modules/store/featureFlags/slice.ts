import { createSlice } from '@reduxjs/toolkit';
import { fetchFlags } from '@dcl/feature-flags';
import type { FeatureFlagsResult } from '@dcl/feature-flags';
import type { Status } from '/shared/types/async';
import { config } from '/@/config';
import type { AppState } from '/@/modules/store';
import { createAsyncThunk } from '../thunk';
import { applyFlagOverrides } from './overrides';
import { FeatureFlag } from './types';

const APPLICATION_NAME = 'creatorhub';
// The abgen pipeline flag lives in the explorer's namespace, and both apps have to read the
// same one (see FeatureFlag.ABGEN_PIPELINE).
const EXPLORER_APPLICATION_NAME = 'explorer';
const APPLICATION_NAMES = [APPLICATION_NAME, EXPLORER_APPLICATION_NAME];

export const fetchFeatureFlags = createAsyncThunk('featureFlags/fetch', async () => {
  const featureFlagsUrl = config.get('FEATURE_FLAGS_URL');

  // One request per namespace instead of one multi-namespace `fetchFlags` call: that one
  // discards every result as soon as any namespace fails, which would take this app's own
  // flags down with the explorer's.
  const results = await Promise.all(
    APPLICATION_NAMES.map(applicationName => fetchFlags({ applicationName, featureFlagsUrl })),
  );

  const merged = results.reduce<FeatureFlagsResult>(
    (acc, result) => ({
      flags: { ...acc.flags, ...result.flags },
      variants: { ...acc.variants, ...result.variants },
      error: acc.error ?? result.error,
    }),
    { flags: {}, variants: {} },
  );
  const answered = APPLICATION_NAMES.filter((_, index) => !results[index].error);

  return { ...merged, flags: applyFlagOverrides(merged.flags), answered };
});

export type FeatureFlagsState = {
  flags: FeatureFlagsResult['flags'];
  variants: FeatureFlagsResult['variants'];
  /**
   * The namespaces whose flags arrived. The service lists only the flags that are on, so a
   * flag missing from an answered namespace is off, and one from an unanswered namespace is
   * unknown.
   */
  answered: string[];
  status: Status;
  error: string | null;
};

const initialState: FeatureFlagsState = {
  flags: {},
  variants: {},
  answered: [],
  status: 'idle',
  error: null,
};

const slice = createSlice({
  name: 'featureFlags',
  initialState,
  reducers: {},
  extraReducers: builder => {
    builder
      .addCase(fetchFeatureFlags.pending, state => {
        state.status = 'loading';
        state.error = null;
      })
      .addCase(fetchFeatureFlags.fulfilled, (state, action) => {
        state.flags = action.payload.flags;
        state.variants = action.payload.variants;
        state.answered = action.payload.answered;
        state.status = 'succeeded';
        state.error = action.payload.error?.message ?? null;
      })
      .addCase(fetchFeatureFlags.rejected, (state, action) => {
        state.status = 'failed';
        state.error = action.error.message ?? 'Failed to fetch feature flags';
      });
  },
});

/** @returns the Creator Fund variant's `startDate` in ms, or `null` if absent or malformed. */
export function getCreatorFundStart(state: AppState): number | null {
  const variant = state.featureFlags.variants[FeatureFlag.CREATOR_FUND];
  if (!variant?.enabled || !variant.payload) return null;
  try {
    const { startDate } = JSON.parse(variant.payload.value);
    const start = typeof startDate === 'string' ? Date.parse(startDate) : NaN;
    return Number.isNaN(start) ? null : start;
  } catch {
    return null;
  }
}

/**
 * Whether deployment status comes from the abgen registry. The old registry no longer
 * finishes conversions, so it is read only when the explorer's flags arrived without
 * `explorer-alfa-abgen-pipeline`: a deliberate rollback. Flags that are late or failed to
 * load keep the abgen registry.
 */
export function usesAbgenRegistry(state: FeatureFlagsState): boolean {
  return (
    state.flags[FeatureFlag.ABGEN_PIPELINE] === true ||
    !state.answered.includes(EXPLORER_APPLICATION_NAME)
  );
}

export const actions = { ...slice.actions, fetchFeatureFlags };
export const reducer = slice.reducer;
