//! Polygon Third Party Registry snapshots, versioned by event position so
//! readers can stay on the published cursor while another window is indexed.
//! The walk runs on the node's Polygon chain, mainnet ([`POLYGON`]) or Amoy
//! ([`AMOY`]).

use std::collections::{BTreeSet, HashMap};

use alloy_primitives::{Address, B256, U256, hex};
use alloy_sol_types::{SolEvent, sol};
use anyhow::{Context, ensure};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::json;
use sqlx::types::Json as SqlJson;
use sqlx::{PgConnection, PgPool};

use super::chain_walk::{
    ChainIndex, ChainNet, INDEXER_THIRD_PARTY_REGISTRY, LogGroup, LogSource, Owner,
};
use super::third_party::{ThirdPartyProvider, TpContract};
use super::{MarketplaceState, SharedState, Source, lambdas_error, unavailable};
use crate::chain_index::rpc::{RpcLog, hex_to_i64};
use crate::chain_index::third_party_index::{self, Metadata, Provider, Receipt};

/// One Polygon chain's registry contract and the block a full history
/// starts at, from the registry subgraph's config
/// (`decentraland/tpr-graph` at 53b3e06, `address_tpr` and `startBlock_tpr`).
#[derive(Clone, Copy)]
pub struct ThirdPartyRegistryIndex {
    chain: i64,
    /// The registry contract, lowercased.
    pub contract: &'static str,
    pub start_block: u64,
}

/// Polygon mainnet (`config/matic.json`; `TPRProxy` under `matic` in
/// `evm/addresses.json`).
pub const POLYGON: ThirdPartyRegistryIndex = ThirdPartyRegistryIndex {
    chain: 137,
    contract: "0x1c436c1efb4608dffdc8bace99d2b03c314f3348",
    start_block: 26_860_700,
};

/// Amoy (`config/amoy.json`; `TPRV3` under `amoy` in `evm/addresses.json`).
pub const AMOY: ThirdPartyRegistryIndex = ThirdPartyRegistryIndex {
    chain: 80_002,
    contract: "0x7d7c0b9d97385bada5fec6861e97d0df414af3c3",
    start_block: 12_126_197,
};

impl ThirdPartyRegistryIndex {
    /// The index of the Polygon chain `chain_id`, or `None` for a chain with
    /// no registry.
    pub fn for_chain(chain_id: i64) -> Option<Self> {
        [POLYGON, AMOY].into_iter().find(|i| i.chain == chain_id)
    }
}

sol! {
    #[allow(clippy::too_many_arguments, reason = "generated event constructor")]
    interface Registry {
        event ThirdPartyAdded(string id, string metadata, string resolver, bool approved, address[] managers, uint256 slots, bool programmatic, address sender);
        event ThirdPartyUpdated(string id, string metadata, string resolver, address[] managers, bool[] managerValues, uint256 slots, address sender);
        event ThirdPartyItemSlotsBought(string id, uint256 price, uint256 slots, address sender);
        event ThirdPartyReviewed(string id, bool approved, address sender);
        event ThirdPartyReviewedWithRoot(string id, bytes32 root, bool approved, address sender);
        event ItemSlotsConsumed(string id, uint256 slots, address indexed signer, bytes32 messageHash, address indexed sender);
    }
    interface LegacyRegistry {
        event ThirdPartyAdded(string id, string metadata, string resolver, bool approved, address[] managers, uint256 slots, address sender);
    }
}

#[path = "third_party_registry_repair.rs"]
mod repair;

const TOPICS: [B256; 7] = [
    Registry::ThirdPartyAdded::SIGNATURE_HASH,
    LegacyRegistry::ThirdPartyAdded::SIGNATURE_HASH,
    Registry::ThirdPartyUpdated::SIGNATURE_HASH,
    Registry::ThirdPartyItemSlotsBought::SIGNATURE_HASH,
    Registry::ThirdPartyReviewed::SIGNATURE_HASH,
    Registry::ThirdPartyReviewedWithRoot::SIGNATURE_HASH,
    Registry::ItemSlotsConsumed::SIGNATURE_HASH,
];

fn refresh_metadata(provider: &mut Provider, raw: String, resolver: String) {
    // Postgres stores no NUL in text or jsonb; a refused row would stop the walk for good.
    let (raw, resolver) = (raw.replace('\0', ""), resolver.replace('\0', ""));
    provider.resolver =
        (resolver.starts_with("https://") || resolver.starts_with("http://")).then_some(resolver);
    provider.raw_metadata = raw;
    let parts = provider.raw_metadata.split(':').collect::<Vec<_>>();
    let (name, description, contracts) = match parts.as_slice() {
        ["tp", _, name, description] => (name, description, None),
        ["tp", _, name, description, contracts] => (name, description, Some(*contracts)),
        _ => {
            provider.metadata = None;
            return;
        }
    };
    let contracts = match contracts {
        Some(raw) => raw
            .split(';')
            .filter_map(
                |part| match part.split('-').collect::<Vec<_>>().as_slice() {
                    [network, address] if !network.is_empty() && !address.is_empty() => {
                        Some(TpContract {
                            network: network.to_lowercase(),
                            address: address.to_lowercase(),
                        })
                    }
                    _ => None,
                },
            )
            .collect(),
        None => provider
            .metadata
            .take()
            .map(|m| m.contracts)
            .unwrap_or_default(),
    };
    provider.metadata = Some(Metadata {
        name: (*name).to_owned(),
        description: (*description).to_owned(),
        contracts,
    });
}

