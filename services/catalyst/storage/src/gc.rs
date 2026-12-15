//! The collector of the registered CID trees ([`Storage::cid_trees`]): the content tree, which
//! every domain writes into (content files and entities, world scenes and thumbnails, posters,
//! satellite regions, world manifests, community thumbnails and federated post bodies,
//! camera-reel photos, legacy player-report evidence, MLS commits and ciphertexts, snapshot
//! files), the Builder's private item-files tree ([`Storage::item_files`]) and, when bound, the
//! restricted report-evidence tree ([`Storage::report_evidence`]). Each tree has a catalog of
//! its own ([`CONTENT_SOURCES`] with [`JSON_SOURCES`] and the configured global scenes;
//! [`ITEM_FILES_SOURCES`]; [`REPORT_EVIDENCE_SOURCES`]), so the same CID in two trees has two
//! independent lifetimes: a private record never keeps a public copy, nor a public one a private
//! copy. A source whose rows record their tree ([`TREE_COLUMN_SOURCES`]) keeps a key alive only
//! in the tree each row names. A namespace
//! without a declared catalog, or a catalog whose columns are missing from the schema, refuses
//! to unlink. Each tree is walked once; its aged files (untouched for the age floor: at least an
//! hour and the upload + processing window, the widest gap between a writer storing a
//! blob and committing the row that names it) are checked in chunks
//! against every source of that tree's catalog (`= ANY`, index-served on the
//! large tables), so memory holds a chunk, never the corpus. A scene
//! whose content list cannot be read exactly aborts the run, a candidate
//! is re-checked (references and age) right before it is unlinked, under
//! the exclusive store lock that content deploys (local and synced), world
//! scene deploys, builder item uploads and the writers committing a row naming
//! a blob take shared ([`store_for_row`]; read-through copies refetch), an
//! empty reference set (no tree's catalog names anything) with
//! candidates is refused unless asked for, and the dry run reports without
//! deleting. A writer reclaiming the blobs it staged ([`scan_scenes`], then
//! [`unlink_orphans_on`]) and content's eviction of a refused read-through
//! copy run the same reference check, for the tree of the handle they pass
//! ([`Pins`]), under the same lock, without the age floor. Every one of these checks also keeps
//! the keys a reader holds a live handoff pin on ([`handoff`]), and fails, unlinking nothing,
//! when the pins cannot be read.
//!
//! `catalog_is_complete` (the test below) walks the schema: every column
//! whose name says hash, cid, entity id, thumbnail or image must be listed
//! in a tree's catalog or as [`NOT_STORE_KEYS`] with its reason, so a new table
//! cannot hold store keys the collector does not know about.

use std::collections::HashSet;
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;

use super::{Namespace, Storage, StorageError};

pub mod handoff;

#[cfg(test)]
mod batch_tests;

pub const MIN_ORPHAN_AGE: Duration = Duration::from_secs(3600);

/// Advisory lock key shared by publishes (shared) and unlink batches (exclusive).
pub const STORE_LOCK_KEY: i64 = 0x5354_4f52_455f_4743;

/// Advisory lock key held for the length of one collector run.
pub const GC_RUN_LOCK_KEY: i64 = 0x5354_4f52_455f_5255;

/// Exclusive store-lock waits that gave up because publishes kept the shared side busy.
pub const LOCK_WRITER_TIMEOUTS: dcl_metrics::CounterFamily<0> = dcl_metrics::CounterFamily::new(
    "dcl_content_lock_writer_timeouts_total",
    "Garbage collection or cleanup runs deferred because deployments kept the content lock busy",
    None,
    &[],
);

/// How long an unlink batch waits for in-flight publishes before deferring.
pub const STORE_LOCK_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a request-path writer waits for [`lock_store_shared`] behind an unlink batch before
/// answering 503, as a local content deploy does.
pub const SHARED_LOCK_WAIT: Duration = Duration::from_secs(5);

/// Taken by a local content deploy, the peer-sync flush, a world scene deploy, a builder item
/// upload and every writer that commits a row naming a blob it stored or found stored
/// ([`store_for_row`]) before they check that the keys they name exist: an unlink batch re-checks
/// references and unlinks under the exclusive lock, so either the writer sees the file gone or
/// the batch sees the committed reference.
pub async fn lock_store_shared(conn: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock_shared($1)")
        .bind(STORE_LOCK_KEY)
        .execute(conn)
        .await?;
    Ok(())
}

/// [`lock_store_shared`] in a transaction, waiting at most `timeout` behind an unlink batch
/// ([`GcError::LockTimeout`] after it); the transaction's later statements keep the wait they had.
pub async fn lock_store_shared_within(
    conn: &mut sqlx::PgConnection,
    timeout: Duration,
) -> Result<(), GcError> {
    let previous: String = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT current_setting('lock_timeout'), set_config('lock_timeout', '{}ms', true)",
        timeout.as_millis().max(1)
    )))
    .fetch_one(&mut *conn)
    .await?;
    match lock_store_shared(&mut *conn).await {
        Ok(()) => {}
        Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("55P03") => {
            return Err(GcError::LockTimeout);
        }
        Err(e) => return Err(e.into()),
    }
    sqlx::query("SELECT set_config('lock_timeout', $1, true)")
        .bind(previous)
        .execute(conn)
        .await?;
    Ok(())
}

/// Stores `bytes` under `key` for a row the caller then writes and commits on `conn`: takes
/// [`lock_store_shared`] (at most [`SHARED_LOCK_WAIT`], [`GcError::LockTimeout`] after it) and
/// stores the bytes unless the key is stored, so an unlink batch either ran before the check or
/// sees the committed row. Answers whether this call wrote the key. Hash and render before
/// calling it: the lock holds new unlink batches until the commit.
pub async fn store_for_row(
    conn: &mut sqlx::PgConnection,
    storage: &Storage,
    key: &str,
    bytes: bytes::Bytes,
) -> Result<bool, GcError> {
    lock_store_shared_within(conn, SHARED_LOCK_WAIT).await?;
    if storage.exist(key).await? {
        return Ok(false);
    }
    storage.store(key, bytes).await?;
    Ok(true)
}

/// The exclusive side of [`lock_store_shared`], held by the returned transaction until it ends.
pub async fn lock_store_exclusive(
    pool: &PgPool,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, GcError> {
    lock_store_exclusive_within(pool, STORE_LOCK_TIMEOUT).await
}

/// [`lock_store_exclusive`], waiting at most `timeout` ([`GcError::LockTimeout`] after it, counted
/// in [`LOCK_WRITER_TIMEOUTS`]).
pub async fn lock_store_exclusive_within(
    pool: &PgPool,
    timeout: Duration,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, GcError> {
    let locked = lock_store_exclusive_uncounted(pool, timeout).await;
    if matches!(locked, Err(GcError::LockTimeout)) {
        LOCK_WRITER_TIMEOUTS.handle([]).increment(1);
    }
    locked
}

/// [`lock_store_exclusive_within`] without counting a timeout in [`LOCK_WRITER_TIMEOUTS`], for a
/// caller that counts its own (content's single-file evictions).
pub async fn lock_store_exclusive_uncounted(
    pool: &PgPool,
    timeout: Duration,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, GcError> {
    let mut tx = pool.begin().await?;
    lock_store_exclusive_on(&mut tx, timeout).await?;
    Ok(tx)
}

/// The first pause between two tries of [`lock_store_exclusive_on`]; it doubles up to
/// [`EXCLUSIVE_RETRY_MAX`].
const EXCLUSIVE_RETRY: Duration = Duration::from_millis(10);

/// The longest pause between two tries of [`lock_store_exclusive_on`].
const EXCLUSIVE_RETRY_MAX: Duration = Duration::from_millis(50);

/// The statement [`lock_store_exclusive_on`] tries; [`exclusive_store_lock_tries`] finds it.
const TRY_EXCLUSIVE: &str = "SELECT pg_try_advisory_xact_lock($1) AS store_exclusive";

/// [`lock_store_exclusive_within`] in the caller's transaction, for a batch that must take
/// another lock first (the order its writers take them in). Not counted in
/// [`LOCK_WRITER_TIMEOUTS`]. The lock is tried, never queued for: a queued exclusive request
/// would hold every later shared one (a pin, a writer) behind it while a writer already holds
/// the shared side. Under steady shared traffic the caller gives up after `timeout` and defers.
pub async fn lock_store_exclusive_on(
    conn: &mut sqlx::PgConnection,
    timeout: Duration,
) -> Result<(), GcError> {
    // The batch unlinks files with the transaction idle: exempt it from the pool's idle timeout.
    // `lock_timeout` still bounds the hold's other statements.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT set_config('lock_timeout', '{}ms', true), \
         set_config('idle_in_transaction_session_timeout', '0', true)",
        timeout.as_millis().max(1)
    )))
    .execute(&mut *conn)
    .await?;
    let deadline = tokio::time::Instant::now() + timeout;
    let mut pause = EXCLUSIVE_RETRY;
    loop {
        let locked: bool = sqlx::query_scalar(TRY_EXCLUSIVE)
            .bind(STORE_LOCK_KEY)
            .fetch_one(&mut *conn)
            .await?;
        if locked {
            return Ok(());
        }
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            return Err(GcError::LockTimeout);
        }
        tokio::time::sleep(pause.min(left)).await;
        pause = (pause * 2).min(EXCLUSIVE_RETRY_MAX);
    }
}

/// The transactions of `pool`'s database trying for the exclusive store lock without holding
/// it, each as `<backend pid>/<transaction start>`: the try is never queued, so `pg_locks` does
/// not show it.
#[cfg(any(test, feature = "test-support"))]
pub async fn exclusive_store_lock_tries(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT a.pid::text || '/' || a.xact_start::text FROM pg_stat_activity a \
         WHERE a.datname = current_database() AND a.query = $1 \
           AND a.state IN ('active', 'idle in transaction') \
           AND NOT EXISTS (SELECT 1 FROM pg_locks l \
                           WHERE l.pid = a.pid AND l.locktype = 'advisory' AND l.granted \
                             AND l.mode = 'ExclusiveLock' \
                             AND (l.classid::bigint << 32 | l.objid::bigint) = $2)",
    )
    .bind(TRY_EXCLUSIVE)
    .bind(STORE_LOCK_KEY)
    .fetch_all(pool)
    .await
    .unwrap_or_default()
}

/// One run at a time across the fleet: `None` while another run holds it.
pub async fn try_lock_run(
    pool: &PgPool,
) -> Result<Option<sqlx::Transaction<'static, sqlx::Postgres>>, GcError> {
    let mut tx = pool.begin().await?;
    // Held idle for the whole walk: exempt it from the pool's idle timeout.
    sqlx::query("SET LOCAL idle_in_transaction_session_timeout = 0")
        .execute(&mut *tx)
        .await?;
    let held: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
        .bind(GC_RUN_LOCK_KEY)
        .fetch_one(&mut *tx)
        .await?;
    Ok(held.then_some(tx))
}

/// Every plain column (`schema.table.column`) holding keys the content tree's copy stays alive
/// for. A chunk of candidates is checked against each with `column = ANY($1)`. The Builder's
/// published item hashes (`items.content_hash`, imported from the chain, and
/// `items.catalyst_content_hash`, the deployed entity) are public references; its draft and
/// upload columns are [`ITEM_FILES_SOURCES`], so a private record never keeps a public copy.
pub const CONTENT_SOURCES: &[&str] = &[
    "content.deployments.entity_id",
    "content.content_files.content_hash",
    "content.active_pointers.entity_id",
    "content.local_entities.entity_id",
    "content.snapshots.hash",
    "content.failed_deployments.entity_id",
    "content.pending_deployments.entity_id",
    "content.pending_deployment_files.hash",
    "explore.satellite_region.blob_cid",
    "explore.world_manifest.blob_cid",
    "explore.poster.blob_cid",
    "worlds.worlds.thumbnail_hash",
    "worlds.thumbnail_aliases.blob_cid",
    "worlds.federation_worlds.thumbnail_hash",
    "worlds.world_scenes.entity_id",
    "worlds.retired_world_scenes.entity_id",
    "worlds.pending_scenes.entity_id",
    "worlds.pending_scene_files.hash",
    "social.community_thumbnails.thumbnail_hash",
    "social.community_contents.cid",
    "social.player_report_evidence.content_hash",
    "social.mls_commits.commit_cid",
    "social.mls_commits.welcome_cid",
    "social.mls_message_refs.ciphertext_cid",
    "social.profile_images.blob_cid",
    "builder.items.content_hash",
    "builder.items.catalyst_content_hash",
    "camera_reel.images.image_hash",
    "camera_reel.images.thumbnail_hash",
    "shop.outfit_thumbnails.blob_cid",
    "shop.campaign_images.blob_cid",
];

