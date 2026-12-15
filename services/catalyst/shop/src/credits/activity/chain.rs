//! Read only the interval between a durable activation fence and the
//! lesser of finalized chain height and the relevant owned publication.
//! The sale fold deliberately omits mixed-catalogue swaps. A second reader
//! examines both sides of each traded log before merging receipt anchors.
use super::super::usage;
use super::{Event, Settings, alerts};
use crate::chain_index::rpc::{Rpc, RpcLog, hex_to_i64};
use crate::market::{
    chain_walk::{self, ChainNet},
    ethereum_sales, listings, nft_index,
    nft_index::deployments::Deployments,
    sale_fold, sales_index, trade_events,
};
use alloy_primitives::{U256, keccak256};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use futures::{StreamExt, stream};
use serde_json::{Value, json};
use sqlx::{Acquire, FromRow, PgPool};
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

// A count of same-venue logs alone cannot distinguish two buys whose
// contents exchanged positions. Compare what the settled source saw with
// the actual log at the candidate index before granting a first identity.
fn verify_execution(f: &Fact, log: &RpcLog) -> Result<()> {
    let d = &f.facts;
    let lines = &d["lines"];
    let money = &d["consideration"];
    let agrees = match f.kind.as_str() {
        "store" => {
            let (_, items) = sales_index::decode_bought(log)?.context("missing Bought")?;
            // The fold admits Shop lines only, and keeps their original
            // Bought ordinal even if an earlier line belongs elsewhere.
            let tracked = lines.as_array().context("missing Shop lines")?;
            let legs = money.as_array().context("missing consideration")?;
            !tracked.is_empty()
                && legs.len() == tracked.len()
                && tracked.iter().all(|line| {
                    let Some(i) = line["ordinal"]
                        .as_u64()
                        .and_then(|i| usize::try_from(i).ok())
                    else {
                        return false;
                    };
                    let Some((contract, item, to, price)) = items.get(i) else {
                        return false;
                    };
                    line["contract"] == contract.as_str()
                        && line["item"] == item.as_str()
                        && line["recipient"] == to.as_str()
                        && legs
                            .iter()
                            .any(|leg| leg[0] == line["ordinal"] && leg[2] == price.as_str())
                })
        }
        "name_fee" => {
            let n = ethereum_sales::decode_name(log, f.block_time)?;
            d["name"] == n.name
                && d["caller"] == n.caller
                && d["beneficiary"] == n.beneficiary
                && d["gross"] == n.price
        }
        "order" | "bid" => {
            let (contract, token, buyer, seller, price, id) = if f.kind == "order" {
                let v = nft_index::decode_log(log, f.block_time)?.context("missing order")?;
                (
                    v.contract_address,
                    v.token_id,
                    v.to_address,
                    v.from_address,
                    v.amount,
                    v.detail,
                )
            } else {
                let v = sales_index::decode_log(log, f.block_time)?.context("missing bid")?;
                (
                    v.contract_address,
                    v.token_id,
                    Some(v.buyer),
                    v.seller,
                    v.price,
                    v.bid_id,
                )
            };
            id.is_some()
                && d["executionId"] == json!(id)
                && lines[0]["contract"] == contract
                && lines[0]["token"] == token
                && buyer.is_some()
                && lines[0]["recipient"] == json!(buyer)
                && money[0][3] == json!(buyer)
                && money[0][4] == json!(seller)
                && price.is_some()
                && money[0][2] == json!(price)
        }
        _ => false,
    };
    ensure!(agrees, "changed purchase evidence");
    Ok(())
}

fn verify_trade(f: &Fact, log: &RpcLog) -> Result<()> {
    let decoded =
        trade_events::decode_log(log, f.block_time)?.context("missing Traded evidence")?;
    ensure!(
        decoded.assets.as_ref() == Some(&f.facts["raw"])
            && decoded.hashed_signature.is_some()
            && decoded.signer.is_some()
            && f.facts["signature"] == json!(decoded.hashed_signature)
            && f.facts["signer"] == json!(decoded.signer)
            && f.facts["caller"] == decoded.caller
            && f.facts["marketplace"] == decoded.marketplace_address,
        "changed trade evidence"
    );
    Ok(())
}

fn unique_rebound(net: ChainNet, f: &Fact, logs: &[RpcLog], pos: usize) -> Result<()> {
    verify_execution(f, &logs[pos])?;
    ensure!(
        !logs.iter().enumerate().any(|(i, l)| i != pos
            && l.address.eq_ignore_ascii_case(&f.venue)
            && sale_fold::venue_event(net, l) == Some(&f.kind)
            && verify_execution(f, l).is_ok()),
        "ambiguous purchase in receipt"
    );
    Ok(())
}

// One map per network pass. Install a failure before awaiting so that
// dropping a timed-out future cannot trigger a second request for a sibling.
#[derive(Default)]
struct ProofReads {
    headers: BTreeMap<u64, Option<crate::chain_index::rpc::BlockHeader>>,
    receipts: BTreeMap<String, Option<Value>>,
}

impl ProofReads {
    async fn header(
        &mut self,
        rpc: &Rpc<'_>,
        number: u64,
    ) -> Option<&crate::chain_index::rpc::BlockHeader> {
        if let std::collections::btree_map::Entry::Vacant(slot) = self.headers.entry(number) {
            let saved = slot.insert(None);
            *saved = rpc.block_header(number).await.ok();
        }
        self.headers[&number].as_ref()
    }
}

async fn enrich(
    pool: &PgPool,
    f: &mut Fact,
    net: ChainNet,
    s: &Settings,
    rpc: &Rpc<'_>,
    reads: &mut ProofReads,
) -> Result<String> {
    let number = u64::try_from(f.block_number)?;
    // Give the shared header its full deadline before collection-only work.
    let header = reads
        .header(rpc, number)
        .await
        .cloned()
        .context("missing activity header")?;
    ensure!(
        header.timestamp == f.block_time,
        "activity timestamp changed"
    );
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
    if let std::collections::btree_map::Entry::Vacant(slot) =
        reads.receipts.entry(f.tx_hash.clone())
    {
        let saved = slot.insert(None);
        *saved = rpc
            .call("eth_getTransactionReceipt", json!([f.tx_hash]))
            .await
            .ok();
    }
    let reply = reads.receipts[&f.tx_hash]
        .as_ref()
        .context("missing activity receipt")?;
    let logs = receipt(&reply["result"], &f.tx_hash, f.block_number, &header.hash)?;
    let pos = anchor(net, f, &logs)?;
    if !matches!(f.kind.as_str(), "trade" | "collection") {
        if f.facts["observedDays"].is_object() {
            unique_rebound(net, f, &logs, pos)?;
        } else {
            verify_execution(f, &logs[pos])?;
        }
    }
    // A replacement can keep the transaction and ordinal but change the
    // execution. Bind the saved card to the event bytes, excluding all
    // block coordinates and the transaction's other logs.
    let log = &logs[pos];
    let evidence =
        serde_json::to_string(&(&log.address, &log.topics, &log.data))?.to_ascii_lowercase();
    f.facts["eventDigest"] = json!(format!("{:#x}", keccak256(evidence)));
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
        verify_trade(f, &logs[pos])?;
        if f.facts["lines"].as_array().is_none_or(Vec::is_empty) {
            f.facts["lines"] = json!(raw_lines(&mut *pool.acquire().await?, net, f).await?);
        }
    }
    f.facts
        .as_object_mut()
        .context("missing sale facts")?
        .remove("consideration");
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

const RAW:&str="SELECT block_number,log_index,tx_hash,block_time,'trade'::text kind,marketplace_address::text venue,jsonb_build_object('caller',caller,'raw',assets,'signature',hashed_signature,'signer',signer,'marketplace',marketplace_address) facts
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

// The only public cursor is the strict predecessor. A checkpoint keeps
// the pinned finalized height/hash and the next required ancestor. A
// linked pair from another fork cannot satisfy this chain of hashes.
#[derive(FromRow)]
struct Search {
    anchor: i64,
    hash: String,
    height: i64,
    expected: String,
    latest: i64,
}

async fn checked_tip(
    rpc: &Rpc<'_>,
    net: ChainNet,
) -> Result<(crate::chain_index::rpc::BlockHeader, Option<String>)> {
    let (id, tip) = tokio::join!(usage::chain_id(rpc), rpc.finalized_header_with_parent());
    ensure!(id? == net.chain_id(), "wrong activity chain");
    Ok(tip?)
}

impl Search {
    // All headers consumed in this step must connect to the previous
    // step. Never treat a missing link as proof of the next height.
    fn consume(
        &mut self,
        header: &crate::chain_index::rpc::BlockHeader,
        parent: Option<&str>,
        start: i64,
    ) -> Result<Option<i64>> {
        ensure!(
            i64::try_from(header.number)? == self.height
                && header.hash.eq_ignore_ascii_case(&self.expected)
                && header.timestamp <= self.latest,
            "inconsistent Shop ancestor"
        );
        if header.timestamp < start {
            return Ok(Some(self.height));
        }
        if self.height == 0 {
            return Ok(Some(-1));
        }
        self.expected = parent.context("missing Shop ancestor link")?.to_owned();
        self.height -= 1;
        self.latest = header.timestamp;
        Ok(None)
    }
}

