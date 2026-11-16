//! The components' stores: what every accessor of a component answers, the order a component
//! has its entities in and sends them in, and what `engine.getEntitiesWith` goes through, from
//! the guest against from V8. The scenes are the `store-*` cases of `wasm-guests/ui-compare`.
//!
//! In V8 a component's values are a `Map` of the SDK's, its changed entities a `Set`, and every
//! accessor is the SDK's JavaScript over the two. In the guest both are tables of the native
//! core's and the accessors a scene calls most are the core's own functions (`NativeStore` in
//! `@dcl/ecs`, `js-guest/src/store.rs`). So these hold the core to the SDK: the same answers,
//! the same errors in the same words, the same order after every change and under every loop,
//! and the same messages sent in the same order.

use super::*;
use dcl_component::{
    proto_components::sdk::components::PbBillboard, SceneComponentId, SceneEntityId,
};

fn bundle() -> String {
    std::fs::read_to_string(format!("{SCENES}/../ui-compare/bin/index.js"))
        .expect("build wasm-guests/ui-compare first")
}

fn of(case: &str) -> Engine {
    let scene = format!("{{\"case\":\"{case}\"}}");
    Engine::with_files(&[("scene.json", scene.into_bytes())])
}

// As the UI tests, and with them: one bundle of several megabytes in two engines at a time.
// (A scene's tick `t` is the answer after next: two exchanges come before its first.)
fn compare(engine: impl Fn() -> Engine, ticks: usize) {
    let _turn = ui::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    compare_with_v8(&bundle(), engine, ticks, true);
}

/// What a case logs and sends in one engine, the guest or V8: for checking that it got as far
/// as it should (two runs that both stop short agree too), and for what is not compared.
fn played_in(engine: Engine, ticks: usize, in_v8: bool) -> Played {
    let _turn = ui::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let scene_js = SceneJsFile(std::sync::Arc::new(bundle()));
    if in_v8 {
        return play_against(engine, run_in_v8(scene_js), ticks, 0);
    }
    played_with("js_guest.wasm", engine, ticks)
}

/// What a case logs and sends in a build of the guest: a file in the guests' folder.
fn played_with(guest: &str, engine: Engine, ticks: usize) -> Played {
    let scene_js = SceneJsFile(std::sync::Arc::new(bundle()));
    let wasm = std::fs::read(format!("{SCENES}/{guest}")).expect("build the guest first");
    let module = Module::new(&ENGINE, wasm).unwrap();
    play_against(
        engine,
        run_in_container(Code::Interpreter(module), scene_js),
        ticks,
        0,
    )
}

fn played(engine: Engine, ticks: usize) -> Played {
    played_in(engine, ticks, false)
}

fn assert_logged(played: &Played, lines: &[&str]) {
    // a logged line is the text in quotes, with the quotes inside it escaped
    let logs: Vec<String> = played
        .logs
        .iter()
        .map(|logged| logged.replace("\\\"", "\""))
        .collect();
    for line in lines {
        assert!(
            logs.iter().any(|logged| logged.contains(line)),
            "{line}: {logs:#?}"
        );
    }
}

#[test]
#[ignore = "needs the guest and wasm-guests/ui-compare built"]
fn the_order_a_component_keeps() {
    compare(|| of("store-order"), 14);
    let played = played(of("store-order"), 14);
    assert_logged(
        &played,
        &[
            // deleted and made again is at the end, replaced keeps its place
            "t2 billboard c replaced: has a{\"billboardMode\":0} c{\"billboardMode\":12} d{\"billboardMode\":3} e{\"billboardMode\":4} b{\"billboardMode\":11} | changed 513 514",
            "t2 own c replaced: has a{\"n\":0} c{\"n\":12} d{\"n\":3} e{\"n\":4} b{\"n\":11} | changed 513 514",
            "t11 own at rest",
        ],
    );
}

#[test]
#[ignore = "needs the guest and wasm-guests/ui-compare built"]
fn a_component_changed_while_it_is_gone_through() {
    compare(|| of("store-loops"), 16);
    let played = played(of("store-loops"), 16);
    assert_logged(
        &played,
        &[
            // what is added is reached, what is deleted first is not, what is made again is
            // reached again
            "t2 own iterator, changed on the way: 0=0 1=1 2=2 4=4 5=5 6=62 7=7 8=8 9=9 2=22",
            "t3 billboard getEntitiesWith, changed on the way: 1=1 ",
            "t12 own changed, changed on the way: 8 9 7 6",
            "t13 billboard at the end",
        ],
    );
}

