//! Pulse server metrics over the `metrics` facade (exporter-agnostic; a no-op recorder when
//! none is installed, so these are safe to call from tests).
//!
//! Series carry the `pulse_` prefix, not upstream's `dcl_`; keep every new one on it so a single
//! exposition never needs two prefixes on one dashboard.

mod declarations;
pub use declarations::FAMILIES;

use std::{net::SocketAddr, time::Duration};

#[cfg(test)]
use crate::metrics::prometheus_builder;
use dcl_metrics::{counter, gauge, histogram};

pub const DEFAULT_METRICS_BIND: &str = "127.0.0.1:5005";

/// Renders what `f` recorded through a recorder local to this thread, so a series can be asserted
/// without installing a global one.
#[cfg(test)]
pub(crate) fn render_recorded<T>(f: impl FnOnce() -> T) -> String {
    let recorder = prometheus_builder()
        .expect("prometheus builder")
        .build_recorder();
    let handle = recorder.handle();
    dcl_metrics::with_local_recorder(&recorder, f);
    handle.render()
}

pub fn metrics_bind_from_env() -> anyhow::Result<SocketAddr> {
    let raw =
        std::env::var("PULSE_METRICS_BIND").unwrap_or_else(|_| DEFAULT_METRICS_BIND.to_string());
    raw.parse()
        .map_err(|e| anyhow::anyhow!("PULSE_METRICS_BIND `{raw}`: {e}"))
}

const CONNECTED: &str = "pulse_scene_listener_connected";
const FORBIDDEN_DROPPED: &str = "pulse_scene_listener_forbidden_messages_dropped_total";
const VISIBLE_SUBJECTS: &str = "pulse_scene_listener_visible_subjects";
const PARCELS: &str = "pulse_scene_listener_parcels";
const AOI_CLIPPED: &str = "pulse_scene_listener_aoi_clipped_total";
const RESYNC_SEQ_GAP: &str = "pulse_resync_seq_gap";
const HANDSHAKES: &str = "pulse_handshakes_total";
const AVATAR_ADMISSIONS: &str = "pulse_avatar_admissions_total";
pub(crate) const ENET_SOCKET_ERRORS: &str = "pulse_enet_socket_errors_total";

pub(crate) const SIMULATION_TICK_DURATION: &str = "pulse_simulation_tick_duration_seconds";
pub(crate) const SIMULATION_TICK_DELAY: &str = "pulse_simulation_tick_delay_seconds";
pub(crate) const SIMULATION_TICK_TIMING_BUCKETS: [f64; 13] = [
    0.001, 0.0025, 0.005, 0.01, 0.02, 0.04, 0.05, 0.075, 0.1, 0.2, 0.5, 1.0, 5.0,
];

const CLUSTER_COUNT: &str = "pulse_clusters";
const CLUSTER_PASSES: &str = "pulse_cluster_passes_total";
const CLUSTER_PASS_DURATION_US: &str = "pulse_cluster_pass_duration_us_total";
const CLUSTER_REASSIGNMENTS: &str = "pulse_cluster_reassignments_total";
const CLUSTER_TAKEOVERS: &str = "pulse_cluster_takeovers_total";
const CLUSTER_LOOKUPS: &str = "pulse_cluster_lookups_total";
const CLUSTER_LOOKUP_REPLIES: &str = "pulse_cluster_lookup_submitted_total";
const CLUSTER_PEERS: &str = "pulse_cluster_peers";
const CLUSTER_SIZE: &str = "pulse_cluster_size";
const CLUSTER_SIZE_MAX: &str = "pulse_cluster_size_max";

pub fn handshake(protocol: &'static str, outcome: &'static str) {
    counter!(HANDSHAKES, "protocol" => protocol, "outcome" => outcome).increment(1);
}

pub(crate) fn avatar_admission(outcome: &'static str) {
    counter!(AVATAR_ADMISSIONS, "outcome" => outcome).increment(1);
}

/// A send or receive on the ENet UDP socket failed and cost one datagram; the server kept serving.
/// `operation` is `send` or `receive`; `kind` is the error's `std::io::ErrorKind`, a closed set.
pub fn enet_socket_error(operation: &'static str, kind: std::io::ErrorKind) {
    counter!(ENET_SOCKET_ERRORS, "operation" => operation, "kind" => format!("{kind:?}"))
        .increment(1);
}

