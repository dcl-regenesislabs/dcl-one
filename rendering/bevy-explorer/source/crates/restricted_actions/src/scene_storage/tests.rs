use super::*;
use common::rpc::SceneStorageRequest;

fn call(method: &str, path: &str, query: Option<&str>) -> Result<StorageCall, SceneStorageError> {
    validate(method, path, query, None, None)
}

#[test]
fn accepts_the_storage_routes_as_given() {
    for path in [
        "/values",
        "/values/key",
        "/values/a%2Fb%20c",
        "/players/0xabc/values/k",
        "/env/MY_KEY",
        "/values/v1.2",
    ] {
        let valid = call("get", path, None).unwrap();
        assert_eq!((valid.method.as_str(), valid.path.as_str()), ("GET", path));
    }
    let valid = call("Delete", "/values/k", Some("prefix=a%2F&limit=5")).unwrap();
    assert_eq!(valid.method, "DELETE");
    assert_eq!(valid.query.as_deref(), Some("prefix=a%2F&limit=5"));
    // an empty query is no query
    assert_eq!(call("GET", "/values", Some("")).unwrap().query, None);
}

#[test]
fn refuses_anything_but_a_storage_route() {
    for path in [
        "",
        "values",
        "/",
        "/content/x",
        "/Values/k",
        "/valuesx",
        "//values",
        "/values//k",
        "/values/",
        "/values/.",
        "/values/..",
        "/values/%2e%2E",
        "/values/%2E",
        "/values/../env/k",
        "/values/a b",
        "/values/a\\b",
        "/values/a?b",
        "/values/a#b",
        "/values/%zz",
        "/values/%2",
        "/values/ü",
        "https://storage.example/values",
    ] {
        assert_eq!(
            call("GET", path, None),
            Err(SceneStorageError::InvalidRequest),
            "{path:?}"
        );
    }
    let long = format!("/values/{}", "a".repeat(MAX_PATH_BYTES));
    assert_eq!(
        call("GET", &long, None),
        Err(SceneStorageError::InvalidRequest)
    );
}

#[test]
fn refuses_other_methods_and_malformed_queries_bodies_and_types() {
    for method in ["HEAD", "PATCH", "OPTIONS", "", "GET "] {
        assert_eq!(
            call(method, "/values", None),
            Err(SceneStorageError::InvalidRequest),
            "{method:?}"
        );
    }
    for query in ["a=b#c", "a=%zz", "a b", "a=\n"] {
        assert_eq!(
            call("GET", "/values", Some(query)),
            Err(SceneStorageError::InvalidRequest),
            "{query:?}"
        );
    }
    let too_big = vec![0; MAX_REQUEST_BYTES + 1];
    assert_eq!(
        validate("PUT", "/values/k", None, Some(too_big), None),
        Err(SceneStorageError::InvalidRequest)
    );
    assert!(validate(
        "PUT",
        "/values/k",
        None,
        Some(vec![0; MAX_REQUEST_BYTES]),
        None
    )
    .is_ok());
    for content_type in ["", "a\r\nx-injected: 1"] {
        assert_eq!(
            validate(
                "PUT",
                "/values/k",
                None,
                None,
                Some(content_type.to_owned())
            ),
            Err(SceneStorageError::InvalidRequest),
            "{content_type:?}"
        );
    }
}

