//! The DCL NAME authority over the nft index ([`IndexNames`]): the
//! DCLRegistrar rows of `shop.nft` (Ethereum, `ens_subdomain` from
//! NameRegistered, `owner` from the transfers), each read in ONE statement
//! with the Ethereum cursor that says whether they may be trusted for the
//! read's purpose (a statement sees one snapshot at any isolation level, so a
//! read runs on a pooled connection or on a session the caller holds):
//!
//! - [`Purpose::Authorize`] requires a fresh publication for the served
//!   chain and no registrar event beyond its folded height.
//! - [`Purpose::Display`]: [`super::owned_items::Rule::Fresh`]: complete and
//!   published within [`chain_walk::READY_WINDOW`].
//!
//! Every answer carries the [`Observation`] of its read. A memo files it
//! under that observation and asks [`IndexNames::still_current`] on every
//! hit, which reads the cursor again. Labels arrive bare (no `.dcl.eth`) and
//! are compared lowercased; nothing here strips a suffix.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgConnection, PgPool, Row};

use crate::chain_index::names::{
    Answer, NameAuthority, NamesError, Observation, OwnedName, Purpose,
};

use super::chain_walk::{self, CURSOR_COLUMNS, ChainNet, Cursor, INDEXER_NFT};
use super::nft_index::Catalogue;
#[cfg(test)]
use super::nft_index::DCL_REGISTRAR;

/// The nft index as the DCL NAME authority.
pub struct IndexNames {
    pool: PgPool,
    catalogue: Catalogue,
}

impl IndexNames {
    pub fn new(pool: PgPool) -> Self {
        Self::for_catalogue(pool, Catalogue::Mainnet)
    }

    pub fn for_catalogue(pool: PgPool, catalogue: Catalogue) -> Self {
        Self { pool, catalogue }
    }

    async fn conn(&self) -> Result<sqlx::pool::PoolConnection<sqlx::Postgres>, NamesError> {
        self.pool.acquire().await.map_err(failed)
    }
}

/// Whether `cursor` may be trusted for `purpose` at `now`. `names_walked`:
/// whether the walk holds a NAME registrar event past the published fold
/// (a pass between walking and publishing it).
fn holds_on(
    catalogue: Catalogue,
    cursor: &Cursor,
    names_walked: bool,
    purpose: Purpose,
    now: DateTime<Utc>,
) -> bool {
    cursor.indexer == INDEXER_NFT
        && cursor.network == ChainNet::Ethereum.db_name()
        && chain_walk::fresh_fold_on(cursor, catalogue.chain_id(ChainNet::Ethereum), now).is_some()
        && (purpose == Purpose::Display || !names_walked)
}

/// The observation of a cursor that holds: its published fold.
pub(crate) fn observation(cursor: &Cursor) -> Option<Observation> {
    let (block, at) = cursor.folded_block.zip(cursor.folded_at)?;
    Some(Observation {
        folded_block: block,
        folded_at_us: at.and_utc().timestamp_micros(),
    })
}

fn not_established(purpose: Purpose) -> NamesError {
    NamesError::NotEstablished(match purpose {
        Purpose::Authorize => "DCL NAMEs read the ethereum nft index, which has walked a NAME registrar event it has not published or is not published (catching up, rewound after a reorg, quarantined, or MARKETPLACE_NFT_INDEX_ENABLED off): NAME ownership cannot be established".to_string(),
        Purpose::Display => "DCL NAMEs read the ethereum nft index, which is not published (catching up, rewound after a reorg, stopped, or MARKETPLACE_NFT_INDEX_ENABLED off)".to_string(),
    })
}

/// A read of the index that did not answer: [`NamesError::Transient`] when
/// asking again may clear it
/// ([`crate::chain_index::names::transient_fault`]), else
/// [`NamesError::Failed`].
fn failed(e: sqlx::Error) -> NamesError {
    failed_reading("ethereum nft index", e)
}

fn failed_reading(what: &str, e: sqlx::Error) -> NamesError {
    crate::db::read_scope::observe(&e);
    if crate::chain_index::names::transient_fault(&e) {
        NamesError::Transient(format!("{what}: {e}"))
    } else {
        NamesError::Failed(format!("{what}: {e}"))
    }
}

/// The Ethereum nft cursor (`c`) as a NAME read selects it beside its rows,
/// every row carrying it: its columns, and `names_walked`, whether the walk
/// holds an event of the registrar (`registrar`, a bind placeholder) past
/// the published fold. A pass commits its walked events with its
/// `last_block`, so the statement's snapshot sees both or neither.
fn cursor_select(registrar: &str) -> String {
    let columns = CURSOR_COLUMNS
        .split(", ")
        .map(|column| format!("c.{column}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{columns}, EXISTS (SELECT 1 FROM shop.nft_event e \
             WHERE e.network = 'ethereum' AND e.contract_address = {registrar} \
               AND e.block_number > c.folded_block AND e.block_number <= c.last_block) AS names_walked"
    )
}

/// The cursor a one-statement read carried (and whether it walked a
/// registrar event past its fold), `None` when there is none (the
/// statement then returned no row).
fn cursor_of(rows: &[PgRow]) -> Result<Option<(Cursor, bool)>, NamesError> {
    rows.first()
        .map(|row| Ok((Cursor::from_row(row)?, row.try_get("names_walked")?)))
        .transpose()
        .map_err(failed)
}

/// `cursor` checked for `purpose` at `now`: its observation, or the refusal.
fn checked(
    catalogue: Catalogue,
    cursor: Option<(Cursor, bool)>,
    purpose: Purpose,
    now: DateTime<Utc>,
) -> Result<Observation, NamesError> {
    cursor
        .filter(|(c, walked)| holds_on(catalogue, c, *walked, purpose, now))
        .and_then(|(c, _)| observation(&c))
        .ok_or_else(|| not_established(purpose))
}

/// The Ethereum cursor read on `conn`, checked for `purpose`.
pub(crate) async fn check(
    catalogue: Catalogue,
    conn: &mut PgConnection,
    purpose: Purpose,
    now: DateTime<Utc>,
) -> Result<Observation, NamesError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {cursor} FROM shop.chain_cursor c WHERE c.indexer = $1 AND c.network = 'ethereum'",
        cursor = cursor_select("$2")
    )))
    .bind(INDEXER_NFT)
    .bind(catalogue.registrar())
    .fetch_all(conn)
    .await
    .map_err(|e| failed_reading("ethereum nft cursor", e))?;
    checked(catalogue, cursor_of(&rows)?, purpose, now)
}