/// Admission refusals count wallet/pass attempts; safety state is never evicted
/// to make this gauge fall. There are no wallet labels.
pub fn recovery_capacity(retained: usize, refused: u64) {
    gauge!("pulse_recovery_wallets").set(crate::casts::usize_f64(retained));
    if refused > 0 {
        counter!("pulse_recovery_refused_total").increment(refused);
    }
}

/// Record the delay from the tick's scheduled start and the work done in that tick.
pub(crate) fn simulation_tick(delay: Duration, duration: Duration, admitted: usize, pending: i64) {
    histogram!(SIMULATION_TICK_DELAY).record(delay.as_secs_f64());
    histogram!(SIMULATION_TICK_DURATION).record(duration.as_secs_f64());
    gauge!("pulse_admitted_connections").set(crate::casts::usize_f64(admitted));
    gauge!("pulse_pending_auth_connections").set(crate::casts::i64_f64(pending));
}

pub fn cluster_lookup_requested() {
    counter!(CLUSTER_LOOKUPS).increment(1);
}

pub fn cluster_lookup_submitted() {
    counter!(CLUSTER_LOOKUP_REPLIES).increment(1);
}

/// Refused observations are visible without per-producer labels or acknowledgments.
pub fn statistics_observation_rejected() {
    counter!("pulse_statistics_observations_rejected_total").increment(1);
}

/// Expose the statistics capacity and member series before any handover, refusal or member.
pub fn register_statistics_capacity_series() {
    statistics_retained_connector_generations(0);
    let _ = counter!("pulse_statistics_registration_capacity_refused_total");
    statistics_members(0);
    for reason in [RECOVERY_BACKLOG, RECOVERY_TRANSFER] {
        let _ = counter!(STATISTICS_FORCED_RECOVERIES, "reason" => reason);
    }
}

const STATISTICS_MEMBERS: &str = "pulse_statistics_members";
const STATISTICS_MEMBERS_CHANGE_BYTES: &str = "pulse_statistics_members_change_bytes";
const STATISTICS_CHECKPOINT_BYTES: &str = "pulse_statistics_checkpoint_bytes";
const STATISTICS_FORCED_RECOVERIES: &str = "pulse_statistics_forced_recoveries_total";
/// The change backlog passed its bounds, so queued changes were dropped for a snapshot.
pub(crate) const RECOVERY_BACKLOG: &str = "backlog";
/// A transfer was interrupted, oversized or sent while the broker link was down, so the next
/// update is a snapshot.
pub(crate) const RECOVERY_TRANSFER: &str = "transfer";
/// Sizes of one encoded statistics update, 256 B to 64 MiB (the transfer cap).
pub(crate) const STATISTICS_BYTES_BUCKETS: [f64; 10] = [
    256.0,
    1024.0,
    4096.0,
    16_384.0,
    65_536.0,
    262_144.0,
    1_048_576.0,
    4_194_304.0,
    16_777_216.0,
    67_108_864.0,
];

/// Native members listed by the latest member pass: wallets online, whatever their realm.
pub fn statistics_members(members: usize) {
    gauge!(STATISTICS_MEMBERS).set(crate::casts::usize_f64(members));
}

/// Encoded size of one `Members` change, per change published.
pub fn statistics_members_change_bytes(bytes: usize) {
    histogram!(STATISTICS_MEMBERS_CHANGE_BYTES).record(crate::casts::usize_f64(bytes));
}

/// Encoded size of one snapshot (the 5 s checkpoint or a recovery), per snapshot published.
pub fn statistics_checkpoint_bytes(bytes: usize) {
    histogram!(STATISTICS_CHECKPOINT_BYTES).record(crate::casts::usize_f64(bytes));
}

/// A complete snapshot was forced out of turn, by `reason` (`backlog` or `transfer`).
pub fn statistics_forced_recovery(reason: &'static str) {
    counter!(STATISTICS_FORCED_RECOVERIES, "reason" => reason).increment(1);
}

