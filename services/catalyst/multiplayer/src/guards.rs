//! The legacy service's start guards, in this replica's memory (a restart clears them, and two
//! replicas allow twice the start cap): the realms hosted and denied, a cap on pod starts per
//! window (a scene recovering from a failure takes at most half of it and is always left one,
//! so neither fresh joins nor retries starve), a cap on scene pods, a cap on a scene's parcels
//! (the largest scene this controller hosts), the caches of entities known not to be
//! multiplayer or too large (an entity hash's metadata never changes), and the scenes whose pod
//! failed since their room last emptied. The failure cooldown itself is held in the cluster: a
//! failed pod is kept, stamped `failed-at`, until it ends (`controller`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::assignment::GENESIS_REALM;

pub const VERDICT_CACHE_MAX: usize = 10_000;
/// The largest scene hosted by default, in parcels.
pub const DEFAULT_MAX_SCENE_PARCELS: usize = 4096;

/// World names compare without `.dcl.eth`, lowercase.
fn normalize_world(name: &str) -> String {
    let lower = name.trim().to_lowercase();
    lower
        .strip_suffix(".dcl.eth")
        .map(str::to_owned)
        .unwrap_or(lower)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NotAllowed,
    Denied,
    NotMultiplayer,
    TooManyParcels,
    /// The scene's Pulse grant would be over Pulse's payload limit.
    GrantTooLarge,
    StartCap,
    /// The scene pods running reached `MULTIPLAYER_MAX_SCENE_PODS`.
    PodCap,
}

impl Refusal {
    pub fn label(&self) -> &'static str {
        match self {
            Refusal::NotAllowed => "not_allowed",
            Refusal::Denied => "denied",
            Refusal::NotMultiplayer => "not_multiplayer",
            Refusal::TooManyParcels => "too_many_parcels",
            Refusal::GrantTooLarge => "grant_too_large",
            Refusal::StartCap => "start_cap",
            Refusal::PodCap => "pod_cap",
        }
    }
}

/// The realms hosted and denied; the controller checks them at every start and pass, the mint
/// endpoint at every mint.
#[derive(Debug, Clone)]
pub struct Realms {
    allow_all: bool,
    allow_genesis: bool,
    allowed: HashSet<String>,
    denied: HashSet<String>,
}

impl Realms {
    /// `allowed`: world names and `main`, or `*`; `denied`: world names.
    pub fn new(allowed: &str, denied: &str) -> Self {
        let list = |raw: &str| {
            raw.split(',')
                .map(normalize_world)
                .filter(|s| !s.is_empty())
                .collect::<HashSet<_>>()
        };
        // `main` names Genesis City exactly; a world entry is compared without `.dcl.eth`, so
        // `main` must not reach the world `main.dcl.eth`.
        let allow_genesis = allowed.split(',').any(|e| e.trim() == GENESIS_REALM);
        let worlds = allowed
            .split(',')
            .map(str::trim)
            .filter(|e| *e != GENESIS_REALM)
            .collect::<Vec<_>>()
            .join(",");
        let allowed = list(&worlds);
        Self {
            allow_all: allowed.contains("*"),
            allow_genesis,
            allowed,
            denied: list(denied),
        }
    }

    /// `realm` is a world name or `main`.
    pub fn check(&self, realm: &str) -> Result<(), Refusal> {
        if realm == GENESIS_REALM {
            return if self.allow_all || self.allow_genesis {
                Ok(())
            } else {
                Err(Refusal::NotAllowed)
            };
        }
        let realm = normalize_world(realm);
        if self.denied.contains(&realm) {
            return Err(Refusal::Denied);
        }
        if !self.allow_all && !self.allowed.contains(&realm) {
            return Err(Refusal::NotAllowed);
        }
        Ok(())
    }
}

pub struct Guards {
    realms: Realms,
    cap: u32,
    window: Duration,
    cooldown: Duration,
    /// Starts in the window, and whether each was a retry.
    starts: Mutex<VecDeque<(Instant, bool)>>,
    failed: Mutex<HashMap<String, Failed>>,
    max_pods: usize,
    not_multiplayer: Verdicts,
    max_parcels: usize,
    too_large: Verdicts,
    grant_too_large: Verdicts,
}

/// A scene whose pod failed since its room last emptied.
struct Failed {
    at: Instant,
    count: u32,
    /// Its room had players (or an unreadable roster) at the last failure.
    occupied: bool,
    /// Not replaced since the last failure.
    awaiting: bool,
}

