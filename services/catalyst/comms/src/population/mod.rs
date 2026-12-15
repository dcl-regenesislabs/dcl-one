//! The population view: one in-process answer to "who is online, and where".
//!
//! The statistics reader (`stats::Reader`) owns the single subscription to Pulse's
//! snapshot stream and feeds this view; the view never subscribes on its own. It holds
//! the members Pulse published, indexed by wallet, by realm and by `(realm, parcel)`,
//! and says how current they are.
//!
//! Pulse treats realms as opaque strings. The classification into the Genesis realm, a
//! World or "other" lives here and only here:
//!
//! - **Genesis** is this node's `REALM_NAME`, matched exactly.
//! - **A World** is a realm name ending in `.eth` (any case), or a bare name that is the
//!   label of a `.dcl.eth` World (`WORLDS_REALM_NAME_STRIP_ENS` advertises Worlds that
//!   way). Its identity is the lower-cased World name with the `.dcl.eth` suffix, so
//!   `Foo`, `foo.dcl.eth` and `FOO.DCL.ETH` are one World.
//! - **Other** is everything else, a name with surrounding whitespace included (Pulse keeps
//!   one grid per exact realm string, so names are never trimmed): a preview realm, a custom realm, a name that is no
//!   World name. Such a member counts in [`Population::total`] and in no place.
//!
//! Collision rule: Genesis wins. A World whose stripped name equals the Genesis realm
//! name (a World named `main` on a node whose `REALM_NAME` is `main`) is
//! indistinguishable from Genesis on the wire, so its members count as Genesis. Its
//! `.dcl.eth` spelling stays a World. A bare spelling that differs from the Genesis name
//! only by case is neither: it is classified as other, because Pulse keeps one spatial
//! grid per exact realm string.
//!
//! Each update builds a new immutable [`Population`] and swaps it in, so a read sees one
//! state: indexes, receipt time and gap flag agree. A checkpoint where nobody changed place
//! shares the realm and parcel indexes with the state before it; a member change copies them.
//!
//! Only [`View::read`] gives one consistent state. The per-field getters on [`View`] each read
//! the current state on their own, so two of them can answer from different states; a consumer
//! that combines facts takes one [`Population`] and asks it everything.
use crate::protocol::bus::statistics::{Member, Snapshot};
use crate::world_identity::{WorldName, bare_world, is_world_realm_name};
use parking_lot::{Mutex, RwLock};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod metrics;
#[cfg(test)]
mod tests;

/// An update applied within this long, with no open gap, is [`State::Fresh`]. Pulse
/// publishes a checkpoint every 5 s, so this is two checkpoint intervals: the smallest
/// bound a quiet, healthy stream always meets.
pub const FRESH_WITHIN: Duration = Duration::from_secs(10);
/// The last update is still served, flagged [`State::Stale`], while it is at most this
/// old (or while a gap is open and it is not older). Past it the view is
/// [`State::Unavailable`].
pub const STALE_WITHIN: Duration = Duration::from_secs(30);

/// How current the view is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// An update was applied within [`FRESH_WITHIN`] and no gap is open.
    Fresh,
    /// A gap is open (changes were missed; the next snapshot repairs it), or the last
    /// update is older than [`FRESH_WITHIN`] and at most [`STALE_WITHIN`] old.
    Stale,
    /// Nothing was received yet, or the last update is older than [`STALE_WITHIN`].
    /// Consumers answer "unknown", never zero.
    Unavailable,
}
impl State {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::Stale => "stale",
            Self::Unavailable => "unavailable",
        }
    }
}

