//! A deployed bundle given the native core by rewriting it: what a production bundle built
//! with the stock `@dcl/sdk` 7.24.3 sends the engine from V8, against what the same bundle
//! sends from the guest once its `Engine` factory, its tween system, its input system and its
//! pointer-event system have been replaced by the cooperative SDK's, and its user interface
//! is rendered by the core (`scene-runtime/scene_rewrite`).
//!
//! The bundles are builds of one scene, `scene-runtime/scenes/ui-compare`, with other builds of the
//! SDK. `scene-runtime/tools/build_rewrite_inputs.sh` makes them, into
//! `scene-runtime/built/rewrite`, from what `scene-runtime/rewrite-inputs` says:
//!
//! - `ui-compare-7.24.3.prod.js`, the original: what `sdk-commands build --production` of
//!   SDK 7.24.3 makes of it;
//! - `ui-compare-7.24.3.core.js`, the rewritten: the original with those four functions'
//!   bodies replaced, its adapter of React given to the library, and the cooperative SDK's
//!   ahead of it;
//! - `ui-compare-7.24.3.core-writes-ui.js`, rewritten with nothing held back from the core
//!   (`--core-writes-ui`), which a bundle whose adapter is given to the library is already;
//! - `ui-compare-composite-7.24.3.prod.js` and `.core.js`, the scene with a `main.composite`
//!   of three entities beside it, original and rewritten, and
//!   `.core-no-composite-number.js`, rewritten without telling the library where the
//!   composite's entities end (`--no-composite-number`), which numbers the scene's entities
//!   over the composite's and is held to that below.
//!
//! - `ui-compare-7.21.1c.prod.js`, the same scene built with an SDK from before 7.22.3
//!   (`7.21.1-22917715332.commit-e5d969d`), which sends every component a scene takes to
//!   change, changed or not; `.core.js`, rewritten, whose config says so (`sendTouched`); and
//!   `.core-takes-the-fix.js`, rewritten without saying so, which is held to differ.
//!
//! - `ui-compare-7.30.2c.prod.js`, the same scene built with the SDK for scenes with an
//!   authoritative server (`7.30.2-38470202470.commit-ee06955`, of the SDK's `auth-server`
//!   branch), whose engine takes that server's puts and leaves the rest of what peers send to
//!   the bundle's own code; `.core.js`, rewritten, whose config says so (`authoritativePuts`);
//!   and `.core-no-authoritative-puts.js`, rewritten without saying so, which is held to differ.
//! - `ui-compare-peers-first-7.30.2c.prod.js` and `.core.js`, that scene with a transport for
//!   peers given to the engine ahead of the engine's own, where a scene that imports that
//!   SDK's code for peers has that SDK's: original and rewritten.
//! - `ui-compare-7.27.1-451d001.prod.js`, `ui-compare-7.26.1-dae48fb.prod.js` and
//!   `ui-compare-7.26.1-96e9a29.prod.js`, the same scene built with three older builds of that
//!   branch which deployed scenes carry (`7.27.1-33533530571.commit-451d001`,
//!   `7.26.1-32860802198.commit-dae48fb`, `7.26.1-31714079767.commit-96e9a29`), each with its
//!   `.core.js`.
//! - `ui-compare-7.34.1-456d0c1.prod.js` and `.core.js`, the same scene built with a newer build
//!   of that branch (`7.34.1-45870774320.commit-456d0c1`), which has the pointer-event system
//!   and the adapter of React of the releases from 7.34.0.
//! - `ui-compare-rel-<release>.prod.js` and `.core.js`, the same scene built with a published
//!   release of the SDK, 7.7.2 to 7.35.2.
//! - `ui-compare-7.28.1c.prod.js`, `ui-compare-7.33.1-76c9960.prod.js` and their `.core.js`, the
//!   scene built with two of the Explorer's own SDK builds (`7.28.1-34901226656.commit-44656ea`,
//!   `7.33.1-45449076924.commit-76c9960`), with the cases only those can bundle laid over it
//!   (`rewrite-inputs/explorer`).
//!
//! And Genesis Plaza's central scene (SDK 7.24.3 too), `central-plaza.prod.js` and
//! `central-plaza.core.js` in the folder `DCL_RETROFIT_PLAZA` names, for where its entities are
//! numbered from. That scene is not in this repository.
//!
//! In V8 the original is the SDK it was built with and nothing else. In the guest the
//! rewritten one has the cooperative engine, its crdt system and its component definitions,
//! which take the guest's core: the stores, the sending and the receiving are the core's. Its
//! tween system, input system and pointer-event system are the cooperative SDK's too, which ask
//! the core for what they would otherwise look through every entity for, and which are not
//! 7.24.3's in everything (`SYSTEMS_DIFFER`). Its user interface is the core's to render: the
//! bundle's React makes the elements and runs the hooks, and the core does what 7.24.3's
//! adapter and its components did, as the cooperative SDK's do it (`INTERFACE_DIFFERS`). The
//! core writes the five components of a user interface, and not as the bytes 7.24.3's encoders
//! write, so those five are compared by value (`by_value`). What stays the bundle's own, in
//! both: React, every schema and every component's decoder, which are 7.24.3's and know
//! nothing of a core.
//!
//! The engine's half of a case is the case's own test's (`tests/stores.rs`, `receive.rs`,
//! `tween.rs`, `input.rs`), written out again here where there is one: those are private to
//! their files.

use super::*;
use dcl_component::{
    proto_components::{
        common::Vector3,
        sdk::components::{
            common::{InputAction, PointerEventType, RaycastHit},
            scroll_position_value, PbBillboard, PbPointerEventsResult, PbTweenState,
            PbUiBackground, PbUiDropdown, PbUiInput, PbUiText, PbUiTransform, TweenStateStatus,
        },
    },
    SceneComponentId, SceneEntityId,
};

/// One of the builds above.
fn bundle(name: &str) -> String {
    let file = format!("{GUESTS}/built/rewrite/{name}");
    std::fs::read_to_string(&file).unwrap_or_else(|_| {
        panic!("{file}: build it first (scene-runtime/tools/build_rewrite_inputs.sh)")
    })
}

fn original() -> String {
    bundle("ui-compare-7.24.3.prod.js")
}

fn rewritten() -> String {
    bundle("ui-compare-7.24.3.core.js")
}

fn rewritten_with_the_core_writing_the_interface() -> String {
    bundle("ui-compare-7.24.3.core-writes-ui.js")
}

