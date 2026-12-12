//! Occupancy recovery through the gatekeeper-owned adapter. No event replay. Presence only reads;
//! the worker hands the rooms no LiveKit node answered for to the gatekeeper, which re-homes them.
use crate::metrics::declarations;

use super::*;
use crate::gatekeeper::CommsState;
use crate::rooms::RoomClassification;
use crate::shared::livekit::{OccupancyRoom, RoomServiceClient, RoomServiceError};
use futures::StreamExt;

const OPERATION: Duration = Duration::from_secs(2);
const SCAN: Duration = Duration::from_secs(20);
const MAX_ROOMS: usize = 4096;
/// The most unanswered rooms one pass hands to the gatekeeper to re-home; later passes find the rest.
const MAX_UNANSWERED: usize = 64;
const MAX_RECORDS: usize = 100_000;
const MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum RecoveryFailure {
    #[error("occupancy authority unavailable")]
    Source,
    #[error("occupancy operation deadline exceeded")]
    Deadline,
    #[error("occupancy inventory changed during observation")]
    Changed,
    #[error("occupancy resource budget exceeded")]
    Budget,
    #[error("occupancy contains an unresolved room identity")]
    Unresolved,
    #[error("occupancy room disappeared during its roster read")]
    RoomDisappeared,
    /// LiveKit lists the room but no node answers for it (`503 unavailable`).
    #[error("no LiveKit node answered for a listed room")]
    Unanswered,
}

impl RecoveryFailure {
    fn reason(&self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Deadline => "deadline",
            Self::Changed => "changed",
            Self::Budget => "budget",
            Self::Unresolved => "unresolved",
            Self::RoomDisappeared => "room_disappeared",
            Self::Unanswered => "unanswered",
        }
    }
}

#[derive(Default)]
struct ScanBudget {
    rooms: usize,
    records: usize,
    bytes: usize,
}

impl ScanBudget {
    fn include(&mut self, records: usize, bytes: usize) -> Result<(), RecoveryFailure> {
        let rooms = self.rooms.checked_add(1).ok_or(RecoveryFailure::Budget)?;
        let records = self
            .records
            .checked_add(records)
            .ok_or(RecoveryFailure::Budget)?;
        let bytes = self
            .bytes
            .checked_add(bytes)
            .ok_or(RecoveryFailure::Budget)?;
        if rooms > MAX_ROOMS || records > MAX_RECORDS || bytes > MAX_BYTES {
            return Err(RecoveryFailure::Budget);
        }
        self.rooms = rooms;
        self.records = records;
        self.bytes = bytes;
        Ok(())
    }
}

/// One observation's result before it is published.
struct Candidate {
    /// Before enumeration: an event applied after it is newer than this read.
    started: Instant,
    rooms: Vec<RecoveredRoom>,
    refused: Vec<String>,
    observed: Observation,
    unknown: u64,
    generations: HashMap<String, u64>,
}

#[derive(Clone)]
struct Classified {
    source: OccupancyRoom,
    realm: String,
    is_world: bool,
    legacy: bool,
    scene: Option<String>,
}
impl Classified {
    fn selected(&self, scope: Option<&Scope>) -> bool {
        match scope {
            None => true,
            Some(Scope::Lobby(world)) => {
                self.is_world && self.realm == *world && self.scene.is_none()
            }
            Some(Scope::Scenes(world)) => {
                self.is_world && self.realm == *world && self.scene.is_some()
            }
            Some(Scope::Room(name)) => self.source.name == *name,
        }
    }
}

impl Presence {
    async fn operation<T>(
        &self,
        background: bool,
        future: impl std::future::Future<Output = Result<T, RecoveryFailure>>,
    ) -> Result<T, RecoveryFailure> {
        tokio::time::timeout(OPERATION, async {
            let _background = if background {
                Some(
                    self.background
                        .acquire()
                        .await
                        .map_err(|_| RecoveryFailure::Source)?,
                )
            } else {
                None
            };
            let _permit = self
                .reads
                .acquire()
                .await
                .map_err(|_| RecoveryFailure::Source)?;
            future.await
        })
        .await
        .map_err(|_| RecoveryFailure::Deadline)?
    }

