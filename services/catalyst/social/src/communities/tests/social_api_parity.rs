//! The social-api answers production gives (`decentraland/social-service-ea`
//! at `fb3dcb8`; captures `tests/fixtures/conformance/social/social/`): the
//! probes under the gateway prefix, the error bodies, the
//! member-communities order and the community places merged with their
//! destinations. CORS uses executed b6b2cef source goldens: that source's
//! preflight contract supersedes the older fb3dcb8 capture.

use axum::http::{HeaderMap, Method};

use super::*;
use crate::test_fixtures;

fn fixture(name: &str) -> catalyst_testing::conformance::fixture::Fixture {
    test_fixtures::fixture("social", name)
}

async fn replayed(app: &Router, prefix: &str, name: &str) -> Vec<String> {
    test_fixtures::replay(app, prefix, name, &fixture(name)).await
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut request = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        request = request.header(*k, *v);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, headers, body.to_vec())
}

/// Compare every application header, including unexpected extras. Only the
/// date and transport framing/hop headers differ between the two HTTP servers.
fn transport_header(name: &str) -> bool {
    matches!(
        name,
        "date" | "content-length" | "transfer-encoding" | "connection" | "keep-alive"
    )
}

/// The node adds `X-Content-Type-Options: nosniff` to every Social answer,
/// which the source does not send: checked here, then left out of the
/// comparison with the source's headers.
pub(super) fn application_headers(
    headers: &HeaderMap,
) -> std::collections::BTreeMap<String, String> {
    assert_eq!(
        headers
            .get("x-content-type-options")
            .map(|value| value.as_bytes()),
        Some(&b"nosniff"[..])
    );
    headers
        .iter()
        .filter(|(name, _)| {
            !transport_header(name.as_str()) && name.as_str() != "x-content-type-options"
        })
        .map(|(name, value)| (name.as_str().to_owned(), value.to_str().unwrap().to_owned()))
        .collect()
}

pub(super) fn source_application_headers(
    headers: &Value,
) -> std::collections::BTreeMap<String, String> {
    headers
        .as_object()
        .unwrap()
        .iter()
        .filter(|(name, _)| !transport_header(name))
        .map(|(name, value)| (name.clone(), value.as_str().unwrap().to_owned()))
        .collect()
}

fn names(headers: &HeaderMap) -> Vec<&str> {
    let mut names: Vec<&str> = headers
        .keys()
        .map(|k| k.as_str())
        .filter(|k| !transport_header(k))
        .collect();
    names.sort();
    names
}

const ORIGIN: (&str, &str) = ("origin", "https://decentraland.org");

