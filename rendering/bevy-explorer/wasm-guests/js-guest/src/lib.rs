//! PROOF OF CONCEPT. The scene container guest the engine runs JavaScript scenes in: QuickJS,
//! and the scene's bundle handed to it by the host.
//!
//! It is a guest like any other: it exports the four entry points and reaches the engine
//! through the `dcl` imports. The one thing it has that a scene's own binary may not is the
//! `dcl_engine` import, which is how it is given the scene to run.
//!
//! Rust owns the interpreter, the bridge between its promises and the container's events, and
//! the conversion between a call's objects and its messages (`api`). Everything a scene sees
//! (`require`, the `~system/*` modules, `console`) is `prelude.js`, `fetch`, `WebSocket` and
//! the web platform around them are `web.js`, and `Intl` is `intl.js`, which asks the host.

use std::{cell::RefCell, collections::HashMap};

use prost_reflect::MessageDescriptor;
use rquickjs::{
    context::EvalOptions, function::Rest, promise::PromiseState, Array, Atom, CatchResultExt,
    Context, Ctx, Exception, Function, Object, Persistent, Promise, Runtime, TypedArray, Value,
};

#[link(wasm_import_module = "dcl")]
extern "C" {
    fn method(name_ptr: *const u8, name_len: usize) -> i32;
    fn call(method: i32, req_ptr: *const u8, req_len: usize) -> i32;
    fn call_sync(method: i32, req_ptr: *const u8, req_len: usize) -> i32;
    fn sync_take(ptr: *mut u8, cap: usize) -> i32;
    fn cancel(handle: i32);
    fn crdt_send(ptr: *const u8, len: usize) -> i32;
    fn crdt_recv() -> i32;
    fn event_peek(out_ptr: *mut u32) -> i32;
    fn event_take(ptr: *mut u8, cap: usize) -> i32;
    fn log(level: i32, ptr: *const u8, len: usize);
    fn now_ms() -> f64;
    fn unix_ms() -> f64;
}

// Only a guest shipped with the engine is given these: a scene's own binary that asks for them
// never starts.
#[link(wasm_import_module = "dcl_engine")]
extern "C" {
    /// The scene's JavaScript. Answers with its length, and copies it if `cap` is enough.
    fn source_take(ptr: *mut u8, cap: usize) -> i32;
}

const DONE: i32 = 0;
const PENDING: i32 = 1;
const SCENE_ERROR: i32 = 2;

const EVENT_RESULT: u32 = 0;
const EVENT_ERROR: u32 = 1;
const EVENT_ITEM: u32 = 2;
const EVENT_END: u32 = 3;

// Deep recursion has to end in a RangeError the scene can catch, not in a trap. QuickJS counts
// this module's own stack (4 MiB, build.rs), but each call also takes more than that again of
// the host's stack, which runs out first if this is generous: a browser gives wasm about 1 MiB
// and no way to ask for more. 256 KiB is about 950 calls deep.
const JS_STACK_BYTES: usize = 256 * 1024;

mod api;
mod component_bytes;
#[cfg(feature = "reuse-copies")]
mod copies;
mod decode;
mod ecs;
mod input;
mod intl;
mod number;
mod receive;
mod store;
mod tween;
mod ui;
mod ui_props;

type Callback = Persistent<Function<'static>>;

// A call a promise is waiting on: resolve, reject, and the message its result is, when it is
// one (the CRDT exchange answers with bytes).
type Waiting = (Callback, Callback, Option<MessageDescriptor>);

struct Guest {
    // owns the interpreter; the context below keeps it alive too
    _runtime: Runtime,
    context: Context,
    start: Callback,
    update: Callback,
}