fn details(provider: Provider) -> anyhow::Result<ProviderDetails> {
    let metadata = provider.metadata.map(|metadata| ProviderDescription {
        name: metadata.name,
        description: metadata.description,
    });
    ProviderFields {
        id: provider.id,
        managers: provider.managers,
        is_approved: provider.approved,
        is_programmatic: provider.programmatic,
        max_items: provider.max_items,
        consumed_slots: provider.consumed_slots,
    }
    .details(metadata)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderFields {
    id: String,
    managers: BTreeSet<String>,
    is_approved: bool,
    is_programmatic: bool,
    max_items: String,
    consumed_slots: String,
}

struct ProviderDescription {
    name: String,
    description: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderDetails {
    #[serde(flatten)]
    fields: ProviderFields,
    name: Option<String>,
    description: Option<String>,
    available_slots: String,
}

impl ProviderFields {
    fn details(self, description: Option<ProviderDescription>) -> anyhow::Result<ProviderDetails> {
        let max: U256 = self.max_items.parse()?;
        let consumed: U256 = self.consumed_slots.parse()?;
        let (name, description) = description
            .map(|description| (Some(description.name), Some(description.description)))
            .unwrap_or_default();
        Ok(ProviderDetails {
            fields: self,
            name,
            description,
            available_slots: max.saturating_sub(consumed).to_string(),
        })
    }
}

enum Change {
    Added {
        metadata: String,
        resolver: String,
        approved: bool,
        managers: Vec<Address>,
        slots: U256,
        programmatic: bool,
    },
    Updated(Registry::ThirdPartyUpdated),
    Bought(U256),
    Reviewed {
        approved: bool,
        root: Option<B256>,
    },
    Consumed(Registry::ItemSlotsConsumed),
}

struct Event {
    block: i64,
    index: i32,
    id: String,
    change: Change,
}

fn decode(contract: &str, log: &RpcLog) -> anyhow::Result<Event> {
    ensure!(
        log.address.eq_ignore_ascii_case(contract),
        "registry log from another contract"
    );
    let topics = log
        .topics
        .iter()
        .map(|topic| topic.parse())
        .collect::<Result<Vec<B256>, _>>()?;
    let data = hex::decode(
        log.data
            .strip_prefix("0x")
            .context("registry log has no data prefix")?,
    )?;
    let (id, change) = match *topics.first().context("registry log has no topic")? {
        Registry::ThirdPartyAdded::SIGNATURE_HASH => {
            let event = Registry::ThirdPartyAdded::decode_raw_log_validate(&topics, &data)?;
            (
                event.id,
                Change::Added {
                    metadata: event.metadata,
                    resolver: event.resolver,
                    approved: event.approved,
                    managers: event.managers,
                    slots: event.slots,
                    programmatic: event.programmatic,
                },
            )
        }
        LegacyRegistry::ThirdPartyAdded::SIGNATURE_HASH => {
            let event = LegacyRegistry::ThirdPartyAdded::decode_raw_log_validate(&topics, &data)?;
            (
                event.id,
                Change::Added {
                    metadata: event.metadata,
                    resolver: event.resolver,
                    approved: event.approved,
                    managers: event.managers,
                    slots: event.slots,
                    programmatic: false,
                },
            )
        }
        Registry::ThirdPartyUpdated::SIGNATURE_HASH => {
            let event = Registry::ThirdPartyUpdated::decode_raw_log_validate(&topics, &data)?;
            (event.id.clone(), Change::Updated(event))
        }
        Registry::ThirdPartyItemSlotsBought::SIGNATURE_HASH => {
            let event =
                Registry::ThirdPartyItemSlotsBought::decode_raw_log_validate(&topics, &data)?;
            (event.id, Change::Bought(event.slots))
        }
        Registry::ThirdPartyReviewed::SIGNATURE_HASH => {
            let event = Registry::ThirdPartyReviewed::decode_raw_log_validate(&topics, &data)?;
            (
                event.id,
                Change::Reviewed {
                    approved: event.approved,
                    root: None,
                },
            )
        }
        Registry::ThirdPartyReviewedWithRoot::SIGNATURE_HASH => {
            let event =
                Registry::ThirdPartyReviewedWithRoot::decode_raw_log_validate(&topics, &data)?;
            (
                event.id,
                Change::Reviewed {
                    approved: event.approved,
                    root: Some(event.root),
                },
            )
        }
        Registry::ItemSlotsConsumed::SIGNATURE_HASH => {
            let event = Registry::ItemSlotsConsumed::decode_raw_log_validate(&topics, &data)?;
            (event.id.clone(), Change::Consumed(event))
        }
        _ => anyhow::bail!("unknown registry event"),
    };
    let block = hex_to_i64(&log.block_number)
        .filter(|n| *n >= 0)
        .context("invalid registry block")?;
    let index = hex_to_i64(&log.log_index)
        .and_then(|n| i32::try_from(n).ok())
        .filter(|n| *n >= 0)
        .context("invalid registry log index")?;
    Ok(Event {
        block,
        index,
        id,
        change,
    })
}

/// An id holding a NUL is skipped rather than stripped: stripped, it would overwrite the provider it imitates.
fn valid_id(id: &str) -> bool {
    if id.contains('\0') {
        return false;
    }
    let parts = id.split(':').collect::<Vec<_>>();
    matches!(
        parts.as_slice(),
        [
            "urn",
            "decentraland",
            _,
            "collections-thirdparty" | "collections-linked-wearables",
            _
        ]
    )
}

fn add_slots(count: &mut String, delta: U256) -> anyhow::Result<()> {
    *count = count
        .parse::<U256>()?
        .checked_add(delta)
        .context("registry slot count overflow")?
        .to_string();
    Ok(())
}

fn apply(
    id: String,
    change: Change,
    previous: Option<Provider>,
) -> anyhow::Result<Option<(Provider, Option<Receipt>)>> {
    let change = match change {
        Change::Added {
            metadata,
            resolver,
            approved,
            managers,
            slots,
            programmatic,
        } => {
            let mut provider = Provider {
                id,
                approved,
                root: None,
                resolver: None,
                raw_metadata: String::new(),
                metadata: None,
                managers: managers.iter().map(|a| format!("{a:#x}")).collect(),
                programmatic,
                max_items: slots.to_string(),
                consumed_slots: "0".into(),
            };
            refresh_metadata(&mut provider, metadata, resolver);
            return Ok(Some((provider, None)));
        }
        change => change,
    };
    let Some(mut provider) = previous else {
        return Ok(None);
    };
    let mut receipt = None;
    match change {
        Change::Added { .. } => unreachable!("provider creation handled above"),
        Change::Updated(event) => {
            ensure!(
                event.managers.len() == event.managerValues.len(),
                "registry manager/value count mismatch"
            );
            for (manager, enabled) in event.managers.into_iter().zip(event.managerValues) {
                let manager = format!("{manager:#x}");
                if enabled {
                    provider.managers.insert(manager);
                } else {
                    provider.managers.remove(&manager);
                }
            }
            refresh_metadata(&mut provider, event.metadata, event.resolver);
            add_slots(&mut provider.max_items, event.slots)?;
        }
        Change::Bought(slots) => add_slots(&mut provider.max_items, slots)?,
        Change::Reviewed { approved, root } => {
            if let Some(root) = root {
                provider.root = Some(format!("{root:#x}"));
            }
            provider.approved = approved;
        }
        Change::Consumed(event) => {
            add_slots(&mut provider.consumed_slots, event.slots)?;
            receipt = Some(Receipt {
                hash: format!("{:#x}", event.messageHash),
                quantity: event.slots.to_string(),
                signer: format!("{:#x}", event.signer),
                curator: format!("{:#x}", event.sender),
            });
        }
    }
    Ok(Some((provider, receipt)))
}

fn log_group(contract: &str) -> LogGroup {
    let topics: Vec<String> = TOPICS.iter().map(|topic| format!("{topic:#x}")).collect();
    LogGroup {
        addresses: vec![contract.into()],
        topics: json!([topics]),
    }
}

#[async_trait::async_trait]
impl ChainIndex for ThirdPartyRegistryIndex {
    fn indexer(&self) -> &'static str {
        INDEXER_THIRD_PARTY_REGISTRY
    }

    fn net(&self) -> ChainNet {
        ChainNet::Matic
    }

    fn chain_id(&self) -> i64 {
        self.chain
    }

    fn start_block(&self) -> u64 {
        self.start_block
    }

    async fn groups(
        &self,
        _: &PgPool,
        _: u64,
        _: u64,
        _: (u64, i64),
    ) -> anyhow::Result<Vec<LogGroup>> {
        Ok(vec![log_group(self.contract)])
    }

    async fn write(
        &self,
        conn: &mut PgConnection,
        logs: &[RpcLog],
        times: &HashMap<i64, i64>,
    ) -> anyhow::Result<usize> {
        let mut events = logs
            .iter()
            .map(|log| decode(self.contract, log))
            .collect::<anyhow::Result<Vec<_>>>()?;
        events.sort_unstable_by_key(|event| (event.block, event.index));
        let mut written = 0;
        for event in events {
            if !valid_id(&event.id) {
                continue;
            }
            let previous = sqlx::query_scalar::<_, SqlJson<Provider>>(
                "SELECT state FROM shop.third_party_registry_event
                 WHERE provider_id = $1 AND (block_number, log_index) < ($2, $3)
                 ORDER BY block_number DESC, log_index DESC LIMIT 1",
            )
            .bind(&event.id)
            .bind(event.block)
            .bind(event.index)
            .fetch_optional(&mut *conn)
            .await?
            .map(|state| state.0);
            let is_review = matches!(event.change, Change::Reviewed { .. });
            if let Some((provider, receipt)) = apply(event.id, event.change, previous)? {
                written += sqlx::query(
                    "INSERT INTO shop.third_party_registry_event
                     (block_number, log_index, block_time, provider_id, state, receipt, is_review)
                     VALUES ($1, $2, $3, $4, $5, $6, $7)
                     ON CONFLICT (block_number, log_index) DO NOTHING",
                )
                .bind(event.block)
                .bind(event.index)
                .bind(
                    times
                        .get(&event.block)
                        .context("missing registry block timestamp")?,
                )
                .bind(&provider.id)
                .bind(SqlJson(&provider))
                .bind(receipt.map(SqlJson))
                .bind(is_review)
                .execute(&mut *conn)
                .await?
                .rows_affected();
            }
        }
        Ok(crate::market::casts::to_usize(written))
    }

    async fn after_publish(
        &self,
        pool: &PgPool,
        source: &dyn LogSource,
        owner: &Owner,
        window_blocks: u64,
        remaining: usize,
    ) -> anyhow::Result<usize> {
        repair::backfill_reviews(*self, pool, source, owner, window_blocks, remaining).await
    }

    async fn rewind(&self, conn: &mut PgConnection, to: i64) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM shop.third_party_registry_event WHERE block_number > $1")
            .bind(to)
            .execute(conn)
            .await?;
        Ok(())
    }

    async fn fold(&self, _: &PgPool, _: Option<i64>, _: i64, _: &Owner) -> anyhow::Result<bool> {
        Ok(true)
    }
}

