use catalyst_shared::network::ChainPair;
use clap::Args;

use crate::posture::Posture::Mirror;

pub use crate::{
    content::{AboutCommsConfig, ContentConfig, ValidatorConfig},
    create::CreateConfig,
    explore::{AbCdnConfig, ExploreConfig, ImpostersConfig},
    land_authz::LandAuthzConfig,
    node::{NodeConfig, WritesConfig},
    ops::{AdminConfig, OpsConfig, RpcConfig},
    presence::PresenceConfig,
    price::PriceConfig,
    shop::{EconomyConfig, MarketUpstreamsConfig, MarketplaceConfig, ShopConfig},
    social::{MessageRouterConfig, RoomAuthorityConfig, SocialConfig, presence_badges},
    storage::StorageConfig,
    worlds::{WorldsConfig, WorldsContentConfig, WorldsFedConfig},
};

/// One 300 s poll, CoinGecko's ~90 s `source_updated_at` lag and one missed
/// poll (`Config::price_staleness_warning`).
pub const DEFAULT_MANA_PRICE_MAX_STALENESS_SECS: i64 = 900;

/// Default burst and number of tokens refilled per minute for a Wert signer.
pub const DEFAULT_WERT_SIGN_REQUESTS_PER_MINUTE: std::num::NonZeroU32 =
    std::num::NonZeroU32::new(10).unwrap();

/// The one fulfilment source the payment rule admits: credits pay for
/// CollectionStore mints (SHOP.md, "Purchase experience and payment rules").
/// The legacy `secondary`/`auto` values fulfilled a credits debit from resale
/// listings; they run as `primary` and say so at startup.
pub const DEFAULT_CHECKOUT_FULFILLMENT_MODE: &str = "primary";

/// The L1 and L2 RPCs a node reads unless the operator names others
/// (`L1_HTTP_PROVIDER_URL` and `L2_HTTP_PROVIDER_URL` in the reference): mainnet
/// with polygon on mainnet, sepolia with amoy on any other `ETH_NETWORK`.
/// `project=dcl-one` tells these calls apart from other catalysts' in
/// rpc.decentraland.org's request logs. It names no node: an operator that
/// wants its own tag sets both URLs.
pub fn default_rpc_urls(eth_network: &str) -> (String, String) {
    let (l1, l2) = ChainPair::from_eth_network(eth_network)
        .unwrap_or(ChainPair::Testnet)
        .names();
    let url = |chain: &str| format!("https://rpc.decentraland.org/{chain}?project=dcl-one");
    (url(l1), url(l2))
}

/// See [`Config::map_urls`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapUrls {
    /// Only a configured base: this node's `/satellite/{z}/{x}/{y}` pyramid
    /// is not the ADR-250 `{base}/{zoom}/{x},{y}.jpg` scheme the clients ask.
    pub satellite_base: Option<String>,
    pub parcel_view: String,
    pub estate_view: String,
    pub land_image_base: String,
}

/// One configuration model for the whole process. Every field reads from the
/// environment (the old `catalyrst-live` names where they map 1:1) or from the
/// matching `--flag`; `DATABASE_URL` replaces the `POSTGRES_CONTENT_*` set.
#[derive(Args, Clone, Debug)]
pub struct Config {
    // One flattened group per domain, read as `config.<group>.<field>`. clap lists flattened
    // args in declaration order, so each group is a contiguous run of the `--help` list.
    #[command(flatten)]
    pub node: NodeConfig,
    #[command(flatten)]
    pub content: ContentConfig,
    #[command(flatten)]
    pub explore: ExploreConfig,
    #[command(flatten)]
    pub worlds_content: WorldsContentConfig,
    #[command(flatten)]
    pub market_upstreams: MarketUpstreamsConfig,
    #[command(flatten)]
    pub writes: WritesConfig,
    #[command(flatten)]
    pub marketplace: MarketplaceConfig,
    #[command(flatten)]
    pub economy: EconomyConfig,
    #[command(flatten)]
    pub price: PriceConfig,
    #[command(flatten)]
    pub land_authz: LandAuthzConfig,
    #[command(flatten)]
    pub validator: ValidatorConfig,
    #[command(flatten)]
    pub presence: PresenceConfig,
    #[command(flatten)]
    pub social: SocialConfig,
    #[command(flatten)]
    pub create: CreateConfig,
    #[command(flatten)]
    pub worlds: WorldsConfig,
    #[command(flatten)]
    pub about_comms: AboutCommsConfig,
    #[command(flatten)]
    pub room_authority: RoomAuthorityConfig,
    #[command(flatten)]
    pub message_router: MessageRouterConfig,
    #[command(flatten)]
    pub worlds_fed: WorldsFedConfig,
    #[command(flatten)]
    pub ops: OpsConfig,
    #[command(flatten)]
    pub shop: ShopConfig,
    #[command(flatten)]
    pub rpc: RpcConfig,
    #[command(flatten)]
    pub imposters: ImpostersConfig,
    #[command(flatten)]
    pub ab_cdn: AbCdnConfig,
    #[command(flatten)]
    pub admin: AdminConfig,
}

impl Config {
    fn artwork_base(&self, configured: &str, suffix: &str) -> String {
        let base = configured.trim().trim_end_matches('/');
        let mount = format!(
            "{}{suffix}",
            catalyst_shared::notifications::DEFAULT_CDN_URL
        );
        if base.is_empty() || base == mount {
            format!("{}{mount}", self.node.own_url())
        } else {
            base.to_string()
        }
    }

    /// Keep the node's own icons relative in stored notices. Resolve the public origin
    /// when the inbox is read or mail is rendered, even if the node has moved.
    pub fn stored_notification_icon_base(&self) -> &str {
        match self
            .social
            .notifications_cdn_url
            .trim()
            .trim_end_matches('/')
        {
            "" => catalyst_shared::notifications::DEFAULT_CDN_URL,
            base => base,
        }
    }

    pub fn notifications_cdn_url(&self) -> String {
        self.artwork_base(&self.social.notifications_cdn_url, "")
    }

    pub fn shop_email_assets_url(&self) -> String {
        self.artwork_base(&self.shop.shop_email_assets_url, "/email")
    }

    /// Every secret may arrive as `<NAME>_FILE` instead of `<NAME>`: the file's
    /// trimmed contents replace the value (systemd `LoadCredential`,
    /// agenix). A `_FILE` that cannot be read fails startup naming the
    /// variable, never the contents. `<NAME>` set alongside `<NAME>_FILE` is
    /// refused: two sources for one secret hide which one is live.
    pub fn resolve_secret_files(&mut self) -> anyhow::Result<()> {
        for (name, slot) in self.secret_slots() {
            let from_file = std::env::var_os(format!("{name}_FILE")).is_some_and(|p| !p.is_empty());
            Self::refuse_plain_file_only_secret(name, slot.as_deref(), from_file)?;
            Self::read_secret_file(name, slot)?;
            Self::refuse_short_operator_secret(name, slot.as_deref())?;
        }
        if let Some(pair) = ChainPair::from_eth_network(&self.node.eth_network) {
            self.node.eth_network = pair.names().0.into();
        }
        self.default_rpc_urls();
        self.derive_trade_rpc_urls();
        crate::posture::refuse_remote_secrets(self)
    }

    /// `ETH_RPC_URL` and `RPC_ENDPOINT_POLYGON` left unset or empty read
    /// Decentraland's public RPCs for `ETH_NETWORK`, as the reference catalyst
    /// does ([`default_rpc_urls`]). Under island and journey, which dial no
    /// outside host, they stay unset. Runs once the secret files are read, so
    /// a `_FILE` still wins; an empty one fails startup instead of defaulting.
    pub fn default_rpc_urls(&mut self) {
        let posture = self
            .node
            .node_posture
            .as_deref()
            .filter(|p| !p.trim().is_empty());
        if posture.is_some_and(|p| crate::posture::Posture::parse(p).ok() != Some(Mirror)) {
            return;
        }
        let (l1, l2) = default_rpc_urls(&self.node.eth_network);
        for (name, slot, url) in [
            ("ETH_RPC_URL", &mut self.content.eth_rpc_url, l1),
            (
                "RPC_ENDPOINT_POLYGON",
                &mut self.economy.rpc_endpoint_polygon,
                l2,
            ),
        ] {
            if Self::non_empty(slot).is_none() {
                tracing::info!(
                    "{name} unset: reading Decentraland's public RPC for ETH_NETWORK={}",
                    self.node.eth_network.trim()
                );
                *slot = Some(url);
            }
        }
    }

    /// The chains the indexes walk, as [`index_chain_ids`] resolves them from
    /// this node's `ETH_NETWORK` and chain-id settings.
    pub fn index_chain_ids(&self) -> (i64, i64) {
        index_chain_ids(
            &self.node.eth_network,
            self.marketplace.marketplace_index_chain_id_ethereum,
            self.marketplace.marketplace_index_chain_id_matic,
        )
    }