/// The entities a run made, the root aside, lowest first: their numbers.
fn born(played: &Played) -> Vec<u32> {
    let lines = played.sent.iter().flatten();
    let mut born: Vec<u32> = lines
        .filter_map(|line| {
            let (number, _) = line.strip_prefix("born dcl_")?.split_once('v')?;
            number.parse().ok()
        })
        .filter(|number| *number != 0)
        .collect();
    born.sort();
    born.dedup();
    born
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum In {
    V8,
    Guest,
}

fn play_in(place: In, source: &str, engine: Engine, ticks: usize) -> Played {
    let scene_js = SceneJsFile(std::sync::Arc::new(source.to_owned()));
    match place {
        In::V8 => play_against(engine, run_in_v8(scene_js), ticks),
        In::Guest => {
            let wasm = std::fs::read(format!("{GUESTS}/built/js_guest.wasm"))
                .expect("build the guest first");
            let module = Module::new(&ENGINE, wasm).unwrap();
            play_against(
                engine,
                run_in_container(Code::Interpreter(module), scene_js),
                ticks,
            )
        }
    }
}

/// A line that puts one of the components a user interface is made of, with its value as this
/// build of the component writes that value. Two writers of one value do not write the same
/// bytes (a zero is written by one and left out by another), and what a user interface is held
/// to is its values: the engine reads a value, and reads the two alike. A field this build has
/// not is left out, as the engine leaves it. So are a `UiTransform`'s opacity of 1 and z-index
/// of 0, which an older SDK's adapter does not write: the engine reads none as those. And a
/// scroll position that is not a number is written as one NaN: an interpreter writes the bits it
/// has for its own (V8's, for the number it makes of `undefined`, are not the usual ones), and
/// the engine reads a NaN whichever they are.
fn by_value(line: &str) -> String {
    fn again<M: prost::Message + Default>(bytes: &[u8]) -> Option<Vec<u8>> {
        Some(M::decode(bytes).ok()?.encode_to_vec())
    }
    fn layout(bytes: &[u8]) -> Option<Vec<u8>> {
        let mut value = <PbUiTransform as prost::Message>::decode(bytes).ok()?;
        value.opacity = value.opacity.filter(|opacity| *opacity != 1.0);
        value.z_index = value.z_index.filter(|z_index| *z_index != 0);
        if let Some(scroll_position_value::Value::Position(at)) = value
            .scroll_position
            .as_mut()
            .and_then(|scroll| scroll.value.as_mut())
        {
            for coordinate in [&mut at.x, &mut at.y] {
                if coordinate.is_nan() {
                    *coordinate = f32::NAN;
                }
            }
        }
        Some(prost::Message::encode_to_vec(&value))
    }
    let written = || {
        let (head, hex) = line.strip_prefix("put ")?.rsplit_once(": ")?;
        let (_, component) = head.split_once(" component ")?;
        let bytes = (0..hex.len() / 2)
            .map(|at| u8::from_str_radix(hex.get(2 * at..2 * at + 2)?, 16).ok())
            .collect::<Option<Vec<u8>>>()?;
        let value = match component.split_once(" at ")?.0 {
            "1050" => layout(&bytes),
            "1052" => again::<PbUiText>(&bytes),
            "1053" => again::<PbUiBackground>(&bytes),
            "1093" => again::<PbUiInput>(&bytes),
            "1094" => again::<PbUiDropdown>(&bytes),
            _ => None,
        }?;
        let hex: String = value.iter().map(|byte| format!("{byte:02x}")).collect();
        Some(format!("put {head}: {hex}"))
    };
    written().unwrap_or_else(|| line.to_owned())
}

/// The first thing two runs differ in: a tick's messages, a logged line, or how far they got.
/// With it, the lines only one of the two sent, when it is a tick's messages.
fn first_difference(
    left: (&str, &Played),
    right: (&str, &Played),
) -> Option<(String, Vec<String>)> {
    // (either run stopping at an error it logged is a difference the lines below would say
    // less clearly: an error is logged without the `LOG` a scene's own lines begin with)
    for (name, played) in [left, right] {
        if let Some(error) = played.logs.iter().find(|line| !line.starts_with("LOG ")) {
            let theirs = match name == left.0 {
                true => right,
                false => left,
            };
            if !theirs.1.logs.contains(error) {
                return Some((format!("{name} logged an error: {error}"), Vec::new()));
            }
        }
    }
    let ((left_name, left), (right_name, right)) = (left, right);
    for (tick, (ours, theirs)) in left.sent.iter().zip(&right.sent).enumerate() {
        if ours != theirs {
            let only = |these: &[String], those: &[String]| {
                these
                    .iter()
                    .filter(|line| !those.contains(line))
                    .cloned()
                    .collect::<Vec<_>>()
            };
            let (mine, yours) = (only(ours, theirs), only(theirs, ours));
            let order = match mine.is_empty() && yours.is_empty() {
                true => " (the same lines, in another order or number)",
                false => "",
            };
            let said = format!(
                "tick {tick} differs{order}\nonly {left_name} sent: {mine:#?}\nonly {right_name} sent: {yours:#?}"
            );
            return Some((said, [mine, yours].concat()));
        }
    }
    for (index, (ours, theirs)) in left.logs.iter().zip(&right.logs).enumerate() {
        if ours != theirs {
            let said =
                format!("log line {index} differs\n{left_name}: {ours}\n{right_name}: {theirs}");
            return Some((said, Vec::new()));
        }
    }
    if left.logs.len() != right.logs.len() {
        let said = format!(
            "{left_name} logged {} lines and {right_name} {}",
            left.logs.len(),
            right.logs.len()
        );
        return Some((said, Vec::new()));
    }
    if left.sent.len() != right.sent.len() || left.ended.is_some() != right.ended.is_some() {
        let said = format!(
            "{left_name} ran {} ticks and ended with {:?}, {right_name} {} and {:?}",
            left.sent.len(),
            left.ended,
            right.sent.len(),
            right.ended
        );
        return Some((said, Vec::new()));
    }
    None
}

// ---- the cases, and the engine's half of each ----

/// A case of the scene: its name in `scene.json`, what the engine says to it as it runs, and
/// for how many ticks.
struct Case {
    name: &'static str,
    says: fn(&mut Engine),
    said: &'static str,
    ticks: usize,
    /// The scene's SDK logs errors as the case runs, which are part of what is compared: each
    /// as far as V8 and the guest word it alike (`as_both_word_it`).
    logs_errors: bool,
}

impl Case {
    fn label(&self) -> String {
        match self.said {
            "" => self.name.to_owned(),
            said => format!("{} ({said})", self.name),
        }
    }

    fn engine(&self) -> Engine {
        let scene = format!("{{\"case\":\"{}\"}}", self.name);
        let mut engine = Engine::with_files(&[("scene.json", scene.into_bytes())]);
        (self.says)(&mut engine);
        engine
    }
}

fn nothing(_: &mut Engine) {}

/// A logged error as far as V8 and the guest word one alike: what was logged with it and the
/// error's name and message, without where it was thrown, which is a place in a bundle's text
/// and never the same in two bundles, and without the name and message V8 prints a second time.
fn as_both_word_it(line: &str) -> String {
    let line = line.split('\n').next().unwrap_or_default();
    let line = line.split("    at ").next().unwrap_or_default().trim_end();
    let Some((before, error)) = line.rsplit_once(" [") else {
        return line.to_owned();
    };
    let name = error.split(' ').next().unwrap_or_default();
    match error.split_once(&format!(" {name}: ")) {
        Some((once, _)) => format!("{before} [{once}"),
        None => line.to_owned(),
    }
}

fn a_canvas(engine: &mut Engine) {
    let mut tells = CrdtStore::default();
    ui::tell_of_a_canvas(&mut tells);
    engine.tells = Some(tells);
}

fn entity(id: u16) -> SceneEntityId {
    SceneEntityId { id, generation: 0 }
}

fn transform(x: f32) -> Vec<u8> {
    let floats = [x, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];
    let mut bytes: Vec<u8> = floats
        .iter()
        .flat_map(|float| float.to_le_bytes())
        .collect();
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes
}

/// `store-received`, as `tests/stores.rs` has it: values of the scene's own component and of
/// Billboard, newer, of the same age, taken away and given back, and an entity removed.
fn received(engine: &mut Engine) {
    let (a, b, c) = (512, 513, 514);
    let (own, billboard) = (SceneComponentId(2505), SceneComponentId::BILLBOARD);
    let mut says = |tick: usize, id: u16, timestamp: u32, n: Option<i32>, mode: Option<i32>| {
        let store = engine.says(tick);
        let bytes = n.map(i32::to_le_bytes);
        store.try_update(
            own,
            dcl_component::CrdtType::LWW_ANY,
            entity(id),
            dcl_component::SceneCrdtTimestamp(timestamp),
            bytes
                .as_ref()
                .map(|bytes| dcl_component::DclReader::new(bytes))
                .as_mut(),
        );
        match mode {
            Some(mode) => {
                let value = PbBillboard {
                    billboard_mode: Some(mode),
                    ..Default::default()
                };
                put(store, billboard, entity(id), timestamp, &value)
            }
            None => remove(store, billboard, entity(id), timestamp),
        }
    };
    says(3, a, 30, Some(10), Some(5));
    says(3, c, 30, Some(30), Some(3));
    says(4, b, 1, Some(9), Some(7));
    says(5, b, 1, Some(1), Some(1));
    says(5, a, 40, None, None);
    says(8, a, 50, Some(50), Some(6));
    says(9, a, 45, Some(45), Some(4));
    engine.kills(7, entity(b));
}

/// `send-shared`, as `tests/stores.rs` has it: where two entities are, one of them shared
/// with peers.
fn shared_with_peers(engine: &mut Engine) {
    for (id, x) in [(513u16, 60.0f32), (512, 61.0)] {
        engine.says(6).try_update(
            SceneComponentId::TRANSFORM,
            dcl_component::CrdtType::LWW_ANY,
            entity(id),
            dcl_component::SceneCrdtTimestamp(50),
            Some(&mut dcl_component::DclReader::new(&transform(x))),
        );
    }
}

/// `receive-common` and `receive-dealt`, as `tests/receive.rs` has them: every entity spoken
/// of more than once, so that the later messages are a receiving core's own to deal with.
fn again_and_again(engine: &mut Engine) {
    let (a, b, c, d, e, f) = (512, 513, 514, 515, 516, 517);
    let mut billboard = |tick: usize, entity: SceneEntityId, mode: i32, timestamp: u32| {
        let value = PbBillboard {
            billboard_mode: Some(mode),
            ..Default::default()
        };
        put(
            engine.says(tick),
            SceneComponentId::BILLBOARD,
            entity,
            timestamp,
            &value,
        );
    };
    for id in [a, b, c, d, e] {
        billboard(2, entity(id), 1, 20);
    }
    billboard(3, entity(a), 2, 30);
    billboard(4, entity(b), 3, 40);
    let next = SceneEntityId {
        id: a,
        generation: 1,
    };
    billboard(5, next, 5, 50);
    billboard(6, entity(a), 6, 60);
    billboard(6, next, 7, 60);
    billboard(4, entity(d), 9, 5);
    billboard(5, entity(d), 3, 20);
    billboard(6, entity(d), 2, 20);
    billboard(7, entity(c), 8, 70);
    billboard(7, entity(d), 8, 70);
    billboard(8, entity(e), 9, 80);
    billboard(9, entity(e), 10, 90);
    engine.kills(8, entity(e));

    let mut moves = |tick: usize, x: Option<f32>| {
        let bytes = x.map(transform);
        engine.says(tick).try_update(
            SceneComponentId::TRANSFORM,
            dcl_component::CrdtType::LWW_ANY,
            entity(f),
            dcl_component::SceneCrdtTimestamp(tick as u32 * 10),
            bytes
                .as_ref()
                .map(|bytes| dcl_component::DclReader::new(bytes))
                .as_mut(),
        );
    };
    moves(2, Some(1.0));
    moves(3, Some(2.0));
    moves(10, None);
}

/// `tween-one`, as `tests/tween.rs` has it: the states an engine says of the scene's tweens.
fn tween_states(engine: &mut Engine) {
    use TweenStateStatus::*;
    let (a, b, c, e, f, g, h, i, k) = (512, 513, 514, 516, 517, 518, 519, 520, 522);
    let (l, m, n, o, p, q) = (523, 524, 525, 526, 527, 528);
    let mut says = |tick: usize, id: u16, state: TweenStateStatus| {
        let state = PbTweenState {
            state: state as i32,
            current_time: match state {
                TsCompleted => 1.0,
                _ => (tick % 10) as f32 / 10.0,
            },
        };
        put(
            engine.says(tick),
            SceneComponentId::TWEEN_STATE,
            entity(id),
            tick as u32 * 10,
            &state,
        );
    };
    for (tick, id, state) in [
        (4, a, TsActive),
        (6, a, TsCompleted),
        (6, b, TsCompleted),
        (12, b, TsActive),
        (14, b, TsCompleted),
        (6, c, TsCompleted),
        (9, c, TsActive),
        (12, c, TsCompleted),
        (3, e, TsCompleted),
        (8, e, TsActive),
        (10, e, TsCompleted),
        (5, f, TsCompleted),
        (6, g, TsCompleted),
        (9, g, TsActive),
        (11, g, TsCompleted),
        (5, h, TsActive),
        (7, h, TsCompleted),
        (5, i, TsCompleted),
        (4, k, TsPaused),
        (6, k, TsActive),
        (9, k, TsCompleted),
        (6, q, TsCompleted),
    ] {
        says(tick, id, state);
    }
    // states as bytes an encoder would not write
    let written: [(u16, &[u8]); 5] = [
        (l, &[0x08, 0x81, 0x00]),
        (m, &[0x15, 0x00, 0x00, 0x80, 0x3f, 0x08, 0x01]),
        (n, &[0x08, 0x00, 0x08, 0x01]),
        (o, &[0x08, 0x01, 0x08, 0x02]),
        (p, &[0x08, 0x01, 0x18, 0x05]),
    ];
    for (id, state) in written {
        engine.says(6).try_update(
            SceneComponentId::TWEEN_STATE,
            dcl_component::CrdtType::LWW_ANY,
            entity(id),
            dcl_component::SceneCrdtTimestamp(60),
            Some(&mut dcl_component::DclReader::new(state)),
        );
    }
}

/// `pointer-callbacks`, as `tests/input.rs` has it: the pointer results an engine sends.
fn pointer_results(engine: &mut Engine) {
    use InputAction::*;
    use PointerEventType::*;
    let (a, b, c, d, e, f, g, h, i, j) = (512, 513, 514, 515, 516, 517, 518, 519, 520, 521);
    let result =
        |button: InputAction, state: PointerEventType, timestamp: u32| PbPointerEventsResult {
            button: button as i32,
            hit: None,
            state: state as i32,
            timestamp,
            analog: None,
            tick_number: timestamp / 10,
        };
    let mut sends = |tick: usize, id: u16, result: PbPointerEventsResult| {
        append(
            engine.says(tick),
            SceneComponentId::POINTER_RESULT,
            entity(id),
            &result,
        );
    };
    sends(3, a, result(IaPointer, PetDown, 30));
    sends(3, j, result(IaPointer, PetDown, 31));
    sends(5, a, result(IaPointer, PetUp, 50));
    sends(5, a, result(IaPrimary, PetDown, 51));
    let vector = |x, y, z| Some(Vector3 { x, y, z });
    sends(
        6,
        b,
        PbPointerEventsResult {
            hit: Some(RaycastHit {
                position: vector(1.0, 2.5, 3.0),
                global_origin: vector(0.0, 1.0, 0.0),
                direction: vector(0.0, 0.0, 1.0),
                normal_hit: None,
                length: 3.25,
                mesh_name: Some("door".to_owned()),
                entity_id: Some(b as u32),
            }),
            ..result(IaSecondary, PetDown, 60)
        },
    );
    for (tick, id, button, state, timestamp) in [
        (6, b, IaSecondary, PetUp, 61),
        (8, b, IaAny, PetDown, 80),
        (9, c, IaPrimary, PetDown, 90),
        (11, c, IaPrimary, PetUp, 110),
        (12, c, IaPrimary, PetDown, 120),
        (12, c, IaPrimary, PetUp, 121),
        (13, c, IaPrimary, PetDown, 130),
        (13, c, IaPrimary, PetUp, 130),
        (14, c, IaPrimary, PetUp, 140),
        (14, c, IaPrimary, PetDown, 140),
        (16, d, IaPointer, PetUp, 160),
        (17, d, IaJump, PetDown, 170),
        (18, d, IaJump, PetUp, 180),
        (19, d, IaPointer, PetDown, 190),
        (19, d, IaPrimary, PetUp, 191),
        (20, e, IaPointer, PetHoverEnter, 200),
        (20, f, IaPrimary, PetHoverEnter, 201),
        (21, e, IaPointer, PetHoverLeave, 210),
        (21, f, IaPointer, PetHoverEnter, 211),
        (22, f, IaPointer, PetHoverLeave, 220),
        (24, g, IaPointer, PetProximityEnter, 240),
        (25, g, IaPrimary, PetDown, 250),
        (26, g, IaPrimary, PetUp, 260),
        (26, g, IaPointer, PetProximityLeave, 261),
        (28, h, IaPointer, PetDown, 280),
        (28, h, IaPointer, PetUp, 281),
        (28, h, IaPointer, PetHoverEnter, 282),
        (28, h, IaPointer, PetHoverLeave, 283),
        (28, a, IaPointer, PetDown, 284),
        (28, b, IaPrimary, PetDown, 285),
        (28, i, IaSecondary, PetDown, 286),
        (28, e, IaPointer, PetHoverEnter, 287),
        (29, a, IaPointer, PetDown, 290),
        (29, a, IaPointer, PetDown, 291),
        (29, a, IaPointer, PetDown, 292),
    ] {
        sends(tick, id, result(button, state, timestamp));
    }
    sends(
        31,
        i,
        PbPointerEventsResult {
            analog: Some(0.5),
            ..result(IaSecondary, PetDown, 310)
        },
    );
    sends(32, a, result(IaPointer, PetDown, 322));
    sends(32, a, result(IaPointer, PetUp, 321));
    sends(32, a, result(IaPointer, PetDown, 5));
    sends(33, b, result(IaPointer, PetDown, 100));
}

/// `received-then-set`: values of the scene's own component, of Billboard and of Transform
/// for three entities, the first of them spoken of twice, and one's taken away later on.
fn values_to_be_set_again(engine: &mut Engine) {
    let (a, b, c) = (512, 513, 514);
    let (own, billboard) = (SceneComponentId(2505), SceneComponentId::BILLBOARD);
    let mut says = |tick: usize, id: u16, timestamp: u32, n: Option<i32>| {
        let store = engine.says(tick);
        let timestamp = dcl_component::SceneCrdtTimestamp(timestamp);
        let (number, place) = (n.map(i32::to_le_bytes), n.map(|n| transform(n as f32)));
        store.try_update(
            own,
            dcl_component::CrdtType::LWW_ANY,
            entity(id),
            timestamp,
            number
                .as_ref()
                .map(|bytes| dcl_component::DclReader::new(bytes))
                .as_mut(),
        );
        store.try_update(
            SceneComponentId::TRANSFORM,
            dcl_component::CrdtType::LWW_ANY,
            entity(id),
            timestamp,
            place
                .as_ref()
                .map(|bytes| dcl_component::DclReader::new(bytes))
                .as_mut(),
        );
        match n {
            Some(mode) => {
                let value = PbBillboard {
                    billboard_mode: Some(mode),
                    ..Default::default()
                };
                put(store, billboard, entity(id), timestamp.0, &value)
            }
            None => remove(store, billboard, entity(id), timestamp.0),
        }
    };
    says(2, a, 30, Some(10));
    says(4, a, 40, Some(20));
    says(4, b, 30, Some(30));
    says(4, c, 5, Some(30));
    says(12, b, 50, None);
}

/// `reserved-entities`: where the player is, said twice, late in the run.
fn where_the_player_is(engine: &mut Engine) {
    for (tick, x, timestamp) in [(11, 30.0, 400), (13, 31.0, 410)] {
        engine.says(tick).try_update(
            SceneComponentId::TRANSFORM,
            dcl_component::CrdtType::LWW_ANY,
            SceneEntityId::PLAYER,
            dcl_component::SceneCrdtTimestamp(timestamp),
            Some(&mut dcl_component::DclReader::new(&transform(x))),
        );
    }
}

/// `reserved-from-the-engine`: where the player and the camera are, said three times.
fn where_the_player_and_the_camera_are(engine: &mut Engine) {
    for (tick, x) in [(3, 30.0), (5, 31.0), (7, 32.0)] {
        for reserved in [SceneEntityId::PLAYER, SceneEntityId::CAMERA] {
            engine.says(tick).try_update(
                SceneComponentId::TRANSFORM,
                dcl_component::CrdtType::LWW_ANY,
                reserved,
                dcl_component::SceneCrdtTimestamp(tick as u32 * 100),
                Some(&mut dcl_component::DclReader::new(&transform(x))),
            );
        }
    }
}

/// `unreadable-from-the-engine`: values that can be read for an entity, then values of the
/// same components that cannot (a Billboard cut short, a Transform of twelve bytes, two bytes
/// for the scene's own number) beside one for another entity that can, then values that can.
fn values_that_cannot_be_read(engine: &mut Engine) {
    let (a, b) = (512, 513);
    let (own, billboard) = (SceneComponentId(2505), SceneComponentId::BILLBOARD);
    let place = SceneComponentId::TRANSFORM;
    let mut says = |tick: usize, id: u16, component: SceneComponentId, bytes: &[u8]| {
        engine.says(tick).try_update(
            component,
            dcl_component::CrdtType::LWW_ANY,
            entity(id),
            dcl_component::SceneCrdtTimestamp(tick as u32 * 10),
            Some(&mut dcl_component::DclReader::new(bytes)),
        );
    };
    says(2, a, billboard, &[0x08, 2]);
    says(2, a, place, &transform(2.0));
    says(4, a, billboard, &[0x08]);
    says(4, a, place, &[0; 12]);
    says(4, a, own, &[1, 2]);
    says(4, b, billboard, &[0x08, 3]);
    says(6, a, billboard, &[0x08, 4]);
    says(6, a, place, &transform(4.0));
    says(6, a, own, &6i32.to_le_bytes());
}

/// A case in which the scene's SDK logs errors, which are compared as far as two engines word
/// them alike.
const fn logging_errors(case: Case) -> Case {
    Case {
        logs_errors: true,
        ..case
    }
}

const fn quiet(name: &'static str, ticks: usize) -> Case {
    Case {
        name,
        says: nothing,
        said: "",
        ticks,
        logs_errors: false,
    }
}

const fn with_a_canvas(name: &'static str, ticks: usize) -> Case {
    Case {
        name,
        says: a_canvas,
        said: "with a canvas",
        ticks,
        logs_errors: false,
    }
}

const fn told(name: &'static str, says: fn(&mut Engine), ticks: usize) -> Case {
    Case {
        name,
        says,
        said: "with its engine's half",
        ticks,
        logs_errors: false,
    }
}

/// The cases the two bundles are held to each other by: every case of the scene that is a
/// comparison in its own test, that SDK 7.24.3 can build and run, and whose engine's half is
/// here, for as many ticks as there. Not here, each for a reason of its own:
///
/// - `sweep-areas`, `sweep-left-to-the-sdk` and `unknown-texture-mode` import a component
///   7.24.3 has not got, and are left out of the build;
/// - `sweep-inputs` throws in 7.24.3's own adapter in its first tick, in the original and the
///   rewritten alike, and what is logged of that has places in the bundle's text in it;
/// - `tween-changed`, `tween-sequences` and `pointer-registrations` throw without their
///   engine's half, and the `decode-*` cases do nothing without theirs: this repeats neither;
/// - the five of `ENGINES_DIFFER`, below.
///
/// A tween or input case marked as quiet runs against an engine that says nothing, where its
/// own test has an engine that speaks: the scene's own writes are compared, and nothing
/// arrives.
const CASES: &[Case] = &[
    // the user interface (`tests/ui.rs`)
    quiet("mount", 32),
    quiet("keyed", 40),
    quiet("unkeyed", 30),
    quiet("conditional", 30),
    quiet("props", 40),
    with_a_canvas("props", 40),
    quiet("listeners", 30),
    quiet("inputs", 36),
    quiet("hooks", 40),
    quiet("hooks-from-react", 30),
    with_a_canvas("renderers", 32),
    quiet("systems", 30),
    quiet("raw", 26),
    quiet("sweep-transform", 98),
    with_a_canvas("sweep-transform", 98),
    quiet("sweep-background", 36),
    with_a_canvas("sweep-background", 36),
    quiet("sweep-text", 48),
    with_a_canvas("sweep-text", 48),
    quiet("interaction", 20),
    // the stores (`tests/stores.rs`)
    quiet("store-order", 14),
    quiet("store-loops", 16),
    quiet("store-odd-keys", 13),
    quiet("store-getter", 12),
    quiet("store-before-core", 7),
    quiet("touched", 14),
    told("store-received", received, 13),
    // receiving (`tests/receive.rs`)
    told("receive-common", again_and_again, 14),
    // tweens (`tests/tween.rs`)
    told("tween-one", tween_states, 18),
    quiet("tween-order", 26),
    quiet("tween-removed", 14),
    quiet("tween-odd-values", 14),
    quiet("tween-odd-entities", 18),
    quiet("tween-odd-fraction", 16),
    quiet("tween-two-systems", 16),
    // pointer results and input (`tests/input.rs`)
    told("pointer-callbacks", pointer_results, 36),
    quiet("input-polling", 50),
    quiet("input-ui", 26),
    quiet("input-odd-values", 24),
    quiet("input-flood", 16),
    quiet("input-two-systems", 20),
];

/// The cases in which the rewritten bundle does not do as the original, with or without a
/// core: the cooperative engine is the SDK of this repository, which is not SDK 7.24.3, and
/// each of these meets something that changed between the two.
///
/// - `store-queries`, `store-values`, `store-errors`: a component of a schema that is not an
///   object, holding 0 (or false, or ''). 7.24.3's `get` takes a value that JavaScript counts
///   as false for no value and throws "not found", and it is asked as the tick's messages are
///   written, so the tick sends nothing. The cooperative engine's asks whether there is one.
/// - `store-reuse`: `get` of a value that is a list answers with a frozen list; 7.24.3's with
///   an object that has the list's numbers as keys.
/// - `send-shared`: the removal of an entity, as the network transport is sent it, says its
///   own length is 16 bytes, which it is; 7.24.3's says 12.
const ENGINES_DIFFER: &[Case] = &[
    quiet("store-queries", 11),
    quiet("store-values", 13),
    quiet("store-errors", 6),
    quiet("store-reuse", 16),
    told("send-shared", shared_with_peers, 14),
];

/// A release of the SDK, by its number.
type Sdk = (u32, u32, u32);

/// The cases in which a rewritten bundle does not do as the original for having the library's
/// tween, input and pointer-event systems in place of its own, with a core or without one. Each
/// is with the release of the SDK that brought what tells the two apart: a bundle of an SDK from
/// before it plays the case otherwise, and one of that release or a later one plays it the same.
///
/// - 7.13.0: the older tween system waited three frames before it said a tween was completed;
///   the library's says so the frame the engine does.
/// - 7.22.2: an entry of `PointerEvents` says how its entity is interacted with, a 0 that an
///   older SDK has no field for. Other bytes with the same meaning; these are the cases in
///   which nothing else differs.
/// - 7.28.0: the input system stops reading a frame's commands at the first one from an earlier
///   frame; the older one read on to the first press or release that was no newer than the one
///   it held for that button.
/// - 7.29.0: taking a callback away takes its entry out of `PointerEvents`, which the older
///   system did only for a callback with a hover text; and a callback is kept by its kind and
///   by how its entity is interacted with, so that one for the cursor and one for proximity do
///   not replace each other (`pointer-callbacks`).
const SYSTEMS_DIFFER: &[(Sdk, &[&str])] = &[
    (
        (7, 13, 0),
        &[
            "tween-one",
            "tween-odd-values",
            "tween-odd-entities",
            "tween-odd-fraction",
            "tween-two-systems",
        ],
    ),
    (
        (7, 22, 2),
        &["interaction", "input-flood", "input-two-systems"],
    ),
    ((7, 28, 0), &["input-odd-values"]),
    (
        (7, 29, 0),
        &[
            "listeners",
            "systems",
            "raw",
            "sweep-text",
            "pointer-callbacks",
            "input-ui",
            "sweep-areas",
            "sweep-inputs",
        ],
    ),
];

/// The SDK the original was built with.
const ORIGINALS_SDK: Sdk = (7, 24, 3);

/// Whether a bundle of the SDK `sdk` plays a case otherwise once rewritten, by `SYSTEMS_DIFFER`.
fn systems_differ(sdk: Sdk, case: &Case) -> bool {
    SYSTEMS_DIFFER
        .iter()
        .any(|(since, cases)| sdk < *since && cases.contains(&case.name))
}

/// The cases of `cases` that it plays otherwise, as they are labelled and in the order they
/// are played.
fn differing_for_its_systems(sdk: Sdk, cases: &[Case]) -> Vec<String> {
    cases
        .iter()
        .filter(|case| systems_differ(sdk, case))
        .map(Case::label)
        .collect()
}

/// The cases in which a rewritten bundle's user interface is not the original's on a core,
/// which renders it as the adapter of React of the SDK in this repository does. As
/// `SYSTEMS_DIFFER`, each is with the release whose adapter does the same; without a core the
/// bundle's own adapter renders it, and none of these differs.
///
/// - 7.22.3: an SDK from before it sends every component a scene takes to change, changed or
///   not, and its adapter takes a `UiTransform` to change that it then leaves as it was. The
///   core sends a user interface's components when their values change.
/// - 7.24.2: the older adapter dropped an optional prop that an element was given for the first
///   time after it was made.
/// - 7.29.0: the roots of the renderers a scene adds are laid out one after another, each
///   `rightOf` the one before; the older adapter gave no root an order.
/// - 7.34.0: props that an older release's adapter has no field for and the core writes (a
///   `UiTransform`'s `elementId` and scroll position, a `UiText`'s outline, a `UiInput`'s
///   `multiLine`), and for a release older still those its adapter has not yet.
const INTERFACE_DIFFERS: &[(Sdk, &[&str])] = &[
    ((7, 22, 3), &["keyed", "hooks"]),
    ((7, 24, 2), &["props", "inputs", "sweep-background"]),
    ((7, 29, 0), &["renderers"]),
    (
        (7, 34, 0),
        &["sweep-transform", "sweep-text", "sweep-inputs"],
    ),
];

/// Whether a bundle of the SDK `sdk` plays a case otherwise once rewritten and on a core, by
/// `SYSTEMS_DIFFER` and `INTERFACE_DIFFERS`.
fn differs_on_a_core(sdk: Sdk, case: &Case) -> bool {
    let interface = INTERFACE_DIFFERS
        .iter()
        .any(|(since, cases)| sdk < *since && cases.contains(&case.name));
    interface || systems_differ(sdk, case)
}

/// The cases of `cases` that it plays otherwise there, as they are labelled and in the order
/// they are played.
fn differing_on_a_core(sdk: Sdk, cases: &[Case]) -> Vec<String> {
    cases
        .iter()
        .filter(|case| differs_on_a_core(sdk, case))
        .map(Case::label)
        .collect()
}

/// The cases with a user interface, for the bundle whose interface the core writes.
const INTERFACES: &[Case] = &[
    quiet("mount", 32),
    quiet("keyed", 40),
    quiet("unkeyed", 30),
    quiet("conditional", 30),
    quiet("props", 40),
    quiet("listeners", 30),
    quiet("inputs", 36),
    quiet("hooks", 40),
    with_a_canvas("renderers", 32),
    quiet("raw", 26),
    quiet("sweep-transform", 98),
    quiet("sweep-background", 36),
    quiet("sweep-text", 48),
    quiet("interaction", 20),
];

/// The first difference between a case as `left` and as `right`, if they differ. A pair that
/// differs is played again, as `compare_with_v8` does and for its reason: which tick an
/// engine's answer lands in is a matter of scheduling, and a difference of that kind does not
/// come back. Answers with what the pair that agreed sent and logged, when one did.
///
/// A scene that `may_end`: built with an SDK that has not what a case uses, a scene throws and
/// is over. Two runs that end at the same tick, having sent the same, agree, and the answer
/// says that they ended. V8 and the guest do not word the error alike, so what each ended
/// with is not compared.
fn play_both(
    case: &Case,
    left: (&str, In, &str),
    right: (&str, In, &str),
    may_end: bool,
) -> Result<(String, bool), (String, Vec<String>)> {
    let mut found = None;
    for _ in 0..3 {
        let _turn = ui::ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let engine = || {
            let mut engine = case.engine();
            engine.expects_an_end = may_end;
            engine
        };
        let mut ours = play_in(left.1, left.2, engine(), case.ticks);
        let mut theirs = play_in(right.1, right.2, engine(), case.ticks);
        if case.logs_errors {
            for played in [&mut ours, &mut theirs] {
                for line in &mut played.logs {
                    if !line.starts_with("LOG ") {
                        *line = as_both_word_it(line);
                    }
                }
            }
        }
        for played in [&mut ours, &mut theirs] {
            for line in played.sent.iter_mut().flatten() {
                *line = by_value(line);
            }
        }
        match first_difference((left.0, &ours), (right.0, &theirs)) {
            Some(difference) => found = Some(difference),
            None => {
                let lines: usize = ours.sent.iter().map(Vec::len).sum();
                if let Some(ended) = &ours.ended {
                    let error = ended.lines().next().unwrap_or_default();
                    let ran = format!(
                        "both ended after {} ticks, {lines} lines sent: {error}",
                        ours.sent.len()
                    );
                    return Ok((ran, true));
                }
                // two runs that both stop short agree too
                assert_eq!(ours.sent.len(), case.ticks, "{}", case.label());
                let ran = format!(
                    "{} ticks, {lines} lines sent, {} logged",
                    case.ticks,
                    ours.logs.len()
                );
                return Ok((ran, false));
            }
        }
    }
    Err(found.unwrap())
}

/// Each case of `cases` as `left` and as `right`: prints which were the same and the first
/// difference of each that was not, and answers with those and the lines only one of the two
/// sent. `DCL_RETROFIT_CASE` names one case to play alone.
fn compare(
    what: &str,
    left: (&str, In, &str),
    right: (&str, In, &str),
    cases: &[Case],
) -> Vec<(String, Vec<String>)> {
    compare_to_an_end(what, left, right, cases, false).0
}

/// `compare`, for scenes that `may_end` (`play_both`): answers with the cases that
/// differ, and with those in which both ended, which are among the ones printed as the same.
fn compare_to_an_end(
    what: &str,
    left: (&str, In, &str),
    right: (&str, In, &str),
    cases: &[Case],
    may_end: bool,
) -> (Vec<(String, Vec<String>)>, Vec<String>) {
    let only = std::env::var("DCL_RETROFIT_CASE").ok();
    let mut differing = Vec::new();
    let mut same = Vec::new();
    let mut ended = Vec::new();
    for case in cases {
        if only.as_deref().is_some_and(|only| only != case.name) {
            continue;
        }
        match play_both(case, left, right, may_end) {
            Ok((ran, over)) => {
                same.push(format!("{} ({ran})", case.label()));
                if over {
                    ended.push(case.label());
                }
            }
            Err((found, lines)) => differing.push((case.label(), found, lines)),
        }
    }
    // (in one piece: other tests are printing too)
    let mut report = format!("\n==== {what}: {} against {} ====\n", left.0, right.0);
    for (case, found, _) in &differing {
        report += &format!("DIFFERS {case}: {found}\n");
    }
    report += &format!("the same, {} cases:\n", same.len());
    for case in &same {
        report += &format!("  {case}\n");
    }
    let names: Vec<&String> = differing.iter().map(|(case, ..)| case).collect();
    report += &format!("differing, {} cases: {names:?}", differing.len());
    println!("{report}");
    let differing = differing
        .into_iter()
        .map(|(case, _, lines)| (case, lines))
        .collect();
    (differing, ended)
}

fn names(differing: &[(String, Vec<String>)]) -> Vec<&str> {
    differing.iter().map(|(case, _)| case.as_str()).collect()
}

// The claim: the stock bundle in V8 and the rewritten one in the guest send the engine the
// same things tick for tick and log the same lines, but in the cases 7.24.3's own tween, input
// and pointer-event systems play otherwise than the library's (`SYSTEMS_DIFFER`) and those its
// adapter of React renders otherwise than the core (`INTERFACE_DIFFERS`), to which the
// rewritten one is held.
//
// `changed-by-a-callback` is here and in the scene with a transport for peers, and not in
// `CASES`: only those two scenes were built again with it. A scene's own component is the
// SDK's to write here, and the SDK's components are the core's: what an `onChange` callback
// of either changes of the other is sent in the tick the original sends it in.
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn a_rewritten_bundle_sends_what_the_original_sends() {
    let (original, rewritten) = (original(), rewritten());
    for cases in [&[quiet("changed-by-a-callback", 20)], CASES] {
        let differing = compare(
            "the claim",
            ("the original in V8", In::V8, &original),
            ("the rewritten in the guest", In::Guest, &rewritten),
            cases,
        );
        if std::env::var("DCL_RETROFIT_CASE").is_err() {
            assert_eq!(names(&differing), differing_on_a_core(ORIGINALS_SDK, cases));
        }
    }
}

// A control: the stock bundle as it is, in the guest, where no SDK of its own looks for a
// core and it runs on its own code. It sends what it sends in V8.
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn the_original_bundle_in_the_guest_sends_what_it_sends_in_v8() {
    let original = original();
    let differing = compare(
        "a control",
        ("the original in V8", In::V8, &original),
        ("the original in the guest", In::Guest, &original),
        CASES,
    );
    assert!(differing.is_empty(), "{:#?}", names(&differing));
}

// Another: the rewritten bundle in V8, which has no core, so the cooperative engine runs as
// the SDK's own code. It still sends what the original sends: where it does not (the cases of
// `SYSTEMS_DIFFER` here, and those below), the difference is between two SDKs' JavaScript and
// none of the core's doing.
#[test]
#[ignore = "needs the rewrite inputs built"]
fn the_rewritten_bundle_without_a_core_sends_what_the_original_sends() {
    let (original, rewritten) = (original(), rewritten());
    let differing = compare(
        "a control",
        ("the original in V8", In::V8, &original),
        ("the rewritten in V8", In::V8, &rewritten),
        CASES,
    );
    if std::env::var("DCL_RETROFIT_CASE").is_err() {
        assert_eq!(
            names(&differing),
            differing_for_its_systems(ORIGINALS_SDK, CASES)
        );
    }
}

// NOT THE SAME, and held to that: the cases of `ENGINES_DIFFER`, where the cooperative engine
// does not do as SDK 7.24.3's. Each differs with a core and without one, so in V8 too, where
// there is nothing but the two engines' JavaScript to differ. (It fails when the two come to
// agree, which is when the list is to be looked at again.)
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn where_the_cooperative_engine_is_not_sdk_7_24_3s() {
    let (original, rewritten) = (original(), rewritten());
    let every: Vec<String> = ENGINES_DIFFER.iter().map(Case::label).collect();
    for (place, name) in [
        (In::V8, "the rewritten in V8"),
        (In::Guest, "the rewritten in the guest"),
    ] {
        let differing = compare(
            "known to differ",
            ("the original in V8", In::V8, &original),
            (name, place, &rewritten),
            ENGINES_DIFFER,
        );
        if std::env::var("DCL_RETROFIT_CASE").is_err() {
            assert_eq!(names(&differing), every);
        }
    }
}

// NOT THE SAME EITHER, and held to that: the bundle rewritten with nothing held back from the
// core (`--core-writes-ui`). The two cases that give an element props 7.24.3 has no field for
// then send other values than the original, and only for the components 7.24.3's React adapter
// writes: the core has those fields and writes them (a `UiTransform`'s `elementId`, and a
// `UiText`'s). So does the one with several renderers, whose roots the core lays out one after
// another (`INTERFACE_DIFFERS`).
//
// The cases of `SYSTEMS_DIFFER` among these differ as they do for any rewritten bundle of
// 7.24.3: in a `PointerEvents` (1062) written again when a callback is taken away.
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn the_core_writes_a_user_interface_as_other_bytes() {
    let (original, rewritten) = (original(), rewritten_with_the_core_writing_the_interface());
    let differing = compare(
        "known to differ",
        ("the original in V8", In::V8, &original),
        (
            "the one whose interface the core writes, in the guest",
            In::Guest,
            &rewritten,
        ),
        INTERFACES,
    );
    // UiTransform, UiText, UiBackground, UiInput, UiDropdown
    let adapters = [1050, 1052, 1053, 1093, 1094].map(|id| format!(" component {id} at "));
    let for_its_systems = differing_for_its_systems(ORIGINALS_SDK, INTERFACES);
    for (case, lines) in &differing {
        assert!(!lines.is_empty(), "{case} differs in something else");
        for line in lines {
            let written = adapters.iter().any(|component| line.contains(component))
                || (for_its_systems.contains(case) && line.contains(" component 1062 at "));
            assert!(line.starts_with("put ") && written, "{case}: {line}");
        }
    }
    if std::env::var("DCL_RETROFIT_CASE").is_err() {
        assert_eq!(
            names(&differing),
            [
                "listeners",
                "renderers (with a canvas)",
                "raw",
                "sweep-transform",
                "sweep-text"
            ]
        );
    }
}

/// Cases for the scene with a composite. Its own entities are numbered from 515 there and not
/// from 512, so the cases whose engine speaks of entities by number are not among them.
const WITH_A_COMPOSITE: &[Case] = &[
    quiet("mount", 32),
    quiet("keyed", 40),
    quiet("hooks", 40),
    quiet("sweep-transform", 98),
    quiet("store-order", 14),
    quiet("store-loops", 16),
    quiet("store-getter", 12),
    quiet("store-before-core", 7),
    quiet("tween-removed", 14),
    quiet("tween-two-systems", 16),
    quiet("input-polling", 50),
];

// A scene with a composite. The SDK's build writes the last entity number the composite uses
// into the bundle's own `createEntityContainer` (DCL_MAX_COMPOSITE_ENTITY: 514 here), and the
// scene's entities are numbered after it. The rewrite reads that number out of the bundle and
// gives it to the library, whose own container then starts after it: this fails with a rewrite
// that does not (the test after this one).
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn a_bundle_with_a_composite_sends_what_the_original_sends() {
    let original = bundle("ui-compare-composite-7.24.3.prod.js");
    let rewritten = bundle("ui-compare-composite-7.24.3.core.js");
    let differing = compare(
        "the claim, with a composite",
        ("the original in V8", In::V8, &original),
        ("the rewritten in the guest", In::Guest, &rewritten),
        WITH_A_COMPOSITE,
    );
    if std::env::var("DCL_RETROFIT_CASE").is_err() {
        assert_eq!(
            names(&differing),
            differing_on_a_core(ORIGINALS_SDK, WITH_A_COMPOSITE)
        );
    }

    // and the entities are numbered from past the composite's 514, in both
    let _turn = ui::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let case = quiet("store-order", 6);
    for (place, source) in [(In::V8, &original), (In::Guest, &rewritten)] {
        let played = play_in(place, source, case.engine(), case.ticks);
        let born = born(&played);
        println!(
            "with a composite, {place:?}: the first entities made are {:?}",
            &born[..4]
        );
        // (515 is the root the SDK makes for the composite, which the engine is never sent)
        assert_eq!(born[..4], [516, 517, 518, 519], "{place:?}: {born:?}");
    }
}

// NOT THE SAME, and held to that: the same scene rewritten without the number
// (`--no-composite-number`). The library's entity container then knows of no composite, so
// the scene's entities are numbered from 512, which are the composite's.
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn not_told_of_its_composite_a_scene_takes_its_composites_entities() {
    let original = bundle("ui-compare-composite-7.24.3.prod.js");
    let rewritten = bundle("ui-compare-composite-7.24.3.core-no-composite-number.js");
    let differing = compare(
        "known to differ",
        ("the original in V8", In::V8, &original),
        (
            "the one not told of its composite, in the guest",
            In::Guest,
            &rewritten,
        ),
        WITH_A_COMPOSITE,
    );
    if std::env::var("DCL_RETROFIT_CASE").is_err() {
        let every: Vec<String> = WITH_A_COMPOSITE.iter().map(Case::label).collect();
        assert_eq!(names(&differing), every);
    }
    let _turn = ui::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let case = quiet("store-order", 6);
    let played = play_in(In::Guest, &rewritten, case.engine(), case.ticks);
    let born = born(&played);
    println!(
        "not told of its composite: the first entities made are {:?}",
        &born[..4]
    );
    assert_eq!(born[..4], [513, 514, 515, 516], "{born:?}");
}

// Genesis Plaza's central scene, whose composite uses the entities up to 517: its own are
// numbered from 518, in the original and in the rewritten bundle. (Nothing else of the plaza
// is compared: against this engine it is not the same from one run to the next.)
#[test]
#[ignore = "needs the guest built, and DCL_RETROFIT_PLAZA"]
fn the_plazas_entities_are_numbered_after_its_composites() {
    let Ok(folder) = std::env::var("DCL_RETROFIT_PLAZA") else {
        println!("DCL_RETROFIT_PLAZA is not set: nothing played");
        return;
    };
    let read = |name: &str| {
        std::fs::read_to_string(format!("{folder}/{name}"))
            .unwrap_or_else(|error| panic!("{folder}/{name}: {error}"))
    };
    let _turn = ui::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let original = read("central-plaza.prod.js");
    let rewritten = read("central-plaza.core.js");
    // what a scene takes for granted of an engine, as `look_at_a_scene` has it: a player and a
    // camera, both somewhere
    let engine = || {
        let mut tells = CrdtStore::default();
        for entity in [SceneEntityId::PLAYER, SceneEntityId::CAMERA] {
            tells.force_update(
                SceneComponentId::TRANSFORM,
                dcl_component::CrdtType::LWW_ANY,
                entity,
                Some(&mut dcl_component::DclReader::new(&transform(0.0))),
            );
        }
        Engine {
            files: vec![("scene.json".to_owned(), b"{}".to_vec())],
            tells: Some(tells),
            ..Default::default()
        }
    };
    for (place, source) in [(In::V8, &original), (In::Guest, &rewritten)] {
        let played = play_in(place, source, engine(), 8);
        let born = born(&played);
        println!(
            "the plaza, {place:?}: {} entities made in 8 ticks, the first {:?}",
            born.len(),
            &born[..4]
        );
        assert_eq!(born[0], 518, "{place:?}: {born:?}");
    }
}

// NOR THIS, which is the core's own known difference (`cases/odd-values-sent.ts`) and not the
// rewrite's: a number a scene leaves out of a value of a component the core writes. A scene
// built with 7.24.3 meets it once it is on the core, whoever put it there.
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn a_number_left_out_is_written_as_other_bytes() {
    let (original, rewritten) = (original(), rewritten());
    let differing = compare(
        "known to differ",
        ("the original in V8", In::V8, &original),
        ("the rewritten in the guest", In::Guest, &rewritten),
        &[quiet("differs: odd values sent", 8)],
    );
    assert_eq!(differing.len(), 1);
}

fn logged(played: &Played, line: &str) -> bool {
    // a logged line is the text in quotes, with the quotes inside it escaped
    let found = |logged: &String| logged.replace("\\\"", "\"").contains(line);
    played.logs.iter().any(found)
}

/// How many messages the core says it dealt with itself, in what `receive-dealt` logs.
fn dealt(played: &Played) -> u32 {
    played
        .logs
        .iter()
        .find_map(|logged| {
            let (_, count) = logged.split_once("the core dealt with ")?;
            count
                .trim_end_matches(|last: char| !last.is_ascii_digit())
                .parse::<u32>()
                .ok()
        })
        .unwrap_or_else(|| panic!("the core does not say: {:#?}", played.logs))
}

// Not a comparison, which cannot tell whose code ran: the two things the scene can see of the
// core, both of them cases the scene has for the cooperative SDK's own tests.
//
// `receive-dealt` asks the guest's core (`require('~system/EngineApi').ecs.receiving.counts()`)
// how many of the engine's messages it dealt with itself. It deals with none until an engine
// has started it and told it which entities are in use.
//
// `store-which` asks the core which queries it would answer (`ecs.store.query`), which is
// those whose every component's store it was given, and whether `engine.getEntitiesWith` hands
// back the core's own iterator.
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn the_rewritten_bundle_is_on_the_core_and_the_original_is_not() {
    let _turn = ui::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (original, rewritten) = (original(), rewritten());
    let receiving = told("receive-dealt", again_and_again, 14);

    let on_the_core = play_in(In::Guest, &rewritten, receiving.engine(), receiving.ticks);
    let count = dealt(&on_the_core);
    println!("the rewritten bundle in the guest: the core dealt with {count} messages");
    // as the cooperative SDK's own test has it (`tests/receive.rs`)
    assert!(count >= 7, "{count}: {:#?}", on_the_core.logs);

    let on_its_own = play_in(In::Guest, &original, receiving.engine(), receiving.ticks);
    let count = dealt(&on_its_own);
    println!("the original bundle in the guest: the core dealt with {count} messages");
    assert_eq!(count, 0, "{:#?}", on_its_own.logs);
    // and the two heard the same of the engine
    let heard = |played: &Played| -> Vec<String> {
        let lines = played.logs.iter();
        lines
            .filter(|line| !line.contains("the core dealt with"))
            .cloned()
            .collect()
    };
    assert_eq!(heard(&on_the_core), heard(&on_its_own));

    let which = quiet("store-which", 3);
    let queries = play_in(In::Guest, &rewritten, which.engine(), which.ticks);
    for line in &queries.logs {
        println!("{line}");
    }
    // the lines the cooperative SDK's own test holds its build to (`tests/stores.rs`); the
    // fourth of "the engine's" is UiTransform, whose store the core keeps though the bundle
    // writes it
    for line in [
        "the scene's own: the core, two of them: the core",
        "not objects: the core the core the core, with a schema of the scene's: the core",
        "the engine's: the core the core the core the core",
        "both: the core, eight: the core",
        "the sdk's own, defined by name: the core the core",
        "with values from before the core: the core the core",
        "defined after the core: the core the core, and from the moment it was: true",
        "asked through the engine: the core the core the sdk the sdk",
        "grow-only: the sdk, with one: the sdk the sdk",
        "and what it answers: 512:1+2",
    ] {
        assert!(logged(&queries, line), "{line}: {:#?}", queries.logs);
    }
}

/// Cases for the scene built with the older SDK: the one about what it differs in, and those
/// of the others that need nothing of their engine.
const OLDER: &[Case] = &[
    quiet("touched", 14),
    quiet("mount", 32),
    quiet("keyed", 40),
    quiet("hooks", 40),
    quiet("sweep-transform", 98),
    quiet("store-order", 14),
    quiet("store-loops", 16),
    quiet("store-getter", 12),
    quiet("store-before-core", 7),
    quiet("tween-removed", 14),
    quiet("tween-two-systems", 16),
    quiet("input-polling", 50),
];

/// The SDK that scene is built with.
const OLDER_SDK: Sdk = (7, 21, 1);

// A bundle of an SDK from before 7.22.3. Such an SDK sends every component a scene takes with
// `getMutable`, with a newer timestamp each time, changed or not; the library's engine and the
// core compare with what was last sent and send nothing for one that is the same. An engine
// applies a newer timestamp whatever the value, so those are two scenes to it. The rewrite
// knows which kind of SDK the bundle has (learnt from the reference build's code) and says so
// in the config; the engine then forgets what it last sent of a component as it is taken.
//
// Its user interface is the core's to render, as any rewritten bundle's, and differs from the
// original's in a `UiTransform` where `INTERFACE_DIFFERS` has a case for an SDK this old. In
// `sweep-transform` that is `scrollPosition` and `scrollVisible`: the sweep gives them as the
// component has them, which the core writes, and this SDK's adapter reads a name or a point.
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn a_bundle_of_an_sdk_that_sent_whatever_was_touched_still_does() {
    let original = bundle("ui-compare-7.21.1c.prod.js");
    let rewritten = bundle("ui-compare-7.21.1c.core.js");
    let differing = compare(
        "the claim, for an older sdk",
        ("the original in V8", In::V8, &original),
        ("the rewritten in the guest", In::Guest, &rewritten),
        OLDER,
    );
    for (case, lines) in &differing {
        assert!(!lines.is_empty(), "{case} differs in something else");
        for line in lines {
            let written = line.starts_with("put ") && line.contains(" component 1050 at ");
            assert!(written, "{case}: {line}");
        }
    }
    if std::env::var("DCL_RETROFIT_CASE").is_err() {
        assert_eq!(names(&differing), differing_on_a_core(OLDER_SDK, OLDER));
    }
    // a control: the original as it is, in the guest
    let differing = compare(
        "a control, for an older sdk",
        ("the original in V8", In::V8, &original),
        ("the original in the guest", In::Guest, &original),
        OLDER,
    );
    assert!(differing.is_empty(), "{:#?}", names(&differing));
}

// NOT THE SAME, and held to that: the same bundle rewritten without the config saying what
// its SDK did (`--takes-the-fix`), which then sends only what changed. And that the case tells
// the two kinds of SDK apart at all: the scene built with 7.24.3 does not send what the one
// built with the older SDK sends.
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn without_being_told_an_older_bundle_sends_only_what_changed() {
    let case = &[quiet("touched", 14)];
    let original = bundle("ui-compare-7.21.1c.prod.js");
    let rewritten = bundle("ui-compare-7.21.1c.core-takes-the-fix.js");
    let differing = compare(
        "known to differ",
        ("the original in V8", In::V8, &original),
        (
            "the one not told what its sdk did, in the guest",
            In::Guest,
            &rewritten,
        ),
        case,
    );
    assert_eq!(names(&differing), ["touched"]);
    let newer = bundle("ui-compare-7.24.3.prod.js");
    let differing = compare(
        "known to differ",
        ("the original of the older sdk in V8", In::V8, &original),
        ("the original of 7.24.3 in V8", In::V8, &newer),
        case,
    );
    assert_eq!(names(&differing), ["touched"]);
}

/// What the SDK for scenes with an authoritative server has that the SDK in this repository
/// has not, or does otherwise (`cases/authoritative.ts`, which says what each is).
const AUTHORITATIVE: &[Case] = &[
    quiet("authoritative-put", 14),
    told("received-then-set", values_to_be_set_again, 20),
    quiet("peers-messages", 7),
    told("reserved-entities", where_the_player_is, 16),
    told(
        "reserved-from-the-engine",
        where_the_player_and_the_camera_are,
        12,
    ),
    logging_errors(quiet("unreadable", 17)),
    logging_errors(told(
        "unreadable-from-the-engine",
        values_that_cannot_be_read,
        15,
    )),
    quiet("sent-to-peers", 12),
    quiet("sent-to-another", 8),
    quiet("validated", 11),
    quiet("crdt-state", 11),
];

/// The cases of `AUTHORITATIVE` that a bundle of that SDK plays the same on the engine of the
/// SDK in this repository.
const SAME_FOR_ANY_SDK: &[&str] = &["validated", "sent-to-another", "reserved-from-the-engine"];

/// The release that SDK's build was made towards.
const FOR_AN_AUTHORITATIVE_SERVER: Sdk = (7, 30, 2);

fn for_an_authoritative_server() -> (String, String) {
    (
        bundle("ui-compare-7.30.2c.prod.js"),
        bundle("ui-compare-7.30.2c.core.js"),
    )
}

// A bundle of the SDK for scenes with an authoritative server (the `auth-server` branch's).
// Its engine takes an authoritative put whatever its timestamp, passes over the messages that
// name an entity as peers do, defines no components of its own, guards the entities the
// renderer reserves, logs what applying a message throws, sends every transport one array, and
// does not keep a value that arrives as what was last sent; and its components have methods
// the bundle's own code for peers calls. The rewrite knows the bundle's SDK is that one (learnt
// from the reference build's crdt system) and says so in the config; the library's engine is
// then that SDK's in all of those, and the core is told what of it is the core's to do.
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn a_bundle_of_the_sdk_for_an_authoritative_server_does_as_that_sdk_does() {
    let (original, rewritten) = for_an_authoritative_server();
    let differing = compare(
        "the claim, for the sdk for an authoritative server",
        ("the original in V8", In::V8, &original),
        ("the rewritten in the guest", In::Guest, &rewritten),
        AUTHORITATIVE,
    );
    assert!(differing.is_empty(), "{:#?}", names(&differing));
    // a control: the original as it is, in the guest
    let differing = compare(
        "a control, for the sdk for an authoritative server",
        ("the original in V8", In::V8, &original),
        ("the original in the guest", In::Guest, &original),
        AUTHORITATIVE,
    );
    assert!(differing.is_empty(), "{:#?}", names(&differing));
    // another: the rewritten in V8, where there is no core and the library's engine is the
    // cooperative SDK's own code
    let differing = compare(
        "a control, for the sdk for an authoritative server",
        ("the original in V8", In::V8, &original),
        ("the rewritten in V8", In::V8, &rewritten),
        AUTHORITATIVE,
    );
    assert!(differing.is_empty(), "{:#?}", names(&differing));
}

/// Cases 7.24.3 cannot build or run, which the SDK for an authoritative server can.
const NEWER: &[Case] = &[
    quiet("sweep-areas", 30),
    quiet("sweep-left-to-the-sdk", 30),
    quiet("unknown-texture-mode", 12),
    quiet("sweep-inputs", 40),
];

// The same bundle in the cases the other SDKs' bundles are held to: those of `CASES`, and those
// of `ENGINES_DIFFER`, which this SDK does as the cooperative engine does (it has what 7.28
// fixed, and a network entity's removal is the bundle's own code's to write). Its user
// interface is the core's as any rewritten bundle's is (`INTERFACE_DIFFERS`).
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn a_bundle_for_an_authoritative_server_sends_what_the_original_sends_in_every_other_case() {
    let (original, rewritten) = for_an_authoritative_server();
    for cases in [CASES, ENGINES_DIFFER, NEWER] {
        let differing = compare(
            "the claim, for the sdk for an authoritative server",
            ("the original in V8", In::V8, &original),
            ("the rewritten in the guest", In::Guest, &rewritten),
            cases,
        );
        if std::env::var("DCL_RETROFIT_CASE").is_err() {
            assert_eq!(
                names(&differing),
                differing_on_a_core(FOR_AN_AUTHORITATIVE_SERVER, cases)
            );
        }
    }
}

// The same scene with a transport for peers ahead of the engine's own, which is where a scene
// that imports that SDK's code for peers has that SDK's, and so where every deployed scene of
// this SDK looked at has one. The engine's transport is then never alone: with a core, the SDK
// writes the entities shared with peers and the core the rest, and the SDK waits for the
// peers' transport before the engine is sent anything. `changed-while-sending` changes
// components during that wait, which are the next tick's messages: the core writes its
// components' changes when the SDK works out its own (`hold`), and not when it comes to send.
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn with_a_transport_for_peers_ahead_of_the_engines_the_bundle_still_does_as_its_sdk_does() {
    let original = bundle("ui-compare-peers-first-7.30.2c.prod.js");
    let rewritten = bundle("ui-compare-peers-first-7.30.2c.core.js");
    for cases in [&[quiet("changed-while-sending", 10)], AUTHORITATIVE, CASES] {
        let differing = compare(
            "the claim, with a transport for peers ahead of the engine's",
            ("the original in V8", In::V8, &original),
            ("the rewritten in the guest", In::Guest, &rewritten),
            cases,
        );
        if std::env::var("DCL_RETROFIT_CASE").is_err() {
            assert_eq!(
                names(&differing),
                differing_on_a_core(FOR_AN_AUTHORITATIVE_SERVER, cases)
            );
        }
    }
    // and the core is the one to deal with what the engine says, beside that transport
    let _turn = ui::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let receiving = told("receive-dealt", again_and_again, 14);
    let count = dealt(&play_in(
        In::Guest,
        &rewritten,
        receiving.engine(),
        receiving.ticks,
    ));
    println!("with a transport for peers ahead: the core dealt with {count} messages");
    assert!(count >= 7, "{count}");
}

// The same for a bundle of the SDK in this repository's line (7.24.3), whose own crdt system
// is the one the library's engine has for it: the scene with a transport for peers ahead of
// the engine's own. `changed-while-sending` changes components while that transport's send is
// waited for, which are the next tick's messages, in V8 and in the guest alike; the rewritten
// bundle is held to both. And `changed-by-a-callback`, which is the most visited scenes' rank
// 97: with this transport the SDK works out a tick's messages and the core is asked for its
// own (`hold`) as it does, component by component. The cases of `SYSTEMS_DIFFER` and of
// `INTERFACE_DIFFERS` differ here as they do without that transport.
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn what_a_scene_changes_while_a_send_is_waited_for_is_the_next_ticks_to_send() {
    let original = bundle("ui-compare-peers-first-7.24.3.prod.js");
    let rewritten = bundle("ui-compare-peers-first-7.24.3.core.js");
    let (mut differing, mut for_its_systems) = (Vec::new(), Vec::new());
    for (name, place) in [
        ("the original in V8", In::V8),
        ("the original in the guest", In::Guest),
    ] {
        let with_peers: &[Case] = &[
            quiet("changed-while-sending", 10),
            quiet("changed-by-a-callback", 20),
        ];
        for cases in [with_peers, CASES] {
            differing.extend(compare(
                "the claim, with a transport for peers ahead of the engine's",
                (name, place, &original),
                ("the rewritten in the guest", In::Guest, &rewritten),
                cases,
            ));
            for_its_systems.extend(differing_on_a_core(ORIGINALS_SDK, cases));
        }
    }
    if std::env::var("DCL_RETROFIT_CASE").is_err() {
        assert_eq!(names(&differing), for_its_systems);
    }
}

// NOT THE SAME, ON PURPOSE, and held to that. This one is a decision and not a fault: the
// guard is in every build, whatever the bundle's SDK would have done.
// The cooperative engine drops a message that arrives for an entity the renderer reserves
// unless the transport it came by says it may change those, which the transport to the
// renderer does. The SDK of a bundle like this one (7.24.3) takes such a message from anybody:
// so `reserved-entities`, which hands such messages to a transport that may not, to one that
// may, and has the engine speak, is one thing in the original and another once rewritten.
// Each is held to its own answer, the rewritten with a core and without one.
//
// What the renderer itself says of those entities is never dropped: `reserved-from-the-engine`
// is the same in both, and on the core the later messages are the core's own to take.
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn a_rewritten_bundle_guards_the_entities_the_renderer_reserves_whatever_its_sdk_did() {
    let (original, rewritten) = (original(), rewritten());
    let guarded = &[told("reserved-entities", where_the_player_is, 16)];
    let differing = compare(
        "meant to differ",
        ("the original in V8", In::V8, &original),
        ("the rewritten in the guest", In::Guest, &rewritten),
        guarded,
    );
    assert_eq!(differing.len(), 1);
    // each as itself, wherever it runs: neither answer is the engine's or the core's doing
    for (what, left, right) in [
        ("the original", (In::V8, &original), (In::Guest, &original)),
        (
            "the rewritten",
            (In::V8, &rewritten),
            (In::Guest, &rewritten),
        ),
    ] {
        let differing = compare(
            "a control",
            (&format!("{what} in V8"), left.0, left.1),
            (&format!("{what} in the guest"), right.0, right.1),
            guarded,
        );
        assert!(differing.is_empty(), "{what}: {:#?}", names(&differing));
    }
    {
        let _turn = ui::ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let case = &guarded[0];
        // The original takes what the transport that may not change them brings: the player
        // and an avatar moved at 3, both taken away at 5, and by 7 what the transport that
        // may brings is older than that and loses.
        let unguarded = play_in(In::V8, &original, case.engine(), case.ticks);
        for line in [
            "t3 player 9 | camera - | avatar 5 | a 9",
            "t5 player - | camera - | avatar - | a 9",
            "t7 player - | camera - | avatar - | a 9",
            "t14 player 31 | camera - | avatar - | a 9",
        ] {
            assert!(logged(&unguarded, line), "{line}: {:#?}", unguarded.logs);
        }
        // The rewritten drops all of that, and takes what the other transport brings and what
        // the engine says.
        let ours = play_in(In::Guest, &rewritten, case.engine(), case.ticks);
        for line in [
            "t3 player - | camera - | avatar - | a 9",
            "t5 player - | camera - | avatar - | a 9",
            "t7 player 12 | camera - | avatar 6 | a 9",
            "t9 player - | camera - | avatar 6 | a 9",
            "t14 player 31 | camera - | avatar 6 | a 9",
        ] {
            assert!(logged(&ours, line), "{line}: {:#?}", ours.logs);
        }
    }

    // what the renderer says, for this bundle and for one of the SDK that has the guard itself
    let from_the_engine = &[told(
        "reserved-from-the-engine",
        where_the_player_and_the_camera_are,
        12,
    )];
    let counted = told(
        "reserved-from-the-engine-dealt",
        where_the_player_and_the_camera_are,
        13,
    );
    let (lineage, lineage_rewritten) = for_an_authoritative_server();
    for (original, rewritten) in [(&original, &rewritten), (&lineage, &lineage_rewritten)] {
        let differing = compare(
            "the claim, for what the renderer says of its own entities",
            ("the original in V8", In::V8, original),
            ("the rewritten in the guest", In::Guest, rewritten),
            from_the_engine,
        );
        assert!(differing.is_empty(), "{:#?}", names(&differing));
        let _turn = ui::ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let played = play_in(In::Guest, rewritten, counted.engine(), counted.ticks);
        assert!(
            logged(&played, "t9 player 32 | camera 32"),
            "{:#?}",
            played.logs
        );
        // the second and the third of each are the core's
        assert_eq!(dealt_and_given_back(&played), (4, 0), "{:#?}", played.logs);
    }
}

// NOT THE SAME, and held to that: the same bundle rewritten without the config saying what
// its SDK is (`--no-authoritative-puts`), which is then given the engine of the SDK in this
// repository. Every case but three tells the two apart: `validated` does not, since the
// methods it calls are on every component of the cooperative SDK's, whatever the bundle; nor
// does `sent-to-another`, since a transport that is not one for peers is sent one array by
// both; nor `reserved-from-the-engine`, since what the renderer says is taken by both.
// (`reserved-entities` still does, though both guard those entities: the camera is spoken of
// there with authoritative puts.)
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn without_being_told_a_bundle_for_an_authoritative_server_gets_another_sdks_engine() {
    let original = bundle("ui-compare-7.30.2c.prod.js");
    let rewritten = bundle("ui-compare-7.30.2c.core-no-authoritative-puts.js");
    let differing = compare(
        "known to differ",
        ("the original in V8", In::V8, &original),
        (
            "the one not told what its sdk is, in the guest",
            In::Guest,
            &rewritten,
        ),
        AUTHORITATIVE,
    );
    if std::env::var("DCL_RETROFIT_CASE").is_err() {
        let every: Vec<String> = AUTHORITATIVE
            .iter()
            .filter(|case| !SAME_FOR_ANY_SDK.contains(&case.name))
            .map(Case::label)
            .collect();
        assert_eq!(names(&differing), every);
    }
}

// NOR THIS, with the config as it should be, and held to that: a transport the scene adds
// while a tick's messages are being sent. That SDK sends it the tick's messages with the rest;
// a core that sends alone has written them itself by then, and the newcomer is sent nothing
// of that tick. Without a core the library's engine does as that SDK does.
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn a_transport_added_as_a_tick_is_sent_is_not_sent_what_the_core_wrote() {
    let (original, rewritten) = for_an_authoritative_server();
    let case = &[quiet("differs: added while sending", 4)];
    let differing = compare(
        "known to differ",
        ("the original in V8", In::V8, &original),
        ("the rewritten in the guest", In::Guest, &rewritten),
        case,
    );
    assert_eq!(differing.len(), 1);
    let differing = compare(
        "a control",
        ("the original in V8", In::V8, &original),
        ("the rewritten in V8", In::V8, &rewritten),
        case,
    );
    assert!(differing.is_empty(), "{:#?}", names(&differing));
}

/// How many messages the core says it dealt with itself, and how many it gave back for failing
/// to apply them, in what a case made with `counted` logs.
fn dealt_and_given_back(played: &Played) -> (u32, u32) {
    let counts = played.logs.iter().find_map(|logged| {
        let (_, counts) = logged.split_once("the core dealt with ")?;
        let (dealt, rest) = counts.split_once(" and gave back ")?;
        let (given_back, _) = rest.split_once(' ')?;
        Some((dealt.parse().ok()?, given_back.parse().ok()?))
    });
    counts.unwrap_or_else(|| panic!("the core does not say: {:#?}", played.logs))
}

// Not a comparison, which cannot tell whose code ran: that the rewritten bundle of that SDK is
// on the core for what the cases above compare, and the original is not.
//
// `receive-dealt` is the case of the test for 7.24.3 above. `received-then-set-dealt` is
// `received-then-set` with the core saying how many of the engine's messages it dealt with
// itself. A message for an entity the SDK has not yet said is in use is the SDK's; after
// that the core takes those of the two components here that it writes. Six: the second
// Transform and Billboard for the first entity; the Billboard for each of the other two, whose
// Transform, read before it, was the SDK's; and both that take the second entity's away. The
// scene then sets each to the value that arrived, which is sent only if whoever stored the
// value forgot what was last sent. `unreadable-dealt` is `unreadable-from-the-engine`
// likewise: the core begins on the two values it cannot read and hands each back for the SDK
// to fail on and log, and deals with the two that follow.
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn the_bundle_for_an_authoritative_server_is_on_the_core_once_rewritten() {
    let _turn = ui::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (original, rewritten) = for_an_authoritative_server();
    let receiving = told("receive-dealt", again_and_again, 14);
    let count = dealt(&play_in(
        In::Guest,
        &rewritten,
        receiving.engine(),
        receiving.ticks,
    ));
    println!("for an authoritative server, rewritten: the core dealt with {count} messages");
    assert!(count >= 7, "{count}");
    let count = dealt(&play_in(
        In::Guest,
        &original,
        receiving.engine(),
        receiving.ticks,
    ));
    assert_eq!(count, 0);

    for (case, on_the_core) in [
        (
            told("received-then-set-dealt", values_to_be_set_again, 20),
            (6, 0),
        ),
        (
            told("unreadable-dealt", values_that_cannot_be_read, 15),
            (2, 2),
        ),
    ] {
        let played = play_in(In::Guest, &rewritten, case.engine(), case.ticks);
        let counts = dealt_and_given_back(&played);
        println!(
            "{}, rewritten: the core dealt with {} messages and gave back {}",
            case.name, counts.0, counts.1
        );
        assert_eq!(counts, on_the_core, "{}: {:#?}", case.name, played.logs);
        let played = play_in(In::Guest, &original, case.engine(), case.ticks);
        assert_eq!(dealt_and_given_back(&played), (0, 0), "{}", case.name);
    }
}

const STRICT: &str = "\"use strict\";";

/// A deployed scene's `scene.json`, which is also its deployment's metadata: one parcel at
/// the origin, where the engine below has the player.
const DEPLOYED: &str = r#"{"ecs7":true,"runtimeVersion":"7","main":"bin/index.js","display":{"title":"A scene","description":""},"owner":"","contact":{"name":"","email":""},"tags":[],"scene":{"base":"0,0","parcels":["0,0"]},"spawnPoints":[{"name":"spawn1","default":true,"position":{"x":[0,3],"y":[0,0],"z":[0,3]},"cameraTarget":{"x":8,"y":1,"z":8}}],"requiredPermissions":[],"featureToggles":{}}"#;

/// A clock that counts calls and dice that always fall the same way, for a scene to be the
/// same from one run to the next (`DCL_RETROFIT_STEADY`).
const STEADY: &str = "(function(){var D=Date,t=17e11,s=12345;\
function Steady(){var a=arguments;\
if(!(this instanceof Steady))return new D(t).toString();\
return a.length?new(D.bind.apply(D,[null].concat([].slice.call(a)))):new D(t)}\
Steady.now=function(){return t+=16};Steady.parse=D.parse;Steady.UTC=D.UTC;\
Steady.prototype=D.prototype;globalThis.Date=Steady;\
Math.random=function(){s=(s*1103515245+12345)%2147483648;return s/2147483648}})();";

/// The guest's `Math`, for V8 to have in its place (`DCL_RETROFIT_STEADY`). An engine is free
/// to round `sin`, `cos`, `hypot`, `exp`, `log`, `pow` and the rest as it likes, and V8 and
/// the C library the guest's interpreter is built against differ in the last bit for some
/// arguments, so a scene that places things with them sends other bytes. This is those
/// functions of that library as a module of their own (`guest_math.c`, which says how it is
/// built), and V8 runs WebAssembly, where arithmetic is the same everywhere: the same bits as
/// in the guest, which is left as it is. The `**` operator is V8's own still.
const GUEST_MATH: &[u8] = include_bytes!("guest_math.wasm");

/// The script that puts `GUEST_MATH` in place of V8's.
fn guest_math() -> String {
    let bytes = GUEST_MATH
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "(function(){{var e=new WebAssembly.Instance(new WebAssembly.Module(new Uint8Array([{bytes}])),{{}}).exports;\
['sin','cos','tan','asin','acos','atan','sinh','cosh','tanh','asinh','acosh','atanh','exp','expm1','log','log1p','log2','log10','cbrt']\
.forEach(function(n){{var f=e[n];Math[n]=function(x){{return f(+x)}}}});\
Math.atan2=function(a,b){{return e.atan2(+a,+b)}};Math.pow=function(a,b){{return e.pow(+a,+b)}};\
Math.hypot=function(){{var n=arguments.length;if(n===0)return 0;var r=+arguments[0];if(n===1)return Math.abs(r);\
for(var i=1;i<n;i++)r=e.hypot(r,+arguments[i]);return r}}}})();"
    )
}

