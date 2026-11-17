//! Tweens: the states an engine says of them, and what the SDK's tween systems make of those,
//! from the guest against from V8. The scenes are the `tween-*` cases of
//! `scene-runtime/scenes/ui-compare`; the engine's half of each is here, a state at a time at a tick of
//! its choosing, and the same for both runs.
//!
//! In V8 the SDK's two tween systems go through every entity with a tween every tick. In the
//! guest they first ask the native core which tweens and states have changed since they last
//! looked (`NativeTween` in `@dcl/ecs`, `js-guest/src/tween.rs`), and the SDK's own code runs
//! for those alone. So these hold that filter to the SDK: `tweenCompleted` says yes of the same
//! entities in the same ticks, the same steps of a sequence are taken, and what is sent is the
//! same and in the same order.

use super::*;
use dcl_component::{
    proto_components::{
        common::Vector3,
        sdk::components::{pb_tween::Mode, Move, PbTween, PbTweenState, TweenStateStatus},
    },
    SceneComponentId, SceneEntityId,
};
use TweenStateStatus::*;

fn bundle() -> String {
    std::fs::read_to_string(format!("{GUESTS}/scenes/ui-compare/bin/index.js"))
        .expect("build scene-runtime/scenes/ui-compare first")
}

/// The entity a scene made with that number.
fn entity(id: u16) -> SceneEntityId {
    SceneEntityId { id, generation: 0 }
}

/// The tween the cases call `move(x)`.
fn moves_to(x: f32) -> PbTween {
    PbTween {
        duration: 1000.0,
        easing_function: 0,
        playing: None,
        current_time: None,
        mode: Some(Mode::Move(Move {
            start: Some(Vector3 {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            }),
            end: Some(Vector3 { x, y: 0.0, z: 0.0 }),
            face_direction: None,
        })),
    }
}

/// An engine for a case, and what it tells the scene as the case runs. A scene hears in its
/// tick `t` (the `t` its log lines begin with) what the engine said with the answer of that
/// number, and makes its entities in its first tick: so nothing is said of them before the
/// second. What is said in a later tick has a later timestamp, and is news to the scene.
struct Tweens(Engine);

impl Tweens {
    fn of(case: &str) -> Self {
        let scene = format!("{{\"case\":\"{case}\"}}");
        Self(Engine::with_files(&[("scene.json", scene.into_bytes())]))
    }

    /// The state of the entity's tween, heard in that tick.
    fn says(&mut self, tick: usize, id: u16, state: TweenStateStatus) -> &mut Self {
        self.tells(tick, entity(id), state)
    }

    fn tells(&mut self, tick: usize, entity: SceneEntityId, state: TweenStateStatus) -> &mut Self {
        assert!(
            tick >= 2,
            "the scene has no entities before its second tick"
        );
        let state = PbTweenState {
            state: state as i32,
            // an engine says how far a tween has got with every state
            current_time: match state {
                TsCompleted => 1.0,
                _ => (tick % 10) as f32 / 10.0,
            },
        };
        let timestamp = tick as u32 * 10;
        put(
            self.0.says(tick),
            SceneComponentId::TWEEN_STATE,
            entity,
            timestamp,
            &state,
        );
        self
    }

    /// A state as bytes of the test's own writing.
    fn writes(&mut self, tick: usize, id: u16, state: &[u8]) -> &mut Self {
        self.0.says(tick).try_update(
            SceneComponentId::TWEEN_STATE,
            dcl_component::CrdtType::LWW_ANY,
            entity(id),
            dcl_component::SceneCrdtTimestamp(tick as u32 * 10),
            Some(&mut dcl_component::DclReader::new(state)),
        );
        self
    }

    /// Completed in each of those ticks, and active again in the tick after each, as an engine
    /// says of a tween that was replaced when it completed.
    fn completes(&mut self, id: u16, ticks: &[usize]) -> &mut Self {
        for tick in ticks {
            self.says(*tick, id, TsCompleted)
                .says(tick + 1, id, TsActive);
        }
        self
    }

    /// The engine puts a tween of its own on the entity.
    fn puts(&mut self, tick: usize, id: u16, tween: &PbTween) -> &mut Self {
        let timestamp = tick as u32 * 10;
        put(
            self.0.says(tick),
            SceneComponentId::TWEEN,
            entity(id),
            timestamp,
            tween,
        );
        self
    }

    /// The engine takes the entity's tween away.
    fn deletes(&mut self, tick: usize, id: u16) -> &mut Self {
        let timestamp = tick as u32 * 10;
        remove(
            self.0.says(tick),
            SceneComponentId::TWEEN,
            entity(id),
            timestamp,
        );
        self
    }
}

// As the UI tests, and with them: one bundle of several megabytes in two engines at a time.
fn compare(engine: impl Fn() -> Engine, ticks: usize) {
    let _turn = ui::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    compare_with_v8(&bundle(), engine, ticks, true);
}

/// A case in one engine, V8 or the guest.
fn played(engine: Engine, ticks: usize, in_v8: bool) -> Played {
    let _turn = ui::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let scene_js = SceneJsFile(std::sync::Arc::new(bundle()));
    if in_v8 {
        return play_against(engine, run_in_v8(scene_js), ticks);
    }
    let wasm =
        std::fs::read(format!("{GUESTS}/built/js_guest.wasm")).expect("build the guest first");
    let module = Module::new(&ENGINE, wasm).unwrap();
    play_against(
        engine,
        run_in_container(Code::Interpreter(module), scene_js),
        ticks,
    )
}

