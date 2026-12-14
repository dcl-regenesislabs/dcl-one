//! The in-app scope profiler: a `tracing` layer that times Bevy's spans (`system`, `schedule`,
//! `node`) and the explorer's own, folded once a frame into [`ProfiledScopesTable`].
//!
//! The layer records nothing while the table is disabled: `on_new_span` keys a system span (two
//! allocations: the shared name and the span's extension) and nothing else, `on_enter` returns
//! on one atomic load, `on_exit` after popping the scope from this thread's stack if it is there.
//!
//! Self time excludes the child scopes entered on the same thread: each thread keeps a stack of
//! the scopes it has entered, and a scope's inclusive time is added to the one below it when it
//! exits. A schedule run on the main thread whose systems run on the task pool keeps their time
//! in its self time.

use common::sync::MutexExt;
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, LazyLock, Mutex, MutexGuard,
    },
    time::Duration,
};

use bevy::{
    log::{
        tracing::{
            field::{Field, Visit},
            span::{Attributes, Id},
            Metadata, Subscriber,
        },
        tracing_subscriber::{layer::Context, registry::LookupSpan, Layer},
    },
    platform::time::Instant,
    prelude::*,
};
use common::perf::{ProfiledScopeKind, ProfiledScopeSummary};

/// Frames the smoothed per-frame self time averages over.
const SMOOTHING_FRAMES: f32 = 60.0;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ProfiledScopeKey {
    kind: ProfiledScopeKind,
    name: ScopeName,
}