// A COUNT, and no claim: deployed scenes nobody here wrote, each as it was deployed and as the
// preprocessor rewrote it. `DCL_RETROFIT_CENSUS` names a file with a scene to a line: a label,
// the original's path and the rewritten bundle's path, tabs between; `DCL_RETROFIT_TICKS` says
// for how long (60). A scene that reads a clock or draws a number is not the same from one run
// to the next against this engine, so each original is first played twice in V8: where those
// two part is as far as anything can be said of the scene. Then two things are asked of the
// rewritten bundle in the guest: whether it is the same as the original in the guest, which
// is the rewrite alone, and whether it is the same as the original in V8, which is all of it.
//
// `DCL_RETROFIT_STEADY` takes the clock and the dice away from every run, so that more scenes
// are the same from one run to the next and the comparison goes further: `Date.now()` then
// counts up by sixteen with each call, `new Date()` is that moment, and `Math.random()` goes
// through one fixed sequence, and V8 has the guest's `Math` (`GUEST_MATH`). A scene is then
// the same twice unless it depends on when an answer of the engine's arrives.
#[test]
#[ignore = "needs the guest built, and DCL_RETROFIT_CENSUS"]
fn what_deployed_scenes_send_once_rewritten() {
    let Ok(list) = std::env::var("DCL_RETROFIT_CENSUS") else {
        println!("DCL_RETROFIT_CENSUS is not set: nothing played");
        return;
    };
    let ticks = std::env::var("DCL_RETROFIT_TICKS")
        .ok()
        .and_then(|ticks| ticks.parse().ok())
        .unwrap_or(60);
    // what a scene takes for granted of an engine: a player and a camera, both somewhere, how
    // the camera is held, a canvas, a realm, and its own deployment
    let engine = || {
        let mut tells = CrdtStore::default();
        for entity in [SceneEntityId::PLAYER, SceneEntityId::CAMERA] {
            tells.force_update(
                SceneComponentId::TRANSFORM,
                dcl_component::CrdtType::LWW_ANY,
                entity,
                Some(&mut dcl_component::DclReader::new(&transform(0.0))),
            );
        }
        let camera = prost::Message::encode_to_vec(
            &dcl_component::proto_components::sdk::components::PbCameraMode { mode: 1 },
        );
        tells.force_update(
            SceneComponentId::CAMERA_MODE,
            dcl_component::CrdtType::LWW_ANY,
            SceneEntityId::CAMERA,
            Some(&mut dcl_component::DclReader::new(&camera)),
        );
        let pointer = prost::Message::encode_to_vec(
            &dcl_component::proto_components::sdk::components::PbPointerLock {
                is_pointer_locked: false,
            },
        );
        tells.force_update(
            SceneComponentId::POINTER_LOCK,
            dcl_component::CrdtType::LWW_ANY,
            SceneEntityId::CAMERA,
            Some(&mut dcl_component::DclReader::new(&pointer)),
        );
        ui::tell_of_a_canvas(&mut tells);
        let realm = prost::Message::encode_to_vec(
            &dcl_component::proto_components::sdk::components::PbRealmInfo {
                base_url: "https://realm.example".to_owned(),
                realm_name: "example".to_owned(),
                network_id: 1,
                comms_adapter: "offline".to_owned(),
                is_preview: false,
                room: None,
                is_connected_scene_room: None,
            },
        );
        tells.force_update(
            SceneComponentId::REALM_INFO,
            dcl_component::CrdtType::LWW_ANY,
            SceneEntityId::ROOT,
            Some(&mut dcl_component::DclReader::new(&realm)),
        );
        Engine {
            files: vec![("scene.json".to_owned(), DEPLOYED.as_bytes().to_vec())],
            tells: Some(tells),
            answer: Some(Box::new(|call| match call {
                common::rpc::RpcCall::EntityDefinition { response, .. } => {
                    response.send(Some(common::rpc::EntityDefinitionResponse {
                        collection: [("scene.json".to_owned(), "bafy".to_owned())]
                            .into_iter()
                            .collect(),
                        base_url: "https://content.example/".to_owned(),
                        metadata: Some(DEPLOYED.to_owned()),
                    }));
                }
                // the player the scene runs for, and nobody else
                common::rpc::RpcCall::GetUserData { user, response } => {
                    response.send(match user.as_deref() {
                        None | Some(players::ME) => Ok(players::profile(players::ME, "me")),
                        Some(_) => Err(()),
                    })
                }
                _ => (),
            })),
            // a scene that throws out of a system is given up, and that is its run
            expects_an_end: true,
            answers_ahead_of_the_tick: true,
            ..Default::default()
        }
    };
    // Where the name of an error begins, given where the `Error` in it is (`TypeError`).
    fn named_from(line: &str, at: usize) -> usize {
        line[..at]
            .rfind(|c: char| !c.is_alphanumeric())
            .map_or(0, |before| before + 1)
    }
    // an error is logged with where it was thrown, which is never the same text in two
    // bundles, and V8's host and the guest do not word a rejection alike: what was thrown is
    // kept, as `ERROR` and the error's own name and message
    let play = |place: In, source: &str| {
        let mut played = play_in(place, source, engine(), ticks);
        // DCL_RETROFIT_ERRORS: what a run logged that is not a scene's own line, as it was
        // (`all`: every line it logged)
        if let Ok(which) = std::env::var("DCL_RETROFIT_ERRORS") {
            let wanted = |line: &&String| which == "all" || !line.starts_with("LOG ");
            for line in played.logs.iter().filter(wanted) {
                let line = line
                    .replace('\n', " | ")
                    .chars()
                    .take(900)
                    .collect::<String>();
                println!("CENSUS-ERROR\t{place:?}\t{}\t{line}", source.len());
            }
        }
        // DCL_RETROFIT_SENT: every line a run sent that has this text in it, with its tick
        if let Ok(wanted) = std::env::var("DCL_RETROFIT_SENT") {
            for (tick, lines) in played.sent.iter().enumerate() {
                for line in lines.iter().filter(|line| line.contains(&wanted)) {
                    let line = line.chars().take(300).collect::<String>();
                    println!("CENSUS-SENT\t{place:?}\t{}\t{tick}\t{line}", source.len());
                }
            }
        }
        for line in &mut played.logs {
            if let Some(end) = line.find('\n') {
                line.truncate(end);
            }
            if let Some(end) = line.find("    at ") {
                line.truncate(line[..end].trim_end().len());
            }
            if let (true, Some(at)) = (line.starts_with("ERROR "), line.rfind("Error: ")) {
                *line = format!("ERROR {}", &line[named_from(line, at)..]);
            }
        }
        played
    };
    let short = |said: &str| {
        said.replace('\n', " | ")
            .chars()
            .take(500)
            .collect::<String>()
    };
    // The tick two runs first send different things in, with what only one of them sent.
    let parted = |left: &Played, right: &Played| {
        let tick = (0..left.sent.len().max(right.sent.len()))
            .find(|&tick| left.sent.get(tick) != right.sent.get(tick))?;
        let (ours, theirs) = (left.sent.get(tick), right.sent.get(tick));
        let only = |these: Option<&Vec<String>>, those: Option<&Vec<String>>| {
            let these = these.map(Vec::as_slice).unwrap_or_default();
            let those = those.map(Vec::as_slice).unwrap_or_default();
            let only: Vec<&String> = these.iter().filter(|line| !those.contains(line)).collect();
            let shown = only.iter().take(6).collect::<Vec<_>>();
            format!("{} lines, the first {shown:?}", only.len())
        };
        Some((
            tick,
            format!(
                "only the first sent {}; only the second sent {}",
                only(ours, theirs),
                only(theirs, ours)
            ),
        ))
    };
    // Everything a run sent, whichever tick it was in: an answer of the engine's reaches a
    // scene in the guest a tick apart from where it reaches it in V8.
    fn all_sent(played: &Played) -> Vec<&String> {
        let mut lines: Vec<&String> = played.sent.iter().flatten().collect();
        lines.sort();
        lines
    }
    // What two runs logged, in whatever order: a rejection is logged when an engine comes to
    // it, which is not when the other does. The first line only one of them logged.
    // Between the two engines an error is not worded alike either (V8 cannot "read properties
    // of undefined", QuickJS cannot "read property of undefined", and each prints an error it
    // is handed its own way): there a line is kept as far as its first error's name, and an
    // error's own line is that name alone.
    let logged_apart = |left: &Played, right: &Played, two_engines: bool| {
        let lines = |played: &Played| {
            let line = |line: &String| match (two_engines, line.find("Error")) {
                (true, Some(at)) => {
                    let from = named_from(line, at);
                    let name = line[from..]
                        .split(|c: char| !c.is_alphanumeric())
                        .next()
                        .unwrap_or_default();
                    match line.starts_with("ERROR ") {
                        true => format!("ERROR {name}"),
                        false => format!("{}{name}", line[..from].replace(['"', '[', ']'], "")),
                    }
                }
                _ => line.clone(),
            };
            played.logs.iter().map(line).collect::<Vec<_>>()
        };
        let (mut ours, mut theirs) = (lines(left), lines(right));
        ours.sort();
        theirs.sort();
        (ours != theirs).then(|| {
            let only = |these: &[String], those: &[String]| {
                these.iter().find(|line| !those.contains(line)).cloned()
            };
            format!(
                "only the first logged {:?}; only the second logged {:?}",
                only(&ours, &theirs),
                only(&theirs, &ours)
            )
        })
    };
    for line in std::fs::read_to_string(&list).expect("the list").lines() {
        let [label, original, rewritten] = line.split('\t').collect::<Vec<_>>()[..] else {
            panic!("{line}: not a label and two paths");
        };
        let steady = std::env::var("DCL_RETROFIT_STEADY").is_ok();
        let read = |path: &str, place: In| {
            let source = std::fs::read_to_string(path).unwrap_or_else(|_| panic!("{path}"));
            let math = match place {
                In::V8 => guest_math(),
                In::Guest => String::new(),
            };
            // (after the directive both begin with, which has to stay the first thing)
            match (steady, source.strip_prefix(STRICT)) {
                (true, Some(rest)) => format!("{STRICT}{STEADY}{math}{rest}"),
                // a script that is not strict code, which the rewrite leaves as it is
                (true, None) => format!("{STEADY}{math}{source}"),
                _ => source,
            }
        };
        let in_v8 = read(original, In::V8);
        let (original, rewritten) = (read(original, In::Guest), read(rewritten, In::Guest));
        let _turn = ui::ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let played = std::panic::catch_unwind(|| {
            let once = play(In::V8, &in_v8);
            let twice = play(In::V8, &in_v8);
            let moved = play(In::Guest, &original);
            let ours = play(In::Guest, &rewritten);
            (once, twice, moved, ours)
        });
        let Ok((once, twice, moved, ours)) = played else {
            println!("CENSUS\t{label}\tfailed to play");
            continue;
        };
        // as far as the original is the same as itself, or not
        let own = parted(&once, &twice).map(|(tick, _)| tick);
        let own_logs = logged_apart(&once, &twice, false).is_some();
        let verdict = |left: &Played, right: &Played, two_engines: bool| {
            let sent = match (own, parted(left, right)) {
                (_, None) => "sent the same".to_owned(),
                (_, Some((tick, _))) if all_sent(left) == all_sent(right) => {
                    format!("sent the same things, in other ticks from tick {tick}")
                }
                (Some(own), Some((tick, _))) if tick >= own => {
                    format!("sent the same until the original parts from itself (tick {own})")
                }
                (_, Some((tick, said))) => format!("SENT DIFFERS at tick {tick}: {}", short(&said)),
            };
            let logged = match (own_logs, logged_apart(left, right, two_engines)) {
                (_, None) => "logged the same".to_owned(),
                (true, Some(_)) => "logs not the same from run to run".to_owned(),
                (false, Some(said)) => format!("LOGGED DIFFERS: {}", short(&said)),
            };
            let ended = |played: &Played| {
                let ended = played
                    .ended
                    .as_deref()
                    .and_then(|ended| ended.lines().next());
                ended.map(str::to_owned)
            };
            let end = match (ended(left), ended(right)) {
                (None, None) => String::new(),
                (ours, theirs) if ours == theirs => format!("; both ended with {ours:?}"),
                (ours, theirs) => format!("; ENDED DIFFERS: {ours:?} and {theirs:?}"),
            };
            format!("{sent}; {logged}{end}")
        };
        let rewrite = verdict(&moved, &ours, false);
        let whole = verdict(&once, &ours, true);
        let lines: usize = once.sent.iter().map(Vec::len).sum();
        let ran = format!(
            "{} ticks, {lines} lines sent, {} logged; rewritten {} ticks",
            once.sent.len(),
            once.logs.len(),
            ours.sent.len()
        );
        let verdict = format!("REWRITE {rewrite}\tWHOLE {whole}");
        println!("CENSUS\t{label}\t{ran}\t{verdict}");
    }
}

