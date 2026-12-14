//! The web platform beyond the network in the interpreter guest (`js-guest/src/web.js`,
//! `js-guest/src/prelude.js`): events, streams, blobs, forms, `structuredClone`, `Atomics` and
//! the text coders. Native V8 gives a scene few of these, so each test holds the guest to what
//! the standards say of them.

use super::{
    http::{assert_logged, run_script},
    Engine,
};

/// Listeners in the order they were added, the capturing ones first; `once`, `passive` and
/// `signal`; what a listener does to the event; a target a scene makes its own class of.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn an_event_reaches_the_listeners_of_its_target() {
    let script = r#"
        async function run() {
            const target = new EventTarget();
            const order = [];
            const listener = (event) => order.push('listener ' + event.type + ' ' + (event.target === target) + ' ' + (event.currentTarget === target) + ' ' + event.eventPhase);
            target.addEventListener('ping', listener);
            target.addEventListener('ping', listener);
            target.addEventListener('ping', () => order.push('captured'), { capture: true });
            target.addEventListener('ping', () => order.push('once'), { once: true });
            target.addEventListener('ping', { handleEvent(event) { order.push('object ' + event.type); } });
            const event = new Event('ping', { cancelable: true });
            console.log('before ' + event.type + ' ' + event.bubbles + ' ' + event.cancelable + ' ' + event.defaultPrevented + ' ' + event.eventPhase + ' ' + event.target + ' ' + event.isTrusted + ' ' + (typeof event.timeStamp));
            console.log('dispatched ' + target.dispatchEvent(event));
            console.log(order.join('|'));
            console.log('after ' + (event.target === target) + ' ' + event.currentTarget + ' ' + event.eventPhase);
            order.length = 0;
            target.dispatchEvent(new Event('ping'));
            console.log(order.join('|'));
            target.removeEventListener('ping', listener);
            order.length = 0;
            target.dispatchEvent(new Event('ping'));
            console.log(order.join('|'));

            const other = new EventTarget();
            other.addEventListener('stop', (event) => { order.push('first'); event.stopImmediatePropagation(); event.preventDefault(); });
            other.addEventListener('stop', () => order.push('never'));
            order.length = 0;
            const plain = new Event('stop');
            const cancelable = new Event('stop', { cancelable: true });
            console.log('prevented ' + other.dispatchEvent(plain) + ' ' + plain.defaultPrevented + ' ' + other.dispatchEvent(cancelable) + ' ' + cancelable.defaultPrevented + ' ' + cancelable.returnValue + ' ' + order.join('|'));

            const passive = new EventTarget();
            passive.addEventListener('p', (event) => event.preventDefault(), { passive: true });
            const p = new Event('p', { cancelable: true });
            console.log('passive ' + passive.dispatchEvent(p) + ' ' + p.defaultPrevented);

            const controller = new AbortController();
            const signalled = new EventTarget();
            let heard = 0;
            signalled.addEventListener('x', () => (heard += 1), { signal: controller.signal });
            signalled.dispatchEvent(new Event('x'));
            controller.abort();
            signalled.dispatchEvent(new Event('x'));
            signalled.addEventListener('x', () => (heard += 10), { signal: controller.signal });
            signalled.dispatchEvent(new Event('x'));
            console.log('signal option ' + heard);

            class Custom extends EventTarget {}
            const custom = new Custom();
            let self;
            custom.addEventListener('c', function () { self = this; });
            custom.dispatchEvent(new Event('c'));
            console.log('subclass ' + (self === custom) + ' ' + (custom instanceof EventTarget));

            const again = new EventTarget();
            const reused = new Event('again');
            let nested = 'not thrown';
            again.addEventListener('again', () => { try { again.dispatchEvent(reused); } catch (error) { nested = error.name + ' ' + (error instanceof DOMException); } });
            again.dispatchEvent(reused);
            console.log('nested ' + nested);
            try { target.dispatchEvent({ type: 'ping' }); } catch (error) { console.log('not an event ' + error.name); }
            try { new Event(); } catch (error) { console.log('no type ' + error.name); }
            console.log('constants ' + Event.NONE + Event.CAPTURING_PHASE + Event.AT_TARGET + Event.BUBBLING_PHASE + ' ' + new Event('a').AT_TARGET);
            const added = new EventTarget();
            const during = [];
            added.addEventListener('d', () => { during.push('a'); added.addEventListener('d', () => during.push('late')); });
            added.dispatchEvent(new Event('d'));
            added.dispatchEvent(new Event('d'));
            console.log('added during ' + during.join('|'));
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 4);
    assert_logged(
        &logs,
        &[
            "before ping false true false 0 null false number",
            "dispatched true",
            "captured|listener ping true true 2|once|object ping",
            "after true null 0",
            "captured|listener ping true true 2|object ping",
            "captured|object ping",
            "prevented true false false true false first|first",
            "passive true false",
            "signal option 1",
            "subclass true true",
            "nested InvalidStateError true",
            "not an event TypeError",
            "no type TypeError",
            "constants 0123 2",
            "added during a|a|late",
        ],
    );
}

