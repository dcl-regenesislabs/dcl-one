//! Initial subscription readiness gates Social only; later outages stay transient.
use super::*;
use crate::comms::gatekeeper::bus::{
    DisabledBus, InProcessBus, NatsBus, NatsHandler, NatsSubscription, PublishOutcome, RequestError,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

struct DelayedBus {
    inner: Arc<InProcessBus>,
    ready: Arc<AtomicBool>,
    connected: AtomicBool,
    subscribed: AtomicBool,
    restored: std::sync::OnceLock<Arc<tokio::sync::Notify>>,
    was_ready: AtomicBool,
    disconnected_publishes: AtomicUsize,
    ready_checks: AtomicUsize,
    unready_checks: AtomicUsize,
}
impl DelayedBus {
    fn new(inner: Arc<InProcessBus>, ready: bool) -> Self {
        Self {
            inner,
            ready: Arc::new(AtomicBool::new(ready)),
            connected: AtomicBool::new(ready),
            subscribed: AtomicBool::new(false),
            restored: Default::default(),
            was_ready: AtomicBool::new(ready),
            disconnected_publishes: AtomicUsize::new(0),
            ready_checks: AtomicUsize::new(0),
            unready_checks: AtomicUsize::new(0),
        }
    }
    fn set_link(&self, ready: bool) {
        self.connected.store(ready, Ordering::Release);
        let previous = self.ready.swap(ready, Ordering::AcqRel);
        if ready
            && !previous
            && self.was_ready.swap(true, Ordering::AcqRel)
            && let Some(restored) = self.restored.get()
        {
            restored.notify_one();
        }
    }
}
#[async_trait::async_trait]
impl NatsBus for DelayedBus {
    fn is_enabled(&self) -> bool {
        true
    }
    fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }
    fn is_ready(&self) -> bool {
        assert!(
            self.subscribed.load(Ordering::Acquire),
            "readiness must be observed after Social registration"
        );
        let ready = self.ready.load(Ordering::Acquire);
        if ready {
            self.ready_checks.fetch_add(1, Ordering::SeqCst);
        } else {
            self.unready_checks.fetch_add(1, Ordering::SeqCst);
        }
        ready
    }
    fn connect(&self) {}
    fn subscribe(
        &self,
        subject: &str,
        queue: Option<&str>,
        handler: NatsHandler,
    ) -> NatsSubscription {
        assert_eq!(subject, crate::comms::protocol::bus::SOCIAL_EVENTS_SUBJECT);
        let ready = self.ready.clone();
        let sub = self.inner.subscribe(
            subject,
            queue,
            Arc::new(move |subject, payload| {
                if ready.load(Ordering::Acquire) {
                    handler(subject, payload);
                }
            }),
        );
        self.subscribed.store(true, Ordering::Release);
        sub
    }
    fn subscribe_with_restore(
        &self,
        subject: &str,
        queue: Option<&str>,
        handler: NatsHandler,
        restored: Arc<tokio::sync::Notify>,
    ) -> NatsSubscription {
        self.restored
            .set(restored)
            .expect("one Social registration");
        self.subscribe(subject, queue, handler)
    }
    async fn publish(&self, subject: &str, payload: Vec<u8>) -> PublishOutcome {
        if self.ready.load(Ordering::Acquire) {
            self.inner.publish(subject, payload).await
        } else {
            self.disconnected_publishes.fetch_add(1, Ordering::SeqCst);
            PublishOutcome::NoConnection
        }
    }
    async fn request(&self, subject: &str, payload: Vec<u8>) -> Result<Vec<u8>, RequestError> {
        self.inner.request(subject, payload).await
    }
}

