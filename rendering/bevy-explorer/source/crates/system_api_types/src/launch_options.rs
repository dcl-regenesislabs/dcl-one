//! The launch parameters, defined ONCE, here. Natively each field is a `--flag` (clap; the doc
//! comment is its `--help` text), on web the same field is a key of the `engine_run` options
//! object (serde, camelCase) and an entry-url query param. The web param table (`web_params`)
//! is derived from these structs' clap metadata plus a per-field delivery annotation, and the
//! host page is generated from that table — so a parameter is declared here and nowhere else.
//!
//! Three structs, by which binaries take them:
//! - [`LaunchOptions`]: every binary — native, web and headless flatten it in
//! - [`ClientOptions`]: the rendering clients only (native and web); headless never sees them,
//!   so they are unknown flags there
//! - [`HeadlessServiceOverrides`](crate::services::HeadlessServiceOverrides): the native headless
//!   binary only, so the rendering clients refuse them; no web param
//!
//! What each one DOES is `src/launch.rs` in the root crate (`apply` / `apply_client`). Field
//! names are the web names, and the native flags are the same names in kebab-case. Everything is
//! optional: absent = the engine's default. Native-only flags live on `DecentralandArguments`
//! (src/lib.rs).

use serde::{Deserialize, Serialize};

use crate::services::ServiceOverrides;

/// The `--help` sections, shared so every binary spells them alike. Given per flag rather than
/// per struct: clap_derive doesn't restore the parent's heading after a flatten, so a struct-level
/// one would capture every flag a binary declares after the flattened struct. Unheaded flags are
/// the destination: realm, position, preview, base domain. Groups print in the order their first
/// flag is declared, flags within a group in declaration order — so field order IS the help order.
pub mod help_heading {
    pub const SYSTEM_SCENES: &str = "System scenes";
    pub const SETTINGS: &str = "Settings overrides (this run only; use settings for persistence)";
    pub const DEBUG: &str = "Debug";
    pub const HOST: &str = "Set by the embedding host";
    pub const SERVICES: &str = "Service endpoints";
    pub const HEADLESS: &str = "Headless runner";
    /// A loopback JSON-RPC server that runs console commands, for agents and tests: off unless a
    /// token is given. Native only, so no web param.
    pub const AUTOMATION: &str = "Automation";
}
use help_heading::*;

#[derive(clap::Args, Deserialize, Serialize, Default, Clone, PartialEq, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct LaunchOptions {
    /// Realm to boot into; absent = the persisted home realm or default realm
    #[arg(long, value_name = "url")]
    pub realm: Option<String>,

    /// Spawn parcel as `x,y`; absent = the home parcel, or the realm's spawn point
    #[arg(long, value_name = "x,y", allow_hyphen_values = true)]
    pub position: Option<String>,

    /// Scene preview mode: hot-reloading, no failed-asset backoff, plain-http fetches allowed,
    /// realm fixed.
    #[arg(long)]
    pub preview: bool,

    /// The base domain for all services (comms, profiles, etc); absent = the hosting origin (on
    /// web), or decentraland.org
    #[arg(long, value_name = "domain")]
    pub base_domain: Option<String>,

    /// Log the frame rate to the console
    #[arg(long, value_name = "true|false", help_heading = SETTINGS)]
    pub log_fps: Option<bool>,

    /// `;`-separated portable/startup scene sources; absent = the movement scene shipped with the
    /// build (named by the host page on web, `assets/movement-scene` natively), else
    /// `movecontroller.dcl.eth` (DEFAULT_PORTABLES)
    #[arg(long, value_name = "a;b", help_heading = SYSTEM_SCENES)]
    pub portables: Option<String>,

    /// The portables the build ships ([`BUNDLED_PORTABLES_HELP`]). No command line sets them
    /// (`skip`): natively they are the movement scene's export beside the binary, and only the web
    /// param table, which a host page reads, lists them.
    #[arg(skip)]
    pub bundled_portables: Option<String>,

    /// Whether the link chose a service that resolves the engine's own worlds
    /// ([`LINK_SERVICES_HELP`]). No command line sets it (`skip`): natively every option is the
    /// command line's, so the binary sets it from them ([`names_world_services`]).
    ///
    /// [`names_world_services`]: Self::names_world_services
    #[arg(skip)]
    pub link_services: bool,

    /// Override the content server only (normally a function of the realm)
    #[arg(long, value_name = "url", help_heading = DEBUG)]
    pub content_server: Option<String>,

    /// Route first-party HTTP APIs through this gateway base url (a `gateway.` host: service
    /// aliases and forwarded signing paths; any other host: direct paths); explicit service urls
    /// win. Pulse, the social and Ethereum RPC sockets, storage, abgen's CDN and the auth and
    /// reels pages keep the base domain's hosts unless their own service option names them
    /// (natively, Pulse also reads `PULSE_SERVER`)
    #[arg(long, value_name = "url", help_heading = SERVICES)]
    pub gateway: Option<String>,

    /// Per-service url overrides (`services.rs`): flags natively, keys of the `engine_run`
    /// object on web (the page resolves the same overrides for its own fetches first).
    #[serde(flatten)]
    #[command(flatten)]
    pub services: ServiceOverrides,
}