/// A place members stand in: the Genesis realm or one World.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Realm {
    Genesis,
    /// The lower-cased World name, always with its suffix (`foo.dcl.eth`, `foo.eth`).
    World(String),
}
impl Realm {
    /// The World a name typed or sent by a caller stands for on a node whose Genesis realm is
    /// `genesis`: `foo`, `Foo.dcl.eth` and `foo.dcl.eth` are one World. `None` when the name is
    /// no World there: a bare `.eth`, a shared realm name (`main`, a preview realm, the node's
    /// own realm), anything that is not the label of a DCL NAME, and the Genesis realm itself.
    ///
    /// This is [`classify`] on the trimmed name, so a caller can only name a place members can
    /// be counted in: a World named like the Genesis realm is reachable only by its `.dcl.eth`
    /// spelling (see the module documentation). Surrounding whitespace is dropped here because
    /// the name is typed; the names members publish are never trimmed.
    pub fn world(name: &str, genesis: &str) -> Option<Self> {
        match classify(name.trim(), genesis)? {
            world @ Self::World(_) => Some(world),
            Self::Genesis => None,
        }
    }
}

/// Which place a realm string stands for on a node whose Genesis realm is `genesis`;
/// `None` for "other". See the module documentation for the rules.
pub fn classify(raw: &str, genesis: &str) -> Option<Realm> {
    if raw == genesis {
        return Some(Realm::Genesis);
    }
    // Pulse keeps one spatial grid per exact realm string, so a name is never trimmed:
    // one with surrounding whitespace is a realm of its own, and "other".
    if raw != raw.trim() {
        return None;
    }
    if is_world_realm_name(raw) {
        // A bare `.eth` names no World, as in `Realm::world`.
        return WorldName::parse(raw)
            .ok()
            .filter(|_| !raw.eq_ignore_ascii_case(".eth"))
            .map(|world| Realm::World(world.key().to_string()));
    }
    // `bare_world` refuses the shared realm names (`main`, previews, the node's realm,
    // compared without case), so those never become Worlds. A bare name must also be
    // the shape of a DCL NAME's label; a custom realm name like `my-realm` is not.
    bare_world(raw, genesis)
        .filter(WorldName::is_dcl_world_name)
        .map(|world| Realm::World(world.key().to_string()))
}

/// The first record of each wallet, in order, as the statistics reader keeps them.
fn first_per_wallet(members: &[Member]) -> Vec<&Member> {
    let mut seen = HashSet::with_capacity(members.len());
    members
        .iter()
        .filter(|member| seen.insert(&member.wallet))
        .collect()
}

/// The monotonic clock the view reads, injectable so tests need no sleeps.
pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;
}
/// The process clock.
pub struct SystemClock;
impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

#[derive(Clone, Default)]
struct RealmEntry {
    count: usize,
    parcels: HashMap<(i32, i32), HashSet<Arc<str>>>,
}

/// The member indexes. Shared between states until a member change copies them.
#[derive(Clone, Default)]
struct Index {
    by_wallet: HashMap<Arc<str>, Member>,
    /// Shared between a checkpoint and the state before it when no member changed place.
    realms: Arc<HashMap<Realm, RealmEntry>>,
    genesis: usize,
    world: usize,
    /// Members that have stated no realm.
    none: usize,
}
impl Index {
    /// `members` holds one record per wallet (see [`first_per_wallet`]).
    fn build(members: &[&Member], genesis: &str) -> Self {
        let mut index = Self {
            by_wallet: HashMap::with_capacity(members.len()),
            ..Self::default()
        };
        for member in members {
            index.insert((*member).clone(), genesis);
        }
        index
    }
    fn insert(&mut self, member: Member, genesis: &str) {
        if member.realm.is_none() {
            self.none += 1;
        }
        if let Some(realm) = member.realm.as_deref().and_then(|r| classify(r, genesis)) {
            match realm {
                Realm::Genesis => self.genesis += 1,
                Realm::World(_) => self.world += 1,
            }
            let entry = Arc::make_mut(&mut self.realms).entry(realm).or_default();
            entry.count += 1;
            if let Some(parcel) = member.parcel {
                entry
                    .parcels
                    .entry(parcel)
                    .or_default()
                    .insert(member.wallet.clone());
            }
        }
        self.by_wallet.insert(member.wallet.clone(), member);
    }
    fn remove(&mut self, wallet: &str, genesis: &str) {
        let Some(member) = self.by_wallet.remove(wallet) else {
            return;
        };
        if member.realm.is_none() {
            self.none -= 1;
        }
        let Some(realm) = member.realm.as_deref().and_then(|r| classify(r, genesis)) else {
            return;
        };
        match realm {
            Realm::Genesis => self.genesis -= 1,
            Realm::World(_) => self.world -= 1,
        }
        let realms = Arc::make_mut(&mut self.realms);
        let Some(entry) = realms.get_mut(&realm) else {
            return;
        };
        entry.count -= 1;
        if let Some(parcel) = member.parcel
            && let Some(wallets) = entry.parcels.get_mut(&parcel)
        {
            wallets.remove(wallet);
            if wallets.is_empty() {
                entry.parcels.remove(&parcel);
            }
        }
        if entry.count == 0 {
            realms.remove(&realm);
        }
    }
}