#[tokio::test]
async fn the_preflight_and_an_origin_get_answer_as_production() {
    let Some(rig) = Rig::new(Settings::for_tests()).await else {
        return;
    };
    // every route of the router, the local extensions too, and any requested headers
    let (status, headers, body) = send(
        &rig.app,
        Method::OPTIONS,
        "/social-api/v1/friends",
        &[
            ORIGIN,
            ("access-control-request-method", "POST"),
            (
                "access-control-request-headers",
                "x-identity-auth-chain-0, content-type",
            ),
        ],
    )
    .await;
    assert_eq!((status, body.len()), (StatusCode::NO_CONTENT, 0));
    assert_eq!(
        names(&headers),
        [
            "access-control-allow-headers",
            "access-control-allow-methods",
            "access-control-allow-origin",
            "access-control-max-age",
            "vary",
            "x-content-type-options",
        ]
    );
    for (name, value) in [
        (
            "access-control-allow-headers",
            "x-identity-auth-chain-0, content-type",
        ),
        (
            "access-control-allow-methods",
            "GET,HEAD,OPTIONS,DELETE,POST,PUT,PATCH",
        ),
        ("access-control-allow-origin", "*"),
        ("access-control-max-age", "86400"),
        ("vary", "Access-Control-Request-Headers"),
    ] {
        assert_eq!(headers[name], value, "{name}");
    }

    // the Origin GET: the capture's CORS headers, no credentials or exposed headers
    let fx = fixture("communities-list-origin");
    let (status, headers, _) = send(
        &rig.app,
        Method::GET,
        "/v1/communities?limit=1&offset=0",
        &[ORIGIN],
    )
    .await;
    assert_eq!(status.as_u16(), fx.response.status);
    for (name, value) in &fx.response.headers {
        if name == "vary" {
            assert!(
                headers.get("vary").is_none(),
                "the pinned source adds no compression Vary"
            );
            continue;
        }
        let actual = headers[name.as_str()].to_str().unwrap();
        if name == "content-type" {
            assert!(actual.starts_with(value.as_str()), "{name}: {actual}");
        } else {
            assert_eq!(actual, value, "{name}");
        }
    }
    assert!(headers.get("access-control-allow-credentials").is_none());
    assert!(headers.get("access-control-expose-headers").is_none());

    // without an Origin, as the captures without one: no CORS headers
    let (_, headers, _) = send(&rig.app, Method::GET, "/v1/communities?limit=1", &[]).await;
    assert!(headers.get("access-control-allow-origin").is_none());
    assert!(headers.get("vary").is_none());
    assert_eq!(
        headers.get("x-content-type-options").unwrap(),
        "nosniff",
        "kept from the shared layer, unlike the source"
    );
    rig.finish();
}

#[tokio::test]
async fn social_api_gateway_cors_and_unknown_paths_match_executed_source() {
    let Some(rig) = Rig::new(Settings::for_tests()).await else {
        return;
    };
    let fixture: Value = serde_json::from_str(include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/services/catalyst/tests/fixtures/conformance/social/source-contracts/community-cors.json"
    )))
    .unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let request_headers: Vec<(&str, &str)> = case["headers"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str().unwrap()))
            .collect();
        let method = Method::from_bytes(case["method"].as_str().unwrap().as_bytes()).unwrap();
        let path = format!("/social-api{}", case["path"].as_str().unwrap());
        let (status, headers, body) = send(&rig.app, method, &path, &request_headers).await;
        assert_eq!(
            status.as_u16(),
            case["status"].as_u64().unwrap() as u16,
            "{}",
            case["name"]
        );
        assert_eq!(
            String::from_utf8(body).unwrap(),
            case["body"].as_str().unwrap()
        );
        assert_eq!(
            application_headers(&headers),
            source_application_headers(&case["responseHeaders"]),
            "{} complete application headers",
            case["name"]
        );
    }
    let (status, _, body) = send(&rig.app, Method::GET, "/unknown-root-path", &[ORIGIN]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.is_empty());
    rig.finish();
}

#[tokio::test]
async fn social_api_methods_match_the_executed_source_server() {
    let Some(rig) = Rig::new(Settings::for_tests()).await else {
        return;
    };
    let rpc = Arc::new(crate::rpc::State::new(
        rig.pool.clone(),
        crate::rpc::Settings::default(),
        None,
        Arc::new(crate::rpc::voice::fake::FakeVoiceRooms::new(
            rig.pool.clone(),
        )),
    ));
    let app = Router::new().nest(
        "/social-api",
        crate::social_api_gateway(router(rig.state.clone()).merge(crate::rpc::http::router(rpc))),
    );
    let fixture: Value = serde_json::from_str(include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/services/catalyst/tests/fixtures/conformance/social/source-contracts/community-routing.json"
    )))
    .unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let method = Method::from_bytes(case["method"].as_str().unwrap().as_bytes()).unwrap();
        let path = format!("/social-api{}", case["path"].as_str().unwrap());
        let (status, headers, body) = send(&app, method.clone(), &path, &[ORIGIN]).await;
        assert_eq!(
            status.as_u16(),
            case["status"].as_u64().unwrap() as u16,
            "{method} {path}"
        );
        assert_eq!(
            String::from_utf8(body).unwrap(),
            case["body"].as_str().unwrap(),
            "{method} {path}"
        );
        assert_eq!(
            application_headers(&headers),
            source_application_headers(&case["headers"]),
            "{method} {path} complete application headers"
        );
    }
    rig.finish();
}

