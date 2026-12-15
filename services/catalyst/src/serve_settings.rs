//! Root HTTP server settings.
use crate::social::communities;
use crate::{builder, comms, config::Config, explore, shared, shop};
use anyhow::Context;
use std::time::Duration;

pub(super) fn imposters_bake_settings(config: &Config) -> explore::imposters::RawBakeSettings {
    let non_empty = Config::non_empty;
    explore::imposters::RawBakeSettings {
        enabled: config.imposters.bvimposters_bake_enabled,
        confine: generator_confinement(config),
        wrapper: non_empty(&config.imposters.bvimposters_bake_wrapper),
        impost_bin: non_empty(&config.imposters.bvimposters_impost_bin),
        impost_server: non_empty(&config.imposters.bvimposters_impost_server),
        impost_content_server: non_empty(&config.imposters.bvimposters_impost_content_server),
        impost_sdk6_adaption_layer: non_empty(
            &config.imposters.bvimposters_impost_sdk6_adaption_layer,
        ),
        queue_depth: Some(config.imposters.bvimposters_bake_queue_depth),
        timeout_secs: Some(config.imposters.bvimposters_bake_timeout_secs),
        max_failures: Some(config.imposters.bvimposters_bake_max_failures),
        quarantine_secs: Some(config.imposters.bvimposters_bake_quarantine_secs),
    }
}

/// The six write switches as `GET /writes` reports them.
pub(super) fn write_switches(config: &Config) -> shared::writes::Switches {
    shared::writes::Switches {
        content: config.writes.content_writes(),
        create: config.create.create_writes_enabled,
        data: config.writes.data_writes_enabled,
        social: config.writes.social_writes_enabled,
        worlds: config.worlds.worlds_writes_enabled,
        ops: config.ops.ops_writes_enabled,
    }
}