thread_local! {
    static GUEST: RefCell<Option<Guest>> = const { RefCell::new(None) };
    static WAITING: RefCell<HashMap<i32, Waiting>> = RefCell::new(HashMap::new());
    // calls answering as a stream: who hears each, and the message its items are
    static STREAMS: RefCell<HashMap<i32, (Callback, MessageDescriptor)>> = RefCell::new(HashMap::new());
    // the promise of the entry point the host is waiting on
    static ENTRY: RefCell<Option<Persistent<Promise<'static>>>> = const { RefCell::new(None) };
    // promises that were rejected with nothing listening, and why
    static UNHEARD: RefCell<Vec<(Persistent<Value<'static>>, String)>> = const { RefCell::new(Vec::new()) };
}

/// The one import QuickJS's C side needs: microseconds since the unix epoch. Defined here so
/// the module asks its host for nothing outside `dcl`.
#[no_mangle]
pub extern "C" fn __rquickjs_host_now_us() -> f64 {
    unsafe { unix_ms() * 1000.0 }
}

fn log_error(message: &str) {
    unsafe { log(1, message.as_ptr(), message.len()) }
}

pub(crate) fn bytes<'a>(array: &'a TypedArray<'_, u8>) -> &'a [u8] {
    // no JavaScript runs while the slice is alive: each caller hands it straight to an import
    unsafe { array.as_bytes() }.unwrap_or(&[])
}

// MEASUREMENT ONLY (design document 7.11): transforms written straight from native code, to
// see what a tick costs when the SDK's own bookkeeping and serialising are not interpreted.
thread_local! {
    static SINK: RefCell<(Vec<u8>, HashMap<u32, u32>)> = RefCell::new((Vec::new(), HashMap::new()));
}

const TRANSFORM_COMPONENT: u32 = 1;

// One CRDT "put" of a Transform: ten floats and no parent.
fn sink_transform(entity: u32, values: &[f32; 10]) {
    SINK.with(|sink| {
        let (out, timestamps) = &mut *sink.borrow_mut();
        let timestamp = timestamps.entry(entity).or_insert(0);
        *timestamp += 1;
        for word in [24 + 44, 1, entity, TRANSFORM_COMPONENT, *timestamp, 44] {
            out.extend_from_slice(&word.to_le_bytes());
        }
        for value in values {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&0u32.to_le_bytes());
    });
}

/// A promise settled by the event the host delivers for `handle`.
fn waiting_on<'js>(
    ctx: &Ctx<'js>,
    handle: i32,
    result: Option<MessageDescriptor>,
) -> rquickjs::Result<Promise<'js>> {
    let (promise, resolve, reject) = Promise::new(ctx)?;
    let waiting = (
        Persistent::save(ctx, resolve),
        Persistent::save(ctx, reject),
        result,
    );
    WAITING.with(|all| all.borrow_mut().insert(handle, waiting));
    Ok(promise)
}

/// A method of the scene API, called with an object. Answers with the reply's object when
/// `sync`, and otherwise with a promise of it.
fn call_method<'js>(
    ctx: Ctx<'js>,
    name: String,
    body: Value<'js>,
    sync: bool,
) -> rquickjs::Result<Value<'js>> {
    api::API.with(|api| {
        let throw = |message: &str| Exception::throw_message(&ctx, message);
        let Some(method) = api.method(&name) else {
            return Err(throw(&format!("{name} is not a method of the scene API")));
        };
        let id = method.id(&name);
        if id == 0 {
            return Err(throw(&format!("{name} is not implemented by this host")));
        }
        if method.streams {
            return Err(throw(&format!("{name} answers as a stream")));
        }
        let request = method.request(&ctx, &body)?;
        if !sync {
            let handle = unsafe { call(id, request.as_ptr(), request.len()) };
            let promise = waiting_on(&ctx, handle, Some(method.output.clone()))?;
            // A call that needed no waiting has its answer on the queue already (the host
            // puts it there as the queue is looked at), and its promise is settled before the
            // scene has it: what awaits it then takes its turn among what is waiting to run
            // from here, as it does in V8, where such a call comes back settled.
            take_events(&ctx);
            return Ok(promise.into_value());
        }
        match answered_at_once(id, &request) {
            Ok(reply) => api::reply(&ctx, &method.output, &reply),
            Err(error) => Err(throw(&error)),
        }
    })
}

