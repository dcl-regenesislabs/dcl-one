//! What `serve` hands Shop from Social and from Builder, Shop's answer Comms
//! asks for, the live participants Comms gives Explore, Shop's LAND listings
//! Explore's map grid reads, the world layouts Worlds gives Explore's Registry
//! route and Shop's catalogue Social's first-wear notices read: those crates
//! build without each other, so these wrappers connect them here.

use std::sync::Arc;

use crate::explore::api::registry::{WorldLayout, WorldLayouts};
use crate::shared::identity::Address;
use crate::shared::notifications::SendFailure;
use crate::{builder, comms, content, explore, shop, social, worlds};
use comms::gatekeeper::events::{RoomEventReceiver, RoomEventReceivers};

/// Route durable room input to its named admitted owner. Each owner applies its
/// existing idempotency rules if a write commits before Comms checkpoints it.
pub(super) struct CreditsRoomEvents {
    pub(super) credits: shop::credits::SharedState,
    pub(super) events_mirror: Option<String>,
    pub(super) badges: Option<Arc<dyn comms::gatekeeper::events::RoomEventStore>>,
}

#[async_trait::async_trait]
impl comms::gatekeeper::events::RoomEventStore for CreditsRoomEvents {
    fn receivers(&self) -> RoomEventReceivers {
        RoomEventReceivers {
            badges: self
                .badges
                .as_ref()
                .is_some_and(|store| store.receivers().badges),
            credits: self.credits.settings.writes_enabled,
        }
    }

    async fn store_room_event(
        &self,
        event: &comms::protocol::bus::room_events::RoomEvent,
        receiver: RoomEventReceiver,
    ) -> anyhow::Result<()> {
        use comms::protocol::bus::room_events::{RoomEventKind, RoomType};
        anyhow::ensure!(
            self.receivers().contains(receiver),
            "Required room receiver is disabled"
        );
        if receiver == RoomEventReceiver::Badges {
            let badges = self
                .badges
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("Badge receiver is disabled"))?;
            return badges.store_room_event(event, receiver).await;
        }
        let world = match event.room_type() {
            RoomType::World => true,
            RoomType::Scene => false,
            RoomType::Unknown => return Ok(()),
        };
        let joined = match event.kind() {
            RoomEventKind::Joined => true,
            RoomEventKind::Left => false,
            RoomEventKind::Unspecified => return Ok(()),
        };
        shop::credits::goals::rooms::store(
            &self.credits,
            shop::credits::goals::rooms::RoomEvent {
                event_id: &event.event_id,
                identity: &event.identity,
                room: &event.room,
                participant_sid: &event.participant_sid,
                joined,
                world,
                realm: &event.realm_name,
                scene_id: (!event.scene_id.is_empty()).then_some(&event.scene_id),
                event_time_ms: event.event_time_ms,
            },
            self.events_mirror.as_deref(),
        )
        .await?;
        Ok(())
    }
}

/// The gatekeeper's live room members, counted by Explore's destinations feed.
pub(super) struct CommsParticipants(pub(super) comms::gatekeeper::SharedState);

impl explore::places::live::Participants for CommsParticipants {
    fn participants<'a>(
        &'a self,
        world: bool,
        key: &'a str,
    ) -> futures::future::BoxFuture<'a, Option<Vec<String>>> {
        Box::pin(self.0.live_participants(world, key))
    }
}

/// The worlds core's layout of a world, for Explore's Registry world manifest.
pub(super) struct WorldsLayouts(pub(super) worlds::core::SharedState);

impl WorldLayouts for WorldsLayouts {
    fn layout<'a>(
        &'a self,
        world: &'a str,
        denylist: &'a content::Denylist,
    ) -> futures::future::BoxFuture<'a, anyhow::Result<Option<WorldLayout>>> {
        Box::pin(async move {
            let layout = worlds::core::manifest::registry_layout(&self.0, world, denylist)
                .await
                .map_err(|error| anyhow::anyhow!("{error:?}"))?;
            Ok(layout.map(|manifest| WorldLayout {
                parcels: manifest.parcels,
                spawn: manifest.spawn_coordinates,
            }))
        })
    }
}

/// Shop's refusal as the map's.
fn land_market_error(
    e: shop::market::land_map::LandMarketError,
) -> explore::api::map::LandMarketError {
    use explore::api::map::LandMarketError as Map;
    use shop::market::land_map::LandMarketError as Shop;
    match e {
        Shop::Unready(source, why) => Map::Unready(source, why),
        Shop::Failed(e) => Map::Failed(e),
    }
}

/// Shop's LAND market rows as the map's.
fn market_snapshot(m: shop::market::land_map::LandMarket) -> explore::api::map::LandMarketSnapshot {
    use explore::api::map::build;
    use shop::market::land_map;
    // Every field named on both sides: one added to either fails to build.
    let land_map::LandMarket {
        orders,
        trades,
        rentals,
        data,
    } = m;
    build::LandMarketSnapshot {
        orders: orders
            .into_iter()
            .map(|o| {
                let land_map::LandOrder {
                    contract_address,
                    token_id,
                    open,
                    seller,
                    price,
                    expires_at_ms,
                    created_at,
                    updated_at,
                } = o;
                build::LandOrder {
                    contract_address,
                    token_id,
                    open,
                    seller,
                    price,
                    expires_at_ms,
                    created_at,
                    updated_at,
                }
            })
            .collect(),
        trades: trades
            .into_iter()
            .map(|t| {
                let land_map::LandTrade {
                    id,
                    contract_address,
                    token_id,
                    signer,
                    price,
                    created_at_ms,
                } = t;
                build::LandTrade {
                    id,
                    contract_address,
                    token_id,
                    signer,
                    price,
                    created_at_ms,
                }
            })
            .collect(),
        rentals: rentals
            .into_iter()
            .map(|r| {
                let land_map::LandRental {
                    contract_address,
                    token_id,
                    expiration_ms,
                    updated_at_ms,
                    periods,
                } = r;
                build::LandRental {
                    contract_address,
                    token_id,
                    expiration_ms,
                    updated_at_ms,
                    periods,
                }
            })
            .collect(),
        data: data
            .into_iter()
            .map(|d| {
                let land_map::LandData {
                    contract_address,
                    token_id,
                    name,
                    updated_at,
                } = d;
                build::LandData {
                    contract_address,
                    token_id,
                    name,
                    updated_at,
                }
            })
            .collect(),
    }
}

/// Shop's LAND and Estate orders, trades, names and rentals as the map
/// grid's [`explore::api::map::LandMarket`].
pub(super) struct ShopLandMarket(pub(super) Arc<shop::market::MarketplaceState>);