/// Older builds of the SDK for an authoritative server, each as the build its reference was
/// made from (a published one) and the cases its bundle plays otherwise once rewritten.
const OLDER_FOR_AN_AUTHORITATIVE_SERVER: &[(&str, &[&str])] = &[
    ("7.27.1-451d001", FALSE_VALUES),
    ("7.26.1-dae48fb", UNGUARDED_AND_FALSE_VALUES),
    ("7.26.1-96e9a29", UNGUARDED_AND_FALSE_VALUES),
];

/// The cases with a component defined straight from a number, a string or a boolean, whose 0,
/// '' and false an SDK from before 7.28's fix reads as not there (`get` throws).
const FALSE_VALUES: &[&str] = &[
    "crdt-state",
    "store-queries",
    "store-values",
    "store-errors",
    "store-reuse",
];

/// Those, and the one that hands messages for the entities the renderer reserves to a
/// transport that may not change them, which an SDK from before the guard takes.
const UNGUARDED_AND_FALSE_VALUES: &[&str] = &[
    "reserved-entities (with its engine's half)",
    "crdt-state",
    "store-queries",
    "store-values",
    "store-errors",
    "store-reuse",
];

// Bundles of older builds of that SDK, which deployed scenes carry: the `auth-server` branch as
// it was before it took main's fixes of 7.28 (the first), before the guard on the entities the
// renderer reserves and the byte buffer's fix of 7.27 as well (the second), and before 7.27's
// entity container too (the third). Their component function and crdt system are that SDK's
// own, so the config says the same of them (`authoritativePuts`), and the library's engine has
// every one of those fixes: a rewritten bundle is the original but where its SDK was since
// fixed. Each is held to the cases that tell, to those its own tween, input and pointer-event
// systems play otherwise than the library's (`SYSTEMS_DIFFER`), to those its adapter of React
// renders otherwise than the core (`INTERFACE_DIFFERS`), and to no others: the third's older
// entity container shows in none of them.
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn an_older_bundle_for_an_authoritative_server_differs_only_where_its_sdk_was_since_fixed() {
    let mut found = Vec::new();
    for (build, _) in OLDER_FOR_AN_AUTHORITATIVE_SERVER {
        let original = bundle(&format!("ui-compare-{build}.prod.js"));
        let rewritten = bundle(&format!("ui-compare-{build}.core.js"));
        let mut differing = Vec::new();
        let mut in_the_guest = Vec::new();
        for cases in [AUTHORITATIVE, CASES, ENGINES_DIFFER, NEWER] {
            differing.extend(compare(
                &format!("the claim, for the build {build}"),
                ("the original in V8", In::V8, &original),
                ("the rewritten in the guest", In::Guest, &rewritten),
                cases,
            ));
            // a control: the original as it is, in the guest. It is held against a bundle
            // that it logs an error, which the original does in some of the cases its SDK
            // was since fixed for.
            in_the_guest.extend(compare(
                &format!("a control, for the build {build}"),
                ("the original in V8", In::V8, &original),
                ("the original in the guest", In::Guest, &original),
                cases,
            ));
        }
        let owned = |differing: &[(String, Vec<String>)]| -> Vec<String> {
            names(differing).into_iter().map(str::to_owned).collect()
        };
        let (differing, in_the_guest) = (owned(&differing), owned(&in_the_guest));
        println!("OLDER {build}: {differing:?} | the original in the guest: {in_the_guest:?}");
        found.push((differing, in_the_guest));
    }
    if std::env::var("DCL_RETROFIT_CASE").is_ok() {
        return;
    }
    for ((build, fixed_since), (differing, in_the_guest)) in
        OLDER_FOR_AN_AUTHORITATIVE_SERVER.iter().zip(&found)
    {
        let sdk = release(build);
        let expected: Vec<String> = [AUTHORITATIVE, CASES, ENGINES_DIFFER, NEWER]
            .iter()
            .flat_map(|cases| cases.iter())
            .filter(|case| {
                fixed_since.contains(&case.label().as_str()) || differs_on_a_core(sdk, case)
            })
            .map(Case::label)
            .collect();
        assert_eq!(differing, &expected, "{build}");
        for case in in_the_guest {
            assert!(fixed_since.contains(&case.as_str()), "{build}: {case}");
        }
    }
}