enum SearchStep {
    Changed,
    Continue,
    Found { through: i64, before: i64 },
}

// One bounded round of numbered reads, with no transaction open. Always
// verify the original anchor, including when finality has advanced.
async fn search_round(
    rpc: &Rpc<'_>,
    net: ChainNet,
    search: &mut Search,
    start: i64,
) -> Result<SearchStep> {
    let anchor = u64::try_from(search.anchor)?;
    let height = u64::try_from(search.height)?;
    let count = if search.latest < start { 0 } else { 8 };
    let numbers = (0..=height).rev().filter(|n| *n != anchor).take(count);
    // Prefetch concurrently, but never wait on a speculative request
    // below the first strictly earlier block.
    let mut reads: stream::FuturesOrdered<_> =
        numbers.map(|n| rpc.block_header_with_parent(n)).collect();
    let (tip, pinned, next) = tokio::join!(
        checked_tip(rpc, net),
        rpc.block_header_with_parent(anchor),
        reads.next()
    );
    let (tip, tip_parent) = tip?;
    let (pinned, parent) = pinned?;
    if !(tip.number >= anchor
        && tip.timestamp >= pinned.timestamp
        && pinned.hash == search.hash
        && (tip.number != anchor || (tip == pinned && tip_parent == parent))
        && (tip.number - anchor != 1
            || tip_parent
                .as_deref()
                .is_some_and(|p| p.eq_ignore_ascii_case(&pinned.hash))))
    {
        return Ok(SearchStep::Changed);
    }
    let through = i64::try_from(tip.number)?;
    let first = (height == anchor).then_some(Ok((pinned, parent)));
    let mut headers = stream::iter(first.into_iter().chain(next)).chain(reads);
    while let Some(result) = headers.next().await {
        let (header, parent) = result?;
        match search.consume(&header, parent.as_deref(), start) {
            Ok(Some(before)) => return Ok(SearchStep::Found { through, before }),
            Ok(None) => (),
            Err(_) => return Ok(SearchStep::Changed),
        }
    }
    Ok(SearchStep::Continue)
}