/// An `AbortSignal` is an `EventTarget` with an `onabort`, and `AbortSignal.any` follows the
/// first of its signals to abort.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn an_abort_signal_tells_its_listeners_and_the_signals_made_of_it() {
    let script = r#"
        async function run() {
            const controller = new AbortController();
            const signal = controller.signal;
            const order = [];
            signal.addEventListener('abort', (event) => order.push('listener ' + event.type + ' ' + (event.target === signal) + ' ' + (event instanceof Event)));
            signal.onabort = () => order.push('handler');
            signal.addEventListener('abort', () => order.push('second'));
            console.log('before ' + signal.aborted + ' ' + signal.reason + ' ' + (signal instanceof EventTarget) + ' ' + (typeof signal.onabort));
            controller.abort();
            controller.abort();
            console.log(order.join('|'));
            console.log('after ' + signal.aborted + ' ' + signal.reason.name + ' ' + signal.reason.code + ' ' + (signal.reason instanceof DOMException));
            try { signal.throwIfAborted(); } catch (error) { console.log('thrown ' + error.name); }

            const a = new AbortController();
            const b = new AbortController();
            const any = AbortSignal.any([a.signal, b.signal]);
            let heard = 0;
            any.addEventListener('abort', () => (heard += 1));
            b.abort('because');
            a.abort('later');
            console.log('any ' + any.aborted + ' ' + any.reason + ' ' + heard);
            console.log('any of aborted ' + AbortSignal.any([AbortSignal.abort('first'), a.signal]).reason + ' ' + AbortSignal.any([]).aborted);
            try { AbortSignal.any([{}]); } catch (error) { console.log('any of others ' + error.name); }
            try { new AbortSignal(); } catch (error) { console.log('constructed ' + error.name); }
            const handled = new AbortController();
            handled.signal.onabort = () => order.push('never');
            handled.signal.onabort = null;
            order.length = 0;
            handled.abort();
            console.log('handler removed ' + order.length + ' ' + handled.signal.onabort);
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 4);
    assert_logged(
        &logs,
        &[
            "before false undefined true function",
            "listener abort true true|handler|second",
            "after true AbortError 20 true",
            "thrown AbortError",
            "any true because 1",
            "any of aborted first false",
            "any of others TypeError",
            "constructed TypeError",
            "handler removed 0 null",
        ],
    );
}

/// A reader, async iteration, `tee`, `from`, cancelling, a source that fails, and a queuing
/// strategy.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn a_readable_stream_hands_over_what_its_source_queues() {
    let script = r#"
        async function run() {
            const stream = new ReadableStream({
                start(controller) { controller.enqueue('a'); controller.enqueue('b'); },
                pull(controller) { controller.enqueue('c'); controller.close(); },
            });
            console.log('locked ' + stream.locked);
            const reader = stream.getReader();
            console.log('locked ' + stream.locked);
            const read = [];
            for (;;) {
                const { value, done } = await reader.read();
                if (done) { read.push('done ' + value); break; }
                read.push(value);
            }
            console.log(read.join('|'));
            await reader.closed;
            console.log('closed');
            try { stream.getReader(); } catch (error) { console.log('second reader ' + error.name); }
            reader.releaseLock();
            console.log('released ' + stream.locked);
            try { await reader.read(); } catch (error) { console.log('read after release ' + error.name); }

            const iterated = [];
            for await (const chunk of new ReadableStream({ start(c) { c.enqueue(1); c.enqueue(2); c.close(); } })) iterated.push(chunk);
            console.log('iterated ' + iterated.join(','));

            const pulls = [];
            let n = 0;
            const counted = new ReadableStream({ pull(c) { n += 1; pulls.push(n); c.enqueue(n); if (n === 3) c.close(); } }, { highWaterMark: 0 });
            const r = counted.getReader();
            console.log('pulled lazily ' + pulls.length);
            const got = [(await r.read()).value, (await r.read()).value, (await r.read()).value, (await r.read()).done];
            console.log('pulled ' + got.join(',') + ' ' + pulls.join(','));

            let cancelled;
            const cancellable = new ReadableStream({ start(c) { c.enqueue('x'); }, cancel(reason) { cancelled = reason; } });
            await cancellable.cancel('enough');
            console.log('cancelled ' + cancelled + ' ' + (await cancellable.getReader().read()).done);

            const failing = new ReadableStream({ start(c) { c.error(new RangeError('broken')); } });
            const fr = failing.getReader();
            try { await fr.read(); } catch (error) { console.log('errored ' + error.name + ' ' + error.message); }
            try { await fr.closed; } catch (error) { console.log('closed rejects ' + error.name); }

            const thrower = new ReadableStream({ pull() { throw new SyntaxError('in pull'); } });
            try { await thrower.getReader().read(); } catch (error) { console.log('pull threw ' + error.name); }

            const [left, right] = new ReadableStream({ start(c) { c.enqueue('p'); c.enqueue('q'); c.close(); } }).tee();
            const drain = async (s) => { const out = []; for await (const chunk of s) out.push(chunk); return out.join(''); };
            console.log('tee ' + (await drain(left)) + ' ' + (await drain(right)));

            console.log('from ' + (await drain(ReadableStream.from(['x', 'y', 'z']))) + ' ' + (await drain(ReadableStream.from((async function* () { yield 'm'; yield 'n'; })()))));

            const sized = new ReadableStream({ start(c) { console.log('desired ' + c.desiredSize); c.enqueue('12345'); console.log('desired ' + c.desiredSize); c.close(); try { c.enqueue('late'); } catch (error) { console.log('enqueue after close ' + error.name); } } }, { highWaterMark: 10, size: (chunk) => chunk.length });
            console.log('sized ' + (await sized.getReader().read()).value);

            const early = new ReadableStream({ start(c) { c.enqueue('kept'); } });
            const loop = early.values({ preventCancel: true });
            console.log('values ' + (await loop.next()).value);
            await loop.return();
            console.log('kept open ' + early.locked + ' ' + (typeof early.getReader().read));
            const waiting = new ReadableStream({});
            const wr = waiting.getReader();
            const pending = wr.read();
            wr.releaseLock();
            try { await pending; } catch (error) { console.log('released while reading ' + error.name); }
            try { new ReadableStream({ start: 3 }); } catch (error) { console.log('bad source ' + error.name); }
            try { new ReadableStream({}, { highWaterMark: -1 }); } catch (error) { console.log('bad mark ' + error.name); }
            try { await new ReadableStream({ start(c) { c.enqueue(1); } }, { size() { return -1; } }).getReader().read(); } catch (error) { console.log('bad size ' + error.name); }
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 4);
    assert_logged(
        &logs,
        &[
            "locked false",
            "locked true",
            "a|b|c|done undefined",
            "closed",
            "second reader TypeError",
            "released false",
            "read after release TypeError",
            "iterated 1,2",
            "pulled lazily 0",
            "pulled 1,2,3,true 1,2,3",
            "cancelled enough true",
            "errored RangeError broken",
            "closed rejects RangeError",
            "pull threw SyntaxError",
            "tee pq pq",
            "from xyz mn",
            "desired 10",
            "desired 5",
            "enqueue after close TypeError",
            "sized 12345",
            "values kept",
            "kept open false function",
            "released while reading TypeError",
            "bad source TypeError",
            "bad mark RangeError",
            "bad size RangeError",
        ],
    );
}