    /// The classified rooms of `scope`, and the names of the relevant rooms
    /// this node refuses (no catalogue row, a foreign or non-canonical name).
    /// A refused room is left out of the counts; it fails the read only when
    /// it could hold participants of the scope being counted.
    async fn inventory(
        &self,
        source: &RoomServiceClient<'_>,
        scenes: &dyn crate::interfaces::SceneIdentity,
        background: bool,
        scope: Option<&Scope>,
    ) -> Result<(Vec<Classified>, Vec<String>), RecoveryFailure> {
        let rooms = self
            .operation(background, async {
                source
                    .occupancy_rooms()
                    .await
                    .map_err(|_| RecoveryFailure::Source)
            })
            .await?;
        let mut out = Vec::new();
        let mut refused = Vec::new();
        // A scoped read classifies only the names that could hold its
        // participants; every other name is left out of it either way.
        for source in rooms {
            if scope.is_some_and(|scope| !scope.may_hold(&source.name)) {
                continue;
            }
            let classification = self
                .operation(background, async {
                    crate::rooms::classify_room_name(scenes, &source.name)
                        .await
                        .map_err(|_| RecoveryFailure::Source)
                })
                .await?;
            let (realm, scene, legacy) = match classification {
                RoomClassification::Canonical(room) if room.room == source.name => {
                    (room.realm, room.scene_id, false)
                }
                RoomClassification::LegacyWorldScene { world, scene } if background => (
                    crate::world_identity::RealmId::World(world),
                    Some(scene),
                    true,
                ),
                RoomClassification::Unrelated => continue,
                _ => {
                    // A scoped read reaches here only for a room that could
                    // affect its admission count.
                    if scope.is_some() {
                        return Err(RecoveryFailure::Unresolved);
                    }
                    refused.push(source.name);
                    continue;
                }
            };
            let realm_key = realm
                .world()
                .map_or_else(|| realm.as_str(), |world| world.key());
            if realm_key.len() > 512
                || scene
                    .as_ref()
                    .is_some_and(|scene| scene.as_str().len() > 512)
            {
                return Err(RecoveryFailure::Budget);
            }
            let classified = Classified {
                source,
                realm: realm_key.to_owned(),
                is_world: realm.is_world(),
                legacy,
                scene: scene.map(|scene| scene.as_str().to_owned()),
            };
            if classified.selected(scope) {
                out.push(classified);
            }
        }
        out.sort_by(|a, b| a.source.cmp(&b.source));
        refused.sort();
        Ok((out, refused))
    }

    async fn candidate(
        &self,
        state: &CommsState,
        scope: Option<&Scope>,
    ) -> Result<Candidate, RecoveryFailure> {
        let mut budget = ScanBudget::default();
        // One disappearance permits one complete re-enumeration/re-read, never
        // a fabricated empty roster. Caller deadlines encompass both attempts;
        // completed room/record/byte work is charged to the same scan budget.
        match self.candidate_attempt(state, scope, &mut budget).await {
            Err(RecoveryFailure::RoomDisappeared) => {
                self.candidate_attempt(state, scope, &mut budget).await
            }
            result => result,
        }
    }

