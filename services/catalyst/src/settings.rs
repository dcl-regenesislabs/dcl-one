//! Settings shared by the HTTP server and the indexing worker.
use crate::{config::Config, config::StorageConfig, jobs, land_authz, shop, storage};
use anyhow::Context;
use shop::types::{ChainId, EvmAddress};
use std::path::Path;
use std::time::Duration;

/// The blob store's directories from the storage settings: `STORAGE_ROOT_FOLDER`'s layout,
/// with each directory a `STORAGE_*_DIR` setting names in place of its default, and the
/// restricted report-evidence tree only when `STORAGE_REPORT_EVIDENCE_DIR` names it. The upload
/// spools keep their names under the scratch root. Refuses directories that overlap, so no
/// route or collector of one tree reaches another's files.
pub fn storage_layout(settings: &StorageConfig) -> anyhow::Result<storage::StorageLayout> {
    let layout = storage::StorageLayout::legacy(Path::new(&settings.storage_root_folder))
        .with_directories(
            settings.storage_content_dir.clone(),
            settings.storage_item_files_dir.clone(),
            settings.storage_scratch_dir.clone(),
        )
        .with_report_evidence(
            settings
                .storage_report_evidence_dir
                .clone()
                .map(storage::TreeBinding::any),
        );
    let mut dirs = vec![
        ("content", layout.content().dir.as_path()),
        ("item-files", layout.item_files().dir.as_path()),
        ("scratch", layout.scratch()),
    ];
    if let Some(evidence) = layout.report_evidence() {
        dirs.push(("report-evidence", evidence.dir.as_path()));
    }
    for (i, (a, dir_a)) in dirs.iter().enumerate() {
        for (b, dir_b) in &dirs[i + 1..] {
            anyhow::ensure!(
                !dir_a.starts_with(dir_b) && !dir_b.starts_with(dir_a),
                "the {a} directory {} and the {b} directory {} overlap ({})",
                dir_a.display(),
                dir_b.display(),
                settings.describe(),
            );
        }
    }
    Ok(layout)
}

/// Whether new player-report evidence would land in the public content tree, which
/// `/contents/{cid}` serves: the report intake is on and `STORAGE_REPORT_EVIDENCE_DIR` binds
/// no restricted tree in the legacy layout.
pub fn report_evidence_is_public(layout: &storage::StorageLayout, intake_enabled: bool) -> bool {
    intake_enabled
        && matches!(
            layout.report_evidence_placement(),
            storage::namespace::EvidencePlacement::LegacyContent
        )
}

/// Refuses a directory another route serves (`setting`, at `dir`) that contains or lies in a
/// blob tree, so it never serves another tree's files.
pub fn refuse_tree_overlap(
    layout: &storage::StorageLayout,
    setting: &str,
    dir: &Path,
) -> anyhow::Result<()> {
    if let Some(tree) = layout
        .tree_overlapping(dir)
        .with_context(|| format!("resolving {setting} ({})", dir.display()))?
    {
        anyhow::bail!(
            "{setting} ({}) and the {tree} storage directory must not contain each other",
            dir.display()
        );
    }
    Ok(())
}

/// Opens the blob store the storage settings name ([`storage_layout`]): `serve` and every
/// operator command that reads or collects blobs, so none opens another tree.
pub async fn open_storage(settings: &StorageConfig) -> anyhow::Result<storage::Storage> {
    storage::Storage::from_layout(storage_layout(settings)?)
        .await
        .with_context(|| format!("opening the blob store ({})", settings.describe()))
}

/// The blob store as `serve` holds it ([`open_storage`]), its denylist reading `pool` for byte
/// authority.
pub async fn open_node_storage(
    settings: &StorageConfig,
    pool: &sqlx::PgPool,
) -> anyhow::Result<storage::Storage> {
    let storage = open_storage(settings).await?;
    storage.denylist().bind_authority(pool.clone());
    Ok(storage)
}