/// The credits settings, `CREDITS_TRIAL_MODE`'s start requirements included. Only `serve` builds
/// them: `catalyst index` runs no credits job, though it still resolves every `*_FILE` it is given
/// at start, so the credits configuration and its key files belong to `serve`'s environment only.
pub(super) fn credits_settings(config: &Config) -> anyhow::Result<shop::credits::Settings> {
    let non_empty = Config::non_empty;
    if config.shop.shop_slack_mode == "live" {
        anyhow::ensure!(
            config.node.eth_network.eq_ignore_ascii_case("mainnet")
                && config.economy.collections_chain_id == 137
                && config.economy.names_chain_id == 1,
            "live Shop alerts require mainnet"
        );
    }
    shop::credits::Settings::parse(shop::credits::RawSettings {
        goal_flags_source: shop::credits::goals::flags::Source {
            url: config.shop.credits_feature_flags_url.clone(),
            origin: config.shop.credits_server_url.clone(),
            refresh: Duration::from_secs(config.shop.credits_feature_flags_refresh_secs),
        },
        writes_enabled: config.ops.ops_writes_enabled,
        admin_token: non_empty(&config.shop.catalyrst_credits_admin_token),
        read_admin_addresses: config.shop.credits_read_admin_addresses.clone(),
        write_admin_addresses: config.shop.credits_write_admin_addresses.clone(),
        admin_writes_require_bound_body: config.shop.credits_admin_writes_require_bound_body,
        captcha_secret: non_empty(&config.shop.credits_captcha_secret),
        captcha_verify_url: config.shop.credits_captcha_verify_url.clone(),
        activity: shop::credits::activity::Settings::load(
            &config.shop.shop_slack_mode,
            config.shop.shop_slack_activated_at,
            config.shop.shop_slack_window_secs,
            non_empty(&config.shop.shop_slack_sites_origin),
            non_empty(&config.shop.shop_slack_activity_channel_id),
            non_empty(&config.shop.shop_slack_ops_channel_id),
            config.shop.shop_slack_bot_token.as_deref(),
            [
                non_empty(&config.content.eth_rpc_url),
                non_empty(&config.economy.rpc_endpoint_polygon),
            ],
            non_empty(&config.shop.credits_manager_contract),
        )?,
        alerts_slack_webhook: non_empty(&config.shop.credits_alerts_slack_webhook),
        stripe_secret_key: non_empty(&config.shop.stripe_secret_key),
        stripe_webhook_secret: non_empty(&config.shop.stripe_webhook_secret),
        stripe_api_base: config.shop.stripe_api_base.clone(),
        credits_currency: config.shop.credits_currency.clone(),
        new_account_card_age_days: config.shop.new_account_card_age_days,
        new_account_card_daily_limit_usd_cents: config.shop.new_account_card_daily_limit_usd_cents,
        new_account_card_weekly_limit_usd_cents: config
            .shop
            .new_account_card_weekly_limit_usd_cents,
        marketplace_markup_bps: config.shop.marketplace_markup_bps,
        mana_price_max_staleness_secs: {
            if let Some(warning) = config.price_staleness_warning() {
                tracing::warn!("{warning}");
            }
            config.shop.mana_price_max_staleness_secs
        },
        credits_usd_pegged_feed_max_age_secs: config.shop.credits_usd_pegged_feed_max_age_secs,
        daily_summary_hour_utc: config.shop.credits_daily_summary_hour_utc,
        checkout_fulfillment_mode: config.shop.checkout_fulfillment_mode.clone(),
        checkout_worker_interval_secs: config.shop.checkout_worker_interval_secs,
        mock_card: config.shop.credits_mock_card,
        credits_signer_key: non_empty(&config.shop.credits_signer_key),
        credits_manager_contract: non_empty(&config.shop.credits_manager_contract),
        credits_onchain_authorize_enabled: config.shop.credits_onchain_authorize_enabled,
        checkout_success_url: config.shop.credits_checkout_success_url.clone(),
        checkout_cancel_url: config.shop.credits_checkout_cancel_url.clone(),
        checkout_success_url_builder: non_empty(&config.shop.credits_checkout_success_url_builder),
        checkout_cancel_url_builder: non_empty(&config.shop.credits_checkout_cancel_url_builder),
        public_url: config.node.public_url.clone(),
        daily_studio_deposit_limit_cents: config.shop.credits_daily_studio_deposit_limit_cents,
        studio_grant_max_cents: config.shop.credits_studio_grant_max_cents,
        scene_rewards_enabled: config.shop.credits_scene_rewards_enabled,
        scene_rewards_trusted_root: non_empty(&config.social.authoritative_server_address),
        usage_index_enabled: config.shop.credits_usage_index_enabled,
        usage_rpc_url: non_empty(&config.economy.rpc_endpoint_polygon),
        usage_chain_id: i64::try_from(config.economy.collections_chain_id)
            .context("the collections chain ID is out of range")?,
        usage_start_block: config.shop.credits_usage_start_block,
        topup_start_block: config.shop.credits_topup_start_block,
        topups_enabled: Config::non_empty(&config.economy.catalyrst_economy_admin_token).is_some()
            && config.economy.meta_tx_broadcast_enabled
            && Config::non_empty(&config.economy.relayer_private_key).is_some(),
        topup_min_confirmations: config.shop.credits_topup_min_confirmations,
        usage_interval_secs: config.shop.credits_usage_index_interval_secs,
        usage_requests_per_pass: config.shop.credits_usage_index_requests_per_pass,
        usage_replay_from_block: config.shop.credits_usage_replay_from_block,
        usage_stop_block: config.shop.credits_usage_stop_block,
        credit_ttl_seconds: config.shop.credits_ttl_seconds,
        credit_publication_ttl_seconds: config.shop.credits_publication_ttl_seconds,
        credit_cap_headroom_pct: config.shop.credits_cap_headroom_pct,
        credit_buffer_bps: config.shop.credits_oracle_buffer_bps,
        credits_revoker_key: non_empty(&config.shop.credits_revoker_key),
        credits_external_call_signer_key: non_empty(&config.shop.credits_external_call_signer_key),
        name_route_recovery: non_empty(&config.shop.credits_name_route_recovery),
        name_route_across_api_url: config.shop.credits_name_route_across_api_url.clone(),
        name_route_across_integrator_id: config
            .shop
            .credits_name_route_across_integrator_id
            .clone(),
        name_route_max_overhead_mana: config.shop.credits_name_route_max_overhead_mana,
        name_route_rate_tolerance_bps: config.shop.credits_name_route_rate_tolerance_bps,
        trial_mode: config.shop.credits_trial_mode,
        trial_buyers: non_empty(&config.shop.credits_trial_buyers),
        shop_base_url: config.shop.shop_base_url.clone(),
        notifications_cdn_url: config.stored_notification_icon_base().into(),
    })
    .context("CREDITS_* / STRIPE_* / CHECKOUT_* configuration")
}

