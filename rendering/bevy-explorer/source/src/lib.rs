// the input and scene pointer commands on every target, and the native loopback console server;
// the headless binary takes the same launch options
pub mod automation;
mod autopilot;
mod client_window_focus;
mod commands;
mod debug_panel;
mod deep_link;
mod gpu_memory;
pub mod logging;
mod memory;
#[cfg(test)]
mod memory_tests;
pub mod perf;
#[cfg(target_os = "linux")]
mod wayland_clipboard;
#[cfg(target_arch = "wasm32")]
mod web;
pub mod world_state;
// POC: react-web HUD via CEF offscreen rendering into an in-engine texture (`react-hud-cef`).
#[cfg(all(not(target_arch = "wasm32"), feature = "react-hud-cef"))]
mod react_hud_cef;

#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;
use std::str::FromStr;

use analytics::{metrics::MetricsPlugin, segment_system::SegmentConfig};
use assets::EmbedAssetsPlugin;
use av::plugin::AVPlayerPlugin;
use avatar::AvatarPlugin;
use ban_block::BanBlockPlugin;
#[cfg(not(target_arch = "wasm32"))]
use bevy::window::{PresentMode, WindowResolution};
use bevy::{
    app::{PluginGroupBuilder, Propagate, TaskPoolThreadAssignmentPolicy},
    core_pipeline::prepass::DepthPrepass,
    log::LogPlugin,
    prelude::*,
    render::view::RenderLayers,
};
#[cfg(target_arch = "wasm32")]
use bevy::{
    asset::WasmLoaderHandle,
    render::{render_resource::PipelineCompilationMode, settings::RenderCreation, RenderPlugin},
};
#[cfg(not(debug_assertions))]
use build_time::build_time_utc;
use camera_reel::CameraReelPlugin;
use collectibles::CollectiblesPlugin;
use common::{
    inputs::InputMap,
    sets::SetupSets,
    structs::{
        AppConfig, AvatarDynamicState, ConfigValue, FogSetting, HeadSync, IVec2Arg,
        LandscapeDistance, PointAtSync, PrimaryCamera, PrimaryCameraRes, PrimaryPlayerRes,
        SceneImposterBake, SceneLoadDistance, ShowOutOfBounds, StartupScene, StartupScenes,
        Version, GROUND_RENDERLAYER,
    },
    util::UtilsPlugin,
};
use comms::CommsPlugin;
use console::{AddDebugSection, ConsolePlugin, DebugSection, DoAddConsoleCommand};
use image_processing::ImageProcessingPlugin;
use imposters::DclImposterPlugin;
use input_manager::InputManagerPlugin;
use ipfs::{map_realm_name, IpfsIoPlugin, RealmInitialLocation};
use livestream_manager::plugin::LivestreamManagerPlugin;
use nft::{asset_source::NftReaderPlugin, NftShapePlugin};
use particle_system::plugin::ParticleSystemPlugin;
use perf_output::{
    csv::{CsvDestination, CsvPlugin},
    gpu::GpuTimePlugin,
};
use platform::default_camera_components;
use restricted_actions::RestrictedActionsPlugin;
use restricted_actions::{add_flagged_portables, process_startup_scenes};
use scene_inspector::SceneInspectorPlugin;
use scene_material::SceneBoundPlugin;
use scene_runner::{
    automatic_testing::AutomaticTestingPlugin,
    initialize_scene::{TestScenes, TestingData, PARCEL_SIZE},
    update_world::NoGltf,
    OutOfWorld, SceneRunnerPlugin,
};
use social::SocialPlugin;
use system_api_types::launch_options::{
    help_heading::{DEBUG, SETTINGS, SYSTEM_SCENES},
    ClientOptions, LaunchOptions,
};
use system_bridge::{settings::NewCameraEvent, NativeUi, SystemBridgePlugin};
#[cfg(not(target_arch = "wasm32"))]
use system_ui::crash_report::CrashReportPlugin;
use system_ui::SystemUiPlugin;
use texture_camera::TextureCameraPlugin;
use tween::TweenPlugin;
use ui_core::UiCorePlugin;
use user_input::{avatar_movement::GroundCollider, UserInputPlugin};
use uuid::Uuid;
use visuals::VisualsPlugin;
use wallet::WalletPlugin;

use crate::commands::{
    change_location, lock_preview, run_overrides, scene_distance, scene_threads, session_graphics,
    set_fps, unlock_preview, ChangeLocationCommand, FpsCommand, LockPreviewCommand,
    RunOverridesCommand, SceneDistanceCommand, SceneThreadsCommand, SessionGraphicsCommand,
    UnlockPreviewCommand,
};
#[cfg(target_arch = "wasm32")]
pub use crate::web::*;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
#[cfg(not(target_arch = "wasm32"))]
pub const DISTRIBUTION: &str = "desktop";
#[cfg(target_arch = "wasm32")]
pub const DISTRIBUTION: &str = "web";

/// reads of an existing config.json that fail (e.g. a lock briefly held by another instance) are
/// retried this many times, this far apart, before the config is treated as missing
pub const CONFIG_READ_ATTEMPTS: u32 = 3;
pub const CONFIG_READ_RETRY_PAUSE: std::time::Duration = std::time::Duration::from_millis(100);

/// The settings file of the Explorer's config directory, or the defaults where there is none.
#[cfg(not(target_arch = "wasm32"))]
pub fn serialized_app_config() -> AppConfig {
    let config_file = platform::project_directories()
        .unwrap()
        .config_dir()
        .join("config.json");
    let mut base_config = read_config_file(&config_file)
        .map(|f| {
            info!("config file loaded from {config_file:?}");
            AppConfig::from_json(&f)
        })
        .unwrap_or_else(|| {
            warn!("config file not read from {config_file:?}, generating default");
            Default::default()
        });
    base_config.reset_outdated_settings();

    base_config
}

#[cfg(not(target_arch = "wasm32"))]
fn read_config_file(config_file: &std::path::Path) -> Option<Vec<u8>> {
    for _ in 0..CONFIG_READ_ATTEMPTS {
        match std::fs::read(config_file) {
            Ok(f) => return Some(f),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(e) => {
                warn!("failed to read config.json: {e}");
                std::thread::sleep(CONFIG_READ_RETRY_PAUSE);
            }
        }
    }
    None
}

pub mod headless;
pub mod launch;
#[cfg(not(target_arch = "wasm32"))]
pub mod offline_app;

pub struct DecentralandApp(App);

pub struct DecentralandAppConfig {
    pub app_config: AppConfig,
    pub arguments: DecentralandArguments,
    #[cfg(not(target_arch = "wasm32"))]
    pub crash_file: Option<PathBuf>,
    #[cfg(target_arch = "wasm32")]
    pub wasm_loader_handle: Option<WasmLoaderHandle>,
    /// Workers the page created for the compute task pool (they join it from
    /// `web::compute_worker_main`).
    #[cfg(target_arch = "wasm32")]
    pub compute_threads: usize,
}