/// The web param doc of [`LaunchOptions::bundled_portables`], which no command line takes.
pub const BUNDLED_PORTABLES_HELP: &str = concat!(
    "The portables the build ships, run when `portables` is absent. Set by the host page, never ",
    "by a link or a command line; natively, the movement scene's export beside the binary. They ",
    "and the default set are the engine's own, whichever list names them: unlisted, unstoppable ",
    "and never paused by a scene"
);

/// The web param doc of [`LaunchOptions::link_services`], which no command line takes.
pub const LINK_SERVICES_HELP: &str = concat!(
    "Set by the host page when the link chose a service that resolves the engine's own worlds, ",
    "the default portables' and the ones the global portables flag lists: the base domain, the ",
    "gateway, the worlds server or the feature flags service. The engine then pins none of those ",
    "worlds: they run as the player's portables, listed and stoppable"
);

/// The warning at start when [`LaunchOptions::leaves_out_movement_scene`].
pub const MOVEMENT_SCENE_LEFT_OUT: &str = "the launch portables leave out the movement scene: the player walks only if one of them drives the movement";

impl LaunchOptions {
    /// The options a host page passes that no command line takes (`#[arg(skip)]`), as the args
    /// the web param table reads them from.
    pub(crate) fn host_only_args() -> [clap::Arg; 2] {
        [
            clap::Arg::new("bundled_portables")
                .long("bundled-portables")
                .value_name("a;b")
                .action(clap::ArgAction::Set)
                .value_parser(clap::value_parser!(String))
                .help_heading(SYSTEM_SCENES)
                .help(BUNDLED_PORTABLES_HELP),
            clap::Arg::new("link_services")
                .long("link-services")
                .action(clap::ArgAction::SetTrue)
                .help_heading(SYSTEM_SCENES)
                .help(LINK_SERVICES_HELP),
        ]
    }

    /// Whether these options name a service that resolves the engine's own worlds: a base
    /// domain, a gateway, the worlds server or the feature flags service. Natively all of them
    /// come from the command line or a place link, so they are the link's
    /// ([`link_services`](Self::link_services)); a web page passes its own services too, and says
    /// which are the link's.
    pub fn names_world_services(&self) -> bool {
        self.base_domain.is_some()
            || self.gateway.is_some()
            || self.services.worlds_server.is_some()
            || self.services.feature_flags.is_some()
    }

    /// The startup portable sources: `portables`, else `bundled_portables`, else
    /// [`DEFAULT_PORTABLES`]. An empty one (`?portables=`, `a;;b`) names no scene.
    ///
    /// [`DEFAULT_PORTABLES`]: crate::web_params::DEFAULT_PORTABLES
    pub fn portable_sources(&self) -> impl Iterator<Item = &str> {
        self.portables
            .as_deref()
            .or(self.bundled_portables.as_deref())
            .unwrap_or(crate::web_params::DEFAULT_PORTABLES)
            .split(';')
            .filter(|source| !source.is_empty())
    }

