//! The backend services the engine and the react HUD talk to, and the launch parameter that
//! points each one somewhere else. By deployment convention every service lives at
//! `{scheme}://{sub}.{base domain}{path}`; an override is a FULL base url that replaces that
//! composition for one service (a local instance, a mixed deployment) while the rest keep
//! following the domain. Resolution — override, else composition — is
//! `common::base_domain::service`; on web the HUD resolves the same way from the same table
//! (react-web lib/baseDomain.ts, from the generated `serviceTable.ts`) because it composes its
//! own urls before the engine exists. One service is not a url: pulse is an authority,
//! `host[:port]`, whose port the transport defaults per platform ([`ServiceValue`]).

use serde::{Deserialize, Serialize};
use strum_macros::EnumIter;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, EnumIter)]
pub enum Service {
    /// The realm provider: its `/main` is the realm to boot into when none is given or persisted
    RealmProvider,
    /// The catalyst peer: `/content` and `/lambdas`
    Catalyst,
    /// Worlds content server: `/world/<name>` realms
    WorldsServer,
    /// Places api: place and world metadata
    Places,
    /// Comms gatekeeper: LiveKit adapters for scenes
    CommsGatekeeper,
    /// The local-preview comms gatekeeper
    PreviewGatekeeper,
    /// Auth api the browser sign-in flow polls
    AuthApi,
    /// The sign-in web page the browser is sent to
    AuthPage,
    /// Asset-bundle generator CDN: Bevy variants, the scenes' near-LOD descriptors and far-LOD
    /// meshes
    AbgenCdn,
    /// World storage (storage delegation signing) — headless server only
    Storage,
    /// Credits server: scene Credits payments, signed with a scene's Credits delegation — headless
    /// server only
    Credits,
    /// Ethereum json-rpc websocket
    EthereumRpc,
    /// Social service websocket (friends)
    SocialRpc,
    /// Social api (http): communities
    SocialApi,
    /// OpenSea api (NftShape metadata)
    Opensea,
    /// Reels: the site's share page a camera-reel photo links to — HUD only
    Reels,
    /// Map tile api — HUD only
    MapApi,
    /// Genesis City satellite manifest and versioned JPEG tiles — HUD only
    SatelliteMaps,
    /// Camera-reel api: user, community and place photos — HUD only
    CameraReel,
    /// Events api — HUD only
    Events,
    /// Badges api — HUD only
    Badges,
    /// Notifications api — HUD only
    Notifications,
    /// Assets CDN: community thumbnails — HUD only
    AssetsCdn,
    /// Marketplace api: item listings — HUD only
    MarketplaceApi,
    /// Chat translation (a LibreTranslate) — HUD only
    Autotranslate,
    /// Curated lists: the points of interest the map marks — HUD only
    DclLists,
    /// Archipelago stats: where the connected players are, for the map — HUD only
    ArchipelagoStats,
    /// Builder api: the newsletter sign-up a new account opts into — HUD only
    BuilderApi,
    /// Feature flags: Unleash's `explorer.json`, the rollout switches the engine reads
    FeatureFlags,
    /// Pulse comms server — an authority, `host[:port]`; the port defaults per platform
    PulseServer,
}

/// What a service's value looks like — its composition and any override alike.
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ServiceValue {
    /// A full `http(s)://` base url
    Http,
    /// A full `ws(s)://` base url
    Websocket,
    /// `host` or `host:port` — no scheme or path; the consumer supplies the default port
    Authority,
}

