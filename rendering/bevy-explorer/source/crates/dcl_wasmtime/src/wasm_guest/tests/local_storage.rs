//! `localStorage` in the interpreter guest (`js-guest/src/prelude.js`), kept by the host
//! (the `LocalStorage` service).

use super::{
    compare_with_v8,
    http::{assert_logged, run_script},
    language::as_a_scene,
    Engine,
};

/// A scene's `localStorage` does what V8's does: its methods, and a key read, written, deleted
/// and listed as a property of it. Keys are sorted before they are logged, and `key` is asked
/// of a store of one, because the order of a store's keys is each engine's own.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn local_storage_is_what_v8_gives_a_scene() {
    let script = r#"
        async function run() {
            const say = (label, value) => console.log(`${label}: ${JSON.stringify(value)}`);
            const keys = () => Object.keys(localStorage).sort();
            localStorage.clear();
            say('empty', [localStorage.length, localStorage.getItem('absent'), localStorage.key(0), keys()]);

            localStorage.setItem('name', 'value');
            localStorage.setItem('number', 12);
            localStorage.setItem('object', { a: 1 });
            say('set', [
                localStorage.length,
                localStorage.getItem('name'),
                localStorage.getItem('number'),
                localStorage.getItem('object'),
            ]);
            localStorage.setItem('name', 'another');
            say('set again', [localStorage.length, localStorage.getItem('name')]);
            say('keys', keys());

            say('as properties', [localStorage.name, localStorage['number'], localStorage.absent]);
            localStorage.direct = 5;
            say('written as one', [localStorage.getItem('direct'), 'direct' in localStorage, 'absent' in localStorage]);
            say('described', [
                Object.getOwnPropertyDescriptor(localStorage, 'direct'),
                Object.getOwnPropertyDescriptor(localStorage, 'absent') === undefined,
            ]);
            say('entries', Object.entries(localStorage).sort());
            delete localStorage.direct;
            localStorage.removeItem('number');
            localStorage.removeItem('absent');
            say('removed', [localStorage.length, keys(), localStorage.getItem('direct')]);

            // a name the object has itself is not a stored key's
            say('its own', [typeof localStorage.getItem, typeof localStorage.length, 'getItem' in localStorage]);
            localStorage.setItem('getItem', 'stored');
            say('a key named as a method', [typeof localStorage.getItem, localStorage.getItem('getItem')]);

            localStorage.setItem('', 'no name');
            localStorage.setItem(null, 'null');
            say('odd keys', [localStorage.getItem(''), localStorage.getItem('null'), localStorage.getItem(undefined)]);
            localStorage.setItem('wide', 'café 😀 "quoted"\n');
            say('wide', localStorage.getItem('wide'));

            localStorage.clear();
            localStorage.setItem('only', 'one');
            say('one key', [localStorage.key(0), localStorage.key(1), localStorage.key(-1), localStorage.key('0')]);
            localStorage.clear();
            say('cleared', [localStorage.length, keys()]);
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 4);
    assert_logged(
        &logs,
        &[
            "empty: [0,null,null,[]]",
            r#"set again: [3,\"another\"]"#,
            r#"written as one: [\"5\",true,false]"#,
            r#"removed: [2,[\"name\",\"object\"],null]"#,
            r#"one key: [\"only\",null,null,\"only\"]"#,
            "cleared: [0,[]]",
        ],
    );
    compare_with_v8(&as_a_scene(script), Engine::default, 4, true);
}

/// A store that is full takes no more, and says so with the error a browser's does.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn a_full_store_refuses_with_a_quota_error() {
    let script = r#"
        async function run() {
            const megabyte = 'x'.repeat(1024 * 1024);
            let stored = 0;
            try {
                for (; stored < 20; stored++) localStorage.setItem(`key ${stored}`, megabyte);
            } catch (error) {
                console.log(`refused after ${stored}: ${error.name}`);
            }
            console.log(`holds ${localStorage.length}, and the one refused is ${localStorage.getItem(`key ${stored}`)}`);
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 4);
    assert_logged(
        &logs,
        &[
            "refused after 9: QuotaExceededError",
            "holds 9, and the one refused is null",
        ],
    );
}
