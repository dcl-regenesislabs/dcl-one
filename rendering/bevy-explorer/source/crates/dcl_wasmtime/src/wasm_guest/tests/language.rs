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