pub(super) fn comms_settings(config: &Config) -> anyhow::Result<comms::gatekeeper::Settings> {
    let non_empty = Config::non_empty;
    let settings = comms::gatekeeper::Settings::resolve(comms::gatekeeper::RawSettings {
        livekit_host: config.social.livekit_host.clone(),
        livekit_api_host: non_empty(&config.social.livekit_api_host),
        livekit_live_participants_api_url: non_empty(
            &config.social.livekit_live_participants_api_url,
        ),
        livekit_ws_url: non_empty(&config.social.livekit_ws_url),
        livekit_api_key: non_empty(&config.social.livekit_api_key).unwrap_or_default(),
        livekit_api_secret: non_empty(&config.social.livekit_api_secret).unwrap_or_default(),
        livekit_allow_dev_creds: config.social.livekit_allow_dev_creds,
        private_messages_room_id: config.social.private_messages_room_id.clone(),
        authoritative_server_address: non_empty(&config.social.authoritative_server_address),
        moderator_token: non_empty(&config.social.moderator_token),
        moderator_addresses: config.social.platform_user_moderators.clone(),
        gatekeeper_auth_token: non_empty(&config.social.comms_gatekeeper_auth_token),
        land_operators_url: non_empty(&config.social.comms_land_operators_url),
        lease_authorizations_url: Some(config.social.lease_authorizations_url.clone()),
        lease_dev_entries: crate::chain_index::registries::land_network(&config.node.eth_network)
            == Some(crate::chain_index::registries::LAND_SEPOLIA),
        voice_connection_interrupted_ttl_ms: config.social.voice_chat_connection_interrupted_ttl_ms,
        voice_initial_connection_ttl_ms: config.social.voice_chat_initial_connection_ttl_ms,
        community_voice_no_moderator_ttl_ms: config.social.community_voice_chat_no_moderator_ttl_ms,
        voice_expired_batch_size: config.social.voice_chat_expired_batch_size,
        report_evidence_daily_mib: config.social.report_evidence_daily_mib,
        cast2_url: config.social.cast2_url.clone(),
        commit_hash: config.node.commit_hash.clone(),
        allow_local_preview: config.social.allow_local_preview,
        realm_name: non_empty(&config.node.realm_name),
    })
    .context("LIVEKIT_* / COMMS_* configuration")?;
    // A process that can hold the Comms cleanup leases without LiveKit would
    // delete expired voice rows and skip their rooms, and hold the ban-removal
    // lease while removing nobody.
    let standby = if config.node.fleet_jobs_standby {
        Some("FLEET_JOBS_STANDBY")
    } else if config.node.comms_cleanup_standby {
        Some("COMMS_CLEANUP_STANDBY")
    } else {
        None
    };
    if let Some(standby) = standby {
        anyhow::ensure!(
            config.node.job_leases_enabled,
            "{standby} requires JOB_LEASES_ENABLED=true"
        );
        let api = reqwest::Url::parse(&settings.livekit.api_url);
        anyhow::ensure!(
            settings.livekit.configured
                && api.is_ok_and(|url| url.has_host() && matches!(url.scheme(), "http" | "https")),
            "{standby} requires configured LiveKit credentials and an HTTP(S) API host"
        );
    }
    settings.validate_webhook_startup(config.writes.social_writes_enabled)?;
    Ok(settings)
}