/// Every state [`crate::router`] reads, over the rig's pool and blob store.
async fn social_states(rig: &Rig) -> crate::States {
    use crate::comms::interfaces::test_support::{StubDirectory, StubPolicy, StubScenes};
    let pool = &rig.pool;
    let http = crate::http::Outbound::for_tests();
    let storage = Arc::new(
        crate::storage::Storage::from_config(&rig.storage_dir)
            .await
            .unwrap(),
    );
    let comms = Arc::new(crate::comms::gatekeeper::CommsState::new(
        pool.clone(),
        http.clone(),
        crate::comms::gatekeeper::Settings::for_tests(),
        None,
        None,
        Arc::new(StubPolicy::default()),
        Arc::new(StubScenes::default()),
        Arc::new(crate::comms::presence::Presence::new()),
        Arc::new(StubDirectory::default()),
    ));
    let rpc = Arc::new(crate::rpc::State::new(
        pool.clone(),
        crate::rpc::Settings::default(),
        None,
        Arc::new(crate::rpc::voice::fake::FakeVoiceRooms::new(pool.clone())),
    ));
    crate::States {
        communities: rig.state.clone(),
        comms,
        messaging: Arc::new(crate::messaging::MessagingState::new(
            pool.clone(),
            storage.clone(),
            None,
            crate::messaging::Settings::default(),
        )),
        notifications: Arc::new(crate::notifications::State::new(
            pool.clone(),
            crate::notifications::Settings::default(),
            http.clone(),
            None,
        )),
        badges: Arc::new(crate::badges::State::new(
            pool.clone(),
            crate::badges::Settings::default(),
        )),
        media: Arc::new(crate::media::MediaState::new(
            pool.clone(),
            http.clone(),
            crate::media::Settings::for_tests(crate::media::BackendKind::Disabled),
        )),
        profile_images: Arc::new(crate::profile_images::ProfileImagesState::new(
            pool.clone(),
            storage,
            http,
            crate::profile_images::Settings::for_tests(rig.storage_dir.join("profile-images")),
        )),
        rpc,
        segment_webhooks: Arc::new(crate::segment_webhooks::State::new(
            pool.clone(),
            crate::segment_webhooks::Settings::default(),
        )),
    }
}

/// The service's own status-check probes are not carried: the node's root
/// `/health` reports the social RPC's readiness (`social-rpc`), and these
/// paths answer as an unknown path does, at the root and under `/social-api`
/// of the router `serve` mounts.
#[tokio::test]
async fn the_social_api_serves_no_probes_of_its_own() {
    let Some(rig) = Rig::new(Settings::for_tests()).await else {
        return;
    };
    let app = crate::router(&social_states(&rig).await, true);
    for prefix in ["", "/social-api"] {
        let unknown = format!("{prefix}/no-such-path");
        let (_, _, unknown_body) = send(&app, Method::GET, &unknown, &[]).await;
        for probe in ["/health/live", "/health/ready", "/health/startup"] {
            let path = format!("{prefix}{probe}");
            let (status, _, body) = send(&app, Method::GET, &path, &[]).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
            assert_eq!(body, unknown_body, "{path} answers as an unknown path");
        }
    }
    rig.finish();
}

