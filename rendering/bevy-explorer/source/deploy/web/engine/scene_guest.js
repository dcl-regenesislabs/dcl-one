// Hosts a scene in a wasm guest: a scene that is a wasm module, or a
// javascript scene inside the interpreter guest.
//
// The loop stays in sandbox_worker.js: this wraps the guest as the `{ onStart, onUpdate }` the
// loop already drives. The guest exports `dcl_on_start`, `dcl_on_update(dt)` and `dcl_resume`,
// each returning done, waiting or done-with-a-scene-error, and reaches the engine through the
// `dcl` imports below, which call the same scene runtime ops the `~system/*` modules call. A
// call that cannot answer at once returns a handle; its result is queued as an event and the
// guest is resumed to collect it. A call that answers as a stream gets items on its handle, then
// the stream's end, until it ends or the guest cancels it. A guest that notes where its
// script's time goes exports what begins and ends that too, and hands what it noted to an
// import only the engine's own guest has. The native host is
// crates/dcl_wasmtime/src/wasm_guest.rs.

const ABI_VERSION = 1;

const DONE = 0;
const WAITING = 1;
const SCENE_ERROR = 2;

const EVENT_RESULT = 0;
const EVENT_ERROR = 1;
const EVENT_ITEM = 2;

// the same bound a javascript scene's heap has on native
const MAX_GUEST_MEMORY_BYTES = 512 * 1024 * 1024;

/// A trap or a breach of the contract: unlike a scene error, it ends the scene.
export class GuestFatal extends Error {}

const errorText = (error) => String(error?.message ?? error);

function concat(chunks) {
  let length = 0;
  for (const chunk of chunks) length += chunk.length;
  const out = new Uint8Array(length);
  let at = 0;
  for (const chunk of chunks) {
    out.set(chunk, at);
    at += chunk.length;
  }
  return out;
}