pub(super) async fn rpc_ready(
    server: &Server,
) -> (String, RpcClient<TungsteniteTransport>, SocialClient) {
    rpc_ready_with_gate(server, None).await
}
async fn rpc_ready_with_gate(
    server: &Server,
    gate: Option<Arc<SocketReadGate>>,
) -> (String, RpcClient<TungsteniteTransport>, SocialClient) {
    let mut socket = connect(server, "/social-rpc").await;
    let (me, auth) = frame("/", chrono::Utc::now().timestamp_millis()).await;
    socket.send(WsMessage::Text(auth.into())).await.unwrap();
    let mut transport = TungsteniteTransport::new(socket);
    transport.gate = gate;
    let mut client = RpcClient::new(transport).await.unwrap();
    let social = client
        .create_port("startup")
        .await
        .unwrap()
        .load_module(MODULE_NAME)
        .await
        .unwrap();
    (me, client, social)
}
async fn json_ready(server: &Server) -> WsStream {
    let mut socket = connect(server, "/social-rpc/v1/stream").await;
    let (_, auth) = frame("/v1/stream", chrono::Utc::now().timestamp_millis()).await;
    socket.send(WsMessage::Text(auth.into())).await.unwrap();
    let WsMessage::Text(ready) = next_message(&mut socket).await else {
        panic!("JSON ready")
    };
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&ready).unwrap(),
        serde_json::json!({"type":"ready"})
    );
    socket
}

