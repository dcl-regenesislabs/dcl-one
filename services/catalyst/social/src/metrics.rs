//! Social badge, event delivery and Segment webhook families.
use dcl_metrics::{CounterFamily, Descriptor, Unit};

pub(crate) const PRIVATE_RING_RECOVERY_MISSES: CounterFamily<2> = CounterFamily::new(
    "social_private_ring_recovery_misses_total",
    "Private ring recovery misses by reason and stage (pass, page or delivery guard).",
    Some(Unit::Count),
    &["reason", "stage"],
);

pub const FAMILIES: &[Descriptor] = &[
    Descriptor::gauge(
        "badges_processor_cursor_gaps",
        "Outstanding gaps in a badge worker's source cursor.",
        None,
        &["source"],
    ),
    Descriptor::gauge(
        "badges_processor_cursor_oldest_gap_seconds",
        "Age of the oldest gap in a badge worker's source cursor.",
        Some(Unit::Seconds),
        &["source"],
    ),
    Descriptor::gauge(
        "badges_processor_cursor_lag",
        "Distance between a badge worker's cursor and its source head.",
        None,
        &["source"],
    ),
    Descriptor::counter(
        "badges_relay_forward_expired_total",
        "Paid relay purchases passed without a badge because they aged out before the nft index published their forward.",
        Some(Unit::Count),
        &["source"],
    ),
    Descriptor::counter(
        "badges_presence_grants_total",
        "Badge grants from presence processing.",
        Some(Unit::Count),
        &[],
    ),
    Descriptor::gauge(
        "badges_presence_waiting_events",
        "Presence events awaiting a retry.",
        None,
        &[],
    ),
    Descriptor::gauge(
        "badges_presence_queue_oldest_seconds",
        "Age of the oldest queued badge presence event.",
        Some(Unit::Seconds),
        &[],
    ),
    Descriptor::counter(
        "badges_presence_queue_age_read_failures",
        "Failed reads of badge presence queue age.",
        Some(Unit::Count),
        &[],
    ),
    Descriptor::counter(
        "badges_presence_events_total",
        "Badge presence processing attempts by outcome.",
        Some(Unit::Count),
        &["outcome"],
    ),
    Descriptor::gauge(
        "social_dapps_flags_last_refresh_timestamp_seconds",
        "Unix timestamp at which the stored dApps feature flags document was fetched.",
        Some(Unit::Seconds),
        &[],
    ),
    Descriptor::counter(
        "social_event_delivery_dropped",
        "Social events dropped during delivery by reason.",
        Some(Unit::Count),
        &["reason"],
    ),
    PRIVATE_RING_RECOVERY_MISSES.descriptor,
    Descriptor::counter(
        "social_subscription_queue_overflow",
        "Social subscription updates refused because their queue was full.",
        Some(Unit::Count),
        &[],
    ),
    Descriptor::counter(
        "handled_explorer_events_count",
        "Explorer events handled by the Segment webhook.",
        Some(Unit::Count),
        &["event_type"],
    ),
    Descriptor::summary(
        "explorer_segment_event_delay_in_seconds",
        "Delay between the explorer event timestamp and webhook handling.",
        Some(Unit::Seconds),
        &["event_type"],
    ),
    Descriptor::summary(
        "segment_webhook_event_delay_in_seconds",
        "Delay between the event timestamp and Segment webhook handling.",
        Some(Unit::Seconds),
        &["event_type"],
    ),
    Descriptor::counter(
        "handled_web_events_count",
        "Web events handled by the Segment webhook.",
        Some(Unit::Count),
        &["event_type"],
    ),
];