    /// A mirror's `TRADE_RPC_URLS` is this node's own two endpoints,
    /// `1=<ETH_RPC_URL>,137=<RPC_ENDPOINT_POLYGON>`, derived once the secret
    /// files are read so an endpoint held in `RPC_ENDPOINT_POLYGON_FILE` still
    /// makes the list. An explicit value, empty included, wins; off mainnet
    /// the chain ids name other chains, so nothing is derived.
    pub fn derive_trade_rpc_urls(&mut self) {
        let mirror = self
            .node
            .node_posture
            .as_deref()
            .is_some_and(|p| crate::posture::Posture::parse(p).ok() == Some(Mirror));
        if !mirror
            || self.marketplace.trade_rpc_urls.is_some()
            || ChainPair::from_eth_network(&self.node.eth_network) != Some(ChainPair::Mainnet)
        {
            return;
        }
        let entries: Vec<String> = [
            ("1", &self.content.eth_rpc_url),
            ("137", &self.economy.rpc_endpoint_polygon),
        ]
        .into_iter()
        .filter_map(|(chain, url)| Self::non_empty(url).map(|url| format!("{chain}={url}")))
        .collect();
        if !entries.is_empty() {
            self.marketplace.trade_rpc_urls = Some(entries.join(","));
        }
    }

    /// The fewest bytes an operator secret (an admin bearer, `SESSION_SECRET`) may have.
    pub const MIN_OPERATOR_SECRET_BYTES: usize = 32;

    /// The operator-chosen secrets that guard this node's own routes (admin
    /// bearers, service tokens, the console's session key): a short one is
    /// guessable or brute-forced offline, so startup refuses it. Bearers this
    /// node sends elsewhere keep their issuer's length.
    pub const OPERATOR_SECRETS: [&'static str; 27] = [
        "SESSION_SECRET",
        "CATALYRST_CONTENT_ADMIN_TOKEN",
        "COMMUNITIES_ADMIN_TOKEN",
        "CATALYRST_SOCIAL_RPC_ADMIN_TOKEN",
        "CATALYRST_NOTIFICATIONS_ADMIN_TOKEN",
        "CATALYRST_BADGES_ADMIN_TOKEN",
        "CATALYRST_EVENTS_ADMIN_TOKEN",
        "CATALYRST_BUILDER_ADMIN_TOKEN",
        "WEARABLE_VALIDATOR_CALLBACK_SECRET",
        "CATALYRST_CAMERA_REEL_ADMIN_TOKEN",
        "CATALYRST_WORLDS_ADMIN_TOKEN",
        "SCENE_HOST_ADMIN_TOKEN",
        "MARKET_ADMIN_TOKEN",
        "HISTORICAL_ADMIN_TOKEN",
        "TRANSAK_REFRESH_ACCESS_TOKEN_AUTH",
        "PRICE_ADMIN_TOKEN",
        "CATALYRST_ECONOMY_ADMIN_TOKEN",
        "CATALYRST_CREDITS_ADMIN_TOKEN",
        "CATALYRST_RPC_ADMIN_TOKEN",
        "PLACES_ADMIN_AUTH_TOKEN",
        "MODERATOR_TOKEN",
        "COMMS_GATEKEEPER_AUTH_TOKEN",
        "SCENE_HOST_DEBUGGING_SECRET",
        "NOTIFICATION_SERVICE_TOKEN",
        "NOTIFICATIONS_GOVERNANCE_TOKEN",
        "NOTIFICATIONS_REWARDS_TOKEN",
        "DATA_TEAM_AUTH_TOKEN",
    ];

    pub fn is_operator_secret(name: &str) -> bool {
        Self::OPERATOR_SECRETS.contains(&name)
    }

    fn refuse_short_operator_secret(name: &str, value: Option<&str>) -> anyhow::Result<()> {
        let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else {
            return Ok(());
        };
        if Self::is_operator_secret(name) && value.len() < Self::MIN_OPERATOR_SECRET_BYTES {
            anyhow::bail!(
                "{name} is shorter than {} bytes; set a random value (for example `openssl rand -hex 32`)",
                Self::MIN_OPERATOR_SECRET_BYTES
            );
        }
        Ok(())
    }

    fn refuse_plain_file_only_secret(
        name: &str,
        value: Option<&str>,
        from_file: bool,
    ) -> anyhow::Result<()> {
        if Self::FILE_ONLY_SECRETS.contains(&name)
            && !from_file
            && value.is_some_and(|v| !v.trim().is_empty())
        {
            anyhow::bail!(
                "{name} is read from {name}_FILE alone (a LoadCredential or agenix file), never from the plain {name} environment variable"
            );
        }
        Ok(())
    }

    /// A secret may come from the environment or `<NAME>_FILE`, never from
    /// argv: a flag's value sits in `/proc/<pid>/cmdline` and `ps` for every
    /// local user. clap still defines the flags (the derive needs a `long`),
    /// so `serve` refuses one given on the command line, naming the flag and
    /// never the value.
    pub fn refuse_argv_secrets(&mut self, matches: &clap::ArgMatches) -> anyhow::Result<()> {
        for (name, _) in self.secret_slots() {
            let id = name.to_ascii_lowercase();
            if matches.try_get_raw(&id).is_ok()
                && matches.value_source(&id) == Some(clap::parser::ValueSource::CommandLine)
            {
                anyhow::bail!(
                    "--{} was given on the command line: a secret must come from the {name} environment variable or {name}_FILE, never argv (it would be readable in /proc/<pid>/cmdline)",
                    id.replace('_', "-")
                );
            }
        }
        Ok(())
    }