/// The `PROFILE_IMAGES_*` settings as `serve` and `profile-images` both read
/// them, so the two agree on where pictures are stored and how long they live.
pub(crate) fn profile_images_raw(
    config: &Config,
    content_public_url: String,
) -> crate::social::profile_images::RawSettings {
    crate::social::profile_images::RawSettings {
        cache_dir: config.social.profile_images_cache_dir.clone(),
        cache_ttl_seconds: config.social.profile_images_cache_ttl_seconds,
        cache_max_bytes: config.social.profile_images_cache_max_bytes,
        origin_url: config.social.profile_images_origin_url.clone(),
        render_enabled: config.social.profile_images_render_enabled,
        renderer: config.social.profile_images_renderer.clone(),
        avatar_render_bin: config.social.profile_images_avatar_render_bin.clone(),
        godot_bin: config.social.profile_images_godot_bin.clone(),
        godot_project: config.social.profile_images_godot_project.clone(),
        rendering_method: config.social.profile_images_rendering_method.clone(),
        rendering_driver: config.social.profile_images_rendering_driver.clone(),
        dclenv: config.social.profile_images_dclenv.clone(),
        godot_headless: config.social.profile_images_godot_headless,
        godot_display: config.social.profile_images_godot_display.clone(),
        godot_extra_args: config.social.profile_images_godot_extra_args.clone(),
        render_timeout_seconds: config.social.profile_images_render_timeout_seconds,
        render_batch: config.social.profile_images_render_batch,
        render_workdir: config.social.profile_images_render_workdir.clone(),
        content_public_url,
    }
}

/// Logs when the node's API processes can ask PostgreSQL for more connections
/// than it admits. A failed read of the limit says nothing: startup goes on.
pub(crate) async fn warn_over_pg_budget(config: &Config, pool: &sqlx::PgPool, own: u32) {
    match crate::db::connection_limit(pool).await {
        Ok(admitted) => {
            tracing::info!(
                own,
                admitted,
                fleet_api_processes = config.node.fleet_api_processes,
                "PostgreSQL connections this process can open, and what the server admits"
            );
            if let Some(warning) = config.node.pg_budget_warning(own, admitted) {
                tracing::warn!("{warning}");
            }
        }
        Err(error) => tracing::debug!(%error, "reading the PostgreSQL connection limit"),
    }
}

/// The job runner `serve` and `index` both build: leased in
/// `JOB_LEASE_NAMESPACE` unless `JOB_LEASES_ENABLED=false`, standing fleet
/// jobs down unless `fleet_jobs`. `serve` passes
/// [`catalyst_config::NodeConfig::runs_fleet_jobs`]; `index`, which has no
/// standby role and makes none of `serve`'s standby checks, passes
/// `FLEET_JOBS_ENABLED` alone. One builder keeps the two processes, which
/// contend for the same leases, on the same lease settings.
pub(crate) fn jobs_from_config(
    config: &Config,
    pool: &sqlx::PgPool,
    fleet_jobs: bool,
) -> anyhow::Result<jobs::Jobs> {
    let jobs = if config.node.job_leases_enabled {
        jobs::Jobs::with_leases(pool.clone(), lease_settings(config)?)
    } else {
        jobs::Jobs::new()
    };
    Ok(jobs
        .with_fleet_jobs(fleet_jobs)
        .with_first_pass_now(config.node.jobs_first_pass_now))
}

/// `JOB_LEASE_NAMESPACE`, `JOB_LEASE_KEEPALIVE_MS` and `JOB_LEASE_POLL_MS`.
pub(crate) fn lease_settings(config: &Config) -> anyhow::Result<jobs::LeaseSettings> {
    jobs::LeaseSettings::from_millis(
        config.node.job_lease_namespace.clone(),
        config.node.job_lease_keepalive_ms,
        config.node.job_lease_poll_ms,
    )
    .map_err(anyhow::Error::msg)
}