/// Text, buffers, views and blobs as parts; `slice`, `stream` and the three ways to read one.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn a_blob_is_the_bytes_of_its_parts() {
    let script = r#"
        async function run() {
            const blob = new Blob(['héllo', new Uint8Array([33, 34]), new Uint8Array([1, 35, 2]).subarray(1, 2).buffer.slice(1, 2), new Blob([' world'])], { type: 'Text/Plain' });
            console.log('blob ' + blob.size + ' ' + blob.type + ' ' + (await blob.text()));
            console.log('bytes ' + Array.from(await blob.bytes()).join(',') + ' ' + ((await blob.arrayBuffer()) instanceof ArrayBuffer));
            const slice = blob.slice(1, -6, 'x/y');
            console.log('slice ' + slice.size + ' ' + slice.type + ' ' + JSON.stringify(await slice.text()) + ' ' + (await blob.slice(-5).text()) + ' ' + blob.slice(4, 2).size + ' ' + blob.slice().type);
            let streamed = 0;
            let arrays = true;
            for await (const chunk of blob.stream()) { streamed += chunk.length; arrays = arrays && chunk instanceof Uint8Array; }
            console.log('stream ' + streamed + ' ' + arrays);
            console.log('empty ' + new Blob().size + ' ' + JSON.stringify(new Blob().type) + ' ' + new Blob([]).size + ' ' + JSON.stringify(new Blob(['a'], { type: 'é' }).type));
            console.log('coerced ' + (await new Blob([1, null, { toString() { return 'obj'; } }]).text()));
            console.log('endings ' + JSON.stringify(await new Blob(['a\r\nb\rc\nd'], { endings: 'native' }).text()) + ' ' + JSON.stringify(await new Blob(['a\r\nb'], { endings: 'transparent' }).text()));
            try { new Blob('text'); } catch (error) { console.log('not a sequence ' + error.name); }
            try { new Blob([], { endings: 'other' }); } catch (error) { console.log('bad endings ' + error.name); }
            const source = new Uint8Array([1, 2, 3]);
            const copied = new Blob([source]);
            source[0] = 9;
            console.log('copied ' + Array.from(await copied.bytes()).join(','));
            console.log('lone surrogate ' + Array.from(await new Blob(['\ud800']).bytes()).join(','));
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 4);
    assert_logged(
        &logs,
        &[
            r##"blob 15 text/plain héllo!\"# world"##,
            "bytes 104,195,169,108,108,111,33,34,35,32,119,111,114,108,100 true",
            r##"slice 8 x/y \"éllo!\\\"#\" world 0 "##,
            "stream 15 true",
            r#"empty 0 \"\" 0 \"\"#,
            "coerced 1nullobj",
            r#"endings \"a\\nb\\nc\\nd\" \"a\\r\\nb\"#,
            "not a sequence TypeError",
            "bad endings TypeError",
            "copied 1,2,3",
            "lone surrogate 239,191,189",
        ],
    );
}