    pub(crate) fn secret_slots(&mut self) -> [(&'static str, &mut Option<String>); 95] {
        [
            ("SEGMENT_SIGNING_KEY", &mut self.social.segment_signing_key),
            ("ETH_RPC_URL", &mut self.content.eth_rpc_url),
            (
                "CATALYRST_CONTENT_ADMIN_TOKEN",
                &mut self.writes.catalyrst_content_admin_token,
            ),
            ("LIVEKIT_API_KEY", &mut self.social.livekit_api_key),
            ("LIVEKIT_API_SECRET", &mut self.social.livekit_api_secret),
            ("SLACK_BOT_TOKEN", &mut self.social.referral_slack_token),
            ("SHOP_SLACK_BOT_TOKEN", &mut self.shop.shop_slack_bot_token),
            (
                "ANALYTICS_API_TOKEN",
                &mut self.social.social_analytics_api_token,
            ),
            (
                "OPEN_AI_API_KEY",
                &mut self.social.community_compliance_api_key,
            ),
            (
                "COMMUNITIES_ADMIN_TOKEN",
                &mut self.social.communities_admin_token,
            ),
            (
                "CATALYRST_SOCIAL_RPC_ADMIN_TOKEN",
                &mut self.social.catalyrst_social_rpc_admin_token,
            ),
            ("MODERATOR_TOKEN", &mut self.social.moderator_token),
            (
                "COMMS_GATEKEEPER_AUTH_TOKEN",
                &mut self.social.comms_gatekeeper_auth_token,
            ),
            (
                "CATALYRST_NOTIFICATIONS_ADMIN_TOKEN",
                &mut self.social.catalyrst_notifications_admin_token,
            ),
            (
                "CATALYRST_BADGES_ADMIN_TOKEN",
                &mut self.social.catalyrst_badges_admin_token,
            ),
            ("SENDGRID_API_KEY", &mut self.social.sendgrid_api_key),
            ("SIGNING_KEY", &mut self.social.signing_key),
            ("SLACK_WEBHOOK", &mut self.explore.events_slack_webhook),
            (
                "PLACES_MODERATION_WEBHOOK",
                &mut self.explore.places_moderation_webhook,
            ),
            (
                "PLACES_INGESTION_WEBHOOK",
                &mut self.explore.places_ingestion_webhook,
            ),
            (
                "REWARDS_API_KEY_BY_REFERRAL_INVITED_USERS_5",
                &mut self.social.rewards_api_key_by_referral_invited_users_5,
            ),
            (
                "REWARDS_API_KEY_BY_REFERRAL_INVITED_USERS_10",
                &mut self.social.rewards_api_key_by_referral_invited_users_10,
            ),
            (
                "REWARDS_API_KEY_BY_REFERRAL_INVITED_USERS_20",
                &mut self.social.rewards_api_key_by_referral_invited_users_20,
            ),
            (
                "REWARDS_API_KEY_BY_REFERRAL_INVITED_USERS_25",
                &mut self.social.rewards_api_key_by_referral_invited_users_25,
            ),
            (
                "REWARDS_API_KEY_BY_REFERRAL_INVITED_USERS_30",
                &mut self.social.rewards_api_key_by_referral_invited_users_30,
            ),
            (
                "REWARDS_API_KEY_BY_REFERRAL_INVITED_USERS_50",
                &mut self.social.rewards_api_key_by_referral_invited_users_50,
            ),
            (
                "REWARDS_API_KEY_BY_REFERRAL_INVITED_USERS_60",
                &mut self.social.rewards_api_key_by_referral_invited_users_60,
            ),
            (
                "REWARDS_API_KEY_BY_REFERRAL_INVITED_USERS_75",
                &mut self.social.rewards_api_key_by_referral_invited_users_75,
            ),
            (
                "TURNSTILE_SECRET_KEY",
                &mut self.social.turnstile_secret_key,
            ),
            (
                "NOTIFICATION_SERVICE_TOKEN",
                &mut self.social.notification_service_token,
            ),
            (
                "NOTIFICATIONS_GOVERNANCE_TOKEN",
                &mut self.social.notifications_governance_token,
            ),
            (
                "NOTIFICATIONS_REWARDS_TOKEN",
                &mut self.social.notifications_rewards_token,
            ),
            (
                "CATALYRST_EVENTS_ADMIN_TOKEN",
                &mut self.explore.catalyrst_events_admin_token,
            ),
            (
                "EVENTS_FEATURE_FLAGS_USER_ID",
                &mut self.explore.events_feature_flags_user_id,
            ),
            (
                "NEWSLETTER_SERVICE_API_KEY",
                &mut self.create.newsletter_service_api_key,
            ),
            (
                "CATALYRST_BUILDER_ADMIN_TOKEN",
                &mut self.create.catalyrst_builder_admin_token,
            ),
            ("WAREHOUSE_URL", &mut self.create.warehouse_url),
            ("WAREHOUSE_TOKEN", &mut self.create.warehouse_token),
            ("FORUM_API_KEY", &mut self.create.forum_api_key),
            (
                "WEARABLE_VALIDATOR_CALLBACK_SECRET",
                &mut self.create.wearable_validator_callback_secret,
            ),
            (
                "CATALYRST_CAMERA_REEL_ADMIN_TOKEN",
                &mut self.create.catalyrst_camera_reel_admin_token,
            ),
            (
                "CATALYRST_WORLDS_ADMIN_TOKEN",
                &mut self.worlds.catalyrst_worlds_admin_token,
            ),
            ("ENCRYPTION_KEY", &mut self.worlds.encryption_key),
            (
                "SCENE_HOST_DEBUGGING_SECRET",
                &mut self.worlds.scene_host_debugging_secret,
            ),
            (
                "SCENE_HOST_ADMIN_TOKEN",
                &mut self.worlds.scene_host_admin_token,
            ),
            (
                "SCENE_HOST_AUTHORITATIVE_KEY",
                &mut self.worlds.scene_host_authoritative_key,
            ),
            (
                "SCENE_HOST_DELEGATION_MINTER_TOKEN",
                &mut self.worlds.scene_host_delegation_minter_token,
            ),
            (
                "SCENE_HOST_STORAGE_DELEGATION",
                &mut self.worlds.scene_host_storage_delegation,
            ),
            (
                "PULSE_ROOM_AUTHORITY_KEY",
                &mut self.room_authority.pulse_room_authority_key,
            ),
            (
                "MESSAGE_ROUTER_KEY",
                &mut self.message_router.message_router_key,
            ),
            (
                "MARKET_ADMIN_TOKEN",
                &mut self.marketplace.market_admin_token,
            ),
            (
                "HISTORICAL_ADMIN_TOKEN",
                &mut self.marketplace.historical_admin_token,
            ),
            ("WERT_PRIVATE_KEY", &mut self.marketplace.wert_private_key),
            (
                "WERT_PUBLICATION_FEES_PRIVATE_KEY",
                &mut self.marketplace.wert_publication_fees_private_key,
            ),
            ("WERT_API_KEY", &mut self.marketplace.wert_api_key),
            ("TRANSAK_API_KEY", &mut self.marketplace.transak_api_key),
            (
                "TRANSAK_API_SECRET",
                &mut self.marketplace.transak_api_secret,
            ),
            (
                "TRANSAK_REFRESH_ACCESS_TOKEN_AUTH",
                &mut self.marketplace.transak_refresh_access_token_auth,
            ),
            ("PRICE_ADMIN_TOKEN", &mut self.price.price_admin_token),
            ("RELAYER_PRIVATE_KEY", &mut self.economy.relayer_private_key),
            ("OZ_RELAYER_API_KEY", &mut self.economy.oz_relayer_api_key),
            (
                "CATALYRST_ECONOMY_ADMIN_TOKEN",
                &mut self.economy.catalyrst_economy_admin_token,
            ),
            (
                "RPC_ENDPOINT_POLYGON",
                &mut self.economy.rpc_endpoint_polygon,
            ),
            ("TRADE_RPC_URLS", &mut self.marketplace.trade_rpc_urls),
            (
                "CHAIN_LOGS_PORTAL_API_KEY",
                &mut self.marketplace.chain_logs_portal_api_key,
            ),
            (
                "CATALYRST_CREDITS_ADMIN_TOKEN",
                &mut self.shop.catalyrst_credits_admin_token,
            ),
            (
                "CREDITS_CAPTCHA_SECRET",
                &mut self.shop.credits_captcha_secret,
            ),
            (
                "CREDITS_ALERTS_SLACK_WEBHOOK",
                &mut self.shop.credits_alerts_slack_webhook,
            ),
            ("STRIPE_SECRET_KEY", &mut self.shop.stripe_secret_key),
            (
                "STRIPE_WEBHOOK_SECRET",
                &mut self.shop.stripe_webhook_secret,
            ),
            ("CREDITS_SIGNER_KEY", &mut self.shop.credits_signer_key),
            ("CREDITS_REVOKER_KEY", &mut self.shop.credits_revoker_key),
            (
                "CREDITS_EXTERNAL_CALL_SIGNER_KEY",
                &mut self.shop.credits_external_call_signer_key,
            ),
            ("CREDITS_TRIAL_BUYERS", &mut self.shop.credits_trial_buyers),
            (
                "CATALYRST_RPC_ADMIN_TOKEN",
                &mut self.rpc.catalyrst_rpc_admin_token,
            ),
            ("RPC_UPSTREAM_MAINNET", &mut self.rpc.rpc_upstream_mainnet),
            ("RPC_UPSTREAM_ETHEREUM", &mut self.rpc.rpc_upstream_ethereum),
            ("RPC_UPSTREAM_SEPOLIA", &mut self.rpc.rpc_upstream_sepolia),
            ("RPC_UPSTREAM_POLYGON", &mut self.rpc.rpc_upstream_polygon),
            ("RPC_UPSTREAM_MATIC", &mut self.rpc.rpc_upstream_matic),
            ("RPC_UPSTREAM_AMOY", &mut self.rpc.rpc_upstream_amoy),
            ("RPC_UPSTREAM_MUMBAI", &mut self.rpc.rpc_upstream_mumbai),
            ("RPC_UPSTREAM_ARBITRUM", &mut self.rpc.rpc_upstream_arbitrum),
            ("RPC_UPSTREAM_OPTIMISM", &mut self.rpc.rpc_upstream_optimism),
            (
                "RPC_UPSTREAM_AVALANCHE",
                &mut self.rpc.rpc_upstream_avalanche,
            ),
            ("RPC_UPSTREAM_BINANCE", &mut self.rpc.rpc_upstream_binance),
            ("RPC_UPSTREAM_FANTOM", &mut self.rpc.rpc_upstream_fantom),
            ("SESSION_SECRET", &mut self.admin.session_secret),
            (
                "AB_REGISTRY_ADMIN_TOKEN",
                &mut self.admin.ab_registry_admin_token,
            ),
            (
                "TRANSLATE_BACKEND_API_KEY",
                &mut self.social.translate_backend_api_key,
            ),
            (
                "TRANSLATE_LLM_API_KEY",
                &mut self.social.translate_llm_api_key,
            ),
            (
                "THIRD_PARTY_REGISTRY_L2_SUBGRAPH_URL",
                &mut self.validator.third_party_registry_l2_subgraph_url,
            ),
            ("MAGIC_SECRET_KEY", &mut self.node.magic_secret_key),
            (
                "PLACES_ADMIN_AUTH_TOKEN",
                &mut self.explore.places_admin_auth_token,
            ),
            (
                "DATA_TEAM_AUTH_TOKEN",
                &mut self.explore.data_team_auth_token,
            ),
        ]
    }

    /// The Shop bot token and the keys signing treasury claims, purchases,
    /// relayed transactions and Wert payments are read from `<NAME>_FILE`
    /// alone (a `LoadCredential` or agenix file). A
    /// plain environment variable would sit in `/proc/<pid>/environ`,
    /// `systemctl show` and, set through a unit's `environment`, the unit
    /// file in the world-readable nix store.
    pub const FILE_ONLY_SECRETS: [&'static str; 7] = [
        "SHOP_SLACK_BOT_TOKEN",
        "CREDITS_SIGNER_KEY",
        "CREDITS_REVOKER_KEY",
        "CREDITS_EXTERNAL_CALL_SIGNER_KEY",
        "RELAYER_PRIVATE_KEY",
        "WERT_PRIVATE_KEY",
        "WERT_PUBLICATION_FEES_PRIVATE_KEY",
    ];

    /// Secrets that fall back to a network default when unset
    /// ([`Config::default_rpc_urls`]), so an empty `_FILE` is refused.
    pub const NETWORK_DEFAULTED_SECRETS: [&'static str; 2] =
        ["ETH_RPC_URL", "RPC_ENDPOINT_POLYGON"];

    /// One secret outside a parsed config: `<NAME>`, else `<NAME>_FILE`'s trimmed contents,
    /// with the same refusals as [`Config::resolve_secret_files`].
    pub fn secret_from_env(name: &str) -> anyhow::Result<Option<String>> {
        let mut slot = std::env::var(name).ok().filter(|v| !v.is_empty());
        Self::read_secret_file(name, &mut slot)?;
        Ok(slot)
    }

    fn read_secret_file(name: &str, slot: &mut Option<String>) -> anyhow::Result<()> {
        let file_var = format!("{name}_FILE");
        let Some(path) = std::env::var_os(&file_var).filter(|p| !p.is_empty()) else {
            return Ok(());
        };
        Self::read_secret_from(name, std::path::Path::new(&path), slot)
    }

    fn read_secret_from(
        name: &str,
        path: &std::path::Path,
        slot: &mut Option<String>,
    ) -> anyhow::Result<()> {
        let file_var = format!("{name}_FILE");
        if slot.as_deref().is_some_and(|v| !v.trim().is_empty()) {
            anyhow::bail!("{name} and {file_var} are both set; keep one");
        }
        let contents = std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("{file_var}: cannot read the file: {e}"))?;
        let value = contents.trim().to_string();
        if value.is_empty() && Self::NETWORK_DEFAULTED_SECRETS.contains(&name) {
            anyhow::bail!(
                "{file_var} names an empty file; fill it or unset {file_var} to read the network's default RPC"
            );
        }
        *slot = if value.is_empty() { None } else { Some(value) };
        Ok(())
    }

    /// The warning for a price staleness budget a healthy poll cannot meet:
    /// the snapshot's age reaches one poll interval plus the upstream's own
    /// lag (`PRICE_UPSTREAM_LAG_SECS`) before the next poll lands.
    pub fn price_staleness_warning(&self) -> Option<String> {
        let floor = catalyst_shared::casts::saturating_i64(self.price.price_poll_interval_secs)
            .saturating_add(Self::PRICE_UPSTREAM_LAG_SECS);
        (self.shop.mana_price_max_staleness_secs < floor).then(|| {
            format!(
                "MANA_PRICE_MAX_STALENESS_SECS={} is below PRICE_POLL_INTERVAL_SECS={} plus the upstream's {} s lag: credits price reads will answer 503 \"oracle is stale\" for part of every poll cycle; raise it to at least {floor}",
                self.shop.mana_price_max_staleness_secs,
                self.price.price_poll_interval_secs,
                Self::PRICE_UPSTREAM_LAG_SECS
            )
        })
    }

    /// How far CoinGecko's `source_updated_at` trails a poll (about 90 s
    /// measured on the 2026-09-25 review node), with margin.
    pub const PRICE_UPSTREAM_LAG_SECS: i64 = 120;

    /// The map URLs /about, a world's /about and the lands lambda advertise:
    /// each configured one, else this node's own route (the minimap and
    /// estate images it draws, its parcel images); the satellite view has no
    /// own route.
    pub fn map_urls(&self) -> MapUrls {
        let own = self.node.own_url();
        let or_own = |value: &str, path: &str| match value.trim().trim_end_matches('/') {
            "" => format!("{own}{path}"),
            set => set.to_string(),
        };
        MapUrls {
            satellite_base: Some(
                self.node
                    .map_satellite_base_url
                    .trim()
                    .trim_end_matches('/'),
            )
            .filter(|base| !base.is_empty())
            .map(str::to_string),
            parcel_view: or_own(&self.node.map_parcel_view_url, "/api/v1/minimap.png"),
            estate_view: or_own(
                &self.worlds_content.map_estate_view_url,
                "/api/v1/estatemap.png",
            ),
            land_image_base: or_own(&self.node.land_image_base_url, "/api"),
        }
    }

    /// The gateway forwards `/social-api` to Catalyst. The community route
    /// appends `/social/communities/<id>/raw-thumbnail.png`.
    pub fn community_thumbnail_base_url(&self) -> String {
        match Self::non_empty(&self.social.communities_cdn_url) {
            Some(base) => base.trim_end_matches('/').to_string(),
            None => format!("{}/social-api", self.node.own_url()),
        }
    }

    /// Upstream's production `CDN_HOST`: the badge asset base of a node that
    /// holds no badge art of its own.
    pub const BADGES_UPSTREAM_ASSET_BASE_URL: &str = "https://assets-cdn.decentraland.org";

    /// The base every badge asset path resolves against, without a trailing
    /// slash: `BADGES_PUBLIC_ASSET_BASE_URL` when set, else this node's
    /// `/badges/assets` when `BADGES_ASSETS_DIR` holds the art, else
    /// upstream's CDN. A blank value of either is unset.
    pub fn badges_asset_base_url(&self) -> String {
        if let Some(base) = Self::non_empty(&self.social.badges_public_asset_base_url) {
            return base.trim_end_matches('/').to_string();
        }
        if Self::non_empty(&self.social.badges_assets_dir).is_some() {
            return format!("{}/badges/assets", self.node.own_url());
        }
        Self::BADGES_UPSTREAM_ASSET_BASE_URL.to_string()
    }

    /// Why the badge asset base derived from `BADGES_ASSETS_DIR` (no
    /// `BADGES_PUBLIC_ASSET_BASE_URL`) may link art clients cannot load: the
    /// directory is missing or empty, or `PUBLIC_URL` is unset or names a
    /// loopback host. Empty when the base is set explicitly or not derived.
    pub fn badges_derived_asset_base_risks(&self) -> Vec<&'static str> {
        let mut risks = Vec::new();
        if Self::non_empty(&self.social.badges_public_asset_base_url).is_some() {
            return risks;
        }
        let Some(dir) = Self::non_empty(&self.social.badges_assets_dir) else {
            return risks;
        };
        let holds_art =
            std::fs::read_dir(dir.trim()).is_ok_and(|mut entries| entries.next().is_some());
        if !holds_art {
            risks.push("BADGES_ASSETS_DIR is missing or empty");
        }
        match Self::non_empty(&self.node.public_url) {
            None => risks.push("PUBLIC_URL is unset"),
            Some(public) => {
                let loopback = url::Url::parse(public.trim()).is_ok_and(|url| match url.host() {
                    Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
                    Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                    Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                    None => false,
                });
                if loopback {
                    risks.push("PUBLIC_URL names a loopback host");
                }
            }
        }
        risks
    }

