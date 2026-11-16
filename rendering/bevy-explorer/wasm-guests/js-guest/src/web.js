// PROOF OF CONCEPT. The web platform a scene's network code expects: `fetch` over the
// explorer's `Http/Fetch`, `WebSocket` over its `WebSocket/*`, `Headers`, `Request`, `Response`,
// `AbortController`, `AbortSignal`, `DOMException`, `URL`, `URLSearchParams`, `atob` and
// `btoa`. Not the WHATWG standards: what ordinary scene code uses, kept small. Bodies are bytes
// held whole: no streams, `Blob` or `FormData`.
//
// Evaluated to a function the prelude calls with the bridge, so the scene reaches only the
// globals it sets. Answers with what the prelude's own modules need.
(function (dcl) {
    const EMPTY = new Uint8Array(0);
    const utf8 = (text) => dcl.encode(String(text));
    const fromUtf8 = (bytes) => dcl.decode(bytes);

    // ---- DOMException, AbortController, AbortSignal ----

    class DOMException extends Error {
        constructor(message = '', name = 'Error') {
            super(String(message));
            this.name = String(name);
        }
    }

    const aborted = () => new DOMException('The signal has been aborted', 'AbortError');

    // AbortSignal -> { aborted, reason, listeners: [listener, once][] }
    const signals = new WeakMap();
    const CONSTRUCT = Symbol('construct');

    function abort(signal, reason) {
        const state = signals.get(signal);
        if (state.aborted) {
            return;
        }
        state.aborted = true;
        state.reason = reason === undefined ? aborted() : reason;
        const event = { type: 'abort', target: signal };
        const listeners = state.listeners;
        state.listeners = [];
        for (const listener of [signal.onabort, ...listeners.map(([listener]) => listener)]) {
            try {
                if (typeof listener === 'function') {
                    listener.call(signal, event);
                } else if (listener && typeof listener.handleEvent === 'function') {
                    listener.handleEvent(event);
                }
            } catch (error) {
                console.error(error);
            }
        }
    }

    class AbortSignal {
        constructor(key) {
            if (key !== CONSTRUCT) {
                throw new TypeError('Illegal constructor');
            }
            this.onabort = null;
            signals.set(this, { aborted: false, reason: undefined, listeners: [] });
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
        addEventListener(type, listener, options) {
            const state = signals.get(this);
            if (type === 'abort' && listener && !state.aborted && !state.listeners.some(([known]) => known === listener)) {
                state.listeners.push([listener, !!(options && options.once)]);
            }
        }
        removeEventListener(type, listener) {
            const state = signals.get(this);
            if (type === 'abort') {
                state.listeners = state.listeners.filter(([known]) => known !== listener);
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
    }

    class AbortController {
        #signal = new AbortSignal(CONSTRUCT);
        get signal() {
            return this.#signal;
        }
        abort(reason) {
            abort(this.#signal, reason);
        }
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

    class Headers {
        constructor(init) {
            headerMaps.set(this, new Map());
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
        }
        set(name, value) {
            headerMaps.get(this).set(headerName(name), headerValue(value));
        }
        delete(name) {
            headerMaps.get(this).delete(headerName(name));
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
            yield* [...headerMaps.get(this)].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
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

    // a Request or Response -> { bytes (null for none), used }
    const bodies = new WeakMap();

    // The bytes a body is, and the content type it implies.
    function extractBody(body) {
        if (body === undefined || body === null) {
            return { bytes: null, type: null };
        } else if (body instanceof URLSearchParams) {
            return { bytes: utf8(body.toString()), type: 'application/x-www-form-urlencoded;charset=UTF-8' };
        } else if (body instanceof ArrayBuffer) {
            return { bytes: new Uint8Array(body.slice(0)), type: null };
        } else if (ArrayBuffer.isView(body)) {
            const view = new Uint8Array(body.buffer, body.byteOffset, body.byteLength);
            return { bytes: view.slice(), type: null };
        }
        return { bytes: utf8(body), type: 'text/plain;charset=UTF-8' };
    }

    function consume(owner) {
        const body = bodies.get(owner);
        if (body.used) {
            throw new TypeError('Body already consumed');
        }
        if (body.bytes === null) {
            return EMPTY;
        }
        body.used = true;
        return body.bytes;
    }

    function copyBody(owner) {
        const body = bodies.get(owner);
        if (body.used) {
            throw new TypeError('Body already consumed');
        }
        return body.bytes === null ? null : body.bytes.slice();
    }

    const bodyMethods = {
        get bodyUsed() {
            return bodies.get(this).used;
        },
        async arrayBuffer() {
            return consume(this).slice().buffer;
        },
        async bytes() {
            return consume(this).slice();
        },
        async text() {
            return fromUtf8(consume(this));
        },
        async json() {
            return JSON.parse(fromUtf8(consume(this)));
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

    class Request {
        constructor(input, init = {}) {
            init = init || {};
            const source = input instanceof Request ? input : null;
            const url = source ? source.url : new URL(String(input)).href;
            const verb = init.method !== undefined ? method(init.method) : source ? source.method : 'GET';
            const headers = new Headers(init.headers !== undefined ? init.headers : source ? source.headers : undefined);
            let bytes = null;
            if (init.body !== undefined && init.body !== null) {
                const extracted = extractBody(init.body);
                bytes = extracted.bytes;
                if (extracted.type && !headers.has('content-type')) {
                    headers.set('content-type', extracted.type);
                }
            } else if (source && init.body === undefined) {
                bytes = copyBody(source);
            }
            if (bytes !== null && (verb === 'GET' || verb === 'HEAD')) {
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
            });
            bodies.set(this, { bytes, used: false });
        }
        clone() {
            const clone = new Request(this);
            bodies.get(clone).bytes = copyBody(this);
            return clone;
        }
    }
    Object.defineProperties(Request.prototype, Object.getOwnPropertyDescriptors(bodyMethods));

    const NULL_BODY = [101, 103, 204, 205, 304];

    // a response with these fields, unchecked: the host's, or one this file makes
    function makeResponse(fields, bytes) {
        const response = Object.create(Response.prototype);
        Object.defineProperties(response, {
            status: { value: fields.status, enumerable: true },
            statusText: { value: fields.statusText, enumerable: true },
            headers: { value: fields.headers, enumerable: true },
            url: { value: fields.url, enumerable: true },
            redirected: { value: fields.redirected, enumerable: true },
            type: { value: fields.type, enumerable: true },
        });
        bodies.set(response, { bytes, used: false });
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
            if (extracted.bytes !== null && NULL_BODY.includes(status)) {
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
                extracted.bytes
            );
        }
        get ok() {
            return this.status >= 200 && this.status <= 299;
        }
        clone() {
            return makeResponse({ ...this, headers: new Headers(this.headers) }, copyBody(this));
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
    // request goes on, and its answer is dropped.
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
            signal.addEventListener('abort', onAbort, { once: true });
            const settle = (then) => (value) => {
                if (!settled) {
                    settled = true;
                    signal.removeEventListener('abort', onAbort);
                    then(value);
                }
            };
            const bytes = bodies.get(request).bytes;
            dcl.callMethod(
                'Http/Fetch',
                {
                    method: request.method,
                    url: request.url,
                    headers: [...request.headers].map(([name, value]) => ({ name, value })),
                    body: bytes === null ? undefined : bytes,
                    redirect: REDIRECT[request.redirect],
                },
                false
            ).then(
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
        });
    }

    // ---- WebSocket ----

    // What V8's `WebSocket` on the native explorer does, over a socket the explorer opens and
    // names by the handle of the `WebSocket/Open` call. There is no `Blob` here, so a binary
    // message is an `ArrayBuffer` whatever `binaryType` says, and `bufferedAmount` is always 0.
    // An open socket is kept by its call, as V8 keeps one by its pending read: a scene that drops
    // its socket unclosed still hears it, and the explorer lets it go at the scene's end.

    const CONNECTING = 0;
    const OPEN = 1;
    const CLOSING = 2;
    const CLOSED = 3;

    // WebSocket -> { url, readyState, protocol, extensions, binaryType, handle, listeners, handlers }
    const sockets = new WeakMap();

    const socketEvent = (socket, type, fields) => ({ type, target: socket, currentTarget: socket, ...fields });

    // Listeners in the order they were added, an `on<type>` handler in the place it was first
    // set, as in a browser.
    function dispatch(socket, event) {
        const state = sockets.get(socket);
        for (const entry of [...state.listeners]) {
            if (entry.type !== event.type || !state.listeners.includes(entry)) {
                continue;
            }
            if (entry.once) {
                state.listeners = state.listeners.filter((other) => other !== entry);
            }
            const listener = entry.handler ? state.handlers[event.type] : entry.listener;
            try {
                if (typeof listener === 'function') {
                    listener.call(socket, event);
                } else if (listener && typeof listener.handleEvent === 'function') {
                    listener.handleEvent(event);
                }
            } catch (error) {
                console.error(error);
            }
        }
    }

    // a socket that will not open, or has failed: an error, then its close
    function fail(socket, message) {
        sockets.get(socket).readyState = CLOSED;
        dispatch(socket, socketEvent(socket, 'error', { message, error: new DOMException(message, 'NetworkError') }));
        dispatch(socket, socketEvent(socket, 'close', { code: 1006, reason: '', wasClean: false }));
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
            dispatch(socket, socketEvent(socket, 'open', {}));
        } else if (value.text !== undefined) {
            dispatch(socket, socketEvent(socket, 'message', { data: value.text, origin: state.url }));
        } else if (value.binary !== undefined) {
            dispatch(socket, socketEvent(socket, 'message', { data: arrayBuffer(value.binary), origin: state.url }));
        } else if (value.error !== undefined) {
            state.readyState = CLOSED;
            dispatch(socket, socketEvent(socket, 'error', { message: value.error }));
        } else if (value.close) {
            state.readyState = CLOSED;
            const { code, reason, clean } = value.close;
            dispatch(socket, socketEvent(socket, 'close', { code, reason, wasClean: clean }));
        }
    }

    class WebSocket {
        constructor(url, protocols = []) {
            if (arguments.length < 1) {
                throw new TypeError("Failed to construct 'WebSocket': 1 argument required, but only 0 present.");
            }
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
                listeners: [],
                handlers: {},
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
            if (data instanceof ArrayBuffer) {
                message.binary = new Uint8Array(data);
            } else if (ArrayBuffer.isView(data)) {
                message.binary = new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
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
        addEventListener(type, listener, options) {
            if (listener === undefined || listener === null) {
                return;
            }
            const state = sockets.get(this);
            type = String(type);
            if (!state.listeners.some((entry) => !entry.handler && entry.type === type && entry.listener === listener)) {
                const once = typeof options === 'object' && options !== null && !!options.once;
                state.listeners.push({ type, listener, once });
            }
        }
        removeEventListener(type, listener) {
            const state = sockets.get(this);
            type = String(type);
            state.listeners = state.listeners.filter(
                (entry) => entry.handler || entry.type !== type || entry.listener !== listener
            );
        }
    }
    for (const [name, value] of Object.entries({ CONNECTING, OPEN, CLOSING, CLOSED })) {
        Object.defineProperty(WebSocket, name, { value, enumerable: true });
        Object.defineProperty(WebSocket.prototype, name, { value, enumerable: true });
    }
    for (const type of ['open', 'message', 'error', 'close']) {
        Object.defineProperty(WebSocket.prototype, `on${type}`, {
            get() {
                return sockets.get(this).handlers[type] || null;
            },
            set(value) {
                const state = sockets.get(this);
                if (typeof value !== 'function') {
                    state.handlers[type] = null;
                    state.listeners = state.listeners.filter((entry) => !(entry.handler && entry.type === type));
                    return;
                }
                if (!state.listeners.some((entry) => entry.handler && entry.type === type)) {
                    state.listeners.push({ type, handler: true });
                }
                state.handlers[type] = value;
            },
            configurable: true,
            enumerable: true,
        });
    }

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

    Object.assign(globalThis, {
        fetch,
        WebSocket,
        Headers,
        Request,
        Response,
        AbortController,
        AbortSignal,
        DOMException,
        URL,
        URLSearchParams,
        atob,
        btoa,
    });

    return { Headers };
});