#[tokio::test]
async fn the_error_bodies_are_productions() {
    let moderator = wallet();
    let Some(rig) = Rig::new(admin_settings(Some(&moderator))).await else {
        return;
    };
    for prefix in ["", "/social-api"] {
        for name in [
            "community-by-id-bad-id",
            "member-communities-bad-address",
            "managed-communities-401-no-bearer",
        ] {
            let notes = replayed(&rig.app, prefix, name).await;
            assert!(notes.is_empty(), "{prefix} {name}: {notes:#?}");
        }
    }
    let invalid_identifier = json!({ "error": "Bad request", "message": "Invalid identifier" });
    for path in [
        "/v2/communities/not-a-uuid",
        "/v1/communities/not-a-uuid/places",
        "/v1/communities/not-a-uuid/posts",
    ] {
        let (status, body) = hit(&rig.app, Case::new("get", path)).await;
        assert_eq!(
            (status, body),
            (StatusCode::BAD_REQUEST, invalid_identifier.clone()),
            "{path}"
        );
    }
    let user = wallet();
    let (status, body) = hit(
        &rig.app,
        Case::new("delete", "/v1/communities/not-a-uuid")
            .signed(&user)
            .await,
    )
    .await;
    assert_eq!(
        (status, body),
        (StatusCode::BAD_REQUEST, invalid_identifier)
    );

    // upstream's bearerTokenMiddleware on both bearer routes: an empty header
    // reads as missing, any other that is not `Bearer <token>` is invalid
    let address = format!("0x{}", "8d".repeat(20));
    let managed = format!("/v1/communities/{address}/managed");
    let by_ids = format!("/v1/members/{address}/communities");
    for (method, path) in [("get", managed.as_str()), ("post", by_ids.as_str())] {
        for (header, message) in [
            (None, "Authorization header is missing"),
            (Some(""), "Authorization header is missing"),
            (Some("Bearer wrong"), "Invalid authorization header"),
            (
                Some("bearer cg-social-admin"),
                "Invalid authorization header",
            ),
            (Some("Basic abc"), "Invalid authorization header"),
        ] {
            let mut case = Case::new(method, path).json(&json!({ "communityIds": [] }));
            if let Some(value) = header {
                case.headers
                    .push(("authorization".to_string(), value.to_string()));
            }
            let (status, body) = hit(&rig.app, case).await;
            assert_eq!(
                (status, body),
                (
                    StatusCode::UNAUTHORIZED,
                    json!({ "error": "Not Authorized", "message": message })
                ),
                "{method} {path} {header:?}"
            );
        }
    }

    // the moderation refusal: `{ message }` alone
    let (status, body) = hit(
        &rig.app,
        Case::new("get", "/v1/moderation/communities")
            .signed(&user)
            .await,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        Some(body),
        fixture("moderation-communities-signed-not-moderator")
            .response
            .body_json
    );
    rig.finish();
}