#[test]
#[ignore = "needs the guest and wasm-guests/ui-compare built"]
fn queries_of_several_components() {
    compare(|| of("store-queries"), 11);
    let played = played(of("store-queries"), 11);
    assert_logged(
        &played,
        &[
            "t2 own and other: 513:{\"n\":1}+{\"m\":13} 514:{\"n\":2}+{\"m\":12} 516:{\"n\":4}+{\"m\":11}",
            "t2 other and own: 516:{\"m\":11}+{\"n\":4} 514:{\"m\":12}+{\"n\":2} 513:{\"m\":13}+{\"n\":1}",
            "t2 results and own: 514:set of 2+{\"n\":2} 517:set of 1+{\"n\":5}",
            "t7 by tag: 513 516 | 516 517 | ",
        ],
    );
}

#[test]
#[ignore = "needs the guest and wasm-guests/ui-compare built"]
fn entities_that_are_not_entity_numbers() {
    compare(|| of("store-odd-keys"), 13);
    let played = played(of("store-odd-keys"), 13);
    assert_logged(
        &played,
        &[
            "t2 own has 512 513 '512' 513.5 undefined null NaN 0 -1 4294967896 true false '' ' 513 ' '0x201' an object [7] Infinity",
            "t9 billboard, at the end: has 514 | changed '512' 513.5",
        ],
    );
}

#[test]
#[ignore = "needs the guest and wasm-guests/ui-compare built"]
fn what_an_accessor_hands_back() {
    compare(|| of("store-values"), 13);
    let played = played(of("store-values"), 13);
    assert_logged(
        &played,
        &[
            "t1 own: written through what was stored {\"n\":7,\"inner\":{\"deep\":3}}",
            "t1 billboard: stored is given true",
            "t3 a tick later: {\"n\":30,\"inner\":{\"deep\":3}} {\"billboardMode\":4}",
            "t9 a proxy:",
            // a copy is made with whatever the scene has put in the builtins' place
            "t10 freeze replaced: false false called 3 times",
            "t10 Object replaced: false, and put back: true",
        ],
    );
}

#[test]
#[ignore = "needs the guest and wasm-guests/ui-compare built"]
fn the_errors_a_component_throws() {
    compare(|| of("store-errors"), 6);
    let played = played(of("store-errors"), 6);
    assert_logged(
        &played,
        &[
            "t2 own: made twice threw \"[create] Component stores::op24 for 512 already exists\"",
            "t2 billboard: threw \"[getFrom] Component core::Billboard for entity #513.5 not found\" | threw \"[mutable] Component core::Billboard for 513.5 not found\"",
            "t2 transform: threw \"[getFrom] Component core::Transform for entity #undefined not found\" | threw \"[mutable] Component core::Transform for undefined not found\"",
            "t2 an error is an Error: true true Error",
        ],
    );
}

#[test]
#[ignore = "needs the guest and wasm-guests/ui-compare built"]
fn a_getter_that_calls_back_into_the_components() {
    compare(|| of("store-getter"), 12);
    let played = played(of("store-getter"), 12);
    assert_logged(
        &played,
        &[
            "t4 and after: , b's {\"billboardMode\":3}",
            // h, changed by g's getter as g was written out, was written in that tick
            "t4 h was written: {\"n\":4}",
            "t6 armed: threw \"[getFrom] Component core::Billboard for entity #516 not found\", then {\"value\":\"undefined\",\"done\":true}",
            "t7 asked from inside: threw a TypeError, and the query went on:",
            "t8 throwing: threw \"from a getter\" threw \"from a getter\"",
        ],
    );
    // b, changed by a's getter as a was written out, was sent in that tick: the scene's third,
    // whose messages are the fifth the engine is sent (two are from before any tick)
    let sent = |tick: usize, line: &str| played.sent[tick].iter().any(|sent| sent.contains(line));
    assert!(sent(4, "component 1090 at 3: 0803"), "{:#?}", played.sent);
}