/// What the case logs in the guest, for checking that the engine's states were heard at all:
/// two runs that both hear nothing agree too.
fn logged(engine: Engine, ticks: usize) -> Vec<String> {
    played(engine, ticks, false).logs
}

/// Every "yes" a case was given, and nothing else of what it logged: `t6 completed 512 true
/// true` for a scene's ordinary systems, `t6 completed, asked last, 512` for one that runs
/// after the SDK's.
fn told(logs: &[String]) -> Vec<String> {
    let mut told = Vec::new();
    for line in logs {
        if let Some(at) = line.find(" completed") {
            let from = line[..at].rfind('t').unwrap_or(0);
            told.push(line[from..].trim_end_matches(['"', ' ', '\\']).to_owned());
        }
    }
    told
}

fn assert_heard(logs: &[String], heard: &[&str]) {
    for heard in heard {
        assert!(
            logs.iter().any(|line| line.contains(heard)),
            "{heard}: {logs:#?}"
        );
    }
}

fn assert_not_heard(logs: &[String], unheard: &[&str]) {
    for unheard in unheard {
        assert!(
            !logs.iter().any(|line| line.contains(unheard)),
            "{unheard}: {logs:#?}"
        );
    }
}

/// The case `tween-one`: its entities are a to q, 512 to 528.
fn one() -> Engine {
    let (a, b, c, e, f, g, h, i, k) = (512, 513, 514, 516, 517, 518, 519, 520, 522);
    let (l, m, n, o, p, q) = (523, 524, 525, 526, 527, 528);
    let mut tweens = Tweens::of("tween-one");
    tweens
        .says(4, a, TsActive)
        .says(6, a, TsCompleted)
        // b's second tween is made at 8, and nothing is said of it until 12
        .says(6, b, TsCompleted)
        .says(12, b, TsActive)
        .says(14, b, TsCompleted)
        // c's is said to be active the tick after it is made
        .says(6, c, TsCompleted)
        .says(9, c, TsActive)
        .says(12, c, TsCompleted)
        // (d is completed by the scene at 5)
        // e has no tween until 6
        .says(3, e, TsCompleted)
        .says(8, e, TsActive)
        .says(10, e, TsCompleted)
        // f never has one
        .says(5, f, TsCompleted)
        // g is replaced at 8 by a tween of the same bytes
        .says(6, g, TsCompleted)
        .says(9, g, TsActive)
        .says(11, g, TsCompleted)
        // h is made at 3 by a system that runs last
        .says(5, h, TsActive)
        .says(7, h, TsCompleted)
        // i is made at 4
        .says(5, i, TsCompleted)
        // (j is completed by the scene at 7, after it asked)
        .says(4, k, TsPaused)
        .says(6, k, TsActive)
        .says(9, k, TsCompleted)
        // completed, as the number 1 in two bytes
        .writes(6, l, &[0x08, 0x81, 0x00])
        // how far it has got, and then that it completed
        .writes(6, m, &[0x15, 0x00, 0x00, 0x80, 0x3f, 0x08, 0x01])
        // active, and then completed: the second counts
        .writes(6, n, &[0x08, 0x00, 0x08, 0x01])
        // completed, and then paused
        .writes(6, o, &[0x08, 0x01, 0x08, 0x02])
        // completed, and a third field, which a state has not got
        .writes(6, p, &[0x08, 0x01, 0x18, 0x05])
        .says(6, q, TsCompleted);
    tweens.0
}

/// The case `tween-changed`: its entities are a to w, 512 to 534, and the same again at 535 to
/// 557, which the scene asks nothing about until the seventh tick.
fn changed() -> Engine {
    let mut tweens = Tweens::of("tween-changed");
    for a in [512, 535] {
        // every tween that is there at 2 is active at 3
        for id in a..a + 23 {
            if id != a + 18 {
                tweens.says(3, id, TsActive);
            }
        }
        let (b, c, d, e, f, g, h, i, j, k, l, m) = (
            a + 1,
            a + 2,
            a + 3,
            a + 4,
            a + 5,
            a + 6,
            a + 7,
            a + 8,
            a + 9,
            a + 10,
            a + 11,
            a + 12,
        );
        let (n, o, q, r, s, t, u, v, w) = (
            a + 13,
            a + 14,
            a + 16,
            a + 17,
            a + 18,
            a + 19,
            a + 20,
            a + 21,
            a + 22,
        );
        tweens
            // replaced at 4
            .says(5, a, TsActive)
            .says(8, a, TsCompleted)
            // b, c and d are replaced in the tick they complete
            .completes(b, &[6])
            .says(10, b, TsCompleted)
            .completes(c, &[6])
            .says(10, c, TsCompleted)
            .completes(d, &[6])
            .says(10, d, TsCompleted)
            // e and f are replaced at 9
            .says(6, e, TsCompleted)
            .says(10, e, TsActive)
            .says(13, e, TsCompleted)
            .says(6, f, TsCompleted)
            .says(10, f, TsActive)
            .says(13, f, TsCompleted)
            // g, h and i are mutated, or not, at 4
            .says(5, g, TsActive)
            .says(8, g, TsCompleted)
            .says(8, h, TsCompleted)
            .says(8, i, TsCompleted)
            // j has no tween from 4 to 8
            .says(6, j, TsCompleted)
            .says(7, k, TsCompleted)
            .says(5, l, TsActive)
            .says(7, l, TsCompleted)
            .says(6, m, TsActive)
            .says(8, m, TsCompleted)
            // n to q are changed between 4 and 5
            .says(6, n, TsActive)
            .says(8, n, TsCompleted)
            .says(8, o, TsCompleted)
            .says(9, q, TsCompleted)
            // the engine's own tweens, and its delete
            .puts(5, r, &moves_to(3.0))
            .says(6, r, TsActive)
            .says(9, r, TsCompleted)
            .puts(5, s, &moves_to(3.0))
            .says(8, s, TsCompleted)
            .puts(5, t, &moves_to(1.0))
            .says(8, t, TsCompleted)
            .deletes(5, u)
            .says(6, u, TsCompleted)
            .says(9, v, TsCompleted)
            .says(8, w, TsCompleted);
    }
    tweens.0
}

