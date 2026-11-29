use super::*;

use std::collections::HashSet;

use alloy::signers::{Signer, local::PrivateKeySigner};

use crate::protocol::pulse::decentraland::pulse::{
    ParcelRect, SceneListenerAoi, SceneListenerGrant, SceneListenerHandshakeRequest,
    SceneListenerUpdate,
};
use crate::pulse::listener_grant::GRANT_SKEW_MS;

const REALM: &str = "scene.dcl.eth";
const PARCELS: &str = "0,0;0,1;1,0;1,1";

fn rect(min_x: i32, min_z: i32, max_x: i32, max_z: i32) -> ParcelRect {
    ParcelRect {
        min_x,
        min_z,
        max_x,
        max_z,
    }
}

fn aoi(realm: &str, rects: Vec<ParcelRect>) -> Vec<SceneListenerAoi> {
    vec![SceneListenerAoi {
        realm: realm.into(),
        parcel_rects: rects,
    }]
}

struct Fixture {
    authority: PrivateKeySigner,
    auth_chain: Vec<u8>,
    wallet: String,
    session: String,
    now_ms: i64,
}

impl Fixture {
    async fn new() -> Self {
        let (base, wallet, now_ms) = signed_handshake_request().await;
        let auth_chain = match ClientMessage::decode(base.as_slice()).unwrap().message {
            Some(client_message::Message::Handshake(h)) => h.auth_chain,
            _ => panic!("base must be a player handshake"),
        };
        let session = crate::pulse::handshake::verify_handshake_bytes(&auth_chain, now_ms)
            .unwrap()
            .session;
        Self {
            authority: PrivateKeySigner::random(),
            auth_chain,
            wallet,
            session,
            now_ms,
        }
    }

    fn server(&self) -> PulseServer {
        let mut srv = PulseServer::new();
        srv.scene_listener_wallets = Some(HashSet::new());
        srv.scene_listener_grant_signers =
            HashSet::from([format!("{:#x}", self.authority.address())]);
        srv.peers
            .insert(1, PeerState::new(PeerConnectionState::PendingAuth, 0));
        srv
    }

    fn payload(&self, realm: &str, session: &str, parcels: &str, expires_at_ms: i64) -> String {
        let expiration = chrono::DateTime::from_timestamp_millis(expires_at_ms)
            .unwrap()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        format!(
            "Decentraland scene listener grant\nVersion: 1\nRealm: {realm}\nSceneId: bafkscene\nSession: {session}\nParcels: {parcels}\nExpiration: {expiration}"
        )
    }

    async fn sign(&self, signer: &PrivateKeySigner, payload: String) -> SceneListenerGrant {
        let signature = signer
            .sign_message(payload.as_bytes())
            .await
            .unwrap()
            .to_string();
        SceneListenerGrant { payload, signature }
    }

    async fn valid_grant(&self) -> SceneListenerGrant {
        let payload = self.payload(REALM, &self.session, PARCELS, self.now_ms + 3_600_000);
        self.sign(&self.authority, payload).await
    }

    fn handshake(&self, aoi: Vec<SceneListenerAoi>, grant: Option<SceneListenerGrant>) -> Vec<u8> {
        client_msg(client_message::Message::SceneListenerHandshake(
            SceneListenerHandshakeRequest {
                auth_chain: self.auth_chain.clone(),
                aoi,
                protocol_features: 0,
                grant,
            },
        ))
    }

    /// Admits peer 1 with a valid grant over the whole scene and applies the admission.
    async fn admitted(&self) -> PulseServer {
        let mut srv = self.server();
        let bytes = self.handshake(
            aoi(REALM, vec![rect(0, 0, 1, 1)]),
            Some(self.valid_grant().await),
        );
        let Action::AuthenticatedListener {
            wallet,
            session,
            listener,
            scope,
            ..
        } = srv.dispatch(1, channel::RELIABLE, &bytes, self.now_ms, 0)
        else {
            panic!("a valid grant is admitted");
        };
        srv.identity.set_with_session(1, wallet.clone(), session);
        let state = srv.peers.get_mut(&1).unwrap();
        state.wallet_id = Some(wallet);
        state.connection_state = PeerConnectionState::Authenticated;
        state.scene_listener = Some(listener);
        state.scene_listener_scope = scope;
        srv
    }
}