/// Retained outgoing connector generations, independent of the peer population.
/// Initialized at Pulse startup so the capacity gauge is visible before handovers.
pub fn statistics_retained_connector_generations(retained: usize) {
    gauge!("pulse_statistics_retained_connector_generations")
        .set(crate::casts::usize_f64(retained));
}

/// Counts capacity refusals without producer or generation labels.
pub fn statistics_registration_capacity_refused() {
    counter!("pulse_statistics_registration_capacity_refused_total").increment(1);
}

const NATS_PUBLISHED: &str = "pulse_nats_published_total";
const NATS_PUBLISH_FAILED: &str = "pulse_nats_publish_failed_total";
const NATS_DROPPED: &str = "pulse_nats_dropped_total";
const NATS_SUPERSEDED: &str = "pulse_nats_superseded_total";
const NATS_RECONNECTS: &str = "pulse_nats_reconnects_total";
const NATS_CONNECTED: &str = "pulse_nats_connected";

/// Tracks upstream Pulse `ClusterSizeHistogram.BOUNDS`; move it only in lockstep.
/// Exponential over the reachable range -- a cluster cannot exceed the transport's peer ceiling --
/// so resolution is fine where nearly every cluster lands and coarse at the top, where only a
/// collapsed partition reaches.
pub const CLUSTER_SIZE_BUCKETS: [f64; 13] = [
    1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0, 128.0, 256.0, 512.0, 1024.0, 2048.0, 4096.0,
];

/// One sample per cluster per pass, so quantiles are computed at query time.
pub fn cluster_size(size: usize) {
    histogram!(CLUSTER_SIZE).record(crate::casts::usize_f64(size));
}

/// The per-pass totals. `pass_duration_us` is a sum paired with `passes` rather than a
/// pre-averaged gauge, so the mean is a query and stays aggregatable across replicas; `peers` is
/// paired with `count` for the same reason, and `size_max` is kept apart because the histogram's
/// top bucket cannot recover it.
pub fn cluster_pass(
    pass_duration_us: u64,
    reassignments: u64,
    count: usize,
    peers: usize,
    size_max: usize,
) {
    counter!(CLUSTER_PASSES).increment(1);
    counter!(CLUSTER_PASS_DURATION_US).increment(pass_duration_us);
    if reassignments > 0 {
        counter!(CLUSTER_REASSIGNMENTS).increment(reassignments);
    }
    gauge!(CLUSTER_COUNT).set(crate::casts::usize_f64(count));
    gauge!(CLUSTER_PEERS).set(crate::casts::usize_f64(peers));
    gauge!(CLUSTER_SIZE_MAX).set(crate::casts::usize_f64(size_max));
}

/// One per publish whose session differs from the one the wallet's retained assignment was
/// published by -- a second device took the wallet over. A same-session reconnect is not one.
pub fn cluster_takeover() {
    counter!(CLUSTER_TAKEOVERS).increment(1);
}

/// Handed to the client without it throwing. A hand-off rather than a receipt: core NATS never
/// acknowledges a PUB, so a socket dying while the connection still reads as open lands here
/// exactly as a delivered message does.
pub fn nats_published() {
    counter!(NATS_PUBLISHED).increment(1);
}

/// Publishes that failed client-side -- a timeout, a connect failure, an oversized payload. The
/// lever is the broker or the path to it, never the outbox capacity.
pub fn nats_publish_failed() {
    counter!(NATS_PUBLISH_FAILED).increment(1);
}

/// Genuine loss to eviction: more distinct peers held an undelivered assignment at once than the
/// outbox capacity, so the longest-admitted one was pushed out. The actionable capacity signal.
pub fn nats_dropped() {
    counter!(NATS_DROPPED).increment(1);
}

/// Replaced before delivery by a newer message for the same subject. Harmless: the replacement
/// carries strictly fresher state.
pub fn nats_superseded() {
    counter!(NATS_SUPERSEDED).increment(1);
}

pub fn nats_reconnected() {
    counter!(NATS_RECONNECTS).increment(1);
}