async fn live_tip(
    pool: &PgPool,
    s: &Settings,
    net: ChainNet,
    rpc: &Rpc<'_>,
) -> Result<Option<i64>> {
    let keys = ["sale", "raw", "collection"].map(|lane| format!("{}:{lane}", net.db_name()));
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM credits.shop_activity_progress WHERE live AND source=ANY($1)",
    )
    .bind(&keys[..])
    .fetch_one(pool)
    .await?;
    if count == 3 {
        return Ok(Some(i64::try_from(checked_tip(rpc, net).await?.0.number)?));
    }
    let key = format!("seed:{}", net.db_name());
    let saved=sqlx::query_as::<_,Search>(
        "SELECT position AS anchor,revision AS hash,seek_height AS height,seek_hash AS expected,seek_time AS latest
         FROM credits.shop_activity_progress WHERE live AND source=$1
           AND EXISTS(SELECT FROM credits.shop_activity_progress WHERE live AND source='epoch' AND position=$2)")
        .bind(&key).bind(s.activation).fetch_optional(pool).await?;
    let mut search = if let Some(row) = saved {
        row
    } else {
        let (tip, _) = checked_tip(rpc, net).await?;
        let anchor = i64::try_from(tip.number)?;
        let mut tx = pool.begin().await?;
        super::ledger::fence(&mut tx, s).await?;
        let inserted=sqlx::query("INSERT INTO credits.shop_activity_progress(live,source,position,revision,seek_height,seek_hash,seek_time)
            VALUES(true,$1,$2,$3,$2,$3,$4) ON CONFLICT DO NOTHING")
            .bind(&key).bind(anchor).bind(&tip.hash).bind(tip.timestamp).execute(&mut *tx).await?;
        ensure!(inserted.rows_affected() == 1, "concurrent Shop search");
        tx.commit().await?;
        Search {
            anchor,
            hash: tip.hash.clone(),
            height: anchor,
            expected: tip.hash,
            latest: tip.timestamp,
        }
    };
    for _ in 0..8 {
        let from = search.height;
        let step = search_round(rpc, net, &mut search, s.activation).await?;
        let mut tx = pool.begin().await?;
        super::ledger::fence(&mut tx, s).await?;
        if !matches!(step, SearchStep::Continue) {
            let removed = sqlx::query(
                "DELETE FROM credits.shop_activity_progress WHERE live AND source=$1
                    AND position=$2 AND revision=$3 AND seek_height=$4",
            )
            .bind(&key)
            .bind(search.anchor)
            .bind(&search.hash)
            .bind(from)
            .execute(&mut *tx)
            .await?;
            ensure!(removed.rows_affected() == 1, "concurrent Shop search");
            let SearchStep::Found { through, before } = step else {
                tx.commit().await?;
                anyhow::bail!("inconsistent or incomplete ancestry at Shop activation");
            };
            sqlx::query(
                "INSERT INTO credits.shop_activity_progress(live,source,position)
                     SELECT true,unnest($1::text[]),$2 ON CONFLICT DO NOTHING",
            )
            .bind(&keys[..])
            .bind(before)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(Some(through));
        }
        let advanced = sqlx::query(
            "UPDATE credits.shop_activity_progress SET seek_height=$5,seek_hash=$6,seek_time=$7
            WHERE live AND source=$1 AND position=$2 AND revision=$3 AND seek_height=$4",
        )
        .bind(&key)
        .bind(search.anchor)
        .bind(&search.hash)
        .bind(from)
        .bind(search.height)
        .bind(&search.expected)
        .bind(search.latest)
        .execute(&mut *tx)
        .await?;
        ensure!(advanced.rows_affected() == 1, "concurrent Shop search");
        tx.commit().await?;
    }
    Ok(None)
}

pub(super) async fn scan(
    pool: &PgPool,
    s: &Settings,
    net: ChainNet,
    rpc: &Rpc<'_>,
    start: i64,
) -> Result<()> {
    let tip = if s.live {
        ensure!(start == s.activation, "Shop activation changed");
        let Some(tip) = live_tip(pool, s, net, rpc).await? else {
            return Ok(());
        };
        tip
    } else {
        i64::try_from(checked_tip(rpc, net).await?.0.number)?
    };
    let now = Utc::now().timestamp();
    observe(pool, s, net, start, tip, now).await?;
    prove(pool, s, net, rpc, now).await
}

async fn trade_revision(conn: &mut sqlx::PgConnection, net: ChainNet) -> Result<Option<String>> {
    Ok(sqlx::query_scalar("SELECT sale_input_epoch::text||':'||reorg_rewinds FROM shop.chain_cursor WHERE network=$1 AND indexer='trade_events'")
        .bind(net.db_name()).fetch_optional(conn).await?)
}

// Coordinates and presentation can change on a rewrite. Compare decoded
// execution evidence only. A transaction, venue or rank alone is not a buy.
fn matches_observation(old: &Fact, new: &Fact) -> bool {
    if (old.tx_hash.as_str(), old.kind.as_str(), old.venue.as_str())
        != (new.tx_hash.as_str(), new.kind.as_str(), new.venue.as_str())
    {
        return false;
    }
    let same = |keys: &[&str]| keys.iter().all(|k| old.facts[*k] == new.facts[*k]);
    if old.kind == "trade" {
        return old.facts["raw"].is_object()
            && old.facts["signature"].is_string()
            && same(&["raw", "signature", "signer", "caller"]);
    }
    if old.kind == "store" {
        // Settlement and Issue evidence may arrive later. Neither the
        // assigned token nor the settlement payer identifies the Bought.
        let cart = |f: &Fact| -> Option<Vec<Value>> {
            let legs = f.facts["consideration"].as_array()?;
            let lines = f.facts["lines"].as_array()?;
            if lines.is_empty() || lines.len() != legs.len() {
                return None;
            }
            lines
                .iter()
                .map(|a| {
                    let p = legs.iter().find(|p| p[0] == a["ordinal"])?;
                    Some(json!([
                        a["ordinal"],
                        a["contract"],
                        a["item"],
                        a["recipient"],
                        p[1],
                        p[2]
                    ]))
                })
                .collect()
        };
        return cart(old).is_some_and(|c| cart(new) == Some(c));
    }
    if matches!(old.kind.as_str(), "order" | "bid")
        && (!old.facts["executionId"].is_string() || !same(&["executionId"]))
    {
        return false;
    }
    if !old.facts["consideration"].is_array()
        || !same(&["consideration", "name", "caller", "beneficiary"])
    {
        return false;
    }
    let assets = |f: &Fact| {
        f.facts["lines"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|a| {
                json!([
                    a["ordinal"],
                    a["contract"],
                    a["item"],
                    a["token"],
                    a["recipient"]
                ])
            })
            .collect::<Vec<_>>()
    };
    assets(old) == assets(new)
}

// Seek both UTC days in each source. Each arm contributes at most one
// page plus lookahead. Group by transaction before matching log siblings.
const REPAIR_PAGE: i64 = 16;

async fn repair_page(
    conn: &mut sqlx::PgConnection,
    s: &Settings,
    net: ChainNet,
    now: i64,
    after: &str,
) -> Result<Vec<String>> {
    let hashes = sqlx::query_scalar(
        "SELECT DISTINCT h.hash FROM unnest($4::bigint[]) AS d(day)
         CROSS JOIN LATERAL (
           (SELECT DISTINCT data->>'hash' AS hash FROM credits.shop_activity
             WHERE live=$1 AND epoch=$2 AND kind='sale' AND data->>'network'=$3
               AND coalesce(canonical_time,occurred)/86400=d.day AND data->>'hash'>$5
             ORDER BY 1 LIMIT $6)
           UNION ALL
           (SELECT DISTINCT fact->>'tx_hash' AS hash FROM credits.shop_activity_proof
             WHERE live=$1 AND epoch=$2 AND network=$3 AND (fact->>'block_time')::bigint/86400=d.day
               AND fact->>'tx_hash'>$5 AND (fact->'facts'->>'relocation') IS DISTINCT FROM 'true'
             ORDER BY 1 LIMIT $6)
         ) h ORDER BY 1 LIMIT $6",
    )
    .bind(s.live)
    .bind(s.activation)
    .bind(net.db_name())
    .bind([now.div_euclid(86400) - 1, now.div_euclid(86400)])
    .bind(after)
    .bind(REPAIR_PAGE + 1)
    .fetch_all(conn)
    .await?;
    Ok(hashes)
}

// Re-read tracked transactions in this page or the forward interval,
// including unchanged coordinates. The block hash and UTC day can change.
async fn relocated(
    conn: &mut sqlx::PgConnection,
    s: &Settings,
    net: ChainNet,
    lane: &str,
    through: i64,
    now: i64,
    forward: &[String],
) -> Result<(Vec<Fact>, HashSet<String>, Vec<i64>)> {
    let since = now.div_euclid(86400) * 86400 - 86400;
    let pending = sqlx::query_as::<_, (i64, Value)>(
        "SELECT id,fact FROM credits.shop_activity_proof WHERE live=$1 AND epoch=$2 AND network=$3
          AND (fact->'facts'->>'sourceKind' IN ($4,'both') OR fact->'facts'->>'trackedBoth'='true')
          AND fact->>'tx_hash'=ANY($6)
          AND (fact->>'block_time')::bigint >= $5
          AND (fact->'facts'->>'relocation') IS DISTINCT FROM 'true'
          ORDER BY block_number,log_index FOR UPDATE NOWAIT",
    )
    .bind(s.live)
    .bind(s.activation)
    .bind(net.db_name())
    .bind(lane)
    .bind(since)
    .bind(forward)
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|(id, v)| serde_json::from_value::<Fact>(v).map(|f| (id, f)))
    .collect::<Result<Vec<_>, _>>()?;
    // A prior observation in another lane cannot suppress a first
    // observation in this lane. Keep the hashes even if a replacement
    // no longer has the tracked signature.
    let mut sources = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT data->>'hash',data->>'signature' FROM credits.shop_activity
         WHERE live=$1 AND epoch=$2 AND kind='sale' AND data->>'network'=$3
           AND coalesce(canonical_time,occurred)>=$4
           AND (CASE WHEN $5='sale' THEN saw_sale ELSE saw_raw END OR data->>'trackedBoth'='true')
           AND data->>'hash'=ANY($6)",
    )
    .bind(s.live)
    .bind(s.activation)
    .bind(net.db_name())
    .bind(since)
    .bind(lane)
    .bind(forward)
    .fetch_all(&mut *conn)
    .await?;
    sources.extend(pending.iter().map(|(_, f)| {
        (
            f.tx_hash.clone(),
            f.facts["signature"].as_str().map(str::to_owned),
        )
    }));
    let (hashes, signatures): (Vec<_>, Vec<_>) = sources.into_iter().unzip();
    if hashes.is_empty() {
        return Ok((Vec::new(), HashSet::new(), Vec::new()));
    }
    let positions = sqlx::query_as::<_, (i64, i32)>("WITH tracked(hash,signature) AS (
        SELECT * FROM unnest($1::text[],$2::text[]))
        SELECT e.block_number,e.log_index FROM tracked a
        JOIN shop.sale_execution e ON e.network=$3 AND e.tx_hash=a.hash WHERE $4='sale' AND e.block_number<=$5
        UNION
        SELECT e.block_number,e.log_index FROM tracked a
        JOIN shop.trade_event e ON e.network=$3 AND e.kind='traded' AND e.hashed_signature=a.signature AND e.tx_hash=a.hash
        WHERE $4='raw' AND e.block_number<=$5 ORDER BY 1,2")
        .bind(&hashes).bind(signatures).bind(net.db_name()).bind(lane).bind(through)
        .fetch_all(&mut *conn).await?;
    let mut out = Vec::new();
    for group in positions.chunk_by(|a, b| a.0 == b.0) {
        let block = group[0].0;
        for mut f in rows(conn, net, block - 1, block, lane).await? {
            if group.binary_search(&(block, f.log_index)).is_ok() {
                f.facts["relocation"] = json!(true);
                out.push(f);
            }
        }
    }

    // Only a one-to-one evidence match may establish a first identity.
    // Keep ambiguous originals for a later publication. Invalidate any
    // old RPC claim atomically with the new targets and scan revision.
    let mut matched_ids = Vec::new();
    for (id, old) in &pending {
        let mut matches = out
            .iter()
            .enumerate()
            .filter(|(_, f)| matches_observation(old, f));
        let unique = matches
            .next()
            .filter(|_| matches.next().is_none())
            .filter(|(_, new)| {
                pending
                    .iter()
                    .filter(|(_, p)| matches_observation(p, new))
                    .count()
                    == 1
            });
        if let Some((i, _)) = unique {
            out[i].facts["relocation"] = json!(false);
            // Remember which scans saw this transaction before the
            // rewind, without treating that as current payment evidence.
            if old.facts["sourceKind"] == "both" || old.facts["trackedBoth"] == true {
                out[i].facts["trackedBoth"] = json!(true);
            }
            let mut days = old.facts["observedDays"]
                .as_object()
                .cloned()
                .unwrap_or_default();
            days.insert(old.block_time.div_euclid(86400).to_string(), json!(true));
            out[i].facts["observedDays"] = Value::Object(days);
            // If the other feed already holds this same replacement,
            // let queue merge the two observations at its active target.
            let merge_here = old.facts["unresolved"] != true
                && ((lane == "sale" && old.facts["sourceKind"] == "raw")
                    || (lane == "raw" && old.facts["sourceKind"] == "sale"))
                && old.block_number == out[i].block_number
                && old.log_index == out[i].log_index
                && old.block_time == out[i].block_time;
            if !merge_here {
                matched_ids.push(*id);
            }
        } else {
            // Do not let an old coordinate prove an inserted sibling.
            sqlx::query("UPDATE credits.shop_activity_proof SET fact=jsonb_set(fact,'{facts,unresolved}','true') WHERE id=$1")
                .bind(id).execute(&mut *conn).await?;
        }
    }
    Ok((out, hashes.into_iter().collect(), matched_ids))
}

#[derive(FromRow)]
struct LaneCursor {
    position: i64,
    revision: Option<String>,
    repair_revision: Option<String>,
    repair_after: Option<String>,
}