impl DecentralandAppConfig {
    pub fn new(
        mut app_config: AppConfig,
        arguments: DecentralandArguments,
        #[cfg(not(target_arch = "wasm32"))] crash_file: Option<PathBuf>,
        #[cfg(target_arch = "wasm32")] wasm_loader_handle: Option<WasmLoaderHandle>,
        #[cfg(target_arch = "wasm32")] compute_threads: usize,
    ) -> Self {
        update_app_config_from_arguments(&mut app_config, &arguments);
        app_config.migrate_inputs();

        Self {
            app_config,
            arguments,
            #[cfg(not(target_arch = "wasm32"))]
            crash_file,
            #[cfg(target_arch = "wasm32")]
            wasm_loader_handle,
            #[cfg(target_arch = "wasm32")]
            compute_threads,
        }
    }

    /// The realm the engine boots into: an explicit --realm, else the home realm.
    /// --realm is a startup param (like the web's ?realm=) and is deliberately NOT
    /// merged into the AppConfig — see the home_realm field docs.
    pub fn boot_server(&self) -> String {
        self.arguments
            .launch
            .realm
            .clone()
            .unwrap_or_else(|| self.app_config.home_realm())
    }

    /// Whether the launch's realm waits for the player's word: the HUD's launch gate asks before
    /// the engine enters a realm that is not Decentraland's or this deployment's own
    /// ([`DecentralandArguments::realm_awaits_consent`]). Only where the react HUD runs: it is
    /// what asks.
    pub fn realm_awaits_consent(&self) -> bool {
        cfg!(all(not(target_arch = "wasm32"), feature = "react-hud-cef"))
            && self
                .arguments
                .realm_awaits_consent(common::trusted_realm::is_trusted_for_session)
    }

    /// The realm the engine starts on: [`Self::boot_server`], unless that one waits for consent.
    /// Then it is the home realm, with the world held, and nothing is asked of the launch's realm
    /// until the HUD travels there.
    pub fn starting_realm(&self) -> String {
        if self.realm_awaits_consent() {
            self.app_config.home_realm()
        } else {
            self.boot_server()
        }
    }

    /// The `--content-server` override for [`Self::starting_realm`]. None while the launch's realm
    /// waits for consent: the override is that realm's, not the home realm's the engine starts on
    /// ([`Self::held_content_server`]).
    pub fn boot_content_server(&self) -> Option<String> {
        if self.realm_awaits_consent() {
            return None;
        }
        self.arguments.launch.content_server.clone()
    }

    /// The `--content-server` override of a launch whose realm waits for consent, with that
    /// realm: the change that takes the player there applies it.
    pub fn held_content_server(&self) -> Option<ipfs::HeldRealmContentServer> {
        if !self.realm_awaits_consent() {
            return None;
        }
        Some(ipfs::HeldRealmContentServer {
            realm: self.boot_server(),
            content_server: self.arguments.launch.content_server.clone()?,
        })
    }

    /// The parcel the player spawns at: an explicit --position, else the home parcel.
    /// Same contract as [`Self::boot_server`].
    pub fn boot_location(&self) -> IVec2 {
        self.arguments
            .location()
            .unwrap_or_else(|| self.app_config.home_location())
    }
}

/// The spawn parcel resolved by [`DecentralandAppConfig::boot_location`] — a distinct
/// resource so the AppConfig resource (rewritten wholesale to disk on settings changes)
/// never carries a one-off --position as home.
#[derive(Resource)]
pub struct BootLocation {
    pub parcel: IVec2,
    /// Given on the command line / url rather than taken from the home pin. The realm is then
    /// asked to land on this parcel instead of its own default spawn (a World's base scene).
    pub explicit: bool,
}

/// The native command line. The launch parameters shared with the web build are
/// [`LaunchOptions`] + [`ClientOptions`] (declared once, in system_api_types — their doc
/// comments are the `--help` text and the web param table); everything here is native-only. Values that are derived
/// rather than given (test mode, the ui scene, the spawn parcel) are methods.
#[derive(clap::Parser, Default)]
#[command(name = "decentra-bevy", about = "Decentraland Bevy Explorer")]
pub struct DecentralandArguments {
    #[command(flatten)]
    pub launch: LaunchOptions,
    #[command(flatten)]
    pub client: ClientOptions,
    /// Skip the sign-in screen with an auto guest-login (default HUD only; `?guest=1` on web)
    #[arg(long)]
    pub guest: bool,
    /// Show the lower-right debug panel button in the HUD
    #[cfg(not(target_arch = "wasm32"))]
    #[arg(long, help_heading = DEBUG)]
    pub debug_panel: bool,
    /// Echo scene logs to the console
    #[arg(long = "scene_log_to_console", help_heading = DEBUG)]
    pub scene_log_to_console: bool,
    /// Run every scene's javascript in V8 instead of the wasm container, where a debugger can
    /// attach (`--inspect`). Needs a scene host built with `--features v8`
    #[cfg(not(target_arch = "wasm32"))]
    #[arg(long, help_heading = DEBUG)]
    pub v8: bool,
    /// Pause that scene's js runtime until a debugger (e.g. chrome://inspect) attaches. Needs
    /// `--v8`
    #[arg(long, value_name = "scene_hash", help_heading = DEBUG)]
    pub inspect: Option<String>,
    /// Target fps (default 60; 999 is Max; with vsync on, capped at the refresh rate). Also `/fps`
    #[arg(long = "fps", value_name = "n", help_heading = SETTINGS)]
    pub fps_target: Option<usize>,
    /// Run the portable/startup scenes in preview mode
    #[arg(long = "ui-preview", help_heading = SYSTEM_SCENES)]
    pub startup_scenes_preview: bool,
    /// Max simultaneous scene-javascript threads (default 4). Also `/scene_threads`
    #[arg(long = "threads", value_name = "n", help_heading = SETTINGS)]
    pub scene_threads: Option<usize>,
    /// Automated scene test mode: headless, no HUD (implied by --test_scenes)
    #[arg(long = "testing", help_heading = DEBUG)]
    pub testing: bool,
    /// Run the scene test harness over those parcels and exit; a parcel may carry
    /// `/allowed/failures`
    #[arg(long = "test_scenes", value_name = "x,y;x,y", help_heading = DEBUG)]
    pub test_scenes: Option<TestScenes>,
    /// VSync (default on): caps the frame rate at the monitor's refresh rate, `--fps` still applies
    #[arg(long, value_name = "true|false", help_heading = SETTINGS)]
    pub vsync: Option<bool>,
    /// Scene load distance in meters for this run (default 10). Also `/scene_distance`
    #[arg(long = "distance", value_name = "m", help_heading = SETTINGS)]
    pub scene_load_distance: Option<f32>,
    /// Extra distance before scenes are unloaded, for this run
    #[arg(long = "unload", value_name = "m", help_heading = SETTINGS)]
    pub scene_unload_extra_distance: Option<f32>,
    /// Imposter distances
    #[arg(
        long = "impost",
        value_name = "d1,d2,…",
        value_delimiter = ',', help_heading = SETTINGS
    )]
    pub scene_imposter_distances: Option<Vec<f32>>,
    /// Imposter multisampling
    #[arg(long = "impost_multi", value_name = "true|false", help_heading = SETTINGS)]
    pub scene_imposter_multisample: Option<bool>,
    /// Imposter local baking speed: f(ull), h(alf), q(uarter) or o(ff)
    #[arg(long = "bake", value_name = "f|h|q|o", value_parser = parse_bake, help_heading = SETTINGS)]
    pub scene_imposter_bake: Option<SceneImposterBake>,
    /// Show the system info overlay
    #[arg(long = "sysinfo", help_heading = DEBUG)]
    pub sysinfo_visible: bool,
    /// Disable avatar rendering
    #[arg(long = "no_avatar", help_heading = DEBUG)]
    pub no_avatar: bool,
    /// Disable gltf loading
    #[arg(long = "no_gltf", help_heading = DEBUG)]
    pub no_gltf: bool,
    /// Disable distance fog
    #[arg(long = "no_fog", help_heading = DEBUG)]
    pub no_fog: bool,
    /// Force the engine-drawn login back on
    #[arg(long = "builtin-login", help_heading = DEBUG)]
    pub login: bool,
    /// Force the engine-drawn chat back on
    #[arg(long = "builtin-chat", help_heading = DEBUG)]
    pub chat: bool,
    /// Force the engine-drawn loading scene ui back on
    #[arg(long = "builtin-loading-scene-ui", help_heading = DEBUG)]
    pub loading_scene: bool,
    /// Benchmark CSV (`--autopilot`): one row per frame of the measured 90 s, in the format
    /// the performance harness parses
    #[arg(long, value_name = "path", help_heading = DEBUG)]
    pub csv: Option<std::path::PathBuf>,
    /// Write the whole session log here, in the performance harness's line format; the
    /// harness's spelling `-logFile` is accepted too
    #[arg(long, value_name = "path", help_heading = DEBUG)]
    pub log_file: Option<std::path::PathBuf>,
    /// Expose observed native engine HTTP transfers to Chrome DevTools on a loopback port
    #[cfg(not(target_arch = "wasm32"))]
    #[arg(long, value_name = "port", help_heading = DEBUG)]
    pub network_devtools: Option<u16>,
    // `--automation-token` and `--automation-port`: the loopback console server
    #[cfg(not(target_arch = "wasm32"))]
    #[command(flatten)]
    pub automation: automation::AutomationOptions,
    /// Web: the same-origin path the page streams the benchmark log to (the `perfStream` page
    /// param, through `engine_set_perf_stream`); never a native flag
    #[arg(skip)]
    pub perf_stream: Option<String>,
    /// Web: the stream carries the benchmark CSV too (the `perfCsv` page param), as `--csv`
    /// natively; never a native flag
    #[arg(skip)]
    pub perf_csv: bool,
    /// run the react HUD (native: the CEF overlay). False when an explicit --system-scene opted
    /// out in favour of the engine-side ui, and on wasm (the react page hosts the engine itself).
    #[arg(skip)]
    pub hud: bool,
}