/// Failure records older than this are dropped.
const FAILED_RETENTION: Duration = Duration::from_secs(crate::config::DAY_SECS);
/// The default cap on scene pods, the legacy `MAX_CONCURRENT_SCENE_WORKERS`.
pub const DEFAULT_MAX_SCENE_PODS: usize = 200;

/// Entity hashes with a fixed verdict, bounded by evicting the oldest.
#[derive(Default)]
struct Verdicts(Mutex<(HashSet<String>, VecDeque<String>)>);

impl Verdicts {
    fn contains(&self, hash: &str) -> bool {
        self.0.lock().0.contains(hash)
    }

    /// Whether `hash` was not there yet.
    fn insert(&self, hash: &str) -> bool {
        let mut guard = self.0.lock();
        let (set, order) = &mut *guard;
        if !set.insert(hash.to_owned()) {
            return false;
        }
        order.push_back(hash.to_owned());
        if order.len() > VERDICT_CACHE_MAX
            && let Some(oldest) = order.pop_front()
        {
            set.remove(&oldest);
        }
        true
    }
}

impl Guards {
    /// `allowed`: world names and `main`, or `*`; `denied`: world names.
    pub fn new(
        allowed: &str,
        denied: &str,
        cap: u32,
        window: Duration,
        cooldown: Duration,
    ) -> Self {
        Self {
            realms: Realms::new(allowed, denied),
            cap,
            window,
            cooldown,
            starts: Mutex::default(),
            failed: Mutex::default(),
            max_pods: DEFAULT_MAX_SCENE_PODS,
            not_multiplayer: Verdicts::default(),
            max_parcels: DEFAULT_MAX_SCENE_PARCELS,
            too_large: Verdicts::default(),
            grant_too_large: Verdicts::default(),
        }
    }

    /// The most parcels a hosted scene may have.
    pub fn with_max_parcels(mut self, max_parcels: usize) -> Self {
        self.max_parcels = max_parcels;
        self
    }

    /// The most scene pods running at once.
    pub fn with_max_pods(mut self, max_pods: usize) -> Self {
        self.max_pods = max_pods;
        self
    }

    /// Refuses a start when `running` scene pods already reach the cap.
    pub fn pods(&self, running: usize) -> Result<(), Refusal> {
        if running >= self.max_pods {
            return Err(Refusal::PodCap);
        }
        Ok(())
    }

    /// The realm checks that need no entity: `realm` is a world name or `main`.
    pub fn realm(&self, realm: &str) -> Result<(), Refusal> {
        self.realms.check(realm)
    }

    pub fn realms(&self) -> &Realms {
        &self.realms
    }

    pub fn known_not_multiplayer(&self, hash: &str) -> bool {
        self.not_multiplayer.contains(hash)
    }

    pub fn remember_not_multiplayer(&self, hash: &str) {
        self.not_multiplayer.insert(hash);
    }

    pub fn known_too_large(&self, hash: &str) -> bool {
        self.too_large.contains(hash)
    }

    pub fn known_grant_too_large(&self, hash: &str) -> bool {
        self.grant_too_large.contains(hash)
    }

    /// Caches a scene whose grant does not fit; `true` the first time, so the caller logs once.
    pub fn grant_too_large(&self, hash: &str) -> bool {
        self.grant_too_large.insert(hash)
    }

    /// Refuses a scene over the parcel cap and caches the verdict; `Err(true)` the first time
    /// this hash is refused, so the caller logs it once. Pulse prices a granted listener against
    /// its grant, not its parcel budget, so the cap is the scene's own parcels.
    pub fn parcels(&self, hash: &str, count: usize) -> Result<(), bool> {
        if count <= self.max_parcels {
            return Ok(());
        }
        Err(self.too_large.insert(hash))
    }

    /// How long a failed pod is kept before it is replaced.
    pub fn cooldown(&self) -> Duration {
        self.cooldown
    }

    /// Records a failure of `hash`'s pod; the failures this replica saw since its room last
    /// emptied.
    pub fn failed(&self, hash: &str, now: Instant, occupied: bool) -> u32 {
        let mut failed = self.failed.lock();
        failed.retain(|_, f| f.at + FAILED_RETENTION > now);
        let entry = failed.entry(hash.to_owned()).or_insert(Failed {
            at: now,
            count: 0,
            occupied,
            awaiting: true,
        });
        entry.at = now;
        entry.count = entry.count.saturating_add(1);
        entry.occupied = occupied;
        entry.awaiting = true;
        entry.count
    }

