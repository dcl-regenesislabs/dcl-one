//! The interpreter itself, where it has been caught running a scene's JavaScript wrongly.

use super::{
    compare_with_v8,
    http::{assert_logged, run_script},
    Engine,
};

/// A closure made in the body of a `for (let ...; ...; ...)` loop keeps that iteration's
/// variable, whichever way the iteration ends. QuickJS lost this for `continue`
/// (`quickjs-for-continue.patch`): Genesis Plaza's market stands fill their shelves from such a
/// loop, a timer apart, and every timer found the index past the end.
#[test]
#[ignore = "needs the guest built: see wasm-guests/README.md"]
fn a_loop_closure_keeps_its_own_iteration() {
    let script = r#"
        const read = (later) => later.map((f) => f()).join(',');
        function falls(n) {
            const later = [];
            for (let i = 0; i < n; i++) { later.push(() => i); }
            return read(later);
        }
        function continues(n) {
            const later = [];
            for (let i = 0; i < n; i++) { later.push(() => i); continue; }
            return read(later);
        }
        function continuesWithoutStep(n) {
            const later = [];
            for (let i = 0; i < n;) { later.push(() => i); i++; continue; }
            return read(later);
        }
        function continuesOuter(n) {
            const later = [];
            outer: for (let i = 0; i < n; i++) {
                for (let j = 0; j < 2; j++) { later.push(() => `${i}${j}`); continue outer; }
            }
            return read(later);
        }
        function breaks(n) {
            const later = [];
            for (let i = 0; i < n; i++) { later.push(() => i); if (i == 1) break; }
            return read(later);
        }
        // the step sees what the body left, and the next iteration what the step left
        function stepsOn(n) {
            const later = [];
            for (let i = 0; i < n; i++) { later.push(() => i); i++; continue; }
            return read(later);
        }
        async function afterWaiting(n) {
            const later = [];
            await Promise.resolve();
            for (let i = 0; i < n; i++) {
                if (i == 1) { continue; }
                later.push(() => i);
                continue;
            }
            return read(later);
        }
        async function run() {
            console.log(`falls ${falls(3)}`);
            console.log(`continues ${continues(3)}`);
            console.log(`continuesWithoutStep ${continuesWithoutStep(3)}`);
            console.log(`continuesOuter ${continuesOuter(3)}`);
            console.log(`breaks ${breaks(3)}`);
            console.log(`stepsOn ${stepsOn(5)}`);
            console.log(`afterWaiting ${await afterWaiting(4)}`);
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 6);
    assert_logged(
        &logs,
        &[
            "falls 0,1,2",
            "continues 0,1,2",
            "continuesWithoutStep 1,2,3",
            "continuesOuter 00,10,20",
            "breaks 0,1",
            "stepsOn 1,3,5",
            "afterWaiting 0,2,3",
        ],
    );
}

/// A scene has a `FormData`, an empty class, and no `global`. A library that makes its own
/// `FormData` where there is none writes it to `global` (colyseus.js, in Poker DCL), which
/// would end the scene. And with a `global` to find, an SDK 6 scene's module loader puts
/// `define` on it, where the scene's modules, run by the adapter with its own object as `self`
/// and in scope, do not look: the scenes at 31,44 and 32,44 never started.
#[test]
#[ignore = "needs the guest built: see wasm-guests/README.md"]
fn a_scene_has_form_data_and_no_global() {
    let script = r#"
        async function run() {
            console.log(`global ${typeof global}, FormData ${typeof FormData}`);
            // the library's polyfill
            typeof FormData > 'u' && (global.FormData = class {});
            console.log('the polyfill is passed over');
            // the loader, as the adapter runs an SDK 6 scene's code
            const sandbox = { console };
            sandbox.self = sandbox;
            const code = `
                var loader = { define: function (name) { return 'defined ' + name; } };
                global = typeof global !== "undefined" ? global : typeof self !== "undefined" ? self : typeof this !== "undefined" ? this : null;
                global.define = loader.define;
                eval("console.log(define('a module'))");
            `;
            new Function('code', `with (this) { ${code} }`).call(sandbox, code);
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 4);
    assert_logged(
        &logs,
        &[
            "global undefined, FormData function",
            "the polyfill is passed over",
            "defined a module",
        ],
    );

    // and V8 gives a scene the same
    let scene = format!(
        r#"
        const {{ crdtSendToRenderer }} = require('~system/EngineApi');
        {script}
        module.exports.onStart = async function () {{
            await run();
        }};
        module.exports.onUpdate = async function () {{
            await crdtSendToRenderer({{ data: new Uint8Array(0) }});
        }};
        "#
    );
    compare_with_v8(&scene, Engine::default, 4, true);
}