/// A scope's name: the span's static name, or its `name` field's value. Equal and hashed by
/// the text.
#[derive(Clone, Debug)]
enum ScopeName {
    Static(&'static str),
    Shared(Arc<str>),
}

impl ScopeName {
    fn as_str(&self) -> &str {
        match self {
            ScopeName::Static(name) => name,
            ScopeName::Shared(name) => name,
        }
    }
}

impl PartialEq for ScopeName {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for ScopeName {}

impl std::hash::Hash for ScopeName {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

impl From<&str> for ScopeName {
    fn from(name: &str) -> Self {
        ScopeName::Shared(name.into())
    }
}

/// One scope's calls within the frame being recorded.
#[derive(Default, Clone, Copy)]
struct ProfiledScopeFrameAccumulation {
    call_count: u32,
    self_time: Duration,
    inclusive_time: Duration,
    max_single_call: Duration,
}

impl ProfiledScopeFrameAccumulation {
    fn add(&mut self, other: &ProfiledScopeFrameAccumulation) {
        self.call_count += other.call_count;
        self.self_time += other.self_time;
        self.inclusive_time += other.inclusive_time;
        self.max_single_call = self.max_single_call.max(other.max_single_call);
    }
}

type FrameAccumulations = HashMap<ProfiledScopeKey, ProfiledScopeFrameAccumulation>;

/// What the layer and the table share.
struct ProfiledScopesShared {
    enabled: AtomicBool,
    /// Moves on every enable; a scope entered under an older one is not recorded.
    recording_epoch: AtomicU64,
    /// Every recording thread's slot; a thread adds its own on its first recorded exit.
    thread_frames: Mutex<Vec<Arc<ThreadFrameSlot>>>,
}

static PROFILED_SCOPES_SHARED: LazyLock<ProfiledScopesShared> =
    LazyLock::new(|| ProfiledScopesShared {
        enabled: AtomicBool::new(false),
        recording_epoch: AtomicU64::new(0),
        thread_frames: Mutex::new(Vec::new()),
    });

/// One recording thread's accumulation of the frame under way.
struct ThreadFrameSlot {
    frame: Mutex<FrameAccumulations>,
    /// Set as the thread ends. The next fold takes, or the next clear discards, what is left, and
    /// drops the slot.
    ended: AtomicBool,
}

/// This thread's slot, registered with the shared list.
struct ThreadFrame(Arc<ThreadFrameSlot>);

impl ThreadFrame {
    fn register() -> Self {
        let slot = Arc::new(ThreadFrameSlot {
            frame: Mutex::new(HashMap::new()),
            ended: AtomicBool::new(false),
        });
        lock_thread_frames().push(Arc::clone(&slot));
        Self(slot)
    }
}

impl Drop for ThreadFrame {
    fn drop(&mut self) {
        self.0.ended.store(true, Ordering::Release);
    }
}

thread_local! {
    static THREAD_FRAME: ThreadFrame = ThreadFrame::register();
}

fn lock_thread_frames() -> MutexGuard<'static, Vec<Arc<ThreadFrameSlot>>> {
    PROFILED_SCOPES_SHARED.thread_frames.lock_ignore_poison()
}

/// Serialises the tests that touch the process-wide recording state.
#[cfg(test)]
pub(crate) static SHARED_PROFILER_TEST_LOCK: Mutex<()> = Mutex::new(());

fn profiler_recording_enabled() -> bool {
    PROFILED_SCOPES_SHARED.enabled.load(Ordering::Relaxed)
}

/// Runs `record` on this thread's accumulation; nothing once the thread's locals are destroyed.
fn with_this_threads_frame(record: impl FnOnce(&mut FrameAccumulations)) {
    THREAD_FRAME
        .try_with(|frame| record(&mut frame.0.frame.lock_ignore_poison()))
        .ok();
}

/// Every thread's accumulation, merged and emptied. An ended thread's slot goes with its last
/// samples.
fn take_current_frame_accumulations() -> FrameAccumulations {
    let mut merged = FrameAccumulations::new();
    lock_thread_frames().retain(|slot| {
        // read before draining: a thread that has ended records nothing more
        let ended = slot.ended.load(Ordering::Acquire);
        for (key, accum) in slot.frame.lock_ignore_poison().drain() {
            merged.entry(key).or_default().add(&accum);
        }
        !ended
    });
    merged
}

fn clear_current_frame_accumulations() {
    lock_thread_frames().retain(|slot| {
        let ended = slot.ended.load(Ordering::Acquire);
        slot.frame.lock_ignore_poison().clear();
        !ended
    });
}

#[cfg(test)]
fn current_frame_accumulations_are_empty() -> bool {
    lock_thread_frames()
        .iter()
        .all(|slot| slot.frame.lock_ignore_poison().is_empty())
}

/// An entered scope on this thread.
struct EnteredProfiledScope {
    id: Id,
    key: ProfiledScopeKey,
    started: Instant,
    child_inclusive_time: Duration,
    recording_epoch: u64,
}

thread_local! {
    static ENTERED_SCOPE_STACK: RefCell<Vec<EnteredProfiledScope>> = const { RefCell::new(Vec::new()) };
}

/// The scope profiler's `tracing` layer.
pub fn profiled_scopes_layer() -> ProfiledScopesLayer {
    ProfiledScopesLayer
}

pub struct ProfiledScopesLayer;

fn classify_profiled_scope_kind(metadata: &Metadata<'_>) -> ProfiledScopeKind {
    match metadata.name() {
        "system" => ProfiledScopeKind::EcsSystem,
        "schedule" => ProfiledScopeKind::Schedule,
        "node" => ProfiledScopeKind::RenderGraphNode,
        _ if metadata.target().starts_with("bevy_") => ProfiledScopeKind::BevyInternal,
        _ => ProfiledScopeKind::ExplorerSpan,
    }
}

/// The span's `name` field, as Bevy records it: a string for systems and nodes, copied once
/// into the shared name; a `Debug` of the label for schedules.
#[derive(Default)]
struct SpanNameFieldVisitor(Option<Arc<str>>);

impl Visit for SpanNameFieldVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "name" {
            self.0 = Some(value.into());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "name" {
            self.0 = Some(format!("{value:?}").into());
        }
    }
}

impl<S> Layer<S> for ProfiledScopesLayer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let metadata = attrs.metadata();
        let kind = classify_profiled_scope_kind(metadata);
        // the spans keyed by their `name` field, read at creation: a system span whatever the
        // recording state, so one created before an enable has its key; a schedule or node
        // span, recreated every run, only while recording. The other kinds are keyed on enter
        // from their static name, at no allocation.
        let keyed_now = match kind {
            ProfiledScopeKind::EcsSystem => true,
            ProfiledScopeKind::Schedule | ProfiledScopeKind::RenderGraphNode => {
                profiler_recording_enabled()
            }
            ProfiledScopeKind::BevyInternal | ProfiledScopeKind::ExplorerSpan => false,
        };
        if !keyed_now {
            return;
        }
        let Some(span) = ctx.span(id) else {
            return;
        };
        let mut visitor = SpanNameFieldVisitor::default();
        attrs.record(&mut visitor);
        let name = visitor
            .0
            .map_or(ScopeName::Static(metadata.name()), ScopeName::Shared);
        span.extensions_mut()
            .insert(ProfiledScopeKey { kind, name });
    }

    fn on_enter(&self, id: &Id, ctx: Context<'_, S>) {
        if !profiler_recording_enabled() {
            return;
        }
        let Some(span) = ctx.span(id) else {
            return;
        };
        let key = match span.extensions().get::<ProfiledScopeKey>() {
            Some(key) => key.clone(),
            None => {
                let metadata = span.metadata();
                match classify_profiled_scope_kind(metadata) {
                    kind @ (ProfiledScopeKind::BevyInternal | ProfiledScopeKind::ExplorerSpan) => {
                        ProfiledScopeKey {
                            kind,
                            name: ScopeName::Static(metadata.name()),
                        }
                    }
                    // a schedule or node span created before the enable: keyed on its next
                    // creation
                    _ => return,
                }
            }
        };
        let entered = EnteredProfiledScope {
            id: id.clone(),
            key,
            started: Instant::now(),
            child_inclusive_time: Duration::ZERO,
            recording_epoch: PROFILED_SCOPES_SHARED
                .recording_epoch
                .load(Ordering::Relaxed),
        };
        // nothing once the thread's locals are destroyed
        ENTERED_SCOPE_STACK
            .try_with(|stack| stack.borrow_mut().push(entered))
            .ok();
    }

    /// Pops the scope even while recording is off, so no entry outlives its span; records it only
    /// when recording is on and was already on, without a disable, when the scope was entered.
    fn on_exit(&self, id: &Id, _: Context<'_, S>) {
        let popped = ENTERED_SCOPE_STACK
            .try_with(|stack| {
                let mut stack = stack.borrow_mut();
                if !stack.last().is_some_and(|top| top.id == *id) {
                    return None;
                }
                let entered = stack.pop()?;
                let inclusive = entered.started.elapsed();
                if let Some(parent) = stack.last_mut() {
                    parent.child_inclusive_time += inclusive;
                }
                Some((entered, inclusive))
            })
            .ok()
            .flatten();
        let Some((entered, inclusive)) = popped else {
            return;
        };
        if !profiler_recording_enabled()
            || entered.recording_epoch
                != PROFILED_SCOPES_SHARED
                    .recording_epoch
                    .load(Ordering::Relaxed)
        {
            return;
        }
        let self_time = inclusive.saturating_sub(entered.child_inclusive_time);
        with_this_threads_frame(|frame| {
            frame
                .entry(entered.key)
                .or_default()
                .add(&ProfiledScopeFrameAccumulation {
                    call_count: 1,
                    self_time,
                    inclusive_time: inclusive,
                    max_single_call: inclusive,
                });
        });
    }
}