/// The columns that keep the item-files tree's copy alive: the upload record its only writer
/// (the Builder's item upload and video routes) commits beside the bytes, and a draft's computed
/// hash. Neither keeps a public copy ([`CONTENT_SOURCES`]).
pub const ITEM_FILES_SOURCES: &[&str] = &[
    "builder.items.local_content_hash",
    "builder.uploaded_contents.hash",
];

/// The column that keeps the restricted report-evidence tree's copy alive: an evidence row whose
/// `storage_namespace` names that tree ([`TREE_COLUMN_SOURCES`]). It keeps no public copy.
pub const REPORT_EVIDENCE_SOURCES: &[&str] = &["social.player_report_evidence.content_hash"];

/// Sources listed in more than one tree's catalog whose rows each record the tree holding their
/// copy, with that column: a row keeps a key alive only in the tree whose
/// [`Namespace::name`] it stores, so legacy evidence in the content tree and evidence in the
/// restricted tree have independent lifetimes, and switching a row to the restricted tree
/// leaves its public copy to the content tree's other references. A catalog that names no tree
/// ([`EVERY_TREE`]) counts every row.
pub const TREE_COLUMN_SOURCES: &[(&str, &str)] = &[(
    "social.player_report_evidence.content_hash",
    "social.player_report_evidence.storage_namespace",
)];

/// One tree's reference catalog: the row sources that keep its copy of a key alive, and whether
/// the scene content lists ([`JSON_SOURCES`]) and the configured global scenes ([`Pins`]) do too.
/// `tree` is the tree it answers for, which restricts the [`TREE_COLUMN_SOURCES`] rows.
#[derive(Debug, Clone, Copy)]
struct Catalog {
    sources: &'static [&'static [&'static str]],
    scenes: bool,
    tree: Option<Namespace>,
}

impl Catalog {
    fn sources(self) -> impl Iterator<Item = &'static str> {
        self.sources.iter().flat_map(|list| list.iter().copied())
    }
}

/// Every tree's catalog at once: what a caller that names no tree keeps
/// ([`referenced_rows_among_on`]). [`REPORT_EVIDENCE_SOURCES`] is in [`CONTENT_SOURCES`], read
/// here for every row whichever tree it names.
const EVERY_TREE: Catalog = Catalog {
    sources: &[CONTENT_SOURCES, ITEM_FILES_SOURCES],
    scenes: true,
    tree: None,
};

/// The catalog of `namespace`'s tree. A namespace without one has no reference authority, so
/// nothing may be unlinked from it.
fn catalog(namespace: Namespace) -> Result<Catalog, GcError> {
    match namespace {
        Namespace::Content => Ok(Catalog {
            sources: &[CONTENT_SOURCES],
            scenes: true,
            tree: Some(Namespace::Content),
        }),
        Namespace::ItemFiles => Ok(Catalog {
            sources: &[ITEM_FILES_SOURCES],
            scenes: false,
            tree: Some(Namespace::ItemFiles),
        }),
        Namespace::ReportEvidence => Ok(Catalog {
            sources: &[REPORT_EVIDENCE_SOURCES],
            scenes: false,
            tree: Some(Namespace::ReportEvidence),
        }),
        other => Err(GcError::Unreadable(format!(
            "no reference catalog is declared for the {} tree; refusing to unlink from it",
            other.name()
        ))),
    }
}

/// The row sources that keep `namespace`'s copy of a key alive; an error for a namespace
/// without a declared catalog.
pub fn reference_sources(namespace: Namespace) -> Result<Vec<&'static str>, GcError> {
    Ok(catalog(namespace)?.sources().collect())
}

/// Refuses a tree whose reference sources, or the tree columns of its
/// [`TREE_COLUMN_SOURCES`], are not all in the schema: a missing column would otherwise read as
/// a tree nothing names.
async fn require_sources(
    pool: &PgPool,
    namespace: Namespace,
    catalog: Catalog,
) -> Result<(), GcError> {
    let mut sources: Vec<&str> = catalog.sources().collect();
    if catalog.tree.is_some() {
        sources.extend(
            TREE_COLUMN_SOURCES
                .iter()
                .filter(|(source, _)| sources.contains(source))
                .map(|(_, column)| *column)
                .collect::<Vec<_>>(),
        );
    }
    let missing: Vec<String> = sqlx::query_scalar(
        "SELECT s FROM unnest($1::text[]) s WHERE NOT EXISTS ( \
           SELECT 1 FROM information_schema.columns c \
           WHERE c.table_schema || '.' || c.table_name || '.' || c.column_name = s)",
    )
    .bind(&sources)
    .fetch_all(pool)
    .await?;
    if missing.is_empty() {
        Ok(())
    } else {
        Err(GcError::Unreadable(format!(
            "the {} tree's reference sources {missing:?} are missing; refusing to unlink from it",
            namespace.name()
        )))
    }
}

/// Columns whose names look like store keys but are not, with the reason.
pub const NOT_STORE_KEYS: &[(&str, &str)] = &[
    (
        "ops.blob_handoff_pins.cid",
        "a handoff pin, not a reference: every unlink check reads the live pins itself \
         (handoff::pinned_among) and the collector takes the file once the pin expires",
    ),
    (
        "builder.items.thumbnail",
        "the file name of an item's thumbnail, a key of its contents: \
         builder.uploaded_contents.hash holds the reference to that file's bytes",
    ),
    (
        "builder.item_contents.hash",
        "a name an item gives a file: builder.uploaded_contents.hash holds the reference while an \
         item names an uploaded file",
    ),
    (
        "social.profile_image_jobs.entity_id",
        "the profile a job draws; the worker reads its content.deployments row, never the entity file",
    ),
    (
        "social.profile_image_jobs.avatar_hash",
        "a digest of the avatar's look, which names no stored bytes",
    ),
    (
        "content.processed_snapshots.hash",
        "a peer snapshot processing receipt; the peer snapshot file is temporary",
    ),
    (
        "content.failed_deployments.snapshot_hash",
        "the provenance of a failed deployment; retries fetch the entity by its own id",
    ),
    (
        "content.snapshots.replaced_hashes",
        "the snapshot files a newer snapshot replaced: garbage for this collector",
    ),
    (
        "camera_reel.withheld_blobs.hash",
        "the blobs of rejected or deleted photos: garbage for this collector",
    ),
    ("camera_reel.images.image_content_type", "a MIME type"),
    (
        "explore_api.auth_identities.identity_id",
        "an /auth-api identity's random id",
    ),
    (
        "explore_api.auth_identity_tombstones.identity_id",
        "an /auth-api identity's random id",
    ),
    (
        "explore_api.auth_request_relays.call_hash",
        "a keccak of a relayed signed call",
    ),
    (
        "explore_api.auth_request_relays.tx_hash",
        "a transaction hash",
    ),
    ("explore.place.image_url", "a URL"),
    ("explore.place_world_local.image_url", "a URL"),
    (
        "explore.world_scene_place.entity_id",
        "a non-owning deployment link: worlds.world_scenes holds the blob reference; \
         retiring a place clears the link, while its UUID and storage remain",
    ),
    (
        "explore.world_scene_binding.entity_id",
        "retained evidence of which scene UUID a deployment held, for stream notice \
         recovery; worlds.world_scenes and retired_world_scenes hold the blob references",
    ),
    (
        "explore.place_indexed.image_url",
        "a URL (the view over the place tables)",
    ),
    ("explore.schedules_local.image", "a URL"),
    (
        "content.pending_deployments.content_hashes",
        "a partial upload's manifest: content.pending_deployment_files names every key \
         it stored or found stored",
    ),
    (
        "content.pending_deployment_files.entity_id",
        "the upload a receipt belongs to: content.pending_deployments.entity_id holds the \
         reference to its entity file",
    ),
    (
        "content.forward_outbox.entity_id",
        "a forwarding record: content.deployments holds the reference, and a deployment gone \
         from it is superseded, never sent",
    ),
    (
        "ops.abgen_conversion.entity_id",
        "a conversion record: content.deployments or worlds.world_scenes holds the reference; \
         a row never keeps a blob alive",
    ),
    (
        "ops.asset_bundle_manifests.entity_id",
        "the entity a stored manifest describes: content.deployments or worlds.world_scenes \
         holds the reference; a manifest never keeps a blob alive",
    ),
    (
        "worlds.forward_outbox.entity_id",
        "a forwarding record: worlds.world_scenes holds the reference, and a scene gone from \
         it is superseded, never sent",
    ),
    (
        "worlds.pending_scene_files.entity_id",
        "the upload a file belongs to: worlds.pending_scenes.entity_id holds the reference",
    ),
    (
        "worlds.completed_scene_uploads.entity_id",
        "a completion receipt: worlds.world_scenes holds the reference while the scene is live",
    ),
    ("explore.place_reports.entity_id", "a place id"),
    ("explore.user_favorites.entity_id", "a place id"),
    ("explore.user_likes.entity_id", "a place id"),
    ("explore.place_interaction_counts.entity_id", "a place id"),
    (
        "explore.place_content_ratings.entity_id",
        "a place id or a world name",
    ),
    (
        "explore.signed_actions.signature_hash",
        "an envelope digest",
    ),
    ("worlds.worlds.access_secret_hash", "a bcrypt hash"),
    (
        "builder.item_curations.content_hash",
        "the keccak-256 digest of a reviewed third-party item",
    ),
    (
        "builder.validation_requests.content_hashes",
        "the entity hashes of the items a validator claim named: a record of what it judged",
    ),
    ("shop.items.image", "a URL"),
    (
        "shop.item_offer.image",
        "a URL: its item's shop.items.image",
    ),
    (
        "shop.items.content_hash",
        "the subgraph's copy of an item's entity hash",
    ),
    ("shop.trades.hashed_signature", "an order digest"),
    (
        "shop.account_listing_offer.hashed_signature",
        "a copy of an order digest",
    ),
    (
        "shop.trade_listing_legs.hashed_signature",
        "a copy of an order digest",
    ),
    (
        "shop.trade_cancellations.target_hashed_signature",
        "an order digest",
    ),
    ("shop.moderation_flags.target_hash", "an order digest"),
    ("shop.disputes.trade_hash", "an order digest"),
    ("shop.admin_audit.target_hash", "an order digest"),
    ("shop.chain_cursor.last_block_hash", "a block hash"),
    (
        "shop.mirror_state.pass_block_hash",
        "a graph block hash pinned for a catalogue pass",
    ),
    ("shop.chain_checkpoint.block_hash", "a block hash"),
    ("shop.legacy_order_cursor.through_hash", "a block hash"),
    ("shop.sale_input_change.through_hash", "a block hash"),
    ("shop.ethereum_bid_refold.end_hash", "a block hash"),
    ("shop.legacy_order_rebuild.anchor_hash", "a block hash"),
    ("shop.legacy_order_rebuild.upto_hash", "a block hash"),
    ("shop.legacy_order_rebuild.visible_hash", "a block hash"),
    ("land_authz.index_cursor.last_block_hash", "a block hash"),
    ("land_authz.index_cursor.folded_block_hash", "a block hash"),
    ("land_authz.index_cursor.checkpoint_hash", "a block hash"),
    ("shop.trade_event.hashed_signature", "an order digest"),
    ("shop.trade_event.tx_hash", "a transaction hash"),
    ("shop.sale_event.tx_hash", "a transaction hash"),
    ("shop.sale_execution.tx_hash", "a transaction hash"),
    ("shop.sale_publication.block_hash", "a block hash"),
    ("shop.store_sale_line.tx_hash", "a transaction hash"),
    (
        "shop.verified_store_sale_line.tx_hash",
        "a transaction hash",
    ),
    ("shop.name_purchase.tx_hash", "a transaction hash"),
    ("shop.nft_event.tx_hash", "a transaction hash"),
    ("shop.collection_event_tx.tx_hash", "a transaction hash"),
    (
        "shop.curation_attestation.block_hash",
        "a Polygon block hash: the scan's pin",
    ),
    (
        "shop.curation_attestation_staged.tx_hash",
        "a transaction hash",
    ),
    (
        "shop.curation_attestation_height.block_hash",
        "a Polygon block hash the subgraph proved at a height",
    ),
    (
        "shop.curation_attestation_log.tx_hash",
        "a transaction hash",
    ),
    (
        "shop.collection_event.content_hash",
        "the content hash a collection's item records on chain; the item's deployment references its blobs",
    ),
    ("shop.collection_hint.read_hash", "a block hash"),
    ("shop.collection_seed.read_hash", "a block hash"),
    ("shop.mana_transfer.transaction_hash", "a transaction hash"),
    ("shop.tip_claim.transaction_hash", "a transaction hash"),
    ("shop.coupons.hashed_signature", "an order digest"),
    ("shop.fed_actions.signature_hash", "an envelope digest"),
    ("shop.fed_actions.target_hash", "an envelope digest"),
    ("shop.fed_actions.tx_hash", "a transaction hash"),
    ("economy.transactions.tx_hash", "a transaction hash"),
    ("shop.broker_purchases.tx_hash", "a transaction hash"),
    (
        "shop.broker_purchases.forward_tx_hash",
        "a transaction hash",
    ),
    (
        "shop.broker_purchases.trade_hashed_signature",
        "an order digest",
    ),
    (
        "shop.broker_purchases.released_tx_hashes",
        "transaction hashes",
    ),
    (
        "shop.broker_purchases.released_forward_tx_hashes",
        "transaction hashes",
    ),
    ("shop.escrow_actions.tx_hash", "a transaction hash"),
    (
        "shop.escrow_actions.released_tx_hashes",
        "transaction hashes",
    ),
    (
        "shop.name_transfers.released_tx_hashes",
        "transaction hashes",
    ),
    ("shop.name_transfers.tx_hash", "a transaction hash"),
    (
        "shop.relayer_sent_nonces.tx_hash",
        "the transaction hash a relayer sent at a nonce",
    ),
    ("shop.rental_event.tx_hash", "a transaction hash"),
    ("shop.executions.tx_hash", "a transaction hash"),
    (
        "credits.goal_grants.credit_hash",
        "a CreditsManager credit digest",
    ),
    ("credits.season_goals.thumbnail", "an external image URL"),
    (
        "credits.goal_progress.thumbnail",
        "a snapshotted external image URL",
    ),
    (
        "credits.authorizations.credit_hash",
        "a CreditsManager credit digest",
    ),
    (
        "credits.authorizations.submitted_tx_hash",
        "a transaction hash",
    ),
    (
        "credits.revocations.credit_hash",
        "a CreditsManager credit digest",
    ),
    ("credits.revocations.tx_hash", "a transaction hash"),
    (
        "credits.shop_activity_progress.seek_hash",
        "the expected block hash in the Shop activation ancestry walk",
    ),
    (
        "credits.name_routes.call_hash",
        "a CreditsManager custom external call digest",
    ),
    ("land_authz.authz_event.tx_hash", "a transaction hash"),
    (
        "credits.studio_budget_entries.request_hash",
        "the digest of a budget request's body, which an idempotent retry must repeat",
    ),
    (
        "social.community_signed_actions.signature_hash",
        "an envelope digest",
    ),
    (
        "social.community_signed_actions.content_hash",
        "a post body's sha256; its blob is social.community_contents.cid",
    ),
    (
        "social.community_contents.content_hash",
        "a post body's sha256; its blob is the row's cid",
    ),
    (
        "social.community_content_uploads.content_hash",
        "a post body's sha256; its blob is social.community_contents.cid",
    ),
    (
        "social.mls_key_packages.ref_hash",
        "a key package digest; the bytes are in the row",
    ),
    (
        "social.mls_groups.last_commit_hash",
        "the wire sha256 of a commit (its bytes are commit_cid)",
    ),
    (
        "social.mls_commits.commit_hash",
        "the wire sha256 of a commit (its bytes are commit_cid)",
    ),
    (
        "social.mls_message_refs.signature_hash",
        "a message ref digest",
    ),
    (
        "social.mls_message_refs.ciphertext_hash",
        "the wire sha256 of a ciphertext (its bytes are ciphertext_cid)",
    ),
    (
        "builder.collection_publications.tx_hash",
        "a transaction hash",
    ),
    (
        "social.community_mirror.thumbnail_url",
        "a URL (the upstream CDN's thumbnail of a mirrored community)",
    ),
    (
        "social.referral_reward_images.reward_image_url",
        "a URL returned by the rewards API",
    ),
    ("credits.usages.tx_hash", "a transaction hash"),
    (
        "social.profile_images.entity_id",
        "the profile entity an image was drawn for; its blob is the row's blob_cid",
    ),
    (
        "shop.outfits.thumbnail_hash",
        "the sha256 wire id of an outfit thumbnail; its blob is shop.outfit_thumbnails.blob_cid",
    ),
    (
        "shop.outfit_thumbnails.hash",
        "the sha256 wire id of the bytes; the blob is the row's blob_cid",
    ),
    (
        "shop.campaign_images.hash",
        "the sha256 wire id of a campaign image; the blob is the row's blob_cid",
    ),
    (
        "shop.treasury_pending_refill.swap_tx_hash",
        "a transaction hash",
    ),
    (
        "shop.treasury_pending_refill.transfer_tx_hash",
        "a transaction hash",
    ),
];