#[test]
#[ignore = "needs the guest and wasm-guests/ui-compare built"]
fn values_from_before_the_core_arrived() {
    compare(|| of("store-before-core"), 7);
    let played = played(of("store-before-core"), 7);
    assert_logged(
        &played,
        &[
            "as the bundle loaded, the engine's core was undefined",
            "t1 own at first: has q{\"n\":2} r{\"n\":3} 's'{\"n\":4} p{\"n\":5} | changed ",
            "t1 own was sent as q{\"n\":2} p{\"n\":5} r{\"n\":3} 's'{\"n\":4} tundefined",
            "t1 visibility at first: has q{\"visible\":false} r{\"visible\":true} s{\"visible\":false} p{\"visible\":true} | changed ",
            "t1 visibility was sent as q{\"visible\":false} p{\"visible\":true} r{\"visible\":true} s{\"visible\":false} tundefined",
            "t1 gltf at first: has q{\"src\":\"2.glb\"} r{\"src\":\"3.glb\"} 's'{\"src\":\"4.glb\"} p{\"src\":\"5.glb\"} | changed ",
            "t1 gltf of s: false null threw",
            "t3 visibility at the end",
        ],
    );
}

// What an `onChange` callback changes goes in the tick it goes in without a core: the core
// writes its components in the order they were defined, and stops after one with callbacks
// for them to be called before the next is written.
#[test]
#[ignore = "needs the guest and wasm-guests/ui-compare built"]
fn what_a_callback_changes_is_sent_in_the_tick_an_sdk_sends_it_in() {
    compare(|| of("changed-by-a-callback"), 20);
}

/// The case `store-received`: its entities are a to c, 512 to 514.
fn received() -> Engine {
    let (a, b, c) = (512, 513, 514);
    let entity = |id: u16| SceneEntityId { id, generation: 0 };
    let (own, billboard) = (SceneComponentId(2505), SceneComponentId::BILLBOARD);
    let mut engine = of("store-received");
    // a value of the scene's own component, `{ n }`, as the SDK writes one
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
    // newer than the scene's own, and for an entity that had none
    says(3, a, 30, Some(10), Some(5));
    says(3, c, 30, Some(30), Some(3));
    // of the same age as the scene's own, which is 1: greater bytes win, and lesser lose
    says(4, b, 1, Some(9), Some(7));
    says(5, b, 1, Some(1), Some(1));
    // taken away
    says(5, a, 40, None, None);
    // (the scene changes c's at 6)
    // given back, which is at the end, and then an older one, which loses
    says(8, a, 50, Some(50), Some(6));
    says(9, a, 45, Some(45), Some(4));
    engine.kills(7, entity(b));
    engine
}

#[test]
#[ignore = "needs the guest and wasm-guests/ui-compare built"]
fn values_the_engine_sends() {
    compare(received, 13);
    let played = played(received(), 13);
    assert_logged(
        &played,
        &[
            // a newer value in place of the scene's, and one for an entity that had none
            "t3 own has 512{\"n\":10} 513{\"n\":2} 514{\"n\":30}",
            "t3 billboard has 512{\"billboardMode\":5,\"targetEntity\":\"undefined\"} 513{\"billboardMode\":2} 514{\"billboardMode\":3,",
            // of the same age: the greater bytes won, and the lesser did not
            "t4 own has 512{\"n\":10} 513{\"n\":9} 514{\"n\":30}",
            "t5 own has 513{\"n\":9} 514{\"n\":30} |",
            "t5 billboard has 513{\"billboardMode\":7,",
            // given back, at the end; and an older one changes nothing
            "t8 own has 514{\"n\":30,\"marked\":true} 512{\"n\":50} |",
            "t9 billboard has 514{\"billboardMode\":3,\"targetEntity\":\"undefined\",\"marked\":true} 512{\"billboardMode\":6,",
            "t10 own has 514{\"n\":30,\"marked\":true} 512{\"n\":50} |",
        ],
    );
}