fn parse_bake(bake: &str) -> Result<SceneImposterBake, String> {
    match bake.to_lowercase().chars().next() {
        None | Some('f') => Ok(SceneImposterBake::FullSpeed),
        Some('h') => Ok(SceneImposterBake::HalfSpeed),
        Some('q') => Ok(SceneImposterBake::QuarterSpeed),
        Some('o') => Ok(SceneImposterBake::Off),
        _ => Err(format!(
            "'{bake}' is not a valid bake argument. Valid values are 'f', 'h', 'q', or 'o'."
        )),
    }
}

impl DecentralandArguments {
    pub fn test_mode(&self) -> bool {
        self.testing || self.test_scenes.is_some()
    }

    /// Whether this launch's realm must be confirmed by the player before the engine enters it:
    /// an explicit realm (`--realm`, or a
    /// `--deep-link`'s, which is how a link reaches a launch) that `trusted` does not vouch for.
    /// The home realm is the player's own pin and is never asked about. Exempt, as local scene
    /// development is there: `--preview` and `--editor`. Exempt because nobody could answer and
    /// the realm comes from the same command line as the flag: `--autopilot`, test mode and a
    /// launch without the react HUD (`--system-scene`). No link can set any of these
    /// (`platform::deeplink::parse_place_link`). `--content-server` exempts nothing: it repoints
    /// the realm's scene and asset fetches and says nothing about the realm, so the realm is held
    /// like any other and the override waits with it (`ipfs::HeldRealmContentServer`).
    pub fn realm_awaits_consent(&self, trusted: impl Fn(&str) -> bool) -> bool {
        let Some(realm) = self.launch.realm.as_deref() else {
            return false;
        };
        self.hud
            && !self.test_mode()
            && !self.launch.preview
            && !self.client.editor
            && !self.client.autopilot
            && !trusted(realm)
    }

    /// The super-user ui scene: `--system-scene` / `?systemScene=`, less the `none` opt-out.
    pub fn ui_scene(&self) -> Option<&str> {
        self.client
            .system_scene
            .as_deref()
            .filter(|scene| *scene != "none")
    }

    /// `--position` / `?position=` as a parcel; `launch::latch` rejects an unparseable one up front.
    pub fn location(&self) -> Option<IVec2> {
        self.launch
            .position
            .as_deref()
            .and_then(|position| IVec2Arg::from_str(position).ok())
            .map(|parcel| parcel.0)
    }

    /// `--portables` / `?portables=`, else the default set.
    pub fn startup_scenes(&self) -> Vec<StartupScene> {
        self.launch
            .portable_sources()
            .map(|source| StartupScene {
                source: source.to_owned(),
                super_user: false,
                preview: self.startup_scenes_preview,
                hot_reload: None,
                hash: None,
                failed: false,
                flagged: false,
            })
            .collect()
    }
}

impl DecentralandApp {
    /// Creates an [`App`] that logs from the start
    pub fn new(logging: logging::Logging) -> Self {
        let mut app = App::new();

        logging.install(&mut app);

        Self(app)
    }