/// The case `tween-sequences`: its entities are a to z, 512 to 537.
fn sequences() -> Engine {
    let mut tweens = Tweens::of("tween-sequences");
    let (d, k) = (515, 522);
    let (t, u) = (531, 532);
    for id in 512..=530 {
        if id == d || id == k {
            // completed once, and nothing said after it
            tweens.says(6, id, TsCompleted);
        } else {
            tweens.completes(id, &[6, 10, 14, 18]);
        }
    }
    // t has another tween from 9, which is active at 10
    tweens
        .says(6, t, TsCompleted)
        .completes(t, &[14])
        .says(10, t, TsActive);
    // (u is completed by the scene at 12)
    tweens.says(3, u, TsActive);
    // v to z: the states of `tween-one`'s l to p, for entities nobody asks about
    let (v, w, x, y, z) = (533, 534, 535, 536, 537);
    tweens
        .writes(6, v, &[0x08, 0x81, 0x00])
        .writes(6, w, &[0x15, 0x00, 0x00, 0x80, 0x3f, 0x08, 0x01])
        .writes(6, x, &[0x08, 0x00, 0x08, 0x01])
        .writes(6, y, &[0x08, 0x01, 0x08, 0x02])
        .writes(6, z, &[0x08, 0x01, 0x18, 0x05]);
    for id in [v, w, x, y, z] {
        tweens.says(7, id, TsActive);
    }
    tweens.0
}

/// The case `tween-order`: its entities are a to j, 512 to 521.
fn order() -> Engine {
    let mut tweens = Tweens::of("tween-order");
    let (a, b, c, e, i, j) = (512, 513, 514, 516, 520, 521);
    for id in 512..=521 {
        tweens.completes(id, &[6, 22]);
    }
    tweens
        .completes(b, &[10])
        .completes(a, &[14])
        .completes(c, &[14])
        .completes(e, &[18])
        .completes(i, &[18])
        .completes(j, &[18]);
    tweens.0
}

/// The case `tween-removed`: its entities are a to k, 512 to 522, and 523 is k's parent.
fn removed() -> Engine {
    let mut tweens = Tweens::of("tween-removed");
    for id in 512..=523 {
        tweens.says(3, id, TsActive);
    }
    let (a, b, c, d, e, f, g, h, i, j, k) = (512, 513, 514, 515, 516, 517, 518, 519, 520, 521, 522);
    let next = SceneEntityId {
        id: f,
        generation: 1,
    };
    tweens
        .says(6, a, TsCompleted)
        .says(6, b, TsCompleted)
        .says(6, c, TsCompleted)
        .says(6, d, TsCompleted)
        // f's number at its next version, of which the scene knows nothing yet
        .tells(5, next, TsActive)
        .says(7, f, TsCompleted)
        .tells(9, next, TsActive)
        .tells(11, next, TsCompleted)
        .says(6, g, TsCompleted)
        .says(6, h, TsCompleted)
        .says(6, i, TsCompleted)
        .says(7, j, TsCompleted)
        .says(9, k, TsCompleted);
    tweens.0.kills(6, entity(d));
    tweens.0.kills(5, entity(e));
    tweens.0.kills(7, entity(h));
    tweens.0
}

/// How many tweens `tween-many` has, and its ticks.
const MANY: u16 = 300;
const MANY_TICKS: usize = 60;

/// Whether the engine completes the `n`th tween of `tween-many` in that tick: five or so do in
/// every tick from the fourth, until a few before the last.
fn completes_at(n: u16, tick: usize) -> bool {
    (4..MANY_TICKS - 6).contains(&tick) && (n as usize * 7 + tick * 13).is_multiple_of(61)
}

/// The case `tween-many`: its entities are 512 to 811.
fn many() -> Engine {
    let mut tweens = Tweens::of("tween-many");
    // Quiet for the last few ticks, once every tween that completed is said to be active
    // again: what a scene logs as a tick's messages are written is with the engine a tick
    // sooner from V8 than from the guest, and the run ends with the last tick's.
    for tick in 3..MANY_TICKS - 5 {
        for n in 0..MANY {
            if completes_at(n, tick) {
                tweens.says(tick, 512 + n, TsCompleted);
            } else if completes_at(n, tick - 1) || (n as usize + tick).is_multiple_of(3) {
                // active again after it completed, and a third of the rest say how far they
                // have got
                tweens.says(tick, 512 + n, TsActive);
            }
        }
    }
    tweens.0
}

