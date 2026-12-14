// The web platform a scene's code expects: `fetch` over the explorer's `Http/Fetch`,
// `WebSocket` over its `WebSocket/*`, `Headers`, `Request`, `Response`, `Blob`, `FormData`,
// `ReadableStream`, `Event`, `EventTarget`, `AbortController`, `AbortSignal`, `DOMException`,
// `URL`, `URLSearchParams`, `structuredClone`, `Atomics`, `atob` and `btoa`. Not the WHATWG
// standards: what ordinary scene code uses, kept small. A body's bytes are held whole, and a
// stream over them hands them over in one piece.
//
// Evaluated to a function the prelude calls with the bridge, so the scene reaches only the
// globals it sets. Answers with what the prelude's own modules need.
(function (dcl) {
    const EMPTY = new Uint8Array(0);
    // a lone surrogate is written as U+FFFD
    const utf8 = (text) => dcl.encode(String(text).toWellFormed());
    const fromUtf8 = (bytes) => dcl.decode(bytes);

    function concat(chunks) {
        if (chunks.length === 1) {
            return chunks[0];
        } else if (chunks.length === 0) {
            return EMPTY;
        }
        const all = new Uint8Array(chunks.reduce((length, chunk) => length + chunk.length, 0));
        let at = 0;
        for (const chunk of chunks) {
            all.set(chunk, at);
            at += chunk.length;
        }
        return all;
    }

    // the bytes of a buffer or a view of one, not copied; `null` for anything else
    function bytesOf(value) {
        if (value instanceof ArrayBuffer) {
            return new Uint8Array(value);
        } else if (ArrayBuffer.isView(value)) {
            return new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
        }
        return null;
    }

    // ---- DOMException ----

    // by legacy code, less one
    const DOM_ERRORS = [
        ['INDEX_SIZE_ERR', 'IndexSizeError'],
        ['DOMSTRING_SIZE_ERR'],
        ['HIERARCHY_REQUEST_ERR', 'HierarchyRequestError'],
        ['WRONG_DOCUMENT_ERR', 'WrongDocumentError'],
        ['INVALID_CHARACTER_ERR', 'InvalidCharacterError'],
        ['NO_DATA_ALLOWED_ERR'],
        ['NO_MODIFICATION_ALLOWED_ERR', 'NoModificationAllowedError'],
        ['NOT_FOUND_ERR', 'NotFoundError'],
        ['NOT_SUPPORTED_ERR', 'NotSupportedError'],
        ['INUSE_ATTRIBUTE_ERR', 'InUseAttributeError'],
        ['INVALID_STATE_ERR', 'InvalidStateError'],
        ['SYNTAX_ERR', 'SyntaxError'],
        ['INVALID_MODIFICATION_ERR', 'InvalidModificationError'],
        ['NAMESPACE_ERR', 'NamespaceError'],
        ['INVALID_ACCESS_ERR', 'InvalidAccessError'],
        ['VALIDATION_ERR'],
        ['TYPE_MISMATCH_ERR', 'TypeMismatchError'],
        ['SECURITY_ERR', 'SecurityError'],
        ['NETWORK_ERR', 'NetworkError'],
        ['ABORT_ERR', 'AbortError'],
        ['URL_MISMATCH_ERR', 'URLMismatchError'],
        ['QUOTA_EXCEEDED_ERR', 'QuotaExceededError'],
        ['TIMEOUT_ERR', 'TimeoutError'],
        ['INVALID_NODE_TYPE_ERR', 'InvalidNodeTypeError'],
        ['DATA_CLONE_ERR', 'DataCloneError'],
    ];

    class DOMException extends Error {
        constructor(message = '', name = 'Error') {
            super(String(message));
            this.name = String(name);
        }
        get code() {
            return DOM_ERRORS.findIndex(([, name]) => name === this.name) + 1;
        }
    }
    DOM_ERRORS.forEach(([constant], index) => {
        Object.defineProperty(DOMException, constant, { value: index + 1, enumerable: true });
        Object.defineProperty(DOMException.prototype, constant, { value: index + 1, enumerable: true });
    });

    // ---- Event, EventTarget ----

    // Event -> { type, bubbles, cancelable, composed, timeStamp, target, currentTarget, phase,
    //            stopped, stoppedNow, canceled, passive, dispatching }
    const events = new WeakMap();

    class Event {
        constructor(type, init) {
            if (arguments.length < 1) {
                throw new TypeError("Failed to construct 'Event': 1 argument required, but only 0 present.");
            }
            init = init || {};
            events.set(this, {
                type: String(type),
                bubbles: !!init.bubbles,
                cancelable: !!init.cancelable,
                composed: !!init.composed,
                timeStamp: dcl.now(),
                target: null,
                currentTarget: null,
                phase: 0,
                stopped: false,
                stoppedNow: false,
                canceled: false,
                passive: false,
                dispatching: false,
            });
            Object.defineProperty(this, 'isTrusted', { value: false, enumerable: true });
        }
        get type() {
            return events.get(this).type;
        }
        get bubbles() {
            return events.get(this).bubbles;
        }
        get cancelable() {
            return events.get(this).cancelable;
        }
        get composed() {
            return events.get(this).composed;
        }
        get timeStamp() {
            return events.get(this).timeStamp;
        }
        get target() {
            return events.get(this).target;
        }
        get srcElement() {
            return events.get(this).target;
        }
        get currentTarget() {
            return events.get(this).currentTarget;
        }
        get eventPhase() {
            return events.get(this).phase;
        }
        get defaultPrevented() {
            return events.get(this).canceled;
        }
        get returnValue() {
            return !events.get(this).canceled;
        }
        set returnValue(value) {
            if (!value) {
                this.preventDefault();
            }
        }
        get cancelBubble() {
            return events.get(this).stopped;
        }
        set cancelBubble(value) {
            if (value) {
                events.get(this).stopped = true;
            }
        }
        composedPath() {
            const state = events.get(this);
            return state.currentTarget ? [state.currentTarget] : [];
        }
        preventDefault() {
            const state = events.get(this);
            if (state.cancelable && !state.passive) {
                state.canceled = true;
            }
        }
        stopPropagation() {
            events.get(this).stopped = true;
        }
        stopImmediatePropagation() {
            const state = events.get(this);
            state.stopped = true;
            state.stoppedNow = true;
        }
    }
    for (const [name, value] of Object.entries({ NONE: 0, CAPTURING_PHASE: 1, AT_TARGET: 2, BUBBLING_PHASE: 3 })) {
        Object.defineProperty(Event, name, { value, enumerable: true });
        Object.defineProperty(Event.prototype, name, { value, enumerable: true });
    }

    // an event this file makes, carrying `fields` as a browser's event of that kind would
    const madeEvent = (type, fields) => Object.assign(new Event(type), fields);

    // EventTarget -> its listeners, in the order they were added:
    //                { type, callback, capture, once, passive, handler, removed }
    const listenerLists = new WeakMap();

    function listenersOf(target) {
        const listeners = listenerLists.get(target);
        if (!listeners) {
            throw new TypeError('Illegal invocation');
        }
        return listeners;
    }

    function removeListener(listeners, entry) {
        const at = listeners.indexOf(entry);
        if (at >= 0) {
            entry.removed = true;
            listeners.splice(at, 1);
        }
    }

    // Calls the target's listeners for the event: with no tree, an event is only ever at its
    // target, where the capturing listeners hear it before the others. What a listener throws
    // is reported and stops no other.
    function dispatch(target, event) {
        const listeners = listenersOf(target);
        const state = events.get(event);
        state.dispatching = true;
        state.target = target;
        state.currentTarget = target;
        state.phase = 2;
        for (const capture of [true, false]) {
            for (const entry of [...listeners]) {
                if (state.stoppedNow) {
                    break;
                }
                if (entry.removed || entry.type !== state.type || entry.capture !== capture) {
                    continue;
                }
                if (entry.once) {
                    removeListener(listeners, entry);
                }
                state.passive = entry.passive;
                try {
                    if (typeof entry.callback === 'function') {
                        entry.callback.call(target, event);
                    } else if (entry.callback && typeof entry.callback.handleEvent === 'function') {
                        entry.callback.handleEvent(event);
                    }
                } catch (error) {
                    console.error(error);
                }
                state.passive = false;
            }
        }
        state.dispatching = false;
        state.currentTarget = null;
        state.phase = 0;
        state.stopped = false;
        state.stoppedNow = false;
        return !state.canceled;
    }

    const captures = (options) => (typeof options === 'object' && options !== null ? !!options.capture : !!options);

    // whether a listener is the one a scene added so
    const added = (type, callback, capture) => (known) =>
        !known.handler && known.type === type && known.callback === callback && known.capture === capture;

    class EventTarget {
        constructor() {
            listenerLists.set(this, []);
        }
        addEventListener(type, callback, options) {
            const listeners = listenersOf(this);
            const given = typeof options === 'object' && options !== null ? options : {};
            const signal = given.signal;
            if (signal !== undefined && !(signal instanceof AbortSignal)) {
                throw new TypeError("Failed to execute 'addEventListener' on 'EventTarget': signal is not an AbortSignal");
            }
            if (callback === undefined || callback === null || (signal && signal.aborted)) {
                return;
            }
            type = String(type);
            const capture = captures(options);
            if (listeners.some(added(type, callback, capture))) {
                return;
            }
            const entry = { type, callback, capture, once: !!given.once, passive: !!given.passive, handler: false, removed: false };
            listeners.push(entry);
            if (signal) {
                signals.get(signal).algorithms.push(() => removeListener(listeners, entry));
            }
        }
        removeEventListener(type, callback, options) {
            const listeners = listenersOf(this);
            type = String(type);
            const entry = listeners.find(added(type, callback, captures(options)));
            if (entry) {
                removeListener(listeners, entry);
            }
        }
        dispatchEvent(event) {
            if (!events.has(event)) {
                throw new TypeError("Failed to execute 'dispatchEvent' on 'EventTarget': parameter 1 is not of type 'Event'.");
            }
            if (events.get(event).dispatching) {
                throw new DOMException('The event is already being dispatched.', 'InvalidStateError');
            }
            listenersOf(this);
            return dispatch(this, event);
        }
    }

    // `on<type>` for each type: a listener in the place the handler was first set, as in a browser
    function handlerAttributes(Class, types) {
        for (const type of types) {
            const mine = (target) => listenersOf(target).find((entry) => entry.handler && entry.type === type);
            Object.defineProperty(Class.prototype, `on${type}`, {
                get() {
                    const entry = mine(this);
                    return entry ? entry.callback : null;
                },
                set(value) {
                    const entry = mine(this);
                    if (typeof value !== 'function') {
                        if (entry) {
                            removeListener(listenersOf(this), entry);
                        }
                    } else if (entry) {
                        entry.callback = value;
                    } else {
                        listenersOf(this).push({
                            type,
                            callback: value,
                            capture: false,
                            once: false,
                            passive: false,
                            handler: true,
                            removed: false,
                        });
                    }
                },
                configurable: true,
                enumerable: true,
            });
        }
    }

    // ---- AbortController, AbortSignal ----

    const aborted = () => new DOMException('The signal has been aborted', 'AbortError');

    // AbortSignal -> { aborted, reason, algorithms: what this file does as it aborts }
    const signals = new WeakMap();
    const CONSTRUCT = Symbol('construct');

    function abort(signal, reason) {
        const state = signals.get(signal);
        if (state.aborted) {
            return;
        }
        state.aborted = true;
        state.reason = reason === undefined ? aborted() : reason;
        const algorithms = state.algorithms;
        state.algorithms = [];
        for (const algorithm of algorithms) {
            algorithm();
        }
        dispatch(signal, new Event('abort'));
    }

    class AbortSignal extends EventTarget {
        constructor(key) {
            if (key !== CONSTRUCT) {
                throw new TypeError('Illegal constructor');
            }
            super();
            signals.set(this, { aborted: false, reason: undefined, algorithms: [] });
        }
        get aborted() {
            return signals.get(this).aborted;
        }
        get reason() {
            return signals.get(this).reason;
        }
        throwIfAborted() {
            if (this.aborted) {
                throw this.reason;
            }
        }
        static abort(reason) {
            const signal = new AbortSignal(CONSTRUCT);
            abort(signal, reason);
            return signal;
        }
        // fires on the first tick at or after `ms`, as every timer here does
        static timeout(ms) {
            const signal = new AbortSignal(CONSTRUCT);
            globalThis.setTimeout(() => abort(signal, new DOMException('The signal timed out', 'TimeoutError')), ms);
            return signal;
        }
        // aborted with the first of `sources` to abort, which keep it until then
        static any(sources) {
            sources = [...sources];
            if (sources.some((source) => !(source instanceof AbortSignal))) {
                throw new TypeError("Failed to execute 'any' on 'AbortSignal': a value is not an AbortSignal");
            }
            const signal = new AbortSignal(CONSTRUCT);
            const first = sources.find((source) => source.aborted);
            if (first) {
                abort(signal, first.reason);
            } else {
                for (const source of sources) {
                    signals.get(source).algorithms.push(() => abort(signal, source.reason));
                }
            }
            return signal;
        }
    }
    handlerAttributes(AbortSignal, ['abort']);

    class AbortController {
        #signal = new AbortSignal(CONSTRUCT);
        get signal() {
            return this.#signal;
        }
        abort(reason) {
            abort(this.#signal, reason);
        }
    }

    // ---- ReadableStream ----

    // A stream of chunks with a default reader, `tee` and async iteration. No byte sources or
    // readers that fill a caller's buffer, and nothing to pipe to: a scene has no writable stream.

    // ReadableStream -> { state: 'readable' | 'closed' | 'errored', error, source, pull, cancel,
    //                     controller, queue: { chunk, size }[], queued, mark, size, reader,
    //                     requests: { resolve, reject }[], started, pulling, pullAgain,
    //                     closing, disturbed }
    const streams = new WeakMap();
    // a reader -> { stream (null once released), closed, settleClosed: { resolve, reject } }
    const readers = new WeakMap();

    const released = () => new TypeError('This reader has been released and cannot read from the stream it was on');

    function closedPromise(reader) {
        const state = readers.get(reader);
        state.closed = new Promise((resolve, reject) => (state.settleClosed = { resolve, reject }));
        // a scene that never asks for it is told of no rejection
        state.closed.catch(() => {});
    }

    function closeStream(state) {
        state.state = 'closed';
        const requests = state.requests;
        state.requests = [];
        for (const request of requests) {
            request.resolve({ value: undefined, done: true });
        }
        if (state.reader) {
            readers.get(state.reader).settleClosed.resolve();
        }
    }

    function errorStream(state, error) {
        if (state.state !== 'readable') {
            return;
        }
        state.state = 'errored';
        state.error = error;
        state.queue = [];
        state.queued = 0;
        const requests = state.requests;
        state.requests = [];
        for (const request of requests) {
            request.reject(error);
        }
        if (state.reader) {
            readers.get(state.reader).settleClosed.reject(error);
        }
    }

    function pullIfNeeded(state) {
        const wanted =
            state.state === 'readable' &&
            !state.closing &&
            state.started &&
            (state.requests.length > 0 || state.mark - state.queued > 0);
        if (!wanted) {
            return;
        }
        if (state.pulling) {
            state.pullAgain = true;
            return;
        }
        state.pulling = true;
        let pulled;
        try {
            pulled = Promise.resolve(state.pull ? state.pull.call(state.source, state.controller) : undefined);
        } catch (error) {
            pulled = Promise.reject(error);
        }
        pulled.then(
            () => {
                state.pulling = false;
                if (state.pullAgain) {
                    state.pullAgain = false;
                    pullIfNeeded(state);
                }
            },
            (error) => errorStream(state, error)
        );
    }

    function cancelStream(state, reason) {
        state.disturbed = true;
        if (state.state === 'closed') {
            return Promise.resolve();
        } else if (state.state === 'errored') {
            return Promise.reject(state.error);
        }
        state.queue = [];
        state.queued = 0;
        closeStream(state);
        try {
            return Promise.resolve(state.cancel ? state.cancel.call(state.source, reason) : undefined).then(() => undefined);
        } catch (error) {
            return Promise.reject(error);
        }
    }

    // the next chunk, or the stream's end, for a reader that holds the stream
    function readStream(state) {
        state.disturbed = true;
        if (state.state === 'errored') {
            return Promise.reject(state.error);
        } else if (state.queue.length > 0) {
            const { chunk, size } = state.queue.shift();
            state.queued -= size;
            if (state.closing && state.queue.length === 0) {
                closeStream(state);
            } else {
                pullIfNeeded(state);
            }
            return Promise.resolve({ value: chunk, done: false });
        } else if (state.state === 'closed') {
            return Promise.resolve({ value: undefined, done: true });
        }
        return new Promise((resolve, reject) => {
            state.requests.push({ resolve, reject });
            pullIfNeeded(state);
        });
    }

    class ReadableStreamDefaultController {
        #state;
        constructor(key, state) {
            if (key !== CONSTRUCT) {
                throw new TypeError('Illegal constructor');
            }
            this.#state = state;
        }
        get desiredSize() {
            const state = this.#state;
            return state.state === 'errored' ? null : state.state === 'closed' ? 0 : state.mark - state.queued;
        }
        enqueue(chunk) {
            const state = this.#state;
            if (state.closing || state.state !== 'readable') {
                throw new TypeError('The stream is closed or errored and cannot be enqueued to');
            }
            if (state.requests.length > 0) {
                state.requests.shift().resolve({ value: chunk, done: false });
            } else {
                let size = 1;
                if (state.size) {
                    try {
                        size = Number(state.size.call(undefined, chunk));
                        if (!(size >= 0) || size === Infinity) {
                            throw new RangeError("A queuing strategy's size must answer with a finite number that is not negative");
                        }
                    } catch (error) {
                        errorStream(state, error);
                        throw error;
                    }
                }
                state.queue.push({ chunk, size });
                state.queued += size;
            }
            pullIfNeeded(state);
        }
        close() {
            const state = this.#state;
            if (state.closing || state.state !== 'readable') {
                throw new TypeError('The stream is already closed or errored and cannot be closed');
            }
            state.closing = true;
            if (state.queue.length === 0) {
                closeStream(state);
            }
        }
        error(error) {
            errorStream(this.#state, error);
        }
    }

    class ReadableStreamDefaultReader {
        constructor(stream) {
            const state = streams.get(stream);
            if (!state) {
                throw new TypeError('ReadableStreamDefaultReader constructor argument is not a readable stream');
            } else if (state.reader) {
                throw new TypeError('The stream is already locked to a reader');
            }
            readers.set(this, { stream: state });
            state.reader = this;
            closedPromise(this);
            if (state.state === 'closed') {
                readers.get(this).settleClosed.resolve();
            } else if (state.state === 'errored') {
                readers.get(this).settleClosed.reject(state.error);
            }
        }
        get closed() {
            return readers.get(this).closed;
        }
        read() {
            const state = readers.get(this).stream;
            return state ? readStream(state) : Promise.reject(released());
        }
        cancel(reason) {
            const state = readers.get(this).stream;
            return state ? cancelStream(state, reason) : Promise.reject(released());
        }
        releaseLock() {
            const mine = readers.get(this);
            const state = mine.stream;
            if (!state) {
                return;
            }
            const requests = state.requests;
            state.requests = [];
            for (const request of requests) {
                request.reject(released());
            }
            if (state.state === 'readable') {
                mine.settleClosed.reject(released());
            } else {
                closedPromise(this);
                mine.settleClosed.reject(released());
            }
            state.reader = null;
            mine.stream = null;
        }
    }

    function highWaterMark(strategy) {
        const mark = strategy.highWaterMark === undefined ? 1 : Number(strategy.highWaterMark);
        if (!(mark >= 0)) {
            throw new RangeError('Invalid highWaterMark');
        }
        return mark;
    }

    class ReadableStream {
        constructor(source = {}, strategy = {}) {
            source = source === null ? {} : source;
            strategy = strategy || {};
            if (source.type !== undefined) {
                throw new TypeError('ReadableStream: a source with a type is not supported');
            }
            for (const name of ['start', 'pull', 'cancel']) {
                if (source[name] !== undefined && typeof source[name] !== 'function') {
                    throw new TypeError(`ReadableStream: ${name} is not a function`);
                }
            }
            const state = {
                state: 'readable',
                error: undefined,
                source,
                pull: source.pull,
                cancel: source.cancel,
                controller: null,
                queue: [],
                queued: 0,
                mark: highWaterMark(strategy),
                size: strategy.size,
                reader: null,
                requests: [],
                started: false,
                pulling: false,
                pullAgain: false,
                closing: false,
                disturbed: false,
            };
            state.controller = new ReadableStreamDefaultController(CONSTRUCT, state);
            streams.set(this, state);
            Promise.resolve(source.start ? source.start(state.controller) : undefined).then(
                () => {
                    state.started = true;
                    pullIfNeeded(state);
                },
                (error) => errorStream(state, error)
            );
        }
        get locked() {
            return streams.get(this).reader !== null;
        }
        cancel(reason) {
            const state = streams.get(this);
            return state.reader
                ? Promise.reject(new TypeError('Cannot cancel a stream that already has a reader'))
                : cancelStream(state, reason);
        }
        getReader(options) {
            if (options && options.mode !== undefined) {
                throw new TypeError('ReadableStream: a reader with a mode is not supported');
            }
            return new ReadableStreamDefaultReader(this);
        }
        // Two streams of this one's chunks, each given the same chunk and not a copy of it.
        tee() {
            const reader = this.getReader();
            const branches = [];
            const canceled = [false, false];
            const reasons = [];
            let reading = false;
            let again = false;
            let settleCancel;
            const bothCanceled = new Promise((resolve) => (settleCancel = resolve));
            const each = (then) =>
                branches.forEach((controller, index) => {
                    if (!canceled[index]) {
                        then(controller);
                    }
                });
            const pull = () => {
                if (reading) {
                    again = true;
                    return;
                }
                reading = true;
                reader.read().then(
                    ({ value, done }) => {
                        reading = false;
                        if (done) {
                            each((controller) => controller.close());
                            settleCancel();
                            return;
                        }
                        each((controller) => controller.enqueue(value));
                        if (again) {
                            again = false;
                            pull();
                        }
                    },
                    (error) => {
                        each((controller) => controller.error(error));
                        settleCancel();
                    }
                );
            };
            const branch = (index) =>
                new ReadableStream({
                    start(controller) {
                        branches[index] = controller;
                    },
                    pull,
                    cancel(reason) {
                        canceled[index] = true;
                        reasons[index] = reason;
                        if (canceled[1 - index]) {
                            settleCancel(reader.cancel(reasons));
                        }
                        return bothCanceled;
                    },
                });
            return [branch(0), branch(1)];
        }
        values(options) {
            const reader = this.getReader();
            const keep = !!(options && options.preventCancel);
            return {
                next() {
                    return reader.read().then(
                        (result) => {
                            if (result.done) {
                                reader.releaseLock();
                            }
                            return result;
                        },
                        (error) => {
                            reader.releaseLock();
                            throw error;
                        }
                    );
                },
                return(value) {
                    const done = keep ? Promise.resolve() : reader.cancel(value);
                    reader.releaseLock();
                    return done.then(() => ({ value, done: true }));
                },
                [Symbol.asyncIterator]() {
                    return this;
                },
            };
        }
        [Symbol.asyncIterator](options) {
            return this.values(options);
        }
        static from(iterable) {
            const async = iterable !== null && iterable !== undefined && iterable[Symbol.asyncIterator];
            const sync = iterable !== null && iterable !== undefined && iterable[Symbol.iterator];
            if (typeof async !== 'function' && typeof sync !== 'function') {
                throw new TypeError("Failed to execute 'from' on 'ReadableStream': the value is not iterable");
            }
            const iterator = (typeof async === 'function' ? async : sync).call(iterable);
            return new ReadableStream(
                {
                    async pull(controller) {
                        const result = await iterator.next();
                        if (result.done) {
                            controller.close();
                        } else {
                            controller.enqueue(await result.value);
                        }
                    },
                    async cancel(reason) {
                        if (typeof iterator.return === 'function') {
                            await iterator.return(reason);
                        }
                    },
                },
                { highWaterMark: 0 }
            );
        }
    }

    // a stream that hands over `bytes` in one piece: a copy, made as it is asked for
    const streamOf = (bytes) =>
        new ReadableStream(
            {
                pull(controller) {
                    if (bytes.length > 0) {
                        controller.enqueue(bytes.slice());
                    }
                    controller.close();
                },
            },
            { highWaterMark: 0 }
        );

    // every chunk of a stream of bytes, which nothing else is reading
    async function drain(stream) {
        const state = streams.get(stream);
        if (state.reader || state.disturbed) {
            throw new TypeError('Body already consumed');
        }
        const reader = new ReadableStreamDefaultReader(stream);
        const chunks = [];
        for (;;) {
            const { value, done } = await reader.read();
            if (done) {
                // never a chunk itself, which is the scene's to change
                return chunks.length === 1 ? chunks[0].slice() : concat(chunks);
            }
            if (!(value instanceof Uint8Array)) {
                throw new TypeError('A body stream chunk is not a Uint8Array');
            }
            chunks.push(value);
        }
    }

    // ---- Blob, FormData ----

    // Blob -> { bytes, type }: the bytes are never changed, so a slice or a copy shares them
    const blobs = new WeakMap();

    const blobType = (type) => {
        type = type === undefined ? '' : String(type);
        return /[^\x20-\x7e]/.test(type) ? '' : type.toLowerCase();
    };

    function makeBlob(bytes, type, file) {
        const blob = Object.create(file ? File.prototype : Blob.prototype);
        blobs.set(blob, { bytes, type });
        if (file) {
            Object.defineProperties(blob, {
                name: { value: file.name, enumerable: true },
                lastModified: { value: file.lastModified, enumerable: true },
                webkitRelativePath: { value: '', enumerable: true },
            });
        }
        return blob;
    }

    class Blob {
        constructor(parts = [], options) {
            if (parts === null || typeof parts !== 'object' || typeof parts[Symbol.iterator] !== 'function') {
                throw new TypeError("Failed to construct 'Blob': The provided value cannot be converted to a sequence.");
            }
            options = options || {};
            if (options.endings !== undefined && options.endings !== 'transparent' && options.endings !== 'native') {
                throw new TypeError(`Failed to construct 'Blob': '${options.endings}' is not a valid value for endings`);
            }
            const chunks = [];
            for (const part of parts) {
                const held = blobs.get(part);
                const bytes = held ? held.bytes : bytesOf(part);
                if (bytes) {
                    chunks.push(held ? bytes : bytes.slice());
                } else {
                    const text = String(part);
                    chunks.push(utf8(options.endings === 'native' ? text.replace(/\r\n?/g, '\n') : text));
                }
            }
            blobs.set(this, { bytes: chunks.length === 0 ? EMPTY : concat(chunks), type: blobType(options.type) });
        }
        get size() {
            return blobs.get(this).bytes.length;
        }
        get type() {
            return blobs.get(this).type;
        }
        slice(start, end, type) {
            const at = (index) => (index === undefined ? undefined : Number(index) || 0);
            return makeBlob(blobs.get(this).bytes.subarray(at(start), at(end)), blobType(type));
        }
        async arrayBuffer() {
            return blobs.get(this).bytes.slice().buffer;
        }
        async bytes() {
            return blobs.get(this).bytes.slice();
        }
        async text() {
            return fromUtf8(blobs.get(this).bytes);
        }
        stream() {
            return streamOf(blobs.get(this).bytes);
        }
    }

    // What a form holds a blob as. A scene is given no `File` global, as on the web, where it
    // meets one all the same.
    class File extends Blob {
        constructor(parts, name, options) {
            if (arguments.length < 2) {
                throw new TypeError("Failed to construct 'File': 2 arguments required.");
            }
            super(parts, options);
            const modified = options && options.lastModified !== undefined ? Number(options.lastModified) : Date.now();
            Object.defineProperties(this, {
                name: { value: String(name), enumerable: true },
                lastModified: { value: modified, enumerable: true },
                webkitRelativePath: { value: '', enumerable: true },
            });
        }
    }

    // FormData -> its [name, value] list, a value a string or a File
    const forms = new WeakMap();

    function formEntry(name, value, filename) {
        const held = blobs.get(value);
        if (!held) {
            if (filename !== undefined) {
                throw new TypeError("Failed to execute 'append' on 'FormData': parameter 2 is not of type 'Blob'.");
            }
            return [String(name).toWellFormed(), String(value).toWellFormed()];
        }
        if (value instanceof File && filename === undefined) {
            return [String(name).toWellFormed(), value];
        }
        const file = {
            name: filename !== undefined ? String(filename) : value instanceof File ? value.name : 'blob',
            lastModified: value instanceof File ? value.lastModified : Date.now(),
        };
        return [String(name).toWellFormed(), makeBlob(held.bytes, held.type, file)];
    }

    class FormData {
        constructor(form) {
            if (form !== undefined) {
                throw new TypeError("Failed to construct 'FormData': parameter 1 is not of type 'HTMLFormElement'.");
            }
            forms.set(this, []);
        }
        append(name, value, filename) {
            forms.get(this).push(formEntry(name, value, filename));
        }
        set(name, value, filename) {
            const entry = formEntry(name, value, filename);
            const list = forms.get(this);
            const at = list.findIndex(([known]) => known === entry[0]);
            if (at < 0) {
                list.push(entry);
            } else {
                list[at] = entry;
                forms.set(
                    this,
                    list.filter(([known], index) => index <= at || known !== entry[0])
                );
            }
        }
        delete(name) {
            name = String(name).toWellFormed();
            forms.set(
                this,
                forms.get(this).filter(([known]) => known !== name)
            );
        }
        get(name) {
            name = String(name).toWellFormed();
            const entry = forms.get(this).find(([known]) => known === name);
            return entry ? entry[1] : null;
        }
        getAll(name) {
            name = String(name).toWellFormed();
            return forms
                .get(this)
                .filter(([known]) => known === name)
                .map(([, value]) => value);
        }
        has(name) {
            name = String(name).toWellFormed();
            return forms.get(this).some(([known]) => known === name);
        }
        forEach(callback, thisArg) {
            for (const [name, value] of this.entries()) {
                callback.call(thisArg, value, name, this);
            }
        }
        *entries() {
            // what is appended as this goes is reached
            for (let at = 0; at < forms.get(this).length; at += 1) {
                yield [...forms.get(this)[at]];
            }
        }
        *keys() {
            for (const [name] of this.entries()) yield name;
        }
        *values() {
            for (const [, value] of this.entries()) yield value;
        }
        [Symbol.iterator]() {
            return this.entries();
        }
    }

    const latin1 = (bytes) => {
        let text = '';
        for (let at = 0; at < bytes.length; at += 8192) {
            text += String.fromCharCode.apply(null, bytes.subarray(at, at + 8192));
        }
        return text;
    };

    // a form as `multipart/form-data`: its bytes and the content type that names its boundary
    function multipart(form) {
        const boundary = '----FormBoundary' + Array.from({ length: 16 }, () => Math.floor(Math.random() * 36).toString(36)).join('');
        const quoted = (text) => text.replace(/\n/g, '%0A').replace(/\r/g, '%0D').replace(/"/g, '%22');
        const chunks = [];
        for (const [name, value] of forms.get(form)) {
            let head = `--${boundary}\r\nContent-Disposition: form-data; name="${quoted(name.replace(/\r\n?|\n/g, '\r\n'))}"`;
            if (typeof value === 'string') {
                chunks.push(utf8(`${head}\r\n\r\n${value.replace(/\r\n?|\n/g, '\r\n')}\r\n`));
            } else {
                head += `; filename="${quoted(value.name)}"\r\nContent-Type: ${value.type || 'application/octet-stream'}\r\n\r\n`;
                chunks.push(utf8(head), blobs.get(value).bytes, utf8('\r\n'));
            }
        }
        chunks.push(utf8(`--${boundary}--\r\n`));
        return { bytes: concat(chunks), type: `multipart/form-data; boundary=${boundary}` };
    }

    // The form a body of `type` is: URL-encoded pairs, or `multipart/form-data` parts.
    function parseForm(bytes, type) {
        const form = new FormData();
        const list = forms.get(form);
        const essence = (type || '').split(';')[0].trim().toLowerCase();
        if (essence === 'application/x-www-form-urlencoded') {
            list.push(...parseQuery(fromUtf8(bytes)));
            return form;
        }
        const boundary = /;\s*boundary=(?:"([^"]+)"|([^;]+))/i.exec(type || '');
        if (essence !== 'multipart/form-data' || !boundary) {
            throw new TypeError('The body is not a form');
        }
        // one character for each byte, so that a place in the text is a place in the bytes
        const text = latin1(bytes);
        const mark = '--' + (boundary[1] || boundary[2]);
        const unquoted = (value) =>
            fromUtf8(Uint8Array.from(value, (character) => character.charCodeAt(0)))
                .replace(/%0A/g, '\n')
                .replace(/%0D/g, '\r')
                .replace(/%22/g, '"');
        let at = text.indexOf(mark);
        while (at >= 0 && text.slice(at + mark.length, at + mark.length + 2) !== '--') {
            const headEnd = text.indexOf('\r\n\r\n', at);
            const next = text.indexOf('\r\n' + mark, headEnd);
            if (headEnd < 0 || next < 0) {
                throw new TypeError('The form in the body is cut short');
            }
            const head = text.slice(at + mark.length, headEnd);
            const name = /content-disposition:[^\r\n]*?[; ]name="([^"]*)"/i.exec(head);
            if (!name) {
                throw new TypeError('A part of the form in the body has no name');
            }
            const filename = /content-disposition:[^\r\n]*?[; ]filename="([^"]*)"/i.exec(head);
            const part = bytes.subarray(headEnd + 4, next);
            if (filename) {
                const partType = /content-type:[ \t]*([^\r\n]*)/i.exec(head);
                const file = { name: unquoted(filename[1]), lastModified: Date.now() };
                list.push([unquoted(name[1]), makeBlob(part.slice(), blobType(partType ? partType[1].trim() : 'text/plain'), file)]);
            } else {
                list.push([unquoted(name[1]), fromUtf8(part)]);
            }
            at = next + 2;
        }
        if (at < 0) {
            throw new TypeError('The form in the body is cut short');
        }
        return form;
    }

    // ---- Headers ----

    const TOKEN = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;

    function headerName(name) {
        name = String(name);
        if (!TOKEN.test(name)) {
            throw new TypeError(`Invalid header name: "${name}"`);
        }
        return name.toLowerCase();
    }

    function headerValue(value) {
        value = String(value).replace(/^[\t\n\r ]+|[\t\n\r ]+$/g, '');
        if (/[\0\r\n]/.test(value)) {
            throw new TypeError(`Invalid header value: "${value}"`);
        }
        return value;
    }

    // Headers -> Map of lowercase name to its values, joined
    const headerMaps = new WeakMap();
    // Headers -> its `set-cookie` values, which are also told apart
    const cookieLists = new WeakMap();

    class Headers {
        constructor(init) {
            headerMaps.set(this, new Map());
            cookieLists.set(this, []);
            if (init === undefined || init === null) {
                return;
            }
            if (typeof init !== 'object' && typeof init !== 'function') {
                throw new TypeError('Headers: init must be an object');
            }
            if (typeof init[Symbol.iterator] === 'function') {
                for (const pair of init) {
                    const entry = [...pair];
                    if (entry.length !== 2) {
                        throw new TypeError('Headers: each header must be a name and a value');
                    }
                    this.append(entry[0], entry[1]);
                }
            } else {
                for (const name of Object.keys(init)) {
                    this.append(name, init[name]);
                }
            }
        }
        append(name, value) {
            const map = headerMaps.get(this);
            const key = headerName(name);
            value = headerValue(value);
            map.set(key, map.has(key) ? `${map.get(key)}, ${value}` : value);
            if (key === 'set-cookie') {
                cookieLists.get(this).push(value);
            }
        }
        set(name, value) {
            const key = headerName(name);
            value = headerValue(value);
            headerMaps.get(this).set(key, value);
            if (key === 'set-cookie') {
                cookieLists.set(this, [value]);
            }
        }
        delete(name) {
            const key = headerName(name);
            headerMaps.get(this).delete(key);
            if (key === 'set-cookie') {
                cookieLists.set(this, []);
            }
        }
        getSetCookie() {
            return [...cookieLists.get(this)];
        }
        get(name) {
            const value = headerMaps.get(this).get(headerName(name));
            return value === undefined ? null : value;
        }
        has(name) {
            return headerMaps.get(this).has(headerName(name));
        }
        forEach(callback, thisArg) {
            for (const [name, value] of this.entries()) {
                callback.call(thisArg, value, name, this);
            }
        }
        *entries() {
            for (const [name, value] of [...headerMaps.get(this)].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))) {
                if (name === 'set-cookie') {
                    for (const cookie of cookieLists.get(this)) yield [name, cookie];
                } else {
                    yield [name, value];
                }
            }
        }
        *keys() {
            for (const [name] of this.entries()) yield name;
        }
        *values() {
            for (const [, value] of this.entries()) yield value;
        }
        [Symbol.iterator]() {
            return this.entries();
        }
    }

    // ---- bodies, Request, Response ----

    // a Request or Response -> { bytes: what it holds whole (`null` for none, and for a
    //                            scene's stream), stream: a scene's, or the one `body` made
    //                            over the bytes, used }
    const bodies = new WeakMap();

    // The bytes a body is, or the stream they will come from, and the content type it implies.
    function extractBody(body) {
        if (body === undefined || body === null) {
            return { bytes: null, stream: null, type: null };
        }
        const blob = blobs.get(body);
        const state = streams.get(body);
        const bytes = bytesOf(body);
        if (blob) {
            return { bytes: blob.bytes, stream: null, type: blob.type || null };
        } else if (forms.has(body)) {
            return { ...multipart(body), stream: null };
        } else if (state) {
            if (state.reader || state.disturbed) {
                throw new TypeError('Response body object should not be disturbed or locked');
            }
            return { bytes: null, stream: body, type: null };
        } else if (body instanceof URLSearchParams) {
            return { bytes: utf8(body.toString()), stream: null, type: 'application/x-www-form-urlencoded;charset=UTF-8' };
        } else if (bytes) {
            return { bytes: bytes.slice(), stream: null, type: null };
        }
        return { bytes: utf8(body), stream: null, type: 'text/plain;charset=UTF-8' };
    }

    const bodyUsed = (body) => body.used || (body.stream !== null && streams.get(body.stream).disturbed);

    // The body's bytes, which are not to be changed: at once where they are held and no stream
    // was asked for, and in time from a stream.
    function consume(owner) {
        const body = bodies.get(owner);
        if (bodyUsed(body) || (body.stream !== null && streams.get(body.stream).reader)) {
            throw new TypeError('Body already consumed');
        }
        if (body.stream !== null) {
            return drain(body.stream);
        } else if (body.bytes === null) {
            return EMPTY;
        }
        body.used = true;
        return body.bytes;
    }

    // a second body of the same bytes: a scene's stream becomes two
    function copyBody(owner) {
        const body = bodies.get(owner);
        if (bodyUsed(body) || (body.stream !== null && streams.get(body.stream).reader)) {
            throw new TypeError('Body already consumed');
        }
        if (body.bytes === null && body.stream !== null) {
            const [mine, copy] = body.stream.tee();
            body.stream = mine;
            return { bytes: null, stream: copy, used: false };
        }
        return { bytes: body.bytes, stream: null, used: false };
    }

    // what `then` makes of the body's bytes, with no turn taken where they are held
    function read(owner, then) {
        const bytes = consume(owner);
        return bytes instanceof Promise ? bytes.then(then) : then(bytes);
    }

    const bodyMethods = {
        get body() {
            const body = bodies.get(this);
            if (body.stream === null && body.bytes !== null) {
                body.stream = streamOf(body.used ? EMPTY : body.bytes);
                if (body.used) {
                    // as the stream is left by what read the body: disturbed, and held
                    streams.get(body.stream).disturbed = true;
                    new ReadableStreamDefaultReader(body.stream);
                }
            }
            return body.stream;
        },
        get bodyUsed() {
            return bodyUsed(bodies.get(this));
        },
        async arrayBuffer() {
            return read(this, (bytes) => bytes.slice().buffer);
        },
        async bytes() {
            return read(this, (bytes) => bytes.slice());
        },
        async text() {
            return read(this, fromUtf8);
        },
        async json() {
            return read(this, (bytes) => JSON.parse(fromUtf8(bytes)));
        },
        async blob() {
            return read(this, (bytes) => makeBlob(bytes, blobType(this.headers.get('content-type') || '')));
        },
        async formData() {
            return read(this, (bytes) => parseForm(bytes, this.headers.get('content-type')));
        },
    };

    function method(value) {
        value = String(value);
        if (!TOKEN.test(value)) {
            throw new TypeError('Method is not valid.');
        }
        // every method, as the native engine's fetch does
        const upper = value.toUpperCase();
        if (upper === 'CONNECT' || upper === 'TRACE' || upper === 'TRACK') {
            throw new TypeError('Method is forbidden.');
        }
        return upper;
    }

    const REDIRECT = { follow: 0, error: 1, manual: 2 };

    // What a request says of itself and the explorer's fetch does not act on: as given, or a
    // browser's default.
    const REQUEST_SAYS = {
        mode: 'cors',
        credentials: 'same-origin',
        cache: 'default',
        referrer: 'about:client',
        referrerPolicy: '',
        integrity: '',
        keepalive: false,
    };

    class Request {
        constructor(input, init = {}) {
            init = init || {};
            const source = input instanceof Request ? input : null;
            const url = source ? source.url : new URL(String(input)).href;
            const verb = init.method !== undefined ? method(init.method) : source ? source.method : 'GET';
            const headers = new Headers(init.headers !== undefined ? init.headers : source ? source.headers : undefined);
            let body = { bytes: null, stream: null, used: false };
            if (init.body !== undefined && init.body !== null) {
                const extracted = extractBody(init.body);
                body = { bytes: extracted.bytes, stream: extracted.stream, used: false };
                if (extracted.type && !headers.has('content-type')) {
                    headers.set('content-type', extracted.type);
                }
            } else if (source && init.body === undefined) {
                body = copyBody(source);
            }
            if ((body.bytes !== null || body.stream !== null) && (verb === 'GET' || verb === 'HEAD')) {
                throw new TypeError('Request with GET/HEAD method cannot have body.');
            }
            const redirect = init.redirect !== undefined ? String(init.redirect) : source ? source.redirect : 'follow';
            if (!(redirect in REDIRECT)) {
                throw new TypeError(`Invalid redirect mode: ${redirect}`);
            }
            let signal = init.signal !== undefined ? init.signal : source ? source.signal : null;
            if (signal === null) {
                signal = new AbortSignal(CONSTRUCT);
            } else if (!(signal instanceof AbortSignal)) {
                throw new TypeError('signal is not an AbortSignal');
            }
            Object.defineProperties(this, {
                url: { value: url, enumerable: true },
                method: { value: verb, enumerable: true },
                headers: { value: headers, enumerable: true },
                redirect: { value: redirect, enumerable: true },
                signal: { value: signal, enumerable: true },
                destination: { value: '', enumerable: true },
                duplex: { value: 'half', enumerable: true },
            });
            for (const [name, usual] of Object.entries(REQUEST_SAYS)) {
                const value = init[name] !== undefined ? init[name] : source ? source[name] : usual;
                Object.defineProperty(this, name, { value: typeof usual === 'boolean' ? !!value : String(value), enumerable: true });
            }
            bodies.set(this, body);
        }
        clone() {
            return new Request(this);
        }
    }
    Object.defineProperties(Request.prototype, Object.getOwnPropertyDescriptors(bodyMethods));

    const NULL_BODY = [101, 103, 204, 205, 304];

    // a response with these fields, unchecked: the host's, or one this file makes
    function makeResponse(fields, bytes, stream = null) {
        const response = Object.create(Response.prototype);
        Object.defineProperties(response, {
            status: { value: fields.status, enumerable: true },
            statusText: { value: fields.statusText, enumerable: true },
            headers: { value: fields.headers, enumerable: true },
            url: { value: fields.url, enumerable: true },
            redirected: { value: fields.redirected, enumerable: true },
            type: { value: fields.type, enumerable: true },
        });
        bodies.set(response, { bytes, stream, used: false });
        return response;
    }

    class Response {
        constructor(body = null, init = {}) {
            init = init || {};
            const status = init.status === undefined ? 200 : Number(init.status);
            if (!Number.isInteger(status) || status < 200 || status > 599) {
                throw new RangeError(`The status provided (${init.status}) is outside the range [200, 599].`);
            }
            const headers = new Headers(init.headers);
            const extracted = extractBody(body);
            if ((extracted.bytes !== null || extracted.stream !== null) && NULL_BODY.includes(status)) {
                throw new TypeError('Response with null body status cannot have body');
            }
            if (extracted.type && !headers.has('content-type')) {
                headers.set('content-type', extracted.type);
            }
            return makeResponse(
                {
                    status,
                    statusText: init.statusText === undefined ? '' : String(init.statusText),
                    headers,
                    url: '',
                    redirected: false,
                    type: 'default',
                },
                extracted.bytes,
                extracted.stream
            );
        }
        get ok() {
            return this.status >= 200 && this.status <= 299;
        }
        clone() {
            const copy = copyBody(this);
            return makeResponse({ ...this, headers: new Headers(this.headers) }, copy.bytes, copy.stream);
        }
        static json(data, init = {}) {
            const headers = new Headers(init && init.headers);
            if (!headers.has('content-type')) {
                headers.set('content-type', 'application/json');
            }
            return new Response(JSON.stringify(data), { ...init, headers });
        }
        static error() {
            return makeResponse({ status: 0, statusText: '', headers: new Headers(), url: '', redirected: false, type: 'error' }, null);
        }
        static redirect(url, status = 302) {
            if (![301, 302, 303, 307, 308].includes(status)) {
                throw new RangeError('Invalid status code');
            }
            const headers = new Headers({ location: new URL(String(url)).href });
            return makeResponse({ status, statusText: '', headers, url: '', redirected: false, type: 'default' }, null);
        }
    }
    Object.defineProperties(Response.prototype, Object.getOwnPropertyDescriptors(bodyMethods));

    // ---- fetch ----

    // Rejects as the request is refused or fails, or as its signal aborts: the explorer's
    // request goes on, and its answer is dropped. A body that is a scene's stream is read to
    // its end before the request is made.
    function fetch(input, init) {
        return new Promise((resolve, reject) => {
            const request = new Request(input, init);
            const signal = request.signal;
            if (signal.aborted) {
                reject(signal.reason);
                return;
            }
            let settled = false;
            const onAbort = () => {
                if (!settled) {
                    settled = true;
                    reject(signal.reason);
                }
            };
            const algorithms = signals.get(signal).algorithms;
            algorithms.push(onAbort);
            const settle = (then) => (value) => {
                if (!settled) {
                    settled = true;
                    const at = algorithms.indexOf(onAbort);
                    if (at >= 0) {
                        algorithms.splice(at, 1);
                    }
                    then(value);
                }
            };
            const send = (bytes) =>
                dcl
                    .callMethod(
                        'Http/Fetch',
                        {
                            method: request.method,
                            url: request.url,
                            headers: [...request.headers].map(([name, value]) => ({ name, value })),
                            body: bytes === null ? undefined : bytes,
                            redirect: REDIRECT[request.redirect],
                        },
                        false
                    )
                    .then(
                        settle((reply) => {
                            const headers = new Headers();
                            for (const { name, value } of reply.headers) {
                                headers.append(name, value);
                            }
                            resolve(
                                makeResponse(
                                    {
                                        status: reply.status,
                                        statusText: reply.statusText,
                                        headers,
                                        url: reply.url,
                                        redirected: reply.url !== request.url,
                                        type: 'basic',
                                    },
                                    reply.body
                                )
                            );
                        }),
                        settle(reject)
                    );
            const body = bodies.get(request);
            if (body.stream !== null) {
                drain(body.stream).then((bytes) => settled || send(bytes), settle(reject));
            } else {
                send(body.bytes);
            }
        });
    }

    // ---- WebSocket ----

    // What V8's `WebSocket` on the native explorer does, over a socket the explorer opens and
    // names by the handle of the `WebSocket/Open` call. As there, a binary message is an
    // `ArrayBuffer` whatever `binaryType` says, and `bufferedAmount` is always 0.
    // An open socket is kept by its call, as V8 keeps one by its pending read: a scene that drops
    // its socket unclosed still hears it, and the explorer lets it go at the scene's end.

    const CONNECTING = 0;
    const OPEN = 1;
    const CLOSING = 2;
    const CLOSED = 3;

    // WebSocket -> { url, readyState, protocol, extensions, binaryType, handle }
    const sockets = new WeakMap();

    // a socket that will not open, or has failed: an error, then its close
    function fail(socket, message) {
        sockets.get(socket).readyState = CLOSED;
        dispatch(socket, madeEvent('error', { message, error: new DOMException(message, 'NetworkError') }));
        dispatch(socket, madeEvent('close', { code: 1006, reason: '', wasClean: false }));
    }

    const arrayBuffer = (bytes) =>
        bytes.byteOffset === 0 && bytes.byteLength === bytes.buffer.byteLength ? bytes.buffer : bytes.slice().buffer;

    // what arrives on the socket's handle
    function heard(socket, kind, value) {
        const state = sockets.get(socket);
        if (kind === 'error') {
            fail(socket, value);
        } else if (kind !== 'item') {
            return;
        } else if (value.open) {
            state.readyState = OPEN;
            state.protocol = value.open.protocol;
            state.extensions = value.open.extensions;
            dispatch(socket, madeEvent('open', {}));
        } else if (value.text !== undefined) {
            dispatch(socket, madeEvent('message', { data: value.text, origin: state.url }));
        } else if (value.binary !== undefined) {
            dispatch(socket, madeEvent('message', { data: arrayBuffer(value.binary), origin: state.url }));
        } else if (value.error !== undefined) {
            state.readyState = CLOSED;
            dispatch(socket, madeEvent('error', { message: value.error }));
        } else if (value.close) {
            state.readyState = CLOSED;
            const { code, reason, clean } = value.close;
            dispatch(socket, madeEvent('close', { code, reason, wasClean: clean }));
        }
    }

    class WebSocket extends EventTarget {
        constructor(url, protocols = []) {
            if (arguments.length < 1) {
                throw new TypeError("Failed to construct 'WebSocket': 1 argument required, but only 0 present.");
            }
            super();
            let parsed;
            try {
                parsed = new URL(String(url));
            } catch (error) {
                throw new DOMException(error.message, 'SyntaxError');
            }
            if (parsed.protocol === 'http:') {
                parsed = new URL('ws:' + parsed.href.slice(5));
            } else if (parsed.protocol === 'https:') {
                parsed = new URL('wss:' + parsed.href.slice(6));
            }
            if (parsed.protocol !== 'ws:' && parsed.protocol !== 'wss:') {
                throw new DOMException('Only ws & wss schemes are allowed in a WebSocket URL.', 'SyntaxError');
            }
            if (parsed.hash !== '' || parsed.href.endsWith('#')) {
                throw new DOMException('Fragments are not allowed in a WebSocket URL.', 'SyntaxError');
            }
            protocols = typeof protocols === 'string' ? [protocols] : Array.from(protocols, String);
            if (new Set(protocols.map((protocol) => protocol.toLowerCase())).size !== protocols.length) {
                throw new DOMException("Can't supply multiple times the same protocol.", 'SyntaxError');
            }
            if (protocols.some((protocol) => !TOKEN.test(protocol))) {
                throw new DOMException('Invalid protocol value.', 'SyntaxError');
            }
            const state = {
                url: parsed.href,
                readyState: CONNECTING,
                protocol: '',
                extensions: '',
                binaryType: 'blob',
                handle: 0,
            };
            sockets.set(this, state);
            state.handle = dcl.callStream('WebSocket/Open', { url: state.url, protocols }, (kind, value) =>
                heard(this, kind, value)
            );
        }
        get url() {
            return sockets.get(this).url;
        }
        get readyState() {
            return sockets.get(this).readyState;
        }
        get protocol() {
            return sockets.get(this).protocol;
        }
        get extensions() {
            return sockets.get(this).extensions;
        }
        get bufferedAmount() {
            return 0;
        }
        get binaryType() {
            return sockets.get(this).binaryType;
        }
        set binaryType(value) {
            if (value === 'blob' || value === 'arraybuffer') {
                sockets.get(this).binaryType = value;
            }
        }
        send(data) {
            if (arguments.length < 1) {
                throw new TypeError("Failed to execute 'send' on 'WebSocket': 1 argument required, but only 0 present.");
            }
            const state = sockets.get(this);
            if (state.readyState !== OPEN) {
                throw new DOMException('readyState not OPEN', 'InvalidStateError');
            }
            const message = { socket: state.handle };
            const binary = blobs.has(data) ? blobs.get(data).bytes : bytesOf(data);
            if (binary) {
                message.binary = binary;
            } else {
                message.text = String(data);
            }
            dcl.callMethod('WebSocket/Send', message, true);
        }
        close(code, reason) {
            if (code !== undefined) {
                code = Math.min(Math.max(Math.round(Number(code)) || 0, 0), 65535);
                if (!(code === 1000 || (code >= 3000 && code < 5000))) {
                    throw new DOMException(
                        'The close code must be either 1000 or in the range of 3000 to 4999.',
                        'InvalidAccessError'
                    );
                }
            }
            if (reason !== undefined) {
                reason = String(reason);
                if (utf8(reason).length > 123) {
                    throw new DOMException('The close reason may not be longer than 123 bytes.', 'SyntaxError');
                }
            }
            const state = sockets.get(this);
            if (state.readyState === CONNECTING) {
                // it never opens; V8 says so once its handshake is over, and this one is dropped
                state.readyState = CLOSING;
                dcl.cancel(state.handle);
                Promise.resolve().then(() => fail(this, ''));
            } else if (state.readyState === OPEN) {
                state.readyState = CLOSING;
                try {
                    dcl.callMethod('WebSocket/Close', { socket: state.handle, code, reason }, true);
                } catch (error) {
                    dcl.cancel(state.handle);
                    fail(this, error.message);
                }
            }
        }
    }
    for (const [name, value] of Object.entries({ CONNECTING, OPEN, CLOSING, CLOSED })) {
        Object.defineProperty(WebSocket, name, { value, enumerable: true });
        Object.defineProperty(WebSocket.prototype, name, { value, enumerable: true });
    }
    handlerAttributes(WebSocket, ['open', 'message', 'error', 'close']);

    // ---- URLSearchParams ----

    const pct = (character) =>
        Array.from(utf8(character), (byte) => '%' + byte.toString(16).toUpperCase().padStart(2, '0')).join('');

    // `%XX` runs decoded as UTF-8, anything else left as it is
    const percentDecode = (text) =>
        text.replace(/(?:%[0-9a-fA-F]{2})+/g, (run) =>
            fromUtf8(new Uint8Array(run.slice(1).split('%').map((hex) => parseInt(hex, 16))))
        );

    // application/x-www-form-urlencoded
    const formEncode = (text) =>
        String(text)
            .replace(/[^*\-._0-9A-Za-z ]/gu, pct)
            .replace(/ /g, '+');

    const formDecode = (text) => percentDecode(text.replace(/\+/g, ' '));

    function parseQuery(query) {
        const list = [];
        for (const part of query.split('&')) {
            if (part === '') {
                continue;
            }
            const at = part.indexOf('=');
            const name = at < 0 ? part : part.slice(0, at);
            const value = at < 0 ? '' : part.slice(at + 1);
            list.push([formDecode(name), formDecode(value)]);
        }
        return list;
    }

    // URLSearchParams -> its [name, value] list
    const paramLists = new WeakMap();
    // URLSearchParams -> the URL whose query it is
    const paramOwners = new WeakMap();

    function paramsChanged(params) {
        const owner = paramOwners.get(params);
        if (owner) {
            const serialized = params.toString();
            urls.get(owner).query = serialized === '' ? null : serialized;
        }
    }

    class URLSearchParams {
        constructor(init = '') {
            let list = [];
            if (init instanceof URLSearchParams) {
                list = paramLists.get(init).map(([name, value]) => [name, value]);
            } else if (init !== null && typeof init === 'object') {
                if (typeof init[Symbol.iterator] === 'function') {
                    for (const pair of init) {
                        const entry = [...pair];
                        if (entry.length !== 2) {
                            throw new TypeError('URLSearchParams: each pair must be a name and a value');
                        }
                        list.push([String(entry[0]), String(entry[1])]);
                    }
                } else {
                    for (const name of Object.keys(init)) {
                        list.push([name, String(init[name])]);
                    }
                }
            } else {
                list = parseQuery(String(init).replace(/^\?/, ''));
            }
            paramLists.set(this, list);
        }
        get size() {
            return paramLists.get(this).length;
        }
        append(name, value) {
            paramLists.get(this).push([String(name), String(value)]);
            paramsChanged(this);
        }
        delete(name, value) {
            name = String(name);
            const keep = ([n, v]) => n !== name || (value !== undefined && v !== String(value));
            paramLists.set(this, paramLists.get(this).filter(keep));
            paramsChanged(this);
        }
        get(name) {
            const found = paramLists.get(this).find(([n]) => n === String(name));
            return found ? found[1] : null;
        }
        getAll(name) {
            return paramLists
                .get(this)
                .filter(([n]) => n === String(name))
                .map(([, v]) => v);
        }
        has(name, value) {
            return paramLists.get(this).some(([n, v]) => n === String(name) && (value === undefined || v === String(value)));
        }
        set(name, value) {
            name = String(name);
            const list = paramLists.get(this);
            const at = list.findIndex(([n]) => n === name);
            if (at < 0) {
                list.push([name, String(value)]);
            } else {
                list[at] = [name, String(value)];
                paramLists.set(this, list.filter(([n], index) => n !== name || index <= at));
            }
            paramsChanged(this);
        }
        sort() {
            // stable, by UTF-16 code units
            paramLists.get(this).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
            paramsChanged(this);
        }
        forEach(callback, thisArg) {
            for (const [name, value] of paramLists.get(this)) {
                callback.call(thisArg, value, name, this);
            }
        }
        *entries() {
            yield* paramLists.get(this).map(([name, value]) => [name, value]);
        }
        *keys() {
            for (const [name] of this.entries()) yield name;
        }
        *values() {
            for (const [, value] of this.entries()) yield value;
        }
        [Symbol.iterator]() {
            return this.entries();
        }
        toString() {
            return paramLists
                .get(this)
                .map(([name, value]) => `${formEncode(name)}=${formEncode(value)}`)
                .join('&');
        }
    }

    // ---- URL ----

    // the schemes with a host and these default ports
    const SPECIAL = { 'http:': '80', 'https:': '443', 'ws:': '80', 'wss:': '443', 'ftp:': '21', 'file:': '' };

    // what each part of a URL percent-encodes, besides controls and anything past `~`
    const PATH = /[\0- "#<>?`{}\u007f-\u{10ffff}]/gu;
    const QUERY = /[\0- "#<>\u007f-\u{10ffff}]/gu;
    const SPECIAL_QUERY = /[\0- "#'<>\u007f-\u{10ffff}]/gu;
    const FRAGMENT = /[\0- "<>`\u007f-\u{10ffff}]/gu;
    const USERINFO = /[\0- "#/:;<=>?@[\\\]^`{|}\u007f-\u{10ffff}]/gu;
    const FORBIDDEN_HOST = /[\0- #%/:<>?@[\\\]^|\u007f]/;

    const invalid = (input) => new TypeError(`Invalid URL: '${input}'`);

    // `.` and `..` segments resolved away
    function normalizePath(path) {
        const out = [];
        const segments = path.split('/').slice(1);
        segments.forEach((segment, index) => {
            const last = index === segments.length - 1;
            const dot = segment === '.' || segment.toLowerCase() === '%2e';
            const dots = /^(\.|%2e)(\.|%2e)$/i.test(segment);
            if (dots) {
                out.pop();
                if (last) out.push('');
            } else if (dot) {
                if (last) out.push('');
            } else {
                out.push(segment);
            }
        });
        return '/' + out.join('/');
    }

    function parseHost(host, special, input) {
        if (host.startsWith('[')) {
            if (!/^\[[0-9a-fA-F:.]+\]$/.test(host)) {
                throw invalid(input);
            }
            return host.toLowerCase();
        }
        if (special) {
            host = percentDecode(host).toLowerCase();
        }
        if (FORBIDDEN_HOST.test(host)) {
            throw invalid(input);
        }
        return host;
    }

    // The parts of an absolute URL, or null when `input` has no scheme.
    function parseAbsolute(input) {
        const scheme = /^([a-zA-Z][a-zA-Z0-9+.-]*):/.exec(input);
        if (!scheme) {
            return null;
        }
        const protocol = scheme[1].toLowerCase() + ':';
        const special = protocol in SPECIAL;
        const parts = { protocol, username: '', password: '', hostname: null, port: '', pathname: '', query: null, hash: null };
        let rest = input.slice(scheme[0].length);
        let at = rest.indexOf('#');
        if (at >= 0) {
            parts.hash = rest.slice(at + 1).replace(FRAGMENT, pct);
            rest = rest.slice(0, at);
        }
        at = rest.indexOf('?');
        if (at >= 0) {
            parts.query = rest.slice(at + 1).replace(special ? SPECIAL_QUERY : QUERY, pct);
            rest = rest.slice(0, at);
        }
        if (special) {
            rest = rest.replace(/\\/g, '/');
        }
        // a special URL always has an authority, however many slashes lead to it
        if (special || rest.startsWith('//')) {
            rest = special ? rest.replace(/^\/*/, '') : rest.slice(2);
            const end = rest.indexOf('/');
            let authority = end < 0 ? rest : rest.slice(0, end);
            rest = end < 0 ? '' : rest.slice(end);
            const userinfo = authority.lastIndexOf('@');
            if (userinfo >= 0) {
                const [username, ...password] = authority.slice(0, userinfo).split(':');
                parts.username = username.replace(USERINFO, pct);
                parts.password = password.join(':').replace(USERINFO, pct);
                authority = authority.slice(userinfo + 1);
            }
            const port = /:(\d*)$/.exec(authority);
            if (port) {
                authority = authority.slice(0, port.index);
                if (port[1] !== '') {
                    const number = Number(port[1]);
                    if (number > 65535) {
                        throw invalid(input);
                    }
                    parts.port = String(number) === SPECIAL[protocol] ? '' : String(number);
                }
            }
            parts.hostname = parseHost(authority, special, input);
            if (special && protocol !== 'file:' && parts.hostname === '') {
                throw invalid(input);
            }
            parts.pathname = rest === '' && special ? '/' : rest === '' ? '' : normalizePath(rest.replace(PATH, pct));
        } else {
            // an opaque path: `mailto:`, `data:` and the like
            parts.pathname = rest.replace(/[\0-\x1f\u007f-\u{10ffff}]/gu, pct);
        }
        return parts;
    }

    function resolve(input, base) {
        // leading and trailing controls and spaces go, as do tabs and newlines anywhere
        input = String(input)
            .replace(/^[\0- ]+|[\0- ]+$/g, '')
            .replace(/[\t\n\r]/g, '');
        const absolute = parseAbsolute(input);
        if (absolute) {
            return absolute;
        }
        if (base === undefined) {
            throw invalid(input);
        }
        const from = base instanceof URL ? urls.get(base) : resolve(base);
        const special = from.protocol in SPECIAL;
        if (from.hostname === null && !input.startsWith('#')) {
            throw invalid(input);
        }
        const slash = special ? /^[/\\]/ : /^\//;
        if (slash.test(input) && slash.test(input.slice(1))) {
            return parseAbsolute(from.protocol + input);
        }
        const parts = { ...from, hash: null };
        let rest = input;
        let at = rest.indexOf('#');
        if (at >= 0) {
            parts.hash = rest.slice(at + 1).replace(FRAGMENT, pct);
            rest = rest.slice(0, at);
        }
        at = rest.indexOf('?');
        if (at >= 0) {
            parts.query = rest.slice(at + 1).replace(special ? SPECIAL_QUERY : QUERY, pct);
            rest = rest.slice(0, at);
        }
        if (rest === '') {
            return parts;
        }
        if (at < 0) {
            parts.query = null;
        }
        if (special) {
            rest = rest.replace(/\\/g, '/');
        }
        rest = rest.replace(PATH, pct);
        const directory = from.pathname.slice(0, from.pathname.lastIndexOf('/') + 1);
        parts.pathname = normalizePath(rest.startsWith('/') ? rest : (directory || '/') + rest);
        return parts;
    }

    // URL -> its parts
    const urls = new WeakMap();

    function href(parts) {
        let out = parts.protocol;
        if (parts.hostname !== null) {
            out += '//';
            if (parts.username || parts.password) {
                out += parts.username + (parts.password ? ':' + parts.password : '') + '@';
            }
            out += parts.hostname + (parts.port ? ':' + parts.port : '');
        }
        out += parts.pathname;
        if (parts.query !== null) out += '?' + parts.query;
        if (parts.hash !== null) out += '#' + parts.hash;
        return out;
    }

    class URL {
        constructor(input, base) {
            urls.set(this, resolve(input, base));
            const params = new URLSearchParams(urls.get(this).query || '');
            paramOwners.set(params, this);
            Object.defineProperty(this, 'searchParams', { value: params, enumerable: true });
        }
        static parse(input, base) {
            try {
                return new URL(input, base);
            } catch (_) {
                return null;
            }
        }
        static canParse(input, base) {
            try {
                resolve(input, base);
                return true;
            } catch (_) {
                return false;
            }
        }
        get href() {
            return href(urls.get(this));
        }
        set href(value) {
            urls.set(this, resolve(value));
            paramLists.set(this.searchParams, parseQuery(urls.get(this).query || ''));
        }
        get origin() {
            const parts = urls.get(this);
            return parts.protocol in SPECIAL && parts.protocol !== 'file:' ? `${parts.protocol}//${this.host}` : 'null';
        }
        get protocol() {
            return urls.get(this).protocol;
        }
        get username() {
            return urls.get(this).username;
        }
        get password() {
            return urls.get(this).password;
        }
        get host() {
            const parts = urls.get(this);
            return (parts.hostname || '') + (parts.port ? ':' + parts.port : '');
        }
        get hostname() {
            return urls.get(this).hostname || '';
        }
        get port() {
            return urls.get(this).port;
        }
        get pathname() {
            return urls.get(this).pathname;
        }
        set pathname(value) {
            const parts = urls.get(this);
            if (parts.hostname !== null) {
                const path = String(value).replace(PATH, pct);
                parts.pathname = normalizePath(path.startsWith('/') ? path : '/' + path);
            }
        }
        get search() {
            const query = urls.get(this).query;
            return query ? '?' + query : '';
        }
        set search(value) {
            const parts = urls.get(this);
            const query = String(value).replace(/^\?/, '');
            parts.query = query === '' ? null : query.replace(parts.protocol in SPECIAL ? SPECIAL_QUERY : QUERY, pct);
            paramLists.set(this.searchParams, parseQuery(query));
        }
        get hash() {
            const hash = urls.get(this).hash;
            return hash ? '#' + hash : '';
        }
        set hash(value) {
            const hash = String(value).replace(/^#/, '');
            urls.get(this).hash = hash === '' ? null : hash.replace(FRAGMENT, pct);
        }
        toString() {
            return this.href;
        }
        toJSON() {
            return this.href;
        }
    }

    // ---- atob, btoa ----

    const BASE64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
    const invalidCharacter = () => new DOMException('Invalid character', 'InvalidCharacterError');

    function btoa(data) {
        const text = String(data);
        const byte = (index) => {
            const code = text.charCodeAt(index);
            if (code > 0xff) {
                throw invalidCharacter();
            }
            return code;
        };
        let out = '';
        for (let at = 0; at < text.length; at += 3) {
            const left = text.length - at;
            const word = (byte(at) << 16) | ((left > 1 ? byte(at + 1) : 0) << 8) | (left > 2 ? byte(at + 2) : 0);
            out += BASE64[(word >> 18) & 63] + BASE64[(word >> 12) & 63];
            out += left > 1 ? BASE64[(word >> 6) & 63] : '=';
            out += left > 2 ? BASE64[word & 63] : '=';
        }
        return out;
    }

    function atob(data) {
        let text = String(data).replace(/[\t\n\f\r ]/g, '');
        if (text.length % 4 === 0) {
            text = text.replace(/==?$/, '');
        }
        if (text.length % 4 === 1 || /[^A-Za-z0-9+/]/.test(text)) {
            throw invalidCharacter();
        }
        let out = '';
        let bits = 0;
        let count = 0;
        for (const character of text) {
            // never more than 13 bits are waiting
            bits = ((bits << 6) | BASE64.indexOf(character)) & 0x3fff;
            count += 6;
            if (count >= 8) {
                count -= 8;
                out += String.fromCharCode((bits >> count) & 0xff);
            }
        }
        return out;
    }

    // ---- structuredClone ----

    const ERRORS = { Error, EvalError, RangeError, ReferenceError, SyntaxError, TypeError, URIError };
    const VIEWS = [
        Int8Array,
        Uint8Array,
        Uint8ClampedArray,
        Int16Array,
        Uint16Array,
        Int32Array,
        Uint32Array,
        Float16Array,
        Float32Array,
        Float64Array,
        BigInt64Array,
        BigUint64Array,
    ];
    const NOT_DATA = [WeakMap, WeakSet, WeakRef, FinalizationRegistry, Promise, Symbol, AbortController];
    // what this file makes that is not data either
    const platform = [listenerLists, events, headerMaps, bodies, streams, readers, forms, urls, paramLists];

    const notCloned = (what) => new DOMException(`${what} could not be cloned.`, 'DataCloneError');

    const put = (object, key, value) =>
        Object.defineProperty(object, key, { value, writable: true, enumerable: true, configurable: true });

    // A copy of what is data in `value`, a thing met twice copied once. A buffer in
    // `options.transfer` is moved to the copy and left detached.
    function structuredClone(value, options) {
        if (arguments.length < 1) {
            throw new TypeError("Failed to execute 'structuredClone': 1 argument required, but only 0 present.");
        }
        const transfer = options !== undefined && options !== null && options.transfer !== undefined ? [...options.transfer] : [];
        // a buffer to move -> what it became, once it has
        const moved = new Map();
        for (const buffer of transfer) {
            if (!(buffer instanceof ArrayBuffer) || buffer.detached || moved.has(buffer)) {
                throw notCloned('Value at an index of the transfer list');
            }
            moved.set(buffer, null);
        }
        const seen = new Map();
        const keep = (from, to) => {
            seen.set(from, to);
            return to;
        };
        const clone = (from) => {
            if (typeof from === 'symbol') {
                throw notCloned(String(from));
            } else if (typeof from === 'function') {
                throw notCloned(`function ${from.name}`);
            } else if (typeof from !== 'object' || from === null) {
                return from;
            } else if (seen.has(from)) {
                return seen.get(from);
            } else if (from instanceof Date) {
                return keep(from, new Date(from.getTime()));
            } else if (from instanceof RegExp) {
                return keep(from, new RegExp(from.source, from.flags));
            } else if (from instanceof Boolean || from instanceof Number || from instanceof String || from instanceof BigInt) {
                return keep(from, Object(from.valueOf()));
            } else if (from instanceof ArrayBuffer) {
                if (moved.has(from)) {
                    moved.set(from, from.transfer());
                    return keep(from, moved.get(from));
                } else if (from.detached) {
                    throw notCloned('An ArrayBuffer that is detached');
                }
                return keep(from, from.slice(0));
            } else if (from instanceof SharedArrayBuffer) {
                return from;
            } else if (ArrayBuffer.isView(from)) {
                // read before its buffer is moved from under it
                const { byteOffset, byteLength, length } = from;
                const buffer = clone(from.buffer);
                const View = VIEWS.find((known) => from instanceof known);
                return keep(from, View ? new View(buffer, byteOffset, length) : new DataView(buffer, byteOffset, byteLength));
            } else if (from instanceof Map) {
                const to = keep(from, new Map());
                for (const [key, held] of [...from]) {
                    to.set(clone(key), clone(held));
                }
                return to;
            } else if (from instanceof Set) {
                const to = keep(from, new Set());
                for (const held of [...from]) {
                    to.add(clone(held));
                }
                return to;
            } else if (from instanceof Error) {
                const message = from.message === undefined ? '' : String(from.message);
                const name = String(from.name);
                const Kind = Object.hasOwn(ERRORS, name) ? ERRORS[name] : Error;
                const to = keep(from, from instanceof DOMException ? new DOMException(message, name) : new Kind(message));
                if (typeof from.stack === 'string') {
                    put(to, 'stack', from.stack);
                    Object.defineProperty(to, 'stack', { enumerable: false });
                }
                if (Object.hasOwn(from, 'cause')) {
                    put(to, 'cause', clone(from.cause));
                    Object.defineProperty(to, 'cause', { enumerable: false });
                }
                return to;
            } else if (blobs.has(from)) {
                return keep(from, makeBlob(blobs.get(from).bytes, from.type, from instanceof File ? from : undefined));
            } else if (platform.some((made) => made.has(from)) || NOT_DATA.some((Kind) => from instanceof Kind)) {
                throw notCloned(`#<${(from.constructor && from.constructor.name) || 'Object'}>`);
            }
            const to = keep(from, Array.isArray(from) ? new Array(from.length) : {});
            for (const key of Object.keys(from)) {
                put(to, key, clone(from[key]));
            }
            return to;
        };
        const cloned = clone(value);
        for (const [buffer, became] of moved) {
            if (became === null) {
                buffer.transfer();
            }
        }
        return cloned;
    }

    // ---- Atomics ----

    // For the one thread a scene has, where every operation is atomic as it is. `wait` would
    // never be woken, and is refused as it is on a thread that may not block; `waitAsync` is
    // woken by `notify` or by its timeout.

    const INTEGERS = [Int8Array, Uint8Array, Int16Array, Uint16Array, Int32Array, Uint32Array, BigInt64Array, BigUint64Array];
    const WAITABLE = [Int32Array, BigInt64Array];
    const isBig = (array) => array instanceof BigInt64Array || array instanceof BigUint64Array;
    const integer = (value) => Math.trunc(Number(value)) || 0;

    // the place in `array` an operation is on
    function atomicIndex(array, index, kinds = INTEGERS) {
        if (!kinds.some((View) => array instanceof View)) {
            throw new TypeError('Atomics: not a typed array this operation takes');
        }
        const at = integer(index);
        if (at < 0 || at >= array.length) {
            throw new RangeError('Atomics: the index is out of range');
        }
        return at;
    }

    // a value as the array takes one, not yet wrapped to its width
    function atomicValue(array, value) {
        if (!isBig(array)) {
            return integer(value);
        } else if (typeof value === 'number') {
            throw new TypeError('Cannot convert a number to a BigInt');
        }
        return BigInt(value);
    }

    // `value` wrapped as far as arithmetic on an element of `array` needs it to be
    const wrapped = (array, value) => (isBig(array) ? BigInt.asIntN(64, value) : value | 0);

    const modify = (compute) => (array, index, value) => {
        const at = atomicIndex(array, index);
        value = wrapped(array, atomicValue(array, value));
        const old = array[at];
        array[at] = compute(old, value);
        return old;
    };

    // a shared buffer -> Map of a byte offset into it -> the `waitAsync` calls waiting there
    const waiters = new WeakMap();

    const atomics = {
        add: modify((old, value) => old + value),
        sub: modify((old, value) => old - value),
        and: modify((old, value) => old & value),
        or: modify((old, value) => old | value),
        xor: modify((old, value) => old ^ value),
        exchange: modify((old, value) => value),
        compareExchange(array, index, expected, replacement) {
            const at = atomicIndex(array, index);
            // as an element of the array holds it
            const cell = new (INTEGERS.find((View) => array instanceof View))(1);
            cell[0] = atomicValue(array, expected);
            replacement = atomicValue(array, replacement);
            const old = array[at];
            if (old === cell[0]) {
                array[at] = replacement;
            }
            return old;
        },
        load(array, index) {
            return array[atomicIndex(array, index)];
        },
        store(array, index, value) {
            const at = atomicIndex(array, index);
            value = atomicValue(array, value);
            array[at] = value;
            return value;
        },
        isLockFree(size) {
            return [1, 2, 4, 8].includes(integer(size));
        },
        wait(array, index) {
            atomicIndex(array, index, WAITABLE);
            throw new TypeError('Atomics.wait cannot be called in this context');
        },
        waitAsync(array, index, value, timeout) {
            const at = atomicIndex(array, index, WAITABLE);
            if (!(array.buffer instanceof SharedArrayBuffer)) {
                throw new TypeError('Atomics.waitAsync: the array is not shared');
            }
            value = wrapped(array, atomicValue(array, value));
            timeout = timeout === undefined || Number.isNaN(Number(timeout)) ? Infinity : Math.max(Number(timeout), 0);
            if (array[at] !== value) {
                return { async: false, value: 'not-equal' };
            } else if (timeout === 0) {
                return { async: false, value: 'timed-out' };
            }
            if (!waiters.has(array.buffer)) {
                waiters.set(array.buffer, new Map());
            }
            const places = waiters.get(array.buffer);
            const place = array.byteOffset + at * array.BYTES_PER_ELEMENT;
            if (!places.has(place)) {
                places.set(place, []);
            }
            const waiter = { resolve: null, timer: undefined };
            const promise = new Promise((resolve) => (waiter.resolve = resolve));
            places.get(place).push(waiter);
            if (timeout !== Infinity) {
                waiter.timer = globalThis.setTimeout(() => {
                    const list = places.get(place);
                    list.splice(list.indexOf(waiter), 1);
                    waiter.resolve('timed-out');
                }, timeout);
            }
            return { async: true, value: promise };
        },
        notify(array, index, count) {
            const at = atomicIndex(array, index, WAITABLE);
            count = count === undefined ? Infinity : Math.max(integer(count), 0);
            const places = waiters.get(array.buffer);
            const list = (places && places.get(array.byteOffset + at * array.BYTES_PER_ELEMENT)) || [];
            const woken = list.splice(0, Math.min(count, list.length));
            for (const waiter of woken) {
                globalThis.clearTimeout(waiter.timer);
                waiter.resolve('ok');
            }
            return woken.length;
        },
        pause() {},
    };
    const Atomics = {};
    for (const [name, value] of Object.entries(atomics)) {
        Object.defineProperty(Atomics, name, { value, writable: true, configurable: true });
    }
    Object.defineProperty(Atomics, Symbol.toStringTag, { value: 'Atomics', configurable: true });

    Object.assign(globalThis, {
        fetch,
        WebSocket,
        Headers,
        Request,
        Response,
        Blob,
        FormData,
        ReadableStream,
        Event,
        EventTarget,
        AbortController,
        AbortSignal,
        DOMException,
        URL,
        URLSearchParams,
        structuredClone,
        Atomics,
        atob,
        btoa,
    });

    return { Headers, utf8 };
});