// Not a comparison: V8 has no core. What a query answers with is compared by the tests above,
// whoever answers it; this holds the core to answering the ones it is meant to, which those
// cannot tell. It fails with a guest whose core has no stores.
#[test]
#[ignore = "needs the guest and wasm-guests/ui-compare built"]
fn the_queries_the_core_answers() {
    let played = played(of("store-which"), 3);
    assert_logged(
        &played,
        &[
            "the scene's own: the core, two of them: the core",
            "not objects: the core the core the core, with a schema of the scene's: the core",
            "the engine's: the core the core the core the core",
            "both: the core, eight: the core",
            "the sdk's own, defined by name: the core the core",
            "with values from before the core: the core the core",
            "defined after the core: the core the core, and from the moment it was: true",
            "asked through the engine: the core the core the sdk the sdk",
            "grow-only: the sdk, with one: the sdk the sdk",
            "a get of the scene's: the sdk the sdk",
            "a has of the scene's: the sdk, where it is not asked: the core",
            "an iterator of the scene's: the sdk, where it is not asked: the core",
            "a copy: the core, nine: the sdk, none: the sdk, not a component: the sdk the sdk the sdk",
            "and what it answers: 512:1+2",
        ],
    );
}

// Not a comparison: the places where a component whose values the core keeps is known not to
// do as the SDK's own does (`store-differs.ts` has each), held to what each engine does. It
// fails with a guest whose core has no stores, where there are none.
#[test]
#[ignore = "needs the guest and wasm-guests/ui-compare built"]
fn what_differs_from_the_sdk() {
    let v8 = played_in(of("differs: stores"), 3, true);
    assert_logged(
        &v8,
        &[
            "an iterator is [object Generator], [object Generator], [object Generator]",
            // what was deleted is not reached, and what was added is
            "begun before the core at q, with r deleted and 512 added since: s p 512",
        ],
    );
    let guest = played_in(of("differs: stores"), 3, false);
    assert_logged(
        &guest,
        &[
            "an iterator is [object Iterator], [object Iterator], [object Iterator]",
            // it goes on through what the component had when the core took it
            "begun before the core at q, with r deleted and 512 added since: r s p",
        ],
    );
}

// Not a comparison: text that is not text, half of a surrogate pair on its own (`not-text.ts`
// has what the scene does). The SDK's writer sends it as three bytes no engine can read as
// text, and an engine that fails to read a value leaves the component as it was. The core
// sends nothing for such a value, and the scene goes on. It fails with a guest whose core
// throws on such text, which ends the scene.
#[test]
#[ignore = "needs the guest and wasm-guests/ui-compare built"]
fn text_that_is_not_text_is_not_sent() {
    // what was sent for an entity's component over the whole run, in order
    let sent = |played: &Played, entity: u32, component: u32| -> Vec<String> {
        let prefix = format!("put dcl_{entity}v0 component {component} at ");
        let lines = played.sent.iter().flatten();
        lines
            .filter_map(|line| line.strip_prefix(&prefix).map(str::to_owned))
            .collect()
    };
    // (each line is the timestamp and the bytes: these are how a line ends, after the
    // message's own key and length)
    let assert_sent = |sent: Vec<String>, ends: &[&str]| {
        assert_eq!(sent.len(), ends.len(), "{sent:#?}");
        for (line, end) in sent.iter().zip(ends) {
            let (timestamp, bytes) = end.split_once(' ').unwrap();
            assert!(line.starts_with(&format!("{timestamp}: ")), "{sent:#?}");
            assert!(line.ends_with(bytes), "{line} is not {end}: {sent:#?}");
        }
    };
    let (one, whole, last) = ("6f6e65", "77686f6c6520f09f9880", "6c617374");
    let (text_shape, material) = (1030, 1017);
    let alive = ["t12 a 4 units, c -"];

    let v8 = played_in(of("differs: not text"), 16, true);
    assert_logged(&v8, &alive);
    assert_sent(
        sent(&v8, 512, text_shape),
        &[
            &format!("1 {one}"),
            "2 68616c6620eda0bd",
            &format!("3 {whole}"),
            "4 78edbfbf",
            &format!("5 {whole}"),
            &format!("6 {last}"),
        ],
    );
    assert_sent(
        sent(&v8, 513, material),
        &["1 622e706e67", "2 62edb0802e706e67", "3 632e706e67"],
    );
    assert_sent(sent(&v8, 514, text_shape), &["1 eda080", "2 deleted"]);

    let guest = played_in(of("differs: not text"), 16, false);
    assert_logged(&guest, &alive);
    // the value put back to what it was is what was last sent, and is not sent again
    assert_sent(
        sent(&guest, 512, text_shape),
        &[
            &format!("1 {one}"),
            &format!("2 {whole}"),
            &format!("3 {last}"),
        ],
    );
    assert_sent(
        sent(&guest, 513, material),
        &["1 622e706e67", "2 632e706e67"],
    );
    assert_sent(sent(&guest, 514, text_shape), &["1 deleted"]);

    // No tick threw: the scene logged what it logs in V8 and no more, and the bystander's
    // value went out in every tick, as it does there.
    assert_eq!(guest.logs, v8.logs);
    let bystander = |played: &Played| -> Vec<Vec<String>> {
        let ticks = played.sent.iter();
        ticks
            .map(|tick| {
                let lines = tick.iter();
                lines
                    .filter(|line| line.starts_with("put dcl_515v0 component 1030"))
                    .cloned()
                    .collect()
            })
            .collect()
    };
    assert_eq!(bystander(&guest), bystander(&v8));
    assert!(
        bystander(&guest)
            .iter()
            .filter(|tick| tick.len() == 1)
            .count()
            >= 12,
        "{:#?}",
        guest.sent
    );
}

