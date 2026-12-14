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

    /// Compute task-pool threads (on web, the workers the page spawns for it); absent = from the
    /// core count. The server a web page runs has no compute workers and ignores it
    #[arg(long, value_name = "n", help_heading = SETTINGS)]
    pub compute_threads: Option<usize>,

    /// `;`-separated portable/startup scene sources; absent = the movement scene the host ships
    /// (`bundledPortables`: the web pages and the desktop client), else `movecontroller.dcl.eth`
    /// (DEFAULT_PORTABLES: the headless binaries, the npm engine, a build without the export)
    #[arg(long, value_name = "a;b", help_heading = SYSTEM_SCENES)]
    pub portables: Option<String>,

    /// The movement scene the build ships, run when `portables` is absent. The web pages pass
    /// it; the desktop client finds the export in `assets/movement-scene` itself, and this flag
    /// replaces what it finds. The headless binaries look for none
    #[arg(long, value_name = "a;b", help_heading = SYSTEM_SCENES)]
    pub bundled_portables: Option<String>,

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

impl LaunchOptions {
    /// The startup portable sources: `portables`, else `bundled_portables`, else
    /// [`DEFAULT_PORTABLES`].
    ///
    /// [`DEFAULT_PORTABLES`]: crate::web_params::DEFAULT_PORTABLES
    pub fn portable_sources(&self) -> impl Iterator<Item = &str> {
        self.portables
            .as_deref()
            .or(self.bundled_portables.as_deref())
            .unwrap_or(crate::web_params::DEFAULT_PORTABLES)
            .split(';')
    }

    /// The `portables` a page url keeps for the running set: none when a reload would run that
    /// set anyway, so the canonical url stays clean and a reload follows the host again.
    pub fn url_portables(&self, running: Option<String>) -> Option<String> {
        let reloaded = self
            .bundled_portables
            .as_deref()
            .unwrap_or(crate::web_params::DEFAULT_PORTABLES);
        running.filter(|p| p != reloaded)
    }

    /// The flag of a startup scene set this run was given, if any: a server runs no startup
    /// scenes, so the headless `--server-mode` refuses a run that names one.
    pub fn startup_scenes_flag(&self) -> Option<&'static str> {
        if self.portables.is_some() {
            Some("--portables")
        } else if self.bundled_portables.is_some() {
            Some("--bundled-portables")
        } else {
            None
        }
    }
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

    /// Keep the player on these parcels (a LAND or an estate): invisible walls stand just outside
    /// the edges of the set, a landing anywhere else moves to its first parcel, any realm change is
    /// refused, and so are a teleport and a scene's move or walk off the set. Entries separated by
    /// `;`, each a parcel `x,y` or the rectangle of parcels between two corners `x1,y1,x2,y2`. For
    /// a page that shows one LAND, such as the web Shop's scene view; a link may set it, since it
    /// only holds the player back. Absent = no walls
    #[arg(long, value_name = "x,y;x1,y1,x2,y2;…", allow_hyphen_values = true, help_heading = HOST)]
    pub bounds: Option<String>,

    /// The host page's analytics session id (one per page load), so engine and page events
    /// share a session; absent = the engine mints one
    #[arg(long, value_name = "uuid", help_heading = HOST)]
    pub session_id: Option<String>,

    /// The landing page's Segment anonymous id, stamped on every analytics event so the
    /// warehouse joins this session to the web visit it came from
    #[arg(long, value_name = "uuid", help_heading = HOST)]
    pub campaign_anon_user_id: Option<String>,

    /// Inviter wallet (`0x` + 40 hex digits; anything else is ignored) from the launcher or web URL
    #[arg(long, value_name = "0x…", help_heading = HOST)]
    pub referrer: Option<String>,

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

/// The most parcels `--bounds` takes: the largest estates are a few hundred.
const BOUNDS_MAX_PARCELS: usize = 4096;
/// The most parcels `--bounds`' entries may cover together, overlaps counted again: a value that
/// repeats a large rectangle is refused before it is walked many times over.
const BOUNDS_MAX_COVERED: u64 = 4 * BOUNDS_MAX_PARCELS as u64;
/// The furthest parcel coordinate `--bounds` takes, either way: a wall's edge (`x + 1`,
/// `-(y + 1)`) then stays in the 16-bit range the engine's scene regions use.
const BOUNDS_MAX_COORD: i32 = i16::MAX as i32 - 1;

impl ClientOptions {
    /// Whether `bounds` holds the player to parcels (a value that is not a parcel list holds
    /// nothing). No realm change goes through then, so nothing may hold the world waiting for one.
    fn bounded(&self) -> bool {
        self.bounds
            .as_deref()
            .is_some_and(|value| parse_bounds(value).is_ok())
    }