/// A newer build of the SDK for an authoritative server, which deployed scenes carry too.
const NEWER_FOR_AN_AUTHORITATIVE_SERVER: &str = "7.34.1-456d0c1";

/// Whether the rewrite gave a bundle the library's input system, pointer-event system and
/// renderer of a user interface, which it does only where it knows the bundle's own.
fn has_every_seam(rewritten: &str) -> bool {
    [
        "createInputSystem",
        "createPointerEventsSystem",
        "createReconciler",
    ]
    .iter()
    .all(|seam| rewritten.contains(&format!("__dclCoreRetrofit.{seam}(")))
}

// A bundle of that build is known a function at a time: its engine by the table of the build
// above, and its pointer-event system and its adapter of React by the table of the releases
// from 7.34.0, which it shares them with. It is held to what the bundle above is: the original
// in V8 and the rewritten in the guest send and log the same in every case, but those of
// `INTERFACE_DIFFERS` for its release, which are none.
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn a_newer_bundle_for_an_authoritative_server_sends_what_the_original_sends() {
    let build = NEWER_FOR_AN_AUTHORITATIVE_SERVER;
    let original = bundle(&format!("ui-compare-{build}.prod.js"));
    let rewritten = bundle(&format!("ui-compare-{build}.core.js"));
    assert!(has_every_seam(&rewritten), "{build}");
    for cases in [AUTHORITATIVE, CASES, ENGINES_DIFFER, NEWER] {
        let differing = compare(
            &format!("the claim, for the build {build}"),
            ("the original in V8", In::V8, &original),
            ("the rewritten in the guest", In::Guest, &rewritten),
            cases,
        );
        if std::env::var("DCL_RETROFIT_CASE").is_err() {
            assert_eq!(
                names(&differing),
                differing_on_a_core(release(build), cases)
            );
        }
    }
}

