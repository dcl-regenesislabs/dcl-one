//! The scenes a build ships beside its engine, static exports the engine loads with no server: the
//! bridge scene (the react HUD's ui scene) and the movement scene (the default startup portable).
//! The web pages name theirs to the engine; a native binary finds them under `assets/` in its
//! [`bundle_roots`].

#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};

use bevy::log::warn;
use common::structs::StartupScene;
use system_api_types::launch_options::{LaunchOptions, MOVEMENT_SCENE_LEFT_OUT};

/// The startup portables, `--portables` / `?portables=` else the set the build ships else the
/// default set, previewed when `preview`. Only the engine's own, shipped or default, are pinned,
/// whichever list names them: any other scene is the player's to see and stop. Warns when a given
/// set leaves out the movement scene.
pub fn startup_portables(launch: &LaunchOptions, preview: bool) -> Vec<StartupScene> {
    if launch.leaves_out_movement_scene() {
        warn!("{MOVEMENT_SCENE_LEFT_OUT}");
    }
    launch
        .startup_portable_sources()
        .map(|(source, pinned)| StartupScene {
            pinned,
            ..StartupScene::new(source.to_owned(), false, preview)
        })
        .collect()
}

/// A client run's shipped portables (`bundled_portables`): the movement scene its build ships, the
/// static export `assets/movement-scene/MovementScene` under the first of `roots` that holds one
/// (`pnpm run export-native` in movement-scene writes it). They run when `--portables` is absent,
/// and stay pinned when it names them. Without one the engine's default stands
/// (`DEFAULT_PORTABLES`, the movement scene's world). Every option of a native run is its command
/// line's or its place link's, so a base domain, gateway, worlds server or feature flags service
/// among them is the link's (`link_services`): the engine's worlds, resolved there, run unpinned.
/// The desktop binary and the headless client call it; a scene server runs no startup scenes.
#[cfg(not(target_arch = "wasm32"))]
pub fn default_portables(launch: &mut LaunchOptions, roots: impl IntoIterator<Item = PathBuf>) {
    launch.link_services = launch.names_world_services();
    if launch.bundled_portables.is_none() {
        launch.bundled_portables = bundled_realm(
            roots,
            &Path::new("assets/movement-scene")
                .join(system_api_types::web_params::MOVEMENT_SCENE_REALM),
        );
    }
}

/// Where a native binary finds the scenes and pages it ships in `assets/`: the executable's
/// directory, so a packaged build runs its own; then the checkout it was built from when the
/// executable lies inside it (a `cargo run` or `just native-release`, whose executable sits in
/// `target/` without them), and for a debug build the working directory.
#[cfg(not(target_arch = "wasm32"))]
pub fn bundle_roots() -> Vec<PathBuf> {
    search_roots(
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf)),
        cfg!(debug_assertions),
    )
}

/// `exe_dir`, then for a `debug` build the working directory and the checkout, and for a release
/// build the checkout only when `exe_dir` lies inside it: an installed build, whose directory is
/// not the checkout's, never reads an export at the path it was compiled from.
#[cfg(not(target_arch = "wasm32"))]
fn search_roots(exe_dir: Option<PathBuf>, debug: bool) -> Vec<PathBuf> {
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR"));
    let built_here = exe_dir
        .as_deref()
        .is_some_and(|dir| lies_inside(dir, checkout));
    let others = if debug {
        vec![PathBuf::from("."), checkout.to_path_buf()]
    } else if built_here {
        vec![checkout.to_path_buf()]
    } else {
        Vec::new()
    };
    exe_dir.into_iter().chain(others).collect()
}

/// Whether `dir` is `root` or under it, compared by their real paths when both exist.
#[cfg(not(target_arch = "wasm32"))]
fn lies_inside(dir: &Path, root: &Path) -> bool {
    match (dir.canonicalize(), root.canonicalize()) {
        (Ok(dir), Ok(root)) => dir.starts_with(root),
        _ => dir.starts_with(root),
    }
}