/// A `FormData` holds text and files, is sent as `multipart/form-data`, and is read back from
/// that and from URL-encoded pairs.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn a_form_is_a_body_and_a_body_is_a_form() {
    let script = r#"
        async function run() {
            const form = new FormData();
            form.append('a', 1);
            form.append('a', 'two');
            form.append('b', 'x');
            form.append('file', new Blob(['data'], { type: 'text/plain' }));
            form.append('named', new Blob(['more']), 'name.bin');
            console.log('get ' + form.get('a') + ' ' + form.getAll('a').join(',') + ' ' + form.get('missing') + ' ' + form.has('b') + ' ' + form.has('c'));
            const file = form.get('file');
            console.log('file ' + (file instanceof Blob) + ' ' + file.name + ' ' + file.size + ' ' + file.type + ' ' + (typeof file.lastModified) + ' ' + (await file.text()) + ' ' + form.get('named').name + ' ' + file.constructor.name);
            console.log('keys ' + [...form.keys()].join(','));
            form.set('a', 'only');
            form.delete('b');
            console.log('after ' + [...form].map(([name, value]) => name + '=' + (typeof value === 'string' ? value : 'file')).join('&'));
            const each = [];
            form.forEach((value, name, owner) => each.push(name + (owner === form)));
            console.log('forEach ' + each.join(','));
            form.set('new', 'appended');
            console.log('set new ' + [...form.keys()].join(','));
            try { form.append('x', 'text', 'name'); } catch (error) { console.log('filename for text ' + error.name); }

            const response = new Response(form);
            const type = response.headers.get('content-type');
            console.log('type ' + type.replace(/boundary=.*/, 'boundary=') + ' ' + (type.length > 40));
            const text = await response.clone().text();
            const boundary = type.split('boundary=')[1];
            console.log('multipart ' + JSON.stringify(text.split(boundary).join('B')));
            const parsed = await response.formData();
            console.log('parsed ' + [...parsed].map(([name, value]) => name + '=' + (typeof value === 'string' ? value : value.name + ':' + value.type + ':' + value.size)).join('&'));
            console.log('parsed file ' + (await parsed.get('named').text()));

            const tricky = new FormData();
            tricky.append('quo"te\nline', 'a\nb');
            tricky.append('f', new Blob(['\r\n--x']), 'we"ird\n.txt');
            const round = await new Response(tricky).formData();
            console.log('tricky ' + JSON.stringify([...round.keys()]) + ' ' + JSON.stringify(round.get('quo"te\r\nline')) + ' ' + JSON.stringify(round.get('f').name) + ' ' + JSON.stringify(await round.get('f').text()));

            const urlencoded = await new Response('a=1&b=two+words&a=%C3%A9', { headers: { 'content-type': 'application/x-www-form-urlencoded' } }).formData();
            console.log('urlencoded ' + urlencoded.getAll('a').join(',') + ' ' + urlencoded.get('b'));
            try { await new Response('plain').formData(); } catch (error) { console.log('not a form ' + error.name); }
            const request = new Request('https://example.com/', { method: 'POST', body: form });
            console.log('request ' + request.headers.get('content-type').startsWith('multipart/form-data; boundary=') + ' ' + [...(await request.formData()).keys()].join(','));
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 4);
    assert_logged(
        &logs,
        &[
            "get 1 1,two null true false",
            "file true blob 4 text/plain number data name.bin File",
            "keys a,a,b,file,named",
            "after a=only&file=file&named=file",
            "forEach atrue,filetrue,namedtrue",
            "set new a,file,named,new",
            "filename for text TypeError",
            "type multipart/form-data; boundary= true",
            r#"multipart \"--B\\r\\nContent-Disposition: form-data; name=\\\"a\\\"\\r\\n\\r\\nonly\\r\\n--B\\r\\nContent-Disposition: form-data; name=\\\"file\\\"; filename=\\\"blob\\\"\\r\\nContent-Type: text/plain\\r\\n\\r\\ndata\\r\\n--B\\r\\nContent-Disposition: form-data; name=\\\"named\\\"; filename=\\\"name.bin\\\"\\r\\nContent-Type: application/octet-stream\\r\\n\\r\\nmore\\r\\n--B\\r\\nContent-Disposition: form-data; name=\\\"new\\\"\\r\\n\\r\\nappended\\r\\n--B--\\r\\n\"#,
            "parsed a=only&file=blob:text/plain:4&named=name.bin:application/octet-stream:4&new=appended",
            "parsed file more",
            r#"tricky [\"quo\\\"te\\r\\nline\",\"f\"] \"a\\r\\nb\" \"we\\\"ird\\n.txt\" \"\\r\\n--x\"#,
            "urlencoded 1,é two words",
            "not a form TypeError",
            "request true a,file,named,new",
        ],
    );
}