    pub fn build(self, decentraland_app_config: DecentralandAppConfig) -> App {
        let mut app = self.0;

        // DefaultPlugins
        #[cfg(not(target_arch = "wasm32"))]
        app.add_plugins(desktop_default_plugins(&decentraland_app_config));
        #[cfg(target_arch = "wasm32")]
        app.add_plugins(wasm_default_plugins(&decentraland_app_config));

        #[cfg(all(not(target_arch = "wasm32"), feature = "ffmpeg"))]
        media::init_ffmpeg();

        // we use kira for audio source asset management, regardless of native / wasm
        app.add_plugins(bevy_kira_audio::AudioPlugin);

        // POC: react-web HUD composited in-engine from CEF offscreen rendering. Skipped in test
        // mode (automated scene tests run headless and must not boot CEF or gate input) and when
        // an explicit --system-scene opted out of the HUD in favour of the engine-side ui.
        #[cfg(all(not(target_arch = "wasm32"), feature = "react-hud-cef"))]
        if decentraland_app_config.arguments.hud && !decentraland_app_config.arguments.test_mode() {
            let launch = &decentraland_app_config.arguments.launch;
            // an explicit destination (--realm and/or --position) or a non-default
            // configured home realm IS the destination: injected into the page URL as
            // ?realm= so the HUD skips its places picker (parity with ?realm= on web).
            // Otherwise the param is omitted so the picker shows — and the HUD's own
            // default-realm assumption then matches the realm the engine actually booted.
            // The autopilot never waits for a person: its boot realm is the destination, and no
            // lobby or welcome page holds the world.
            let autopilot = decentraland_app_config.arguments.client.autopilot;
            let server = (autopilot
                || launch.realm.is_some()
                || launch.position.is_some()
                || decentraland_app_config.boot_server() != AppConfig::default().home_realm())
            .then(|| decentraland_app_config.boot_server());
            // no destination means the lobby shows, and terms not yet accepted mean the welcome
            // page shows (except to a throwaway --guest), so hold the world until its first realm
            // change, as the web page does with `hold_world` (preview refuses realm changes)
            let welcome = !decentraland_app_config.app_config.terms_accepted()
                && !decentraland_app_config.arguments.guest
                && !autopilot;
            // a realm that waits for the player's consent holds the world too, on the home realm
            // (`starting_realm`): the page's launch gate asks, then travels to it or quits
            let realm_held = decentraland_app_config.realm_awaits_consent();
            // never in preview mode or a run held to its parcels (`--bounds`): both refuse every
            // realm change, so nothing could release the hold
            if decentraland_app_config
                .arguments
                .client
                .holds_world(server.is_none() || welcome || realm_held, launch.preview)
            {
                app.insert_resource(common::structs::WorldHold);
            }
            // its --content-server waits with it, for the change that takes the player there
            if let Some(held) = decentraland_app_config.held_content_server() {
                app.insert_resource(held);
            }
            app.add_plugins(react_hud_cef::ReactHudCefPlugin {
                server,
                realm_held,
                position: launch.position.clone(),
                guest: decentraland_app_config.arguments.guest,
                debug_panel: decentraland_app_config.arguments.debug_panel,
                autopilot,
            });
        }

        let version_hash = version();
        let version = format!("{VERSION} ({version_hash})");

        info!("Bevy-Explorer version {}", version);

        let boot_server = map_realm_name(&decentraland_app_config.starting_realm());
        let boot_location = BootLocation {
            parcel: decentraland_app_config.boot_location(),
            explicit: decentraland_app_config.arguments.location().is_some(),
        };
        // Show out-of-bounds geometry in preview, on a loopback realm (local dev) and in
        // the editor, never on a public realm; the same runs are a local scene to analytics.
        let ShowOutOfBounds(show_out_of_bounds) = ShowOutOfBounds::for_run(
            decentraland_app_config.arguments.client.editor,
            decentraland_app_config.arguments.launch.preview,
            Some(&boot_server),
        );

        // Resources
        app.insert_resource(Version(version))
            .insert_resource(TestingData {
                inspect_hash: decentraland_app_config.arguments.inspect.clone(),
                test_mode: decentraland_app_config.arguments.test_mode(),
                test_scenes: decentraland_app_config.arguments.test_scenes.clone(),
            })
            .insert_resource(PrimaryPlayerRes(Entity::PLACEHOLDER))
            .insert_resource(PrimaryCameraRes(Entity::PLACEHOLDER))
            .insert_resource(AmbientLight {
                color: Color::srgb(0.85, 0.85, 1.0),
                brightness: 575.0,
                ..Default::default()
            })
            .insert_resource(InputMap {
                inputs: decentraland_app_config
                    .app_config
                    .inputs
                    .0
                    .clone()
                    .into_iter()
                    .collect(),
                sensitivities: decentraland_app_config
                    .app_config
                    .inputs
                    .1
                    .clone()
                    .into_iter()
                    .collect(),
            })
            .insert_resource(ShowOutOfBounds(show_out_of_bounds))
            .insert_resource(LandscapeDistance::from_config(
                decentraland_app_config.app_config.landscape_distance,
            ))
            .insert_resource({
                let load = if decentraland_app_config.arguments.launch.preview {
                    1.0
                } else {
                    // --distance and --unload last for this run: they are never written to the
                    // saved config, which no setting could put back
                    decentraland_app_config
                        .arguments
                        .scene_load_distance
                        .unwrap_or(decentraland_app_config.app_config.scene_load_distance)
                };
                let mut distance = SceneLoadDistance {
                    load,
                    unload: if decentraland_app_config.arguments.launch.preview {
                        0.0
                    } else {
                        decentraland_app_config
                            .arguments
                            .scene_unload_extra_distance
                            .unwrap_or(
                                decentraland_app_config
                                    .app_config
                                    .scene_unload_extra_distance,
                            )
                    },
                    load_imposter: if decentraland_app_config.arguments.launch.preview {
                        // preview renders no imposters; a far distance keeps the fog off the
                        // scene
                        99999.0
                    } else {
                        decentraland_app_config.app_config.imposter_range()
                    },
                    ring: 0.0,
                    stand_ins: true,
                };
                distance.set_ring(&decentraland_app_config.app_config);
                distance
            })
            // the host page's analytics session (web), else one per engine run
            .insert_resource(SegmentConfig::new(
                decentraland_app_config.app_config.user_id.clone(),
                decentraland_app_config
                    .arguments
                    .client
                    .session_id
                    .clone()
                    .unwrap_or_else(|| Uuid::new_v4().to_string()),
                version_hash,
                decentraland_app_config
                    .arguments
                    .client
                    .campaign_anon_user_id
                    .clone(),
                show_out_of_bounds,
            ));

        if decentraland_app_config.arguments.no_gltf {
            app.insert_resource(NoGltf(true));
        }

        // Purple background matching loading_background.png to avoid white flash on startup
        #[cfg(not(target_arch = "wasm32"))]
        app.insert_resource(ClearColor(Color::srgb(0.6, 0.1, 0.8)));

        let mut startup_scenes = decentraland_app_config.arguments.startup_scenes();

        if let Some(source) = decentraland_app_config.arguments.ui_scene() {
            app.insert_resource(NativeUi {
                login: decentraland_app_config.arguments.login,
                chat: decentraland_app_config.arguments.chat,
                loading_scene: decentraland_app_config.arguments.loading_scene,
            });
            startup_scenes.insert(
                0,
                StartupScene {
                    source: source.to_owned(),
                    super_user: true,
                    preview: decentraland_app_config.arguments.startup_scenes_preview,
                    hot_reload: None,
                    hash: None,
                    failed: false,
                    flagged: false,
                },
            );
        } else {
            app.insert_resource(NativeUi {
                login: true,
                chat: true,
                loading_scene: true,
            });
        }

        if decentraland_app_config.arguments.test_mode() {
            // Capture scene UI, without application chrome or a changing build SHA.
            app.insert_resource(NativeUi {
                login: false,
                chat: false,
                loading_scene: false,
            });
        }

        // POC: the react-web overlay is the HUD — turn off the engine's native UI so it doesn't
        // render its own login/chat/etc. behind the webview. (Overrides the inserts above.)
        // Test mode already hides native UI above. An explicit --system-scene keeps it;
        // the HUD plugin is skipped in both cases.
        #[cfg(all(not(target_arch = "wasm32"), feature = "react-hud-cef"))]
        if decentraland_app_config.arguments.hud && !decentraland_app_config.arguments.test_mode() {
            app.insert_resource(NativeUi {
                login: false,
                chat: false,
                loading_scene: false,
            });
        }

        // the global portables the flag lists join a session that names no portables of its own,
        // outside the editor and a preview, so no quest runs while building a scene, and outside
        // tests and the autopilot, so their runs don't change with the flag
        let arguments = &decentraland_app_config.arguments;
        if arguments.launch.portables.is_none()
            && !arguments.client.editor
            && !arguments.launch.preview
            && !arguments.test_mode()
            && !arguments.client.autopilot
            && !startup_scenes.is_empty()
        {
            app.add_systems(Update, add_flagged_portables);
        }

        if !startup_scenes.is_empty() {
            app.add_systems(Update, process_startup_scenes);
            info!("spawning {} startup scenes", startup_scenes.len());
            app.insert_resource(StartupScenes {
                scenes: startup_scenes,
            });
        }

        // the shared launch options' resources and plugins (src/launch.rs)
        launch::apply(
            &mut app,
            &decentraland_app_config.arguments.launch,
            &decentraland_app_config.app_config,
            &boot_server,
        );
        launch::apply_client(
            &mut app,
            &decentraland_app_config.arguments.launch,
            &decentraland_app_config.arguments.client,
            &decentraland_app_config.app_config,
        );
        if decentraland_app_config.arguments.client.autopilot {
            let arguments = &decentraland_app_config.arguments;
            let measure =
                arguments.csv.is_some() || (arguments.perf_stream.is_some() && arguments.perf_csv);
            app.insert_resource(common::autopilot::Autopilot { measure })
                .init_resource::<common::autopilot::AutopilotPhase>()
                .add_plugins(autopilot::AutopilotPlugin);
            match arguments.client.autopilot_walk_to.as_deref() {
                Some(to) if measure => match IVec2Arg::from_str(to) {
                    Ok(IVec2Arg(to)) => {
                        app.insert_resource(autopilot::walk::AutopilotWalk { to });
                    }
                    // a run that stood still instead would be measured as the walk
                    Err(e) => {
                        error!(
                            target: common::autopilot::LOG_TARGET,
                            "autopilot walk target '{to}' is not a parcel as x,y: {e}"
                        );
                        app.insert_resource(common::autopilot::AutopilotPhase::Ending {
                            exit_code: 1,
                        });
                    }
                },
                Some(_) => warn!(
                    "--autopilot-walk-to has no effect without --csv: the run ends once it arrives"
                ),
                None => (),
            }
            match arguments.client.autopilot_avatars {
                Some(count) if measure => match system_api_types::launch_options::crowd(count) {
                    Ok(count) => {
                        app.insert_resource(common::autopilot::AutopilotCrowd { count });
                    }
                    // the web's value skips the native flag's check; a smaller crowd than asked
                    // would be measured as the one asked for
                    Err(reason) => {
                        error!(target: common::autopilot::LOG_TARGET, "autopilot crowd: {reason}");
                        app.insert_resource(common::autopilot::AutopilotPhase::Ending {
                            exit_code: 1,
                        });
                    }
                },
                Some(_) => warn!(
                    "--autopilot-avatars has no effect without --csv: no crowd spawns in a warm-up"
                ),
                None => (),
            }
            // the autopilot's CSV (perf_output follows its phase): `--csv`, or on the web the
            // page's `csv` stream, which `perfCsv` asks for
            #[cfg(not(target_arch = "wasm32"))]
            let destination = arguments.csv.clone().map(CsvDestination::file);
            #[cfg(target_arch = "wasm32")]
            let destination = (arguments.perf_stream.is_some() && arguments.perf_csv)
                .then(CsvDestination::stream);
            if let Some(destination) = destination {
                app.add_plugins(CsvPlugin { destination });
            }
        } else {
            if decentraland_app_config.arguments.csv.is_some() {
                warn!("--csv has no effect without --autopilot: no CSV is written");
            }
            if decentraland_app_config
                .arguments
                .client
                .autopilot_walk_to
                .is_some()
            {
                warn!("--autopilot-walk-to has no effect without --autopilot: nothing walks");
            }
            if decentraland_app_config
                .arguments
                .client
                .autopilot_avatars
                .is_some()
            {
                warn!("--autopilot-avatars has no effect without --autopilot: no crowd spawns");
            }
        }

        // add AppConfig as a resource
        app.insert_resource(decentraland_app_config.app_config.audio.clone());
        app.insert_resource(boot_location);
        app.insert_resource(decentraland_app_config.app_config);

        // Plugins
        app.add_plugins((memory::MemoryStatusPlugin, gpu_memory::GpuMemoryPlugin))
            .add_plugins(SceneRunnerPlugin)
            .add_plugins(AVPlayerPlugin)
            .add_plugins(RestrictedActionsPlugin)
            .add_plugins(UtilsPlugin)
            .add_plugins(InputManagerPlugin)
            // before VisualsPlugin: its stars graph edge needs the highlight node SceneBoundPlugin adds
            .add_plugins(SceneBoundPlugin)
            .add_plugins(UserInputPlugin)
            .add_plugins(UiCorePlugin)
            .add_plugins(SystemUiPlugin)
            .add_plugins(ConsolePlugin {
                add_bevy_console: true,
            })
            .add_plugins(VisualsPlugin)
            .add_plugins(WalletPlugin)
            .add_plugins(CommsPlugin)
            .add_plugins(SocialPlugin)
            .add_plugins(BanBlockPlugin)
            .add_plugins(ImageProcessingPlugin)
            .add_plugins(NftShapePlugin)
            .add_plugins(TweenPlugin)
            .add_plugins(CollectiblesPlugin)
            .add_plugins(TextureCameraPlugin)
            .add_plugins(CameraReelPlugin)
            .add_plugins(SystemBridgePlugin { bare: false })
            .add_plugins(world_state::WorldStatePlugin)
            .add_plugins(deep_link::DeepLinkPlugin)
            .add_plugins(SceneInspectorPlugin)
            .add_plugins(EmbedAssetsPlugin)
            .add_plugins(ParticleSystemPlugin)
            .add_plugins(LivestreamManagerPlugin)
            .add_plugins(media::plugin::MediaPlugin);

        if !decentraland_app_config.arguments.launch.preview {
            app.add_plugins(DclImposterPlugin {
                zip_output: None,
                download: true,
            });
        }
        if !decentraland_app_config.arguments.no_avatar {
            app.add_plugins(AvatarPlugin);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(crashed) = decentraland_app_config.crash_file {
            if let Ok(file) = std::path::Path::canonicalize(&crashed) {
                app.add_plugins(CrashReportPlugin { file });
            }
        }

        app.add_plugins(automation::AutomationPlugin);
        #[cfg(not(target_arch = "wasm32"))]
        {
            // only when a token is given, and then only the token-checked methods that run
            // console commands: Bevy's own remote methods (`bevy/query`, `bevy/insert`, ...)
            // check no token, so they are never served
            #[cfg(feature = "remote")]
            if let Some(server) = decentraland_app_config.arguments.automation.server() {
                app.add_plugins(server);
            }
        }
        #[cfg(feature = "bevy_mesh_picking_backend")]
        app.add_plugins(MeshPickingPlugin);

        // Analytics plugins
        app.add_plugins(MetricsPlugin);

        if decentraland_app_config.arguments.test_scenes.is_some() {
            app.add_plugins(AutomaticTestingPlugin);
        }

        // the GPU frame time (`common::gpu_time::GPU_FRAME_TIME`), in every build of the rendering
        // clients; after every plugin that adds a render-graph node, which its brackets enclose
        // (the first render frame warns, under `gpu_time`, about any node they do not)
        app.add_plugins(GpuTimePlugin);

        // what the explorer measures about itself: the sampler, the frame-time breakdown and their
        // debug panel section; with the `performance-profiler` feature, the scope profiler, Bevy's
        // per-pass render timings (not in a `tracy` build, whose GPU context they would double)
        // and its system information on Windows and Linux
        app.add_plugins(client_window_focus::ClientWindowFocusPlugin);
        app.add_plugins(perf::PerformanceMonitoringPlugin);
        #[cfg(all(
            feature = "performance-profiler",
            not(feature = "tracy"),
            not(target_arch = "wasm32")
        ))]
        app.add_plugins(bevy::render::diagnostic::RenderDiagnosticsPlugin);
        #[cfg(all(feature = "performance-profiler", any(windows, target_os = "linux")))]
        app.add_plugins(bevy::diagnostic::SystemInformationDiagnosticsPlugin);

        // Systems
        app.configure_sets(Startup, SetupSets::Init.before(SetupSets::Main));
        app.add_systems(Startup, setup.in_set(SetupSets::Init));
        app.add_systems(Startup, save_fresh_user_id);
        #[cfg(target_os = "linux")]
        app.add_plugins((
            WaylandWindowPlugin,
            wayland_clipboard::WaylandClipboardPlugin,
        ));

        // Commands
        app.add_console_command::<ChangeLocationCommand, _>(change_location);
        app.add_console_command::<SceneDistanceCommand, _>(scene_distance);
        app.add_console_command::<LockPreviewCommand, _>(lock_preview);
        app.add_console_command::<UnlockPreviewCommand, _>(unlock_preview);
        app.add_console_command::<SceneThreadsCommand, _>(scene_threads);
        app.add_console_command::<FpsCommand, _>(set_fps);
        app.add_console_command::<SessionGraphicsCommand, _>(session_graphics);
        app.add_console_command::<RunOverridesCommand, _>(run_overrides);
        app.add_debug_section(DebugSection {
            title: "Run overrides",
            query: "/run_overrides",
            fields: &[("In force: field run (player)", "summary")],
            actions: &[("Clear all", "/run_overrides clear all")],
            inputs: &[],
        });
        app.add_plugins(debug_panel::MemoryDebugPanelPlugin);
        app.add_plugins(logging::LogLevelsDebugPanelPlugin);

        run_schedules_in_order(&mut app, InOrderSchedules::Small);

        app
    }
}