#[test]
fn matches_exactly_the_two_hardcoded_https_hosts() {
    for (uri, route) in [
        (
            "https://storage.decentraland.org/values/a%2Fb?x=%20",
            Some(("/values/a%2Fb", Some("x=%20"))),
        ),
        (
            "https://storage.decentraland.zone/env/K",
            Some(("/env/K", None)),
        ),
        // a host is any case, and an explicit default port is the default port
        (
            "https://STORAGE.Decentraland.ORG/values",
            Some(("/values", None)),
        ),
        (
            "https://storage.decentraland.org:443/values",
            Some(("/values", None)),
        ),
        (
            "https://storage.decentraland.org/values#f",
            Some(("/values", None)),
        ),
        ("https://storage.decentraland.org:8443/values", None),
        ("http://storage.decentraland.org/values", None),
        ("https://user@storage.decentraland.org/values", None),
        ("https://user:pw@storage.decentraland.org/values", None),
        ("https://storage.decentraland.org./values", None),
        ("https://storage.decentraland.org.example.com/values", None),
        ("https://storage.decentraland.today/values", None),
        ("https://storage.example/values", None),
        // a preview realm's storage
        ("http://localhost:8000/values", None),
        ("http://127.0.0.1:8000/values", None),
        ("not a url", None),
    ] {
        let found = hardcoded_storage_route(uri);
        assert_eq!(
            found.as_ref().map(|(p, q)| (p.as_str(), q.as_deref())),
            route,
            "{uri}"
        );
    }
}

fn signed_fetch(uri: &str, body: Option<&str>) -> SignRequest {
    SignRequest {
        method: "PUT".into(),
        uri: uri.into(),
        body_hash: body.map(|_| "a".repeat(64)),
        body: body.map(str::to_owned),
        content_type: Some("application/json".into()),
        takes_performed: true,
        response: RpcResultSender::channel().0,
    }
}

fn get_headers(uri: &str, body: Option<&str>) -> SignRequest {
    SignRequest {
        body: None,
        content_type: None,
        takes_performed: false,
        ..signed_fetch(uri, body)
    }
}

#[test]
fn only_a_servers_signed_fetch_to_a_hardcoded_host_is_a_storage_request() {
    let to_storage = RpcCall::SignRequest(signed_fetch(
        "https://storage.decentraland.org/values/k?x=1",
        Some("{}"),
    ));
    let Some((Reply::SignedFetch(_), Ok(call))) = storage_request(&to_storage, true) else {
        panic!("a server sends it itself")
    };
    assert_eq!(
        call,
        StorageCall {
            method: "PUT".into(),
            path: "/values/k".into(),
            query: Some("x=1".into()),
            body: Some(b"{}".to_vec()),
            content_type: Some("application/json".into()),
        }
    );
    // clients sign it as any other
    assert!(storage_request(&to_storage, false).is_none());
    // getHeaders is signed, never sent
    let headers_only = RpcCall::SignRequest(get_headers(
        "https://storage.decentraland.org/values/k?x=1",
        Some("{}"),
    ));
    assert!(storage_request(&headers_only, true).is_none());
    // other hosts are signed as before
    let elsewhere = RpcCall::SignRequest(signed_fetch("https://storage.example/values/k", None));
    assert!(storage_request(&elsewhere, true).is_none());
    // a path that is no storage route is the engine's to answer
    let other = RpcCall::SignRequest(signed_fetch(
        "https://storage.decentraland.zone/content",
        None,
    ));
    assert!(matches!(
        storage_request(&other, true),
        Some((_, Err(SceneStorageError::InvalidRequest)))
    ));
    // a signed body that did not cross is refused
    let mut unsent = signed_fetch("https://storage.decentraland.org/values/k", Some("{}"));
    unsent.body = None;
    assert!(matches!(
        storage_request(&RpcCall::SignRequest(unsent), true),
        Some((_, Err(SceneStorageError::InvalidRequest)))
    ));
    // SceneStorage is always a storage request
    let scene_storage = RpcCall::SceneStorage(SceneStorageRequest {
        method: "GET".into(),
        path: "/env/K".into(),
        query: None,
        body: None,
        content_type: None,
        response: RpcResultSender::channel().0,
    });
    assert!(matches!(
        storage_request(&scene_storage, false),
        Some((Reply::SceneStorage(_), Ok(_)))
    ));
}

#[test]
fn a_signed_fetch_sees_refused_routes_as_the_service_would_answer_them() {
    let refused = |error| as_fetch_answer(SceneStorageAnswer::refused(error));
    assert_eq!(refused(SceneStorageError::InvalidRequest).status, Some(404));
    assert_eq!(refused(SceneStorageError::RateLimited).status, Some(429));
    for error in [SceneStorageError::Unavailable, SceneStorageError::Network] {
        assert_eq!(refused(error), SceneStorageAnswer::refused(error));
    }
    let answered = SceneStorageAnswer::answered(200, b"x".to_vec(), None);
    assert_eq!(as_fetch_answer(answered.clone()), answered);
}