impl Service {
    /// The deployment-convention default as `(scheme, sub, path)`; an empty sub is the apex, an
    /// empty scheme an authority service (the host alone).
    pub const fn composition(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Service::RealmProvider => ("https", "realm-provider-ea", ""),
            Service::Catalyst => ("https", "peer", ""),
            Service::WorldsServer => ("https", "worlds-content-server", ""),
            Service::Places => ("https", "places", ""),
            Service::CommsGatekeeper => ("https", "comms-gatekeeper", ""),
            Service::PreviewGatekeeper => ("https", "comms-gatekeeper-local", ""),
            Service::AuthApi => ("https", "auth-api", ""),
            Service::AuthPage => ("https", "", "/auth"),
            Service::AbgenCdn => ("https", "abgen-cdn", ""),
            Service::Storage => ("https", "storage", ""),
            Service::Credits => ("https", "credits", ""),
            Service::EthereumRpc => ("wss", "rpc", ""),
            Service::SocialRpc => ("wss", "rpc-social-service-ea", ""),
            Service::SocialApi => ("https", "social-api", ""),
            Service::Opensea => ("https", "opensea", ""),
            Service::Reels => ("https", "", "/reels"),
            Service::MapApi => ("https", "api", ""),
            Service::SatelliteMaps => ("https", "satellite-maps", ""),
            Service::CameraReel => ("https", "camera-reel-service", ""),
            Service::Events => ("https", "events", ""),
            Service::Badges => ("https", "badges", ""),
            Service::Notifications => ("https", "notifications", ""),
            Service::AssetsCdn => ("https", "assets-cdn", ""),
            Service::MarketplaceApi => ("https", "marketplace-api", ""),
            Service::Autotranslate => ("https", "autotranslate-server", ""),
            Service::DclLists => ("https", "dcl-lists", ""),
            Service::ArchipelagoStats => ("https", "archipelago-ea-stats", ""),
            Service::BuilderApi => ("https", "builder-api", ""),
            Service::FeatureFlags => ("https", "feature-flags", ""),
            Service::PulseServer => ("", "pulse-server", ""),
        }
    }

    /// The [`ServiceOverrides`] field, or for a [headless-only](Self::headless_only) service the
    /// [`HeadlessServiceOverrides`] one (= the native flag in kebab-case, the web param in
    /// camelCase), that overrides it.
    pub const fn field(self) -> &'static str {
        match self {
            Service::RealmProvider => "realm_provider",
            Service::Catalyst => "catalyst",
            Service::WorldsServer => "worlds_server",
            Service::Places => "places",
            Service::CommsGatekeeper => "comms_gatekeeper",
            Service::PreviewGatekeeper => "preview_gatekeeper",
            Service::AuthApi => "auth_api",
            Service::AuthPage => "auth_page",
            Service::AbgenCdn => "abgen_cdn",
            Service::Storage => "storage",
            Service::Credits => "credits",
            Service::EthereumRpc => "ethereum_rpc",
            Service::SocialRpc => "social_rpc",
            Service::SocialApi => "social_api",
            Service::Opensea => "opensea",
            Service::Reels => "reels",
            Service::MapApi => "map_api",
            Service::SatelliteMaps => "satellite_maps",
            Service::CameraReel => "camera_reel",
            Service::Events => "events",
            Service::Badges => "badges",
            Service::Notifications => "notifications",
            Service::AssetsCdn => "assets_cdn",
            Service::MarketplaceApi => "marketplace_api",
            Service::Autotranslate => "autotranslate",
            Service::DclLists => "dcl_lists",
            Service::ArchipelagoStats => "archipelago_stats",
            Service::BuilderApi => "builder_api",
            Service::FeatureFlags => "feature_flags",
            Service::PulseServer => "pulse_server",
        }
    }

    /// Every service, in declaration order.
    pub fn all() -> impl Iterator<Item = Service> {
        use strum::IntoEnumIterator;
        Service::iter()
    }

    /// Whether only the headless server uses the service: the storage and Credits delegations
    /// it signs with are handed to an orchestrated server alone. Its override is a flag of the
    /// headless binary only ([`HeadlessServiceOverrides`]).
    pub const fn headless_only(self) -> bool {
        matches!(self, Service::Storage | Service::Credits)
    }

    /// Whether the web build can point the service elsewhere. The web page signs in at its own
    /// origin's `/auth` and hands the engine the identity, so the browser sign-in services are
    /// not the wasm's to redirect: they have no web param and no row in the HUD's table.
    /// Nor have the headless-only services.
    pub const fn has_web_param(self) -> bool {
        !matches!(self, Service::AuthApi | Service::AuthPage) && !self.headless_only()
    }

    pub fn flag(self) -> String {
        format!("--{}", self.field().replace('_', "-"))
    }

    pub fn param(self) -> String {
        crate::web_params::camel_case(self.field())
    }

    pub fn value(self) -> ServiceValue {
        match self.composition().0 {
            "" => ServiceValue::Authority,
            "wss" => ServiceValue::Websocket,
            _ => ServiceValue::Http,
        }
    }

    /// The path segment under a gateway base url for this service (empty = the base itself), or
    /// None when the service is not routed through a gateway. An HTTP API takes its host label,
    /// except under a direct origin: the root for the peer, `comms-gatekeeper` for preview and
    /// `social-api` for community thumbnails.
    pub fn gateway_segment(self, virtual_host: bool) -> Option<&'static str> {
        match self {
            Service::Catalyst if !virtual_host => Some(""),
            Service::PreviewGatekeeper if !virtual_host => Some("comms-gatekeeper"),
            Service::AssetsCdn if !virtual_host => Some("social-api"),
            // Site links and the storage and Credits delegations: not routed. A delegated request
            // is signed over the service's own path.
            Service::AuthPage | Service::Reels | Service::Storage | Service::Credits => None,
            // abgen's CDN: not routed.
            Service::AbgenCdn => None,
            service if service.value() == ServiceValue::Http => Some(service.composition().1),
            _ => None,
        }
    }
}

