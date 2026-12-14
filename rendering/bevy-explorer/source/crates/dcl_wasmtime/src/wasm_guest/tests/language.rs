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
#[ignore = "needs the guest built: see scene-runtime/README.md"]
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
#[ignore = "needs the guest built: see scene-runtime/README.md"]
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

/// `setImmediate` calls back after the promise reactions that are due, in the order asked and
/// with the arguments given, and what a callback asks for waits for the callbacks asked for
/// before it. One that throws stops no other, and what is not a function is passed over.
/// Between one batch of callbacks and the next the host has its turn, so a script that asks
/// again in every batch until the engine has answered is answered. React's scheduler takes
/// `setImmediate` where there is one, to give way between pieces of work: as a promise
/// reaction it gave way to nothing.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn set_immediate_calls_back_after_the_reactions_that_are_due() {
    let script = r#"
        async function run() {
            const order = [];
            await new Promise((resolve) => {
                setImmediate(() => {
                    order.push('first');
                    setImmediate(() => {
                        order.push('nested');
                        resolve();
                    });
                    Promise.resolve().then(() => order.push('nested reaction'));
                    throw new Error('a callback failed');
                });
                setImmediate((value) => order.push(value), 'second');
                setImmediate('not a function');
                Promise.resolve().then(() => order.push('first reaction'));
            });
            console.log(order.join(','));
            let answered = false;
            crdtSendToRenderer({ data: new Uint8Array(0) }).then(() => (answered = true));
            await new Promise((resolve) => {
                const ask = () => (answered ? resolve() : setImmediate(ask));
                ask();
            });
            console.log('answered between batches');
            // one that is not waited for is called back all the same
            setImmediate(() => console.log('not waited for'));
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 8);
    assert_logged(
        &logs,
        &[
            "first reaction,first,second,nested reaction,nested",
            "answered between batches",
            "not waited for",
        ],
    );
    assert!(
        logs.iter().any(|line| line.contains("a callback failed")),
        "{logs:#?}"
    );
    // V8 calls back in the same order; the two word an unheard rejection differently, and log
    // it at different times
    let quiet = script.replace("throw new Error('a callback failed');", "");
    compare_with_v8(&as_a_scene(&quiet), Engine::default, 4, true);
}

/// A script and its `run`, as a scene for both engines to run.
pub(super) fn as_a_scene(script: &str) -> String {
    format!(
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
    )
}

