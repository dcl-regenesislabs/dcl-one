//! A scene's user interface: what `scene-runtime/scenes/ui-compare` sends the engine from the guest
//! against what it sends from V8, a case at a time. Each case is a react-ecs interface that
//! changes with the tick count alone.
//!
//! In V8 the interface is rendered by React and the SDK's adapter. In the guest it is rendered
//! by the native core, when the SDK finds one that has a `ui`, so these hold the core to React:
//! the same entities made and removed, and the same components written, tick for tick, and the
//! same lines logged.

use super::*;
use dcl_component::{
    proto_components::{common::BorderRect, sdk::components::PbUiCanvasInformation},
    CrdtType, DclWriter, SceneComponentId, SceneEntityId, ToDclWriter,
};

fn bundle() -> String {
    std::fs::read_to_string(format!("{GUESTS}/scenes/ui-compare/bin/index.js"))
        .expect("build scene-runtime/scenes/ui-compare first")
}

/// An engine for the case called `name`, which says nothing of itself.
fn engine(name: &str) -> Engine {
    let scene = format!("{{\"case\":\"{name}\"}}");
    Engine::with_files(&[("scene.json", scene.into_bytes())])
}

fn tell<T: ToDclWriter>(
    tells: &mut CrdtStore,
    component: SceneComponentId,
    kind: CrdtType,
    entity: SceneEntityId,
    value: &T,
) {
    let mut bytes = Vec::new();
    DclWriter::new(&mut bytes).write(value);
    tells.force_update(
        component,
        kind,
        entity,
        Some(&mut dcl_component::DclReader::new(&bytes)),
    );
}

/// A canvas for a scene to hear about as it starts: a size that is not the one the SDK
/// assumes, so there is a scale factor, and both of the areas a renderer can be placed in.
pub(super) fn tell_of_a_canvas(tells: &mut CrdtStore) {
    let area = |top, left, right, bottom| {
        Some(BorderRect {
            top,
            left,
            right,
            bottom,
        })
    };
    tell(
        tells,
        SceneComponentId::CANVAS_INFO,
        CrdtType::LWW_ANY,
        SceneEntityId::ROOT,
        &PbUiCanvasInformation {
            device_pixel_ratio: 2.0,
            width: 1280,
            height: 800,
            interactable_area: area(10.0, 320.0, 0.0, 20.0),
            screen_inset_area: area(40.0, 8.0, 8.0, 16.0),
        },
    );
}

/// As `engine`, with that canvas.
fn engine_with_a_canvas(name: &str) -> Engine {
    let mut engine = engine(name);
    let mut tells = CrdtStore::default();
    tell_of_a_canvas(&mut tells);
    engine.tells = Some(tells);
    engine
}

// These run one at a time. Each reads a bundle of several megabytes into two engines, and
// fourteen of them at once leave the tests whose engine answers a call mid-tick, where the
// answer's tick is a matter of timing, short of a processor.
pub(super) static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn compare_against(engine: impl Fn() -> Engine, ticks: usize) {
    let _turn = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    compare_with_v8(&bundle(), engine, ticks, true);
}