#[test]
fn only_an_https_or_in_cluster_storage_service_without_credentials_is_sent_to() {
    for storage in [
        "http://storage.example",
        "https://user:pw@storage.example",
        "https://storage.example/?x=1",
        "storage.example",
    ] {
        assert!(storage_base(storage).is_err(), "{storage}");
    }
    assert!(storage_base("https://storage.example").is_ok());
    assert!(storage_base("https://storage.example:8443/world-storage").is_ok());
    let in_cluster =
        storage_base("http://gateway-storage.catalyst.svc.cluster.local:8081").unwrap();
    assert_eq!(
        in_cluster.as_str(),
        "http://gateway-storage.catalyst.svc.cluster.local:8081/"
    );
}

#[test]
fn an_http_storage_service_is_only_the_exact_in_cluster_form() {
    const ORIGIN: &str = "http://gateway-storage.catalyst.svc.cluster.local:8081/";
    for good in [
        "http://gateway-storage.catalyst.svc.cluster.local:8081",
        "http://gateway-storage.catalyst.svc.cluster.local:8081/",
        // other spellings of that origin, as the url parser writes them
        " http://gateway-storage.catalyst.svc.cluster.local:8081 ",
        "HTTP://Gateway-Storage.Catalyst.SVC.cluster.local:8081",
        "http://gateway-storage.catalyst.svc.cluster.local:08081",
        "http://%67ateway-storage.catalyst.svc.cluster.local:8081",
    ] {
        assert_eq!(storage_base(good).unwrap().as_str(), ORIGIN, "{good}");
    }
    for good in [
        "http://gateway-storage.catalyst.svc.cluster.local",
        "http://gateway-storage.catalyst.svc.cluster.local:80",
        "http://a.b.svc.cluster.local:65535",
        "http://s3.ns-1.svc.cluster.local:1",
    ] {
        assert!(storage_base(good).is_ok(), "{good}");
    }
    let long = "a".repeat(64);
    for bad in [
        // short forms
        "http://gateway-storage.catalyst",
        "http://gateway-storage.catalyst.svc",
        "http://gateway-storage.catalyst.svc.cluster",
        "http://catalyst.svc.cluster.local",
        "http://x.gateway-storage.catalyst.svc.cluster.local",
        // trailing dot, labels
        "http://gateway-storage.catalyst.svc.cluster.local.",
        "http://gateway-storage.catalyst.svc.cluster.local.:8081",
        "http://-gw.catalyst.svc.cluster.local",
        "http://gw-.catalyst.svc.cluster.local",
        "http://gw_storage.catalyst.svc.cluster.local",
        "http://.catalyst.svc.cluster.local",
        &format!("http://{long}.catalyst.svc.cluster.local"),
        // IP literals
        "http://10.0.0.1:8081",
        "http://[fd00::1]:8081",
        // ports
        "http://gateway-storage.catalyst.svc.cluster.local:0",
        "http://gateway-storage.catalyst.svc.cluster.local:65536",
        "http://gateway-storage.catalyst.svc.cluster.local:+8081",
        // path, credentials, query, fragment
        "http://gateway-storage.catalyst.svc.cluster.local:8081/world-storage",
        "http://gateway-storage.catalyst.svc.cluster.local:8081//",
        "http://user:pw@gateway-storage.catalyst.svc.cluster.local:8081",
        "http://user@gateway-storage.catalyst.svc.cluster.local:8081",
        "http://gateway-storage.catalyst.svc.cluster.local:8081?x=1",
        "http://gateway-storage.catalyst.svc.cluster.local:8081/?x=1",
        "http://gateway-storage.catalyst.svc.cluster.local:8081#x",
        // http to any other host
        "http://storage.example.com",
        "HTTP://STORAGE.EXAMPLE.COM",
        "http://localhost:8081",
        "gateway-storage.catalyst.svc.cluster.local:8081",
    ] {
        assert!(storage_base(bad).is_err(), "{bad}");
    }
    // the in-cluster form is http only
    let https = url::Url::parse("https://gateway-storage.catalyst.svc.cluster.local:8081").unwrap();
    assert!(!in_cluster_http_origin(&https));
}