pub(super) async fn observe(
    pool: &PgPool,
    s: &Settings,
    net: ChainNet,
    start: i64,
    tip: i64,
    now: i64,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    super::ledger::fence(&mut tx, s).await?;
    let (sales, raw, collection, generation) = heights(&mut tx, net).await?;
    let trade_revision = trade_revision(&mut tx, net).await?;
    let mut positions = Vec::new();
    let mut events = BTreeMap::new();
    let mut replaced = Vec::new();
    for (lane, until) in [("sale", sales), ("raw", raw), ("collection", collection)] {
        let key = format!("{}:{lane}", net.db_name());
        if !s.live {
            sqlx::query("INSERT INTO credits.shop_activity_progress(live,source,position) VALUES(false,$1,$2) ON CONFLICT DO NOTHING")
                .bind(&key).bind(tip).execute(&mut *tx).await?;
        }
        let Some(until) = until else { continue };
        let revision = match lane {
            "sale" => generation.map(|g| g.to_string()),
            "raw" => trade_revision.clone(),
            _ => None,
        };
        let limit = until.min(tip);
        let mut page = tx.begin().await?;
        // Never lock an idle cursor, or wait behind another lane's
        // repair. A skipped cursor publishes no progress this tick.
        let row=sqlx::query_as::<_,LaneCursor>(
            "SELECT position,revision,repair_revision,repair_after
             FROM credits.shop_activity_progress WHERE live=$1 AND source=$2
               AND position<=$3 AND (position<$3 OR revision IS DISTINCT FROM $4 OR repair_after IS NOT NULL)
             FOR UPDATE SKIP LOCKED",
        )
        .bind(s.live).bind(&key).bind(limit).bind(&revision)
        .fetch_optional(&mut *page).await?;
        let Some(LaneCursor {
            position: from,
            revision: previous,
            repair_revision: repair,
            repair_after: after,
        }) = row
        else {
            page.commit().await?;
            continue;
        };
        let to = limit.min(from + 512);
        let mut hashes = Vec::new();
        if previous != revision || after.is_some() {
            if previous.is_some() {
                let resume = if repair == revision {
                    after.as_deref().unwrap_or("")
                } else {
                    ""
                };
                hashes = repair_page(&mut page, s, net, now, resume).await?;
            }
            let more = i64::try_from(hashes.len())? > REPAIR_PAGE;
            if more {
                hashes.pop();
            }
            // Publish the revision only with the last page. A changed
            // revision restarts the walk, even after an interrupted pass.
            sqlx::query(
                "UPDATE credits.shop_activity_progress
                SET revision=CASE WHEN $4 THEN revision ELSE $3 END,
                    repair_revision=CASE WHEN $4 THEN $3 END,
                    repair_after=CASE WHEN $4 THEN $5 END
                WHERE live=$1 AND source=$2",
            )
            .bind(s.live)
            .bind(&key)
            .bind(&revision)
            .bind(more)
            .bind(hashes.last())
            .execute(&mut *page)
            .await?;
        }
        let mut appended = Vec::new();
        if from < to {
            appended = rows(&mut page, net, from, to, lane).await?;
            if lane != "collection" {
                hashes.extend(appended.iter().map(|f| f.tx_hash.clone()));
            }
        }
        // Check forward re-inclusions in the same match as any repair
        // siblings. A moved execution can cross either side of the cursor.
        let prepared=async {
            let (mut candidates,tracked,matched)=if hashes.is_empty() {
                (Vec::new(),HashSet::new(),Vec::new())
            } else {
                relocated(&mut page,s,net,lane,to,now,&hashes).await?
            };
            candidates.extend(appended.into_iter().filter(|f|!tracked.contains(&f.tx_hash)));
            if !candidates.is_empty() {
                // A moved purchase can displace an observation on a
                // different page. Lock the targets before releasing the
                // savepoint, so a busy occupant defers only this lane.
                let (blocks,logs):(Vec<_>,Vec<_>)=candidates.iter().map(|f|(f.block_number,f.log_index)).unzip();
                sqlx::query("SELECT p.id FROM credits.shop_activity_proof p
                    JOIN unnest($3::bigint[],$4::integer[]) t(block_number,log_index)
                    USING(block_number,log_index)
                    WHERE p.live=$1 AND p.network=$2 AND (p.fact->'facts'->>'unresolved') IS DISTINCT FROM 'true'
                    ORDER BY p.block_number,p.log_index FOR UPDATE OF p NOWAIT")
                    .bind(s.live).bind(net.db_name()).bind(blocks).bind(logs)
                    .fetch_all(&mut *page).await?;
            }
            Ok::<_,anyhow::Error>((candidates,matched))
        }.await;
        let (candidates, matched) = match prepared {
            Ok(result) => result,
            Err(error)
                if matches!(error.downcast_ref::<sqlx::Error>(),
                 Some(sqlx::Error::Database(db)) if db.code().as_deref()==Some("55P03")) =>
            {
                page.rollback().await?;
                tracing::warn!(network = net.db_name(), lane, "Shop repair page busy");
                continue;
            }
            Err(error) => return Err(error),
        };
        page.commit().await?;
        if from < to {
            positions.push((key, from, to));
        }
        replaced.extend(matched);
        for mut f in candidates {
            if f.block_time < start {
                continue;
            }
            let k = (f.block_number, f.log_index);
            if lane == "raw" {
                let lines = raw_lines(&mut tx, net, &f).await?;
                // The independent NFT writer can install a covering watch later.
                // Keep undecided trades as proof work, outside the cursor.
                if let Some(existing) = events.get_mut(&k) {
                    let existing: &mut Fact = existing;
                    ensure!(
                        existing.tx_hash == f.tx_hash && existing.kind == "trade",
                        "inconsistent trade publication"
                    );
                    if f.facts["relocation"] != true {
                        existing.facts["relocation"] = json!(false);
                    }
                    if let Some(other) = f.facts["observedDays"].as_object() {
                        let mut days = existing.facts["observedDays"]
                            .as_object()
                            .cloned()
                            .unwrap_or_default();
                        days.extend(other.clone());
                        existing.facts["observedDays"] = Value::Object(days);
                    }
                    existing.facts["sourceKind"] = json!("both");
                    continue;
                }
                f.facts["lines"] = json!(lines);
            }
            f.facts["sourceKind"] = json!(lane);
            if lane == "sale" {
                f.facts["generation"] = json!(generation);
            } else if lane == "raw" {
                f.facts["rawRevision"] = json!(trade_revision);
            }
            events.insert(k, f);
        }
    }
    // A shared observation must still constrain the raw scan after the
    // sale scan matched it. Retire the locked originals only now.
    if !replaced.is_empty() {
        sqlx::query("DELETE FROM credits.shop_activity_proof WHERE id=ANY($1)")
            .bind(replaced)
            .execute(&mut *tx)
            .await?;
    }
    for (_, f) in events {
        if f.kind != "collection" && f.kind != "trade" && f.facts["payment"] != true {
            continue;
        }
        tracing::info!(
            network = net.db_name(),
            venue = f.kind,
            source = f.facts["sourceKind"].as_str(),
            age = now - f.block_time,
            "Finalized Shop observation"
        );
        queue(&mut tx, s, net, f, now).await?;
    }
    for (key, from, to) in positions {
        let written=sqlx::query("UPDATE credits.shop_activity_progress SET position=$4 WHERE live=$1 AND source=$2 AND position=$3")
        .bind(s.live).bind(key).bind(from).bind(to).execute(&mut *tx).await?;
        ensure!(written.rows_affected() == 1, "concurrent activity scan");
    }
    tx.commit().await?;
    Ok(())
}

async fn queue(
    conn: &mut sqlx::PgConnection,
    s: &Settings,
    net: ChainNet,
    f: Fact,
    now: i64,
) -> Result<()> {
    // A replacement may occupy another transaction's coordinates
    // before that transaction's own repair page. Retain its evidence.
    sqlx::query(
        "UPDATE credits.shop_activity_proof SET fact=jsonb_set(fact,'{facts,unresolved}','true')
        WHERE live=$1 AND network=$2 AND block_number=$3 AND log_index=$4 AND epoch=$5
          AND (fact->'facts'->>'unresolved') IS DISTINCT FROM 'true'
          AND fact->>'tx_hash'<>$6 AND (fact->'facts'->>'relocation') IS DISTINCT FROM 'true'",
    )
    .bind(s.live)
    .bind(net.db_name())
    .bind(f.block_number)
    .bind(f.log_index)
    .bind(s.activation)
    .bind(&f.tx_hash)
    .execute(&mut *conn)
    .await?;
    sqlx::query("INSERT INTO credits.shop_activity_proof AS q(live,network,block_number,log_index,observed,due,fact,epoch)
                VALUES($1,$2,$3,$4,$5,$5,$6,$7)
                ON CONFLICT(live,network,block_number,log_index) WHERE (fact->'facts'->>'unresolved') IS DISTINCT FROM 'true' DO UPDATE SET
                due=least(q.due,excluded.due),
                fact=CASE WHEN q.fact->>'tx_hash'<>excluded.fact->>'tx_hash'
                    OR q.fact->'facts'->>'relocation'='true' THEN excluded.fact
                    ELSE jsonb_set(jsonb_set(CASE WHEN q.fact->'facts'->>'sourceKind'='raw' THEN excluded.fact ELSE q.fact END,
                              '{facts,sourceKind}',to_jsonb('both'::text)), '{facts,observedDays}',
                              coalesce(q.fact->'facts'->'observedDays','{}'::jsonb)||coalesce(excluded.fact->'facts'->'observedDays','{}'::jsonb)) END
                WHERE q.epoch=excluded.epoch AND (q.fact->>'tx_hash'<>excluded.fact->>'tx_hash'
                  OR q.fact->'facts'->>'relocation'='true'
                  OR q.fact->'facts'->>'sourceKind'<>excluded.fact->'facts'->>'sourceKind')")
            .bind(s.live).bind(net.db_name()).bind(f.block_number).bind(f.log_index).bind(now)
            .bind(serde_json::to_value(f)?).bind(s.activation).execute(conn).await?;
    Ok(())
}

async fn trade_ready(conn: &mut sqlx::PgConnection, net: ChainNet, f: &mut Fact) -> Result<bool> {
    if f.kind != "trade" || f.facts["payment"] == true {
        return Ok(true);
    }
    let lines = raw_lines(conn, net, f).await?;
    if lines.is_empty() {
        return Ok(false);
    }
    if f.facts["lines"].as_array().is_none_or(Vec::is_empty) {
        f.facts["lines"] = json!(lines);
    }
    Ok(true)
}

// Expiry ends delivery, not the evidence needed by a daily recap. A
// transient header error needs no new publication to recover. Only the
// identical proof may be cleared, and no path here changes dispatch state.
async fn recover_headers(
    pool: &PgPool,
    s: &Settings,
    net: ChainNet,
    rpc: &Rpc<'_>,
    now: i64,
    reads: &mut ProofReads,
) -> Result<()> {
    let pending = sqlx::query_as::<_, (String, Value)>(
        "SELECT identity,canonical FROM (
           (SELECT identity,canonical,due FROM credits.shop_activity
            WHERE live=$1 AND epoch=$2 AND data->>'network'=$3 AND due<=$4 AND canonical_time/86400=$5::bigint
              AND kind='sale' AND state='expired' AND batch IS NULL AND canonical?'pendingHeader'
            ORDER BY due,identity LIMIT 2)
           UNION ALL
           (SELECT identity,canonical,due FROM credits.shop_activity
            WHERE live=$1 AND epoch=$2 AND data->>'network'=$3 AND due<=$4 AND canonical_time/86400=$5::bigint-1
              AND kind='sale' AND state='expired' AND batch IS NULL AND canonical?'pendingHeader'
            ORDER BY due,identity LIMIT 2)
        ) eligible ORDER BY due,identity LIMIT 2",
    )
    .bind(s.live)
    .bind(s.activation)
    .bind(net.db_name())
    .bind(now)
    .bind(now.div_euclid(86400))
    .fetch_all(pool)
    .await?;
    if pending.is_empty() {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let (sale, raw, _, generation) = heights(&mut tx, net).await?;
    tx.commit().await?;
    for (id, proof) in pending {
        let block = proof["block"].as_i64().context("missing expired block")?;
        let through = if proof["sourceKind"] == "raw" {
            raw
        } else {
            sale
        };
        let published = through.is_some_and(|h| h >= block)
            && (!proof["generation"].is_string() || proof["generation"] == json!(generation));
        let valid = published
            && matches!(
            tokio::time::timeout(std::time::Duration::from_secs(4),reads.header(rpc,u64::try_from(block)?)).await,
            Ok(Some(h)) if proof["blockTime"]==h.timestamp && proof["blockHash"].as_str().is_some_and(|v|h.hash.eq_ignore_ascii_case(v)));
        sqlx::query("UPDATE credits.shop_activity SET canonical=CASE WHEN $5 THEN canonical-'pendingHeader' ELSE canonical END,
                due=$6 WHERE live=$1 AND epoch=$2 AND identity=$3 AND canonical=$4 AND state='expired' AND batch IS NULL AND due<=$7")
            .bind(s.live).bind(s.activation).bind(id).bind(proof).bind(valid).bind(now+10).bind(now).execute(pool).await?;
    }
    Ok(())
}

pub(super) async fn due_proofs(
    pool: &PgPool,
    s: &Settings,
    net: ChainNet,
    now: i64,
) -> sqlx::Result<Vec<Value>> {
    sqlx::query_scalar::<_, Value>(
        "SELECT fact FROM credits.shop_activity_proof
         WHERE live=$1 AND network=$2 AND due<=$3 AND epoch=$4 ORDER BY due,block_number,log_index LIMIT 32 FOR UPDATE SKIP LOCKED",
    )
    .bind(s.live)
    .bind(net.db_name())
    .bind(now).bind(s.activation)
    .fetch_all(pool)
    .await
}

async fn prove(pool: &PgPool, s: &Settings, net: ChainNet, rpc: &Rpc<'_>, now: i64) -> Result<()> {
    // Defer each attempt separately. A slow receipt cannot hold the next
    // transaction behind it, including after a cancelled worker pass.
    let pending = due_proofs(pool, s, net, now).await?;
    let mut reads = ProofReads::default();
    // Reserve recovery time between ordinary attempts. Even a full
    // backlog cannot starve this pass, and each height has one result.
    let mut recovery_due = true;
    for (i, value) in pending.into_iter().enumerate() {
        if i == 1 {
            recover_headers(pool, s, net, rpc, now, &mut reads).await?;
            recovery_due = false;
        }
        let mut f: Fact = serde_json::from_value(value.clone())?;
        let claim=sqlx::query("UPDATE credits.shop_activity_proof SET due=$5 WHERE live=$1 AND network=$2 AND block_number=$3 AND log_index=$4 AND due<=$6 AND epoch=$7 AND fact=$8")
            .bind(s.live).bind(net.db_name()).bind(f.block_number).bind(f.log_index).bind(now+60).bind(now).bind(s.activation).bind(&value).execute(pool).await?;
        if claim.rows_affected() == 0 {
            continue;
        }
        if f.facts["unresolved"] == true {
            if now - f.block_time < 86400 {
                continue;
            }
            tracing::warn!(
                network = net.db_name(),
                "unresolved Shop observation expired"
            );
        } else if !trade_ready(&mut *pool.acquire().await?, net, &mut f).await? {
            if now - f.block_time < super::FRESH {
                continue;
            }
            tracing::debug!(
                network = net.db_name(),
                "trade without Shop coverage at expiry"
            );
        } else {
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(4),
                enrich(pool, &mut f, net, s, rpc, &mut reads),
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
                consume(pool, s, net, &value, now + 60, Some(&event)).await?;
                continue;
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
        }
        consume(pool, s, net, &value, now + 60, None).await?;
    }
    if recovery_due {
        recover_headers(pool, s, net, rpc, now, &mut reads).await?;
    }
    Ok(())
}

// The lease identifies the attempt, and the exact fact identifies its
// inputs. A second lane can add stronger evidence during the RPC call.
// Consume and admit in one transaction or leave the successor intact.
pub(super) async fn consume(
    pool: &PgPool,
    s: &Settings,
    net: ChainNet,
    fact: &Value,
    due: i64,
    event: Option<&Event>,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    super::ledger::fence(&mut tx, s).await?;
    let claimed = sqlx::query(
        "DELETE FROM credits.shop_activity_proof WHERE live=$1 AND network=$2
      AND block_number=$3 AND log_index=$4 AND due=$5 AND epoch=$6 AND fact=$7",
    )
    .bind(s.live)
    .bind(net.db_name())
    .bind(fact["block_number"].as_i64())
    .bind(fact["log_index"].as_i64())
    .bind(due)
    .bind(s.activation)
    .bind(fact)
    .execute(&mut *tx)
    .await?;
    let mut changed = false;
    if claimed.rows_affected() == 1
        && let Some(e) = event
    {
        // A replay can repair a known identity only. It cannot create
        // a new dispatch for a previously unseen sibling in the receipt.
        // A newly proven ordinal supersedes any previous owner of the
        // physical log, even when that ordinal cannot open a new card.
        if fact["facts"]["relocation"] == true {
            super::clear_displaced(&mut tx, s, e).await?;
        }
        if fact["facts"]["relocation"]!=true || sqlx::query_scalar::<_,bool>(
            "SELECT EXISTS(SELECT FROM credits.shop_activity WHERE live=$1 AND epoch=$2 AND identity=$3)")
            .bind(s.live).bind(s.activation).bind(&e.identity).fetch_one(&mut *tx).await? {
            changed = super::admit_in(&mut tx, s, e).await?;
        }
    }
    tx.commit().await?;
    if changed && let Some(e) = event {
        super::decorate(pool, s, e);
    }
    Ok(())
}

// A delivery outcome is not evidence that a sale survived a rebuild.
// Read the day's anchors and each network's admitted source on the same
// snapshot. Reuse the intake filters, including the independent raw lane.
pub(super) async fn recap_omissions(
    conn: &mut sqlx::PgConnection,
    live: bool,
    day: i64,
) -> Result<(Vec<String>, bool)> {
    let mut omit = Vec::new();
    let mut incomplete:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM credits.shop_activity
        WHERE live=$1 AND kind='sale' AND state='pending' AND batch IS NULL AND canonical IS NULL AND data?'block'
          AND coalesce(canonical_time,occurred)>=$2 AND coalesce(canonical_time,occurred)<$2 + 86400::bigint)
        OR EXISTS(SELECT FROM credits.shop_activity_proof q
        WHERE q.live=$1 AND (((fact->>'block_time')::bigint >= $2 AND (fact->>'block_time')::bigint < $2 + 86400::bigint)
        OR (fact->'facts'->'observedDays') ? (($2::bigint / 86400)::text)
        OR EXISTS(SELECT FROM credits.shop_activity a WHERE a.live=q.live AND a.epoch=q.epoch AND a.kind='sale'
            AND a.data->>'network'=q.network AND a.data->>'hash'=q.fact->>'tx_hash'
            AND coalesce(a.canonical_time,a.occurred)>=$2 AND coalesce(a.canonical_time,a.occurred)<$2 + 86400::bigint)))")
        .bind(live).bind(day).fetch_one(&mut *conn).await?;
    for net in [ChainNet::Ethereum, ChainNet::Matic] {
        let (sales, raw, collection, generation) = heights(conn, net).await?;
        // A publication can change between the last scan and recap. No
        // repair is queued yet in that snapshot, even for a moved sale.
        for (lane, height, revision) in [
            ("sale", sales, generation.map(|g| g.to_string())),
            ("raw", raw, trade_revision(conn, net).await?),
            ("collection", collection, None),
        ] {
            if lane == "collection" && net != ChainNet::Matic {
                continue;
            }
            let scanned: Option<(i64,Option<String>)> = sqlx::query_as(
                "SELECT position,revision FROM credits.shop_activity_progress WHERE live=$1 AND source=$2 AND repair_after IS NULL",
            )
            .bind(live)
            .bind(format!("{}:{lane}", net.db_name()))
            .fetch_optional(&mut *conn).await?;
            incomplete |= height
                .zip(scanned)
                .is_none_or(|(published, (position, seen))| {
                    position < published
                        || seen != revision
                        || (lane != "collection" && revision.is_none())
                });
        }
        let events = sqlx::query_as::<_, Event>(
            "SELECT identity,kind,coalesce(canonical_time,occurred) AS occurred,due,data||coalesce(canonical,'{}'::jsonb) AS data,batch FROM credits.shop_activity
            WHERE live=$1 AND coalesce(canonical_time,occurred) >= $2 AND coalesce(canonical_time,occurred) < $2 + 86400::bigint AND data?'block'
            AND data->>'network'=$3 AND kind IN ('sale','collection') AND canonical IS NOT NULL",
        )
        .bind(live)
        .bind(day)
        .bind(net.db_name())
        .fetch_all(&mut *conn)
        .await?;
        for e in events {
            if e.data["pendingHeader"] == true {
                incomplete = true;
                omit.push(e.identity);
                continue;
            }
            let block = e.data["block"].as_i64().context("missing block")?;
            let index = e.data["index"].as_i64().context("missing log")?;
            let lanes = if e.kind == "collection" {
                vec![("collection", collection)]
            } else if e.field("venue") == "trade" {
                vec![("sale", sales), ("raw", raw)]
            } else {
                vec![("sale", sales)]
            };
            let mut found = false;
            for (lane, height) in lanes {
                if height.is_none_or(|h| h < block) {
                    incomplete = true;
                    continue;
                }
                for mut f in rows(conn, net, block - 1, block, lane).await? {
                    if f.block_time != e.occurred
                        || i64::from(f.log_index) != index
                        || f.kind != e.field("venue")
                        || (f.kind == "trade" && f.facts["signature"] != e.data["signature"])
                    {
                        continue;
                    }
                    if f.kind == "collection" {
                        found = f.venue == e.field("contract");
                    } else if f.tx_hash == e.field("hash") {
                        found = f.facts["payment"] == true
                            || (f.kind == "trade" && trade_ready(conn, net, &mut f).await?);
                    }
                    if found {
                        break;
                    }
                }
                if found {
                    break;
                }
            }
            if !found {
                omit.push(e.identity)
            }
        }
    }
    Ok((omit, incomplete))
}

// A page can commit while another page, or another publication, is
// still outstanding. Check the source and completed scan at reservation
// as well as before the RPC. Never hold a transaction across that RPC.
pub(super) async fn revision_ready(
    conn: &mut sqlx::PgConnection,
    s: &Settings,
    e: &Event,
) -> Result<bool> {
    let evidence = &e.data["validation"];
    let Some(block) = evidence["block"].as_i64() else {
        return Ok(true);
    };
    let net = ChainNet::parse(e.field("network")).context("invalid network")?;
    let (sale, raw, collection, generation) = heights(conn, net).await?;
    let height = match evidence["sourceKind"].as_str().unwrap_or_default() {
        "raw" => raw,
        "collection" => collection,
        _ => sale,
    };
    if height.is_none_or(|h| h < block) {
        return Ok(false);
    }
    let (lane, proof) = if evidence["sourceKind"] == "raw" {
        ("raw", &evidence["rawRevision"])
    } else {
        ("sale", &evidence["generation"])
    };
    let Some(stamp) = proof.as_str() else {
        return Ok(true);
    };
    let current = if lane == "raw" {
        trade_revision(conn, net).await?
    } else {
        generation.map(|g| g.to_string())
    };
    if current.as_deref() != Some(stamp) {
        return Ok(false);
    }
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM credits.shop_activity_progress
        WHERE live=$1 AND source=$2 AND revision=$3 AND repair_after IS NULL AND position>=$4)",
    )
    .bind(s.live)
    .bind(format!("{}:{lane}", net.db_name()))
    .bind(stamp)
    .bind(block)
    .fetch_one(conn)
    .await?)
}