use crate::launch_options::help_heading::SERVICES as HELP_HEADING;

/// One full base url per service (pulse: `host[:port]`), each replacing that service's
/// base-domain composition. A value is taken verbatim with paths appended, so it carries its own
/// scheme and port and no trailing slash (`http://localhost:3000`).
#[derive(clap::Args, Deserialize, Serialize, Default, Clone, PartialEq, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct ServiceOverrides {
    /// Realm provider (the realm list, and `/main` is the default realm); absent =
    /// `https://realm-provider-ea.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub realm_provider: Option<String>,

    /// Catalyst peer (`/content`, `/lambdas`); absent = `https://peer.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub catalyst: Option<String>,

    /// Worlds content server; absent = `https://worlds-content-server.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub worlds_server: Option<String>,

    /// Places api; absent = `https://places.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub places: Option<String>,

    /// Comms gatekeeper; absent = `https://comms-gatekeeper.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub comms_gatekeeper: Option<String>,

    /// Local-preview comms gatekeeper; absent = `https://comms-gatekeeper-local.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub preview_gatekeeper: Option<String>,

    /// Auth api the sign-in flow polls (native only); absent = `https://auth-api.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub auth_api: Option<String>,

    /// Sign-in page the browser opens (native only); absent = `https://<base>/auth`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub auth_page: Option<String>,

    /// Asset-bundle generator CDN (Bevy variants, the scenes' near-LOD descriptors and far-LOD
    /// meshes); absent = `https://abgen-cdn.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub abgen_cdn: Option<String>,

    /// Ethereum json-rpc websocket; absent = `wss://rpc.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub ethereum_rpc: Option<String>,

    /// Social service websocket; absent = `wss://rpc-social-service-ea.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub social_rpc: Option<String>,

    /// Social api (communities); absent = `https://social-api.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub social_api: Option<String>,

    /// OpenSea api; absent = `https://opensea.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub opensea: Option<String>,

    /// Share page a camera-reel photo links to, used by the HUD; absent = `https://<base>/reels`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub reels: Option<String>,

    /// Map tile api, used by the HUD; absent = `https://api.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub map_api: Option<String>,

    /// Genesis City satellite map; absent = `https://satellite-maps.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub satellite_maps: Option<String>,

    /// Camera-reel api, used by the HUD; absent = `https://camera-reel-service.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub camera_reel: Option<String>,

    /// Events api, used by the HUD; absent = `https://events.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub events: Option<String>,

    /// Badges api, used by the HUD; absent = `https://badges.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub badges: Option<String>,

    /// Notifications api, used by the HUD; absent = `https://notifications.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub notifications: Option<String>,

    /// Assets CDN (community thumbnails), used by the HUD; absent = `https://assets-cdn.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub assets_cdn: Option<String>,

    /// Marketplace api, used by the HUD; absent = `https://marketplace-api.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub marketplace_api: Option<String>,

    /// Chat translation, used by the HUD; absent = `https://autotranslate-server.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub autotranslate: Option<String>,

    /// Curated lists (points of interest), used by the HUD; absent = `https://dcl-lists.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub dcl_lists: Option<String>,

    /// Archipelago stats (connected players), used by the HUD; absent =
    /// `https://archipelago-ea-stats.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub archipelago_stats: Option<String>,

    /// Builder api (the newsletter sign-up), used by the HUD; absent = `https://builder-api.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub builder_api: Option<String>,

    /// Feature flags (the engine reads `/explorer.json`); absent = `https://feature-flags.<base>`
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub feature_flags: Option<String>,

    /// Pulse comms server, `host` or `host:port` (no port = the platform's: 7777 ENet on native,
    /// 7743 WebTransport on web); absent = `pulse-server.<base>`
    #[arg(long, value_name = "host[:port]", help_heading = HELP_HEADING)]
    pub pulse_server: Option<String>,
}

