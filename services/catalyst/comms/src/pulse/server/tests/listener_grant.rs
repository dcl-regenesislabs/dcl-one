use super::*;

use std::collections::{BTreeSet, HashSet};

use alloy::signers::{Signer, local::PrivateKeySigner};

use crate::protocol::pulse::decentraland::pulse::{
    ParcelRect, SceneListenerAoi, SceneListenerGrant, SceneListenerHandshakeRequest,
    SceneListenerUpdate,
};
use crate::pulse::hardening::{
    DEFAULT_SCENE_LISTENER_MAX_PARCELS, IpWhitelist, SCENE_LISTENER_EXEMPT_MAX_AOI_BYTES,
    SCENE_LISTENER_REALM_BUDGET_COST,
};
use crate::pulse::listener_grant::{
    GRANT_MAX_LIFETIME_MS, GRANT_SKEW_MS, MAX_GRANT_PAYLOAD_BYTES, area, decompose,
};

const REALM: &str = "scene.dcl.eth";
/// The 2x2 scene at 0,0.
const RECTS: &str = "0,0,1,1";
const HOUR_MS: i64 = 3_600_000;
/// Pulse's largest reliable message (`transport::webtransport::config::DEFAULT_MAX_MESSAGE_BYTES`).
const FRAME_BYTES: usize = 4096;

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