fn is_grant_rejection(action: &Action) -> bool {
    matches!(
        action,
        Action::Reject {
            reply: None,
            reason: DisconnectReason::SceneListenerGrantRejected,
        }
    )
}

#[tokio::test]
async fn a_valid_grant_admits_its_scene_and_is_pinned() {
    let f = Fixture::new().await;
    let mut srv = f.server();
    let bytes = f.handshake(
        aoi(REALM, vec![rect(0, 0, 1, 0), rect(0, 1, 0, 1)]),
        Some(f.valid_grant().await),
    );
    match srv.dispatch(1, channel::RELIABLE, &bytes, f.now_ms, 0) {
        Action::AuthenticatedListener {
            wallet,
            scope: Some(scope),
            listener,
            ..
        } => {
            assert_eq!(wallet, f.wallet);
            assert_eq!(scope.realm, REALM);
            assert_eq!(scope.scene_id, "bafkscene");
            assert_eq!(scope.parcels.len(), 4);
            assert_eq!(listener.parcel_count(), 3);
        }
        other => panic!("expected a granted listener, got {other:?}"),
    }
}

#[tokio::test]
async fn a_grant_within_the_skew_after_expiry_is_admitted() {
    let f = Fixture::new().await;
    let payload = f.payload(REALM, &f.session, PARCELS, f.now_ms - GRANT_SKEW_MS + 1_000);
    let grant = f.sign(&f.authority, payload).await;
    let mut srv = f.server();
    let bytes = f.handshake(aoi(REALM, vec![rect(0, 0, 0, 0)]), Some(grant));
    assert!(matches!(
        srv.dispatch(1, channel::RELIABLE, &bytes, f.now_ms, 0),
        Action::AuthenticatedListener { scope: Some(_), .. }
    ));
}

#[tokio::test]
async fn bad_grants_are_refused_with_the_grant_reason() {
    let f = Fixture::new().await;
    let stranger = PrivateKeySigner::random();
    let other_session = format!("{:#x}", PrivateKeySigner::random().address());
    let hour = f.now_ms + 3_600_000;
    let whole = aoi(REALM, vec![rect(0, 0, 1, 1)]);
    let valid = f.valid_grant().await;
    let mut tampered = valid.clone();
    tampered.payload = tampered.payload.replace("0,0;", "5,5;");
    let mut trailing = f.payload(REALM, &f.session, PARCELS, hour);
    trailing.push('\n');
    let cases: Vec<(&str, Vec<SceneListenerAoi>, SceneListenerGrant)> = vec![
        (
            "wrong signer",
            whole.clone(),
            f.sign(&stranger, f.payload(REALM, &f.session, PARCELS, hour))
                .await,
        ),
        (
            "expired",
            whole.clone(),
            f.sign(
                &f.authority,
                f.payload(REALM, &f.session, PARCELS, f.now_ms - GRANT_SKEW_MS - 1_000),
            )
            .await,
        ),
        (
            "longer than its lifetime",
            whole.clone(),
            f.sign(
                &f.authority,
                f.payload(REALM, &f.session, PARCELS, f.now_ms + 2 * 3_600_000),
            )
            .await,
        ),
        (
            "another session",
            whole.clone(),
            f.sign(
                &f.authority,
                f.payload(REALM, &other_session, PARCELS, hour),
            )
            .await,
        ),
        (
            "an uppercase session",
            whole.clone(),
            f.sign(
                &f.authority,
                f.payload(
                    REALM,
                    &f.session.to_uppercase().replace("0X", "0x"),
                    PARCELS,
                    hour,
                ),
            )
            .await,
        ),
        ("tampered payload", whole.clone(), tampered),
        (
            "trailing newline",
            whole.clone(),
            f.sign(&f.authority, trailing).await,
        ),
        (
            "unsigned",
            whole.clone(),
            SceneListenerGrant {
                payload: valid.payload.clone(),
                signature: String::new(),
            },
        ),
        (
            "aoi outside the parcels",
            aoi(REALM, vec![rect(0, 0, 2, 1)]),
            valid.clone(),
        ),
        (
            "aoi in another realm",
            aoi("other.dcl.eth", vec![rect(0, 0, 1, 1)]),
            valid.clone(),
        ),
        (
            "aoi in two realms",
            vec![
                whole[0].clone(),
                SceneListenerAoi {
                    realm: "other.dcl.eth".into(),
                    parcel_rects: vec![rect(0, 0, 0, 0)],
                },
            ],
            valid.clone(),
        ),
    ];
    for (case, area, grant) in cases {
        let mut srv = f.server();
        let action = srv.dispatch(
            1,
            channel::RELIABLE,
            &f.handshake(area, Some(grant)),
            f.now_ms,
            0,
        );
        assert!(is_grant_rejection(&action), "{case}: {action:?}");
        assert!(!srv.is_authenticated(1), "{case}");
    }
}