/// A response's `body`, `blob()` and `bodyUsed`; a body given as a blob or a stream; what a
/// request says of itself.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn a_body_is_read_whole_or_as_a_stream() {
    let script = r#"
        async function run() {
            const response = new Response('hello');
            console.log('body ' + (response.body instanceof ReadableStream) + ' ' + response.bodyUsed + ' ' + response.body.locked + ' ' + (response.body === response.body));
            const reader = response.body.getReader();
            const first = await reader.read();
            console.log('read ' + (first.value instanceof Uint8Array) + ' ' + Array.from(first.value).join(',') + ' ' + (await reader.read()).done + ' ' + response.bodyUsed);
            try { await response.text(); } catch (error) { console.log('used ' + error.name); }
            console.log('null body ' + new Response().body + ' ' + new Response(null).bodyUsed + ' ' + JSON.stringify(await new Response().text()));

            const blob = await new Response('text', { headers: { 'content-type': 'Text/Custom' } }).blob();
            console.log('blob ' + blob.size + ' ' + blob.type + ' ' + (await blob.text()));
            const fromBlob = new Response(new Blob(['from blob'], { type: 'a/b' }));
            console.log('from blob ' + fromBlob.headers.get('content-type') + ' ' + (await fromBlob.text()));
            console.log('untyped blob ' + new Response(new Blob(['x'])).headers.get('content-type'));

            const encoder = new TextEncoder();
            const streamed = new Response(new ReadableStream({ start(c) { c.enqueue(encoder.encode('one ')); c.enqueue(encoder.encode('two')); c.close(); } }));
            console.log('from stream ' + streamed.headers.get('content-type') + ' ' + streamed.bodyUsed);
            const copy = streamed.clone();
            console.log('stream text ' + (await streamed.text()) + ' ' + streamed.bodyUsed + ' ' + (await copy.text()));
            try { await new Response(new ReadableStream({ start(c) { c.enqueue('text'); c.close(); } })).text(); } catch (error) { console.log('not bytes ' + error.name); }
            const lockedStream = new ReadableStream({});
            lockedStream.getReader();
            try { new Response(lockedStream); } catch (error) { console.log('locked stream ' + error.name); }

            const locked = new Response('locked');
            locked.body.getReader();
            console.log('locked ' + locked.bodyUsed);
            try { await locked.text(); } catch (error) { console.log('locked read ' + error.name); }
            try { locked.clone(); } catch (error) { console.log('locked clone ' + error.name); }

            const viaBody = new Response('through the stream');
            viaBody.body;
            console.log('untouched stream ' + (await viaBody.text()) + ' ' + viaBody.bodyUsed + ' ' + viaBody.body.locked);
            const after = new Response('x');
            await after.text();
            console.log('stream after ' + after.bodyUsed + ' ' + after.body.locked);

            const request = new Request('https://example.com/', { method: 'POST', body: 'payload', credentials: 'include', mode: 'no-cors', cache: 'no-store', keepalive: true });
            console.log('request ' + [request.mode, request.credentials, request.cache, request.keepalive, request.destination, request.referrerPolicy, request.integrity, request.duplex].join(',') + ' ' + (request.body instanceof ReadableStream));
            const defaults = new Request('https://example.com/');
            console.log('defaults ' + [defaults.mode, defaults.credentials, defaults.cache, defaults.keepalive, defaults.referrer, defaults.body].join(','));
            const cloned = request.clone();
            console.log('cloned ' + (await cloned.text()) + ' ' + (await request.text()) + ' ' + cloned.credentials);
            const chunks = [];
            for await (const chunk of new Response(new Uint8Array([1, 2, 3])).body) chunks.push(Array.from(chunk).join(','));
            console.log('iterated ' + chunks.join('|'));
            console.log('json ' + JSON.stringify(await new Response(new Blob(['{"a":[1]}'])).json()) + ' ' + Array.from(await new Response('ab').bytes()).join(','));
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 4);
    assert_logged(
        &logs,
        &[
            "body true false false true",
            "read true 104,101,108,108,111 true true",
            "used TypeError",
            r#"null body null false \"\"#,
            "blob 4 text/custom text",
            "from blob a/b from blob",
            "untyped blob null",
            "from stream null false",
            "stream text one two true one two",
            "not bytes TypeError",
            "locked stream TypeError",
            "locked false",
            "locked read TypeError",
            "locked clone TypeError",
            "untouched stream through the stream true true",
            "stream after true true",
            "request no-cors,include,no-store,true,,,,half true",
            "defaults cors,same-origin,default,false,about:client,",
            "cloned payload payload include",
            "iterated 1,2,3",
            r#"json {\"a\":[1]} 97,98"#,
        ],
    );
}