/// The builder's settings: its own `CREATE_*`, `BUILDER_*`, `NEWSLETTER_*` and `CORS_*` settings
/// and the Slack bot token social is configured with.
pub(super) fn builder_settings(config: &Config) -> anyhow::Result<builder::Settings> {
    builder::Settings::parse(builder::RawSettings {
        eth_network: Some(config.node.eth_network.clone()),
        writes_enabled: config.create.create_writes_enabled,
        polygon_rpc_url: Config::non_empty(&config.economy.rpc_endpoint_polygon),
        admin_addresses: config.create.builder_admin_addresses.clone(),
        admin_token: config.create.catalyrst_builder_admin_token.clone(),
        newsletter_service_url: config.create.newsletter_service_url.clone(),
        newsletter_publication_id: config.create.newsletter_publication_id.clone(),
        newsletter_api_key: config.create.newsletter_service_api_key.clone(),
        warehouse_url: config.create.warehouse_url.clone(),
        warehouse_token: config.create.warehouse_token.clone(),
        warehouse_context_prefix: config.create.warehouse_context_prefix.clone(),
        slack_bot_token: config.social.referral_slack_token.clone(),
        slack_curation_channel: config.create.slack_curation_channel.clone(),
        creators_url: config.create.creators_url.clone(),
        builder_url: Some(config.worlds.builder_url.clone()),
        forum_url: config.create.forum_url.clone(),
        forum_api_key: config.create.forum_api_key.clone(),
        forum_api_username: config.create.forum_api_username.clone(),
        forum_category: config.create.forum_category.clone(),
        public_url: config.node.public_url.clone(),
        builder_server_url: config.create.builder_server_url.clone(),
        validator_secret: config.create.wearable_validator_callback_secret.clone(),
        cors_origin: config.create.cors_origin.clone(),
        cors_method: config.create.cors_method.clone(),
        unpublished_max_bytes: config.create.builder_unpublished_max_bytes,
        unpublished_max_files: config.create.builder_unpublished_max_files,
        video_uploads_max: config.create.builder_video_uploads_max,
    })
    .context("BUILDER_* / NEWSLETTER_* / CORS_* configuration")
}

/// The referral settings `social_states` passes on, including the backend
/// proxies trusted to supply `X-Real-IP` for referral quotas.
pub(super) fn referral_settings(config: &Config) -> communities::referral::Settings {
    communities::referral::Settings {
        trusted_proxy_cidrs: config.node.http_trusted_proxy_cidrs.clone(),
        max_ip_matches: config.social.referral_max_ip_matches,
        suspicious_window_ms: config.social.referral_suspicious_window_ms,
        slack: communities::referral::SlackSettings {
            token: config.social.referral_slack_token.clone(),
            dashboard: config.social.referral_metabase_dashboard.clone(),
            environment: config.social.social_environment.clone().unwrap_or_default(),
        },
        min_login_days: config.social.referral_min_login_days,
        profile_url: config.social.referral_profile_url.clone(),
        cdn_url: config.stored_notification_icon_base().into(),
        reward_server_url: config.social.referral_reward_server_url.clone(),
        reward_keys: [
            (
                5,
                &config.social.rewards_api_key_by_referral_invited_users_5,
            ),
            (
                10,
                &config.social.rewards_api_key_by_referral_invited_users_10,
            ),
            (
                20,
                &config.social.rewards_api_key_by_referral_invited_users_20,
            ),
            (
                25,
                &config.social.rewards_api_key_by_referral_invited_users_25,
            ),
            (
                30,
                &config.social.rewards_api_key_by_referral_invited_users_30,
            ),
            (
                50,
                &config.social.rewards_api_key_by_referral_invited_users_50,
            ),
            (
                60,
                &config.social.rewards_api_key_by_referral_invited_users_60,
            ),
            (
                75,
                &config.social.rewards_api_key_by_referral_invited_users_75,
            ),
        ]
        .into_iter()
        .map(|(tier, key)| (tier, key.clone().unwrap_or_default()))
        .collect(),
    }
}