    /// Whether to hold the world until its first realm change, for a run that `wants` it (no
    /// destination yet, terms to accept, a realm awaiting consent): never in preview mode or a run
    /// held to its parcels, which refuse every realm change, so nothing could ever release it.
    pub fn holds_world(&self, wants: bool, preview: bool) -> bool {
        wants && !preview && !self.bounded()
    }
}

/// `--bounds`'s parcels, each once, in the order given (a rectangle's row by row, from its
/// lowest corner): entries separated by `;`, each `x,y` or `x1,y1,x2,y2`, with no empty entries,
/// every coordinate within [`BOUNDS_MAX_COORD`], at most [`BOUNDS_MAX_PARCELS`] parcels, and
/// entries covering at most [`BOUNDS_MAX_COVERED`] together.
pub fn parse_bounds(value: &str) -> Result<Vec<[i32; 2]>, String> {
    let mut parcels: Vec<[i32; 2]> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut covered: u64 = 0;
    for entry in value.split(';') {
        let numbers = entry
            .split(',')
            .map(|n| n.trim().parse::<i32>().ok())
            .collect::<Option<Vec<_>>>()
            .filter(|numbers| numbers.len() == 2 || numbers.len() == 4)
            .ok_or_else(|| {
                format!("expected parcels as x,y or rectangles as x1,y1,x2,y2, got '{entry}'")
            })?;
        if let Some(far) = numbers
            .iter()
            .find(|n| n.unsigned_abs() > BOUNDS_MAX_COORD as u32)
        {
            return Err(format!(
                "expected coordinates within ±{BOUNDS_MAX_COORD}, got {far}"
            ));
        }
        let (x1, y1) = (numbers[0], numbers[1]);
        let (x2, y2) = if numbers.len() == 4 {
            (numbers[2], numbers[3])
        } else {
            (x1, y1)
        };
        let (xs, ys) = (x1.min(x2)..=x1.max(x2), y1.min(y2)..=y1.max(y2));
        // counted before it is walked, so a huge rectangle costs nothing
        let area = (xs.end() - xs.start() + 1) as u64 * (ys.end() - ys.start() + 1) as u64;
        if area > BOUNDS_MAX_PARCELS as u64 {
            return Err(format!("expected at most {BOUNDS_MAX_PARCELS} parcels"));
        }
        covered += area;
        if covered > BOUNDS_MAX_COVERED {
            return Err(format!(
                "expected entries covering at most {BOUNDS_MAX_COVERED} parcels together"
            ));
        }
        for y in ys {
            for x in xs.clone() {
                if seen.insert([x, y]) {
                    parcels.push([x, y]);
                }
            }
        }
        if parcels.len() > BOUNDS_MAX_PARCELS {
            return Err(format!("expected at most {BOUNDS_MAX_PARCELS} parcels"));
        }
    }
    Ok(parcels)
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

    /// An empty string is "absent" too — the web page may pass `''` for an unset field.
    pub fn without_empty_strings(mut self) -> Self {
        for value in [
            &mut self.launch.realm,
            &mut self.launch.position,
            &mut self.launch.content_server,
            &mut self.launch.base_domain,
            &mut self.launch.gateway,
            &mut self.launch.portables,
            &mut self.launch.bundled_portables,
            &mut self.client.system_scene,
            &mut self.client.autopilot_walk_to,
            &mut self.client.imposter_source,
            &mut self.client.bevy_variants,
            &mut self.client.session_id,
            &mut self.client.campaign_anon_user_id,
            &mut self.client.referrer,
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

    #[test]
    fn a_run_held_to_its_parcels_never_holds_the_world() {
        let client = |bounds: Option<&str>| ClientOptions {
            bounds: bounds.map(str::to_owned),
            ..Default::default()
        };
        // no destination or terms to accept: held, unless in preview or bounded
        assert!(client(None).holds_world(true, false));
        assert!(!client(None).holds_world(true, true));
        assert!(!client(Some("0,0;1,0")).holds_world(true, false));
        assert!(!client(None).holds_world(false, false));
        // a value that is not a parcel list bounds nothing, so the hold stays
        assert!(!client(Some("nope")).bounded());
        assert!(client(Some("nope")).holds_world(true, false));
    }

    use clap::Parser;

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        launch: LaunchOptions,
        #[command(flatten)]
        client: ClientOptions,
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

    /// The set the host ships runs unless the link names its own; with neither, the default set.
    #[test]
    fn the_shipped_portables_run_unless_the_link_names_its_own() {
        let sources = |json: &str| {
            EngineRunOptions::from_json(json)
                .unwrap()
                .without_empty_strings()
                .launch
                .portable_sources()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let shipped =
            r#""bundledPortables":"https://cdn.example/movement-scene/static/MovementScene""#;
        assert_eq!(
            sources(&format!("{{{shipped}}}")),
            ["https://cdn.example/movement-scene/static/MovementScene"]
        );
        assert_eq!(
            sources(&format!(
                r#"{{{shipped},"portables":"a.dcl.eth;b.dcl.eth"}}"#
            )),
            ["a.dcl.eth", "b.dcl.eth"]
        );
        assert_eq!(
            sources(r#"{"bundledPortables":""}"#),
            [crate::web_params::DEFAULT_PORTABLES]
        );
    }

    #[test]
    fn the_url_drops_only_the_portables_a_reload_would_run() {
        let shipped = "https://cdn.example/movement-scene/static/MovementScene";
        let host = LaunchOptions {
            bundled_portables: Some(shipped.to_owned()),
            ..Default::default()
        };
        let world = crate::web_params::DEFAULT_PORTABLES.to_owned();
        // the host ships its scene: a link that asked for the world keeps it across a reload
        assert_eq!(host.url_portables(Some(world.clone())), Some(world.clone()));
        assert_eq!(host.url_portables(Some(shipped.to_owned())), None);
        assert_eq!(host.url_portables(None), None);
        // no shipped scene: the world is what a reload runs
        let bare = LaunchOptions::default();
        assert_eq!(bare.url_portables(Some(world)), None);
        assert_eq!(
            bare.url_portables(Some("a.dcl.eth".to_owned())),
            Some("a.dcl.eth".to_owned())
        );
    }

    /// Headless flattens these options, so a server is handed both startup scene flags; each
    /// one names itself for the refusal.
    #[test]
    fn both_startup_scene_flags_name_themselves() {
        let flag = |args: &[&str]| {
            Cli::try_parse_from(args)
                .unwrap()
                .launch
                .startup_scenes_flag()
        };
        assert_eq!(flag(&["x"]), None);
        assert_eq!(
            flag(&["x", "--portables", "a.dcl.eth"]),
            Some("--portables")
        );
        assert_eq!(
            flag(&["x", "--bundled-portables", "a.dcl.eth"]),
            Some("--bundled-portables")
        );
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

    #[test]
    fn bounds_are_parcel_pairs_each_taken_once() {
        assert_eq!(
            parse_bounds("-37,-108; -36,-108;-37,-108").unwrap(),
            vec![[-37, -108], [-36, -108]]
        );
        assert_eq!(parse_bounds("0,0").unwrap(), vec![[0, 0]]);
        for bad in ["", "1", "1,", "1,2;", "a,b", "1,2,3", "1;2", "1,2,3,4,5"] {
            assert!(parse_bounds(bad).is_err(), "{bad}");
        }
        let many = (0..=BOUNDS_MAX_PARCELS as i32)
            .map(|x| format!("{x},0"))
            .collect::<Vec<_>>()
            .join(";");
        assert!(parse_bounds(&many).is_err());
    }

    #[test]
    fn bounds_take_rectangles_between_two_corners() {
        // row by row from the lowest corner, whichever corner comes first
        let square = vec![[1, 2], [2, 2], [1, 3], [2, 3]];
        assert_eq!(parse_bounds("1,2,2,3").unwrap(), square);
        assert_eq!(parse_bounds("2,3,1,2").unwrap(), square);
        // with single parcels, each parcel once
        assert_eq!(
            parse_bounds("1,2,2,2;2,2;0,0").unwrap(),
            vec![[1, 2], [2, 2], [0, 0]]
        );
        // an estate of 64 × 64 is one entry, and a parcel more is too many
        assert_eq!(parse_bounds("0,0,63,63").unwrap().len(), BOUNDS_MAX_PARCELS);
        assert!(parse_bounds("0,0,63,63;64,0").is_err());
        assert!(parse_bounds("0,0,64,63").is_err());
        // a rectangle as large as the coordinates allow is refused before it is walked
        let max = BOUNDS_MAX_COORD;
        assert!(parse_bounds(&format!("{},{},{max},{max}", -max, -max)).is_err());
        // and so is the largest one repeated past what the entries may cover together
        let repeated = |times| vec!["0,0,63,63"; times].join(";");
        assert_eq!(
            parse_bounds(&repeated(4)).unwrap().len(),
            BOUNDS_MAX_PARCELS
        );
        assert!(parse_bounds(&repeated(5)).is_err());
    }

    #[test]
    fn bounds_coordinates_stay_within_the_engines_range() {
        let max = BOUNDS_MAX_COORD;
        assert_eq!(
            parse_bounds(&format!("{max},{max};{},{}", -max, -max)).unwrap(),
            vec![[max, max], [-max, -max]]
        );
        for far in [max + 1, -(max + 1), i32::MAX, i32::MIN] {
            assert!(parse_bounds(&format!("{far},0")).is_err(), "{far}");
            assert!(parse_bounds(&format!("0,{far}")).is_err(), "{far}");
            assert!(parse_bounds(&format!("0,0,{far},0")).is_err(), "{far}");
        }
    }
}