    async fn candidate_attempt(
        &self,
        state: &CommsState,
        scope: Option<&Scope>,
        budget: &mut ScanBudget,
    ) -> Result<Candidate, RecoveryFailure> {
        let background = scope.is_none();
        let source = state.room_service();
        // Capture the unseen-room epoch BEFORE enumeration. A webhook for a
        // previously untracked room during the read cannot be lost at commit.
        let unknown_generation = self.state.lock().unknown_generation;
        let started = Observation::now();
        if background {
            *self.partial.lock() = Some((started.mono, Vec::new()));
        }
        let (before, refused) = self
            .inventory(&source, state.scenes.as_ref(), background, scope)
            .await?;
        let generations = {
            let current = self.state.lock();
            before
                .iter()
                .map(|r| {
                    (
                        r.source.name.clone(),
                        current
                            .generations
                            .get(&r.source.name)
                            .copied()
                            .unwrap_or(0),
                    )
                })
                .collect::<HashMap<_, _>>()
        };
        let tasks: Vec<_> = before
            .clone()
            .into_iter()
            .map(|room: Classified| {
                let source = &source;
                let generations = &generations;
                async move {
                    let observed = Observation::now();
                    let participants = self
                        .operation(background, async {
                            source
                                .occupancy_participants(&room.source.name)
                                .await
                                .map_err(|error| match error {
                                    RoomServiceError::NotFound => RecoveryFailure::RoomDisappeared,
                                    RoomServiceError::Status(503) => RecoveryFailure::Unanswered,
                                    _ => RecoveryFailure::Source,
                                })
                        })
                        .await
                        .inspect_err(|error| {
                            if background
                                && matches!(
                                    error,
                                    RecoveryFailure::Unanswered | RecoveryFailure::Deadline
                                )
                            {
                                self.note_unanswered(&room.source);
                            }
                        })?;
                    Ok::<_, RecoveryFailure>(RecoveredRoom {
                        name: room.source.name.clone(),
                        sid: room.source.sid.clone(),
                        realm: room.realm.clone(),
                        is_world: room.is_world,
                        legacy: room.legacy,
                        scene: room.scene.clone(),
                        participants,
                        observed,
                        generation: generations[&room.source.name],
                    })
                }
            })
            .collect();
        let mut reads =
            futures::stream::iter(tasks).buffer_unordered(if background { 3 } else { 1 });
        let mut rooms = Vec::new();
        let mut participant_sids = HashSet::new();
        // The complete read goes on past an unanswered room, so one pass finds every room to re-home.
        let mut unanswered = None;
        while let Some(read) = reads.next().await {
            let room = match read {
                Ok(room) => room,
                Err(error @ (RecoveryFailure::Unanswered | RecoveryFailure::Deadline))
                    if background =>
                {
                    // A 503 names the pass over a timeout, whichever read ended first.
                    if unanswered.is_none() || matches!(error, RecoveryFailure::Unanswered) {
                        unanswered = Some(error);
                    }
                    continue;
                }
                Err(error) => return Err(error),
            };
            if room
                .participants
                .iter()
                .any(|p| !participant_sids.insert(p.sid.clone()))
            {
                return Err(RecoveryFailure::Source);
            }
            budget.include(room.participants.len(), room.decoded_bytes())?;
            if background
                && room.is_world
                && !room.legacy
                && let Some((_, seen)) = self.partial.lock().as_mut()
            {
                seen.extend(
                    room.participants
                        .iter()
                        .filter(|p| counts_as_player(&p.identity))
                        .map(|p| (p.sid.clone(), p.identity.clone())),
                );
            }
            rooms.push(room);
        }
        drop(reads);
        if let Some(error) = unanswered {
            return Err(error);
        }
        let (after, _) = self
            .inventory(&source, state.scenes.as_ref(), background, scope)
            .await?;
        if before.len() != after.len()
            || before.iter().zip(&after).any(|(a, b)| {
                a.source != b.source
                    || a.realm != b.realm
                    || a.is_world != b.is_world
                    || a.legacy != b.legacy
                    || a.scene != b.scene
            })
        {
            return Err(RecoveryFailure::Changed);
        }
        // Include enumeration in the conservative observation interval. Empty
        // scans also carry a real start time, rather than a fabricated epoch.
        let observed = rooms
            .iter()
            .map(|r| &r.observed)
            .min_by_key(|o| o.mono)
            .cloned()
            .unwrap_or_else(|| started.clone());
        Ok(Candidate {
            started: started.mono,
            rooms,
            refused,
            observed,
            unknown: unknown_generation,
            generations,
        })
    }

    fn clean(current: &StateData, unknown: u64, generations: &HashMap<String, u64>) -> bool {
        current.unknown_generation == unknown
            && generations.iter().all(|(name, generation)| {
                current.generations.get(name).copied().unwrap_or(0) == *generation
            })
    }