/// `JSON.stringify` writes what V8's writes, and runs a script's own code (a `toJSON`, a
/// getter, a proxy's traps) when V8 does. The interpreter's is patched
/// (`quickjs-json-plain.patch`) to write ordinary objects and arrays from how it keeps them,
/// since an SDK 6 scene writes every component every frame to see whether it changed: each
/// case here is one where reading an object that way could differ from asking it for its
/// properties by name.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn json_stringify_writes_what_v8_writes() {
    let script = r#"
        const show = (label, make) => {
            let out;
            try { out = String(make()); } catch (e) { out = `throws ${e.constructor.name}`; }
            console.log(`${label}: ${out}`);
        };
        class Observable {
            constructor() { this.data = {}; this.dirty = false; }
            toJSON() { return this.data; }
        }
        class Transform extends Observable {
            get position() { return this.data.position; }
            set position(value) { this.data.position = value; this.dirty = true; }
            get rotation() { return this.data.rotation; }
            set rotation(value) { this.data.rotation = value; this.dirty = true; }
        }
        async function run() {
            // what is not an object
            for (const value of [1, -0, 1.5, -2.25, 'a', '', true, false, null, undefined, () => 1, Symbol('s')]) {
                show(`alone ${typeof value}`, () => JSON.stringify(value));
            }
            show('no argument', () => JSON.stringify());

            // strings and names
            show('plain', () => JSON.stringify('a plain string'));
            show('quotes', () => JSON.stringify('say "hi" \\ there'));
            show('control', () => JSON.stringify('a\nb\tc\rd\be\ff\u0001g\u001fh\u007fi'));
            show('latin', () => JSON.stringify('café ÿ'));
            show('wide', () => JSON.stringify('日本 "語"'));
            show('astral', () => JSON.stringify('😀'));
            show('lone surrogates', () => JSON.stringify('a\ud800b\udc00c'));
            show('names', () => JSON.stringify({ 'a"b': 1, 'c\\d': 2, 'e\nf': 3, 'café': 4, '日': 5, '': 6, '\ud800': 7 }));

            // what an object has
            show('empty', () => JSON.stringify([{}, [], [[]], { a: {} }]));
            show('nested', () => JSON.stringify({ a: 1, b: 'two', c: [3, 'four', { five: 5 }], d: { e: { f: [null, true] } } }));
            show('left out', () => JSON.stringify({ a: undefined, b: () => 1, c: Symbol('s'), d: 1 }));
            show('left out of a list', () => JSON.stringify([undefined, () => 1, Symbol('s'), 1]));
            show('numbered names', () => JSON.stringify({ b: 1, 2: 1, a: 1, 1: 1, '-1': 1, '01': 1, 4294967294: 1, 4294967295: 1, '1.5': 1 }));
            show('a symbol for a name', () => JSON.stringify({ [Symbol('s')]: 1, a: 2 }));
            show('not enumerable', () => {
                const o = { a: 1 };
                Object.defineProperty(o, 'hidden', { value: 2, enumerable: false });
                Object.defineProperty(o, 'shown', { value: 3, enumerable: true });
                return JSON.stringify(o);
            });
            show('inherited', () => JSON.stringify(Object.assign(Object.create({ inherited: 1 }), { own: 2 })));
            show('no prototype', () => JSON.stringify(Object.assign(Object.create(null), { a: 1, b: [2] })));
            show('deleted', () => { const o = { a: 1, b: 2, c: 3 }; delete o.b; o.d = 4; return JSON.stringify(o); });
            show('many names', () => {
                const o = {};
                for (let i = 0; i < 40; i++) o['k' + i] = i % 3 ? i : { i };
                delete o.k7;
                return JSON.stringify(o);
            });
            show('a getter', () => JSON.stringify({ a: 1, get b() { return [this.a, 2]; }, c: 3 }));
            show('a getter on the prototype', () => JSON.stringify(new (class { constructor() { this.own = 1; } get inherited() { return 2; } })()));

            // toJSON
            const keys = [];
            const keyed = { toJSON(key) { keys.push(`${typeof key}:${key}`); return keys.length; } };
            show('toJSON is told the name', () => `${JSON.stringify({ a: keyed, list: [keyed, keyed], 7: keyed })} ${keys.join('|')}`);
            show('toJSON alone is told nothing', () => { keys.length = 0; return `${JSON.stringify(keyed)} ${keys.join('|')}`; });
            show('toJSON answers', () => JSON.stringify([
                { toJSON() { return undefined; } }, { toJSON() { return 'text'; } }, { toJSON() { return null; } },
                { toJSON() { return { toJSON() { return 'not asked again'; }, kept: 1 }; } }, { toJSON() { return () => 1; } },
                { toJSON() { return [1, { a: 2 }]; } }, { toJSON() { return new Number(4); } },
            ]));
            show('toJSON left out of an object', () => JSON.stringify({ a: { toJSON() { return undefined; } }, b: 1 }));
            show('toJSON that is not a function', () => JSON.stringify({ toJSON: 1, a: 2 }));
            show('toJSON from a getter', () => JSON.stringify({ a: { get toJSON() { return () => 'got'; } } }));
            show('toJSON on a prototype', () => JSON.stringify([new (class { toJSON() { return 'from the class'; } })()]));
            show('toJSON on a list', () => { const list = [1, 2]; list.toJSON = () => 'a list'; return JSON.stringify({ list }); });
            show('toJSON that throws', () => JSON.stringify({ a: { toJSON() { throw new RangeError('no'); } } }));
            show('a component as SDK 6 makes one', () => {
                const transform = new Transform();
                transform.position = { x: 14.40002, y: -0.07000017, z: 56.26144 };
                transform.rotation = { x: 0, y: 0.9238799, z: 0, w: -0.3826827 };
                return JSON.stringify(transform);
            });

            // an object changed while it is written
            show('a later name deleted', () => {
                const o = { a: { toJSON() { delete o.c; o.e = 5; o.d = 'changed'; return 1; } }, b: 2, c: 3, d: 4 };
                return JSON.stringify(o);
            });
            show('a later name made a getter', () => {
                const o = { a: { toJSON() { Object.defineProperty(o, 'c', { get() { return 'got'; }, enumerable: true }); return 1; } }, b: 2, c: 3 };
                return JSON.stringify(o);
            });
            show('a later name deleted and put back', () => {
                const o = { a: { toJSON() { delete o.b; o.z = 0; o.b = 'back'; return 1; } }, b: 2, c: 3 };
                return JSON.stringify(o);
            });
            show('changed by a getter inside', () => {
                const o = { a: { get x() { delete o.b; return 1; } }, b: 2, c: 3 };
                return JSON.stringify(o);
            });
            show('changed two objects up', () => {
                const o = { a: { b: { c: { toJSON() { delete o.z; o.a.y = 'new'; return 1; } }, d: 2 }, y: 3 }, z: 4 };
                return JSON.stringify(o);
            });
            show('a list made shorter', () => { const a = [{ toJSON() { a.length = 2; return 'x'; } }, 1, 2, 3]; return JSON.stringify(a); });
            show('a list made longer', () => { const a = [{ toJSON() { a.push(9); a[1] = 'changed'; return 'x'; } }, 1]; return JSON.stringify(a); });
            show('a list given a hole', () => { const a = [{ toJSON() { delete a[1]; return 'x'; } }, 1, 2]; return JSON.stringify(a); });

            // lists
            show('holes', () => JSON.stringify([1, , 3, , ]));
            show('a list with names', () => { const a = [1, 2]; a.name = 'left out'; return JSON.stringify(a); });
            show('a long list', () => JSON.stringify(Array.from({ length: 100 }, (_, i) => (i % 7 ? i / 4 : [i]))));
            show('a list grown by its length', () => { const a = [1]; a.length = 3; return JSON.stringify(a); });
            show('a list with a getter', () => { const a = [1, 2, 3]; Object.defineProperty(a, 1, { get() { return 'got'; } }); return JSON.stringify(a); });
            show('a class of list', () => JSON.stringify(new (class extends Array {})(3).fill(1)));
            show('arguments', () => JSON.stringify((function () { return arguments; })(1, 'two')));

            // objects that are not ordinary
            show('a date', () => JSON.stringify({ at: new Date(Date.UTC(2020, 1, 2, 3, 4, 5, 6)) }));
            show('an invalid date', () => JSON.stringify([new Date(NaN)]));
            show('a map, a set, a pattern, an error', () => JSON.stringify([new Map([[1, 2]]), new Set([1]), /a/g, new Error('e')]));
            show('typed arrays', () => JSON.stringify([new Uint8Array([1, 2]), new Float32Array([0.5])]));
            show('wrapped', () => JSON.stringify([new Number(1.5), new String('s'), new Boolean(false), Object(Symbol('s'))]));
            show('wrapped and overridden', () => {
                const n = new Number(1); n.valueOf = () => 2;
                const s = new String('s'); s.toString = () => 'overridden';
                return JSON.stringify({ n, s });
            });
            show('a big integer', () => JSON.stringify({ a: 1n }));
            show('a big integer with a toJSON', () => {
                BigInt.prototype.toJSON = function () { return `${this}n`; };
                try { return JSON.stringify([1n, { a: 2n }]); } finally { delete BigInt.prototype.toJSON; }
            });
            show('a proxy', () => JSON.stringify({ p: new Proxy({ a: 1, b: [2] }, {}), q: new Proxy([1, { c: 3 }], {}) }));
            show('a proxy is asked in order', () => {
                const asked = [];
                const proxy = new Proxy({ a: 1, b: { c: 2 } }, {
                    get(target, name) { asked.push(`get ${String(name)}`); return target[name]; },
                    ownKeys(target) { asked.push('keys'); return Reflect.ownKeys(target); },
                    getOwnPropertyDescriptor(target, name) { asked.push(`describe ${String(name)}`); return Reflect.getOwnPropertyDescriptor(target, name); },
                });
                return `${JSON.stringify({ before: 1, proxy, after: 2 })} ${asked.join(',')}`;
            });

            // the same object again
            show('itself', () => { const o = {}; o.o = o; return JSON.stringify(o); });
            show('itself in a list', () => { const o = { a: [] }; o.a.push(o); return JSON.stringify(o); });
            show('a list in itself', () => { const a = [1]; a.push([a]); return JSON.stringify(a); });
            show('itself from a toJSON', () => { const o = { a: { toJSON() { return o; } } }; return JSON.stringify(o); });
            show('itself through a proxy', () => { const o = {}; o.p = new Proxy({ o }, {}); return JSON.stringify(o); });
            show('itself under a getter', () => { const o = { get me() { return { o }; } }; return JSON.stringify(o); });
            show('twice and not inside itself', () => { const s = { x: 1 }; return JSON.stringify({ a: s, b: s, c: [s, s] }); });
            show('after a failure', () => JSON.stringify({ ok: [true] }));
            show('deep', () => { let o = 1; for (let i = 0; i < 200; i++) o = i % 2 ? [o] : { o }; return JSON.stringify(o).length; });

            // again and again, as a scene does that writes what it can and goes on: an object
            // that is given up on part way keeps its names, the ones made as it ran too
            const fresh = (count) => { const o = {}; for (let i = 0; i < count; i++) o[`fresh${i}`] = i; return Object.keys(o).length; };
            show('itself many times', () => {
                const o = { n: 1 }; o.o = o; o[`made${1}`] = o;
                let thrown = 0;
                for (let i = 0; i < 40; i++) { try { JSON.stringify(o); } catch (e) { thrown += 1; } }
                return `${thrown} ${fresh(500)} ${Object.keys(o)} ${o.made1 === o} ${JSON.stringify({ n: 1, made1: 2, o: 3 })}`;
            });
            show('a tree that knows its parents many times', () => {
                class Node { constructor(parent) { this.parent = parent; this.children = []; if (parent) parent.children.push(this); } }
                const root = new Node(null); new Node(new Node(root));
                const safe = (value) => { try { return JSON.stringify(value); } catch (e) { return 'not written'; } };
                let last;
                for (let i = 0; i < 40; i++) last = safe(root);
                return `${last} ${fresh(500)} ${Object.keys(root)} ${Object.keys(root.children[0])}`;
            });
            show('a function before a getter many times', () => {
                const o = { f() {}, get g() { return 7; } };
                const made = {}; made[`made${2}`] = () => 1; Object.defineProperty(made, 'got', { get() { return 8; }, enumerable: true });
                let last;
                for (let i = 0; i < 40; i++) last = JSON.stringify([o, made]);
                return `${last} ${fresh(500)} ${Object.keys(o)} ${Object.keys(made)} ${typeof made.made2}`;
            });
            show('an object before a numbered name many times', () => {
                const o = {}; o[`made${3}`] = { a: 1 }; o[5] = 'five'; o.after = [o.made3];
                let last;
                for (let i = 0; i < 40; i++) last = JSON.stringify(o);
                return `${last} ${fresh(500)} ${Object.keys(o)}`;
            });

            // with a replacer or a gap, where nothing is read directly
            const value = { a: 1, b: [2, { c: 3 }, []], d: {}, e: 'f' };
            show('a gap of two', () => JSON.stringify(value, null, 2));
            show('a gap of text', () => JSON.stringify(value, null, '--'));
            show('a gap of none', () => JSON.stringify(value, null, 0) + JSON.stringify(value, null, '') + JSON.stringify(value, undefined, undefined));
            show('a replacer', () => JSON.stringify(value, function (name, held) { return typeof held === 'number' ? held * 2 : held; }));
            show('a replacer is given what holds', () => {
                const seen = [];
                JSON.stringify({ a: { b: 1 } }, function (name, held) { seen.push(`${name}=${this[name] === held}`); return held; });
                return seen.join(',');
            });
            show('a list of names', () => JSON.stringify({ a: 1, b: 2, c: { a: 3, b: 4 } }, ['a', 'c']));

            // numbers
            show('numbers', () => JSON.stringify([
                0, -0, 1, -1, 0.1, 0.5, 1 / 3, 0.1 + 0.2, 4.35, 100, 1e5, 123456789, 2 ** 31, 2 ** 53, 2 ** 53 + 2, -(2 ** 53),
                1e15, 1e16, 1e20, 1e21, 1e22, 123456789012345680000, 1.5e21, 1e-5, 9.999999e-6, 1e-6, 0.0000011, 1e-7, -1e-7,
                123e-20, 2.5e-5, 5e-324, 1.7976931348623157e308, 2.2250738585072014e-308, NaN, Infinity, -Infinity,
                14.40002, -0.07000017, 56.26144, 0.9238799, -0.3826827, 0.7071067811865476, 2251799813685248,
                2251799813685247.5, 1125899906842623.9, 0.30000000000000004, 1.0000000000000002, 9007199254740993,
                123456.789, 0.000123456789, 1e-5 + 1e-20, 4.9e-5, 99999.99999, 1.25e-4,
            ]));
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 4);
    assert_logged(
        &logs,
        &[
            r#"a component as SDK 6 makes one: {\"position\":{\"x\":14.40002,\"y\":-0.07000017,\"z\":56.26144},\"rotation\":{\"x\":0,\"y\":0.9238799,\"z\":0,\"w\":-0.3826827}}"#,
            r#"a later name deleted: {\"a\":1,\"b\":2,\"d\":\"changed\"}"#,
            r#"a list made shorter: [\"x\",1,null,null]"#,
            "itself: throws TypeError",
            r#"twice and not inside itself: {\"a\":{\"x\":1},\"b\":{\"x\":1},\"c\":[{\"x\":1},{\"x\":1}]}"#,
            r#"after a failure: {\"ok\":[true]}"#,
            r#"itself many times: 40 500 n,o,made1 true {\"n\":1,\"made1\":2,\"o\":3}"#,
            r#"a function before a getter many times: [{\"g\":7},{\"got\":8}] 500 f,g made2,got function"#,
        ],
    );
    compare_with_v8(&as_a_scene(script), Engine::default, 4, true);
}

