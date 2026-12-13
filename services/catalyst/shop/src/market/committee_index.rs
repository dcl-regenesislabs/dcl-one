//! The curation committee index: the Polygon Committee contracts'
//! `MemberSet(address indexed member, bool value)` logs, kept in
//! `shop.committee_event` with the cursor advance. A wallet is a member
//! when its latest event across the chain's contracts (chain order) set it,
//! as the collections subgraph's `Account.isCommitteeMember` folds them.
//! The walk runs on the node's Polygon chain, mainnet ([`POLYGON`]) or Amoy
//! ([`AMOY`]).

use std::collections::HashMap;

use anyhow::{Context, ensure};
use serde_json::json;
use sqlx::{PgConnection, PgPool};

use super::chain_walk::{self, ChainIndex, ChainNet, INDEXER_COMMITTEE, LogGroup, topic_address};
use crate::chain_index::rpc::{RpcLog, hex_to_i64};

/// `keccak256("MemberSet(address,bool)")`.
pub const MEMBER_SET: &str = "0x4efc5168d98ad88d2d4784344a20876aea2fa3e8aa503b5fb3164a09019ca3d6";

/// One Polygon chain's Committee contracts and the block a full history
/// starts at.
#[derive(Clone, Copy)]
pub struct CommitteeIndex {
    chain: i64,
    /// The contracts in deployment order, lowercased.
    pub contracts: &'static [&'static str],
    pub start_block: u64,
}

/// Polygon mainnet's `OldCommittee` and `Committee` (`matic` in
/// `evm/addresses.json`), from the collections subgraph's
/// `config/matic.json` `startBlock_old_committee`
/// (`decentraland/collections-graph` at ab6c586).
pub const POLYGON: CommitteeIndex = CommitteeIndex {
    chain: 137,
    contracts: crate::chain_index::committee_index::POLYGON_CONTRACTS,
    start_block: 15_202_000,
};

/// Amoy's single `Committee` (`amoy` in `evm/addresses.json`), from the same
/// subgraph's `config/amoy.json` `address_committee` and
/// `startBlock_committee` (`decentraland/collections-graph` at ab6c586).
pub const AMOY: CommitteeIndex = CommitteeIndex {
    chain: 80_002,
    contracts: crate::chain_index::committee_index::AMOY_CONTRACTS,
    start_block: 5_706_678,
};

impl CommitteeIndex {
    /// The index of the Polygon chain `chain_id`, or `None` for a chain with
    /// no committee.
    pub fn for_chain(chain_id: i64) -> Option<Self> {
        [POLYGON, AMOY].into_iter().find(|i| i.chain == chain_id)
    }

