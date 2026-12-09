//! What each launch option DOES — once, for every binary. `LaunchOptions` / `ClientOptions`
//! (crates/system_api_types) declare the options; this is where they take effect, so a binary
//! that flattens a struct (native, headless) or deserialises it (web) gets each option's
//! behaviour by calling the two phases below rather than re-implementing them:
//!
//! 1. [`latch`] before anything else — process-wide globals that url composition reads
//! 2. [`apply`] (every binary) and [`apply_client`] (the rendering clients: native and web) at
//!    app assembly — resources and plugins
//!
//! An option never writes into the app config, which is persisted: where one overrides a
//! config setting, `apply` reads the option first and the config second. Each `apply`
//! destructures its struct without `..`, so a new field fails to compile until it is given a
//! meaning here (or, for the destination and scene set, explicitly left to the binary).

use std::str::FromStr;

use bevy::{
    diagnostic::{EntityCountDiagnosticsPlugin, FrameTimeDiagnosticsPlugin, LogDiagnosticsPlugin},
    prelude::*,
    render::render_asset::RenderAssetBytesPerFrame,
};
use common::structs::{AppConfig, EditorMode, IVec2Arg, PreviewMode, WorldHold};
use system_api_types::{
    launch_options::{ClientOptions, LaunchOptions},
    services::{HeadlessServiceOverrides, Service},
};

/// The base domain every backend host composes from — so this runs before
/// `AppConfig::default()`, which composes the default realm. Also rejects an unparseable
/// position up front, rather than silently spawning at the home parcel. `headless` is the
/// headless binary's own service overrides; the rendering clients have none.
pub fn latch(
    launch: &LaunchOptions,
    headless: Option<&HeadlessServiceOverrides>,
) -> Result<(), String> {
    if let Some(position) = &launch.position {
        IVec2Arg::from_str(position).map_err(|e| format!("--position {position}: {e}"))?;
    }
    if let Some(domain) = &launch.base_domain {
        common::base_domain::set(domain)?;
    }
    if let Some(gateway) = &launch.gateway {
        common::base_domain::set_gateway(gateway)?;
    }
    common::base_domain::set_services(service_overrides(launch, headless))
}

/// The service overrides [`latch`] sets: the shared ones and the headless binary's own.
fn service_overrides<'a>(
    launch: &'a LaunchOptions,
    headless: Option<&'a HeadlessServiceOverrides>,
) -> impl Iterator<Item = (Service, &'a str)> {
    launch.services.iter().chain(
        headless
            .into_iter()
            .flat_map(HeadlessServiceOverrides::iter),
    )
}

/// `boot_server` is the realm the binary decided to boot into (mapped through
/// `map_realm_name`), `config` the app config the options override.
pub fn apply(app: &mut App, launch: &LaunchOptions, config: &AppConfig, boot_server: &str) {
    let LaunchOptions {
        // the destination is the binary's: boot server / location, the IpfsIoPlugin's realm
        // and content server
        realm: _,
        position: _,
        content_server: _,
        // the startup scenes are the binary's
        portables: _,
        bundled_portables: _,
        // latch
        base_domain: _,
        gateway: _,
        services: _,
        preview,
        log_fps,
    } = launch;

    app.insert_resource(PreviewMode {
        server: preview.then(|| boot_server.to_owned()),
        is_preview: *preview,
        preview_parcel: None,
    });

    // the frame rate and the entity count diagnostics, in every build
    if !app.is_plugin_added::<FrameTimeDiagnosticsPlugin>() {
        app.add_plugins(FrameTimeDiagnosticsPlugin::default());
    }
    app.add_plugins(EntityCountDiagnosticsPlugin);
    if log_fps.unwrap_or(config.graphics.log_fps) {
        app.add_plugins(LogDiagnosticsPlugin::default());
    }
}

/// Checks the self-preview lists and inserts the session.
fn start_self_preview(
    app: &mut App,
    collections: Option<&str>,
    wearables: Option<&str>,
    emotes: Option<&str>,
    force_open_backpack: bool,
) {
    let (self_preview, warnings) =
        restricted_actions::self_preview::from_launch(collections, wearables, emotes);
    for warning in warnings {
        warn!("{warning}");
    }
    app.insert_resource(self_preview);
    if force_open_backpack {
        app.insert_resource(restricted_actions::self_preview::ForceOpenBackpack::default());
    }
}

