//! The curation committee index: the Polygon Committee contracts'
//! `MemberSet(address indexed member, bool value)` logs, kept in
//! `shop.committee_event` with the cursor advance. A wallet is a member
//! when its latest event across the chain's contracts (chain order) set it,
//! as the collections subgraph's `Account.isCommitteeMember` folds them.
//! The walk runs on the node's Polygon chain, mainnet ([`POLYGON`]) or Amoy
//! ([`AMOY`]).

use anyhow::{Context, ensure};
use sqlx::PgConnection;

use super::chain_walk::{ChainIndex, ChainNet, INDEXER_COMMITTEE, event_column};
use super::event_index::{EventIndex, EventRow, StoredEvent};

/// `keccak256("MemberSet(address,bool)")`.
pub const MEMBER_SET: &str = "0x4efc5168d98ad88d2d4784344a20876aea2fa3e8aa503b5fb3164a09019ca3d6";

pub type CommitteeIndex = EventIndex<MemberSet>;

/// Polygon mainnet's `OldCommittee` and `Committee` (`matic` in
/// `evm/addresses.json`), from the collections subgraph's
/// `config/matic.json` `startBlock_old_committee`
/// (`decentraland/collections-graph` at ab6c586).
pub const POLYGON: CommitteeIndex = CommitteeIndex::new(
    137,
    crate::chain_index::committee_index::POLYGON_CONTRACTS,
    15_202_000,
);

/// Amoy's single `Committee` (`amoy` in `evm/addresses.json`), from the same
/// subgraph's `config/amoy.json` `address_committee` and
/// `startBlock_committee` (`decentraland/collections-graph` at ab6c586).
pub const AMOY: CommitteeIndex = CommitteeIndex::new(
    80_002,
    crate::chain_index::committee_index::AMOY_CONTRACTS,
    5_706_678,
);