/// A method called with its request's bytes as they are and answered with its reply's, for a
/// service whose messages are not the scene API's (the system scene's, which are JSON). Answers
/// with the bytes when `sync`, and otherwise with a promise of them.
fn call_raw<'js>(
    ctx: Ctx<'js>,
    name: String,
    request: TypedArray<'js, u8>,
    sync: bool,
) -> rquickjs::Result<Value<'js>> {
    let throw = |message: &str| Exception::throw_message(&ctx, message);
    let id = unsafe { method(name.as_ptr(), name.len()) };
    if id == 0 {
        return Err(throw(&format!("{name} is not implemented by this host")));
    }
    let request = bytes(&request);
    if !sync {
        let handle = unsafe { call(id, request.as_ptr(), request.len()) };
        let promise = waiting_on(&ctx, handle, None)?;
        // as `call_method` does: an answer that needed no waiting settles before the scene has it
        take_events(&ctx);
        return Ok(promise.into_value());
    }
    match answered_at_once(id, request) {
        Ok(reply) => TypedArray::new(ctx.clone(), reply).map(|bytes| bytes.into_value()),
        Err(error) => Err(throw(&error)),
    }
}

/// A call answered before it returns: the reply's bytes, or the host's error as text.
pub(crate) fn answered_at_once(id: i32, request: &[u8]) -> Result<Vec<u8>, String> {
    let len = unsafe { call_sync(id, request.as_ptr(), request.len()) };
    // on an error (-1) the text is left behind; `sync_take` reports its length
    let size = if len >= 0 {
        len
    } else {
        unsafe { sync_take(std::ptr::null_mut(), 0) }
    };
    let mut buffer = vec![0u8; size.max(0) as usize];
    unsafe { sync_take(buffer.as_mut_ptr(), buffer.len()) };
    if len >= 0 {
        Ok(buffer)
    } else {
        Err(String::from_utf8_lossy(&buffer).into_owned())
    }
}

/// A method that answers as a stream, called with an object. Answers with the call's handle,
/// which names it to `cancel` and to the methods that act on what it opened. `listener` hears
/// `('item', object)` for each item, then `('end')`, or `('error', message)` in place of the
/// rest; nothing after a cancel.
fn call_stream<'js>(
    ctx: Ctx<'js>,
    name: String,
    body: Value<'js>,
    listener: Function<'js>,
) -> rquickjs::Result<i32> {
    api::API.with(|api| {
        let throw = |message: &str| Exception::throw_message(&ctx, message);
        let Some(method) = api.method(&name) else {
            return Err(throw(&format!("{name} is not a method of the scene API")));
        };
        if !method.streams {
            return Err(throw(&format!("{name} does not answer as a stream")));
        }
        let id = method.id(&name);
        if id == 0 {
            return Err(throw(&format!("{name} is not implemented by this host")));
        }
        let request = method.request(&ctx, &body)?;
        let handle = unsafe { call(id, request.as_ptr(), request.len()) };
        let heard = (Persistent::save(&ctx, listener), method.output.clone());
        STREAMS.with(|streams| streams.borrow_mut().insert(handle, heard));
        Ok(handle)
    })
}