// Recheck publication ownership and canonical block hash after waiting
// for the window. Keep RPC outside the queue transaction.
pub(super) async fn current(
    pool: &PgPool,
    s: &Settings,
    http: &crate::http::Outbound,
    e: &Event,
) -> Result<Option<bool>> {
    let validation = &e.data["validation"];
    let Some(block) = validation["block"].as_i64() else {
        if e.data["block"].is_number() {
            return Ok(None);
        }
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
    if !revision_ready(&mut tx, s, e).await? {
        return Ok(None);
    }
    tx.commit().await?;
    let i = usize::from(net == ChainNet::Matic);
    let rpc = Rpc::at(http, &s.endpoints[i]);
    let header = rpc.block_header(u64::try_from(block)?).await?;
    Ok(Some(
        validation["blockTime"] == header.timestamp
            && validation["blockHash"]
                .as_str()
                .is_some_and(|h| header.hash.eq_ignore_ascii_case(h)),
    ))
}

pub(super) async fn resolve(pool: &PgPool, s: &Settings) -> Result<()> {
    let live = s.live;
    // Bound the backend as well as dispatch's wall clock. Delay optional
    // profile work until the sale changes are visible.
    let mut tx = pool.begin().await?;
    sqlx::query(
        "SELECT set_config('statement_timeout','1s',true),set_config('lock_timeout','100ms',true)",
    )
    .execute(&mut *tx)
    .await?;
    let mut decorate = Vec::new();
    let pending=sqlx::query_as::<_,Event>("SELECT identity,kind,occurred,due,data||jsonb_build_object('validation',canonical) AS data,batch FROM credits.shop_activity
        WHERE live=$1 AND epoch=$2 AND state='pending' AND kind='sale' AND data?'funding' AND jsonb_typeof(canonical->'funding')='object' AND batch IS NULL ORDER BY due LIMIT 50")
        .bind(live).bind(s.activation).fetch_all(&mut *tx).await?;
    for e in pending {
        let funding = &e.data["validation"]["funding"];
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
                    SELECT FROM shop.trades t LEFT JOIN shop.trade_chain_state d ON d.trade_id=t.id WHERE t.id=CASE WHEN l.trade_id ~* '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$' THEN l.trade_id::uuid END AND t.chain_id=137 AND
                       $8 IN (t.hashed_signature,d.digest) AND lower(t.network)='matic'
                       AND lower(t.contract)=$9 AND t.signer=$10))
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
            .bind(salts).bind(e.field("hash")).bind(buyer).bind(e.data["validation"]["block"].as_i64()).bind(funding["manager"].as_str())
            .bind(funding["coverage"].as_str()).bind(&e.data["lines"]).bind(e.data["signature"].as_str()).bind(e.data["marketplace"].as_str()).bind(e.data["signer"].as_str()).fetch_optional(&mut *tx).await?;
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
        let updated=sqlx::query("UPDATE credits.shop_activity SET data=(data-'funding')||$3 WHERE live=$1 AND epoch=$4 AND identity=$2 AND state='pending' AND batch IS NULL AND canonical=$5 AND data?'funding'")
            .bind(live).bind(&e.identity).bind(patch).bind(s.activation).bind(&e.data["validation"]).execute(&mut *tx).await?;
        if updated.rows_affected() == 1 {
            decorate.push((e.identity, buyer.to_owned()));
        }
    }
    tx.commit().await?;
    for (identity, buyer) in decorate {
        super::cards::decorate(pool.clone(), live, identity, buyer);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::admit;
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

    #[tokio::test]
    async fn a_trade_waits_for_a_later_watch_after_the_cursor_has_advanced() {
        let Some(db) = crate::test_db::OwnDatabase::create("activity_watch").await else {
            return;
        };
        let pool = &db.pool;
        let s = super::super::tests::config();
        let at = Utc::now().timestamp();
        let venue = trade_events::marketplaces(NET)[0].0;
        let contract = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let hash = format!("0x{:064x}", 7);
        let raw = json!({"sent":[{"assetType":"3","contractAddress":contract,"value":"1"}],
          "received":[{"assetType":"3","contractAddress":"0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","value":"2"}]});
        sqlx::query("INSERT INTO shop.trade_event(network,block_number,log_index,block_time,marketplace_address,kind,caller,hashed_signature,tx_hash,assets)
          VALUES('matic',42,2,$1,$2,'traded',$3,$4,$4,$5)").bind(at).bind(venue).bind(contract).bind(&hash).bind(raw).execute(pool).await.unwrap();
        sale_fold::test_support::publish(pool, NET, 42).await;
        observe(pool, &s, NET, at - 10, 41, at).await.unwrap();
        observe(pool, &s, NET, at - 10, 42, at).await.unwrap();
        let load = || {
            sqlx::query_scalar::<_, Value>(
                "SELECT fact FROM credits.shop_activity_proof WHERE network='matic'",
            )
            .fetch_one(pool)
        };
        let mut f: Fact = serde_json::from_value(load().await.unwrap()).unwrap();
        assert!(
            !trade_ready(&mut pool.acquire().await.unwrap(), NET, &mut f)
                .await
                .unwrap()
        );
        sqlx::query("INSERT INTO shop.nft_contract(network,contract_address,walked_from_block) VALUES('matic',$1,41)").bind(contract).execute(pool).await.unwrap();
        observe(pool, &s, NET, at - 10, 42, at + 10).await.unwrap();
        let mut f: Fact = serde_json::from_value(load().await.unwrap()).unwrap();
        assert!(
            trade_ready(&mut pool.acquire().await.unwrap(), NET, &mut f)
                .await
                .unwrap()
        );
        assert_eq!(f.facts["lines"].as_array().unwrap().len(), 1);
        f.facts["block"] = json!(42);
        f.facts["index"] = json!(2);
        f.facts["venue"] = json!("trade");
        f.facts["network"] = json!("matic");
        f.facts["hash"] = json!(hash);
        let e = Event {
            identity: format!("sale:137:{hash}:0"),
            kind: "sale".into(),
            occurred: at,
            due: at,
            data: f.facts,
            batch: None,
        };
        for _ in 0..2 {
            admit(pool, &s, &e).await.unwrap()
        }
        assert_eq!(
            super::super::ledger::recap(pool, false, at - 20)
                .await
                .unwrap()["sales"],
            1
        );
        db.drop().await;
    }

    #[tokio::test]
    async fn a_released_name_buy_and_its_restoration_hide_the_executor() {
        let Some(db) = crate::test_db::OwnDatabase::create("activity_broker").await else {
            return;
        };
        let pool = &db.pool;
        let at = Utc::now().timestamp();
        let net = ChainNet::Ethereum;
        let s = super::super::tests::config();
        let executor = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let venue = "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let hash = format!("0x{:064x}", 3);
        sqlx::query("INSERT INTO shop.sale_execution(network,block_number,log_index,tx_hash,venue,kind,block_time) VALUES('ethereum',42,1,$1,$2,'name_fee',$3)")
         .bind(&hash).bind(venue).bind(at).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO shop.name_purchase VALUES($1,42,1,$2,$3,$1,100,'testname',$4)")
            .bind(venue)
            .bind(at)
            .bind(executor)
            .bind(&hash)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO shop.sale_payment(network,block_number,log_index,ordinal,currency,gross,payer,settled) VALUES('ethereum',42,1,0,$1,100,$2,true)")
         .bind(listings::mana_token(1)).bind(executor).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO shop.broker_purchases(released_tx_hashes,collection,escrow_address,price_wei,chain_id,mode,status)
         VALUES(ARRAY[$1],$2,$3,100,1,'name-mint','error')").bind(&hash).bind(venue).bind(executor).execute(pool).await.unwrap();
        for restored in [false, true] {
            if restored {
                sqlx::query("UPDATE shop.broker_purchases SET tx_hash=$1,released_tx_hashes=NULL")
                    .bind(&hash)
                    .execute(pool)
                    .await
                    .unwrap();
            }
            let mut f = rows(&mut pool.acquire().await.unwrap(), net, 41, 42, "sale")
                .await
                .unwrap()
                .pop()
                .unwrap();
            assert_eq!(f.facts["payer"], executor);
            assert_eq!(f.facts["broker"], true);
            f.facts["direct"] = json!(true);
            label_lines(net, &mut f);
            funding(&s, net, &mut f, &[]);
            let e = Event {
                identity: format!("sale:1:{hash}:0"),
                kind: "sale".into(),
                occurred: at,
                due: at,
                data: f.facts,
                batch: None,
            };
            let card = super::super::cards::render(&s, std::slice::from_ref(&e)).to_string();
            assert!(card.contains("Buyer unavailable") && !card.contains(executor));
            admit(pool, &s, &e).await.unwrap();
        }
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM credits.shop_activity")
                .fetch_one(pool)
                .await
                .unwrap(),
            1
        );
        db.drop().await;
    }

    #[tokio::test]
    async fn a_proof_consumer_cannot_discard_newer_sale_evidence() {
        let Some(db) = crate::test_db::OwnDatabase::create("activity_handoff_proof").await else {
            return;
        };
        let pool = &db.pool;
        let s = super::super::tests::config();
        let at = Utc::now().timestamp();
        super::super::ledger::start(pool, false, at - 20, 0)
            .await
            .unwrap();
        let mut f = bought(1);
        f.kind = "trade".into();
        f.block_time = at;
        f.facts = json!({"sourceKind":"raw","method":"unknown"});
        queue(&mut pool.acquire().await.unwrap(), &s, NET, f.clone(), at)
            .await
            .unwrap();
        let prior: Value =
            sqlx::query_scalar("UPDATE credits.shop_activity_proof SET due=$1 RETURNING fact")
                .bind(at + 60)
                .fetch_one(pool)
                .await
                .unwrap();
        f.facts = json!({"sourceKind":"sale","method":"MANA","payment":true});
        // Make both attempts share the same deadline. Only the exact fact
        // comparison can distinguish this claim from the stale one.
        queue(&mut pool.acquire().await.unwrap(), &s, NET, f, at + 60)
            .await
            .unwrap();
        let mut parent = Event {
            identity: "sale:137:0x11:1".into(),
            kind: "sale".into(),
            occurred: at,
            due: at,
            data: prior["facts"].clone(),
            batch: None,
        };
        consume(pool, &s, NET, &prior, at + 60, Some(&parent))
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM credits.shop_activity")
                .fetch_one(pool)
                .await
                .unwrap(),
            0
        );
        let successor: Value = sqlx::query_scalar("SELECT fact FROM credits.shop_activity_proof")
            .fetch_one(pool)
            .await
            .unwrap();
        parent.data = successor["facts"].clone();
        for _ in 0..2 {
            consume(pool, &s, NET, &successor, at + 60, Some(&parent))
                .await
                .unwrap();
        }
        let rows: Vec<(bool, bool, String)> =
            sqlx::query_as("SELECT saw_raw,saw_sale,data->>'method' FROM credits.shop_activity")
                .fetch_all(pool)
                .await
                .unwrap();
        assert_eq!(rows, [(true, true, "MANA".to_owned())]);
        assert_eq!(
            super::super::delivery::reserve(pool, &s, at, Some(&[parent]))
                .await
                .unwrap()
                .len(),
            1
        );
        assert!(
            super::super::delivery::reserve(pool, &s, at + 5, None)
                .await
                .unwrap()
                .is_empty()
        );
        db.drop().await;
    }
}