/// A number in JSON is written as `String` writes it, and as V8 writes it. The patched
/// `JSON.stringify` does not use the interpreter's own conversion for a number that is not
/// whole (`js-guest/src/number.rs`), so the two are held together here over numbers of every
/// size, the ones of few digits that scenes are full of, and the ones around where the way a
/// number is written changes; V8 is held to the same by the sum of all that was written.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn a_number_in_json_is_written_as_a_number_is() {
    let script = r#"
        async function run() {
            let state = 0x9e3779b9;
            const next = () => {
                state ^= state << 13; state ^= state >>> 17; state ^= state << 5;
                return state >>> 0;
            };
            const bits = new DataView(new ArrayBuffer(8));
            const fromBits = (high, low) => { bits.setUint32(0, high); bits.setUint32(4, low); return bits.getFloat64(0); };
            const nudged = (number, by) => {
                bits.setFloat64(0, number);
                const low = bits.getUint32(4) + by;
                bits.setUint32(4, low >>> 0);
                return bits.getFloat64(0);
            };
            let compared = 0, differ = 0, sum = 0x811c9dc5;
            const first = [];
            const check = (number) => {
                if (!Number.isFinite(number)) return;
                const written = JSON.stringify(number);
                const inside = JSON.stringify({ n: [number] });
                compared++;
                if (written !== String(number) || inside !== `{"n":[${written}]}`) {
                    differ++;
                    if (first.length < 5) first.push(`${String(number)} as ${written} and ${inside}`);
                }
                for (let i = 0; i < written.length; i++) sum = Math.imul(sum ^ written.charCodeAt(i), 0x01000193);
            };
            // any double there is
            for (let i = 0; i < 60000; i++) check(fromBits(next(), next()));
            // a whole number over a power of ten, which is how a number of few digits is made
            for (let i = 0; i < 60000; i++) {
                const digits = next() % 17, places = next() % 23;
                const whole = Math.floor((next() * 4294967296 + next()) / 2 ** 11) % 10 ** digits;
                check(whole / 10 ** places);
                check(-whole / 10 ** places);
            }
            // what a scene's source has: single precision, written out
            for (let i = 0; i < 60000; i++) {
                const single = Math.fround((next() / 4294967296 - 0.5) * 2 ** (next() % 24));
                check(single);
                check(Number(single.toPrecision(7)));
            }
            // around where a number is written another way, and where its digits run out
            for (let power = -30; power <= 30; power++) {
                for (let by = -40; by <= 40; by++) check(nudged(Number(`1e${power}`), by));
            }
            for (let power = 40; power <= 62; power++) {
                for (let by = -40; by <= 40; by++) {
                    check(nudged(2 ** power, by));
                    check(nudged(2 ** power / 1000, by));
                    check(nudged(2 ** power / 1e7, by));
                }
            }
            // halves, quarters and the like
            for (let i = 0; i < 20000; i++) check((next() % 2000001 - 1000000) / 2 ** (next() % 40));
            console.log(`numbers: ${compared} compared, ${differ} differ from String ${first.join('; ')}`);
            console.log(`numbers: written sum ${sum >>> 0}`);
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 4);
    assert!(
        logs.iter()
            .any(|line| line.contains(" compared, 0 differ from String")),
        "{logs:#?}"
    );
    compare_with_v8(&as_a_scene(script), Engine::default, 4, true);
}