/// JSON documents that embed store keys, read beside the content tree's
/// plain sources: the world scene and pending upload entities'
/// `content[].hash`. They keep no item file.
pub const JSON_SOURCES: &[&str] = &[
    "worlds.world_scenes.entity",
    "worlds.retired_world_scenes.entity",
    "worlds.pending_scenes.entity",
];

/// The age floor: at least an hour, and at least the widest store-then-row
/// gap (a multipart upload plus its processing).
pub fn orphan_age_floor(
    multipart_upload_timeout_ms: u64,
    deployment_processing_timeout_ms: u64,
) -> Duration {
    Duration::from_millis(
        multipart_upload_timeout_ms.saturating_add(deployment_processing_timeout_ms),
    )
    .max(MIN_ORPHAN_AGE)
}

#[derive(Debug, thiserror::Error)]
pub enum GcError {
    #[error("reading the reference set: {0}")]
    Database(#[from] sqlx::Error),
    #[error("the reference set cannot be read exactly: {0}")]
    Unreadable(String),
    #[error("enumerating the store: {0}")]
    Store(#[from] StorageError),
    #[error("reading {0}: {1}")]
    Io(String, std::io::Error),
    #[error(
        "refusing to collect: no domain names any stored key, which usually means the database is empty or misconfigured; re-run with allow_empty_reference_set to collect anyway"
    )]
    EmptyReferenceSet,
    #[error("publishes kept the store lock busy; retry later")]
    LockTimeout,
}

#[derive(Debug, Clone, Copy)]
pub struct GcOptions {
    pub dry_run: bool,
    pub min_age: Duration,
    pub allow_empty_reference_set: bool,
}

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GcReport {
    pub dry_run: bool,
    pub scanned: usize,
    pub candidates: usize,
    pub removed: usize,
    pub removed_bytes: u64,
    pub failed: usize,
    /// Aged files kept because a domain names them.
    pub references: usize,
    /// Candidates kept because they were stored again during the run.
    pub refreshed: usize,
    pub min_age_seconds: u64,
}

fn content_hashes(
    owner: &str,
    content: Option<&Value>,
    out: &mut HashSet<String>,
) -> Result<(), GcError> {
    let items = match content {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::Array(items)) => items,
        Some(_) => {
            return Err(GcError::Unreadable(format!(
                "{owner} stores a non-array content list"
            )));
        }
    };
    for item in items {
        match item.get("hash").and_then(Value::as_str) {
            Some(hash) if !hash.is_empty() => {
                out.insert(hash.to_string());
            }
            _ => {
                return Err(GcError::Unreadable(format!(
                    "{owner} has a content entry without a usable hash"
                )));
            }
        }
    }
    Ok(())
}

/// The entity id of each `urn:decentraland:entity:<id>[?...]` the
/// configuration names (the global scenes every world loads).
pub fn global_scene_entity_ids(urns: &[String]) -> Vec<String> {
    urns.iter()
        .filter_map(|urn| {
            urn.split_once("urn:decentraland:entity:")
                .map(|(_, rest)| rest)
        })
        .map(|rest| rest.split('?').next().unwrap_or(rest).trim().to_string())
        .filter(|cid| !cid.is_empty())
        .collect()
}

/// `(table, column)` of a `schema.table.column` source name.
fn split_source(source: &str) -> (&str, &str) {
    let (table, column) = source.rsplit_once('.').expect("schema.table.column");
    (table, column)
}

/// Refuses a run over world scenes or pending uploads whose content lists
/// cannot be read exactly (a caller deletes what the references do not name).
async fn check_json_sources(pool: &PgPool) -> Result<(), GcError> {
    let bad: Option<String> = sqlx::query_scalar(
        "SELECT entity_id FROM (SELECT entity_id, entity FROM worlds.world_scenes \
           UNION ALL SELECT entity_id, entity FROM worlds.retired_world_scenes \
           UNION ALL SELECT entity_id, entity FROM worlds.pending_scenes) s \
         WHERE jsonb_typeof(s.entity) <> 'object' \
            OR jsonb_typeof(s.entity -> 'content') NOT IN ('array', 'null') \
            OR (jsonb_typeof(s.entity -> 'content') = 'array' AND EXISTS ( \
                SELECT 1 FROM jsonb_array_elements(s.entity -> 'content') e \
                WHERE jsonb_typeof(e -> 'hash') IS DISTINCT FROM 'string' OR e ->> 'hash' = '')) \
         LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    match bad {
        Some(entity_id) => Err(GcError::Unreadable(format!(
            "scene {entity_id} stores an entity whose content list is not an array of hashed files"
        ))),
        None => Ok(()),
    }
}

/// What a content reference check keeps beyond the database rows: the global
/// scenes the configuration names, read from the content tree. `storage` is also the
/// tree a check answers for ([`Storage::namespace`]): an item-files handle reads its own
/// catalog and no pins.
#[derive(Clone, Copy)]
pub struct Pins<'a> {
    pub storage: &'a Storage,
    pub global_scenes_urn: &'a [String],
}

impl<'a> Pins<'a> {
    pub fn new(storage: &'a Storage, global_scenes_urn: &'a [String]) -> Self {
        Self {
            storage,
            global_scenes_urn,
        }
    }
}

/// The small reference documents read whole: the global scenes the
/// configuration names (their entity file and its content list). They pin
/// only the content tree; empty for any other.
pub async fn fixed_references(
    conn: &mut sqlx::PgConnection,
    pins: Pins<'_>,
) -> Result<HashSet<String>, GcError> {
    let mut keys = HashSet::new();
    if pins.storage.namespace() != Namespace::Content {
        return Ok(keys);
    }
    for entity_id in global_scene_entity_ids(pins.global_scenes_urn) {
        if let Some(bytes) = pins.storage.retrieve_on(&mut *conn, &entity_id).await? {
            let entity: Value = serde_json::from_slice(&bytes).map_err(|e| {
                GcError::Unreadable(format!(
                    "global scene entity {entity_id} does not parse: {e}"
                ))
            })?;
            content_hashes(
                &format!("global scene {entity_id}"),
                entity.get("content"),
                &mut keys,
            )?;
        }
        keys.insert(entity_id);
    }
    Ok(keys)
}