// `code` is the scene's own module as bytes, or the compiled interpreter guest, which is also
// given the javascript `source` it is to run.
export async function createWasmGuest(code, ops, source, PageChannel) {
  // answers the guest has not collected yet: { handle, kind, payload }
  const events = [];
  // calls in flight: handle -> a promise that settles once its event is queued
  const pending = new Map();
  const cancelled = new Set();
  // streams that have not ended: handle -> the op's stream, which a cancel stops
  const streams = new Map();
  // what a waiting guest is woken by: an event, or a call settling
  let wake = () => {};
  let lastHandle = 0;
  // the response, or error text, of the last `call_sync`
  let syncResult = new Uint8Array(0);
  // what the guest handed over as it stopped noting where its script's time goes
  let noted;
  let memory;
  const started = performance.now();
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();

  const view = (ptr, len) => {
    ptr >>>= 0;
    len >>>= 0;
    if (ptr + len > memory.buffer.byteLength) {
      throw new GuestFatal("guest pointer out of bounds");
    }
    return new Uint8Array(memory.buffer, ptr, len);
  };

  const start = (call) => {
    const handle = ++lastHandle;
    const queued = call
      .then(
        (payload) => ({ handle, kind: EVENT_RESULT, payload }),
        (error) => ({ handle, kind: EVENT_ERROR, payload: encoder.encode(errorText(error)) })
      )
      .then((event) => {
        pending.delete(handle);
        if (!cancelled.delete(handle)) events.push(event);
        wake();
      });
    pending.set(handle, queued);
    return handle;
  };

  // An answer that is there already is on the queue before the call returns, so the guest has
  // it settled as the call comes back: what the page said while the scene was busy is then read
  // in one tick, not one message a tick.
  const settled = (payload) => {
    const handle = ++lastHandle;
    events.push({ handle, kind: EVENT_RESULT, payload });
    return handle;
  };

  // The op can hear an event while the guest is still in the call that made the stream, so each
  // is queued once the guest is off the stack, as a result is.
  const startStream = (method, request) => {
    const handle = ++lastHandle;
    const stream = ops.op_guest_stream(handle, method, request, (kind, payload) => {
      Promise.resolve().then(() => {
        if (!streams.has(handle)) return;
        if (kind !== EVENT_ITEM) {
          streams.get(handle).free();
          streams.delete(handle);
        }
        events.push({ handle, kind, payload });
        wake();
      });
    });
    streams.set(handle, stream);
    return handle;
  };

  // The scene's first message to the engine, which carries no CRDT, only the calls queued so
  // far. A scene queues calls as its code is first run, and waits for their answers before its
  // first update, so the message leaves once the guest first has something to receive or to
  // wait for, and no later than the end of its start: not before the guest is entered, when a
  // guest that is an interpreter has yet to run a line of the scene.
  let firstMessageSent = false;
  const firstMessage = () => {
    if (firstMessageSent) return;
    firstMessageSent = true;
    ops.op_crdt_send_to_renderer([]);
    // it drew on the tick's send allowance; give the start a full one
    ops.op_set_elapsed(0);
  };

  // The engine's CRDT messages each carry their own length, so they are handed over
  // concatenated.
  const receive = () => {
    firstMessage();
    return start(ops.op_crdt_recv_from_renderer().then(concat));
  };

  // The system scene's channel to the page (`PageChannel`, which only that scene is given) is a
  // BroadcastChannel in a browser, where the engine has no ops for it. The guest asks for the
  // three ops V8 has on native, as it asks for any op of the system scene's API: those are
  // answered here, over the channel the guest names, and never reach the host.
  const systemOp = PageChannel ? ops.op_guest_method("BevyExplorerApi/Op") : 0;
  const channels = new Map();
  const channel = (name) => {
    let known = channels.get(name);
    if (!known) {
      known = { channel: new PageChannel(name), said: [], waiting: undefined };
      known.channel.onmessage = (event) => {
        known.said.push(JSON.stringify(event.data));
        known.waiting?.();
      };
      channels.set(name, known);
    }
    return known;
  };
  const pageStreams = [];
  const json = (value) => encoder.encode(JSON.stringify(value));
  // the answer to one of the three, or undefined for any other op
  const pageOp = (method, request) => {
    if (method !== systemOp || systemOp === 0) return undefined;
    const [name, args] = JSON.parse(decoder.decode(request));
    switch (name) {
      case "op_bridge_to_page":
        channel(args[1]).channel.postMessage(JSON.parse(args[0]));
        return json(null);
      case "op_get_bridge_stream":
        return json(pageStreams.push(channel(args[0])));
      case "op_read_bridge_stream": {
        const known = pageStreams[args[0] - 1];
        if (!known) return json("");
        const next = () => json(known.said.shift());
        if (known.said.length > 0) return next();
        return new Promise((resolve) => {
          known.waiting = () => {
            known.waiting = undefined;
            resolve(next());
          };
        });
      }
      default:
        return undefined;
    }
  };

  const imports = {
    dcl: {
      method: (ptr, len) => ops.op_guest_method(decoder.decode(view(ptr, len))),
      call: (method, ptr, len) => {
        const request = view(ptr, len).slice();
        const page = pageOp(method, request);
        if (page !== undefined) return page instanceof Promise ? start(page) : settled(page);
        if (ops.op_guest_is_stream(method)) return startStream(method, request);
        return start(ops.op_guest_call(method, request));
      },
      call_sync: (method, ptr, len) => {
        try {
          const request = view(ptr, len).slice();
          syncResult = pageOp(method, request) ?? ops.op_guest_call_sync(method, request);
          return syncResult.length;
        } catch (error) {
          syncResult = encoder.encode(errorText(error));
          return -1;
        }
      },
      sync_take: (ptr, cap) => {
        if (cap >>> 0 >= syncResult.length) view(ptr, syncResult.length).set(syncResult);
        return syncResult.length;
      },
      cancel: (handle) => {
        const stream = streams.get(handle);
        if (stream) {
          // it stops where it is, and lets go of what it holds
          streams.delete(handle);
          stream.cancel();
          stream.free();
          for (let at = events.length - 1; at >= 0; at--) {
            if (events[at].handle === handle) events.splice(at, 1);
          }
          return;
        }
        const queued = events.findIndex((event) => event.handle === handle);
        if (queued >= 0) events.splice(queued, 1);
        else if (pending.has(handle)) cancelled.add(handle);
      },
      crdt_send: (ptr, len) => {
        firstMessage();
        ops.op_crdt_send_to_renderer(view(ptr, len).slice());
        return receive();
      },
      crdt_recv: () => receive(),
      event_peek: (out) => {
        const event = events[0];
        if (!event) return 0;
        const bytes = view(out, 12);
        const header = new DataView(bytes.buffer, bytes.byteOffset, 12);
        header.setInt32(0, event.handle, true);
        header.setUint32(4, event.kind, true);
        header.setUint32(8, event.payload.length, true);
        return 1;
      },
      event_take: (ptr, cap) => {
        const event = events[0];
        if (!event || event.payload.length > cap >>> 0) return -1;
        view(ptr, event.payload.length).set(event.payload);
        events.shift();
        return event.payload.length;
      },
      log: (level, ptr, len) => {
        const message = decoder.decode(view(ptr, len));
        if (level === 0) ops.op_log(message);
        else ops.op_error(message);
      },
      now_ms: () => performance.now() - started,
      unix_ms: () => Date.now(),
      random: (ptr, len) => {
        const out = view(ptr, len);
        // getRandomValues takes at most 64 KiB at a time
        for (let at = 0; at < out.length; at += 65536) {
          crypto.getRandomValues(out.subarray(at, at + 65536));
        }
      },
    },
  };

  // What only the guest shipped with the engine is given: a scene's own module that imports
  // from `dcl_engine` fails to instantiate, like any import outside `dcl`.
  if (source !== undefined) {
    const text = encoder.encode(source);
    imports.dcl_engine = {
      source_take: (ptr, cap) => {
        if (cap >>> 0 >= text.length) view(ptr, text.length).set(text);
        return text.length;
      },
      profile_put: (ptr, len) => {
        noted = view(ptr, len).slice();
      },
    };
  }

  // an import outside `dcl`, or one this host does not have, fails here
  const instantiated = await WebAssembly.instantiate(code, imports);
  // bytes answer with { module, instance }, a compiled module with the instance itself
  const instance = instantiated.instance ?? instantiated;
  const guest = instance.exports;
  memory = guest.memory;
  if (!(memory instanceof WebAssembly.Memory)) {
    throw new GuestFatal("the guest exports no memory");
  }

  // Anything thrown while the guest is on the stack is a trap as far as the scene goes.
  const enter = (entry) => {
    try {
      return entry();
    } catch (error) {
      throw error instanceof GuestFatal ? error : new GuestFatal(errorText(error));
    }
  };

  const version = enter(() => guest.dcl_abi_version());
  if (version !== ABI_VERSION) {
    throw new GuestFatal(
      `the scene is built for container version ${version}; this is ${ABI_VERSION}`
    );
  }

  // Run one entry point to completion, resuming the guest each time something it waits for is
  // ready. Rejects with a plain Error for a scene error the guest caught.
  const run = async (entry) => {
    let status = enter(entry);
    for (;;) {
      firstMessage();
      // the browser cannot cap a module's own memory, so it is checked as it is observed
      if (memory.buffer.byteLength > MAX_GUEST_MEMORY_BYTES) {
        throw new GuestFatal("the scene exceeded its memory limit");
      }
      if (status === DONE) return;
      if (status === SCENE_ERROR) throw new Error("the scene reported an error");
      if (status !== WAITING) throw new GuestFatal(`the scene returned status ${status}`);
      if (events.length > 0) {
        throw new GuestFatal("the scene is waiting but left events uncollected");
      }
      while (events.length === 0) {
        if (pending.size === 0 && streams.size === 0) {
          throw new GuestFatal("the scene is waiting with no call outstanding");
        }
        await new Promise((resolve) => (wake = resolve));
      }
      status = enter(() => guest.dcl_resume());
    }
  };

  return {
    // this host sends the scene's first message itself, at the point described above
    sendsFirstMessage: true,
    onStart: () => run(() => guest.dcl_on_start()),
    onUpdate: (dt) => run(() => guest.dcl_on_update(dt)),
    // Begins the guest's noting of where its script's time goes, a stack each `intervalMs` of
    // it, and ends it, answering with what it noted. Both between entry points; neither is
    // there for a guest that notes nothing.
    ...(guest.dcl_profile_start &&
      guest.dcl_profile_stop && {
        profileStart: (intervalMs) => enter(() => guest.dcl_profile_start(intervalMs)),
        profileStop: () => {
          noted = undefined;
          enter(() => guest.dcl_profile_stop());
          return noted;
        },
      }),
  };
}