#[tokio::test]
async fn grants_are_refused_when_no_signer_is_configured() {
    let f = Fixture::new().await;
    let mut srv = f.server();
    srv.scene_listener_grant_signers.clear();
    let bytes = f.handshake(
        aoi(REALM, vec![rect(0, 0, 0, 0)]),
        Some(f.valid_grant().await),
    );
    assert!(is_grant_rejection(&srv.dispatch(
        1,
        channel::RELIABLE,
        &bytes,
        f.now_ms,
        0
    )));
}

#[tokio::test]
async fn an_allow_listed_wallet_is_admitted_unscoped_but_a_bad_grant_still_refuses_it() {
    let f = Fixture::new().await;
    let area = aoi("anywhere", vec![rect(10, 10, 20, 20)]);

    let mut srv = f.server();
    srv.scene_listener_wallets = Some(HashSet::from([f.wallet.clone()]));
    assert!(matches!(
        srv.dispatch(
            1,
            channel::RELIABLE,
            &f.handshake(area.clone(), None),
            f.now_ms,
            0
        ),
        Action::AuthenticatedListener { scope: None, .. }
    ));

    let mut srv = f.server();
    srv.scene_listener_wallets = Some(HashSet::from([f.wallet.clone()]));
    let action = srv.dispatch(
        1,
        channel::RELIABLE,
        &f.handshake(area, Some(f.valid_grant().await)),
        f.now_ms,
        0,
    );
    assert!(is_grant_rejection(&action), "{action:?}");
}

#[tokio::test]
async fn the_development_wallets_open_an_unscoped_listener() {
    let f = Fixture::new().await;
    let mut srv = PulseServer::new();
    let wallet = f.wallet.clone();
    crate::pulse::env::apply_scene_listener_env(&mut srv, &|key| {
        (key == "PULSE_SCENE_LISTENER_WALLETS").then(|| wallet.clone())
    })
    .unwrap();
    assert!(srv.scene_listener_grant_signers.is_empty());
    srv.peers
        .insert(1, PeerState::new(PeerConnectionState::PendingAuth, 0));
    let bytes = f.handshake(aoi("anywhere", vec![rect(0, 0, 3, 3)]), None);
    assert!(matches!(
        srv.dispatch(1, channel::RELIABLE, &bytes, f.now_ms, 0),
        Action::AuthenticatedListener { scope: None, .. }
    ));
}