/// What a scope's summary rows sort by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum ProfiledScopeSortMetric {
    SelfTime,
    InclusiveTime,
    MaxSingleCall,
    CallCount,
}

/// Every scope seen since the last reset, with its summary. Resource.
#[derive(Resource)]
pub struct ProfiledScopesTable {
    scope_summaries: HashMap<ProfiledScopeKey, ProfiledScopeSummary>,
}

impl ProfiledScopesTable {
    /// Disabled and empty: the table's initial state, not a default value of the type.
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self {
            scope_summaries: HashMap::new(),
        }
    }

    pub fn recording_enabled(&self) -> bool {
        profiler_recording_enabled()
    }

    /// Starts or stops the layer's recording; starting resets the table.
    pub fn set_recording_enabled(&mut self, enabled: bool) {
        if enabled && !self.recording_enabled() {
            self.reset();
            PROFILED_SCOPES_SHARED
                .recording_epoch
                .fetch_add(1, Ordering::Relaxed);
        }
        PROFILED_SCOPES_SHARED
            .enabled
            .store(enabled, Ordering::Relaxed);
    }

    /// Empties the table.
    pub fn reset(&mut self) {
        self.scope_summaries.clear();
        clear_current_frame_accumulations();
    }

    /// The `count` scopes with the most of `sort`, highest first.
    pub fn top_scope_summaries(
        &self,
        count: usize,
        sort: ProfiledScopeSortMetric,
    ) -> Vec<ProfiledScopeSummary> {
        let mut rows: Vec<ProfiledScopeSummary> = self.scope_summaries.values().cloned().collect();
        rows.sort_by(|a, b| {
            let metric = |row: &ProfiledScopeSummary| match sort {
                ProfiledScopeSortMetric::SelfTime => row.self_time_ms,
                ProfiledScopeSortMetric::InclusiveTime => row.inclusive_time_ms,
                ProfiledScopeSortMetric::MaxSingleCall => row.max_single_call_ms,
                ProfiledScopeSortMetric::CallCount => row.call_count as f32,
            };
            metric(b)
                .total_cmp(&metric(a))
                .then_with(|| a.scope_name.cmp(&b.scope_name))
        });
        rows.truncate(count);
        rows
    }

    /// Adds one frame's accumulation to every row and moves the smoothed per-frame self times.
    fn fold_frame_accumulations(
        &mut self,
        frame: HashMap<ProfiledScopeKey, ProfiledScopeFrameAccumulation>,
    ) {
        let alpha = 2.0 / (SMOOTHING_FRAMES + 1.0);
        for row in self.scope_summaries.values_mut() {
            row.smoothed_self_time_per_frame_ms *= 1.0 - alpha;
        }
        let ms = |duration: Duration| duration.as_secs_f32() * 1000.0;
        for (key, accum) in &frame {
            let row =
                self.scope_summaries
                    .entry(key.clone())
                    .or_insert_with(|| ProfiledScopeSummary {
                        scope_name: key.name.as_str().to_owned(),
                        scope_kind: key.kind,
                        call_count: 0,
                        self_time_ms: 0.0,
                        inclusive_time_ms: 0.0,
                        max_single_call_ms: 0.0,
                        smoothed_self_time_per_frame_ms: 0.0,
                    });
            row.call_count += accum.call_count;
            row.self_time_ms += ms(accum.self_time);
            row.inclusive_time_ms += ms(accum.inclusive_time);
            row.max_single_call_ms = row.max_single_call_ms.max(ms(accum.max_single_call));
            row.smoothed_self_time_per_frame_ms += alpha * ms(accum.self_time);
        }
    }
}

