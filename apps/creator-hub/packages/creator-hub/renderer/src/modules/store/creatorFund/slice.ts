import {
  createSelector,
  createSlice,
  type ActionReducerMapBuilder,
  type AsyncThunk,
} from '@reduxjs/toolkit';

import type { Async } from '/shared/types/async';
import type {
  CreatorFundBanner,
  CreatorFundCycles,
  CreatorFundNews,
  CreatorFundPlace,
  CreatorFundTerms,
  Cycle,
  Eligibility,
  EmailVerification,
  EmailVerificationRequest,
  Enrollment,
  EnrollmentRequest,
  Leaderboard,
  MyPlaces,
  PayoutWallet,
  PayoutWalletRequest,
} from '/shared/types/creator-fund';

import * as api from '/@/lib/creatorFundApi';
import type { CreatorFundResponse } from '/@/lib/creatorFundApi';
import { fetchMetrics, type LocationMetrics, type MetricLocation } from '/@/lib/metricsApi';
import { Worlds } from '/@/lib/worlds';
import type { AppState } from '/@/modules/store';
import { accountChanged } from '/@/modules/store/account';
import { FeatureFlag, getCreatorFundStart } from '/@/modules/store/featureFlags';
import { createAsyncThunk as createAppAsyncThunk } from '/@/modules/store/thunk';

import { cyclePayout, type PayoutRow } from './payouts';
import { formatCycleLabel } from './utils';

/** A failed response, kept whole so the UI can render its status and body. */
export type CreatorFundFailure = Extract<CreatorFundResponse<unknown>, { ok: false }>;

/** `lastSettled` is how the latest answer ended, kept while a refetch runs, so a reader can keep showing it. */
export type Resource<T> = Async<{
  data: T | null;
  failure: CreatorFundFailure | null;
  lastSettled?: 'succeeded' | 'failed';
}>;

/** A Payouts setup step: verify the email, then add the payout wallet. */
export type PayoutSetupStep = 'verify_email' | 'add_wallet';

/** The analytics export for my places, keyed by place id. */
export type PlaceMetrics = { exported_at: string; byPlaceId: Record<string, LocationMetrics> };

const NOT_ENROLLED = 'not enrolled';

const createAsyncThunk = createAppAsyncThunk.withTypes<{ rejectValue: CreatorFundFailure }>();

const resource = <T>(): Resource<T> => ({ data: null, failure: null, status: 'idle', error: null });

const settle = <T>(
  response: CreatorFundResponse<T>,
  rejectWithValue: (failure: CreatorFundFailure) => unknown,
) => (response.ok ? response.data : (rejectWithValue(response) as never));

/** `GET /enrollment`, called on every visit to EARN; only the service's not-enrolled 404 resolves to `null`. */
export const fetchEnrollment = createAsyncThunk(
  'creatorFund/fetchEnrollment',
  async (_: void, { rejectWithValue }) => {
    const response = await api.getEnrollment();
    if (!response.ok && response.status === 404 && response.body?.message === NOT_ENROLLED) {
      return null;
    }
    return settle(response, rejectWithValue);
  },
);

/** `PUT /enrollment`: joins, or re-accepts newer terms. The answer becomes the enrollment. */
export const saveEnrollment = createAsyncThunk(
  'creatorFund/saveEnrollment',
  async (enrollment: EnrollmentRequest, { rejectWithValue }) =>
    settle(await api.putEnrollment(enrollment), rejectWithValue),
);

/** `GET /terms`. */
export const fetchTerms = createAsyncThunk(
  'creatorFund/fetchTerms',
  async (_: void, { rejectWithValue }) => settle(await api.getTerms(), rejectWithValue),
);

/** `GET /eligibility`. */
export const fetchEligibility = createAsyncThunk(
  'creatorFund/fetchEligibility',
  async (_: void, { rejectWithValue }) => settle(await api.getEligibility(), rejectWithValue),
);

const cyclesInFlight = new WeakMap<() => unknown, ReturnType<typeof api.getCycles>>();

/** `GET /cycles`; a fetch while one is in flight shares its answer. */
export const fetchCycles = createAsyncThunk(
  'creatorFund/fetchCycles',
  async (_: void, { getState, rejectWithValue }) => {
    let request = cyclesInFlight.get(getState);
    if (!request) {
      request = api.getCycles().finally(() => cyclesInFlight.delete(getState));
      cyclesInFlight.set(getState, request);
    }
    return settle(await request, rejectWithValue);
  },
);