    /// The commit `/about` and the `/status` routes report: `COMMIT_HASH` when
    /// set and not blank, else the build's `CATALYST_COMMIT_HASH`.
    pub fn commit_hash(&self) -> Option<String> {
        Self::non_empty(&self.node.commit_hash)
            .or_else(|| option_env!("CATALYST_COMMIT_HASH").map(str::to_string))
    }

    /// A single Serve process may use local messaging if its configured roles allow it.
    pub fn validate_serve_messaging(&self) -> anyhow::Result<()> {
        if self.node.connector_role_leased {
            anyhow::ensure!(
                self.node.fleet_jobs_enabled,
                "CONNECTOR_ROLE_LEASED is for the primary: it requires FLEET_JOBS_ENABLED=true"
            );
            anyhow::ensure!(
                self.node.job_leases_enabled,
                "CONNECTOR_ROLE_LEASED requires JOB_LEASES_ENABLED=true"
            );
            anyhow::ensure!(
                Self::non_empty(&self.worlds.nats_url).is_some(),
                "CONNECTOR_ROLE_LEASED requires NATS_URL"
            );
        }
        if self.node.fleet_jobs_standby {
            anyhow::ensure!(
                !self.node.fleet_jobs_enabled,
                "FLEET_JOBS_STANDBY is for an API replica: set FLEET_JOBS_ENABLED=false, or unset it on the primary"
            );
            // Without leases an eligible job runs unconditionally: every job
            // would run here and on the primary at once.
            anyhow::ensure!(
                self.node.job_leases_enabled,
                "FLEET_JOBS_STANDBY requires JOB_LEASES_ENABLED=true"
            );
        }
        if Self::non_empty(&self.worlds.nats_url).is_none() {
            anyhow::ensure!(
                Self::non_empty(&self.worlds.archipelago_control_v4_audience).is_none(),
                "ARCHIPELAGO_CONTROL_V4_AUDIENCE requires NATS_URL"
            );
            anyhow::ensure!(
                !self.node.comms_cleanup_standby,
                "COMMS_CLEANUP_STANDBY requires NATS_URL"
            );
            anyhow::ensure!(
                !self.node.fleet_jobs_standby,
                "FLEET_JOBS_STANDBY requires NATS_URL"
            );
            anyhow::ensure!(
                self.worlds.serve_standalone,
                "catalyst serve requires NATS_URL. For a single brokerless process, set SERVE_STANDALONE=true"
            );
        }
        Ok(())
    }