/// Hand a stream's event to its listener. False when `handle` is not a stream's.
fn deliver(ctx: &Ctx<'_>, handle: i32, kind: u32, payload: &[u8]) -> bool {
    let heard = STREAMS.with(|streams| {
        let mut streams = streams.borrow_mut();
        match kind {
            EVENT_ITEM => streams.get(&handle).cloned(),
            _ => streams.remove(&handle),
        }
    });
    let Some((listener, message)) = heard else {
        return false;
    };
    let delivered = listener.restore(ctx).and_then(|listener| match kind {
        EVENT_ITEM => {
            let item = api::reply(ctx, &message, payload)?;
            listener.call::<_, ()>(("item", item))
        }
        EVENT_END => listener.call::<_, ()>(("end",)),
        _ => listener.call::<_, ()>(("error", String::from_utf8_lossy(payload).into_owned())),
    });
    if let Err(error) = delivered.catch(ctx) {
        log_error(&format!("could not deliver a stream's event: {error}"));
    }
    true
}

fn install<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<()> {
    let dcl = Object::new(ctx.clone())?;

    // what a cooperating SDK finds as `ecs` on `~system/EngineApi`
    let core = Object::new(ctx.clone())?;
    core.set("component", Function::new(ctx.clone(), ecs::take)?)?;
    core.set("updates", Function::new(ctx.clone(), ecs::updates)?)?;
    core.set("receive", Function::new(ctx.clone(), ecs::receive)?)?;
    core.set("timestamps", Function::new(ctx.clone(), ecs::timestamps)?)?;
    core.set("notify", Function::new(ctx.clone(), ecs::notify)?)?;
    core.set("flush", Function::new(ctx.clone(), ecs::flush)?)?;
    core.set("bytes", Function::new(ctx.clone(), ecs::value_bytes)?)?;
    core.set("differs", Function::new(ctx.clone(), ecs::differs)?)?;
    core.set("builtWith", Function::new(ctx.clone(), ecs::built_with)?)?;
    core.set("force", Function::new(ctx.clone(), ecs::force)?)?;
    core.set("hold", Function::new(ctx.clone(), ecs::hold)?)?;
    // and under it, the user interface rendered natively
    let interface = Object::new(ctx.clone())?;
    interface.set("start", Function::new(ctx.clone(), ui::start)?)?;
    interface.set("render", Function::new(ctx.clone(), ui::render)?)?;
    interface.set("mark", Function::new(ctx.clone(), ui::mark)?)?;
    interface.set("callback", Function::new(ctx.clone(), ui::callback)?)?;
    interface.set("reported", Function::new(ctx.clone(), ui::reported)?)?;
    core.set("ui", interface)?;
    // and the pointer results counted as they arrive
    core.set("input", input::install(ctx)?)?;
    // and which tweens there is anything to look at
    core.set("tween", tween::install(ctx)?)?;
    // and the components' values and changed sets, kept as tables
    core.set("store", store::install(ctx)?)?;
    // and what the engine sends back, dealt with as far as the core can
    core.set("receiving", receive::install(ctx)?)?;
    dcl.set("ecs", core)?;

    dcl.set("services", Function::new(ctx.clone(), api::services)?)?;
    dcl.set("callMethod", Function::new(ctx.clone(), call_method)?)?;
    dcl.set("callStream", Function::new(ctx.clone(), call_stream)?)?;
    dcl.set("callRaw", Function::new(ctx.clone(), call_raw)?)?;
    dcl.set(
        "cancel",
        Function::new(ctx.clone(), |handle: i32| {
            STREAMS.with(|streams| streams.borrow_mut().remove(&handle));
            unsafe { cancel(handle) }
        })?,
    )?;
    dcl.set(
        "crdtSend",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, data: TypedArray<'js, u8>| {
            let data = bytes(&data);
            waiting_on(&ctx, unsafe { crdt_send(data.as_ptr(), data.len()) }, None)
        })?,
    )?;
    dcl.set(
        "crdtRecv",
        Function::new(ctx.clone(), |ctx: Ctx<'js>| {
            waiting_on(&ctx, unsafe { crdt_recv() }, None)
        })?,
    )?;
    dcl.set(
        "log",
        Function::new(ctx.clone(), |level: i32, message: String| unsafe {
            log(level, message.as_ptr(), message.len())
        })?,
    )?;
    dcl.set("now", Function::new(ctx.clone(), || unsafe { now_ms() })?)?;
    dcl.set(
        "decode",
        Function::new(ctx.clone(), |text: TypedArray<'js, u8>| {
            String::from_utf8_lossy(bytes(&text)).into_owned()
        })?,
    )?;
    dcl.set(
        "encode",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, text: String| {
            TypedArray::new(ctx, text.into_bytes())
        })?,
    )?;
    // measurement only: what the interpreter has allocated
    dcl.set(
        "memory",
        Function::new(ctx.clone(), |ctx: Ctx<'js>| {
            let mut usage = std::mem::MaybeUninit::<rquickjs::qjs::JSMemoryUsage>::zeroed();
            let usage = unsafe {
                let runtime = rquickjs::qjs::JS_GetRuntime(ctx.as_raw().as_ptr());
                rquickjs::qjs::JS_ComputeMemoryUsage(runtime, usage.as_mut_ptr());
                usage.assume_init()
            };
            format!(
                "{} KiB in {} objects",
                usage.malloc_size / 1024,
                usage.obj_count
            )
        })?,
    )?;
    // measurement only: see `sink_transform`
    dcl.set(
        "putTransform",
        Function::new(ctx.clone(), |entity: u32, values: Rest<f64>| {
            let mut floats = [0f32; 10];
            for (float, value) in floats.iter_mut().zip(values.0) {
                *float = value as f32;
            }
            sink_transform(entity, &floats);
        })?,
    )?;
    dcl.set(
        "putTransformObjects",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, first: u32, objects: Array<'js>| -> rquickjs::Result<()> {
                let atom = |name| Atom::from_str(ctx.clone(), name);
                let (x, y, z, w) = (atom("x")?, atom("y")?, atom("z")?, atom("w")?);
                let (position, rotation, scale) =
                    (atom("position")?, atom("rotation")?, atom("scale")?);
                for (index, object) in objects.iter::<Object>().enumerate() {
                    let object = object?;
                    let p: Object = object.get(position.clone())?;
                    let r: Object = object.get(rotation.clone())?;
                    let s: Object = object.get(scale.clone())?;
                    let read = |from: &Object<'js>, key: &Atom<'js>| -> rquickjs::Result<f32> {
                        Ok(from.get::<_, f64>(key.clone())? as f32)
                    };
                    let values = [
                        read(&p, &x)?,
                        read(&p, &y)?,
                        read(&p, &z)?,
                        read(&r, &x)?,
                        read(&r, &y)?,
                        read(&r, &z)?,
                        read(&r, &w)?,
                        read(&s, &x)?,
                        read(&s, &y)?,
                        read(&s, &z)?,
                    ];
                    sink_transform(first + index as u32, &values);
                }
                Ok(())
            },
        )?,
    )?;
    dcl.set(
        "flushSink",
        Function::new(ctx.clone(), |ctx: Ctx<'js>| {
            let out = SINK.with(|sink| std::mem::take(&mut sink.borrow_mut().0));
            waiting_on(&ctx, unsafe { crdt_send(out.as_ptr(), out.len()) }, None)
        })?,
    )?;
    dcl.set(
        "source",
        Function::new(ctx.clone(), || {
            let mut source = vec![0u8; unsafe { source_take(std::ptr::null_mut(), 0) } as usize];
            unsafe { source_take(source.as_mut_ptr(), source.len()) };
            String::from_utf8_lossy(&source).into_owned()
        })?,
    )?;
    dcl.set(
        "evaluate",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, source: String, name: String| {
                let mut options = EvalOptions::default();
                options.strict = false;
                options.filename = Some(name);
                ctx.eval_with_options::<Value, _>(source, options)
            },
        )?,
    )?;

    let mut options = EvalOptions::default();
    options.filename = Some("web.js".to_owned());
    let web: Function = ctx.eval_with_options(include_str!("web.js"), options)?;
    dcl.set("web", web)?;

    ctx.globals().set("__dcl", dcl)
}