/** `GET /cycles/{id}/leaderboard` for a closed cycle, filed under that cycle. */
export const fetchLeaderboard = createAsyncThunk(
  'creatorFund/fetchLeaderboard',
  async (cycle: number, { rejectWithValue }) =>
    settle(await api.getLeaderboard(cycle), rejectWithValue),
);

/** `GET /places?cycle=`: the user's places for a cycle, no paging; with no cycle the service picks one. */
export const fetchPlaces = createAsyncThunk(
  'creatorFund/fetchPlaces',
  async (cycle: number | undefined, { rejectWithValue }) =>
    settle(await api.getPlaces(cycle), rejectWithValue),
);

/**
 * Whether one of the user's places is in the program, in the view `GET /places` gives with no cycle.
 * The service asks the same before it sends an email code, so it gates the Payouts tab's steps.
 */
export const fetchHasActivePlace = createAsyncThunk(
  'creatorFund/fetchHasActivePlace',
  async (_: void, { rejectWithValue }) => {
    const response = await api.getPlaces();
    if (!response.ok) return rejectWithValue(response);
    return response.data.places.some(place => place.status === 'in_program');
  },
);

const locationOf = (place: CreatorFundPlace): MetricLocation => {
  const [x, y] = place.base_position.split(',').map(Number);
  return place.world && place.world_name ? { world: place.world_name, x, y } : { x, y };
};

/** The analytics API's (`METRICS_API_URL`) 30-day metrics for my places, read positionally into place ids. */
export const fetchPlaceMetrics = createAsyncThunk(
  'creatorFund/fetchPlaceMetrics',
  async (places: CreatorFundPlace[]): Promise<PlaceMetrics> => {
    const batch = await fetchMetrics(places.map(locationOf));
    return {
      exported_at: batch.exported_at,
      byPlaceId: Object.fromEntries(
        places.map((place, index) => [place.id, batch.locations[index]]),
      ),
    };
  },
);

/** The number of scenes a World holds, from the Worlds content server; asked once per World. */
export const fetchWorldSceneCount = createAppAsyncThunk(
  'creatorFund/fetchWorldSceneCount',
  async (worldName: string) =>
    (await new Worlds().fetchWorldScenes(worldName, { limit: 1, offset: 0 }))?.total ?? null,
  {
    condition: (worldName, { getState }) => !getState().creatorFund.worldScenesRequested[worldName],
  },
);

/** `GET /news`. */
export const fetchNews = createAsyncThunk(
  'creatorFund/fetchNews',
  async (_: void, { rejectWithValue }) => settle(await api.getNews(), rejectWithValue),
);

/** `GET /banner`; `null` data when there is none, or when the service has no banner route. */
export const fetchBanner = createAsyncThunk(
  'creatorFund/fetchBanner',
  async (_: void, { rejectWithValue }) => {
    const response = await api.getBanner();
    if (!response.ok && response.status === 404) return null;
    return settle(response, rejectWithValue);
  },
);

const payoutOf = (cycle: Cycle, places: MyPlaces) =>
  cyclePayout(places.cycle ?? cycle, places.places);

/** Each closed cycle's payout row, newest first; rejects only when the cycles fail. */
export const fetchPayouts = createAsyncThunk(
  'creatorFund/fetchPayouts',
  async (_: void, { dispatch, getState, rejectWithValue }) => {
    if (getState().creatorFund.cycles.status !== 'succeeded') await dispatch(fetchCycles());
    const { cycles } = getState().creatorFund;
    if (cycles.status !== 'succeeded') {
      return rejectWithValue(
        cycles.failure ?? { ok: false, status: 0, error: cycles.error ?? 'cycles unavailable' },
      );
    }
    const closed = getSortedCycles(getState()).filter(cycle => cycle.status === 'closed');
    const responses = await Promise.all(closed.map(cycle => api.getPlaces(cycle.id)));
    return closed.flatMap((cycle, index): PayoutRow[] => {
      const response = responses[index];
      if (!response.ok) return [{ cycle, failed: true }];
      const payout = payoutOf(cycle, response.data);
      return payout ? [payout] : [];
    });
  },
);