/// `Array.prototype.fill` leaves what V8's leaves, and runs a script's own code (a setter, a
/// proxy's traps, a bound's `valueOf`) when V8 does. The interpreter's is patched
/// (`quickjs-fill-in-place.patch`) to set the entries a list holds in place, since a scene's
/// physics library clears a list of a hundred thousand numbers with it on every step, and
/// that list is one it has written past the end of: each case here is one where setting
/// them that way could differ from setting them one by one by their numbers.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn array_fill_leaves_what_v8_leaves() {
    let script = r#"
        const show = (label, make) => {
            let out;
            try { out = JSON.stringify(make()); } catch (e) { out = `throws ${e.constructor.name}`; }
            console.log(`${label}: ${out}`);
        };
        // a list's entries, with the ones it does not have told apart from the ones it does
        const holes = (list) => Array.from({ length: list.length }, (_, at) => (at in list ? list[at] : 'hole'));
        async function run() {
            // which entries
            show('whole', () => [1, 2, 3].fill(0));
            show('answers the list', () => { const a = [1, 2]; return a.fill(7) === a; });
            show('no value', () => holes([1, 2, 3].fill()));
            show('from', () => [1, 2, 3, 4, 5].fill(0, 2));
            show('from and to', () => [1, 2, 3, 4, 5].fill(0, 1, 3));
            show('from the end', () => [1, 2, 3, 4, 5].fill(0, -2));
            show('to from the end', () => [1, 2, 3, 4, 5].fill(0, 1, -1));
            show('past the end', () => [1, 2, 3].fill(0, 1, 99));
            show('before the start', () => [1, 2, 3].fill(0, -99, 2));
            show('backwards', () => [1, 2, 3].fill(0, 2, 1));
            show('odd bounds', () => [
                [1, 2, 3].fill(0, NaN), [1, 2, 3].fill(0, 1.9), [1, 2, 3].fill(0, '1', '2'),
                [1, 2, 3].fill(0, undefined, undefined), [1, 2, 3].fill(0, null, Infinity), [1, 2, 3].fill(0, -Infinity, 1),
            ]);
            show('empty', () => [].fill(1));

            // a list longer or shorter than the entries it holds
            show('made longer', () => { const a = [1, 2]; a.length = 5; a.fill(0); return [holes(a), a.length]; });
            show('made longer, its end only', () => { const a = [1, 2]; a.length = 5; a.fill(0, 3); return holes(a); });
            show('made longer, its start only', () => { const a = [1, 2]; a.length = 5; a.fill(0, 0, 1); return holes(a); });
            show('never given an entry', () => { const a = []; a.length = 4; a.fill(0); return holes(a); });
            show('made with a length', () => holes(new Array(4).fill('x')));
            show('holes inside', () => holes([1, , 3, , 5].fill(0)));
            show('made shorter', () => { const a = [1, 2, 3, 4]; a.length = 2; a.fill(9); return [holes(a), a.length]; });
            show('an entry deleted', () => { const a = [1, 2, 3]; delete a[1]; a.fill(0, 0, 1); return holes(a); });
            show('a far entry', () => { const a = [1]; a[40] = 2; a.fill(0, 38); return [a.length, 37 in a, a[38], a[40]]; });

            // what goes in, and what was there
            show('one object in every entry', () => { const o = { n: 1 }; const a = [1, 2, 3].fill(o); o.n = 2; return [a, a[0] === a[2]]; });
            show('over objects', () => { const a = [{ a: 1 }, [2], 'three', () => 4]; const kept = a[0]; a.fill(null); return [a, kept]; });
            show('with itself', () => { const a = [1, 2]; a.fill(a); return [a[0] === a, a[1] === a, a.length]; });
            show('over itself', () => { const a = []; a.push(a, a); a.fill(1); return a; });
            show('texts and numbers', () => [
                [1, 2].fill('s'), [1, 2].fill(1.5), [1, 2].fill(-0).map((n) => 1 / n), [1, 2].fill(NaN).map(String), [1, 2].fill(2 ** 40),
            ]);

            // entries that are not plain ones
            show('frozen', () => Object.freeze([1, 2, 3]).fill(0));
            show('frozen and empty', () => Object.freeze([]).fill(0));
            show('sealed', () => Object.seal([1, 2, 3]).fill(0));
            show('to have no more entries', () => Object.preventExtensions([1, 2, 3]).fill(0));
            show('to have no more entries, made longer', () => {
                const a = [1, 2];
                a.length = 4;
                Object.preventExtensions(a);
                try { a.fill(0); } catch (e) { return [e.constructor.name, holes(a)]; }
                return holes(a);
            });
            show('an entry not to be written', () => {
                const a = [1, 2, 3];
                Object.defineProperty(a, 1, { value: 'kept', writable: false });
                try { a.fill(0); } catch (e) { return [e.constructor.name, a]; }
                return a;
            });
            show('an entry with a setter', () => {
                const a = [1, 2, 3];
                const seen = [];
                Object.defineProperty(a, 1, { get() { return 'got'; }, set(v) { seen.push(v); }, enumerable: true, configurable: true });
                a.fill(7);
                return [a, seen];
            });
            show('a setter that makes the list shorter', () => {
                const a = [1, 2, 3, 4, 5];
                Object.defineProperty(a, 1, { set() { a.length = 2; }, configurable: true });
                a.fill(7);
                return [holes(a), a.length];
            });
            show('a setter on the prototype, for a hole', () => {
                const seen = [];
                Object.defineProperty(Array.prototype, 3, { set(v) { seen.push(v); }, configurable: true });
                try {
                    const a = [1, 2];
                    a.length = 5;
                    a.fill(7);
                    return [holes(a), seen];
                } finally {
                    delete Array.prototype[3];
                }
            });

            // bounds that run the scene's code, after the length is read
            show('a bound that makes it shorter', () => { const a = [1, 2, 3, 4, 5]; a.fill(0, { valueOf() { a.length = 2; return 1; } }); return [holes(a), a.length]; });
            show('a bound that makes it longer', () => { const a = [1, 2]; a.fill(0, 0, { valueOf() { a.push(3, 4, 5); return 4; } }); return a; });
            show('a bound that empties it', () => { const a = [1, 2, 3]; a.fill(0, { valueOf() { a.length = 0; return 0; } }); return [holes(a), a.length]; });
            show('a bound that gives an entry a setter', () => {
                const a = [1, 2, 3];
                const seen = [];
                a.fill(0, { valueOf() { Object.defineProperty(a, 2, { set(v) { seen.push(v); }, configurable: true }); return 0; } });
                return [a[0], a[1], seen];
            });

            // what is not a list
            show('an object like a list', () => Array.prototype.fill.call({ length: 3, 0: 'a', 2: 'c', other: 1 }, 0));
            show('an object with no length', () => Array.prototype.fill.call({ a: 1 }, 0));
            show('a text', () => Array.prototype.fill.call('abc', 0));
            show('an empty text', () => typeof Array.prototype.fill.call('', 0));
            show('a number', () => typeof Array.prototype.fill.call(5, 0));
            show('nothing', () => Array.prototype.fill.call(undefined, 0));
            show('typed numbers', () => Array.from(Array.prototype.fill.call(new Uint8Array([1, 2, 3]), 300)));
            show('typed numbers, by their own', () => Array.from(new Float32Array(3).fill(1.5, 1)));
            show('arguments', () => (function () { return Array.from(Array.prototype.fill.call(arguments, 0, 1)); })(1, 2, 3));
            show('arguments tied to names', () => (function (a, b) { Array.prototype.fill.call(arguments, 9); return [a, b]; })(1, 2));
            show('a class of lists', () => { class Mine extends Array {} const a = Mine.from([1, 2, 3]); const b = a.fill(0); return [b, b instanceof Mine, b === a]; });
            show('a list with another prototype', () => {
                const a = [1, 2];
                a.length = 4;
                Object.setPrototypeOf(a, { fill: Array.prototype.fill, set 3(v) { this.caught = v; } });
                a.fill(5);
                return [a[0], a[1], a[2], a.caught, a.length];
            });
            show('a proxy', () => {
                const seen = [];
                const a = new Proxy([1, 2, 3], {
                    get(target, key, receiver) { seen.push(`get ${String(key)}`); return Reflect.get(target, key, receiver); },
                    set(target, key, value) { seen.push(`set ${String(key)}`); target[key] = value; return true; },
                });
                a.fill(0, 1);
                return seen;
            });
            show('a proxy that refuses', () => new Proxy([1, 2], { set() { return false; } }).fill(0));

            // a list written past its end, which the interpreter keeps another way from then on
            const past = (...entries) => { const a = [...entries]; a[a.length + 2] = 'far'; return a; };
            show('written past its end', () => { const a = past(1, 2, 3); a.fill(0); return [holes(a), a.length]; });
            show('written past its end, then every entry given', () => { const a = past(1, 2, 3); a.fill(8); a.fill(0); return [holes(a), a.length, Object.keys(a)]; });
            show('past its end, a part', () => { const a = past(1, 2, 3); a.fill(8); a.fill(0, 1, 4); return holes(a); });
            show('past its end, a part with a hole', () => { const a = past(1, 2, 3); a.fill(0, 2, 5); return holes(a); });
            show('past its end, from the end', () => { const a = past(1, 2, 3); a.fill(8); a.fill(0, -2); return holes(a); });
            show('past its end, an entry at a time', () => { const a = past(1, 2, 3); a.fill(8); for (let at = 0; at < a.length; at++) a.fill(at, at, at + 1); return a; });
            show('entries given out of order', () => { const a = []; a[4] = 'e'; a[2] = 'c'; a[0] = 'a'; a[3] = 'd'; a[1] = 'b'; a.fill(0, 1, 4); return [holes(a), Object.keys(a)]; });
            show('entries given backwards, all', () => { const a = []; for (let at = 5; at >= 0; at--) a[at] = at; a.fill('z'); return [a, Object.keys(a)]; });
            show('past its end, with other names', () => { const a = past(1, 2, 3); a.fill(8); a.name = 'kept'; a['-1'] = 'kept'; a['01'] = 'kept'; a[1.5] = 'kept'; a.fill(0); return [holes(a), a.name, a['-1'], a['01'], a[1.5], a.length]; });
            show('past its end, an entry deleted', () => { const a = past(1, 2, 3); a.fill(8); delete a[2]; a.fill(0); return [holes(a), 2 in a]; });
            show('past its end, an entry deleted and given again', () => { const a = past(1, 2, 3); a.fill(8); delete a[2]; a[2] = 'again'; a.fill(0); return [holes(a), Object.keys(a)]; });
            show('past its end, made shorter', () => { const a = past(1, 2, 3, 4); a.fill(8); a.length = 3; a.fill(0); return [holes(a), a.length]; });
            show('past its end, made longer', () => { const a = past(1, 2, 3); a.fill(8); a.length = 9; a.fill(0, 4); return [holes(a), a.length]; });
            show('past its end, frozen', () => { const a = past(1, 2, 3); a.fill(8); Object.freeze(a); try { a.fill(0); } catch (e) { return [e.constructor.name, a]; } return a; });
            show('past its end, sealed', () => { const a = past(1, 2, 3); a.fill(8); return Object.seal(a).fill(0); });
            show('past its end, to have no more entries', () => { const a = past(1, 2, 3); Object.preventExtensions(a); try { a.fill(0); } catch (e) { return [e.constructor.name, holes(a)]; } return holes(a); });
            show('past its end, an entry not to be written', () => {
                const a = past(1, 2, 3);
                a.fill(8);
                Object.defineProperty(a, 3, { value: 'kept', writable: false });
                try { a.fill(0); } catch (e) { return [e.constructor.name, a]; }
                return a;
            });
            show('past its end, an entry not to be written outside the part', () => {
                const a = past(1, 2, 3);
                a.fill(8);
                Object.defineProperty(a, 4, { value: 'kept', writable: false });
                return a.fill(0, 0, 4);
            });
            show('past its end, an entry with a setter', () => {
                const a = past(1, 2, 3);
                a.fill(8);
                const seen = [];
                Object.defineProperty(a, 2, { get() { return 'got'; }, set(v) { seen.push([v, a[1], a[3]]); }, enumerable: true, configurable: true });
                a.fill(0);
                return [a, seen];
            });
            show('past its end, a setter on the prototype for a hole', () => {
                const seen = [];
                Object.defineProperty(Array.prototype, 4, { set(v) { seen.push([v, this[2], this[5]]); }, configurable: true });
                try {
                    const a = past(1, 2, 3);
                    a.fill(7);
                    return [holes(a), seen];
                } finally {
                    delete Array.prototype[4];
                }
            });
            show('past its end, objects', () => { const a = past({ a: 1 }, [2], () => 3); a.fill({}); const kept = a[1]; a.fill(a[0]); const o = { n: 1 }; a.fill(o); o.n = 2; return [a, kept, a[0] === a[5]]; });
            show('past its end, with itself', () => { const a = past(1, 2); a.fill(8); a.fill(a); const same = a.every((entry) => entry === a); a.fill(1); return [same, a]; });
            show('past its end, a class of lists', () => { class Mine extends Array {} const a = Mine.from([1, 2, 3]); a[6] = 'far'; a.fill(8); a.fill(0); return [holes(a), a instanceof Mine, a.length]; });
            show('a bound that writes past its end', () => { const a = [1, 2, 3, 4]; a.fill(0, { valueOf() { a[9] = 'far'; return 1; } }); return [holes(a), a.length]; });
            show('a bound that deletes an entry past its end', () => { const a = past(1, 2, 3); a.fill(8); a.fill(0, { valueOf() { delete a[1]; return 0; } }); return [holes(a), 1 in a]; });
            show('many, written past its end', () => {
                const a = [];
                a.length = 100000;
                a.fill(0);
                a[100400] = 1;
                a.fill(0);
                a[7] = 1;
                a[100300] = 1;
                a.fill(0);
                let zero = 0;
                for (let at = 0; at < a.length; at++) zero += a[at] === 0 ? 1 : 0;
                return [a.length, zero];
            });

            // many, as a physics library clears its list of pairs on every step
            show('many', () => {
                const a = [];
                a.length = 100000;
                a.fill(0);
                a[5] = 1;
                a[99999] = 1;
                a.fill(0);
                let zero = 0;
                for (let at = 0; at < a.length; at++) zero += a[at] === 0 ? 1 : 0;
                return [a.length, zero];
            });
            show('many objects let go', () => { const a = Array.from({ length: 5000 }, (_, i) => ({ i })); a.fill(a[7]); return [a[4999].i, a.length]; });
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 4);
    assert_logged(
        &logs,
        &[
            "whole: [0,0,0]",
            "made longer: [[0,0,0,0,0],5]",
            "frozen: throws TypeError",
            r#"an entry with a setter: [[7,\"got\",7],[7]]"#,
            "a bound that makes it shorter: [[1,0,0,0,0],5]",
            "past its end, a part: [8,0,0,0,8,8]",
            r#"past its end, an entry with a setter: [[0,0,\"got\",0,0,0],[[0,0,8]]]"#,
            "many, written past its end: [100401,100401]",
            "many: [100000,100000]",
        ],
    );
    compare_with_v8(&as_a_scene(script), Engine::default, 4, true);
}