impl ServiceOverrides {
    pub fn get(&self, service: Service) -> Option<&str> {
        match service {
            Service::RealmProvider => &self.realm_provider,
            Service::Catalyst => &self.catalyst,
            Service::WorldsServer => &self.worlds_server,
            Service::Places => &self.places,
            Service::CommsGatekeeper => &self.comms_gatekeeper,
            Service::PreviewGatekeeper => &self.preview_gatekeeper,
            Service::AuthApi => &self.auth_api,
            Service::AuthPage => &self.auth_page,
            Service::AbgenCdn => &self.abgen_cdn,
            // headless only: `HeadlessServiceOverrides`
            Service::Storage | Service::Credits => return None,
            Service::EthereumRpc => &self.ethereum_rpc,
            Service::SocialRpc => &self.social_rpc,
            Service::SocialApi => &self.social_api,
            Service::Opensea => &self.opensea,
            Service::Reels => &self.reels,
            Service::MapApi => &self.map_api,
            Service::SatelliteMaps => &self.satellite_maps,
            Service::CameraReel => &self.camera_reel,
            Service::Events => &self.events,
            Service::Badges => &self.badges,
            Service::Notifications => &self.notifications,
            Service::AssetsCdn => &self.assets_cdn,
            Service::MarketplaceApi => &self.marketplace_api,
            Service::Autotranslate => &self.autotranslate,
            Service::DclLists => &self.dcl_lists,
            Service::ArchipelagoStats => &self.archipelago_stats,
            Service::BuilderApi => &self.builder_api,
            Service::FeatureFlags => &self.feature_flags,
            Service::PulseServer => &self.pulse_server,
        }
        .as_deref()
        .filter(|url| !url.is_empty())
    }

    /// The overrides that were given.
    pub fn iter(&self) -> impl Iterator<Item = (Service, &str)> {
        Service::all().filter_map(|service| self.get(service).map(|url| (service, url)))
    }
}

/// The overrides of the [headless-only](Service::headless_only) services, as
/// [`ServiceOverrides`]: flags of the headless binary alone, so the rendering clients refuse them.
#[derive(clap::Args, Default, Debug)]
pub struct HeadlessServiceOverrides {
    /// World storage; absent = `https://storage.<base>`. https, or an in-cluster service over
    /// http (`http://<name>.<namespace>.svc.cluster.local[:port]`); a server refuses its scenes'
    /// storage requests otherwise
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub storage: Option<String>,

    /// Credits server, which a headless server asks to pay scene Credits; absent =
    /// `https://credits.<base>`. https only: a request carrying the Credits claim never goes out in
    /// cleartext
    #[arg(long, value_name = "url", help_heading = HELP_HEADING)]
    pub credits: Option<String>,
}

impl HeadlessServiceOverrides {
    fn get(&self, service: Service) -> Option<&str> {
        match service {
            Service::Storage => &self.storage,
            Service::Credits => &self.credits,
            _ => return None,
        }
        .as_deref()
        .filter(|url| !url.is_empty())
    }

    /// The overrides that were given.
    pub fn iter(&self) -> impl Iterator<Item = (Service, &str)> {
        Service::all().filter_map(|service| self.get(service).map(|url| (service, url)))
    }
}

/// A row of the service table exported to the react HUD: which web param overrides the service
/// and how its default composes, so the HUD resolves the urls it needs exactly as the engine does.
/// Only the services with a web param ([`Service::has_web_param`]).
#[derive(Serialize, Clone, PartialEq, Eq, Debug, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ServiceDef {
    /// The web param (and `ServiceOverrides` field in camelCase)
    pub name: String,
    pub value: ServiceValue,
    /// Empty for an authority service
    pub scheme: String,
    /// Empty = the apex domain
    pub sub: String,
    pub path: String,
    /// Its segment under a `gateway.` virtual host; null = not through a gateway
    pub gateway_virtual_host: Option<String>,
    /// Its segment under a gateway's direct origin; null = not through a gateway
    pub gateway_direct: Option<String>,
}