/// The NAMEs the owners in `$1` (lowercased) hold, `$2` the registrar, `$3`
/// now (unix ms): minted spelling, the price of the token's open, unexpired
/// legacy order when its seller still holds it, and the subgraph's order key
/// (by NFT id, `<contract>-<token id>` as text). One statement for
/// [`owned_on`], [`owned_of_on`] and [`read_owned_names_of`]. It states
/// `nft_owner_items_idx`'s predicate (`transferred_block >= 0`, which every
/// row meets: the fold writes a block number), so each owner is probed by
/// `(owner, 'ethereum', registrar)` on that index rather than through all its
/// tokens on `nft_owner_idx`.
const OWNED_NAMES_SQL: &str = "\
SELECT n.owner, n.ens_subdomain AS name, n.contract_address AS name_contract, n.token_id::text AS name_token, \
       o.price::text AS price, n.contract_address || '-' || n.token_id::text AS sort_key \
FROM shop.nft n \
LEFT JOIN shop.nft_order o ON o.network = n.network AND o.contract_address = n.contract_address \
    AND o.token_id = n.token_id AND o.status = 'open' AND o.expires_at > $3 AND o.seller = n.owner \
WHERE n.owner = ANY($1) AND n.network = 'ethereum' AND n.contract_address = $2 AND n.transferred_block >= 0 \
  AND n.ens_subdomain IS NOT NULL";

fn owned_name(r: &PgRow) -> Option<OwnedName> {
    Some(OwnedName {
        name: r.get::<Option<String>, _>("name")?,
        contract_address: r.get("name_contract"),
        token_id: r.get("name_token"),
        price: r.get("price"),
    })
}

/// The NAMEs `owner` holds ([`OWNED_NAMES_SQL`]), read on `conn` in one
/// statement with the cursor.
async fn owned_on(
    catalogue: Catalogue,
    conn: &mut PgConnection,
    owner: &str,
    purpose: Purpose,
) -> Result<Answer<Arc<Vec<OwnedName>>>, NamesError> {
    let now = Utc::now();
    let read = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {cursor}, x.name, x.name_contract, x.name_token, x.price \
         FROM shop.chain_cursor c \
         LEFT JOIN LATERAL ({OWNED_NAMES_SQL}) x ON true \
         WHERE c.indexer = $4 AND c.network = 'ethereum' \
         ORDER BY x.sort_key",
        cursor = cursor_select("$2")
    )))
    .bind(vec![owner.to_lowercase()])
    .bind(catalogue.registrar())
    .bind(now.timestamp_millis())
    .bind(INDEXER_NFT)
    .fetch_all(conn);
    let rows = crate::db::read_scope::named("names.owned", read)
        .await
        .map_err(failed)?;
    let observed = checked(catalogue, cursor_of(&rows)?, purpose, now)?;
    Ok(Answer {
        value: Arc::new(rows.iter().filter_map(owned_name).collect()),
        observation: Some(observed),
    })
}

/// Every lowercased label's distinct live holders, read on `conn` in one
/// statement with the cursor (more than one holder is an ambiguity the
/// caller refuses).
async fn holders_on(
    catalogue: Catalogue,
    conn: &mut PgConnection,
    labels: &[String],
    purpose: Purpose,
) -> Result<(Observation, HashMap<String, Vec<String>>), NamesError> {
    let now = Utc::now();
    let read = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {cursor}, h.label, h.holder \
         FROM shop.chain_cursor c \
         LEFT JOIN LATERAL ( \
             SELECT DISTINCT lower(n.ens_subdomain) AS label, n.owner AS holder FROM shop.nft n \
             WHERE lower(n.ens_subdomain) = ANY($1) AND n.ens_subdomain IS NOT NULL \
               AND n.network = 'ethereum' AND n.contract_address = $2 AND n.owner IS NOT NULL \
         ) h ON true \
         WHERE c.indexer = $3 AND c.network = 'ethereum'",
        cursor = cursor_select("$2")
    )))
    .bind(labels)
    .bind(catalogue.registrar())
    .bind(INDEXER_NFT)
    .fetch_all(conn);
    let rows = crate::db::read_scope::named("names.holders", read)
        .await
        .map_err(failed)?;
    let observed = checked(catalogue, cursor_of(&rows)?, purpose, now)?;
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for r in &rows {
        if let (Some(label), Some(holder)) = (
            r.get::<Option<String>, _>("label"),
            r.get::<Option<String>, _>("holder"),
        ) {
            out.entry(label).or_default().push(holder.to_lowercase());
        }
    }
    Ok((observed, out))
}

/// The NAMEs of many owners ([`OWNED_NAMES_SQL`]) in one statement on
/// `conn`, for a caller that checks the cursor in the same snapshot (the
/// profiles' and outfits' composite read): owner (lowercased) -> its NAMEs
/// in the subgraph's order; an owner holding none is absent.
pub(crate) async fn read_owned_names_of(
    catalogue: Catalogue,
    conn: &mut PgConnection,
    owners: &[String],
) -> Result<HashMap<String, Vec<OwnedName>>, sqlx::Error> {
    let owners: Vec<String> = owners.iter().map(|o| o.to_lowercase()).collect();
    let read = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT x.* FROM ({OWNED_NAMES_SQL}) x ORDER BY x.owner, x.sort_key"
    )))
    .bind(&owners)
    .bind(catalogue.registrar())
    .bind(Utc::now().timestamp_millis())
    .fetch_all(conn);
    let rows = crate::db::read_scope::named("names.owned_for_profiles", read).await?;
    Ok(group_by_owner(&rows))
}