/// Storage roots a generator must never share its write filesystem with.
pub(super) fn generator_confinement(config: &Config) -> Option<Vec<std::path::PathBuf>> {
    if config.node.generator_confinement != "strict" {
        return None;
    }
    let storage = &config.node.storage;
    let mut paths = vec![
        std::path::PathBuf::from(&storage.storage_root_folder),
        std::path::PathBuf::from(&config.social.profile_images_cache_dir),
    ];
    // The local bundle and imposter stores exist only without their shared roots.
    if config.explore.asset_bundles_dir.is_none() {
        paths.push(std::path::PathBuf::from(&config.explore.ab_cdn_cache_dir));
    }
    // The JPEG cache can have its own mount, even with shared bundles.
    let tiles = config
        .ab_cdn
        .satellite_maps_upstream_url
        .trim()
        .trim_end_matches('/');
    if config.ab_cdn.ab_cdn_enabled && !tiles.is_empty() {
        paths.push(
            std::path::PathBuf::from(&config.explore.ab_cdn_cache_dir).join("satellite-maps"),
        );
    }
    if config.imposters.imposters_dir.is_none() {
        paths.push(std::path::PathBuf::from(
            &config.imposters.bvimposters_store_root,
        ));
    }
    paths.extend(
        [
            storage.storage_content_dir.clone(),
            storage.storage_item_files_dir.clone(),
            storage.storage_report_evidence_dir.clone(),
            storage.storage_scratch_dir.clone(),
            config.content.upload_spool_folder.clone(),
            config
                .social
                .badges_assets_dir
                .as_ref()
                .map(std::path::PathBuf::from),
            config.explore.asset_bundles_dir.clone(),
            config.explore.satellite_maps_published_dir.clone(),
            config.imposters.imposters_dir.clone(),
        ]
        .into_iter()
        .flatten(),
    );
    Some(paths)
}

#[cfg(test)]
mod tests {
    use super::{builder_settings, comms_settings};
    use crate::config::Config;

    #[test]
    fn notification_writers_keep_local_icons_relative() {
        use crate::shared::notifications::DEFAULT_CDN_URL;

        let config = Config::parse_env_for_tests([
            ("DATABASE_URL", "postgres:///catalyst"),
            ("PUBLIC_URL", "https://node.example.org"),
        ])
        .unwrap();
        assert_eq!(
            super::credits_settings(&config)
                .unwrap()
                .notifications_cdn_url,
            DEFAULT_CDN_URL
        );
        assert_eq!(super::referral_settings(&config).cdn_url, DEFAULT_CDN_URL);
    }

    #[test]
    fn strict_generators_protect_independent_storage_bindings() {
        let config = Config::parse_env_for_tests([
            ("DATABASE_URL", "postgres:///catalyst"),
            ("GENERATOR_CONFINEMENT", "strict"),
            ("STORAGE_CONTENT_DIR", "/mnt/content"),
            ("STORAGE_ITEM_FILES_DIR", "/mnt/items"),
            ("STORAGE_REPORT_EVIDENCE_DIR", "/mnt/evidence"),
            ("STORAGE_SCRATCH_DIR", "/mnt/uploads"),
            ("UPLOAD_SPOOL_FOLDER", "/mnt/spool"),
        ])
        .unwrap();
        let paths = super::generator_confinement(&config).unwrap();
        for expected in [
            "/mnt/content",
            "/mnt/items",
            "/mnt/evidence",
            "/mnt/uploads",
            "/mnt/spool",
        ] {
            assert!(
                paths.iter().any(|p| p == std::path::Path::new(expected)),
                "{expected}"
            );
        }
        let mut off = config;
        off.node.generator_confinement = "off".into();
        assert!(super::generator_confinement(&off).is_none());
    }