/// One consistent state of the view. Immutable: take it once and ask it several things
/// to get answers that agree with each other.
#[derive(Clone)]
pub struct Population {
    index: Arc<Index>,
    genesis: Arc<str>,
    /// Pulse's wall clock when the members were taken; zero before any.
    taken_at_ms: i64,
    /// Local receipt time of the last applied update.
    received: Option<Instant>,
    gap: bool,
    clock: Arc<dyn Clock>,
}
impl Population {
    /// Distinct wallets with a live native Pulse session, in any realm.
    pub fn total(&self) -> usize {
        self.index.by_wallet.len()
    }
    pub fn members(&self) -> impl Iterator<Item = &Member> {
        self.index.by_wallet.values()
    }
    /// Members in a place, whether or not they have a parcel.
    pub fn realm_count(&self, realm: &Realm) -> usize {
        self.index.realms.get(realm).map_or(0, |entry| entry.count)
    }
    /// Members per occupied parcel of a place, in no particular order.
    pub fn parcel_counts(&self, realm: &Realm) -> Vec<((i32, i32), usize)> {
        self.index.realms.get(realm).map_or_else(Vec::new, |entry| {
            entry
                .parcels
                .iter()
                .map(|(parcel, wallets)| (*parcel, wallets.len()))
                .collect()
        })
    }
    /// The wallets standing on any of `parcels` in a place, sorted, each once.
    pub fn wallets_in(&self, realm: &Realm, parcels: &[(i32, i32)]) -> Vec<String> {
        let Some(entry) = self.index.realms.get(realm) else {
            return Vec::new();
        };
        let mut wallets: Vec<String> = parcels
            .iter()
            .collect::<HashSet<_>>()
            .into_iter()
            .filter_map(|parcel| entry.parcels.get(parcel))
            .flatten()
            .map(|wallet| wallet.to_string())
            .collect();
        wallets.sort_unstable();
        wallets
    }
    pub fn member(&self, wallet: &str) -> Option<&Member> {
        self.index.by_wallet.get(wallet)
    }
    /// Pulse's wall clock, in milliseconds, when the members were taken.
    pub fn as_of(&self) -> i64 {
        self.taken_at_ms
    }
    /// Time since the last applied update, by this process's clock; `None` before any.
    pub fn received_age(&self) -> Option<Duration> {
        self.received
            .map(|at| self.clock.now().saturating_duration_since(at))
    }
    /// Whether changes were missed and the next snapshot has not repaired them yet.
    pub fn gap(&self) -> bool {
        self.gap
    }
    pub fn state(&self) -> State {
        let Some(age) = self.received_age() else {
            return State::Unavailable;
        };
        // Age decides first: a gap normally heals within one checkpoint, so one that
        // outlives the stale window means the stream is gone.
        if age > STALE_WITHIN {
            State::Unavailable
        } else if self.gap || age > FRESH_WITHIN {
            State::Stale
        } else {
            State::Fresh
        }
    }
    /// The Genesis realm name this state was classified with.
    pub fn genesis_realm(&self) -> &str {
        &self.genesis
    }
}