    /// Whether `hash`'s last failure was while its room had players.
    pub fn failed_occupied(&self, hash: &str) -> bool {
        self.failed.lock().get(hash).is_some_and(|f| f.occupied)
    }

    /// Whether `hash`'s pod failed since its room last emptied: its starts are retries.
    pub fn recovering(&self, hash: &str) -> bool {
        self.failed.lock().contains_key(hash)
    }

    /// `hash`'s replacement was created.
    pub fn replaced(&self, hash: &str) {
        if let Some(f) = self.failed.lock().get_mut(hash) {
            f.awaiting = false;
        }
    }

    /// Forgets `hash`'s failures: its room emptied or it is no longer hosted.
    pub fn settled(&self, hash: &str) {
        self.failed.lock().remove(hash);
    }

    /// Whether a start would be taken now, without taking it.
    pub fn can_start(&self, now: Instant, retry: bool) -> bool {
        self.admit(&mut self.starts.lock(), now, retry)
    }

    /// Takes one start from the window, or refuses. A retry takes one while the window holds
    /// fewer than half the cap, or when no retry has started in it; a fresh start leaves the
    /// last slot to a retry while a failed scene awaits replacement and none has started.
    pub fn take_start(&self, now: Instant, retry: bool) -> Result<(), Refusal> {
        let mut starts = self.starts.lock();
        if !self.admit(&mut starts, now, retry) {
            return Err(Refusal::StartCap);
        }
        starts.push_back((now, retry));
        Ok(())
    }

    fn admit(&self, starts: &mut VecDeque<(Instant, bool)>, now: Instant, retry: bool) -> bool {
        while starts
            .front()
            .is_some_and(|(t, _)| now.saturating_duration_since(*t) >= self.window)
        {
            starts.pop_front();
        }
        let cap = usize::try_from(self.cap).unwrap_or(usize::MAX);
        let total = starts.len();
        let retried = starts.iter().any(|(_, r)| *r);
        if total >= cap {
            return false;
        }
        if retry {
            return !retried || total < (cap / 2).max(1);
        }
        let awaiting = self.failed.lock().values().any(|f| f.awaiting);
        !(awaiting && !retried && cap > 1 && total + 1 >= cap)
    }