/// The case `tween-odd-values`: its entities are a to l, 512 to 523.
fn odd_values() -> Engine {
    let mut tweens = Tweens::of("tween-odd-values");
    let (f, g, h, i, j, k, l) = (517, 518, 519, 520, 521, 522, 523);
    tweens
        .says(7, f, TsCompleted)
        .says(7, g, TsCompleted)
        .says(7, h, TsCompleted)
        .says(7, i, TsCompleted)
        .says(7, j, TsCompleted)
        .says(7, k, TsCompleted)
        .says(9, l, TsCompleted);
    tweens.0
}

/// The case `tween-odd-entities`: 512, 513 and 514, and the odd names the scene has for the
/// first two.
fn odd_entities() -> Engine {
    let mut tweens = Tweens::of("tween-odd-entities");
    tweens
        .says(4, 514, TsActive)
        .says(6, 514, TsCompleted)
        // what the scene wrote under its odd names it sent as these two, so the engine's
        // word on them has to be later than the scene's
        .says(14, 512, TsCompleted)
        .says(14, 513, TsCompleted);
    tweens.0
}

/// The case `tween-odd-fraction`: 512 under the name 512.5, and 513.
fn odd_fraction() -> Engine {
    let mut tweens = Tweens::of("tween-odd-fraction");
    tweens.says(4, 513, TsActive).says(6, 513, TsCompleted);
    tweens.0
}

/// The case `tween-two-systems`: its entities are a to f, 512 to 517.
fn two_systems() -> Engine {
    let mut tweens = Tweens::of("tween-two-systems");
    let (a, b, c, d, e, f) = (512, 513, 514, 515, 516, 517);
    tweens
        // completed once, and nothing said after it
        .says(5, f, TsCompleted)
        .says(5, a, TsCompleted)
        .completes(b, &[5, 10])
        .completes(c, &[5, 10])
        .completes(d, &[5, 10])
        .says(12, e, TsCompleted);
    tweens.0
}

/// The case `tween-yoyo-throws`: its entities are a, b and c, 512 to 514.
fn yoyo_throws() -> Engine {
    let mut tweens = Tweens::of("tween-yoyo-throws");
    tweens
        .says(4, 512, TsCompleted)
        .says(6, 513, TsCompleted)
        .says(6, 514, TsCompleted);
    tweens.0.expects_an_end = true;
    tweens.0
}

/// The case `tween-stale-reference`: its entities are a to d, 512 to 515.
fn stale_reference() -> Engine {
    let mut tweens = Tweens::of("tween-stale-reference");
    for id in 512..=514 {
        tweens.says(3, id, TsActive).says(10, id, TsCompleted);
    }
    tweens.0
}

fn case(name: &str) -> (Engine, usize) {
    match name {
        "tween-one" => (one(), 18),
        "tween-changed" => (changed(), 16),
        "tween-sequences" => (sequences(), 22),
        "tween-order" => (order(), 26),
        "tween-removed" => (removed(), 14),
        "tween-many" => (many(), MANY_TICKS),
        "tween-odd-values" => (odd_values(), 14),
        "tween-odd-entities" => (odd_entities(), 18),
        "tween-odd-fraction" => (odd_fraction(), 16),
        "tween-two-systems" => (two_systems(), 16),
        "tween-yoyo-throws" => (yoyo_throws(), 20),
        "tween-stale-reference" => (stale_reference(), 14),
        other => panic!("no tween case called {other}"),
    }
}

// Not a test of anything: prints what one of the cases above logs against its engine, in the
// guest or (`DCL_LOOK_IN=v8`) in V8, and with `DCL_LOOK_SENT` what each tick sent the engine.
//     DCL_LOOK_CASE=tween-one cargo test -p dcl_wasmtime look_at_a_tween_case -- --ignored --nocapture
#[test]
#[ignore = "for looking at a case; needs the guest and ui-compare built"]
fn look_at_a_tween_case() {
    let Ok(name) = std::env::var("DCL_LOOK_CASE") else {
        return;
    };
    let (engine, ticks) = case(&name);
    let in_v8 = std::env::var("DCL_LOOK_IN").as_deref() == Ok("v8");
    let played = played(engine, ticks, in_v8);
    for line in &played.logs {
        println!("{line}");
    }
    if std::env::var("DCL_LOOK_SENT").is_ok() {
        for (tick, sent) in played.sent.iter().enumerate() {
            for line in sent {
                println!("tick {tick}: {line}");
            }
        }
    }
    if let Some(ended) = played.ended {
        println!("ended after {} ticks: {ended}", played.sent.len());
    }
}

fn strings(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|line| line.to_string()).collect()
}