/// `launch` for the shared options' client-only effects.
pub fn apply_client(
    app: &mut App,
    launch: &LaunchOptions,
    client: &ClientOptions,
    config: &AppConfig,
) {
    let ClientOptions {
        // the scene set is the binary's: the ui scene and the startup scenes
        system_scene: _,
        // mapped onto the launch options before they are latched (main.rs)
        deep_link: _,
        editor,
        hold_world,
        // seed the analytics common fields (lib.rs SegmentConfig)
        session_id: _,
        campaign_anon_user_id: _,
        referrer,
        imposter_source,
        bevy_variants,
        gpu_bytes_per_frame,
        // sizes the task pool, which exists before plugins run (lib.rs desktop_default_plugins;
        // web.rs engine_start spawns the workers)
        compute_threads: _,
        // the app assembly (lib.rs) inserts `common::autopilot::Autopilot`: only it knows the
        // CSV destination, a native flag or a web page param
        autopilot: _,
        // the app assembly (lib.rs) inserts `AutopilotWalk` and `AutopilotCrowd` with the autopilot,
        // in a measured run only
        autopilot_walk_to: _,
        autopilot_avatars: _,
        ff,
        self_preview_builder_collections,
        self_preview_wearables,
        self_preview_emotes,
        force_open_backpack,
    } = client;

    start_self_preview(
        app,
        self_preview_builder_collections.as_deref(),
        self_preview_wearables.as_deref(),
        self_preview_emotes.as_deref(),
        *force_open_backpack,
    );

    // the flags the engine reads from the feature-flags service, under this option's overrides
    app.add_plugins(common::feature_flags::FeatureFlagsPlugin {
        overrides: ff.clone(),
    });

    app.insert_resource(EditorMode(*editor));

    app.insert_resource(system_ui::referral::LaunchReferrer::from_option(
        referrer.as_deref(),
    ));

    // preview mode refuses realm changes, so nothing could ever release the hold
    if *hold_world && !launch.preview {
        app.insert_resource(WorldHold);
    }

    if let Some(source) = imposter_source {
        imposters::imposter_spec::set_source(source);
    }

    let abgen_cdn = common::base_domain::Service::AbgenCdn;
    let routing = bevy_variants_routing(
        bevy_variants.as_deref(),
        config.bevy_variants_url.as_deref(),
        common::base_domain::service_override(abgen_cdn),
        common::base_domain::service(abgen_cdn),
    );
    if let Some(ipfs) = app.world().get_resource::<ipfs::IpfsResource>() {
        let base = (!routing.base.trim().eq_ignore_ascii_case("off")).then_some(&*routing.base);
        // the flags plugin is added above, so a base left to the flag settles
        if routing.flag_may_route {
            ipfs.route_bevy_variants_by_flag(base, routing.source);
        } else {
            ipfs.set_bevy_variants_base(base, routing.source);
        }
    }

    let gpu_bytes_per_frame = gpu_bytes_per_frame.unwrap_or(config.graphics.gpu_bytes_per_frame);
    if gpu_bytes_per_frame > 0 {
        app.insert_resource(RenderAssetBytesPerFrame::new_with_priorities(
            gpu_bytes_per_frame,
        ));
    }
}

/// Where the Bevy variants start in a session.
#[derive(Debug, PartialEq)]
struct BevyVariantsRouting {
    /// A base url, or `off`.
    base: String,
    /// What set it.
    source: &'static str,
    /// Whether it waits for the endpoint flag, as the flag's fallback.
    flag_may_route: bool,
}