/// Without `API_ADMIN_TOKEN` upstream mounts neither bearer route.
#[tokio::test]
async fn the_bearer_routes_are_hidden_without_a_token() {
    let Some(rig) = Rig::new(Settings::for_tests()).await else {
        return;
    };
    let address = format!("0x{}", "8d".repeat(20));
    for (method, path) in [
        ("get", format!("/v1/communities/{address}/managed")),
        ("post", format!("/v1/members/{address}/communities")),
    ] {
        let (status, _) = hit(&rig.app, Case::new(method, &path).bearer(ADMIN_TOKEN)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
    }
    rig.finish();
}

/// A stored `nameColor` read through `jsonb` (which keeps `1.0` as written)
/// comes out as `JSON.stringify` writes it.
#[tokio::test]
async fn a_stored_name_color_reads_as_production_writes_it() {
    let Some(rig) = Rig::new(Settings::for_tests()).await else {
        return;
    };
    let stored: Value = sqlx::query_scalar(
        "SELECT ('{\"v\":{\"avatars\":[{\"nameColor\":{\"r\":1.0,\"g\":1.50,\"b\":0.6801473,\"a\":1}}]}}'::jsonb) #> '{v,avatars,0,nameColor}'",
    )
    .fetch_one(&rig.pool)
    .await
    .unwrap();
    let color = super::super::profiles::NameColor::from_profile(&stored).unwrap();
    assert_eq!(
        serde_json::to_string(&color).unwrap(),
        r#"{"r":1,"g":1.5,"b":0.6801473,"a":1}"#
    );
    rig.finish();
}

#[tokio::test]
async fn a_wallets_communities_come_by_role_then_name() {
    let Some(rig) = Rig::new(admin_settings(None)).await else {
        return;
    };
    let me = wallet();
    let other = wallet();
    let tag = Uuid::new_v4().simple().to_string();
    // joined in an order neither the role nor the name follows
    let mut ids = Vec::new();
    for (name, role) in [
        ("Aardvark", "member"),
        ("Birch", "owner"),
        ("Aspen", "moderator"),
        ("Alder", "owner"),
    ] {
        let id = CommunityId::new();
        sqlx::query(
            "INSERT INTO social.communities (id, name, description, owner_address) VALUES ($1, $2, '', $3)",
        )
        .bind(id)
        .bind(format!("{name} {tag}"))
        .bind(&other.address)
        .execute(&rig.pool)
        .await
        .unwrap();
        rig.member(id, &me, role).await;
        ids.push(id);
    }
    let order = |v: &Value| -> Vec<String> {
        v["data"]["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                r["name"]
                    .as_str()
                    .unwrap()
                    .split(' ')
                    .next()
                    .unwrap()
                    .to_string()
            })
            .collect()
    };
    let (status, v) = hit(
        &rig.app,
        Case::new("get", format!("/v1/members/{}/communities", me.address)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(order(&v), ["Alder", "Birch", "Aspen", "Aardvark"]);
    assert!(v["data"]["results"][0].get("joinedAt").is_none());
    let (status, v) = hit(
        &rig.app,
        Case::new("get", format!("/v1/communities/{}/managed", me.address)).bearer(ADMIN_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(order(&v), ["Alder", "Birch", "Aspen"]);
    sqlx::query("DELETE FROM social.communities WHERE id = ANY($1)")
        .bind(&ids)
        .execute(&rig.pool)
        .await
        .unwrap();
    rig.finish();
}

/// A catalogue row shaped as the captured destination (`social/community-places`).
pub(super) async fn seed_destination(
    pool: &PgPool,
    id: &str,
    title: &str,
    disabled: bool,
    world_name: Option<&str>,
) {
    let mut raw =
        fixture("community-places").response.body_json.unwrap()["data"]["results"][0].clone();
    raw["id"] = json!(id);
    raw["title"] = json!(title);
    raw["disabled"] = json!(disabled);
    if let Some(name) = world_name {
        raw["world"] = json!(true);
        raw["world_name"] = json!(name);
    }
    sqlx::query(
        "INSERT INTO explore.place (id, base_position, title, disabled, raw) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(id)
    .bind(raw["base_position"].as_str().unwrap())
    .bind(title)
    .bind(disabled)
    .bind(&raw)
    .execute(pool)
    .await
    .unwrap();
}

struct Places {
    community: CommunityId,
    seeded: Uuid,
    missing: Uuid,
    disabled: Uuid,
    /// A world scene: a places-table row with `world = true` and its own
    /// UUID, naming `world_name` (`Place/model.ts:149` keeps it out of the
    /// destinations union).
    world_scene: Uuid,
    /// The catalogue world, keyed by its lowercased name
    /// (`World/model.ts:466-469`).
    world_name: String,
    upper: Uuid,
}

impl Places {
    /// A public community whose places are, newest first: a seeded place,
    /// one with no destination, a disabled one, a world name, a world
    /// scene's UUID, a seeded place sent in uppercase (stored lowercased) and
    /// an id that is neither a UUID nor a name.
    async fn seed(rig: &Rig) -> Self {
        let owner = wallet();
        let community = rig.community(&owner, false).await;
        let tag = Uuid::new_v4().simple().to_string();
        let p = Self {
            community,
            seeded: Uuid::new_v4(),
            missing: Uuid::new_v4(),
            disabled: Uuid::new_v4(),
            world_scene: Uuid::new_v4(),
            world_name: format!("w{}.dcl.eth", &tag[..12]),
            upper: Uuid::new_v4(),
        };
        seed_destination(
            &rig.pool,
            &p.seeded.to_string(),
            "seeded place",
            false,
            None,
        )
        .await;
        seed_destination(
            &rig.pool,
            &p.disabled.to_string(),
            "disabled place",
            true,
            None,
        )
        .await;
        seed_destination(
            &rig.pool,
            &p.world_name,
            "a world",
            false,
            Some(&p.world_name),
        )
        .await;
        seed_destination(
            &rig.pool,
            &p.world_scene.to_string(),
            "a world scene",
            false,
            Some(&p.world_name),
        )
        .await;
        seed_destination(&rig.pool, &p.upper.to_string(), "upper place", false, None).await;
        for (age, id) in p.stored().into_iter().enumerate() {
            sqlx::query(
                "INSERT INTO social.community_places (place_id, community_id, added_by, added_at) \
                 VALUES ($1, $2, $3, timezone('UTC', now()) - make_interval(mins => $4))",
            )
            .bind(&id)
            .bind(community)
            .bind(&owner.address)
            .bind(age as i32)
            .execute(&rig.pool)
            .await
            .unwrap();
        }
        p
    }

    fn stored(&self) -> Vec<String> {
        vec![
            self.seeded.to_string(),
            self.missing.to_string(),
            self.disabled.to_string(),
            self.world_name.clone(),
            self.world_scene.to_string(),
            self.upper.to_string(),
            "not-a-place".to_string(),
        ]
    }

    async fn rows(&self, rig: &Rig) -> Vec<Value> {
        let (status, v) = hit(
            &rig.app,
            Case::new("get", format!("/v1/communities/{}/places", self.community)),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{v}");
        assert_eq!(v["data"]["total"], 7, "{v}");
        let rows = v["data"]["results"].as_array().unwrap().clone();
        let ids: Vec<&str> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(ids, self.stored(), "added_at DESC");
        rows
    }

    async fn clear(&self, rig: &Rig) {
        let mut ids: Vec<String> = [self.seeded, self.disabled, self.world_scene, self.upper]
            .map(|u| u.to_string())
            .to_vec();
        ids.push(self.world_name.clone());
        sqlx::query("DELETE FROM explore.place WHERE id = ANY($1)")
            .bind(&ids[..])
            .execute(&rig.pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM social.communities WHERE id = $1")
            .bind(self.community)
            .execute(&rig.pool)
            .await
            .unwrap();
    }
}

fn keys(row: &Value) -> Vec<&str> {
    let mut keys: Vec<&str> = row
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort();
    keys
}

const BARE: [&str; 1] = ["id"];

#[tokio::test]
async fn a_community_place_is_its_destination_when_the_id_names_one_exactly() {
    let Some(rig) = Rig::new(Settings::for_tests()).await else {
        return;
    };
    let places = Places::seed(&rig).await;
    let rows = places.rows(&rig).await;

    // the seeded place: production's destination row, `addedBy`/`addedAt` kept
    let seeded = &rows[0];
    assert_eq!(seeded["title"], "seeded place");
    assert_eq!(seeded["world"], false);
    assert!(
        seeded["positions"]
            .as_array()
            .is_some_and(|p| !p.is_empty()),
        "{seeded}"
    );
    assert!(seeded.get("addedBy").is_none() && seeded.get("addedAt").is_none());
    assert!(
        seeded.get("communityId").is_none() && seeded.get("kind").is_none(),
        "{seeded}"
    );
    let captured = fixture("community-places").response.body_json.unwrap();
    let mut expected: Vec<&str> = captured["data"]["results"][0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    expected.sort();
    assert_eq!(keys(seeded), expected);

    // the world name: the catalogue world keyed by that name
    // (`World/model.ts:132-135,466-469`), with upstream's world-row constants
    // (`Destination/model.ts:39-49`)
    let world = &rows[3];
    assert_eq!(world["id"], places.world_name, "{world}");
    assert_eq!(world["title"], "a world");
    assert_eq!(world["world"], true);
    assert_eq!(world["world_name"], places.world_name);
    assert_eq!(world["positions"], json!([]));
    assert_eq!(world["base_position"], "0,0");
    assert_eq!(keys(world), expected);

    // the place sent in uppercase is stored lowercased, so it is its destination
    assert_eq!(rows[5]["title"], "upper place", "{}", rows[5]);

    // no destination, a disabled place, a world scene's UUID, neither: bare
    for row in rows[1..3].iter().chain([&rows[4], &rows[6]]) {
        assert_eq!(keys(row), BARE, "{row}");
    }

    // the world scene and the uppercase place exist: the destinations union
    // reads `world is false` places and catalogue worlds (`Place/model.ts:149`,
    // `Destination/model.ts:282-304`), so the scene's UUID is no destination;
    // a lookup lowercases an uppercase id
    let explore = &rig.state.explore;
    let scene = crate::explore::places::destinations::destinations_by_ids(
        explore,
        vec![places.world_scene.to_string()],
    )
    .await
    .unwrap();
    assert!(scene.is_empty(), "{scene:?}");
    let by_name = crate::explore::places::destinations::destinations_by_ids(
        explore,
        vec![places.world_name.clone()],
    )
    .await
    .unwrap();
    assert_eq!(by_name.len(), 1, "{by_name:?}");
    assert_eq!(by_name[0].id, places.world_name);
    assert!(by_name[0].world);
    let found = crate::explore::places::destinations::destinations_by_ids(
        explore,
        vec![places.upper.to_string().to_uppercase()],
    )
    .await
    .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, places.upper.to_string());
    // as `POST /api/destinations` answers an array body: no ids, no rows;
    // more than the batch cap, 400
    let none = crate::explore::places::destinations::destinations_by_ids(explore, Vec::new())
        .await
        .unwrap();
    assert!(none.is_empty());
    let too_many = crate::explore::places::destinations::destinations_by_ids(
        explore,
        vec![places.upper.to_string(); crate::explore::places::destinations::MAX_BATCH_ITEMS + 1],
    )
    .await;
    assert!(
        matches!(
            too_many,
            Err(crate::shared::errors::ApiError::Http { status: 400, .. })
        ),
        "{too_many:?}"
    );

    places.clear(&rig).await;
    rig.finish();
}

/// The explore state reads a pool that never connects; the communities
/// state's own pool is the scratch one.
fn unreachable_explore(_: &PgPool) -> crate::explore::SharedState {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(200))
        .connect_lazy("postgres://nobody@127.0.0.1:1/nowhere")
        .unwrap();
    Arc::new(crate::explore::ExploreState::new(
        pool,
        crate::explore::Settings::for_tests(),
        None,
    ))
}

#[tokio::test]
async fn a_failed_destinations_lookup_answers_the_bare_rows() {
    let Some(rig) = Rig::with_explore(Settings::for_tests(), unreachable_explore).await else {
        return;
    };
    let places = Places::seed(&rig).await;
    for row in places.rows(&rig).await {
        assert_eq!(keys(&row), BARE, "{row}");
    }
    places.clear(&rig).await;

    // an empty page asks nothing
    let owner = wallet();
    let empty = rig.community(&owner, false).await;
    let (status, v) = hit(
        &rig.app,
        Case::new("get", format!("/v1/communities/{empty}/places")),
    )
    .await;
    assert_eq!(
        (status, &v["data"]["results"]),
        (StatusCode::OK, &json!([]))
    );
    rig.finish();
}