pub fn service_table() -> Vec<ServiceDef> {
    Service::all()
        .filter(|service| service.has_web_param())
        .map(|service| {
            let (scheme, sub, path) = service.composition();
            ServiceDef {
                name: service.param(),
                value: service.value(),
                scheme: scheme.to_owned(),
                sub: sub.to_owned(),
                path: path.to_owned(),
                gateway_virtual_host: service.gateway_segment(true).map(str::to_owned),
                gateway_direct: service.gateway_segment(false).map(str::to_owned),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Writes the service table next to the ts-rs types (`TS_RS_EXPORT_DIR`, set by
    /// scripts/gen-ts-bindings.sh — a no-op under a plain `cargo test`).
    #[test]
    fn export_service_table() {
        let Ok(dir) = std::env::var("TS_RS_EXPORT_DIR") else {
            return;
        };
        let json = serde_json::to_string_pretty(&service_table()).unwrap();
        let ts = format!(
            "// GENERATED by scripts/gen-ts-bindings.sh from crates/system_api_types/src/services.rs — do not edit.\n\
             import type {{ ServiceDef }} from './ServiceDef'\n\n\
             export const SERVICES: ServiceDef[] = {json}\n"
        );
        std::fs::write(std::path::Path::new(&dir).join("serviceTable.ts"), ts).unwrap();
    }

    fn flags<T: clap::Args>() -> BTreeSet<String> {
        T::augment_args(clap::Command::new("x"))
            .get_arguments()
            .map(|a| a.get_id().as_str().to_owned())
            .collect()
    }

    /// Every variant's field is a real flag of its struct, and every flag is some variant's: the
    /// headless-only services' of `HeadlessServiceOverrides`, the rest of `ServiceOverrides`.
    #[test]
    fn fields_match_the_variants() {
        let fields = |headless: bool| -> BTreeSet<_> {
            Service::all()
                .filter(|s| s.headless_only() == headless)
                .map(|s| s.field().to_owned())
                .collect()
        };
        assert_eq!(flags::<ServiceOverrides>(), fields(false));
        assert_eq!(flags::<HeadlessServiceOverrides>(), fields(true));
        let overrides = ServiceOverrides {
            catalyst: Some("http://localhost:3000".into()),
            reels: Some(String::new()),
            ..Default::default()
        };
        assert_eq!(
            overrides.iter().collect::<Vec<_>>(),
            vec![(Service::Catalyst, "http://localhost:3000")]
        );
        assert_eq!(Service::WorldsServer.flag(), "--worlds-server");
        assert_eq!(Service::WorldsServer.param(), "worldsServer");
        assert_eq!(Service::Catalyst.value(), ServiceValue::Http);
        assert_eq!(Service::SocialRpc.value(), ServiceValue::Websocket);
        assert_eq!(Service::PulseServer.value(), ServiceValue::Authority);
        let headless = HeadlessServiceOverrides {
            credits: Some("https://credits.example".into()),
            storage: Some(String::new()),
        };
        assert_eq!(
            headless.iter().collect::<Vec<_>>(),
            vec![(Service::Credits, "https://credits.example")]
        );
    }

    /// Each headless-only service's flag reaches `get`, whose catch-all arm would drop a new
    /// service it does not list.
    #[test]
    fn headless_overrides_answer_every_headless_service() {
        let headless: Vec<_> = Service::all().filter(|s| s.headless_only()).collect();
        let url = |s: Service| format!("https://{}.example", s.field());
        let argv = std::iter::once("x".to_owned())
            .chain(headless.iter().flat_map(|&s| [s.flag(), url(s)]));
        let matches =
            <HeadlessServiceOverrides as clap::Args>::augment_args(clap::Command::new("x"))
                .try_get_matches_from(argv)
                .unwrap();
        let overrides =
            <HeadlessServiceOverrides as clap::FromArgMatches>::from_arg_matches(&matches).unwrap();
        for s in headless {
            assert_eq!(overrides.get(s), Some(url(s).as_str()));
        }
    }

    /// The sign-in services are native flags only and the headless-only services headless flags
    /// only: no row in the HUD's table.
    #[test]
    fn auth_and_headless_services_have_no_web_side() {
        let table: BTreeSet<_> = service_table().into_iter().map(|d| d.name).collect();
        assert!(!table.contains("authApi") && !table.contains("authPage"));
        assert!(!table.contains("storage") && !table.contains("credits"));
        assert!(table.contains("catalyst"));
    }
}
