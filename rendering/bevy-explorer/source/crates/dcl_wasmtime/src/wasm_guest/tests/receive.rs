//! What an engine sends back, and what a scene then reads, from the guest against from V8. The
//! scenes are the `receive-*` cases of `scene-runtime/scenes/ui-compare`; the engine's half of each is
//! here.
//!
//! In V8 the SDK reads every message of a reply and deals with each. In the guest the reply
//! stays in the native core, which deals with a message itself when everything about it is the
//! core's already and hands any other back to the SDK's own code (`NativeReceiving` in
//! `@dcl/ecs`, `js-guest/src/receive.rs`). The first message for an entity is always handed
//! back, so the cases speak of each entity more than once. These hold the core to the SDK:
//! the same values read in the same ticks, and the same callbacks called.
//!
//! The cases of `tests/stores.rs` (`store-received`), `tests/tween.rs` and `tests/input.rs`
//! go through the same code, for the rule between equal timestamps, for the tween filter that
//! is told of what arrives, and for appended values, which are always the SDK's to deal with.

use super::*;
use dcl_component::{
    proto_components::sdk::components::PbBillboard, SceneComponentId, SceneEntityId,
};

fn bundle() -> String {
    std::fs::read_to_string(format!("{GUESTS}/scenes/ui-compare/bin/index.js"))
        .expect("build scene-runtime/scenes/ui-compare first")
}

fn entity(id: u16) -> SceneEntityId {
    SceneEntityId { id, generation: 0 }
}

/// A Transform as an engine writes one: at `x` on the first axis, turned and scaled by nothing,
/// under no parent.
fn transform(x: f32) -> Vec<u8> {
    let floats = [x, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];
    let mut bytes: Vec<u8> = floats
        .iter()
        .flat_map(|float| float.to_le_bytes())
        .collect();
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes
}

/// The engine's half of `receive-common` and `receive-dealt`: the scene's entities are a to f,
/// 512 to 517. A scene hears in its tick `t` what the engine said with the answer of that
/// number, and timestamps go up with the ticks, so everything said is news.
fn common(case: &str) -> Engine {
    let (a, b, c, d, e, f) = (512, 513, 514, 515, 516, 517);
    let scene = format!("{{\"case\":\"{case}\"}}");
    let mut engine = Engine::with_files(&[("scene.json", scene.into_bytes())]);
    // (a timestamp of ten times the tick goes up with the ticks, so what is said is news)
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
    // every entity's first, which is the SDK's to deal with whatever the core can do
    for id in [a, b, c, d, e] {
        billboard(2, entity(id), 1, 20);
    }
    // a second for a, which is the core's
    billboard(3, entity(a), 2, 30);
    // (the scene removes b at 3) not heard
    billboard(4, entity(b), 3, 40);
    // the next version of a's number, which removes a and says nothing to its components
    let next = SceneEntityId {
        id: a,
        generation: 1,
    };
    billboard(5, next, 5, 50);
    // not heard, for a; the core's, for the next version
    billboard(6, entity(a), 6, 60);
    billboard(6, next, 7, 60);
    // for d, whose first had the timestamp 20: an older one, which loses; one of the same
    // age and greater bytes, which wins; and one of the same age and lesser bytes, which loses
    billboard(4, entity(d), 9, 5);
    billboard(5, entity(d), 3, 20);
    billboard(6, entity(d), 2, 20);
    // (the scene gives c a callback at 6) heard by the callback, and beside it one with none
    billboard(7, entity(c), 8, 70);
    billboard(7, entity(d), 8, 70);
    // removed by the engine in an answer that also speaks of it, and spoken of again after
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
    engine
}

/// A case in the guest.
fn played(engine: Engine, ticks: usize) -> Played {
    let _turn = ui::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let scene_js = SceneJsFile(std::sync::Arc::new(bundle()));
    let wasm =
        std::fs::read(format!("{GUESTS}/built/js_guest.wasm")).expect("build the guest first");
    let module = Module::new(&ENGINE, wasm).unwrap();
    play_against(
        engine,
        run_in_container(Code::Interpreter(module), scene_js),
        ticks,
    )
}

fn assert_logged(played: &Played, lines: &[&str]) {
    for line in lines {
        assert!(
            played.logs.iter().any(|logged| logged.contains(line)),
            "{line}: {:#?}",
            played.logs
        );
    }
}

#[test]
#[ignore = "needs the guest and scene-runtime/scenes/ui-compare built"]
fn what_the_engine_says_again_and_again() {
    {
        let _turn = ui::ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        compare_with_v8(&bundle(), || common("receive-common"), 14, true);
    }
    // and that the engine was heard at all: two runs that both hear nothing agree too
    let played = played(common("receive-common"), 14);
    assert_logged(
        &played,
        &[
            // a's second, and b gone with the scene's removal
            "t3 modes 2 - 1 1 1 - -",
            "t3 f at 2",
            // nothing more of b, and an older value for d changes nothing
            "t4 modes 2 - 1 1 1 - -",
            // of the same age as d's: the greater bytes won
            "t5 modes 2 - 1 3 1 - 5",
            // the next version has its own; a keeps what it had, and hears no more; and the
            // lesser bytes did not win
            "t6 modes 2 - 1 3 1 - 7",
            // with a callback and without
            "t7 modes 2 - 8 8 1 - 7",
            // removed by the engine, and nothing more of it
            "t9 modes 2 - 8 8 - - 7",
            "t11 f at -",
        ],
    );
}

// Not a comparison: V8 has no core. The comparison above holds whoever deals with a message
// to the SDK, and cannot tell that the core deals with any: this fails with a guest whose
// core does not receive, and with one that hands everything back.
#[test]
#[ignore = "needs the guest and scene-runtime/scenes/ui-compare built"]
fn the_messages_the_core_deals_with() {
    let played = played(common("receive-dealt"), 14);
    // Seven of the case's own: a's second, the next version's second, d's three before c has
    // a callback, and f's second and its removal. Not the core's: the first for each entity; anything for b, a and e once they
    // are gone; and every Billboard from the tick c has a callback. (At least: whatever the
    // engine says more than once of its own entities is the core's too.)
    let dealt = played
        .logs
        .iter()
        .find_map(|logged| {
            let (_, count) = logged.split_once("the core dealt with ")?;
            count
                .trim_end_matches(|last: char| !last.is_ascii_digit())
                .parse::<u32>()
                .ok()
        })
        .unwrap_or_else(|| panic!("the core does not say: {:#?}", played.logs));
    assert!(dealt >= 7, "{dealt}: {:#?}", played.logs);
}
