//! A local Twirp RoomService answering as livekit-server with psrpc participant reads on:
//! `ListRooms` lists the stored rooms (filtered by `names`), and a participant read of a room
//! no node hosts answers 503 `unavailable` "no response from servers". Records every call.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Json;
use axum::http::StatusCode;
use axum::routing::post;
use parking_lot::Mutex;
use serde_json::{Value, json};

/// Twirp's answer for a participant read of a room no node hosts.
pub const NO_RESPONSE: &str = r#"{"code":"unavailable","msg":"no response from servers"}"#;

/// One answer: status and body.
pub type Reply = (u16, String);

#[derive(Default)]
pub struct FakeLivekit {
    /// Stored rooms and the `num_participants` `ListRooms` reports for each.
    listed: Mutex<BTreeMap<String, u32>>,
    /// Hosted rooms and their participants.
    rosters: Mutex<HashMap<String, Vec<Value>>>,
    /// Every room a call names is listed and hosted, empty unless [`Self::host`] fills it.
    host_every_room: AtomicBool,
    /// Answers an unfiltered `ListRooms`; a non-2xx one also answers a filtered one.
    pub list_reply: Mutex<Option<Reply>>,
    /// Answers `ListParticipants` for a hosted room.
    pub participants_reply: Mutex<Option<Reply>>,
    /// Never answer, as a LiveKit that accepted the call and stalled.
    pub hang: AtomicBool,
    /// Every call as (method, room); `ListRooms` names its filter, or `""`.
    calls: Mutex<Vec<(String, String)>>,
}

impl FakeLivekit {
    /// A hosted, listed room holding `participants`, its count theirs.
    pub fn host(&self, room: &str, participants: Vec<Value>) {
        let count = u32::try_from(participants.len()).unwrap_or(u32::MAX);
        self.listed.lock().insert(room.to_owned(), count);
        self.rosters.lock().insert(room.to_owned(), participants);
    }

    /// A stored room with `count`; without [`Self::host`] no node answers for it.
    pub fn list(&self, room: &str, count: u32) {
        self.listed.lock().insert(room.to_owned(), count);
    }

    /// Every room a call names is listed and hosted, empty unless [`Self::host`] fills it.
    pub fn host_every_room(&self) {
        self.host_every_room.store(true, Ordering::Relaxed);
    }

    fn roster(&self, room: &str) -> Option<Vec<Value>> {
        let roster = self.rosters.lock().get(room).cloned();
        roster.or_else(|| self.host_every_room.load(Ordering::Relaxed).then(Vec::new))
    }

    /// The methods called, in order.
    pub fn methods(&self) -> Vec<String> {
        self.calls.lock().iter().map(|(m, _)| m.clone()).collect()
    }

    /// The rooms `method` was called for, in order.
    pub fn rooms_asked(&self, method: &str) -> Vec<String> {
        self.calls
            .lock()
            .iter()
            .filter(|(m, _)| m == method)
            .map(|(_, r)| r.clone())
            .collect()
    }

    fn record(&self, method: &str, room: &str) {
        self.calls.lock().push((method.to_owned(), room.to_owned()));
    }

    async fn stall(&self) {
        if self.hang.load(Ordering::Relaxed) {
            std::future::pending::<()>().await;
        }
    }

    fn list_rooms(&self, body: &Value) -> Reply {
        let names: Vec<String> = body["names"]
            .as_array()
            .map(|n| {
                n.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(reply) = self.list_reply.lock().clone()
            && (names.is_empty() || !(200..300).contains(&reply.0))
        {
            return reply;
        }
        let listed = self.listed.lock();
        let rooms: Vec<Value> = if names.is_empty() {
            listed.iter().map(|(name, n)| room(name, *n)).collect()
        } else {
            names
                .iter()
                .filter_map(|name| match listed.get(name) {
                    Some(n) => Some(room(name, *n)),
                    None if self.host_every_room.load(Ordering::Relaxed) => Some(room(name, 0)),
                    None => None,
                })
                .collect()
        };
        (200, json!({ "rooms": rooms }).to_string())
    }

    fn list_participants(&self, room: &str) -> Reply {
        let Some(roster) = self.roster(room) else {
            return (503, NO_RESPONSE.to_owned());
        };
        self.participants_reply
            .lock()
            .clone()
            .unwrap_or_else(|| (200, json!({ "participants": roster }).to_string()))
    }

    fn get_participant(&self, room: &str, identity: &str) -> Reply {
        let Some(roster) = self.roster(room) else {
            return (503, NO_RESPONSE.to_owned());
        };
        match roster.into_iter().find(|p| p["identity"] == identity) {
            Some(participant) => (200, participant.to_string()),
            None => (
                404,
                r#"{"code":"not_found","msg":"participant does not exist"}"#.to_owned(),
            ),
        }
    }

    /// The RoomService routes, to serve or extend with more.
    pub fn router(self: &Arc<Self>) -> axum::Router {
        let (a, b, c) = (self.clone(), self.clone(), self.clone());
        axum::Router::new()
            .route(
                "/twirp/livekit.RoomService/ListRooms",
                post(move |Json(body): Json<Value>| async move {
                    let filter = body["names"]
                        .as_array()
                        .map(|n| {
                            n.iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(",")
                        })
                        .unwrap_or_default();
                    a.record("ListRooms", &filter);
                    a.stall().await;
                    reply(a.list_rooms(&body))
                }),
            )
            .route(
                "/twirp/livekit.RoomService/ListParticipants",
                post(move |Json(body): Json<Value>| async move {
                    let room = body["room"].as_str().unwrap_or_default().to_owned();
                    b.record("ListParticipants", &room);
                    b.stall().await;
                    reply(b.list_participants(&room))
                }),
            )
            .route(
                "/twirp/livekit.RoomService/GetParticipant",
                post(move |Json(body): Json<Value>| async move {
                    let room = body["room"].as_str().unwrap_or_default().to_owned();
                    c.record("GetParticipant", &room);
                    c.stall().await;
                    reply(c.get_participant(&room, body["identity"].as_str().unwrap_or_default()))
                }),
            )
    }

    /// Serves [`Self::router`] on a local port; the URL is the LiveKit API URL.
    pub async fn serve(self: &Arc<Self>) -> (String, tokio::task::JoinHandle<()>) {
        serve(self.router()).await
    }
}

/// Serves `app` on a local port.
pub async fn serve(app: axum::Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("local listener");
    let url = format!("http://{}", listener.local_addr().expect("local address"));
    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("fake LiveKit serves");
    });
    (url, task)
}

fn room(name: &str, count: u32) -> Value {
    json!({ "name": name, "sid": format!("RM_{name}"), "num_participants": count })
}

fn reply((status, body): Reply) -> axum::response::Response {
    axum::response::Response::builder()
        .status(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR))
        .header("content-type", "application/json")
        .body(axum::body::Body::from(body))
        .unwrap_or_default()
}