#[test]
fn the_target_is_the_base_path_then_the_route_as_given() {
    let route = call("PUT", "/players/0xab/values/a%2Fb%2e", Some("x=%2F&y")).unwrap();
    for (base, expected) in [
        (
            "https://storage.example",
            "https://storage.example/players/0xab/values/a%2Fb%2e?x=%2F&y",
        ),
        (
            "https://storage.example:8443/world-storage/",
            "https://storage.example:8443/world-storage/players/0xab/values/a%2Fb%2e?x=%2F&y",
        ),
    ] {
        let url = target_url(&storage_base(base).unwrap(), &route).unwrap();
        assert_eq!(url.as_str(), expected);
    }
}

fn delegation(expiration: i64) -> StorageDelegation {
    let mut ephemeral = wallet::Wallet::default();
    ephemeral.finalize_as_guest_with_seed([7; 32]);
    StorageDelegation {
        wallet: ephemeral,
        scope_header: "scope".to_owned(),
        meta: r#"{"signer":"dcl:authoritative-server"}"#.to_owned(),
        world: "world.dcl.eth".to_owned(),
        scene_id: "scene".to_owned(),
        parcel: "0,0".to_owned(),
        expiration,
    }
}

#[test]
fn storage_is_unavailable_unless_a_server_holds_the_scenes_delegation() {
    let delegations = StorageDelegations {
        by_scene: std::collections::HashMap::from([
            ("scene".to_owned(), delegation(i64::MAX)),
            ("lapsed".to_owned(), delegation(10)),
        ]),
        fallback: None,
    };
    assert!(delegation_for(Some(&delegations), true, "scene", 100).is_some());
    // a client, no delegations, another scene, a lapsed one
    assert!(delegation_for(Some(&delegations), false, "scene", 100).is_none());
    assert!(delegation_for(None, true, "scene", 100).is_none());
    assert!(delegation_for(Some(&delegations), true, "other", 100).is_none());
    assert!(delegation_for(Some(&delegations), true, "lapsed", 100).is_none());

    let valid = || call("GET", "/values/k", None);
    let storage = "https://storage.example";
    assert_eq!(
        admit(valid(), None, 0, storage).err().unwrap(),
        SceneStorageError::Unavailable
    );
    // with no delegation, nothing about the request is told
    assert_eq!(
        admit(call("GET", "/content", None), None, 0, storage)
            .err()
            .unwrap(),
        SceneStorageError::Unavailable
    );
    let held = delegation(i64::MAX);
    assert_eq!(
        admit(call("GET", "/content", None), Some(&held), 0, storage)
            .err()
            .unwrap(),
        SceneStorageError::InvalidRequest
    );
    assert_eq!(
        admit(valid(), Some(&held), 0, "http://storage.example")
            .err()
            .unwrap(),
        SceneStorageError::Unavailable
    );
    // an http storage service is refused per request unless it is the in-cluster form
    for refused in [
        "http://gateway-storage.catalyst.svc.cluster.local:8081/world-storage",
        "http://gateway-storage.catalyst.svc.cluster.local.:8081",
        "http://10.0.0.1:8081",
    ] {
        assert_eq!(
            admit(valid(), Some(&held), 0, refused).err().unwrap(),
            SceneStorageError::Unavailable,
            "{refused}"
        );
    }
    let in_cluster = "http://gateway-storage.catalyst.svc.cluster.local:8081";
    let (url, _, _) = admit(valid(), Some(&held), 0, in_cluster).unwrap();
    assert_eq!(url.as_str(), format!("{in_cluster}/values/k"));
    let (url, _, _) = admit(valid(), Some(&held), MAX_IN_FLIGHT_PER_SCENE - 1, storage).unwrap();
    assert_eq!(url.as_str(), "https://storage.example/values/k");
    assert_eq!(
        admit(valid(), Some(&held), MAX_IN_FLIGHT_PER_SCENE, storage)
            .err()
            .unwrap(),
        SceneStorageError::RateLimited
    );
}