fn boot() -> Result<Guest, String> {
    let runtime = Runtime::new().map_err(|e| e.to_string())?;
    runtime.set_max_stack_size(JS_STACK_BYTES);
    #[cfg(feature = "no-cycle-gc")]
    runtime.set_gc_threshold(usize::MAX);
    // A rejection nothing listens to is reported once the interpreter has run all it can
    // (`drive`), unless something has started listening by then.
    runtime.set_host_promise_rejection_tracker(Some(Box::new(|ctx, promise, reason, heard| {
        UNHEARD.with(|unheard| {
            let mut unheard = unheard.borrow_mut();
            if heard {
                unheard.retain(|(other, _)| {
                    other.clone().restore(&ctx).ok().as_ref() != Some(&promise)
                });
                return;
            }
            let mut text = reason
                .get::<rquickjs::convert::Coerced<String>>()
                .map_or("a value that has no text".to_owned(), |text| text.0);
            let stack = reason
                .as_object()
                .and_then(|error| error.get::<_, String>("stack").ok());
            if let Some(stack) = stack {
                text = format!("{text}\n{stack}");
            }
            unheard.push((Persistent::save(&ctx, promise), text));
        })
    })));
    let context = Context::full(&runtime).map_err(|e| e.to_string())?;
    let (start, update) = context
        .with(|ctx| {
            install(&ctx)?;
            let mut options = EvalOptions::default();
            options.filename = Some("prelude.js".to_owned());
            let entries: Object = ctx.eval_with_options(include_str!("prelude.js"), options)?;
            intl::install(&ctx)?;
            let start: Function = entries.get("start")?;
            let update: Function = entries.get("update")?;
            Ok((
                Persistent::save(&ctx, start),
                Persistent::save(&ctx, update),
            ))
        })
        .map_err(|e: rquickjs::Error| e.to_string())?;
    Ok(Guest {
        _runtime: runtime,
        context,
        start,
        update,
    })
}