    /// An optional secret or token as the old binaries read them: blank is unset.
    pub fn non_empty(value: &Option<String>) -> Option<String> {
        value
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Config {
    /// `Config` has about 270 clap fields, and the debug-build frame of the
    /// generated `from_arg_matches` is past the 2 MiB stack a test thread
    /// gets (the lib test binary aborted at 269 fields), so every test parses
    /// on a thread of its own. The binary parses on the 8 MiB main thread.
    pub fn parse_for_tests(args: &[&str]) -> Result<Self, clap::Error> {
        Self::parse_with_matches_for_tests(args).map(|(config, _)| config)
    }

    /// The parse plus its `ArgMatches`, for the argv-secret guard.
    pub fn parse_with_matches_for_tests(
        args: &[&str],
    ) -> Result<(Self, clap::ArgMatches), clap::Error> {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        on_a_wide_stack(move || {
            let matches =
                <TestCli as clap::CommandFactory>::command().try_get_matches_from(args)?;
            let cli = <TestCli as clap::FromArgMatches>::from_arg_matches(&matches)?;
            Ok((cli.config, matches))
        })
    }

    /// Parses as if `vars` were the whole environment, without touching the
    /// process's: each variable becomes its flag (a `true` switch the bare
    /// flag, a `false` one nothing).
    pub fn parse_env_for_tests<K: Into<String>, V: Into<String>>(
        vars: impl IntoIterator<Item = (K, V)>,
    ) -> Result<Self, clap::Error> {
        Self::parse_env_with_flags_for_tests(vars, &[])
    }

    /// As above, with explicit `--name=value` flags taking precedence.
    pub(crate) fn parse_env_with_flags_for_tests<K: Into<String>, V: Into<String>>(
        vars: impl IntoIterator<Item = (K, V)>,
        flags: &[&str],
    ) -> Result<Self, clap::Error> {
        let flags: Vec<String> = flags.iter().map(|flag| flag.to_string()).collect();
        let vars: Vec<(String, String)> = vars
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect();
        let argv = on_a_wide_stack(move || {
            let cmd = <TestCli as clap::CommandFactory>::command();
            let mut argv = vec!["x".to_string()];
            for (key, value) in vars {
                let arg = cmd
                    .get_arguments()
                    .find(|a| a.get_env().is_some_and(|e| e == key.as_str()))
                    .unwrap_or_else(|| panic!("{key} is not a serve variable"));
                let long = arg.get_long().expect("every Config arg has a long flag");
                if flags.iter().any(|flag| {
                    flag.strip_prefix("--")
                        .and_then(|flag| flag.split_once('='))
                        .is_some_and(|(name, _)| name == long)
                }) {
                    continue;
                }
                if matches!(arg.get_action(), clap::ArgAction::SetTrue) {
                    if value == "true" {
                        argv.push(format!("--{long}"));
                    }
                } else {
                    argv.push(format!("--{long}={value}"));
                }
            }
            argv.extend(flags);
            argv
        });
        let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
        Self::parse_for_tests(&argv)
    }

    /// Every environment variable `serve` reads.
    pub fn env_names_for_tests() -> std::collections::BTreeSet<String> {
        Self::env_names().iter().cloned().collect()
    }

    /// Each variable with the default clap applies when it is unset.
    #[cfg(test)]
    pub(crate) fn defaults_for_tests() -> Vec<(String, String)> {
        on_a_wide_stack(|| {
            <TestCli as clap::CommandFactory>::command()
                .get_arguments()
                .filter_map(|a| {
                    let env = a.get_env()?.to_str()?.to_string();
                    let default = a
                        .get_default_values()
                        .iter()
                        .filter_map(|v| v.to_str())
                        .collect::<Vec<_>>()
                        .join(",");
                    Some((env, default))
                })
                .collect()
        })
    }
}

#[cfg(any(test, feature = "test-support"))]
#[derive(clap::Parser)]
struct TestCli {
    #[command(flatten)]
    config: Config,
}

impl Config {
    /// Every environment variable this configuration reads, from its clap
    /// arguments (built once, on a wide stack: the command is large).
    pub fn env_names() -> &'static [String] {
        static NAMES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
        NAMES.get_or_init(|| {
            on_a_wide_stack(|| {
                <Config as clap::Args>::augment_args(clap::Command::new("catalyst"))
                    .get_arguments()
                    .filter_map(|a| a.get_env()?.to_str().map(str::to_string))
                    .collect()
            })
        })
    }
}

/// The chains the indexes walk, Ethereum then Polygon: the explicit
/// `MARKETPLACE_INDEX_CHAIN_ID_ETHEREUM` and `MARKETPLACE_INDEX_CHAIN_ID_MATIC`,
/// each falling back to the pair `eth_network` names (mainnet's for a network
/// it does not name). Every reader of those settings, the server and the
/// operator commands alike, resolves them here.
pub fn index_chain_ids(eth_network: &str, ethereum: Option<i64>, matic: Option<i64>) -> (i64, i64) {
    let (default_ethereum, default_matic) = ChainPair::from_eth_network(eth_network)
        .unwrap_or(ChainPair::Mainnet)
        .chain_ids();
    (
        ethereum.unwrap_or(default_ethereum),
        matic.unwrap_or(default_matic),
    )
}

fn on_a_wide_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(f)
        .expect("spawning the parse thread")
        .join()
        .expect("the parse thread panicked")
}

#[cfg(test)]
mod tests {
    use super::Config;

    fn parse(args: &[&str]) -> Result<Config, clap::Error> {
        Config::parse_for_tests(args)
    }

    #[test]
    fn standalone_requires_an_explicit_boolean_or_the_bare_flag() {
        let database = ("DATABASE_URL", "postgres:///catalyst");
        let with_env = |value| Config::parse_env_for_tests([database, ("SERVE_STANDALONE", value)]);
        assert!(
            !Config::parse_env_for_tests([database])
                .unwrap()
                .worlds
                .serve_standalone
        );
        assert!(with_env("true").unwrap().worlds.serve_standalone);
        assert!(!with_env("false").unwrap().worlds.serve_standalone);
        for invalid in ["", "1", "TRUE", "typo"] {
            assert!(with_env(invalid).is_err(), "{invalid:?}");
        }
        assert!(
            parse(&[
                "x",
                "--database-url=postgres:///catalyst",
                "--serve-standalone"
            ])
            .unwrap()
            .worlds
            .serve_standalone
        );
    }