/// The schedules [`run_schedules_in_order`] runs one system after another.
pub enum InOrderSchedules {
    /// The main schedules other than `First` and `PostUpdate`: `PostUpdate`'s systems (transform
    /// propagation, visibility) are large enough to gain from the compute threads.
    Small,
    /// Every main schedule, and the ones Bevy runs inside them (state transitions, the fixed
    /// timestep, transform propagation): a server's systems are all small.
    All,
}

/// Runs `schedules` one system after another, on the thread that runs the schedule (the engine
/// worker on the web). Most of their systems take microseconds, and handing each to a compute
/// thread and waiting for it costs more than running it. Called once the plugins are added, so
/// each schedule exists with its systems.
pub fn run_schedules_in_order(app: &mut App, schedules: InOrderSchedules) {
    use bevy::{
        app::{
            FixedFirst, FixedLast, FixedPostUpdate, FixedPreUpdate, FixedUpdate, RunFixedMainLoop,
            SpawnScene,
        },
        ecs::schedule::{ExecutorKind, Schedule},
        state::state::StateTransition,
        transform::plugins::PropagateTransforms,
    };

    let in_order = |schedule: &mut Schedule| {
        schedule.set_executor_kind(ExecutorKind::SingleThreaded);
    };
    app.edit_schedule(PreUpdate, in_order)
        .edit_schedule(RunFixedMainLoop, in_order)
        .edit_schedule(Update, in_order)
        .edit_schedule(SpawnScene, in_order)
        .edit_schedule(Last, in_order);
    if let InOrderSchedules::All = schedules {
        app.edit_schedule(First, in_order)
            .edit_schedule(StateTransition, in_order)
            .edit_schedule(FixedFirst, in_order)
            .edit_schedule(FixedPreUpdate, in_order)
            .edit_schedule(FixedUpdate, in_order)
            .edit_schedule(FixedPostUpdate, in_order)
            .edit_schedule(FixedLast, in_order)
            .edit_schedule(PostUpdate, in_order)
            .edit_schedule(PropagateTransforms, in_order);
    }
}