/// Where a line is among those logged, for holding two lines to an order.
fn place(logs: &[String], line: &str) -> usize {
    logs.iter()
        .position(|logged| logged.contains(line))
        .unwrap_or_else(|| panic!("{line}: {logs:#?}"))
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn one_tween_is_told_once() {
    compare(one, 18);
    // every "yes" there is: in the tick the completed state arrives, to both of a system's
    // questions, and never to a system that runs after the SDK's
    assert_eq!(
        told(&logged(one(), 18)),
        strings(&[
            "t5 completed 515 true true",
            "t6 completed 512 true true",
            "t6 completed 513 true true",
            "t6 completed 514 true true",
            "t6 completed 518 true true",
            "t6 completed 523 true true",
            "t6 completed 524 true true",
            "t6 completed 525 true true",
            "t6 completed 527 true true",
            "t6 completed 528 true true",
            "t7 completed 519 true true",
            "t9 completed 522 true true",
            // c's second tween; b's, whose engine was slow to say "active", is not told, nor
            // is g's, which was the same bytes as its first
            "t12 completed 514 true true",
        ])
    );
}

// A state from the engine is news to the tween systems only if it may be a completed one, and
// the core says which may from the bytes: these are the states it has to say that of without
// being able to read them as an engine writes them.
#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn completed_states_however_they_are_written() {
    let logs = logged(one(), 18);
    assert_heard(
        &logs,
        &[
            "t6 completed 523 true true",
            "t6 completed 524 true true",
            "t6 completed 525 true true",
            "t6 completed 527 true true",
            "t6 completed 528 true true",
        ],
    );
    assert_not_heard(&logs, &["completed 526"]);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn a_tween_that_changes() {
    compare(changed, 16);
    let logs = logged(changed(), 16);
    assert_heard(
        &logs,
        &[
            "t4 mutated 518 true",
            "t4 taken as mutable 519 false",
            "t4 mutated and put back 520 false",
            "t4 mutated last 534 true",
            "t8 made again 521 true",
        ],
    );
    let told = told(&logs);
    let (unasked, asked): (Vec<_>, Vec<_>) = told
        .into_iter()
        .partition(|line| line.contains("asked from 7"));
    assert_eq!(
        asked,
        strings(&[
            // "yes" of a tween that has changed since the SDK last looked, completed or not:
            // replaced, mutated, deleted and made again as another
            "t4 completed 512 true true",
            "t4 completed 518 true true",
            "t4 completed 523 true true",
            // and of one mutated after the SDK looked, by the system that mutated it
            "t4 completed, asked last, 534",
            // made again as another, changed between ticks, completed between ticks, replaced
            // by the engine, and mutated after the SDK looked
            "t5 completed 524 true true",
            "t5 completed 525 true true",
            "t5 completed 526 true true",
            "t5 completed 527 true true",
            "t5 completed 529 true true",
            "t5 completed 534 true true",
            "t6 completed 513 true true",
            "t6 completed 514 true true",
            "t6 completed 515 true true",
            "t6 completed 516 true true",
            "t6 completed 517 true true",
            "t7 completed 522 true true",
            "t7 completed 523 true true",
            "t8 completed 512 true true",
            "t8 completed 518 true true",
            "t8 completed 519 true true",
            "t8 completed 520 true true",
            // made again while its old completed state stands
            "t8 completed 521 true true",
            "t8 completed 524 true true",
            "t8 completed 525 true true",
            "t8 completed 526 true true",
            "t8 completed 530 true true",
            "t8 completed 531 true true",
            "t8 completed 532 true true",
            "t8 completed 534 true true",
            "t9 completed 528 true true",
            "t9 completed 529 true true",
            "t9 completed 533 true true",
            "t10 completed 513 true true",
            "t10 completed 514 true true",
            "t10 completed 515 true true",
            // e's second tween; f's, of the same bytes as its first, is not told
            "t13 completed 516 true true",
        ])
    );
    // The same twenty-three with nothing asked before 7. Every change before then was seen
    // when it was made, by the SDK's own look or by the core's naming the entity, and none is
    // left to be said yes to: what is told from 7 on is completions, each once. (Those that
    // completed before 7 were told to nobody.)
    assert_eq!(
        unasked,
        strings(&[
            "t7 completed, asked from 7, 545 true true",
            "t7 completed, asked from 7, 546 true true",
            "t8 completed, asked from 7, 535 true true",
            "t8 completed, asked from 7, 541 true true",
            "t8 completed, asked from 7, 542 true true",
            "t8 completed, asked from 7, 543 true true",
            "t8 completed, asked from 7, 544 true true",
            "t8 completed, asked from 7, 547 true true",
            "t8 completed, asked from 7, 548 true true",
            "t8 completed, asked from 7, 549 true true",
            "t8 completed, asked from 7, 553 true true",
            "t8 completed, asked from 7, 554 true true",
            "t8 completed, asked from 7, 555 true true",
            "t8 completed, asked from 7, 557 true true",
            "t9 completed, asked from 7, 551 true true",
            "t9 completed, asked from 7, 552 true true",
            "t9 completed, asked from 7, 556 true true",
            "t10 completed, asked from 7, 536 true true",
            "t10 completed, asked from 7, 537 true true",
            "t10 completed, asked from 7, 538 true true",
            "t13 completed, asked from 7, 539 true true",
        ])
    );
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn sequences_step_as_tweens_complete() {
    compare(sequences, 22);
    let logs = logged(sequences(), 22);
    assert_heard(
        &logs,
        &[
            // a: its steps, and then nothing
            "t6 tween of 512: move {\\\"x\\\":2,",
            "t10 tween of 512: move {\\\"x\\\":3,",
            "t10 sequence of 512:  loop undefined",
            // b: the tween that completed goes to the end
            "t6 sequence of 513: move {\\\"x\\\":3,\\\"y\\\":0,\\\"z\\\":0} in 1000, move {\\\"x\\\":1,",
            "t18 tween of 513: move {\\\"x\\\":2,",
            // c: its step, then back and forth over it
            "t6 tween of 514: move {\\\"x\\\":2,",
            "t10 tween of 514: move {\\\"x\\\":0,",
            "t14 tween of 514: move {\\\"x\\\":2,",
            // d: one completed state, and a step every two ticks on the strength of it
            "t8 tween of 515: move {\\\"x\\\":3,",
            "t10 tween of 515: move {\\\"x\\\":4,",
            // e to h: turned round, each kind
            "t6 tween of 516: move {\\\"x\\\":0,",
            "t6 tween of 517: rotate {\\\"x\\\":0,\\\"y\\\":0,\\\"z\\\":0,\\\"w\\\":1}",
            "t6 tween of 518: scale {\\\"x\\\":1,",
            "t6 tween of 519: textureMove {\\\"x\\\":0,",
            // i: deleted, and made again in the next tick
            "t6 tween of 520: gone",
            "t7 tween of 520: move {\\\"x\\\":1,",
            // k: given a sequence at 9, three ticks after it completed
            "t9 tween of 522: move {\\\"x\\\":2,",
            // l: the sequence it was given at 8
            "t10 tween of 523: move {\\\"x\\\":7,",
            "t14 tween of 523: move {\\\"x\\\":0,",
            // n: the scene's tween of 7 is replaced by the remake in the same tick
            "t7 tween of 525: move {\\\"x\\\":1,",
            // p: the scene's tween at 8, and the next step when that completes
            "t8 tween of 527: move {\\\"x\\\":9,",
            "t10 tween of 527: move {\\\"x\\\":3,",
            // r: made again at 13 with a step to take, and it is taken at once
            "t13 tween of 529: move {\\\"x\\\":3,",
            "t18 tween of 530: move {\\\"x\\\":1,",
            // t: the scene's tween at 9, and the step it was given then when that completes
            "t9 tween of 531: move {\\\"x\\\":8,",
            "t14 tween of 531: move {\\\"x\\\":9,",
            // u: completed by the scene at 12, and stepped in that tick
            "t12 tween of 532: move {\\\"x\\\":2,",
            // v, w, x and z: completed in bytes the core cannot read as an engine's
            "t6 tween of 533: move {\\\"x\\\":2,",
            "t6 tween of 534: move {\\\"x\\\":2,",
            "t6 tween of 535: move {\\\"x\\\":2,",
            "t6 tween of 537: move {\\\"x\\\":2,",
        ],
    );
    assert_not_heard(
        &logs,
        &[
            // j has no steps and no loop, m's sequence was deleted, o's loop is no loop
            "t6 tween of 521",
            "t10 tween of 524",
            "t6 tween of 526",
            "t10 tween of 526",
            "t14 tween of 512",
            "t7 tween of 525: move {\\\"x\\\":5,",
            "t9 tween of 531: move {\\\"x\\\":9,",
            "t10 tween of 531",
            // y's state was completed and then paused, in the one message
            "t6 tween of 536",
            "t7 tween of 536",
        ],
    );
    // every other entity is never asked about, and steps all the same
    assert_eq!(told(&logs).len(), 30, "{logs:#?}");
    assert_not_heard(
        &logs,
        &["completed 512 ", "completed 514 ", "completed 516 "],
    );
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn several_complete_in_one_tick_in_order() {
    compare(order, 26);
    let logs = logged(order(), 26);
    // In the order the entities were given their tweens: d, g, b, h, c, f, e, i, j, and then
    // a, whose tween was deleted and made again.
    let in_order = |lines: &[&str]| {
        for pair in lines.windows(2) {
            assert!(
                place(&logs, pair[0]) < place(&logs, pair[1]),
                "{} is not before {}: {logs:#?}",
                pair[0],
                pair[1]
            );
        }
    };
    in_order(&[
        "t6 tween of 518: gone",
        "t6 tween of 513: move {\\\"x\\\":21,",
        "t6 tween of 514: move {\\\"x\\\":22,",
        "t6 tween of 517: move {\\\"x\\\":0,",
        "t6 tween of 516: move {\\\"x\\\":30,",
        // the two that share a sequence: each takes the step the other left
        "t6 tween of 520: move {\\\"x\\\":40,",
        "t6 tween of 521: move {\\\"x\\\":41,",
        "t6 tween of 512: move {\\\"x\\\":20,",
        "t6 sequence of 513:",
        "t6 sequence of 514:",
        "t6 sequence of 516:",
        "t6 sequence of 520:",
        "t6 sequence of 512:",
    ]);
    // one alone, among others that completed long ago and have nothing left to do
    assert_heard(&logs, &["t10 tween of 513: move {\\\"x\\\":2,"]);
    assert_not_heard(&logs, &["t10 tween of 512", "t10 tween of 514"]);
    // two, of which the lower-numbered comes last
    in_order(&[
        "t14 tween of 514: move {\\\"x\\\":3,",
        "t14 tween of 512: move {\\\"x\\\":1,",
    ]);
    // what the scene touched itself comes before what the SDK writes
    in_order(&[
        "t18 tween of 519: move {\\\"x\\\":8,\\\"y\\\":0,\\\"z\\\":0} in 1500",
        "t18 tween of 516: move {\\\"x\\\":31,",
        "t18 tween of 520: move {\\\"x\\\":42,",
        "t18 tween of 521: move {\\\"x\\\":43,",
    ]);
    in_order(&[
        "t22 tween of 513:",
        "t22 tween of 514:",
        "t22 tween of 517:",
        "t22 tween of 520: move {\\\"x\\\":44,",
        "t22 tween of 512:",
        "t22 tween of 518: gone",
    ]);
    // the scene asks about the two with no sequence, and no other
    assert_eq!(
        told(&logs),
        strings(&[
            "t6 completed 515 true true",
            "t6 completed 519 true true",
            "t22 completed 519 true true",
        ])
    );
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn entities_go_while_they_have_a_tween() {
    compare(removed, 14);
    let logs = logged(removed(), 14);
    assert_eq!(
        told(&logs),
        strings(&[
            // c, asked about before it was removed in the same tick
            "t6 completed 514 true true",
            // h, whose tween the SDK then deletes and makes again, entity or no entity (as it
            // does i's, which nobody asks about)
            "t6 completed 519 true true",
            // the next version of f's number
            "t11 completed 66053 true true",
        ])
    );
    assert_heard(
        &logs,
        &[
            "t7 tween of 519: move {\\\"x\\\":1,",
            "t7 tween of 520: move {\\\"x\\\":1,",
            "t5 tween of 521: move {\\\"x\\\":1,",
            "t8 tween of 66053: move {\\\"x\\\":3,",
        ],
    );
    // g was removed before the SDK could step its sequence
    assert_not_heard(&logs, &["t6 tween of 518: move"]);
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn hundreds_of_tweens_and_a_few_completing() {
    compare(many, MANY_TICKS);
    let logs = logged(many(), MANY_TICKS);
    // of the half that is asked about
    let told = told(&logs);
    assert_eq!(told.len(), 123, "{told:#?}");
    assert_heard(
        &logs,
        &[
            "t4 completed 522 true true",
            "t28 completed 704 true true",
            "t53 completed 736 true true",
            "t53 sequence of 614: move {\\\"x\\\":103,",
            // and of the half that is not: 797 has two more steps and completes at 53
            "t53 tween of 797: move {\\\"x\\\":2285,",
        ],
    );
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn tweens_and_states_that_are_not_what_the_typings_allow() {
    compare(odd_values, 14);
    assert_eq!(
        told(&logged(odd_values(), 14)),
        strings(&[
            // of the states that are not the number 1, none is a completion
            "t4 completed 516 true true",
            "t7 completed 517 true true",
            "t7 completed 518 true true",
            "t7 completed 519 true true",
            "t7 completed 520 true true",
            "t7 completed 521 true true",
            "t9 completed 523 true true",
        ])
    );
}

// With the guest as it was before the tween systems asked the core for what to look at, this
// one fails: the core's `differs` took an entity for a number, and a tween on an entity that is
// a string threw from the SDK's system in every tick.
#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn tweens_on_entities_that_are_not_numbers() {
    compare(odd_entities, 18);
    let played = played(odd_entities(), 18, false);
    assert_eq!(
        told(&played.logs),
        strings(&[
            "t5 completed 512 true true",
            "t5 completed 513.5 true true",
            "t6 completed 514 true true",
            "t11 completed 512 true true",
        ])
    );
    // the one that is a string has a sequence, and its steps are taken: the tween that moves
    // to 4 at its first completion, and the one it had before that at its second
    let sent = |tick: usize, line: &str| played.sent[tick].iter().any(|sent| sent.contains(line));
    assert!(
        sent(
            6,
            "dcl_512v0 component 1102 at 2: 0d00007a441a090a0012050d00008040"
        ),
        "{:#?}",
        played.sent
    );
    assert!(
        sent(
            12,
            "dcl_512v0 component 1102 at 5: 0d00007a441a090a0012050d00004040"
        ),
        "{:#?}",
        played.sent
    );
}

// The fraction by itself: beside the string, every tween is looked at whenever either changes,
// and a core that took 512.5 for 512 would not be found out.
#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn a_tween_on_an_entity_that_is_a_fraction() {
    compare(odd_fraction, 16);
    assert_eq!(
        told(&logged(odd_fraction(), 16)),
        strings(&["t5 completed 512.5 true true", "t6 completed 513 true true",])
    );
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn more_than_one_tween_system() {
    compare(two_systems, 16);
    let logs = logged(two_systems(), 16);
    assert_heard(
        &logs,
        &[
            "the same again: true",
            "t5 completed 513 true true",
            "t5 completed, by the second 513 true true",
            // one step, not two: the second system finds the tween changed by the first
            "t5 sequence of 513: move {\\\"x\\\":3,\\\"y\\\":0,\\\"z\\\":0} in 1000, move {\\\"x\\\":4,\\\"y\\\":0,\\\"z\\\":0} in 1000, move {\\\"x\\\":1,",
            // c, which nobody asks about, is turned round once for each completion
            "t5 tween of 514: move {\\\"x\\\":0,",
            "t10 tween of 514: move {\\\"x\\\":1,",
            // f: deleted by the first system and made again, which leaves it completed to the
            // second alone; the step it is given at 7 is the second's to take, and is taken
            "t5 tween of 517: gone",
            "t6 tween of 517: move {\\\"x\\\":1,",
            "t7 tween of 517: move {\\\"x\\\":9,",
            "t10 completed, by the third 513 true true",
            // the third's own systems were added after this one, which is not last to it
            "t10 last of all 513: false false true",
            "t12 completed, by the third 516 true true",
            // the second engine, whose tween system has no core
            "other t5 completed 512",
            "other t5 513 moves to 1",
            "other t6 513 moves to 2",
            "other t11 completed 513",
            "other t12 513 moves to 0",
        ],
    );
    assert_not_heard(
        &logs,
        &[
            "t5 completed, by the third",
            "other t8 completed",
            "completed 514",
            "t8 tween of 517",
        ],
    );
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn a_tween_that_cannot_be_turned_round_ends_the_scene() {
    compare(yoyo_throws, 20);
    for in_v8 in [false, true] {
        let played = played(yoyo_throws(), 20, in_v8);
        // the tick the SDK threw in sent nothing, and nor did any after it
        assert!(played.ended.is_some(), "{:#?}", played.logs);
        assert_eq!(played.sent.len(), 7, "{:#?}", played.logs);
        assert_heard(&played.logs, &["t4 completed 512 true true", "t5 began"]);
        assert_not_heard(&played.logs, &["t6 "]);
    }
}

// THE KNOWN DIFFERENCE, held to what the case says of it and not compared as equal. A tween or
// a state changed through a reference the scene kept, with nothing said to the component, is
// seen by the SDK's own system in the tick it happens, by the bytes; with the native core it is
// not seen until the scene asks `tweenCompleted` about the entity. (With a guest whose core
// has no `tween`, the two runs are the same, and this fails.)
#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn a_tween_changed_through_a_kept_reference() {
    let sdk = played(stale_reference(), 14, true);
    assert_eq!(
        told(&sdk.logs),
        strings(&[
            // a, asked about every tick: yes in the tick it was changed
            "t5 completed 512",
            "t10 completed 512",
            // b and c, changed at 5 and first asked about at 7: by then the change is old
            "t10 completed 513",
            "t10 completed 514",
        ])
    );
    // d's state was set completed at 6, and its step is taken then
    assert_heard(&sdk.logs, &["t6 tween of 515: move {\\\"x\\\":2,"]);

    let core = played(stale_reference(), 14, false);
    assert_eq!(
        told(&core.logs),
        strings(&[
            // the same for the one that is asked about every tick
            "t5 completed 512",
            // at 7 the change of 5 is news, and so is said yes to as a change is
            "t7 completed 513",
            "t7 completed 514",
            // d's state is found completed when the scene asks at 9
            "t9 completed 515",
            "t10 completed 512",
            "t10 completed 513",
            "t10 completed 514",
        ])
    );
    // and its step is taken then, three ticks late
    assert_heard(&core.logs, &["t9 tween of 515: move {\\\"x\\\":2,"]);
    assert_not_heard(&core.logs, &["t6 tween of 515"]);
    // what is sent is the same but for when that step is
    let step = |played: &Played| {
        let step =
            |sent: &Vec<String>| sent.iter().any(|line| line.contains("component 1102 at 2"));
        played.sent.iter().position(step).unwrap()
    };
    assert_eq!((step(&sdk), step(&core)), (7, 10));
    let without_the_step = |played: &Played| {
        let mut sent = played.sent.clone();
        sent.remove(step(played));
        sent
    };
    assert_eq!(without_the_step(&sdk), without_the_step(&core));
}

/// The load `bench-tweens`: three hundred tweens, 512 to 811, all moving. From the fourth tick
/// the engine says of each how far it has got, as an engine does every frame, and completes
/// five of them: the `n`th when `n * 7 + tick * 13` is a multiple of 61.
fn busy(ticks: usize) -> Engine {
    let mut tweens = Tweens::of("bench-tweens");
    for tick in 4..ticks {
        for n in 0..300 {
            let state = match (n as usize * 7 + tick * 13) % 61 {
                0 => TsCompleted,
                _ => TsActive,
            };
            tweens.says(tick, 512 + n, state);
        }
    }
    tweens.0
}

// Not a test of anything: prints the time of a tick in which tweens complete, where the scenes
// timed otherwise are sent no states at all. In the guest, or with `DCL_LOOK_IN=v8` in V8;
// `time_a_case` has the rest.
//     cargo test --release -p dcl_wasmtime timing_of_tweens -- --ignored --nocapture
#[test]
#[ignore = "a measurement; needs the guest and ui-compare built"]
fn timing_of_tweens_as_they_complete() {
    const TICKS: usize = 400;
    let played = time_a_case(busy(TICKS), TICKS);
    // five complete in every tick, and the scene is told of each it asks about in time
    assert_heard(&played.logs, &["t300 told of 1455 tweens completed"]);
}