/// The NAMEs of many `owners` ([`OWNED_NAMES_SQL`]), read on `conn` in one
/// statement with the cursor: owner (lowercased) -> its NAMEs in the
/// subgraph's order, every requested owner present.
async fn owned_of_on(
    catalogue: Catalogue,
    conn: &mut PgConnection,
    owners: &[String],
    purpose: Purpose,
) -> Result<Answer<HashMap<String, Arc<Vec<OwnedName>>>>, NamesError> {
    let now = Utc::now();
    let mut owners: Vec<String> = owners.iter().map(|o| o.to_lowercase()).collect();
    owners.sort_unstable();
    owners.dedup();
    let read = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {cursor}, x.owner, x.name, x.name_contract, x.name_token, x.price \
         FROM shop.chain_cursor c \
         LEFT JOIN LATERAL ({OWNED_NAMES_SQL}) x ON true \
         WHERE c.indexer = $4 AND c.network = 'ethereum' \
         ORDER BY x.owner, x.sort_key",
        cursor = cursor_select("$2")
    )))
    .bind(&owners)
    .bind(catalogue.registrar())
    .bind(now.timestamp_millis())
    .bind(INDEXER_NFT)
    .fetch_all(conn);
    let rows = crate::db::read_scope::named("names.owned_many", read)
        .await
        .map_err(failed)?;
    let observed = checked(catalogue, cursor_of(&rows)?, purpose, now)?;
    let mut grouped = group_by_owner(&rows);
    Ok(Answer {
        value: owners
            .into_iter()
            .map(|owner| {
                let names = grouped.remove(&owner).unwrap_or_default();
                (owner, Arc::new(names))
            })
            .collect(),
        observation: Some(observed),
    })
}

/// [`OWNED_NAMES_SQL`] rows (in owner, then subgraph order) grouped by the
/// lowercased owner; a row without a NAME (an empty lateral) is skipped.
fn group_by_owner(rows: &[PgRow]) -> HashMap<String, Vec<OwnedName>> {
    let mut out: HashMap<String, Vec<OwnedName>> = HashMap::new();
    for r in rows {
        if let (Some(owner), Some(name)) = (r.get::<Option<String>, _>("owner"), owned_name(r)) {
            out.entry(owner.to_lowercase()).or_default().push(name);
        }
    }
    out
}

/// One holder per label, or the ambiguity refused.
fn sole_holder(label: &str, holders: Option<&Vec<String>>) -> Result<Option<String>, NamesError> {
    match holders.map(Vec::as_slice) {
        None | Some([]) => Ok(None),
        Some([owner]) => Ok(Some(owner.clone())),
        Some(_) => Err(NamesError::Ambiguous(format!(
            "the DCL NAME {label} has more than one holder in the nft index once lowercased: its owner cannot be established"
        ))),
    }
}

async fn name_owner_on(
    catalogue: Catalogue,
    conn: &mut PgConnection,
    label: &str,
    purpose: Purpose,
) -> Result<Answer<Option<String>>, NamesError> {
    let label = label.to_lowercase();
    let (observed, holders) =
        holders_on(catalogue, conn, std::slice::from_ref(&label), purpose).await?;
    Ok(Answer {
        value: sole_holder(&label, holders.get(&label))?,
        observation: Some(observed),
    })
}

#[async_trait::async_trait]
impl NameAuthority for IndexNames {
    async fn owned_names(
        &self,
        owner: &str,
        purpose: Purpose,
    ) -> Result<Answer<Arc<Vec<OwnedName>>>, NamesError> {
        owned_on(self.catalogue, &mut *self.conn().await?, owner, purpose).await
    }

    async fn owned_names_on(
        &self,
        conn: &mut PgConnection,
        owner: &str,
        purpose: Purpose,
    ) -> Result<Answer<Arc<Vec<OwnedName>>>, NamesError> {
        owned_on(self.catalogue, conn, owner, purpose).await
    }

    async fn owned_names_of(
        &self,
        owners: &[String],
        purpose: Purpose,
    ) -> Result<Answer<HashMap<String, Arc<Vec<OwnedName>>>>, NamesError> {
        owned_of_on(self.catalogue, &mut *self.conn().await?, owners, purpose).await
    }

    async fn name_owner(
        &self,
        label: &str,
        purpose: Purpose,
    ) -> Result<Answer<Option<String>>, NamesError> {
        name_owner_on(self.catalogue, &mut *self.conn().await?, label, purpose).await
    }

    async fn name_owner_on(
        &self,
        conn: &mut PgConnection,
        label: &str,
        purpose: Purpose,
    ) -> Result<Answer<Option<String>>, NamesError> {
        name_owner_on(self.catalogue, conn, label, purpose).await
    }

    /// The Ethereum nft cursor held `FOR SHARE`
    /// ([`crate::chain_index::names::hold_index_publication`]). No cursor is
    /// no publication to authorize under, and a fold holding it past the
    /// bounded wait is the index not being current yet: both are
    /// [`NamesError::NotEstablished`], a retryable refusal.
    async fn hold_publication_on(&self, conn: &mut PgConnection) -> Result<(), NamesError> {
        use crate::chain_index::names::{PublicationHold, hold_index_publication};
        match hold_index_publication(conn).await {
            Ok(PublicationHold::Held) => Ok(()),
            Ok(PublicationHold::Unpublished) => Err(not_established(Purpose::Authorize)),
            Ok(PublicationHold::Busy) => Err(NamesError::NotEstablished(
                "the ethereum nft index is publishing a fold: the DCL NAME publication cannot be held now".to_string(),
            )),
            Err(e) => Err(failed(e)),
        }
    }