impl explore::api::map::LandMarket for ShopLandMarket {
    fn snapshot<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        chain_id: i64,
        land: &'a str,
        estate: &'a str,
        now: chrono::DateTime<chrono::Utc>,
    ) -> futures::future::BoxFuture<
        'a,
        Result<explore::api::map::LandMarketSnapshot, explore::api::map::LandMarketError>,
    > {
        use shop::market::land_map;
        Box::pin(async move {
            land_map::land_market(&self.0, conn, chain_id, land, estate, now)
                .await
                .map(market_snapshot)
                .map_err(land_market_error)
        })
    }

    fn snapshot_since<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        chain_id: i64,
        land: &'a str,
        estate: &'a str,
        now: chrono::DateTime<chrono::Utc>,
        held: Option<explore::api::map::build::MarketGeneration>,
    ) -> futures::future::BoxFuture<
        'a,
        Result<explore::api::map::build::LandMarketRead, explore::api::map::LandMarketError>,
    > {
        use explore::api::map::build;
        use shop::market::land_map;
        Box::pin(async move {
            let held = held.map(|g| {
                let build::MarketGeneration {
                    rewrites,
                    orders,
                    data,
                } = g;
                land_map::LandMarketGeneration {
                    rewrites,
                    orders,
                    data,
                }
            });
            let land_map::LandMarketDelta {
                complete,
                rows,
                generation,
            } = land_map::land_market_since(
                &self.0,
                conn,
                chain_id,
                land,
                estate,
                now,
                held.as_ref(),
            )
            .await
            .map_err(land_market_error)?;
            let land_map::LandMarketGeneration {
                rewrites,
                orders,
                data,
            } = generation;
            Ok(build::LandMarketRead {
                complete,
                rows: market_snapshot(rows),
                generation: Some(build::MarketGeneration {
                    rewrites,
                    orders,
                    data,
                }),
            })
        })
    }

    fn marks<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        chain_id: i64,
        land: &'a str,
        estate: &'a str,
        now: chrono::DateTime<chrono::Utc>,
    ) -> futures::future::BoxFuture<
        'a,
        Result<explore::api::map::build::Marks, explore::api::map::LandMarketError>,
    > {
        use explore::api::map::build;
        use shop::market::land_map;
        Box::pin(async move {
            let land_map::LandMarketMarks { ready, marks } =
                land_map::land_market_marks(&self.0, conn, chain_id, land, estate, now)
                    .await
                    .map_err(land_market_error)?;
            Ok(build::Marks { ready, marks })
        })
    }

    fn parcel_data<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        chain_id: i64,
        land: &'a str,
        token_id: &'a str,
        now: chrono::DateTime<chrono::Utc>,
    ) -> futures::future::BoxFuture<
        'a,
        Result<Option<explore::api::map::ParcelData>, explore::api::map::LandMarketError>,
    > {
        use explore::api::map::build;
        use shop::market::land_map;
        Box::pin(async move {
            let data = land_map::parcel_data(conn, chain_id, land, token_id, now)
                .await
                .map_err(land_market_error)?;
            Ok(data.map(|d| {
                let land_map::ParcelData { name, description } = d;
                build::ParcelData { name, description }
            }))
        })
    }
}

/// The analytics API as the credits revenue events' sink
/// (`shop::credits::events`), under credits-server's context.
pub(super) struct CreditsRevenueEvents(social::analytics::Analytics);

impl CreditsRevenueEvents {
    pub(super) fn new(analytics: &social::analytics::Analytics) -> Self {
        Self(analytics.with_context(shop::credits::events::ANALYTICS_CONTEXT))
    }
}

impl shop::credits::events::RevenueEvents for CreditsRevenueEvents {
    fn fire(&self, event: &str, properties: serde_json::Value) {
        self.0.fire_event(event, properties);
    }
}

/// Social's SendGrid sender as the Shop deliveries worker's mailer.
pub(super) struct ShopMailer(pub(super) social::notifications::email::EmailSender);

#[async_trait::async_trait]
impl shop::subscriptions::AvailabilityMailer for ShopMailer {
    fn is_configured(&self) -> bool {
        self.0.html_configured()
    }

    async fn send_html(
        &self,
        to: &str,
        subject: &str,
        html: &str,
        text: &str,
        custom_args: &serde_json::Value,
    ) -> Result<Option<String>, SendFailure> {
        self.0.send_html(to, subject, html, text, custom_args).await
    }
}

/// Social's `/profile-images` as the faces Shop's profile responses warm.
pub(super) struct ShopProfileFaces(pub(super) social::profile_images::SharedState);

impl shop::market::ProfileFaces for ShopProfileFaces {
    fn derives_faces(&self) -> bool {
        self.0.settings.derives_faces()
    }

    fn warm(&self, entities: Vec<String>) {
        self.0.warm(entities);
    }
}

/// Shop's name owners as the gatekeeper's Admin Toolkit reader.
pub(super) struct ShopNameOwners(pub(super) Arc<shop::market::MarketplaceState>);

#[async_trait::async_trait]
impl comms::interfaces::NameOwnerReader for ShopNameOwners {
    async fn name_owner(&self, name: &str) -> Result<Option<Address>, String> {
        self.0.name_owner(name).await
    }
}

/// The worlds core, Genesis City content, the LAND index and the NAME
/// authority as what a scene reward is judged on
/// (`shop::credits::scene_rewards`). Each read runs on the grant's own
/// connection; an index that cannot answer is evidence unknown, never a
/// grant or a refusal.
pub(super) struct SceneRewardEvidence {
    pub(super) land: Arc<crate::land_authz::LandAuthzState>,
    pub(super) names: Option<Arc<dyn crate::chain_index::names::NameAuthority>>,
    pub(super) world_names: Arc<worlds::core::names::NameDenyList>,
    pub(super) denylist: Arc<content::Denylist>,
}

impl SceneRewardEvidence {
    fn names(
        &self,
    ) -> Result<
        &dyn crate::chain_index::names::NameAuthority,
        shop::credits::scene_rewards::EvidenceUnknown,
    > {
        self.names.as_deref().ok_or_else(|| {
            shop::credits::scene_rewards::EvidenceUnknown("no NAME authority is selected".into())
        })
    }
}

fn evidence_unknown(e: impl std::fmt::Display) -> shop::credits::scene_rewards::EvidenceUnknown {
    shop::credits::scene_rewards::EvidenceUnknown(e.to_string())
}

#[async_trait::async_trait]
impl shop::credits::scene_rewards::SceneEvidence for SceneRewardEvidence {
    async fn world_scene(
        &self,
        conn: &mut sqlx::PgConnection,
        world: &str,
        parcel: &str,
    ) -> Result<
        Option<shop::credits::scene_rewards::SceneSeen>,
        shop::credits::scene_rewards::EvidenceUnknown,
    > {
        let scene = worlds::core::rewards::active_scene_on(
            conn,
            world,
            parcel,
            &self.world_names,
            &self.denylist,
        )
        .await
        .map_err(evidence_unknown)?;
        Ok(scene.map(|s| shop::credits::scene_rewards::SceneSeen {
            scene_id: s.entity_id,
            deployer: s.deployer,
            base: s.base,
            parcels: s.parcels,
            local: s.local,
        }))
    }