    #[test]
    fn strict_generators_skip_local_stores_the_shared_roots_replace() {
        let base = [
            ("DATABASE_URL", "postgres:///catalyst"),
            ("GENERATOR_CONFINEMENT", "strict"),
            ("AB_CDN_CACHE_DIR", "/local/ab-cdn"),
            ("BVIMPOSTERS_STORE_ROOT", "/local/imposters"),
        ];
        let local = Config::parse_env_for_tests(base).unwrap();
        let paths = super::generator_confinement(&local).unwrap();
        for kept in ["/local/ab-cdn", "/local/imposters"] {
            assert!(
                paths.iter().any(|p| p == std::path::Path::new(kept)),
                "{kept}"
            );
        }
        let shared = Config::parse_env_for_tests(base.into_iter().chain([
            ("ASSET_BUNDLES_DIR", "/shared/asset-bundles"),
            ("IMPOSTERS_DIR", "/shared/imposters"),
        ]))
        .unwrap();
        let paths = super::generator_confinement(&shared).unwrap();
        for gone in ["/local/ab-cdn", "/local/imposters"] {
            assert!(
                !paths.iter().any(|p| p == std::path::Path::new(gone)),
                "{gone}"
            );
        }
        for kept in ["/shared/asset-bundles", "/shared/imposters"] {
            assert!(
                paths.iter().any(|p| p == std::path::Path::new(kept)),
                "{kept}"
            );
        }
    }

    #[test]
    fn strict_generators_protect_the_tile_cache_with_shared_bundles() {
        let mut config = Config::parse_env_for_tests([
            ("DATABASE_URL", "postgres:///catalyst"),
            ("GENERATOR_CONFINEMENT", "strict"),
            (
                "SATELLITE_MAPS_UPSTREAM_URL",
                "https://example.org/SatelliteMaps",
            ),
        ])
        .unwrap();
        let root = std::env::temp_dir();
        config.explore.asset_bundles_dir = Some(root.join("published"));
        let photos = root.join("bevy-photos");
        config.explore.satellite_maps_published_dir = Some(photos.clone());
        config.explore.ab_cdn_cache_dir = root.join("local").display().to_string();
        let tiles = root.join("local/satellite-maps");
        let protected = |config: &Config| {
            super::generator_confinement(config)
                .unwrap()
                .contains(&tiles)
        };
        assert!(protected(&config));
        config.ab_cdn.ab_cdn_enabled = false;
        assert!(!protected(&config));
        assert!(
            super::generator_confinement(&config)
                .unwrap()
                .contains(&photos)
        );
        config.ab_cdn.ab_cdn_enabled = true;
        config.ab_cdn.satellite_maps_upstream_url = "  ".into();
        assert!(!protected(&config));
    }

    #[test]
    fn fleet_jobs_standby_is_a_leased_replica_with_a_broker_and_livekit() {
        let host = "http://localhost";
        let broker = "nats://localhost";
        let key = "standby-test-key";
        for (primary, leases, api_key, host, broker, expected) in [
            (
                "true",
                "true",
                key,
                host,
                broker,
                Some("FLEET_JOBS_ENABLED=false"),
            ),
            (
                "false",
                "false",
                key,
                host,
                broker,
                Some("JOB_LEASES_ENABLED"),
            ),
            ("false", "true", key, host, "  ", Some("NATS_URL")),
            (
                "false",
                "true",
                "",
                host,
                broker,
                Some("FLEET_JOBS_STANDBY requires configured LiveKit"),
            ),
            (
                "false",
                "true",
                key,
                "",
                broker,
                Some("FLEET_JOBS_STANDBY requires configured LiveKit"),
            ),
            ("false", "true", key, host, broker, None),
        ] {
            let config = Config::parse_env_for_tests([
                ("DATABASE_URL", "postgres:///catalyst"),
                ("FLEET_JOBS_ENABLED", primary),
                ("FLEET_JOBS_STANDBY", "true"),
                ("JOB_LEASES_ENABLED", leases),
                ("NATS_URL", broker),
                ("LIVEKIT_ALLOW_DEV_CREDS", "true"),
                ("LIVEKIT_API_KEY", api_key),
                ("LIVEKIT_API_SECRET", "standby-test-secret"),
                ("LIVEKIT_HOST", host),
                ("LIVEKIT_LIVE_PARTICIPANTS_API_URL", host),
            ])
            .unwrap();
            let settings = config
                .validate_serve_messaging()
                .and_then(|()| comms_settings(&config));
            match (settings, expected) {
                (Err(error), Some(key)) => assert!(format!("{error:#}").contains(key), "{error:#}"),
                (Ok(_), None) => {}
                (result, expected) => panic!("{:?}, expected {expected:?}", result.map(|_| ())),
            }
        }
    }