fn rects_line(rects: &[ParcelRect]) -> String {
    rects
        .iter()
        .map(|r| format!("{},{},{},{}", r.min_x, r.min_z, r.max_x, r.max_z))
        .collect::<Vec<_>>()
        .join(";")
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

    fn payload(&self, realm: &str, session: &str, rects: &str, expires_at_ms: i64) -> String {
        let expiration = chrono::DateTime::from_timestamp_millis(expires_at_ms)
            .unwrap()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        format!(
            "Decentraland scene listener grant\nVersion: 1\nRealm: {realm}\nSceneId: bafkreiaxjnx5gyuh4w4kiahk3xqpqyywuqzwbgfiu6jowwcbylt4zaajsy\nSession: {session}\nRects: {rects}\nExpiration: {expiration}"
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

    async fn grant(&self, realm: &str, rects: &str) -> SceneListenerGrant {
        let payload = self.payload(realm, &self.session, rects, self.now_ms + HOUR_MS);
        self.sign(&self.authority, payload).await
    }

    async fn valid_grant(&self) -> SceneListenerGrant {
        self.grant(REALM, RECTS).await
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

    /// Applies an admission to peer `peer` as the server's `apply` does.
    fn admit(srv: &mut PulseServer, peer: u32, action: Action) {
        let Action::AuthenticatedListener {
            wallet,
            session,
            listener,
            scope,
            ..
        } = action
        else {
            panic!("expected a listener admission, got {action:?}");
        };
        srv.identity.set_with_session(peer, wallet.clone(), session);
        let state = srv.peers.get_mut(&peer).unwrap();
        state.wallet_id = Some(wallet);
        state.connection_state = PeerConnectionState::Authenticated;
        state.scene_listener = Some(listener);
        if let Some(scope) = &scope {
            srv.track_listener_grant(peer, scope);
        }
        srv.peers.get_mut(&peer).unwrap().scene_listener_scope = scope;
    }

    /// Peer 1 admitted with a valid grant over the whole scene.
    async fn admitted(&self) -> PulseServer {
        let mut srv = self.server();
        let bytes = self.handshake(
            aoi(REALM, vec![rect(0, 0, 1, 1)]),
            Some(self.valid_grant().await),
        );
        let action = srv.dispatch(1, channel::RELIABLE, &bytes, self.now_ms, 0);
        Self::admit(&mut srv, 1, action);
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

fn is_auth_failure(action: &Action) -> bool {
    matches!(
        action,
        Action::Reject {
            reply: None,
            reason: DisconnectReason::AuthFailed,
        }
    )
}

fn is_field_rejection(action: &Action) -> bool {
    matches!(
        action,
        Action::Reject {
            reply: None,
            reason: DisconnectReason::InvalidSceneListenerField,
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
            assert_eq!(scope.rects, vec![rect(0, 0, 1, 1)]);
            assert_eq!(listener.parcel_count(), 3);
        }
        other => panic!("expected a granted listener, got {other:?}"),
    }
}

#[tokio::test]
async fn a_grant_within_the_skew_after_expiry_is_admitted() {
    let f = Fixture::new().await;
    let payload = f.payload(REALM, &f.session, RECTS, f.now_ms - GRANT_SKEW_MS + 1_000);
    let grant = f.sign(&f.authority, payload).await;
    let mut srv = f.server();
    let bytes = f.handshake(aoi(REALM, vec![rect(0, 0, 0, 0)]), Some(grant));
    assert!(matches!(
        srv.dispatch(1, channel::RELIABLE, &bytes, f.now_ms, 0),
        Action::AuthenticatedListener { scope: Some(_), .. }
    ));
}

/// `Expiration` may be at most the lifetime plus the skew ahead of the server's clock.
#[tokio::test]
async fn a_grant_at_the_lifetime_ceiling_is_admitted() {
    let f = Fixture::new().await;
    let ceiling = f.now_ms + GRANT_MAX_LIFETIME_MS + GRANT_SKEW_MS;
    let payload = f.payload(REALM, &f.session, RECTS, ceiling - 1_000);
    let grant = f.sign(&f.authority, payload).await;
    let mut srv = f.server();
    let bytes = f.handshake(aoi(REALM, vec![rect(0, 0, 0, 0)]), Some(grant));
    assert!(matches!(
        srv.dispatch(1, channel::RELIABLE, &bytes, f.now_ms, 0),
        Action::AuthenticatedListener { scope: Some(_), .. }
    ));
}

/// The realm is bound exactly as the realm's `about` names it; case is not folded.
#[tokio::test]
async fn the_realm_is_compared_exactly() {
    let f = Fixture::new().await;
    let grant = f.grant("MyWorld.dcl.eth", RECTS).await;
    let mut srv = f.server();
    let exact = f.handshake(
        aoi("MyWorld.dcl.eth", vec![rect(0, 0, 1, 1)]),
        Some(grant.clone()),
    );
    assert!(matches!(
        srv.dispatch(1, channel::RELIABLE, &exact, f.now_ms, 0),
        Action::AuthenticatedListener { scope: Some(_), .. }
    ));
    let mut srv = f.server();
    let folded = f.handshake(aoi("myworld.dcl.eth", vec![rect(0, 0, 1, 1)]), Some(grant));
    assert!(is_grant_rejection(&srv.dispatch(
        1,
        channel::RELIABLE,
        &folded,
        f.now_ms,
        0
    )));
}

#[tokio::test]
async fn bad_grants_are_refused_with_the_grant_reason() {
    let f = Fixture::new().await;
    let stranger = PrivateKeySigner::random();
    let other_session = format!("{:#x}", PrivateKeySigner::random().address());
    let hour = f.now_ms + HOUR_MS;
    let whole = aoi(REALM, vec![rect(0, 0, 1, 1)]);
    let valid = f.valid_grant().await;
    let mut tampered = valid.clone();
    tampered.payload = tampered.payload.replace("Rects: 0,0,1,1", "Rects: 0,0,1,2");
    let mut trailing = f.payload(REALM, &f.session, RECTS, hour);
    trailing.push('\n');
    let old_format = f
        .payload(REALM, &f.session, RECTS, hour)
        .replace("Rects: 0,0,1,1", "Parcels: 0,0;0,1;1,0;1,1");
    let cases: Vec<(&str, &str, Vec<SceneListenerAoi>, SceneListenerGrant)> = vec![
        (
            "wrong signer",
            "grant_signer",
            whole.clone(),
            f.sign(&stranger, f.payload(REALM, &f.session, RECTS, hour))
                .await,
        ),
        (
            "expired",
            "grant_expired",
            whole.clone(),
            f.sign(
                &f.authority,
                f.payload(REALM, &f.session, RECTS, f.now_ms - GRANT_SKEW_MS - 1_000),
            )
            .await,
        ),
        (
            "longer than its lifetime",
            "grant_expired",
            whole.clone(),
            f.sign(
                &f.authority,
                f.payload(REALM, &f.session, RECTS, f.now_ms + 2 * HOUR_MS),
            )
            .await,
        ),
        (
            "another session",
            "grant_session",
            whole.clone(),
            f.sign(&f.authority, f.payload(REALM, &other_session, RECTS, hour))
                .await,
        ),
        (
            "an uppercase session",
            "grant_malformed",
            whole.clone(),
            f.sign(
                &f.authority,
                f.payload(
                    REALM,
                    &f.session.to_uppercase().replace("0X", "0x"),
                    RECTS,
                    hour,
                ),
            )
            .await,
        ),
        (
            "overlapping rects",
            "grant_malformed",
            whole.clone(),
            f.sign(
                &f.authority,
                f.payload(REALM, &f.session, "0,0,1,1;1,1,2,2", hour),
            )
            .await,
        ),
        (
            "unsorted rects",
            "grant_malformed",
            whole.clone(),
            f.sign(
                &f.authority,
                f.payload(REALM, &f.session, "2,2,2,2;0,0,1,1", hour),
            )
            .await,
        ),
        (
            "the parcels-list format",
            "grant_malformed",
            whole.clone(),
            f.sign(&f.authority, old_format).await,
        ),
        ("tampered payload", "grant_signer", whole.clone(), tampered),
        (
            "trailing newline",
            "grant_malformed",
            whole.clone(),
            f.sign(&f.authority, trailing).await,
        ),
        (
            "unsigned",
            "grant_malformed",
            whole.clone(),
            SceneListenerGrant {
                payload: valid.payload.clone(),
                signature: String::new(),
            },
        ),
        (
            "aoi outside the parcels",
            "grant_out_of_scope",
            aoi(REALM, vec![rect(0, 0, 2, 1)]),
            valid.clone(),
        ),
        (
            "aoi in another realm",
            "grant_out_of_scope",
            aoi("other.dcl.eth", vec![rect(0, 0, 1, 1)]),
            valid.clone(),
        ),
        (
            "aoi in two realms",
            "grant_out_of_scope",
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
    for (case, label, area, grant) in cases {
        let mut srv = f.server();
        let bytes = f.handshake(area, Some(grant));
        let mut action = Action::Ignore;
        let metrics = crate::pulse::metrics::render_recorded(|| {
            action = srv.dispatch(1, channel::RELIABLE, &bytes, f.now_ms, 0);
        });
        assert!(is_grant_rejection(&action), "{case}: {action:?}");
        assert!(
            metrics.contains(&format!("outcome=\"{label}\"")),
            "{case}: {metrics}"
        );
        assert!(!srv.is_authenticated(1), "{case}");
    }
}

/// The 10,000-parcel square, one rect.
const SQUARE: &str = "0,0,99,99";

/// A grant is not priced against `PULSE_SCENE_LISTENER_MAX_PARCELS`: a scene larger than the
/// budget verifies, its handshake is admitted, and its updates are clipped to it as before.
#[tokio::test]
async fn a_grant_over_the_parcel_budget_admits_its_scene() {
    let f = Fixture::new().await;
    let mut srv = f.server();
    srv.max_scene_listener_parcels = DEFAULT_SCENE_LISTENER_MAX_PARCELS;
    let action = srv.dispatch(
        1,
        channel::RELIABLE,
        &f.handshake(
            aoi(REALM, vec![rect(0, 0, 99, 99)]),
            Some(f.grant(REALM, SQUARE).await),
        ),
        f.now_ms,
        0,
    );
    match &action {
        Action::AuthenticatedListener {
            scope: Some(scope),
            listener,
            ..
        } => {
            assert_eq!(scope.parcels(), 10_000);
            assert_eq!(listener.parcel_count(), 10_000);
        }
        other => panic!("expected a granted listener, got {other:?}"),
    }
    Fixture::admit(&mut srv, 1, action);

    let (action, metrics) = update(&mut srv, aoi(REALM, vec![rect(0, 0, 49, 99)]), 1_000);
    assert_eq!(action, Action::Applied, "half the grant, over the budget");
    assert_eq!(observed(&srv).len(), 5_000);
    assert!(
        !metrics.contains("pulse_scene_listener_aoi_clipped_total 1"),
        "{metrics}"
    );

    let (action, metrics) = update(&mut srv, aoi(REALM, vec![rect(50, 50, 150, 150)]), 2_000);
    assert_eq!(action, Action::Applied);
    assert_eq!(observed(&srv).len(), 2_500, "clipped to the grant");
    assert!(
        metrics.contains("pulse_scene_listener_aoi_clipped_total 1"),
        "{metrics}"
    );

    let (action, _) = update(&mut srv, aoi(REALM, vec![rect(0, 0, 99, 99)]), 3_000);
    assert_eq!(action, Action::Applied, "the whole grant");
    assert_eq!(observed(&srv).len(), 10_000);
}

/// The map bounds a grant: one naming every parcel on it verifies and is admitted, and a rect
/// past the map is still refused.
#[tokio::test]
async fn a_grant_is_bounded_by_the_map() {
    let f = Fixture::new().await;
    let mut srv = f.server();
    let map = rect(-152, -152, 165, 160);
    let whole = f.grant(REALM, &rects_line(&[map])).await;
    match srv.dispatch(
        1,
        channel::RELIABLE,
        &f.handshake(aoi(REALM, vec![map]), Some(whole)),
        f.now_ms,
        0,
    ) {
        Action::AuthenticatedListener {
            scope: Some(scope),
            listener,
            ..
        } => {
            assert_eq!(
                scope.parcels(),
                i64::from(srv.encoder.max_index_exclusive())
            );
            assert_eq!(
                listener.parcel_count(),
                usize::try_from(srv.encoder.max_index_exclusive()).unwrap()
            );
        }
        other => panic!("expected a granted listener, got {other:?}"),
    }

    let mut srv = f.server();
    let past = f.grant(REALM, "-152,-152,165,161").await;
    let mut action = Action::Ignore;
    let metrics = crate::pulse::metrics::render_recorded(|| {
        action = srv.dispatch(
            1,
            channel::RELIABLE,
            &f.handshake(aoi(REALM, vec![rect(0, 0, 0, 0)]), Some(past)),
            f.now_ms,
            0,
        );
    });
    assert!(is_grant_rejection(&action), "{action:?}");
    assert!(metrics.contains("outcome=\"grant_malformed\""), "{metrics}");
}

/// A handshake may repeat granted parcels up to the grant's area, counted per rect, as an update
/// may; one more rect is refused with 19.
#[tokio::test]
async fn a_handshake_may_repeat_granted_parcels_up_to_the_grant_area() {
    let f = Fixture::new().await;
    let repeats = |n| aoi(REALM, (0..n).map(|_| rect(0, 0, 0, 0)).collect());
    let mut srv = f.server();
    match srv.dispatch(
        1,
        channel::RELIABLE,
        &f.handshake(repeats(4), Some(f.valid_grant().await)),
        f.now_ms,
        0,
    ) {
        Action::AuthenticatedListener {
            scope: Some(scope),
            listener,
            ..
        } => {
            assert_eq!(scope.parcels(), 4);
            assert_eq!(listener.parcel_count(), 1);
        }
        other => panic!("expected a granted listener, got {other:?}"),
    }

    let mut srv = f.server();
    let bytes = f.handshake(repeats(5), Some(f.valid_grant().await));
    let mut action = Action::Ignore;
    let metrics = crate::pulse::metrics::render_recorded(|| {
        action = srv.dispatch(1, channel::RELIABLE, &bytes, f.now_ms, 0);
    });
    assert!(is_field_rejection(&action), "{action:?}");
    assert!(
        metrics.contains("outcome=\"grant_overlap_over_area\""),
        "{metrics}"
    );
}

/// An AoI outside its grant gets 20, which the engine renews on.
#[tokio::test]
async fn an_aoi_outside_the_grant_is_refused_as_the_grant() {
    let f = Fixture::new().await;
    let mut srv = f.server();
    let bytes = f.handshake(
        aoi(REALM, vec![rect(0, 0, 9, 9)]),
        Some(f.valid_grant().await),
    );
    let mut action = Action::Ignore;
    let metrics = crate::pulse::metrics::render_recorded(|| {
        action = srv.dispatch(1, channel::RELIABLE, &bytes, f.now_ms, 0);
    });
    assert!(is_grant_rejection(&action), "{action:?}");
    assert!(
        metrics.contains("outcome=\"grant_out_of_scope\""),
        "{metrics}"
    );

    // off the map altogether, where the rect's area cannot be trusted
    let mut srv = f.server();
    let bytes = f.handshake(
        aoi(REALM, vec![rect(i32::MIN, i32::MIN, i32::MAX, i32::MAX)]),
        Some(f.valid_grant().await),
    );
    let action = srv.dispatch(1, channel::RELIABLE, &bytes, f.now_ms, 0);
    assert!(is_grant_rejection(&action), "{action:?}");
}

/// An irregular world scene of a few thousand parcels: a ring with notches, a staircase and
/// scattered lots. Its grant and the handshake carrying it fit Pulse's message.
#[tokio::test]
async fn a_large_world_scene_grant_fits_the_handshake_frame() {
    let f = Fixture::new().await;
    let mut parcels = BTreeSet::new();
    for x in -32..32 {
        for z in -32..32 {
            let inner = (-12..12).contains(&x) && (-12..12).contains(&z);
            let notch = (x % 9 == 0 && z > 26) || (z % 11 == 0 && x < -26);
            if !inner && !notch {
                parcels.insert((x, z));
            }
        }
    }
    for step in 0..12 {
        for z in 0..=step {
            parcels.insert((45 + step, 45 + z));
        }
    }
    for i in 0..20 {
        parcels.insert((-100 + 7 * i, 100 - 3 * i));
    }
    assert!(parcels.len() > 3000, "{}", parcels.len());
    let rects = decompose(&parcels);
    let grant = f.grant(REALM, &rects_line(&rects)).await;
    assert!(
        grant.payload.len() <= MAX_GRANT_PAYLOAD_BYTES,
        "{} parcels in {} rects: {} bytes",
        parcels.len(),
        rects.len(),
        grant.payload.len()
    );
    let bytes = f.handshake(aoi(REALM, rects), Some(grant));
    assert!(
        bytes.len() <= FRAME_BYTES,
        "handshake is {} bytes",
        bytes.len()
    );
    let mut srv = f.server();
    match srv.dispatch(1, channel::RELIABLE, &bytes, f.now_ms, 0) {
        Action::AuthenticatedListener {
            scope: Some(scope), ..
        } => assert_eq!(
            scope.rects.iter().map(area).sum::<i64>(),
            crate::casts::len_i64(parcels.len())
        ),
        other => panic!("expected a granted listener, got {other:?}"),
    }
}

/// A grant past the payload cap still fits the message, so it is refused by verification with
/// the grant reason rather than lost in transport.
#[tokio::test]
async fn an_oversize_grant_is_refused_at_verification() {
    let f = Fixture::new().await;
    let scattered: Vec<ParcelRect> = (0..140)
        .map(|i| rect(2 * (i % 70), 2 * (i / 70), 2 * (i % 70), 2 * (i / 70)))
        .collect();
    let grant = f.grant(REALM, &rects_line(&scattered)).await;
    assert!(grant.payload.len() > MAX_GRANT_PAYLOAD_BYTES);
    let bytes = f.handshake(aoi(REALM, vec![rect(0, 0, 0, 0)]), Some(grant));
    assert!(
        bytes.len() <= FRAME_BYTES,
        "handshake is {} bytes",
        bytes.len()
    );
    let mut srv = f.server();
    assert!(is_grant_rejection(&srv.dispatch(
        1,
        channel::RELIABLE,
        &bytes,
        f.now_ms,
        0
    )));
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

/// A configured listener keeps its unscoped session: a grant it presents, valid or not, is
/// ignored, so it is never narrowed, refused or given a deadline by one.
#[tokio::test]
async fn a_configured_listener_stays_unscoped_whatever_grant_it_presents() {
    let f = Fixture::new().await;
    let area = aoi("anywhere", vec![rect(10, 10, 20, 20)]);
    let valid = f.valid_grant().await;
    let forged = f
        .sign(
            &PrivateKeySigner::random(),
            f.payload(REALM, &f.session, RECTS, f.now_ms + HOUR_MS),
        )
        .await;
    for host in [false, true] {
        for grant in [None, Some(valid.clone()), Some(forged.clone())] {
            let mut srv = f.server();
            if host {
                srv.authoritative_listener_wallets
                    .insert(f.wallet.to_ascii_lowercase());
            } else {
                srv.scene_listener_wallets = Some(HashSet::from([f.wallet.to_ascii_lowercase()]));
            }
            let action = srv.dispatch(
                1,
                channel::RELIABLE,
                &f.handshake(area.clone(), grant),
                f.now_ms,
                0,
            );
            assert!(
                matches!(action, Action::AuthenticatedListener { scope: None, .. }),
                "host {host}: {action:?}"
            );
            Fixture::admit(&mut srv, 1, action);
            assert!(srv.listener_grant_deadlines.is_empty());
            assert!(srv.expired_listener_grants(i64::MAX).is_empty());
        }
    }
}

#[tokio::test]
async fn the_listener_wallets_open_an_unscoped_listener() {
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

/// The authoritative host listens as it does without grants: unscoped and over the budget, even
/// while it presents a grant.
#[tokio::test]
async fn the_authoritative_host_listens_unscoped_and_exempt_with_or_without_a_grant() {
    let f = Fixture::new().await;
    let over_budget = aoi("anywhere", vec![rect(0, 0, 9, 9)]);
    for grant in [None, Some(f.valid_grant().await)] {
        let mut srv = PulseServer::new();
        let wallet = f.wallet.clone();
        crate::pulse::env::apply_scene_listener_env(&mut srv, &|key| {
            (key == "AUTHORITATIVE_SERVER_ADDRESS").then(|| wallet.clone())
        })
        .unwrap();
        srv.max_scene_listener_parcels = 8;
        srv.peers
            .insert(1, PeerState::new(PeerConnectionState::PendingAuth, 0));
        let action = srv.dispatch(
            1,
            channel::RELIABLE,
            &f.handshake(over_budget.clone(), grant),
            f.now_ms,
            0,
        );
        assert!(
            matches!(action, Action::AuthenticatedListener { scope: None, .. }),
            "{action:?}"
        );
        Fixture::admit(&mut srv, 1, action);
        let (action, _) = update(&mut srv, aoi("elsewhere", vec![rect(0, 0, 9, 9)]), 1_000);
        assert_eq!(action, Action::Applied, "updates stay unscoped and exempt");
    }
}

#[tokio::test]
async fn a_wallet_with_neither_grant_nor_listing_is_refused_as_auth_failed() {
    let f = Fixture::new().await;
    let mut srv = f.server();
    let action = srv.dispatch(
        1,
        channel::RELIABLE,
        &f.handshake(aoi(REALM, vec![rect(0, 0, 0, 0)]), None),
        f.now_ms,
        0,
    );
    assert!(is_auth_failure(&action), "{action:?}");
}

/// A second granted connection of the same session takes the first over, like any listener.
#[tokio::test]
async fn a_granted_listener_is_taken_over_by_its_own_reconnect() {
    let f = Fixture::new().await;
    let mut srv = f.admitted().await;
    srv.replay_policy = HandshakeReplayPolicy::new(false, 60_000, 100);
    srv.peers
        .insert(2, PeerState::new(PeerConnectionState::PendingAuth, 0));
    let bytes = f.handshake(
        aoi(REALM, vec![rect(0, 0, 1, 1)]),
        Some(f.valid_grant().await),
    );
    assert!(matches!(
        srv.dispatch(2, channel::RELIABLE, &bytes, f.now_ms, 0),
        Action::AuthenticatedListener {
            duplicate_of: Some(1),
            scope: Some(_),
            ..
        }
    ));
}

fn update_bytes(area: Vec<SceneListenerAoi>) -> Vec<u8> {
    client_msg(client_message::Message::SceneListenerUpdate(
        SceneListenerUpdate { aoi: area },
    ))
}

fn update(srv: &mut PulseServer, area: Vec<SceneListenerAoi>, now: u32) -> (Action, String) {
    let bytes = update_bytes(area);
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

/// Overlapping rects inside the grant are observed once; counted per rect they stay within the
/// grant's area, which bounds them.
#[tokio::test]
async fn overlapping_update_rects_are_deduplicated() {
    let f = Fixture::new().await;
    let mut srv = f.admitted().await;
    let (action, _) = update(
        &mut srv,
        aoi(REALM, vec![rect(0, 0, 1, 0), rect(0, 0, 0, 1)]),
        1_000,
    );
    assert_eq!(action, Action::Applied);
    assert_eq!(
        srv.peers[&1]
            .scene_listener
            .as_ref()
            .unwrap()
            .parcel_count(),
        3
    );
}

/// An update is validated as sent and not priced against the budget. Clipping it costs the
/// granted parcels its rects cover, counted per rect, which may not exceed the grant's area.
#[tokio::test]
async fn granted_updates_are_bounded_by_the_grant_not_the_budget() {
    let f = Fixture::new().await;
    let mut srv = f.admitted().await;
    srv.max_scene_listener_parcels = 1;
    let (action, _) = update(&mut srv, aoi(REALM, vec![rect(0, 0, 1, 1)]), 1_000);
    assert_eq!(action, Action::Applied, "the whole grant over the budget");

    let (action, _) = update(
        &mut srv,
        aoi(REALM, vec![rect(-100, -100, 100, 100)]),
        2_000,
    );
    assert_eq!(
        action,
        Action::Applied,
        "over the budget, clipped to the grant"
    );
    assert_eq!(observed(&srv).len(), 4);

    let (action, _) = update(
        &mut srv,
        aoi(REALM, vec![rect(0, 0, 0, 1), rect(1, 0, 1, 1)]),
        3_000,
    );
    assert_eq!(
        action,
        Action::Applied,
        "disjoint rects naming the whole grant over the budget"
    );
    assert_eq!(observed(&srv).len(), 4);

    let mut area = aoi(REALM, vec![rect(0, 0, 1, 1)]);
    area.push(SceneListenerAoi {
        realm: "other.dcl.eth".into(),
        parcel_rects: vec![rect(0, 0, 9, 9)],
    });
    let (action, metrics) = update(&mut srv, area, 4_000);
    assert_eq!(
        action,
        Action::Applied,
        "another realm with the budget waived"
    );
    assert!(observed(&srv).iter().all(|(realm, _)| realm == REALM));
    assert_eq!(observed(&srv).len(), 4);
    assert!(
        metrics.contains("pulse_scene_listener_aoi_clipped_total 1"),
        "{metrics}"
    );

    let repeats = |n| aoi(REALM, (0..n).map(|_| rect(0, 0, 0, 0)).collect());
    let (action, _) = update(&mut srv, repeats(4), 5_000);
    assert_eq!(action, Action::Applied, "repeats up to the grant's area");
    assert_eq!(observed(&srv).len(), 1);

    let mut srv = f.admitted().await;
    let (action, _) = update(&mut srv, repeats(5), 1_000);
    assert!(
        is_field_rejection(&action),
        "repeats past the grant's area: {action:?}"
    );

    let mut srv = f.admitted().await;
    let (action, _) = update(&mut srv, aoi(REALM, vec![rect(1, 1, 0, 0)]), 1_000);
    assert!(is_field_rejection(&action), "an inverted rect: {action:?}");

    let mut srv = f.admitted().await;
    let (action, _) = update(&mut srv, aoi(REALM, vec![rect(0, 0, 9999, 0)]), 1_000);
    assert!(is_field_rejection(&action), "off the map: {action:?}");
}

/// A granted listener is exempt from the budget whatever its source address, and a handshake or
/// update from a trusted one is bounded by the grant's area like any other.
#[tokio::test]
async fn a_granted_listener_is_exempt_whatever_its_source_ip() {
    let f = Fixture::new().await;
    let grant = f.valid_grant().await;
    let doubled = || aoi(REALM, vec![rect(0, 0, 1, 1), rect(0, 0, 1, 1)]);
    for trusted in [false, true] {
        let server = || {
            let mut srv = f.server();
            // under the grant's area plus the realm charge
            srv.max_scene_listener_parcels = 4 + SCENE_LISTENER_REALM_BUDGET_COST - 1;
            if trusted {
                srv.ip_limiter_options.whitelist = IpWhitelist::parse("192.0.2.1").unwrap();
                srv.peers.get_mut(&1).unwrap().ip = Some("192.0.2.1".into());
            }
            srv
        };
        let dial = |srv: &mut PulseServer, area| {
            let bytes = f.handshake(area, Some(grant.clone()));
            let mut action = Action::Ignore;
            let metrics = crate::pulse::metrics::render_recorded(|| {
                action = srv.dispatch(1, channel::RELIABLE, &bytes, f.now_ms, 0);
            });
            (action, metrics)
        };

        let mut srv = server();
        let (action, metrics) = dial(&mut srv, doubled());
        assert!(
            is_field_rejection(&action),
            "trusted {trusted}: a handshake repeating the grant: {action:?}"
        );
        assert!(
            metrics.contains("outcome=\"grant_overlap_over_area\""),
            "{metrics}"
        );

        let mut srv = server();
        let (action, _) = dial(&mut srv, aoi(REALM, vec![rect(0, 0, 1, 1)]));
        assert!(
            matches!(action, Action::AuthenticatedListener { scope: Some(_), .. }),
            "trusted {trusted}: the whole grant over the budget: {action:?}"
        );
        Fixture::admit(&mut srv, 1, action);

        let (action, _) = update(
            &mut srv,
            aoi(REALM, vec![rect(-100, -100, 100, 100)]),
            1_000,
        );
        assert_eq!(action, Action::Applied, "trusted {trusted}");
        assert_eq!(observed(&srv).len(), 4);

        let (action, _) = update(&mut srv, doubled(), 2_000);
        assert!(
            is_field_rejection(&action),
            "trusted {trusted}: clipping work is capped by the grant: {action:?}"
        );
    }
}

/// The 10,000-parcel square at (-150, -150), tiled as 400 one-by-25 strips: the same parcels as
/// its one rect, in an encoding past the exempt ceiling (no coordinate is zero, so prost writes
/// every field).
fn strips_past_the_exempt_ceiling() -> Vec<SceneListenerAoi> {
    let strips = (-150..-50)
        .flat_map(|x| (0..4).map(move |k| rect(x, -150 + 25 * k, x, -126 + 25 * k)))
        .collect();
    let area = aoi(REALM, strips);
    let bytes: usize = area.iter().map(prost::Message::encoded_len).sum();
    assert!(bytes > SCENE_LISTENER_EXEMPT_MAX_AOI_BYTES, "{bytes}");
    area
}

/// The 4096-byte encoded AoI ceiling applies to a granted listener as to the authoritative host:
/// past it the AoI is priced against the budget like anyone else's.
#[tokio::test]
async fn a_granted_aoi_past_the_frame_ceiling_is_priced() {
    let f = Fixture::new().await;
    let grant = f.grant(REALM, "-150,-150,-51,-51").await;
    let whole = || aoi(REALM, vec![rect(-150, -150, -51, -51)]);

    let mut srv = f.server();
    srv.max_scene_listener_parcels = DEFAULT_SCENE_LISTENER_MAX_PARCELS;
    let action = srv.dispatch(
        1,
        channel::RELIABLE,
        &f.handshake(strips_past_the_exempt_ceiling(), Some(grant.clone())),
        f.now_ms,
        0,
    );
    assert!(
        matches!(
            action,
            Action::Reject {
                reply: None,
                reason: DisconnectReason::InvalidHandshakeField,
            }
        ),
        "{action:?}"
    );

    let admitted = || {
        let mut srv = f.server();
        srv.max_scene_listener_parcels = DEFAULT_SCENE_LISTENER_MAX_PARCELS;
        let action = srv.dispatch(
            1,
            channel::RELIABLE,
            &f.handshake(whole(), Some(grant.clone())),
            f.now_ms,
            0,
        );
        Fixture::admit(&mut srv, 1, action);
        srv
    };
    let mut srv = admitted();
    let (action, _) = update(&mut srv, strips_past_the_exempt_ceiling(), 1_000);
    assert!(is_field_rejection(&action), "{action:?}");

    let mut srv = admitted();
    let (action, _) = update(&mut srv, whole(), 1_000);
    assert_eq!(action, Action::Applied, "the same parcels as one rect");
    assert_eq!(observed(&srv).len(), 10_000);

    // past the ceiling but within the budget it is priced and applied
    let small: Vec<_> = strips_past_the_exempt_ceiling()[0]
        .parcel_rects
        .iter()
        .map(|r| rect(r.min_x, r.min_z, r.min_x, r.min_z))
        .collect();
    let small = aoi(REALM, small);
    let bytes: usize = small.iter().map(prost::Message::encoded_len).sum();
    assert!(bytes > SCENE_LISTENER_EXEMPT_MAX_AOI_BYTES, "{bytes}");
    let (action, _) = update(&mut srv, small, 2_000);
    assert_eq!(action, Action::Applied);
    assert_eq!(observed(&srv).len(), 400);
}

/// The exemption is the grant's own: a listed listener ignores the grant it presents and stays
/// within the budget, refused at the handshake (15) and on an update (19) as without one.
#[tokio::test]
async fn a_listed_listener_is_priced_even_with_a_grant() {
    let f = Fixture::new().await;
    let grant = f.grant(REALM, SQUARE).await;
    let listed = || {
        let mut srv = f.server();
        srv.max_scene_listener_parcels = DEFAULT_SCENE_LISTENER_MAX_PARCELS;
        srv.scene_listener_wallets = Some(HashSet::from([f.wallet.to_ascii_lowercase()]));
        srv
    };
    let square = || aoi(REALM, vec![rect(0, 0, 99, 99)]);

    let mut srv = listed();
    let action = srv.dispatch(
        1,
        channel::RELIABLE,
        &f.handshake(square(), Some(grant.clone())),
        f.now_ms,
        0,
    );
    assert!(
        matches!(
            action,
            Action::Reject {
                reply: None,
                reason: DisconnectReason::InvalidHandshakeField,
            }
        ),
        "{action:?}"
    );

    let mut srv = listed();
    let action = srv.dispatch(
        1,
        channel::RELIABLE,
        &f.handshake(aoi(REALM, vec![rect(0, 0, 1, 1)]), Some(grant)),
        f.now_ms,
        0,
    );
    assert!(
        matches!(action, Action::AuthenticatedListener { scope: None, .. }),
        "{action:?}"
    );
    Fixture::admit(&mut srv, 1, action);
    let (action, _) = update(&mut srv, square(), 1_000);
    assert!(is_field_rejection(&action), "{action:?}");
}

#[tokio::test]
async fn a_granted_session_ends_once_its_grant_is_past_the_skew() {
    let f = Fixture::new().await;
    let mut srv = f.admitted().await;
    let expires_at_ms = srv.peers[&1]
        .scene_listener_scope
        .as_ref()
        .unwrap()
        .expires_at_ms;
    assert!(
        (f.now_ms + HOUR_MS - expires_at_ms) < 1_000,
        "the grant's own expiry"
    );
    let deadline = expires_at_ms + GRANT_SKEW_MS;
    assert!(
        srv.expired_listener_grants(deadline).is_empty(),
        "the skew still holds"
    );
    assert_eq!(
        srv.peers[&1].connection_state,
        PeerConnectionState::Authenticated
    );
    assert_eq!(srv.expired_listener_grants(deadline + 1), vec![1]);
    assert_eq!(
        srv.peers[&1].connection_state,
        PeerConnectionState::PendingDisconnect
    );
    assert!(
        srv.expired_listener_grants(deadline + 2).is_empty(),
        "ended once"
    );
}

#[tokio::test]
async fn an_unscoped_listener_has_no_grant_to_expire() {
    let f = Fixture::new().await;
    let mut srv = f.server();
    srv.scene_listener_wallets = Some(HashSet::from([f.wallet.clone()]));
    let action = srv.dispatch(
        1,
        channel::RELIABLE,
        &f.handshake(aoi("anywhere", vec![rect(0, 0, 1, 1)]), None),
        f.now_ms,
        0,
    );
    Fixture::admit(&mut srv, 1, action);
    assert!(srv.expired_listener_grants(i64::MAX).is_empty());
}

#[tokio::test]
async fn a_departed_listener_leaves_no_grant_deadline() {
    let f = Fixture::new().await;
    let mut srv = f.admitted().await;
    srv.remove_peer_state(1);
    assert!(srv.expired_listener_grants(i64::MAX).is_empty());
}

/// A granted handshake held for the replay journal keeps its scope, and the update the peer
/// sent meanwhile is clipped to it once replayed.
#[tokio::test]
async fn a_held_granted_handshake_keeps_its_scope() {
    let f = Fixture::new().await;
    let path = JournalPath::new("held-grant");
    let (mut srv, gate) = journaled_server(&path.0, f.now_ms);
    srv.scene_listener_wallets = Some(HashSet::new());
    srv.scene_listener_grant_signers = HashSet::from([format!("{:#x}", f.authority.address())]);
    let handshake = f.handshake(
        aoi(REALM, vec![rect(0, 0, 1, 1)]),
        Some(f.valid_grant().await),
    );
    assert!(
        srv.dispatch_or_hold(1, channel::RELIABLE, &handshake, f.now_ms, 1)
            .is_none()
    );
    let wide = update_bytes(aoi(REALM, vec![rect(0, 0, 5, 5)]));
    assert!(
        srv.dispatch_or_hold(1, channel::RELIABLE, &wide, f.now_ms, 2)
            .is_none()
    );

    gate.send(WriterStep::Write).unwrap();
    let ready = journal_settled(&mut srv).await;
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].packets.len(), 1);
    let action = srv.recheck_held(1, ready[0].action.clone());
    assert!(matches!(
        action,
        Action::AuthenticatedListener { scope: Some(_), .. }
    ));
    Fixture::admit(&mut srv, 1, action);
    let held = &ready[0].packets[0];
    assert_eq!(
        srv.dispatch(1, held.channel, &held.data, held.now_ms, 1_000),
        Action::Applied
    );
    assert_eq!(observed(&srv).len(), 4, "clipped to the 2x2 grant");
}