pub(crate) fn market_settings(
    config: &Config,
    self_hosts: &[String],
) -> anyhow::Result<shop::market::Settings> {
    Ok(shop::market::Settings::from_config(
        config,
        &shop::market::Upstreams {
            eth_collections_subgraph_url: config
                .market_upstreams
                .eth_collections_subgraph_url
                .clone(),
            matic_collections_subgraph_url: config
                .market_upstreams
                .matic_collections_subgraph_url
                .clone(),
            marketplace_subgraph_url: config.market_upstreams.marketplace_subgraph_url.clone(),
            trades_sync_upstream_url: config.market_upstreams.trades_sync_upstream_url.clone(),
            trades_sync_interval_secs: config.market_upstreams.trades_sync_interval_secs,
            trades_sync_pages_per_run: config.market_upstreams.trades_sync_pages_per_run,
            trades_serve_partial: config.market_upstreams.trades_serve_partial,
            coupons_sync_upstream_url: config.market_upstreams.coupons_sync_upstream_url.clone(),
            coupons_sync_interval_secs: config.market_upstreams.coupons_sync_interval_secs,
            coupons_sync_pages_per_run: config.market_upstreams.coupons_sync_pages_per_run,
            coupons_sync_validations_per_run: config
                .market_upstreams
                .coupons_sync_validations_per_run,
            profile_cdn_base_url: config.market_upstreams.profile_cdn_base_url.clone(),
            nft_worker_base_url: config.market_upstreams.nft_worker_base_url.clone(),
            lambdas_catalog_extensions_enabled: config
                .market_upstreams
                .lambdas_catalog_extensions_enabled,
        },
    )?
    .with_market(
        shop::market::MarketSettings::parse(
            config.marketplace.marketplace_mirrors_enabled,
            config.marketplace.marketplace_mirror_interval_secs,
            config.marketplace.marketplace_mirror_pages_per_tick,
            config.marketplace.trade_rpc_urls.as_deref(),
            Config::non_empty(&config.marketplace.market_admin_token),
            config.marketplace.marketplace_catalog_cache_ttl_secs,
            &config.social.marketplace_base_url,
            self_hosts,
        )
        .context("MARKETPLACE_* / TRADE_RPC_URLS configuration")?
        .with_historical_admin_token(Config::non_empty(
            &config.marketplace.historical_admin_token,
        ))
        .with_wert(
            shop::market::wert::WertSettings::parse(
                config.marketplace.wert_private_key.as_deref(),
                config
                    .marketplace
                    .wert_publication_fees_private_key
                    .as_deref(),
                config.marketplace.wert_api_url.as_deref(),
                config.marketplace.wert_api_key.as_deref(),
                config.marketplace.wert_sign_requests_per_minute,
                self_hosts,
                || {
                    let credits_manager = Config::non_empty(&config.shop.credits_manager_contract)
                        .map(|address| {
                            EvmAddress::parse(&address).context("CREDITS_MANAGER_CONTRACT")
                        })
                        .transpose()?
                        .map(|address| (ChainId(config.economy.collections_chain_id), address));
                    let publication_manager = EvmAddress::parse(
                        catalyst_builder::network::for_eth_network(&config.node.eth_network)
                            .unwrap_or_default()
                            .collection_manager,
                    )
                    .context("Builder's Polygon CollectionManager")?;
                    shop::market::wert::WertPolicy::new(
                        credits_manager,
                        publication_manager,
                        config.marketplace.wert_extra_contracts.as_deref(),
                    )
                },
            )
            .context("WERT_* configuration")?,
        )
        .with_transak(
            shop::market::transak::TransakSettings::parse(
                config.marketplace.transak_api_url.as_deref(),
                config.marketplace.transak_api_gateway_url.as_deref(),
                config.marketplace.transak_api_key.as_deref(),
                config.marketplace.transak_api_secret.as_deref(),
                config
                    .marketplace
                    .transak_refresh_access_token_auth
                    .as_deref(),
                config.marketplace.transak_referrer_domain.as_deref(),
                self_hosts,
            )
            .context("TRANSAK_* configuration")?,
        )
        .with_indexes(checked_indexes(shop::market::chain_walk::IndexSettings {
            nft_enabled: config.marketplace.marketplace_nft_index_enabled,
            mana_transfers_enabled: config.marketplace.marketplace_mana_transfers_index_enabled,
            trade_events_enabled: config.marketplace.marketplace_trade_events_index_enabled,
            sales_enabled: config.marketplace.marketplace_sales_index_enabled,
            committee_enabled: config.marketplace.marketplace_committee_index_enabled,
            idle_backoff: config.marketplace.marketplace_index_idle_backoff,
            third_party_registry_enabled: config
                .marketplace
                .marketplace_third_party_registry_index_enabled,
            collections_enabled: config.marketplace.marketplace_collections_index_enabled,
            collections_owned: collections_owned(
                &config.marketplace.marketplace_collections_index_owns,
            )?,
            interval: Duration::from_secs(
                config.marketplace.marketplace_index_interval_secs.max(1),
            ),
            requests_per_pass: config
                .marketplace
                .marketplace_index_requests_per_pass
                .max(1),
            window_blocks: config.marketplace.marketplace_index_window_blocks.max(1),
            address_chunk: config.marketplace.marketplace_index_address_chunk.max(1),
            start_block_ethereum: config.marketplace.marketplace_index_start_block_ethereum,
            start_block_matic: config.marketplace.marketplace_index_start_block_matic,
            stop_block_ethereum: config.marketplace.marketplace_index_stop_block_ethereum,
            stop_block_matic: config.marketplace.marketplace_index_stop_block_matic,
            neighbours_interval: Duration::from_secs(
                config.marketplace.marketplace_neighbours_interval_secs,
            ),
            coupon_refresh_interval: Duration::from_secs(
                config.marketplace.marketplace_coupon_refresh_interval_secs,
            ),
            chain_id_ethereum: config.index_chain_ids().0,
            chain_id_matic: config.index_chain_ids().1,
            account_listings: config.marketplace.account_listings.parse()?,
        })?)
        .with_portal(shop::market::chain_jobs::PortalSettings::parse(
            &config.marketplace.chain_logs_source,
            config.marketplace.chain_logs_portal_url.as_deref(),
            &config.marketplace.chain_logs_portal_dataset_ethereum,
            &config.marketplace.chain_logs_portal_dataset_matic,
            config.marketplace.chain_logs_portal_api_key.clone(),
            config.marketplace.chain_logs_portal_max_rps,
            config.marketplace.chain_logs_portal_assert_full_history,
            config.marketplace.chain_logs_portal_deadline_secs,
        )?)
        .with_tips(shop::market::tips::TipSettings::parse(
            &config.marketplace.marketplace_tip_min_amount_wei,
            config.marketplace.marketplace_tip_max_age_secs,
            config.marketplace.marketplace_tip_max_pending,
        )?)
        .with_trusted_proxies(config.node.http_trusted_proxy_cidrs.clone()),
    ))
}