    /// An ambiguous label is left out of the map: unknown, never `None`.
    async fn name_owners(
        &self,
        labels: &[String],
        purpose: Purpose,
    ) -> Result<Answer<HashMap<String, Option<String>>>, NamesError> {
        let mut labels: Vec<String> = labels.iter().map(|l| l.to_lowercase()).collect();
        labels.sort_unstable();
        labels.dedup();
        let (observed, holders) =
            holders_on(self.catalogue, &mut *self.conn().await?, &labels, purpose).await?;
        let mut out = HashMap::with_capacity(labels.len());
        for label in labels {
            match sole_holder(&label, holders.get(&label)) {
                Ok(owner) => {
                    out.insert(label, owner);
                }
                Err(e) => tracing::warn!(%label, error = %e, "DCL NAME owner left unknown"),
            }
        }
        Ok(Answer {
            value: out,
            observation: Some(observed),
        })
    }

    async fn still_current(
        &self,
        observation: &Observation,
        purpose: Purpose,
    ) -> Result<bool, NamesError> {
        Ok(
            match check(
                self.catalogue,
                &mut *self.conn().await?,
                purpose,
                Utc::now(),
            )
            .await
            {
                Ok(now) => {
                    now.folded_block == observation.folded_block
                        && now.folded_at_us == observation.folded_at_us
                }
                Err(NamesError::NotEstablished(_)) => false,
                Err(e) => return Err(e),
            },
        )
    }