    #[test]
    fn wert_sign_requests_per_minute_defaults_to_ten_and_must_be_positive() {
        let vars = [("DATABASE_URL", "postgres:///catalyst")];
        let default = Config::parse_env_for_tests(vars).unwrap();
        assert_eq!(default.marketplace.wert_sign_requests_per_minute.get(), 10);
        let with_limit = |limit| {
            Config::parse_env_for_tests([vars[0], ("WERT_SIGN_REQUESTS_PER_MINUTE", limit)])
        };
        let configured = with_limit("3").unwrap();
        assert_eq!(
            configured.marketplace.wert_sign_requests_per_minute.get(),
            3
        );
        for bad in ["0", "-1", "invalid", "4294967296"] {
            assert!(with_limit(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn relay_rate_limit_defaults_to_thirty_a_minute_and_must_be_positive() {
        let vars = [("DATABASE_URL", "postgres:///catalyst")];
        let default = Config::parse_env_for_tests(vars).unwrap();
        assert_eq!(
            (
                default.economy.rate_limit_max_requests.get(),
                default.economy.rate_limit_window_ms.get()
            ),
            (30, 60_000)
        );
        let configured = Config::parse_env_for_tests([
            vars[0],
            ("RATE_LIMIT_MAX_REQUESTS", "5"),
            ("RATE_LIMIT_WINDOW_MS", "1500"),
        ])
        .unwrap();
        assert_eq!(
            (
                configured.economy.rate_limit_max_requests.get(),
                configured.economy.rate_limit_window_ms.get()
            ),
            (5, 1_500)
        );
        for name in ["RATE_LIMIT_MAX_REQUESTS", "RATE_LIMIT_WINDOW_MS"] {
            for bad in ["0", "-1", "invalid", "1.5"] {
                assert!(
                    Config::parse_env_for_tests([vars[0], (name, bad)]).is_err(),
                    "{name}={bad}"
                );
            }
        }
    }

    /// `--help` prints the value of an env-backed arg unless it hides it, so
    /// every secret slot hides its value, and every arg that hides one is a
    /// slot (read from `<NAME>_FILE`, refused on argv). `DATABASE_URL` is the
    /// one hidden non-slot: a required peer-auth DSN `schema apply` and the
    /// tests pass on the command line.
    #[test]
    fn short_operator_secrets_are_refused() {
        let long = "a".repeat(Config::MIN_OPERATOR_SECRET_BYTES);
        let short = "a".repeat(Config::MIN_OPERATOR_SECRET_BYTES - 1);
        for name in Config::OPERATOR_SECRETS {
            let error = Config::refuse_short_operator_secret(name, Some(&short))
                .unwrap_err()
                .to_string();
            assert!(error.contains(name) && !error.contains(&short), "{error}");
            assert!(Config::refuse_short_operator_secret(name, Some(&long)).is_ok());
            assert!(Config::refuse_short_operator_secret(name, None).is_ok());
            assert!(Config::refuse_short_operator_secret(name, Some(" ")).is_ok());
        }
        for other in OTHER_SECRETS {
            assert!(Config::refuse_short_operator_secret(other, Some("x")).is_ok());
        }
    }

    /// Secret slots that are not this node's own inbound operator secrets: credentials it
    /// sends elsewhere, keys and URLs whose shape another party sets.
    const OTHER_SECRETS: &[&str] = &[
        "SEGMENT_SIGNING_KEY",
        "ETH_RPC_URL",
        "WAREHOUSE_URL",
        "WAREHOUSE_TOKEN",
        "FORUM_API_KEY",
        "EVENTS_FEATURE_FLAGS_USER_ID",
        "LIVEKIT_API_KEY",
        "LIVEKIT_API_SECRET",
        "SLACK_BOT_TOKEN",
        "SHOP_SLACK_BOT_TOKEN",
        "ANALYTICS_API_TOKEN",
        "OPEN_AI_API_KEY",
        "SENDGRID_API_KEY",
        "MAGIC_SECRET_KEY",
        "SIGNING_KEY",
        "SLACK_WEBHOOK",
        "PLACES_MODERATION_WEBHOOK",
        "PLACES_INGESTION_WEBHOOK",
        "REWARDS_API_KEY_BY_REFERRAL_INVITED_USERS_5",
        "REWARDS_API_KEY_BY_REFERRAL_INVITED_USERS_10",
        "REWARDS_API_KEY_BY_REFERRAL_INVITED_USERS_20",
        "REWARDS_API_KEY_BY_REFERRAL_INVITED_USERS_25",
        "REWARDS_API_KEY_BY_REFERRAL_INVITED_USERS_30",
        "REWARDS_API_KEY_BY_REFERRAL_INVITED_USERS_50",
        "REWARDS_API_KEY_BY_REFERRAL_INVITED_USERS_60",
        "REWARDS_API_KEY_BY_REFERRAL_INVITED_USERS_75",
        "TURNSTILE_SECRET_KEY",
        "NEWSLETTER_SERVICE_API_KEY",
        "ENCRYPTION_KEY",
        "SCENE_HOST_AUTHORITATIVE_KEY",
        "SCENE_HOST_DELEGATION_MINTER_TOKEN",
        "SCENE_HOST_STORAGE_DELEGATION",
        "PULSE_ROOM_AUTHORITY_KEY",
        // Its shape is the parser's: 32 base64url bytes (`shared::message_router::parse_key`).
        "MESSAGE_ROUTER_KEY",
        "RELAYER_PRIVATE_KEY",
        "OZ_RELAYER_API_KEY",
        "RPC_ENDPOINT_POLYGON",
        "TRADE_RPC_URLS",
        "CHAIN_LOGS_PORTAL_API_KEY",
        "CREDITS_CAPTCHA_SECRET",
        "CREDITS_ALERTS_SLACK_WEBHOOK",
        // Wert's partner keys and API key: their shape is Wert's.
        "WERT_PRIVATE_KEY",
        "WERT_PUBLICATION_FEES_PRIVATE_KEY",
        "WERT_API_KEY",
        // Transak's partner credentials: their shape is Transak's.
        "TRANSAK_API_KEY",
        "TRANSAK_API_SECRET",
        "STRIPE_SECRET_KEY",
        "STRIPE_WEBHOOK_SECRET",
        "CREDITS_SIGNER_KEY",
        "CREDITS_REVOKER_KEY",
        "CREDITS_EXTERNAL_CALL_SIGNER_KEY",
        "CREDITS_TRIAL_BUYERS",
        "RPC_UPSTREAM_MAINNET",
        "RPC_UPSTREAM_ETHEREUM",
        "RPC_UPSTREAM_SEPOLIA",
        "RPC_UPSTREAM_POLYGON",
        "RPC_UPSTREAM_MATIC",
        "RPC_UPSTREAM_AMOY",
        "RPC_UPSTREAM_MUMBAI",
        "RPC_UPSTREAM_ARBITRUM",
        "RPC_UPSTREAM_OPTIMISM",
        "RPC_UPSTREAM_AVALANCHE",
        "RPC_UPSTREAM_BINANCE",
        "RPC_UPSTREAM_FANTOM",
        "AB_REGISTRY_ADMIN_TOKEN",
        "TRANSLATE_BACKEND_API_KEY",
        "TRANSLATE_LLM_API_KEY",
        "THIRD_PARTY_REGISTRY_L2_SUBGRAPH_URL",
    ];

    #[test]
    fn shop_debug_omits_credentials() {
        let (mut config, _) =
            Config::parse_with_matches_for_tests(&["catalyst", "--database-url", "postgres://x/y"])
                .unwrap();
        let sentinel = "shop-test-credential";
        config.shop.shop_slack_bot_token = Some(sentinel.into());
        config.shop.credits_alerts_slack_webhook =
            Some(format!("https://example.invalid/{sentinel}"));
        config.shop.stripe_secret_key = Some(sentinel.into());
        for output in [
            format!("{:?}", config.shop),
            format!("{:#?}", config.shop),
            format!("{config:?}"),
            format!("{config:#?}"),
        ] {
            assert!(!output.contains(sentinel));
        }
    }

    /// A new secret slot is classified here: an inbound operator secret is length-checked.
    #[test]
    fn every_secret_slot_is_classified_once() {
        let (mut config, _) =
            Config::parse_with_matches_for_tests(&["catalyst", "--database-url", "postgres://x/y"])
                .unwrap();
        let slots: Vec<&str> = config.secret_slots().into_iter().map(|(n, _)| n).collect();
        for slot in &slots {
            let operator = Config::OPERATOR_SECRETS.contains(slot);
            assert!(
                operator != OTHER_SECRETS.contains(slot),
                "{slot}: list it in exactly one of OPERATOR_SECRETS and OTHER_SECRETS"
            );
        }
        for name in Config::OPERATOR_SECRETS.iter().chain(OTHER_SECRETS) {
            assert!(slots.contains(name), "{name} is a secret slot");
        }
    }

    #[test]
    fn analytics_token_file_resolves_without_exposing_the_secret() {
        const CHILD: &str = "CATALYST_TEST_ANALYTICS_FILE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let mut config = parse(&["catalyst", "--database-url", "postgres://x/y"]).unwrap();
            config.resolve_secret_files().unwrap();
            assert_eq!(
                config.social.social_analytics_api_token.as_deref(),
                Some("analytics-fixture-secret")
            );
            assert!(!format!("{config:?}").contains("analytics-fixture-secret"));
            config.social.social_analytics_api_token = Some("inline".into());
            let error = config.resolve_secret_files().unwrap_err().to_string();
            assert!(
                error.contains("ANALYTICS_API_TOKEN")
                    && error.contains("both set")
                    && !error.contains("analytics-fixture-secret")
            );
            return;
        }
        let file =
            std::env::temp_dir().join(format!("catalyst-analytics-token-{}", uuid::Uuid::new_v4()));
        std::fs::write(&file, "  analytics-fixture-secret\n").unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "config::tests::analytics_token_file_resolves_without_exposing_the_secret",
                "--nocapture",
            ])
            .env_clear()
            .env(CHILD, "1")
            .env("ANALYTICS_API_TOKEN_FILE", &file)
            .output()
            .unwrap();
        std::fs::remove_file(file).unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
    }

    #[test]
    fn every_hidden_value_is_a_secret_slot_and_every_slot_hides_its_value() {
        let (mut config, _) =
            Config::parse_with_matches_for_tests(&["catalyst", "--database-url", "postgres://x/y"])
                .unwrap();
        let slots: std::collections::BTreeSet<&'static str> =
            config.secret_slots().into_iter().map(|(n, _)| n).collect();
        let hidden: std::collections::BTreeSet<String> = std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(|| {
                #[derive(clap::Parser)]
                struct Cli {
                    #[command(flatten)]
                    config: Config,
                }
                let cmd = <Cli as clap::CommandFactory>::command();
                let mut out = std::collections::BTreeSet::new();
                for arg in cmd.get_arguments() {
                    if let Some(env) = arg.get_env() {
                        let env = env.to_string_lossy().to_string();
                        if arg.is_hide_env_values_set() {
                            out.insert(env);
                        } else {
                            out.insert(format!("visible:{env}"));
                        }
                    }
                }
                out
            })
            .unwrap()
            .join()
            .unwrap();
        for slot in &slots {
            assert!(
                hidden.contains(*slot),
                "{slot} is a secret slot whose value --help would print"
            );
        }
        for name in hidden.iter().filter(|n| !n.starts_with("visible:")) {
            assert!(
                slots.contains(name.as_str()) || name == "DATABASE_URL",
                "{name} hides its value but is no secret slot (no _FILE, not refused on argv)"
            );
        }
        for key in Config::FILE_ONLY_SECRETS {
            assert!(slots.contains(key), "{key}");
        }
    }

    #[test]
    fn the_default_price_staleness_outlasts_a_poll_cycle_and_a_short_one_warns() {
        let config = parse(&["catalyst", "--database-url", "postgres://x/y"]).unwrap();
        assert_eq!(
            (
                config.price.price_poll_interval_secs,
                config.shop.mana_price_max_staleness_secs
            ),
            (300, 900)
        );
        assert!(config.price_staleness_warning().is_none());
        let short = parse(&[
            "catalyst",
            "--database-url",
            "postgres://x/y",
            "--mana-price-max-staleness-secs",
            "300",
        ])
        .unwrap();
        let warning = short
            .price_staleness_warning()
            .expect("300 s is one poll interval");
        assert!(warning.contains("at least 420"), "{warning}");
    }

    #[test]
    fn a_signing_key_is_read_from_its_file_alone() {
        for key in Config::FILE_ONLY_SECRETS {
            let err = Config::refuse_plain_file_only_secret(key, Some("0xfeedface"), false)
                .unwrap_err()
                .to_string();
            assert!(
                err.contains(&format!("{key}_FILE")) && !err.contains("feedface"),
                "{err}"
            );
            assert!(
                Config::refuse_plain_file_only_secret(key, Some("0xfeedface"), true).is_ok(),
                "the file's value"
            );
            assert!(Config::refuse_plain_file_only_secret(key, None, false).is_ok());
        }
        assert!(Config::refuse_plain_file_only_secret("SESSION_SECRET", Some("x"), false).is_ok());
    }

    #[test]
    fn a_secret_on_the_command_line_is_refused_and_never_echoed() {
        let (mut config, matches) = Config::parse_with_matches_for_tests(&[
            "catalyst",
            "--relayer-private-key",
            "0xfeedfacefeedface",
            "--database-url",
            "postgres://x/y",
        ])
        .unwrap();
        let err = config
            .refuse_argv_secrets(&matches)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("--relayer-private-key") && err.contains("RELAYER_PRIVATE_KEY_FILE"),
            "{err}"
        );
        assert!(!err.contains("feedface"), "the value never prints: {err}");
        let (mut config, matches) = Config::parse_with_matches_for_tests(&[
            "catalyst",
            "--database-url",
            "postgres://x/y",
            "--trade-rpc-urls",
            "137=https://rpc.example/k3y",
        ])
        .unwrap();
        assert!(
            config
                .refuse_argv_secrets(&matches)
                .unwrap_err()
                .to_string()
                .contains("--trade-rpc-urls")
        );
        let name = format!(
            "CATALYST_TEST_ARGV_{}",
            uuid::Uuid::new_v4().simple().to_string().to_uppercase()
        );
        let _ = name;
        let (mut config, matches) =
            Config::parse_with_matches_for_tests(&["catalyst", "--database-url", "postgres://x/y"])
                .unwrap();
        assert!(
            config.refuse_argv_secrets(&matches).is_ok(),
            "nothing on argv: nothing to refuse (env and _FILE values pass)"
        );
    }