fn compare(name: &'static str, ticks: usize) {
    compare_against(|| engine(name), ticks);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn subtrees_mount_and_unmount() {
    compare("mount", 32);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn a_keyed_list_is_reordered() {
    compare("keyed", 40);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn an_unkeyed_list_grows_and_shrinks() {
    compare("unkeyed", 30);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn conditional_children() {
    compare("conditional", 30);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn props_of_entities_labels_and_buttons() {
    compare("props", 40);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn props_under_a_scale_factor() {
    compare_against(|| engine_with_a_canvas("props"), 40);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn pointer_listeners_come_and_go() {
    compare("listeners", 30);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn props_of_inputs_and_dropdowns() {
    compare("inputs", 36);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn state_and_effects() {
    compare("hooks", 40);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn hooks_imported_from_react() {
    compare("hooks-from-react", 30);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn more_than_one_renderer() {
    compare_against(|| engine_with_a_canvas("renderers"), 32);
    // and the scene did hear how big the canvas is
    let logs = interpret_against(engine_with_a_canvas("renderers"), bundle(), 4);
    assert!(
        logs.iter().any(|line| line.contains("canvas 1280")),
        "{logs:?}"
    );
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn more_than_one_ui_system() {
    compare("systems", 30);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn entity_elements_written_directly() {
    compare("raw", 26);
}

// The sweeps: a component's props a row each, every row walking through the values its prop
// accepts and some it does not (`ui-compare/src/sweep.tsx`). Each is run with nothing known of
// the canvas, and with one: a scale factor on what is given in pixels, a size for `vw` and
// `vh`, and areas that are not zero.
#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn every_prop_of_a_transform() {
    compare("sweep-transform", 98);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn every_prop_of_a_transform_under_a_scale_factor() {
    compare_against(|| engine_with_a_canvas("sweep-transform"), 98);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn every_prop_of_a_background() {
    compare("sweep-background", 36);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn every_prop_of_a_background_under_a_scale_factor() {
    compare_against(|| engine_with_a_canvas("sweep-background"), 36);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn every_prop_of_a_text_and_a_button() {
    compare("sweep-text", 48);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn every_prop_of_a_text_and_a_button_under_a_scale_factor() {
    compare_against(|| engine_with_a_canvas("sweep-text"), 48);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn every_prop_of_an_input_and_a_dropdown() {
    compare("sweep-inputs", 30);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn every_prop_of_an_input_and_a_dropdown_under_a_scale_factor() {
    compare_against(|| engine_with_a_canvas("sweep-inputs"), 30);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn areas_and_children() {
    compare("sweep-areas", 24);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn areas_and_children_under_a_scale_factor() {
    compare_against(|| engine_with_a_canvas("sweep-areas"), 24);
}

// Props the core leaves to the SDK's own component, because what the component makes of them
// is not what they plainly say: the `UiTransform` component's own field names, a string that is
// none of a prop's choices, a border given whole as a string.
#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn props_left_to_the_sdks_components() {
    compare("sweep-left-to-the-sdk", 20);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn props_left_to_the_sdks_components_under_a_scale_factor() {
    compare_against(|| engine_with_a_canvas("sweep-left-to-the-sdk"), 20);
}

// A `textureMode` that is none of the choices is left to the SDK's component too, which makes
// `nine-slices` of it. The SDK's encoder writes that 0 out and the core leaves it to be
// understood, so the two are compared by what their bytes mean and not byte for byte.
#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn an_unknown_texture_mode_means_what_the_sdks_component_makes_of_it() {
    use dcl_component::proto_components::sdk::components::{BackgroundTextureMode, PbUiBackground};
    use prost::Message;

    const TICKS: usize = 8;
    let _turn = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // every background a run sent, a tick at a time: whose, when, and what it says
    let backgrounds = |played: &Played| {
        let marker = format!(" component {} at ", SceneComponentId::UI_BACKGROUND.0);
        let of_tick = |tick: &Vec<String>| {
            let sent = tick.iter().filter_map(|line| {
                let (entity, rest) = line.split_once(&marker)?;
                let (at, value) = rest.split_once(": ")?;
                let background = (value != "deleted").then(|| {
                    let bytes = (0..value.len())
                        .step_by(2)
                        .map(|at| u8::from_str_radix(&value[at..at + 2], 16).unwrap())
                        .collect::<Vec<_>>();
                    PbUiBackground::decode(bytes.as_slice()).unwrap()
                });
                Some((format!("{entity} at {at}"), background))
            });
            sent.collect::<Vec<_>>()
        };
        played.sent.iter().map(of_tick).collect::<Vec<_>>()
    };
    let wasm =
        std::fs::read(format!("{GUESTS}/built/js_guest.wasm")).expect("build the guest first");
    let module = Module::new(&ENGINE, wasm).unwrap();
    let scene_js = || SceneJsFile(std::sync::Arc::new(bundle()));
    let guest = play_against(
        engine("unknown-texture-mode"),
        run_in_container(Code::Interpreter(module), scene_js()),
        TICKS,
    );
    let v8 = play_against(engine("unknown-texture-mode"), run_in_v8(scene_js()), TICKS);
    let (guest, v8) = (backgrounds(&guest), backgrounds(&v8));
    assert_eq!(guest, v8);
    // and the scene did send some, `nine-slices` among them
    let nine_slices = |sent: &(String, Option<PbUiBackground>)| {
        let mode = sent.1.as_ref().map(PbUiBackground::texture_mode);
        mode == Some(BackgroundTextureMode::NineSlices)
    };
    assert!(guest.iter().flatten().any(nine_slices), "{guest:?}");
}

// Text that is not text, half of a surrogate pair on its own, in every text a user interface's
// props have (`differs: not text in the ui`). The SDK sends such a text as three bytes no
// engine can read, and an engine that cannot read a value leaves the component as it was. The
// core does not send the component that would have had the text, and that is the whole of the
// difference: tick for tick it sends what the SDK sends but for those, and nothing throws. A
// value the core does not send does not move its timestamp on, so the timestamps are left out
// of what is compared.
#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn text_that_is_not_text_in_a_user_interface() {
    const TICKS: usize = 12;
    // the case's texts: each is its name and, when it is not text, the first half of a pair
    const NAMES: [&str; 14] = [
        "label",
        "button",
        "uitext",
        "element",
        "texture",
        "avatar",
        "font",
        "placeholder",
        "typed",
        "option",
        "empty",
        "late",
        "whole",
        "wholeinput",
    ];
    let _turn = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let hex = |text: &str| {
        text.bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    let markers: Vec<String> = NAMES.iter().map(|name| hex(name) + "eda0bd").collect();
    let not_text = |line: &String| markers.iter().any(|marker| line.contains(marker.as_str()));
    let untimed = |lines: Vec<&String>| {
        let mut lines: Vec<String> = lines
            .into_iter()
            .map(
                |line| match (line.split_once(" at "), line.split_once(": ")) {
                    (Some((whose, _)), Some((_, value))) if line.starts_with("put ") => {
                        format!("{whose}: {value}")
                    }
                    _ => line.clone(),
                },
            )
            .collect();
        lines.sort();
        lines
    };

    let wasm =
        std::fs::read(format!("{GUESTS}/built/js_guest.wasm")).expect("build the guest first");
    let module = Module::new(&ENGINE, wasm).unwrap();
    let scene_js = || SceneJsFile(std::sync::Arc::new(bundle()));
    let case = "differs: not text in the ui";
    let guest = play_against(
        engine(case),
        run_in_container(Code::Interpreter(module), scene_js()),
        TICKS,
    );
    let v8 = play_against(engine(case), run_in_v8(scene_js()), TICKS);

    let sent: Vec<_> = guest
        .sent
        .iter()
        .map(|tick| untimed(tick.iter().collect()))
        .collect();
    let but_for_what_is_not_text: Vec<_> = v8
        .sent
        .iter()
        .map(|tick| untimed(tick.iter().filter(|line| !not_text(line)).collect()))
        .collect();
    assert_eq!(sent, but_for_what_is_not_text);
    assert_eq!(guest.logs, v8.logs);
    // and the SDK did send every one of them
    for (name, marker) in NAMES.iter().zip(&markers) {
        let sent = v8
            .sent
            .iter()
            .flatten()
            .any(|line| line.contains(marker.as_str()));
        assert!(sent, "{name}: {:#?}", v8.sent);
    }
}

// What a player does reaches a scene as components the engine writes, at a tick of the player's
// choosing. This engine can only say something with its first answer, before there is an
// interface to hear it, so the scene writes those components itself: a scene's callbacks hear
// of a result the scene wrote as they do of one that arrived.
#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn a_player_types_chooses_and_presses() {
    compare("interaction", 20);
    // and the scene's callbacks did hear of each
    let logs = interpret_against(engine("interaction"), bundle(), 20);
    for heard in [
        "typed ab",
        "submitted abc",
        "chose 2",
        "pressed 2",
        "released",
    ] {
        assert!(
            logs.iter().any(|line| line.contains(heard)),
            "{heard}: {logs:?}"
        );
    }
}