#[tokio::test]
async fn the_authoritative_address_signs_grants() {
    let f = Fixture::new().await;
    let mut srv = PulseServer::new();
    let authority = format!("{:#x}", f.authority.address());
    crate::pulse::env::apply_scene_listener_env(&mut srv, &|key| {
        (key == "AUTHORITATIVE_SERVER_ADDRESS").then(|| authority.clone())
    })
    .unwrap();
    srv.peers
        .insert(1, PeerState::new(PeerConnectionState::PendingAuth, 0));
    let granted = f.handshake(
        aoi(REALM, vec![rect(0, 0, 1, 1)]),
        Some(f.valid_grant().await),
    );
    assert!(matches!(
        srv.dispatch(1, channel::RELIABLE, &granted, f.now_ms, 0),
        Action::AuthenticatedListener { scope: Some(_), .. }
    ));
}

#[tokio::test]
async fn a_wallet_with_neither_grant_nor_listing_is_refused_with_the_grant_reason() {
    let f = Fixture::new().await;
    let mut srv = f.server();
    let action = srv.dispatch(
        1,
        channel::RELIABLE,
        &f.handshake(aoi(REALM, vec![rect(0, 0, 0, 0)]), None),
        f.now_ms,
        0,
    );
    assert!(is_grant_rejection(&action), "{action:?}");
}

fn update(srv: &mut PulseServer, area: Vec<SceneListenerAoi>, now: u32) -> (Action, String) {
    let bytes = client_msg(client_message::Message::SceneListenerUpdate(
        SceneListenerUpdate { aoi: area },
    ));
    let mut action = Action::Ignore;
    let rendered = crate::pulse::metrics::render_recorded(|| {
        action = srv.dispatch(1, channel::RELIABLE, &bytes, 0, now);
    });
    (action, rendered)
}

fn observed(srv: &PulseServer) -> HashSet<(String, i32)> {
    srv.peers[&1]
        .scene_listener
        .as_ref()
        .unwrap()
        .parcels_by_realm
        .iter()
        .flat_map(|(realm, parcels)| parcels.iter().map(move |p| (realm.clone(), *p)))
        .collect()
}

#[tokio::test]
async fn updates_are_clipped_to_the_pinned_grant_and_counted() {
    let f = Fixture::new().await;
    let mut srv = f.admitted().await;
    let enc = |x, z| (REALM.to_string(), srv.encoder.encode(x, z));
    let inside: HashSet<_> = [enc(0, 0), enc(1, 0)].into();
    let clipped: HashSet<_> = [enc(1, 0), enc(1, 1)].into();

    let (action, metrics) = update(&mut srv, aoi(REALM, vec![rect(0, 0, 1, 0)]), 1_000);
    assert_eq!(action, Action::Applied);
    assert_eq!(observed(&srv), inside);
    assert!(
        !metrics.contains("pulse_scene_listener_aoi_clipped_total 1"),
        "{metrics}"
    );

    let mut area = aoi(REALM, vec![rect(1, 0, 5, 5)]);
    area.push(SceneListenerAoi {
        realm: "other.dcl.eth".into(),
        parcel_rects: vec![rect(0, 0, 0, 0)],
    });
    let (action, metrics) = update(&mut srv, area, 2_000);
    assert_eq!(action, Action::Applied);
    assert_eq!(observed(&srv), clipped);
    assert!(
        metrics.contains("pulse_scene_listener_aoi_clipped_total 1"),
        "{metrics}"
    );

    let (action, metrics) = update(&mut srv, aoi(REALM, vec![rect(40, 40, 41, 41)]), 3_000);
    assert_eq!(action, Action::Applied, "clipped to nothing still applies");
    assert!(observed(&srv).is_empty());
    assert!(
        metrics.contains("pulse_scene_listener_aoi_clipped_total 1"),
        "{metrics}"
    );
    assert!(srv.peers[&1].scene_listener_scope.is_some());
}

#[tokio::test]
async fn the_grant_stays_pinned_past_its_expiry() {
    let f = Fixture::new().await;
    let mut srv = f.admitted().await;
    let past_expiry = u32::try_from(2 * 3_600_000).unwrap();
    let (action, _) = update(&mut srv, aoi(REALM, vec![rect(0, 0, 1, 1)]), past_expiry);
    assert_eq!(action, Action::Applied);
    assert_eq!(observed(&srv).len(), 4);
}
