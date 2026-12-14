//! The live half of the destinations feed: the headcounts that order
//! `most_active` and fill `user_count`, and the wallets `with_connected_users`
//! lists. The old service asked two services of its fleet over HTTP; here
//! both are in the process. Headcounts are the presence collector's latest
//! snapshot (`presence.hot_scene_snapshots` by base parcel,
//! `presence.world_membership`
//! by world name, `live_users` when known), read once per 30 s. Connected
//! wallets come from the comms module's LiveKit rooms through
//! [`Participants`], attached once comms is up (`main`), cached 30 s (15 s
//! for an unknown answer), at most 16 lookups in flight; without comms the
//! answer is `null` ("unknown"), never an empty room. Comms reads the
//! participants only of rooms one shared `ListRooms` lists, whatever count it
//! reports; when that listing or a listed room's read fails the answer is
//! unknown.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use futures::future::BoxFuture;
use sqlx::PgPool;

use super::rows::{PlaceListFilters, PlaceRow};
use crate::shared::cache::TtlMap;

const COUNTS_TTL: Duration = Duration::from_secs(30);
const PARTICIPANTS_TTL: Duration = Duration::from_secs(30);
const UNKNOWN_TTL: Duration = Duration::from_secs(15);
const COMMS_CONCURRENCY: usize = 16;

/// Who stands in a scene's or a world's room; `None` when that cannot be
/// told (no comms, no scene at the pointer), an empty list when nobody does.
pub trait Participants: Send + Sync {
    fn participants<'a>(&'a self, world: bool, key: &'a str) -> BoxFuture<'a, Option<Vec<String>>>;
}

#[derive(Debug, Clone, Default)]
pub struct LiveUserCounts {
    pub places: Vec<(String, i32)>,
    pub worlds: Vec<(String, i32)>,
    /// Whether a presence snapshot exists: without one (the collector off)
    /// the rows keep the mirrored `user_count` rather than reading 0.
    pub snapshot: bool,
    /// `places` by pointer and `worlds` by lowercase name, built once per
    /// snapshot read for `fill_user_counts`.
    by_place: HashMap<String, i32>,
    by_world_lower: HashMap<String, i32>,
}

impl LiveUserCounts {
    pub fn new(places: Vec<(String, i32)>, worlds: Vec<(String, i32)>, snapshot: bool) -> Self {
        let by_place = places.iter().cloned().collect();
        let by_world_lower = worlds
            .iter()
            .map(|(name, n)| (name.to_lowercase(), *n))
            .collect();
        Self {
            places,
            worlds,
            snapshot,
            by_place,
            by_world_lower,
        }
    }
}

pub struct Live {
    pool: PgPool,
    counts: TtlMap<(), Arc<LiveUserCounts>>,
    participants: OnceLock<Arc<dyn Participants>>,
    known: TtlMap<(bool, String), Option<Vec<String>>>,
    unknown: TtlMap<(bool, String), Option<Vec<String>>>,
}

impl Live {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            counts: TtlMap::bounded(COUNTS_TTL, 1),
            participants: OnceLock::new(),
            known: TtlMap::bounded(PARTICIPANTS_TTL, 10_000),
            unknown: TtlMap::bounded(UNKNOWN_TTL, 10_000),
        }
    }

    /// Attaches the comms module (once; a second call is ignored).
    pub fn set_participants(&self, participants: Arc<dyn Participants>) {
        let _ = self.participants.set(participants);
    }

    /// The latest presence snapshot's headcounts; empty when no snapshot
    /// exists or the read fails (the old client's empty answer).
    pub async fn live_user_counts(&self) -> Arc<LiveUserCounts> {
        if let Some(v) = self.counts.get_fresh(&()) {
            return v;
        }
        let counts = Arc::new(read_counts(&self.pool).await.unwrap_or_else(|e| {
            tracing::debug!(error = %e, "presence headcounts read failed");
            LiveUserCounts::default()
        }));
        self.counts.insert((), Arc::clone(&counts));
        counts
    }

    async fn participants_of(&self, world: bool, key: String) -> Option<Vec<String>> {
        let cache_key = (world, key);
        if let Some(v) = self
            .known
            .get_fresh(&cache_key)
            .or_else(|| self.unknown.get_fresh(&cache_key))
        {
            return v;
        }
        let answer = match self.participants.get() {
            Some(p) => p.participants(world, &cache_key.1).await,
            None => None,
        };
        match &answer {
            Some(_) => self.known.insert(cache_key, answer.clone()),
            None => self.unknown.insert(cache_key, answer.clone()),
        }
        answer
    }

    /// One lookup per distinct location, at most 16 in flight.
    pub async fn connected_by_key(
        self: &Arc<Self>,
        keys: Vec<(bool, String)>,
    ) -> HashMap<(bool, String), Option<Vec<String>>> {
        let mut keys = keys.into_iter();
        let mut set = tokio::task::JoinSet::new();
        let mut out = HashMap::new();
        loop {
            for (world, key) in keys.by_ref().take(COMMS_CONCURRENCY - set.len()) {
                let live = self.clone();
                set.spawn(async move {
                    let addresses = live.participants_of(world, key.clone()).await;
                    ((world, key), addresses)
                });
            }
            let Some(result) = set.join_next().await else {
                break;
            };
            if let Ok((key, addresses)) = result {
                out.insert(key, addresses);
            }
        }
        out
    }
}

