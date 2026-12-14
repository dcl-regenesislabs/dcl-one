//! The gatekeeper's tests that need the SQL-backed worlds permission core
//! and room resolver (`worlds::policy::Policy`, `worlds::rooms::SceneResolver`),
//! which `catalyst-comms` does not link: scene ownership and admin decisions,
//! world access and scene resolution, the stream key of an administered
//! place, the world comms mints and the relay authority's room policy. They
//! moved here from the gatekeeper's unit tests with their names and
//! assertions, and run against the lib's scratch database
//! (`CATALYST_TEST_DATABASE_URL`; skipped without it) with uuid-scoped rows.

async fn serve_livekit_fixture(app: axum::Router) -> String {
    let app = app.route(
        "/twirp/livekit.RoomService/ListRooms",
        axum::routing::post(|| async { axum::Json(serde_json::json!({"rooms": []})) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

/// From the gatekeeper's contract tests (`gatekeeper/tests.rs`): scene
/// ownership and admin decisions, world access and scene resolution.
mod tests {
    use std::sync::Arc;

    use axum::Json;
    use axum::extract::{Query, State};
    use sqlx::PgPool;
    use uuid::Uuid;

    use catalyst::comms::Address;
    use catalyst::comms::gatekeeper::admission::scene::{self, PlaceLookup};
    use catalyst::comms::gatekeeper::{
        CommsState, Moderation, Settings, SharedState, admission, moderation,
    };
    use catalyst::http::Outbound;
    use catalyst::shared::test_keys::{KEY, address_of, signed};
    use catalyst::worlds::policy::{PersonalWorldsPolicy, Policy};
    use catalyst::worlds::rooms::SceneResolver;

    fn wallet() -> Address {
        Address::parse(&format!("0x00000000{}", Uuid::new_v4().simple())).unwrap()
    }

    fn tag() -> String {
        Uuid::new_v4().simple().to_string()[..8].to_string()
    }

    async fn scratch() -> Option<PgPool> {
        catalyst::db::scratch::pool(8).await
    }

    /// The `OriginalUri` of a handler called in process: the route at the root.
    fn at(route: &str) -> axum::extract::OriginalUri {
        axum::extract::OriginalUri(route.parse().unwrap())
    }

    /// The gatekeeper over the SQL-backed permission core and room resolver,
    /// as the old `CommsState::new` built them (no personal worlds, no
    /// marketplace).
    fn state_with(pool: PgPool, settings: Settings) -> SharedState {
        state_reading(pool, settings, None)
    }

    /// [`state_with`] whose policy reads DCL NAME holders from `names`.
    fn state_reading(
        pool: PgPool,
        settings: Settings,
        names: Option<catalyst::chain_index::graph::test_support::Names>,
    ) -> SharedState {
        let market = names.map(catalyst::chain_index::graph::test_support::index_reading);
        Arc::new(CommsState::new(
            pool.clone(),
            Outbound::for_tests(),
            settings,
            None,
            None,
            Arc::new(
                Policy::new(pool.clone(), PersonalWorldsPolicy::disabled(), market)
                    .with_subgraph_names(),
            ),
            Arc::new(SceneResolver::new(pool)),
            Arc::new(catalyst::comms::presence::Presence::new()),
            Arc::new(catalyst::comms::interfaces::test_support::StubDirectory::default()),
        ))
    }

    async fn seed_place(pool: &PgPool, id: &str, raw: serde_json::Value, base_position: &str) {
        sqlx::query(
            "INSERT INTO explore.place (id, base_position, raw) VALUES ($1, $2, $3::jsonb)",
        )
        .bind(id)
        .bind(base_position)
        .bind(raw)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn seed_world_scene(pool: &PgPool, world: &str, entity_id: &str, parcels: &[&str]) {
        sqlx::query("INSERT INTO worlds.worlds (name) VALUES ($1) ON CONFLICT DO NOTHING")
            .bind(world)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size, mirror_source, created_at) \
             VALUES ($1, $2, '[]'::json, '{}'::jsonb, $3, $4, 1, NULL, timezone('UTC', now()) + ($5 || ' seconds')::interval)",
        )
        .bind(world)
        .bind(entity_id)
        .bind(catalyst::shared::identity::ZERO_ADDRESS)
        .bind(parcels.iter().map(|p| p.to_string()).collect::<Vec<_>>())
        .bind(entity_id.len().to_string())
        .execute(pool)
        .await
        .unwrap();
    }

    fn meta(realm: &str, scene: &str, device: Option<&str>) -> String {
        let mut m =
            serde_json::json!({ "signer": "dcl:explorer", "realmName": realm, "sceneId": scene });
        if let Some(d) = device {
            m["deviceIdentifier"] = serde_json::json!(d);
        }
        m.to_string()
    }

    fn writes_on() -> Option<axum::Extension<catalyst::comms::writes::Switch>> {
        Some(axum::Extension(catalyst::comms::writes::Switch(true)))
    }

    /// A published land-authz index on `pool`: `parcel_owner` holds (10,20),
    /// estate 500 (owned by `estate_owner`) holds (10,21), and `bystander`
    /// holds (11,20).
    async fn seed_land_index(
        pool: &PgPool,
        settings: &catalyst::land_authz::Settings,
        parcel_owner: &Address,
        estate_owner: &Address,
        bystander: &Address,
    ) {
        sqlx::query("INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, folded_block, folded_at, full_replay_started) VALUES ($1, $2, $3, 1, 1, timezone('UTC', now()), true)")
            .bind(&settings.network).bind(&settings.land_registry).bind(&settings.estate_registry)
            .execute(pool).await.unwrap();
        for (x, y, owner) in [
            (10, 20, parcel_owner.as_str()),
            (10, 21, settings.estate_registry.as_str()),
            (11, 20, bystander.as_str()),
        ] {
            sqlx::query("INSERT INTO land_authz.token_right (token_address, token_id, x, y, owner, updated_block, updated_log) VALUES ($1, $2::int::numeric * 340282366920938463463374607431768211456 + $3::int::numeric, $2, $3, $4, 1, 0)")
                .bind(&settings.land_registry).bind(x).bind(y).bind(owner)
                .execute(pool).await.unwrap();
        }
        sqlx::query("INSERT INTO land_authz.token_right (token_address, token_id, owner, updated_block, updated_log) VALUES ($1, 500, $2, 1, 0)")
            .bind(&settings.estate_registry).bind(estate_owner.as_str())
            .execute(pool).await.unwrap();
        sqlx::query("INSERT INTO land_authz.estate_land (land_token_id, estate_token_id, updated_block, updated_log) VALUES (10::numeric * 340282366920938463463374607431768211456 + 21, 500, 1, 0)")
            .execute(pool).await.unwrap();
    }

    /// Comms over `pool` whose scene policy reads LAND rights from `land`
    /// alone (`None`: no LAND source attached).
    fn state_with_land(
        pool: PgPool,
        land: Option<Arc<catalyst::land_authz::LandAuthzState>>,
    ) -> SharedState {
        let market = catalyst::chain_index::ChainIndex::new(
            Outbound::for_tests(),
            catalyst::chain_index::IndexSettings::for_tests(),
        );
        let market = Arc::new(market);
        Arc::new(CommsState::new(
            pool.clone(),
            Outbound::for_tests(),
            Settings::for_tests(),
            Some(market.clone()),
            None,
            Arc::new(
                Policy::new(pool.clone(), PersonalWorldsPolicy::disabled(), Some(market))
                    .with_subgraph_names()
                    .with_land_authz(land),
            ),
            Arc::new(SceneResolver::new(pool)),
            Arc::new(catalyst::comms::presence::Presence::new()),
            Arc::new(catalyst::comms::interfaces::test_support::StubDirectory::default()),
        ))
    }

    /// Genesis City moderation, from the land-authz index: a parcel owner and
    /// an estate owner are scene owners without an admin row (so they can add
    /// the first admin, ban and unban), a bystander is refused, an index that
    /// is not published is 503 and no LAND source is a refusal.
    #[tokio::test]
    async fn a_land_owner_moderates_a_genesis_scene_without_an_admin_row() {
        // Readiness is global per network: a database of its own keeps this
        // fixture from replacing a concurrent test's LAND source.
        let Some(pool) = catalyst::db::scratch::isolated_pool(8).await else {
            return;
        };
        let (parcel_owner, estate_owner, bystander, first_admin) =
            (wallet(), wallet(), wallet(), wallet());
        let settings = catalyst::land_authz::Settings::for_tests();
        seed_land_index(&pool, &settings, &parcel_owner, &estate_owner, &bystander).await;
        let land = Arc::new(catalyst::land_authz::LandAuthzState::new(
            pool.clone(),
            Outbound::for_tests(),
            settings,
        ));
        let state = state_with_land(pool.clone(), Some(land));
        let place_id = format!("genesis-{}", tag());
        // The place covers (10,20) and (10,21); (11,20) is the bystander's parcel next door.
        seed_place(
            &pool,
            &place_id,
            serde_json::json!({ "positions": ["10,20", "10,21"] }),
            "10,20",
        )
        .await;
        let place = PlaceLookup::new(&state, &place_id, &place_id);
        assert!(
            scene::scene_owner_or_admin_decision(&state, &place, &parcel_owner)
                .await
                .is_allowed(),
            "the parcel owner"
        );
        assert!(
            scene::scene_owner_or_admin_decision(&state, &place, &estate_owner)
                .await
                .is_allowed(),
            "the estate owner"
        );
        let refused = scene::scene_owner_or_admin_decision(&state, &place, &bystander)
            .await
            .into_result()
            .unwrap_err();
        assert_eq!(
            (refused.http_status(), refused.to_string().as_str()),
            (
                403,
                "refused: signer is not an owner or admin of this scene"
            )
        );
        // The owner adds the first admin, who then holds the same authority.
        state
            .moderation
            .add_admin(&place_id, &first_admin, &parcel_owner, None)
            .await
            .unwrap();
        assert!(
            scene::scene_owner_or_admin_decision(&state, &place, &first_admin)
                .await
                .is_allowed()
        );
        let err = scene::ensure_target_not_protected(&state, &place, &estate_owner)
            .await
            .expect_err("an owner cannot be banned");
        assert_eq!(err.code, 400);
        // An index that stops being published is a 503, never a refusal (the
        // cache holds the answered set; a new place misses it).
        sqlx::query("DELETE FROM land_authz.index_cursor")
            .execute(&pool)
            .await
            .unwrap();
        let other_place = format!("genesis-{}", tag());
        seed_place(
            &pool,
            &other_place,
            serde_json::json!({ "positions": ["50,50"] }),
            "50,50",
        )
        .await;
        let other = PlaceLookup::new(&state, &other_place, &other_place);
        let undetermined = scene::scene_owner_or_admin_decision(&state, &other, &bystander)
            .await
            .into_result()
            .unwrap_err();
        assert_eq!(undetermined.http_status(), 503, "{undetermined}");
        assert!(
            undetermined.to_string().contains("land-authz-index"),
            "the refusal names the index: {undetermined}"
        );
        // A ban cannot tell whether its target holds LAND there either.
        let err = scene::ensure_target_not_protected(&state, &other, &bystander)
            .await
            .expect_err("a ban target cannot be checked");
        assert_eq!(err.code, 503, "{}", err.message);
        assert!(err.message.contains("land-authz-index"), "{}", err.message);
        // No LAND source attached: an explicit refusal, as for worlds.
        let unconfigured = state_with_land(pool.clone(), None);
        let place = PlaceLookup::new(&unconfigured, &place_id, &place_id);
        assert!(
            !scene::scene_owner_or_admin_decision(&unconfigured, &place, &parcel_owner)
                .await
                .is_allowed()
        );
    }

    #[tokio::test]
    async fn scene_ban_rejects_admin_target_and_admin_decisions_are_explicit() {
        let Some(pool) = scratch().await else { return };
        let state = state_with(pool.clone(), Settings::for_tests());
        let place_id = format!("place-{}", tag());
        let (admin, owner, bystander) = (wallet(), wallet(), wallet());
        state
            .moderation
            .add_admin(&place_id, &admin, &owner, None)
            .await
            .unwrap();
        let place = PlaceLookup::new(&state, &place_id, &place_id);
        let err = scene::ensure_target_not_protected(&state, &place, &admin)
            .await
            .expect_err("banning a scene admin must be rejected");
        assert_eq!(
            (err.code, err.message.as_str()),
            (400, "Cannot ban this address")
        );
        scene::ensure_target_not_protected(&state, &place, &bystander)
            .await
            .expect("a regular user remains bannable");
        assert!(
            scene::scene_owner_or_admin_decision(&state, &place, &admin)
                .await
                .is_allowed()
        );
        let refused = scene::scene_owner_or_admin_decision(&state, &place, &bystander)
            .await
            .into_result()
            .unwrap_err();
        assert_eq!(
            (refused.http_status(), refused.to_string().as_str()),
            (
                403,
                "refused: signer is not an owner or admin of this scene"
            )
        );
        let listed = state
            .moderation
            .list_active_admins(&place_id, None)
            .await
            .unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].admin, admin.as_str());
        assert_eq!(listed[0].added_by, owner.as_str());
        assert_eq!(
            state
                .moderation
                .remove_admin(&place_id, &admin, None)
                .await
                .unwrap(),
            1
        );
        assert!(
            state
                .moderation
                .list_active_admins(&place_id, None)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            !scene::scene_owner_or_admin_decision(&state, &place, &admin)
                .await
                .is_allowed(),
            "a removed admin holds nothing"
        );
        state
            .moderation
            .add_admin(&place_id, &admin, &owner, None)
            .await
            .unwrap();
        assert_eq!(
            state
                .moderation
                .list_active_admins(&place_id, Some(&admin))
                .await
                .unwrap()
                .len(),
            1,
            "re-adding flips the same row back"
        );
        // A dead store is only undetermined once the pool gives up connecting. The
        // paused clock runs its connect retries and acquire timeout without waiting
        // through them; the one socket left is the refused one.
        tokio::time::pause();
        let down = Moderation::new(
            PgPool::connect_lazy("postgres://postgres@127.0.0.1:1/postgres").unwrap(),
        );
        let undetermined = down
            .admin_decision(&place_id, &admin)
            .await
            .into_result()
            .unwrap_err();
        assert_eq!(
            undetermined.http_status(),
            503,
            "a dead store is undetermined, never a denial"
        );
    }

    #[tokio::test]
    async fn a_world_realm_resolves_its_scene_from_the_active_deployment_and_needs_world_access() {
        let Some(pool) = scratch().await else { return };
        let mut settings = Settings::for_tests();
        settings.livekit.api_url = super::serve_livekit_fixture(axum::Router::new()).await;
        let state = state_with(pool.clone(), settings);
        let world = format!("{}.dcl.eth", tag());
        seed_world_scene(&pool, &world, "bafkreiolder", &["0,0"]).await;
        seed_world_scene(&pool, &world, "bafkreinewest12", &["0,0", "1,0"]).await;
        assert_eq!(
            state
                .scenes
                .world_active_scene(
                    &catalyst::comms::world_identity::WorldName::parse(&world.to_uppercase())
                        .unwrap()
                )
                .await
                .unwrap()
                .as_ref()
                .map(|dep| dep.scene_id.as_str()),
            Some("bafkreinewest12"),
            "the newest scene, as /about advertises"
        );
        let realm = catalyst::comms::world_identity::RealmId::parse(&world).unwrap();
        let parcel_request = |x, y| catalyst::comms::rooms::RoomRequest::Parcel {
            realm: &realm,
            parcel: catalyst::comms::world_identity::Parcel { x, y },
        };
        assert_eq!(
            state
                .scenes
                .resolve(parcel_request(1, 0))
                .await
                .unwrap()
                .scene_id
                .unwrap()
                .as_str(),
            "bafkreinewest12"
        );
        assert!(matches!(
            state.scenes.resolve(parcel_request(9, 9)).await,
            Err(catalyst::comms::rooms::ResolveError::NoSceneAtParcel { .. })
        ));
        assert_eq!(
            state
                .scenes
                .world_active_scene(
                    &catalyst::comms::world_identity::WorldName::parse("nobody.dcl.eth").unwrap()
                )
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            scene::resolve_world_scene_id(&state, &world, &world)
                .await
                .unwrap(),
            "bafkreinewest12"
        );
        assert_eq!(
            scene::resolve_world_scene_id(&state, &world, "bafkreiolder")
                .await
                .unwrap(),
            "bafkreiolder",
            "an explicit deployed scene keeps its own room"
        );
        assert_eq!(
            scene::resolve_world_scene_id(&state, &world, "bafkreiexplicit")
                .await
                .unwrap_err()
                .code,
            404,
            "a scene not deployed in the world has no room"
        );
        assert_eq!(
            scene::resolve_world_scene_id(&state, "main", "bafkreiexplicit")
                .await
                .unwrap(),
            "bafkreiexplicit",
            "a shared realm's id is taken as given"
        );
        assert_eq!(
            scene::resolve_world_scene_id(&state, "nobody.dcl.eth", "nobody.dcl.eth")
                .await
                .unwrap_err()
                .code,
            400
        );
        assert_eq!(
            scene::resolve_listing_place_id(
                &state,
                None,
                &serde_json::json!({ "realmName": world })
            )
            .await
            .unwrap(),
            "bafkreinewest12"
        );

        // World access is the permission core's answer (the old HTTP hop to the
        // worlds service is gone): an unrestricted world admits, an allow-list
        // world admits its listed wallets only, a shared-secret world reads the
        // secret from the signed metadata.
        let headers = signed(
            KEY,
            "post",
            "/get-scene-adapter",
            &meta(&world, &world, None),
        )
        .await;
        let Json(resp) = admission::handlers::get_scene_adapter(
            State(state.clone()),
            at("/get-scene-adapter"),
            headers.clone(),
            writes_on(),
            axum::body::Bytes::new(),
        )
        .await
        .expect("an unrestricted world admits");
        let claims = catalyst::shared::livekit::decode_jwt_payload(
            resp.adapter.split("access_token=").nth(1).unwrap(),
        );
        assert_eq!(
            claims["video"]["room"],
            catalyst::comms::rooms::worlds_service_scene_room(
                &catalyst::comms::world_identity::WorldName::parse(&world).unwrap(),
                &catalyst::comms::world_identity::SceneId::parse("bafkreinewest12").unwrap()
            )
        );
        sqlx::query("UPDATE worlds.worlds SET access_type = 'allow-list' WHERE name = $1")
            .bind(&world)
            .execute(&pool)
            .await
            .unwrap();
        let err = admission::handlers::get_scene_adapter(
            State(state.clone()),
            at("/get-scene-adapter"),
            headers.clone(),
            writes_on(),
            axum::body::Bytes::new(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            (err.code, err.message.as_str()),
            (
                401,
                "Access denied, you are not authorized to access this world"
            )
        );
        let me = Address::parse(&address_of(KEY)).unwrap();
        sqlx::query("INSERT INTO worlds.world_permissions (world_name, permission, address) VALUES ($1, 'access', $2)").bind(&world).bind(&me).execute(&pool).await.unwrap();
        assert!(
            admission::handlers::get_scene_adapter(
                State(state.clone()),
                at("/get-scene-adapter"),
                headers,
                writes_on(),
                axum::body::Bytes::new()
            )
            .await
            .is_ok(),
            "allow-listed now"
        );
        let hash = bcrypt::hash("open sesame", 4).unwrap();
        sqlx::query("UPDATE worlds.worlds SET access_type = 'shared-secret', access_secret_hash = $2 WHERE name = $1").bind(&world).bind(&hash).execute(&pool).await.unwrap();
        let without = signed(
            KEY,
            "post",
            "/get-scene-adapter",
            &meta(&world, &world, None),
        )
        .await;
        assert_eq!(
            admission::handlers::get_scene_adapter(
                State(state.clone()),
                at("/get-scene-adapter"),
                without,
                writes_on(),
                axum::body::Bytes::new()
            )
            .await
            .unwrap_err()
            .code,
            401
        );
        let mut with_secret: serde_json::Value =
            serde_json::from_str(&meta(&world, &world, None)).unwrap();
        with_secret["secret"] = serde_json::json!("open sesame");
        let with_secret = signed(KEY, "post", "/get-scene-adapter", &with_secret.to_string()).await;
        assert!(
            admission::handlers::get_scene_adapter(
                State(state),
                at("/get-scene-adapter"),
                with_secret,
                writes_on(),
                axum::body::Bytes::new()
            )
            .await
            .is_ok(),
            "the signed secret admits"
        );
    }

    #[tokio::test]
    async fn scene_admin_routes_write_the_relations_under_the_scene_signer_gate() {
        let Some(pool) = scratch().await else { return };
        let mut state = state_with(pool.clone(), Settings::for_tests());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        Arc::get_mut(&mut state).unwrap().livekit.api_url =
            format!("http://{}", listener.local_addr().unwrap());
        let media =
            axum::Router::new().fallback(|| async { Json(serde_json::json!({"rooms":[]})) });
        let media_server = tokio::spawn(async move { axum::serve(listener, media).await.unwrap() });
        let place_id = format!("ToolkitScene{}", tag());
        let world = format!("toolkit-{}.eth", tag());
        seed_world_scene(&pool, &world, &place_id, &["10,20"]).await;
        let owner = Address::parse(&address_of(KEY)).unwrap();
        let new_admin = wallet();
        let metadata = serde_json::json!({ "signer": "decentraland-kernel-scene", "realmName": world, "sceneId": place_id, "parcel": "10,20" }).to_string();
        let body = serde_json::json!({ "place_id": place_id, "admin": new_admin.as_str() });

        let headers = signed(KEY, "post", "/scene-admin", &metadata).await;
        let err = moderation::handlers::add_admin(
            State(state.clone()),
            at("/scene-admin"),
            headers.clone(),
            Query(Default::default()),
            axum::body::Bytes::from(body.to_string()),
        )
        .await
        .map(|_| ())
        .unwrap_err();
        assert_eq!(
            (err.code, err.message.as_str()),
            (403, "signer is not an owner or admin of this scene"),
            "no stored owner or names reader: only explicit admins moderate"
        );

        state
            .moderation
            .add_admin(&place_id, &owner, &owner, None)
            .await
            .unwrap();
        moderation::handlers::add_admin(
            State(state.clone()),
            at("/scene-admin"),
            headers,
            Query(Default::default()),
            axum::body::Bytes::from(body.to_string()),
        )
        .await
        .expect("an explicit admin may add another");
        let explorer_signed = signed(
            KEY,
            "post",
            "/scene-admin",
            &serde_json::json!({ "signer": "dcl:explorer" }).to_string(),
        )
        .await;
        let err = moderation::handlers::add_admin(
            State(state.clone()),
            at("/scene-admin"),
            explorer_signed,
            Query(Default::default()),
            axum::body::Bytes::from(serde_json::json!({ "admin": new_admin.as_str() }).to_string()),
        )
        .await
        .map(|_| ())
        .unwrap_err();
        assert_eq!(err.code, 400, "the admin routes are scene-signed only");

        let list_headers = signed(KEY, "get", "/scene-admin", &metadata).await;
        let Json(list) = moderation::handlers::list_admins(
            State(state.clone()),
            at("/scene-admin"),
            list_headers,
            Query(moderation::handlers::PlaceQuery {
                place_id: Some(place_id.clone()),
                admin: None,
            }),
        )
        .await
        .unwrap();
        let admins: Vec<&str> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["admin"].as_str().unwrap())
            .collect();
        assert_eq!(admins.len(), 2);
        assert!(admins.contains(&owner.as_str()) && admins.contains(&new_admin.as_str()));
        assert!(list[0]["canBeRemoved"].as_bool().unwrap());

        let remove_headers = signed(KEY, "delete", "/scene-admin", &metadata).await;
        moderation::handlers::remove_admin(
            State(state.clone()),
            at("/scene-admin"),
            remove_headers,
            Query(std::collections::BTreeMap::from([
                ("place_id".into(), place_id.clone()),
                ("admin".into(), new_admin.as_str().into()),
            ])),
            axum::body::Bytes::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            state
                .moderation
                .list_active_admins(&place_id, None)
                .await
                .unwrap()
                .len(),
            1
        );

        let banned = wallet();
        let ban_headers = signed(KEY, "post", "/scene-bans", &metadata).await;
        moderation::handlers::ban_user(
            State(state.clone()),
            at("/scene-bans"),
            ban_headers,
            Query(Default::default()),
            axum::body::Bytes::from(
                serde_json::json!({"banned_address":banned.as_str().to_uppercase()}).to_string(),
            ),
        )
        .await
        .unwrap();
        assert!(
            state
                .moderation
                .is_scene_banned(&format!("{world}:10,20"), &banned)
                .await
                .unwrap()
        );
        let self_ban = signed(KEY, "post", "/scene-bans", &metadata).await;
        let err = moderation::handlers::ban_user(
            State(state.clone()),
            at("/scene-bans"),
            self_ban,
            Query(Default::default()),
            axum::body::Bytes::from(
                serde_json::json!({"banned_address":owner.as_str()}).to_string(),
            ),
        )
        .await
        .map(|_| ())
        .unwrap_err();
        assert_eq!(
            (err.code, err.message.as_str()),
            (400, "Cannot ban this address")
        );
        let list_headers = signed(KEY, "get", "/scene-bans", &metadata).await;
        let Json(page) = moderation::handlers::list_bans(
            State(state.clone()),
            at("/scene-bans"),
            list_headers,
            Query(moderation::handlers::BanQuery {
                place_id: Some(place_id.clone()),
                banned_address: None,
                limit: None,
                offset: None,
            }),
        )
        .await
        .unwrap();
        assert_eq!(
            (
                page.total,
                page.page,
                page.results[0]["bannedAddress"].as_str().unwrap()
            ),
            (1, 1, banned.as_str())
        );
        let unban_headers = signed(KEY, "delete", "/scene-bans", &metadata).await;
        moderation::handlers::unban_user(
            State(state.clone()),
            at("/scene-bans"),
            unban_headers,
            Query(std::collections::BTreeMap::from([
                ("place_id".into(), place_id.clone()),
                ("banned_address".into(), banned.as_str().into()),
            ])),
            axum::body::Bytes::new(),
        )
        .await
        .unwrap();
        assert!(
            !state
                .moderation
                .is_scene_banned(&format!("{world}:10,20"), &banned)
                .await
                .unwrap()
        );
        media_server.abort();
    }

    /// A world scene published through this node's deploy path advertises
    /// its realm name without `.dcl.eth` in `/about`; the explorer signs that
    /// name with the realm URL `<host>/world/<name>`, and the Admin Toolkit's
    /// moderation reads resolve that signed scene in the world.
    #[tokio::test]
    async fn a_scene_published_here_moderates_under_the_realm_name_its_about_advertises() {
        use catalyst::comms::world_identity::{Parcel, ParcelSet, WorldName};
        use catalyst::worlds::core::store::{self, SceneDeployment};
        use catalyst::worlds::policy::Deploy;

        let Some(pool) = scratch().await else { return };
        let state = state_with(pool.clone(), Settings::for_tests());
        let label = format!("direct{}", tag());
        let world = WorldName::parse(&format!("{label}.dcl.eth")).unwrap();
        let scene_id = format!("DirectScene{}", tag());
        let owner = Address::parse(&address_of(KEY)).unwrap();
        let entity = serde_json::json!({
            "type": "scene",
            "timestamp": 1000,
            "pointers": ["0,0"],
            "metadata": {
                "display": { "title": "Direct" },
                "scene": { "base": "0,0", "parcels": ["0,0"] },
                "worldConfiguration": { "name": world.display() },
            },
        });
        let dir = std::env::temp_dir().join(format!("catalyst-gk-direct-{}", tag()));
        let storage = catalyst::storage::Storage::from_config(&dir).await.unwrap();
        let parcels: ParcelSet = [Parcel::parse("0,0").unwrap()].into_iter().collect();
        store::deploy_scene(
            &pool,
            &storage,
            SceneDeployment {
                world: &world,
                name_owner: Some(&owner),
                entity_id: &scene_id,
                deployer: &owner,
                deployment_auth_chain: &serde_json::json!([{ "type": "SIGNER", "payload": owner.as_str() }]),
                entity: &entity,
                parcels: &parcels,
                size: 1,
                replacement: &Deploy::Owner,
                forward_to: None,
                quota: None,
                name_check: None,
            },
        )
        .await
        .unwrap();

        let about = catalyst::worlds::about::build_about(
            &catalyst::worlds::Settings::for_tests("https://node.example"),
            world.display(),
            catalyst::worlds::queries::world_about(&pool, world.display())
                .await
                .unwrap(),
        )
        .unwrap();
        let realm_name = about.configurations.realm_name.clone();
        assert_eq!(realm_name, label, "a world published here strips .dcl.eth");

        // The grant is on the scene's place: its identity in the world.
        let place: String = sqlx::query_scalar(
            "SELECT identity::text FROM explore.world_scene_place WHERE world_name = $1 AND entity_id = $2",
        )
        .bind(world.key())
        .bind(&scene_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        state
            .moderation
            .add_admin(&place, &owner, &owner, None)
            .await
            .unwrap();
        // What the explorer signs for a scene of that realm
        // (`restricted_actions::SignedFetchMeta`).
        let metadata = serde_json::json!({
            "signer": "decentraland-kernel-scene",
            "sceneId": scene_id,
            "parcel": "0,0",
            "realm": {
                "hostname": format!("node.example/world/{}", world.display()),
                "protocol": "v3",
                "serverName": realm_name,
            },
        })
        .to_string();
        let Json(admins) = moderation::handlers::list_admins(
            State(state.clone()),
            at("/scene-admin"),
            signed(KEY, "get", "/scene-admin", &metadata).await,
            Query(moderation::handlers::PlaceQuery {
                place_id: None,
                admin: None,
            }),
        )
        .await
        .expect("the signed scene resolves in its world");
        assert!(
            admins
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["admin"].as_str() == Some(owner.as_str()))
        );
        let Json(bans) = moderation::handlers::list_bans(
            State(state.clone()),
            at("/scene-bans"),
            signed(KEY, "get", "/scene-bans", &metadata).await,
            Query(moderation::handlers::BanQuery {
                place_id: None,
                banned_address: None,
                limit: None,
                offset: None,
            }),
        )
        .await
        .expect("the owner's admin lists the world scene's bans");
        assert_eq!(bans.total, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Both ban listings take the authority the ban writes take: the world's
    /// NAME holder and an explicit scene admin read them, anyone else gets
    /// the upstream 401 on both routes. Without a names reader the stored
    /// owner is not the holder.
    #[tokio::test]
    async fn listing_scene_bans_requires_the_scene_owner_or_an_admin() {
        use catalyst::shared::test_keys::random_key;
        let Some(pool) = scratch().await else { return };
        let names = catalyst::chain_index::graph::test_support::Names::default();
        let state = state_reading(pool.clone(), Settings::for_tests(), Some(names.clone()));
        let place_id = format!("BanListScene{}", tag());
        let label = format!("banlist{}", tag());
        let world = format!("{label}.dcl.eth");
        seed_world_scene(&pool, &world, &place_id, &["10,20"]).await;
        let (owner_key, admin_key, stranger_key) = (random_key(), random_key(), random_key());
        let owner = Address::parse(&address_of(&owner_key)).unwrap();
        let admin = Address::parse(&address_of(&admin_key)).unwrap();
        names.set(&owner, &label);
        sqlx::query("UPDATE worlds.worlds SET owner = $2 WHERE name = $1")
            .bind(&world)
            .bind(&owner)
            .execute(&pool)
            .await
            .unwrap();
        state
            .moderation
            .add_admin(&place_id, &admin, &owner, None)
            .await
            .unwrap();
        let banned = wallet();
        state
            .moderation
            .scene_ban(
                &format!("{world}:10,20"),
                &banned,
                &owner,
                &[],
                "Scene",
                None,
            )
            .await
            .unwrap();
        let metadata = serde_json::json!({ "signer": "decentraland-kernel-scene", "realmName": world, "sceneId": place_id, "parcel": "10,20" }).to_string();
        let query = || {
            Query(moderation::handlers::BanQuery {
                place_id: None,
                banned_address: None,
                limit: None,
                offset: None,
            })
        };
        let list = |key: String| {
            let (state, metadata) = (state.clone(), metadata.clone());
            async move {
                let headers = signed(&key, "get", "/scene-bans", &metadata).await;
                moderation::handlers::list_bans(State(state), at("/scene-bans"), headers, query())
                    .await
                    .map(|Json(page)| page)
            }
        };
        let list_addresses = |key: String| {
            let (state, metadata) = (state.clone(), metadata.clone());
            async move {
                let headers = signed(&key, "get", "/scene-bans/addresses", &metadata).await;
                moderation::handlers::list_ban_addresses(
                    State(state),
                    at("/scene-bans/addresses"),
                    headers,
                    query(),
                )
                .await
                .map(|Json(page)| page)
            }
        };

        for (who, key) in [("owner", &owner_key), ("admin", &admin_key)] {
            let page = list(key.clone()).await.expect(who);
            assert_eq!(
                (page.total, page.results[0]["bannedAddress"].as_str()),
                (1, Some(banned.as_str())),
                "{who}"
            );
            let page = list_addresses(key.clone()).await.expect(who);
            assert_eq!(page.results, vec![banned.as_str().to_string()], "{who}");
        }

        let refused = list(stranger_key.clone()).await.map(|_| ()).unwrap_err();
        assert_eq!(
            (refused.code, refused.message.as_str()),
            (401, "User does not have permission to list scene bans")
        );
        let refused = list_addresses(stranger_key).await.map(|_| ()).unwrap_err();
        assert_eq!(
            (refused.code, refused.message.as_str()),
            (401, "User does not have permission to list scene bans")
        );
        let body = axum::body::to_bytes(
            axum::response::IntoResponse::into_response(refused).into_body(),
            usize::MAX,
        )
        .await
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({ "error": "User does not have permission to list scene bans" })
        );

        let unread = state_with(pool.clone(), Settings::for_tests());
        let headers = signed(&owner_key, "get", "/scene-bans", &metadata).await;
        let refused =
            moderation::handlers::list_bans(State(unread), at("/scene-bans"), headers, query())
                .await
                .map(|_| ())
                .unwrap_err();
        assert_eq!(refused.code, 401, "stored owner without a names reader");
    }
}

/// From `gatekeeper/streaming.rs`: the stream key lifecycle over a place
/// the signer administers (`Policy::is_admin` over `social.scene_admins`).
mod stream_access {
    use std::sync::Arc;

    use axum::Json;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use serde_json::Value;
    use tower::ServiceExt;
    use uuid::Uuid;

    use catalyst::comms::Address;
    use catalyst::comms::gatekeeper::auth::SCENE_SIGNER;
    use catalyst::comms::gatekeeper::moderation::store::{
        CreateBan, PLATFORM_BANNED_MSG, UpsertPlayerConnection,
    };
    use catalyst::comms::gatekeeper::streaming::{
        FOUR_DAYS_MS, NOT_AUTHORIZED_TO_STREAM_MSG, PATH, STREAM_ACCESS_EXPIRED_MSG,
        STREAM_ACCESS_NOT_FOUND_MSG,
    };
    use catalyst::comms::gatekeeper::{CommsState, LiveKit, Settings, SharedState, router};
    use catalyst::http::Outbound;
    use catalyst::shared::test_keys::{address_of, random_key, signed};
    use catalyst::worlds::policy::{PersonalWorldsPolicy, Policy};
    use catalyst::worlds::rooms::SceneResolver;

    /// An active Genesis scene on one parcel. The scene that held the parcel
    /// is marked as replaced, as the deploy write does (`deleter_deployment`).
    async fn deploy_scene(pool: &sqlx::PgPool, entity_id: &str, parcel: &str) {
        sqlx::query(
            "WITH ins AS (INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, entity_metadata, \
             entity_timestamp, entity_pointers, local_timestamp, auth_chain) \
             VALUES ('0x0000000000000000000000000000000000000001', 'v3', 'scene', $1, $2, timezone('UTC', now()), $3, \
             timezone('UTC', now()), '[]'::json) RETURNING id) \
             UPDATE content.deployments old SET deleter_deployment = ins.id FROM ins \
             WHERE old.entity_id IN (SELECT entity_id FROM content.active_pointers WHERE pointer = ANY($3))",
        )
        .bind(entity_id)
        .bind(sqlx::types::Json(serde_json::json!({ "v": { "scene": { "base": parcel, "parcels": [parcel] } } })))
        .bind(vec![parcel.to_string()])
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO content.active_pointers (pointer, entity_id, entity_type) VALUES ($1, $2, 'scene') \
             ON CONFLICT (pointer) DO UPDATE SET entity_id = EXCLUDED.entity_id",
        )
        .bind(parcel)
        .bind(entity_id)
        .execute(pool)
        .await
        .unwrap();
    }

    /// Waits for the cleanup that a request left to its task, for the keys
    /// of `place_id`: it is delivered, or it failed once and stays for the job.
    async fn settled(pool: &sqlx::PgPool, place_id: &str) {
        let fresh = "SELECT EXISTS (SELECT FROM social.scene_stream_cleanup WHERE place_id = $1 AND attempts = 0)";
        for _ in 0..1000 {
            if !sqlx::query_scalar::<_, bool>(fresh)
                .bind(place_id)
                .fetch_one(pool)
                .await
                .unwrap()
            {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the cleanup of {place_id} did not settle");
    }

    /// A stub LiveKit Ingress service: `ListIngress` answers empty,
    /// `CreateIngress` mints `IN_<n>`/`sk_<n>`, `DeleteIngress` records the id.
    async fn ingress_stub() -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        use axum::routing::post;
        let log = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let app = axum::Router::new()
            .route("/twirp/livekit.Ingress/ListIngress", post(|| async { Json(serde_json::json!({ "items": [] })) }))
            .route(
                "/twirp/livekit.Ingress/CreateIngress",
                post({
                    let counter = counter.clone();
                    move || async move {
                        let n = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                        Json(serde_json::json!({ "ingressId": format!("IN_{n}"), "url": "rtmp://ingest.local/live", "streamKey": format!("sk_{n}") }))
                    }
                }),
            )
            .route(
                "/twirp/livekit.Ingress/DeleteIngress",
                post({
                    let log = log.clone();
                    move |Json(body): Json<Value>| async move {
                        log.lock().unwrap().push(body["ingressId"].as_str().unwrap_or_default().to_string());
                        Json(serde_json::json!({}))
                    }
                }),
            );
        (super::serve_livekit_fixture(app).await, log)
    }

    async fn call(
        app: &axum::Router,
        key: &str,
        method: &str,
        metadata: &str,
    ) -> (StatusCode, Value) {
        let headers = signed(
            key,
            &method.to_ascii_lowercase(),
            &format!("/comms-gatekeeper{PATH}"),
            metadata,
        )
        .await;
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/comms-gatekeeper{PATH}"));
        for (k, v) in headers.iter() {
            req = req.header(k, v);
        }
        let resp = app
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// A Genesis scene synced from a peer (no `content.local_entities` row)
    /// has a place only once the catalogue holds one: the local derive pass
    /// skips it, so stream access answers 404; the whole-content derive pass
    /// (`PLACES_DERIVE_FROM_CONTENT` without the places mirror) lists it, and
    /// the key is stored under that place.
    #[tokio::test]
    async fn a_peer_synced_genesis_scene_streams_once_the_catalogue_lists_it() {
        use catalyst::explore::places::derive::{self, DeriveScope};
        // The whole-content pass rewrites derived rows, so the database is this test's own.
        let Some(pool) = catalyst::db::scratch::isolated_pool(4).await else {
            return;
        };
        let admin_key = random_key();
        let admin = Address::parse(&address_of(&admin_key)).unwrap();
        let (host, _deleted) = ingress_stub().await;
        let settings = Settings {
            livekit: LiveKit {
                api_url: host,
                ..Settings::for_tests().livekit
            },
            ..Settings::for_tests()
        };
        let state: SharedState = Arc::new(CommsState::new(
            pool.clone(),
            Outbound::for_tests(),
            settings,
            None,
            None,
            Arc::new(Policy::new(
                pool.clone(),
                PersonalWorldsPolicy::disabled(),
                None,
            )),
            Arc::new(SceneResolver::new(pool.clone())),
            Arc::new(catalyst::comms::presence::Presence::new()),
            Arc::new(catalyst::comms::interfaces::test_support::StubDirectory::default()),
        ));
        let app = axum::Router::new().nest("/comms-gatekeeper", router(state.clone()));
        let token = Uuid::new_v4().as_u128();
        let parcel = &format!(
            "{},{}",
            (token % 301) as i32 - 150,
            ((token >> 64) % 301) as i32 - 150
        );
        let scene_id = format!("bafkreipeer{}", Uuid::new_v4().simple());
        deploy_scene(&pool, &scene_id, parcel).await;
        state
            .moderation
            .add_admin(parcel, &admin, &admin, None)
            .await
            .unwrap();
        let metadata = serde_json::json!({ "signer": SCENE_SIGNER, "realmName": "main", "parcel": parcel, "sceneId": scene_id }).to_string();

        // A known gap while production derives places from local scenes only (#1462).
        derive::run_once(&pool, DeriveScope::Local, "/content")
            .await
            .unwrap();
        for method in ["GET", "POST"] {
            let (status, body) = call(&app, &admin_key, method, &metadata).await;
            assert_eq!(
                (status, body["error"].as_str()),
                (
                    StatusCode::NOT_FOUND,
                    Some("place not found for this scene")
                ),
                "{method} before the catalogue lists the scene"
            );
        }

        derive::run_once(&pool, DeriveScope::All, "/content")
            .await
            .unwrap();
        let place_id: String = sqlx::query_scalar(
            "SELECT id FROM explore.place WHERE NOT world AND base_position = $1",
        )
        .bind(parcel)
        .fetch_one(&pool)
        .await
        .unwrap();
        let (status, body) = call(&app, &admin_key, "GET", &metadata).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::NOT_FOUND, Some(STREAM_ACCESS_NOT_FOUND_MSG)),
            "the place resolves: no key yet"
        );
        let (status, body) = call(&app, &admin_key, "POST", &metadata).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let stored: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM social.scene_stream_access WHERE place_id = $1 AND active)",
        )
        .bind(&place_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(stored, "the key is stored under the derived place");
    }

    /// The lifecycle over a Genesis place the signer administers: add mints
    /// once, list reads it, reset replaces the ingress, the webhook flips
    /// `streaming`, remove deletes it; a stranger is refused; a platform
    /// ban refuses list/add/reset before anything is minted, never remove.
    #[tokio::test]
    async fn a_scene_admin_mints_lists_resets_and_removes_the_stream_key() {
        let Some(pool) = catalyst::db::scratch::pool(4).await else {
            return;
        };
        let admin_key = random_key();
        let admin = Address::parse(&address_of(&admin_key)).unwrap();
        let land_owner = Address::parse(&address_of(&random_key())).unwrap();
        let token = Uuid::new_v4().as_u128();
        let (x, y) = (
            (token % 301) as i32 - 150,
            ((token >> 64) % 301) as i32 - 150,
        );
        let parcel = format!("{x},{y}");
        let document = serde_json::json!({ "owner": land_owner.as_str() });
        let land_app = axum::Router::new().route(
            &format!("/parcels/{x}/{y}/operators"),
            axum::routing::get(move || {
                let document = document.clone();
                async move { Json(document) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let land_url = format!("http://{}", listener.local_addr().unwrap());
        let land_server =
            tokio::spawn(async move { axum::serve(listener, land_app).await.unwrap() });
        let policy = Arc::new(
            Policy::new(pool.clone(), PersonalWorldsPolicy::disabled(), None).with_land_operators(
                Some(catalyst::worlds::policy::LandOperatorsReader::new(
                    Outbound::for_tests().allowing_private_hosts(),
                    &land_url,
                )),
            ),
        );
        let document = policy
            .land_document(catalyst::comms::world_identity::Parcel::parse(&parcel).unwrap())
            .await
            .expect("LAND operators fixture must answer the notification owner's parcel")
            .expect("LAND operators reader must be configured");
        assert_eq!(
            document
                .as_ref()
                .as_ref()
                .expect("fixture parcel must have a LAND document")
                .owner,
            land_owner.as_str(),
        );
        let directory =
            Arc::new(catalyst::comms::interfaces::test_support::StubDirectory::default());
        let (host, deleted) = ingress_stub().await;
        let settings = Settings {
            livekit: LiveKit {
                api_url: host,
                ..Settings::for_tests().livekit
            },
            ..Settings::for_tests()
        };
        let state: SharedState = Arc::new(CommsState::new(
            pool.clone(),
            Outbound::for_tests(),
            settings,
            None,
            None,
            policy,
            Arc::new(SceneResolver::new(pool.clone())),
            Arc::new(catalyst::comms::presence::Presence::new()),
            directory.clone(),
        ));
        let app = axum::Router::new().nest("/comms-gatekeeper", router(state.clone()));
        let place_id = Uuid::new_v4().to_string();
        // LAND determines ownership; local admins also receive reset/revoke notices.
        // Self-declared catalogue ownership must not redirect those notifications.
        sqlx::query(
            "INSERT INTO explore.place (id, base_position, raw) VALUES ($1, $2, $3::jsonb)",
        )
        .bind(&place_id)
        .bind(&parcel)
        .bind(serde_json::json!({ "world": false, "positions": [parcel], "owner": address_of(&admin_key) }))
        .execute(&pool)
        .await
        .unwrap();
        let scene_id = format!("bafkreistream{}", Uuid::new_v4().simple());
        deploy_scene(&pool, &scene_id, &parcel).await;
        // On the scene's place (its base parcel), where `/scene-admin` stores a
        // grant; the catalogue place id keys the credential only.
        state
            .moderation
            .add_admin(&parcel, &admin, &admin, None)
            .await
            .unwrap();
        let metadata = serde_json::json!({ "signer": SCENE_SIGNER, "realmName": "main", "parcel": parcel, "sceneId": scene_id }).to_string();

        // An admin granted through `POST /scene-admin` (the Admin Toolkit's
        // route) reads the stream routes too, as upstream's `isSceneOwnerOrAdmin`.
        let granted_key = random_key();
        let grant_path = "/comms-gatekeeper/scene-admin";
        let mut grant = Request::builder().method("POST").uri(grant_path);
        for (k, v) in signed(&admin_key, "post", grant_path, &metadata)
            .await
            .iter()
        {
            grant = grant.header(k, v);
        }
        let granted = app
            .clone()
            .oneshot(
                grant
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({ "admin": address_of(&granted_key) }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(granted.status(), StatusCode::NO_CONTENT);
        // A redeploy on the same base parcel is the same place: its admins stay.
        let scene_id = format!("bafkreistream{}", Uuid::new_v4().simple());
        deploy_scene(&pool, &scene_id, &parcel).await;
        let metadata = serde_json::json!({ "signer": SCENE_SIGNER, "realmName": "main", "parcel": parcel, "sceneId": scene_id }).to_string();
        let (status, body) = call(&app, &granted_key, "GET", &metadata).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::NOT_FOUND, Some(STREAM_ACCESS_NOT_FOUND_MSG)),
            "a granted admin is authorized: no key yet, not a refusal"
        );
        let (status, body) = call_at(
            &app,
            &granted_key,
            "GET",
            "/cast/presenters",
            &serde_json::json!({ "signer": SCENE_SIGNER, "realm": { "serverName": "main" }, "parcel": parcel, "sceneId": scene_id }).to_string(),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "a granted admin reaches the presenter lookup: no stream yet ({body})"
        );

        let (status, body) = call(&app, &admin_key, "GET", &metadata).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::NOT_FOUND, Some(STREAM_ACCESS_NOT_FOUND_MSG))
        );
        // A reset with nothing to reset is a 404, not the reset's 500.
        let (status, body) = call(&app, &admin_key, "PUT", &metadata).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::NOT_FOUND, Some(STREAM_ACCESS_NOT_FOUND_MSG))
        );
        let (status, minted) = call(&app, &admin_key, "POST", &metadata).await;
        assert_eq!(status, StatusCode::OK, "{minted}");
        assert_eq!(
            (
                minted["streaming_url"].as_str(),
                minted["streaming_key"].as_str()
            ),
            (Some("rtmp://ingest.local/live"), Some("sk_1"))
        );
        assert_eq!(
            minted["ends_at"].as_i64().unwrap() - minted["created_at"].as_i64().unwrap(),
            FOUR_DAYS_MS
        );
        let (_, again) = call(&app, &admin_key, "POST", &metadata).await;
        assert_eq!(
            again, minted,
            "an active credential is answered, not re-minted"
        );
        let (status, listed) = call(&app, &admin_key, "GET", &metadata).await;
        assert_eq!((status, &listed), (StatusCode::OK, &minted));
        let room: String = sqlx::query_scalar(
            "SELECT room_id FROM social.scene_stream_access WHERE place_id = $1 AND active",
        )
        .bind(&place_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(room, format!("scene:main:{scene_id}"));

        // A credential past its stored expiry that the expiry job has not
        // retired yet is already gone for the listing.
        for (shift, expected) in [("-", StatusCode::NOT_FOUND), ("+", StatusCode::OK)] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE social.scene_stream_access SET expiration_time = expiration_time {shift} interval '5 days' \
                 WHERE place_id = $1 AND active"
            )))
            .bind(&place_id)
            .execute(&pool)
            .await
            .unwrap();
            let (status, body) = call(&app, &admin_key, "GET", &metadata).await;
            assert_eq!(status, expected, "{body}");
            if expected == StatusCode::NOT_FOUND {
                assert_eq!(body["error"], STREAM_ACCESS_EXPIRED_MSG);
            } else {
                assert_eq!(body, minted, "the stored expiry is the one answered");
            }
        }

        // A scene deployed elsewhere cannot be streamed into from this parcel.
        let victim_parcel = format!("{},{}", if x < 0 { x + 151 } else { x - 151 }, y);
        let victim_scene = format!("bafkreivictim{}", Uuid::new_v4().simple());
        deploy_scene(&pool, &victim_scene, &victim_parcel).await;
        let foreign = serde_json::json!({ "signer": SCENE_SIGNER, "realmName": "main", "parcel": parcel, "sceneId": victim_scene }).to_string();
        for method in ["GET", "POST", "PUT"] {
            let (status, body) = call(&app, &admin_key, method, &foreign).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{method}: {body}");
        }
        let victim_rows: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM social.scene_stream_access WHERE room_id = $1",
        )
        .bind(format!("scene:main:{victim_scene}"))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(victim_rows, 0);

        let event = serde_json::to_vec(&serde_json::json!({
            "id": Uuid::new_v4().to_string(), "createdAt": chrono::Utc::now().timestamp(),
            "event": "ingress_started", "ingressInfo": { "ingressId": "IN_1" }
        }))
        .unwrap();
        let signature = catalyst::comms::gatekeeper::webhook::test_support::webhook_jwt(
            &event,
            &state.livekit.api_key,
            &state.livekit.api_secret,
        );
        let response = app
            .clone()
            .oneshot(
                Request::post("/comms-gatekeeper/livekit-webhook")
                    .header("authorization", signature)
                    .body(Body::from(event))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let streaming: bool = sqlx::query_scalar(
            "SELECT streaming FROM social.scene_stream_access WHERE place_id = $1 AND active",
        )
        .bind(&place_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(streaming);

        let (status, reset) = call(&app, &admin_key, "PUT", &metadata).await;
        assert_eq!(status, StatusCode::OK, "{reset}");
        assert_eq!(reset["streaming_key"], "sk_2");
        settled(&pool, &place_id).await;
        assert_eq!(
            deleted.lock().unwrap().as_slice(),
            ["IN_1".to_string()],
            "the reset deletes the old ingress"
        );
        let rows: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM social.scene_stream_access WHERE place_id = $1",
        )
        .bind(&place_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(rows, 2, "the replaced credential is kept, inactive");
        // The owner and both scene admins, once each.
        let granted = Address::parse(&address_of(&granted_key)).unwrap();
        let recipients =
            std::collections::BTreeSet::from([land_owner.clone(), admin.clone(), granted.clone()]);
        {
            let notifications = directory.streaming_notifications.lock();
            let told: std::collections::BTreeSet<_> =
                notifications.iter().map(|n| n.recipient.clone()).collect();
            assert_eq!(notifications.len(), 3);
            assert_eq!(told, recipients);
        }

        let stranger = random_key();
        let (status, body) = call(&app, &stranger, "POST", &metadata).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::FORBIDDEN, Some(NOT_AUTHORIZED_TO_STREAM_MSG))
        );
        // Overlapping catalogue rows (one based elsewhere, one disabled) never authorize.
        let stranger_address = Address::parse(&address_of(&stranger)).unwrap();
        for (base, positions, disabled) in [
            (
                victim_parcel.clone(),
                vec![parcel.clone(), victim_parcel.clone()],
                false,
            ),
            (parcel.clone(), vec![parcel.clone()], true),
        ] {
            let stale = Uuid::new_v4().to_string();
            sqlx::query(
                "INSERT INTO explore.place (id, base_position, raw, disabled) VALUES ($1, $2, $3::jsonb, $4)",
            )
            .bind(&stale)
            .bind(&base)
            .bind(serde_json::json!({ "world": false, "positions": positions }))
            .bind(disabled)
            .execute(&pool)
            .await
            .unwrap();
            state
                .moderation
                .add_admin(&stale, &stranger_address, &stranger_address, None)
                .await
                .unwrap();
        }
        let (status, body) = call(&app, &stranger, "POST", &metadata).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::FORBIDDEN, Some(NOT_AUTHORIZED_TO_STREAM_MSG))
        );
        // A redeploy the catalogue has not caught up with: no place is based on
        // the new scene's base, so another scene's admins are never lent to it.
        let moved_parcel = format!("{},{}", x, if y < 0 { y + 151 } else { y - 151 });
        let moved_scene = format!("bafkreimoved{}", Uuid::new_v4().simple());
        deploy_scene(&pool, &moved_scene, &moved_parcel).await;
        let old_place = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO explore.place (id, base_position, raw) VALUES ($1, $2, $3::jsonb)",
        )
        .bind(&old_place)
        .bind(&victim_parcel)
        .bind(serde_json::json!({ "world": false, "positions": [moved_parcel, victim_parcel] }))
        .execute(&pool)
        .await
        .unwrap();
        state
            .moderation
            .add_admin(&old_place, &admin, &admin, None)
            .await
            .unwrap();
        let moved = serde_json::json!({ "signer": SCENE_SIGNER, "realmName": "main", "parcel": moved_parcel, "sceneId": moved_scene }).to_string();
        let (status, body) = call(&app, &admin_key, "POST", &moved).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        let moved_rows: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM social.scene_stream_access WHERE room_id = $1",
        )
        .bind(format!("scene:main:{moved_scene}"))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(moved_rows, 0);

        let device = format!("stream-device-{}", Uuid::new_v4().simple());
        state
            .moderation
            .upsert_connection(UpsertPlayerConnection {
                address: admin.clone(),
                ip_address: None,
                device_id: Some(device.clone()),
            })
            .await
            .unwrap();
        state
            .moderation
            .create_ban(CreateBan {
                banned_address: admin.clone(),
                banned_by: "0xmoderator".into(),
                reason: "abuse".into(),
                custom_message: None,
                banned_device_id: Some(device),
                duration_ms: None,
            })
            .await
            .unwrap();
        for method in ["GET", "POST", "PUT"] {
            let (status, body) = call(&app, &admin_key, method, &metadata).await;
            assert_eq!(
                (status, body["error"].as_str()),
                (StatusCode::FORBIDDEN, Some(PLATFORM_BANNED_MSG)),
                "{method}"
            );
        }
        // Remove needs only the place: a scene id no longer deployed still revokes.
        let stale_scene = serde_json::json!({ "signer": SCENE_SIGNER, "realmName": "main", "parcel": parcel, "sceneId": "bafkreinolongerdeployed" }).to_string();
        let (status, _) = call(&app, &admin_key, "DELETE", &stale_scene).await;
        assert_eq!(
            status,
            StatusCode::NO_CONTENT,
            "remove is ungated, as upstream"
        );
        settled(&pool, &place_id).await;
        assert_eq!(
            deleted.lock().unwrap().as_slice(),
            ["IN_1".to_string(), "IN_2".to_string()]
        );
        {
            let notifications = directory.streaming_notifications.lock();
            assert_eq!(notifications.len(), 6);
            for recipient in &recipients {
                assert_eq!(
                    notifications
                        .iter()
                        .filter(|event| &event.recipient == recipient)
                        .count(),
                    2,
                    "{recipient} hears of the reset and the removal"
                );
            }
        }
        let (status, _) = call(&app, &admin_key, "DELETE", &metadata).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        land_server.abort();
    }

    /// `method` on any gatekeeper route, signed by `key` with `metadata`.
    async fn call_at(
        app: &axum::Router,
        key: &str,
        method: &str,
        path: &str,
        metadata: &str,
    ) -> (StatusCode, Value) {
        call_with(app, key, method, path, metadata, None).await
    }

    async fn call_with(
        app: &axum::Router,
        key: &str,
        method: &str,
        path: &str,
        metadata: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let full = format!("/comms-gatekeeper{path}");
        let headers = signed(key, &method.to_ascii_lowercase(), &full, metadata).await;
        let mut req = Request::builder().method(method).uri(&full);
        for (k, v) in headers.iter() {
            req = req.header(k, v);
        }
        let body = match body {
            Some(body) => {
                req = req.header("content-type", "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        let resp = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// A world scene published through this node's deploy path advertises
    /// its realm name without `.dcl.eth` in `/about`; the explorer signs that
    /// name beside the realm URL `<host>/world/<name>`. Every gatekeeper route
    /// the Admin Toolkit and Cast call with that metadata resolves the world
    /// scene: stream access (the bound and the revocation branch), the Cast
    /// stream link and the scene adapter. Each case is checked, then all
    /// refusals are reported together.
    #[tokio::test]
    async fn a_world_published_here_answers_every_scene_route_under_its_stripped_realm_name() {
        use catalyst::comms::world_identity::{Parcel, ParcelSet, WorldName};
        use catalyst::worlds::core::store::{self, SceneDeployment};
        use catalyst::worlds::policy::Deploy;

        let Some(pool) = catalyst::db::scratch::pool(4).await else {
            return;
        };
        let admin_key = random_key();
        let admin = Address::parse(&address_of(&admin_key)).unwrap();
        let (host, _deleted) = ingress_stub().await;
        let settings = Settings {
            livekit: LiveKit {
                api_url: host,
                ..Settings::for_tests().livekit
            },
            ..Settings::for_tests()
        };
        // The policy reads the world's NAME holder from `names`.
        let names = catalyst::chain_index::graph::test_support::Names::default();
        let market = catalyst::chain_index::graph::test_support::index_reading(names.clone());
        let state: SharedState = Arc::new(CommsState::new(
            pool.clone(),
            Outbound::for_tests(),
            settings,
            None,
            None,
            Arc::new(
                Policy::new(pool.clone(), PersonalWorldsPolicy::disabled(), Some(market))
                    .with_subgraph_names(),
            ),
            Arc::new(SceneResolver::new(pool.clone())),
            Arc::new(catalyst::comms::presence::Presence::new()),
            Arc::new(catalyst::comms::interfaces::test_support::StubDirectory::default()),
        ));
        let app = axum::Router::new().nest("/comms-gatekeeper", router(state.clone()));

        let tag = Uuid::new_v4().simple().to_string()[..10].to_string();
        let label = format!("strip{tag}");
        names.set(&admin, &label);
        let world = WorldName::parse(&format!("{label}.dcl.eth")).unwrap();
        let scene_id = format!("StrippedScene{tag}");
        let entity = serde_json::json!({
            "type": "scene",
            "timestamp": 1000,
            "pointers": ["0,0"],
            "metadata": {
                "display": { "title": "Stripped" },
                "scene": { "base": "0,0", "parcels": ["0,0"] },
                "worldConfiguration": { "name": world.display() },
            },
        });
        let dir = std::env::temp_dir().join(format!("catalyst-gk-stripped-{tag}"));
        let storage = catalyst::storage::Storage::from_config(&dir).await.unwrap();
        let parcels: ParcelSet = [Parcel::parse("0,0").unwrap()].into_iter().collect();
        store::deploy_scene(
            &pool,
            &storage,
            SceneDeployment {
                world: &world,
                name_owner: Some(&admin),
                entity_id: &scene_id,
                deployer: &admin,
                deployment_auth_chain: &serde_json::json!([{ "type": "SIGNER", "payload": admin.as_str() }]),
                entity: &entity,
                parcels: &parcels,
                size: 1,
                replacement: &Deploy::Owner,
                forward_to: None,
                quota: None,
                name_check: None,
            },
        )
        .await
        .unwrap();
        let about = catalyst::worlds::about::build_about(
            &catalyst::worlds::Settings::for_tests("https://node.example"),
            world.display(),
            catalyst::worlds::queries::world_about(&pool, world.display())
                .await
                .unwrap(),
        )
        .unwrap();
        let realm_name = about.configurations.realm_name.clone();
        assert_eq!(realm_name, label, "a world published here strips .dcl.eth");

        // The world's catalogue place, as Places lists it.
        let place_id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO explore.place (id, base_position, raw) VALUES ($1, '0,0', $2::jsonb)",
        )
        .bind(&place_id)
        .bind(serde_json::json!({ "world": true, "world_name": world.display(), "positions": ["0,0"] }))
        .execute(&pool)
        .await
        .unwrap();
        state
            .moderation
            .add_admin(&place_id, &admin, &admin, None)
            .await
            .unwrap();

        // What the explorer signs for a scene of that realm
        // (`restricted_actions::SignedFetchMeta`), as the scene and as the wallet.
        let realm = serde_json::json!({
            "hostname": format!("node.example/world/{}", world.display()),
            "protocol": "v3",
            "serverName": realm_name,
        });
        let scene_meta = serde_json::json!({
            "signer": SCENE_SIGNER, "sceneId": scene_id, "parcel": "0,0", "realm": realm,
        })
        .to_string();
        let wallet_meta = serde_json::json!({
            "signer": "dcl:explorer", "realmName": realm_name, "sceneId": scene_id, "realm": realm,
        })
        .to_string();

        let scene_room = catalyst::comms::rooms::worlds_service_scene_room(
            &world,
            &catalyst::comms::world_identity::SceneId::parse(&scene_id).unwrap(),
        );
        let mut refused = Vec::new();
        for (method, path, metadata, expected) in [
            ("POST", PATH, &scene_meta, StatusCode::OK),
            ("GET", PATH, &scene_meta, StatusCode::OK),
            ("DELETE", PATH, &scene_meta, StatusCode::NO_CONTENT),
            (
                "GET",
                "/cast/generate-stream-link",
                &scene_meta,
                StatusCode::OK,
            ),
            ("POST", "/get-scene-adapter", &wallet_meta, StatusCode::OK),
        ] {
            let mut answer = call_at(&app, &admin_key, method, path, metadata).await;
            // A revocation racing the mint's cleanup intent answers 409 "try again".
            for _ in 0..40 {
                if answer.0 != StatusCode::CONFLICT {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                answer = call_at(&app, &admin_key, method, path, metadata).await;
            }
            let (status, body) = answer;
            if status != expected {
                refused.push(format!("{method} {path}: {status} {body}"));
            }
            if let Some(adapter) = body["adapter"].as_str() {
                let claims = catalyst::shared::livekit::decode_jwt_payload(
                    adapter.split("access_token=").nth(1).unwrap(),
                );
                if claims["video"]["room"] != scene_room.as_str() {
                    refused.push(format!("{method} {path}: room {}", claims["video"]["room"]));
                }
            }
        }
        assert!(refused.is_empty(), "{refused:#?}");
        // The key is the scene's, stored under its place (its world-scene identity).
        let scene_place = |entity: String| {
            let pool = pool.clone();
            let world = world.key().to_owned();
            async move {
                sqlx::query_scalar::<_, String>(
                    "SELECT identity::text FROM explore.world_scene_place \
                     WHERE world_name = $1 AND entity_id = $2 AND active",
                )
                .bind(world)
                .bind(entity)
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };
        let main_place = scene_place(scene_id.clone()).await;
        let room: String = sqlx::query_scalar(
            "SELECT room_id FROM social.scene_stream_access WHERE place_id = $1 ORDER BY created_at DESC LIMIT 1",
        )
        .bind(&main_place)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            room, scene_room,
            "the credential is for the world scene's room"
        );

        // The Unity explorer signs no realm URL: for this world it signs the
        // stripped name as realm and as scene, and joins the room Cast and the
        // web explorer use. A scene id beside a realm name keeps its shared
        // room; that scene is a Genesis scene deployed here.
        let genesis = format!("bafkreiscene{tag}");
        let far = 1_000_000 + Uuid::new_v4().as_u128() % 1_000_000;
        deploy_scene(&pool, &genesis, &format!("{far},0")).await;
        for (realm, scene) in [
            (&*label, &*label),
            (&*label, &*genesis),
            ("main", &*genesis),
        ] {
            let unity = serde_json::json!({
                "realmName": realm, "realm": { "serverName": realm }, "sceneId": scene, "parcel": "0,0",
                "intent": "dcl:explorer:comms-handshake", "signer": "dcl:explorer", "isGuest": false,
                "secret": "", "deviceIdentifier": "unity-device",
            })
            .to_string();
            let (status, body) =
                call_at(&app, &admin_key, "POST", "/get-scene-adapter", &unity).await;
            assert_eq!(status, StatusCode::OK, "{realm} {scene}: {body}");
            let adapter = body["adapter"].as_str().unwrap();
            let claims = catalyst::shared::livekit::decode_jwt_payload(
                adapter.split("access_token=").nth(1).unwrap(),
            );
            let room = match scene == realm {
                true => scene_room.clone(),
                false => format!("scene:{realm}:{scene}"),
            };
            assert_eq!(claims["video"]["room"], room.as_str(), "{realm} {scene}");
        }

        // Each scene has its own key. A grantee of a second scene's parcels
        // and an admin the world's owner granted on that scene reach that
        // scene's key alone; an admin the grantee adds there reaches none; a
        // grantee without a parcel restriction reaches every scene's.
        let side_id = format!("SideScene{tag}");
        let side_parcels: ParcelSet = [Parcel::parse("5,5").unwrap()].into_iter().collect();
        // An earlier scene at the side parcel, replaced by the side scene.
        for (entity_id, timestamp) in [(format!("StaleSide{tag}"), 1500), (side_id.clone(), 2000)] {
            let side_entity = serde_json::json!({
                "type": "scene",
                "timestamp": timestamp,
                "pointers": ["5,5"],
                "metadata": {
                    "display": { "title": "Side" },
                    "scene": { "base": "5,5", "parcels": ["5,5"] },
                    "worldConfiguration": { "name": world.display() },
                },
            });
            store::deploy_scene(
                &pool,
                &storage,
                SceneDeployment {
                    world: &world,
                    name_owner: Some(&admin),
                    entity_id: &entity_id,
                    deployer: &admin,
                    deployment_auth_chain: &serde_json::json!([{ "type": "SIGNER", "payload": admin.as_str() }]),
                    entity: &side_entity,
                    parcels: &side_parcels,
                    size: 1,
                    replacement: &Deploy::Owner,
                    forward_to: None,
                    quota: None,
                    name_check: None,
                },
            )
            .await
            .unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
        let scoped_key = random_key();
        let side_admin_key = random_key();
        let wide_key = random_key();
        let scoped_admin_key = random_key();
        let stale_admin_key = random_key();
        for (key, permission, parcel) in [
            (&scoped_key, "deployment", Some("5,5")),
            (&wide_key, "streaming", None),
        ] {
            sqlx::query("INSERT INTO worlds.world_permissions (world_name, permission, address) VALUES ($1, $2, $3)")
                .bind(world.key())
                .bind(permission)
                .bind(address_of(key))
                .execute(&pool)
                .await
                .unwrap();
            if let Some(parcel) = parcel {
                sqlx::query("INSERT INTO worlds.world_permission_parcels (world_name, permission, address, parcel) VALUES ($1, $2, $3, $4)")
                    .bind(world.key())
                    .bind(permission)
                    .bind(address_of(key))
                    .bind(parcel)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
        }
        // A scene admin is granted on the scene's place: its identity.
        let side_place = scene_place(side_id.clone()).await;
        state
            .moderation
            .add_admin(
                &side_place,
                &Address::parse(&address_of(&side_admin_key)).unwrap(),
                &admin,
                None,
            )
            .await
            .unwrap();
        let side_meta = serde_json::json!({
            "signer": SCENE_SIGNER, "sceneId": side_id, "parcel": "5,5", "realm": realm,
        })
        .to_string();
        let stale_meta = serde_json::json!({
            "signer": SCENE_SIGNER, "sceneId": format!("StaleSide{tag}"), "parcel": "5,5", "realm": realm,
        })
        .to_string();
        let foreign_meta = serde_json::json!({
            "signer": SCENE_SIGNER, "sceneId": format!("ForeignScene{tag}"), "parcel": "5,5", "realm": realm,
        })
        .to_string();
        let credential = |place: String| {
            let pool = pool.clone();
            async move {
                sqlx::query_as::<_, (Uuid, String, String)>(
                    "SELECT id, room_id, streaming_key FROM social.scene_stream_access \
                     WHERE place_id = $1 AND active",
                )
                .bind(place)
                .fetch_optional(&pool)
                .await
                .unwrap()
            }
        };
        // The parcel-scoped grantee may moderate its scene, so it can add a
        // second wallet it holds as that scene's admin.
        let (status, body) = call_with(
            &app,
            &scoped_key,
            "POST",
            "/scene-admin",
            &side_meta,
            Some(serde_json::json!({ "admin": address_of(&scoped_admin_key) })),
        )
        .await;
        assert!(
            status.is_success(),
            "the scoped grantee adds an admin: {status} {body}"
        );
        // Grants on a scene entity id, which is no place: a replaced scene
        // at the side parcel, and one this world never had.
        let stale_id = format!("StaleSide{tag}");
        let foreign_id = format!("ForeignScene{tag}");
        for scene in [&stale_id, &foreign_id] {
            state
                .moderation
                .add_admin(
                    scene,
                    &Address::parse(&address_of(&stale_admin_key)).unwrap(),
                    &admin,
                    None,
                )
                .await
                .unwrap();
        }
        let before = credential(main_place.clone()).await;
        assert!(
            before.is_some(),
            "the main scene's key, minted by its stream link"
        );
        let verbs = [
            ("GET", PATH),
            ("POST", PATH),
            ("PUT", PATH),
            ("DELETE", PATH),
            ("GET", "/cast/generate-stream-link"),
        ];
        let mut refused = Vec::new();
        for (who, key, meta) in [
            (
                "parcel-scoped grantee on another scene",
                &scoped_key,
                &scene_meta,
            ),
            (
                "side scene's admin on another scene",
                &side_admin_key,
                &scene_meta,
            ),
            (
                "admin added by the scoped grantee",
                &scoped_admin_key,
                &side_meta,
            ),
            (
                "admin of a replaced deployment",
                &stale_admin_key,
                &stale_meta,
            ),
            (
                "admin of a scene outside the world",
                &stale_admin_key,
                &foreign_meta,
            ),
        ] {
            for (method, path) in verbs {
                let (status, body) = call_at(&app, key, method, path, meta).await;
                if status.is_success() {
                    refused.push(format!("{who} {method} {path}: {status} {body}"));
                }
            }
        }
        assert!(refused.is_empty(), "admitted: {refused:#?}");
        assert_eq!(
            credential(main_place.clone()).await,
            before,
            "the main scene's key is untouched"
        );
        assert_eq!(
            credential(side_place.clone()).await,
            None,
            "and no side key was minted"
        );
        let (status, body) = call_at(&app, &wide_key, "GET", PATH, &side_meta).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::NOT_FOUND, Some(STREAM_ACCESS_NOT_FOUND_MSG)),
            "the side scene has no key of its own yet"
        );
        let side_room = catalyst::comms::rooms::worlds_service_scene_room(
            &world,
            &catalyst::comms::world_identity::SceneId::parse(&side_id).unwrap(),
        );
        for (method, path, expected) in [
            ("POST", PATH, StatusCode::OK),
            ("GET", PATH, StatusCode::OK),
            ("PUT", PATH, StatusCode::OK),
            ("DELETE", PATH, StatusCode::NO_CONTENT),
            ("GET", "/cast/generate-stream-link", StatusCode::OK),
        ] {
            let mut answer = call_at(&app, &side_admin_key, method, path, &side_meta).await;
            // A revocation racing the reset's cleanup intent answers 409 "try again".
            for _ in 0..40 {
                if method != "DELETE" || answer.0 != StatusCode::CONFLICT {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                answer = call_at(&app, &side_admin_key, method, path, &side_meta).await;
            }
            let (status, body) = answer;
            assert_eq!(status, expected, "side scene admin {method} {path}: {body}");
        }
        // Two keys, each streaming into its own scene's room.
        let main = credential(main_place.clone()).await.unwrap();
        let side = credential(side_place.clone()).await.unwrap();
        assert_eq!(
            (main.1.as_str(), side.1.as_str()),
            (scene_room.as_str(), side_room.as_str())
        );
        assert_ne!(main.2, side.2);
        assert_eq!(
            main,
            before.unwrap(),
            "the side scene's verbs leave the main key alone"
        );
        // The parcel grantee, the grantee of the whole world and the owner
        // read the side scene's key; the owner reads the main scene's too.
        for (who, key, meta, expected) in [
            ("parcel-scoped grantee", &scoped_key, &side_meta, &side.2),
            ("world grantee", &wide_key, &side_meta, &side.2),
            ("owner", &admin_key, &side_meta, &side.2),
            ("owner", &admin_key, &scene_meta, &main.2),
        ] {
            let (status, body) = call_at(&app, key, "GET", PATH, meta).await;
            assert_eq!(status, StatusCode::OK, "{who}: {body}");
            assert_eq!(body["streaming_key"], expected.as_str(), "{who}");
        }

        // A key minted under the world's catalogue place before keys were per
        // scene is the key of the scene whose room it streams into, until a
        // reset stores its replacement under that scene's place.
        let (status, _) = call_at(&app, &admin_key, "DELETE", PATH, &scene_meta).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        settled(&pool, &main_place).await;
        let legacy: Uuid = sqlx::query_scalar(
            "INSERT INTO social.scene_stream_access \
                 (place_id, streaming_url, streaming_key, ingress_id, room_id, generated_by, created_at, expiration_time, active) \
             VALUES ($1, 'rtmp://ingest.local/live', 'legacy-world-key', '', $2, $3, timezone('UTC', now()), \
                     timezone('UTC', now()) + interval '4 days', true) RETURNING id",
        )
        .bind(&place_id)
        .bind(&scene_room)
        .bind(admin.as_str())
        .fetch_one(&pool)
        .await
        .unwrap();
        let (status, body) = call_at(&app, &admin_key, "GET", PATH, &scene_meta).await;
        assert_eq!(
            (status, body["streaming_key"].as_str()),
            (StatusCode::OK, Some("legacy-world-key"))
        );
        let (status, body) = call_at(&app, &side_admin_key, "GET", PATH, &side_meta).await;
        assert_eq!(
            (status, body["streaming_key"].as_str()),
            (StatusCode::OK, Some(side.2.as_str()))
        );
        let (status, body) = call_at(&app, &side_admin_key, "GET", PATH, &scene_meta).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "another scene's admin: {body}"
        );
        let (status, body) = call_at(&app, &admin_key, "PUT", PATH, &scene_meta).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let reset = credential(main_place.clone()).await.unwrap();
        assert_eq!(
            (reset.1.as_str(), reset.2.as_str()),
            (scene_room.as_str(), body["streaming_key"].as_str().unwrap())
        );
        let legacy_active: bool =
            sqlx::query_scalar("SELECT active FROM social.scene_stream_access WHERE id = $1")
                .bind(legacy)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(!legacy_active, "the reset replaced the legacy key");

        // An imported identity can be the id of the world's catalogue place,
        // where the world's one key was stored. Such a key streaming into the
        // main scene's room is the main scene's: the side scene, whose
        // identity equals that id, neither sees nor acts on it, and its own
        // mint moves the old key to the main scene's place.
        for (meta, place) in [(&scene_meta, &main_place), (&side_meta, &side_place)] {
            let (status, body) = call_at(&app, &admin_key, "DELETE", PATH, meta).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
            settled(&pool, place).await;
        }
        sqlx::query("UPDATE explore.world_scene_place SET identity = $3::uuid WHERE world_name = $1 AND entity_id = $2")
            .bind(world.key())
            .bind(&side_id)
            .bind(&place_id)
            .execute(&pool)
            .await
            .unwrap();
        let collided: Uuid = sqlx::query_scalar(
            "INSERT INTO social.scene_stream_access \
                 (place_id, streaming_url, streaming_key, ingress_id, room_id, generated_by, created_at, expiration_time, active) \
             VALUES ($1, 'rtmp://ingest.local/live', 'collided-world-key', '', $2, $3, timezone('UTC', now()), \
                     timezone('UTC', now()) + interval '4 days', true) RETURNING id",
        )
        .bind(&place_id)
        .bind(&scene_room)
        .bind(admin.as_str())
        .fetch_one(&pool)
        .await
        .unwrap();
        for method in ["GET", "PUT", "DELETE"] {
            let (status, body) = call_at(&app, &admin_key, method, PATH, &side_meta).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "side {method}: {body}");
        }
        let (status, body) = call_at(&app, &admin_key, "GET", PATH, &scene_meta).await;
        assert_eq!(
            (status, body["streaming_key"].as_str()),
            (StatusCode::OK, Some("collided-world-key"))
        );
        let (status, body) = call_at(&app, &admin_key, "POST", PATH, &side_meta).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_ne!(body["streaming_key"], "collided-world-key");
        let side_key = credential(place_id.clone()).await.unwrap();
        assert_eq!(
            (side_key.1.as_str(), side_key.2.as_str()),
            (side_room.as_str(), body["streaming_key"].as_str().unwrap())
        );
        let moved: (bool, String) =
            sqlx::query_as("SELECT active, place_id FROM social.scene_stream_access WHERE id = $1")
                .bind(collided)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(
            moved,
            (true, main_place.clone()),
            "the main scene keeps its stream"
        );
        let (status, body) = call_at(&app, &admin_key, "GET", PATH, &scene_meta).await;
        assert_eq!(
            (status, body["streaming_key"].as_str()),
            (StatusCode::OK, Some("collided-world-key"))
        );

        // When the room's scene already has a key of its own, the old key
        // cannot move: the minting scene revokes it, and the other scene's
        // own key stays.
        let (status, body) = call_at(&app, &admin_key, "DELETE", PATH, &side_meta).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        settled(&pool, &place_id).await;
        let stranded: Uuid = sqlx::query_scalar(
            "INSERT INTO social.scene_stream_access \
                 (place_id, streaming_url, streaming_key, ingress_id, room_id, generated_by, created_at, expiration_time, active) \
             VALUES ($1, 'rtmp://ingest.local/live', 'stranded-world-key', '', $2, $3, timezone('UTC', now()), \
                     timezone('UTC', now()) + interval '4 days', true) RETURNING id",
        )
        .bind(&place_id)
        .bind(&scene_room)
        .bind(admin.as_str())
        .fetch_one(&pool)
        .await
        .unwrap();
        let (status, body) = call_at(&app, &admin_key, "POST", PATH, &side_meta).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let stranded_active: bool =
            sqlx::query_scalar("SELECT active FROM social.scene_stream_access WHERE id = $1")
                .bind(stranded)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(!stranded_active, "the key that could not move is revoked");
        assert_eq!(credential(place_id.clone()).await.unwrap().1, side_room);
        assert_eq!(credential(main_place.clone()).await.unwrap().0, collided);
    }

    /// The answer to `signer`'s `GET /scene-stream-access` for the scene of
    /// `metadata`, which checks the place's key again, and whether `room` has
    /// an active key. The stub's keys repeat in the tests; the rooms do not.
    async fn key_of(
        app: &axum::Router,
        pool: &sqlx::PgPool,
        signer: &str,
        metadata: &str,
        room: &str,
    ) -> (StatusCode, bool) {
        let status = call(app, signer, "GET", metadata).await.0;
        let active =
            "SELECT EXISTS (SELECT FROM social.scene_stream_access WHERE room_id = $1 AND active)";
        let active = sqlx::query_scalar(active).bind(room).fetch_one(pool).await;
        (status, active.unwrap())
    }

    /// A redeploy revokes the stream key of the old scene room, with the
    /// worlds resolver and its rows. A world keeps a replaced scene for a week
    /// and its room still resolves, for the players still in it: the key ends
    /// all the same, the world owner's as a scene admin's, while the place
    /// keeps the admin. A Genesis redeploy moves the parcel to the new scene.
    #[tokio::test]
    async fn a_redeploy_revokes_the_key_of_a_replaced_scene_the_resolver_still_answers() {
        use catalyst::comms::rooms::{gatekeeper_scene_room, worlds_service_scene_room};
        use catalyst::comms::world_identity::{Parcel, ParcelSet, SceneId, WorldName};
        use catalyst::worlds::core::store::{self, SceneDeployment};
        use catalyst::worlds::rooms::{RoomRequest, resolve};
        use serde_json::json;
        const LINK: &str = "/cast/generate-stream-link";

        let Some(pool) = catalyst::db::scratch::pool(4).await else {
            return;
        };
        let (owner_key, admin_key) = (random_key(), random_key());
        let owner = Address::parse(&address_of(&owner_key)).unwrap();
        let admin = Address::parse(&address_of(&admin_key)).unwrap();
        let mut settings = Settings::for_tests();
        settings.livekit.api_url = ingress_stub().await.0;
        // The policy reads the world's NAME holder from `names`.
        let names = catalyst::chain_index::graph::test_support::Names::default();
        let market = catalyst::chain_index::graph::test_support::index_reading(names.clone());
        let state: SharedState = Arc::new(CommsState::new(
            pool.clone(),
            Outbound::for_tests(),
            settings,
            None,
            None,
            Arc::new(
                Policy::new(pool.clone(), PersonalWorldsPolicy::disabled(), Some(market))
                    .with_subgraph_names(),
            ),
            Arc::new(SceneResolver::new(pool.clone())),
            Arc::new(catalyst::comms::presence::Presence::new()),
            Arc::new(catalyst::comms::interfaces::test_support::StubDirectory::default()),
        ));
        let app = axum::Router::new().nest("/comms-gatekeeper", router(state.clone()));

        let tag = Uuid::new_v4().simple().to_string()[..10].to_string();
        let label = format!("redeploy{tag}");
        names.set(&owner, &label);
        let world = WorldName::parse(&format!("{label}.dcl.eth")).unwrap();
        let dir = std::env::temp_dir().join(format!("catalyst-gk-redeploy-{tag}"));
        let storage = catalyst::storage::Storage::from_config(&dir).await.unwrap();
        let parcels: ParcelSet = [Parcel::parse("0,0").unwrap()].into_iter().collect();
        // The catalogue places, as Places lists them.
        let place = "INSERT INTO explore.place (id, base_position, raw) VALUES ($1, $2, $3::jsonb)";
        sqlx::query(place)
            .bind(Uuid::new_v4().to_string())
            .bind("0,0")
            .bind(json!({ "world": true, "world_name": world.display(), "positions": ["0,0"] }))
            .execute(&pool)
            .await
            .unwrap();
        // The owner's key of the first scene, then the admin's of the second.
        let mut replaced: Option<String> = None;
        for (timestamp, minter) in [
            (1000, &owner_key),
            (2000, &admin_key),
            (3000, &admin_key),
            (4000, &admin_key),
        ] {
            let scene_id = format!("Redeployed{timestamp}{tag}");
            let scene = json!({ "base": "0,0", "parcels": ["0,0"] });
            let entity = json!({ "type": "scene", "timestamp": timestamp, "pointers": ["0,0"], "metadata": { "scene": scene } });
            let deployment = SceneDeployment {
                world: &world,
                name_owner: Some(&owner),
                entity_id: &scene_id,
                deployer: &owner,
                deployment_auth_chain: &json!([{ "type": "SIGNER", "payload": owner.as_str() }]),
                entity: &entity,
                parcels: &parcels,
                size: 1,
                replacement: &catalyst::worlds::policy::Deploy::Owner,
                forward_to: None,
                quota: None,
                name_check: None,
            };
            store::deploy_scene(&pool, &storage, deployment)
                .await
                .unwrap();
            let realm = json!({ "hostname": "node.example", "protocol": "v3", "serverName": world.display() });
            let metadata = json!({ "signer": SCENE_SIGNER, "sceneId": scene_id, "parcel": "0,0", "realm": realm }).to_string();
            if let Some(old) = replaced.take() {
                let room = RoomRequest::NamedWorldScene { room: &old };
                assert!(
                    resolve(&pool, room).await.is_ok(),
                    "the replaced scene's room resolves"
                );
                if timestamp >= 3000 {
                    // A revocation (3000) or a reset (4000) signed from the
                    // scene standing there now ends the old scene's key too:
                    // the revocation answers it, the reset finds no key.
                    let (method, expected) = match timestamp {
                        3000 => ("DELETE", StatusCode::NO_CONTENT),
                        _ => ("PUT", StatusCode::NOT_FOUND),
                    };
                    let (status, body) = call(&app, &admin_key, method, &metadata).await;
                    assert_eq!(status, expected, "{method}: {body}");
                    let active = "SELECT EXISTS (SELECT FROM social.scene_stream_access WHERE room_id = $1 AND active)";
                    let active: bool = sqlx::query_scalar(active)
                        .bind(&old)
                        .fetch_one(&pool)
                        .await
                        .unwrap();
                    assert!(!active, "{method}: the replaced scene's key is revoked");
                } else {
                    let key = key_of(&app, &pool, &owner_key, &metadata, &old).await;
                    assert_eq!(key, (StatusCode::NOT_FOUND, false), "{timestamp}");
                }
            }
            // Granted once: the place keeps the admin at the next redeploy.
            if timestamp == 2000 {
                let grant = Some(json!({ "admin": admin.as_str() }));
                let granted =
                    call_with(&app, &owner_key, "POST", "/scene-admin", &metadata, grant).await;
                assert_eq!(granted.0, StatusCode::NO_CONTENT, "{}", granted.1);
            }
            let linked = call_at(&app, minter, "GET", LINK, &metadata).await;
            assert_eq!(linked.0, StatusCode::OK, "{}", linked.1);
            let room = worlds_service_scene_room(&world, &SceneId::parse(&scene_id).unwrap());
            let key = key_of(&app, &pool, &owner_key, &metadata, &room).await;
            assert_eq!(key, (StatusCode::OK, true));
            replaced = Some(room);
        }

        // Genesis: the key of an admin the place keeps.
        let token = Uuid::new_v4().as_u128();
        let (x, y) = (
            (token % 301) as i32 - 150,
            ((token >> 64) % 301) as i32 - 150,
        );
        let parcel = format!("{x},{y}");
        sqlx::query(place)
            .bind(Uuid::new_v4().to_string())
            .bind(&parcel)
            .bind(json!({ "world": false, "positions": [parcel] }))
            .execute(&pool)
            .await
            .unwrap();
        state
            .moderation
            .add_admin(&parcel, &admin, &admin, None)
            .await
            .unwrap();
        let mut replaced: Option<(String, String, Value)> = None;
        for _ in 0..2 {
            let scene_id = format!("bafkreiredeploy{}", Uuid::new_v4().simple());
            deploy_scene(&pool, &scene_id, &parcel).await;
            let realm = json!({ "serverName": "main" });
            let metadata = json!({ "signer": SCENE_SIGNER, "realmName": "main", "realm": realm, "parcel": parcel, "sceneId": scene_id }).to_string();
            if let Some((old, ..)) = replaced.take() {
                let key = key_of(&app, &pool, &admin_key, &metadata, &old).await;
                assert_eq!(key, (StatusCode::NOT_FOUND, false), "Genesis");
            }
            let linked = call_at(&app, &admin_key, "GET", LINK, &metadata).await;
            assert_eq!(linked.0, StatusCode::OK, "{}", linked.1);
            replaced = Some((gatekeeper_scene_room("main", &scene_id), scene_id, linked.1));
        }
        // An unpublish empties the parcel: the key of its scene ends at the next use.
        let (room, scene_id, linked) = replaced.unwrap();
        sqlx::query("INSERT INTO content.local_entities (entity_id, signer) VALUES ($1, '0x0')")
            .bind(&scene_id)
            .execute(&pool)
            .await
            .unwrap();
        catalyst::content::land_publish::unpublish_local_scene(&pool, &parcel, &scene_id)
            .await
            .unwrap();
        let body = json!({ "token": linked["streamingKey"], "identity": "streamer" });
        let request = Request::post("/comms-gatekeeper/cast/streamer-token")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let status = app.clone().oneshot(request).await.unwrap().status();
        let active = "SELECT active FROM social.scene_stream_access WHERE room_id = $1";
        let active: bool = sqlx::query_scalar(active)
            .bind(&room)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            (status, active),
            (StatusCode::UNAUTHORIZED, false),
            "unpublished"
        );
    }
}

/// From `gatekeeper/admission/world_mint.rs`: the world comms mints decide through the
/// permission core (`worlds.*` rows, blocked wallets, shared secrets).
mod world_mint {
    use std::sync::Arc;

    use axum::Router;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;
    use uuid::Uuid;

    use catalyst::comms::gatekeeper::admission::world_mint::router;
    use catalyst::comms::gatekeeper::{CommsState, Settings};
    use catalyst::comms::presence::Presence;
    use catalyst::comms::rooms::worlds_service_world_room;
    use catalyst::comms::world_identity::WorldName;
    use catalyst::http::Outbound;
    use catalyst::shared::signed_fetch::ORIGINAL_PATH_HEADER;
    use catalyst::shared::test_keys::{address_of, random_key, signed};
    use catalyst::worlds::policy::{PersonalWorldsPolicy, Policy};
    use catalyst::worlds::rooms::SceneResolver;

    /// The mints over the SQL-backed permission core and room resolver, the
    /// capacity read from `presence`.
    fn mint_state(pool: &sqlx::PgPool, presence: Arc<Presence>) -> CommsState {
        CommsState::new(
            pool.clone(),
            Outbound::for_tests(),
            Settings::for_tests(),
            None,
            None,
            Arc::new(Policy::new(
                pool.clone(),
                PersonalWorldsPolicy::disabled(),
                None,
            )),
            Arc::new(SceneResolver::new(pool.clone())),
            presence,
            Arc::new(catalyst::comms::interfaces::test_support::StubDirectory::default()),
        )
    }

    fn world() -> WorldName {
        WorldName::parse(&format!(
            "m{}.dcl.eth",
            &Uuid::new_v4().simple().to_string()[..10]
        ))
        .unwrap()
    }

    async fn post(
        app: &Router,
        key: &str,
        path: &str,
        metadata: &str,
    ) -> (StatusCode, serde_json::Value, Option<String>) {
        let mut req = Request::post(path).body(Body::empty()).unwrap();
        req.headers_mut()
            .extend(signed(key, "post", path, metadata).await);
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let retry = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
            retry,
        )
    }

    fn room_of(adapter: &str) -> String {
        let token = adapter.split("access_token=").nth(1).unwrap_or_default();
        let claims = token.split('.').nth(1).unwrap();
        use base64::Engine as _;
        let claims: serde_json::Value = serde_json::from_slice(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(claims)
                .unwrap(),
        )
        .unwrap();
        claims["video"]["room"].as_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn a_world_mints_after_upgrading_a_database_without_reservations() {
        use catalyst::db::scratch::{OwnedDatabase, Schema};
        use catalyst::shared::livekit::{self, WORLD_ADMISSION_GRANT};

        let Some(db) = OwnedDatabase::new("world_admission_upgrade", Schema::Full, 4).await else {
            return;
        };
        let pool = &db.pool;
        // A stamped database predating World reservations has neither the table nor its step.
        sqlx::query("DROP TABLE social.world_admission_reservations")
            .execute(pool)
            .await
            .unwrap();
        let step = "0113_world_admission_redemption";
        let removed = sqlx::query("DELETE FROM meta.schema_steps WHERE step=$1")
            .bind(step)
            .execute(pool)
            .await
            .unwrap();
        assert_eq!(removed.rows_affected(), 1);
        let upgrade = catalyst::schema_migrate::migrate(
            pool,
            catalyst::db::SCHEMA_SQL,
            catalyst::db::MIGRATIONS_SQL,
        )
        .await
        .unwrap();
        assert_eq!(upgrade.steps, [step]);
        let indexes: Vec<String> = sqlx::query_scalar(
            "SELECT indexname FROM pg_indexes WHERE schemaname='social'
             AND tablename='world_admission_reservations' ORDER BY indexname",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        assert_eq!(
            indexes,
            [
                "world_admission_reservations_expiry_idx",
                "world_admission_reservations_grant_idx",
                "world_admission_reservations_pkey",
                "world_admission_reservations_scope_idx",
            ]
        );

        let open = world();
        sqlx::query("INSERT INTO worlds.worlds(name) VALUES ($1)")
            .bind(open.key())
            .execute(pool)
            .await
            .unwrap();
        let state = Arc::new(mint_state(pool, Arc::new(Presence::new())));
        state.presence.complete_empty_fixture();
        let visitor = random_key();
        let (status, body, _) = post(
            &router(state),
            &visitor,
            &format!("/worlds/{}/comms", open.display()),
            "{}",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (_, token) = body["fixedAdapter"]
            .as_str()
            .unwrap()
            .split_once("access_token=")
            .unwrap();
        let claims = livekit::verify_access_token(
            livekit::DEV_API_KEY,
            livekit::DEV_API_SECRET,
            token,
            chrono::Utc::now().timestamp().try_into().unwrap(),
        )
        .expect("the World player token must carry a valid LiveKit signature");
        let wallet = address_of(&visitor);
        let room = worlds_service_world_room(&open);
        assert_eq!(claims["sub"], wallet);
        assert_eq!(claims["video"]["room"], room);
        let grant: Uuid = sqlx::query_scalar(
            "SELECT grant_id FROM social.world_admission_reservations
             WHERE world_name=$1 AND NOT scenes AND room=$2 AND identity=$3 AND redeemed_at IS NULL",
        )
        .bind(open.key())
        .bind(room)
        .bind(wallet)
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(
            claims["attributes"][WORLD_ADMISSION_GRANT],
            grant.to_string()
        );
        db.drop().await;
    }

    #[tokio::test]
    async fn the_world_mints_decide_through_the_permission_core_and_throttle_secrets() {
        let Some(pool) = catalyst::db::scratch::pool(4).await else {
            return;
        };
        let state = Arc::new(mint_state(&pool, Arc::new(Presence::new())));
        let app = Router::new()
            .merge(router(state.clone()))
            .nest("/worlds-content-server", router(state.clone()));
        let visitor = random_key();

        let open = world();
        // A lobby is canonical only for a world the catalogue knows (dd6caa7c), so the open
        // world gets its row, as the listed and secret worlds below do.
        sqlx::query("INSERT INTO worlds.worlds (name) VALUES ($1)")
            .bind(open.key())
            .execute(&pool)
            .await
            .unwrap();
        // Permission/catalogue integration uses an explicit fresh complete
        // occupancy fixture; unknown source state correctly fails admission.
        state.presence.complete_empty_fixture();
        let (status, body, _) = post(
            &app,
            &visitor,
            &format!("/worlds/{}/comms", open.display()),
            "{}",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let adapter = body["fixedAdapter"].as_str().unwrap();
        assert!(adapter.starts_with("livekit:"), "{adapter}");
        assert_eq!(room_of(adapter), format!("world-{}", open.key()));
        // `/get-comms-adapter` requires the explorer's signed handshake, as upstream does.
        let handshake = r#"{"signer":"dcl:explorer","intent":"dcl:explorer:comms-handshake"}"#;
        state.presence.complete_empty_fixture();
        let (status, body, _) = post(
            &app,
            &visitor,
            &format!(
                "/worlds-content-server/get-comms-adapter/world-{}",
                open.display()
            ),
            handshake,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // A world without a row is 404 (WCS InvalidWorldError), not a retryable 503.
        let unknown = world();
        for path in [
            format!("/worlds/{}/comms", unknown.display()),
            format!("/worlds/{}/scenes/bafyany/comms", unknown.display()),
        ] {
            let (status, body, _) = post(&app, &visitor, &path, "{}").await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
            assert_eq!(
                body["message"],
                format!("World \"{}\" is invalid or blocked.", unknown.display())
            );
        }
        // Blocked (operator disable): 404 at once.
        let blocked = world();
        sqlx::query(
            "INSERT INTO worlds.worlds (name, blocked_since) VALUES ($1, timezone('UTC', now()))",
        )
        .bind(blocked.key())
        .execute(&pool)
        .await
        .unwrap();
        let blocked_path = format!("/worlds/{}/comms", blocked.display());
        state.presence.complete_empty_fixture();
        let (status, body, _) = post(&app, &visitor, &blocked_path, "{}").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "blocked: {body}");
        let (status, body, _) = post(&app, &visitor, "/get-comms-adapter/scene-x", handshake).await;
        assert_eq!(
            (status, body["message"].as_str().or(body["error"].as_str())),
            (StatusCode::BAD_REQUEST, Some("Invalid room id requested."))
        );
        // `comms-adapter-handler`: the metadata is checked before the room prefix.
        let (status, body, _) = post(&app, &visitor, "/get-comms-adapter/scene-x", "{}").await;
        assert_eq!(
            (status, body),
            (
                StatusCode::BAD_REQUEST,
                serde_json::json!({"error": "Bad request", "message": "Access denied, invalid metadata"})
            )
        );
        // ... and its unknown world has its own 404 text (comms-adapter-handler.spec.ts).
        let (status, body, _) = post(
            &app,
            &visitor,
            &format!("/get-comms-adapter/world-{}", unknown.display()),
            handshake,
        )
        .await;
        assert_eq!(
            (status, body),
            (
                StatusCode::NOT_FOUND,
                serde_json::json!({
                    "error": "Not Found",
                    "message": format!("World \"{}\" was not found.", unknown.display())
                })
            )
        );
        // A name that cannot be a world is an unknown world, as `isWorldValid` answers it.
        let (status, body, _) = post(&app, &visitor, "/worlds/%20padded.dcl.eth/comms", "{}").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        let (status, _, _) = post(
            &app,
            &visitor,
            &format!("/worlds/{}/scenes/bafymissing/comms", open.display()),
            "{}",
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let listed = world();
        sqlx::query("INSERT INTO worlds.worlds (name, access_type) VALUES ($1, 'allow-list')")
            .bind(listed.key())
            .execute(&pool)
            .await
            .unwrap();
        let (status, _, _) = post(
            &app,
            &visitor,
            &format!("/worlds/{}/comms", listed.display()),
            "{}",
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "not on the allow-list");

        // A member of a listed community is admitted to the lobby and the scene.
        let community = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO social.communities (id, name, owner_address) VALUES ($1, 'c', $2)",
        )
        .bind(community)
        .bind(address_of(&random_key()))
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO social.community_members (community_id, member_address, role) VALUES ($1, $2, 'member')")
            .bind(community)
            .bind(address_of(&visitor))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO worlds.world_access_communities (world_name, community_id) VALUES ($1, $2)")
            .bind(listed.key())
            .bind(community)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size) \
             VALUES ($1, 'bafylisted', '[]'::json, '{}'::jsonb, $2, ARRAY['0,0'], 1)",
        )
        .bind(listed.key())
        .bind(catalyst::shared::identity::ZERO_ADDRESS)
        .execute(&pool)
        .await
        .unwrap();
        for path in [
            format!("/worlds/{}/comms", listed.display()),
            format!("/worlds/{}/scenes/bafylisted/comms", listed.display()),
        ] {
            state.presence.complete_empty_fixture();
            let (status, body, _) = post(&app, &visitor, &path, "{}").await;
            assert_eq!(status, StatusCode::OK, "{path}: {body}");
            let (status, _, _) = post(&app, &random_key(), &path, "{}").await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}: a non-member");
        }
        // WC-09: the world's access is decided before the scene, so a caller without access
        // learns nothing about the world's scenes (upstream `assertWorldAccess` first).
        for missing in ["bafymissing", "not-a-cid"] {
            let path = format!("/worlds/{}/scenes/{missing}/comms", listed.display());
            let (status, _, _) = post(&app, &random_key(), &path, "{}").await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}: a non-member");
            let (status, body, _) = post(&app, &visitor, &path, "{}").await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}: a member");
            assert_eq!(
                body["message"],
                format!(
                    "Scene \"{missing}\" not found in world \"{}\".",
                    listed.display()
                )
            );
        }

        let secret = world();
        let hash = bcrypt::hash("open sesame", 4).unwrap();
        sqlx::query("INSERT INTO worlds.worlds (name, access_type, access_secret_hash) VALUES ($1, 'shared-secret', $2)").bind(secret.key()).bind(&hash).execute(&pool).await.unwrap();
        let path = format!("/worlds/{}/comms", secret.display());
        let refused = format!(
            "You are not allowed to access world \"{}\".",
            secret.display()
        );
        // `comms-adapter-handler` answers a wrong secret 401 Not Authorized, and a right
        // one clears the caller's earlier failures (`clearAttempts`).
        let adapter = format!("/get-comms-adapter/world-{}", secret.display());
        let wrong_handshake =
            r#"{"signer":"dcl:explorer","intent":"dcl:explorer:comms-handshake","secret":"wrong"}"#;
        let right_handshake = r#"{"signer":"dcl:explorer","intent":"dcl:explorer:comms-handshake","secret":"open sesame"}"#;
        // A signed login without the secret, or with a wrong one, gets no token on any world
        // mint route. Each caller is new, so no refusal here is the throttle's.
        sqlx::query(
            "INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size) \
             VALUES ($1, 'bafysecret', '[]'::json, '{}'::jsonb, $2, ARRAY['0,0'], 1)",
        )
        .bind(secret.key())
        .bind(catalyst::shared::identity::ZERO_ADDRESS)
        .execute(&pool)
        .await
        .unwrap();
        let scene_path = format!("/worlds/{}/scenes/bafysecret/comms", secret.display());
        for (route, body, expected) in [
            (path.clone(), "{}", StatusCode::FORBIDDEN),
            (path.clone(), r#"{"secret":""}"#, StatusCode::FORBIDDEN),
            (
                format!("/worlds-content-server{path}"),
                "{}",
                StatusCode::FORBIDDEN,
            ),
            (scene_path.clone(), "{}", StatusCode::FORBIDDEN),
            (
                scene_path.clone(),
                r#"{"secret":"wrong"}"#,
                StatusCode::FORBIDDEN,
            ),
            (
                format!("/worlds-content-server{scene_path}"),
                "{}",
                StatusCode::FORBIDDEN,
            ),
            (adapter.clone(), handshake, StatusCode::UNAUTHORIZED),
            (adapter.clone(), wrong_handshake, StatusCode::UNAUTHORIZED),
            (
                format!("/worlds-content-server{adapter}"),
                handshake,
                StatusCode::UNAUTHORIZED,
            ),
        ] {
            state.presence.complete_empty_fixture();
            let (status, body, _) = post(&app, &random_key(), &route, body).await;
            assert_eq!(status, expected, "{route}: {body}");
            assert!(body.get("fixedAdapter").is_none(), "{route}: {body}");
        }
        state.presence.complete_empty_fixture();
        let (status, body, _) = post(
            &app,
            &random_key(),
            &scene_path,
            r#"{"secret":"open sesame"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "the scene with the secret: {body}");
        let clearing = random_key();
        for _ in 0..2 {
            let (status, body, _) = post(&app, &clearing, &adapter, wrong_handshake).await;
            assert_eq!(
                (status, body),
                (
                    StatusCode::UNAUTHORIZED,
                    serde_json::json!({"error": "Not Authorized", "message": refused})
                )
            );
        }
        state.presence.complete_empty_fixture();
        let (status, body, _) = post(&app, &clearing, &adapter, right_handshake).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        for attempt in 0..3 {
            let (status, _, _) = post(&app, &clearing, &path, r#"{"secret":"wrong"}"#).await;
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "attempt {attempt} after the clear"
            );
        }
        let (status, _, _) = post(&app, &clearing, &path, r#"{"secret":"wrong"}"#).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        // WCS: three wrong secrets answer 403, the next attempt 429.
        for attempt in 0..3 {
            let (status, body, _) = post(&app, &visitor, &path, r#"{"secret":"wrong"}"#).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "attempt {attempt}");
            assert_eq!(body["error"], refused.as_str(), "InvalidAccessError's text");
        }
        // The count lives in Postgres: another replica's state sees it.
        let replica = Arc::new(mint_state(&pool, Arc::new(Presence::new())));
        let (status, _, retry) =
            post(&router(replica), &visitor, &path, r#"{"secret":"wrong"}"#).await;
        assert_eq!(
            (status, retry.as_deref()),
            (StatusCode::TOO_MANY_REQUESTS, Some("60")),
            "the fourth attempt, on another replica"
        );
        let (status, _, _) = post(&app, &visitor, &path, r#"{"secret":"open sesame"}"#).await;
        assert_eq!(
            status,
            StatusCode::TOO_MANY_REQUESTS,
            "throttled even with the right secret"
        );
        // WC-09: the throttle is upstream's first check on a shared-secret world, before the
        // owner (and, below, the platform ban) is looked at.
        sqlx::query("UPDATE worlds.worlds SET owner = $2 WHERE name = $1")
            .bind(secret.key())
            .bind(address_of(&visitor).as_str())
            .execute(&pool)
            .await
            .unwrap();
        let (status, _, _) = post(&app, &visitor, &path, "{}").await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "a throttled owner");
        let other = random_key();
        state.presence.complete_empty_fixture();
        let (status, body, _) = post(&app, &other, &path, r#"{"secret":"open sesame"}"#).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        sqlx::query("INSERT INTO worlds.blocked_wallets (wallet) VALUES ($1)")
            .bind(address_of(&visitor))
            .execute(&pool)
            .await
            .unwrap();
        let (status, body, _) = post(
            &app,
            &visitor,
            &format!("/worlds/{}/comms", open.display()),
            "{}",
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
        assert_eq!(body["error"], "Access denied, platform-banned user.");
        let (status, _, _) = post(&app, &visitor, &path, "{}").await;
        assert_eq!(
            status,
            StatusCode::TOO_MANY_REQUESTS,
            "a throttled platform-banned wallet"
        );

        let crowd = Arc::new(Presence::new());
        for wallet in ["0x01", "0x02"] {
            crowd.peer_joined(wallet, open.key(), &worlds_service_world_room(&open), false);
        }
        let crowded = Arc::new(mint_state(&pool, crowd).with_max_users_per_world(2));
        let (status, _, _) = post(
            &router(crowded),
            &other,
            &format!("/worlds/{}/comms", open.display()),
            "{}",
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "a full world");

        let unsigned = app
            .clone()
            .oneshot(
                Request::post(format!("/worlds/{}/comms", open.display()))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unsigned.status(), StatusCode::BAD_REQUEST);
        let bytes = axum::body::to_bytes(unsigned.into_body(), 1 << 16)
            .await
            .unwrap();
        // world-comms-handler.spec.ts, comms-adapter-handler.spec.ts: the middleware's body.
        let adr44 = serde_json::json!({
            "error": "Invalid Auth Chain",
            "message": "This endpoint requires a signed fetch request. See ADR-44."
        });
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            adr44
        );
        // The room prefix is checked after the signed fetch.
        for path in ["/get-comms-adapter/scene-x".to_string(), adapter] {
            let response = app
                .clone()
                .oneshot(Request::post(&path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
            let bytes = axum::body::to_bytes(response.into_body(), 1 << 16)
                .await
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
                adr44,
                "{path}"
            );
        }
        // A malformed link and an expired signature (world-comms-handler.spec.ts).
        let lobby = format!("/worlds/{}/comms", open.display());
        let response = app
            .clone()
            .oneshot(
                Request::post(&lobby)
                    .header("x-identity-auth-chain-0", r#"{"type":"SIGNER"}"#)
                    .header(
                        "x-identity-auth-chain-1",
                        r#"{"type":"ECDSA_PERSONAL_EPHEMERAL"}"#,
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 16)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            body["error"],
            "Invalid chain format: malformed auth link at position 0"
        );
        let mut stale = Request::post(&lobby).body(Body::empty()).unwrap();
        stale
            .headers_mut()
            .extend(signed(&other, "post", &lobby, "{}").await);
        stale
            .headers_mut()
            .insert("x-identity-timestamp", "1000".parse().unwrap());
        let response = app.clone().oneshot(stale).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 16)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(
            body["error"].as_str().is_some_and(|e| e.starts_with(
                "Expired signature: signature timestamp: 1000, timestamp expiration: 61000, local timestamp: "
            )),
            "{body}"
        );
        assert_eq!(body["message"], adr44["message"]);
    }

    /// Upstream `isWorldValid` asks `checkNameDenyList` first (`logic/worlds/component.ts:71-74`):
    /// a world whose label is on the DAO `banned-names` list, or whose whole name is in
    /// `BLOCKED_WORLD_NAMES`, is an invalid world on all three mints, while a world on neither
    /// is admitted.
    #[tokio::test]
    async fn the_mints_answer_404_for_a_deny_listed_world_name() {
        let Some(pool) = catalyst::db::scratch::pool(4).await else {
            return;
        };
        let label = format!("d{}", &Uuid::new_v4().simple().to_string()[..10]);
        let listed = WorldName::parse(&format!("{label}.dcl.eth")).unwrap();
        let (blocked, open) = (world(), world());
        let policy = Policy::new(pool.clone(), PersonalWorldsPolicy::disabled(), None)
            .with_name_deny_list(Arc::new(catalyst::worlds::core::names::NameDenyList::new(
                &format!("{}, other.eth", blocked.display()),
            )));
        let state = Arc::new(CommsState::new(
            pool.clone(),
            Outbound::for_tests(),
            Settings::for_tests(),
            None,
            None,
            Arc::new(policy),
            Arc::new(SceneResolver::new(pool.clone())),
            Arc::new(Presence::new()),
            Arc::new(catalyst::comms::interfaces::test_support::StubDirectory::default()),
        ));
        let app = Router::new().merge(router(state.clone()));
        for world in [&listed, &blocked, &open] {
            sqlx::query("INSERT INTO worlds.worlds (name) VALUES ($1)")
                .bind(world.key())
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size) \
                 VALUES ($1, 'bafydeny', '[]'::json, '{}'::jsonb, $2, ARRAY['0,0'], 1)",
            )
            .bind(world.key())
            .bind(catalyst::shared::identity::ZERO_ADDRESS)
            .execute(&pool)
            .await
            .unwrap();
        }
        catalyst::explore::api::lists::set_local(&pool, "banned-names", &label, true)
            .await
            .unwrap();
        let visitor = random_key();
        let handshake = r#"{"signer":"dcl:explorer","intent":"dcl:explorer:comms-handshake"}"#;
        for world in [&listed, &blocked] {
            let name = world.display();
            let invalid = format!("World \"{name}\" is invalid or blocked.");
            for path in [
                format!("/worlds/{name}/comms"),
                format!("/worlds/{name}/scenes/bafydeny/comms"),
            ] {
                state.presence.complete_empty_fixture();
                let (status, body, _) = post(&app, &visitor, &path, "{}").await;
                assert_eq!(
                    (status, body),
                    (
                        StatusCode::NOT_FOUND,
                        serde_json::json!({"error": invalid, "message": invalid})
                    ),
                    "{path}"
                );
            }
            state.presence.complete_empty_fixture();
            let (status, body, _) = post(
                &app,
                &visitor,
                &format!("/get-comms-adapter/world-{name}"),
                handshake,
            )
            .await;
            assert_eq!(
                (status, body),
                (
                    StatusCode::NOT_FOUND,
                    serde_json::json!({
                        "error": "Not Found",
                        "message": format!("World \"{name}\" was not found.")
                    })
                ),
                "{name}"
            );
        }
        let name = open.display();
        for (path, metadata) in [
            (format!("/worlds/{name}/comms"), "{}"),
            (format!("/worlds/{name}/scenes/bafydeny/comms"), "{}"),
            (format!("/get-comms-adapter/world-{name}"), handshake),
        ] {
            state.presence.complete_empty_fixture();
            let (status, body, _) = post(&app, &visitor, &path, metadata).await;
            assert_eq!(status, StatusCode::OK, "{path}: {body}");
        }
    }

    /// A browser explorer preflights the handshake (it carries `x-identity-*`
    /// headers); upstream's server answers it with its CORS.
    #[tokio::test]
    async fn the_mints_answer_a_cors_preflight_at_both_mounts() {
        let Some(pool) = catalyst::db::scratch::pool(2).await else {
            return;
        };
        let state = Arc::new(mint_state(&pool, Arc::new(Presence::new())));
        let app = Router::new()
            .merge(router(state.clone()))
            .nest("/worlds-content-server", router(state));
        for route in [
            "/worlds/w.dcl.eth/comms",
            "/worlds/w.dcl.eth/scenes/bafyx/comms",
            "/get-comms-adapter/world-w.dcl.eth",
        ] {
            for path in [route.to_string(), format!("/worlds-content-server{route}")] {
                let response = app
                    .clone()
                    .oneshot(
                        Request::options(&path)
                            .header("origin", "https://play.decentraland.org")
                            .header("access-control-request-method", "POST")
                            .header(
                                "access-control-request-headers",
                                "x-identity-auth-chain-0,x-identity-timestamp,x-identity-metadata",
                            )
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert!(
                    response.status().is_success(),
                    "{path}: {}",
                    response.status()
                );
                let headers = response.headers();
                assert!(
                    headers.contains_key("access-control-allow-origin"),
                    "{path}: {headers:?}"
                );
                assert!(
                    headers["access-control-allow-headers"]
                        .to_str()
                        .unwrap()
                        .contains("x-identity-metadata"),
                    "{path}"
                );
            }
        }
    }

    const NEST: &str = "/worlds-content-server";

    /// `route` on the `worlds-content-server.<domain>` host: nested by the
    /// gateway, the client's path forwarded as `x-original-path`.
    async fn post_via_gateway(
        app: &Router,
        key: &str,
        route: &str,
        signed_path: &str,
        forwarded: Option<&str>,
        metadata: &str,
    ) -> StatusCode {
        let mut req = Request::post(format!("{NEST}{route}"))
            .body(Body::empty())
            .unwrap();
        req.headers_mut()
            .extend(signed(key, "post", signed_path, metadata).await);
        if let Some(path) = forwarded {
            req.headers_mut()
                .insert(ORIGINAL_PATH_HEADER, path.parse().unwrap());
        }
        app.clone().oneshot(req).await.unwrap().status()
    }

    #[tokio::test]
    async fn the_mints_verify_the_bare_path_through_the_gateway_nest() {
        let Some(pool) = catalyst::db::scratch::pool(4).await else {
            return;
        };
        let state = Arc::new(mint_state(&pool, Arc::new(Presence::new())));
        let app = Router::new().nest(NEST, router(state.clone()));
        let visitor = random_key();
        let open = world();
        let scene = format!("bafkreinest{}", &Uuid::new_v4().simple().to_string()[..8]);
        sqlx::query("INSERT INTO worlds.worlds (name) VALUES ($1)")
            .bind(open.key())
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size, mirror_source) \
             VALUES ($1, $2, '[]'::json, '{}'::jsonb, $3, ARRAY['0,0'], 1, NULL)",
        )
        .bind(open.key())
        .bind(&scene)
        .bind(catalyst::shared::identity::ZERO_ADDRESS)
        .execute(&pool)
        .await
        .unwrap();

        let handshake = r#"{"signer":"dcl:explorer","intent":"dcl:explorer:comms-handshake"}"#;
        let lobby = format!("/worlds/{}/comms", open.display());
        let scene_comms = format!("/worlds/{}/scenes/{scene}/comms", open.display());
        let adapter = format!("/get-comms-adapter/world-{}", open.display());
        for (route, other) in [
            (&lobby, &scene_comms),
            (&scene_comms, &lobby),
            (&adapter, &lobby),
        ] {
            let prefixed = format!("{NEST}{route}");
            for (signed_path, forwarded, status) in [
                (route.as_str(), Some(route.as_str()), StatusCode::OK),
                (prefixed.as_str(), None, StatusCode::OK),
                (
                    other.as_str(),
                    Some(other.as_str()),
                    StatusCode::UNAUTHORIZED,
                ),
                (route.as_str(), None, StatusCode::UNAUTHORIZED),
            ] {
                state.presence.complete_empty_fixture();
                let got =
                    post_via_gateway(&app, &visitor, route, signed_path, forwarded, handshake)
                        .await;
                assert_eq!(got, status, "{route} signed over {signed_path}");
            }
        }
    }
}

/// From `gatekeeper/admission/relay_authority/policy.rs`: the relay authority's rooms
/// decided by the permission core and the realm-lane fence.
mod relay_authority_policy {
    use std::sync::Arc;

    use async_trait::async_trait;
    use sqlx::PgPool;
    use uuid::Uuid;

    use catalyst::comms::Address;
    use catalyst::comms::gatekeeper::admission::cluster::fence::{
        FenceError, RealmAssignmentReader, RealmAssignmentSnapshot,
    };
    use catalyst::comms::gatekeeper::admission::relay_authority::RelayPolicy;
    use catalyst::comms::gatekeeper::admission::relay_authority::policy::CurrentRoomPolicy;
    use catalyst::comms::gatekeeper::admission::relay_authority::proof::{
        RoomClaims, RoomGrant, VerifiedRoom,
    };
    use catalyst::comms::protocol::room_authority::denied::Reason as DenialReason;
    use catalyst::worlds::policy::{AccessType, PersonalWorldsPolicy, Policy};
    use catalyst::worlds::rooms::SceneResolver;

    fn room(sub: &str, wallet: &str, room: &str, metadata: &str) -> VerifiedRoom {
        VerifiedRoom {
            claims: RoomClaims {
                iss: "key".into(),
                sub: sub.into(),
                exp: u64::MAX,
                nbf: 0,
                video: RoomGrant {
                    room: room.into(),
                    room_join: true,
                    can_publish_data: true,
                },
                metadata: metadata.into(),
            },
            wallet: wallet.into(),
            session: wallet.into(),
            is_guest: true,
            header_payload: String::new(),
            nonce: [0; 32],
            proof: Vec::new(),
        }
    }

    fn wallet() -> Address {
        Address::parse(&format!("0x00000000{}", Uuid::new_v4().simple())).unwrap()
    }

    async fn seed_world(pool: &PgPool, world: &str, access: AccessType, scene: &str) {
        sqlx::query(
            "INSERT INTO worlds.worlds (name, access_type) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        )
        .bind(world)
        .bind(access.as_str())
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size) \
             VALUES ($1, $2, '[]'::json, '{}'::jsonb, $3, '{\"0,0\"}', 1)",
        )
        .bind(world)
        .bind(scene)
        .bind(catalyst::shared::identity::ZERO_ADDRESS)
        .execute(pool)
        .await
        .unwrap();
    }

    fn island_owner(wallet: &str, revision: u64) -> String {
        serde_json::json!({ "catalyrstIsland": {
            "version": 2, "wallet": wallet, "session": wallet, "audience": "aud", "lane": "realm",
            "ownerEpoch": 7, "assignmentRevision": revision, "fencingToken": 11,
        }})
        .to_string()
    }

    struct FixedFence(Result<RealmAssignmentSnapshot, FenceError>);

    #[async_trait]
    impl RealmAssignmentReader for FixedFence {
        async fn current_realm_assignment(
            &self,
            _wallet: &str,
            _session: &str,
        ) -> Result<RealmAssignmentSnapshot, FenceError> {
            self.0.clone()
        }
    }

    /// An island room is granted only to the claims naming the realm lane's
    /// current owner, fence and island, and only while the wallet is not
    /// platform-banned; a moved row, another island or a fence that cannot
    /// be read is refused.
    #[tokio::test]
    async fn island_rooms_follow_the_realm_lane_fence() {
        let Some(pool) = catalyst::db::scratch::pool(2).await else {
            return;
        };
        let policy = Arc::new(Policy::new(
            pool.clone(),
            PersonalWorldsPolicy::disabled(),
            None,
        ));
        let player = wallet();
        let current = RealmAssignmentSnapshot {
            audience: "aud".into(),
            wallet: player.as_str().into(),
            lane: "realm".into(),
            authority_incarnation: "i".into(),
            owner_session: player.as_str().into(),
            owner_epoch: 7,
            assignment_revision: 3,
            fencing_token: 11,
            island_id: "island-abc".into(),
            pulse_admission: None,
        };
        let relay = |fence: Result<RealmAssignmentSnapshot, FenceError>| {
            CurrentRoomPolicy::new(
                Arc::new(SceneResolver::new(pool.clone())),
                policy.clone(),
                Arc::new(catalyst::comms::gatekeeper::moderation::Moderation::new(
                    pool.clone(),
                )),
                None,
            )
            .with_assignments(Some(Arc::new(FixedFence(fence))))
        };
        let owner = island_owner(player.as_str(), 3);
        assert_eq!(
            relay(Ok(current.clone()))
                .authorize(&room(
                    player.as_str(),
                    player.as_str(),
                    "island-abc",
                    &owner
                ))
                .await,
            Ok(())
        );
        assert_eq!(
            relay(Ok(current.clone()))
                .authorize(&room(
                    player.as_str(),
                    player.as_str(),
                    "island-other",
                    &owner
                ))
                .await,
            Err(DenialReason::NotAuthorized)
        );
        let stale = island_owner(player.as_str(), 2);
        assert_eq!(
            relay(Ok(current.clone()))
                .authorize(&room(
                    player.as_str(),
                    player.as_str(),
                    "island-abc",
                    &stale
                ))
                .await,
            Err(DenialReason::NotAuthorized)
        );
        assert_eq!(
            relay(Err(FenceError::Conflict))
                .authorize(&room(
                    player.as_str(),
                    player.as_str(),
                    "island-abc",
                    &owner
                ))
                .await,
            Err(DenialReason::NotAuthorized)
        );
        assert_eq!(
            relay(Err(FenceError::Unavailable))
                .authorize(&room(
                    player.as_str(),
                    player.as_str(),
                    "island-abc",
                    &owner
                ))
                .await,
            Err(DenialReason::Unavailable)
        );
        sqlx::query("INSERT INTO worlds.blocked_wallets (wallet) VALUES ($1)")
            .bind(&player)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            relay(Ok(current))
                .authorize(&room(
                    player.as_str(),
                    player.as_str(),
                    "island-abc",
                    &owner
                ))
                .await,
            Err(DenialReason::NotAuthorized),
            "the platform-ban gate follows the fence"
        );
    }

    /// A Genesis scene room admits a clean wallet and refuses a banned one; a
    /// world room follows the world's access setting over its active scene;
    /// an island room without a fence is unavailable; the authoritative
    /// server needs the configured wallet in its claims.
    #[tokio::test]
    async fn rooms_are_decided_by_the_permission_core() {
        let Some(pool) = catalyst::db::scratch::pool(4).await else {
            return;
        };
        let authoritative = wallet();
        let policy = Arc::new(Policy::new(
            pool.clone(),
            PersonalWorldsPolicy::disabled(),
            None,
        ));
        let relay = CurrentRoomPolicy::new(
            Arc::new(SceneResolver::new(pool.clone())),
            policy.clone(),
            Arc::new(catalyst::comms::gatekeeper::moderation::Moderation::new(
                pool.clone(),
            )),
            Some(authoritative.clone()),
        );
        let (player, banned, other) = (wallet(), wallet(), wallet());
        let scene = format!("bafkrei{}", Uuid::new_v4().simple());
        let n = Uuid::new_v4().as_u128();
        let parcel = format!("{},{}", 20_000 + n % 9_000, 20_000 + (n >> 32) % 9_000);
        sqlx::query(
            "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, entity_metadata, \
             entity_timestamp, entity_pointers, local_timestamp, auth_chain) \
             VALUES ('0x0000000000000000000000000000000000000001', 'v3', 'scene', $1, $2, timezone('UTC', now()), $3, \
             timezone('UTC', now()), '[]'::json)",
        )
        .bind(&scene)
        .bind(sqlx::types::Json(serde_json::json!({ "v": { "scene": { "base": parcel } } })))
        .bind(vec![parcel.clone()])
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            relay
                .authorize(&room(
                    player.as_str(),
                    player.as_str(),
                    &format!("scene:main:{scene}"),
                    ""
                ))
                .await,
            Ok(())
        );
        sqlx::query("INSERT INTO worlds.blocked_wallets (wallet) VALUES ($1)")
            .bind(&banned)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            relay
                .authorize(&room(
                    banned.as_str(),
                    banned.as_str(),
                    &format!("scene:main:{scene}"),
                    ""
                ))
                .await,
            Err(DenialReason::NotAuthorized)
        );
        // A scene ban is read on the place, the base parcel; a Genesis room
        // no deployment stands behind is refused.
        let scene_banned = wallet();
        sqlx::query("INSERT INTO social.scene_bans (place_id, banned_address, banned_by) VALUES ($1, $2, $2)")
            .bind(&parcel)
            .bind(&scene_banned)
            .execute(&pool)
            .await
            .unwrap();
        for (who, room_name) in [
            (&scene_banned, format!("scene:main:{scene}")),
            (&player, "scene:main:bafkreinotdeployed".to_string()),
        ] {
            assert_eq!(
                relay
                    .authorize(&room(who.as_str(), who.as_str(), &room_name, ""))
                    .await,
                Err(DenialReason::NotAuthorized),
                "{room_name}"
            );
        }
        assert_eq!(
            relay
                .authorize(&room(player.as_str(), player.as_str(), "island-abc", ""))
                .await,
            Err(DenialReason::NotAuthorized),
            "an island room needs owner claims"
        );
        let owner = island_owner(player.as_str(), 3);
        assert_eq!(
            relay
                .authorize(&room(
                    player.as_str(),
                    player.as_str(),
                    "island-abc",
                    &owner
                ))
                .await,
            Err(DenialReason::Unavailable),
            "no fence, no island grant"
        );

        let open = format!("{}.dcl.eth", &Uuid::new_v4().simple().to_string()[..10]);
        seed_world(&pool, &open, AccessType::Unrestricted, &scene).await;
        assert_eq!(
            relay
                .authorize(&room(
                    player.as_str(),
                    player.as_str(),
                    &format!("world-{open}"),
                    ""
                ))
                .await,
            Ok(())
        );
        assert_eq!(
            relay
                .authorize(&room(
                    player.as_str(),
                    player.as_str(),
                    &catalyst::comms::rooms::worlds_service_scene_room(
                        &catalyst::comms::world_identity::WorldName::parse(&open).unwrap(),
                        &catalyst::comms::world_identity::SceneId::parse(&scene).unwrap()
                    ),
                    ""
                ))
                .await,
            Ok(())
        );
        assert_eq!(
            relay
                .authorize(&room(
                    player.as_str(),
                    player.as_str(),
                    &catalyst::comms::rooms::worlds_service_scene_room(
                        &catalyst::comms::world_identity::WorldName::parse(&open).unwrap(),
                        &catalyst::comms::world_identity::SceneId::parse("bafkreinotdeployed")
                            .unwrap()
                    ),
                    ""
                ))
                .await,
            Err(DenialReason::NotAuthorized),
            "a scene room exists only for a scene deployed in the world"
        );
        let listed = format!("{}.dcl.eth", &Uuid::new_v4().simple().to_string()[..10]);
        seed_world(&pool, &listed, AccessType::AllowList, &scene).await;
        assert_eq!(
            relay
                .authorize(&room(
                    player.as_str(),
                    player.as_str(),
                    &format!("world-{listed}"),
                    ""
                ))
                .await,
            Err(DenialReason::NotAuthorized)
        );
        sqlx::query("INSERT INTO worlds.world_permissions (world_name, permission, address) VALUES ($1, 'access', $2)")
            .bind(&listed)
            .bind(&player)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            relay
                .authorize(&room(
                    player.as_str(),
                    player.as_str(),
                    &format!("world-{listed}"),
                    ""
                ))
                .await,
            Ok(())
        );
        let empty = format!("{}.dcl.eth", &Uuid::new_v4().simple().to_string()[..10]);
        assert_eq!(
            relay
                .authorize(&room(
                    player.as_str(),
                    player.as_str(),
                    &format!("world-{empty}"),
                    ""
                ))
                .await,
            Err(DenialReason::NotAuthorized),
            "a world without a scene has no room to admit into"
        );

        // The authoritative server is a principal like any other for the
        // access setting (the old policy ran the same check on it): admitted
        // to the unrestricted world, refused on the allow-list it is not on.
        let server_meta = serde_json::json!({ "catalyrstAuthoritativeServer": { "wallet": authoritative.as_str() } }).to_string();
        assert_eq!(
            relay
                .authorize(&room(
                    "authoritative-server",
                    authoritative.as_str(),
                    &catalyst::comms::rooms::worlds_service_scene_room(
                        &catalyst::comms::world_identity::WorldName::parse(&open).unwrap(),
                        &catalyst::comms::world_identity::SceneId::parse(&scene).unwrap()
                    ),
                    &server_meta
                ))
                .await,
            Ok(())
        );
        assert_eq!(
            relay
                .authorize(&room(
                    "authoritative-server",
                    authoritative.as_str(),
                    &catalyst::comms::rooms::worlds_service_scene_room(
                        &catalyst::comms::world_identity::WorldName::parse(&listed).unwrap(),
                        &catalyst::comms::world_identity::SceneId::parse(&scene).unwrap()
                    ),
                    &server_meta
                ))
                .await,
            Err(DenialReason::NotAuthorized)
        );
        let wrong_meta =
            serde_json::json!({ "catalyrstAuthoritativeServer": { "wallet": other.as_str() } })
                .to_string();
        assert_eq!(
            relay
                .authorize(&room(
                    "authoritative-server",
                    other.as_str(),
                    &catalyst::comms::rooms::worlds_service_scene_room(
                        &catalyst::comms::world_identity::WorldName::parse(&listed).unwrap(),
                        &catalyst::comms::world_identity::SceneId::parse(&scene).unwrap()
                    ),
                    &wrong_meta
                ))
                .await,
            Err(DenialReason::NotAuthorized)
        );
        assert_eq!(
            relay
                .authorize(&room(
                    "authoritative-server",
                    authoritative.as_str(),
                    "island-abc",
                    &server_meta
                ))
                .await,
            Err(DenialReason::NotAuthorized)
        );
        assert_eq!(
            relay
                .authorize(&room(
                    player.as_str(),
                    player.as_str(),
                    &format!("scene:main:{scene}"),
                    &server_meta
                ))
                .await,
            Err(DenialReason::NotAuthorized),
            "a player claiming the server metadata is refused"
        );
    }
}