/// Launch options first: `bevy_variants`, then an `abgen_cdn` service override; both settle the
/// base at launch. Otherwise the endpoint flag settles it once the flags are read, falling back
/// to the config field, else to the `abgen_cdn` service composed for the base domain.
fn bevy_variants_routing(
    launch_option: Option<&str>,
    config: Option<&str>,
    abgen_cdn_override: Option<&str>,
    abgen_cdn: String,
) -> BevyVariantsRouting {
    let pinned = |base: &str, source| BevyVariantsRouting {
        base: base.to_owned(),
        source,
        flag_may_route: false,
    };
    if let Some(base) = launch_option {
        pinned(base, "launch option")
    } else if let Some(base) = abgen_cdn_override {
        pinned(base, "`abgen_cdn` service override")
    } else if let Some(base) = config {
        BevyVariantsRouting {
            base: base.to_owned(),
            source: "config",
            flag_may_route: true,
        }
    } else {
        BevyVariantsRouting {
            base: abgen_cdn,
            source: "the `abgen_cdn` service for the base domain",
            flag_may_route: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::self_preview::SelfPreview;

    const CDN: &str = "https://abgen-cdn.decentraland.org";

    fn routing(
        launch_option: Option<&str>,
        config: Option<&str>,
        abgen_cdn_override: Option<&str>,
    ) -> BevyVariantsRouting {
        bevy_variants_routing(launch_option, config, abgen_cdn_override, CDN.to_owned())
    }

    #[test]
    fn launch_options_pin_the_bevy_variants_base_and_the_flag_outranks_the_config() {
        let option = routing(
            Some("https://a.example"),
            Some("off"),
            Some("https://c.example"),
        );
        assert_eq!(
            (option.base.as_str(), option.source, option.flag_may_route),
            ("https://a.example", "launch option", false)
        );
        let overridden = routing(None, Some("off"), Some("https://c.example"));
        assert_eq!(
            (overridden.base.as_str(), overridden.flag_may_route),
            ("https://c.example", false)
        );
        // the config field is only the flag's fallback
        let config = routing(None, Some("off"), None);
        assert_eq!((config.base.as_str(), config.flag_may_route), ("off", true));
        let unpinned = routing(None, None, None);
        assert_eq!(
            (unpinned.base.as_str(), unpinned.flag_may_route),
            (CDN, true)
        );
    }

    /// The headless binary's service flags are latched with the shared ones. A mirror of its
    /// `Args`: the bin needs the `headless` feature, so its own tests are outside `cargo test`.
    #[test]
    fn the_headless_service_flags_are_latched_with_the_shared_ones() {
        #[derive(clap::Parser)]
        struct Headless {
            #[command(flatten)]
            launch: LaunchOptions,
            #[command(flatten)]
            services: HeadlessServiceOverrides,
        }
        let args = <Headless as clap::Parser>::parse_from([
            "x",
            "--catalyst",
            "https://c.example",
            "--storage",
            "https://s.example",
            "--credits",
            "https://k.example",
        ]);
        let latched: Vec<_> = service_overrides(&args.launch, Some(&args.services)).collect();
        assert_eq!(latched.len(), 3);
        for service in [
            (Service::Catalyst, "https://c.example"),
            (Service::Storage, "https://s.example"),
            (Service::Credits, "https://k.example"),
        ] {
            assert!(latched.contains(&service), "{service:?}");
        }
        // the rendering clients have no headless overrides
        let client = service_overrides(&args.launch, None).collect::<Vec<_>>();
        assert_eq!(client, vec![(Service::Catalyst, "https://c.example")]);
    }

    #[test]
    fn a_self_preview_launch_starts_the_session_with_invalid_values_or_collections_alone() {
        let mut app = App::new();
        start_self_preview(&mut app, None, Some("not-an-urn"), None, true);
        let preview = app.world().resource::<SelfPreview>();
        assert!(preview.active && preview.wearables.is_empty());
        assert!(app
            .world()
            .contains_resource::<restricted_actions::self_preview::ForceOpenBackpack>());

        let mut app = App::new();
        start_self_preview(
            &mut app,
            Some("0f5e3c8a-1b2c-4d5e-8f90-a1b2c3d4e5f6"),
            None,
            None,
            false,
        );
        let preview = app.world().resource::<SelfPreview>();
        assert!(preview.active, "builder collections alone start a session");
    }
}