// Not a comparison either (`not-text-tie`): an engine's message of the same age as what an
// entity has, while the entity's value is not text. The entity's bytes for the rule between
// equals are what it was last sent, and no tick throws.
#[test]
#[ignore = "needs the guest and wasm-guests/ui-compare built"]
fn text_that_is_not_text_meets_a_message_of_its_age() {
    let mut engine = of("not-text-tie");
    for (id, text) in [(512, "two"), (513, "an")] {
        // a TextShape with that text and nothing else
        let bytes = [&[0x0a, text.len() as u8], text.as_bytes()].concat();
        engine.says(4).try_update(
            SceneComponentId::TEXT_SHAPE,
            dcl_component::CrdtType::LWW_ANY,
            SceneEntityId { id, generation: 0 },
            dcl_component::SceneCrdtTimestamp(1),
            Some(&mut dcl_component::DclReader::new(&bytes)),
        );
    }
    let played = played(engine, 8);
    assert_logged(
        &played,
        &[
            "t3 a 1 units, b 1",
            "t4 a 3 units, b 1",
            "t6 a 3 units, b 1",
        ],
    );
    assert_eq!(played.logs.len(), 6, "{:#?}", played.logs);
}

/// The case `send-shared`: a network transport beside the engine's and entities shared with
/// peers. At 6 the engine says where b is, which is not shared, and where a is, which is.
fn shared_with_peers() -> Engine {
    let mut engine = of("send-shared");
    for (id, x) in [(513u16, 60.0f32), (512, 61.0)] {
        // a Transform: ten floats and the parent
        let mut bytes = Vec::new();
        for float in [x, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0] {
            bytes.extend_from_slice(&float.to_le_bytes());
        }
        bytes.extend_from_slice(&0u32.to_le_bytes());
        engine.says(6).try_update(
            SceneComponentId::TRANSFORM,
            dcl_component::CrdtType::LWW_ANY,
            SceneEntityId { id, generation: 0 },
            dcl_component::SceneCrdtTimestamp(50),
            Some(&mut dcl_component::DclReader::new(&bytes)),
        );
    }
    engine
}

// With a second transport the SDK asks every component for its changes and writes those of
// the shared entities itself, for both transports, and the core writes the rest: what the
// engine is sent, in what order, and what the other transport is sent (which the case logs)
// are held to the SDK alone.
#[test]
#[ignore = "needs the guest and wasm-guests/ui-compare built"]
fn what_is_sent_with_peers_to_tell() {
    compare(shared_with_peers, 14);
    let played = played(shared_with_peers(), 14);
    assert_logged(
        &played,
        &[
            "t2 to peers: ",
            "t5 a 2,0 | b 2,0 | c 5,0 | d -",
            "t6 a 61,0 | b 60,0 | c 5,0 | d 6,6",
            "t8 a 61,8 | b 60,8 | c 5,8 | d 6,6",
            "t12 a - | b 10,8 | c 10,8 | d 6,6",
        ],
    );
}