/// Settle the promise of every call whose event has arrived. Returns how many there were.
fn take_events(ctx: &Ctx<'_>) -> usize {
    let mut taken = 0;
    loop {
        let mut header = [0u32; 3];
        if unsafe { event_peek(header.as_mut_ptr()) } == 0 {
            return taken;
        }
        taken += 1;
        let [handle, kind, len] = header;
        let mut payload = vec![0u8; len as usize];
        unsafe { event_take(payload.as_mut_ptr(), payload.len()) };
        if deliver(ctx, handle as i32, kind, &payload) || kind > EVENT_ERROR {
            continue;
        }
        let Some((resolve, reject, result)) =
            WAITING.with(|waiting| waiting.borrow_mut().remove(&(handle as i32)))
        else {
            continue;
        };
        // the reply to the core's own send stays in the core, for an SDK that asked
        // (`receive.rs`), and whoever waits on the send is told of an empty one
        let kept = receive::awaited(handle as i32);
        let settled = if kind == EVENT_RESULT {
            let value = match &result {
                Some(message) => api::reply(ctx, message, &payload),
                None if kept => {
                    receive::reply(std::mem::take(&mut payload));
                    TypedArray::new(ctx.clone(), Vec::<u8>::new()).map(|bytes| bytes.into_value())
                }
                None => TypedArray::new(ctx.clone(), payload).map(|bytes| bytes.into_value()),
            };
            match (value.catch(ctx), reject.clone().restore(ctx)) {
                (Ok(value), _) => resolve
                    .restore(ctx)
                    .and_then(|resolve| resolve.call::<_, ()>((value,))),
                // a reply that is not the message it should be
                (Err(error), Ok(reject)) => {
                    Exception::from_message(ctx.clone(), &error.to_string())
                        .and_then(|error| reject.call::<_, ()>((error,)))
                }
                (Err(_), Err(error)) => Err(error),
            }
        } else {
            reject.restore(ctx).and_then(|reject| {
                let error =
                    Exception::from_message(ctx.clone(), &String::from_utf8_lossy(&payload))?;
                reject.call::<_, ()>((error,))
            })
        };
        if let Err(error) = settled.catch(ctx) {
            log_error(&format!("could not deliver a result: {error}"));
        }
    }
}