/// Plain references are durable except for mirror-observed thumbnail aliases, and a
/// [`TREE_COLUMN_SOURCES`] row counts only for the tree it names when `tree` is one.
fn reference_predicate(tree: Option<Namespace>, source: &str) -> String {
    let mut predicate = match source {
        "worlds.thumbnail_aliases.blob_cid" => {
            " AND (mirror_expires_at IS NULL OR mirror_expires_at > now())".to_string()
        }
        _ => String::new(),
    };
    if let Some(tree) = tree
        && let Some((_, column)) = TREE_COLUMN_SOURCES.iter().find(|(s, _)| *s == source)
    {
        let (_, column) = split_source(column);
        // A registry name: lowercase letters and hyphens, never caller input.
        predicate.push_str(&format!(" AND {column} = '{}'", tree.name()));
    }
    predicate
}

/// Whether any domain names any key in any tree at all (the empty-set refusal: an empty
/// catalog means an empty or misconfigured database, whichever tree is walked).
async fn any_reference(pool: &PgPool) -> Result<bool, GcError> {
    for source in EVERY_TREE.sources() {
        let (table, column) = split_source(source);
        let live = reference_predicate(EVERY_TREE.tree, source);
        let present: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT EXISTS (SELECT 1 FROM {table} WHERE {column} IS NOT NULL AND {column} <> ''{live})"
        )))
        .fetch_one(pool)
        .await?;
        if present {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The keys among `keys` whose copy in `pins.storage`'s tree some domain names: that tree's
/// catalog, one `= ANY` probe per source (index-served on the large tables), and for the
/// content tree the fixed references and the world scenes' and pending uploads' content lists,
/// retired ones included until evicted, and the keys a live handoff pin holds in that tree
/// ([`handoff::pinned_among`]). Every path that unlinks by reference runs this check for the
/// tree it unlinks from.
pub async fn referenced_among_on(
    conn: &mut sqlx::PgConnection,
    pins: Pins<'_>,
    keys: &[String],
) -> Result<HashSet<String>, GcError> {
    let mut found = references_among(conn, pins, keys, true).await?;
    found.extend(handoff::pinned_among(conn, &[pins.storage.namespace()], keys).await?);
    Ok(found)
}

/// The keys among `keys` any tree's rows name, without the fixed references: every source of
/// both catalogs, as before the trees had catalogs of their own, and every live handoff pin of a
/// collectable tree. A key named for one tree is kept for both, so only an unlink from the
/// content tree may use it, and an unlink that knows its tree reads [`referenced_rows_among_in`].
pub async fn referenced_rows_among_on(
    conn: &mut sqlx::PgConnection,
    keys: &[String],
) -> Result<HashSet<String>, GcError> {
    let mut found = rows_among(conn, EVERY_TREE, keys, true, ALL_ROWS).await?;
    let trees: Vec<Namespace> = Namespace::ALL
        .into_iter()
        .filter(|n| n.collectable())
        .collect();
    found.extend(handoff::pinned_among(conn, &trees, keys).await?);
    Ok(found)
}

/// [`referenced_rows_among_on`] for `namespace`'s tree alone: its catalog's rows and its live
/// handoff pins, without the fixed references.
pub async fn referenced_rows_among_in(
    conn: &mut sqlx::PgConnection,
    namespace: Namespace,
    keys: &[String],
) -> Result<HashSet<String>, GcError> {
    let mut found = rows_among(conn, catalog(namespace)?, keys, true, ALL_ROWS).await?;
    found.extend(handoff::pinned_among(conn, &[namespace], keys).await?);
    Ok(found)
}

/// The oldest transaction a scan started now might not see: rows it misses were written at or after it.
async fn scene_fence(pool: &PgPool) -> Result<i64, GcError> {
    Ok(
        sqlx::query_scalar("SELECT pg_snapshot_xmin(pg_current_snapshot())::text::bigint")
            .fetch_one(pool)
            .await?,
    )
}

/// [`referenced_among_on`], reading only scene and pending-upload rows written at or after `fence`;
/// handoff pins are read whole.
async fn referenced_since(
    conn: &mut sqlx::PgConnection,
    pins: Pins<'_>,
    keys: &[String],
    fence: i64,
) -> Result<HashSet<String>, GcError> {
    if keys.is_empty() {
        return Ok(HashSet::new());
    }
    let catalog = catalog(pins.storage.namespace())?;
    // Assigning this transaction an id pins `age()` to it.
    let current: i64 = sqlx::query_scalar("SELECT pg_current_xact_id()::text::bigint")
        .fetch_one(&mut *conn)
        .await?;
    let fixed = fixed_references(conn, pins).await?;
    let mut found = rows_among(conn, catalog, keys, true, (current - fence).max(0)).await?;
    found.extend(keys.iter().filter(|k| fixed.contains(*k)).cloned());
    found.extend(handoff::pinned_among(conn, &[pins.storage.namespace()], keys).await?);
    Ok(found)
}

/// [`referenced_among_on`] on a pooled connection.
pub async fn referenced_among(
    pool: &PgPool,
    pins: Pins<'_>,
    keys: &[String],
) -> Result<HashSet<String>, GcError> {
    let mut conn = pool.acquire().await?;
    referenced_among_on(&mut conn, pins, keys).await
}

/// The keys among `keys` published content names: [`referenced_among`] without the pending
/// partial uploads, which charge for content only they keep, and without handoff pins, which
/// keep a file without publishing it.
pub async fn published_among(
    pool: &PgPool,
    pins: Pins<'_>,
    keys: &[String],
) -> Result<HashSet<String>, GcError> {
    let mut conn = pool.acquire().await?;
    published_among_on(&mut conn, pins, keys).await
}

/// Published references using the caller's existing session.
pub async fn published_among_on(
    conn: &mut sqlx::PgConnection,
    pins: Pins<'_>,
    keys: &[String],
) -> Result<HashSet<String>, GcError> {
    references_among(conn, pins, keys, false).await
}

async fn references_among(
    conn: &mut sqlx::PgConnection,
    pins: Pins<'_>,
    keys: &[String],
    pending: bool,
) -> Result<HashSet<String>, GcError> {
    let catalog = catalog(pins.storage.namespace())?;
    if keys.is_empty() {
        return Ok(HashSet::new());
    }
    let fixed = fixed_references(conn, pins).await?;
    let mut found = rows_among(conn, catalog, keys, pending, ALL_ROWS).await?;
    found.extend(keys.iter().filter(|k| fixed.contains(*k)).cloned());
    Ok(found)
}

/// The database rows' part of [`references_among`] for `catalog`, counting only scene and
/// pending-upload rows at most `max_age` transactions old.
async fn rows_among(
    conn: &mut sqlx::PgConnection,
    catalog: Catalog,
    keys: &[String],
    pending: bool,
    max_age: i64,
) -> Result<HashSet<String>, GcError> {
    let mut found = HashSet::new();
    if keys.is_empty() {
        return Ok(found);
    }
    for source in catalog.sources() {
        if !pending && PENDING_PREFIXES.iter().any(|p| source.starts_with(p)) {
            continue;
        }
        let (table, column) = split_source(source);
        let live = reference_predicate(catalog.tree, source);
        let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT DISTINCT {column} FROM {table} WHERE {column} = ANY($1){live}"
        )))
        .bind(keys)
        .fetch_all(&mut *conn)
        .await?;
        found.extend(rows);
    }
    if catalog.scenes {
        found.extend(scene_rows_among(conn, keys, pending, max_age).await?);
    }
    Ok(found)
}

/// The scene content lists' part of [`rows_among`]: a scan of every world scene (and pending
/// upload) row at most `max_age` transactions old, served by no index.
async fn scene_rows_among(
    conn: &mut sqlx::PgConnection,
    keys: &[String],
    pending: bool,
    max_age: i64,
) -> Result<HashSet<String>, GcError> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT e ->> 'hash' FROM (SELECT entity FROM worlds.world_scenes WHERE age(xmin) <= $3 \
           UNION ALL SELECT entity FROM worlds.retired_world_scenes WHERE age(xmin) <= $3 \
           UNION ALL SELECT entity FROM worlds.pending_scenes WHERE $2 AND age(xmin) <= $3) s \
         CROSS JOIN LATERAL jsonb_array_elements(CASE WHEN jsonb_typeof(s.entity -> 'content') = 'array' THEN s.entity -> 'content' ELSE '[]'::jsonb END) e \
         WHERE e ->> 'hash' = ANY($1)",
    )
    .bind(keys)
    .bind(pending)
    .bind(max_age)
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows.into_iter().collect())
}

/// The partial-upload staging sources, content's and worlds' ([`published_among`] leaves them out).
const PENDING_PREFIXES: [&str; 2] = ["content.pending_", "worlds.pending_"];

/// A `max_age` that counts every row.
const ALL_ROWS: i64 = i32::MAX as i64;

const CHUNK: usize = 2_000;

/// Files one hold of the exclusive store lock re-checks and unlinks at most.
pub const UNLINK_BATCH: usize = 200;

/// How long one hold goes on starting unlinks, counted from the lock's grant: a hold ends once
/// it has spent this long on its re-check and files or reached [`UNLINK_BATCH`], so a pin or a
/// writer waiting for the shared side ([`handoff::BODY_PIN_WAIT`], [`SHARED_LOCK_WAIT`]) waits
/// for about this plus the file in progress. On the shared mount an unlink was measured at
/// about 5 ms; with an open costing as much, that is some 25 files a hold, where 200 held the
/// lock about 2 s. Each hold re-checks at most twice what the one before settled.
pub const UNLINK_HOLD: Duration = Duration::from_millis(250);

/// Whether the stored file `id` was last written at least `min_age` before
/// `now`; `None` when it is not stored.
async fn aged(
    storage: &Storage,
    id: &str,
    now: SystemTime,
    min_age: Duration,
) -> Result<Option<bool>, GcError> {
    let Some(path) = storage.file_path(id).await? else {
        return Ok(None);
    };
    let modified = match tokio::fs::metadata(&path).await {
        Ok(meta) => meta.modified().ok(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(GcError::Io(path.display().to_string(), e)),
    };
    Ok(Some(
        modified
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|age| age >= min_age),
    ))
}

/// The scene content lists that name some of a reclaim's keys, read before the store lock
/// ([`scan_scenes`]); under it [`unlink_orphans_on`] re-reads only rows written since `fence`.
/// They keep only content-tree copies.
pub struct SceneScan {
    fence: i64,
    referenced: HashSet<String>,
}

/// The unlocked half of reclaiming staged blobs, as the collector's walk: refuses unreadable
/// content lists, then reads every scene content list naming one of `keys`. Its cost grows with
/// the world scenes, so it runs before [`lock_store_exclusive`].
pub async fn scan_scenes(pool: &PgPool, keys: &[String]) -> Result<SceneScan, GcError> {
    check_json_sources(pool).await?;
    let fence = scene_fence(pool).await?;
    let referenced = scene_rows_among(&mut *pool.acquire().await?, keys, true, ALL_ROWS).await?;
    Ok(SceneScan { fence, referenced })
}

/// Whether a hold of the exclusive store lock begun at `started` that has settled `settled`
/// files is spent: it has settled at least one, and [`UNLINK_BATCH`] files or [`UNLINK_HOLD`].
pub fn hold_spent(started: Instant, settled: usize) -> bool {
    settled > 0 && (settled >= UNLINK_BATCH || started.elapsed() >= UNLINK_HOLD)
}

/// [`unlink_orphans_on`]'s answer.
#[derive(Debug, Default)]
pub struct Unlinked {
    /// Keys whose unlink failed.
    pub failed: HashSet<String>,
    /// Keys the hold did not reach: neither checked nor unlinked. The caller keeps whatever
    /// names them and settles them in another hold.
    pub unsettled: Vec<String>,
}