// The methods the SDK for scenes with an authoritative server gives every component, which
// the components of this repository's SDK have too (`cases/authoritative.ts`): callbacks that
// say whether a change is to be let through, what a component would send of an entity, and
// what it would make of a message without taking it. With a core the last two ask the core
// for the timestamps, and for the bytes a value is compared by.
#[test]
#[ignore = "needs the guest and wasm-guests/ui-compare built"]
fn what_a_component_says_of_its_state_and_of_a_message() {
    compare(|| of("validated"), 11);
    compare(|| of("crdt-state"), 11);
    let played = played(of("crdt-state"), 11);
    assert_logged(
        &played,
        &[
            // (as the engine of this SDK has it, which passes over an authoritative put)
            "t4 own would: 1 2 3 5 4 5 4 1 4 3 1 1 3 5 2",
            "t4 billboard would: 1 2 3 5 4 5 4 1 4 3 1 1 3 5 2",
            "t4 transform would: 1 2 3 5 4 5 4 1 4 3 1 1 3 5 2",
            "t6 billboard state: 0802@2 0806@30 none none",
            "t8 billboard state: 0802@2 0806@30 none none",
        ],
    );
}

// A transport beside the engine's that is not one for peers, which may want every message:
// the SDK then asks every component for all its changes, the core's among them, and what
// arrives by that transport is the SDK's to apply. `authoritative-put` is that with ordinary
// puts among messages this SDK's engine passes over, and `sent-to-another` with what the
// transport is sent.
#[test]
#[ignore = "needs the guest and wasm-guests/ui-compare built"]
fn what_is_sent_with_a_transport_that_wants_everything() {
    compare(|| of("sent-to-another"), 8);
    compare(|| of("authoritative-put"), 14);
    let played = played(of("authoritative-put"), 14);
    assert_logged(
        &played,
        &[
            // the authoritative puts changed nothing, and the ordinary one was taken
            "t5 own: 3 1 - - 45 - | changed ",
            "t5 billboard: 3 1 - - 45 - | changed ",
            "t5 transform: 3 1 - - 45 - | changed ",
        ],
    );
}

/// A Transform at `x`, as an engine sends one.
fn placed(x: f32) -> Vec<u8> {
    let mut bytes = Vec::new();
    for float in [x, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0] {
        bytes.extend_from_slice(&float.to_le_bytes());
    }
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes
}

/// A case in which the engine says where reserved entities are: each of `entities` at each of
/// `said`, an answer's number and where.
fn says_where(case: &str, entities: &[SceneEntityId], said: &[(usize, f32)]) -> Engine {
    let mut engine = of(case);
    for &(tick, x) in said {
        for &entity in entities {
            engine.says(tick).try_update(
                SceneComponentId::TRANSFORM,
                dcl_component::CrdtType::LWW_ANY,
                entity,
                dcl_component::SceneCrdtTimestamp(tick as u32 * 40),
                Some(&mut dcl_component::DclReader::new(&placed(x))),
            );
        }
    }
    engine
}

// The entities the renderer reserves are its own to change: a message that arrives for one is
// taken only from a transport that says it may change those, which the SDK's transport to the
// renderer does (`cases/authoritative.ts`). `reserved-entities` hands such messages to a
// transport that may not and to one that may, and has the engine speak; with those transports
// beside the engine's every message is the SDK's to apply. `reserved-from-the-engine` is the
// engine alone, where the core takes the later messages itself: what the renderer says is
// never dropped.
#[test]
#[ignore = "needs the guest and wasm-guests/ui-compare built"]
fn a_reserved_entity_is_the_renderers_to_change() {
    let beside = || {
        says_where(
            "reserved-entities",
            &[SceneEntityId::PLAYER],
            &[(11, 30.0), (13, 31.0)],
        )
    };
    compare(beside, 16);
    let guarded = played(beside(), 16);
    assert_logged(
        &guarded,
        &[
            "t3 player - | camera - | avatar - | a 9",
            "t5 player - | camera - | avatar - | a 9",
            "t7 player 12 | camera - | avatar 6 | a 9",
            "t9 player - | camera - | avatar 6 | a 9",
            "t14 player 31 | camera - | avatar 6 | a 9",
        ],
    );

    let both = [SceneEntityId::PLAYER, SceneEntityId::CAMERA];
    let said = [(3, 30.0), (5, 31.0), (7, 32.0)];
    compare(|| says_where("reserved-from-the-engine", &both, &said), 12);
    let alone = played_in(
        says_where("reserved-from-the-engine-dealt", &both, &said),
        13,
        false,
    );
    assert_logged(
        &alone,
        &[
            "t9 player 32 | camera 32",
            // the second and the third of each
            "the core dealt with 4 and gave back 0",
        ],
    );
}