    /// The [`portable_sources`](Self::portable_sources), each with whether it is the engine's own:
    /// one of the set the build ships (`bundled_portables`) or of the default set
    /// ([`DEFAULT_PORTABLES`]), whichever list names it. Only its own are pinned, out of the
    /// player's list, never stopped and never paused by a scene; a link that lists the movement
    /// scene beside another portable keeps it pinned. Any other source is the player's, whatever
    /// its realm is called. The default set's worlds resolve on the worlds server, so they are the
    /// player's too when the link chose the services ([`link_services`](Self::link_services)).
    ///
    /// [`DEFAULT_PORTABLES`]: crate::web_params::DEFAULT_PORTABLES
    pub fn startup_portable_sources(&self) -> impl Iterator<Item = (&str, bool)> {
        let own = self
            .bundled_portables
            .as_deref()
            .into_iter()
            .chain((!self.link_services).then_some(crate::web_params::DEFAULT_PORTABLES))
            .flat_map(|set| set.split(';'))
            .filter(|source| !source.is_empty())
            .map(without_trailing_separators)
            .collect::<Vec<_>>();
        self.portable_sources()
            .map(move |source| (source, own.contains(&without_trailing_separators(source))))
    }

    /// Whether an explicit `portables` leaves out the movement scene, so the player walks only if
    /// one of the given portables drives it. The movement scene is a world of the default set
    /// ([`DEFAULT_PORTABLES`]), by name or by its url on a worlds server, or a static export of it,
    /// the realm [`MOVEMENT_SCENE_REALM`] that the web pages and the desktop binary ship. A scene's
    /// own server (`sdk-commands start`) is not told apart by its address.
    ///
    /// [`DEFAULT_PORTABLES`]: crate::web_params::DEFAULT_PORTABLES
    /// [`MOVEMENT_SCENE_REALM`]: crate::web_params::MOVEMENT_SCENE_REALM
    pub fn leaves_out_movement_scene(&self) -> bool {
        if self.portables.is_none() {
            return false;
        }
        let is_movement_scene = |source: &str| {
            // a url's query and fragment are not its name; a Windows path may hold a `?`
            let path = if source.contains("://") {
                source.split(['?', '#']).next().unwrap_or(source)
            } else {
                source
            };
            let name = without_trailing_separators(path)
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(path);
            name == crate::web_params::MOVEMENT_SCENE_REALM
                || crate::web_params::DEFAULT_PORTABLES
                    .split(';')
                    .any(|default| name == default)
        };
        !self.portable_sources().any(is_movement_scene)
    }
}

/// A portable source without the `/` or `\` that ends a directory or a url's path, so one realm
/// compares alike however it is spelt.
fn without_trailing_separators(source: &str) -> &str {
    source.trim_end_matches(['/', '\\'])
}