/// What deleting a list's last entry leaves, and what `splice` (which deletes from the last
/// entry down) leaves, against V8. The guest's interpreter is patched
/// (`quickjs-trim-last.patch`) to keep a list's entries in a row when its last is deleted,
/// where it went over to keeping every one as a property and read them all by a lookup from
/// then on: a physics library splices a body out of its world's list, and goes over that
/// list many times a step. Each case here is one where what the list is afterwards could
/// show: what it has and has not, in what order, and what a later write or a method that
/// was going over it makes of it.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn deleting_a_list_s_last_entry_leaves_what_v8_leaves() {
    let script = r#"
        const show = (label, make) => {
            let out;
            try { out = JSON.stringify(make()); } catch (e) { out = `throws ${e.constructor.name}`; }
            console.log(`${label}: ${out}`);
        };
        // a list's entries, with the ones it does not have told apart from the ones it does
        const holes = (list) => Array.from({ length: list.length }, (_, at) => (at in list ? list[at] : 'hole'));
        const all = (list) => [holes(list), list.length, Object.keys(list)];
        async function run() {
            // the last entry deleted, and what the list is from then on
            show('last deleted', () => { const a = [1, 2, 3]; const said = delete a[2]; return [said, all(a), 2 in a, a[2] === undefined]; });
            show('last deleted, then given', () => { const a = [1, 2, 3]; delete a[2]; a[2] = 'again'; return all(a); });
            show('last deleted, then pushed', () => { const a = [1, 2, 3]; delete a[2]; a.push(4); return all(a); });
            show('last deleted, then popped', () => { const a = [1, 2, 3]; delete a[2]; return [a.pop(), all(a), a.pop(), all(a)]; });
            show('last deleted, then shifted', () => { const a = [1, 2, 3]; delete a[2]; return [a.shift(), all(a)]; });
            show('last deleted, then unshifted', () => { const a = [1, 2, 3]; delete a[2]; a.unshift(0); return all(a); });
            show('last deleted, then made shorter', () => { const a = [1, 2, 3]; delete a[2]; a.length = 2; a.push('next'); return all(a); });
            show('last deleted, then made longer', () => { const a = [1, 2, 3]; delete a[2]; a.length = 5; a[4] = 'far'; return all(a); });
            show('last two deleted', () => { const a = [1, 2, 3]; delete a[2]; delete a[1]; return all(a); });
            show('every entry deleted from the last', () => { const a = [1, 2, 3, 4]; for (let at = a.length; at-- > 0; ) delete a[at]; const emptied = all(a); a.push(5); a[0] = 0; return [emptied, all(a)]; });
            show('its only entry deleted', () => { const a = [1]; delete a[0]; const emptied = all(a); a[0] = 2; return [emptied, all(a)]; });
            show('one in the middle deleted', () => { const a = [1, 2, 3]; delete a[1]; const one = all(a); delete a[2]; return [one, all(a)]; });
            show('the first deleted', () => { const a = [1, 2, 3]; delete a[0]; return all(a); });
            show('one past the end deleted', () => { const a = [1, 2, 3]; return [delete a[3], delete a[7], all(a)]; });
            show('deleted twice', () => { const a = [1, 2, 3]; return [delete a[2], delete a[2], all(a)]; });
            show('by Reflect', () => { const a = [1, 2, 3]; return [Reflect.deleteProperty(a, 2), Reflect.deleteProperty(a, '1'), all(a)]; });
            show('by its number as a text', () => { const a = [1, 2, 3]; return [delete a['2'], delete a['02'], delete a[2.5], all(a)]; });
            show('where the prototype has one', () => {
                Object.defineProperty(Array.prototype, 2, { value: 'theirs', configurable: true, writable: true });
                try {
                    const a = [1, 2, 3];
                    delete a[2];
                    const seen = [a[2], 2 in a, Object.prototype.hasOwnProperty.call(a, 2), a.length, Object.keys(a)];
                    a[2] = 'mine';
                    return [seen, a[2], Object.keys(a)];
                } finally {
                    delete Array.prototype[2];
                }
            });
            show('objects', () => { const kept = { k: 1 }; const a = [{ a: 1 }, kept, kept]; delete a[2]; return [all(a), kept]; });
            show('itself', () => { const a = [1]; a.push(a); delete a[1]; return all(a); });

            // read every way a list is read
            show('last deleted, read', () => {
                const a = [3, 1, 2, 9];
                delete a[3];
                const keys = [];
                for (const key in a) keys.push(key);
                let visits = 0;
                a.forEach(() => (visits += 1));
                return [
                    a.join(), [...a], a.slice(), a.concat([7]), JSON.stringify(a), a.indexOf(undefined), a.includes(undefined),
                    holes(a.map((n) => n * 2)), a.filter(() => true), a.reduce((sum, n) => sum + n, 0), keys, visits,
                    Array.from(a.entries()), a.at(-1), a.findLast(() => true), a.lastIndexOf(2), a.every((n) => n > 0), a.some((n) => n === undefined),
                    holes(a.flat()), a.toString(), holes([...a].sort()), holes(a.slice().reverse()), holes(a.slice().fill(0)), Object.entries(a),
                ];
            });

            // a list that may not lose an entry
            show('frozen', () => { const a = Object.freeze([1, 2, 3]); try { return [delete a[2], all(a)]; } catch (e) { return [e.constructor.name, all(a)]; } });
            show('sealed', () => { const a = Object.seal([1, 2, 3]); try { return [delete a[2], all(a)]; } catch (e) { return [e.constructor.name, all(a)]; } });
            show('to have no more entries', () => { const a = Object.preventExtensions([1, 2, 3]); const said = delete a[2]; try { a[2] = 'again'; } catch (e) { return [said, e.constructor.name, all(a)]; } return [said, all(a)]; });
            show('an entry not to be deleted', () => {
                const a = [1, 2, 3];
                Object.defineProperty(a, 2, { value: 3, configurable: false, writable: true, enumerable: true });
                try { return [delete a[2], all(a)]; } catch (e) { return [e.constructor.name, all(a)]; }
            });
            show('its length', () => { const a = [1, 2, 3]; try { return [delete a.length, all(a)]; } catch (e) { return [e.constructor.name, all(a)]; } });

            // what is not a list
            show('arguments', () => (function () { const said = delete arguments[2]; return [said, arguments.length, 2 in arguments, Array.from(arguments)]; })(1, 2, 3));
            show('arguments tied to names', () => (function (a, b, c) { delete arguments[2]; c = 9; arguments[1] = 8; return [arguments[2], arguments.length, b, c]; })(1, 2, 3));
            show('typed numbers', () => { const a = new Uint8Array([1, 2, 3]); try { return [delete a[2], Array.from(a)]; } catch (e) { return [e.constructor.name, Array.from(a)]; } });
            show('an object like a list', () => { const a = { length: 3, 0: 1, 1: 2, 2: 3 }; return [delete a[2], a]; });
            show('a class of lists', () => { class Mine extends Array {} const a = Mine.from([1, 2, 3]); delete a[2]; a.push(4); return [all(a), a instanceof Mine]; });
            show('a proxy', () => {
                const seen = [];
                const a = new Proxy([1, 2, 3], { deleteProperty(target, key) { seen.push(String(key)); return Reflect.deleteProperty(target, key); } });
                a.splice(1, 1);
                return [seen, all(a)];
            });

            // `splice`, which deletes from the last entry down
            show('splice one', () => { const a = [1, 2, 3, 4, 5]; return [a.splice(1, 1), all(a)]; });
            show('splice the last', () => { const a = [1, 2, 3]; return [a.splice(-1, 1), all(a)]; });
            show('splice the first', () => { const a = [1, 2, 3]; return [a.splice(0, 1), all(a)]; });
            show('splice all', () => { const a = [1, 2, 3]; const out = a.splice(0); a.push('next'); return [out, all(a)]; });
            show('splice none', () => { const a = [1, 2, 3]; return [a.splice(1, 0), all(a)]; });
            show('splice more out than in', () => { const a = [1, 2, 3, 4, 5]; return [a.splice(1, 3, 'x'), all(a)]; });
            show('splice more in than out', () => { const a = [1, 2, 3]; return [a.splice(1, 1, 'x', 'y', 'z'), all(a)]; });
            show('splice as many in as out', () => { const a = [1, 2, 3]; return [a.splice(1, 1, 'x'), all(a)]; });
            show('splice, then every other use', () => { const a = [1, 2, 3, 4]; a.splice(1, 1); a.push(5); a[4] = 6; a.unshift(0); a.pop(); a.sort((x, y) => y - x); return all(a); });
            show('splice a list with holes', () => { const a = [1, , 3, , 5]; return [holes(a.splice(1, 1)), all(a)]; });
            show('splice a list longer than its entries', () => { const a = [1, 2]; a.length = 5; return [holes(a.splice(0, 1)), all(a)]; });
            show('splice a list written past its end', () => { const a = [1, 2, 3]; a[6] = 'far'; return [holes(a.splice(1, 1)), all(a)]; });
            show('splice a frozen list', () => { const a = Object.freeze([1, 2, 3]); try { return [a.splice(0, 1), all(a)]; } catch (e) { return [e.constructor.name, all(a)]; } });
            show('splice where the last may not be deleted', () => {
                const a = [1, 2, 3];
                Object.defineProperty(a, 2, { value: 3, configurable: false, writable: true, enumerable: true });
                try { return [a.splice(0, 1), all(a)]; } catch (e) { return [e.constructor.name, all(a)]; }
            });
            show('splice a class of lists', () => { class Mine extends Array {} const a = Mine.from([1, 2, 3]); const out = a.splice(0, 1); return [out, out instanceof Mine, all(a)]; });
            show('splice an object like a list', () => { const a = { length: 3, 0: 1, 1: 2, 2: 3 }; return [Array.prototype.splice.call(a, 0, 1), a]; });
            show('many spliced out', () => {
                const a = Array.from({ length: 2000 }, (_, at) => at);
                let sum = 0;
                for (let at = 0; a.length > 3; at += 7) sum += a.splice(at % a.length, 1)[0];
                a.push(-1);
                return [sum, all(a)];
            });
            show('many objects let go', () => { const a = Array.from({ length: 3000 }, (_, i) => ({ i })); while (a.length > 1) a.splice(a.length >> 1, 1); return [a.length, a[0].i]; });
            show('added and removed, as a world does its bodies', () => {
                const a = [];
                for (let round = 0; round < 50; round++) {
                    for (let at = 0; at < 9; at++) a.push({ id: round * 9 + at });
                    a.splice(a.indexOf(a[(round * 5) % a.length]), 1);
                    a.splice(0, round % 3);
                }
                return [a.length, a.reduce((sum, body) => sum + body.id, 0), Object.keys(a).length];
            });

            // a list that loses its last entry while something is going over it
            show('deleted during forEach', () => { const a = [1, 2, 3, 4]; const seen = []; a.forEach((v, at) => { seen.push(v); if (at === 0) delete a[3]; }); return [seen, all(a)]; });
            show('spliced during map', () => { const a = [1, 2, 3, 4]; return [holes(a.map((v, at) => { if (at === 0) a.splice(2, 1); return v; })), all(a)]; });
            show('deleted during filter', () => { const a = [1, 2, 3]; return [a.filter((v, at) => { if (at === 0) delete a[2]; return true; }), all(a)]; });
            show('deleted during reduce', () => { const a = [1, 2, 3]; return [a.reduce((sum, v) => { delete a[2]; return sum + v; }, 0), all(a)]; });
            show('deleted during find', () => { const a = [1, 2, 3]; const seen = []; a.find((v) => { seen.push(v === undefined ? 'none' : v); delete a[2]; return false; }); return seen; });
            show('deleted during for of', () => { const a = [1, 2, 3]; const seen = []; for (const v of a) { seen.push(v === undefined ? 'none' : v); delete a[2]; } return seen; });
            show('deleted during join', () => { const a = [1, { toString() { delete a[2]; return 'x'; } }, 3]; return [a.join(), all(a).slice(1)]; });
            show('deleted during JSON', () => { const a = [{ toJSON() { delete a[1]; return 1; } }, 2]; return [JSON.stringify(a), a.length]; });
            show('deleted during includes', () => { const a = [1, 2, 3]; return [a.includes(3, { valueOf() { delete a[2]; return 0; } }), a.indexOf(2, { valueOf() { delete a[1]; return 0; } }), all(a)]; });
            show('deleted during lastIndexOf', () => { const a = [1, 2, 3]; return [a.lastIndexOf(3, { valueOf() { delete a[2]; return 2; } }), all(a)]; });
            show('deleted during slice', () => { const a = [1, 2, 3]; return [holes(a.slice({ valueOf() { delete a[2]; return 0; } })), all(a)]; });
            show('deleted during copyWithin', () => { const a = [1, 2, 3, 4]; a.copyWithin(0, { valueOf() { delete a[3]; return 2; } }); return all(a); });
            show('deleted during fill', () => { const a = [1, 2, 3]; a.fill(0, { valueOf() { delete a[2]; return 0; } }); return all(a); });
            show('deleted during splice', () => { const a = [1, 2, 3, 4]; return [a.splice(0, { valueOf() { delete a[3]; return 1; } }), all(a)]; });
            show('deleted during Array.from', () => { const a = [1, 2, 3]; return Array.from(a, (v) => { delete a[2]; return v === undefined ? 'none' : v; }); });
            show('deleted during push of many', () => { const a = [1, 2, 3]; delete a[2]; a.push(4, 5, 6); return all(a); });
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 4);
    assert_logged(
        &logs,
        &[
            r#"last deleted: [true,[[1,2,\"hole\"],3,[\"0\",\"1\"]],false,true]"#,
            r#"last deleted, then pushed: [[1,2,\"hole\",4],4,[\"0\",\"1\",\"3\"]]"#,
            r#"where the prototype has one: [[\"theirs\",true,false,3,[\"0\",\"1\"]],\"mine\",[\"0\",\"1\",\"2\"]]"#,
            r#"arguments tied to names: [null,3,8,9]"#,
            r#"splice one: [[2],[[1,3,4,5],4,[\"0\",\"1\",\"2\",\"3\"]]]"#,
            r#"splice a list longer than its entries: [[1],[[2,\"hole\",\"hole\",\"hole\"],4,[\"0\"]]]"#,
            r#"many spliced out: [1994105,[[1177,1747,1971,-1],4,[\"0\",\"1\",\"2\",\"3\"]]]"#,
            r#"added and removed, as a world does its bodies: [351,91076,351]"#,
            r#"deleted during copyWithin: [[3,\"hole\",3,\"hole\"],4,[\"0\",\"2\"]]"#,
        ],
    );
    compare_with_v8(&as_a_scene(script), Engine::default, 4, true);
}