async fn read_counts(pool: &PgPool) -> Result<LiveUserCounts, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let snapshot_id: Option<i64> = sqlx::query_scalar(
        "SELECT id FROM presence.snapshots ORDER BY taken_at DESC, id DESC LIMIT 1",
    )
    .fetch_optional(&mut *tx)
    .await?;
    let places: Vec<(String, i32)> = sqlx::query_as(
        "SELECT base_x::text || ',' || base_y::text, max(users_count) \
         FROM presence.hot_scene_snapshots \
         WHERE snapshot_id = $1 AND base_x IS NOT NULL AND base_y IS NOT NULL AND users_count > 0 \
         GROUP BY base_x, base_y",
    )
    .bind(snapshot_id)
    .fetch_all(&mut *tx)
    .await?;
    let worlds: Vec<(String, i32)> = sqlx::query_as(
        "SELECT world_name, COALESCE(live_users, count) FROM presence.world_membership \
         WHERE snapshot_id = $1 AND world_name <> ''",
    )
    .bind(snapshot_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(LiveUserCounts::new(places, worlds, snapshot_id.is_some()))
}

/// `most_active` orders by the live headcounts (the old
/// `inject_live_user_counts`); other orders read none.
pub async fn inject_live_user_counts(
    live: &Live,
    filters: &mut PlaceListFilters,
) -> Option<Arc<LiveUserCounts>> {
    if !matches!(filters.order_by, super::rows::PlaceOrderBy::MostActive) {
        return None;
    }
    let counts = live.live_user_counts().await;
    apply_count_order(filters, &counts);
    Some(counts)
}

/// Apply the same live ordering to legacy lists, maps and destinations.
/// Without a presence snapshot the mirrored headcount leads the destinations
/// (`Destination/model.ts:214-220`), as it does `GET /api/places`.
pub fn apply_count_order(filters: &mut PlaceListFilters, counts: &LiveUserCounts) {
    if !matches!(filters.order_by, super::rows::PlaceOrderBy::MostActive) {
        return;
    }
    filters.place_user_counts = counts.places.clone();
    filters.world_user_counts = counts.worlds.clone();
    if !counts.snapshot && filters.destinations_mode {
        filters.active = super::rows::ActiveRows::Mirrored;
    }
}

/// Every row's `user_count` from the headcounts (a world by its lowercase
/// name, a place by its base position), 0 when absent; with no presence
/// snapshot at all, the mirrored figure (0 when none).
pub fn fill_user_counts(rows: &mut [PlaceRow], counts: &LiveUserCounts) {
    if !counts.snapshot {
        for row in rows.iter_mut() {
            row.user_count = Some(row.user_count.unwrap_or(0));
        }
        return;
    }
    let mut lower = String::new();
    for row in rows.iter_mut() {
        let count = if row.world {
            let name = row.world_name.as_deref().unwrap_or(&row.id);
            lower.clear();
            lower.extend(name.chars().flat_map(char::to_lowercase));
            counts.by_world_lower.get(lower.as_str())
        } else {
            counts.by_place.get(row.base_position.as_str())
        };
        row.user_count = Some(count.copied().unwrap_or(0));
    }
}

/// The room a row names: a world by its name, a place by its base position.
pub fn comms_key(d: &PlaceRow) -> Option<(bool, String)> {
    if d.world {
        d.world_name.clone().map(|name| (true, name))
    } else {
        Some((false, d.base_position.clone()))
    }
}