#[tokio::test]
async fn both_upgrades_wait_for_initial_social_subscription_without_slots_or_auth() {
    let server = spawn_server(None, 5).await;
    let bus = Arc::new(DelayedBus::new(Arc::new(InProcessBus::default()), false));
    server.state.start_fanout(&server.jobs, bus.clone());
    let source: serde_json::Value = serde_json::from_str(include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/services/catalyst/tests/fixtures/conformance/social/startup-source-cases.json"
    )))
    .unwrap();
    assert_eq!(
        source["baseline"]["revision"],
        "b6b2cefefdf727b2ed47ddb887e77d226a41eea6"
    );
    let order = source["component_key_order"].as_array().unwrap();
    let position = |name: &str| order.iter().position(|value| value == name).unwrap();
    assert!(position("pubsub") < position("rpcServer"));
    let source_case = |id: &str| {
        source["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["id"] == id)
            .unwrap()
    };
    for stage in [
        "sub-connect-pending",
        "pub-connect-pending",
        "subscriptions-pending",
    ] {
        assert_eq!(source_case(stage)["state"]["listen_count"], 0);
        // A connected link alone does not install the subscription readiness fence.
        bus.connected
            .store(stage == "subscriptions-pending", Ordering::Release);
        for path in ["/social-rpc", "/social-rpc/v1/stream"] {
            let mut request = format!("ws://{}{path}", server.addr)
                .into_client_request()
                .unwrap();
            // This would be an auth refusal if the upgrade gate ran after auth.
            request
                .headers_mut()
                .insert("x-identity-timestamp", "invalid".parse().unwrap());
            match tokio_tungstenite::connect_async(request).await {
                Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
                    assert_eq!(response.status(), 503);
                    assert_eq!(response.body().as_deref(), Some(&[][..]));
                }
                other => panic!(
                    "no101 before subscription readiness: {:?}",
                    other.map(|_| ())
                ),
            }
            assert_eq!(
                server.state.ctx.live_connections(),
                0,
                "upgrade consumes no socket slot"
            );
        }
    }
    assert_eq!(
        source_case("subscription-failure")["state"]["listen_count"],
        0
    );
    assert_eq!(
        source_case("subscription-failure")["error"],
        "synthetic subscription failure"
    );
    let status = reqwest::get(format!("http://{}/social-rpc/status", server.addr))
        .await
        .unwrap();
    assert_eq!(status.status(), 200, "other routes remain available");
    let fallback = reqwest::get(format!("http://{}/social-rpc", server.addr))
        .await
        .unwrap();
    assert_eq!(fallback.status(), 404, "ordinary fallback is unchanged");
    assert_eq!(source_case("ready")["state"]["listen_count"], 1);
    bus.ready.store(true, Ordering::Release);
    tokio::time::timeout(Duration::from_secs(2), async {
        while !server.state.initial_fanout_ready() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("first ready transition");
    let (me, _client, social) = rpc_ready(&server).await;
    let mut rpc: Generator<BlockUpdate> = social
        .module
        .call_server_streams_procedure("SubscribeToBlockUpdates", ())
        .await
        .unwrap();
    let mut json = json_ready(&server).await;
    json.send(WsMessage::Text(
        serde_json::json!({"type":"subscribe","id":"startup-blocks","stream":"block_updates"})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let WsMessage::Text(subscribed) = next_message(&mut json).await else {
        panic!("subscribed")
    };
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&subscribed).unwrap()["type"],
        "subscribed"
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while server.state.ctx.pubsub().subscriber_count(&me) < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let address = addr("startup-event");
    let event = crate::rpc::fanout::Event::target(
        &me,
        &SocialEvent::Block(BlockUpdate {
            address: address.clone(),
            is_blocked: true,
            stream_closed: None,
        }),
    )
    .unwrap();
    assert_eq!(
        bus.publish(
            crate::comms::protocol::bus::SOCIAL_EVENTS_SUBJECT,
            event.encode(Uuid::new_v4()).unwrap()
        )
        .await,
        PublishOutcome::Submitted
    );
    let update = tokio::time::timeout(Duration::from_secs(2), rpc.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(update.address, address);
    let WsMessage::Text(update) = next_message(&mut json).await else {
        panic!("JSON update")
    };
    let update: serde_json::Value = serde_json::from_str(&update).unwrap();
    assert_eq!(update["type"], "event");
    assert_eq!(update["data"]["address"], address);
    // An outage after initial readiness does not revoke admission or existing sockets.
    assert_eq!(
        source_case("outage-after-ready")["state"]["listen_count"],
        1
    );
    assert_eq!(source_case("outage-after-ready")["state"]["close_count"], 0);
    bus.ready.store(false, Ordering::Release);
    bus.connected.store(false, Ordering::Release);
    assert!(server.state.initial_fanout_ready());
    let (_me, _another_client, _social) = rpc_ready(&server).await;
    let mut another_json = json_ready(&server).await;
    assert_eq!(server.state.ctx.live_connections(), 4);
    json.close(None).await.unwrap();
    another_json.close(None).await.unwrap();
    server.jobs.shutdown(Duration::from_secs(2)).await;
}

#[tokio::test]
async fn an_open_private_subscription_recovers_a_pending_ring_after_broker_loss() {
    use crate::rpc::private_rings::CATCH_UP_COOLDOWN;
    use crate::rpc::service::ops;
    let Some(database) = crate::db::scratch::OwnedDatabase::new(
        "ring_recovery",
        crate::db::scratch::Schema::Full,
        8,
    )
    .await
    else {
        return;
    };
    let server = spawn_server(Some(database.pool.clone()), 5).await;
    let broker = Arc::new(InProcessBus::default());
    let bus = Arc::new(DelayedBus::new(broker.clone(), true));
    server.state.start_fanout(&server.jobs, bus.clone());
    tokio::time::timeout(Duration::from_secs(3), async {
        while !server.state.initial_fanout_ready() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let (me, _client, social) = rpc_ready(&server).await;
    let mut rpc: Generator<PrivateVoiceChatUpdate> = social
        .module
        .call_server_streams_procedure("SubscribeToPrivateVoiceChatUpdates", ())
        .await
        .unwrap();
    let mut json = json_ready(&server).await;
    json.send(WsMessage::Text(
        serde_json::json!({"type":"subscribe","id":"ring","stream":"private_voice_chat_updates"})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    assert!(matches!(next_message(&mut json).await, WsMessage::Text(_)));
    tokio::time::timeout(Duration::from_secs(3), async {
        while server.state.ctx.pubsub().subscriber_count(&me) < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    bus.set_link(false);
    let caller = addr("lost-ring-caller");
    let origin = spawn_server(Some(database.pool.clone()), 5).await;
    let publisher = Arc::new(DelayedBus::new(broker.clone(), true));
    origin.state.start_fanout(&origin.jobs, publisher.clone());
    assert!(crate::shared::test_wait::until(async || origin.state.initial_fanout_ready()).await);
    let start = async || {
        ops::start_private_voice_chat(&origin.state.ctx, &caller, &me)
            .await
            .unwrap()
    };
    let id = start().await;
    assert!(
        crate::shared::test_wait::until(async || !broker.published().is_empty()).await,
        "the connected publisher sent the request while only the recipient link was down"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(100), rpc.next())
            .await
            .is_err()
    );
    bus.set_link(true);
    let ring = tokio::time::timeout(Duration::from_secs(6), rpc.next())
        .await
        .expect("an already open private stream must recover a missed ring")
        .unwrap();
    assert_eq!(ring.call_id, id.to_string());
    assert_eq!(
        ring.status,
        PrivateVoiceChatStatus::VoiceChatRequested as i32
    );
    assert_eq!(ring.caller.as_ref().unwrap().address, caller);
    assert!(ring.credentials.is_none() && ring.callee.is_none());
    let WsMessage::Text(event) = next_message(&mut json).await else {
        panic!("JSON ring")
    };
    let event: serde_json::Value = serde_json::from_str(&event).unwrap();
    assert_eq!(
        event["data"],
        serde_json::json!({"status":"requested","callId":id,"callerAddress":caller})
    );
    // Neither a delayed live hint nor another reconnect may ring the same socket twice.
    server
        .state
        .ctx
        .pubsub()
        .publish_local(&me, SocialEvent::PrivateVoice(ring));
    bus.set_link(false);
    bus.set_link(true);
    let scheduling_margin = Duration::from_millis(250);
    assert!(
        tokio::time::timeout(CATCH_UP_COOLDOWN + scheduling_margin, rpc.next())
            .await
            .is_err()
    );

    // The second call loses only its publishing link. Both recipient sockets stay open.
    publisher.set_link(false);
    let finish = async |id| {
        ops::end_private_voice_chat(&origin.state.ctx, &caller, id)
            .await
            .unwrap()
    };
    finish(id).await;
    let next = start().await;
    // Both the end and the new request failed publication while the receiver stayed ready.
    assert!(
        crate::shared::test_wait::until(async || publisher
            .disconnected_publishes
            .load(Ordering::SeqCst)
            >= 2)
        .await
    );
    assert!(bus.is_ready());
    assert!(
        tokio::time::timeout(2 * CATCH_UP_COOLDOWN + scheduling_margin, rpc.next())
            .await
            .is_err(),
        "a healthy recipient rang before the publishing replica reconnected"
    );
    publisher.set_link(true);
    let ring = tokio::time::timeout(Duration::from_secs(6), rpc.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ring.call_id, next.to_string());
    let WsMessage::Text(event) = next_message(&mut json).await else {
        panic!("second JSON ring")
    };
    let event: serde_json::Value = serde_json::from_str(&event).unwrap();
    assert_eq!(
        event["data"],
        serde_json::json!({"status":"requested","callId":next,"callerAddress":caller})
    );
    finish(next).await;
    json.close(None).await.unwrap();
    drop((rpc, social, _client));
    origin.jobs.shutdown(Duration::from_secs(2)).await;
    server.jobs.shutdown(Duration::from_secs(2)).await;
    database.drop().await;
}

#[tokio::test]
async fn a_restored_social_link_keeps_its_hint_and_page_across_readiness_changes() {
    let Some(database) =
        crate::db::scratch::OwnedDatabase::new("ring_refence", crate::db::scratch::Schema::Full, 4)
            .await
    else {
        return;
    };
    let jobs = Jobs::new();
    let publisher = super::fanout::replica(&database.pool);
    let recipient = super::fanout::replica(&database.pool);
    let broker = Arc::new(InProcessBus::default());
    let publisher_link = Arc::new(DelayedBus::new(broker.clone(), true));
    let recipient_link = Arc::new(DelayedBus::new(broker.clone(), true));
    publisher.start_fanout(&jobs, publisher_link.clone());
    recipient.start_fanout(&jobs, recipient_link.clone());
    assert!(
        crate::shared::test_wait::until(
            async || publisher.initial_fanout_ready() && recipient.initial_fanout_ready()
        )
        .await
    );

    let callee = addr("refence-callee");
    let mut stream = recipient
        .ctx
        .pubsub()
        .subscribe_updates::<PrivateVoiceChatUpdate>(&callee);
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO social.private_voice_chats(id,caller_address,callee_address) VALUES($1,$2,$3)",
    )
    .bind(id)
    .bind(addr("refence-caller"))
    .bind(&callee)
    .execute(&database.pool)
    .await
    .unwrap();
    let budget = recipient.ctx.pubsub().ring_budget().unwrap();
    let held = budget
        .acquire_many(budget.available_permits() as u32)
        .await
        .unwrap();
    let before = recipient_link.ready_checks.load(Ordering::SeqCst);
    publisher_link.set_link(false);
    publisher_link.set_link(true);
    // This subscription revision invalidates readiness after the transport has
    // signalled restoration. Completing the revision emits no second signal.
    publisher_link.ready.store(false, Ordering::Release);
    assert!(
        crate::shared::test_wait::until(async || publisher_link
            .unready_checks
            .load(Ordering::SeqCst)
            != 0)
        .await
    );
    publisher_link.ready.store(true, Ordering::Release);
    assert!(
        crate::shared::test_wait::until(async || recipient_link
            .ready_checks
            .load(Ordering::SeqCst)
            > before)
        .await,
        "peer missed the restored publisher's hint"
    );
    // Now invalidate the recipient's readiness during the SQL page itself.
    recipient_link.ready.store(false, Ordering::Release);
    drop(held);
    assert!(
        crate::shared::test_wait::until(async || recipient_link
            .unready_checks
            .load(Ordering::SeqCst)
            != 0)
        .await
    );
    recipient_link.ready.store(true, Ordering::Release);
    let event = tokio::time::timeout(Duration::from_secs(3), stream.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(&*event, SocialEvent::PendingPrivateRing(ring, _) if ring.call_id == id.to_string())
    );
    assert_eq!(broker.published().len(), 1);
    jobs.shutdown(Duration::from_secs(2)).await;
    database.drop().await;
}

#[tokio::test]
async fn reconnect_only_recovers_current_unanswered_calls() {
    use crate::rpc::service::ops;
    let Some(database) = crate::db::scratch::OwnedDatabase::new(
        "ring_terminal",
        crate::db::scratch::Schema::Full,
        6,
    )
    .await
    else {
        return;
    };
    let jobs = Jobs::new();
    let origin = super::fanout::replica(&database.pool);
    let receiver = super::fanout::replica(&database.pool);
    let broker = Arc::new(InProcessBus::default());
    let link = Arc::new(DelayedBus::new(broker.clone(), true));
    origin.start_fanout(&jobs, broker.clone());
    receiver.start_fanout(&jobs, link.clone());
    assert!(
        crate::shared::test_wait::until(
            async || origin.initial_fanout_ready() && receiver.initial_fanout_ready()
        )
        .await
    );
    link.set_link(false);
    let mut silent = Vec::new();
    for terminal in [
        "expired",
        "ended",
        "accepted",
        "rejected",
        "caller-blocked",
        "callee-blocked",
    ] {
        let caller = addr("caller");
        let callee = addr(terminal);
        let stream = receiver
            .ctx
            .pubsub()
            .subscribe_updates::<PrivateVoiceChatUpdate>(&callee);
        let id = ops::start_private_voice_chat(&origin.ctx, &caller, &callee)
            .await
            .unwrap();
        match terminal {
            "expired" => backdate(origin.ctx.db(), id, EXPIRATION_MS + 1000).await,
            "ended" => ops::end_private_voice_chat(&origin.ctx, &caller, id)
                .await
                .unwrap(),
            "accepted" => {
                ops::accept_private_voice_chat(&origin.ctx, &callee, id)
                    .await
                    .unwrap();
            }
            "rejected" => ops::reject_private_voice_chat(&origin.ctx, &callee, id)
                .await
                .unwrap(),
            "caller-blocked" => origin.ctx.db().block_user(&callee, &caller).await.unwrap(),
            "callee-blocked" => origin.ctx.db().block_user(&caller, &callee).await.unwrap(),
            _ => unreachable!(),
        }
        silent.push((terminal, stream));
    }

    // Fill the first page so only the second page can deliver the pending call.
    let idle: Vec<_> = (silent.len()..256)
        .map(|_| {
            receiver
                .ctx
                .pubsub()
                .subscribe_updates::<PrivateVoiceChatUpdate>(&addr("idle"))
        })
        .collect();
    let callee = addr("pending");
    let mut pending = receiver
        .ctx
        .pubsub()
        .subscribe_updates::<PrivateVoiceChatUpdate>(&callee);
    let id = ops::start_private_voice_chat(&origin.ctx, &addr("caller"), &callee)
        .await
        .unwrap();
    // The seven starts and three terminal updates passed the disconnected receiver.
    assert!(crate::shared::test_wait::until(async || broker.published().len() == 10).await);
    link.set_link(true);
    let ring = tokio::time::timeout(Duration::from_secs(5), pending.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(&*ring, SocialEvent::PendingPrivateRing(update, _) if update.call_id == id.to_string())
    );
    for (terminal, stream) in silent {
        assert_eq!(stream.len(), 0, "reconnect replayed an {terminal} call");
    }
    assert!(idle.iter().all(|stream| stream.len() == 0));
    jobs.shutdown(Duration::from_secs(2)).await;
    database.drop().await;
}

#[tokio::test]
async fn a_staged_drpc_ring_uses_the_configured_call_lifetime() {
    let Some(database) = crate::db::scratch::OwnedDatabase::new(
        "ring_deadline",
        crate::db::scratch::Schema::Full,
        4,
    )
    .await
    else {
        return;
    };
    let state = State::new(
        database.pool.clone(),
        Settings {
            private_voice_chat_expiration_ms: 120_000,
            ..Default::default()
        },
        None,
        Arc::new(FakeVoiceRooms::new(database.pool.clone())),
    );
    let ctx = &state.ctx;
    let callee = addr("ring-deadline");
    let caller = addr("caller");
    let id = VoiceDb::new(database.pool.clone(), Default::default())
        .seed_pending_private_call(&caller, &callee)
        .await
        .unwrap();
    let pubsub = ctx.pubsub();
    pubsub.enable_ring_recovery(4);
    let mut updates = SocialServiceImpl
        .subscribe_to_private_voice_chat_updates(procedure_ctx(ctx, &callee, 1), Default::default())
        .await
        .unwrap();
    let page = pubsub.private_subscription_page(0, pubsub.last_private_subscription(), 1);
    let sub = &page[0].1;
    let ring = PrivateVoiceChatUpdate {
        call_id: id.to_string(),
        caller: Some(User { address: caller }),
        status: PrivateVoiceChatStatus::VoiceChatRequested as i32,
        ..Default::default()
    };
    sub.recover(&ring);
    assert!(crate::shared::test_wait::until(async || sub.staged_candidate().is_some()).await);
    backdate(ctx.db(), id, 61_000).await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
    assert_eq!(next_update(&mut updates).await, ring);
    drop((updates, state));
    database.drop().await;
}

#[tokio::test]
async fn closing_a_real_socket_with_a_withheld_ack_releases_its_staged_ring() {
    let server = spawn_server(None, 5).await;
    let bus = Arc::new(InProcessBus::default());
    bus.set_connected(true);
    server.state.start_fanout(&server.jobs, bus.clone());
    assert!(crate::shared::test_wait::until(async || server.state.initial_fanout_ready()).await);
    let gate = Arc::new(SocketReadGate::default());
    gate.withhold_data_ack.store(true, Ordering::Release);
    let (callee, client, social) = rpc_ready_with_gate(&server, Some(gate)).await;
    let pubsub = server.state.ctx.pubsub();
    let mut updates: Generator<PrivateVoiceChatUpdate> = social
        .module
        .call_server_streams_procedure("SubscribeToPrivateVoiceChatUpdates", ())
        .await
        .unwrap();
    assert!(crate::shared::test_wait::until(async || pubsub.subscriber_count(&callee) == 1).await);
    bus.set_connected(false);
    let page = pubsub.private_subscription_page(0, pubsub.last_private_subscription(), 256);
    let sub = &page[0].1;
    let ended = PrivateVoiceChatUpdate {
        status: PrivateVoiceChatStatus::VoiceChatEnded as i32,
        ..Default::default()
    };
    pubsub.publish_local(&callee, SocialEvent::PrivateVoice(ended.clone()));
    assert_eq!(next_update(&mut updates).await, ended);
    sub.recover(&PrivateVoiceChatUpdate {
        status: PrivateVoiceChatStatus::VoiceChatRequested as i32,
        call_id: Uuid::new_v4().to_string(),
        caller: Some(User {
            address: addr("staged"),
        }),
        ..Default::default()
    });
    assert!(crate::shared::test_wait::until(async || sub.staged_candidate().is_some()).await);
    let staged = sub.staged_candidate().unwrap();
    // Dropping the client closes its real WebSocket while the server is waiting for its ACK.
    drop(client);
    assert!(
        crate::shared::test_wait::until(async || server.state.ctx.live_connections() == 0).await
    );
    assert!(
        crate::shared::test_wait::until(async || staged.upgrade().is_none()).await,
        "disconnect must end the blocked sender and release its staged ring"
    );
    drop((updates, social));
    server.jobs.shutdown(Duration::from_secs(2)).await;
}

#[tokio::test]
async fn a_healthy_live_ring_reaches_the_private_stream_without_a_recovery_read() {
    // Every SQL acquire fails on this server. Only a reconnect candidate needs a row.
    let server = spawn_server(None, 5).await;
    let bus = Arc::new(InProcessBus::default());
    server.state.start_fanout(&server.jobs, bus.clone());
    let pubsub = server.state.ctx.pubsub();
    let callee = addr("first-live");
    let mut stream = pubsub.subscribe_updates::<PrivateVoiceChatUpdate>(&callee);
    let subscriptions =
        pubsub.private_subscription_page(0, pubsub.last_private_subscription(), 256);
    let request = PrivateVoiceChatUpdate {
        status: PrivateVoiceChatStatus::VoiceChatRequested as i32,
        call_id: Uuid::new_v4().to_string(),
        caller: Some(User {
            address: addr("live-caller"),
        }),
        ..Default::default()
    };
    let envelope =
        crate::rpc::fanout::Event::target(&callee, &SocialEvent::PrivateVoice(request.clone()))
            .unwrap()
            .encode(Uuid::new_v4())
            .unwrap();
    assert_eq!(
        bus.publish(crate::comms::protocol::bus::SOCIAL_EVENTS_SUBJECT, envelope)
            .await,
        PublishOutcome::Submitted
    );
    let observed = tokio::time::timeout(Duration::from_secs(2), stream.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(&*observed, SocialEvent::PrivateVoice(update) if update == &request));
    subscriptions[0].1.recover(&request);
    assert_eq!(
        stream.len(),
        0,
        "an already delivered request must not ring twice"
    );
    server.jobs.shutdown(Duration::from_secs(2)).await;
}

#[tokio::test]
async fn a_queued_private_ring_is_rechecked_after_terminal_changes_and_lock_contention() {
    let Some(database) =
        crate::db::scratch::OwnedDatabase::new("queued_ring", crate::db::scratch::Schema::Full, 4)
            .await
    else {
        return;
    };
    let recorder = dcl_metrics::PrometheusBuilder::new().build_recorder();
    let _recording = dcl_metrics::set_default_local_recorder(&recorder);
    let ctx = test_ctx(
        Db::new(database.pool.clone()),
        Arc::new(FakeVoiceRooms::new(database.pool.clone())),
    );
    ctx.pubsub().enable_ring_recovery(4);
    let callee = addr("queued-callee");
    let mut stream = ctx
        .pubsub()
        .subscribe_updates::<PrivateVoiceChatUpdate>(&callee);
    let subscriptions =
        ctx.pubsub()
            .private_subscription_page(0, ctx.pubsub().last_private_subscription(), 256);
    let sub = &subscriptions[0].1;
    for terminal in [
        "end",
        "accept",
        "expiry",
        "caller-blocked",
        "callee-blocked",
        "busy",
        "budget",
    ] {
        let caller = addr("queued-caller");
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO social.private_voice_chats(id,caller_address,callee_address) VALUES($1,$2,$3)")
            .bind(id).bind(&caller).bind(&callee).execute(&database.pool).await.unwrap();
        let update = PrivateVoiceChatUpdate {
            call_id: id.to_string(),
            caller: Some(User {
                address: caller.clone(),
            }),
            status: PrivateVoiceChatStatus::VoiceChatRequested as i32,
            ..Default::default()
        };
        sub.recover(&update);
        let event = stream.recv().await.unwrap();
        let SocialEvent::PendingPrivateRing(_, claim) = &*event else {
            panic!("guarded ring")
        };
        let guard = crate::rpc::private_rings::delivery_guard(&ctx, &callee, &update, claim);
        let mut tx = database.pool.begin().await.unwrap();
        match terminal {
            "end" => {
                sqlx::query("DELETE FROM social.private_voice_chats WHERE id=$1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .unwrap();
            }
            "accept" => {
                sqlx::query("INSERT INTO social.private_voice_chat_participants(call_id,address,status,joined_at,status_updated_at) VALUES($1,$2,'not_connected',now(),now())")
                    .bind(id).bind(&callee).execute(&mut *tx).await.unwrap();
            }
            "expiry" => {
                sqlx::query("UPDATE social.private_voice_chats SET created_at=created_at-interval '2 minutes' WHERE id=$1")
                    .bind(id).execute(&mut *tx).await.unwrap();
            }
            "caller-blocked" => ctx.db().block_user(&callee, &caller).await.unwrap(),
            "callee-blocked" => ctx.db().block_user(&caller, &callee).await.unwrap(),
            "busy" => {
                sqlx::query("SELECT id FROM social.private_voice_chats WHERE id=$1 FOR UPDATE")
                    .bind(id)
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
                assert!(!guard().await.unwrap(), "a busy row stays silent");
            }
            "budget" => {
                let budget = ctx.pubsub().ring_budget().unwrap();
                assert_eq!(budget.available_permits(), 2);
                let _all = budget.acquire_many(2).await.unwrap();
                assert!(
                    !guard().await.unwrap(),
                    "the SQL budget bounds writer checks"
                );
            }
            _ => unreachable!(),
        }
        tx.commit().await.unwrap();
        if matches!(terminal, "busy" | "budget") {
            drop(guard);
            drop(event);
            sub.recover(&update);
            let retry = stream.recv().await.unwrap();
            let SocialEvent::PendingPrivateRing(_, claim) = &*retry else {
                panic!("retry")
            };
            let guard = crate::rpc::private_rings::delivery_guard(&ctx, &callee, &update, claim);
            assert!(guard().await.unwrap(), "a deferred call is rediscovered");
            assert!(!guard().await.unwrap(), "one handoff per subscription");
        } else {
            assert!(
                !guard().await.unwrap(),
                "{terminal} must suppress a saved ring"
            );
        }
        sqlx::query("DELETE FROM social.private_voice_chats WHERE id=$1")
            .bind(id)
            .execute(&database.pool)
            .await
            .unwrap();
    }
    let scrape = recorder.handle().render();
    assert!(scrape.contains(
        r#"social_private_ring_recovery_misses_total{reason="not_pending",stage="guard"} 6"#
    ));
    assert!(scrape.contains(
        r#"social_private_ring_recovery_misses_total{reason="timeout",stage="guard"} 1"#
    ));
    drop(stream);
    let mut replacement = ctx
        .pubsub()
        .subscribe_updates::<PrivateVoiceChatUpdate>(&callee);
    sub.recover(&PrivateVoiceChatUpdate::default());
    assert!(
        tokio::time::timeout(Duration::from_millis(50), replacement.recv())
            .await
            .is_err()
    );
    drop((replacement, ctx));
    database.drop().await;
}

#[tokio::test]
async fn a_disabled_bus_keeps_local_socket_admission_available() {
    let server = spawn_server(None, 5).await;
    server
        .state
        .start_fanout(&server.jobs, Arc::new(DisabledBus));
    assert!(server.state.initial_fanout_ready());
    let (me, _client, _social) = rpc_ready(&server).await;
    let mut json = json_ready(&server).await;
    assert_eq!(server.state.ctx.live_connections(), 2);
    let pubsub = server.state.ctx.pubsub();
    assert!(pubsub.ring_budget().is_none());
    let mut stream = pubsub.subscribe_updates::<PrivateVoiceChatUpdate>(&me);
    let requested = PrivateVoiceChatUpdate {
        call_id: Uuid::new_v4().to_string(),
        status: PrivateVoiceChatStatus::VoiceChatRequested as i32,
        ..Default::default()
    };
    pubsub.publish_local(&me, SocialEvent::PrivateVoice(requested.clone()));
    assert!(
        matches!(&*stream.recv().await.unwrap(), SocialEvent::PrivateVoice(value) if value == &requested)
    );
    json.close(None).await.unwrap();
    server.jobs.shutdown(Duration::from_secs(2)).await;
}