    #[test]
    fn a_leased_connector_role_is_for_a_leased_primary_with_a_broker() {
        for (primary, leases, broker, expected) in [
            (
                "false",
                "true",
                "nats://localhost",
                Some("FLEET_JOBS_ENABLED"),
            ),
            (
                "true",
                "false",
                "nats://localhost",
                Some("JOB_LEASES_ENABLED"),
            ),
            ("true", "true", "  ", Some("NATS_URL")),
            ("true", "true", "nats://localhost", None),
        ] {
            let config = Config::parse_env_for_tests([
                ("DATABASE_URL", "postgres:///catalyst"),
                ("FLEET_JOBS_ENABLED", primary),
                ("CONNECTOR_ROLE_LEASED", "true"),
                ("JOB_LEASES_ENABLED", leases),
                ("NATS_URL", broker),
            ])
            .unwrap();
            match (config.validate_serve_messaging(), expected) {
                (Err(error), Some(key)) => assert!(format!("{error:#}").contains(key), "{error:#}"),
                (Ok(()), None) => {}
                (result, expected) => panic!("{result:?}, expected {expected:?}"),
            }
        }
    }

    #[test]
    fn cleanup_standby_requires_leases_livekit_and_nats() {
        let host = "http://localhost";
        let broker = "nats://localhost";
        let key = "standby-test-key";
        for (leases, api_key, host, broker, expected) in [
            ("false", key, host, broker, Some("JOB_LEASES_ENABLED")),
            ("true", "", host, broker, Some("LiveKit")),
            ("true", key, "", broker, Some("LiveKit")),
            ("true", key, host, "   ", Some("NATS_URL")),
            ("true", key, host, broker, None),
        ] {
            let config = Config::parse_env_for_tests([
                ("DATABASE_URL", "postgres:///catalyst"),
                ("FLEET_JOBS_ENABLED", "false"),
                ("COMMS_CLEANUP_STANDBY", "true"),
                ("NATS_URL", broker),
                ("JOB_LEASES_ENABLED", leases),
                ("LIVEKIT_ALLOW_DEV_CREDS", "true"),
                ("LIVEKIT_API_KEY", api_key),
                ("LIVEKIT_API_SECRET", "standby-test-secret"),
                ("LIVEKIT_HOST", host),
                ("LIVEKIT_LIVE_PARTICIPANTS_API_URL", host),
            ])
            .unwrap();
            let settings = config
                .validate_serve_messaging()
                .and_then(|()| comms_settings(&config));
            match expected {
                Some(key) => assert!(format!("{:#}", settings.unwrap_err()).contains(key)),
                None => assert!(settings.is_ok()),
            }
        }
    }

    #[test]
    fn a_node_running_socials_slack_bot_starts_with_the_curation_notices_off_until_their_channel_is_set()
     {
        let settings = |extra: &[(&'static str, &'static str)]| {
            let mut vars = vec![("DATABASE_URL", "postgres:///catalyst")];
            vars.extend_from_slice(extra);
            builder_settings(&Config::parse_env_for_tests(vars).unwrap())
        };
        let social_only = settings(&[("SLACK_BOT_TOKEN", "xoxb-example")]).unwrap();
        assert!(social_only.slack.is_none());
        let both = settings(&[
            ("SLACK_BOT_TOKEN", "xoxb-example"),
            ("SLACK_CURATION_CHANNEL", "curation"),
        ])
        .unwrap();
        assert_eq!(
            both.slack.map(|slack| slack.channel).as_deref(),
            Some("curation")
        );
        let err = format!(
            "{:#}",
            settings(&[("SLACK_CURATION_CHANNEL", "curation")]).unwrap_err()
        );
        assert!(err.contains("SLACK_BOT_TOKEN"), "{err}");
    }