/// The swappable holder of the current [`Population`].
pub struct View {
    current: RwLock<Arc<Population>>,
    /// Serialises writers (the reader's handler and `set_genesis_realm`).
    writer: Mutex<()>,
}
impl Default for View {
    fn default() -> Self {
        Self::new(crate::world_identity::GENESIS_CITY_REALM)
    }
}
impl View {
    pub fn new(genesis_realm: &str) -> Self {
        Self::with_clock(genesis_realm, Arc::new(SystemClock))
    }
    pub fn with_clock(genesis_realm: &str, clock: Arc<dyn Clock>) -> Self {
        let current = Population {
            index: Arc::default(),
            genesis: genesis_realm.into(),
            taken_at_ms: 0,
            received: None,
            gap: false,
            clock,
        };
        Self {
            current: RwLock::new(Arc::new(current)),
            writer: Mutex::new(()),
        }
    }
    /// The current state. Cheap: one `Arc` clone. Take it once and ask it everything the
    /// answer needs: it is the only way to get facts that agree with each other.
    pub fn read(&self) -> Arc<Population> {
        self.current.read().clone()
    }
    /// Reads the current state on its own: a second getter may see a newer one. Use
    /// [`View::read`] when an answer combines several facts.
    pub fn total(&self) -> usize {
        self.read().total()
    }
    /// Reads the current state on its own: a second getter may see a newer one. Use
    /// [`View::read`] when an answer combines several facts.
    pub fn realm_count(&self, realm: &Realm) -> usize {
        self.read().realm_count(realm)
    }
    /// Reads the current state on its own: a second getter may see a newer one. Use
    /// [`View::read`] when an answer combines several facts.
    pub fn parcel_counts(&self, realm: &Realm) -> Vec<((i32, i32), usize)> {
        self.read().parcel_counts(realm)
    }
    /// Reads the current state on its own: a second getter may see a newer one. Use
    /// [`View::read`] when an answer combines several facts.
    pub fn wallets_in(&self, realm: &Realm, parcels: &[(i32, i32)]) -> Vec<String> {
        self.read().wallets_in(realm, parcels)
    }
    /// Reads the current state on its own: a second getter may see a newer one. Use
    /// [`View::read`] when an answer combines several facts.
    pub fn member(&self, wallet: &str) -> Option<Member> {
        self.read().member(wallet).cloned()
    }
    /// Reads the current state on its own: a second getter may see a newer one. Use
    /// [`View::read`] when an answer combines several facts.
    pub fn as_of(&self) -> i64 {
        self.read().as_of()
    }
    /// Reads the current state on its own: a second getter may see a newer one. Use
    /// [`View::read`] when an answer combines several facts.
    pub fn received_age(&self) -> Option<Duration> {
        self.read().received_age()
    }
    /// Reads the current state on its own: a second getter may see a newer one. Use
    /// [`View::read`] when an answer combines several facts.
    pub fn state(&self) -> State {
        self.read().state()
    }

    /// Sets the Genesis realm name (this node's `REALM_NAME`) and reclassifies what is
    /// held. `serve` calls it once at startup, after the reader has subscribed with the default
    /// name, so what arrived in between is reclassified here. It is safe at any time: it swaps in
    /// a reclassified state like any other update (and does nothing for an unchanged name).
    pub fn set_genesis_realm(&self, genesis_realm: &str) {
        let _writer = self.writer.lock();
        let previous = self.read();
        if &*previous.genesis == genesis_realm {
            return;
        }
        let members: Vec<&Member> = previous.index.by_wallet.values().collect();
        let next = Population {
            index: Arc::new(Index::build(&members, genesis_realm)),
            genesis: genesis_realm.into(),
            ..(*previous).clone()
        };
        *self.current.write() = Arc::new(next);
    }