    /// One complete pass. On error, retain membership AND original source time.
    pub async fn recover_complete(&self, state: &CommsState) -> Result<(), RecoveryFailure> {
        let result = self.recover_complete_attempt(state).await;
        let partial = self.partial.lock().take();
        // A read that failed for any reason but LiveKit itself still saw these sessions
        // live in the rooms that answered: confirm them, ending nothing it did not reach.
        if let Err(error) = &result
            && !matches!(error, RecoveryFailure::Source)
            && let (Some(topology), Some((started, seen))) = (self.topology.get(), partial)
        {
            topology.observe_world(
                started,
                seen.iter()
                    .map(|(sid, identity)| (sid.as_str(), identity.as_str())),
                false,
            );
        }
        result
    }

    async fn recover_complete_attempt(&self, state: &CommsState) -> Result<(), RecoveryFailure> {
        let Candidate {
            started,
            rooms,
            refused,
            observed,
            unknown,
            generations,
        } = tokio::time::timeout(SCAN, self.candidate(state, None))
            .await
            .map_err(|_| RecoveryFailure::Deadline)??;
        declarations::PRESENCE_REFUSED_ROOMS
            .handle([])
            .set(crate::casts::usize_f64(refused.len()));
        if !refused.is_empty() {
            tracing::warn!(
                count = refused.len(),
                rooms = ?refused.iter().take(5).collect::<Vec<_>>(),
                "LiveKit rooms this node does not resolve are left out of the occupancy"
            );
        }
        // Social needs no admission certification: events newer than `started` win
        // over this read, and the next pass corrects the rest.
        self.observe_world(&rooms, started, true);
        self.partial.lock().take();
        let complete = {
            let mut current = self.state.lock();
            if !Self::clean(&current, unknown, &generations) {
                return Err(RecoveryFailure::Changed);
            }
            if current
                .complete
                .observed
                .as_ref()
                .is_some_and(|old| old.mono > observed.mono)
            {
                return Err(RecoveryFailure::Changed);
            }
            current.generations = generations;
            current.admission.clear();
            let complete = Arc::new(Complete {
                started: Some(started),
                rooms,
                refused,
                observed: Some(observed),
                unknown_generation: unknown,
            });
            current.complete = complete.clone();
            complete
        };
        let grants = complete
            .rooms
            .iter()
            .filter(|room| room.is_world && !room.legacy)
            .flat_map(|room| {
                room.participants.iter().filter_map(move |p| {
                    Some((
                        room.name.as_str(),
                        p.identity.as_str(),
                        p.world_admission_grant?,
                        p.joined_at_ms,
                    ))
                })
            })
            .filter(|(_, _, _, joined)| *joined > 0)
            .collect::<Vec<_>>();
        crate::gatekeeper::admission::world_capacity::observe_inventory(&state.pool, &grants).await;
        Ok(())
    }

    pub async fn admission_occupancy(
        &self,
        state: &CommsState,
        world: &str,
        scenes: bool,
    ) -> Result<i64, RecoveryFailure> {
        Ok(self.admission_roster(state, world, scenes).await?.count)
    }

    pub(crate) async fn admission_roster(
        &self,
        state: &CommsState,
        world: &str,
        scenes: bool,
    ) -> Result<Arc<AdmissionRoster>, RecoveryFailure> {
        if world.len() > 512 {
            return Err(RecoveryFailure::Budget);
        }
        let scope = if scenes {
            Scope::Scenes(world.to_lowercase())
        } else {
            Scope::Lobby(world.to_lowercase())
        };
        self.refresh_scope(state, scope).await
    }

    /// Internal per-room occupancy, without changing the wallet-only public
    /// scene-participants response or adding a hosting scheduler.
    pub async fn requested_scene_occupancy(
        &self,
        state: &CommsState,
        room: &str,
    ) -> Result<i64, RecoveryFailure> {
        if room.len() > 512 {
            return Err(RecoveryFailure::Budget);
        }
        Ok(self
            .refresh_scope(state, Scope::Room(room.to_owned()))
            .await?
            .count)
    }