    async fn genesis_scene(
        &self,
        conn: &mut sqlx::PgConnection,
        parcel: &str,
    ) -> Result<
        Option<shop::credits::scene_rewards::SceneSeen>,
        shop::credits::scene_rewards::EvidenceUnknown,
    > {
        let scene = content::queries::reward_scene_on(conn, parcel)
            .await
            .map_err(evidence_unknown)?;
        Ok(scene.map(|s| shop::credits::scene_rewards::SceneSeen {
            scene_id: s.entity_id,
            deployer: s.deployer,
            base: s.base,
            parcels: s.pointers,
            local: true,
        }))
    }

    async fn world_role(
        &self,
        conn: &mut sqlx::PgConnection,
        world: &str,
        wallet: &str,
    ) -> Result<bool, shop::credits::scene_rewards::EvidenceUnknown> {
        if worlds::core::rewards::holds_role_on(conn, world, wallet)
            .await
            .map_err(evidence_unknown)?
        {
            return Ok(true);
        }
        let label = world.strip_suffix(".dcl.eth").unwrap_or(world);
        let names = self.names()?;
        names
            .hold_publication_on(conn)
            .await
            .map_err(evidence_unknown)?;
        let holder = names
            .name_owner_on(conn, label, crate::chain_index::names::Purpose::Authorize)
            .await
            .map_err(evidence_unknown)?;
        Ok(holder.value.is_some_and(|h| h.eq_ignore_ascii_case(wallet)))
    }

    async fn land_role(
        &self,
        conn: &mut sqlx::PgConnection,
        parcels: &[(i32, i32)],
        wallet: &str,
        lookback: chrono::Duration,
    ) -> Result<bool, shop::credits::scene_rewards::EvidenceUnknown> {
        self.land
            .holds_role_on(conn, parcels, wallet, lookback)
            .await
            .map_err(evidence_unknown)?
            .ok_or_else(|| evidence_unknown("the LAND index cannot answer now"))
    }

    async fn held_names(
        &self,
        conn: &mut sqlx::PgConnection,
        wallet: &str,
    ) -> Result<
        shop::credits::scene_rewards::HeldNames,
        shop::credits::scene_rewards::EvidenceUnknown,
    > {
        let names = self.names()?;
        names
            .hold_publication_on(conn)
            .await
            .map_err(evidence_unknown)?;
        let owned = names
            .owned_names_on(conn, wallet, crate::chain_index::names::Purpose::Authorize)
            .await
            .map_err(evidence_unknown)?;
        Ok(shop::credits::scene_rewards::HeldNames {
            tokens: owned
                .value
                .iter()
                .map(|n| shop::credits::scene_rewards::NameToken {
                    contract: n.contract_address.to_ascii_lowercase(),
                    token_id: n.token_id.clone(),
                })
                .collect(),
            observed_block: owned.observation.map(|o| o.folded_block),
        })
    }
}

/// Builder's publication fee as what a publication paid with Shop credits
/// costs and whose it is.
pub(super) struct BuilderPublications(pub(super) builder::SharedState);

#[async_trait::async_trait]
impl shop::credits::publication::Publications for BuilderPublications {
    async fn quote(
        &self,
        signer: &crate::shared::signed_fetch::Signer,
        data: &[u8],
    ) -> Result<shop::credits::publication::PublicationQuote, shop::credits::errors::ApiError> {
        use shop::credits::errors::ApiError;
        let fee = builder::publication_fee::for_call(&self.0, signer, data)
            .await
            .map_err(publication_refusal)?;
        let contract = shop::EvmAddress::parse(&fee.contract)
            .map_err(|e| ApiError::Internal(format!("the collection's contract: {e}")))?;
        Ok(shop::credits::publication::PublicationQuote {
            contract,
            usd_cents: fee.usd_cents,
            mana_wei: fee.mana_wei,
        })
    }
}

/// A builder refusal as the credits route answers it: each status stays
/// itself, so a collection the node is already publishing reaches the app as
/// locked rather than as a conflict it can only call generic.
fn publication_refusal(refusal: builder::http::ApiError) -> shop::credits::errors::ApiError {
    use shop::credits::errors::ApiError;
    let message = refusal.to_string();
    match refusal.status() {
        400 => ApiError::bad_request(message),
        401 | 403 => ApiError::forbidden(message),
        404 => ApiError::not_found(message),
        409 => ApiError::conflict(message),
        423 => ApiError::locked(message),
        429 | 503 => ApiError::service_unavailable(message),
        _ => ApiError::Internal(message),
    }
}

#[cfg(test)]
mod publication_refusal_tests {
    use super::*;
    use builder::http::{ApiError as BuilderError, Subject};

    /// Each refusal the fee reader can answer keeps its status on the way to
    /// the credits route, so the app tells a locked collection, a conflict
    /// and a source it must wait for apart.
    #[test]
    fn a_builder_refusal_keeps_its_status_for_the_credits_route() {
        for (case, refusal, status) in [
            (
                "a collection the node is publishing",
                BuilderError::locked_subject(Subject::Collection, "c1", "published"),
                423,
            ),
            (
                "a price the chain gave that is not a number",
                BuilderError::service_unavailable("The price of the rarity rare is not a number."),
                503,
            ),
            (
                "a call that is not a publication",
                BuilderError::bad_request("The call is not a publication"),
                400,
            ),
            (
                "another wallet's draft",
                BuilderError::forbidden("The publication names another wallet as its creator"),
                403,
            ),
            (
                "no collection of the signer's",
                BuilderError::not_found("No collection of yours publishes with this call"),
                404,
            ),
        ] {
            assert_eq!(
                publication_refusal(refusal).status().as_u16(),
                status,
                "{case}"
            );
        }
    }
}

#[cfg(test)]
mod credits_revenue_events_tests {
    use super::*;