/// Float and mixed int/float comparisons (`<`, `<=`, `>`, `>=`, `==`, `!=`, `===`, `!==`) and
/// `+=` match V8 on both interpreted (cold) and JIT-compiled (hot) code, including `NaN`,
/// `-0`, `±Infinity`, strings, booleans, `null`/`undefined`, `BigInt`, and `valueOf` objects.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn float_comparisons_match_v8() {
    let script = r#"
        function cmpAll(a, b) {
            return (
                (a < b ? 1 : 0) |
                (a <= b ? 2 : 0) |
                (a > b ? 4 : 0) |
                (a >= b ? 8 : 0) |
                (a == b ? 16 : 0) |
                (a != b ? 32 : 0) |
                (a === b ? 64 : 0) |
                (a !== b ? 128 : 0)
            );
        }
        function addLocOnce(init, delta) {
            let x = init;
            x += delta;
            return Object.is(x, -0) ? '-0' : String(x);
        }
        async function run() {
            const vals = [
                0, -0, 1, -1, 0.5, -0.5, 1.5, 2147483647, -2147483648, 2147483648,
                NaN, Infinity, -Infinity, '1.5', '0', '', true, false, null, undefined,
                1n, 0n, { valueOf() { return 1.5; } },
            ];
            let cold = 0x811c9dc5;
            for (let i = 0; i < vals.length; i++) {
                for (let j = 0; j < vals.length; j++) {
                    const a = vals[i], b = vals[j];
                    const mask =
                        (a < b ? 1 : 0) |
                        (a <= b ? 2 : 0) |
                        (a > b ? 4 : 0) |
                        (a >= b ? 8 : 0) |
                        (a == b ? 16 : 0) |
                        (a != b ? 32 : 0) |
                        (a === b ? 64 : 0) |
                        (a !== b ? 128 : 0);
                    cold = Math.imul(cold ^ mask, 0x01000193);
                }
            }
            let hot = 0x811c9dc5;
            for (let i = 0; i < vals.length; i++) {
                for (let j = 0; j < vals.length; j++) {
                    hot = Math.imul(hot ^ cmpAll(vals[i], vals[j]), 0x01000193);
                }
            }
            const adds = [
                addLocOnce(0.5, 1.25),
                addLocOnce(1, 0.5),
                addLocOnce(0.5, 1),
                addLocOnce(-0, -0),
                addLocOnce(-0, 0),
                addLocOnce(0.5, NaN),
                addLocOnce('v=', 1.5),
                addLocOnce(1.5, 'x'),
                addLocOnce(0.5, { valueOf() { return 2.5; } }),
            ];
            let hotAdd = 0.5;
            for (let i = 0; i < 40; i++) hotAdd += (i & 1) ? 0.25 : 1;
            console.log(`cmp cold=${cold >>> 0} hot=${hot >>> 0} eq=${cold === hot}`);
            console.log(`add ${adds.join(',')} hot=${hotAdd}`);
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 4);
    assert!(
        logs.iter().any(|l| l.contains("eq=true")),
        "cold and hot comparisons diverged: {logs:#?}"
    );
    compare_with_v8(&as_a_scene(script), Engine::default, 4, true);
}