    #[test]
    fn a_node_without_a_public_url_names_no_token_metadata_base() {
        let settings = |extra: &[(&'static str, &'static str)]| {
            let mut vars = vec![("DATABASE_URL", "postgres:///catalyst")];
            vars.extend_from_slice(extra);
            builder_settings(&Config::parse_env_for_tests(vars).unwrap())
                .unwrap()
                .public_url
        };
        assert_eq!(settings(&[]), "", "the loopback address is not this node's");
        assert_eq!(
            settings(&[("PUBLIC_URL", "https://api.example.org/")]),
            "https://api.example.org"
        );
    }

    #[test]
    fn the_builder_works_on_the_polygon_chain_eth_network_pairs() {
        let settings = |extra: &[(&'static str, &'static str)]| {
            let mut vars = vec![("DATABASE_URL", "postgres:///catalyst")];
            vars.extend_from_slice(extra);
            builder_settings(&Config::parse_env_for_tests(vars).unwrap())
        };
        assert_eq!(
            settings(&[]).unwrap().network,
            crate::builder::network::POLYGON
        );
        assert_eq!(
            settings(&[("ETH_NETWORK", "sepolia")]).unwrap().network,
            crate::builder::network::AMOY
        );
        let err = format!("{:#}", settings(&[("ETH_NETWORK", "goerli")]).unwrap_err());
        assert!(err.contains("ETH_NETWORK=goerli"), "{err}");
    }

    #[test]
    fn durable_webhook_startup_requires_the_declared_live_reader() {
        let config = || {
            Config::parse_env_for_tests([
                ("DATABASE_URL", "postgres:///catalyst"),
                ("LIVEKIT_API_KEY", "APItest"),
                ("LIVEKIT_API_SECRET", "test-secret"),
                ("LIVEKIT_API_HOST", "https://livekit.example.org"),
                ("SOCIAL_WRITES_ENABLED", "true"),
            ])
            .unwrap()
        };
        for declaration in [None, Some("https://another.example.org")] {
            let mut config = config();
            config.social.livekit_live_participants_api_url = declaration.map(str::to_owned);
            let error = comms_settings(&config).unwrap_err().to_string();
            assert!(
                error.contains("LIVEKIT_LIVE_PARTICIPANTS_API_URL"),
                "{error}"
            );
            assert!(
                error.contains("enable_psrpc_for_get_list_participants=true"),
                "{error}"
            );
        }
        let mut declared = config();
        declared.social.livekit_live_participants_api_url =
            Some("https://livekit.example.org/".into());
        assert!(comms_settings(&declared).is_ok());
        declared.social.livekit_api_host = Some("https://changed.example.org".into());
        assert!(
            comms_settings(&declared).is_err(),
            "a changed API needs its own declaration"
        );

        let mut read_only = config();
        read_only.writes.social_writes_enabled = false;
        assert!(comms_settings(&read_only).is_ok());
        let mut dev = config();
        dev.social.livekit_api_key = None;
        dev.social.livekit_api_secret = None;
        dev.social.livekit_allow_dev_creds = true;
        assert!(!comms_settings(&dev).unwrap().livekit.configured);
    }

    #[test]
    fn dev_only_lease_entries_count_only_on_a_test_network() {
        for (network, dev_entries) in [
            (None, false),
            (Some("mainnet"), false),
            (Some("Mainnet"), false),
            (Some("ethereum"), false),
            (Some("ethereum-mainnet"), false),
            (Some("polygon"), false),
            (Some("sepolia"), true),
            (Some("Ethereum-Sepolia"), true),
        ] {
            let mut vars = vec![
                ("DATABASE_URL", "postgres:///catalyst"),
                ("LIVEKIT_ALLOW_DEV_CREDS", "true"),
            ];
            vars.extend(network.map(|network| ("ETH_NETWORK", network)));
            let config = Config::parse_env_for_tests(vars).unwrap();
            assert_eq!(
                comms_settings(&config).unwrap().lease_dev_entries,
                dev_entries,
                "{network:?}"
            );
        }
    }
}