#[test]
fn the_in_flight_cap_is_above_a_scenes_own_fetch_slots() {
    const SCENE_FETCH_SLOTS: usize = 5;
    const { assert!(MAX_IN_FLIGHT_PER_SCENE > SCENE_FETCH_SLOTS) };
    const { assert!(remote::MAX_RESPONSE_BYTES >= 10 * 1024 * 1024) };
}

// ---- the system, as a client's engine runs it ----

fn app() -> App {
    bevy::tasks::IoTaskPool::get_or_init(bevy::tasks::TaskPool::new);
    let mut app = App::new();
    app.add_plugins(common::util::UtilsPlugin)
        .add_event::<RpcCallEvent>()
        .add_systems(Update, (handle_scene_storage, answer_scene_storage).chain());
    app
}

#[test]
fn a_client_answers_scene_storage_unavailable_and_leaves_signed_fetches_alone() {
    let mut app = app();
    let scene = app.world_mut().spawn_empty().id();
    let origin = RpcOrigin::Scene {
        entity: scene,
        hash: "scene".into(),
    };
    let (response, mut answer) = RpcResultSender::channel();
    app.world_mut().send_event(RpcCallEvent {
        origin: origin.clone(),
        call: RpcCall::SceneStorage(SceneStorageRequest {
            method: "GET".into(),
            path: "/values/k".into(),
            query: None,
            body: None,
            content_type: None,
            response,
        }),
    });
    let (response, mut fetched) = RpcResultSender::channel();
    let mut request = signed_fetch("https://storage.decentraland.org/values/k", None);
    request.response = response;
    app.world_mut().send_event(RpcCallEvent {
        origin,
        call: RpcCall::SignRequest(request),
    });
    app.update();

    assert_eq!(
        answer.try_recv().unwrap(),
        SceneStorageAnswer::refused(SceneStorageError::Unavailable)
    );
    // `handle_sign_request` answers it
    assert!(matches!(
        fetched.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
}

/// A scene's signing requests to the configured storage service, when that is not a hardcoded
/// host, are signed as for any other host, with the engine wallet: never with the storage
/// delegation, which only `~system/SceneStorage` and the hardcoded-host path use.
#[test]
fn signing_requests_to_the_configured_storage_service_get_no_delegation() {
    use bevy::asset::io::memory::MemoryAssetReader;
    use common::base_domain::{service, set_services, Service};

    const STORAGE: &str = "https://storage.example";
    set_services([(Service::Storage, STORAGE)]).unwrap();
    assert_eq!(service(Service::Storage), STORAGE);

    bevy::tasks::IoTaskPool::get_or_init(bevy::tasks::TaskPool::new);
    let ipfs = ipfs::IpfsResource {
        inner: std::sync::Arc::new(ipfs::IpfsIo::new(
            false,
            Box::new(MemoryAssetReader { root: default() }),
            None,
            default(),
            1,
            tokio::sync::mpsc::unbounded_channel().0,
        )),
    };
    ipfs.add_collection(
        "scene".into(),
        default(),
        None,
        Some(r#"{"main":"bin/index.js","scene":{"base":"0,0","parcels":["0,0"]}}"#.into()),
    );
    let mut engine = wallet::Wallet::default();
    engine.finalize_as_guest_with_seed([9; 32]);
    let mut profile = comms::profile::CurrentUserProfile::default();
    profile.profile = Some(default());

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .add_event::<RpcCallEvent>()
        .add_event::<system_bridge::SystemApi>()
        .insert_resource(ipfs)
        .insert_resource(engine)
        .insert_resource(profile)
        .insert_resource(StorageDelegations {
            by_scene: std::collections::HashMap::from([("scene".to_owned(), delegation(i64::MAX))]),
            fallback: None,
        })
        .init_resource::<common::structs::CurrentRealm>()
        .init_resource::<comms::global_crdt::SceneRealms>()
        .init_resource::<comms::ServerSceneRooms>()
        .init_resource::<common::structs::PreviewMode>()
        .add_systems(Update, crate::handle_sign_request);
    let scene = app.world_mut().spawn_empty().id();
    let origin = RpcOrigin::Scene {
        entity: scene,
        hash: "scene".into(),
    };
    let uri = format!("{STORAGE}/values/k");
    let mut waiting = Vec::new();
    for mut request in [get_headers(&uri, None), signed_fetch(&uri, None)] {
        let (response, answer) = RpcResultSender::channel();
        request.response = response;
        app.world_mut().send_event(RpcCallEvent {
            origin: origin.clone(),
            call: RpcCall::SignRequest(request),
        });
        waiting.push(answer);
    }

    let mut signed = Vec::new();
    for _ in 0..500 {
        app.update();
        waiting.retain_mut(|rx| {
            let Ok(answer) = rx.try_recv() else {
                return true;
            };
            let Ok(SignReply::Headers(headers)) = answer else {
                panic!("signed, not sent: {answer:?}");
            };
            signed.push(headers);
            false
        });
        if waiting.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(signed.len(), 2, "both requests are signed");
    for headers in signed {
        let header = |name: &str| {
            headers
                .iter()
                .find(|(given, _)| given.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.clone())
        };
        assert_eq!(header("x-authoritative-scope"), None);
        let meta: serde_json::Value =
            serde_json::from_str(&header("x-identity-metadata").unwrap()).unwrap();
        assert_eq!(meta["signer"], "decentraland-kernel-scene");
        assert_eq!(meta["sceneId"], "scene");
    }
}

// ---- the network boundary, against local listeners ----

use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
};

/// What a listener received: the request line, lowercased headers and the body.
#[derive(Debug, Default, Clone)]
struct Received {
    line: String,
    headers: std::collections::HashMap<String, String>,
    body: Vec<u8>,
}

/// A one-request-per-connection HTTP listener on loopback that answers every request with
/// `reply` and records what it received.
fn listener(reply: Vec<u8>) -> (String, Arc<Mutex<Vec<Received>>>) {
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    std::thread::spawn(move || {
        for stream in socket.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            let head_end = loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break None;
                }
                raw.extend_from_slice(&buf[..n]);
                if let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(i);
                }
            };
            let Some(head_end) = head_end else { continue };
            let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
            let mut lines = head.split("\r\n");
            let line = lines.next().unwrap_or_default().to_owned();
            let headers: std::collections::HashMap<_, _> = lines
                .filter_map(|l| l.split_once(':'))
                .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
                .collect();
            let length: usize = headers
                .get("content-length")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let mut body = raw[head_end + 4..].to_vec();
            while body.len() < length {
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                body.extend_from_slice(&buf[..n]);
            }
            record.lock().unwrap().push(Received {
                line,
                headers,
                body,
            });
            let _ = stream.write_all(&reply);
        }
    });
    (base, seen)
}