/// The types it copies, a thing met twice, a buffer transferred, and what it refuses.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn structured_clone_copies_what_is_data() {
    let script = r#"
        async function run() {
            const date = new Date(86400000);
            const shared = { n: 1 };
            const source = {
                number: 1.5, text: 's', flag: true, nothing: null, missing: undefined, big: 12n,
                date, regexp: /a+/gi, list: [1, , 3], nested: { shared, again: shared },
                map: new Map([[{ k: 1 }, new Set([1, 'two'])]]),
                bytes: new Uint8Array([1, 2, 3]).subarray(1), floats: new Float32Array([1.5]), view: new DataView(new ArrayBuffer(4), 1, 2),
                boxed: [new Number(3), new String('s'), new Boolean(false), Object(5n)],
                error: new RangeError('bad', { cause: { why: 1 } }),
            };
            source.self = source;
            const copy = structuredClone(source);
            console.log('plain ' + copy.number + ' ' + copy.text + ' ' + copy.flag + ' ' + copy.nothing + ' ' + ('missing' in copy) + ' ' + copy.big + ' ' + (copy !== source));
            console.log('date ' + (copy.date instanceof Date) + ' ' + copy.date.getTime() + ' ' + (copy.date !== date));
            console.log('regexp ' + copy.regexp.source + ' ' + copy.regexp.flags + ' ' + (copy.regexp instanceof RegExp));
            console.log('list ' + copy.list.length + ' ' + (1 in copy.list) + ' ' + Array.isArray(copy.list));
            console.log('identity ' + (copy.nested.shared === copy.nested.again) + ' ' + (copy.nested.shared !== shared) + ' ' + (copy.self === copy));
            const [[key, set]] = [...copy.map];
            console.log('map ' + key.k + ' ' + [...set].join(',') + ' ' + (set instanceof Set));
            console.log('views ' + Array.from(copy.bytes).join(',') + ' ' + copy.bytes.byteOffset + ' ' + copy.bytes.buffer.byteLength + ' ' + (copy.bytes.buffer !== source.bytes.buffer) + ' ' + copy.floats[0] + ' ' + (copy.floats instanceof Float32Array) + ' ' + copy.view.byteOffset + ' ' + copy.view.byteLength + ' ' + (copy.view instanceof DataView));
            console.log('boxed ' + copy.boxed.map((value) => typeof value + ':' + value.valueOf()).join(','));
            console.log('error ' + (copy.error instanceof RangeError) + ' ' + copy.error.name + ' ' + copy.error.message + ' ' + copy.error.cause.why + ' ' + (typeof copy.error.stack) + ' ' + Object.keys(copy.error).length);
            class Thing { constructor() { this.own = 1; } get computed() { return 2; } method() {} }
            const thing = structuredClone(new Thing());
            console.log('instance ' + thing.own + ' ' + thing.computed + ' ' + (thing instanceof Thing) + " " + (Object.getPrototypeOf(thing) === Object.prototype));
            const custom = new Error('custom'); custom.name = 'MyError';
            console.log('custom error ' + structuredClone(custom).name + ' ' + structuredClone(new DOMException('dom', 'AbortError')).name + ' ' + (structuredClone(new DOMException('dom', 'AbortError')) instanceof DOMException));
            for (const [what, value] of [['function', () => {}], ['symbol', Symbol('s')], ['promise', Promise.resolve()], ['weakmap', new WeakMap()], ['nested function', { a: [() => {}] }], ['event target', new EventTarget()], ['response', new Response('x')], ['headers', new Headers()]]) {
                try { structuredClone(value); console.log(what + ' cloned'); } catch (error) { console.log(what + ' ' + error.name + ' ' + error.code + ' ' + (error instanceof DOMException)); }
            }
            const buffer = new ArrayBuffer(8);
            const view = new Uint8Array(buffer, 2, 4);
            view[0] = 7;
            const moved = structuredClone({ view, buffer }, { transfer: [buffer] });
            console.log('transfer ' + buffer.byteLength + ' ' + buffer.detached + ' ' + view.length + ' ' + moved.buffer.byteLength + ' ' + moved.view[0] + ' ' + moved.view.byteOffset + ' ' + (moved.view.buffer === moved.buffer));
            const unused = new ArrayBuffer(4);
            structuredClone(1, { transfer: [unused] });
            console.log('transfer unused ' + unused.byteLength);
            try { structuredClone(buffer); } catch (error) { console.log('detached ' + error.name); }
            try { structuredClone(1, { transfer: [{}] }); } catch (error) { console.log('bad transfer ' + error.name); }
            try { structuredClone(); } catch (error) { console.log('no argument ' + error.name); }
            const blob = structuredClone(new Blob(['blob'], { type: 'a/b' }));
            console.log('blob ' + (blob instanceof Blob) + ' ' + blob.type + ' ' + (await blob.text()));
            const sab = new SharedArrayBuffer(4);
            console.log('shared ' + (structuredClone(sab) instanceof SharedArrayBuffer) + ' ' + structuredClone(new Int32Array(sab)).length);
            console.log('primitives ' + structuredClone(1) + ' ' + structuredClone('s') + ' ' + structuredClone(null) + ' ' + structuredClone(undefined) + ' ' + Object.is(structuredClone(-0), -0) + ' ' + structuredClone(NaN));
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 4);
    assert_logged(
        &logs,
        &[
            "plain 1.5 s true null true 12 true",
            "date true 86400000 true",
            "regexp a+ gi true",
            "list 3 false true",
            "identity true true true",
            "map 1 1,two true",
            "views 2,3 1 3 true 1.5 true 1 2 true",
            "boxed object:3,object:s,object:false,object:5",
            "error true RangeError bad 1 string 0",
            "instance 1 undefined false true",
            "custom error Error AbortError true",
            "function DataCloneError 25 true",
            "symbol DataCloneError 25 true",
            "promise DataCloneError 25 true",
            "weakmap DataCloneError 25 true",
            "nested function DataCloneError 25 true",
            "event target DataCloneError 25 true",
            "response DataCloneError 25 true",
            "headers DataCloneError 25 true",
            "transfer 0 true 0 8 7 2 true",
            "transfer unused 0",
            "detached DataCloneError",
            "bad transfer DataCloneError",
            "no argument TypeError",
            "blob true a/b blob",
            "shared true 1",
            "primitives 1 s null undefined true NaN",
        ],
    );
}

