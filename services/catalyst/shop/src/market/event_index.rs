//! A fixed filter and a versioned event store. Readers bound their queries
//! by the published block, so publication needs no materialized fold.
//!
//! Use [`StoredEvent`] for one signature on static contracts. Implement
//! [`EventProjection`] for a custom filter, batch writer or optional repair
//! after publication. Dynamic discovery and publication gates need [`ChainIndex`].

use std::collections::HashMap;
use std::marker::PhantomData;
use std::time::Duration;

use anyhow::{Context, ensure};
use serde_json::json;
use sqlx::{PgConnection, PgPool};

use super::chain_walk::{ChainIndex, ChainNet, LogGroup, LogSource, Owner};
use crate::chain_index::rpc::{RpcLog, hex_to_i64};

/// A fixed deployment. Networks can have multiple chain IDs.
pub(super) struct EventDeployment {
    pub network: ChainNet,
    pub chain_id: i64,
    pub start_block: u64,
}

/// Each committed batch must already be readable at its own block.
/// Repairs can use spare budget after publication, never hold it back.
pub(super) trait EventProjection: Send + Sync {
    const INDEXER: &'static str;
    const IDLE_DELAY_CAP: Option<Duration> = None;

    fn deployment(&self) -> EventDeployment;
    fn filter(&self) -> LogGroup;

    /// Validate a nonempty batch and store it in the walker's transaction.
    /// Preserve the domain's ordering and return rows actually written.
    fn store_events(
        &self,
        conn: &mut PgConnection,
        logs: &[RpcLog],
        times: &HashMap<i64, i64>,
    ) -> impl Future<Output = anyhow::Result<usize>> + Send;

    /// Delete every version strictly above the retained height.
    fn remove_after(
        &self,
        conn: &mut PgConnection,
        to: i64,
    ) -> impl Future<Output = anyhow::Result<()>> + Send;

    fn repair(
        &self,
        _pool: &PgPool,
        _source: &dyn LogSource,
        _owner: &Owner,
        _window_blocks: u64,
        _remaining: usize,
    ) -> impl Future<Output = anyhow::Result<usize>> + Send {
        std::future::ready(Ok(0))
    }
}

#[async_trait::async_trait]
impl<P: EventProjection> ChainIndex for P {
    fn cursor_only_publication(&self) -> bool {
        true
    }

    fn idle_delay_cap(&self) -> Option<Duration> {
        P::IDLE_DELAY_CAP
    }

    fn indexer(&self) -> &'static str {
        P::INDEXER
    }

    fn net(&self) -> ChainNet {
        self.deployment().network
    }

    fn chain_id(&self) -> i64 {
        self.deployment().chain_id
    }

    fn start_block(&self) -> u64 {
        self.deployment().start_block
    }

    async fn groups(
        &self,
        _: &PgPool,
        _: u64,
        _: u64,
        _: (u64, i64),
    ) -> anyhow::Result<Vec<LogGroup>> {
        Ok(vec![self.filter()])
    }

    async fn write(
        &self,
        conn: &mut PgConnection,
        logs: &[RpcLog],
        times: &HashMap<i64, i64>,
    ) -> anyhow::Result<usize> {
        // The walker still advances the cursor and can publish this window.
        if logs.is_empty() {
            return Ok(0);
        }
        self.store_events(conn, logs, times).await
    }

    async fn rewind(&self, conn: &mut PgConnection, to: i64) -> anyhow::Result<()> {
        self.remove_after(conn, to).await
    }

    async fn fold(&self, _: &PgPool, _: Option<i64>, _: i64, _: &Owner) -> anyhow::Result<bool> {
        Ok(true)
    }

    async fn after_publish(
        &self,
        pool: &PgPool,
        source: &dyn LogSource,
        owner: &Owner,
        window_blocks: u64,
        remaining: usize,
    ) -> anyhow::Result<usize> {
        self.repair(pool, source, owner, window_blocks, remaining)
            .await
    }
}

/// Decode exactly one ABI word without allocating a byte vector.
pub(super) fn abi_word(value: &str) -> anyhow::Result<[u8; 32]> {
    let mut word = [0; 32];
    hex::decode_to_slice(
        value.strip_prefix("0x").context("missing ABI prefix")?,
        &mut word,
    )?;
    Ok(word)
}

pub(super) fn event_position(log: &RpcLog) -> anyhow::Result<(i64, i32)> {
    let block = hex_to_i64(&log.block_number)
        .filter(|n| *n >= 0)
        .context("invalid block")?;
    let index = hex_to_i64(&log.log_index)
        .and_then(|n| i32::try_from(n).ok())
        .filter(|n| *n >= 0)
        .context("invalid log index")?;
    Ok((block, index))
}