#[cfg(test)]
mod rebound_tests {
    use super::*;
    #[test]
    fn swapping_two_buys_preserves_log_count_but_fails_event_evidence() {
        let venue = Deployments::mainnet(ChainNet::Matic).markets[0].0;
        let wallet = format!("0x{:040x}", 1);
        let token = format!("0x{:040x}", 2);
        let log = |order: u64, amount: u64| {
            serde_json::from_value::<RpcLog>(json!({
          "address":venue,"blockNumber":"0x2a","logIndex":"0x5","transactionHash":format!("0x{:064x}",7),
          "topics":[nft_index::TOPIC_ORDER_SUCCESSFUL,format!("0x{:064x}",42),format!("0x{:064x}",1),format!("0x{:064x}",1)],
          "data":format!("0x{order:064x}{:064x}{amount:064x}",2)
        })).unwrap()
        };
        let fact = Fact {
            block_number: 42,
            log_index: 5,
            block_time: 100,
            tx_hash: format!("0x{:064x}", 7),
            kind: "order".to_owned(),
            venue: venue.to_owned(),
            facts: json!({"executionId":format!("0x{:064x}",9),"lines":[{"contract":token,"token":"42","recipient":wallet}],
              "consideration":[[0,"mana","100",wallet,wallet]]}),
        };
        verify_execution(&fact, &log(9, 100)).unwrap();
        assert!(verify_execution(&fact, &log(9, 200)).is_err());
        assert!(verify_execution(&fact, &log(10, 100)).is_err());
        let mut replacement = fact.clone();
        replacement.facts["executionId"] = json!(format!("0x{:064x}", 10));
        assert!(!matches_observation(&fact, &replacement));
    }
}

