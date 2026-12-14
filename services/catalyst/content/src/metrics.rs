//! Content write, peer sync and history pruning metrics exposed by serve, under dcl-one's own
//! names. The families that keep a legacy content server series are in [`crate::series`].
use crate::{history_prune::*, sync::retry_failed::UNDECIDED_RECORDS};
use dcl_metrics::{CounterFamily, Descriptor, GaugeFamily, Unit};

pub(crate) const SPOOL_FAILURES: CounterFamily<1> = CounterFamily::new(
    "upload_spool_failures_total",
    "Upload spool failures by content route.",
    None,
    &["route"],
);
pub(crate) const REFUSED_BYTES: &str = "upload_budget_refused_received_bytes";
pub(crate) const SYNCED_SCENE_PARCELS_DIFFER: &str = "content_sync_scene_parcels_differ_total";

pub(crate) const OVERSIZED_POINTER_CHANGES: CounterFamily<0> = CounterFamily::new(
    "content_sync_oversized_pointer_changes_total",
    "Peer pointer changes rejected for exceeding a sync delta limit.",
    None,
    &[],
);
pub(crate) const MANIFEST_REJECTIONS: CounterFamily<1> = CounterFamily::new(
    "content_sync_manifest_rejections_total",
    "Peer content manifests rejected during parsing, by reason.",
    None,
    &["reason"],
);

pub(crate) const EVICTION_LOCK_TIMEOUTS: CounterFamily<1> = CounterFamily::new(
    "content_entity_eviction_lock_timeouts_total",
    "Entity-file evictions that kept the file because the store lock stayed busy, by eviction.",
    None,
    &["eviction"],
);

pub(crate) const HANDOFF_FALLBACKS: CounterFamily<1> = CounterFamily::new(
    "content_handoff_pin_fallbacks_total",
    "Blob requests that were not handed to the gateway or not served for want of a pin, by reason.",
    None,
    &["reason"],
);

pub(crate) const SYNC_HEARTBEAT: GaugeFamily<0> = GaugeFamily::new(
    "content_sync_last_heartbeat_timestamp_seconds",
    "Unix timestamp of the last content sync heartbeat persisted by this process.",
    Some(Unit::Seconds),
    &[],
);

pub(crate) const POINTER_CHANGES_HORIZON_LAG: GaugeFamily<0> = GaugeFamily::new(
    "content_pointer_changes_horizon_lag_seconds",
    "How far the last /pointer-changes read horizon trailed the database clock.",
    Some(Unit::Seconds),
    &[],
);

pub(crate) const DELETER_CHECKED: CounterFamily<1> = CounterFamily::new(
    "content_deleter_checked_total",
    "Deployment rows whose overwrite chains the deleter drain checked, by source (queue: the \
     deleter queue; older_rows: the one-time repair of the rows held before it).",
    None,
    &["source"],
);
pub(crate) const DELETER_SUPERSEDED: CounterFamily<1> = CounterFamily::new(
    "content_deleter_superseded_total",
    "Active deployment rows the deleter drain gave a deleter, by source (queue: a writer that \
     skipped the pointer locks left them active; older_rows: the old whole-table pass did).",
    None,
    &["source"],
);
pub(crate) const DELETER_PENDING: GaugeFamily<0> = GaugeFamily::new(
    "content_deleter_pending_rows",
    "Entries in the deleter queue, read by the process that drains it (NaN once it stops).",
    None,
    &[],
);
pub(crate) const DELETER_PENDING_AGE: GaugeFamily<0> = GaugeFamily::new(
    "content_deleter_pending_oldest_age_seconds",
    "Age of the deleter queue's oldest entry (0 when empty), read by the process that drains it \
     (NaN once it stops).",
    Some(Unit::Seconds),
    &[],
);

pub const FAMILIES: &[Descriptor] = &[
    SPOOL_FAILURES.descriptor,
    POINTER_CHANGES_HORIZON_LAG.descriptor,
    SYNC_HEARTBEAT.descriptor,
    OVERSIZED_POINTER_CHANGES.descriptor,
    MANIFEST_REJECTIONS.descriptor,
    EVICTION_LOCK_TIMEOUTS.descriptor,
    HANDOFF_FALLBACKS.descriptor,
    DELETER_CHECKED.descriptor,
    DELETER_SUPERSEDED.descriptor,
    DELETER_PENDING.descriptor,
    DELETER_PENDING_AGE.descriptor,
    Descriptor::summary(
        REFUSED_BYTES,
        "Payload bytes received before upload budget refusal.",
        Some(Unit::Bytes),
        &["route"],
    ),
    Descriptor::counter(
        SYNCED_SCENE_PARCELS_DIFFER,
        "Synced scenes with differing parcel sets.",
        None,
        &[],
    ),
    Descriptor::gauge(
        UNDECIDED_RECORDS,
        "Failed deployments awaiting a retry decision.",
        None,
        &[],
    ),
    Descriptor::counter(
        DEPLOYMENTS_PRUNED,
        "Deployment rows removed by history pruning.",
        None,
        &[],
    ),
    Descriptor::counter(
        CONTENT_FILES_PRUNED,
        "Content file rows removed by history pruning.",
        None,
        &[],
    ),
    Descriptor::counter(
        BLOBS_UNLINKED,
        "Blobs unlinked by history pruning.",
        None,
        &[],
    ),
    Descriptor::counter(
        BLOBS_KEPT,
        "Blobs retained during history pruning.",
        None,
        &[],
    ),
    Descriptor::counter(
        BLOB_FAILURES,
        "Failed blob operations during history pruning.",
        None,
        &[],
    ),
    Descriptor::counter(
        BYTES_FREED,
        "Bytes freed by history pruning.",
        Some(Unit::Bytes),
        &[],
    ),
];