fn configured(state: &MarketplaceState) -> Result<(), ReadError> {
    if !state.settings.market.indexes.third_party_registry_enabled {
        return Err(ReadError::Disabled);
    }
    let indexed = polygon_chain(state);
    if state.settings.catalogue_chain(ChainNet::Matic) != Some(indexed) {
        return Err(ReadError::OtherChain(indexed));
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub(super) enum ReadError {
    #[error("The third-party registry index is disabled")]
    Disabled,
    #[error("The third-party registry index has no current publication")]
    Unpublished,
    #[error("The third-party registry index walks chain {0}, which this node does not serve")]
    OtherChain(i64),
    #[error("third-party registry index: {0}")]
    Query(#[from] anyhow::Error),
}

impl ReadError {
    pub(super) fn response(self) -> Response {
        let source = Source::ThirdPartyRegistryIndex;
        match self {
            Self::Query(error) => {
                if let Some(e) = error.downcast_ref::<sqlx::Error>() {
                    crate::db::read_scope::observe(e);
                }
                tracing::error!(%error, "third-party registry index query failed");
                unavailable(source, "Cannot read the third-party registry index")
            }
            Self::Disabled | Self::Unpublished | Self::OtherChain(_) => {
                unavailable(source, &self.to_string())
            }
        }
    }
}

/// The node's Polygon chain: the one its registry walk indexes.
pub(super) fn polygon_chain(state: &MarketplaceState) -> i64 {
    state.settings.market.indexes.chain_id(ChainNet::Matic)
}

/// Every registry read answers from the index of the node's Polygon chain.
async fn read(
    state: &MarketplaceState,
    id: Option<&str>,
    manager: Option<&str>,
    approved: bool,
) -> Result<Vec<Provider>, ReadError> {
    configured(state)?;
    third_party_index::providers(&state.pool, polygon_chain(state), id, manager, approved)
        .await
        .map_err(ReadError::Query)?
        .ok_or(ReadError::Unpublished)
}

pub(super) async fn approved_providers(
    state: &MarketplaceState,
) -> Result<Vec<ThirdPartyProvider>, ReadError> {
    let providers = read(state, None, None, true).await?;
    Ok(providers
        .into_iter()
        .map(|provider| {
            let (name, description, contracts) = match provider.metadata {
                Some(data) => (
                    Some(json!(data.name)),
                    Some(json!(data.description)),
                    data.contracts,
                ),
                None => (None, None, Vec::new()),
            };
            ThirdPartyProvider {
                id: provider.id,
                name,
                description,
                contracts,
            }
        })
        .collect())
}

async fn manager_details(
    state: &MarketplaceState,
    manager: &str,
) -> Result<Vec<ProviderDetails>, Response> {
    let providers = read(state, None, Some(manager), false)
        .await
        .map_err(ReadError::response)?;
    providers
        .into_iter()
        .map(details)
        .collect::<anyhow::Result<_>>()
        .map_err(|error| ReadError::Query(error).response())
}

pub(super) async fn managed_providers(
    State(state): State<SharedState>,
    Path(address): Path<String>,
) -> Response {
    if !super::is_valid_eth_address(&address) {
        return lambdas_error(
            StatusCode::BAD_REQUEST,
            "Bad Request",
            "Invalid manager address",
        );
    }
    match manager_details(&state, &address.to_ascii_lowercase()).await {
        Ok(providers) => Json(providers).into_response(),
        Err(response) => response,
    }
}

pub(super) async fn provider(State(state): State<SharedState>, Path(id): Path<String>) -> Response {
    let found = async {
        let mut providers = read(&state, Some(&id), None, false).await?;
        providers
            .pop()
            .map(details)
            .transpose()
            .map_err(ReadError::Query)
    }
    .await;
    match found {
        Ok(Some(provider)) => Json(provider).into_response(),
        Ok(None) => lambdas_error(
            StatusCode::NOT_FOUND,
            "Not Found",
            "No such third-party provider",
        ),
        Err(error) => error.response(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        clippy::cast_precision_loss,
        reason = "test fixtures use small literal values"
    )]

    use super::*;
    use crate::chain_index::{
        logs::{Read, Window},
        rpc::{BlockHeader, RpcError},
    };
    use crate::market::tests::support::OwnDb;
    use crate::market::third_party::FETCHER_ERROR;
    use crate::market::{Settings, router};
    use alloy_primitives::address;
    use axum::body::{Body, to_bytes};
    use axum::http::{Request, header};
    use serde_json::Value;
    use std::sync::Arc;
    use tower::ServiceExt;

    const ID: &str = "urn:decentraland:matic:collections-linked-wearables:test";
    const LEGACY_ID: &str = "urn:decentraland:matic:collections-thirdparty:legacy";
    const MANAGER: Address = address!("d8da6bf26964af9d7eed9e03e53415d37aa96045");
    const NEW_MANAGER: Address = address!("0000000000000000000000000000000000000010");
    const START: i64 = POLYGON.start_block as i64;
    const INTEGRATIONS: &str = "/lambdas/third-party-integrations";

    fn log(event: impl SolEvent, block: i64, index: i32) -> RpcLog {
        let log = event.encode_log_data();
        RpcLog {
            address: POLYGON.contract.into(),
            topics: log
                .topics()
                .iter()
                .map(|topic| format!("{topic:#x}"))
                .collect(),
            data: format!("0x{}", hex::encode(log.data)),
            block_number: format!("{block:#x}"),
            log_index: format!("{index:#x}"),
            block_timestamp: None,
            block_hash: None,
            transaction_hash: None,
        }
    }

    async fn request(state: &SharedState, path: &str) -> Response {
        router(state.clone())
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    async fn get(state: &SharedState, path: &str) -> (StatusCode, Value) {
        let response = request(state, path).await;
        let status = response.status();
        let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    #[test]
    fn validates_event_emitter_and_indexed_topics() {
        let mut log = log(
            Registry::ItemSlotsConsumed {
                id: ID.into(),
                slots: U256::from(3),
                signer: MANAGER,
                messageHash: B256::repeat_byte(1),
                sender: NEW_MANAGER,
            },
            START,
            0,
        );
        let event = decode(POLYGON.contract, &log).unwrap();
        assert!(
            matches!(event.change, Change::Consumed(e) if e.signer == MANAGER && e.sender == NEW_MANAGER)
        );
        let mut on_amoy = log.clone();
        on_amoy.address = AMOY.contract.into();
        assert!(decode(AMOY.contract, &on_amoy).is_ok());
        assert!(
            decode(POLYGON.contract, &on_amoy).is_err(),
            "Amoy's registry is not the mainnet walk's emitter"
        );
        assert!(
            decode(AMOY.contract, &log).is_err(),
            "mainnet's registry is not the Amoy walk's emitter"
        );
        log.topics.pop();
        assert!(decode(POLYGON.contract, &log).is_err());
        log.address = format!("{MANAGER:#x}");
        assert!(decode(POLYGON.contract, &log).is_err());
    }

    #[test]
    fn a_nul_byte_never_reaches_a_stored_provider() {
        assert!(valid_id(ID));
        assert!(!valid_id(&format!("{ID}\0")));
        let mut provider = Provider {
            id: ID.into(),
            approved: true,
            root: None,
            resolver: None,
            raw_metadata: String::new(),
            metadata: None,
            managers: BTreeSet::new(),
            programmatic: false,
            max_items: "0".into(),
            consumed_slots: "0".into(),
        };
        refresh_metadata(
            &mut provider,
            "tp:1:Name\0:Description".into(),
            "https://example.org/\0resolve".into(),
        );
        assert_eq!(provider.raw_metadata, "tp:1:Name:Description");
        assert_eq!(
            provider.resolver.as_deref(),
            Some("https://example.org/resolve")
        );
        assert!(
            !serde_json::to_string(&provider)
                .unwrap()
                .contains("\\u0000")
        );
    }

    /// Each Polygon chain walks the registry its subgraph config names
    /// (`decentraland/tpr-graph` at 53b3e06), from that config's start block.
    #[test]
    fn each_polygon_chain_walks_its_own_registry() {
        let pinned: serde_json::Value =
            serde_json::from_str(include_str!("../evm/addresses.json")).unwrap();
        let book = |net: &str, name: &str| pinned[net][name].as_str().unwrap().to_lowercase();
        assert_eq!(POLYGON.contract, book("matic", "TPRProxy"));
        assert_eq!(AMOY.contract, book("amoy", "TPRV3"));
        assert_eq!(
            (POLYGON.start_block, AMOY.start_block),
            (26_860_700, 12_126_197)
        );
        assert_eq!(
            ThirdPartyRegistryIndex::for_chain(137).unwrap().contract,
            POLYGON.contract
        );
        assert_eq!(
            ThirdPartyRegistryIndex::for_chain(80_002).unwrap().contract,
            AMOY.contract
        );
        assert!(ThirdPartyRegistryIndex::for_chain(1).is_none());
    }

    #[test]
    fn registry_approval_is_independent_of_a_merkle_root() {
        let add = log(
            Registry::ThirdPartyAdded {
                id: ID.into(),
                metadata: "tp:1:Provider:Example".into(),
                resolver: String::new(),
                approved: true,
                managers: vec![MANAGER],
                slots: U256::ZERO,
                programmatic: false,
                sender: MANAGER,
            },
            START,
            0,
        );
        let event = decode(POLYGON.contract, &add).unwrap();
        let (mut provider, _) = apply(event.id, event.change, None).unwrap().unwrap();
        assert!(provider.approved && provider.root.is_none());

        provider.approved = false;
        let review = log(
            Registry::ThirdPartyReviewed {
                id: ID.into(),
                approved: true,
                sender: MANAGER,
            },
            START,
            1,
        );
        let event = decode(POLYGON.contract, &review).unwrap();
        let (provider, _) = apply(event.id, event.change, Some(provider))
            .unwrap()
            .unwrap();
        assert!(provider.approved && provider.root.is_none());
    }

    struct RepairArchive {
        logs: Vec<RpcLog>,
        tip: u64,
        changed_tip_read: Option<usize>,
        forked_block: Option<u64>,
        tip_reads: std::sync::atomic::AtomicUsize,
    }

    fn repair_header(number: u64) -> crate::chain_index::rpc::BlockHeader {
        crate::chain_index::rpc::BlockHeader {
            number,
            hash: format!("0x{number:064x}"),
            timestamp: number as i64,
        }
    }

    #[async_trait::async_trait]
    impl LogSource for RepairArchive {
        async fn chain_id(&self) -> Result<Read<u64>, RpcError> {
            unreachable!("the writer already proved its chain")
        }

        async fn head(&self) -> Result<Read<u64>, RpcError> {
            unreachable!("repair uses the published fold")
        }

        async fn finalized(&self) -> Result<Read<BlockHeader>, RpcError> {
            unreachable!("repair checks the publication's specific header")
        }

        async fn header(&self, number: u64) -> Result<Read<BlockHeader>, RpcError> {
            let mut value = repair_header(number);
            if self.forked_block == Some(number) {
                value.hash = repair_header(number + 100).hash;
            }
            if number == self.tip
                && self.changed_tip_read
                    == Some(
                        self.tip_reads
                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                    )
            {
                value.hash = repair_header(number + 1).hash;
            }
            Ok(Read { value, requests: 1 })
        }

        async fn window(
            &self,
            _: u64,
            _: u64,
            _: &[LogGroup],
            _: &mut usize,
        ) -> Result<Window, RpcError> {
            unreachable!("repair uses the bounded archive reader")
        }

        async fn archive_window(
            &self,
            from: u64,
            to: u64,
            groups: &[LogGroup],
            _: &mut usize,
            budget: usize,
        ) -> Result<Window, RpcError> {
            assert_eq!(groups.len(), 1);
            assert_eq!(groups[0].addresses, log_group(POLYGON.contract).addresses);
            assert_eq!(groups[0].topics, log_group(POLYGON.contract).topics);
            assert!(budget >= 1);
            Ok(Window {
                logs: self
                    .logs
                    .iter()
                    .filter(|log| {
                        (from as i64..=to as i64)
                            .contains(&crate::chain_index::logs::log_position(log).0)
                    })
                    .cloned()
                    .collect(),
                reached: to,
                requests: 1,
                charge: 1,
                ..Window::default()
            })
        }

        async fn block_times(&self, _: &[RpcLog]) -> Result<Read<HashMap<i64, i64>>, RpcError> {
            unreachable!("the archived flags do not change block timestamps")
        }
    }

    #[tokio::test]
    async fn review_repair_classifies_old_rows_only_after_a_complete_canonical_read() {
        let Some(db) = OwnDb::create("third_party_review_repair").await else {
            return;
        };
        let pool = &db.pool;
        let tip = POLYGON.start_block + 3;
        let mut logs = vec![
            log(
                Registry::ThirdPartyAdded {
                    id: ID.into(),
                    metadata: "tp:1:Provider:Example".into(),
                    resolver: String::new(),
                    approved: false,
                    managers: vec![MANAGER],
                    slots: U256::ZERO,
                    programmatic: false,
                    sender: MANAGER,
                },
                START,
                0,
            ),
            log(
                Registry::ThirdPartyReviewed {
                    id: ID.into(),
                    approved: true,
                    sender: MANAGER,
                },
                START + 1,
                0,
            ),
            log(
                Registry::ThirdPartyReviewedWithRoot {
                    id: ID.into(),
                    root: B256::repeat_byte(1),
                    approved: true,
                    sender: MANAGER,
                },
                START + 2,
                0,
            ),
        ];
        for (offset, entry) in logs.iter_mut().enumerate() {
            entry.block_hash = Some(repair_header(POLYGON.start_block + offset as u64).hash);
        }
        let index = POLYGON;
        let settings = crate::market::chain_walk::IndexSettings::default();
        let owner = crate::market::chain_walk::Holdings::default()
            .owner(pool, None, &index, &settings)
            .await
            .unwrap();
        let mut tx = pool.begin().await.unwrap();
        let times = (START..=START + 2).map(|block| (block, block)).collect();
        assert_eq!(index.write(&mut tx, &logs, &times).await.unwrap(), 3);
        sqlx::query(
            "UPDATE shop.chain_cursor SET last_block=$2::bigint+2,folded_block=$2,folded_at=timezone('UTC',now())
             WHERE indexer=$1 AND network='matic'",
        ).bind(index.indexer()).bind(tip as i64).execute(&mut *tx).await.unwrap();
        let checkpoint =
            "INSERT INTO shop.chain_checkpoint(indexer,network,block_number,block_hash,block_time)
            VALUES ($1,'matic',$2,$3,$2)";
        for block in [POLYGON.start_block, POLYGON.start_block + 1, tip] {
            sqlx::query(checkpoint)
                .bind(index.indexer())
                .bind(block as i64)
                .bind(repair_header(block).hash)
                .execute(&mut *tx)
                .await
                .unwrap();
        }
        tx.commit().await.unwrap();

        let flags = || {
            sqlx::query_scalar::<_, Option<bool>>(
            "SELECT is_review FROM shop.third_party_registry_event ORDER BY block_number,log_index",
        ).fetch_all(pool)
        };
        assert_eq!(
            flags().await.unwrap(),
            [Some(false), Some(true), Some(true)]
        );
        sqlx::query(
            "UPDATE shop.third_party_registry_event SET is_review=CASE WHEN block_number<$1 THEN NULL ELSE false END",
        )
        .bind(START + 2)
        .execute(pool)
        .await
        .unwrap();
        let pending = [None, None, Some(false)];
        assert_eq!(flags().await.unwrap(), pending);

        let mut settings = Settings::for_tests();
        settings.market.indexes.third_party_registry_enabled = true;
        let state = Arc::new(MarketplaceState::new(
            pool.clone(),
            crate::http::Outbound::for_tests(),
            settings,
        ));
        let path = format!("/lambdas/third-party-integrations/providers/{ID}");
        let current_provider = get(&state, &path).await;
        assert_eq!(current_provider.0, StatusCode::OK);

        let archive = |logs, changed_tip_read| RepairArchive {
            logs,
            tip,
            changed_tip_read,
            forked_block: None,
            tip_reads: 0.into(),
        };
        let mut wrong_branch = logs.clone();
        wrong_branch[1].block_hash = Some(repair_header(tip + 1).hash);
        for (source, expected) in [
            (
                archive(vec![logs[0].clone(), logs[2].clone()], None),
                "archive omitted an indexed event",
            ),
            (
                archive(wrong_branch, None),
                "log was not on the canonical branch",
            ),
            (archive(logs.clone(), Some(0)), "anchor changed"),
            (archive(logs.clone(), Some(1)), "anchor changed"),
        ] {
            let error = index
                .after_publish(pool, &source, &owner, 10, 10)
                .await
                .unwrap_err();
            assert!(error.to_string().contains(expected), "{error:#}");
            assert_eq!(flags().await.unwrap(), pending);
        }

        let mut other_branch = logs.clone();
        other_branch[1] = log(
            Registry::ThirdPartyItemSlotsBought {
                id: ID.into(),
                price: U256::ZERO,
                slots: U256::ZERO,
                sender: MANAGER,
            },
            START + 1,
            0,
        );
        other_branch[1].block_hash = Some(repair_header(POLYGON.start_block + 101).hash);
        let forked_source = RepairArchive {
            forked_block: Some(POLYGON.start_block + 1),
            ..archive(other_branch, None)
        };
        let error = index
            .after_publish(pool, &forked_source, &owner, 10, 10)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("no matching published checkpoint"),
            "{error:#}"
        );
        assert_eq!(flags().await.unwrap(), pending);

        let source = archive(logs, None);
        sqlx::query("DELETE FROM shop.chain_checkpoint WHERE indexer=$1 AND network='matic' AND block_number=$2")
            .bind(index.indexer()).bind(START + 1).execute(pool).await.unwrap();
        assert_eq!(
            index
                .after_publish(pool, &source, &owner, 10, 10)
                .await
                .unwrap(),
            4
        );
        assert_eq!(flags().await.unwrap(), [Some(false), None, Some(false)]);
        let request_count = source.tip_reads.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            index
                .after_publish(pool, &source, &owner, 10, 10)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            source.tip_reads.load(std::sync::atomic::Ordering::Relaxed),
            request_count
        );
        assert_eq!(flags().await.unwrap(), [Some(false), None, Some(false)]);

        sqlx::query(checkpoint)
            .bind(index.indexer())
            .bind(START + 1)
            .bind(repair_header(POLYGON.start_block + 1).hash)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE shop.third_party_registry_event SET is_review=NULL WHERE block_number=$1",
        )
        .bind(START)
        .execute(pool)
        .await
        .unwrap();
        assert_eq!(
            index
                .after_publish(pool, &source, &owner, 10, 4)
                .await
                .unwrap(),
            4
        );
        assert_eq!(flags().await.unwrap(), [Some(false), None, Some(false)]);
        let new_owner = crate::market::chain_walk::Holdings::default()
            .owner(
                pool,
                None,
                &index,
                &crate::market::chain_walk::IndexSettings::default(),
            )
            .await
            .unwrap();
        let error = index
            .after_publish(pool, &source, &owner, 10, 10)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("another job took it"),
            "{error:#}"
        );
        assert_eq!(flags().await.unwrap(), [Some(false), None, Some(false)]);
        index
            .after_publish(pool, &source, &new_owner, 10, 10)
            .await
            .unwrap();
        assert_eq!(
            flags().await.unwrap(),
            [Some(false), Some(true), Some(false)]
        );
        assert_eq!(get(&state, &path).await, current_provider);
        db.drop().await;
    }

    async fn assert_registry_unavailable(state: &SharedState, path: &str, message: &str) {
        let response = request(state, path).await;
        assert_eq!(
            response.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "{message}"
        );
        assert_eq!(response.headers()[header::RETRY_AFTER], "60");
        let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({
                "error": "Service Unavailable",
                "message": message,
                "source": "third-party-registry-index",
                "configure": "MARKETPLACE_THIRD_PARTY_REGISTRY_INDEX_ENABLED",
            })
        );
    }

    #[tokio::test]
    async fn integrations_distinguish_disabled_from_published_empty() {
        let Some(db) = OwnDb::create("third_party_integrations").await else {
            return;
        };
        sqlx::query(
            "INSERT INTO shop.chain_cursor
             (indexer, network, chain_id, start_block, last_block, full_history, folded_block, folded_at)
             VALUES ($1, 'matic', 137, $2, $2, true, $2, timezone('UTC', now()))",
        )
        .bind(INDEXER_THIRD_PARTY_REGISTRY)
        .bind(START)
        .execute(&db.pool)
        .await
        .unwrap();
        let settings = Settings::for_tests();
        let disabled = Arc::new(MarketplaceState::new(
            db.pool.clone(),
            crate::http::Outbound::for_tests(),
            settings.clone(),
        ));
        for path in [
            INTEGRATIONS,
            "/lambdas/third-party-integrations/providers/missing",
        ] {
            assert_registry_unavailable(
                &disabled,
                path,
                "The third-party registry index is disabled",
            )
            .await;
        }

        let mut settings = settings;
        settings.market.indexes.third_party_registry_enabled = true;
        let enabled = Arc::new(MarketplaceState::new(
            db.pool.clone(),
            crate::http::Outbound::for_tests(),
            settings,
        ));
        assert_eq!(
            get(&enabled, INTEGRATIONS).await,
            (StatusCode::OK, json!({"data": []}))
        );
        db.drop().await;
    }

    /// Every registry route reads the index of the node's Polygon chain, so
    /// an Amoy publication answers them all, and a node indexing another
    /// chain reads none of it.
    #[tokio::test]
    async fn an_amoy_publication_answers_every_registry_route() {
        let Some(db) = OwnDb::create("third_party_registry_amoy").await else {
            return;
        };
        let pool = &db.pool;
        let start = AMOY.start_block as i64;
        let amoy_id = "urn:decentraland:amoy:collections-linked-wearables:test";
        let mut added = log(
            Registry::ThirdPartyAdded {
                id: amoy_id.into(),
                metadata: "tp:1:Amoy provider:On Amoy:AMOY-0xAbC".into(),
                resolver: "https://example.org/resolve".into(),
                approved: true,
                managers: vec![MANAGER],
                slots: U256::from(5),
                programmatic: false,
                sender: MANAGER,
            },
            start,
            0,
        );
        added.address = AMOY.contract.into();
        let mut tx = pool.begin().await.unwrap();
        assert_eq!(
            AMOY.write(&mut tx, &[added], &HashMap::from([(start, 1234)]))
                .await
                .unwrap(),
            1
        );
        sqlx::query(
            "INSERT INTO shop.chain_cursor
             (indexer, network, chain_id, start_block, last_block, full_history, folded_block, folded_at)
             VALUES ($1, 'matic', $2, $3, $3, true, $3, timezone('UTC', now()))",
        )
        .bind(INDEXER_THIRD_PARTY_REGISTRY)
        .bind(AMOY.chain)
        .bind(start)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let mut settings = Settings::for_tests();
        settings.eth_network = "ethereum-sepolia".into();
        settings.market.indexes.third_party_registry_enabled = true;
        settings.market.indexes.chain_id_matic = AMOY.chain;
        let amoy = Arc::new(MarketplaceState::new(
            pool.clone(),
            crate::http::Outbound::for_tests(),
            settings.clone(),
        ));
        assert_eq!(
            get(&amoy, INTEGRATIONS).await,
            (
                StatusCode::OK,
                json!({"data": [
                    {"name": "Amoy provider", "description": "On Amoy", "urn": amoy_id}
                ]})
            )
        );
        let path = format!("/lambdas/third-party-integrations/providers/{amoy_id}");
        assert_eq!(
            get(&amoy, &path).await,
            (
                StatusCode::OK,
                json!({
                    "id": amoy_id, "name": "Amoy provider", "description": "On Amoy",
                    "managers": [format!("{MANAGER:#x}")], "isApproved": true,
                    "isProgrammatic": false, "maxItems": "5", "consumedSlots": "0",
                    "availableSlots": "5",
                })
            )
        );
        let managers = format!("/lambdas/third-party-integrations/managers/{MANAGER:#x}");
        let (status, managed) = get(&amoy, &managers).await;
        assert_eq!(status, StatusCode::OK, "{managed}");
        assert_eq!(managed.as_array().unwrap().len(), 1, "{managed}");
        assert_eq!(managed[0]["id"], amoy_id);
        assert_eq!(
            third_party_index::receipts(pool, AMOY.chain, amoy_id, "0x00")
                .await
                .unwrap(),
            Some(vec![])
        );

        settings.eth_network = "mainnet".into();
        settings.market.indexes.chain_id_matic = POLYGON.chain;
        let on_mainnet = Arc::new(MarketplaceState::new(
            pool.clone(),
            crate::http::Outbound::for_tests(),
            settings,
        ));
        for route in [INTEGRATIONS, path.as_str(), managers.as_str()] {
            assert_registry_unavailable(
                &on_mainnet,
                route,
                "The third-party registry index has no current publication",
            )
            .await;
        }
        drop(amoy);
        drop(on_mainnet);
        db.drop().await;
    }

    #[tokio::test]
    async fn registry_routes_fail_closed_on_a_query_error() {
        let Some(db) = OwnDb::create("third_party_query_error").await else {
            return;
        };
        let mut settings = Settings::for_tests();
        settings.market.indexes.third_party_registry_enabled = true;
        let state = Arc::new(MarketplaceState::new(
            db.pool.clone(),
            crate::http::Outbound::for_tests(),
            settings,
        ));
        sqlx::query(
            "ALTER TABLE shop.third_party_registry_event RENAME TO registry_event_unavailable",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        for path in [
            INTEGRATIONS,
            "/lambdas/third-party-integrations/providers/missing",
            &format!("/lambdas/third-party-integrations/managers/{MANAGER:#x}"),
        ] {
            assert_registry_unavailable(&state, path, "Cannot read the third-party registry index")
                .await;
        }
        let (status, body) = get(
            &state,
            &format!("/lambdas/users/{MANAGER:#x}/third-party-wearables"),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_GATEWAY,
            "an unreadable registry is lamb2's fetcher error, never an empty list: {body}"
        );
        assert_eq!(body["error"], FETCHER_ERROR);
        db.drop().await;
    }

    #[tokio::test]
    async fn provider_publication_is_versioned_and_rewindable() {
        let Some(db) = OwnDb::create("third_party_registry").await else {
            return;
        };
        let pool = &db.pool;
        let mut settings = Settings::for_tests();
        settings.market.indexes.third_party_registry_enabled = true;
        let state = Arc::new(MarketplaceState::new(
            pool.clone(),
            crate::http::Outbound::for_tests(),
            settings,
        ));
        let path = format!("/lambdas/third-party-integrations/providers/{ID}");
        let manager = format!("{MANAGER:#x}");
        let managers_path = format!(
            "/lambdas/third-party-integrations/managers/0x{}",
            manager[2..].to_ascii_uppercase()
        );
        for path in [INTEGRATIONS, path.as_str()] {
            assert_registry_unavailable(
                &state,
                path,
                "The third-party registry index has no current publication",
            )
            .await;
        }

        let logs = [
            log(
                LegacyRegistry::ThirdPartyAdded {
                    id: LEGACY_ID.into(),
                    metadata: "tp:1:Legacy:Old:matic-0xabc".into(),
                    resolver: "ignored".into(),
                    approved: true,
                    managers: vec![MANAGER],
                    slots: U256::from(7),
                    sender: MANAGER,
                },
                START,
                0,
            ),
            log(
                Registry::ThirdPartyAdded {
                    id: ID.into(),
                    metadata: "tp:1:Provider:Example:MATIC-0xAbC;malformed;MAINNET-0xDeF".into(),
                    resolver: "https://example.org/resolve".into(),
                    approved: true,
                    managers: vec![MANAGER],
                    slots: U256::from(12),
                    programmatic: true,
                    sender: MANAGER,
                },
                START,
                1,
            ),
            log(
                Registry::ThirdPartyReviewedWithRoot {
                    id: ID.into(),
                    root: B256::repeat_byte(1),
                    approved: true,
                    sender: MANAGER,
                },
                START,
                2,
            ),
            log(
                Registry::ThirdPartyUpdated {
                    id: ID.into(),
                    metadata: "tp:1:Renamed:Changed".into(),
                    resolver: String::new(),
                    managers: vec![MANAGER, NEW_MANAGER],
                    managerValues: vec![false, true],
                    slots: U256::from(2),
                    sender: MANAGER,
                },
                START + 1,
                0,
            ),
            log(
                Registry::ThirdPartyItemSlotsBought {
                    id: ID.into(),
                    price: U256::from(20),
                    slots: U256::from(9),
                    sender: NEW_MANAGER,
                },
                START + 1,
                1,
            ),
            log(
                Registry::ItemSlotsConsumed {
                    id: ID.into(),
                    slots: U256::from(3),
                    signer: NEW_MANAGER,
                    messageHash: B256::repeat_byte(2),
                    sender: MANAGER,
                },
                START + 1,
                2,
            ),
            log(
                Registry::ThirdPartyReviewed {
                    id: ID.into(),
                    approved: false,
                    sender: MANAGER,
                },
                START + 1,
                3,
            ),
            log(
                Registry::ThirdPartyUpdated {
                    id: LEGACY_ID.into(),
                    metadata: "invalid metadata".into(),
                    resolver: String::new(),
                    managers: vec![],
                    managerValues: vec![],
                    slots: U256::ZERO,
                    sender: MANAGER,
                },
                START + 1,
                4,
            ),
        ];

        let indexer = POLYGON;
        let times = HashMap::from([(START, 1234), (START + 1, 1235)]);
        let mut tx = pool.begin().await.unwrap();
        assert_eq!(indexer.write(&mut tx, &logs, &times).await.unwrap(), 8);
        assert_eq!(indexer.write(&mut tx, &logs, &times).await.unwrap(), 0);
        sqlx::query(
            "INSERT INTO shop.chain_cursor
             (indexer, network, start_block, last_block, full_history, folded_block, folded_at, chain_id)
             VALUES ($1, 'matic', $2, $2 + 1, true, $2, timezone('UTC', now()), 137)",
        ).bind(INDEXER_THIRD_PARTY_REGISTRY).bind(START).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();

        assert_eq!(
            get(&state, &path).await,
            (
                StatusCode::OK,
                json!({
                    "id": ID, "name": "Provider", "description": "Example", "managers": [format!("{MANAGER:#x}")],
                    "isApproved": true, "isProgrammatic": true, "maxItems": "12", "consumedSlots": "0", "availableSlots": "12",
                })
            )
        );
        let mut sepolia_settings = state.settings.clone();
        sepolia_settings.eth_network = "ethereum-sepolia".into();
        assert!(!sepolia_settings.writes_catalogue());
        sepolia_settings.check_writer_pair().unwrap();
        let serving_sepolia = |settings: &Settings| {
            Arc::new(MarketplaceState::new(
                pool.clone(),
                crate::http::Outbound::for_tests(),
                settings.clone(),
            ))
        };
        sepolia_settings.market.indexes.chain_id_matic = ChainNet::Matic.chain_id();
        let on_mainnet_chain = serving_sepolia(&sepolia_settings);
        for route in [INTEGRATIONS, path.as_str()] {
            assert_registry_unavailable(
                &on_mainnet_chain,
                route,
                "The third-party registry index walks chain 137, which this node does not serve",
            )
            .await;
        }
        sepolia_settings.market.indexes.chain_id_matic = AMOY.chain;
        let on_amoy = serving_sepolia(&sepolia_settings);
        for route in [INTEGRATIONS, path.as_str()] {
            assert_registry_unavailable(
                &on_amoy,
                route,
                "The third-party registry index has no current publication",
            )
            .await;
        }
        sepolia_settings.market.indexes.third_party_registry_enabled = false;
        let switched_off = serving_sepolia(&sepolia_settings);
        for route in [INTEGRATIONS, path.as_str()] {
            assert_registry_unavailable(
                &switched_off,
                route,
                "The third-party registry index is disabled",
            )
            .await;
        }
        let approved = approved_providers(&state).await.unwrap();
        assert_eq!(approved.len(), 2);
        let mut indexing_amoy = state.settings.clone();
        indexing_amoy.market.indexes.chain_id_matic = AMOY.chain;
        assert!(
            matches!(
                approved_providers(&MarketplaceState::new(
                    pool.clone(),
                    crate::http::Outbound::for_tests(),
                    indexing_amoy,
                ))
                .await,
                Err(ReadError::OtherChain(80_002))
            ),
            "a node serving mainnet reads no registry pinned to Amoy"
        );
        assert_eq!(approved[1].id, LEGACY_ID);
        assert_eq!(approved[1].contracts.len(), 1);
        assert_eq!(
            approved[0].contracts,
            [
                TpContract {
                    network: "matic".into(),
                    address: "0xabc".into()
                },
                TpContract {
                    network: "mainnet".into(),
                    address: "0xdef".into()
                },
            ]
        );
        assert_eq!(
            get(&state, INTEGRATIONS).await.1,
            json!({
                "data": [
                    {"name": "Provider", "description": "Example", "urn": ID},
                    {"name": "Legacy", "description": "Old", "urn": LEGACY_ID},
                ],
            })
        );

        let consumed = format!("{:#x}", B256::repeat_byte(2));
        assert_eq!(
            third_party_index::receipts(pool, POLYGON.chain, ID, &consumed)
                .await
                .unwrap(),
            Some(vec![]),
            "a receipt above the published block is not read"
        );
        sqlx::query("UPDATE shop.chain_cursor SET folded_block = last_block WHERE indexer = $1")
            .bind(INDEXER_THIRD_PARTY_REGISTRY)
            .execute(pool)
            .await
            .unwrap();
        let (status, provider) = get(&state, &path).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(provider["name"], "Renamed");
        assert_eq!(provider["managers"], json!([format!("{NEW_MANAGER:#x}")]));
        assert_eq!(provider["maxItems"], "23");
        assert_eq!(provider["consumedSlots"], "3");
        assert_eq!(provider["availableSlots"], "20");
        assert_eq!(provider["isApproved"], false);
        let (status, managed) = get(&state, &managers_path).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            managed.as_array().unwrap().len(),
            1,
            "removed manager retains just the legacy provider"
        );
        assert_eq!(managed[0]["id"], LEGACY_ID);
        let approved = approved_providers(&state).await.unwrap();
        let [legacy] = approved.as_slice() else {
            panic!("the approved legacy provider remains listed");
        };
        assert_eq!(legacy.id, LEGACY_ID);
        assert_eq!(legacy.name, None);
        assert_eq!(legacy.description, None);
        assert!(legacy.contracts.is_empty());

        let uri = format!("/lambdas/users/{MANAGER:#x}/third-party-wearables/{LEGACY_ID}");
        let (status, body) = get(&state, &uri).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["elements"], json!([]));

        assert_eq!(
            get(&state, INTEGRATIONS).await.1,
            json!({"data": [{"urn": LEGACY_ID}]})
        );
        assert_eq!(
            third_party_index::receipts(pool, POLYGON.chain, ID, &consumed)
                .await
                .unwrap(),
            Some(vec![Receipt {
                hash: consumed.clone(),
                quantity: "3".into(),
                signer: format!("{NEW_MANAGER:#x}"),
                curator: format!("{MANAGER:#x}"),
            }])
        );
        assert_eq!(
            third_party_index::receipts(pool, POLYGON.chain, LEGACY_ID, &consumed)
                .await
                .unwrap(),
            Some(vec![])
        );

        let mut tx = pool.begin().await.unwrap();
        indexer.rewind(&mut tx, START).await.unwrap();
        sqlx::query(
            "UPDATE shop.chain_cursor SET folded_block = $2, last_block = $2 WHERE indexer = $1",
        )
        .bind(INDEXER_THIRD_PARTY_REGISTRY)
        .bind(START)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(get(&state, &path).await.1["availableSlots"], "12");
        assert_eq!(get(&state, &path).await.1["isApproved"], true);
        assert_eq!(
            get(
                &state,
                "/lambdas/third-party-integrations/providers/missing"
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get(
                &state,
                "/lambdas/third-party-integrations/managers/0xinvalid"
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );

        sqlx::query(
            "UPDATE shop.chain_cursor SET folded_at = timezone('UTC', now()) - interval '31 minutes' WHERE indexer = $1",
        ).bind(INDEXER_THIRD_PARTY_REGISTRY).execute(pool).await.unwrap();
        for path in [INTEGRATIONS, path.as_str()] {
            assert_registry_unavailable(
                &state,
                path,
                "The third-party registry index has no current publication",
            )
            .await;
        }
        assert_eq!(
            third_party_index::receipts(pool, POLYGON.chain, ID, &consumed)
                .await
                .unwrap(),
            None
        );
        drop(state);
        db.drop().await;
    }
}