#[cfg(test)]
mod store_replay {
    use super::*;
    const LOCAL: &str = "0x0000000000000000000000000000000000000001";
    const FOREIGN: &str = "0x0000000000000000000000000000000000000002";
    const BUYER: &str = "0x0000000000000000000000000000000000000003";
    async fn store_fixture(pool: &PgPool, mixed: bool) -> (Fact, RpcLog) {
        let hash = format!("0x{:064x}", 7);
        let mut items = Vec::new();
        if mixed {
            items.push((FOREIGN, 9u64, 130u128, BUYER));
        }
        items.push((LOCAL, 15, 100, BUYER));
        let log = sales_index::tests::bought_log(&items, &hash, 42, 5);
        sqlx::query("INSERT INTO shop.collections(network,contract_address,chain_id,name,creator,owner,urn,is_completed,is_approved,is_editable,created_at,updated_at,reviewed_at,mirrored_at) VALUES('matic',$1,137,'collection',$1,$1,'urn:fixture',true,true,true,1,1,1,now())").bind(LOCAL).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO shop.sale_execution(network,block_number,log_index,tx_hash,venue,kind,block_time) VALUES('matic',42,5,$1,$2,'store',100)").bind(&hash).bind(sales_index::STORE_MATIC).execute(pool).await.unwrap();
        for (i, (c, item, price, to)) in items.iter().enumerate() {
            sqlx::query("INSERT INTO shop.store_sale_line(block_number,bought_log,block_time,ordinal,tx_hash,contract_address,item_id,beneficiary,price) VALUES(42,5,100,$1,$2,$3,$4::bigint,$5,$6::bigint)").bind(i32::try_from(i).unwrap()).bind(&hash).bind(c).bind(i64::try_from(*item).unwrap()).bind(to).bind(i64::try_from(*price).unwrap()).execute(pool).await.unwrap();
            if *c == LOCAL {
                sqlx::query("INSERT INTO shop.sale_payment(network,block_number,log_index,ordinal,currency,gross,payer,beneficiary) VALUES('matic',42,5,$1,$2,$3::bigint,NULL,NULL)").bind(i32::try_from(i).unwrap()).bind(LOCAL).bind(i64::try_from(*price).unwrap()).execute(pool).await.unwrap();
            }
        }
        let fact = rows(
            &mut pool.acquire().await.unwrap(),
            ChainNet::Matic,
            41,
            42,
            "sale",
        )
        .await
        .unwrap()
        .pop()
        .unwrap();
        (fact, log)
    }
    #[tokio::test]
    async fn mixed_store_receipt_rebound() {
        let Some(db) = crate::test_db::OwnDatabase::create("activity_store_mixed").await else {
            return;
        };
        let (f, log) = store_fixture(&db.pool, true).await;
        assert_eq!(f.facts["lines"].as_array().unwrap().len(), 1);
        assert_eq!(f.facts["lines"][0]["ordinal"], 1);
        assert_eq!(
            sales_index::decode_bought(&log).unwrap().unwrap().1.len(),
            2
        );
        let result = verify_execution(&f, &log);
        let foreign =
            sales_index::tests::bought_log(&[(FOREIGN, 9, 130, BUYER)], &f.tx_hash, 42, 4);
        unique_rebound(ChainNet::Matic, &f, &[foreign, log.clone()], 1).unwrap();
        assert!(unique_rebound(ChainNet::Matic, &f, &[log.clone(), log.clone()], 1).is_err());
        let altered = sales_index::tests::bought_log(
            &[(FOREIGN, 9, 130, BUYER), (LOCAL, 15, 101, BUYER)],
            &f.tx_hash,
            42,
            5,
        );
        assert!(verify_execution(&f, &altered).is_err());
        assert!(!f.facts["lines"].to_string().contains(FOREIGN));
        db.drop().await;
        assert!(
            result.is_ok(),
            "one verified Shop line (ordinal 1), two receipt lines: {result:?}"
        );
    }
    #[tokio::test]
    async fn store_settlement_progress() {
        let Some(db) = crate::test_db::OwnDatabase::create("activity_store_refine").await else {
            return;
        };
        let (old, log) = store_fixture(&db.pool, false).await;
        assert!(verify_execution(&old, &log).is_ok());
        sqlx::query("UPDATE shop.sale_payment SET settled=true,payer=$1,beneficiary=$2")
            .bind(BUYER)
            .bind(LOCAL)
            .execute(&db.pool)
            .await
            .unwrap();
        let new = rows(
            &mut db.pool.acquire().await.unwrap(),
            ChainNet::Matic,
            41,
            42,
            "sale",
        )
        .await
        .unwrap()
        .pop()
        .unwrap();
        assert!(verify_execution(&new, &log).is_ok());
        let matched = matches_observation(&old, &new);
        let mut candidate = new.clone();
        let mut settings = super::super::tests::config();
        std::sync::Arc::get_mut(&mut settings).unwrap().manager = Some(FOREIGN.to_owned());
        candidate.facts["currency"] = json!(listings::mana_token(137));
        funding(&settings, ChainNet::Matic, &mut candidate, &[log]);
        assert_eq!(candidate.facts["address"], BUYER);
        assert_eq!(candidate.facts["method"], "MANA");
        db.drop().await;
        assert!(
            matched,
            "same Bought bytes, before={:?} after={:?}",
            old.facts["consideration"], new.facts["consideration"]
        );
    }