fn http_reply(status: &str, extra: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\n{extra}content-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn run<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

/// A server's signed fetch to a hardcoded host, as the engine sends it to the storage service at
/// `base`: what it builds is what it sends.
fn shim_target(base: &str, uri: &str, body: Option<&str>) -> (url::Url, StorageCall) {
    let Some((_, Ok(call))) = storage_request(&RpcCall::SignRequest(signed_fetch(uri, body)), true)
    else {
        panic!("not a storage request")
    };
    // `storage_base` refuses a loopback listener, so it is reached through `target_url` alone
    let base = url::Url::parse(base).unwrap();
    (target_url(&base, &call).unwrap(), call)
}

#[test]
fn the_shim_sends_the_route_signed_to_the_storage_service_without_the_host() {
    let (base, seen) = listener(http_reply("201 Created", "", r#"{"ok":true}"#));
    let (url, call) = shim_target(
        &format!("{base}/world-storage"),
        "https://storage.decentraland.org/players/0xAB/values/a%2Fb%20c?x=%2F&y=1",
        Some(r#"{"v":1}"#),
    );
    let answer = run(remote::send(url, call, delegation(i64::MAX)));
    assert_eq!(
        answer,
        SceneStorageAnswer::answered(
            201,
            br#"{"ok":true}"#.to_vec(),
            Some("application/json".into())
        )
    );

    let received = seen.lock().unwrap().pop().expect("the request arrived");
    let path = "/world-storage/players/0xAB/values/a%2Fb%20c";
    assert_eq!(received.line, format!("PUT {path}?x=%2F&y=1 HTTP/1.1"));
    assert_eq!(received.body, br#"{"v":1}"#);
    assert_eq!(received.headers["content-type"], "application/json");
    assert!(!received.headers["host"].contains("decentraland"));
    // signed with the delegation, over the exact path that arrived and the body's digest
    assert_eq!(received.headers["x-authoritative-scope"], "scope");
    let link: serde_json::Value =
        serde_json::from_str(&received.headers["x-identity-auth-chain-1"]).unwrap();
    let payload = link["payload"].as_str().unwrap();
    assert!(
        payload.starts_with(&format!("put:{}:", path.to_lowercase())),
        "{payload}"
    );
    use sha2::{Digest, Sha256};
    let meta: serde_json::Value =
        serde_json::from_str(&received.headers["x-identity-metadata"]).unwrap();
    assert_eq!(
        meta["hashPayload"],
        format!("{:x}", Sha256::digest(&received.body))
    );
    assert_eq!(meta["signer"], "dcl:authoritative-server");
}

#[test]
fn a_redirect_is_never_followed_with_the_signature() {
    let (elsewhere, stolen) = listener(http_reply("200 OK", "", "{}"));
    let (base, seen) = listener(http_reply(
        "302 Found",
        &format!("location: {elsewhere}/steal\r\n"),
        "",
    ));
    let (url, call) = shim_target(&base, "https://storage.decentraland.zone/env/K", None);
    let answer = run(remote::send(url, call, delegation(i64::MAX)));
    assert_eq!(answer.status, Some(302));
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(stolen.lock().unwrap().is_empty());
}

#[test]
fn an_answer_past_the_response_cap_is_a_network_error() {
    let fits = "x".repeat(remote::MAX_RESPONSE_BYTES);
    let (base, _) = listener(http_reply("200 OK", "", &fits));
    let (url, call) = shim_target(&base, "https://storage.decentraland.org/values", None);
    let answer = run(remote::send(url, call, delegation(i64::MAX)));
    assert_eq!(
        answer.body.map(|b| b.len()),
        Some(remote::MAX_RESPONSE_BYTES)
    );

    let over = "x".repeat(remote::MAX_RESPONSE_BYTES + 1);
    let (base, _) = listener(http_reply("200 OK", "", &over));
    let (url, call) = shim_target(&base, "https://storage.decentraland.org/values", None);
    assert_eq!(
        run(remote::send(url, call, delegation(i64::MAX))),
        SceneStorageAnswer::refused(SceneStorageError::Network)
    );
}

#[test]
fn an_unreachable_storage_service_is_a_network_error() {
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    drop(socket);
    let (url, call) = shim_target(&base, "https://storage.decentraland.org/values", None);
    assert_eq!(
        run(remote::send(url, call, delegation(i64::MAX))),
        SceneStorageAnswer::refused(SceneStorageError::Network)
    );
}

// ---- the in-cluster storage service, through its own client ----
// What is not exercised: resolving a real `svc.cluster.local` name, and the client's refusal of a
// link-local or metadata address (both `common::scene_http`'s resolver).

const IN_CLUSTER: &str = "gateway-storage.catalyst.svc.cluster.local";

fn in_cluster_client() -> &'static reqwest::Client {
    let url = url::Url::parse(&format!("http://{IN_CLUSTER}:8081/values/k")).unwrap();
    remote::client_for(&url).unwrap()
}

#[test]
fn only_an_in_cluster_url_takes_the_in_cluster_client() {
    let url = |u: &str| url::Url::parse(u).unwrap();
    assert!(remote::is_in_cluster(&url(&format!(
        "http://{IN_CLUSTER}:8081/values/k"
    ))));
    for other in [
        format!("https://{IN_CLUSTER}:8081/values/k"),
        "https://storage.example/values/k".to_owned(),
        "http://10.0.0.5:8081/values/k".to_owned(),
        "http://localhost:8081/values/k".to_owned(),
    ] {
        assert!(!remote::is_in_cluster(&url(&other)), "{other}");
    }
    // `send` picks the client by the same rule
    let picked = |u: &str| remote::client_for(&url(u)).unwrap() as *const reqwest::Client;
    let https = crate::signed_service::http_client().unwrap() as *const reqwest::Client;
    assert_eq!(picked("https://storage.example/values/k"), https);
    assert_eq!(picked("http://localhost:8081/values/k"), https);
    assert_ne!(picked(&format!("http://{IN_CLUSTER}:8081/values/k")), https);
    assert_eq!(
        picked(&format!("http://{IN_CLUSTER}:8081/values/k")),
        picked(&format!("http://{IN_CLUSTER}/env/k"))
    );
}

/// A server scene's storage request, sent to the listener at `base` through `client`, by name
/// (`localhost`) so the client's resolver decides.
fn send_by_name(client: &reqwest::Client, base: &str, uri: &str) -> SceneStorageAnswer {
    let port = url::Url::parse(base).unwrap().port().unwrap();
    let (url, call) = shim_target(&format!("http://localhost:{port}"), uri, None);
    run(remote::send_with(client, url, call, delegation(i64::MAX)))
}

#[test]
fn the_in_cluster_client_reaches_a_private_address_signed_over_http() {
    let (base, seen) = listener(http_reply("200 OK", "", r#"{"v":1}"#));
    let answer = send_by_name(
        in_cluster_client(),
        &base,
        "https://storage.decentraland.org/players/0xAB/values/k?x=1",
    );
    assert_eq!(
        answer,
        SceneStorageAnswer::answered(200, br#"{"v":1}"#.to_vec(), Some("application/json".into()))
    );
    let received = seen.lock().unwrap().pop().expect("the request arrived");
    assert_eq!(received.line, "PUT /players/0xAB/values/k?x=1 HTTP/1.1");
    // the scene client's base
    assert_eq!(received.headers["user-agent"], common::util::USER_AGENT);
    assert_eq!(received.headers["x-authoritative-scope"], "scope");
    let link: serde_json::Value =
        serde_json::from_str(&received.headers["x-identity-auth-chain-1"]).unwrap();
    let payload = link["payload"].as_str().unwrap();
    assert!(
        payload.starts_with("put:/players/0xab/values/k:"),
        "{payload}"
    );
}

#[test]
fn the_https_client_never_dials_a_private_address() {
    let (base, seen) = listener(http_reply("200 OK", "", "{}"));
    let client = crate::signed_service::http_client().unwrap();
    assert_eq!(
        send_by_name(client, &base, "https://storage.decentraland.org/values"),
        SceneStorageAnswer::refused(SceneStorageError::Network)
    );
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn the_in_cluster_client_never_follows_a_redirect() {
    let (elsewhere, stolen) = listener(http_reply("200 OK", "", "{}"));
    let (base, seen) = listener(http_reply(
        "302 Found",
        &format!("location: {elsewhere}/steal\r\n"),
        "",
    ));
    let answer = send_by_name(
        in_cluster_client(),
        &base,
        "https://storage.decentraland.zone/env/K",
    );
    assert_eq!(answer.status, Some(302));
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(stolen.lock().unwrap().is_empty());
}