/** `GET /places?cycle=` for one closed cycle whose places failed: its payout, or `null` with none. */
export const fetchCyclePayout = createAsyncThunk(
  'creatorFund/fetchCyclePayout',
  async (cycle: Cycle, { rejectWithValue }) =>
    payoutOf(cycle, settle(await api.getPlaces(cycle.id), rejectWithValue)),
);

/** `GET /payout-wallet`; a 404 resolves to `null` (no wallet yet). */
export const fetchPayoutWallet = createAsyncThunk(
  'creatorFund/fetchPayoutWallet',
  async (_: void, { rejectWithValue }) => {
    const response = await api.getPayoutWallet();
    if (!response.ok && response.status === 404) return null;
    return settle(response, rejectWithValue);
  },
);

/** `PUT /payout-wallet`: adds or changes it. The answer becomes the wallet. */
export const savePayoutWallet = createAsyncThunk(
  'creatorFund/savePayoutWallet',
  async (wallet: PayoutWalletRequest, { rejectWithValue }) =>
    settle(await api.putPayoutWallet(wallet), rejectWithValue),
);

/** `POST /enrollment/email-verification`: sends a code to the enrollment's email. */
export const sendEmailVerification = createAsyncThunk(
  'creatorFund/sendEmailVerification',
  async (_: void, { rejectWithValue }) =>
    settle(await api.postEmailVerification(), rejectWithValue),
);

/** `PUT /enrollment/email-verification`: confirms a code. The answer becomes the enrollment. */
export const confirmEmailVerification = createAsyncThunk(
  'creatorFund/confirmEmailVerification',
  async (verification: EmailVerificationRequest, { rejectWithValue }) =>
    settle(await api.putEmailVerification(verification), rejectWithValue),
);

type Resources = {
  enrollment: Resource<Enrollment>;
  enrollmentSave: Resource<Enrollment>;
  terms: Resource<CreatorFundTerms>;
  eligibility: Resource<Eligibility>;
  cycles: Resource<CreatorFundCycles>;
  leaderboard: Resource<Leaderboard>;
  places: Resource<MyPlaces>;
  hasActivePlace: Resource<boolean>;
  placeMetrics: Resource<PlaceMetrics>;
  news: Resource<CreatorFundNews>;
  banner: Resource<CreatorFundBanner>;
  payouts: Resource<PayoutRow[]>;
  payoutWallet: Resource<PayoutWallet>;
  payoutWalletSave: Resource<PayoutWallet>;
  emailVerification: Resource<EmailVerification & { email?: string }>;
  emailVerificationConfirm: Resource<Enrollment>;
};

export type CreatorFundState = Resources & {
  /** The latest request per resource; an answer to any older one is dropped. */
  latestRequestIds: Partial<Record<keyof Resources, string>>;
  /** Scenes per World name, for the multi-scene place label. */
  worldSceneCounts: Record<string, number>;
  worldScenesRequested: Record<string, true>;
};

export const initialState: CreatorFundState = {
  enrollment: resource(),
  enrollmentSave: resource(),
  terms: resource(),
  eligibility: resource(),
  cycles: resource(),
  leaderboard: resource(),
  places: resource(),
  hasActivePlace: resource(),
  placeMetrics: resource(),
  news: resource(),
  banner: resource(),
  payouts: resource(),
  payoutWallet: resource(),
  payoutWalletSave: resource(),
  emailVerification: resource(),
  emailVerificationConfirm: resource(),
  latestRequestIds: {},
  worldSceneCounts: {},
  worldScenesRequested: {},
};

type Key = keyof Resources;
type ThunkConfig = typeof fetchTerms extends AsyncThunk<any, any, infer Config> ? Config : never;
type AnyThunk = AsyncThunk<any, any, ThunkConfig>;
type Fulfilled<A extends AnyThunk> = ReturnType<A['fulfilled']>;