    fn decode(&self, log: &RpcLog) -> anyhow::Result<MemberSet> {
        let contract = log.address.to_ascii_lowercase();
        ensure!(
            self.contracts.contains(&contract.as_str()),
            "MemberSet from an unknown emitter"
        );
        ensure!(
            log.topics.len() == 2 && log.topics[0].eq_ignore_ascii_case(MEMBER_SET),
            "invalid MemberSet topics"
        );
        let member = topic_address(&log.topics[1]).context("invalid member topic")?;
        let data = hex::decode(log.data.strip_prefix("0x").context("data prefix")?)?;
        ensure!(
            data.len() == 32 && data[..31].iter().all(|b| *b == 0) && data[31] <= 1,
            "invalid MemberSet value"
        );
        let block = hex_to_i64(&log.block_number)
            .filter(|n| *n >= 0)
            .context("invalid block")?;
        let index = hex_to_i64(&log.log_index)
            .and_then(|n| i32::try_from(n).ok())
            .filter(|n| *n >= 0)
            .context("invalid log index")?;
        Ok(MemberSet {
            block,
            index,
            contract,
            member,
            is_member: data[31] == 1,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
struct MemberSet {
    block: i64,
    index: i32,
    contract: String,
    member: String,
    is_member: bool,
}

#[async_trait::async_trait]
impl ChainIndex for CommitteeIndex {
    fn indexer(&self) -> &'static str {
        INDEXER_COMMITTEE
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
        Ok(vec![LogGroup {
            addresses: self.contracts.iter().map(|a| (*a).to_string()).collect(),
            topics: json!([MEMBER_SET]),
        }])
    }
    async fn write(
        &self,
        conn: &mut PgConnection,
        logs: &[RpcLog],
        times: &HashMap<i64, i64>,
    ) -> anyhow::Result<usize> {
        let rows = logs
            .iter()
            .map(|log| self.decode(log))
            .collect::<anyhow::Result<Vec<_>>>()?;
        let time = |block: i64| {
            times
                .get(&block)
                .copied()
                .context("missing block timestamp")
        };
        let block_times = rows
            .iter()
            .map(|r| time(r.block))
            .collect::<anyhow::Result<Vec<_>>>()?;
        let written = sqlx::query(
            "INSERT INTO shop.committee_event (network, block_number, log_index, block_time, contract_address, member, is_member) \
             SELECT $1, b, i, t, c, m, v FROM UNNEST($2::bigint[], $3::int[], $4::bigint[], $5::text[], $6::text[], $7::bool[]) AS u(b, i, t, c, m, v) \
             ON CONFLICT (network, block_number, log_index) DO NOTHING",
        )
        .bind(ChainNet::Matic.db_name())
        .bind(chain_walk::event_column(&rows, |r| r.block))
        .bind(chain_walk::event_column(&rows, |r| r.index))
        .bind(block_times)
        .bind(chain_walk::event_column(&rows, |r| r.contract.as_str()))
        .bind(chain_walk::event_column(&rows, |r| r.member.as_str()))
        .bind(chain_walk::event_column(&rows, |r| r.is_member))
        .execute(conn)
        .await?
        .rows_affected();
        Ok(super::casts::to_usize(written))
    }
    async fn rewind(&self, conn: &mut PgConnection, to: i64) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM shop.committee_event WHERE network = $1 AND block_number > $2")
            .bind(ChainNet::Matic.db_name())
            .bind(to)
            .execute(conn)
            .await?;
        Ok(())
    }
    async fn fold(
        &self,
        _: &PgPool,
        _: Option<i64>,
        _: i64,
        _: &super::chain_walk::Owner,
    ) -> anyhow::Result<bool> {
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain_index::committee_index::members;
    use crate::market::tests::support::OwnDb;

    #[test]
    fn contracts_match_the_pinned_address_book() {
        let pinned: serde_json::Value =
            serde_json::from_str(include_str!("../evm/addresses.json")).unwrap();
        let book = |net: &str, name: &str| pinned[net][name].as_str().unwrap().to_lowercase();
        assert_eq!(
            POLYGON.contracts,
            [book("matic", "OldCommittee"), book("matic", "Committee")]
        );
        assert_eq!(AMOY.contracts, [book("amoy", "Committee")]);
    }

    #[test]
    fn each_polygon_chain_has_its_own_committee() {
        assert_eq!(CommitteeIndex::for_chain(137).unwrap().contracts.len(), 2);
        assert_eq!(
            CommitteeIndex::for_chain(80_002).unwrap().contracts,
            ["0x53c9c388000b6fc91b91fb466742d0e869785c3b"]
        );
        assert_eq!(
            CommitteeIndex::for_chain(80_002).unwrap().start_block,
            5_706_678
        );
        assert!(CommitteeIndex::for_chain(1).is_none());
    }

    fn log(contract: &str, member: &str, value: u8) -> RpcLog {
        at(contract, member, value, 0x10, 2)
    }

    fn at(contract: &str, member: &str, value: u8, block: u64, index: u64) -> RpcLog {
        RpcLog {
            address: contract.into(),
            topics: vec![MEMBER_SET.into(), format!("0x{:0>64}", &member[2..])],
            data: format!("0x{value:064x}"),
            block_number: format!("0x{block:x}"),
            log_index: format!("0x{index:x}"),
            block_timestamp: None,
            block_hash: None,
            transaction_hash: None,
        }
    }

    #[test]
    fn member_set_topic_is_the_event_signature() {
        assert_eq!(
            format!(
                "{:#x}",
                alloy_primitives::keccak256("MemberSet(address,bool)")
            ),
            MEMBER_SET
        );
    }

    #[test]
    fn each_chain_decodes_its_own_contracts_and_rejects_other_emitters() {
        let member = "0x00000000000000000000000000000000000000aa";
        for index in [POLYGON, AMOY] {
            for contract in index.contracts {
                let set = index
                    .decode(&log(
                        &contract.to_ascii_uppercase().replace("0X", "0x"),
                        member,
                        1,
                    ))
                    .unwrap();
                assert_eq!(
                    set,
                    MemberSet {
                        block: 16,
                        index: 2,
                        contract: (*contract).into(),
                        member: member.into(),
                        is_member: true,
                    }
                );
                assert!(!index.decode(&log(contract, member, 0)).unwrap().is_member);
                assert!(index.decode(&log(contract, member, 2)).is_err());
            }
            assert!(
                index
                    .decode(&log(
                        "0x00000000000000000000000000000000000000bb",
                        member,
                        1
                    ))
                    .is_err()
            );
        }
        assert!(AMOY.decode(&log(POLYGON.contracts[0], member, 1)).is_err());
        assert!(POLYGON.decode(&log(AMOY.contracts[0], member, 1)).is_err());
    }

    /// The shared reader folds what the walk wrote, at the published block
    /// of the cursor on the chain it is asked for: a wallet the newest
    /// `MemberSet` at or before that block set, across both contracts.
    #[tokio::test]
    async fn the_reader_folds_the_walk_at_the_published_block_of_its_chain() {
        let Some(db) = OwnDb::create("committee_index_reader").await else {
            return;
        };
        let (kept, unset, late) = (
            "0x00000000000000000000000000000000000000aa",
            "0x00000000000000000000000000000000000000bb",
            "0x00000000000000000000000000000000000000cc",
        );
        let logs = [
            at(POLYGON.contracts[0], kept, 1, 100, 0),
            at(POLYGON.contracts[0], unset, 1, 100, 1),
            at(POLYGON.contracts[1], unset, 0, 101, 0),
            at(POLYGON.contracts[1], kept, 1, 101, 1),
            at(POLYGON.contracts[1], late, 1, 103, 0),
        ];
        let times = HashMap::from([(100, 1), (101, 2), (103, 3)]);
        let mut tx = db.pool.begin().await.unwrap();
        assert_eq!(POLYGON.write(&mut tx, &logs, &times).await.unwrap(), 5);
        tx.commit().await.unwrap();

        assert_eq!(
            members(&db.pool, 137).await.unwrap(),
            None,
            "no publication, no committee"
        );
        sqlx::query(
            "INSERT INTO shop.chain_cursor
             (indexer, network, chain_id, start_block, last_block, full_history, folded_block, folded_at)
             VALUES ($1, 'matic', 137, 1, 102, true, 102, timezone('UTC', now()))",
        )
        .bind(INDEXER_COMMITTEE)
        .execute(&db.pool)
        .await
        .unwrap();
        assert_eq!(
            members(&db.pool, 137).await.unwrap(),
            Some(vec![kept.to_owned()]),
            "the latest MemberSet at the published block decides"
        );
        assert_eq!(
            members(&db.pool, 80_002).await.unwrap(),
            None,
            "the cursor of another chain is not this chain's publication"
        );
        sqlx::query("UPDATE shop.chain_cursor SET folded_at = timezone('UTC', now()) - interval '31 minutes' WHERE indexer = $1")
            .bind(INDEXER_COMMITTEE)
            .execute(&db.pool)
            .await
            .unwrap();
        assert_eq!(
            members(&db.pool, 137).await.unwrap(),
            None,
            "a stale publication is no publication"
        );
        db.drop().await;
    }

    /// Rows of another chain's committee contract, left behind by an earlier
    /// walk whose cursor was deleted, are not this chain's members: the fold
    /// reads only the contracts of the chain it is asked for, even where the
    /// publication's block covers them.
    #[tokio::test]
    async fn a_mainnet_row_left_behind_is_not_an_amoy_member() {
        let Some(db) = OwnDb::create("committee_index_other_contract").await else {
            return;
        };
        let (mainnet_only, amoy_member) = (
            "0x00000000000000000000000000000000000000aa",
            "0x00000000000000000000000000000000000000bb",
        );
        let mut tx = db.pool.begin().await.unwrap();
        assert_eq!(
            POLYGON
                .write(
                    &mut tx,
                    &[at(POLYGON.contracts[0], mainnet_only, 1, 100, 0)],
                    &HashMap::from([(100, 1)]),
                )
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            AMOY.write(
                &mut tx,
                &[at(AMOY.contracts[0], amoy_member, 1, 101, 0)],
                &HashMap::from([(101, 2)]),
            )
            .await
            .unwrap(),
            1
        );
        sqlx::query(
            "INSERT INTO shop.chain_cursor
             (indexer, network, chain_id, start_block, last_block, full_history, folded_block, folded_at)
             VALUES ($1, 'matic', 80002, 1, 102, true, 102, timezone('UTC', now()))",
        )
        .bind(INDEXER_COMMITTEE)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        assert_eq!(
            members(&db.pool, 80_002).await.unwrap(),
            Some(vec![amoy_member.to_owned()]),
            "the mainnet contract's row is past the published block and still not a member"
        );
        db.drop().await;
    }

    /// Two `MemberSet` events for one wallet in one block: the log index
    /// decides, not the order the walk read them or the emitting contract.
    #[tokio::test]
    async fn the_last_event_of_a_block_decides_a_wallets_membership() {
        let Some(db) = OwnDb::create("committee_index_one_block").await else {
            return;
        };
        let (set_last, unset_last) = (
            "0x00000000000000000000000000000000000000aa",
            "0x00000000000000000000000000000000000000bb",
        );
        let logs = [
            at(POLYGON.contracts[1], set_last, 1, 200, 3),
            at(POLYGON.contracts[0], set_last, 0, 200, 1),
            at(POLYGON.contracts[0], unset_last, 1, 200, 0),
            at(POLYGON.contracts[1], unset_last, 0, 200, 2),
        ];
        let mut tx = db.pool.begin().await.unwrap();
        assert_eq!(
            POLYGON
                .write(&mut tx, &logs, &HashMap::from([(200, 1)]))
                .await
                .unwrap(),
            4
        );
        sqlx::query(
            "INSERT INTO shop.chain_cursor
             (indexer, network, chain_id, start_block, last_block, full_history, folded_block, folded_at)
             VALUES ($1, 'matic', 137, 1, 200, true, 200, timezone('UTC', now()))",
        )
        .bind(INDEXER_COMMITTEE)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        assert_eq!(
            members(&db.pool, 137).await.unwrap(),
            Some(vec![set_last.to_owned()]),
            "the wallet's highest log index in the block decides"
        );
        db.drop().await;
    }
}