/// Folds the frame's recording into the table.
pub fn fold_profiled_scopes_system(mut table: ResMut<ProfiledScopesTable>) {
    if !profiler_recording_enabled() {
        return;
    }
    let frame = take_current_frame_accumulations();
    if !frame.is_empty() {
        table.fold_frame_accumulations(frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(kind: ProfiledScopeKind, name: &str) -> ProfiledScopeKey {
        ProfiledScopeKey {
            kind,
            name: name.into(),
        }
    }

    #[test]
    fn a_fold_sums_calls_and_keeps_the_longest_call() {
        let mut table = ProfiledScopesTable::new();
        let system = key(ProfiledScopeKind::EcsSystem, "a::system");
        let frame = |self_ms: u64, max_ms: u64| {
            HashMap::from([(
                system.clone(),
                ProfiledScopeFrameAccumulation {
                    call_count: 2,
                    self_time: Duration::from_millis(self_ms),
                    inclusive_time: Duration::from_millis(self_ms + 1),
                    max_single_call: Duration::from_millis(max_ms),
                },
            )])
        };
        table.fold_frame_accumulations(frame(4, 3));
        table.fold_frame_accumulations(frame(2, 1));
        let rows = table.top_scope_summaries(10, ProfiledScopeSortMetric::SelfTime);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].scope_name, "a::system");
        assert_eq!(rows[0].scope_kind, ProfiledScopeKind::EcsSystem);
        assert_eq!(rows[0].call_count, 4);
        assert_eq!(rows[0].self_time_ms, 6.0);
        assert_eq!(rows[0].inclusive_time_ms, 8.0);
        assert_eq!(rows[0].max_single_call_ms, 3.0);
        assert!(rows[0].smoothed_self_time_per_frame_ms > 0.0);
    }

    #[test]
    fn top_sorts_by_the_chosen_metric_and_truncates() {
        let mut table = ProfiledScopesTable::new();
        let accum = |call_count, self_ms, max_ms| ProfiledScopeFrameAccumulation {
            call_count,
            self_time: Duration::from_millis(self_ms),
            inclusive_time: Duration::from_millis(self_ms),
            max_single_call: Duration::from_millis(max_ms),
        };
        table.fold_frame_accumulations(HashMap::from([
            (key(ProfiledScopeKind::EcsSystem, "slow"), accum(2, 9, 9)),
            (key(ProfiledScopeKind::EcsSystem, "busy"), accum(50, 5, 2)),
            (key(ProfiledScopeKind::Schedule, "Update"), accum(1, 1, 1)),
        ]));
        let names = |sort| {
            table
                .top_scope_summaries(2, sort)
                .into_iter()
                .map(|row| row.scope_name)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(ProfiledScopeSortMetric::SelfTime), ["slow", "busy"]);
        assert_eq!(names(ProfiledScopeSortMetric::CallCount), ["busy", "slow"]);
        assert_eq!(
            names(ProfiledScopeSortMetric::MaxSingleCall),
            ["slow", "busy"]
        );
    }

    /// The layer on a registry: nested spans entered on one thread give the parent its self time
    /// without the child's, and a disabled layer records nothing.
    #[test]
    fn self_time_excludes_the_children_and_a_disabled_layer_records_nothing() {
        use bevy::log::tracing::{info_span, subscriber::with_default};
        use bevy::log::tracing_subscriber::{layer::SubscriberExt, registry};

        let _shared = SHARED_PROFILER_TEST_LOCK.lock_ignore_poison();
        let subscriber = registry().with(profiled_scopes_layer());
        let mut table = ProfiledScopesTable::new();
        with_default(subscriber, || {
            // disabled: nothing recorded
            {
                let _outer = info_span!("outer").entered();
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(current_frame_accumulations_are_empty());

            table.set_recording_enabled(true);
            {
                let _outer = info_span!("outer").entered();
                {
                    let _inner = info_span!("system", name = "the_system").entered();
                    std::thread::sleep(Duration::from_millis(5));
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            table.set_recording_enabled(false);
        });
        table.fold_frame_accumulations(take_current_frame_accumulations());
        let rows = table.top_scope_summaries(10, ProfiledScopeSortMetric::InclusiveTime);
        assert_eq!(rows.len(), 2, "{rows:?}");
        let outer = rows.iter().find(|row| row.scope_name == "outer").unwrap();
        let inner = rows
            .iter()
            .find(|row| row.scope_name == "the_system")
            .unwrap();
        assert_eq!(outer.scope_kind, ProfiledScopeKind::ExplorerSpan);
        assert_eq!(inner.scope_kind, ProfiledScopeKind::EcsSystem);
        assert!(inner.self_time_ms >= 5.0, "{inner:?}");
        assert!(
            outer.inclusive_time_ms >= inner.inclusive_time_ms,
            "{outer:?}"
        );
        assert!(
            outer.self_time_ms < inner.self_time_ms,
            "{outer:?} {inner:?}"
        );

        // a scope open across a disable is popped at its exit and never recorded, also when
        // recording is back on by then
        let subscriber = registry().with(profiled_scopes_layer());
        with_default(subscriber, || {
            table.set_recording_enabled(true);
            let exited_while_off = info_span!("exited_while_off").entered();
            let exited_after_reenable = info_span!("exited_after_reenable").entered();
            table.set_recording_enabled(false);
            table.set_recording_enabled(true);
            drop(exited_after_reenable);
            table.set_recording_enabled(false);
            drop(exited_while_off);
        });
        assert!(ENTERED_SCOPE_STACK.with(|stack| stack.borrow().is_empty()));
        table.fold_frame_accumulations(take_current_frame_accumulations());
        let rows = table.top_scope_summaries(10, ProfiledScopeSortMetric::SelfTime);
        assert!(rows.is_empty(), "{rows:?}");
    }

    /// A span that is not a system, schedule or node is one row however its `name` field varies.
    #[test]
    fn only_bevys_system_schedule_and_node_spans_are_keyed_by_their_name_field() {
        use bevy::log::tracing::{info_span, subscriber::with_default};
        use bevy::log::tracing_subscriber::{layer::SubscriberExt, registry};

        let _shared = SHARED_PROFILER_TEST_LOCK.lock_ignore_poison();
        let subscriber = registry().with(profiled_scopes_layer());
        let mut table = ProfiledScopesTable::new();
        with_default(subscriber, || {
            table.set_recording_enabled(true);
            for file_name in ["a.glb", "b.glb"] {
                let _span = info_span!("generate_tangents", name = file_name).entered();
            }
            for node_name in ["main_pass", "ui_pass"] {
                let _span = info_span!("node", name = node_name).entered();
            }
            table.set_recording_enabled(false);
        });
        table.fold_frame_accumulations(take_current_frame_accumulations());
        let mut rows = table.top_scope_summaries(10, ProfiledScopeSortMetric::CallCount);
        rows.sort_by(|a, b| a.scope_name.cmp(&b.scope_name));
        let keys: Vec<(&str, u32)> = rows
            .iter()
            .map(|row| (row.scope_name.as_str(), row.call_count))
            .collect();
        assert_eq!(
            keys,
            [("generate_tangents", 2), ("main_pass", 1), ("ui_pass", 1)]
        );
    }

    /// A thread that ends between folds is folded once and its slot goes with its samples; one
    /// that ends before a reset leaves nothing behind.
    #[test]
    fn an_ended_threads_samples_are_folded_once_and_its_slot_dropped() {
        use bevy::log::tracing::{info_span, subscriber::with_default};
        use bevy::log::tracing_subscriber::{layer::SubscriberExt, registry};

        let _shared = SHARED_PROFILER_TEST_LOCK.lock_ignore_poison();
        // Other tests' threads end at their own pace, so this follows its own thread's slot.
        let record_on_a_thread = || {
            std::thread::spawn(|| {
                with_default(registry().with(profiled_scopes_layer()), || {
                    let _span = info_span!("on_an_ended_thread").entered();
                });
                THREAD_FRAME.with(|frame| Arc::clone(&frame.0))
            })
            .join()
            .unwrap()
        };
        let listed = |slot: &Arc<ThreadFrameSlot>| {
            lock_thread_frames()
                .iter()
                .any(|listed| Arc::ptr_eq(listed, slot))
        };
        let mut table = ProfiledScopesTable::new();
        table.set_recording_enabled(true);

        let slot = record_on_a_thread();
        assert!(slot.ended.load(Ordering::Acquire));
        assert!(listed(&slot));
        table.fold_frame_accumulations(take_current_frame_accumulations());
        assert!(!listed(&slot));
        let rows = table.top_scope_summaries(10, ProfiledScopeSortMetric::CallCount);
        let calls: Vec<(&str, u32)> = rows
            .iter()
            .map(|row| (row.scope_name.as_str(), row.call_count))
            .collect();
        assert_eq!(calls, [("on_an_ended_thread", 1)]);
        assert!(current_frame_accumulations_are_empty());

        let slot = record_on_a_thread();
        table.reset();
        assert!(!listed(&slot));
        assert!(current_frame_accumulations_are_empty());
        table.set_recording_enabled(false);
    }
}