/// Each operation on each kind of array, wrapping as the array does, and `waitAsync` woken
/// by `notify`.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn atomics_are_there_for_the_one_thread() {
    let script = r#"
        async function run() {
            const ints = new Int32Array(new SharedArrayBuffer(16));
            console.log('ops ' + [Atomics.store(ints, 0, 5), Atomics.add(ints, 0, 3), Atomics.sub(ints, 0, 1), Atomics.and(ints, 0, 6), Atomics.or(ints, 0, 8), Atomics.xor(ints, 0, 3), Atomics.exchange(ints, 0, 100), Atomics.load(ints, 0)].join(','));
            console.log('compare ' + [Atomics.compareExchange(ints, 0, 1, 2), ints[0], Atomics.compareExchange(ints, 0, 100, 2), ints[0]].join(','));
            const bytes = new Uint8Array(4);
            console.log('wrap ' + [Atomics.add(bytes, 0, 255), Atomics.add(bytes, 0, 2), bytes[0], Atomics.store(bytes, 1, 257), bytes[1], Atomics.store(bytes, 2, 1.9), Atomics.store(bytes, 2, -0) === 0 && !Object.is(Atomics.store(bytes, 2, -0), -0), Atomics.compareExchange(bytes, 1, 257, 7), bytes[1], Atomics.sub(new Uint32Array(1), 0, 1), Atomics.add(new Int8Array([127]), 0, Infinity)].join(','));
            const wide = new Uint32Array([0xffffffff]);
            console.log('unsigned ' + [Atomics.and(wide, 0, 0xf0f0f0f0), wide[0], Atomics.or(wide, 0, 0x0f), wide[0], Atomics.xor(wide, 0, 0xffffffff), wide[0]].join(','));
            const bigs = new BigInt64Array(2);
            console.log('big ' + [Atomics.store(bigs, 0, 5n), Atomics.add(bigs, 0, 2n), Atomics.load(bigs, 0), Atomics.compareExchange(bigs, 0, 7n, 1n), bigs[0]].map(String).join(','));
            try { Atomics.add(bigs, 0, 1); } catch (error) { console.log('big from number ' + error.name); }
            try { Atomics.add(new Float64Array(1), 0, 1); } catch (error) { console.log('float ' + error.name); }
            try { Atomics.add(new Uint8ClampedArray(1), 0, 1); } catch (error) { console.log('clamped ' + error.name); }
            try { Atomics.load(ints, 4); } catch (error) { console.log('range ' + error.name); }
            try { Atomics.load(ints, -1); } catch (error) { console.log('negative ' + error.name); }
            try { Atomics.load([1], 0); } catch (error) { console.log('array ' + error.name); }
            console.log('lock free ' + [1, 2, 3, 4, 8].map((size) => Atomics.isLockFree(size)).join(','));
            console.log('tag ' + Object.prototype.toString.call(Atomics) + ' ' + Object.keys(Atomics).length + ' ' + (typeof Atomics.pause));
            console.log('notify none ' + Atomics.notify(ints, 0) + ' ' + Atomics.notify(new Int32Array(1), 0));
            try { Atomics.notify(new Uint8Array(1), 0); } catch (error) { console.log('notify bytes ' + error.name); }
            const unequal = Atomics.waitAsync(ints, 1, 9);
            console.log('wait unequal ' + unequal.async + ' ' + unequal.value);
            const timed = Atomics.waitAsync(ints, 1, 0, 0);
            console.log('wait zero ' + timed.async + ' ' + timed.value);
            const first = Atomics.waitAsync(ints, 1, 0);
            const second = Atomics.waitAsync(ints, 1, 0);
            const third = Atomics.waitAsync(new Int32Array(ints.buffer, 4), 0, 0);
            console.log('waiting ' + first.async + ' ' + (first.value instanceof Promise));
            console.log('notified ' + Atomics.notify(ints, 1, 2) + ' ' + (await first.value) + ' ' + (await second.value) + ' ' + Atomics.notify(ints, 1) + ' ' + (await third.value) + ' ' + Atomics.notify(ints, 1));
            try { Atomics.waitAsync(new Int32Array(1), 0, 0); } catch (error) { console.log('wait unshared ' + error.name); }
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 4);
    assert_logged(
        &logs,
        &[
            "ops 5,5,8,7,6,14,13,100",
            "compare 100,100,100,2",
            "wrap 0,255,1,257,1,1,true,1,7,0,127",
            "unsigned 4294967295,4042322160,4042322160,4042322175,4042322175,252645120",
            "big 5,5,7,7,1",
            "big from number TypeError",
            "float TypeError",
            "clamped TypeError",
            "range RangeError",
            "negative RangeError",
            "array TypeError",
            "lock free true,true,false,true,true",
            "tag [object Atomics] 0 function",
            "notify none 0 0",
            "notify bytes TypeError",
            "wait unequal false not-equal",
            "wait zero false timed-out",
            "waiting true true",
            "notified 2 ok ok 1 ok 0",
            "wait unshared TypeError",
        ],
    );
}