    #[test]
    fn mirror_defaults_are_off_with_the_old_upstreams() {
        let cli = parse(&["x", "--database-url", "postgres:///catalyst"]).unwrap();
        let c = cli;
        assert!(
            c.market_upstreams.profile_cdn_base_url.is_none()
                && c.explore.catalyrst_events_admin_token.is_none()
        );

        let cli = parse(&[
            "x",
            "--database-url",
            "postgres:///catalyst",
            "--places-mirror-upstream",
            "true",
            "--worlds-content-mirror-enabled",
            "true",
            "--worlds-content-mirror-limit",
            "3",
        ])
        .unwrap();
        assert!(
            cli.explore.places_mirror_upstream && cli.worlds_content.worlds_content_mirror_enabled
        );
    }

    #[test]
    fn social_defaults_are_the_old_binaries_values_and_writes_are_off() {
        let cli = parse(&[
            "x",
            "--database-url",
            "postgres:///catalyst",
            "--social-writes-enabled",
            "true",
            "--livekit-allow-dev-creds",
            "true",
            "--first-wear-enabled",
            "true",
        ])
        .unwrap();
        assert!(
            cli.writes.social_writes_enabled
                && cli.social.livekit_allow_dev_creds
                && cli.social.first_wear_enabled
        );
    }

    #[test]
    fn the_badge_processor_runs_only_when_enabled() {
        let off = parse(&["x", "--database-url", "postgres:///catalyst"]).unwrap();
        assert!(!off.social.badges_processor_enabled);
        let on = parse(&[
            "x",
            "--database-url",
            "postgres:///catalyst",
            "--badges-processor-enabled",
            "true",
        ])
        .unwrap();
        assert!(on.social.badges_processor_enabled);
    }

    #[test]
    fn data_plane_defaults_are_the_old_binaries_values_and_writes_are_off() {
        let cli = parse(&[
            "x",
            "--database-url",
            "postgres:///catalyst",
            "--data-writes-enabled",
            "true",
            "--marketplace-mirrors-enabled",
            "true",
            "--price-poll-enabled",
            "true",
            "--land-authz-index-enabled",
            "true",
            "--land-authz-stop-block",
            "4950000",
            "--presence-retention-days",
            "30",
            "--trade-rpc-urls",
            "137=https://rpc.example/polygon",
        ])
        .unwrap();
        let c = cli;
        assert!(
            c.writes.data_writes_enabled
                && c.marketplace.marketplace_mirrors_enabled
                && c.price.price_poll_enabled
                && c.land_authz.land_authz_index_enabled
        );
        assert_eq!(
            (
                c.land_authz.land_authz_stop_block,
                c.presence.presence_retention_days
            ),
            (Some(4_950_000), Some(30))
        );
        assert!(!c.explore.satellite_mirror_allow_private_upstream);
    }

    #[test]
    fn ops_defaults_are_the_old_binaries_values_and_writes_are_off() {
        let c = parse(&[
            "x",
            "--database-url",
            "postgres:///catalyst",
            "--ops-writes-enabled",
            "true",
            "--credits-mock-card",
            "true",
            "--ab-cdn-enabled",
            "false",
            "--admin-addresses",
            "0xAbC, 0xdef",
            "--rpc-upstream-polygon",
            "https://rpc.example/polygon",
        ])
        .unwrap();
        assert!(c.ops.ops_writes_enabled && c.shop.credits_mock_card && !c.ab_cdn.ab_cdn_enabled);
    }

    #[test]
    fn notification_artwork_uses_independent_public_bases() {
        let mut c = parse(&[
            "x",
            "--database-url",
            "postgres:///catalyst",
            "--public-url",
            "https://node.example.org/",
        ])
        .unwrap();
        c.shop.shop_base_url = "https://shop.example.org".into();
        c.social.notifications_cdn_url = " ".into();
        c.shop.shop_email_assets_url.clear();
        assert_eq!(c.stored_notification_icon_base(), "/notifications/assets");
        assert_eq!(
            c.notifications_cdn_url(),
            "https://node.example.org/notifications/assets"
        );
        assert_eq!(
            c.shop_email_assets_url(),
            "https://node.example.org/notifications/assets/email"
        );
        c.social.notifications_cdn_url = "/notifications/assets/".into();
        assert_eq!(c.stored_notification_icon_base(), "/notifications/assets");
        assert_eq!(
            c.notifications_cdn_url(),
            "https://node.example.org/notifications/assets"
        );
        c.social.notifications_cdn_url = " https://cdn.example.org/icons/ ".into();
        assert_eq!(
            c.stored_notification_icon_base(),
            "https://cdn.example.org/icons"
        );
        assert_eq!(c.notifications_cdn_url(), "https://cdn.example.org/icons");
        assert_eq!(
            c.shop_email_assets_url(),
            "https://node.example.org/notifications/assets/email"
        );
        c.shop.shop_email_assets_url = "/notifications/assets/email/".into();
        assert_eq!(
            c.shop_email_assets_url(),
            "https://node.example.org/notifications/assets/email"
        );
        c.shop.shop_email_assets_url = " https://cdn.example.org/mail/ ".into();
        assert_eq!(c.shop_email_assets_url(), "https://cdn.example.org/mail");
        c.node.public_url = None;
        c.social.notifications_cdn_url.clear();
        assert_eq!(c.stored_notification_icon_base(), "/notifications/assets");
        assert_eq!(
            c.notifications_cdn_url(),
            format!("http://{}/notifications/assets", c.node.bind_addr())
        );
    }

    /// The map URLs advertise this node's own routes unless one is
    /// configured; they named a dead loopback port and api.decentraland.org.
    /// The satellite view has no own route: the node's `/satellite/{z}/{x}/{y}`
    /// is not the `{base}/{zoom}/{x},{y}.jpg` scheme the clients ask.
    #[test]
    fn map_urls_default_to_this_nodes_own_routes() {
        let c = parse(&["x", "--database-url", "postgres:///catalyst"]).unwrap();
        let map = c.map_urls();
        assert_eq!(map.satellite_base, None);
        assert_eq!(map.parcel_view, "http://127.0.0.1:5210/api/v1/minimap.png");
        assert_eq!(
            map.estate_view,
            "http://127.0.0.1:5210/api/v1/estatemap.png"
        );
        assert_eq!(map.land_image_base, "http://127.0.0.1:5210/api");

        let c = parse(&[
            "x",
            "--database-url",
            "postgres:///catalyst",
            "--public-url",
            "https://node.example.org/",
            "--map-satellite-base-url",
            "https://tiles.example.org/latest/",
            "--land-image-base-url",
            " ",
        ])
        .unwrap();
        let map = c.map_urls();
        assert_eq!(
            map.satellite_base.as_deref(),
            Some("https://tiles.example.org/latest")
        );
        assert_eq!(
            map.parcel_view,
            "https://node.example.org/api/v1/minimap.png"
        );
        assert_eq!(map.land_image_base, "https://node.example.org/api");
    }

    /// An explicit badge asset base wins; a node holding its own badge art
    /// links it from its `/badges/assets`; any other links upstream's CDN.
    #[test]
    fn badge_assets_link_the_nodes_own_art_route_when_it_holds_the_art() {
        let resolve = |vars: &[(&str, &str)]| {
            let mut all = vec![("DATABASE_URL", "postgres:///catalyst")];
            all.extend_from_slice(vars);
            Config::parse_env_for_tests(all)
                .unwrap()
                .badges_asset_base_url()
        };
        let node = ("PUBLIC_URL", "https://node.example.org/");
        let dir = ("BADGES_ASSETS_DIR", "/shared/badge-art");
        let cdn = Config::BADGES_UPSTREAM_ASSET_BASE_URL;
        let explicit = ("BADGES_PUBLIC_ASSET_BASE_URL", "https://art.example.org/");
        assert_eq!(resolve(&[node, dir, explicit]), "https://art.example.org");
        assert_eq!(resolve(&[node, explicit]), "https://art.example.org");
        assert_eq!(
            resolve(&[node, dir]),
            "https://node.example.org/badges/assets"
        );
        assert_eq!(
            resolve(&[dir]),
            "http://127.0.0.1:5210/badges/assets",
            "no PUBLIC_URL: the bind address"
        );
        assert_eq!(
            resolve(&[node, dir, ("BADGES_PUBLIC_ASSET_BASE_URL", " ")]),
            "https://node.example.org/badges/assets",
            "a blank base is unset"
        );
        assert_eq!(resolve(&[node]), cdn);
        assert_eq!(resolve(&[]), cdn);
        assert_eq!(
            resolve(&[node, ("BADGES_ASSETS_DIR", " ")]),
            cdn,
            "a blank directory mounts no art"
        );
    }

