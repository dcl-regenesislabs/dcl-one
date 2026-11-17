//! What a player does: the pointer results an engine sends a scene, and what the scene makes of
//! them, from the guest against from V8. The scenes are the `pointer-*` and `input-*` cases of
//! `scene-runtime/scenes/ui-compare`; the engine's half of each is here, a result at a time at a tick of
//! its choosing, and the same for both runs.
//!
//! In V8 the SDK's own input system answers every question a scene or the SDK's pointer events
//! ask of it. In the guest the SDK first asks the native core whether anything that could match
//! arrived (`NativeInput` in `@dcl/ecs`, `js-guest/src/input.rs`), and its own code runs only
//! when something did. So these hold that filter to the SDK: the same callbacks called with the
//! same commands in the same order and the same tick, the same answers to every poll, and the
//! same components sent.

use super::*;
use dcl_component::{
    proto_components::{
        common::Vector3,
        sdk::components::{
            common::{InputAction, PointerEventType, RaycastHit},
            PbPointerEventsResult, PbUiDropdownResult, PbUiInputResult,
        },
    },
    SceneComponentId, SceneEntityId,
};
use InputAction::*;
use PointerEventType::*;

fn bundle() -> String {
    std::fs::read_to_string(format!("{GUESTS}/scenes/ui-compare/bin/index.js"))
        .expect("build scene-runtime/scenes/ui-compare first")
}

/// The entity a scene made with that number.
fn entity(id: u16) -> SceneEntityId {
    SceneEntityId { id, generation: 0 }
}

fn result(button: InputAction, state: PointerEventType, timestamp: u32) -> PbPointerEventsResult {
    PbPointerEventsResult {
        button: button as i32,
        hit: None,
        state: state as i32,
        timestamp,
        analog: None,
        tick_number: timestamp / 10,
    }
}

/// An engine for a case, and what it tells the scene as the case runs. A scene hears in its
/// tick `t` (the `t` its log lines begin with) what the engine said with the answer of that
/// number, and makes its entities in its first tick: so nothing is said of them before the
/// second.
struct Player(Engine);

impl Player {
    fn of(case: &str) -> Self {
        let scene = format!("{{\"case\":\"{case}\"}}");
        Self(Engine::with_files(&[("scene.json", scene.into_bytes())]))
    }

    /// A pointer result for the entity, heard in that tick.
    fn does(
        &mut self,
        tick: usize,
        id: u16,
        button: InputAction,
        state: PointerEventType,
        timestamp: u32,
    ) -> &mut Self {
        self.sends(tick, entity(id), &result(button, state, timestamp))
    }