/// 1 while the broker connection is up, 0 otherwise. Stays 0 in stats-only mode; set on every exit
/// path of a connection so a rebuild cannot strand it at 1.
pub fn nats_connected(connected: bool) {
    gauge!(NATS_CONNECTED).set(if connected { 1.0 } else { 0.0 });
}

pub fn scene_listener_connected_inc() {
    gauge!(CONNECTED).increment(1.0);
}

pub fn scene_listener_connected_dec() {
    gauge!(CONNECTED).decrement(1.0);
}

pub fn scene_listener_forbidden_dropped() {
    counter!(FORBIDDEN_DROPPED).increment(1);
}

pub fn scene_listener_visible_subjects(n: usize) {
    histogram!(VISIBLE_SUBJECTS).record(crate::casts::usize_f64(n));
}

pub fn scene_listener_parcels(n: usize) {
    histogram!(PARCELS).record(crate::casts::usize_f64(n));
}

pub fn scene_listener_aoi_clipped() {
    counter!(AOI_CLIPPED).increment(1);
}

/// Tracks upstream Pulse `PulseMetrics.Simulation.RESYNC_SEQ_GAP_BUCKETS`; move it only in
/// lockstep. Dense around the snapshot ring depth, the eviction cliff a baseline crosses to turn
/// a targeted delta into a STATE_FULL, with a `0` edge separating "already current" from "one
/// publish behind" and a tail measuring how many publishes a client went dark for.
pub const RESYNC_SEQ_GAP_BUCKETS: [f64; 14] = [
    0.0, 1.0, 2.0, 4.0, 8.0, 10.0, 16.0, 20.0, 24.0, 32.0, 64.0, 128.0, 256.0, 1024.0,
];

pub const RESYNC_OUTCOME_DELTA: &str = "delta";
pub const RESYNC_OUTCOME_FULL: &str = "full";

/// Registering a labelled series costs one handle and makes it render at zero from process
/// start; do the same for any future labelled metric, or a share-of-total query reads `no data`
/// instead of `0` until the first sample and an alert on it never arms.
pub fn register_resync_seq_gap_series() {
    let _ = histogram!(RESYNC_SEQ_GAP, "outcome" => RESYNC_OUTCOME_DELTA);
    let _ = histogram!(RESYNC_SEQ_GAP, "outcome" => RESYNC_OUTCOME_FULL);
}

/// `last_known_seq` is unvalidated client input, so the ordering is tested rather than inferred
/// from the sign of a wrapped difference: a baseline at or ahead of the latest publish records 0,
/// never the ~4-billion gap a wrapping subtraction would put in `_sum` and the `+Inf` bucket.
pub fn resync_seq_gap(outcome: &'static str, latest_seq: u32, last_known_seq: u32) {
    histogram!(RESYNC_SEQ_GAP, "outcome" => outcome)
        .record(latest_seq.saturating_sub(last_known_seq) as f64);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_connection_gauge_renders_at_zero_before_any_connection() {
        let rendered = render_recorded(|| nats_connected(false));

        assert!(
            rendered.contains("pulse_nats_connected 0"),
            "the alert must arm from process start: `{rendered}`"
        );
    }

    #[test]
    fn simulation_tick_observations_export_timing_histograms_and_connection_gauges() {
        let rendered = render_recorded(|| {
            simulation_tick(Duration::from_millis(10), Duration::from_millis(20), 3, 2)
        });
        assert!(rendered.contains("# TYPE pulse_simulation_tick_delay_seconds histogram"));
        assert!(rendered.contains("pulse_simulation_tick_delay_seconds_sum 0.01"));
        assert!(rendered.contains("# TYPE pulse_simulation_tick_duration_seconds histogram"));
        assert!(rendered.contains("pulse_simulation_tick_duration_seconds_sum 0.02"));
        assert!(rendered.contains("pulse_admitted_connections 3"));
        assert!(rendered.contains("pulse_pending_auth_connections 2"));
    }

    #[test]
    fn the_cluster_size_histogram_renders_with_buckets_not_as_a_summary() {
        let rendered = render_recorded(|| cluster_size(3));

        assert!(
            rendered.contains("pulse_cluster_size_bucket"),
            "a bucket override left off turns the metric into an unaggregatable summary: `{rendered}`"
        );
    }
}