    /// A complete snapshot received at `now` replaces everything and closes any gap. When no
    /// member changed realm or parcel, the realm and parcel indexes are reused. For a wallet
    /// listed twice the first record counts here and in the reader's `member_indexes`; the
    /// reader's `snapshot().members` keeps the records as Pulse sent them.
    pub(crate) fn replace(&self, snapshot: &Snapshot, now: Instant) {
        let _writer = self.writer.lock();
        let previous = self.read();
        let genesis = previous.genesis.clone();
        // Pulse repeats a checkpoint every few seconds with fresh positions and times, but
        // the places members stand in rarely change. When every wallet is still in the
        // same realm and parcel, only the wallet table is rebuilt and the realm and
        // parcel indexes stay shared. A snapshot holds one record per wallet, so equal
        // size and every wallet present with the same place is the same placement.
        let members = first_per_wallet(&snapshot.members);
        let same_places = previous.index.by_wallet.len() == members.len()
            && members.iter().all(|member| {
                previous
                    .index
                    .by_wallet
                    .get(&member.wallet)
                    .is_some_and(|held| held.realm == member.realm && held.parcel == member.parcel)
            });
        let index = if same_places {
            Arc::new(Index {
                by_wallet: members
                    .iter()
                    .map(|member| (member.wallet.clone(), (*member).clone()))
                    .collect(),
                realms: previous.index.realms.clone(),
                genesis: previous.index.genesis,
                world: previous.index.world,
                none: previous.index.none,
            })
        } else {
            // Only a full rebuild is timed: the fast path above is not the cost the series
            // watches.
            let started = Instant::now();
            let index = Arc::new(Index::build(&members, &genesis));
            metrics::rebuild_seconds(started.elapsed());
            index
        };
        let next = Population {
            index,
            genesis,
            taken_at_ms: snapshot.taken_at_ms,
            received: Some(now),
            gap: false,
            clock: previous.clock.clone(),
        };
        *self.current.write() = Arc::new(next);
    }

    /// A member change received at `now`: removals first, then upserts, as the reader applies
    /// them.
    pub(crate) fn apply_members(
        &self,
        taken_at_ms: i64,
        upserts: &[Member],
        removes: &[String],
        now: Instant,
    ) {
        let _writer = self.writer.lock();
        // `previous` outlives the swap below, so the old state is freed after the write lock
        // is released, not while readers wait on it.
        let previous = self.read();
        let mut next = (*previous).clone();
        let genesis = next.genesis.clone();
        // Always copies the indexes: `previous` and the current state still hold them, so a
        // writer never mutates what a reader may be looking at.
        let index = Arc::make_mut(&mut next.index);
        for wallet in removes {
            index.remove(wallet, &genesis);
        }
        for member in upserts {
            index.remove(&member.wallet, &genesis);
            index.insert(member.clone(), &genesis);
        }
        next.taken_at_ms = taken_at_ms;
        next.received = Some(now);
        *self.current.write() = Arc::new(next);
    }

    /// Another applied change (islands, discovery) received at `now`: the stream is alive.
    pub(crate) fn touch(&self, now: Instant) {
        let _writer = self.writer.lock();
        let previous = self.read();
        let mut next = (*previous).clone();
        next.received = Some(now);
        *self.current.write() = Arc::new(next);
    }

    /// Changes were missed. Counts once per gap, not per ignored change.
    pub(crate) fn open_gap(&self) {
        let _writer = self.writer.lock();
        let previous = self.read();
        let mut next = (*previous).clone();
        if next.gap {
            return;
        }
        next.gap = true;
        metrics::gap_opened();
        *self.current.write() = Arc::new(next);
    }

    /// Publishes the gauges for the current state; the reader calls it every second.
    pub(crate) fn publish_metrics(&self) {
        metrics::publish(&self.read());
    }
}
