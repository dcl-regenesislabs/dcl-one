//! Initial subscription readiness gates Social only; later outages stay transient.
use super::*;
use crate::comms::gatekeeper::bus::{
    DisabledBus, InProcessBus, NatsBus, NatsHandler, NatsSubscription, PublishOutcome, RequestError,
};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

struct DelayedBus {
    inner: Arc<InProcessBus>,
    ready: Arc<AtomicBool>,
    connected: AtomicBool,
    subscribed: AtomicBool,
}
impl DelayedBus {
    fn new(inner: Arc<InProcessBus>, ready: bool) -> Self {
        Self {
            inner,
            ready: Arc::new(AtomicBool::new(ready)),
            connected: AtomicBool::new(ready),
            subscribed: AtomicBool::new(false),
        }
    }
    fn set_link(&self, ready: bool) {
        self.connected.store(ready, Ordering::Release);
        self.ready.store(ready, Ordering::Release);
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
        self.ready.load(Ordering::Acquire)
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
    async fn publish(&self, subject: &str, payload: Vec<u8>) -> PublishOutcome {
        if self.ready.load(Ordering::Acquire) {
            self.inner.publish(subject, payload).await
        } else {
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
    let start = async || {
        let response = SocialServiceImpl
            .start_private_voice_chat(
                StartPrivateVoiceChatPayload {
                    callee: Some(User {
                        address: me.clone(),
                    }),
                },
                procedure_ctx(&origin.state.ctx, &caller, 101),
            )
            .await
            .unwrap()
            .response
            .unwrap();
        let start_private_voice_chat_response::Response::Ok(ok) = response else {
            panic!("call refused: {response:?}")
        };
        ok.call_id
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
    // A delayed live hint, and a second pass over that row, must both stay quiet.
    server
        .state
        .ctx
        .pubsub()
        .publish_local(&me, SocialEvent::PrivateVoice(ring));
    assert!(
        tokio::time::timeout(Duration::from_millis(1200), rpc.next())
            .await
            .is_err()
    );

    // The second call loses only its publishing link. Both recipient sockets stay open.
    publisher.set_link(false);
    let finish = async |id: &str| {
        let response = SocialServiceImpl
            .end_private_voice_chat(
                EndPrivateVoiceChatPayload { call_id: id.into() },
                procedure_ctx(&origin.state.ctx, &caller, 102),
            )
            .await
            .unwrap()
            .response
            .unwrap();
        assert!(matches!(
            response,
            end_private_voice_chat_response::Response::Ok(_)
        ));
    };
    finish(&id).await;
    let next = start().await;
    let ring = tokio::time::timeout(Duration::from_secs(6), rpc.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ring.call_id, next);
    let WsMessage::Text(event) = next_message(&mut json).await else {
        panic!("second JSON ring")
    };
    let event: serde_json::Value = serde_json::from_str(&event).unwrap();
    assert_eq!(event["data"]["callId"], next);
    finish(&next).await;
    json.close(None).await.unwrap();
    drop((rpc, social, _client));
    origin.jobs.shutdown(Duration::from_secs(2)).await;
    server.jobs.shutdown(Duration::from_secs(2)).await;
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
async fn the_first_live_broker_ring_is_guarded_before_any_repair() {
    let Some(database) =
        crate::db::scratch::OwnedDatabase::new("first_ring", crate::db::scratch::Schema::Full, 4)
            .await
    else {
        return;
    };
    let server = spawn_server(Some(database.pool.clone()), 5).await;
    let bus = Arc::new(InProcessBus::default());
    bus.set_connected(true);
    server.state.start_fanout(&server.jobs, bus);
    let ctx = &server.state.ctx;
    let callee = addr("first-live");
    let caller = addr("live-caller");
    let mut stream = ctx
        .pubsub()
        .subscribe_updates::<PrivateVoiceChatUpdate>(&callee);
    let subscribers =
        ctx.pubsub()
            .private_subscription_page(0, ctx.pubsub().last_private_subscription(), 256);
    let request = |id: Uuid| PrivateVoiceChatUpdate {
        status: PrivateVoiceChatStatus::VoiceChatRequested as i32,
        call_id: id.to_string(),
        caller: Some(User {
            address: caller.clone(),
        }),
        ..Default::default()
    };
    let current_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO social.private_voice_chats(id,caller_address,callee_address) VALUES($1,$2,$3)",
    )
    .bind(current_id)
    .bind(&caller)
    .bind(&callee)
    .execute(&database.pool)
    .await
    .unwrap();
    let current = request(current_id);
    ctx.pubsub()
        .publish_local(&callee, SocialEvent::PrivateVoice(current.clone()));
    let event = stream.recv().await.unwrap();
    let SocialEvent::PendingPrivateRing(update, claim) = &*event else {
        panic!("first live ring bypassed its handoff check")
    };
    assert!(
        crate::rpc::private_rings::delivery_guard(ctx, &callee, update, claim)()
            .await
            .unwrap()
    );
    drop(event);
    let ended = request(Uuid::new_v4());
    ctx.pubsub()
        .publish_local(&callee, SocialEvent::PrivateVoice(ended));
    let event = stream.recv().await.unwrap();
    let SocialEvent::PendingPrivateRing(update, claim) = &*event else {
        panic!("late live ring unguarded")
    };
    assert!(
        !crate::rpc::private_rings::delivery_guard(ctx, &callee, update, claim)()
            .await
            .unwrap()
    );
    drop(event);
    subscribers[0].1.recover(&current);
    assert_eq!(
        stream.len(),
        0,
        "ended predecessor must not displace the delivered current call"
    );
    drop(stream);
    server.jobs.shutdown(Duration::from_secs(2)).await;
    database.drop().await;
}

#[tokio::test]
async fn a_queued_private_ring_is_rechecked_after_terminal_changes_and_lock_contention() {
    let Some(database) =
        crate::db::scratch::OwnedDatabase::new("queued_ring", crate::db::scratch::Schema::Full, 4)
            .await
    else {
        return;
    };
    let ctx = test_ctx(
        Db::new(database.pool.clone()),
        Arc::new(FakeVoiceRooms::new(database.pool.clone())),
    );
    ctx.pubsub().enable_ring_recovery(4);
    let callee = addr("queued-callee");
    let caller = addr("queued-caller");
    let mut stream = ctx
        .pubsub()
        .subscribe_updates::<PrivateVoiceChatUpdate>(&callee);
    let subscriptions =
        ctx.pubsub()
            .private_subscription_page(0, ctx.pubsub().last_private_subscription(), 256);
    let sub = &subscriptions[0].1;
    for terminal in ["end", "accept", "expiry", "busy", "budget"] {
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