/// `encodeInto`, a byte order mark, a decoder that is `fatal`, and a text decoded as it
/// streams in.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn text_is_encoded_into_a_buffer_and_decoded_in_pieces() {
    let script = r#"
        async function run() {
            const encoder = new TextEncoder();
            console.log('encoding ' + encoder.encoding + ' ' + Array.from(encoder.encode('é€😀')).join(',') + ' ' + encoder.encode().length + ' ' + Array.from(encoder.encode('a\ud800b')).join(','));
            const into = new Uint8Array(8);
            console.log('into ' + JSON.stringify(encoder.encodeInto('aé€', into)) + ' ' + Array.from(into).join(','));
            console.log('into short ' + JSON.stringify(encoder.encodeInto('aé€😀x', new Uint8Array(7))) + ' ' + JSON.stringify(encoder.encodeInto('😀', new Uint8Array(3))) + ' ' + JSON.stringify(encoder.encodeInto('', new Uint8Array(0))) + ' ' + JSON.stringify(encoder.encodeInto('a😀b', new Uint8Array(5))));
            const offset = new Uint8Array(new ArrayBuffer(8), 2, 3);
            console.log('into view ' + JSON.stringify(encoder.encodeInto('abcdef', offset)) + ' ' + Array.from(new Uint8Array(offset.buffer)).join(','));
            try { encoder.encodeInto('a', new Uint16Array(2)); } catch (error) { console.log('into other ' + error.name); }

            const decoder = new TextDecoder();
            console.log('decoder ' + decoder.encoding + ' ' + decoder.fatal + ' ' + decoder.ignoreBOM + ' ' + new TextDecoder('UTF8').encoding + ' ' + new TextDecoder(' utf-8 ', { fatal: true, ignoreBOM: true }).fatal);
            const bom = new Uint8Array([0xef, 0xbb, 0xbf, 0x68, 0x69]);
            console.log('bom ' + JSON.stringify(decoder.decode(bom)) + ' ' + new TextDecoder('utf-8', { ignoreBOM: true }).decode(bom).length + ' ' + JSON.stringify(decoder.decode(bom)));
            console.log('lossy ' + JSON.stringify(decoder.decode(new Uint8Array([0x61, 0xff, 0x62, 0xe2, 0x82]))) + ' ' + JSON.stringify(decoder.decode()) + ' ' + decoder.decode(new Uint8Array([104, 105]).buffer) + ' ' + decoder.decode(new DataView(new Uint8Array([1, 104, 105]).buffer, 1)));
            const fatal = new TextDecoder('utf-8', { fatal: true });
            for (const [what, bytes] of [['ok', [0xe2, 0x82, 0xac]], ['bad byte', [0xff]], ['cut', [0xe2, 0x82]], ['overlong', [0xc0, 0x80]], ['surrogate', [0xed, 0xa0, 0x80]], ['too high', [0xf4, 0x90, 0x80, 0x80]], ['continuation', [0x80]], ['four', [0xf0, 0x9f, 0x98, 0x80]]]) {
                try { console.log('fatal ' + what + ' ' + fatal.decode(new Uint8Array(bytes)).length); } catch (error) { console.log('fatal ' + what + ' ' + error.name); }
            }
            const streaming = new TextDecoder();
            const euro = [0xe2, 0x82, 0xac];
            const pieces = [streaming.decode(new Uint8Array([0xef, 0xbb]), { stream: true }), streaming.decode(new Uint8Array([0xbf, 0x61, euro[0]]), { stream: true }), streaming.decode(new Uint8Array([euro[1]]), { stream: true }), streaming.decode(new Uint8Array([euro[2], 0xf0, 0x9f]), { stream: true }), streaming.decode(new Uint8Array([0x98, 0x80]), { stream: true }), streaming.decode()];
            console.log('stream ' + JSON.stringify(pieces));
            console.log('stream cut ' + JSON.stringify([streaming.decode(new Uint8Array([0x61, 0xe2]), { stream: true }), streaming.decode(), streaming.decode(new Uint8Array([0x62]))]));
            try { new TextDecoder('no-such-encoding'); } catch (error) { console.log('label ' + error.name); }
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 4);
    assert_logged(
        &logs,
        &[
            "encoding utf-8 195,169,226,130,172,240,159,152,128 0 97,239,191,189,98",
            r#"into {\"read\":3,\"written\":6} 97,195,169,226,130,172,0,0"#,
            r#"into short {\"read\":3,\"written\":6} {\"read\":0,\"written\":0} {\"read\":0,\"written\":0} {\"read\":3,\"written\":5}"#,
            r#"into view {\"read\":3,\"written\":3} 0,0,97,98,99,0,0,0"#,
            "into other TypeError",
            "decoder utf-8 false false utf-8 true",
            r#"bom \"hi\" 3 \"hi\"#,
            r#"lossy \"a�b�\" \"\" hi hi"#,
            "fatal ok 1",
            "fatal bad byte TypeError",
            "fatal cut TypeError",
            "fatal overlong TypeError",
            "fatal surrogate TypeError",
            "fatal too high TypeError",
            "fatal continuation TypeError",
            "fatal four 2",
            r#"stream [\"\",\"a\",\"\",\"€\",\"😀\",\"\"]"#,
            r#"stream cut [\"a\",\"�\",\"b\"]"#,
            "label RangeError",
        ],
    );
}

/// `DOMException`'s codes, `Headers.getSetCookie`, `URL.parse`, `performance.timeOrigin`, and
/// the names a scene finds.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn exception_codes_cookies_and_the_rest() {
    let script = r#"
        async function run() {
            console.log('codes ' + [new DOMException('m', 'AbortError').code, new DOMException('m', 'DataCloneError').code, new DOMException('m', 'Other').code, new DOMException().code, DOMException.ABORT_ERR, DOMException.DATA_CLONE_ERR, DOMException.INDEX_SIZE_ERR, new DOMException().TIMEOUT_ERR, DOMException.VALIDATION_ERR].join(','));
            const error = new DOMException('message', 'NotFoundError');
            console.log('exception ' + error.name + ' ' + error.message + ' ' + (error instanceof Error) + ' ' + new DOMException().name + ' ' + JSON.stringify(new DOMException().message));
            const headers = new Headers([['Set-Cookie', 'a=1'], ['set-cookie', 'b=2'], ['x-other', 'o']]);
            console.log('cookies ' + JSON.stringify(headers.getSetCookie()) + ' ' + headers.get('set-cookie') + ' ' + JSON.stringify([...headers]) + ' ' + JSON.stringify(new Headers().getSetCookie()));
            headers.set('set-cookie', 'c=3');
            console.log('cookie set ' + JSON.stringify(headers.getSetCookie()));
            headers.delete('set-cookie');
            console.log('cookie deleted ' + JSON.stringify(headers.getSetCookie()) + ' ' + JSON.stringify(new Headers(new Headers([['set-cookie', 'x'], ['set-cookie', 'y']])).getSetCookie()));
            console.log('parse ' + URL.parse('/path?q=1', 'https://example.com/base').href + ' ' + URL.parse('not a url') + ' ' + (URL.parse('https://example.com') instanceof URL));
            console.log('performance ' + (typeof performance.timeOrigin) + ' ' + (performance.timeOrigin > 1e12) + ' ' + (typeof performance.now()));
            console.log('globals ' + ['Atomics', 'Blob', 'Event', 'EventTarget', 'FormData', 'ReadableStream', 'structuredClone', 'setImmediate'].map((name) => typeof globalThis[name]).join(','));
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 4);
    assert_logged(
        &logs,
        &[
            "codes 20,25,0,0,20,25,1,23,16",
            r#"exception NotFoundError message true Error \"\"#,
            r#"cookies [\"a=1\",\"b=2\"] a=1, b=2 [[\"set-cookie\",\"a=1\"],[\"set-cookie\",\"b=2\"],[\"x-other\",\"o\"]] []"#,
            r#"cookie set [\"c=3\"]"#,
            r#"cookie deleted [] [\"x\",\"y\"]"#,
            "parse https://example.com/path?q=1 null true",
            "performance number true number",
            "globals object,function,function,function,function,function,function,function",
        ],
    );
}