fn checked_indexes(
    indexes: shop::market::chain_walk::IndexSettings,
) -> anyhow::Result<shop::market::chain_walk::IndexSettings> {
    indexes
        .check_supported_chain_ids()
        .map_err(anyhow::Error::msg)?;
    Ok(indexes)
}

/// `MARKETPLACE_COLLECTIONS_INDEX_OWNS`: the networks the collections index
/// takes from the mirror, each once: Polygon, and Ethereum (its v1
/// collections, walked on mainnet only).
pub(crate) fn collections_owned(
    value: &str,
) -> anyhow::Result<Vec<shop::market::chain_walk::ChainNet>> {
    use shop::market::chain_walk::ChainNet;
    let mut out = Vec::new();
    for name in value.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        let Some(net) = ChainNet::parse(name) else {
            anyhow::bail!("MARKETPLACE_COLLECTIONS_INDEX_OWNS names an unknown network {name:?}");
        };
        if !out.contains(&net) {
            out.push(net);
        }
    }
    Ok(out)
}

pub(crate) fn land_settings(config: &Config) -> anyhow::Result<land_authz::Settings> {
    let mut land_settings =
        land_authz::Settings::for_network(&config.node.eth_network, config.content.eth_rpc_url()?)
            .with_context(|| {
                format!(
                    "ETH_NETWORK={} names no LAND/Estate registries (mainnet|sepolia)",
                    config.node.eth_network
                )
            })?;
    land_settings.index_enabled = config.land_authz.land_authz_index_enabled;
    let configured_interval = config.land_authz.land_authz_index_interval_secs;
    let interval = land_authz::index_interval(configured_interval).as_secs();
    if land_settings.index_enabled && configured_interval > interval {
        tracing::warn!(
            configured_interval_secs = configured_interval,
            effective_interval_secs = interval,
            "clamping LAND_AUTHZ_INDEX_INTERVAL_SECS to leave retry time within the public LAND freshness window"
        );
    }
    land_settings.interval = Duration::from_secs(interval);
    land_settings.requests_per_pass = config.land_authz.land_authz_index_requests_per_pass.max(1);
    land_settings.replay_from_block = config.land_authz.land_authz_replay_from_block;
    land_settings.stop_block = config.land_authz.land_authz_stop_block;
    land_settings.confirmations = config.land_authz.land_authz_confirmations;
    Ok(land_settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn storage_settings(args: &[&str]) -> StorageConfig {
        let mut argv = vec!["x", "--database-url", "postgres:///catalyst"];
        argv.extend(args);
        Config::parse_for_tests(&argv).unwrap().node.storage
    }

    #[test]
    fn the_storage_root_alone_keeps_its_layout() {
        let settings = storage_settings(&["--storage-root-folder", "/srv/node"]);
        let layout = storage_layout(&settings).unwrap();
        assert_eq!(
            layout,
            storage::StorageLayout::legacy(Path::new("/srv/node"))
        );
        assert_eq!(layout.content().dir, Path::new("/srv/node/contents"));
        assert_eq!(layout.item_files().dir, Path::new("/srv/node/item-files"));
        assert_eq!(layout.scratch(), Path::new("/srv/node/tmp"));
    }

    /// One override moves one directory; the others stay under the root, and the upload spools
    /// keep their names under a moved scratch root.
    #[test]
    fn each_storage_directory_moves_on_its_own() {
        use storage::Namespace;
        let root = ["--storage-root-folder", "/srv/node"];
        let content = storage_layout(&storage_settings(
            &[&root[..], &["--storage-content-dir", "/shared/content"]].concat(),
        ))
        .unwrap();
        assert_eq!(content.content().dir, Path::new("/shared/content"));
        assert_eq!(content.item_files().dir, Path::new("/srv/node/item-files"));
        assert_eq!(content.scratch(), Path::new("/srv/node/tmp"));

        let items = storage_layout(&storage_settings(
            &[
                &root[..],
                &["--storage-item-files-dir", "/shared/item-files"],
            ]
            .concat(),
        ))
        .unwrap();
        assert_eq!(items.content().dir, Path::new("/srv/node/contents"));
        assert_eq!(items.item_files().dir, Path::new("/shared/item-files"));

        let scratch = storage_layout(&storage_settings(
            &[&root[..], &["--storage-scratch-dir", "/local/scratch"]].concat(),
        ))
        .unwrap();
        assert_eq!(scratch.content().dir, Path::new("/srv/node/contents"));
        assert_eq!(scratch.scratch(), Path::new("/local/scratch"));
        for (namespace, spool) in [
            (Namespace::EntityUploads, "content-uploads"),
            (Namespace::WorldSceneUploads, "worlds-uploads"),
            (Namespace::ItemVideoUploads, "item-videos"),
        ] {
            assert_eq!(
                scratch.scratch_dir_of(namespace),
                Some(Path::new("/local/scratch").join(spool)),
                "{namespace:?}"
            );
        }
    }

    /// The restricted evidence tree is bound only when named; new evidence goes to the content
    /// tree only while it is the legacy `<root>/contents`, and is refused once it moved.
    #[test]
    fn the_report_evidence_tree_binds_only_when_named() {
        use storage::namespace::EvidencePlacement;
        let root = ["--storage-root-folder", "/srv/node"];
        let legacy = storage_layout(&storage_settings(&root)).unwrap();
        assert_eq!(legacy.report_evidence(), None);
        assert_eq!(
            legacy.report_evidence_placement(),
            EvidencePlacement::LegacyContent
        );
        let moved = storage_layout(&storage_settings(
            &[&root[..], &["--storage-content-dir", "/shared/content"]].concat(),
        ))
        .unwrap();
        assert_eq!(
            moved.report_evidence_placement(),
            EvidencePlacement::Unbound
        );
        let bound = storage_layout(&storage_settings(
            &[
                &root[..],
                &["--storage-content-dir", "/shared/content"],
                &["--storage-report-evidence-dir", "/shared/report-evidence"],
            ]
            .concat(),
        ))
        .unwrap();
        assert_eq!(
            bound.report_evidence(),
            Some(&storage::TreeBinding::any("/shared/report-evidence"))
        );
        assert_eq!(
            bound.report_evidence_placement(),
            EvidencePlacement::Restricted
        );
    }

    /// Evidence counts as public only while the intake is on and lands in the legacy content
    /// tree.
    #[test]
    fn report_evidence_is_public_only_in_the_legacy_content_tree() {
        let root = ["--storage-root-folder", "/srv/node"];
        let legacy = storage_layout(&storage_settings(&root)).unwrap();
        assert!(report_evidence_is_public(&legacy, true));
        assert!(!report_evidence_is_public(&legacy, false), "intake off");
        let bound = storage_layout(&storage_settings(
            &[
                &root[..],
                &["--storage-report-evidence-dir", "/shared/report-evidence"],
            ]
            .concat(),
        ))
        .unwrap();
        assert!(!report_evidence_is_public(&bound, true));
        let moved = storage_layout(&storage_settings(
            &[&root[..], &["--storage-content-dir", "/shared/content"]].concat(),
        ))
        .unwrap();
        assert!(
            !report_evidence_is_public(&moved, true),
            "refused, not public"
        );
    }

    /// A served directory that contains or lies in a blob tree is refused; one apart passes.
    #[test]
    fn a_served_directory_overlapping_a_blob_tree_is_refused() {
        let layout = storage_layout(&storage_settings(&[
            "--storage-root-folder",
            "/srv/node",
            "--storage-report-evidence-dir",
            "/shared/report-evidence",
        ]))
        .unwrap();
        for dir in [
            "/srv",
            "/srv/node",
            "/srv/node/item-files/art",
            "/shared",
            "/shared/report-evidence/x",
        ] {
            assert!(
                refuse_tree_overlap(&layout, "BADGES_ASSETS_DIR", Path::new(dir)).is_err(),
                "{dir}"
            );
        }
        for dir in ["/srv/badges", "/shared/badges", "/srv/node-badges"] {
            refuse_tree_overlap(&layout, "BADGES_ASSETS_DIR", Path::new(dir)).unwrap();
        }
    }

    /// Overlapping directories would let one tree's routes or collector reach another's files.
    #[test]
    fn overlapping_storage_directories_are_refused() {
        for args in [
            // The item-files tree would sit inside the content tree.
            &["--storage-content-dir", "/srv/node"][..],
            &["--storage-item-files-dir", "/srv/node/contents"],
            &["--storage-scratch-dir", "/srv/node/contents/tmp"],
            &[
                "--storage-content-dir",
                "/shared/blobs",
                "--storage-item-files-dir",
                "/shared/blobs/private",
            ],
            // Report evidence inside the public tree would be served by CID.
            &[
                "--storage-report-evidence-dir",
                "/srv/node/contents/evidence",
            ],
            &["--storage-report-evidence-dir", "/srv/node"],
        ] {
            let settings =
                storage_settings(&[&["--storage-root-folder", "/srv/node"][..], args].concat());
            let err = storage_layout(&settings).unwrap_err().to_string();
            assert!(err.contains("overlap"), "{args:?}: {err}");
            assert!(err.contains("STORAGE_ROOT_FOLDER=/srv/node"), "{err}");
        }
    }

    /// The store opens the directories the settings name, creating none under the root that an
    /// override replaced.
    #[tokio::test]
    async fn the_store_opens_the_directories_the_settings_name() {
        let base =
            std::env::temp_dir().join(format!("catalyst-storage-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("root");
        let content = base.join("content");
        let settings = storage_settings(&[
            "--storage-root-folder",
            root.to_str().unwrap(),
            "--storage-content-dir",
            content.to_str().unwrap(),
        ]);
        let store = open_storage(&settings).await.unwrap();
        assert_eq!(store.root(), content);
        assert!(content.is_dir());
        assert!(!root.join("contents").exists());
        assert_eq!(
            store.item_files().map(|items| items.root().to_path_buf()),
            Some(root.join("item-files"))
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_collections_index_owns_each_named_network_once() {
        use shop::market::chain_walk::ChainNet;
        assert_eq!(collections_owned("").unwrap(), Vec::<ChainNet>::new());
        assert_eq!(
            collections_owned(" matic , polygon ").unwrap(),
            vec![ChainNet::Matic]
        );
        assert_eq!(
            collections_owned("ethereum,matic,ethereum").unwrap(),
            vec![ChainNet::Ethereum, ChainNet::Matic]
        );
        let err = collections_owned("base").unwrap_err().to_string();
        assert!(err.contains("unknown network"), "{err}");
    }

    #[test]
    fn shared_land_settings_keep_limits_and_replay_bounds() {
        let mut config =
            Config::parse_env_for_tests([("DATABASE_URL", "postgres:///catalyst")]).unwrap();
        config.land_authz.land_authz_index_interval_secs = 0;
        config.land_authz.land_authz_index_requests_per_pass = 0;
        config.land_authz.land_authz_replay_from_block = Some(42);
        config.land_authz.land_authz_stop_block = Some(99);
        config.land_authz.land_authz_confirmations = 3;
        let settings = land_settings(&config).unwrap();
        assert_eq!(settings.interval, Duration::from_secs(30));
        assert_eq!(settings.requests_per_pass, 1);
        assert_eq!(settings.replay_from_block, Some(42));
        assert_eq!(settings.stop_block, Some(99));
        assert_eq!(settings.confirmations, 3);
    }

    #[test]
    fn land_interval_above_the_public_limit_is_clamped_without_failing_startup() {
        for enabled in ["true", "false"] {
            let config = Config::parse_env_for_tests([
                ("DATABASE_URL", "postgres:///catalyst"),
                ("LAND_AUTHZ_INDEX_ENABLED", enabled),
                ("LAND_AUTHZ_INDEX_INTERVAL_SECS", "300"),
            ])
            .unwrap();
            let settings = land_settings(&config).unwrap();
            assert_eq!(settings.index_enabled, enabled == "true");
            assert_eq!(settings.interval, Duration::from_secs(240));
        }
    }

    #[tokio::test]
    async fn testnet_mirror_schedules_only_projections_for_its_catalogue_pair() {
        use catalyst_config::posture::{Posture, expand};
        use shop::market::{MarketplaceState, chain_jobs, chain_walk::ChainNet};
        use std::{collections::HashMap, sync::Arc};

        let mut vars = HashMap::from([
            ("ETH_NETWORK", "sepolia".to_owned()),
            ("DATABASE_URL", "postgres:///catalyst".to_owned()),
            ("MARKETPLACE_INDEX_CHAIN_ID_ETHEREUM", "11155111".to_owned()),
            ("MARKETPLACE_INDEX_CHAIN_ID_MATIC", "80002".to_owned()),
            ("MARKETPLACE_MANA_TRANSFERS_INDEX_ENABLED", "true".to_owned()),
            ("MARKETPLACE_COLLECTIONS_INDEX_ENABLED", "true".to_owned()),
            ("TRADE_RPC_URLS", "1=https://eth.example,137=https://polygon.example,11155111=https://sepolia.example,80002=https://amoy.example".to_owned()),
        ]);
        let posture = expand(Posture::Mirror, &|key| vars.get(key).cloned());
        vars.extend(posture);
        let config = Config::parse_env_for_tests(vars).unwrap();
        let settings = market_settings(&config, &[]).unwrap();
        let indexes = &settings.market.indexes;
        assert!(
            indexes.sales_enabled
                && indexes.committee_enabled
                && indexes.third_party_registry_enabled
        );
        let pool = sqlx::PgPool::connect_lazy("postgres:///catalyst").unwrap();
        let state = Arc::new(MarketplaceState::new(
            pool,
            crate::http::Outbound::for_tests(),
            settings,
        ));
        for (net, chain) in [(ChainNet::Ethereum, 11_155_111), (ChainNet::Matic, 80_002)] {
            let scheduled = chain_jobs::projections(&state, net, Some(false));
            let names: Vec<_> = scheduled
                .iter()
                .map(|job| {
                    let index = (job.make)();
                    assert_eq!(index.chain_id(), chain);
                    index.indexer()
                })
                .collect();
            let expected: &[&str] = match net {
                ChainNet::Ethereum => &["nft", "sales", "trade_events"],
                ChainNet::Matic => &[
                    "nft",
                    "sales",
                    "trade_events",
                    "committee",
                    "collections",
                    "third_party_registry",
                ],
            };
            assert_eq!(names, expected);
        }
    }

    #[test]
    fn only_catalogue_writers_require_eth_network_to_match_the_pair() {
        for switch in [
            "MARKETPLACE_NFT_INDEX_ENABLED",
            "MARKETPLACE_MIRRORS_ENABLED",
            "MARKETPLACE_SALES_INDEX_ENABLED",
        ] {
            for (network, ethereum, matic) in [
                ("sepolia", "1", "137"),
                ("mainnet", "11155111", "80002"),
                ("unsupported", "1", "137"),
                ("sepolia", "11155111", "137"),
            ] {
                let config = Config::parse_env_for_tests([
                    ("DATABASE_URL", "postgres:///catalyst"),
                    ("ETH_NETWORK", network),
                    ("MARKETPLACE_INDEX_CHAIN_ID_ETHEREUM", ethereum),
                    ("MARKETPLACE_INDEX_CHAIN_ID_MATIC", matic),
                    (switch, "true"),
                ])
                .unwrap();
                let settings = market_settings(&config, &[]).expect("API settings");
                assert!(
                    settings.check_writer_pair().is_err(),
                    "{network} {ethereum}/{matic}"
                );
            }
        }
    }

    #[test]
    fn unset_index_chains_follow_eth_network_and_an_explicit_one_wins() {
        use shop::market::chain_walk::ChainNet;
        let chains = |vars: &[(&str, &str)]| {
            let mut env = vec![("DATABASE_URL", "postgres:///catalyst")];
            env.extend_from_slice(vars);
            let config = Config::parse_env_for_tests(env).unwrap();
            let settings = market_settings(&config, &[]).unwrap();
            let indexes = settings.market.indexes;
            (
                indexes.chain_id(ChainNet::Ethereum),
                indexes.chain_id(ChainNet::Matic),
            )
        };
        assert_eq!(chains(&[]), (1, 137));
        assert_eq!(chains(&[("ETH_NETWORK", "mainnet")]), (1, 137));
        assert_eq!(chains(&[("ETH_NETWORK", "sepolia")]), (11_155_111, 80_002));
        assert_eq!(
            chains(&[
                ("ETH_NETWORK", "sepolia"),
                ("MARKETPLACE_INDEX_CHAIN_ID_ETHEREUM", "1"),
                ("MARKETPLACE_INDEX_CHAIN_ID_MATIC", "137"),
            ]),
            (1, 137),
            "an explicit chain wins over the pair ETH_NETWORK names"
        );
        assert_eq!(
            chains(&[("ETH_NETWORK", "unsupported")]),
            (1, 137),
            "a network naming no pair keeps the mainnet chains"
        );
    }

    #[test]
    fn shared_market_settings_reject_unsupported_chain_ids() {
        let mut config =
            Config::parse_env_for_tests([("DATABASE_URL", "postgres:///catalyst")]).unwrap();
        config.marketplace.marketplace_index_chain_id_ethereum = Some(999);
        let error = market_settings(&config, &[]).expect_err("unsupported chain");
        assert!(
            error
                .to_string()
                .contains("MARKETPLACE_INDEX_CHAIN_ID_ETHEREUM=999")
        );
    }
}