// Runs whatever the interpreter can run now, then reports on the entry point's promise.
fn drive(ctx: &Ctx<'_>) -> i32 {
    loop {
        let taken = take_events(ctx);
        while ctx.execute_pending_job() {}
        if taken == 0 {
            break;
        }
    }

    let entry = ENTRY.with(|entry| entry.borrow_mut().take());
    // the entry point's own rejection is the scene error reported below
    let entry_value = entry
        .clone()
        .and_then(|entry| entry.restore(ctx).ok())
        .map(|entry| entry.into_value());
    for (promise, reason) in UNHEARD.with(|unheard| std::mem::take(&mut *unheard.borrow_mut())) {
        if promise.restore(ctx).ok() != entry_value {
            log_error(&format!("ERROR Unhandled promise rejection: {reason}"));
        }
    }
    let Some(entry) = entry else {
        return DONE;
    };
    let promise = match entry.clone().restore(ctx) {
        Ok(promise) => promise,
        Err(error) => {
            log_error(&error.to_string());
            return SCENE_ERROR;
        }
    };
    match promise.state() {
        PromiseState::Pending => {
            ENTRY.with(|slot| *slot.borrow_mut() = Some(entry));
            PENDING
        }
        PromiseState::Resolved => DONE,
        PromiseState::Rejected => {
            if let Some(Err(error)) = promise.result::<Value>().map(|result| result.catch(ctx)) {
                log_error(&error.to_string());
            }
            SCENE_ERROR
        }
    }
}

// Calls an entry function of the prelude, which answers with a promise, and drives it.
fn enter<'js, A>(pick: fn(&Guest) -> &Callback, arguments: A) -> i32
where
    A: for<'a> rquickjs::function::IntoArgs<'a>,
{
    GUEST.with(|guest| {
        let guest = guest.borrow();
        let Some(guest) = guest.as_ref() else {
            return SCENE_ERROR;
        };
        guest.context.with(|ctx| {
            let promise = pick(guest)
                .clone()
                .restore(&ctx)
                .and_then(|function| function.call::<_, Promise>(arguments));
            match promise.catch(&ctx) {
                Ok(promise) => {
                    ENTRY.with(|entry| *entry.borrow_mut() = Some(Persistent::save(&ctx, promise)));
                }
                Err(error) => {
                    log_error(&error.to_string());
                    return SCENE_ERROR;
                }
            }
            drive(&ctx)
        })
    })
}

#[no_mangle]
pub extern "C" fn dcl_abi_version() -> i32 {
    1
}

#[no_mangle]
pub extern "C" fn dcl_on_start() -> i32 {
    std::panic::set_hook(Box::new(|info| {
        log_error(&format!("js guest panicked: {info}"))
    }));
    match boot() {
        Ok(guest) => GUEST.with(|slot| *slot.borrow_mut() = Some(guest)),
        Err(error) => {
            // without an interpreter there is no scene: trap, which ends it
            panic!("could not start the interpreter: {error}");
        }
    }
    enter(|guest| &guest.start, ())
}

#[no_mangle]
pub extern "C" fn dcl_on_update(dt: f64) -> i32 {
    enter(|guest| &guest.update, (dt,))
}

#[no_mangle]
pub extern "C" fn dcl_resume() -> i32 {
    GUEST.with(|guest| match guest.borrow().as_ref() {
        Some(guest) => guest.context.with(|ctx| drive(&ctx)),
        None => SCENE_ERROR,
    })
}