    fn sends(
        &mut self,
        tick: usize,
        entity: SceneEntityId,
        result: &PbPointerEventsResult,
    ) -> &mut Self {
        assert!(
            tick >= 2,
            "the scene has no entities before its second tick"
        );
        append(
            self.0.says(tick),
            SceneComponentId::POINTER_RESULT,
            entity,
            result,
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

/// What the case logs in the guest, for checking that the engine's results were heard at all:
/// two runs that both hear nothing agree too.
fn logged(engine: Engine, ticks: usize) -> Vec<String> {
    let _turn = ui::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    interpret_against(engine, bundle(), ticks)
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

/// The case `pointer-callbacks`: its entities are a to j, 512 to 521.
fn callbacks() -> Engine {
    let (a, b, c, d, e, f, g, h, i, j) = (512, 513, 514, 515, 516, 517, 518, 519, 520, 521);
    let mut player = Player::of("pointer-callbacks");
    player
        // a press on the button a listens for, and one on an entity nobody listens to
        .does(3, a, IaPointer, PetDown, 30)
        .does(3, j, IaPointer, PetDown, 31)
        // its release, and a press of a button a does not listen for
        .does(5, a, IaPointer, PetUp, 50)
        .does(5, a, IaPrimary, PetDown, 51)
        // b listens for any button: this one comes with where it hit, and a release in the
        // same tick
        .sends(
            6,
            entity(b),
            &PbPointerEventsResult {
                hit: Some(RaycastHit {
                    position: Some(Vector3 {
                        x: 1.0,
                        y: 2.5,
                        z: 3.0,
                    }),
                    global_origin: Some(Vector3 {
                        x: 0.0,
                        y: 1.0,
                        z: 0.0,
                    }),
                    direction: Some(Vector3 {
                        x: 0.0,
                        y: 0.0,
                        z: 1.0,
                    }),
                    normal_hit: None,
                    length: 3.25,
                    mesh_name: Some("door".to_owned()),
                    entity_id: Some(b as u32),
                }),
                ..result(IaSecondary, PetDown, 60)
            },
        )
        .does(6, b, IaSecondary, PetUp, 61)
        // "any" as the button of a result is none of the buttons "any" stands for
        .does(8, b, IaAny, PetDown, 80)
        // a click: down in one tick, up in a later one
        .does(9, c, IaPrimary, PetDown, 90)
        .does(11, c, IaPrimary, PetUp, 110)
        // down and up in the same tick
        .does(12, c, IaPrimary, PetDown, 120)
        .does(12, c, IaPrimary, PetUp, 121)
        // and at the same timestamp, the down first and then the up first
        .does(13, c, IaPrimary, PetDown, 130)
        .does(13, c, IaPrimary, PetUp, 130)
        .does(14, c, IaPrimary, PetUp, 140)
        .does(14, c, IaPrimary, PetDown, 140)
        // an up with no down before it is no click
        .does(16, d, IaPointer, PetUp, 160)
        // d listens for a click of any button
        .does(17, d, IaJump, PetDown, 170)
        .does(18, d, IaJump, PetUp, 180)
        // a down of one button and an up of another
        .does(19, d, IaPointer, PetDown, 190)
        .does(19, d, IaPrimary, PetUp, 191)
        // hover: e listens for any button, f for the pointer
        .does(20, e, IaPointer, PetHoverEnter, 200)
        .does(20, f, IaPrimary, PetHoverEnter, 201)
        .does(21, e, IaPointer, PetHoverLeave, 210)
        .does(21, f, IaPointer, PetHoverEnter, 211)
        .does(22, f, IaPointer, PetHoverLeave, 220)
        // proximity: a press is for the proximity listener and the cursor's alike
        .does(24, g, IaPointer, PetProximityEnter, 240)
        .does(25, g, IaPrimary, PetDown, 250)
        .does(26, g, IaPrimary, PetUp, 260)
        .does(26, g, IaPointer, PetProximityLeave, 261)
        // several entities in one tick, one of them with every callback there is
        .does(28, h, IaPointer, PetDown, 280)
        .does(28, h, IaPointer, PetUp, 281)
        .does(28, h, IaPointer, PetHoverEnter, 282)
        .does(28, h, IaPointer, PetHoverLeave, 283)
        .does(28, a, IaPointer, PetDown, 284)
        .does(28, b, IaPrimary, PetDown, 285)
        .does(28, i, IaSecondary, PetDown, 286)
        .does(28, e, IaPointer, PetHoverEnter, 287)
        // several results for one entity in one tick
        .does(29, a, IaPointer, PetDown, 290)
        .does(29, a, IaPointer, PetDown, 291)
        .does(29, a, IaPointer, PetDown, 292)
        // an analog one
        .sends(
            31,
            entity(i),
            &PbPointerEventsResult {
                analog: Some(0.5),
                ..result(IaSecondary, PetDown, 310)
            },
        )
        // out of order, and one from long ago
        .does(32, a, IaPointer, PetDown, 322)
        .does(32, a, IaPointer, PetUp, 321)
        .does(32, a, IaPointer, PetDown, 5)
        // behind the newest there has been: never in a frame
        .does(33, b, IaPointer, PetDown, 100);
    player.0
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn every_pointer_callback_hears_its_results() {
    compare(callbacks, 36);
    let logs = logged(callbacks(), 36);
    assert_heard(
        &logs,
        &[
            "t3 down 512",
            "t5 up 512",
            "t6 down 513 {\\\"button\\\":2,\\\"hit\\\":{\\\"position\\\":{\\\"x\\\":1,\\\"y\\\":2.5,\\\"z\\\":3}",
            "t6 up 513",
            "t11 click 514",
            "t12 click 514",
            "t13 click 514",
            "t18 click 515",
            "t20 enter 516",
            "t21 leave 516",
            "t21 enter 517",
            "t22 leave 517",
            "t24 near enter 518",
            "t25 near down 518",
            "t25 down 518",
            "t26 near up 518",
            "t26 near leave 518",
            "t28 click 519",
            "t28 down 520",
            "t29 down 512 {\\\"button\\\":0,\\\"state\\\":1,\\\"timestamp\\\":292",
            "t31 down 520",
            "t32 down 512 {\\\"button\\\":0,\\\"state\\\":1,\\\"timestamp\\\":322",
        ],
    );
    assert_not_heard(
        &logs,
        &[" 521 ", "t8 ", "t16 ", "t19 ", "t20 enter 517", "t33 "],
    );
}

/// The case `pointer-registrations`: its entities are a to n, 512 to 525.
fn registrations() -> Engine {
    let (a, b, c, d, e, f, g, h, i, j, k, l) =
        (512, 513, 514, 515, 516, 517, 518, 519, 520, 521, 522, 523);
    let mut player = Player::of("pointer-registrations");
    player
        // a's first callback; h and k have none
        .does(3, a, IaPointer, PetDown, 30)
        .does(3, h, IaPointer, PetDown, 31)
        .does(3, k, IaPointer, PetDown, 32)
        // a's callback was replaced at 5 by one for another button
        .does(6, a, IaPointer, PetDown, 60)
        .does(6, a, IaPrimary, PetDown, 61)
        // and removed at 8
        .does(9, a, IaPrimary, PetDown, 90)
        // and one registered at 10, in the tick this arrives
        .does(10, a, IaPointer, PetDown, 100)
        // b's down takes itself away as it is called; its up stays
        .does(12, b, IaPointer, PetDown, 120)
        .does(12, b, IaPointer, PetUp, 121)
        .does(14, b, IaPointer, PetDown, 140)
        .does(14, b, IaPointer, PetUp, 141)
        // c's down registers an up on c and a down on d, both with results in this tick
        .does(16, c, IaPointer, PetDown, 160)
        .does(16, c, IaPointer, PetUp, 161)
        .does(16, d, IaPointer, PetDown, 162)
        .does(17, d, IaPointer, PetDown, 170)
        .does(17, c, IaPointer, PetDown, 171)
        // e is removed by the scene after its callbacks are called at 18
        .does(18, e, IaPointer, PetDown, 180)
        .does(18, h, IaPointer, PetDown, 181)
        .does(19, e, IaPointer, PetDown, 190)
        .does(24, e, IaPointer, PetDown, 240)
        // a's callback removes f, and with it the result f has in the same tick
        .does(26, a, IaAction3, PetDown, 260)
        .does(26, f, IaPointer, PetDown, 261)
        .does(27, f, IaPointer, PetDown, 270)
        // and g, twice over
        .does(28, a, IaAction4, PetDown, 280)
        .does(28, g, IaPointer, PetDown, 281)
        // h is listened to from 30
        .does(30, h, IaPointer, PetDown, 300)
        .does(32, h, IaPointer, PetDown, 320)
        // the engine removes i, in the answer that has a result for it
        .does(33, i, IaPointer, PetDown, 330)
        .does(34, i, IaPointer, PetDown, 340)
        // the engine speaks of j's number at its next version, which removes j
        .sends(
            36,
            SceneEntityId {
                id: j,
                generation: 1,
            },
            &result(IaPointer, PetDown, 360),
        )
        .does(38, j, IaPointer, PetDown, 380)
        // b's callback adds a result for d, which is further on among the registrations and
        // is called in the same tick: its timestamp is inside the frame these two make
        .does(40, b, IaAction5, PetUp, 400)
        .does(40, a, IaPointer, PetDown, 405)
        // a's callback removes n twice over, which has no result of its own, in a tick with
        // nothing else for the pointer-event system to look at
        .does(47, a, IaAction6, PetDown, 470)
        // and registers for e, which was removed at 18
        .does(49, a, IaWalk, PetDown, 490);
    player.0.kills(33, entity(i));
    // the engine removes the next version of l's number, which removes every version before it
    // (and at 42 the scene does that to m)
    player.0.kills(
        41,
        SceneEntityId {
            id: l,
            generation: 1,
        },
    );
    player.0
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn registrations_change_while_results_arrive() {
    compare(registrations, 52);
    let logs = logged(registrations(), 52);
    assert_heard(
        &logs,
        &[
            "t3 down 1 512",
            "t6 down 2 512 {\\\"button\\\":1",
            "t10 down 3 512",
            "t12 down once 513",
            "t12 up 513",
            "t14 up 513",
            "t16 down 514",
            "t16 up 514",
            "t16 down 515",
            "t17 down 515",
            "t18 down 516",
            "t26 down 3 512 {\\\"button\\\":10",
            "t28 down 3 512 {\\\"button\\\":11",
            "t30 down 519",
            "t32 down 519",
            // A removed entity's registrations are forgotten by the next tick. So registering
            // on one again finds nothing of the last time to take out of its `PointerEvents`,
            // and leaves two entries: for the entity the scene removed,
            "t21 entries 516: 1,",
            "t23 entries 516: 2,",
            // the one removed twice over by a callback,
            "t29 entries 516: 2, 517: none, 518: 1,",
            "t31 entries 516: 2, 517: none, 518: 2,",
            // the one the engine removed,
            "t35 entries 516: 2, 517: none, 518: 2, 520: 2,",
            // and the one a later version took the place of
            "t37 entries 516: 2, 517: none, 518: 2, 520: 2, 521: 2",
            // and the two that went with a later version that was removed
            "521: 2, 523: 2, 524: 1",
            "521: 2, 523: 2, 524: 2",
            // n's registration went in the tick n was removed in, by a callback called before
            // its turn: taking it away later in that tick took nothing out of what was put back
            "t47 525 is left 1",
            // and so did the registration a callback made for an entity already removed
            "t49 516 is left 3",
            "t40 up 513 {\\\"button\\\":12",
            "t40 down 515 {\\\"button\\\":0,\\\"state\\\":1,\\\"timestamp\\\":402",
        ],
    );
    assert_not_heard(
        &logs,
        &[
            "t6 down 1",
            "t9 down",
            "t14 down",
            "t19 down",
            "t24 down",
            "t27 down",
            " 517 {",
            " 518 {",
            " 520 {",
            " 521 {",
            " 522 {",
            "t3 down 519",
            "t18 down 519",
        ],
    );
}

/// The case `input-polling`: its entities are 512 to 551, and 0 is the root.
fn polling() -> Engine {
    let mut player = Player::of("input-polling");
    player
        // a press and its release two ticks on
        .does(3, 512, IaPointer, PetDown, 30)
        .does(5, 512, IaPointer, PetUp, 50)
        // the pointer crossing two entities
        .does(6, 513, IaPointer, PetHoverEnter, 60)
        .does(7, 513, IaPointer, PetHoverLeave, 70)
        .does(7, 514, IaPointer, PetHoverEnter, 71)
        // another button, with where it hit
        .sends(
            9,
            entity(515),
            &PbPointerEventsResult {
                hit: Some(RaycastHit {
                    position: Some(Vector3 {
                        x: 8.0,
                        y: 1.0,
                        z: 8.0,
                    }),
                    global_origin: None,
                    direction: None,
                    normal_hit: Some(Vector3 {
                        x: 0.0,
                        y: 1.0,
                        z: 0.0,
                    }),
                    length: 2.0,
                    mesh_name: None,
                    entity_id: Some(515),
                }),
                ..result(IaPrimary, PetDown, 90)
            },
        )
        .does(10, 515, IaPrimary, PetUp, 100)
        // keys, which are on no entity: held over a quiet tick, then pressed and let go in one
        .does(11, 0, IaForward, PetDown, 110)
        .does(13, 0, IaJump, PetDown, 130)
        .does(13, 0, IaJump, PetUp, 131)
        .does(14, 0, IaForward, PetUp, 140)
        // "any" as a result's own button
        .does(15, 516, IaAny, PetDown, 150)
        // two entities at one timestamp
        .does(16, 517, IaPointer, PetDown, 160)
        .does(16, 518, IaPointer, PetDown, 160)
        .does(17, 517, IaPointer, PetUp, 170)
        .does(17, 518, IaPointer, PetUp, 171)
        // the last entities polled, and states and buttons the plaza's three do not ask for
        .does(18, 550, IaPointer, PetProximityEnter, 180)
        .does(18, 551, IaModifier, PetDown, 181)
        // the scene adds one between these two in this tick, and one behind them
        .does(20, 512, IaSecondary, PetDown, 200)
        .does(20, 512, IaSecondary, PetUp, 205)
        // (at 22 the scene adds two ahead of the frame, with nothing from the engine)
        // a down that is pushed out of the hundred results an entity keeps before its up
        .does(24, 523, IaPointer, PetDown, 240);
    for more in 0..120 {
        let state = [PetHoverEnter, PetHoverLeave][more as usize % 2];
        player.does(25 + more as usize / 60, 523, IaPointer, state, 250 + more);
    }
    player
        .does(27, 523, IaPointer, PetUp, 400)
        // and one that is not
        .does(27, 524, IaPointer, PetDown, 401)
        .does(28, 524, IaPointer, PetUp, 410)
        // an up that arrives ahead of the down before it
        .does(29, 525, IaPointer, PetUp, 422)
        .does(29, 525, IaPointer, PetDown, 421)
        // a state nothing asks about
        .does(30, 526, IaPointer, PetDrag, 430)
        .does(33, 512, IaPointer, PetDown, 440)
        // (at 44 the scene adds one far ahead) after which this is behind the newest there is
        .does(46, 512, IaPointer, PetDown, 460)
        .does(48, 527, IaPointer, PetDown, 1000001);
    player.0
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn many_entities_polled_and_few_hit() {
    compare(polling, 50);
    let logs = logged(polling(), 50);
    assert_heard(
        &logs,
        &[
            "t3 late triggered 1 on 512",
            "t3 late command any down on 512",
            // asked before the input system has run in the next tick (and before that tick is
            // counted), the frame is still this one
            "t3 early triggered 1 on 512",
            "t5 late clicked pointer on 512",
            "t5 late click any on 512",
            "t6 late triggered 2 on 513",
            "t7 late triggered 3 on 513",
            "t7 late triggered 2 on 514",
            "t10 late command primary up on 515",
            "t10 late click primary on 515",
            "t11 late triggered 4 1 ",
            "t12 late pressed [4]",
            "t13 late triggered 8 0 ",
            "t15 late triggered any down on 516",
            "t17 late clicked pointer on 518",
            "t18 late command 14 1 ",
            // the scene's own, inside the frame it was added in and in the one after
            "t20 late triggered 1 on 519",
            "t23 late clicked pointer on 521",
            "t28 late clicked pointer on 524",
            "t29 late clicked pointer on 525",
            "t45 late command any down on 522",
            "t48 late triggered 1 on 527",
        ],
    );
    assert_not_heard(
        &logs,
        &[
            // a result that has arrived is in no frame until the input system has run
            "t2 early triggered",
            "t4 late triggered",
            "t8 late triggered",
            "t8 late command",
            " on 520 ",
            "t22 late triggered 1 on 521",
            "clicked pointer on 523",
            " on 526 ",
            "t46 late triggered",
            "t46 late command",
        ],
    );
}

/// The case `input-ui`: the input is 512, the dropdown 513, the button that counts 514, the
/// plain button 515 and the box 516.
fn interface() -> Engine {
    let (input, dropdown, counting, plain, hovered) = (512, 513, 514, 515, 516);
    let typed = |value: &str, is_submit| PbUiInputResult {
        value: value.to_owned(),
        is_submit,
    };
    let mut player = Player::of("input-ui");
    player
        .does(3, counting, IaPointer, PetDown, 30)
        .does(4, counting, IaPointer, PetUp, 40)
        .does(7, hovered, IaPointer, PetHoverEnter, 70)
        // the plain button listens for a release only from 12, and for a press six ticks in
        // eight: a listener comes and goes with the rendering, which follows the callbacks
        .does(8, plain, IaPointer, PetDown, 80)
        .does(8, plain, IaPointer, PetUp, 81)
        .does(9, hovered, IaPointer, PetHoverLeave, 90)
        .does(13, plain, IaPointer, PetDown, 130)
        .does(13, plain, IaPointer, PetUp, 131)
        .does(14, plain, IaPointer, PetDown, 140)
        .does(15, plain, IaPointer, PetDown, 150)
        // a button the interface does not listen for, then the one it does
        .does(16, counting, IaPrimary, PetDown, 160)
        .does(16, counting, IaPointer, PetDown, 161)
        .does(17, counting, IaPointer, PetUp, 170)
        .does(23, hovered, IaPointer, PetHoverEnter, 230)
        .does(23, counting, IaPointer, PetDown, 231);
    let engine = &mut player.0;
    // typing, a letter a tick, and a choice
    let (input, dropdown) = (entity(input), entity(dropdown));
    put(
        engine.says(5),
        SceneComponentId::UI_INPUT_RESULT,
        input,
        1,
        &typed("a", None),
    );
    put(
        engine.says(6),
        SceneComponentId::UI_INPUT_RESULT,
        input,
        2,
        &typed("ab", None),
    );
    put(
        engine.says(6),
        SceneComponentId::UI_DROPDOWN_RESULT,
        dropdown,
        1,
        &PbUiDropdownResult { value: 2 },
    );
    put(
        engine.says(10),
        SceneComponentId::UI_INPUT_RESULT,
        input,
        3,
        &typed("abc", Some(true)),
    );
    put(
        engine.says(18),
        SceneComponentId::UI_INPUT_RESULT,
        input,
        4,
        &typed("abcd", None),
    );
    // (at 20 the scene sets the input's value itself for a tick)
    put(
        engine.says(21),
        SceneComponentId::UI_INPUT_RESULT,
        input,
        5,
        &typed("x", Some(false)),
    );
    put(
        engine.says(21),
        SceneComponentId::UI_DROPDOWN_RESULT,
        dropdown,
        2,
        &PbUiDropdownResult { value: 0 },
    );
    player.0
}

// The gap `ui.rs` left with `a_player_types_chooses_and_presses`, where the scene had to write
// the results itself: here they arrive.
#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn an_interface_hears_what_the_engine_reports() {
    compare(interface, 26);
    let logs = logged(interface(), 26);
    assert_heard(
        &logs,
        &[
            "t3 pressed 1",
            // what was typed and chosen is heard as a tick's messages are read, before the
            // tick is counted
            "t4 typed a",
            "t5 typed ab",
            "t5 chose 2",
            "t7 entered",
            "t9 left",
            "t9 submitted abc",
            "t9 typed abc",
            "t13 down on the plain button",
            "t13 released 1",
            "t14 down on the plain button",
            "t16 pressed 2",
            "t17 typed abcd",
            "t20 typed x",
            "t20 chose 0",
            "t23 entered",
            "t23 pressed 3",
        ],
    );
    assert_not_heard(&logs, &["t8 ", "t15 ", "t20 submitted"]);
}

/// The case `input-odd-values`: its entities are 512 to 517, and the scene adds every result
/// but the last.
fn odd_values() -> Engine {
    let mut player = Player::of("input-odd-values");
    player.does(20, 512, IaPointer, PetDown, 200);
    player.0
}

// Whatever the SDK makes of a result that is not one, or of a question that is not one, it
// makes of it with a native core too.
#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn results_and_questions_that_are_not_what_the_typings_allow() {
    compare(odd_values, 24);
    let logs = logged(odd_values(), 24);
    assert_heard(
        &logs,
        &[
            "t3 down 512",
            "t3 triggered on 512",
            // a button that is the string "0" is the pointer to nobody but one who asks for "0"
            "t5 triggered \\\"0\\\" on 513",
            // a timestamp that is not a number puts a result in every frame from then on
            "t7 triggered true",
            "t8 triggered true",
            "t15 pressed primary",
            "t17 click on 517",
            "t20 down 512",
        ],
    );
    assert_not_heard(&logs, &["t5 down 513", "t7 down 514", "t9 down 515"]);
}

/// The case `input-flood`: its entities are 512 to 524.
fn flood() -> Engine {
    let mut player = Player::of("input-flood");
    player
        .does(3, 524, IaPointer, PetDown, 30)
        // (at 4 the scene adds twelve hundred, from 1000 on, and at 8 again, from 10000 on)
        .does(12, 512, IaPointer, PetDown, 50000)
        .does(14, 524, IaPointer, PetDown, 50001)
        .does(14, 524, IaPointer, PetUp, 50002);
    player.0
}

#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn more_results_in_a_tick_than_a_player_makes() {
    compare(flood, 16);
    let logs = logged(flood(), 16);
    assert_heard(
        &logs,
        &[
            "t3 down 524",
            // the first flood is in the frame of the tick it was made in, to its last entity
            "t4 down 512",
            "t4 523 [true,",
            // and the second in the frame of the tick after
            "t9 down 512",
            "t9 523 [true,",
            "t12 down 512 {\\\"button\\\":0,\\\"state\\\":1,\\\"timestamp\\\":50000",
            "t14 524 [true,false,false,true]",
        ],
    );
    assert_not_heard(&logs, &["t5 ", "t8 ", "t10 ", "t4 524", "t9 524", "t13 "]);
}

/// The case `input-two-systems`: its entities are 512 to 515.
fn two_systems() -> Engine {
    let mut player = Player::of("input-two-systems");
    player
        .does(3, 512, IaPointer, PetDown, 30)
        .does(5, 513, IaPointer, PetDown, 50)
        .does(5, 513, IaPointer, PetUp, 51)
        // (the third input system is made after 6)
        .does(7, 514, IaPointer, PetDown, 70)
        .does(7, 514, IaPointer, PetUp, 71)
        // (514 is removed at 8)
        .does(9, 512, IaPointer, PetUp, 90)
        .does(10, 512, IaPointer, PetDown, 100)
        .does(12, 513, IaPointer, PetUp, 120)
        // (515 is removed at 14, and a third pointer-event system made for it)
        .does(17, 512, IaPointer, PetDown, 170);
    player.0
}

// The core keeps a frame for each input system and a place in its list of deleted entities
// for each pointer-event system, and a scene with several gets what it gets without a core:
// each hears every result, and each forgets a removed entity's registrations.
#[test]
#[ignore = "needs the guest and ui-compare built: see scene-runtime/README.md"]
fn more_than_one_input_system() {
    compare(two_systems, 20);
    let logs = logged(two_systems(), 20);
    assert_heard(
        &logs,
        &[
            "t3 down 512",
            "t3 down, by the second 512",
            "t3 the first says 1 on 512",
            "t3 the second says 1 on 512",
            "t5 up, by the second 513",
            // the third's first frame is everything there has been
            "t7 the third says 1 on 512",
            "t7 the third says 0 on 513",
            "t7 down 514",
            "t7 up, by the second 514",
            "t10 514 has 2",
            "t12 514 has 4",
            // the third pointer-event system first ran while 515 was on its way out, and
            // forgot it all the same
            "t14 515 has 1",
            "t16 515 has 2",
            "t17 down 512",
            "t10 the first says 1 on 512",
            "t10 the second says 1 on 512",
            "t10 the third says 1 on 512",
            "t12 up, by the second 513",
        ],
    );
    assert_not_heard(
        &logs,
        &["t6 the third", "t8 the third says 1", "t4 the first says 1"],
    );
}

// Not a test of anything: prints what one of the cases above logs against its engine, in the
// guest or (`DCL_LOOK_IN=v8`) in V8, and with `DCL_LOOK_SENT` what each tick sent the engine.
//     DCL_LOOK_CASE=pointer-callbacks cargo test -p dcl_wasmtime look_at_an_input_case -- --ignored --nocapture
#[test]
#[ignore = "for looking at a case; needs the guest and ui-compare built"]
fn look_at_an_input_case() {
    let Ok(case) = std::env::var("DCL_LOOK_CASE") else {
        return;
    };
    let (engine, ticks) = match case.as_str() {
        "pointer-callbacks" => (callbacks(), 36),
        "pointer-registrations" => (registrations(), 52),
        "input-polling" => (polling(), 50),
        "input-ui" => (interface(), 26),
        "input-odd-values" => (odd_values(), 24),
        "input-flood" => (flood(), 12),
        "input-two-systems" => (two_systems(), 20),
        other => panic!("no input case called {other}"),
    };
    let scene_js = SceneJsFile(std::sync::Arc::new(bundle()));
    let played = if std::env::var("DCL_LOOK_IN").as_deref() == Ok("v8") {
        play_against(engine, run_in_v8(scene_js), ticks)
    } else {
        let wasm =
            std::fs::read(format!("{GUESTS}/built/js_guest.wasm")).expect("build the guest first");
        let module = Module::new(&ENGINE, wasm).unwrap();
        play_against(
            engine,
            run_in_container(Code::Interpreter(module), scene_js),
            ticks,
        )
    };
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
}

/// The load `bench-input`: three hundred entities with a callback for a press, 512 to 811. In
/// every tick from the third the engine reports a press on one, a release on the one pressed
/// the tick before, and the pointer entering one and leaving another.
fn busy(ticks: usize) -> Engine {
    let mut player = Player::of("bench-input");
    for tick in 3..ticks {
        let stamp = tick as u32 * 10;
        let at = |index: usize| 512 + (index % 300) as u16;
        player
            .does(tick, at(tick * 7), IaPointer, PetDown, stamp)
            .does(tick, at((tick - 1) * 7), IaPointer, PetUp, stamp + 1)
            .does(tick, at(tick * 7 + 11), IaPointer, PetHoverEnter, stamp + 2)
            .does(tick, at(tick * 7 + 5), IaPointer, PetHoverLeave, stamp + 3);
    }
    player.0
}

// Not a test of anything: prints the time of a tick in which pointer results arrive, where the
// scenes timed otherwise are sent none. In the guest, or with `DCL_LOOK_IN=v8` in V8;
// `time_a_case` has the rest.
//     cargo test --release -p dcl_wasmtime timing_of_input -- --ignored --nocapture
#[test]
#[ignore = "a measurement; needs the guest and ui-compare built"]
fn timing_of_input_as_it_arrives() {
    const TICKS: usize = 400;
    let played = time_a_case(busy(TICKS), TICKS);
    // one press a tick, heard by its callback and by the scene's asking
    assert_heard(
        &played.logs,
        &["t300 heard 298 presses, and of 298 by asking"],
    );
}