    #[test]
    fn historical_overlap_never_proves_payment() {
        let mut f = Fact {
            block_number: 42,
            log_index: 1,
            tx_hash: "hash".to_owned(),
            block_time: 100,
            kind: "trade".to_owned(),
            venue: LOCAL.to_owned(),
            facts: json!({"sourceKind":"raw","trackedBoth":true,"payer":BUYER,"gross":"100","currency":listings::mana_token(137)}),
        };
        let mut settings = super::super::tests::config();
        std::sync::Arc::get_mut(&mut settings).unwrap().manager = Some(FOREIGN.to_owned());
        funding(&settings, ChainNet::Matic, &mut f, &[]);
        assert_eq!(f.facts["method"], "unknown");
        assert!(f.facts["address"].is_null());
    }
    #[test]
    fn traded_caller_must_match_the_selected_receipt() {
        let venue = trade_events::marketplaces(ChainNet::Matic)[0].0;
        let log = |caller| {
            trade_events::tests::traded_log(42, 5, venue, caller, BUYER, "0x1234", 1, false)
        };
        let original = log(LOCAL);
        let decoded = trade_events::decode_log(&original, 100).unwrap().unwrap();
        let fact = Fact {
            block_number: 42,
            log_index: 5,
            block_time: 100,
            tx_hash: "hash".into(),
            kind: "trade".into(),
            venue: venue.into(),
            facts: json!({"raw":decoded.assets,"signature":decoded.hashed_signature,"signer":BUYER,"marketplace":venue,"caller":LOCAL}),
        };
        verify_trade(&fact, &original).unwrap();
        assert!(verify_trade(&fact, &log(FOREIGN)).is_err());
        let mut next = fact.clone();
        next.facts["caller"] = json!(FOREIGN);
        assert!(!matches_observation(&fact, &next));
    }

    #[test]
    fn same_price_bid_requires_its_own_id() {
        let accepted = |id| {
            sales_index::tests::bid_accepted_log(
                LOCAL,
                U256::from(42),
                BUYER,
                FOREIGN,
                id,
                100,
                42,
                5,
            )
        };
        let f = Fact {
            block_number: 42,
            log_index: 5,
            block_time: 100,
            tx_hash: "hash".to_owned(),
            kind: "bid".to_owned(),
            venue: sales_index::BID_V2_MATIC.to_owned(),
            facts: json!({"executionId":format!("0x{}","09".repeat(32)),
            "lines":[{"contract":LOCAL,"token":"42","recipient":BUYER}],"consideration":[[0,"mana","100",BUYER,FOREIGN]]}),
        };
        verify_execution(&f, &accepted(9)).unwrap();
        assert!(verify_execution(&f, &accepted(10)).is_err());
    }
}
