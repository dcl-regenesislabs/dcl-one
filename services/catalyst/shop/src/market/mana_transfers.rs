use super::casts::{self, RowCount};
use super::event_index::{EventDeployment, EventProjection, abi_word, event_position};
use super::{
    SharedState,
    chain_walk::{self, ChainNet, INDEXER_MANA, LogGroup},
};
use crate::chain_index::rpc::RpcLog;
use alloy_primitives::{Address, U256};
use anyhow::{Context, ensure};
use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, Row};
use std::{collections::HashMap, str::FromStr};

pub const TRANSFER: &str = "0xddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef";

pub fn contract(net: ChainNet) -> String {
    format!(
        "{:#x}",
        crate::mana::venues::Book::production(|_| None)
            .chain_of_net(net)
            .expect("production network")
            .mana
    )
}

#[derive(Debug, PartialEq, Eq)]
struct Transfer {
    block: i64,
    index: i32,
    transaction: String,
    sender: String,
    recipient: String,
    amount: String,
    timestamp: i64,
}

fn decode(log: &RpcLog, emitter: &str, times: &HashMap<i64, i64>) -> anyhow::Result<Transfer> {
    ensure!(
        log.address.eq_ignore_ascii_case(emitter),
        "wrong MANA emitter"
    );
    ensure!(
        log.topics.len() == 3 && log.topics[0].eq_ignore_ascii_case(TRANSFER),
        "invalid MANA Transfer topics"
    );
    let address = |s: &str| -> anyhow::Result<String> {
        let bytes = abi_word(s).context("invalid address topic")?;
        ensure!(bytes[..12] == [0; 12], "invalid address topic");
        Ok(alloy_primitives::hex::encode_prefixed(&bytes[12..]))
    };
    let bytes = abi_word(&log.data).context("invalid MANA amount width")?;
    let transaction = log
        .transaction_hash
        .as_deref()
        .context("missing transaction hash")?;
    ensure!(
        transaction.len() == 66
            && transaction.starts_with("0x")
            && transaction[2..].bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid transaction hash"
    );
    let (block, index) = event_position(log)?;
    let timestamp = *times.get(&block).context("missing block timestamp")?;
    ensure!(timestamp >= 0, "invalid block timestamp");
    Ok(Transfer {
        block,
        index,
        transaction: transaction.to_ascii_lowercase(),
        sender: address(&log.topics[1])?,
        recipient: address(&log.topics[2])?,
        amount: U256::from_be_slice(&bytes).to_string(),
        timestamp,
    })
}

pub struct ManaTransfersIndex {
    pub net: ChainNet,
}

impl EventProjection for ManaTransfersIndex {
    const INDEXER: &'static str = INDEXER_MANA;

    fn deployment(&self) -> EventDeployment {
        EventDeployment {
            network: self.net,
            chain_id: self.net.chain_id(),
            start_block: 0,
        }
    }

    fn filter(&self) -> LogGroup {
        LogGroup {
            addresses: vec![contract(self.net)],
            topics: json!([TRANSFER]),
        }
    }

    async fn store_events(
        &self,
        conn: &mut PgConnection,
        logs: &[RpcLog],
        times: &HashMap<i64, i64>,
    ) -> anyhow::Result<usize> {
        let emitter = contract(self.net);
        let rows = logs
            .iter()
            .map(|log| decode(log, &emitter, times))
            .collect::<anyhow::Result<Vec<_>>>()?;
        let mut written = 0;
        for chunk in rows.chunks(1000) {
            written += sqlx::query("INSERT INTO shop.mana_transfer (network, block_number, log_index, transaction_hash, sender, recipient, amount, timestamp) SELECT $1,b,i,x,s,r,a::numeric,t FROM UNNEST($2::bigint[],$3::int[],$4::text[],$5::text[],$6::text[],$7::text[],$8::bigint[]) AS u(b,i,x,s,r,a,t) ON CONFLICT (network,block_number,log_index) DO NOTHING")
                .bind(self.net.db_name())
                .bind(chain_walk::event_column(chunk, |r| r.block))
                .bind(chain_walk::event_column(chunk, |r| r.index))
                .bind(chain_walk::event_column(chunk, |r| r.transaction.as_str()))
                .bind(chain_walk::event_column(chunk, |r| r.sender.as_str()))
                .bind(chain_walk::event_column(chunk, |r| r.recipient.as_str()))
                .bind(chain_walk::event_column(chunk, |r| r.amount.as_str()))
                .bind(chain_walk::event_column(chunk, |r| r.timestamp))
                .execute(&mut *conn).await?.rows_usize();
        }
        Ok(written)
    }

    async fn remove_after(&self, conn: &mut PgConnection, to: i64) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM shop.mana_transfer WHERE network = $1 AND block_number > $2")
            .bind(self.net.db_name())
            .bind(to)
            .execute(conn)
            .await?;
        Ok(())
    }
}