    async fn refresh_scope(
        &self,
        state: &CommsState,
        scope: Scope,
    ) -> Result<Arc<AdmissionRoster>, RecoveryFailure> {
        if !matches!(&scope, Scope::Room(_))
            && let Some(roster) = self.cached_admission(&scope)
        {
            return Ok(roster);
        }
        let _waiter = self
            .waiters
            .try_acquire()
            .map_err(|_| RecoveryFailure::Budget)?;
        let (roster, recovered) = tokio::time::timeout(OPERATION, async {
            let _flight = self
                .admission_flight
                .acquire()
                .await
                .map_err(|_| RecoveryFailure::Source)?;
            if let Scope::Room(room) = &scope {
                let classification = self
                    .operation(false, async {
                        crate::rooms::classify_room_name(state.scenes.as_ref(), room)
                            .await
                            .map_err(|_| RecoveryFailure::Source)
                    })
                    .await?;
                match classification {
                    RoomClassification::Canonical(resolved)
                        if resolved.room == *room && resolved.scene_id.is_some() => {}
                    _ => return Err(RecoveryFailure::Unresolved),
                }
            }
            if let Some(roster) = self.cached_admission(&scope) {
                return Ok((roster, false));
            }
            let Candidate {
                rooms,
                started,
                unknown,
                generations,
                ..
            } = self.candidate(state, Some(&scope)).await?;
            let count = rooms.iter().map(RecoveredRoom::count).sum();
            let rooms = if matches!(scope, Scope::Room(_)) {
                Vec::new()
            } else {
                rooms
            };
            // Build the membership comparison outside the invalidation lock.
            let complete = self.complete();
            let members = ScopedMembers::from_rooms(&complete, rooms);
            let (added_records, added_bytes) = members.retained();
            let (mut records, mut membership_bytes) = (added_records, added_bytes);
            for room in &complete.rooms {
                membership_bytes += room.decoded_bytes();
                records += room.participants.len();
            }
            let mut current = self.state.lock();
            if !Arc::ptr_eq(&current.complete, &complete)
                || !Self::clean(&current, unknown, &generations)
            {
                return Err(RecoveryFailure::Changed);
            }
            current.admission.retain(|_, sample| sample.roster.fresh());
            let additional = generations
                .keys()
                .filter(|k| !current.generations.contains_key(*k))
                .count();
            if current.generations.len() + additional > MAX_ROOMS
                || (!current.admission.contains_key(&scope) && current.admission.len() >= MAX_ROOMS)
            {
                return Err(RecoveryFailure::Budget);
            }
            // Count aggregate cached scope references, not just the number of
            // cache keys: repeated world scopes cannot multiply an inventory.
            let references: usize = current
                .admission
                .iter()
                .filter(|(key, _)| *key != &scope)
                .map(|(_, sample)| sample.generations.len())
                .sum();
            if references + generations.len() > MAX_ROOMS {
                return Err(RecoveryFailure::Budget);
            }
            // Every retained scoped roster shares one record/byte budget with the complete view.
            for (key, sample) in &current.admission {
                if key != &scope {
                    records += sample.membership_records;
                    membership_bytes += sample.membership_bytes;
                }
            }
            let cache_bytes: usize = current
                .admission
                .iter()
                .filter(|(key, _)| *key != &scope)
                .map(|(key, sample)| {
                    let key_bytes = match key {
                        Scope::Lobby(s) | Scope::Scenes(s) | Scope::Room(s) => s.len(),
                    };
                    key_bytes + sample.generations.keys().map(String::len).sum::<usize>()
                })
                .sum();
            let scope_bytes = match &scope {
                Scope::Lobby(s) | Scope::Scenes(s) | Scope::Room(s) => s.len(),
            };
            if records > MAX_RECORDS
                || membership_bytes
                    + cache_bytes
                    + scope_bytes
                    + generations.keys().map(String::len).sum::<usize>()
                    > MAX_BYTES
            {
                return Err(RecoveryFailure::Budget);
            }
            if started.elapsed() >= ADMISSION_TTL {
                return Err(RecoveryFailure::Deadline);
            }
            let roster = Arc::new(AdmissionRoster {
                count,
                view: complete,
                members: AdmissionMembers::Scoped(members),
                started,
            });
            current.generations.extend(generations.clone());
            current.admission.insert(
                scope,
                AdmissionSample {
                    membership_records: added_records,
                    membership_bytes: added_bytes,
                    roster: roster.clone(),
                    unknown_generation: unknown,
                    generations,
                },
            );
            Ok((roster, true))
        })
        .await
        .map_err(|_| RecoveryFailure::Deadline)??;
        if recovered {
            let grants = roster.redemptions().collect::<Vec<_>>();
            crate::gatekeeper::admission::world_capacity::observe_inventory(&state.pool, &grants)
                .await;
        }
        Ok(roster)
    }

