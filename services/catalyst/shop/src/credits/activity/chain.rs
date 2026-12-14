//! Read only the interval between a durable activation fence and the
//! lesser of finalized chain height and the relevant owned publication.
//! The sale fold deliberately omits mixed-catalogue swaps. A second reader
//! examines both sides of each traded log before merging receipt anchors.
use super::super::usage;
use super::{Event, Settings, admit, alerts};
use crate::chain_index::rpc::{Rpc, RpcLog, hex_to_i64};
use crate::market::{
    chain_walk::{self, ChainNet},
    listings,
    nft_index::deployments::Deployments,
    sale_fold, trade_events,
};
use alloy_primitives::{U256, keccak256};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, FromRow, serde::Serialize, serde::Deserialize)]
pub(super) struct Fact {
    block_number: i64,
    log_index: i32,
    tx_hash: String,
    block_time: i64,
    kind: String,
    venue: String,
    facts: Value,
}

fn anchor(net: ChainNet, f: &Fact, logs: &[RpcLog]) -> Result<usize> {
    let pos = logs
        .iter()
        .position(|l| hex_to_i64(&l.log_index) == Some(f.log_index.into()))
        .context("missing receipt log")?;
    let log = &logs[pos];
    ensure!(
        log.address.eq_ignore_ascii_case(&f.venue),
        "unexpected emitter"
    );
    if f.kind == "collection" {
        ensure!(log.topics.first().is_some_and(|t|t.eq_ignore_ascii_case(&format!("{:#x}",keccak256("Complete()")))),"unexpected collection event");
    } else {
        ensure!(
            sale_fold::venue_event(net, log) == Some(&f.kind),
            "unexpected sale event"
        );
    }
    Ok(pos)
}

fn receipt(value: &Value, hash: &str, number: i64, block: &str) -> Result<Vec<RpcLog>> {
    let equal = |field: &str, expected: &str| {
        value[field]
            .as_str()
            .is_some_and(|x| x.eq_ignore_ascii_case(expected))
    };
    ensure!(
        value["status"] == "0x1"
            && equal("blockHash", block)
            && equal("transactionHash", hash)
            && value["blockNumber"].as_str().and_then(hex_to_i64) == Some(number),
        "unconfirmed activity"
    );
    let logs: Vec<RpcLog> = serde_json::from_value(value["logs"].clone())?;
    let mut previous = None;
    for l in &logs {
        let index = hex_to_i64(&l.log_index).context("invalid receipt index")?;
        ensure!(
            previous.is_none_or(|p| p < index)
                && hex_to_i64(&l.block_number) == Some(number)
                && l.transaction_hash
                    .as_deref()
                    .is_some_and(|h| h.eq_ignore_ascii_case(hash))
                && l.block_hash
                    .as_deref()
                    .is_some_and(|h| h.eq_ignore_ascii_case(block)),
            "inconsistent receipt"
        );
        previous = Some(index);
    }
    Ok(logs)
}

fn fixed(net: ChainNet, address: &str) -> Option<&'static str> {
    if net != ChainNet::Ethereum {
        return None;
    }
    if Deployments::mainnet(net).registrar() == Some(address) {
        return Some("NAME");
    }
    if matches!(
        address,
        crate::land_authz::LAND_REGISTRY_MAINNET | crate::land_authz::ESTATE_REGISTRY_MAINNET
    ) {
        return Some("LAND");
    }
    None
}

fn qualifying_assets(net: ChainNet, assets: &Value, covered: &HashSet<String>) -> Vec<Value> {
    let mut lines = Vec::new();
    for (side, other) in [("sent", "received"), ("received", "sent")] {
        let legs = |k: &str| assets[k].as_array().map(Vec::as_slice).unwrap_or_default();
        if !legs(other).iter().any(|a| match a["assetType"].as_str() {
            Some("1" | "2") => a["value"]
                .as_str()
                .and_then(|v| v.parse::<U256>().ok())
                .is_some_and(|n| !n.is_zero()),
            Some("3" | "4") => true,
            _ => false,
        }) {
            continue;
        }
        for a in legs(side) {
            let Some(contract) = a["contractAddress"].as_str() else {
                continue;
            };
            if !matches!(a["assetType"].as_str(), Some("3" | "4"))
                || (fixed(net, contract).is_none() && !covered.contains(contract))
            {
                continue;
            }
            let mut line =
                json!({"contract":contract,"label":fixed(net,contract).unwrap_or("Item")});
            line[if a["assetType"] == "3" {
                "token"
            } else {
                "item"
            }] = a["value"].clone();
            lines.push(line);
        }
    }
    lines
}