/// The guest built with `reuse-copies` (`js-guest/src/copies.rs`, a trial): `get` answers with
/// the copy it made last time when the value's own fields are what they were then.
const REUSE: &str = "js_guest_reuse.wasm";

// `store-reuse` says what every `get` answers with and never which object that is, so the
// guest that hands copies back again is held to V8 by it, as the guest that does not is.
#[test]
#[ignore = "needs both guests and wasm-guests/ui-compare built"]
fn copies_handed_back_again_say_what_the_sdk_says() {
    compare(|| of("store-reuse"), 16);
    let _turn = ui::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    compare_guest_with_v8(REUSE, &bundle(), || of("store-reuse"), 16, true);
    let played = played_with(REUSE, of("store-reuse"), 16);
    assert_logged(
        &played,
        &[
            "t2 a value: {\"n\":5,\"m\":2} [n+m] | {\"billboardMode\":2} [billboardMode] | earlier {\"n\":1,\"m\":2}",
            "t4 another field, of nothing: {\"n\":1,\"j\":\"undefined\"} [n+j] true false",
            "t5 minus zero: {\"n\":0,\"j\":\"undefined\"} [n+j] true",
            "t7 a getter: {\"n\":7} [n] | {\"n\":7} [n] | {\"n\":7} [n], asked 3 times",
            "t12 replaced as it is read: {\"n\":7} [n] | {\"n\":8} [n]",
            "t13 at the end",
        ],
    );
}

// Not a comparison: which object a `get` answers with (`differs: reuse`), the one thing a
// scene can tell the guest that hands copies back again by. V8 and the guest as it is
// usually built make a new copy every time.
#[test]
#[ignore = "needs both guests and wasm-guests/ui-compare built"]
fn which_object_a_get_answers_with() {
    let new_every_time = [
        "the same object: asked twice false, by getOrNull false, in a query false, one the core writes false, said to have changed false, an equal value in its place false",
        "not the same object: changed false, changed back false, a list false, sixty-five fields false",
    ];
    assert_logged(&played_in(of("differs: reuse"), 3, true), &new_every_time);
    assert_logged(&played(of("differs: reuse"), 3), &new_every_time);
    let _turn = ui::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_logged(
        &played_with(REUSE, of("differs: reuse"), 3),
        &[
            "the same object: asked twice true, by getOrNull true, in a query true, one the core writes true, said to have changed true, an equal value in its place true",
            // a copy is of the value as it was read: one that has changed, or has more
            // fields than are kept, or is the SDK's to copy, is a new one
            "not the same object: changed false, changed back false, a list false, sixty-five fields false",
        ],
    );
}

// Not a comparison: how many objects the interpreter holds while values come and go
// (`store-churn.ts`), which the guest says every hundred ticks. The core keeps a value for as
// long as a component has it, a key that is not an entity for as long as a component has a
// value or a change under it, and an iterator's place for as long as the iterator is there:
// kept any longer, each of those is fifty or more objects a tick here.
#[test]
#[ignore = "needs the guest and wasm-guests/ui-compare built"]
fn nothing_is_kept_of_what_is_gone() {
    nothing_is_kept_by("js_guest.wasm");
}

// And the guest that hands copies back again, which keeps the last copy of a value for as
// long as the component has the value.
#[test]
#[ignore = "needs both guests and wasm-guests/ui-compare built"]
fn no_copy_is_kept_of_what_is_gone() {
    nothing_is_kept_by(REUSE);
}

fn nothing_is_kept_by(guest: &str) {
    let played = {
        let _turn = ui::ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        played_with(guest, of("store-churn"), 620)
    };
    let objects: Vec<i64> = played
        .logs
        .iter()
        .filter(|line| line.contains("guest profile:"))
        .filter_map(|line| {
            let before = line.split(" objects").next()?;
            before.rsplit(' ').next()?.parse().ok()
        })
        .collect();
    assert!(objects.len() >= 5, "{:#?}", played.logs);
    let (settled, last) = (objects[1], objects[objects.len() - 1]);
    assert!(
        (last - settled).abs() < 200,
        "the interpreter held {objects:?} objects, a hundred ticks apart"
    );
}