    /// Gives back a start of that kind whose pod was not created.
    pub fn return_start(&self, retry: bool) {
        let mut starts = self.starts.lock();
        if let Some(i) = starts.iter().rposition(|(_, r)| *r == retry) {
            starts.remove(i);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guards(allowed: &str) -> Guards {
        Guards::new(
            allowed,
            "Dev.dcl.eth",
            6,
            Duration::from_secs(60),
            Duration::from_secs(60),
        )
    }

    #[test]
    fn realms_follow_the_allow_and_deny_lists() {
        let g = guards("boedo.dcl.eth,main");
        assert_eq!(g.realm("boedo.dcl.eth"), Ok(()));
        assert_eq!(g.realm("BOEDO"), Ok(()));
        assert_eq!(g.realm("main"), Ok(()));
        assert_eq!(g.realm("other.dcl.eth"), Err(Refusal::NotAllowed));
        let all = guards("*");
        assert_eq!(all.realm("other.dcl.eth"), Ok(()));
        assert_eq!(all.realm("dev"), Err(Refusal::Denied));
        assert_eq!(guards("").realm("main"), Err(Refusal::NotAllowed));
        // `main` is Genesis City only, never the world `main.dcl.eth`.
        let genesis = guards("main");
        assert_eq!(genesis.realm("main"), Ok(()));
        assert_eq!(genesis.realm("main.dcl.eth"), Err(Refusal::NotAllowed));
        assert_eq!(
            guards("main.dcl.eth").realm("main"),
            Err(Refusal::NotAllowed)
        );
        assert_eq!(guards("main.dcl.eth").realm("main.dcl.eth"), Ok(()));
    }

    #[test]
    fn six_starts_per_window() {
        let g = guards("*");
        let t0 = Instant::now();
        for _ in 0..6 {
            g.take_start(t0, false).unwrap();
        }
        assert_eq!(g.take_start(t0, false), Err(Refusal::StartCap));
        g.return_start(false);
        assert!(g.can_start(t0, false));
        assert_eq!(g.take_start(t0, false), Ok(()));
        assert_eq!(
            g.take_start(t0 + Duration::from_secs(59), false),
            Err(Refusal::StartCap)
        );
        assert_eq!(g.take_start(t0 + Duration::from_secs(60), false), Ok(()));
    }

    #[test]
    fn retries_take_at_most_half_the_window() {
        let g = guards("*");
        let t0 = Instant::now();
        for _ in 0..3 {
            g.take_start(t0, true).unwrap();
        }
        assert_eq!(g.take_start(t0, true), Err(Refusal::StartCap));
        for _ in 0..3 {
            g.take_start(t0, false).unwrap();
        }
        assert_eq!(g.take_start(t0, false), Err(Refusal::StartCap));
        let one = Guards::new("*", "", 1, Duration::from_secs(60), Duration::ZERO);
        assert_eq!(one.take_start(t0, true), Ok(()), "a cap of 1 still retries");
    }

    #[test]
    fn a_retry_always_gets_one_start_per_window() {
        let g = guards("*");
        let t0 = Instant::now();
        g.failed("broken", t0, true);
        // Steady fresh demand fills all but the last slot, which waits for the retry.
        for _ in 0..5 {
            g.take_start(t0, false).unwrap();
        }
        assert_eq!(g.take_start(t0, false), Err(Refusal::StartCap));
        assert_eq!(g.take_start(t0, true), Ok(()));
        // Replaced: fresh joins get the whole window again.
        g.replaced("broken");
        let t1 = t0 + Duration::from_secs(60);
        for _ in 0..6 {
            g.take_start(t1, false).unwrap();
        }
    }

    #[test]
    fn a_returned_start_is_one_of_its_kind() {
        let g = guards("*");
        let t0 = Instant::now();
        g.take_start(t0, true).unwrap();
        g.take_start(t0, false).unwrap();
        g.return_start(true);
        let kinds: Vec<bool> = g.starts.lock().iter().map(|(_, r)| *r).collect();
        assert_eq!(kinds, [false], "the fresh start stays");
    }

    #[test]
    fn the_pod_cap_refuses_at_the_limit() {
        let g = guards("*").with_max_pods(2);
        assert_eq!(g.pods(1), Ok(()));
        assert_eq!(g.pods(2), Err(Refusal::PodCap));
        assert_eq!(guards("*").pods(DEFAULT_MAX_SCENE_PODS - 1), Ok(()));
    }

    #[test]
    fn failures_are_recorded_until_the_room_settles() {
        let g = guards("*");
        let t0 = Instant::now();
        assert_eq!(g.failed("a", t0, true), 1);
        assert!(g.recovering("a") && g.failed_occupied("a"));
        assert!(!g.recovering("b"));
        assert_eq!(g.failed("a", t0 + Duration::from_secs(61), false), 2);
        assert!(!g.failed_occupied("a"));
        g.settled("a");
        assert!(!g.recovering("a"));
        assert_eq!(g.failed("a", t0, true), 1);
    }

    #[test]
    fn a_scene_over_the_parcel_cap_is_refused_and_cached() {
        let g = guards("*").with_max_parcels(8);
        assert_eq!(g.parcels("small", 8), Ok(()));
        assert!(!g.known_too_large("small"));
        assert_eq!(g.parcels("big", 9), Err(true));
        assert_eq!(g.parcels("big", 9), Err(false), "logged once");
        assert!(g.known_too_large("big"));
        assert_eq!(
            guards("*").parcels("x", DEFAULT_MAX_SCENE_PARCELS),
            Ok(()),
            "no realm charge"
        );
        assert!(
            guards("*")
                .parcels("x", DEFAULT_MAX_SCENE_PARCELS + 1)
                .is_err()
        );
    }

    #[test]
    fn a_scene_over_pulse_s_parcel_budget_is_hosted_when_the_cap_allows_it() {
        let square = 10_000;
        assert!(guards("*").parcels("square", square).is_err());
        let g = guards("*").with_max_parcels(square);
        assert_eq!(g.parcels("square", square), Ok(()));
        assert_eq!(g.parcels("larger", square + 1), Err(true));
    }

    #[test]
    fn the_verdict_cache_is_bounded() {
        let g = guards("*");
        for i in 0..=VERDICT_CACHE_MAX {
            g.remember_not_multiplayer(&format!("h{i}"));
        }
        assert!(!g.known_not_multiplayer("h0"));
        assert!(g.known_not_multiplayer("h1"));
        assert!(g.known_not_multiplayer(&format!("h{VERDICT_CACHE_MAX}")));
    }
}