async fn raw_lines(pool: &mut sqlx::PgConnection, net: ChainNet, f: &Fact) -> Result<Vec<Value>> {
    let assets = &f.facts["raw"];
    let contracts: Vec<_> = ["sent", "received"]
        .into_iter()
        .flat_map(|k| assets[k].as_array().into_iter().flatten())
        .filter_map(|a| a["contractAddress"].as_str())
        .collect();
    let covered=sqlx::query_scalar::<_,String>("SELECT contract_address FROM shop.nft_contract WHERE network=$1 AND contract_address=ANY($2)
        AND coalesce(backfill_from_block,walked_from_block)<=$3")
        .bind(net.db_name()).bind(contracts).bind(f.block_number).fetch_all(pool).await?;
    Ok(qualifying_assets(
        net,
        assets,
        &covered.into_iter().collect(),
    ))
}

fn label_lines(net: ChainNet, f: &mut Fact) {
    if f.kind == "name_fee" {
        f.facts["lines"] = json!([{"label":"NAME","name":f.facts["name"]}]);
    }
    for line in f.facts["lines"].as_array_mut().into_iter().flatten() {
        let label = fixed(net, line["contract"].as_str().unwrap_or_default())
            .unwrap_or_else(|| match line["category"].as_str() {
                Some("wearable") => "Wearable",
                Some("emote") => "Emote",
                Some("estate" | "parcel") => "LAND",
                Some("ens") => "NAME",
                _ => line["label"].as_str().unwrap_or("Item"),
            })
            .to_owned();
        line["label"] = json!(label);
        if line["name"].as_str().is_none_or(str::is_empty) {
            let token = line["token"]
                .as_str()
                .or_else(|| line["item"].as_str())
                .unwrap_or("");
            let name = if label == "LAND"
                && line["contract"] == crate::land_authz::LAND_REGISTRY_MAINNET
            {
                token
                    .parse::<U256>()
                    .map(|n| {
                        format!(
                            "Parcel ({}, {})",
                            (n >> 128usize).to::<u128>().cast_signed(),
                            n.wrapping_to::<u128>().cast_signed()
                        )
                    })
                    .unwrap_or_else(|_| "Parcel".into())
            } else if label == "LAND" {
                format!("Estate #{token}")
            } else if token.is_empty() {
                label
            } else {
                format!("{label} #{token}")
            };
            line["name"] = json!(name);
        }
    }
}

// CreditsUsed contains the MANA transferred and the manager's coverage.
// Each CreditUsed salt is separate evidence of the actual Credits debit.
fn split(log: &RpcLog, manager: &str) -> Option<(String, U256, U256)> {
    if !log.address.eq_ignore_ascii_case(manager)
        || log.topics.len() != 2
        || !log.topics[0].eq_ignore_ascii_case(&format!(
            "{:#x}",
            keccak256("CreditsUsed(address,uint256,uint256)")
        ))
    {
        return None;
    }
    let word = log.topics[1].strip_prefix("0x")?;
    if word.len() != 64 || !word.starts_with("000000000000000000000000") {
        return None;
    }
    let buyer = usage::normalize_address(&format!("0x{}", &word[24..]))?;
    let bytes = alloy_primitives::hex::decode(log.data.strip_prefix("0x")?).ok()?;
    if bytes.len() != 64 {
        return None;
    }
    let transferred = U256::from_be_slice(&bytes[..32]);
    let coverage = U256::from_be_slice(&bytes[32..]);
    Some((buyer, coverage, transferred.saturating_sub(coverage)))
}

fn funding(s: &Settings, net: ChainNet, f: &mut Fact, logs: &[RpcLog]) {
    let d = &mut f.facts;
    d["method"] = json!("unknown");
    d["payment"] = json!("Payment details unavailable");
    let manager = s.manager.as_deref().unwrap_or_default();
    if manager.is_empty() && net == ChainNet::Matic {
        return;
    }
    let in_manager = logs.iter().any(|l| l.address.eq_ignore_ascii_case(manager));
    let payer = d["payer"].as_str().and_then(usage::normalize_address);
    let Some(mana) = listings::mana_token(net.chain_id()) else {
        return;
    };
    let gross = d["gross"].as_str().and_then(|v| v.parse::<U256>().ok());
    if in_manager {
        if net != ChainNet::Matic || d["settled"] != true || d["broker"] == true {
            return;
        }
        // Never reuse a receipt-wide sum across two purchases.
        if logs
            .iter()
            .filter(|l| sale_fold::venue_event(net, l).is_some())
            .count()
            != 1
            || f.kind == "name_fee"
            || d["currency"] != mana
        {
            return;
        }
        let mut payments = logs.iter().filter_map(|l| split(l, manager));
        let Some((buyer, coverage, topup)) = payments.next() else {
            return;
        };
        if payments.next().is_some() || coverage.is_zero() || coverage.checked_add(topup) != gross {
            return;
        }
        let salts: Vec<_> = logs
            .iter()
            .filter(|l| l.address.eq_ignore_ascii_case(manager))
            .filter_map(|l| usage::decode_log(l).ok())
            .filter(|u| u.sender == buyer)
            .map(|u| u.salt)
            .collect();
        if salts.is_empty() {
            return;
        }
        let pegged = ["sent", "received"].into_iter().any(|side| {
            d["raw"][side]
                .as_array()
                .is_some_and(|legs| legs.iter().any(|a| a["assetType"] == "2"))
        });
        let split_allowed = !pegged
            && d["primary"] == true
            && d["lines"].as_array().is_some_and(|l| {
                l.len() == 1 && matches!(l[0]["label"].as_str(), Some("Wearable" | "Emote"))
            });
        if !topup.is_zero() && !split_allowed {
            return;
        }
        d["funding"] = json!({"manager":manager,"buyer":buyer,"salts":salts,"topup":topup.to_string(),"coverage":coverage.to_string()});
        return;
    }
    if f.kind == "trade" && d["paymentLeg"] != true && d["raw"].is_object() {
        let barter = ["sent", "received"].into_iter().all(|side| {
            d["raw"][side].as_array().is_some_and(|a| {
                a.iter()
                    .any(|v| matches!(v["assetType"].as_str(), Some("3" | "4")))
            })
        });
        if barter {
            d["payment"] = json!("Asset exchange");
            d["method"] = json!("other")
        }
    }
    let Some(payer) = payer else { return };
    if d["settled"] != true
        || d["broker"] == true
        || (f.kind == "name_fee" && (d["direct"] != true || d["caller"] != payer))
    {
        return;
    }
    let Some(gross) = gross.filter(|v| !v.is_zero()) else {
        return;
    };
    if d["currency"] == mana {
        d["method"] = json!("MANA");
        d["payment"] = json!(format!("{} MANA", alerts::mana(&gross.to_string())));
    } else if let Some(currency) = d["currency"].as_str().and_then(usage::normalize_address) {
        d["payment"] = json!(format!(
            "{gross} base units of {}…{}",
            &currency[..6],
            &currency[38..]
        ));
        d["method"] = json!("other");
    }
    d["address"] = json!(payer);
}

async fn enrich(
    pool: &PgPool,
    f: &mut Fact,
    net: ChainNet,
    s: &Settings,
    rpc: &Rpc<'_>,
) -> Result<String> {
    let number = u64::try_from(f.block_number)?;
    if f.kind == "collection" {
        let (logs, _, _) = rpc
            .get_logs_matching(
                number,
                number,
                &json!(f.venue),
                &json!([format!("{:#x}", keccak256("Complete()"))]),
            )
            .await?;
        f.tx_hash = logs
            .into_iter()
            .find(|l| hex_to_i64(&l.log_index) == Some(f.log_index.into()))
            .and_then(|l| l.transaction_hash)
            .context("missing completion hash")?;
    }
    let header = rpc.block_header(number).await?;
    let reply = rpc
        .call("eth_getTransactionReceipt", json!([f.tx_hash]))
        .await?;
    let logs = receipt(&reply["result"], &f.tx_hash, f.block_number, &header.hash)?;
    let pos = anchor(net, f, &logs)?;
    f.facts["hash"] = json!(f.tx_hash);
    f.facts["blockHash"] = json!(header.hash);
    f.facts["block"] = json!(f.block_number);
    f.facts["index"] = json!(f.log_index);
    f.facts["network"] = json!(net.db_name());
    f.facts["venue"] = json!(f.kind);
    let chain = net.chain_id();
    if f.kind == "collection" {
        return Ok(format!("collection:{chain}:{}", f.venue));
    }
    if f.kind == "trade" {
        let decoded = trade_events::decode_log(&logs[pos], f.block_time)?
            .context("missing Traded evidence")?;
        ensure!(
            decoded.assets.as_ref() == Some(&f.facts["raw"]),
            "trade changed during scan"
        );
        if f.facts["lines"].as_array().is_none_or(Vec::is_empty) {
            f.facts["lines"] = json!(raw_lines(&mut *pool.acquire().await?, net, f).await?);
        }
    }
    label_lines(net, f);
    f.facts["surface"] = json!(if f.kind == "name_fee" {
        "Registration"
    } else if f.facts["primary"] == true || f.kind == "store" {
        "Primary sale"
    } else {
        "Resale"
    });
    let payer = f.facts["payer"].as_str();
    f.facts["direct"] = json!(payer.is_some() && payer == reply["result"]["from"].as_str());
    f.facts["paymentLeg"] = f.facts["payment"].take();
    funding(s, net, f, &logs);
    f.facts
        .as_object_mut()
        .context("missing sale facts")?
        .remove("raw");
    Ok(format!("sale:{chain}:{}:{pos}", f.tx_hash))
}

async fn heights(
    tx: &mut sqlx::PgConnection,
    net: ChainNet,
) -> Result<(Option<i64>, Option<i64>, Option<i64>, Option<uuid::Uuid>)> {
    let now = Utc::now();
    let sale = sale_fold::published(&mut *tx, net, now).await?;
    let generation = sale.map(|p| p.generation);
    let sale = sale.map(|p| p.through);
    let raw = chain_walk::cursor(&mut *tx, chain_walk::INDEXER_TRADE_EVENTS, net)
        .await?
        .and_then(|c| chain_walk::fresh_fold_on(&c, net.chain_id(), now));
    let collection = chain_walk::cursor(&mut *tx, chain_walk::INDEXER_COLLECTIONS, net)
        .await?
        .and_then(|c| chain_walk::fresh_fold_on(&c, net.chain_id(), now));
    let owned=sqlx::query_scalar::<_,Option<i64>>("SELECT projected_through FROM shop.collection_projection WHERE network=$1 AND owned_at IS NOT NULL AND pending=0")
        .bind(net.db_name()).fetch_optional(&mut *tx).await?.flatten();
    Ok((
        sale,
        raw,
        collection.filter(|&h| Some(h) == owned),
        generation,
    ))
}

const RAW:&str="SELECT block_number,log_index,tx_hash,block_time,'trade'::text kind,marketplace_address::text venue,jsonb_build_object('raw',assets) facts
 FROM shop.trade_event WHERE network=$1 AND block_number>$2 AND block_number<=$3 AND kind='traded' AND marketplace_address=ANY($4)
 ORDER BY block_number,log_index";

pub(super) async fn rows(
    pool: &mut sqlx::PgConnection,
    net: ChainNet,
    from: i64,
    to: i64,
    lane: &str,
) -> Result<Vec<Fact>> {
    if lane == "raw" {
        let addresses = trade_events::marketplaces(net)
            .iter()
            .map(|d| d.0)
            .collect::<Vec<_>>();
        return Ok(sqlx::query_as(RAW)
            .bind(net.db_name())
            .bind(from)
            .bind(to)
            .bind(addresses)
            .fetch_all(pool)
            .await?);
    }
    let sql = if lane == "collection" {
        include_str!("collection.sql")
    } else {
        include_str!("chain.sql")
    };
    Ok(sqlx::query_as(sql)
        .bind(net.db_name())
        .bind(from)
        .bind(to)
        .bind(net.chain_id_i32())
        .fetch_all(pool)
        .await?)
}

pub(super) async fn scan(
    pool: &PgPool,
    s: &Settings,
    net: ChainNet,
    rpc: &Rpc<'_>,
    start: i64,
) -> Result<()> {
    ensure!(
        usage::chain_id(rpc).await? == net.chain_id(),
        "wrong activity chain"
    );
    let tip = i64::try_from(rpc.finalized_header().await?.number)?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let (sales, raw, collection, generation) = heights(&mut tx, net).await?;
    let mut positions = Vec::new();
    let mut events = BTreeMap::new();
    for (lane, until) in [("sale", sales), ("raw", raw), ("collection", collection)] {
        let key = format!("{}:{lane}", net.db_name());
        sqlx::query("INSERT INTO credits.shop_activity_progress(live,source,position) VALUES($1,$2,$3) ON CONFLICT DO NOTHING")
            .bind(s.live).bind(&key).bind(tip).execute(&mut *tx).await?;
        let Some(until) = until else { continue };
        let from: i64 = sqlx::query_scalar(
            "SELECT position FROM credits.shop_activity_progress WHERE live=$1 AND source=$2",
        )
        .bind(s.live)
        .bind(&key)
        .fetch_one(&mut *tx)
        .await?;
        let to = until.min(tip).min(from + 512);
        if from >= to {
            continue;
        }
        for mut f in rows(&mut tx, net, from, to, lane).await? {
            if f.block_time < start {
                continue;
            }
            let k = (f.block_number, f.log_index);
            if lane == "raw" {
                let lines = raw_lines(&mut tx, net, &f).await?;
                if lines.is_empty() {
                    tracing::debug!(network = net.db_name(), "unrelated trade or transfer");
                    continue;
                }
                if let Some(existing) = events.get_mut(&k) {
                    let existing: &mut Fact = existing;
                    ensure!(
                        existing.tx_hash == f.tx_hash && existing.kind == "trade",
                        "inconsistent trade publication"
                    );
                    existing.facts["sourceKind"] = json!("both");
                    continue;
                }
                f.facts["lines"] = json!(lines);
            }
            f.facts["sourceKind"] = json!(lane);
            if lane == "sale" {
                f.facts["generation"] = json!(generation);
            }
            events.insert(k, f);
        }
        positions.push((key, from, to));
    }
    let now = Utc::now().timestamp();
    for (_, f) in events {
        if f.kind != "collection" && f.kind != "trade" && f.facts["payment"] != true {
            continue;
        }
        if f.kind == "trade"
            && f.facts["payment"] != true
            && raw_lines(&mut tx, net, &f).await?.is_empty()
        {
            continue;
        }
        tracing::info!(
            network = net.db_name(),
            venue = f.kind,
            source = f.facts["sourceKind"].as_str(),
            age = now - f.block_time,
            "Finalized Shop observation"
        );
        sqlx::query("INSERT INTO credits.shop_activity_proof AS q(live,network,block_number,log_index,observed,due,fact)
                VALUES($1,$2,$3,$4,$5,$5,$6)
                ON CONFLICT(live,network,block_number,log_index) DO UPDATE SET fact=excluded.fact
                WHERE q.fact->'facts'->>'sourceKind'='raw'")
            .bind(s.live).bind(net.db_name()).bind(f.block_number).bind(f.log_index).bind(now)
            .bind(serde_json::to_value(f)?).execute(&mut *tx).await?;
    }
    for (key, from, to) in positions {
        let written=sqlx::query("UPDATE credits.shop_activity_progress SET position=$4 WHERE live=$1 AND source=$2 AND position=$3")
        .bind(s.live).bind(key).bind(from).bind(to).execute(&mut *tx).await?;
        ensure!(written.rows_affected() == 1, "concurrent activity scan");
    }
    tx.commit().await?;
    prove(pool, s, net, rpc, now).await
}

async fn prove(pool: &PgPool, s: &Settings, net: ChainNet, rpc: &Rpc<'_>, now: i64) -> Result<()> {
    // Defer each attempt separately. A slow receipt cannot hold the next
    // transaction behind it, including after a cancelled worker pass.
    let pending = sqlx::query_scalar::<_, Value>(
        "SELECT fact FROM credits.shop_activity_proof
        WHERE live=$1 AND network=$2 AND due<=$3 ORDER BY due,block_number,log_index LIMIT 32",
    )
    .bind(s.live)
    .bind(net.db_name())
    .bind(now)
    .fetch_all(pool)
    .await?;
    for value in pending {
        let mut f: Fact = serde_json::from_value(value)?;
        let claim=sqlx::query("UPDATE credits.shop_activity_proof SET due=$5 WHERE live=$1 AND network=$2 AND block_number=$3 AND log_index=$4 AND due<=$6")
            .bind(s.live).bind(net.db_name()).bind(f.block_number).bind(f.log_index).bind(now+60).bind(now).execute(pool).await?;
        if claim.rows_affected() == 0 {
            continue;
        }
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(4),
            enrich(pool, &mut f, net, s, rpc),
        )
        .await;
        if let Ok(Ok(identity)) = result {
            let sale = f.kind != "collection";
            let due = if sale {
                (now / s.window + 1) * s.window
            } else {
                now
            };
            f.facts["window"] = json!(due);
            f.facts["width"] = json!(s.window);
            let event = Event {
                identity,
                kind: if sale { "sale" } else { "collection" }.into(),
                occurred: f.block_time,
                due,
                data: f.facts,
                batch: None,
            };
            admit(pool, s, &event).await?;
        } else {
            tracing::warn!(
                network = net.db_name(),
                venue = f.kind,
                age = now - f.block_time,
                "Shop purchase proof unavailable"
            );
            if now - f.block_time < 86400 {
                continue;
            }
        }
        sqlx::query("DELETE FROM credits.shop_activity_proof WHERE live=$1 AND network=$2 AND block_number=$3 AND log_index=$4 AND due=$5")
          .bind(s.live).bind(net.db_name()).bind(f.block_number).bind(f.log_index).bind(now+60).execute(pool).await?;
    }
    Ok(())
}

// Recheck publication ownership and canonical block hash after waiting
// for the window. Keep RPC outside the queue transaction.
pub(super) async fn current(
    pool: &PgPool,
    s: &Settings,
    http: &crate::http::Outbound,
    e: &Event,
) -> Result<Option<bool>> {
    let Some(block) = e.data["block"].as_i64() else {
        return if e.kind == super::alerts::REPEATED_EXPIRY {
            Ok(Some(super::ledger::unresolved(pool, e).await?))
        } else {
            Ok(Some(true))
        };
    };
    let net = ChainNet::parse(e.field("network")).context("invalid network")?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let (sale, raw, collection, generation) = heights(&mut tx, net).await?;
    tx.commit().await?;
    if e.data["generation"].is_string() && e.data["generation"] != json!(generation) {
        return Ok(None);
    }
    let height = match e.field("sourceKind") {
        "raw" => raw,
        "collection" => collection,
        _ => sale,
    };
    if height.is_none_or(|h| h < block) {
        return Ok(None);
    }
    let i = usize::from(net == ChainNet::Matic);
    let rpc = Rpc::at(http, &s.endpoints[i]);
    let header = rpc.block_header(u64::try_from(block)?).await?;
    Ok(Some(header.hash.eq_ignore_ascii_case(e.field("blockHash"))))
}

pub(super) async fn resolve(pool: &PgPool, live: bool) -> Result<()> {
    let pending=sqlx::query_as::<_,Event>("SELECT identity,kind,occurred,due,data,batch FROM credits.shop_activity
        WHERE live=$1 AND state='pending' AND kind='sale' AND data?'funding' AND batch IS NULL ORDER BY due LIMIT 50")
        .bind(live).fetch_all(pool).await?;
    for e in pending {
        let funding = &e.data["funding"];
        let salts: Vec<_> = funding["salts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let buyer = funding["buyer"].as_str().context("missing credit buyer")?;
        let total:Option<String>=sqlx::query_scalar("WITH expected AS (
            SELECT x->>'contract' AS contract,x->>'item' AS item FROM jsonb_array_elements($7::jsonb) x
        ), authorized AS (
            SELECT l.authorization_id,l.asset_contract::text AS contract,l.asset_item_id::text AS item
            FROM credits.authorization_lines l
            WHERE l.authorization_id=ANY($1) AND l.sale_kind='primary_mint' AND l.asset_chain_id=137
                AND ((l.trade_id IS NULL AND $8::text IS NULL) OR EXISTS (
                    SELECT FROM shop.trades t WHERE t.id=CASE WHEN l.trade_id ~* '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$' THEN l.trade_id::uuid END AND t.chain_id=137 AND
                       (t.hashed_signature=$8 OR t.trade_digest=$8)))
        )
        SELECT trim_scale(sum(s.debited_credits))::text
            FROM credits.usages u JOIN credits.usage_settlements s USING(chain_id,block_number,log_index)
            WHERE u.chain_id=137 AND u.salt=ANY($1) AND u.tx_hash=$2 AND u.sender=$3 AND s.address=$3 AND s.kind='purchase'
            AND s.authorization_id=u.salt AND u.block_number=$4 AND u.contract=$5
            HAVING count(*)=cardinality($1) AND count(DISTINCT u.salt)=cardinality($1) AND sum(s.value_wei)=$6::text::numeric AND sum(s.debited_credits)>0
            AND (SELECT count(DISTINCT authorization_id) FROM authorized)=cardinality($1)
            AND (SELECT count(*) FROM authorized)=(SELECT count(*) FROM credits.authorization_lines WHERE authorization_id=ANY($1))
            AND EXISTS (SELECT FROM expected) AND NOT EXISTS ((TABLE expected EXCEPT ALL SELECT contract,item FROM authorized)
               UNION ALL (SELECT contract,item FROM authorized EXCEPT ALL TABLE expected))")
            .bind(salts).bind(e.field("hash")).bind(buyer).bind(e.data["block"].as_i64()).bind(funding["manager"].as_str())
            .bind(funding["coverage"].as_str()).bind(&e.data["lines"]).bind(e.data["signature"].as_str()).fetch_optional(pool).await?;
        let Some(total) = total else { continue };
        let topup = funding["topup"].as_str().context("missing top-up")?;
        let (method, payment) = if topup == "0" {
            ("Credits", format!("{total} Credits"))
        } else {
            (
                "Credits + MANA",
                format!("{total} Credits + {} MANA", alerts::mana(topup)),
            )
        };
        let patch = json!({"method":method,"payment":payment,"address":buyer});
        let updated=sqlx::query("UPDATE credits.shop_activity SET data=(data-'funding')||$3 WHERE live=$1 AND identity=$2 AND state='pending' AND batch IS NULL")
            .bind(live).bind(&e.identity).bind(patch).execute(pool).await?;
        if updated.rows_affected() == 1 {
            super::cards::decorate(pool.clone(), live, e.identity, buyer.to_owned())
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::sales_index::{STORE_MATIC, TOPIC_BOUGHT};
    const NET: ChainNet = ChainNet::Matic;

    #[test]
    fn mixed_nft_swap_has_one_shop_side_and_two_unrelated_assets_have_none() {
        let ext = "external";
        let inside = "registered";
        let covered = HashSet::from([inside.to_string()]);
        let nft = |c: &str| json!({"assetType":"3","contractAddress":c,"value":"12"});
        let swap = json!({"sent":[nft(inside)],"received":[nft(ext)]});
        assert_eq!(qualifying_assets(NET, &swap, &covered).len(), 1);
        assert!(qualifying_assets(NET, &swap, &HashSet::new()).is_empty());
        assert!(
            qualifying_assets(NET, &json!({"sent":[nft(inside)],"received":[]}), &covered)
                .is_empty()
        );
        assert!(
            qualifying_assets(
                NET,
                &json!({"sent":[nft(inside)],"received":[{"assetType":"1","value":"0"}]}),
                &covered
            )
            .is_empty()
        );
    }

    fn bought(index: i32) -> Fact {
        Fact {
            block_number: 42,
            log_index: index,
            tx_hash: "0x11".into(),
            block_time: 100,
            kind: "store".into(),
            venue: STORE_MATIC.into(),
            facts: json!({"lines":[{"recipient":"gift"},{"recipient":"gift"}]}),
        }
    }

    #[test]
    fn a_cart_and_another_call_use_their_own_full_receipt_positions() {
        let log = |i: u32| json!({"address":STORE_MATIC,"topics":[TOPIC_BOUGHT],"data":"0x","blockNumber":"0x2a","blockHash":"0x22","transactionHash":"0x11","logIndex":format!("0x{i:x}")});
        let mut other = log(27);
        other["topics"] = json!([]);
        let value = json!({"status":"0x1","blockHash":"0x22","blockNumber":"0x2a","transactionHash":"0x11","logs":[other,log(28),log(29)]});
        let logs = receipt(&value, "0x11", 42, "0x22").unwrap();
        assert!(receipt(&value, "0x11", 42, "0x33").is_err());
        let mut gift = bought(28);
        let mut proof = gift.clone();
        proof.facts["payer"] = json!("another");
        let positions = HashSet::from([
            anchor(NET, &gift, &logs).unwrap(),
            anchor(NET, &proof, &logs).unwrap(),
            anchor(NET, &bought(29), &logs).unwrap(),
        ]);
        assert_eq!(positions, HashSet::from([1, 2]));
        funding(&super::super::tests::config(), NET, &mut gift, &logs);
        assert!(gift.facts["address"].is_null());
        assert_eq!(gift.facts["method"], "unknown");
    }

    #[test]
    fn bid_uses_the_settled_payer_and_a_broker_never_becomes_a_buyer() {
        let settings = super::super::tests::config();
        let mut f = bought(33);
        f.kind = "bid".into();
        let buyer = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        f.facts = json!({"payer":buyer,"direct":false,"settled":true,"gross":"1000000000000000000","currency":listings::mana_token(NET.chain_id())});
        let mut broker = f.clone();
        funding(&settings, NET, &mut f, &[]);
        assert_eq!(f.facts["address"], buyer);
        assert_eq!(f.facts["method"], "MANA");
        broker.facts["broker"] = json!(true);
        funding(&settings, NET, &mut broker, &[]);
        assert!(broker.facts["address"].is_null());
        assert_eq!(broker.facts["method"], "unknown");
    }

    #[test]
    fn manager_topup_uses_difference_in_wei_and_rejects_another_manager() {
        let manager = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let mut log:RpcLog=serde_json::from_value(json!({"address":manager,"blockNumber":"0x1","logIndex":"0x3",
          "topics":[format!("{:#x}",keccak256("CreditsUsed(address,uint256,uint256)")),format!("0x{:064x}",17)],
          "data":format!("0x{:064x}{:064x}",70,60)})).unwrap();
        let (who, covered, extra) = split(&log, manager).unwrap();
        assert_eq!(who, format!("0x{:040x}", 17));
        assert_eq!(covered, U256::from(60));
        assert_eq!(extra, U256::from(10));
        assert!(split(&log, &who).is_none());
        log.data = format!("0x{:064x}{:064x}", 40, 50);
        assert_eq!(split(&log, manager).unwrap().2, U256::ZERO);
    }
}