/// The options only a rendering client (native, web) has a use for.
#[derive(clap::Args, Deserialize, Serialize, Default, Clone, PartialEq, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct ClientOptions {
    /// Super-user ui scene source, or `none` for no ui scene. The engine trusts it completely.
    /// Absent = the default bridge scene for the react HUD; any explicit value opts out of the
    /// HUD
    #[arg(long, value_name = "scene|none", help_heading = SYSTEM_SCENES)]
    pub system_scene: Option<String>,

    /// Cap per-frame gpu uploads; absent = the saved setting (10 MB by default), 0 = unlimited
    #[arg(long, value_name = "bytes", help_heading = SETTINGS)]
    pub gpu_bytes_per_frame: Option<usize>,

    /// Compute task-pool threads (on web, the workers the page spawns for it); absent = from the
    /// core count
    #[arg(long, value_name = "n", help_heading = SETTINGS)]
    pub compute_threads: Option<usize>,

    /// Base url of the imposter store; absent = the default store. The realm-keyed path under
    /// it is the same as the default store's
    #[arg(long, value_name = "url", help_heading = SERVICES)]
    pub imposter_source: Option<String>,

    /// Base url of an abgen Bevy variants service (prototype); absent = the config's, else the
    /// asset-bundle generator's CDN (`https://abgen-cdn.<base>`); `off` = off. Textures and
    /// models of scenes, wearables and emotes it has GPU-ready variants of load as those
    /// variants, trusted by their path from this service and rejected only when they fail to
    /// decode; anything else, or any failure, loads the original
    #[arg(long = "bevy-variants-url", value_name = "url", help_heading = SERVICES)]
    pub bevy_variants: Option<String>,

    /// Benchmark run, unattended: sign in as the local guest (an account of its own, made once
    /// and kept with this install, so its address never changes; a stored account is never used
    /// or replaced), wait until in world, stand at spawn for 90 s of real time while the CSV
    /// records, then quit. With no CSV destination it quits on arriving in world (the warm-up).
    /// For decentraland/performance-testing; `common::autopilot` has the details
    #[arg(long, help_heading = DEBUG)]
    pub autopilot: bool,

    /// Benchmark walk-in (`autopilot` with a CSV): once measuring starts, walk from where the run
    /// arrived to the centre of this parcel at 6 m/s, then stand there; the scenes on the way
    /// load during play, with no loading screen. Without it the run stands at spawn
    #[arg(
        long,
        value_name = "x,y",
        allow_hyphen_values = true,
        help_heading = DEBUG
    )]
    pub autopilot_walk_to: Option<String>,

    /// Benchmark crowd (`autopilot` with a CSV): once measuring starts, spawn this many demo
    /// avatars (1 to 1024), the same looks every run, in a grid in front of where the player faces,
    /// with the Max Avatars cap lifted for the session, so every avatar in the realm is shown; the
    /// measured time includes building them
    #[arg(long, value_name = "n", value_parser = parse_crowd, help_heading = DEBUG)]
    pub autopilot_avatars: Option<usize>,

    /// Embedded in a scene editor (creator hub). Set by editor front-ends.
    #[arg(long, help_heading = HOST)]
    pub editor: bool,

    /// Load no realm scenes and join no realm comms (Pulse still connects) until the first
    /// successful realm change request. For a lobby shown before entering the world. Set by the
    /// host page.
    #[arg(long, help_heading = HOST)]
    pub hold_world: bool,

    /// The host page's analytics session id (one per page load), so engine and page events
    /// share a session; absent = the engine mints one
    #[arg(long, value_name = "uuid", help_heading = HOST)]
    pub session_id: Option<String>,

    /// The landing page's Segment anonymous id, stamped on every analytics event so the
    /// warehouse joins this session to the web visit it came from
    #[arg(long, value_name = "uuid", help_heading = HOST)]
    pub campaign_anon_user_id: Option<String>,

    /// Override the remote feature flags, a comma list: `name` forces a flag on, `name:variant`
    /// on with that variant, `-name` off; `-*` ignores the service entirely (nothing is fetched
    /// and every flag not forced on is off). Names the client does not read are dropped. A link
    /// may set it: a flag only hides or shows a feature, never a permission
    #[arg(long, value_name = "list", help_heading = DEBUG)]
    pub ff: Option<String>,

    /// A `decentraland://` link as the scheme handler or the launcher passes it: `realm`,
    /// `position` and `dclenv` fill the matching launch options (main.rs)
    #[arg(hide = true, value_name = "decentraland://…")]
    #[serde(skip)]
    pub deep_link: Option<String>,
}

/// The most demo avatars `--autopilot-avatars` spawns, and the ceiling of the avatar crate's demo
/// population (`MAX_DEMOS`): enough to find where frame time breaks down, well past the Max
/// Avatars setting's range (1 to 100).
pub const AUTOPILOT_MAX_AVATARS: usize = 1024;

/// A crowd of 1 to [`AUTOPILOT_MAX_AVATARS`] avatars.
pub fn crowd(count: usize) -> Result<usize, String> {
    if (1..=AUTOPILOT_MAX_AVATARS).contains(&count) {
        Ok(count)
    } else {
        Err(format!(
            "expected 1 to {AUTOPILOT_MAX_AVATARS} avatars, got {count}"
        ))
    }
}

/// `--autopilot-avatars`'s check: a [`crowd`].
fn parse_crowd(value: &str) -> Result<usize, String> {
    value
        .parse::<usize>()
        .map_err(|_| format!("expected a number of avatars, got '{value}'"))
        .and_then(crowd)
}