/// Unlinks from `pins.storage`'s tree those of `keys` its catalog does not name, on `lock` (a
/// [`lock_store_exclusive`] transaction): for a writer reclaiming the blobs it staged, with no
/// age floor. `scan` is [`scan_scenes`] over the same keys; under the lock only the indexed
/// sources, the fixed references and the scenes written since its fence are read, as the
/// collector does; scenes and pins count for the content tree only. The
/// exclusive lock orders it against the writers that take the shared side and re-check the files
/// they name (see [`lock_store_shared`]); other writers are not ordered. Like a collector hold it
/// stops once [`hold_spent`] (counted from this call), leaving the rest unsettled.
pub async fn unlink_orphans_on(
    lock: &mut sqlx::PgConnection,
    pins: Pins<'_>,
    keys: &[String],
    scan: &SceneScan,
) -> Result<Unlinked, GcError> {
    let started = Instant::now();
    let scenes = catalog(pins.storage.namespace())?.scenes;
    let rest: Vec<String> = keys
        .iter()
        .filter(|k| !(scenes && scan.referenced.contains(*k)))
        .cloned()
        .collect();
    let (held, beyond) = rest.split_at(rest.len().min(UNLINK_BATCH));
    let referenced = referenced_since(&mut *lock, pins, held, scan.fence).await?;
    let mut unlinked = Unlinked::default();
    let mut settled = 0;
    for key in held {
        if hold_spent(started, settled) {
            break;
        }
        settled += 1;
        if referenced.contains(key) {
            continue;
        }
        if let Err(error) = pins.storage.delete_strict(key).await {
            tracing::warn!(key, %error, "could not unlink a reclaimed staged blob");
            unlinked.failed.insert(key.clone());
        }
    }
    unlinked.unsettled = held[settled..].iter().chain(beyond).cloned().collect();
    Ok(unlinked)
}

/// One collection pass: each registered CID tree ([`Storage::cid_trees`]) is walked in chunks
/// of aged files, each checked against that tree's own catalog, so a copy lives as long as its
/// own tree's references; a candidate is re-checked right before it is unlinked (a deployment
/// may reuse a stored blob). Every tree's catalog is verified against the schema before
/// anything is unlinked from any tree.
pub async fn collect(
    pool: &PgPool,
    storage: &Storage,
    global_scenes_urn: &[String],
    options: GcOptions,
) -> Result<GcReport, GcError> {
    check_json_sources(pool).await?;
    let mut trees = Vec::new();
    for tree in storage.cid_trees() {
        let catalog = catalog(tree.namespace())?;
        require_sources(pool, tree.namespace(), catalog).await?;
        let pins = Pins::new(tree, global_scenes_urn);
        let fixed = fixed_references(&mut *pool.acquire().await?, pins).await?;
        trees.push((tree, catalog, pins, fixed));
    }
    let refuse_empty = !options.allow_empty_reference_set
        && trees.iter().all(|(_, _, _, fixed)| fixed.is_empty())
        && !any_reference(pool).await?;
    let now = SystemTime::now();
    let mut report = GcReport {
        dry_run: options.dry_run,
        min_age_seconds: options.min_age.as_secs(),
        ..GcReport::default()
    };
    for (tree, catalog, pins, fixed) in trees {
        let mut orphans: Vec<String> = Vec::new();
        let mut chunk: Vec<String> = Vec::with_capacity(CHUNK);
        let mut ids = tree.all_file_ids(None);
        loop {
            let next = ids.next().await?;
            if let Some(id) = &next {
                report.scanned += 1;
                match aged(tree, id, now, options.min_age).await {
                    Ok(Some(aged)) => {
                        if aged && !fixed.contains(id) {
                            chunk.push(id.clone());
                        } else if fixed.contains(id) {
                            report.references += 1;
                        }
                    }
                    Ok(None) => {}
                    // A file fault is this candidate's: it is kept and counted, the pass goes on.
                    Err(e @ (GcError::Io(..) | GcError::Store(StorageError::Io(_)))) => {
                        report.failed += 1;
                        tracing::warn!(key = %id, error = %e, "blob store collector: could not read a candidate's age");
                    }
                    Err(e) => return Err(e),
                }
            }
            if chunk.len() >= CHUNK || (next.is_none() && !chunk.is_empty()) {
                chunk.sort();
                chunk.dedup();
                let referenced =
                    rows_among(&mut *pool.acquire().await?, catalog, &chunk, true, ALL_ROWS)
                        .await?;
                report.references += referenced.len();
                orphans.extend(chunk.drain(..).filter(|id| !referenced.contains(id)));
            }
            if next.is_none() {
                break;
            }
        }
        report.candidates += orphans.len();
        if refuse_empty && !orphans.is_empty() {
            return Err(GcError::EmptyReferenceSet);
        }
        if !options.dry_run {
            unlink_collected(pool, pins, &orphans, options.min_age, &mut report).await?;
        }
    }
    tracing::info!(?report, "blob store collection finished");
    Ok(report)
}

/// Unlinks from `pins.storage`'s tree each candidate its catalog still does not name and still
/// aged, under the exclusive store lock.
async fn unlink_collected(
    pool: &PgPool,
    pins: Pins<'_>,
    orphans: &[String],
    min_age: Duration,
    report: &mut GcReport,
) -> Result<(), GcError> {
    for batch in orphans.chunks(CHUNK) {
        // The full scan runs unlocked; the lock re-checks only what was written since.
        let fence = scene_fence(pool).await?;
        let unlocked = referenced_among(pool, pins, batch).await?;
        let survivors: Vec<String> = batch
            .iter()
            .filter(|id| !unlocked.contains(*id))
            .cloned()
            .collect();
        if survivors.is_empty() {
            continue;
        }
        let (mut rest, mut size) = (&survivors[..], UNLINK_BATCH);
        while !rest.is_empty() {
            let held = &rest[..rest.len().min(size)];
            let done = unlink_held(pool, pins, held, fence, min_age, UNLINK_HOLD, report).await?;
            rest = &rest[done..];
            size = (done * 2).min(UNLINK_BATCH);
        }
    }
    Ok(())
}