/// `split` and `replace` with a RegExp answer what V8's answer. The interpreter's are patched
/// (`quickjs-regexp-plain.patch`): for a RegExp that is as it was made, `split` searches with
/// the regexp's own program where it ran a sticky copy at every index, and `replace` reads the
/// flags from that program where it read `flags`. Each case here is one where that could
/// differ: where a match is found, what the limit does, and a RegExp that is not as it was
/// made, which has to be asked as the specification asks it.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn regexp_split_and_replace_answer_what_v8_answers() {
    let script = r#"
        const show = (label, make) => {
            let out;
            try { out = JSON.stringify(make()); } catch (e) { out = `throws ${e.constructor.name}`; }
            console.log(`${label}: ${out}`);
        };
        const P = RegExp.prototype;
        // with a property of the prototype redefined, and put back after
        const withProto = (name, descriptor, make) => {
            const was = Object.getOwnPropertyDescriptor(P, name);
            Object.defineProperty(P, name, { configurable: true, ...descriptor });
            try { return make(); } finally { Object.defineProperty(P, name, was); }
        };
        // split, split with a limit and replace, each with a regexp of its own, and where two are left
        const both = (make, text = 'xAyaz aaa') => {
            const split = make(), replace = make();
            return [text.split(split), text.split(make(), 2), text.replace(replace, '[$&]'), split.lastIndex, replace.lastIndex];
        };
        async function run() {
            // where a match is found
            show('a separator', () => 'a/b\\c/d'.split(/[\\/]/));
            show('no match', () => ['abc'.split(/x/), 'abc'.replace(/x/, '-')]);
            show('every index', () => ['abc'.split(/(?:)/), 'abc'.split(/x*/), 'abc'.replace(/(?:)/g, '-')]);
            show('an empty match where the last part ended', () => ['aXbXXc'.split(/X*/), 'abab'.split(/a*?/), 'aaa'.split(/a*/)]);
            show('at the ends', () => [',a,b,'.split(/,/), 'aba'.split(/a/), 'a'.split(/a/)]);
            show('the empty string', () => [''.split(/x/), ''.split(/(?:)/), ''.split(/x*/), ''.replace(/^/, '-')]);
            show('captures', () => ['a1b22c'.split(/(\d)(\d)?/), 'aXbxc'.split(/(x)/i), 'ab'.split(/(a)|(b)/)]);
            show('named captures', () => ['xay'.split(/(?<n>a)/), 'xay'.replace(/(?<n>a)/, '[$<n>]')]);
            show('looking behind and ahead', () => ['abcabc'.split(/(?<=a)/), 'abcabc'.split(/(?=b)/), 'abcabc'.split(/(?<!a)b/)]);
            show('line ends', () => ['a\nb\nc'.split(/^/), 'a\nb\nc'.split(/^/m), 'a\nb\nc'.split(/$/m), 'a\nb'.split(/$/)]);
            show('word ends', () => 'one two'.split(/\b/));
            show('ignoring case, any character', () => ['aXbxc'.split(/x/i), 'a\nb'.split(/./s), 'a\nb'.split(/./)]);
            show('a wide string', () => ['héllo wörld ☃ snow'.split(/\s+/), 'a☃b☃c'.split(/☃/), 'a☃b'.replace(/☃/, '-')]);
            show('a pair of code units', () => ['a😀b'.split(/(?:)/).length, 'a😀b'.split(/(?:)/u).length, 'a😀b'.split(/😀/), 'a😀b'.split(/./u)]);
            show('many parts', () => { const parts = 'x,'.repeat(5000).split(/,/); return [parts.length, parts[0], parts[4999], parts[5000]]; });

            // the limit
            show('limits', () => [0, 1, 2, 100, -1, 2.7, NaN, Infinity, -Infinity, 2 ** 32 + 1, undefined].map((limit) => 'a,b,c'.split(/,/, limit)));
            show('limits that are not numbers', () => ['2', null, true, [1], { valueOf: () => 2 }].map((limit) => 'a,b,c'.split(/,/, limit)));
            show('a limit among captures', () => [1, 2, 3, 4].map((limit) => 'a1b2c'.split(/(\d)/, limit)));
            show('a limit that changes the regexp', () => { const r = /b/; return 'abcabc'.split(r, { valueOf() { r.compile('c'); return 5; } }); });

            // the flags replace goes by, and the ones split does not search with
            show('replace', () => ['aaa'.replace(/a/, 'b'), 'aaa'.replace(/a/g, 'b'), 'aAa'.replace(/a/gi, 'b'), 'a😀a'.replace(/(?:)/gu, '-'), 'a😀a'.replace(/(?:)/g, '-').length]);
            show('replace, what it puts', () => ['abc'.replace(/b/, '[$&]'), 'abc'.replace(/b/, '$`|$\''), 'abc'.replace(/(b)/, '$1$1$$'), 'abc'.replace(/b/g, (found, at) => found.toUpperCase() + at)]);
            show('replace, a replacement that changes the regexp', () => { const r = /b/g; return 'abcabc'.replace(r, { toString() { r.compile('c', 'g'); return '!'; } }); });
            show('where the regexp is left', () => {
                const r = /a/g; r.lastIndex = 2;
                const s = /a/y; s.lastIndex = 1;
                return ['aaa'.split(r), r.lastIndex, 'aaa'.replace(r, 'b'), r.lastIndex, 'aaa'.split(s), s.lastIndex, 'aaa'.replace(s, 'b'), s.lastIndex];
            });
            show('sticky', () => ['aXbXc'.split(/X/y), 'XXa'.replace(/X/y, '-'), 'XXa'.replace(/X/gy, '-')]);
            show('unicode', () => ['aXbXc'.split(/X/u), 'a😀b😀c'.split(/😀/u), 'aXb'.replace(/X/u, '-')]);
            show('unicode sets', () => ['aXbXc'.split(new RegExp('[X]', 'v')), 'aXb'.replace(new RegExp('[X]', 'gv'), '-')]);

            // a regexp that is not as it was made
            show('a subclass', () => {
                class Mine extends RegExp {
                    exec(text) { const found = super.exec(text); if (found) found[0] = found[0].toUpperCase(); return found; }
                }
                return ['a-b-c'.split(new Mine('-')), 'abc'.replace(new Mine('b'), '[$&]')];
            });
            show('its own exec', () => both(() => Object.assign(/a/g, { exec: () => null })));
            show('its own global', () => both(() => Object.defineProperty(/a/g, 'global', { value: false })));
            show('its own flags', () => both(() => Object.defineProperty(/a/, 'flags', { value: 'i' })));
            show('its own flags, sticky', () => both(() => Object.defineProperty(/a/, 'flags', { value: 'y' })));
            show('its own ignoreCase', () => both(() => Object.defineProperty(/a/, 'ignoreCase', { value: true })));
            show('its own sticky', () => both(() => Object.defineProperty(/a/, 'sticky', { value: true })));
            show('its own unicode', () => both(() => Object.defineProperty(/a/g, 'unicode', { value: true })));
            show('another property of its own', () => both(() => Object.assign(/a/g, { mine: 1 })));
            show('frozen', () => both(() => Object.freeze(/a/)));
            show('frozen, global', () => both(() => Object.freeze(/a/g)));
            show('another prototype', () => both(() => Object.setPrototypeOf(/a/g, Object.create(P))));
            show('another prototype with a global', () => both(() => Object.setPrototypeOf(/a/g, Object.create(P, { global: { value: false } }))));

            // the class's prototype not as it was made
            show('global, a getter', () => withProto('global', { get: () => false }, () => both(() => /a/g)));
            show('global, a value', () => withProto('global', { value: false }, () => both(() => /a/g)));
            show('ignoreCase, a getter', () => withProto('ignoreCase', { get: () => true }, () => both(() => /a/)));
            show('sticky, a getter', () => withProto('sticky', { get: () => true }, () => both(() => /a/)));
            show('unicodeSets, a getter that throws', () => withProto('unicodeSets', { get: () => { throw new RangeError('no'); } }, () => both(() => /a/)));
            show('flags, a value', () => withProto('flags', { value: 'i' }, () => both(() => /a/)));
            show('two getters, each under the other name', () => {
                const global = Object.getOwnPropertyDescriptor(P, 'global');
                const ignoreCase = Object.getOwnPropertyDescriptor(P, 'ignoreCase');
                return withProto('global', ignoreCase, () => withProto('ignoreCase', global, () => both(() => /a/g)));
            });
            show('a getter deleted and put back', () => {
                const was = Object.getOwnPropertyDescriptor(P, 'hasIndices');
                delete P.hasIndices;
                Object.defineProperty(P, 'hasIndices', was);
                return both(() => /a/g);
            });
            show('exec that finds nothing', () => withProto('exec', { value: () => null }, () => both(() => /a/g)));
            show('exec that changes what it found', () => {
                const exec = P.exec;
                return withProto('exec', { value(text) { const found = exec.call(this, text); if (found) found[0] = 'Q'; return found; } }, () => both(() => /a/g));
            });
            show('Symbol.match, a value', () => withProto(Symbol.match, { value: false }, () => both(() => /a/g)));
            show('as it was made, after all of it', () => [both(() => /a/g), both(() => /a/), both(() => /a/i)]);
            console.log('done');
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 4);
    assert_logged(
        &logs,
        &[
            r#"a separator: [\"a\",\"b\",\"c\",\"d\"]"#,
            r#"the empty string: [[\"\"],[],[],\"-\"]"#,
            r#"a limit that changes the regexp: [\"a\",\"ca\",\"c\"]"#,
            r#"its own global: [[\"xAy\",\"z \",\"\",\"\",\"\"],[\"xAy\",\"z \"],\"xAy[a]z aaa\",0,4]"#,
            r#"its own flags: [[\"x\",\"y\",\"z \",\"\",\"\",\"\"],[\"x\",\"y\"],\"xAy[a]z aaa\",0,0]"#,
            r#"global, a getter: [[\"xAy\",\"z \",\"\",\"\",\"\"],[\"xAy\",\"z \"],\"xAy[a]z aaa\",0,4]"#,
        ],
    );
    compare_with_v8(&as_a_scene(script), Engine::default, 4, true);

    // How many times a script's getter is read, which V8 does not follow the specification
    // in (it reads `flags` once where this is twice): the interpreter's own answers, which
    // are what they were without the patch.
    let reads = r#"
        const P = RegExp.prototype;
        const count = (label, make) => {
            let reads = 0;
            make(() => { reads++; });
            console.log(`${label}: ${reads}`);
        };
        const withProto = (name, descriptor, make) => {
            const was = Object.getOwnPropertyDescriptor(P, name);
            Object.defineProperty(P, name, { configurable: true, ...descriptor });
            try { return make(); } finally { Object.defineProperty(P, name, was); }
        };
        const splitAndReplace = (make) => { 'xay'.split(make()); 'xay'.replace(make(), 'b'); };
        async function run() {
            count('its own flags', (read) => splitAndReplace(() => Object.defineProperty(/a/, 'flags', { get() { read(); return ''; } })));
            count('sticky of the prototype', (read) => {
                const sticky = Object.getOwnPropertyDescriptor(P, 'sticky').get;
                withProto('sticky', { get() { read(); return sticky.call(this); } }, () => splitAndReplace(() => /a/));
            });
            count('Symbol.match of the prototype', (read) => {
                const match = P[Symbol.match];
                withProto(Symbol.match, { get() { read(); return match; } }, () => splitAndReplace(() => /a/));
            });
            count('exec of the prototype', (read) => {
                const exec = P.exec;
                withProto('exec', { get() { read(); return exec; } }, () => splitAndReplace(() => /a/));
            });
            count('its own constructor', (read) => splitAndReplace(() => Object.defineProperty(/a/, 'constructor', { get() { read(); return RegExp; } })));
            console.log('done');
        }
    "#;
    let logs = run_script(reads, Engine::default(), None, 4);
    assert_logged(
        &logs,
        &[
            "its own flags: 2",
            "sticky of the prototype: 2",
            "Symbol.match of the prototype: 1",
            "exec of the prototype: 4",
            "its own constructor: 1",
        ],
    );
}