impl CommitteeIndex {
    /// The index of the Polygon chain `chain_id`, or `None` for a chain with
    /// no committee.
    pub fn for_chain(chain_id: i64) -> Option<Self> {
        [POLYGON, AMOY]
            .into_iter()
            .find(|i| i.chain_id() == chain_id)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct MemberSet {
    member: String,
    is_member: bool,
}

fn abi_word(value: &str) -> anyhow::Result<[u8; 32]> {
    let mut word = [0; 32];
    hex::decode_to_slice(
        value.strip_prefix("0x").context("missing ABI prefix")?,
        &mut word,
    )?;
    Ok(word)
}

impl StoredEvent for MemberSet {
    const INDEXER: &'static str = INDEXER_COMMITTEE;
    const NETWORK: ChainNet = ChainNet::Matic;
    const TOPIC: &'static str = MEMBER_SET;

    fn decode(indexed: &[String], data: &str) -> anyhow::Result<Self> {
        let [member] = indexed else {
            anyhow::bail!("invalid MemberSet topics");
        };
        let member = abi_word(member).context("invalid member topic")?;
        ensure!(member[..12] == [0; 12], "nonzero member address padding");
        let data = abi_word(data).context("invalid MemberSet value")?;
        ensure!(
            data[..31] == [0; 31] && data[31] <= 1,
            "invalid MemberSet value"
        );
        Ok(Self {
            member: alloy_primitives::hex::encode_prefixed(&member[12..]),
            is_member: data[31] == 1,
        })
    }

    async fn insert(conn: &mut PgConnection, rows: &[EventRow<Self>]) -> anyhow::Result<usize> {
        let written = sqlx::query(
            "INSERT INTO shop.committee_event (network, block_number, log_index, block_time, contract_address, member, is_member) \
             SELECT $1, b, i, t, c, m, v FROM UNNEST($2::bigint[], $3::int[], $4::bigint[], $5::text[], $6::text[], $7::bool[]) AS u(b, i, t, c, m, v) \
             ON CONFLICT (network, block_number, log_index) DO NOTHING",
        )
        .bind(Self::NETWORK.db_name())
        .bind(event_column(rows, |r| r.block))
        .bind(event_column(rows, |r| r.index))
        .bind(event_column(rows, |r| r.time))
        .bind(event_column(rows, |r| r.contract.as_str()))
        .bind(event_column(rows, |r| r.event.member.as_str()))
        .bind(event_column(rows, |r| r.event.is_member))
        .execute(conn)
        .await?
        .rows_affected();
        Ok(super::casts::to_usize(written))
    }

    async fn rewind(conn: &mut PgConnection, to: i64) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM shop.committee_event WHERE network = $1 AND block_number > $2")
            .bind(Self::NETWORK.db_name())
            .bind(to)
            .execute(conn)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::chain_index::committee_index::members;
    use crate::chain_index::rpc::RpcLog;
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
        let times = HashMap::from([(16, 321)]);
        for index in [POLYGON, AMOY] {
            for contract in index.contracts {
                let upper = contract.to_ascii_uppercase().replace("0X", "0x");
                let set = index.decode(&log(&upper, member, 1), &times).unwrap();
                assert_eq!(
                    set,
                    EventRow {
                        block: 16,
                        index: 2,
                        time: 321,
                        contract: (*contract).into(),
                        event: MemberSet {
                            member: member.into(),
                            is_member: true
                        },
                    }
                );
                assert!(
                    !index
                        .decode(&log(contract, member, 0), &times)
                        .unwrap()
                        .event
                        .is_member
                );
                assert!(index.decode(&log(contract, member, 2), &times).is_err());
            }
            let unknown = log("0x00000000000000000000000000000000000000bb", member, 1);
            assert!(index.decode(&unknown, &times).is_err());
        }
        assert!(
            AMOY.decode(&log(POLYGON.contracts[0], member, 1), &times)
                .is_err()
        );
        assert!(
            POLYGON
                .decode(&log(AMOY.contracts[0], member, 1), &times)
                .is_err()
        );
    }

    #[test]
    fn member_topics_require_a_zero_padded_abi_address() {
        let data = format!("0x{:064x}", 1);
        let address = "AbCd".repeat(10);
        let valid = format!("0x{address:0>64}");
        let decoded = MemberSet::decode(std::slice::from_ref(&valid), &data).unwrap();
        assert_eq!(
            decoded.member,
            format!("0x{}", address.to_ascii_lowercase())
        );

        for malformed in [
            // The multibyte character straddles the address boundary.
            format!("0x{}é{}", "0".repeat(23), "a".repeat(39)),
            format!("0x{:024x}{address}", 1),
            format!("0x{}g", "0".repeat(63)),
            format!("0x{}", "0".repeat(62)),
            format!("0x{}", "0".repeat(66)),
            valid[2..].to_owned(),
        ] {
            assert!(MemberSet::decode(&[malformed], &data).is_err());
        }
    }

    #[test]
    fn a_row_requires_the_signature_position_and_verified_block_time() {
        let member = "0x00000000000000000000000000000000000000aa";
        let event = log(POLYGON.contracts[0], member, 1);
        let times = HashMap::from([(16, 321)]);
        assert!(POLYGON.decode(&event, &HashMap::new()).is_err());
        for topics in [
            vec![],
            vec![MEMBER_SET.to_owned()],
            vec!["0x0000".to_owned(), event.topics[1].clone()],
            vec![
                MEMBER_SET.to_owned(),
                event.topics[1].clone(),
                "0x1".to_owned(),
            ],
        ] {
            let mut invalid = event.clone();
            invalid.topics = topics;
            assert!(POLYGON.decode(&invalid, &times).is_err());
        }
        let mut invalid = event.clone();
        invalid.log_index = "0x80000000".to_owned();
        assert!(POLYGON.decode(&invalid, &times).is_err());
        invalid = event;
        invalid.block_number = "0x8000000000000000".to_owned();
        assert!(POLYGON.decode(&invalid, &times).is_err());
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
        // A malformed second topic must leave even the first grant unwritten.
        // Retrying on the same transaction must insert all five events.
        let mut malformed = logs[1].clone();
        malformed.topics[1].replace_range(2..3, "1");
        assert!(
            POLYGON
                .write(&mut tx, &[logs[0].clone(), malformed], &times)
                .await
                .is_err()
        );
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