    fn note_unanswered(&self, room: &OccupancyRoom) {
        let mut rooms = self.unanswered.lock();
        if rooms.len() < MAX_UNANSWERED && !rooms.contains(room) {
            rooms.push(room.clone());
        }
    }

    pub(crate) fn spawn_recovery(
        self: &Arc<Self>,
        state: Arc<CommsState>,
        events: crate::gatekeeper::bus::NatsSubscription,
        jobs: &crate::jobs::Jobs,
    ) {
        let presence = self.clone();
        jobs.spawn("comms-occupancy-recovery", move |ctx| async move {
            let _events = events;
            let mut retry = Duration::from_secs(1);
            loop {
                let result = tokio::select! {
                    _ = ctx.cancel.cancelled() => return Ok(()),
                    result = presence.recover_complete(&state) => result,
                };
                declarations::PRESENCE_RECOVERY_PASSES.handle([result.as_ref().map_or_else(RecoveryFailure::reason, |()| "ok")])
                .increment(1);
                let delay = match result {
                    Ok(()) => { ctx.progress("complete LiveKit occupancy observation"); retry = Duration::from_secs(1); Duration::from_secs(30) },
                    Err(error) => { ctx.error(error.to_string()); let delay = retry + Duration::from_millis(rand::random::<u64>() % 1001); retry = retry.saturating_mul(2).min(Duration::from_secs(5)); delay },
                };
                let unanswered = std::mem::take(&mut *presence.unanswered.lock());
                tokio::select! {
                    _ = ctx.cancel.cancelled() => return Ok(()),
                    () = state.rehome_rooms(unanswered, SCAN) => {},
                }
                ctx.pass_done();
                // Coalesced hints never cause a tight loop. A pending hint can
                // shorten a successful poll to the bounded retry cadence.
                tokio::select! {
                    _ = ctx.cancel.cancelled() => return Ok(()),
                    _ = tokio::time::sleep(delay) => {},
                    _ = presence.dirty.notified() => {
                        tokio::select! {
                            _ = ctx.cancel.cancelled() => return Ok(()),
                            _ = tokio::time::sleep(Duration::from_millis(5000 + rand::random::<u64>() % 1001)) => {},
                        }
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    #[test]
    fn exact_room_record_and_decoded_byte_limits_are_inclusive_and_excess_is_atomic() {
        let mut rooms = ScanBudget::default();
        for _ in 0..MAX_ROOMS {
            rooms.include(0, 2).unwrap();
        }
        assert_eq!(rooms.rooms, 4096);
        assert!(matches!(rooms.include(0, 2), Err(RecoveryFailure::Budget)));
        assert_eq!((rooms.rooms, rooms.records, rooms.bytes), (4096, 0, 8192));

        let mut records = ScanBudget::default();
        records.include(50_000, 100_000).unwrap();
        records.include(50_000, 100_000).unwrap();
        assert_eq!(records.records, 100_000);
        assert!(matches!(
            records.include(1, 2),
            Err(RecoveryFailure::Budget)
        ));
        assert_eq!(
            (records.rooms, records.records, records.bytes),
            (2, 100_000, 200_000)
        );

        let mut bytes = ScanBudget::default();
        bytes.include(8192, 8 * 1024 * 1024).unwrap();
        bytes.include(8192, 8 * 1024 * 1024).unwrap();
        assert_eq!(bytes.bytes, 16 * 1024 * 1024);
        assert!(matches!(bytes.include(0, 1), Err(RecoveryFailure::Budget)));
        assert_eq!(
            (bytes.rooms, bytes.records, bytes.bytes),
            (2, 16384, 16 * 1024 * 1024)
        );
        assert!(matches!(
            bytes.include(usize::MAX, usize::MAX),
            Err(RecoveryFailure::Budget)
        ));
        assert_eq!(bytes.bytes, 16 * 1024 * 1024);
    }
}