/// `connected_addresses` for each row, and a `user_count` no lower than the
/// wallets seen in its room (the old rule).
pub async fn fill_connected(live: &Arc<Live>, rows: &mut [PlaceRow]) {
    let mut keys: Vec<(bool, String)> = Vec::new();
    for key in rows.iter().filter_map(comms_key) {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    let connected = live.connected_by_key(keys).await;
    for d in rows.iter_mut() {
        let addresses = comms_key(d)
            .and_then(|k| connected.get(&k).cloned())
            .flatten();
        let seen = addresses
            .as_ref()
            .map(|a| crate::casts::len_i32(a.len()))
            .unwrap_or(0);
        if seen > d.user_count.unwrap_or(0) {
            d.user_count = Some(seen);
        }
        d.connected_addresses = Some(addresses);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(Option<Vec<String>>);

    impl Participants for Fixed {
        fn participants<'a>(
            &'a self,
            _world: bool,
            _key: &'a str,
        ) -> BoxFuture<'a, Option<Vec<String>>> {
            let v = self.0.clone();
            Box::pin(async move { v })
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn connected_lookups_bound_spawned_tasks_and_keep_results_after_one_lookup_panics() {
        struct Rooms;
        impl Participants for Rooms {
            fn participants<'a>(
                &'a self,
                _: bool,
                key: &'a str,
            ) -> BoxFuture<'a, Option<Vec<String>>> {
                Box::pin(async move {
                    assert_ne!(key, "0", "injected lookup panic");
                    Some(vec![key.to_string()])
                })
            }
        }
        let pool = PgPool::connect_lazy("postgres://localhost/unused").unwrap();
        let live = Arc::new(Live::new(pool));
        live.set_participants(Arc::new(Rooms));
        let keys = || (0..100).map(|i| (false, i.to_string())).collect();
        let runtime = tokio::runtime::Handle::current().metrics();
        let baseline = runtime.num_alive_tasks();
        let mut cancelled = Box::pin(live.connected_by_key(keys()));
        assert!(futures::poll!(&mut cancelled).is_pending());
        assert_eq!(runtime.num_alive_tasks() - baseline, COMMS_CONCURRENCY);
        drop(cancelled);
        assert!(crate::shared::test_wait::until(async || Arc::strong_count(&live) == 1).await);

        let connected = live.connected_by_key(keys()).await;
        assert_eq!(connected.len(), 99);
        assert!(!connected.contains_key(&(false, "0".to_string())));
        for i in 1..100 {
            let key = i.to_string();
            assert_eq!(connected[&(false, key.clone())], Some(vec![key]));
        }
    }

    fn row(world: bool, id: &str, pos: &str, name: Option<&str>, count: Option<i32>) -> PlaceRow {
        PlaceRow {
            id: id.into(),
            world,
            base_position: pos.into(),
            world_name: name.map(str::to_string),
            user_count: count,
            ..PlaceRow::default()
        }
    }

    #[tokio::test]
    async fn genesis_counts_use_the_latest_hot_scene_population() {
        use crate::db::scratch::{OwnedDatabase, Schema};

        let Some(db) = OwnedDatabase::new("places_hot_counts", Schema::Blank, 1).await else {
            return;
        };
        sqlx::raw_sql(include_str!(concat!(
            env!("DCL_ONE_ROOT"),
            "/schemas/34_presence.sql"
        )))
        .execute(&db.pool)
        .await
        .unwrap();
        assert!(!read_counts(&db.pool).await.unwrap().snapshot);

        sqlx::raw_sql(
            "INSERT INTO presence.snapshots (taken_at) VALUES ('2026-01-01'), ('2026-01-02');
             INSERT INTO presence.hot_scene_snapshots (snapshot_id, scene_id, base_x, base_y, users_count)
             VALUES (1, 'old', 8, 9, 7), (2, 'current', -3, -2, 2), (2, 'no-base', NULL, -2, 4),
                    (2, 'unknown', 1, 2, NULL), (2, 'empty', 2, 3, 0), (2, 'same-base', -3, -2, 1);
             INSERT INTO presence.scene_occupancy (snapshot_id, taken_at, pointer, addresses, count)
             VALUES (2, '2026-01-02', '-3,-2', '[]', 0);
             INSERT INTO presence.world_membership (snapshot_id, taken_at, world_name, addresses, count, live_users)
             VALUES (2, '2026-01-02', 'world.dcl.eth', '[]', 0, 3);",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        let counts = read_counts(&db.pool).await.unwrap();
        assert!(counts.snapshot);
        assert_eq!(counts.places, [("-3,-2".into(), 2)]);
        assert_eq!(counts.worlds, [("world.dcl.eth".into(), 3)]);

        sqlx::query("INSERT INTO presence.snapshots (taken_at) VALUES ('2026-01-03')")
            .execute(&db.pool)
            .await
            .unwrap();
        let quiet = read_counts(&db.pool).await.unwrap();
        assert!(quiet.snapshot);
        assert!(quiet.places.is_empty() && quiet.worlds.is_empty());
        db.drop().await;
    }

    #[test]
    fn counts_fill_by_position_or_lowercase_world_name() {
        let counts = LiveUserCounts::new(
            vec![("1,2".into(), 7)],
            vec![("MyWorld.dcl.eth".into(), 3)],
            true,
        );
        let mut rows = vec![
            row(false, "p", "1,2", None, None),
            row(true, "w", "0,0", Some("myworld.DCL.eth"), None),
            row(false, "q", "9,9", None, Some(40)),
        ];
        fill_user_counts(&mut rows, &counts);
        assert_eq!(
            rows.iter().map(|r| r.user_count).collect::<Vec<_>>(),
            [Some(7), Some(3), Some(0)]
        );
        let mut mirrored = vec![
            row(false, "q", "9,9", None, Some(40)),
            row(false, "r", "8,8", None, None),
        ];
        fill_user_counts(&mut mirrored, &LiveUserCounts::default());
        assert_eq!(
            mirrored.iter().map(|r| r.user_count).collect::<Vec<_>>(),
            [Some(40), Some(0)],
            "no snapshot: the mirrored figure"
        );
    }

    #[test]
    fn without_a_snapshot_the_mirrored_headcount_leads_the_destinations() {
        use super::super::rows::{ActiveRows, PlaceListFilters, PlaceOrderBy};
        let filters = |destinations_mode| PlaceListFilters {
            order_by: PlaceOrderBy::MostActive,
            destinations_mode,
            ..Default::default()
        };
        let mut f = filters(true);
        apply_count_order(&mut f, &LiveUserCounts::default());
        assert_eq!(f.active, ActiveRows::Mirrored);
        let mut f = filters(true);
        apply_count_order(
            &mut f,
            &LiveUserCounts::new(vec![("1,2".into(), 7)], vec![], true),
        );
        assert_eq!((f.active, f.place_user_counts.len()), (ActiveRows::All, 1));
        let mut f = filters(false);
        apply_count_order(&mut f, &LiveUserCounts::default());
        assert_eq!(f.active, ActiveRows::All, "the map keeps its order");
    }

    /// The old `destinations_connected_tests`: omitted unless asked (the
    /// flag gates the call site), an empty room and an unknown one read
    /// differently, and an unreachable source leaves each row unknown.
    #[tokio::test]
    async fn an_empty_room_and_an_unknown_one_read_differently() {
        let Some(pool) = crate::db::scratch::pool(1).await else {
            return;
        };
        let live = Arc::new(Live::new(pool.clone()));
        let mut rows = vec![
            row(false, "p", "1,2", None, Some(0)),
            row(true, "w", "0,0", Some("w.dcl.eth"), Some(0)),
        ];
        fill_connected(&live, &mut rows).await;
        assert!(
            rows.iter().all(|r| r.connected_addresses == Some(None)),
            "no comms attached: unknown"
        );

        let empty = Arc::new(Live::new(pool.clone()));
        empty.set_participants(Arc::new(Fixed(Some(vec![]))));
        let mut rows = vec![row(false, "p", "1,2", None, Some(0))];
        fill_connected(&empty, &mut rows).await;
        assert_eq!(rows[0].connected_addresses, Some(Some(vec![])));

        let two = Arc::new(Live::new(pool));
        two.set_participants(Arc::new(Fixed(Some(vec!["0xa".into(), "0xb".into()]))));
        let mut rows = vec![row(false, "p", "1,2", None, Some(1))];
        fill_connected(&two, &mut rows).await;
        assert_eq!(
            (rows[0].connected_addresses.clone(), rows[0].user_count),
            (
                Some(Some(vec!["0xa".to_string(), "0xb".to_string()])),
                Some(2)
            ),
            "the room's wallets raise the headcount"
        );
    }
}