/// One hold of the exclusive store lock: the re-check of `survivors` and their unlinks, until
/// `budget` has gone on them. Answers how many of `survivors` it settled, at least one; the rest
/// are the next hold's.
async fn unlink_held(
    pool: &PgPool,
    pins: Pins<'_>,
    survivors: &[String],
    fence: i64,
    min_age: Duration,
    budget: Duration,
    report: &mut GcReport,
) -> Result<usize, GcError> {
    let storage = pins.storage;
    let mut lock = lock_store_exclusive(pool).await?;
    let started = std::time::Instant::now();
    let referenced_now = referenced_since(&mut lock, pins, survivors, fence).await?;
    let mut settled = 0;
    for id in survivors {
        if settled > 0 && started.elapsed() >= budget {
            break;
        }
        settled += 1;
        if referenced_now.contains(id) {
            continue;
        }
        // A blob stored again since the walk is young again: keep it.
        // From an opened descriptor: a stat may answer from a stale attribute cache.
        let meta = match storage.stored_metadata(id).await {
            Ok(Some(meta)) => meta,
            Ok(None) => continue,
            Err(e) => {
                // Kept, but counted: a pass during an outage is not a clean run.
                report.failed += 1;
                tracing::warn!(key = %id, error = %e, "blob store collector: could not recheck a candidate's age");
                continue;
            }
        };
        if !meta
            .modified()
            .ok()
            .and_then(|m| SystemTime::now().duration_since(m).ok())
            .is_some_and(|age| age >= min_age)
        {
            report.refreshed += 1;
            continue;
        }
        let size = meta.len();
        match storage.delete_strict(id).await {
            Ok(()) => {
                report.removed += 1;
                report.removed_bytes += size;
            }
            Err(e) => {
                report.failed += 1;
                tracing::warn!(key = %id, error = %e, "blob store collector: could not remove an unreferenced file");
            }
        }
    }
    lock.commit().await?;
    Ok(settled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use serde_json::json;

    #[tokio::test]
    async fn fixed_references_reuses_the_only_held_connection_for_authority() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let directory = std::env::temp_dir().join(format!("gc-authority-{}", uuid::Uuid::new_v4()));
        let storage = Storage::from_config(&directory).await.unwrap();
        storage.denylist().bind_authority(pool.clone());
        let body = Bytes::from_static(br#"{"content":[]}"#);
        let hash = dcl_auth::hash_bytes_v1(&body);
        storage.store(&hash, body).await.unwrap();
        let urns = [format!("urn:decentraland:entity:{hash}")];
        let mut conn = pool.acquire().await.unwrap();
        let references = tokio::time::timeout(
            Duration::from_secs(2),
            fixed_references(&mut conn, Pins::new(&storage, &urns)),
        )
        .await
        .expect("the reference reader must reuse the held connection")
        .unwrap();
        assert!(references.contains(&hash));
        assert_eq!(storage.denylist().authority_statement_count(), 1);
        drop(conn);
        tokio::fs::remove_dir_all(directory).await.unwrap();
    }

    #[test]
    fn the_floor_is_at_least_an_hour_and_the_upload_window() {
        assert_eq!(orphan_age_floor(1_000, 1_000), MIN_ORPHAN_AGE);
        assert_eq!(
            orphan_age_floor(3_000_000, 1_000_000),
            Duration::from_millis(4_000_000)
        );
    }

    #[test]
    fn a_content_list_without_a_usable_hash_aborts_the_set() {
        let mut out = HashSet::new();
        content_hashes("s", Some(&json!([{ "file": "a", "hash": "h1" }])), &mut out).unwrap();
        assert!(out.contains("h1"));
        assert!(content_hashes("s", Some(&json!([{ "file": "a" }])), &mut out).is_err());
        assert!(content_hashes("s", Some(&json!({ "a": "h" })), &mut out).is_err());
        assert_eq!(
            global_scene_entity_ids(&[
                "urn:decentraland:entity:bafyx?baseUrl=https://x/".into(),
                "nonsense".into()
            ]),
            vec!["bafyx"]
        );
    }

    #[tokio::test]
    async fn a_name_in_an_item_protects_no_blob_and_an_upload_record_does() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            return;
        };
        let item = uuid::Uuid::new_v4();
        let named = format!("bafkreinamed{}", item.simple());
        let owner = "0x1111111111111111111111111111111111111111";
        sqlx::query("INSERT INTO builder.items (id, eth_address, name, type) VALUES ($1, $2, 'Named', 'wearable')")
            .bind(item)
            .bind(owner)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO builder.item_contents (item_id, file, hash, named_by) VALUES ($1, 'model.glb', $2, $3)",
        )
        .bind(item)
        .bind(&named)
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
        let referenced = async || {
            let mut conn = pool.acquire().await.unwrap();
            referenced_rows_among_on(&mut conn, std::slice::from_ref(&named))
                .await
                .unwrap()
                .contains(&named)
        };
        assert!(!referenced().await, "a name alone keeps the blob");
        sqlx::query(
            "INSERT INTO builder.uploaded_contents (hash, size, uploaded_by) VALUES ($1, 1, $2)",
        )
        .bind(&named)
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
        assert!(referenced().await, "an upload record keeps the blob");
        sqlx::query("DELETE FROM builder.items WHERE id = $1")
            .bind(item)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM builder.uploaded_contents WHERE hash = $1")
            .bind(&named)
            .execute(&pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_hash_named_as_an_items_thumbnail_protects_no_blob() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            return;
        };
        let item = uuid::Uuid::new_v4();
        let named = format!("bafkreithumbnail{}", item.simple());
        sqlx::query(
            "INSERT INTO builder.items (id, eth_address, name, type, thumbnail) \
             VALUES ($1, '0x1111111111111111111111111111111111111111', 'Named', 'wearable', $2)",
        )
        .bind(item)
        .bind(&named)
        .execute(&pool)
        .await
        .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        let referenced = referenced_rows_among_on(&mut conn, std::slice::from_ref(&named))
            .await
            .unwrap();
        drop(conn);
        sqlx::query("DELETE FROM builder.items WHERE id = $1")
            .bind(item)
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            !referenced.contains(&named),
            "a thumbnail name alone keeps the blob"
        );
    }

    #[tokio::test]
    async fn an_items_kept_video_protects_its_blob_only_through_an_upload_record() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            return;
        };
        let item = uuid::Uuid::new_v4();
        let video = format!("bafkreikeptvideo{}", item.simple());
        let owner = "0x1111111111111111111111111111111111111111";
        sqlx::query(
            "INSERT INTO builder.items (id, eth_address, name, type, video, video_named_by) \
             VALUES ($1, $2, 'Kept video', 'wearable', $3, $2)",
        )
        .bind(item)
        .bind(owner)
        .bind(&video)
        .execute(&pool)
        .await
        .unwrap();
        let referenced = async || {
            let mut conn = pool.acquire().await.unwrap();
            referenced_rows_among_on(&mut conn, std::slice::from_ref(&video))
                .await
                .unwrap()
                .contains(&video)
        };
        assert!(
            !referenced().await,
            "a kept video's name alone keeps the blob"
        );
        sqlx::query(
            "INSERT INTO builder.uploaded_contents (hash, size, uploaded_by) VALUES ($1, 1, $2)",
        )
        .bind(&video)
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
        assert!(
            referenced().await,
            "its writer's upload record keeps the blob"
        );
        sqlx::query("DELETE FROM builder.items WHERE id = $1")
            .bind(item)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM builder.uploaded_contents WHERE hash = $1")
            .bind(&video)
            .execute(&pool)
            .await
            .unwrap();
    }

    /// Every hash/cid/entity/thumbnail/image column of the schema is either a
    /// reference source or a declared non-key, and every declared source
    /// statement runs against the real schema.
    #[tokio::test]
    async fn catalog_is_complete() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            return;
        };
        let columns: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT table_schema, table_name, column_name FROM information_schema.columns \
             WHERE table_schema NOT IN ('pg_catalog', 'information_schema') \
               AND data_type IN ('text', 'character varying', 'ARRAY', 'jsonb', 'json') \
               AND column_name ~ '(hash|cid|entity_id|thumbnail|image)'",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let known: HashSet<&str> = CONTENT_SOURCES
            .iter()
            .chain(ITEM_FILES_SOURCES)
            .copied()
            .chain(NOT_STORE_KEYS.iter().map(|(c, _)| *c))
            .chain(JSON_SOURCES.iter().copied())
            .collect();
        let unclassified: Vec<String> = columns
            .iter()
            .map(|(s, t, c)| format!("{s}.{t}.{c}"))
            .filter(|name| !known.contains(name.as_str()))
            .collect();
        assert!(
            unclassified.is_empty(),
            "classify these columns in storage::gc (CONTENT_SOURCES, ITEM_FILES_SOURCES or NOT_STORE_KEYS): {unclassified:?}"
        );
        let dir =
            std::env::temp_dir().join(format!("catalyst-gc-{}", uuid::Uuid::new_v4().simple()));
        let storage = with_evidence_tree(&dir).await;
        assert_eq!(storage.cid_trees().count(), 3);
        for tree in storage.cid_trees() {
            require_sources(&pool, tree.namespace(), catalog(tree.namespace()).unwrap())
                .await
                .expect("every catalog column is in the schema");
            referenced_among(&pool, Pins::new(tree, &[]), &["none".to_string()])
                .await
                .expect("every source statement runs against the schema");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Each column keeps one tree's copies: the Builder's upload records and draft hashes the
    /// private tree's, its published item hashes and every other domain's the public tree's.
    /// A namespace without a catalog has no reference authority.
    #[test]
    fn each_tree_has_its_own_catalog_and_others_have_none() {
        let content = reference_sources(Namespace::Content).unwrap();
        let items = reference_sources(Namespace::ItemFiles).unwrap();
        assert!(content.iter().all(|source| !items.contains(source)));
        assert!(items.contains(&"builder.uploaded_contents.hash"));
        assert!(items.contains(&"builder.items.local_content_hash"));
        assert!(content.contains(&"builder.items.catalyst_content_hash"));
        assert!(content.contains(&"builder.items.content_hash"));
        assert!(!content.contains(&"builder.uploaded_contents.hash"));
        assert_eq!(
            EVERY_TREE.sources().count(),
            content.len() + items.len(),
            "the compatibility check reads both catalogs"
        );
        let evidence = reference_sources(Namespace::ReportEvidence).unwrap();
        assert_eq!(evidence, ["social.player_report_evidence.content_hash"]);
        // A source in two catalogs must say per row which tree its copy is in.
        for source in content.iter().chain(&items) {
            if evidence.contains(source) {
                assert!(
                    TREE_COLUMN_SOURCES.iter().any(|(s, _)| s == source),
                    "{source}"
                );
            }
        }
        assert!(
            evidence
                .iter()
                .all(|source| EVERY_TREE.sources().any(|s| s == *source)),
            "the compatibility check reads the evidence rows of every tree"
        );
        assert_eq!(
            reference_predicate(
                Some(Namespace::ReportEvidence),
                "social.player_report_evidence.content_hash"
            ),
            " AND storage_namespace = 'report-evidence'"
        );
        assert_eq!(
            reference_predicate(None, "social.player_report_evidence.content_hash"),
            ""
        );
        for namespace in Namespace::ALL {
            let declared = catalog(namespace).is_ok();
            assert_eq!(
                declared,
                matches!(
                    namespace,
                    Namespace::Content | Namespace::ItemFiles | Namespace::ReportEvidence
                ),
                "{namespace:?}"
            );
            if !declared {
                assert!(matches!(
                    reference_sources(namespace),
                    Err(GcError::Unreadable(_))
                ));
            }
        }
    }

    /// Stores `bytes` in `tree` and ages the file past the floor.
    async fn put_aged(tree: &Storage, bytes: &[u8]) -> String {
        let key = crate::auth::hash::hash_bytes_v1(bytes);
        tree.store(&key, Bytes::from(bytes.to_vec())).await.unwrap();
        let path = tree.file_path(&key).await.unwrap().unwrap();
        std::fs::File::open(path)
            .unwrap()
            .set_times(
                std::fs::FileTimes::new()
                    .set_modified(SystemTime::now() - Duration::from_secs(7200)),
            )
            .unwrap();
        key
    }

    const OWNER: &str = "0x1111111111111111111111111111111111111111";

    async fn insert_item(pool: &PgPool, column: &str, hash: &str) {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO builder.items (id, eth_address, name, type, {column}) \
             VALUES ($1, $2, 'Item', 'wearable', $3)"
        )))
        .bind(uuid::Uuid::new_v4())
        .bind(OWNER)
        .bind(hash)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn insert_upload(pool: &PgPool, hash: &str) {
        sqlx::query(
            "INSERT INTO builder.uploaded_contents (hash, size, uploaded_by) VALUES ($1, 1, $2)",
        )
        .bind(hash)
        .bind(OWNER)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn insert_poster(pool: &PgPool, cid: &str) {
        sqlx::query(
            "INSERT INTO explore.poster (kind, file, blob_cid, content_type, byte_size, origin, fetched_at) \
             VALUES ('poster', $1, $1, 'image/png', 1, 'local', timezone('UTC', now()))",
        )
        .bind(cid)
        .execute(pool)
        .await
        .unwrap();
    }

    /// The legacy layout under `dir` with a restricted report-evidence tree beside it.
    async fn with_evidence_tree(dir: &std::path::Path) -> Storage {
        Storage::from_layout(
            crate::StorageLayout::legacy(dir)
                .with_report_evidence(Some(crate::TreeBinding::any(dir.join("report-evidence")))),
        )
        .await
        .unwrap()
    }

    async fn insert_evidence(pool: &PgPool, hash: &str, tree: &str) {
        sqlx::query(
            "INSERT INTO social.player_report_evidence \
               (report_id, evidence_key, reporter_address, filename, content_type, declared_size, \
                content_hash, uploaded_at, storage_namespace) \
             VALUES ($1, '0-shot.png', $2, 'shot.png', 'image/png', 1, $3, \
                     timezone('UTC', now()), $4)",
        )
        .bind(uuid::Uuid::new_v4())
        .bind(OWNER)
        .bind(hash)
        .bind(tree)
        .execute(pool)
        .await
        .unwrap();
    }

    /// Evidence rows keep only the copy in the tree each names: a legacy row the content copy,
    /// a switched row the restricted copy, while an independent public reference (a poster of
    /// the same bytes) keeps its content copy after the evidence row moved away.
    #[tokio::test]
    async fn evidence_rows_keep_only_the_copy_in_the_tree_they_name() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let dir =
            std::env::temp_dir().join(format!("catalyst-gc-{}", uuid::Uuid::new_v4().simple()));
        let storage = with_evidence_tree(&dir).await;
        let evidence = storage.report_evidence().unwrap();
        let legacy = put_aged(&storage, b"legacy evidence").await;
        put_aged(evidence, b"legacy evidence").await;
        let moved = put_aged(&storage, b"moved evidence").await;
        put_aged(evidence, b"moved evidence").await;
        let shared = put_aged(&storage, b"evidence also a poster").await;
        put_aged(evidence, b"evidence also a poster").await;
        insert_evidence(&pool, &legacy, "content").await;
        insert_evidence(&pool, &moved, "report-evidence").await;
        insert_evidence(&pool, &shared, "report-evidence").await;
        insert_poster(&pool, &shared).await;
        let keys = vec![legacy.clone(), moved.clone(), shared.clone()];

        let public = referenced_among(&pool, Pins::new(&storage, &[]), &keys)
            .await
            .unwrap();
        assert_eq!(public, [legacy.clone(), shared.clone()].into());
        let restricted = referenced_among(&pool, Pins::new(evidence, &[]), &keys)
            .await
            .unwrap();
        assert_eq!(restricted, [moved.clone(), shared.clone()].into());
        let mut conn = pool.acquire().await.unwrap();
        assert_eq!(
            referenced_rows_among_in(&mut conn, Namespace::ReportEvidence, &keys)
                .await
                .unwrap(),
            [moved.clone(), shared.clone()].into()
        );
        assert_eq!(
            referenced_rows_among_on(&mut conn, &keys).await.unwrap(),
            keys.iter().cloned().collect(),
            "a caller naming no tree keeps every evidence row's key"
        );
        drop(conn);

        let report = collect(&pool, &storage, &[], wet()).await.unwrap();
        assert_eq!((report.removed, report.failed), (2, 0));
        assert!(storage.exist(&legacy).await.unwrap());
        assert!(!evidence.exist(&legacy).await.unwrap());
        assert!(
            !storage.exist(&moved).await.unwrap(),
            "the old public copy is retired"
        );
        assert!(evidence.exist(&moved).await.unwrap());
        assert!(
            storage.exist(&shared).await.unwrap(),
            "the poster keeps its copy"
        );
        assert!(evidence.exist(&shared).await.unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The evidence trees' catalogs depend on the row's tree column: without it in the schema the
    /// collector refuses before unlinking from any tree.
    #[tokio::test]
    async fn a_missing_evidence_tree_column_refuses_to_unlink() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let dir =
            std::env::temp_dir().join(format!("catalyst-gc-{}", uuid::Uuid::new_v4().simple()));
        let storage = with_evidence_tree(&dir).await;
        let orphan = put_aged(storage.report_evidence().unwrap(), b"orphan evidence").await;
        insert_poster(&pool, &put_aged(&storage, b"a poster").await).await;
        sqlx::query("ALTER TABLE social.player_report_evidence DROP COLUMN storage_namespace")
            .execute(&pool)
            .await
            .unwrap();
        let refused = collect(&pool, &storage, &[], wet()).await;
        assert!(
            matches!(&refused, Err(GcError::Unreadable(m)) if m.contains("storage_namespace")),
            "{refused:?}"
        );
        assert!(
            storage
                .report_evidence()
                .unwrap()
                .exist(&orphan)
                .await
                .unwrap()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn wet() -> GcOptions {
        GcOptions {
            dry_run: false,
            min_age: MIN_ORPHAN_AGE,
            allow_empty_reference_set: false,
        }
    }

    /// The same CID in both trees, named only by private Builder records (an upload record and
    /// a draft's hash): the collector drops the public copy and keeps the private one.
    #[tokio::test]
    async fn a_private_reference_keeps_only_the_item_file_copy() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let dir =
            std::env::temp_dir().join(format!("catalyst-gc-{}", uuid::Uuid::new_v4().simple()));
        let storage = Storage::from_config(&dir).await.unwrap();
        let items = storage.item_files().unwrap();
        let uploaded = put_aged(&storage, b"private upload").await;
        assert_eq!(put_aged(items, b"private upload").await, uploaded);
        let drafted = put_aged(&storage, b"draft entity").await;
        put_aged(items, b"draft entity").await;
        insert_upload(&pool, &uploaded).await;
        insert_item(&pool, "local_content_hash", &drafted).await;
        let keys = vec![uploaded.clone(), drafted.clone()];

        let public = referenced_among(&pool, Pins::new(&storage, &[]), &keys)
            .await
            .unwrap();
        assert!(public.is_empty(), "private records keep no public copy");
        let private = referenced_among(&pool, Pins::new(items, &[]), &keys)
            .await
            .unwrap();
        assert_eq!(private, keys.iter().cloned().collect());
        let mut conn = pool.acquire().await.unwrap();
        assert!(
            referenced_rows_among_in(&mut conn, Namespace::Content, &keys)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            referenced_rows_among_on(&mut conn, &keys).await.unwrap(),
            keys.iter().cloned().collect(),
            "the compatibility check still reads both catalogs"
        );
        drop(conn);

        let dry = collect(
            &pool,
            &storage,
            &[],
            GcOptions {
                dry_run: true,
                ..wet()
            },
        )
        .await
        .unwrap();
        assert_eq!((dry.scanned, dry.candidates, dry.removed), (4, 2, 0));
        let report = collect(&pool, &storage, &[], wet()).await.unwrap();
        assert_eq!(
            (report.candidates, report.removed, report.failed),
            (2, 2, 0)
        );
        for key in &keys {
            assert!(!storage.exist(key).await.unwrap(), "public copy {key} goes");
            assert!(items.exist(key).await.unwrap(), "private copy {key} stays");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The same CID in both trees, named only by public references (a poster and a published
    /// Builder item's Catalyst entity): the collector drops the private copy and keeps the
    /// public one.
    #[tokio::test]
    async fn a_public_reference_keeps_only_the_content_copy() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let dir =
            std::env::temp_dir().join(format!("catalyst-gc-{}", uuid::Uuid::new_v4().simple()));
        let storage = Storage::from_config(&dir).await.unwrap();
        let items = storage.item_files().unwrap();
        let poster = put_aged(&storage, b"public poster").await;
        put_aged(items, b"public poster").await;
        let published = put_aged(&storage, b"published entity").await;
        put_aged(items, b"published entity").await;
        insert_poster(&pool, &poster).await;
        insert_item(&pool, "catalyst_content_hash", &published).await;
        let keys = vec![poster.clone(), published.clone()];

        let pins = Pins::new(&storage, &[]);
        assert_eq!(
            referenced_among(&pool, pins, &keys).await.unwrap(),
            keys.iter().cloned().collect()
        );
        assert_eq!(
            published_among(&pool, pins, &keys).await.unwrap(),
            keys.iter().cloned().collect()
        );
        assert!(
            referenced_among(&pool, Pins::new(items, &[]), &keys)
                .await
                .unwrap()
                .is_empty(),
            "public references keep no private copy"
        );

        let report = collect(&pool, &storage, &[], wet()).await.unwrap();
        assert_eq!(
            (report.candidates, report.removed, report.failed),
            (2, 2, 0)
        );
        for key in &keys {
            assert!(storage.exist(key).await.unwrap(), "public copy {key} stays");
            assert!(!items.exist(key).await.unwrap(), "private copy {key} goes");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A writer reclaiming staged blobs unlinks from the tree of the handle it passes, against
    /// that tree's catalog: a private record keeps only the private copy, a scene's content list
    /// only the public one.
    #[tokio::test]
    async fn an_immediate_reclaim_reads_the_catalog_of_its_own_tree() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let dir =
            std::env::temp_dir().join(format!("catalyst-gc-{}", uuid::Uuid::new_v4().simple()));
        let storage = Storage::from_config(&dir).await.unwrap();
        let items = storage.item_files().unwrap();
        let uploaded = put_aged(&storage, b"reclaimed upload").await;
        put_aged(items, b"reclaimed upload").await;
        let scened = put_aged(&storage, b"reclaimed scene file").await;
        put_aged(items, b"reclaimed scene file").await;
        insert_upload(&pool, &uploaded).await;
        sqlx::query("INSERT INTO worlds.worlds (name) VALUES ('reclaim.dcl.eth')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size) \
             VALUES ('reclaim.dcl.eth', 'bafkreireclaim', '[]'::json, $1, $2, '{\"0,0\"}', 1)",
        )
        .bind(json!({ "content": [{ "file": "a.glb", "hash": scened }] }))
        .bind(crate::shared::identity::ZERO_ADDRESS)
        .execute(&pool)
        .await
        .unwrap();
        let keys = vec![uploaded.clone(), scened.clone()];

        for tree in [&storage, &**items] {
            // A hold stops after `UNLINK_HOLD`: a loaded runner leaves keys to the next one.
            let mut left = keys.clone();
            for _ in 0..10 {
                if left.is_empty() {
                    break;
                }
                let scan = scan_scenes(&pool, &left).await.unwrap();
                let mut lock = lock_store_exclusive(&pool).await.unwrap();
                let failed = unlink_orphans_on(&mut lock, Pins::new(tree, &[]), &left, &scan)
                    .await
                    .unwrap();
                assert!(failed.failed.is_empty());
                lock.commit().await.unwrap();
                left = failed.unsettled;
            }
            assert!(left.is_empty(), "{left:?}");
        }
        assert!(!storage.exist(&uploaded).await.unwrap());
        assert!(items.exist(&uploaded).await.unwrap());
        assert!(storage.exist(&scened).await.unwrap());
        assert!(!items.exist(&scened).await.unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A tree whose catalog names a column the schema lacks refuses the whole run before
    /// anything is unlinked, from either tree.
    #[tokio::test]
    async fn a_missing_reference_source_refuses_to_unlink() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let dir =
            std::env::temp_dir().join(format!("catalyst-gc-{}", uuid::Uuid::new_v4().simple()));
        let storage = Storage::from_config(&dir).await.unwrap();
        let items = storage.item_files().unwrap();
        let named = put_aged(&storage, b"named poster").await;
        insert_poster(&pool, &named).await;
        let orphan = put_aged(&storage, b"public orphan").await;
        let item_orphan = put_aged(items, b"private orphan").await;
        sqlx::query("ALTER TABLE builder.uploaded_contents RENAME COLUMN hash TO hash_moved")
            .execute(&pool)
            .await
            .unwrap();

        match collect(&pool, &storage, &[], wet()).await {
            Err(GcError::Unreadable(message)) => {
                assert!(message.contains("item-files"), "{message}");
                assert!(
                    message.contains("builder.uploaded_contents.hash"),
                    "{message}"
                );
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
        assert!(storage.exist(&orphan).await.unwrap());
        assert!(items.exist(&item_orphan).await.unwrap());
        let scan = scan_scenes(&pool, std::slice::from_ref(&item_orphan))
            .await
            .unwrap();
        let mut lock = lock_store_exclusive(&pool).await.unwrap();
        assert!(
            unlink_orphans_on(
                &mut lock,
                Pins::new(items, &[]),
                std::slice::from_ref(&item_orphan),
                &scan
            )
            .await
            .is_err(),
            "an immediate reclaim fails closed too"
        );
        lock.rollback().await.unwrap();
        assert!(items.exist(&item_orphan).await.unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn only_imported_and_unexpired_thumbnail_aliases_pin_blobs() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            return;
        };
        sqlx::query(
            "INSERT INTO worlds.thumbnail_aliases (legacy_sha256, blob_cid, mirror_expires_at)
             VALUES (repeat('a', 64), 'imported', NULL),
                    (repeat('b', 64), 'current', now() + interval '1 day'),
                    (repeat('c', 64), 'expired', now() - interval '1 day'),
                    (repeat('d', 64), 'world-thumbnail', now() - interval '1 day')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO worlds.worlds (name, thumbnail_hash)
             VALUES ('thumbnail.dcl.eth', 'world-thumbnail')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let keys = ["imported", "current", "expired", "world-thumbnail"].map(String::from);
        assert_eq!(
            referenced_rows_among_on(&mut pool.acquire().await.unwrap(), &keys)
                .await
                .unwrap(),
            ["imported", "current", "world-thumbnail"]
                .map(String::from)
                .into_iter()
                .collect()
        );
    }

    /// An unlink batch waits for a publish holding the shared lock, and only one run holds the run lock.
    #[tokio::test]
    async fn unlink_batches_wait_for_publishes_and_runs_are_exclusive() {
        let Some(pool) = crate::db::scratch::pool(4).await else {
            return;
        };
        let mut publish = pool.begin().await.unwrap();
        lock_store_shared(&mut publish).await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(300), lock_store_exclusive(&pool))
                .await
                .is_err(),
            "the batch waits while a publish holds the shared lock"
        );
        publish.commit().await.unwrap();
        let batch = tokio::time::timeout(Duration::from_secs(5), lock_store_exclusive(&pool))
            .await
            .expect("the batch proceeds once the publish ends")
            .unwrap();
        batch.commit().await.unwrap();

        let run = try_lock_run(&pool).await.unwrap().expect("first run");
        assert!(try_lock_run(&pool).await.unwrap().is_none());
        run.commit().await.unwrap();
        assert!(try_lock_run(&pool).await.unwrap().is_some());
    }

    /// A row writer waits for an unlink batch, stores again what it removed,
    /// keeps the wait its transaction had, and past [`SHARED_LOCK_WAIT`]
    /// answers [`GcError::LockTimeout`].
    #[tokio::test]
    async fn a_row_writer_waits_for_an_unlink_batch_and_stores_what_it_removed() {
        // A database of its own: the long hold would delay other tests' writers.
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("gc-row-writer-{}", uuid::Uuid::new_v4()));
        let storage = Storage::from_config(&dir).await.unwrap();
        let bytes = bytes::Bytes::from(format!("row writer {}", uuid::Uuid::new_v4()));
        let key = dcl_auth::hash_bytes_v1(&bytes);
        storage.store(&key, bytes.clone()).await.unwrap();

        let batch = lock_store_exclusive(&pool).await.unwrap();
        let mut writer = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL lock_timeout = '2s'")
            .execute(&mut *writer)
            .await
            .unwrap();
        {
            let write = store_for_row(&mut writer, &storage, &key, bytes.clone());
            tokio::pin!(write);
            assert!(
                tokio::time::timeout(Duration::from_millis(300), &mut write)
                    .await
                    .is_err(),
                "the writer waits for the batch"
            );
            storage.delete_strict(&key).await.unwrap();
            batch.commit().await.unwrap();
            assert!(write.await.unwrap(), "stored again");
        }
        let kept: String = sqlx::query_scalar("SELECT current_setting('lock_timeout')")
            .fetch_one(&mut *writer)
            .await
            .unwrap();
        assert_eq!(kept, "2s");
        writer.commit().await.unwrap();
        assert!(storage.exist(&key).await.unwrap());

        let batch = lock_store_exclusive(&pool).await.unwrap();
        let mut writer = pool.begin().await.unwrap();
        let waited = std::time::Instant::now();
        assert!(matches!(
            store_for_row(&mut writer, &storage, &key, bytes).await,
            Err(GcError::LockTimeout)
        ));
        assert!(waited.elapsed() < SHARED_LOCK_WAIT + Duration::from_secs(2));
        batch.commit().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Under the lock only scenes and pending uploads written since the fence are read; the full check sees all.
    #[tokio::test]
    async fn the_locked_recheck_reads_only_scenes_written_since_the_fence() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            return;
        };
        let world = format!("gc{}.dcl.eth", uuid::Uuid::new_v4().simple());
        let (old, new) = (format!("old-{world}"), format!("new-{world}"));
        let (old_pending, new_pending) = (format!("oldp-{world}"), format!("newp-{world}"));
        sqlx::query("INSERT INTO worlds.worlds (name) VALUES ($1)")
            .bind(&world)
            .execute(&pool)
            .await
            .unwrap();
        let insert_scene = |entity_id: &'static str, hash: String| {
            let (pool, world) = (pool.clone(), world.clone());
            async move {
                sqlx::query_scalar::<_, i64>(
                    "INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size) \
                     VALUES ($1, $2, '[]'::json, $3, '0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', '{\"0,0\"}', 1) \
                     RETURNING xmin::text::bigint",
                )
                .bind(&world)
                .bind(entity_id)
                .bind(json!({ "content": [{ "file": "a", "hash": hash }] }))
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };
        let insert_pending = |entity_id: String, hash: String| {
            let (pool, world) = (pool.clone(), world.clone());
            async move {
                sqlx::query(
                    "INSERT INTO worlds.pending_scenes (entity_id, world_name, parcels, entity, deployer, created_at) \
                     VALUES ($1, $2, '{\"0,0\"}', $3, '0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', timezone('UTC', now()))",
                )
                .bind(entity_id)
                .bind(&world)
                .bind(json!({ "content": [{ "file": "a", "hash": hash }] }))
                .execute(&pool)
                .await
                .unwrap();
            }
        };
        insert_pending(format!("bafyoldp{world}"), old_pending.clone()).await;
        let written = insert_scene("bafyold", old.clone()).await;
        assert!(scene_fence(&pool).await.unwrap() > 0);
        let fence = written + 1;
        insert_scene("bafynew", new.clone()).await;
        insert_pending(format!("bafynewp{world}"), new_pending.clone()).await;
        let keys = vec![
            old.clone(),
            new.clone(),
            old_pending.clone(),
            new_pending.clone(),
        ];
        let dir =
            std::env::temp_dir().join(format!("catalyst-gc-{}", uuid::Uuid::new_v4().simple()));
        let storage = Storage::from_config(&dir).await.unwrap();
        let pins = Pins::new(&storage, &[]);

        let mut lock = lock_store_exclusive(&pool).await.unwrap();
        assert_eq!(
            referenced_since(&mut lock, pins, &keys, fence)
                .await
                .unwrap(),
            HashSet::from([new.clone(), new_pending.clone()])
        );
        assert_eq!(
            referenced_among_on(&mut lock, pins, &keys).await.unwrap(),
            HashSet::from([old, new, old_pending, new_pending])
        );
        lock.rollback().await.unwrap();
        for table in ["worlds.world_scenes", "worlds.pending_scenes"] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DELETE FROM {table} WHERE world_name = $1"
            )))
            .bind(&world)
            .execute(&pool)
            .await
            .unwrap();
        }
    }

    /// A candidate stored again after the walk is young again under the lock and stays.
    #[tokio::test]
    async fn a_candidate_stored_again_since_the_walk_stays() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            return;
        };
        let dir =
            std::env::temp_dir().join(format!("catalyst-gc-{}", uuid::Uuid::new_v4().simple()));
        let storage = Storage::from_config(&dir).await.unwrap();
        let mut keys = Vec::new();
        for bytes in [&b"aged orphan"[..], b"stored again"] {
            let key = crate::auth::hash::hash_bytes_v1(bytes);
            storage
                .store(&key, Bytes::from(bytes.to_vec()))
                .await
                .unwrap();
            keys.push(key);
        }
        let aged = storage.file_path(&keys[0]).await.unwrap().unwrap();
        std::fs::File::open(aged)
            .unwrap()
            .set_times(
                std::fs::FileTimes::new()
                    .set_modified(SystemTime::now() - Duration::from_secs(7200)),
            )
            .unwrap();
        let mut report = GcReport::default();
        let pins = Pins::new(&storage, &[]);
        unlink_collected(&pool, pins, &keys, MIN_ORPHAN_AGE, &mut report)
            .await
            .unwrap();
        assert_eq!((report.removed, report.refreshed), (1, 1));
        assert!(!storage.exist(&keys[0]).await.unwrap());
        assert!(storage.exist(&keys[1]).await.unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A candidate whose age cannot be read during the walk is counted as failed and the pass
    /// still collects the others.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_age_fault_fails_its_candidate_and_the_pass_goes_on() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            return;
        };
        let dir =
            std::env::temp_dir().join(format!("catalyst-gc-{}", uuid::Uuid::new_v4().simple()));
        let storage = Storage::from_config(&dir).await.unwrap();
        let mut keys = Vec::new();
        for i in 0..4 {
            let bytes = format!("age fault {i} {}", uuid::Uuid::new_v4()).into_bytes();
            let key = crate::auth::hash::hash_bytes_v1(&bytes);
            storage.store(&key, Bytes::from(bytes)).await.unwrap();
            keys.push(key);
        }
        // A link to itself fails the open for any user, root included, and is still listed.
        let path = storage.file_path(&keys[0]).await.unwrap().unwrap();
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&path, &path).unwrap();
        let report = collect(
            &pool,
            &storage,
            &[],
            GcOptions {
                dry_run: false,
                min_age: Duration::ZERO,
                allow_empty_reference_set: true,
            },
        )
        .await
        .unwrap();
        assert_eq!((report.scanned, report.removed, report.failed), (4, 3, 1));
        assert!(path.symlink_metadata().is_ok());
        for key in &keys[1..] {
            assert!(!storage.exist(key).await.unwrap());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A candidate whose locked recheck cannot open the file is kept and counted as failed.
    #[tokio::test]
    async fn a_recheck_fault_keeps_the_candidate_and_counts_it_failed() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            return;
        };
        let dir =
            std::env::temp_dir().join(format!("catalyst-gc-{}", uuid::Uuid::new_v4().simple()));
        let storage = Storage::from_config(&dir).await.unwrap();
        let bytes = b"recheck fault";
        let key = crate::auth::hash::hash_bytes_v1(bytes);
        storage
            .store(&key, Bytes::from(bytes.to_vec()))
            .await
            .unwrap();
        let path = storage.file_path(&key).await.unwrap().unwrap();
        // A directory at the blob's path fails the open for any user, root included.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let mut report = GcReport::default();
        unlink_collected(
            &pool,
            Pins::new(&storage, &[]),
            std::slice::from_ref(&key),
            Duration::ZERO,
            &mut report,
        )
        .await
        .unwrap();
        assert_eq!((report.removed, report.refreshed, report.failed), (0, 0, 1));
        assert!(path.is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn only_aged_unreferenced_files_are_collected() {
        use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
        let Ok(base_url) = std::env::var("CATALYST_TEST_DATABASE_URL") else {
            return;
        };
        let opts: PgConnectOptions = base_url.parse().unwrap();
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(opts.database("postgres"))
            .await
            .unwrap();
        let name = format!(
            "catalyst_test_gc_{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        );
        crate::db::scratch::create_database_with_schema(&admin, &name).await;
        let mut url = url::Url::parse(&base_url).unwrap();
        url.set_path(&format!("/{name}"));
        let pool = crate::db::connect_pool(
            url.as_str(),
            &crate::db::PoolSettings {
                max_connections: 2,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let dir =
            std::env::temp_dir().join(format!("catalyst-gc-{}", uuid::Uuid::new_v4().simple()));
        let storage = Storage::from_config(&dir).await.unwrap();
        let put = |bytes: Vec<u8>| {
            let storage = &storage;
            async move {
                let key = crate::auth::hash::hash_bytes_v1(&bytes);
                storage.store(&key, Bytes::from(bytes)).await.unwrap();
                key
            }
        };
        let orphan = put(b"orphan".to_vec()).await;
        let poster = put(b"poster".to_vec()).await;
        let scene_file = put(b"scene file".to_vec()).await;
        let retired_file = put(b"retired scene file".to_vec()).await;
        let global_file = put(b"global file".to_vec()).await;
        let fresh = put(b"fresh".to_vec()).await;
        let item_tree = storage.item_files().unwrap();
        let put_item_file = |bytes: Vec<u8>| async move {
            let key = crate::auth::hash::hash_bytes_v1(&bytes);
            item_tree.store(&key, Bytes::from(bytes)).await.unwrap();
            key
        };
        let forgotten_item_file = put_item_file(b"forgotten item file".to_vec()).await;
        let uploaded_item_file = put_item_file(b"uploaded item file".to_vec()).await;
        let global = put(json!({ "content": [{ "file": "a", "hash": global_file }] })
            .to_string()
            .into_bytes())
        .await;
        let two_hours_ago = SystemTime::now() - Duration::from_secs(7200);
        for key in [
            &orphan,
            &poster,
            &scene_file,
            &retired_file,
            &global,
            &global_file,
        ] {
            let path = storage.file_path(key).await.unwrap().unwrap();
            std::fs::File::open(path)
                .unwrap()
                .set_times(std::fs::FileTimes::new().set_modified(two_hours_ago))
                .unwrap();
        }
        for key in [&forgotten_item_file, &uploaded_item_file] {
            let path = item_tree.file_path(key).await.unwrap().unwrap();
            std::fs::File::open(path)
                .unwrap()
                .set_times(std::fs::FileTimes::new().set_modified(two_hours_ago))
                .unwrap();
        }
        let options = GcOptions {
            dry_run: true,
            min_age: MIN_ORPHAN_AGE,
            allow_empty_reference_set: false,
        };
        let globals = vec![format!(
            "urn:decentraland:entity:{global}?baseUrl=https://x/contents/"
        )];
        assert!(matches!(
            collect(&pool, &storage, &[], options).await,
            Err(GcError::EmptyReferenceSet)
        ));

        sqlx::query("INSERT INTO explore.poster (kind, file, blob_cid, content_type, byte_size, origin, fetched_at) VALUES ('poster', 'p.png', $1, 'image/png', 1, 'local', timezone('UTC', now()))")
            .bind(&poster)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO worlds.worlds (name) VALUES ('gc.dcl.eth')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size) \
             VALUES ('gc.dcl.eth', 'bafkreiscene', '[]'::json, $1, $2, '{\"0,0\"}', 1)",
        )
        .bind(json!({ "content": [{ "file": "a.glb", "hash": scene_file }] }))
        .bind(crate::shared::identity::ZERO_ADDRESS)
        .execute(&pool)
        .await
        .unwrap();
        // A replaced scene's content stays referenced until it is evicted.
        sqlx::query(
            "INSERT INTO worlds.retired_world_scenes (world_name, entity_id, entity, parcels) \
             VALUES ('gc.dcl.eth', 'bafkreiretired', $1, '{\"0,0\"}')",
        )
        .bind(json!({ "content": [{ "file": "a.glb", "hash": retired_file }] }))
        .execute(&pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO builder.uploaded_contents (hash, size, uploaded_by) \
             VALUES ($1, 1, '0x1111111111111111111111111111111111111111')",
        )
        .bind(&uploaded_item_file)
        .execute(&pool)
        .await
        .unwrap();

        let dry = collect(&pool, &storage, &globals, options).await.unwrap();
        assert_eq!((dry.scanned, dry.candidates, dry.removed), (9, 2, 0));
        assert!(
            storage.exist(&orphan).await.unwrap(),
            "the dry run deletes nothing"
        );
        let wet = collect(
            &pool,
            &storage,
            &globals,
            GcOptions {
                dry_run: false,
                ..options
            },
        )
        .await
        .unwrap();
        assert_eq!((wet.candidates, wet.removed, wet.failed), (2, 2, 0));
        assert!(!storage.exist(&orphan).await.unwrap());
        assert!(!item_tree.exist(&forgotten_item_file).await.unwrap());
        assert!(item_tree.exist(&uploaded_item_file).await.unwrap());
        for key in [
            &poster,
            &scene_file,
            &retired_file,
            &global,
            &global_file,
            &fresh,
        ] {
            assert!(storage.exist(key).await.unwrap(), "{key} stays");
        }
        let keys = vec![global.clone(), global_file.clone()];
        let pins = Pins::new(&storage, &globals);
        assert_eq!(referenced_among(&pool, pins, &keys).await.unwrap().len(), 2);
        assert_eq!(published_among(&pool, pins, &keys).await.unwrap().len(), 2);
        pool.close().await;
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE \"{name}\" WITH (FORCE)"
        )))
        .execute(&admin)
        .await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