/// A static scene export the build ships, `realm` under the first of `roots` that has one: a file
/// realm, loaded with no server.
#[cfg(not(target_arch = "wasm32"))]
pub fn bundled_realm(roots: impl IntoIterator<Item = PathBuf>, realm: &Path) -> Option<String> {
    roots
        .into_iter()
        .map(|root| root.join(realm))
        .find(|realm| realm.join("about").is_file())
        .map(|realm| realm.to_string_lossy().into_owned())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn a_client_without_portables_runs_the_movement_scene_its_build_ships_else_the_world() {
        use system_api_types::web_params::{DEFAULT_PORTABLES, MOVEMENT_SCENE_REALM};
        let base = std::env::temp_dir().join(format!("bundled_movement_{}", std::process::id()));
        let (empty, bundled, later) =
            (base.join("empty"), base.join("bundled"), base.join("later"));
        let realm = Path::new("assets/movement-scene").join(MOVEMENT_SCENE_REALM);
        for root in [&bundled, &later] {
            std::fs::create_dir_all(root.join(&realm)).unwrap();
            std::fs::write(root.join(&realm).join("about"), "{}").unwrap();
        }
        // a realm directory without its `about` is no export
        std::fs::create_dir_all(empty.join(&realm)).unwrap();
        let sources = |portables: Option<&str>, roots: &[&PathBuf]| {
            let mut launch = LaunchOptions {
                portables: portables.map(str::to_owned),
                ..Default::default()
            };
            default_portables(&mut launch, roots.iter().map(|root| root.to_path_buf()));
            startup_portables(&launch, false)
                .into_iter()
                .map(|scene| (scene.source, scene.pinned))
                .collect::<Vec<_>>()
        };
        let shipped = sources(None, &[&empty, &bundled, &later]);
        let world = sources(None, &[&empty]);
        let given = sources(Some("http://127.0.0.1:8000"), &[&bundled]);
        let export = bundled.join(&realm).to_string_lossy().into_owned();
        let given_with_the_export = sources(
            Some(&format!("{export};http://127.0.0.1:8000")),
            &[&bundled],
        );
        std::fs::remove_dir_all(&base).unwrap();
        // the engine's own are pinned, whichever list names them; any other is not
        assert_eq!(shipped, [(export.clone(), true)]);
        assert_eq!(world, [(DEFAULT_PORTABLES.to_owned(), true)]);
        assert_eq!(given, [("http://127.0.0.1:8000".to_owned(), false)]);
        assert_eq!(
            given_with_the_export,
            [(export, true), ("http://127.0.0.1:8000".to_owned(), false)]
        );
    }

    /// Every option of a native run is its command line's: a run that chooses the worlds server,
    /// or the base domain it is composed from, runs the default world it resolves there as the
    /// player's portable. Without such an option the world is the engine's, pinned.
    #[test]
    fn a_command_line_that_chooses_the_worlds_server_unpins_the_default_world() {
        use system_api_types::web_params::DEFAULT_PORTABLES;
        let sources = |choose: fn(&mut LaunchOptions)| {
            let mut launch = LaunchOptions::default();
            choose(&mut launch);
            default_portables(&mut launch, std::iter::empty());
            startup_portables(&launch, false)
                .into_iter()
                .map(|scene| (scene.source, scene.pinned))
                .collect::<Vec<_>>()
        };
        let world = |pinned| [(DEFAULT_PORTABLES.to_owned(), pinned)];
        assert_eq!(sources(|_| ()), world(true));
        assert_eq!(
            sources(|launch| {
                launch.services.worlds_server = Some("https://worlds.example".to_owned())
            }),
            world(false)
        );
        assert_eq!(
            sources(|launch| launch.base_domain = Some("example.org".to_owned())),
            world(false)
        );
    }

    /// A build searches beside its executable first. A release build looks nowhere else unless its
    /// executable lies inside the checkout it was built from: an export in its working directory,
    /// or at the path it was compiled from, never replaces the scenes an installed build ships nor
    /// stands in for missing ones. A debug build (`cargo run`) looks in both after.
    #[test]
    fn a_release_build_searches_only_beside_its_executable() {
        let exe = PathBuf::from("beside-the-executable");
        assert_eq!(
            search_roots(Some(exe.clone()), false),
            std::slice::from_ref(&exe)
        );
        assert_eq!(
            search_roots(Some(exe.clone()), true),
            [
                exe,
                PathBuf::from("."),
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            ]
        );
        let exe = std::env::current_exe().unwrap();
        assert_eq!(bundle_roots().first().map(PathBuf::as_path), exe.parent());
    }

    /// A release build run from its checkout (`just native-release`, `cargo run --release`), whose
    /// executable sits in the checkout's `target/` without `assets/`, finds the bridge scene and
    /// the movement scene the checkout exported; one outside the checkout does not.
    #[test]
    fn a_release_build_inside_its_checkout_searches_the_checkout() {
        let checkout = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let inside = checkout.join("src");
        assert_eq!(
            search_roots(Some(inside.clone()), false),
            [inside, checkout]
        );
        let outside = std::env::temp_dir();
        assert_eq!(
            search_roots(Some(outside.clone()), false),
            std::slice::from_ref(&outside)
        );
    }
}