fn save_fresh_user_id(config: Res<AppConfig>) {
    if config.is_fresh_user_id {
        config.save();
    }
}

fn setup(
    mut commands: Commands,
    mut player_resource: ResMut<PrimaryPlayerRes>,
    mut cam_resource: ResMut<PrimaryCameraRes>,
    config: Res<AppConfig>,
    boot_location: Res<BootLocation>,
    testing: Res<TestingData>,
) {
    info!("main::setup");
    // create the main player
    let player_id = commands
        .spawn((
            Transform::from_translation(Vec3::new(
                8.0 + 16.0 * boot_location.parcel.x as f32,
                8.0,
                -8.0 + -16.0 * boot_location.parcel.y as f32,
            )),
            Visibility::default(),
            config.player_settings.clone(),
            OutOfWorld::default(),
            AvatarDynamicState::default(),
            HeadSync::default(),
            PointAtSync::default(),
            GroundCollider::default(),
            Propagate(RenderLayers::default()),
        ))
        .id();
    if boot_location.explicit {
        commands.insert_resource(RealmInitialLocation::Parcel {
            parcel: boot_location.parcel,
            spawn_point: None,
        });
    }

    // add a camera
    let camera_id = commands
        .spawn((
            Camera3d::default(),
            Camera {
                hdr: true,
                // Scene tests keep the simulation camera but render only their
                // explicit snapshot cameras, avoiding an unused software-rendered view.
                is_active: testing.test_scenes.is_none(),
                ..Default::default()
            },
            default_camera_components(),
            // the jump marker projects onto the depth prepass; the graphics settings add the
            // normal prepass while the avatar outline is on
            DepthPrepass,
            Projection::from(PerspectiveProjection {
                far: 100000.0,
                ..Default::default()
            }),
            PrimaryCamera::default(),
            GROUND_RENDERLAYER.with(0),
        ))
        .id();
    commands.send_event(NewCameraEvent(camera_id));
    player_resource.0 = player_id;
    cam_resource.0 = camera_id;
}