function track<A extends AnyThunk>(
  builder: ActionReducerMapBuilder<CreatorFundState>,
  key: Key,
  thunk: A,
  onFulfilled: (
    state: CreatorFundState,
    payload: Fulfilled<A>['payload'],
    arg: Fulfilled<A>['meta']['arg'],
  ) => void = (state, payload) => {
    state[key].data = payload;
  },
) {
  builder
    .addCase(thunk.pending, (state, action) => {
      state.latestRequestIds[key] = action.meta.requestId;
      state[key].status = 'loading';
      state[key].error = null;
      state[key].failure = null;
    })
    .addCase(thunk.fulfilled, (state, action) => {
      if (state.latestRequestIds[key] !== action.meta.requestId) return;
      onFulfilled(state, action.payload, action.meta.arg);
      state[key].status = 'succeeded';
      state[key].lastSettled = 'succeeded';
    })
    .addCase(thunk.rejected, (state, action) => {
      if (state.latestRequestIds[key] !== action.meta.requestId) return;
      state[key].status = 'failed';
      state[key].lastSettled = 'failed';
      state[key].failure = (action.payload as CreatorFundFailure | undefined) ?? null;
      state[key].error =
        (action.payload as CreatorFundFailure | undefined)?.error ??
        action.error.message ??
        'Request failed';
    });
}

const slice = createSlice({
  name: 'creatorFund',
  initialState,
  reducers: {
    clearState: () => initialState,
  },
  extraReducers: builder => {
    builder.addCase(accountChanged, () => initialState);
    track(builder, 'enrollment', fetchEnrollment);
    track(builder, 'enrollmentSave', saveEnrollment, (state, payload) => {
      state.enrollmentSave.data = payload;
      state.enrollment.data = payload;
      state.enrollment.status = 'succeeded';
      state.enrollment.lastSettled = 'succeeded';
    });
    track(builder, 'terms', fetchTerms);
    track(builder, 'eligibility', fetchEligibility);
    track(builder, 'cycles', fetchCycles);
    track(builder, 'leaderboard', fetchLeaderboard, (state, payload, cycleId) => {
      state.leaderboard.data = { ...payload, cycle_id: cycleId };
    });
    track(builder, 'places', fetchPlaces);
    track(builder, 'hasActivePlace', fetchHasActivePlace);
    track(builder, 'placeMetrics', fetchPlaceMetrics);
    track(builder, 'news', fetchNews);
    track(builder, 'banner', fetchBanner);
    track(builder, 'payouts', fetchPayouts);
    builder.addCase(fetchCyclePayout.fulfilled, (state, { payload, meta }) => {
      const rows = state.payouts.data;
      const index = rows?.findIndex(row => row.cycle.id === meta.arg.id) ?? -1;
      if (!rows || index === -1) return;
      if (payload) rows[index] = payload;
      else rows.splice(index, 1);
    });
    track(builder, 'payoutWallet', fetchPayoutWallet);
    track(builder, 'payoutWalletSave', savePayoutWallet, (state, payload) => {
      state.payoutWalletSave.data = payload;
      state.payoutWallet.data = payload;
      state.payoutWallet.status = 'succeeded';
      state.payoutWallet.lastSettled = 'succeeded';
    });
    track(builder, 'emailVerification', sendEmailVerification, (state, payload) => {
      state.emailVerification.data = { ...payload, email: state.enrollment.data?.email };
    });
    track(builder, 'emailVerificationConfirm', confirmEmailVerification, (state, payload) => {
      state.emailVerificationConfirm.data = payload;
      state.enrollment.data = payload;
    });
    builder
      .addCase(fetchWorldSceneCount.pending, (state, action) => {
        state.worldScenesRequested[action.meta.arg] = true;
      })
      .addCase(fetchWorldSceneCount.fulfilled, (state, action) => {
        if (action.payload !== null) state.worldSceneCounts[action.meta.arg] = action.payload;
      });
  },
});

const getCreatorFund = (state: AppState) => state.creatorFund;
const getEnrollment = (state: AppState) => state.creatorFund.enrollment.data;
const getTerms = (state: AppState) => state.creatorFund.terms.data;
const getCycles = (state: AppState) => state.creatorFund.cycles.data;

/** An active enrollment on a terms version other than the current one. */
const needsReaccept = createSelector(
  [getEnrollment, getTerms],
  (enrollment, terms) =>
    !!enrollment &&
    !!terms &&
    enrollment.status === 'active' &&
    enrollment.terms_version !== terms.version,
);