/// The web page's `engine_run` options: both structs as ONE flat object, which is also what the
/// engine echoes back for the url sync.
#[derive(Deserialize, Serialize, Default, Clone, PartialEq, Debug)]
pub struct EngineRunOptions {
    #[serde(flatten)]
    pub launch: LaunchOptions,
    #[serde(flatten)]
    pub client: ClientOptions,
}

impl EngineRunOptions {
    /// From the web page's options object serialised as JSON. `JSON.stringify` drops
    /// `undefined`-valued keys, which is what makes them "absent"; an unknown key fails the
    /// launch so a misspelt one can never silently fall through to a default. (Checked by hand
    /// against the web param table: serde's `flatten` and `deny_unknown_fields` are exclusive.)
    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        use serde::de::Error;
        let value: serde_json::Value = serde_json::from_str(json)?;
        let Some(object) = value.as_object() else {
            return Err(Error::custom("expected an object"));
        };
        let known: Vec<String> = crate::web_params::web_params()
            .into_iter()
            .map(|p| p.name)
            .collect();
        if let Some(key) = object.keys().find(|key| !known.contains(key)) {
            return Err(Error::custom(format!(
                "unknown field `{key}`, expected one of {}",
                known.join(", ")
            )));
        }
        serde_json::from_value(value)
    }

    /// The web page's options object as JSON ([`from_json`](Self::from_json)), with its empty
    /// strings absent ([`without_empty_strings`](Self::without_empty_strings)).
    pub fn from_page(json: &str) -> Result<Self, serde_json::Error> {
        Self::from_json(json).map(Self::without_empty_strings)
    }

    /// An empty string is "absent" too — the web page may pass `''` for an unset field. Not an
    /// empty `portables` (`?portables=`), which names no scene, as an empty `--portables` does.
    pub fn without_empty_strings(mut self) -> Self {
        for value in [
            &mut self.launch.realm,
            &mut self.launch.position,
            &mut self.launch.content_server,
            &mut self.launch.base_domain,
            &mut self.launch.gateway,
            &mut self.launch.bundled_portables,
            &mut self.client.system_scene,
            &mut self.client.autopilot_walk_to,
            &mut self.client.imposter_source,
            &mut self.client.bevy_variants,
            &mut self.client.session_id,
            &mut self.client.campaign_anon_user_id,
            &mut self.client.ff,
        ] {
            if value.as_deref() == Some("") {
                *value = None;
            }
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        launch: LaunchOptions,
        #[command(flatten)]
        client: ClientOptions,
    }

    #[test]
    fn only_an_explicit_portable_set_without_the_movement_scene_leaves_it_out() {
        use crate::web_params::DEFAULT_PORTABLES;

        let leaves_out = |portables: Option<&str>| {
            LaunchOptions {
                portables: portables.map(str::to_owned),
                ..Default::default()
            }
            .leaves_out_movement_scene()
        };
        assert!(!leaves_out(None));
        assert!(!leaves_out(Some(DEFAULT_PORTABLES)));
        assert!(!leaves_out(Some(&format!(
            "other.dcl.eth;{DEFAULT_PORTABLES}"
        ))));
        // the scene a web page or the desktop binary ships
        assert!(!leaves_out(Some(
            "https://cdn.example/web/1.0.0/movement-scene/static/MovementScene"
        )));
        assert!(!leaves_out(Some(
            "http://localhost:5212/play/movement-scene/static/MovementScene/"
        )));
        assert!(!leaves_out(Some(
            r"C:\Program Files\Decentraland\assets\movement-scene\MovementScene"
        )));
        assert!(!leaves_out(Some(r".\assets/movement-scene/MovementScene")));
        assert!(!leaves_out(Some(
            "other.dcl.eth;./assets/movement-scene/MovementScene"
        )));
        assert!(!leaves_out(Some(
            "https://cdn.example/movement-scene/static/MovementScene?v=1#top"
        )));
        // the default world by its url on a worlds server
        assert!(!leaves_out(Some(&format!(
            "https://worlds.example/world/{DEFAULT_PORTABLES}"
        ))));
        assert!(!leaves_out(Some(&format!(
            "http://127.0.0.1:8000/world/{DEFAULT_PORTABLES}/"
        ))));
        // a user's set without it
        assert!(leaves_out(Some("other.dcl.eth")));
        assert!(leaves_out(Some(
            "https://cdn.example/web/1.0.0/bridge-scene/static/BevyExplorerUI"
        )));
        assert!(leaves_out(Some("https://cdn.example/MovementScene/other")));
        assert!(leaves_out(Some("")));
    }

    /// The set the build ships runs unless a link or a flag names its own. Whatever list names
    /// them, the engine's own scenes, the shipped set and the default set, are pinned: a link that
    /// adds a portable to the movement scene does not make the movement scene the player's to stop
    /// or pause. Any other scene a link names is not pinned, whatever its realm is called.
    #[test]
    fn the_engines_own_portables_are_pinned_whatever_list_names_them() {
        use crate::web_params::DEFAULT_PORTABLES;

        const SHIPPED: &str = "https://cdn.example/movement-scene/static/MovementScene";
        let startup = |portables: Option<&str>, bundled: Option<&str>| {
            LaunchOptions {
                portables: portables.map(str::to_owned),
                bundled_portables: bundled.map(str::to_owned),
                ..Default::default()
            }
            .startup_portable_sources()
            .map(|(source, pinned)| (source.to_owned(), pinned))
            .collect::<Vec<_>>()
        };
        let own = |source: &str| (source.to_owned(), true);
        let given = |source: &str| (source.to_owned(), false);
        assert_eq!(startup(None, Some(SHIPPED)), [own(SHIPPED)]);
        assert_eq!(startup(None, None), [own(DEFAULT_PORTABLES)]);
        assert_eq!(
            startup(Some("other.dcl.eth"), Some(SHIPPED)),
            [given("other.dcl.eth")]
        );
        assert_eq!(
            startup(Some(&format!("{SHIPPED}/;other.dcl.eth")), Some(SHIPPED)),
            [own(&format!("{SHIPPED}/")), given("other.dcl.eth")]
        );
        assert_eq!(
            startup(Some(&format!("other.dcl.eth;{DEFAULT_PORTABLES}")), None),
            [given("other.dcl.eth"), own(DEFAULT_PORTABLES)]
        );
        // another server's export of a realm of the same name is not the build's
        assert_eq!(
            startup(
                Some("https://elsewhere.example/movement-scene/static/MovementScene"),
                Some(SHIPPED)
            ),
            [given(
                "https://elsewhere.example/movement-scene/static/MovementScene"
            )]
        );
        assert_eq!(startup(Some(SHIPPED), None), [given(SHIPPED)]);
    }

    /// A link that chooses a service resolving the engine's worlds gets none of them pinned: the
    /// default world resolves on the worlds server the link chose. The page says so
    /// (`linkServices`), since it passes its own services too; the set the build ships, which no
    /// service resolves, stays pinned.
    #[test]
    fn a_link_that_chooses_the_worlds_server_gets_the_default_world_unpinned() {
        use crate::web_params::DEFAULT_PORTABLES;

        const SHIPPED: &str = "https://cdn.example/movement-scene/static/MovementScene";
        let startup = |json: &str| {
            EngineRunOptions::from_page(json)
                .unwrap()
                .launch
                .startup_portable_sources()
                .map(|(source, pinned)| (source.to_owned(), pinned))
                .collect::<Vec<_>>()
        };
        let options = |link_services: bool| {
            format!(
                r#"{{"portables":"{DEFAULT_PORTABLES};{SHIPPED}","bundledPortables":"{SHIPPED}","worldsServer":"https://worlds.example","linkServices":{link_services}}}"#
            )
        };
        assert_eq!(
            startup(&options(true)),
            [
                (DEFAULT_PORTABLES.to_owned(), false),
                (SHIPPED.to_owned(), true)
            ]
        );
        // the host's own worlds server
        assert_eq!(
            startup(&options(false)),
            [
                (DEFAULT_PORTABLES.to_owned(), true),
                (SHIPPED.to_owned(), true)
            ]
        );
    }

    /// The services that resolve the engine's worlds: the base domain and the gateway they are
    /// composed from, the worlds server and the feature flags service. No other one counts.
    #[test]
    fn the_world_services_are_the_base_domain_gateway_worlds_server_and_feature_flags() {
        let names = |args: &[&str]| {
            Cli::parse_from(std::iter::once(&"x").chain(args))
                .launch
                .names_world_services()
        };
        assert!(!names(&[]));
        assert!(!names(&["--places", "https://places.example"]));
        for args in [
            ["--base-domain", "example.org"],
            ["--gateway", "https://gateway.example"],
            ["--worlds-server", "https://worlds.example"],
            ["--feature-flags", "https://flags.example"],
        ] {
            assert!(names(&args), "{args:?}");
        }
    }

    /// Natively no flag names the shipped set: the binary finds it beside itself. A page still
    /// passes it as an option.
    #[test]
    fn no_command_line_names_the_shipped_portables() {
        assert!(Cli::try_parse_from(["explorer", "--bundled-portables", "a.dcl.eth"]).is_err());
        assert!(Cli::try_parse_from(["explorer", "--link-services"]).is_err());
        let options = EngineRunOptions::from_json(r#"{"bundledPortables":"a.dcl.eth"}"#).unwrap();
        assert_eq!(
            options.launch.bundled_portables.as_deref(),
            Some("a.dcl.eth")
        );
    }

    /// A page's `?portables=` names no scene, as an empty `--portables` does natively, rather
    /// than leaving the engine its own set.
    #[test]
    fn a_pages_empty_portables_names_no_scene() {
        let launch = |json: &str| EngineRunOptions::from_page(json).unwrap().launch;
        let empty =
            launch(r#"{"portables":"","bundledPortables":"https://cdn.example/MovementScene"}"#);
        assert_eq!(empty.portable_sources().count(), 0);
        // an empty host option is still absent
        let unset = launch(r#"{"bundledPortables":""}"#);
        assert_eq!(
            unset.portable_sources().collect::<Vec<_>>(),
            [crate::web_params::DEFAULT_PORTABLES]
        );
    }

    /// The host page's own options are not a link's: the entry url never sets them.
    #[test]
    fn only_the_host_page_names_the_shipped_portables() {
        for name in ["bundledPortables", "linkServices"] {
            let param = crate::web_params::web_params()
                .into_iter()
                .find(|param| param.name == name)
                .unwrap();
            assert_eq!(param.delivery, crate::web_params::Delivery::Host, "{name}");
        }
    }

    /// `?portables=` runs no portable rather than one with no source.
    #[test]
    fn an_empty_portable_names_no_scene() {
        let sources = |portables: &str| {
            LaunchOptions {
                portables: Some(portables.to_owned()),
                ..Default::default()
            }
            .portable_sources()
            .map(str::to_owned)
            .collect::<Vec<_>>()
        };
        assert_eq!(sources(""), Vec::<String>::new());
        assert_eq!(sources("a.dcl.eth;;b.dcl.eth;"), ["a.dcl.eth", "b.dcl.eth"]);
    }

    #[test]
    fn native_flags_are_the_web_names() {
        let cli = Cli::parse_from([
            "x",
            "--realm",
            "https://r",
            "--position",
            "1,-2",
            "--system-scene",
            "none",
            "--base-domain",
            "decentraland.zone",
            "--preview",
            "--log-fps",
            "false",
            "--gpu-bytes-per-frame",
            "500000",
        ]);
        assert_eq!(cli.launch.realm.as_deref(), Some("https://r"));
        assert_eq!(cli.launch.position.as_deref(), Some("1,-2"));
        assert_eq!(cli.client.system_scene.as_deref(), Some("none"));
        assert_eq!(cli.launch.base_domain.as_deref(), Some("decentraland.zone"));
        assert!(cli.launch.preview);
        assert!(!cli.client.editor);
        assert_eq!(cli.launch.log_fps, Some(false));
        assert_eq!(cli.client.gpu_bytes_per_frame, Some(500_000));
        // the pre-table spellings are gone, not aliased
        assert!(Cli::try_parse_from(["x", "--server", "r"]).is_err());
        assert!(Cli::try_parse_from(["x", "--ui", "none"]).is_err());
    }

    #[test]
    fn position_takes_a_negative_x() {
        // most of Genesis City is negative, and the value arrives as its own argv entry
        let cli = Cli::try_parse_from(["x", "--position", "-125,-96"]).unwrap();
        assert_eq!(cli.launch.position.as_deref(), Some("-125,-96"));
    }

    #[test]
    fn the_walk_target_takes_a_negative_x() {
        let cli = Cli::try_parse_from(["x", "--autopilot-walk-to", "-3,5"]).unwrap();
        assert_eq!(cli.client.autopilot_walk_to.as_deref(), Some("-3,5"));
    }

    #[test]
    fn the_crowd_is_1_to_1024_avatars() {
        let cli = Cli::try_parse_from(["x", "--autopilot-avatars", "1024"]).unwrap();
        assert_eq!(cli.client.autopilot_avatars, Some(AUTOPILOT_MAX_AVATARS));
        for bad in ["0", "1025", "-1", "many"] {
            assert!(parse_crowd(bad).is_err(), "{bad}");
            assert!(
                !bad.parse().is_ok_and(|count| crowd(count).is_ok()),
                "{bad}"
            );
            assert!(
                Cli::try_parse_from(["x", "--autopilot-avatars", bad]).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn the_crowd_arrives_from_the_web_as_a_number() {
        let options =
            EngineRunOptions::from_json(r#"{"autopilotAvatars": 200, "autopilotWalkTo": "0,2"}"#)
                .unwrap();
        assert_eq!(options.client.autopilot_avatars, Some(200));
        assert_eq!(options.client.autopilot_walk_to.as_deref(), Some("0,2"));
    }

    #[test]
    fn unknown_json_keys_are_rejected() {
        let err = EngineRunOptions::from_json(r#"{"pulseServr": "localhost:7777"}"#).unwrap_err();
        assert!(
            err.to_string().contains("unknown field `pulseServr`"),
            "{err}"
        );
        // the page-resolved base domain and service overrides are keys like any other
        let options = EngineRunOptions::from_json(
            r#"{"pulseServer": "localhost:7777", "preview": true, "logFps": true, "gpuBytesPerFrame": 500000, "baseDomain": "decentraland.zone", "catalyst": "http://localhost:3000"}"#,
        )
        .unwrap();
        assert_eq!(
            options.launch.base_domain.as_deref(),
            Some("decentraland.zone")
        );
        assert_eq!(
            options.launch.services.catalyst.as_deref(),
            Some("http://localhost:3000")
        );
        assert_eq!(
            options.launch.services.pulse_server.as_deref(),
            Some("localhost:7777")
        );
        assert!(options.launch.preview);
        assert!(!options.client.editor);
        assert_eq!(options.launch.log_fps, Some(true));
        assert_eq!(options.client.gpu_bytes_per_frame, Some(500_000));
        // typed keys take their type, not a string
        assert!(EngineRunOptions::from_json(r#"{"gpuBytesPerFrame": "500000"}"#).is_err());
        // a native-only service is an unknown key on web
        assert!(EngineRunOptions::from_json(r#"{"authPage": "http://localhost:1"}"#).is_err());
        // and so is a headless-only one
        assert!(EngineRunOptions::from_json(r#"{"storage": "https://localhost:1"}"#).is_err());
        assert!(EngineRunOptions::from_json(r#"{"credits": "https://localhost:1"}"#).is_err());
        // and the echo is one flat object again
        let json = serde_json::to_value(&options).unwrap();
        assert_eq!(json["pulseServer"], "localhost:7777");
        assert_eq!(json["gpuBytesPerFrame"], 500_000);
        assert_eq!(json["baseDomain"], "decentraland.zone");
        assert_eq!(json["catalyst"], "http://localhost:3000");
        assert!(
            json.get("places").is_some(),
            "every service key is echoed (as null when unset)"
        );
    }
}