fn update_app_config_from_arguments(
    base_app_config: &mut AppConfig,
    arguments: &DecentralandArguments,
) {
    // these settings flags hold for this run only: the config file keeps the player's values
    let flags = [
        arguments.vsync.map(ConfigValue::Vsync),
        arguments.fps_target.map(ConfigValue::FpsTarget),
        arguments
            .no_fog
            .then_some(ConfigValue::Fog(FogSetting::Off)),
        arguments.scene_threads.map(ConfigValue::SceneThreads),
        arguments.scene_imposter_bake.map(ConfigValue::ImposterBake),
        arguments
            .scene_imposter_distances
            .clone()
            .map(|distances| ConfigValue::ImposterDistances(cover_imposter_mips(distances))),
        arguments
            .scene_imposter_multisample
            .map(|on| ConfigValue::ImposterMultisample {
                on,
                amount: base_app_config.scene_imposter_multisample_amount,
            }),
        arguments
            .sysinfo_visible
            .then_some(ConfigValue::SysinfoVisible(true)),
        arguments
            .scene_log_to_console
            .then_some(ConfigValue::SceneLogToConsole(true)),
    ];
    for value in flags.into_iter().flatten() {
        base_app_config.override_for_run(value);
    }

    base_app_config.scene_imposter_distances = cover_imposter_mips(std::mem::take(
        &mut base_app_config.scene_imposter_distances,
    ));
}

/// Each imposter distance at least as far as the diagonal of its level's tile.
fn cover_imposter_mips(distances: Vec<f32>) -> Vec<f32> {
    distances
        .into_iter()
        .enumerate()
        .map(|(ix, d)| {
            let edge_distance = (1 << ix) as f32 * PARCEL_SIZE;
            let diagonal_distance = (edge_distance * edge_distance * 2.0).sqrt();
            // println!("[{ix}] -> {}", d.max(diagonal_distance));
            d.max(diagonal_distance)
        })
        .collect()
}

#[cfg(not(target_arch = "wasm32"))]
fn desktop_default_plugins(decentraland_app_config: &DecentralandAppConfig) -> PluginGroupBuilder {
    // Compute runs both worlds' parallel systems and `par_iter` work, so it is sized from the core
    // count, not from what IO and async leave over (bevy assigns those first).
    let compute_threads = decentraland_app_config
        .arguments
        .launch
        .compute_threads
        .unwrap_or_else(|| (bevy::tasks::available_parallelism() / 2).clamp(2, 8));
    DefaultPlugins
        .set(TaskPoolPlugin {
            task_pool_options: TaskPoolOptions {
                async_compute: TaskPoolThreadAssignmentPolicy {
                    min_threads: 2,
                    max_threads: 8,
                    percent: 0.25,
                    on_thread_spawn: None,
                    on_thread_destroy: None,
                },
                io: TaskPoolThreadAssignmentPolicy {
                    min_threads: 8,
                    max_threads: 8,
                    percent: 0.25,
                    on_thread_spawn: None,
                    on_thread_destroy: None,
                },
                compute: TaskPoolThreadAssignmentPolicy {
                    min_threads: compute_threads,
                    max_threads: compute_threads,
                    percent: 0.25,
                    on_thread_spawn: None,
                    on_thread_destroy: None,
                },
                ..Default::default()
            },
        })
        .set(WindowPlugin {
            primary_window: Some(Window {
                title: "Decentraland Web Explorer".to_owned(),
                present_mode: if decentraland_app_config.app_config.graphics.vsync {
                    PresentMode::AutoVsync
                } else {
                    PresentMode::AutoNoVsync
                },
                // Keep the same aspect ratio without spending CI's software renderer
                // on a full-size player view. Snapshot windows remain 256x256.
                resolution: if decentraland_app_config.arguments.test_scenes.is_some() {
                    WindowResolution::new(320.0, 180.0).with_scale_factor_override(1.0)
                } else {
                    WindowResolution::new(1280.0, 720.0)
                },
                ..Default::default()
            }),
            ..Default::default()
        })
        .disable::<LogPlugin>()
        .set(bevy::asset::AssetPlugin {
            // we manage asset server loads via ipfs module, so we don't need this protection
            unapproved_path_mode: bevy::asset::UnapprovedPathMode::Allow,
            ..Default::default()
        })
        .set(
            bevy::gltf::GltfPlugin::default()
                .with_uri_resolver(std::sync::Arc::new(ipfs::ipfs_path::resolve_content_uri))
                .with_image_path(std::sync::Arc::new(ipfs::ipfs_path::gltf_image_path)),
        )
        .build()
        .add_before::<bevy::asset::AssetPlugin>(IpfsIoPlugin {
            preview: decentraland_app_config.arguments.launch.preview,
            starting_realm: Some(map_realm_name(&decentraland_app_config.starting_realm())),
            content_server_override: decentraland_app_config.boot_content_server(),
            num_slots: decentraland_app_config.app_config.max_concurrent_remotes,
        })
        .add_before::<IpfsIoPlugin>(NftReaderPlugin)
}

#[cfg(target_arch = "wasm32")]
fn wasm_default_plugins(decentraland_app_config: &DecentralandAppConfig) -> PluginGroupBuilder {
    // The compute and async compute pools have real threads on the web (the page's compute and
    // async workers; the async pool's `spawn` runs futures there). The io pool and
    // `TaskPool::spawn` run their tasks on the engine worker's event loop, so one nominal thread
    // each.
    let fixed = |n: usize| TaskPoolThreadAssignmentPolicy {
        min_threads: n,
        max_threads: n,
        percent: 1.0,
        on_thread_spawn: None,
        on_thread_destroy: None,
    };
    let compute_threads = decentraland_app_config.compute_threads.max(1);
    DefaultPlugins
        .set(TaskPoolPlugin {
            task_pool_options: TaskPoolOptions {
                min_total_threads: compute_threads + 2,
                max_total_threads: compute_threads + 2,
                io: fixed(1),
                async_compute: fixed(1),
                compute: fixed(compute_threads),
            },
        })
        .set(RenderPlugin {
            render_creation: RenderCreation::WebWorker,
            pipeline_compilation_mode: PipelineCompilationMode::async_with_handler(PipelineHandler),
            ..default()
        })
        .set(WindowPlugin {
            primary_window: Some(Window {
                canvas: Some("#mygame-canvas".into()),
                fit_canvas_to_parent: true,
                ..default()
            }),
            ..Default::default()
        })
        .set(AssetPlugin {
            // we manage asset server loads via ipfs module, so we don't need this protection
            wasm_loader_handle: decentraland_app_config.wasm_loader_handle.clone(),
            unapproved_path_mode: bevy::asset::UnapprovedPathMode::Allow,
            ..Default::default()
        })
        .set(
            bevy::gltf::GltfPlugin::default()
                .with_uri_resolver(std::sync::Arc::new(ipfs::ipfs_path::resolve_content_uri))
                .with_image_path(std::sync::Arc::new(ipfs::ipfs_path::gltf_image_path)),
        )
        .disable::<LogPlugin>()
        // `engine_run` sets the console panic hook itself and, with a benchmark stream, chains the
        // stream's hand-over ahead of it; this plugin would replace both with the console hook
        .disable::<bevy::app::PanicHandlerPlugin>()
        .add_before::<AssetPlugin>(IpfsIoPlugin {
            preview: decentraland_app_config.arguments.launch.preview,
            starting_realm: Some(map_realm_name(&decentraland_app_config.starting_realm())),
            content_server_override: decentraland_app_config.boot_content_server(),
            num_slots: decentraland_app_config.app_config.max_concurrent_remotes,
        })
        .add_before::<IpfsIoPlugin>(NftReaderPlugin)
}

