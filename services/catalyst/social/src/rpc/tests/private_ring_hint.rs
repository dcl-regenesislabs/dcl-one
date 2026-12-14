use super::{Event, SOCIAL_EVENTS_SUBJECT, announce_private_ring_catch_up};
use crate::comms::gatekeeper::bus::InProcessBus;
use crate::rpc::private_rings::CATCH_UP_COOLDOWN;
use std::time::Duration;
use uuid::Uuid;

#[tokio::test(start_paused = true)]
async fn local_rejection_retries_after_the_cooldown() {
    let recorder = dcl_metrics::PrometheusBuilder::new().build_recorder();
    let _metrics = dcl_metrics::set_default_local_recorder(&recorder);
    let bus = InProcessBus::default();
    let source = Uuid::new_v4();
    bus.refuse_publishes(true);
    let hint = announce_private_ring_catch_up(&bus, source);
    tokio::pin!(hint);
    assert!(futures::poll!(&mut hint).is_pending());

    bus.refuse_publishes(false);
    tokio::time::advance(CATCH_UP_COOLDOWN - Duration::from_millis(1)).await;
    assert!(futures::poll!(&mut hint).is_pending());
    assert!(bus.published().is_empty());
    tokio::time::timeout(Duration::from_millis(10), hint)
        .await
        .expect("hint due at cooldown");

    let published = bus.published();
    assert_eq!(published.len(), 1);
    let (subject, bytes) = &published[0];
    assert_eq!(subject, SOCIAL_EVENTS_SUBJECT);
    assert!(matches!(
        Event::decode(bytes, Uuid::nil()),
        Some(Event::PrivateRingCatchUp {})
    ));
    assert!(Event::decode(bytes, source).is_none());
    assert!(
        !recorder
            .handle()
            .render()
            .contains("social_event_delivery_dropped")
    );
}

#[tokio::test(start_paused = true)]
async fn continued_local_rejection_abandons_one_hint() {
    let recorder = dcl_metrics::PrometheusBuilder::new().build_recorder();
    let _metrics = dcl_metrics::set_default_local_recorder(&recorder);
    let bus = InProcessBus::default();
    bus.refuse_publishes(true);
    let hint = announce_private_ring_catch_up(&bus, Uuid::new_v4());
    tokio::pin!(hint);
    assert!(futures::poll!(&mut hint).is_pending());
    tokio::time::timeout(CATCH_UP_COOLDOWN + Duration::from_millis(10), hint)
        .await
        .expect("a second local rejection ends this announcement");
    assert!(bus.published().is_empty());
    assert!(
        recorder
            .handle()
            .render()
            .contains("social_event_delivery_dropped{reason=\"bus\"} 1\n")
    );
}

#[tokio::test(start_paused = true)]
async fn possible_delivery_ends_the_announcement() {
    for unconfirmed in [false, true] {
        let bus = InProcessBus::default();
        bus.leave_publishes_unconfirmed(unconfirmed);
        let hint = announce_private_ring_catch_up(&bus, Uuid::new_v4());
        assert!(futures::poll!(Box::pin(hint)).is_ready());
        assert_eq!(bus.published().len(), 1);
    }
}