    /// The derived base is flagged when its directory holds no art or its
    /// links would name an unset or loopback `PUBLIC_URL`; an explicit or
    /// upstream base never is.
    #[test]
    fn derived_badge_asset_base_flags_missing_art_and_loopback_links() {
        let art = std::env::temp_dir().join(format!("badge-art-{}", std::process::id()));
        let empty = art.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        std::fs::write(art.join("normal.png"), b"png").unwrap();
        let (art_dir, empty_dir) = (art.to_str().unwrap(), empty.to_str().unwrap());
        let risks = |vars: &[(&str, &str)]| {
            let mut all = vec![("DATABASE_URL", "postgres:///catalyst")];
            all.extend_from_slice(vars);
            Config::parse_env_for_tests(all)
                .unwrap()
                .badges_derived_asset_base_risks()
        };
        let node = ("PUBLIC_URL", "https://node.example.org");
        let none: Vec<&str> = Vec::new();
        assert_eq!(risks(&[node, ("BADGES_ASSETS_DIR", art_dir)]), none);
        assert_eq!(
            risks(&[node, ("BADGES_ASSETS_DIR", empty_dir)]),
            ["BADGES_ASSETS_DIR is missing or empty"]
        );
        assert_eq!(
            risks(&[node, ("BADGES_ASSETS_DIR", "/nonexistent/badge-art")]),
            ["BADGES_ASSETS_DIR is missing or empty"]
        );
        assert_eq!(
            risks(&[("BADGES_ASSETS_DIR", art_dir)]),
            ["PUBLIC_URL is unset"]
        );
        for loopback in [
            "http://localhost:5210",
            "http://127.0.0.1:5210/",
            "http://[::1]:5210",
        ] {
            assert_eq!(
                risks(&[("PUBLIC_URL", loopback), ("BADGES_ASSETS_DIR", art_dir)]),
                ["PUBLIC_URL names a loopback host"],
                "{loopback}"
            );
        }
        assert_eq!(
            risks(&[("BADGES_ASSETS_DIR", empty_dir)]),
            [
                "BADGES_ASSETS_DIR is missing or empty",
                "PUBLIC_URL is unset"
            ]
        );
        let explicit = ("BADGES_PUBLIC_ASSET_BASE_URL", "https://art.example.org");
        assert_eq!(risks(&[explicit, ("BADGES_ASSETS_DIR", empty_dir)]), none);
        assert_eq!(risks(&[]), none, "upstream's CDN");
        std::fs::remove_dir_all(&art).unwrap();
    }

    #[test]
    #[allow(
        unsafe_code,
        reason = "the test writes <NAME>_FILE into the process environment"
    )]
    fn secrets_are_hidden_from_help_and_read_from_files() {
        let help = match parse(&["x", "--help"]) {
            Err(e) => e.to_string(),
            Ok(_) => panic!("--help must not parse"),
        };
        for flag in [
            "--livekit-api-secret",
            "--segment-signing-key",
            "--moderator-token",
            "--sendgrid-api-key",
            "--turnstile-secret-key",
            "--catalyrst-builder-admin-token",
            "--catalyrst-camera-reel-admin-token",
            "--encryption-key",
            "--scene-host-authoritative-key",
            "--pulse-room-authority-key",
            "--message-router-key",
            "--market-admin-token",
            "--price-admin-token",
            "--relayer-private-key",
            "--oz-relayer-api-key",
            "--catalyrst-economy-admin-token",
            "--rpc-endpoint-polygon",
            "--trade-rpc-urls",
            "--catalyrst-credits-admin-token",
            "--credits-captcha-secret",
            "--stripe-secret-key",
            "--stripe-webhook-secret",
            "--credits-signer-key",
            "--catalyrst-rpc-admin-token",
            "--rpc-upstream-mainnet",
            "--session-secret",
            "--ab-registry-admin-token",
            "--wearable-validator-callback-secret",
        ] {
            assert!(help.contains(flag), "{flag} missing from --help");
        }
        assert!(
            !help.contains("[env: LIVEKIT_API_SECRET="),
            "secret env values must be hidden"
        );
        assert!(!help.contains("[env: NEWSLETTER_SERVICE_API_KEY="));
        assert!(
            !help.contains("[env: ENCRYPTION_KEY=")
                && !help.contains("[env: SCENE_HOST_AUTHORITATIVE_KEY=")
                && !help.contains("[env: PULSE_ROOM_AUTHORITY_KEY=")
                && !help.contains("[env: MESSAGE_ROUTER_KEY=")
        );
        for var in [
            "SEGMENT_SIGNING_KEY",
            "MARKET_ADMIN_TOKEN",
            "HISTORICAL_ADMIN_TOKEN",
            "WERT_PRIVATE_KEY",
            "WERT_PUBLICATION_FEES_PRIVATE_KEY",
            "WERT_API_KEY",
            "TRANSAK_API_KEY",
            "TRANSAK_API_SECRET",
            "TRANSAK_REFRESH_ACCESS_TOKEN_AUTH",
            "PRICE_ADMIN_TOKEN",
            "RELAYER_PRIVATE_KEY",
            "OZ_RELAYER_API_KEY",
            "CATALYRST_ECONOMY_ADMIN_TOKEN",
            "RPC_ENDPOINT_POLYGON",
            "TRADE_RPC_URLS",
            "CHAIN_LOGS_PORTAL_API_KEY",
            "CATALYRST_CREDITS_ADMIN_TOKEN",
            "CREDITS_CAPTCHA_SECRET",
            "STRIPE_SECRET_KEY",
            "STRIPE_WEBHOOK_SECRET",
            "CREDITS_SIGNER_KEY",
            "CREDITS_EXTERNAL_CALL_SIGNER_KEY",
            "CATALYRST_RPC_ADMIN_TOKEN",
            "RPC_UPSTREAM_MAINNET",
            "RPC_UPSTREAM_POLYGON",
            "SESSION_SECRET",
            "AB_REGISTRY_ADMIN_TOKEN",
            "WEARABLE_VALIDATOR_CALLBACK_SECRET",
        ] {
            assert!(
                !help.contains(&format!("[env: {var}=")),
                "{var} value must be hidden from --help"
            );
        }

        let dir = std::env::temp_dir().join(format!(
            "catalyst-config-secret-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("token");
        std::fs::write(&file, "  s3cr3t\n").unwrap();
        let mut slot = None;
        // A private name so the process environment of a parallel test cannot collide.
        let name = format!(
            "CATALYST_TEST_SECRET_{}",
            uuid::Uuid::new_v4().simple().to_string().to_uppercase()
        );
        // SAFETY: the name is unique to this test, and this crate reads the environment only through std, which locks it.
        unsafe { std::env::set_var(format!("{name}_FILE"), &file) };
        Config::read_secret_file(&name, &mut slot).unwrap();
        assert_eq!(slot.as_deref(), Some("s3cr3t"));

        let mut both = Some("inline".to_string());
        let err = Config::read_secret_file(&name, &mut both)
            .unwrap_err()
            .to_string();
        assert!(err.contains("both set"), "{err}");

        // SAFETY: as above.
        unsafe { std::env::set_var(format!("{name}_FILE"), dir.join("missing")) };
        let mut missing = None;
        let err = Config::read_secret_file(&name, &mut missing)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(&format!("{name}_FILE")) && !err.contains("s3cr3t"),
            "{err}"
        );
        // SAFETY: as above.
        unsafe { std::env::remove_var(format!("{name}_FILE")) };
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An empty RPC file fails startup instead of silently reading the
    /// network default; other secrets still read an empty file as unset.
    #[test]
    fn an_empty_rpc_file_is_refused_instead_of_defaulting() {
        let dir = std::env::temp_dir().join(format!(
            "catalyst-config-rpc-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let blank = dir.join("blank");
        std::fs::write(&blank, " \n\t").unwrap();
        for name in Config::NETWORK_DEFAULTED_SECRETS {
            let mut slot = None;
            let err = Config::read_secret_from(name, &blank, &mut slot)
                .unwrap_err()
                .to_string();
            assert!(
                err.contains(&format!("{name}_FILE")) && err.contains("empty"),
                "{err}"
            );
            assert_eq!(slot, None);
        }
        let mut other = None;
        Config::read_secret_from("SESSION_SECRET", &blank, &mut other).unwrap();
        assert_eq!(other, None);

        let filled = dir.join("filled");
        std::fs::write(&filled, "https://eth.example.org/key\n").unwrap();
        let mut slot = None;
        Config::read_secret_from("ETH_RPC_URL", &filled, &mut slot).unwrap();
        assert_eq!(slot.as_deref(), Some("https://eth.example.org/key"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
