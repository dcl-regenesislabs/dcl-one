import type {
  CreatorFundCycles,
  CreatorFundPlace,
  Cycle,
  Leaderboard,
  MyPlaces,
} from '/shared/types/creator-fund';

import type { MetricsBatch } from '/@/lib/metricsApi';

const DAY_MS = 24 * 60 * 60 * 1000;

const cycle = (id: number, start: string, end: string, status: Cycle['status']): Cycle => ({
  id,
  start_at: `${start}T00:00:00Z`,
  end_at: `${end}T00:00:00Z`,
  pool_usdc: 10000,
  payout_at: new Date(Date.parse(`${end}T00:00:00Z`) + 14 * DAY_MS).toISOString(),
  leaderboard_published_at: status === 'closed' ? `${end}T12:00:00Z` : null,
  status,
});

/** Test fixtures for the joined Creator Fund page: obviously fake places and cycles. */
export const CYCLES: CreatorFundCycles = {
  cycles: [
    cycle(1, '2026-10-01', '2026-10-16', 'closed'),
    cycle(4, '2026-11-16', '2026-12-01', 'upcoming'),
    cycle(3, '2026-11-01', '2026-11-16', 'running'),
    cycle(2, '2026-10-16', '2026-11-01', 'closed'),
  ],
};

/** The launch cycles 1–3 behind a closed test cycle that starts before the program. */
export const LAUNCH_CYCLES: CreatorFundCycles = {
  cycles: [
    {
      id: 4,
      start_at: '2026-11-02T15:10:00.000Z',
      end_at: '2026-11-10T15:10:00.000Z',
      pool_usdc: 1,
      payout_at: null,
      leaderboard_published_at: '2026-11-10T16:00:00.000Z',
      status: 'closed',
    },
    ...[
      ['2026-11-15', '2026-12-01'],
      ['2026-12-01', '2026-12-16'],
      ['2026-12-16', '2027-01-01'],
    ].map(([start, end], index) => ({
      id: index + 1,
      start_at: `${start}T03:00:00.000Z`,
      end_at: `${end}T03:00:00.000Z`,
      pool_usdc: 10000,
      payout_at: null,
      leaderboard_published_at: null,
      status: 'upcoming' as const,
    })),
  ],
};

/** The Creator Fund flag variant that starts the program with cycle 1. */
export const LAUNCH_VARIANT = {
  name: 'launch',
  enabled: true,
  payload: { type: 'json', value: '{"startDate":"2026-11-15T03:00:00Z"}' },
};

export const RUNNING = CYCLES.cycles[2];
export const LATEST_CLOSED = CYCLES.cycles[3];
export const OLDEST_CLOSED = CYCLES.cycles[0];

export const place = (id: string, overrides: Partial<CreatorFundPlace> = {}): CreatorFundPlace => ({
  id,
  title: `Example Place ${id}`,
  image: null,
  world: false,
  world_name: null,
  base_position: '5,7',
  positions: ['5,7'],
  owner: '0x0000000000000000000000000000000000000001',
  role: 'owner',
  status: 'in_program',
  reasons: [],
  payout: null,
  ...overrides,
});

export const exampleWorld = (id: string, overrides: Partial<CreatorFundPlace> = {}) =>
  place(id, {
    title: `Example World ${id}`,
    world: true,
    world_name: 'example-world.dcl.eth',
    base_position: '0,0',
    positions: ['0,0'],
    ...overrides,
  });

export const leaderboard = (cycleId: number, count = 20): Leaderboard => ({
  cycle_id: cycleId,
  published_at: '2026-11-01T12:00:00Z',
  places: Array.from({ length: count }, (_, index) => ({
    rank: index + 1,
    title: index % 2 === 0 ? `Example Place ${index + 1}` : `Example World ${index + 1}`,
    image: null,
    world: index % 2 === 0 ? null : 'example-world.dcl.eth',
    base_position: index % 2 === 0 ? '23,-14' : '0,0',
    amount_usdc: index === 0 ? 1842.5 : 1000 - index * 10,
  })),
});

export const myPlaces = (places: CreatorFundPlace[], forCycle: Cycle = RUNNING): MyPlaces => ({
  cycle: forCycle,
  places,
});

type Values = Partial<
  Record<
    | 'new_decentraland_players_30d'
    | 'd3_retention_rate_30d'
    | 'avg_playtime_seconds_30d'
    | 'unique_visits_30d',
    number
  >
>;

/** A metrics answer for `places`, positionally; each place gets `values` unless overridden. */
export const metricsBatch = (
  places: CreatorFundPlace[],
  values: Values = {
    new_decentraland_players_30d: 1234,
    d3_retention_rate_30d: 0.102,
    avg_playtime_seconds_30d: 7680,
    unique_visits_30d: 40,
  },
): MetricsBatch => ({
  exported_at: '2026-11-03T15:24:00Z',
  source: 'test',
  locations: places.map(entry => ({
    location_key: entry.base_position,
    builder_project_id: null,
    x: 0,
    y: 0,
    metrics: Object.fromEntries(
      Object.entries(values).map(([name, value]) => [
        name,
        [{ series: 'all', period: null, value }],
      ]),
    ),
  })),
});

/** `entry` paid `amount` USDC in `forCycle`, by an obviously fake transaction. */
export const paid = (
  entry: CreatorFundPlace,
  amount: number,
  forCycle: Cycle,
): CreatorFundPlace => ({
  ...entry,
  payout: {
    amount_usdc: amount,
    tx_url: `https://etherscan.io/tx/0x${String(forCycle.id).padStart(64, '0')}`,
    recorded_at: forCycle.end_at,
  },
});

/** A `GET /places` mock: each closed cycle's cards by id, and `active` when asked for no cycle. */
export const servePlaces =
  (byCycle: Record<number, MyPlaces>, active: MyPlaces = myPlaces([place('a')])) =>
  async (cycleId?: number) =>
    ok(cycleId === undefined ? active : (byCycle[cycleId] ?? { cycle: null, places: [] }));

export const ok = <T>(data: T, status = 200) => ({ ok: true as const, status, data });
export const fail = (status = 500) => ({ ok: false as const, status, error: 'boom' });