/// Published releases of the SDK, the first of each run of releases that the rewrite knows by
/// one table and the newest, each with the source its scene was built from
/// (`rewrite-inputs/flavours.tsv`): `new` has the cases of `NEWER`, and
/// `oldest` looks for `Tags` as it runs, which an SDK from before 7.10.4 does not have.
const RELEASES: &[(&str, &str)] = &[
    ("7.7.2", "oldest"),
    ("7.8.5", "oldest"),
    ("7.8.16", "oldest"),
    ("7.10.4", "old"),
    ("7.20.4", "old"),
    ("7.22.0", "old"),
    ("7.22.3", "mid"),
    ("7.27.0", "new"),
    ("7.28.0", "new"),
    ("7.33.0", "new"),
    ("7.34.0", "new"),
    ("7.35.2", "new"),
];

/// A release's number, or that of the release a build was made towards (`7.27.1-451d001`).
fn release(name: &str) -> Sdk {
    let number = name.split('-').next().expect(name);
    let mut parts = number.split('.').map(|part| part.parse().expect(name));
    let mut next = || parts.next().expect(name);
    (next(), next(), next())
}

/// The cases of `lists` a bundle of a release plays otherwise once rewritten, in the order they
/// are played: those of `SYSTEMS_DIFFER` and `INTERFACE_DIFFERS` for the release, and those of
/// `ENGINES_DIFFER`, which 7.28.0 fixed, for a release from before it. But for the cases that
/// `ended` in both, where the scene was over before it came to what differs.
fn fixed_since(name: &str, lists: &[&[Case]], ended: &[String]) -> Vec<String> {
    let sdk = release(name);
    let engines = |case: &Case| ENGINES_DIFFER.iter().any(|other| other.name == case.name);
    lists
        .iter()
        .flat_map(|cases| cases.iter())
        .filter(|case| differs_on_a_core(sdk, case) || (sdk < (7, 28, 0) && engines(case)))
        .map(Case::label)
        .filter(|label| !ended.contains(label))
        .collect()
}