pub async fn status(pool: &PgPool) -> Value {
    let mut rows = Vec::new();
    for net in ChainNet::ALL {
        let c = crate::db::read_scope::named(
            "indexes.status",
            chain_walk::cursor(pool, INDEXER_MANA, net),
        )
        .await
        .ok()
        .flatten();
        rows.push(json!({ "network": net.db_name(), "ready": c.as_ref().is_some_and(|c| chain_walk::is_ready(c, chrono::Utc::now())),
            "lastBlock": c.as_ref().map(|c| c.last_block), "lastBlockTime": c.as_ref().and_then(|c| c.last_block_time),
            "divergedAt": c.as_ref().and_then(|c| c.diverged_at) }));
    }
    json!(rows)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryQuery {
    network: String,
    address: String,
    before_block: Option<i64>,
    before_log: Option<i32>,
    limit: Option<i64>,
}

pub async fn history(State(state): State<SharedState>, Query(q): Query<HistoryQuery>) -> Response {
    let Some(net) = ChainNet::parse(&q.network) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Ok(address) = Address::from_str(&q.address) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if q.before_block.is_some() != q.before_log.is_some()
        || q.before_block.is_some_and(|n| n < 0)
        || q.before_log.is_some_and(|n| n < 0)
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Ok(mut tx) = state.pool.begin().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    if sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .is_err()
    {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let cursor: Option<i64> = match sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT last_block FROM shop.chain_cursor c WHERE indexer = $1 AND network = $2 AND {}",
        chain_walk::ready_sql("c", "$3")
    )))
    .bind(INDEXER_MANA)
    .bind(net.db_name())
    .bind(chrono::Utc::now().naive_utc())
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(c) => c,
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let Some(cursor) = cursor else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error":"MANA transfer history is synchronizing"})),
        )
            .into_response();
    };
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let rows = sqlx::query("SELECT block_number, log_index, transaction_hash, sender, recipient, amount::text AS amount, timestamp FROM ((SELECT * FROM shop.mana_transfer WHERE network=$1 AND sender=$2 AND (block_number,log_index)<($3,$4) AND block_number <= $6 ORDER BY block_number DESC,log_index DESC LIMIT $5) UNION (SELECT * FROM shop.mana_transfer WHERE network=$1 AND recipient=$2 AND (block_number,log_index)<($3,$4) AND block_number <= $6 ORDER BY block_number DESC,log_index DESC LIMIT $5)) t ORDER BY block_number DESC,log_index DESC LIMIT $5")
        .bind(net.db_name()).bind(format!("{address:#x}"))
        .bind(q.before_block.unwrap_or(i64::MAX)).bind(q.before_log.unwrap_or(i32::MAX))
        .bind(limit + 1).bind(cursor).fetch_all(&mut *tx).await;
    match rows {
        Ok(rows) => {
            let more = rows.len() > casts::page(limit);
            let data: Vec<Value> = rows.iter().take(casts::page(limit)).map(|r| json!({
                "blockNumber":r.get::<i64,_>("block_number"), "logIndex":r.get::<i32,_>("log_index"),
                "transactionHash":r.get::<String,_>("transaction_hash"), "from":r.get::<String,_>("sender"),
                "to":r.get::<String,_>("recipient"), "amount":r.get::<String,_>("amount"), "timestamp":r.get::<i64,_>("timestamp")
            })).collect();
            let next = if more {
                data.last()
                    .map(|r| json!({"beforeBlock":r["blockNumber"], "beforeLog":r["logIndex"]}))
            } else {
                None
            };
            Json(json!({"network":net.db_name(), "decimals":18, "indexedThrough":cursor, "data":data, "next":next})).into_response()
        }
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_requires_the_network_contract_hash_and_verified_time() {
        let emitter = contract(ChainNet::Ethereum);
        let mut log = RpcLog {
            address: emitter.to_ascii_uppercase(),
            topics: vec![
                TRANSFER.into(),
                format!("0x{:064x}", 1),
                format!("0x{:064x}", 2),
            ],
            data: format!("0x{:064x}", U256::MAX),
            block_number: "0x2a".into(),
            log_index: "0x1".into(),
            block_timestamp: Some("0x1".into()),
            block_hash: None,
            transaction_hash: Some(format!("0x{}", "AB".repeat(32))),
        };
        let times = HashMap::from([(42, 900)]);
        let row = decode(&log, &emitter, &times).unwrap();
        assert_eq!((row.block, row.index, row.timestamp), (42, 1, 900));
        assert_eq!(row.transaction, format!("0x{}", "ab".repeat(32)));
        assert_eq!(row.amount, U256::MAX.to_string());
        assert_eq!(row.sender, format!("0x{:040x}", 1));
        assert_eq!(row.recipient, format!("0x{:040x}", 2));
        assert!(decode(&log, &contract(ChainNet::Matic), &times).is_err());
        assert!(decode(&log, &emitter, &HashMap::new()).is_err());
        assert!(decode(&log, &emitter, &HashMap::from([(42, -1)])).is_err());
        for hash in [
            None,
            Some("0x01".into()),
            Some(format!("0x{}", "zz".repeat(32))),
        ] {
            log.transaction_hash = hash;
            assert!(decode(&log, &emitter, &times).is_err());
        }
    }
}