/// `{os}-{DISTRIBUTION}` natively; wasm32-unknown-unknown has no os name (`std::env::consts::OS`
/// is empty), so the web is just `web`.
#[cfg(all(not(debug_assertions), not(target_arch = "wasm32")))]
fn platform() -> String {
    format!("{}-{DISTRIBUTION}", std::env::consts::OS)
}
#[cfg(all(not(debug_assertions), target_arch = "wasm32"))]
fn platform() -> String {
    DISTRIBUTION.to_owned()
}

pub fn version() -> String {
    #[cfg(not(debug_assertions))]
    return format!(
        "bevy-{}-{}{}",
        platform(),
        env!("BEVY_EXPLORER_VERSION"),
        (env!("BEVY_EXPLORER_LOCAL_MODIFICATION") == "true")
            .then_some(format!("-{}", build_time_utc!("%Y-%m-%d %H:%M")))
            .unwrap_or_default()
    );

    #[cfg(debug_assertions)]
    "debug".to_string()
}

#[cfg(target_os = "linux")]
struct WaylandWindowPlugin;

#[cfg(target_os = "linux")]
impl Plugin for WaylandWindowPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(PreUpdate, mark_wayland_window);
    }
}

/// Marks the primary window with [`common::structs::WaylandWindow`] when winit created it on
/// Wayland, and downgrades exclusive fullscreen to borderless fullscreen because Wayland has no
/// exclusive fullscreen mode. Runs in [`PreUpdate`] so settings and input systems in [`Update`]
/// see the marker on the first frame.
#[cfg(target_os = "linux")]
fn mark_wayland_window(
    mut commands: Commands,
    mut windows: Query<
        (Entity, &mut Window, &bevy::window::RawHandleWrapper),
        (
            With<bevy::window::PrimaryWindow>,
            Added<bevy::window::RawHandleWrapper>,
        ),
    >,
) {
    for (entity, mut window, handle) in &mut windows {
        if matches!(
            handle.get_display_handle(),
            winit::raw_window_handle::RawDisplayHandle::Wayland(_)
        ) {
            commands
                .entity(entity)
                .insert(common::structs::WaylandWindow);
            if matches!(window.mode, bevy::window::WindowMode::Fullscreen(..)) {
                window.mode = bevy::window::WindowMode::BorderlessFullscreen(
                    bevy::window::MonitorSelection::Current,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    /// A launch with the react HUD, as main.rs marks one without `--system-scene`.
    fn hud_launch(flags: &[&str]) -> DecentralandArguments {
        let mut arguments = DecentralandArguments::try_parse_from(
            ["decentra-bevy"].into_iter().chain(flags.iter().copied()),
        )
        .unwrap();
        arguments.hud = true;
        arguments
    }

    #[test]
    fn a_launch_realm_nothing_vouches_for_waits_for_the_player() {
        let trusted = |realm: &str| realm != "https://realm.example";
        assert!(hud_launch(&["--realm", "https://realm.example"]).realm_awaits_consent(trusted));
        assert!(
            hud_launch(&["--realm", "https://realm.example", "--position", "1,2"])
                .realm_awaits_consent(trusted)
        );
        // a realm the rule trusts, and a launch that names none (the home realm is never asked about)
        assert!(!hud_launch(&["--realm", "boedo.dcl.eth"]).realm_awaits_consent(trusted));
        assert!(!hud_launch(&[]).realm_awaits_consent(|_| false));
        assert!(!hud_launch(&["--position", "1,2"]).realm_awaits_consent(|_| false));
    }

    #[test]
    fn a_content_server_override_does_not_let_the_realm_skip_the_question() {
        let trusted = |realm: &str| realm != "https://realm.example";
        let untrusted = hud_launch(&[
            "--realm",
            "https://realm.example",
            "--content-server",
            "http://127.0.0.1:5000",
        ]);
        assert!(untrusted.realm_awaits_consent(trusted));
        // and it holds nothing by itself
        let named = hud_launch(&[
            "--realm",
            "boedo.dcl.eth",
            "--content-server",
            "http://127.0.0.1:5000",
        ]);
        assert!(!named.realm_awaits_consent(trusted));
        let home = hud_launch(&["--content-server", "http://127.0.0.1:5000"]);
        assert!(!home.realm_awaits_consent(|_| false));
    }

    #[test]
    fn local_development_and_runs_with_nobody_to_ask_are_not_held() {
        let never = |_: &str| false;
        for flag in ["--preview", "--editor", "--autopilot", "--testing"] {
            let arguments = hud_launch(&["--realm", "https://realm.example", flag]);
            assert!(!arguments.realm_awaits_consent(never), "{flag}");
        }
        // no react HUD (an explicit --system-scene): nothing could show the question
        let mut no_hud = hud_launch(&["--realm", "https://realm.example"]);
        no_hud.hud = false;
        assert!(!no_hud.realm_awaits_consent(never));
    }

    #[test]
    fn the_settings_flags_hold_for_the_run_and_are_never_saved() {
        let player = AppConfig::default();
        let arguments = DecentralandArguments::try_parse_from([
            "decentra-bevy",
            "--fps",
            "1000",
            "--vsync",
            "false",
            "--no_fog",
            "--threads",
            "9",
            "--impost",
            "50,60",
            "--impost_multi",
            "true",
            "--bake",
            "f",
            "--sysinfo",
            "--scene_log_to_console",
        ])
        .unwrap();
        let mut config = player.clone();
        update_app_config_from_arguments(&mut config, &arguments);

        assert_eq!(config.graphics.fps_target, 1000);
        assert!(!config.graphics.vsync);
        assert_eq!(config.graphics.fog, FogSetting::Off);
        assert_eq!(config.scene_threads, 9);
        assert_eq!(config.scene_imposter_distances, vec![50.0, 60.0]);
        assert!(config.scene_imposter_multisample);
        assert!(config.scene_imposter_bake == SceneImposterBake::FullSpeed);
        assert!(config.sysinfo_visible && config.scene_log_to_console);
        assert_eq!(
            serde_json::to_value(config.saved()).unwrap(),
            serde_json::to_value(&player).unwrap()
        );
    }
}