    fn observes(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::market::owned_items::test_support::publish;
    use crate::market::tests::support::OwnDb;

    const A: &str = "0xaaaa000000000000000000000000000000000001";
    const B: &str = "0xbbbb000000000000000000000000000000000002";

    async fn mint(pool: &PgPool, token: i64, owner: &str, name: &str) {
        sqlx::query(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, ens_subdomain, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             VALUES ('ethereum', $1, $2, $3, $4, 1, 1, 1, 0, 1)",
        )
        .bind(DCL_REGISTRAR)
        .bind(token)
        .bind(owner)
        .bind(name)
        .execute(pool)
        .await
        .unwrap();
    }

    /// The Ethereum walk's cursor: walked through `last`, folded and
    /// published through `folded` now.
    async fn cursor_at(pool: &PgPool, last: i64, folded: i64) {
        sqlx::query(
            "UPDATE shop.chain_cursor SET last_block = $1, fold_through = $2, folded_block = $2, \
                 folded_at = CASE WHEN folded_block = $2 THEN folded_at ELSE timezone('UTC', now()) END \
             WHERE indexer = 'nft' AND network = 'ethereum'",
        )
        .bind(last)
        .bind(folded)
        .execute(pool)
        .await
        .unwrap();
    }

    /// A walked event at `block` of `contract`'s `token` (a pass commits it
    /// with its `last_block`, before folding it).
    async fn walked(pool: &PgPool, block: i64, contract: &str, token: i64) {
        sqlx::query(
            "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, from_address, to_address) \
             VALUES ('ethereum', $1, 0, 1, 'transfer', $2, $2, $3, $4, $5)",
        )
        .bind(block)
        .bind(contract)
        .bind(token)
        .bind(A)
        .bind(B)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn published() -> Option<(OwnDb, IndexNames)> {
        let db = OwnDb::create("names").await?;
        publish(&db.pool, &[ChainNet::Ethereum], false, Duration::ZERO).await;
        let names = IndexNames::new(db.pool.clone());
        Some((db, names))
    }

    /// The statement before it stated `nft_owner_items_idx`'s predicate.
    const OLD_OWNED_NAMES_SQL: &str = "\
SELECT n.owner, n.ens_subdomain AS name, n.contract_address AS name_contract, n.token_id::text AS name_token, \
       o.price::text AS price, n.contract_address || '-' || n.token_id::text AS sort_key \
FROM shop.nft n \
LEFT JOIN shop.nft_order o ON o.network = n.network AND o.contract_address = n.contract_address \
    AND o.token_id = n.token_id AND o.status = 'open' AND o.expires_at > $3 AND o.seller = n.owner \
WHERE n.owner = ANY($1) AND n.network = 'ethereum' AND n.contract_address = $2 AND n.ens_subdomain IS NOT NULL";

    /// With 20,000 NAMEs over 4,000 owners who also hold other tokens, the
    /// many-owners NAME read of 100 owners probes `nft_owner_items_idx` by
    /// owner, Ethereum and the registrar, and answers what the statement
    /// without its predicate answered.
    #[tokio::test]
    async fn the_names_read_probes_the_owner_items_index() {
        let Some(db) = OwnDb::create("namesplan").await else {
            return;
        };
        let pool = &db.pool;
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, minted_block, minted_at, \
                 transferred_block, transferred_log, transferred_at) \
             SELECT 'matic', '0x00000000000000000000000000000000000000c1', g, '0x' || lpad(to_hex(g % 4000), 40, '0'), g % 3, \
                 1, 0, g, 0, 0 FROM generate_series(1, 40000) g; \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, ens_subdomain, minted_block, minted_at, \
                 transferred_block, transferred_log, transferred_at) \
             SELECT 'ethereum', '{DCL_REGISTRAR}', g, '0x' || lpad(to_hex(g % 4000), 40, '0'), 'name' || g, 1, 0, g, 0, 0 \
             FROM generate_series(1, 20000) g; \
             INSERT INTO shop.nft_order (network, contract_address, token_id, order_id, marketplace_address, status, seller, \
                 price, expires_at, created_at, updated_at, updated_block, updated_log) \
             SELECT 'ethereum', '{DCL_REGISTRAR}', g, 'o' || g, '0x00000000000000000000000000000000000000d1', 'open', \
                 '0x' || lpad(to_hex(g % 4000), 40, '0'), 1000 + g, 9999999999999, 0, 0, 1, 0 \
             FROM generate_series(1, 20000, 7) g; \
             ANALYZE shop.nft, shop.nft_order;"
        )))
        .execute(pool)
        .await
        .unwrap();
        let owners: Vec<String> = (0..100).map(|k| format!("0x{:0>40x}", k * 3)).collect();
        let now = Utc::now().timestamp_millis();
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL enable_seqscan = off")
            .execute(&mut *tx)
            .await
            .unwrap();
        let read = |statement: &str| {
            format!("SELECT x.* FROM ({statement}) x ORDER BY x.owner, x.sort_key")
        };
        let plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "EXPLAIN (COSTS OFF) {}",
            read(OWNED_NAMES_SQL)
        )))
        .bind(&owners)
        .bind(DCL_REGISTRAR)
        .bind(now)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        let plan = plan.join("\n");
        assert!(plan.contains("nft_owner_items_idx"), "{plan}");
        assert!(!plan.contains("nft_owner_idx "), "{plan}");
        let rows = |statement: String| {
            let owners = owners.clone();
            async move {
                sqlx::query_as::<_, (String, Option<String>, String, Option<String>, String)>(
                    sqlx::AssertSqlSafe(statement),
                )
                .bind(owners)
                .bind(DCL_REGISTRAR)
                .bind(now)
                .fetch_all(pool)
                .await
                .unwrap()
            }
        };
        let select = |statement: &str| {
            format!(
                "SELECT owner, name, name_token, price, sort_key FROM ({}) y",
                read(statement)
            )
        };
        let new = rows(select(OWNED_NAMES_SQL)).await;
        assert_eq!(new, rows(select(OLD_OWNED_NAMES_SQL)).await);
        // Each owner holds five NAMEs (g = o + 4000k).
        assert_eq!(new.len(), 500);
        assert!(new.iter().any(|r| r.3.is_some()), "an open order's price");
        drop(tx);
        db.drop().await;
    }

    /// A held publication holds back the walker: a cursor update (a fold's
    /// publication, a withdrawal) waits for the holder's commit and commits
    /// right after it. No cursor is no publication to hold.
    #[tokio::test]
    async fn a_held_publication_holds_back_the_walker_until_commit() {
        let Some((db, names)) = published().await else {
            return;
        };
        let mut tx = db.pool.begin().await.unwrap();
        names.hold_publication_on(&mut tx).await.unwrap();
        let pool = db.pool.clone();
        let walker = tokio::spawn(async move {
            sqlx::query(
                "UPDATE shop.chain_cursor SET folded_block = NULL, folded_at = NULL \
                 WHERE indexer = 'nft' AND network = 'ethereum'",
            )
            .execute(&pool)
            .await
            .unwrap();
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!walker.is_finished(), "the withdrawal waits for the hold");
        tx.commit().await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), walker)
            .await
            .expect("the withdrawal commits right after the hold ends")
            .unwrap();
        sqlx::query("DELETE FROM shop.chain_cursor WHERE indexer = 'nft' AND network = 'ethereum'")
            .execute(&db.pool)
            .await
            .unwrap();
        let mut conn = db.pool.acquire().await.unwrap();
        assert!(matches!(
            names.hold_publication_on(&mut conn).await,
            Err(NamesError::NotEstablished(_))
        ));
        drop(conn);
        db.drop().await;
    }

    /// A fold that holds the publication longer than the bounded wait leaves
    /// the hold refused as the index not being current yet (retryable),
    /// never a failed read, and the caller holds nothing past the wait.
    #[tokio::test]
    async fn a_fold_holding_the_publication_past_the_wait_is_not_established() {
        let Some((db, names)) = published().await else {
            return;
        };
        let mut fold = db.pool.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM shop.chain_cursor WHERE indexer = 'nft' AND network = 'ethereum' FOR UPDATE")
            .execute(&mut *fold)
            .await
            .unwrap();
        let mut tx = db.pool.begin().await.unwrap();
        let wait = crate::chain_index::names::HOLD_WAIT;
        let started = std::time::Instant::now();
        let held = tokio::time::timeout(
            wait + Duration::from_secs(3),
            names.hold_publication_on(&mut tx),
        )
        .await
        .expect("the hold gives up after its bounded wait");
        let waited = started.elapsed();
        assert!(
            matches!(held, Err(NamesError::NotEstablished(_))),
            "{held:?}"
        );
        assert!(
            waited >= wait && waited < wait + Duration::from_secs(3),
            "{waited:?}"
        );
        drop(tx);
        fold.rollback().await.unwrap();
        db.drop().await;
    }

    /// The wait is bounded in all, not per lock: a share queued behind
    /// another fold's `FOR UPDATE` waits first for that fold's place in the
    /// queue, then for the fold itself once it has the row, and gives up
    /// within [`crate::chain_index::names::HOLD_WAIT`] of starting, not a
    /// bound per wait.
    #[tokio::test]
    async fn a_hold_queued_behind_another_fold_gives_up_within_the_wait() {
        let Some((db, names)) = published().await else {
            return;
        };
        const ROW: &str = "SELECT 1 FROM shop.chain_cursor WHERE indexer = 'nft' AND network = 'ethereum' FOR UPDATE";
        let mut fold = db.pool.begin().await.unwrap();
        sqlx::query(ROW).execute(&mut *fold).await.unwrap();
        // A second fold queues behind the first, then keeps the row once
        // the first commits, until released.
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let pool = db.pool.clone();
        let queued = tokio::spawn(async move {
            let mut next = pool.begin().await.unwrap();
            sqlx::query(ROW).execute(&mut *next).await.unwrap();
            let _ = released.await;
            next.rollback().await.unwrap();
        });
        let waiting = || async {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(&db.pool)
            .await
            .unwrap()
        };
        for _ in 0..40 {
            if waiting().await == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(waiting().await, 1, "the second fold is queued");
        // The first fold commits 4 s into the hold's wait: a bound per lock
        // would wait 4 s for the queue, then a full bound for the second.
        let first = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(4)).await;
            fold.commit().await.unwrap();
        });
        let mut tx = db.pool.begin().await.unwrap();
        let wait = crate::chain_index::names::HOLD_WAIT;
        let started = std::time::Instant::now();
        let held = tokio::time::timeout(
            wait + Duration::from_secs(8),
            names.hold_publication_on(&mut tx),
        )
        .await
        .expect("the hold gives up");
        let waited = started.elapsed();
        assert!(
            matches!(held, Err(NamesError::NotEstablished(_))),
            "{held:?}"
        );
        // About 5 s in all; a bound per lock would take about 9 s.
        assert!(
            waited >= wait && waited < wait + Duration::from_secs(3),
            "{waited:?}"
        );
        drop(tx);
        first.await.unwrap();
        release.send(()).unwrap();
        queued.await.unwrap();
        db.drop().await;
    }

    /// A caller already under a shorter statement bound keeps it: the hold
    /// behind a fold gives up at that bound, not at
    /// [`crate::chain_index::names::HOLD_WAIT`].
    #[tokio::test]
    async fn a_hold_keeps_a_shorter_caller_bound() {
        let Some((db, names)) = published().await else {
            return;
        };
        let mut fold = db.pool.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM shop.chain_cursor WHERE indexer = 'nft' AND network = 'ethereum' FOR UPDATE")
            .execute(&mut *fold)
            .await
            .unwrap();
        let mut tx = db.pool.begin().await.unwrap();
        sqlx::query("SET LOCAL statement_timeout = '1s'")
            .execute(&mut *tx)
            .await
            .unwrap();
        let started = std::time::Instant::now();
        let held = tokio::time::timeout(
            crate::chain_index::names::HOLD_WAIT * 2,
            names.hold_publication_on(&mut tx),
        )
        .await
        .expect("the hold gives up");
        let waited = started.elapsed();
        assert!(
            matches!(held, Err(NamesError::NotEstablished(_))),
            "{held:?}"
        );
        assert!(
            waited >= Duration::from_secs(1) && waited < Duration::from_secs(4),
            "{waited:?}"
        );
        drop(tx);
        fold.rollback().await.unwrap();
        db.drop().await;
    }

    /// A hold that got the row leaves the transaction's own statement bound
    /// as it found it: the write that follows it runs under that bound, not
    /// the hold's.
    #[tokio::test]
    async fn a_hold_restores_the_statement_bound() {
        let Some((db, names)) = published().await else {
            return;
        };
        let mut tx = db.pool.begin().await.unwrap();
        sqlx::query("SET LOCAL statement_timeout = '42s'")
            .execute(&mut *tx)
            .await
            .unwrap();
        names.hold_publication_on(&mut tx).await.unwrap();
        let bound: String = sqlx::query_scalar("SELECT current_setting('statement_timeout')")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(bound, "42s");
        tx.rollback().await.unwrap();
        db.drop().await;
    }

    /// A read the database cuts short (here its statement bound, while a
    /// migration holds the cursor table) is a transient fault, which a
    /// write refuses as retryable, not a failed read. A failure asking
    /// again cannot clear stays a failure.
    #[tokio::test]
    async fn a_read_the_database_cuts_short_is_transient() {
        let Some((db, _)) = published().await else {
            return;
        };
        let bounded = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect_with(
                (*db.pool.connect_options())
                    .clone()
                    .options([("statement_timeout", "300")]),
            )
            .await
            .unwrap();
        let names = IndexNames::new(bounded.clone());
        let mut migration = db.pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE shop.chain_cursor IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *migration)
            .await
            .unwrap();
        for purpose in [Purpose::Authorize, Purpose::Display] {
            let read = names.name_owner("alice", purpose).await;
            assert!(matches!(read, Err(NamesError::Transient(_))), "{read:?}");
        }
        migration.rollback().await.unwrap();
        sqlx::query("ALTER TABLE shop.nft RENAME TO nft_gone")
            .execute(&db.pool)
            .await
            .unwrap();
        let read = names.name_owner("alice", Purpose::Authorize).await;
        assert!(matches!(read, Err(NamesError::Failed(_))), "{read:?}");
        bounded.close().await;
        db.drop().await;
    }

    /// An authorization waits for the fold: a pass that walked a transfer
    /// and has not folded it establishes no holder (the fold still names the
    /// former one) and withdraws every observation read before it; a display
    /// read still shows the publication. The published fold names B under a
    /// new observation.
    #[tokio::test]
    async fn an_authorization_waits_for_the_fold() {
        let Some((db, names)) = published().await else {
            return;
        };
        mint(&db.pool, 7, A, "Alice").await;
        let warm = names.name_owner("ALICE", Purpose::Authorize).await.unwrap();
        assert_eq!(warm.value.as_deref(), Some(A));
        // A label arrives bare: nothing here strips a suffix.
        let suffixed = names
            .name_owner("alice.dcl.eth", Purpose::Authorize)
            .await
            .unwrap();
        assert_eq!(suffixed.value, None);
        let observed = warm.observation.unwrap();
        assert!(
            names
                .still_current(&observed, Purpose::Authorize)
                .await
                .unwrap()
        );

        walked(&db.pool, 101, DCL_REGISTRAR, 7).await;
        cursor_at(&db.pool, 101, 100).await;
        for refused in [
            names
                .name_owner("alice", Purpose::Authorize)
                .await
                .map(|_| ()),
            names.owned_names(A, Purpose::Authorize).await.map(|_| ()),
            names
                .name_owners(&["alice".to_string()], Purpose::Authorize)
                .await
                .map(|_| ()),
        ] {
            assert!(
                matches!(refused, Err(NamesError::NotEstablished(_))),
                "{refused:?}"
            );
        }
        assert!(
            !names
                .still_current(&observed, Purpose::Authorize)
                .await
                .unwrap()
        );
        let shown = names.name_owner("alice", Purpose::Display).await.unwrap();
        assert_eq!(
            shown.value.as_deref(),
            Some(A),
            "a display read shows the publication"
        );

        sqlx::query("UPDATE shop.nft SET owner = $1 WHERE token_id = 7")
            .bind(B)
            .execute(&db.pool)
            .await
            .unwrap();
        cursor_at(&db.pool, 101, 101).await;
        let folded = names.name_owner("alice", Purpose::Authorize).await.unwrap();
        assert_eq!(folded.value.as_deref(), Some(B));
        assert_ne!(folded.observation, Some(observed));
        assert!(
            !names
                .still_current(&observed, Purpose::Authorize)
                .await
                .unwrap()
        );
        assert!(
            names
                .owned_names(A, Purpose::Authorize)
                .await
                .unwrap()
                .value
                .is_empty()
        );
        db.drop().await;
    }

    /// Two holders of one label once lowercased establish nobody: the owner
    /// read refuses and the batch leaves the label out; a label nobody holds
    /// is `None`.
    #[tokio::test]
    async fn an_ambiguous_label_fails_closed() {
        let Some((db, names)) = published().await else {
            return;
        };
        mint(&db.pool, 1, A, "Twin").await;
        mint(&db.pool, 2, B, "TWIN").await;
        mint(&db.pool, 3, B, "solo").await;
        assert!(matches!(
            names.name_owner("twin", Purpose::Authorize).await,
            Err(NamesError::Ambiguous(_))
        ));
        let labels = ["Twin".to_string(), "solo".into(), "nobody".into()];
        let owners = names
            .name_owners(&labels, Purpose::Authorize)
            .await
            .unwrap()
            .value;
        assert_eq!(
            owners,
            HashMap::from([
                ("solo".to_string(), Some(B.to_string())),
                ("nobody".into(), None)
            ])
        );
        db.drop().await;
    }

    /// A wallet's list as the subgraph listed it: minted spelling, by NFT id
    /// (`<contract>-<token id>` as text, so token 10 before token 9), and the
    /// price of an open, unexpired order its holder placed (a former
    /// holder's order or an expired one is no price).
    #[tokio::test]
    async fn a_wallet_list_keeps_spelling_order_and_price() {
        let Some((db, names)) = published().await else {
            return;
        };
        mint(&db.pool, 9, A, "zed").await;
        mint(&db.pool, 10, A, "Ann").await;
        mint(&db.pool, 11, A, "Bob").await;
        mint(&db.pool, 12, B, "other").await;
        let now = Utc::now().timestamp_millis();
        for (token, seller, expires, order) in [
            (9i64, A, now + 86_400_000, "0x09"),
            (10, B, now + 86_400_000, "0x10"),
            (11, A, now - 1, "0x11"),
        ] {
            sqlx::query(
                "INSERT INTO shop.nft_order (network, contract_address, token_id, order_id, marketplace_address, status, seller, price, expires_at, created_at, updated_at, updated_block, updated_log) \
                 VALUES ('ethereum', $1, $2, $3, '0x8e5660b4ab70168b5a6feea0e0315cb49c8cd539', 'open', $4, 5000, $5, 1, 1, 5, 2)",
            )
            .bind(DCL_REGISTRAR)
            .bind(token)
            .bind(order)
            .bind(seller)
            .bind(expires)
            .execute(&db.pool)
            .await
            .unwrap();
        }
        let list = names.owned_names(A, Purpose::Display).await.unwrap().value;
        let got: Vec<(&str, &str, Option<&str>)> = list
            .iter()
            .map(|n| (n.name.as_str(), n.token_id.as_str(), n.price.as_deref()))
            .collect();
        assert_eq!(
            got,
            [
                ("Ann", "10", None),
                ("Bob", "11", None),
                ("zed", "9", Some("5000"))
            ]
        );

        // Many wallets in one read: each list as its own read gives it, a
        // wallet holding none present and empty, one observation for all.
        const C: &str = "0xcccc000000000000000000000000000000000003";
        let many = names
            .owned_names_of(
                &[
                    A.to_uppercase().replace("0X", "0x"),
                    B.into(),
                    C.into(),
                    A.into(),
                ],
                Purpose::Display,
            )
            .await
            .unwrap();
        assert_eq!(many.value.len(), 3);
        assert_eq!(many.value[A], list);
        assert_eq!(
            many.value[B],
            names.owned_names(B, Purpose::Display).await.unwrap().value
        );
        assert!(many.value[C].is_empty());
        assert_eq!(
            many.observation,
            names
                .owned_names(A, Purpose::Display)
                .await
                .unwrap()
                .observation
        );

        // The batch is refused as each read is (a publication past the
        // freshness window), never answered empty.
        sqlx::query("UPDATE shop.chain_cursor SET folded_at = timezone('UTC', now()) - interval '31 minutes' WHERE indexer = 'nft' AND network = 'ethereum'")
            .execute(&db.pool)
            .await
            .unwrap();
        assert!(matches!(
            names
                .owned_names_of(&[A.into(), C.into()], Purpose::Display)
                .await,
            Err(NamesError::NotEstablished(_))
        ));
        db.drop().await;
    }

    /// The Admin Toolkit's owner read tells a NAME nobody holds (`Ok(None)`)
    /// from an index that cannot say (an error): withdrawn, the moderation
    /// write is refused rather than aimed at nobody.
    #[tokio::test]
    async fn the_moderation_owner_tells_absence_from_an_unready_index() {
        let Some((db, _)) = published().await else {
            return;
        };
        mint(&db.pool, 7, A, "Alice").await;
        let state = crate::market::MarketplaceState::new(
            db.pool.clone(),
            crate::http::Outbound::for_tests(),
            crate::market::owned_items::test_support::walking(crate::market::Settings::for_tests()),
        );
        assert_eq!(
            state
                .name_owner("alice")
                .await
                .unwrap()
                .map(|a| a.as_str().to_string()),
            Some(A.to_string())
        );
        assert_eq!(state.name_owner("nobody").await.unwrap(), None);
        // A raw name's `.dcl.eth` is parsed once, at this boundary.
        assert_eq!(
            state
                .name_owner("Alice.DCL.ETH")
                .await
                .unwrap()
                .map(|a| a.as_str().to_string()),
            Some(A.to_string())
        );
        assert_eq!(
            state.name_owner("alice.dcl.eth.dcl.eth").await.unwrap(),
            None
        );
        walked(&db.pool, 101, DCL_REGISTRAR, 7).await;
        cursor_at(&db.pool, 101, 100).await;
        assert!(state.name_owner("nobody").await.is_err());
        assert!(state.name_owner("alice").await.is_err());
        db.drop().await;
    }

    /// The source worlds and communities authorize with exists only where
    /// the node walks the index or reads the subgraph; a process reading a
    /// database another one publishes keeps it for the lookups alone.
    #[tokio::test]
    async fn only_a_walking_or_subgraph_node_authorizes_with_its_names() {
        let lazy = PgPool::connect_lazy("postgres://postgres@127.0.0.1:1/postgres").unwrap();
        let state = |settings| {
            crate::market::MarketplaceState::new(
                lazy.clone(),
                crate::http::Outbound::for_tests(),
                settings,
            )
        };
        let walking = state(crate::market::owned_items::test_support::walking(
            crate::market::Settings::for_tests(),
        ));
        assert!(walking.authorizing_names.is_some());
        let testnet = state(crate::market::Settings {
            eth_network: "sepolia".into(),
            marketplace_subgraph_url: Some("https://reader.example/subgraph".into()),
            ..crate::market::Settings::for_tests()
        });
        assert!(testnet.authorizing_names.is_some());
        let shared = state(crate::market::Settings::for_tests());
        assert!(shared.name_authority.is_some());
        assert!(shared.authorizing_names.is_none());
        let none = state(crate::market::Settings {
            eth_network: "sepolia".into(),
            ..crate::market::Settings::for_tests()
        });
        assert!(none.name_authority.is_none() && none.authorizing_names.is_none());
    }

    /// Every new block opens a window in which the published fold trails the
    /// walk. With no registrar event walked past it the fold is still every
    /// NAME's state: an authorization holds under the same observation, a
    /// memo keeps it, and another contract's events change nothing. The
    /// first registrar event walked refuses until the pass publishes.
    #[tokio::test]
    async fn a_walk_past_the_fold_without_registrar_events_keeps_authorizing() {
        let Some((db, names)) = published().await else {
            return;
        };
        mint(&db.pool, 7, A, "Alice").await;
        let warm = names.name_owner("alice", Purpose::Authorize).await.unwrap();
        let observed = warm.observation.unwrap();
        walked(
            &db.pool,
            101,
            "0xf87e31492faf9a91b02ee0deaad50d51d56d5d4d",
            1,
        )
        .await;
        cursor_at(&db.pool, 101, 100).await;
        let gap = names.name_owner("alice", Purpose::Authorize).await.unwrap();
        assert_eq!(gap.value.as_deref(), Some(A));
        assert_eq!(gap.observation, Some(observed));
        assert!(
            names
                .still_current(&observed, Purpose::Authorize)
                .await
                .unwrap()
        );
        assert!(
            !names
                .owned_names(A, Purpose::Authorize)
                .await
                .unwrap()
                .value
                .is_empty()
        );

        walked(&db.pool, 102, DCL_REGISTRAR, 7).await;
        cursor_at(&db.pool, 102, 100).await;
        assert!(matches!(
            names.name_owner("alice", Purpose::Authorize).await,
            Err(NamesError::NotEstablished(_))
        ));
        assert!(
            !names
                .still_current(&observed, Purpose::Authorize)
                .await
                .unwrap()
        );
        db.drop().await;
    }

    /// The cursor states no authorization trusts: none at all, quarantined,
    /// bound to another chain, published past the freshness window (which a
    /// display read refuses too).
    #[tokio::test]
    async fn an_unusable_cursor_establishes_nothing() {
        let Some((db, names)) = published().await else {
            return;
        };
        mint(&db.pool, 7, A, "Alice").await;
        let refused = |purpose| {
            let names = &names;
            async move {
                matches!(
                    names.name_owner("alice", purpose).await,
                    Err(NamesError::NotEstablished(_))
                )
            }
        };
        let set = |sql: &'static str| {
            let pool = db.pool.clone();
            async move {
                sqlx::query(sql).execute(&pool).await.unwrap();
            }
        };
        set("UPDATE shop.chain_cursor SET quarantined_at = timezone('UTC', now()), quarantine_reason = 'test' WHERE indexer = 'nft' AND network = 'ethereum'").await;
        assert!(refused(Purpose::Authorize).await, "quarantined");
        set("UPDATE shop.chain_cursor SET quarantined_at = NULL, quarantine_reason = NULL, chain_id = 137 WHERE indexer = 'nft' AND network = 'ethereum'").await;
        assert!(refused(Purpose::Authorize).await, "another chain");
        set("UPDATE shop.chain_cursor SET chain_id = 1, folded_at = timezone('UTC', now()) - interval '31 minutes' WHERE indexer = 'nft' AND network = 'ethereum'").await;
        assert!(
            refused(Purpose::Authorize).await,
            "stale for an authorization"
        );
        assert!(refused(Purpose::Display).await, "stale for a display read");
        set("DELETE FROM shop.chain_cursor WHERE indexer = 'nft' AND network = 'ethereum'").await;
        assert!(refused(Purpose::Authorize).await, "no cursor");
        assert!(refused(Purpose::Display).await, "no cursor");
        db.drop().await;
    }
}