    /// The credits revenue events reach the analytics API under
    /// credits-server's context and Social's events under its own, through
    /// one client: the two views share its transport.
    #[tokio::test]
    async fn credits_revenue_events_post_under_credits_servers_context() {
        let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
        let app = axum::Router::new().route(
            "/events",
            axum::routing::post(move |body: axum::body::Bytes| {
                let sent = sent.clone();
                async move {
                    let _ = sent.send(serde_json::from_slice::<serde_json::Value>(&body).unwrap());
                    axum::http::StatusCode::OK
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let analytics = social::analytics::Analytics::new(
            &crate::http::Outbound::for_tests(),
            social::analytics::Settings {
                context: Some("social".into()),
                api_url: Some(format!("http://{address}/events")),
                api_token: Some("token".into()),
                environment: Some("test".into()),
                request_timeout_ms: None,
            },
        )
        .unwrap()
        .unwrap();
        let events = CreditsRevenueEvents::new(&analytics);
        assert!(
            events.0.shares_transport_with(&analytics),
            "one transport for both views"
        );
        shop::credits::events::RevenueEvents::fire(
            &events,
            shop::credits::events::STRIPE_CREDIT_GRANTED,
            serde_json::json!({ "orderId": "ord_1" }),
        );
        analytics.fire_event("social_event", serde_json::json!({ "id": 1 }));
        let mut posted = Vec::new();
        for _ in 0..2 {
            posted.push(
                tokio::time::timeout(std::time::Duration::from_secs(5), received.recv())
                    .await
                    .unwrap()
                    .unwrap(),
            );
        }
        posted.sort_by_key(|p| p["event"].as_str().unwrap_or_default().to_string());
        assert_eq!(
            (posted[0]["event"].clone(), posted[0]["context"].clone()),
            (
                serde_json::json!("social_event"),
                serde_json::json!("social")
            )
        );
        assert_eq!(
            (posted[1]["event"].clone(), posted[1]["context"].clone()),
            (
                serde_json::json!("stripe_credit_granted"),
                serde_json::json!("credits-server")
            )
        );
        assert_eq!(posted[1]["body"]["orderId"], "ord_1");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use alloy_sol_types::SolCall;

    use super::BuilderPublications;
    use crate::shared::signed_fetch::test_support::signer;
    use crate::shop::credits::errors::ApiError;
    use crate::shop::credits::publication::{Publications, createCollectionCall};
    use crate::{builder, http, storage};

    const CREATOR: &str = "0x00000000000000000000000000000000000000c1";

    async fn publications(pool: sqlx::PgPool) -> BuilderPublications {
        let dir = std::env::temp_dir().join(format!(
            "catalyst-publication-fee-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let storage = Arc::new(storage::Storage::from_config(&dir).await.unwrap());
        BuilderPublications(Arc::new(
            builder::State::new(
                pool,
                storage.clone(),
                storage.denylist().clone(),
                http::Outbound::for_tests(),
                http::Outbound::for_tests(),
                None,
                None,
                std::sync::Arc::default(),
                builder::Settings::default(),
            )
            .unwrap(),
        ))
    }

    #[tokio::test]
    async fn shop_is_refused_a_publication_the_builder_refuses_with_the_builders_reason() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            return;
        };
        let builder = publications(pool).await;

        let refused = builder
            .quote(&signer(CREATOR), &[0u8; 7])
            .await
            .expect_err("bytes that are no createCollection arguments");
        assert!(matches!(refused, ApiError::BadRequest(_)), "{refused:?}");

        let network = builder::network::POLYGON;
        let unknown = createCollectionCall {
            forwarder: network.forwarder.parse().unwrap(),
            factory: network.collection_factory.parse().unwrap(),
            salt: Default::default(),
            name: "No such draft".into(),
            symbol: "DCL-NSCHDRFT".into(),
            baseURI: network.base_uri.into(),
            creator: CREATOR.parse().unwrap(),
            items: Vec::new(),
        };
        let refused = builder
            .quote(&signer(CREATOR), &unknown.abi_encode()[4..])
            .await
            .expect_err("a publication without items");
        assert!(matches!(refused, ApiError::BadRequest(_)), "{refused:?}");

        let mut one_item = unknown.clone();
        one_item.items = vec![crate::shop::credits::publication::PublicationItem {
            rarity: "common".into(),
            price: Default::default(),
            beneficiary: Default::default(),
            metadata: "1:w:Hat::hat:BaseMale".into(),
        }];
        let refused = builder
            .quote(&signer(CREATOR), &one_item.abi_encode()[4..])
            .await
            .expect_err("a publication of no stored draft");
        assert!(matches!(refused, ApiError::NotFound(_)), "{refused:?}");
    }
}

#[cfg(test)]
mod credits_room_event_tests {
    use super::*;
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use comms::interfaces::test_support::{StubDirectory, StubPolicy, StubScenes};
    use tower::ServiceExt;

    #[tokio::test]
    async fn a_failed_credits_write_retries_the_webhook_without_duplicating_badge_facts() {
        use crate::db::scratch::{OwnedDatabase, Schema};
        use comms::{
            gatekeeper, rooms,
            world_identity::{RealmId, WorldName},
        };
        for admitted in [
            RoomEventReceivers::ALL,
            RoomEventReceivers::BADGES,
            RoomEventReceivers::CREDITS,
            RoomEventReceivers::default(),
        ] {
            let Some(db) = OwnedDatabase::new("credits_room_events", Schema::Full, 4).await else {
                return;
            };
            let pool = &db.pool;
            let owner = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
            let world = WorldName::parse("party.dcl.eth").unwrap();
            let room = rooms::worlds_service_world_room(&world);
            sqlx::query("INSERT INTO credits.wallets(address,has_started_program) VALUES($1,true)")
                .bind(owner)
                .execute(pool)
                .await
                .unwrap();
            sqlx::raw_sql(
            "INSERT INTO credits.seasons(id,name,start_date,end_date,max_mana_wei)
             VALUES (1,'Test',timezone('UTC',now())-interval '1 day',timezone('UTC',now())+interval '1 day',0);
             INSERT INTO credits.season_goals(season_id,goal_id,title,thumbnail,total_steps,reward_wei,start_week,end_week)
             VALUES (1,'log-in','Log in','login.png',1,0,1,3);
             INSERT INTO social.badge_definitions(id,name,description,category,is_tier,criteria_steps,assets,published_at)
             VALUES ('room-badge','Room badge','Presence','Explorer',false,1,
                     '{\"2d\":{\"normal\":\"room-badge/2d/normal.png\"}}',timezone('UTC',now()));
             INSERT INTO social.presence_badges(badge_id,location_kind,world_name,window_start,window_end,mode,required_seconds)
             VALUES ('room-badge','world','party.dcl.eth',timezone('UTC',now())-interval '1 hour',
                     timezone('UTC',now())+interval '1 hour','visit',0);
             ALTER TABLE credits.goal_room_events ADD CONSTRAINT reject_goal_event CHECK (false);",
        )
        .execute(pool)
        .await
        .unwrap();

            if admitted == RoomEventReceivers::BADGES {
                sqlx::query("ALTER TABLE social.presence_events ADD CONSTRAINT reject_badge_event CHECK(false)").execute(pool).await.unwrap();
            }

            let outbound = crate::http::Outbound::for_tests();
            let settings = gatekeeper::Settings::for_tests();
            let body = serde_json::to_vec(&serde_json::json!({
            "id": "EV_retry", "createdAt": chrono::Utc::now().timestamp(), "event": "participant_joined",
            "room": {"name": room}, "participant": {"identity": owner, "sid": "PA_one", "metadata": "{}"}
        })).unwrap();
            let auth = gatekeeper::webhook::test_support::webhook_jwt(
                &body,
                &settings.livekit.api_key,
                &settings.livekit.api_secret,
            );
            let make_app = |pool: sqlx::PgPool, enabled: RoomEventReceivers| {
                let mut credit_settings = shop::credits::Settings::for_tests();
                credit_settings.writes_enabled = enabled.credits;
                let credits = Arc::new(shop::credits::State::new(
                    pool.clone(),
                    outbound.clone(),
                    credit_settings,
                    shop::credits::Sources {
                        market: None,
                        price: None,
                        economy: None,
                    },
                    None,
                ));
                let mut node = gatekeeper::CommsState::new(
                    pool.clone(),
                    outbound.clone(),
                    settings.clone(),
                    None,
                    None,
                    Arc::new(StubPolicy::default()),
                    Arc::new(StubScenes {
                        room: Ok(rooms::ResolvedRoom {
                            room: room.clone(),
                            realm: RealmId::World(world.clone()),
                            scene_id: None,
                            deployment: None,
                        }),
                        scene: Ok(None),
                    }),
                    Arc::new(comms::presence::Presence::new()),
                    Arc::new(StubDirectory::default()),
                );
                let badges = enabled.badges.then(|| {
                    Arc::new(social::badges::presence::EventSink::new(
                        pool.clone(),
                        Default::default(),
                    )) as Arc<dyn gatekeeper::events::RoomEventStore>
                });
                node.room_event_store = if enabled.credits {
                    Some(Arc::new(CreditsRoomEvents {
                        credits,
                        events_mirror: None,
                        badges,
                    })
                        as Arc<dyn gatekeeper::events::RoomEventStore>)
                } else {
                    badges
                };
                gatekeeper::router(Arc::new(node))
            };
            let app = make_app(pool.clone(), admitted);
            let post = |app: &axum::Router| {
                app.clone().oneshot(
                    Request::post("/livekit-webhook")
                        .header("authorization", &auth)
                        .header("content-type", "application/webhook+json")
                        .body(Body::from(body.clone()))
                        .unwrap(),
                )
            };
            assert_eq!(
                post(&app).await.unwrap().status(),
                if admitted == RoomEventReceivers::default() {
                    StatusCode::OK
                } else {
                    StatusCode::SERVICE_UNAVAILABLE
                }
            );
            let facts = || {
                sqlx::query_as::<_, (i64, i64)>(
                    "SELECT (SELECT count(*) FROM social.presence_events),
                        (SELECT count(*) FROM credits.goal_room_events)",
                )
                .fetch_one(pool)
            };
            assert_eq!(
                facts().await.unwrap(),
                (i64::from(admitted == RoomEventReceivers::ALL), 0)
            );
            sqlx::query("ALTER TABLE credits.goal_room_events DROP CONSTRAINT reject_goal_event")
                .execute(pool)
                .await
                .unwrap();
            if admitted == RoomEventReceivers::BADGES {
                sqlx::query(
                    "ALTER TABLE social.presence_events DROP CONSTRAINT reject_badge_event",
                )
                .execute(pool)
                .await
                .unwrap();
            }
            drop(app);
            let replica_pool = sqlx::postgres::PgPoolOptions::new()
                .max_connections(1)
                .connect_with(pool.connect_options().as_ref().clone())
                .await
                .unwrap();
            let none = make_app(replica_pool.clone(), RoomEventReceivers::default());
            assert_eq!(
                post(&none).await.unwrap().status(),
                if admitted == RoomEventReceivers::default() {
                    StatusCode::OK
                } else {
                    StatusCode::SERVICE_UNAVAILABLE
                }
            );
            sqlx::query("UPDATE social.livekit_webhook_events SET retry_at=clock_timestamp() WHERE event_id='EV_retry'").execute(pool).await.unwrap();
            let badges = make_app(replica_pool.clone(), RoomEventReceivers::BADGES);
            assert_eq!(
                post(&badges).await.unwrap().status(),
                if admitted.credits {
                    StatusCode::SERVICE_UNAVAILABLE
                } else {
                    StatusCode::OK
                }
            );
            sqlx::query("UPDATE social.livekit_webhook_events SET retry_at=clock_timestamp() WHERE event_id='EV_retry'").execute(pool).await.unwrap();
            let credits_only = make_app(replica_pool.clone(), RoomEventReceivers::CREDITS);
            assert_eq!(post(&credits_only).await.unwrap().status(), StatusCode::OK);
            let restarted = make_app(replica_pool.clone(), RoomEventReceivers::ALL);
            assert_eq!(post(&restarted).await.unwrap().status(), StatusCode::OK);
            assert_eq!(post(&restarted).await.unwrap().status(), StatusCode::OK);
            let bits = i16::from(admitted.badges) | (i16::from(admitted.credits) << 1);
            let progress:(i16,i16,bool)=sqlx::query_as("SELECT required_receivers,accepted_receivers,completed FROM social.livekit_webhook_events WHERE event_id='EV_retry'").fetch_one(pool).await.unwrap();
            assert_eq!(progress, (bits, bits, true));
            drop((none, badges, credits_only, restarted));
            replica_pool.close().await;
            assert_eq!(
                facts().await.unwrap(),
                (i64::from(admitted.badges), i64::from(admitted.credits))
            );
            db.drop().await;
        }
    }
}

/// Shop's catalogue as the first-wear producer's item source
/// ([`shop::market::catalog::on_sale_item`]): the item as
/// `/v2/catalog?urn=&isOnSale=true` reads it. A refused request (4xx) is
/// final; anything else, an index not ready included, is retried.
pub(super) struct ShopBuyableItems(pub(super) Arc<shop::market::MarketplaceState>);

#[async_trait::async_trait]
impl social::notifications::first_wear::ItemSource for ShopBuyableItems {
    async fn buyable_item(
        &self,
        urn: &str,
    ) -> Result<
        Option<social::notifications::first_wear::BuyableItem>,
        social::notifications::first_wear::ItemLookupError,
    > {
        use social::notifications::first_wear::BuyableItem;
        match shop::market::catalog::on_sale_item(&self.0, urn).await {
            Ok(item) => Ok(item.map(|item| BuyableItem {
                item_id: item.id,
                name: item.name,
                creator: item.creator.to_lowercase(),
                image: Some(item.thumbnail).filter(|image| !image.is_empty()),
            })),
            Err(response) => {
                let status = response.status();
                let body = axum::body::to_bytes(response.into_body(), 4096)
                    .await
                    .unwrap_or_default();
                Err(lookup_error(status, &String::from_utf8_lossy(&body)))
            }
        }
    }
}

/// A catalogue envelope as the producer reads it: a refused request (4xx)
/// is final; anything else (not ready, a timeout, a database fault) is
/// retried.
fn lookup_error(
    status: axum::http::StatusCode,
    body: &str,
) -> social::notifications::first_wear::ItemLookupError {
    use social::notifications::first_wear::ItemLookupError;
    let why = format!("the shop catalogue answered {status}: {body}");
    if status.is_client_error() {
        ItemLookupError::Invalid(why)
    } else {
        ItemLookupError::Transient(why)
    }
}

#[cfg(test)]
mod shop_buyable_items_tests {
    use super::*;
    use social::notifications::first_wear::{ItemLookupError, ItemSource};

    /// On a node that walks the nft index, a catalogue that cannot answer
    /// yet (nothing published) is a transient failure the producer retries,
    /// carrying the route's status, never "nothing to buy". A node that does
    /// not walk it cannot read the listings: nothing to buy, at once.
    #[tokio::test]
    async fn an_unready_catalogue_is_retried_not_dropped() {
        use crate::db::scratch::{OwnedDatabase, Schema};
        let Some(db) = OwnedDatabase::new("first_wear_items", Schema::Full, 2).await else {
            return;
        };
        let items = |nft_walk: bool| {
            let mut settings = shop::market::Settings::for_tests();
            settings.market.indexes.nft_enabled = nft_walk;
            ShopBuyableItems(Arc::new(shop::market::MarketplaceState::new(
                db.pool.clone(),
                crate::http::Outbound::for_tests(),
                settings,
            )))
        };
        let urn = "urn:decentraland:matic:collections-v2:0xeee:1";
        let answer = items(true).buyable_item(urn).await;
        assert!(
            matches!(&answer, Err(ItemLookupError::Transient(why)) if why.contains("503")),
            "{answer:?}"
        );
        assert_eq!(items(false).buyable_item(urn).await, Ok(None));
        db.drop().await;
    }

    /// End to end through the producer: the catalogue's readiness passes,
    /// the final page read hits a database fault, and the wear stays queued
    /// (never discarded as a refused lookup); once the database recovers,
    /// the retry notifies the friend once.
    #[tokio::test]
    async fn a_fault_on_the_final_read_keeps_the_wear_queued() {
        use crate::db::scratch::{OwnedDatabase, Schema};
        use social::notifications::first_wear::{
            FIRST_WEAR_TYPE, FfwExperiment, FfwRule, FirstWearSettings, run_once,
        };
        let Some(db) = OwnedDatabase::new("first_wear_fault", Schema::Full, 4).await else {
            return;
        };
        let pool = &db.pool;
        let exec = |sql: &'static str| async move {
            sqlx::query(sql).execute(pool).await.unwrap();
        };
        // The nft index and its legacy book published on both networks, the
        // catalogue's mirror passes, the trade-events folds.
        exec(
            "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, last_block_hash, fold_through, folded_block, folded_at, full_history, chain_id) \
             SELECT 'nft', n, 1, 100, '0x' || repeat('0', 64), 100, 100, timezone('UTC', now()), true, c \
             FROM (VALUES ('ethereum', 1), ('matic', 137)) AS v(n, c)",
        )
        .await;
        exec(
            "INSERT INTO shop.chain_checkpoint (indexer, network, block_number, block_hash, block_time) \
             SELECT 'nft', n, 100, '0x' || repeat('0', 64), 0 FROM unnest(ARRAY['ethereum', 'matic']) n",
        )
        .await;
        exec(
            "INSERT INTO shop.legacy_order_cursor (network, folded_through, through_hash) \
             SELECT n, 100, '0x' || repeat('0', 64) FROM unnest(ARRAY['ethereum', 'matic']) n",
        )
        .await;
        exec(
            "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at) \
             SELECT m, n, 'test', timezone('UTC', now()) \
             FROM unnest(ARRAY['items', 'collections']) m CROSS JOIN unnest(ARRAY['ethereum', 'matic']) n",
        )
        .await;
        exec(
            "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, fold_through, folded_block, folded_at, full_history, chain_id) \
             SELECT 'trade_events', n, 0, 10, 10, 10, timezone('UTC', now()), true, c \
             FROM (VALUES ('ethereum', 1), ('matic', 137)) AS v(n, c)",
        )
        .await;
        // A store-minted Polygon item with stock.
        exec(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '0x00000000000000000000000000000000000000c1', 137, 'Hats', '0x00000000000000000000000000000000000000c0', '0x00000000000000000000000000000000000000c0', \
                     'urn:decentraland:matic:collections-v2:0x00000000000000000000000000000000000000c1', true, true, false, 0, 0, 0, now())",
        )
        .await;
        exec(
            "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, image, name, category, \
                                     search_is_store_minter, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '0x00000000000000000000000000000000000000c1', 1, 137, 'wearable_v2', 'urn:decentraland:matic:collections-v2:0x00000000000000000000000000000000000000c1:1', \
                     '0x00000000000000000000000000000000000000c0', 'common', 0, 10, 10, 0, '', 'Hat', 'hat', true, true, 0, 0, 0, now())",
        )
        .await;
        // The wearer's first wear, queued, and one active friend.
        exec(
            "INSERT INTO social.worn_history (address, urn, first_seen) \
             VALUES ('0x00000000000000000000000000000000000000a1', 'urn:decentraland:matic:collections-v2:0x00000000000000000000000000000000000000c1:1', timezone('UTC', now()))",
        )
        .await;
        exec(
            "INSERT INTO social.first_wear_outbox (address, urn, wearer) \
             VALUES ('0x00000000000000000000000000000000000000a1', 'urn:decentraland:matic:collections-v2:0x00000000000000000000000000000000000000c1:1', 'Wearer')",
        )
        .await;
        // A friend the experiment notifies (not bucketed into its `off` arm).
        let friend = (1..=99)
            .map(|n| format!("0x{n:040x}"))
            .find(|f| FfwExperiment::default().rule_for(f) != FfwRule::Off)
            .unwrap();
        sqlx::query(
            "INSERT INTO social.friendships (id, address_requester, address_requested, is_active, last_action, last_actor) \
             VALUES (gen_random_uuid(), '0x00000000000000000000000000000000000000a1', $1, true, 'accept', $1)",
        )
        .bind(&friend)
        .execute(pool)
        .await
        .unwrap();
        // The catalogue is mirrored here: its proof names a configured
        // source, which the lookup itself never queries.
        let mut settings = shop::market::Settings::for_tests();
        settings.market.indexes.nft_enabled = true;
        settings.eth_collections_subgraph_url = Some("http://127.0.0.1:9/unused".into());
        settings.matic_collections_subgraph_url = Some("http://127.0.0.1:9/unused".into());
        // Local trades are accepted: `shop.trades` has a source.
        settings.data_writes_enabled = true;
        let items = ShopBuyableItems(Arc::new(shop::market::MarketplaceState::new(
            pool.clone(),
            crate::http::Outbound::for_tests(),
            settings,
        )));
        let urn =
            "urn:decentraland:matic:collections-v2:0x00000000000000000000000000000000000000c1:1";
        let queued = || async {
            sqlx::query_scalar::<_, i32>("SELECT attempts FROM social.first_wear_outbox")
                .fetch_all(pool)
                .await
                .unwrap()
        };
        let notices = || async {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM social.notifications WHERE address = $1 AND type = $2",
            )
            .bind(&friend)
            .bind(FIRST_WEAR_TYPE)
            .fetch_one(pool)
            .await
            .unwrap()
        };

        // Only the page read selects the beneficiary: readiness passes, then
        // the page read fails, as an index read (500), not a refused one.
        exec("ALTER TABLE shop.items RENAME COLUMN beneficiary TO beneficiary_away").await;
        let fault = items.buyable_item(urn).await;
        assert!(
            matches!(&fault, Err(ItemLookupError::Transient(why)) if why.contains("500")),
            "{fault:?}"
        );
        let emitted = run_once(pool, Some(&items), &FirstWearSettings::default())
            .await
            .unwrap();
        assert_eq!(emitted, 0);
        assert_eq!(queued().await, vec![1], "kept for a retry, not discarded");
        assert_eq!(notices().await, 0);

        exec("ALTER TABLE shop.items RENAME COLUMN beneficiary_away TO beneficiary").await;
        exec("UPDATE social.first_wear_outbox SET retry_at = timezone('UTC', now())").await;
        let emitted = run_once(pool, Some(&items), &FirstWearSettings::default())
            .await
            .unwrap();
        assert_eq!(emitted, 1);
        assert!(queued().await.is_empty());
        assert_eq!(notices().await, 1);
        db.drop().await;
    }

    /// Only a refused request is final; an index read's 500 or 503 is
    /// retried.
    #[test]
    fn only_a_refused_request_is_final() {
        use axum::http::StatusCode;
        assert!(matches!(
            lookup_error(StatusCode::BAD_REQUEST, "refused"),
            ItemLookupError::Invalid(_)
        ));
        for status in [
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::SERVICE_UNAVAILABLE,
        ] {
            assert!(matches!(
                lookup_error(status, "not now"),
                ItemLookupError::Transient(_)
            ));
        }
    }
}

#[cfg(test)]
mod scene_reward_evidence_tests {
    use super::SceneRewardEvidence;
    use crate::shop::credits::scene_rewards::SceneEvidence;
    use std::sync::Arc;

    use crate::chain_index::names::{
        Answer, NameAuthority, NamesError, Observation, OwnedName, Purpose,
    };
    use crate::shop::credits::scene_rewards::{
        GrantAsk, GrantRefusal, Prepare, apply_status, parse_new_program,
    };
    use serde_json::json;
    use std::collections::HashMap;

    /// This fixture's world NAME has no holder. All scene and moderation
    /// reads still go through the production adapter and owner APIs.
    struct UnownedName;

    #[async_trait::async_trait]
    impl NameAuthority for UnownedName {
        async fn owned_names(
            &self,
            _: &str,
            _: Purpose,
        ) -> Result<Answer<Arc<Vec<OwnedName>>>, NamesError> {
            Ok(Answer {
                value: Arc::default(),
                observation: None,
            })
        }

        async fn name_owner(
            &self,
            _: &str,
            _: Purpose,
        ) -> Result<Answer<Option<String>>, NamesError> {
            Ok(Answer {
                value: None,
                observation: None,
            })
        }

        async fn name_owners(
            &self,
            _: &[String],
            _: Purpose,
        ) -> Result<Answer<HashMap<String, Option<String>>>, NamesError> {
            Ok(Answer {
                value: HashMap::new(),
                observation: None,
            })
        }

        async fn still_current(&self, _: &Observation, _: Purpose) -> Result<bool, NamesError> {
            Ok(true)
        }

        fn observes(&self) -> bool {
            false
        }
    }

    fn reward_credits(
        pool: &sqlx::PgPool,
        blocked_name: &str,
        denylist: Arc<crate::content::Denylist>,
    ) -> crate::shop::credits::Credits {
        let credits = crate::shop::credits::Credits::new(pool.clone());
        credits.attach_scene_evidence(Arc::new(SceneRewardEvidence {
            land: Arc::new(crate::land_authz::LandAuthzState::new(
                pool.clone(),
                crate::http::Outbound::for_tests(),
                crate::land_authz::Settings::for_tests(),
            )),
            names: Some(Arc::new(UnownedName)),
            world_names: Arc::new(crate::worlds::core::names::NameDenyList::new(blocked_name)),
            denylist,
        }));
        credits
    }

    async fn reward_totals(
        pool: &sqlx::PgPool,
        studio: &str,
        program: &str,
    ) -> (i64, i64, i64, i64) {
        sqlx::query_as(
            "SELECT (SELECT count(*) FROM credits.ledger l JOIN ops.admin_audit a ON a.id = l.admin_audit_id WHERE a.actor = 'scene-reward:' || $2), \
                    (SELECT coalesce(sum(usd_cents), 0)::bigint FROM credits.studio_budget_entries WHERE studio_id = $1::uuid), \
                    issued_cents, \
                    (SELECT count(*) FROM credits.scene_reward_receipts WHERE program_id = $2::uuid) \
             FROM credits.scene_reward_programs WHERE id = $2::uuid",
        )
        .bind(studio)
        .bind(program)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    /// Moderation must stop a retained scene both before preparation and
    /// after preparation, at payment. Neither refusal changes accounting;
    /// the receipt for a reward paid before moderation remains replayable.
    #[tokio::test]
    async fn world_moderation_refuses_new_rewards_without_spending_and_preserves_receipts() {
        const DEPLOYER: &str = "0x00000000000000000000000000000000000000d1";
        const PLAYER: &str = "0x00000000000000000000000000000000000000b1";
        for moderation in [
            "world",
            "configured-name",
            "stored-name",
            "entity",
            "remote-entity",
        ] {
            // One session also proves the evidence never needs a second checkout.
            let Some(pool) = crate::db::scratch::pool(1).await else {
                return;
            };
            let world = format!(
                "r{}.dcl.eth",
                &uuid::Uuid::new_v4().simple().to_string()[..12]
            );
            let entity = format!("bafkrewardmoderation{}", uuid::Uuid::new_v4().simple());
            sqlx::query("INSERT INTO worlds.worlds (name) VALUES ($1)")
                .bind(&world)
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size) \
                 VALUES ($1, $2, '[]', $3, $4, ARRAY['0,0'], 1)",
            )
            .bind(&world).bind(&entity)
            .bind(json!({"metadata":{"scene":{"base":"0,0","parcels":["0,0"]}}}))
            .bind(DEPLOYER).execute(&pool).await.unwrap();
            let studio: String = sqlx::query_scalar(
                "INSERT INTO credits.studios (name, created_by) VALUES ($1, 'test') RETURNING id::text",
            ).bind(&world).fetch_one(&pool).await.unwrap();
            sqlx::query(
                "INSERT INTO credits.studio_budget_entries (studio_id, usd_cents, kind, created_by) \
                 VALUES ($1::uuid, 1000, 'deposit', 'test')",
            ).bind(&studio).execute(&pool).await.unwrap();
            let denylist = Arc::new(crate::content::Denylist::default());
            denylist.bind_authority(pool.clone());
            let credits = reward_credits(&pool, "", denylist.clone());
            let body = json!({
                "studioId": studio, "name":"Quest", "world":world, "parcel":"0,0", "deployers":[DEPLOYER],
                "creditsPerReward":1, "ceilingCredits":100, "requiresName":false, "playerDailyLimit":5,
            });
            let program = parse_new_program(body.as_object().unwrap(), "admin").unwrap();
            let program = credits.create_scene_reward_program(&program).await.unwrap();
            credits
                .change_scene_reward_program(&program.id, "admin", |p| {
                    apply_status(
                        p,
                        json!({"status":"active", "expectedRevision":1})
                            .as_object()
                            .unwrap(),
                    )
                })
                .await
                .unwrap();
            let ask = |outcome: &str| GrantAsk {
                program_id: program.id.clone(),
                claim: crate::shared::authoritative_delegation::DelegationScope {
                    world: world.clone(),
                    scene_id: entity.clone(),
                    parcel: "0,0".into(),
                },
                recipient: PLAYER.into(),
                outcome_id: outcome.into(),
                recipient_connected: true,
            };
            let Prepare::Ready(first) = credits
                .prepare_scene_reward(ask("paid"), true, chrono::Utc::now())
                .await
                .unwrap()
            else {
                panic!("first reward must be ready")
            };
            let paid = credits.pay_scene_reward(&first).await.unwrap();
            assert!(!paid.replayed);
            let Prepare::Ready(pending) = credits
                .prepare_scene_reward(ask("pending"), true, chrono::Utc::now())
                .await
                .unwrap()
            else {
                panic!("second reward must be ready before moderation")
            };
            let before = reward_totals(&pool, &studio, &program.id).await;
            assert_eq!(before, (1, 990, 10, 1));
            let mut configured = "";
            match moderation {
                "world" => {
                    sqlx::query("UPDATE worlds.worlds SET blocked_since = timezone('UTC', now()) WHERE name = $1")
                        .bind(&world).execute(&pool).await.unwrap();
                }
                "configured-name" => configured = &world,
                "stored-name" => {
                    crate::explore::api::lists::set_local(
                        &pool,
                        "banned-names",
                        world.strip_suffix(".dcl.eth").unwrap(),
                        true,
                    )
                    .await
                    .unwrap();
                }
                "entity" => {
                    crate::content::denylist::add(&pool, &entity, "test")
                        .await
                        .unwrap();
                }
                "remote-entity" => denylist.set_remote("test", [entity.clone()]),
                _ => unreachable!(),
            }
            // A fresh adapter represents the authorities in effect after the
            // name policy's normal refresh (or a configuration restart).
            let moderated = reward_credits(&pool, configured, denylist);
            assert_eq!(
                moderated.pay_scene_reward(&pending).await,
                Err(GrantRefusal::Unavailable),
                "{moderation}"
            );
            assert!(
                matches!(
                    moderated
                        .prepare_scene_reward(ask("new"), true, chrono::Utc::now())
                        .await,
                    Err(GrantRefusal::NotAvailable)
                ),
                "{moderation}"
            );
            let Prepare::Answered(replayed) = moderated
                .prepare_scene_reward(ask("paid"), true, chrono::Utc::now())
                .await
                .unwrap()
            else {
                panic!("a paid receipt must survive {moderation}")
            };
            assert_eq!(replayed.receipt_id, paid.receipt_id);
            assert!(replayed.replayed);
            assert_eq!(
                reward_totals(&pool, &studio, &program.id).await,
                before,
                "{moderation}"
            );
        }
    }

    /// The production evidence reads each owner's tables on the grant's
    /// connection: a world's local scene and its owner and permission
    /// holders, a Genesis City scene unless denied; a NAME, or a LAND index
    /// that cannot answer, is unknown, never a refusal or a pass.
    #[tokio::test]
    async fn the_scene_reward_evidence_reads_each_owner_and_unknown_is_unknown() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            return;
        };
        let evidence = SceneRewardEvidence {
            land: Arc::new(crate::land_authz::LandAuthzState::new(
                pool.clone(),
                crate::http::Outbound::for_tests(),
                crate::land_authz::Settings::for_tests(),
            )),
            names: None,
            world_names: Arc::default(),
            denylist: Arc::default(),
        };
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let world = format!("e{}.dcl.eth", &suffix[..12]);
        let (owner, streamer, stranger) = (
            "0x00000000000000000000000000000000000000f1",
            "0x00000000000000000000000000000000000000f2",
            "0x00000000000000000000000000000000000000f3",
        );
        sqlx::query("INSERT INTO worlds.worlds (name, owner) VALUES ($1, $2)")
            .bind(&world)
            .bind(owner)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO worlds.world_permissions (world_name, permission, address) VALUES ($1, 'streaming', $2)",
        )
        .bind(&world)
        .bind(streamer)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size) \
             VALUES ($1, 'bafkevidence', '[]', $2, '0x00000000000000000000000000000000000000D1', ARRAY['0,0','0,1'], 1)",
        )
        .bind(&world)
        .bind(serde_json::json!({ "metadata": { "scene": { "base": "0,0" } } }))
        .execute(&pool)
        .await
        .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        let scene = evidence
            .world_scene(&mut conn, &world, "0,1")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                scene.scene_id.as_str(),
                scene.deployer.as_str(),
                scene.base.as_deref(),
                scene.local
            ),
            (
                "bafkevidence",
                "0x00000000000000000000000000000000000000d1",
                Some("0,0"),
                true
            )
        );
        assert_eq!(
            evidence
                .world_scene(&mut conn, &world, "5,5")
                .await
                .unwrap(),
            None
        );
        assert!(evidence.world_role(&mut conn, &world, owner).await.unwrap());
        assert!(
            evidence
                .world_role(&mut conn, &world, streamer)
                .await
                .unwrap()
        );
        assert!(
            evidence
                .world_role(&mut conn, &world, stranger)
                .await
                .is_err(),
            "the on-chain NAME holder cannot be read without a NAME authority"
        );
        assert!(evidence.held_names(&mut conn, stranger).await.is_err());
        assert!(
            evidence
                .land_role(
                    &mut conn,
                    &[(i32::MAX, i32::MAX)],
                    stranger,
                    chrono::Duration::minutes(5)
                )
                .await
                .is_err()
        );

        let x = 1000 + i32::from_str_radix(&suffix[..4], 16).unwrap();
        let pointer = format!("{x},-{x}");
        let entity = format!("bafkgenesis{}", &suffix[..12]);
        sqlx::query(
            "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, entity_metadata, \
                 entity_timestamp, entity_pointers, local_timestamp, auth_chain) \
             VALUES ('0x00000000000000000000000000000000000000D1', 'v3', 'scene', $1, $2, now(), $3, now(), '[]')",
        )
        .bind(&entity)
        .bind(serde_json::json!({ "v": { "scene": { "base": pointer } } }))
        .bind(vec![pointer.clone()])
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO content.active_pointers (pointer, entity_id, entity_type) VALUES ($1, $2, 'scene')")
            .bind(&pointer)
            .bind(&entity)
            .execute(&pool)
            .await
            .unwrap();
        let genesis = evidence
            .genesis_scene(&mut conn, &pointer)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(genesis.scene_id, entity);
        assert_eq!(
            genesis.deployer,
            "0x00000000000000000000000000000000000000d1"
        );
        assert_eq!(genesis.parcels, std::slice::from_ref(&pointer));
        sqlx::query("INSERT INTO content.denylist (id, added_by) VALUES ($1, 'test')")
            .bind(&entity)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            evidence.genesis_scene(&mut conn, &pointer).await.unwrap(),
            None,
            "a denied scene pays nobody"
        );
    }
}