/** The cycles from the program start on, newest first; the API promises no order. */
const getSortedCycles = createSelector([getCycles, getCreatorFundStart], (cycles, start) =>
  (cycles?.cycles ?? [])
    .filter(cycle => start === null || Date.parse(cycle.start_at) >= start)
    .sort((a, b) => b.start_at.localeCompare(a.start_at)),
);

/** The newest closed cycle; `null` before any cycle closes. */
const getLatestClosedCycle = createSelector(
  getSortedCycles,
  cycles => cycles.find(cycle => cycle.status === 'closed') ?? null,
);

/** The closed cycles whose leaderboard is published, newest first; the first is the leaderboard's default. */
const getLeaderboardCycles = createSelector(getSortedCycles, cycles =>
  cycles.filter(cycle => cycle.status === 'closed' && cycle.leaderboard_published_at),
);

/** The first cycle, the one that starts earliest; `null` while none is listed. */
const getFirstCycle = createSelector(
  getSortedCycles,
  (cycles): Cycle | null => cycles.at(-1) ?? null,
);

/** My Places' cycles: the running one first, then the closed ones newest first; never an upcoming one. */
const getMyPlacesCycles = createSelector(getSortedCycles, cycles => [
  ...cycles.filter(cycle => cycle.status === 'running'),
  ...cycles.filter(cycle => cycle.status === 'closed'),
]);

/** My Places' default: the running cycle, else the latest closed one, else none. */
const getDefaultPlacesCycle = createSelector(
  getMyPlacesCycles,
  (cycles): Cycle | null => cycles[0] ?? null,
);

/** A cycle's label in the app's locale, or `null` for an unknown id. */
const getCycleLabel = createSelector(
  [getCycles, (state: AppState) => state.translation.locale, (_: AppState, id: number) => id],
  (cycles, locale, id) => {
    const cycle = cycles?.cycles.find(candidate => candidate.id === id);
    return cycle ? formatCycleLabel(cycle, locale) : null;
  },
);

/** No place of the creator's is in the program, so both Payouts setup steps lock; a failed read is not a known no. */
const isPayoutSetupLocked = (state: AppState) => state.creatorFund.hasActivePlace.data === false;

const lastAnswer = (resource: Resource<unknown>) =>
  resource.status === 'loading' ? resource.lastSettled : resource.status;

/**
 * The Payouts setup step the enrolled creator can take now, from the last settled answers, so a
 * refetch never hides it; `null` when none is pending or both are locked.
 */
const getPayoutSetupStep = (state: AppState): PayoutSetupStep | null => {
  const { enrollment, payoutWallet, hasActivePlace } = state.creatorFund;
  if (state.featureFlags.flags[FeatureFlag.CREATOR_FUND_PAYOUT] !== true) return null;
  if (lastAnswer(enrollment) !== 'succeeded' || enrollment.data?.status !== 'active') return null;
  const places = lastAnswer(hasActivePlace);
  if ((places !== 'succeeded' && places !== 'failed') || isPayoutSetupLocked(state)) return null;
  if (!enrollment.data.email_verified_at) return 'verify_email';
  return lastAnswer(payoutWallet) === 'succeeded' && payoutWallet.data === null
    ? 'add_wallet'
    : null;
};

/** A Payouts setup step the enrolled creator can take now: verify the email, then add the payout wallet. */
const isPayoutSetupPending = (state: AppState) => getPayoutSetupStep(state) !== null;

export const selectors = {
  getCreatorFund,
  needsReaccept,
  getSortedCycles,
  getLatestClosedCycle,
  getLeaderboardCycles,
  getFirstCycle,
  getMyPlacesCycles,
  getDefaultPlacesCycle,
  getCycleLabel,
  isPayoutSetupLocked,
  getPayoutSetupStep,
  isPayoutSetupPending,
};
export const actions = {
  ...slice.actions,
  fetchEnrollment,
  saveEnrollment,
  fetchTerms,
  fetchEligibility,
  fetchCycles,
  fetchLeaderboard,
  fetchPlaces,
  fetchHasActivePlace,
  fetchPlaceMetrics,
  fetchWorldSceneCount,
  fetchNews,
  fetchBanner,
  fetchPayouts,
  fetchCyclePayout,
  fetchPayoutWallet,
  savePayoutWallet,
  sendEmailVerification,
  confirmEmailVerification,
};
export const reducer = slice.reducer;