// The scene built with a published release of the SDK, for every table the rewrite has of
// those: the original in V8 and the rewritten in the guest send and log the same in every
// case, but in those its SDK was since fixed for. `DCL_RETROFIT_RELEASES` names a file with
// other releases to play, one to a line with the source its scene was built from, a tab
// between: `rewrite-inputs/releases.tsv` is every release there is, once
// `build_rewrite_inputs.sh --releases` has built them.
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn a_bundle_of_a_published_release_differs_only_where_its_sdk_was_since_fixed() {
    let releases: Vec<(String, String)> = match std::env::var("DCL_RETROFIT_RELEASES") {
        Ok(list) => std::fs::read_to_string(&list)
            .unwrap_or_else(|error| panic!("{list}: {error}"))
            .lines()
            .filter_map(|line| {
                let mut columns = line.split('\t');
                Some((columns.next()?.to_owned(), columns.next()?.to_owned()))
            })
            .collect(),
        Err(_) => RELEASES
            .iter()
            .map(|(name, source)| ((*name).to_owned(), (*source).to_owned()))
            .collect(),
    };
    let mut found = Vec::new();
    for (name, source) in &releases {
        let original = bundle(&format!("ui-compare-rel-{name}.prod.js"));
        let rewritten = bundle(&format!("ui-compare-rel-{name}.core.js"));
        let (mut differing, mut ended) = (Vec::new(), Vec::new());
        let lists: &[&[Case]] = if source == "new" {
            &[CASES, ENGINES_DIFFER, NEWER]
        } else {
            &[CASES, ENGINES_DIFFER]
        };
        let began = std::time::Instant::now();
        for cases in lists {
            let (differ, end) = compare_to_an_end(
                &format!("the claim, for the release {name}"),
                ("the original in V8", In::V8, &original),
                ("the rewritten in the guest", In::Guest, &rewritten),
                cases,
                true,
            );
            differing.extend(differ);
            ended.extend(end);
        }
        // A case that uses what the release's SDK has not is an error of the scene's own,
        // which V8 and the guest word otherwise: such a case is not the same as the original
        // in V8, and is the same as the original in the guest. It is played so, and set apart.
        let expected = fixed_since(name, lists, &ended);
        let mut worded = Vec::new();
        let differing: Vec<String> = names(&differing)
            .into_iter()
            .filter(|label| {
                if expected.iter().any(|case| case == label) {
                    return true;
                }
                let case = lists
                    .iter()
                    .flat_map(|cases| cases.iter())
                    .find(|case| case.label() == *label)
                    .expect("a case of the lists");
                // (the errors as far as two bundles word them alike: where in the script
                // one was thrown is a line further down in the rewritten one)
                let case = &Case {
                    name: case.name,
                    says: case.says,
                    said: case.said,
                    ticks: case.ticks,
                    logs_errors: true,
                };
                let same = match play_both(
                    case,
                    ("the original in the guest", In::Guest, &original),
                    ("the rewritten in the guest", In::Guest, &rewritten),
                    true,
                ) {
                    Ok(_) => true,
                    Err((found, _)) => {
                        println!("DIFFERS IN THE GUEST TOO, {name}, {label}: {found}");
                        false
                    }
                };
                if same {
                    worded.push((*label).to_owned());
                }
                !same
            })
            .map(str::to_owned)
            .collect();
        println!(
            "RELEASE\t{name}\t{source}\t{differing:?}\tended alike: {ended:?}\tthe scene's own error, worded otherwise: {worded:?}\t{:.0} s",
            began.elapsed().as_secs_f32()
        );
        found.push((differing, expected));
    }
    if std::env::var("DCL_RETROFIT_CASE").is_ok() {
        return;
    }
    let wrong: Vec<String> = releases
        .iter()
        .zip(&found)
        .filter(|(_, (differing, expected))| differing != expected)
        .map(|((name, _), (differing, _))| format!("{name}: {differing:?}"))
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// What the react-ecs of the Explorer's own SDK builds has that a published release from before
/// 7.34.0 has not (`rewrite-inputs/explorer`): drag listeners, listeners given the event, a video behind an
/// element, a tree rendered to a texture, and where an element is scrolled to and which of its
/// bars are shown, as a creator says them.
const OF_THE_EXPLORERS_BUILDS: &[Case] = &[
    quiet("explorer-drags", 18),
    quiet("explorer-video", 12),
    quiet("explorer-texture", 12),
    quiet("explorer-scroll", 16),
];

// A bundle of one of the Explorer's own SDK builds has its user interface rendered by the core
// too: the core's renderer registers the three drag listeners, gives every listener the event,
// writes a video as a background, makes a tree rendered to a texture under its entity, and
// reads a scroll bar's name and an element's name or a point to scroll to.
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn a_bundle_of_the_explorers_own_sdk_has_its_interface_rendered_by_the_core() {
    rendered_by_the_core("7.28.1c", true);
}

// And one of the build the Explorer's own scenes are built with since, whose pointer-event
// system and adapter of React are later ones. That adapter writes a `UiTransform` as the core
// does (the older one gives every element a `rightOf` of 0, which the core leaves out), so
// the bytes do not tell whose they are.
#[test]
#[ignore = "needs the guest built, and the rewrite inputs built"]
fn a_bundle_of_a_later_build_of_the_explorers_own_sdk_has_too() {
    rendered_by_the_core("7.33.1-76c9960", false);
}

fn rendered_by_the_core(build: &str, as_other_bytes: bool) {
    let original = bundle(&format!("ui-compare-{build}.prod.js"));
    let rewritten = bundle(&format!("ui-compare-{build}.core.js"));
    assert!(has_every_seam(&rewritten), "{build}");
    let differing = compare(
        "the claim, for one of the Explorer's own sdk builds",
        ("the original in V8", In::V8, &original),
        ("the rewritten in the guest", In::Guest, &rewritten),
        OF_THE_EXPLORERS_BUILDS,
    );
    assert!(differing.is_empty(), "{:#?}", names(&differing));
    // and it is the core that wrote it: the same values, and not the bytes the bundle's own
    // adapter writes them as, where that adapter's are not the core's
    let case = &OF_THE_EXPLORERS_BUILDS[1];
    let from_v8 = play_in(In::V8, &original, case.engine(), case.ticks).sent;
    let from_the_guest = play_in(In::Guest, &rewritten, case.engine(), case.ticks).sent;
    assert_eq!(from_v8 != from_the_guest, as_other_bytes, "{build}");
    // a control: the original as it is, in the guest
    let differing = compare(
        "a control, for one of the Explorer's own sdk builds",
        ("the original in V8", In::V8, &original),
        ("the original in the guest", In::Guest, &original),
        OF_THE_EXPLORERS_BUILDS,
    );
    assert!(differing.is_empty(), "{:#?}", names(&differing));
    // another: the rewritten in V8, where there is no core and the bundle's own adapter renders
    let differing = compare(
        "a control, for one of the Explorer's own sdk builds",
        ("the original in V8", In::V8, &original),
        ("the rewritten in V8", In::V8, &rewritten),
        OF_THE_EXPLORERS_BUILDS,
    );
    assert!(differing.is_empty(), "{:#?}", names(&differing));
}