/// A position and its required block time, paired with the decoded payload.
#[derive(Debug, PartialEq, Eq)]
pub struct EventRow<E> {
    pub block: i64,
    pub index: i32,
    pub time: i64,
    pub contract: String,
    pub event: E,
}

/// A reader of this event must bound every query by the published cursor.
pub trait StoredEvent: Sized + Send + Sync {
    const INDEXER: &'static str;
    const NETWORK: ChainNet;
    const TOPIC: &'static str;
    const IDLE_DELAY_CAP: Option<Duration> = None;

    /// The indexed arguments exclude the signature in topic zero.
    fn decode(indexed: &[String], data: &str) -> anyhow::Result<Self>;

    /// Insert a nonempty batch in order, ignoring duplicates. Return the
    /// number of rows actually written.
    fn insert(
        conn: &mut PgConnection,
        rows: &[EventRow<Self>],
    ) -> impl Future<Output = anyhow::Result<usize>> + Send;

    /// Delete the suffix strictly above the retained block.
    fn rewind(conn: &mut PgConnection, to: i64) -> impl Future<Output = anyhow::Result<()>> + Send;
}

/// The same network may have distinct mainnet and testnet deployments.
pub struct EventIndex<E> {
    chain: i64,
    pub contracts: &'static [&'static str],
    pub start_block: u64,
    event: PhantomData<E>,
}

// Only the deployment is copied. Its event payload can own strings.
impl<E> Copy for EventIndex<E> {}
impl<E> Clone for EventIndex<E> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<E: StoredEvent> EventIndex<E> {
    pub(super) const fn new(
        chain: i64,
        contracts: &'static [&'static str],
        start_block: u64,
    ) -> Self {
        Self {
            chain,
            contracts,
            start_block,
            event: PhantomData,
        }
    }

    pub(super) fn decode(
        &self,
        log: &RpcLog,
        times: &HashMap<i64, i64>,
    ) -> anyhow::Result<EventRow<E>> {
        let contract = log.address.to_ascii_lowercase();
        ensure!(
            self.contracts.contains(&contract.as_str()),
            "{} event from an unknown emitter",
            E::INDEXER
        );
        let (signature, indexed) = log
            .topics
            .split_first()
            .context("missing event signature")?;
        ensure!(
            signature.eq_ignore_ascii_case(E::TOPIC),
            "unexpected {} event signature",
            E::INDEXER
        );
        let event = E::decode(indexed, &log.data)?;
        let (block, index) = event_position(log)?;
        let time = *times.get(&block).context("missing block timestamp")?;
        Ok(EventRow {
            block,
            index,
            time,
            contract,
            event,
        })
    }
}

impl<E: StoredEvent> EventProjection for EventIndex<E> {
    const INDEXER: &'static str = E::INDEXER;
    const IDLE_DELAY_CAP: Option<Duration> = E::IDLE_DELAY_CAP;

    fn deployment(&self) -> EventDeployment {
        EventDeployment {
            network: E::NETWORK,
            chain_id: self.chain,
            start_block: self.start_block,
        }
    }

    fn filter(&self) -> LogGroup {
        LogGroup {
            addresses: self.contracts.iter().map(|a| (*a).to_string()).collect(),
            topics: json!([E::TOPIC]),
        }
    }

    async fn store_events(
        &self,
        conn: &mut PgConnection,
        logs: &[RpcLog],
        times: &HashMap<i64, i64>,
    ) -> anyhow::Result<usize> {
        let rows = logs
            .iter()
            .map(|log| self.decode(log, times))
            .collect::<anyhow::Result<Vec<_>>>()?;
        E::insert(conn, &rows).await
    }

    async fn remove_after(&self, conn: &mut PgConnection, to: i64) -> anyhow::Result<()> {
        E::rewind(conn, to).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::{
        committee_index, mana_transfers::ManaTransfersIndex, third_party_registry,
    };

    #[test]
    fn only_committee_deployments_opt_in_to_an_idle_delay() {
        for index in [committee_index::POLYGON, committee_index::AMOY] {
            assert_eq!(index.idle_delay_cap(), Some(Duration::from_secs(15)));
        }
        for index in [third_party_registry::POLYGON, third_party_registry::AMOY] {
            assert_eq!(index.idle_delay_cap(), None);
        }
        for net in ChainNet::ALL {
            let index = ManaTransfersIndex { net };
            assert_eq!(index.idle_delay_cap(), None);
            assert_eq!(index.net(), net);
            assert_eq!(index.chain_id(), net.chain_id());
            assert_eq!(index.start_block(), 0);
        }
    }
}
