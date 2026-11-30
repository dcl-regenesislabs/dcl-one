//! Runs a scene in a wasm guest: a scene that is a wasm module, or a javascript scene inside
//! the interpreter guest.
//!
//! The loop stays here, in the host: the guest only exports `dcl_on_start`, `dcl_on_update` and
//! `dcl_resume`, each returning done, waiting or done-with-a-scene-error, and reaches the engine
//! through the `dcl` imports below. A call that cannot answer at once returns a handle; its
//! result is queued as an event, and the guest is resumed to collect it. A call that answers as
//! a stream gets items on its handle, then the stream's end, until it ends or the guest cancels
//! it. The tick contract is the one `dcl_deno` enforces for a javascript scene in V8.

use std::{
    any::{Any, TypeId},
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    future::Future,
    pin::Pin,
    rc::Rc,
    time::{Duration, Instant},
};

use bevy::log::{debug, error, info};
use common::structs::{GlobalCrdtStateUpdate, SceneJsFile};
use dcl_js::{
    begin_tick, end_start,
    engine::{crdt_send_to_renderer, op_crdt_recv_from_renderer},
    guest_api,
    http::HttpClient,
    init_state,
    intl::{IntlFailure, IntlHost},
    local_storage::LocalStorage,
    web_socket::WebSocketClient,
    CommunicatedWithRenderer, CrdtSendsThisTick, KillFlag, State,
};
use dcl_types::{
    interface::{crdt_context::CrdtContext, CrdtComponentInterfaces, CrdtStore},
    RendererResponse, SceneResourceCounters, SceneResponse, SceneResponseSender,
};
use futures_util::{
    stream::{self, AbortHandle, SelectAll},
    FutureExt, Stream, StreamExt,
};
use once_cell::sync::Lazy;
use system_bridge::SystemApi;
use tokio::sync::mpsc::UnboundedReceiver;
use wasmtime::{
    bail, format_err, Caller, Config, Engine, Extern, GuestProfiler, Linker, Module, Store,
    StoreLimits, StoreLimitsBuilder, TypedFunc, UpdateDeadline,
};

use crate::{fetch, stats, thread_cpu_us, websocket, KILL_FLAGS};

const ABI_VERSION: i32 = 1;

const DONE: i32 = 0;
const WAITING: i32 = 1;
const SCENE_ERROR: i32 = 2;

const EVENT_RESULT: u32 = 0;
const EVENT_ERROR: u32 = 1;
const EVENT_ITEM: u32 = 2;
const EVENT_END: u32 = 3;

// the same bound a javascript scene's heap has
const MAX_GUEST_MEMORY_BYTES: usize = 512 * 1024 * 1024;

const MAX_GUEST_STACK_BYTES: usize = 4 * 1024 * 1024;

// How often a running guest is interrupted to check its kill flag.
const EPOCH_INTERVAL: Duration = Duration::from_millis(100);

// For finding where a guest's time goes: with `DCL_GUEST_PROFILE` naming a file, a guest's
// stack is sampled every millisecond it runs and written there, in the Firefox profiler's
// format, when its scene ends. A guest built without its names stripped gives readable frames.
const SAMPLE_INTERVAL: Duration = Duration::from_millis(1);

fn sampling() -> Option<std::path::PathBuf> {
    std::env::var_os("DCL_GUEST_PROFILE").map(Into::into)
}

struct Sampler {
    profiler: Option<GuestProfiler>,
    path: std::path::PathBuf,
    last: Instant,
}

impl Drop for Sampler {
    fn drop(&mut self) {
        let written = std::fs::File::create(&self.path)
            .map_err(wasmtime::Error::from)
            .and_then(|file| self.profiler.take().unwrap().finish(file));
        if let Err(e) = written {
            error!("guest profile not written to {:?}: {e:?}", self.path);
        }
    }
}

static ENGINE: Lazy<Engine> = Lazy::new(|| {
    let mut config = Config::new();
    config.epoch_interruption(true);
    // an interpreter recurses as deeply as the script it runs; scene threads have 8 MiB
    config.max_wasm_stack(MAX_GUEST_STACK_BYTES);
    // unused, but checked against the line above
    config.async_stack_size(MAX_GUEST_STACK_BYTES);
    let engine = Engine::new(&config).expect("wasm engine");
    let ticker = engine.clone();
    std::thread::Builder::new()
        .name("wasm scene epoch".to_owned())
        .spawn(move || loop {
            std::thread::sleep(if sampling().is_some() {
                SAMPLE_INTERVAL
            } else {
                EPOCH_INTERVAL
            });
            ticker.increment_epoch();
        })
        .expect("epoch thread");
    engine
});

/// What a scene thread runs.
pub(crate) enum Code {
    /// The scene itself is a wasm module.
    Scene(Vec<u8>),
    /// The scene is javascript, run by the interpreter guest.
    Interpreter(Module),
}

/// A file of the scene runtime (`just scene-runtime` builds them into `assets/scene-runtime`),
/// looked for where the client's other built assets are: under the working directory for a
/// packaged run, the checkout for a `cargo run` from anywhere, and beside the executable.
#[cfg(not(feature = "embed-scene-runtime"))]
fn runtime_file(name: &str) -> Option<std::path::PathBuf> {
    let mut roots = vec![
        std::path::PathBuf::from("."),
        std::path::PathBuf::from(concat!(
            env!("DCL_ONE_ROOT"),
            "/rendering/bevy-explorer/source"
        )),
    ];
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
    {
        roots.push(dir);
    }
    roots
        .into_iter()
        .map(|root| root.join("assets/scene-runtime").join(name))
        .find(|file| file.is_file())
}

/// What a file of the scene runtime holds, with a name for where it is from.
type RuntimeFile = (String, std::io::Result<std::borrow::Cow<'static, [u8]>>);

/// A file of the scene runtime, read from where it is found.
#[cfg(not(feature = "embed-scene-runtime"))]
fn runtime(name: &str) -> Option<RuntimeFile> {
    let path = runtime_file(name)?;
    Some((
        format!("{path:?}"),
        std::fs::read(&path).map(std::borrow::Cow::Owned),
    ))
}

/// A file of the scene runtime as this executable carries it: the files that were in
/// `assets/scene-runtime` when it was built. Nothing on disk is looked at, so a packaged
/// client runs scenes in the guest it was built with wherever it is started from.
#[cfg(feature = "embed-scene-runtime")]
fn runtime(name: &str) -> Option<RuntimeFile> {
    macro_rules! carried {
        ($file:literal) => {
            include_bytes!(concat!(
                env!("DCL_ONE_ROOT"),
                "/rendering/bevy-explorer/source/assets/scene-runtime/",
                $file
            ))
            .as_slice()
        };
    }
    let bytes: &'static [u8] = match name {
        "js_guest.wasm" => carried!("js_guest.wasm"),
        "tables.txt" => carried!("tables.txt"),
        "library.js" => carried!("library.js"),
        _ => return None,
    };
    Some((
        format!("{name}, carried in this executable"),
        Ok(std::borrow::Cow::Borrowed(bytes)),
    ))
}

/// The guest javascript scenes run in: the scene runtime's `js_guest.wasm`, compiled once for
/// the process.
pub(crate) fn interpreter() -> Option<Module> {
    static INTERPRETER: Lazy<Option<Module>> = Lazy::new(|| {
        let Some((from, wasm)) = runtime("js_guest.wasm") else {
            error!("no interpreter guest (assets/scene-runtime/js_guest.wasm): build it with `just scene-runtime`");
            return None;
        };
        let module = wasm
            .map_err(wasmtime::Error::from)
            .and_then(|wasm| Module::new(&ENGINE, wasm));
        match module {
            Ok(module) => {
                info!("javascript scenes run in the interpreter guest {from}");
                Some(module)
            }
            Err(e) => {
                error!("the interpreter guest {from} cannot be used: {e:?}");
                None
            }
        }
    });
    INTERPRETER.clone()
}

/// What rewrites a deployed scene's javascript onto the interpreter guest's native core
/// (`scene-runtime/scene_rewrite`): from the scene runtime's `tables.txt`, what it has learnt
/// of each SDK, and `library.js`, the library it puts in an SDK's place. Read once for the
/// process.
fn rewriter() -> Option<&'static scene_rewrite::Rewriter> {
    static REWRITER: Lazy<Option<scene_rewrite::Rewriter>> = Lazy::new(|| {
        let files = runtime("tables.txt").zip(runtime("library.js"));
        let Some(((tables, tables_read), (library, library_read))) = files else {
            info!("javascript scenes run as they are: there are no tables and library to rewrite them with (`just scene-runtime` builds them)");
            return None;
        };
        let text = |from: &str, read: std::io::Result<std::borrow::Cow<'static, [u8]>>| {
            let bytes = read.map_err(|error| format!("{from}: {error}"))?;
            String::from_utf8(bytes.into_owned()).map_err(|error| format!("{from}: {error}"))
        };
        let opened = text(&tables, tables_read).and_then(|tables_text| {
            scene_rewrite::Rewriter::of(&tables_text, &text(&library, library_read)?)
        });
        match opened {
            Ok(rewriter) => {
                info!("javascript scenes are rewritten onto the native core ({tables}, {library})");
                Some(rewriter)
            }
            Err(e) => {
                error!("javascript scenes cannot be rewritten onto the native core: {e}");
                None
            }
        }
    });
    REWRITER.as_ref()
}

/// A scene's javascript as the interpreter guest is to run it: rewritten onto the native core
/// where that is configured and the bundle is of an SDK the rewrite knows, and as it is
/// otherwise. And whether it was rewritten.
pub(crate) fn for_the_interpreter(
    scene_js: SceneJsFile,
    scene: &CrdtContext,
) -> (SceneJsFile, bool) {
    let Some(rewriter) = rewriter() else {
        return (scene_js, false);
    };
    let (hash, title) = (&scene.hash, &scene.title);
    let start = Instant::now();
    match rewriter.rewrite(&scene_js.0) {
        Ok(rewritten) => {
            // with the methods of a library it carries that were replaced, as the web host says
            let mut found = rewritten.versions;
            found.extend(rewritten.carried);
            info!(
                "[{hash}] {title}: rewritten onto the native core in {:?}, as sdk {} ({} -> {} bytes)",
                start.elapsed(),
                found.join(", "),
                scene_js.0.len(),
                rewritten.text.len()
            );
            (SceneJsFile(std::sync::Arc::new(rewritten.text)), true)
        }
        Err(why) => {
            info!("[{hash}] {title}: {why} ({:?})", start.elapsed());
            (scene_js, false)
        }
    }
}

/// The scene's state, as the shared ops expect it. The javascript host keeps the same things
/// in deno's `OpState`.
#[derive(Default)]
struct GuestState(HashMap<TypeId, Box<dyn Any>>);

impl State for GuestState {
    fn borrow<T: 'static>(&self) -> &T {
        self.try_borrow().expect("absent from scene state")
    }
    fn try_borrow<T: 'static>(&self) -> Option<&T> {
        self.0
            .get(&TypeId::of::<T>())
            .and_then(|value| value.downcast_ref())
    }
    fn borrow_mut<T: 'static>(&mut self) -> &mut T {
        self.try_borrow_mut().expect("absent from scene state")
    }
    fn try_borrow_mut<T: 'static>(&mut self) -> Option<&mut T> {
        self.0
            .get_mut(&TypeId::of::<T>())
            .and_then(|value| value.downcast_mut())
    }
    fn has<T: 'static>(&self) -> bool {
        self.0.contains_key(&TypeId::of::<T>())
    }
    fn put<T: 'static>(&mut self, value: T) {
        self.0.insert(TypeId::of::<T>(), Box::new(value));
    }
    fn take<T: 'static>(&mut self) -> T {
        self.try_take().expect("absent from scene state")
    }
    fn try_take<T: 'static>(&mut self) -> Option<T> {
        self.0
            .remove(&TypeId::of::<T>())
            .and_then(|value| value.downcast().ok())
            .map(|value| *value)
    }
}

struct Event {
    handle: i32,
    kind: u32,
    payload: Vec<u8>,
}

type Events = Pin<Box<dyn Stream<Item = Event>>>;

struct Host {
    state: Rc<RefCell<GuestState>>,
    // calls in flight: the event that answers each, or a stream's items and its end
    pending: SelectAll<Events>,
    // answers the guest has not collected yet
    events: VecDeque<Event>,
    // answers that were ready as their call was made: the guest's once it next looks
    answered: Vec<Event>,
    first_message_sent: bool,
    // calls whose answer is to be dropped
    cancelled: HashSet<i32>,
    // streams that have not ended, which a cancel stops
    streams: HashMap<i32, AbortHandle>,
    last_handle: i32,
    // the response, or error text, of the last `call_sync`
    sync_result: Vec<u8>,
    limits: StoreLimits,
    started: Instant,
    sampler: Option<Sampler>,
    // what the guest handed over as it stopped noting where its script's time goes
    noted: Option<Vec<u8>>,
}

impl Host {
    fn start(&mut self, call: impl Future<Output = Result<Vec<u8>, String>> + 'static) -> i32 {
        self.last_handle += 1;
        let handle = self.last_handle;
        let call = stream::once(async move {
            match call.await {
                Ok(payload) => Event {
                    handle,
                    kind: EVENT_RESULT,
                    payload,
                },
                Err(error) => Event {
                    handle,
                    kind: EVENT_ERROR,
                    payload: error.into_bytes(),
                },
            }
        });
        self.begin(Box::pin(call));
        handle
    }

    /// A call that answers as a stream, given its handle: an event per item, then one for its
    /// end, or a single error in place of the rest.
    fn start_stream(&mut self, call: impl FnOnce(i32) -> guest_api::Items) -> i32 {
        self.last_handle += 1;
        let handle = self.last_handle;
        let items = stream::unfold(Some(call(handle)), move |items| async move {
            let mut items = items?;
            Some(match items.next().await {
                Some(Ok(payload)) => (
                    Event {
                        handle,
                        kind: EVENT_ITEM,
                        payload,
                    },
                    Some(items),
                ),
                Some(Err(error)) => (
                    Event {
                        handle,
                        kind: EVENT_ERROR,
                        payload: error.into_bytes(),
                    },
                    None,
                ),
                None => (
                    Event {
                        handle,
                        kind: EVENT_END,
                        payload: Vec::new(),
                    },
                    None,
                ),
            })
        });
        let (items, abort) = stream::abortable(items);
        self.streams.insert(handle, abort);
        self.begin(Box::pin(items));
        handle
    }

    // A call starts when it is made, as an op does in the JavaScript runtime: what it asks of
    // the engine leaves now, ahead of whatever the scene sends next. Answers that need no
    // waiting are kept aside until the guest next looks at the event queue (`event_peek`) or
    // waits, so that the queue only ever grows when the guest asks or is not running: the
    // guest then has such an answer in the turn it asked in, as the JavaScript runtime settles
    // an op that is ready at once.
    fn begin(&mut self, mut call: Events) {
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            match call.as_mut().poll_next(&mut context) {
                std::task::Poll::Ready(Some(event)) => self.answered.push(event),
                std::task::Poll::Ready(None) => return,
                std::task::Poll::Pending => return self.pending.push(call),
            }
        }
    }

    /// Stop a call's answer reaching the guest: a stream stops where it is, and lets go of
    /// what it holds; a single result is dropped as it arrives.
    fn cancel(&mut self, handle: i32) {
        self.events.retain(|event| event.handle != handle);
        match self.streams.remove(&handle) {
            Some(stream) => {
                stream.abort();
                self.answered.retain(|event| event.handle != handle);
            }
            None => {
                self.cancelled.insert(handle);
            }
        }
    }

    /// The scene's first message to the engine, which carries no CRDT, only the calls queued so
    /// far. A scene queues calls as its code is first run, and waits for their answers before
    /// its first update, so the message leaves once the guest first has something to receive
    /// or to wait for, and no later than the end of its start: not before the guest is entered,
    /// when a guest that is an interpreter has yet to run a line of the scene.
    fn first_message(&mut self) {
        if !std::mem::replace(&mut self.first_message_sent, true) {
            crdt_send_to_renderer(self.state.clone(), &[]);
            // it drew on the tick's send allowance; give the start a full one
            self.state.borrow_mut().try_take::<CrdtSendsThisTick>();
        }
    }

    // The engine's CRDT messages each carry their own length, so they are handed over
    // concatenated.
    fn receive(&mut self) -> i32 {
        self.first_message();
        let state = self.state.clone();
        self.start(async move { Ok(op_crdt_recv_from_renderer(state).await.concat()) })
    }

    fn queue(&mut self, event: Event) {
        if matches!(event.kind, EVENT_ERROR | EVENT_END) {
            self.streams.remove(&event.handle);
        }
        if !self.cancelled.remove(&event.handle) {
            self.events.push_back(event);
        }
    }

    // Move the answers that were ready as their calls were made onto the event queue.
    fn collect_answered(&mut self) {
        for event in std::mem::take(&mut self.answered) {
            self.queue(event);
        }
    }

    // Move every call that has already finished onto the event queue, without waiting.
    fn collect_finished(&mut self) {
        self.collect_answered();
        while let Some(Some(event)) = self.pending.next().now_or_never() {
            self.queue(event);
        }
    }
}

fn memory<'a>(caller: &'a mut Caller<'_, Host>) -> wasmtime::Result<(&'a mut [u8], &'a mut Host)> {
    let Some(Extern::Memory(memory)) = caller.get_export("memory") else {
        bail!("the guest exports no memory");
    };
    Ok(memory.data_and_store_mut(caller))
}

fn range(ptr: i32, len: i32) -> std::ops::Range<usize> {
    let start = ptr as u32 as usize;
    start..start.saturating_add(len as u32 as usize)
}

fn read(data: &[u8], ptr: i32, len: i32) -> wasmtime::Result<&[u8]> {
    data.get(range(ptr, len))
        .ok_or_else(|| format_err!("guest pointer out of bounds"))
}

fn write(data: &mut [u8], ptr: i32, bytes: &[u8]) -> wasmtime::Result<()> {
    data.get_mut(range(ptr, bytes.len() as i32))
        .ok_or_else(|| format_err!("guest pointer out of bounds"))?
        .copy_from_slice(bytes);
    Ok(())
}

fn imports(linker: &mut Linker<Host>) -> wasmtime::Result<()> {
    linker.func_wrap(
        "dcl",
        "method",
        |mut caller: Caller<'_, Host>, ptr: i32, len: i32| -> wasmtime::Result<i32> {
            let (data, _) = memory(&mut caller)?;
            let name = std::str::from_utf8(read(data, ptr, len)?)?;
            Ok(guest_api::method_id(name))
        },
    )?;
    linker.func_wrap(
        "dcl",
        "call",
        |mut caller: Caller<'_, Host>, method: i32, ptr: i32, len: i32| -> wasmtime::Result<i32> {
            let (data, host) = memory(&mut caller)?;
            let request = read(data, ptr, len)?.to_vec();
            let state = host.state.clone();
            Ok(match guest_api::is_stream(method) {
                true => {
                    host.start_stream(|handle| guest_api::stream(state, handle, method, request))
                }
                false => host.start(guest_api::call(state, method, request)),
            })
        },
    )?;
    linker.func_wrap(
        "dcl",
        "call_sync",
        |mut caller: Caller<'_, Host>, method: i32, ptr: i32, len: i32| -> wasmtime::Result<i32> {
            let (data, host) = memory(&mut caller)?;
            let request = read(data, ptr, len)?.to_vec();
            Ok(
                match guest_api::call_sync(host.state.clone(), method, request) {
                    Ok(response) => {
                        host.sync_result = response;
                        host.sync_result.len() as i32
                    }
                    Err(error) => {
                        host.sync_result = error.into_bytes();
                        -1
                    }
                },
            )
        },
    )?;
    linker.func_wrap(
        "dcl",
        "sync_take",
        |mut caller: Caller<'_, Host>, ptr: i32, cap: i32| -> wasmtime::Result<i32> {
            let (data, host) = memory(&mut caller)?;
            if cap as u32 as usize >= host.sync_result.len() {
                write(data, ptr, &host.sync_result)?;
            }
            Ok(host.sync_result.len() as i32)
        },
    )?;
    linker.func_wrap(
        "dcl",
        "cancel",
        |mut caller: Caller<'_, Host>, handle: i32| caller.data_mut().cancel(handle),
    )?;
    linker.func_wrap(
        "dcl",
        "crdt_send",
        |mut caller: Caller<'_, Host>, ptr: i32, len: i32| -> wasmtime::Result<i32> {
            let (data, host) = memory(&mut caller)?;
            host.first_message();
            crdt_send_to_renderer(host.state.clone(), read(data, ptr, len)?);
            Ok(host.receive())
        },
    )?;
    linker.func_wrap("dcl", "crdt_recv", |mut caller: Caller<'_, Host>| {
        caller.data_mut().receive()
    })?;
    linker.func_wrap(
        "dcl",
        "event_peek",
        |mut caller: Caller<'_, Host>, out: i32| -> wasmtime::Result<i32> {
            let (data, host) = memory(&mut caller)?;
            host.collect_answered();
            let Some(event) = host.events.front() else {
                return Ok(0);
            };
            let mut header = [0u8; 12];
            header[0..4].copy_from_slice(&event.handle.to_le_bytes());
            header[4..8].copy_from_slice(&event.kind.to_le_bytes());
            header[8..12].copy_from_slice(&(event.payload.len() as u32).to_le_bytes());
            write(data, out, &header)?;
            Ok(1)
        },
    )?;
    linker.func_wrap(
        "dcl",
        "event_take",
        |mut caller: Caller<'_, Host>, ptr: i32, cap: i32| -> wasmtime::Result<i32> {
            let (data, host) = memory(&mut caller)?;
            let fits = host
                .events
                .front()
                .is_some_and(|event| event.payload.len() <= cap as u32 as usize);
            if !fits {
                return Ok(-1);
            }
            let event = host.events.pop_front().unwrap();
            write(data, ptr, &event.payload)?;
            Ok(event.payload.len() as i32)
        },
    )?;
    linker.func_wrap(
        "dcl",
        "log",
        |mut caller: Caller<'_, Host>, level: i32, ptr: i32, len: i32| -> wasmtime::Result<()> {
            let (data, host) = memory(&mut caller)?;
            let message = String::from_utf8_lossy(read(data, ptr, len)?).into_owned();
            // a scene that fails every tick is ended before the engine is handed its log
            #[cfg(test)]
            if level != 0 {
                eprintln!("scene error: {message}");
            }
            if level == 0 {
                dcl_js::op_log(host.state.clone(), message);
            } else {
                dcl_js::op_error(host.state.clone(), message);
            }
            Ok(())
        },
    )?;
    linker.func_wrap("dcl", "now_ms", |caller: Caller<'_, Host>| {
        caller.data().started.elapsed().as_secs_f64() * 1000.0
    })?;
    linker.func_wrap("dcl", "unix_ms", || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |elapsed| elapsed.as_secs_f64() * 1000.0)
    })?;
    linker.func_wrap(
        "dcl",
        "random",
        |mut caller: Caller<'_, Host>, ptr: i32, len: i32| -> wasmtime::Result<()> {
            let (data, _) = memory(&mut caller)?;
            let out = data
                .get_mut(range(ptr, len))
                .ok_or_else(|| format_err!("guest pointer out of bounds"))?;
            getrandom::fill(out).map_err(|e| format_err!("no entropy: {e}"))
        },
    )?;
    Ok(())
}

// What only the guest shipped with the engine is given. A scene's own module that imports from
// `dcl_engine` fails to link, like any import outside `dcl`.
fn engine_imports(linker: &mut Linker<Host>) -> wasmtime::Result<()> {
    linker.func_wrap(
        "dcl_engine",
        "source_take",
        |mut caller: Caller<'_, Host>, ptr: i32, cap: i32| -> wasmtime::Result<i32> {
            let (data, host) = memory(&mut caller)?;
            let source = host.state.borrow().borrow::<SceneJsFile>().0.clone();
            if cap as u32 as usize >= source.len() {
                write(data, ptr, source.as_bytes())?;
            }
            Ok(source.len() as i32)
        },
    )?;
    linker.func_wrap(
        "dcl_engine",
        "profile_put",
        |mut caller: Caller<'_, Host>, ptr: i32, len: i32| -> wasmtime::Result<()> {
            let (data, host) = memory(&mut caller)?;
            host.noted = Some(read(data, ptr, len)?.to_vec());
            Ok(())
        },
    )?;
    Ok(())
}

/// What answers a scene's `Intl` here: ICU4X, with the formatters it makes kept for the scene.
/// Where a scene names no locale it gets the player's language, as the engine tells the scene
/// it (the one chosen in the settings, or the system's), and follows a change of it. Until the
/// engine has, and for the time zone, it gets `defaults`, or the user's own, as the system has
/// them, when there are none.
fn intl_from_icu(defaults: Option<intl_host::Defaults>) -> IntlHost {
    use dcl_js::host_proto::IntlError;
    let defaults = defaults.unwrap_or_else(|| intl_host::Defaults {
        locale: platform::system_language().unwrap_or("en-US".to_owned()),
        time_zone: intl_host::system_time_zone(),
    });
    let mut host = intl_host::Host::new(defaults);
    IntlHost::new(move |request, language| {
        if let Some(language) = language {
            host.set_locale(language);
        }
        host.answer(request).map_err(|failure| IntlFailure {
            error: match failure.kind {
                intl_host::ErrorKind::RangeError => IntlError::IeRangeError,
                intl_host::ErrorKind::TypeError => IntlError::IeTypeError,
                intl_host::ErrorKind::Error => IntlError::IeError,
            },
            message: failure.message,
        })
    })
}

struct Guest {
    store: Store<Host>,
    memory: Option<wasmtime::Memory>,
    on_start: TypedFunc<(), i32>,
    on_update: TypedFunc<f64, i32>,
    resume: TypedFunc<(), i32>,
    // what begins and ends the guest's noting of where its script's time goes, where it has any
    profile_start: Option<TypedFunc<f64, ()>>,
    profile_stop: Option<TypedFunc<(), ()>>,
    kill_flag: KillFlag,
}

impl Guest {
    fn new(
        code: Code,
        state: Rc<RefCell<GuestState>>,
        kill_flag: KillFlag,
    ) -> wasmtime::Result<Self> {
        let mut linker = Linker::new(&ENGINE);
        imports(&mut linker)?;
        let module = match code {
            Code::Scene(wasm) => Module::new(&ENGINE, wasm)?,
            Code::Interpreter(module) => {
                engine_imports(&mut linker)?;
                module
            }
        };

        let sampler = match sampling() {
            Some(path) => Some(Sampler {
                profiler: Some(GuestProfiler::new(
                    &ENGINE,
                    "guest",
                    SAMPLE_INTERVAL,
                    [("guest".to_owned(), module.clone())],
                )?),
                path,
                last: Instant::now(),
            }),
            None => None,
        };
        let mut store = Store::new(
            &ENGINE,
            Host {
                state,
                pending: SelectAll::new(),
                events: VecDeque::new(),
                answered: Vec::new(),
                first_message_sent: false,
                cancelled: HashSet::new(),
                streams: HashMap::new(),
                last_handle: 0,
                sync_result: Vec::new(),
                limits: StoreLimitsBuilder::new()
                    .memory_size(MAX_GUEST_MEMORY_BYTES)
                    .build(),
                started: Instant::now(),
                sampler,
                noted: None,
            },
        );
        store.limiter(|host| &mut host.limits);
        // A guest that never returns is stopped here: the kill flag is the only way out of
        // running wasm.
        store.set_epoch_deadline(1);
        let killed = kill_flag.clone();
        store.epoch_deadline_callback(move |mut store| {
            if killed.killed() {
                bail!("scene killed");
            }
            if let Some(mut sampler) = store.data_mut().sampler.take() {
                let now = Instant::now();
                if let Some(profiler) = sampler.profiler.as_mut() {
                    profiler.sample(&store, now - sampler.last);
                }
                sampler.last = now;
                store.data_mut().sampler = Some(sampler);
            }
            Ok(UpdateDeadline::Continue(1))
        });

        // an import outside `dcl`, or one this host does not have, fails here
        let instance = linker.instantiate(&mut store, &module)?;
        let version = instance
            .get_typed_func::<(), i32>(&mut store, "dcl_abi_version")?
            .call(&mut store, ())?;
        if version != ABI_VERSION {
            bail!("the scene is built for container version {version}; this is {ABI_VERSION}");
        }
        Ok(Self {
            memory: instance.get_memory(&mut store, "memory"),
            on_start: instance.get_typed_func(&mut store, "dcl_on_start")?,
            on_update: instance.get_typed_func(&mut store, "dcl_on_update")?,
            resume: instance.get_typed_func(&mut store, "dcl_resume")?,
            profile_start: instance
                .get_typed_func(&mut store, "dcl_profile_start")
                .ok(),
            profile_stop: instance.get_typed_func(&mut store, "dcl_profile_stop").ok(),
            store,
            kill_flag,
        })
    }

    /// Tells the guest what the engine's request for a profile has come to after an update.
    fn profile(&mut self, state: &RefCell<GuestState>) -> wasmtime::Result<()> {
        let step = dcl_js::profile::step(&mut *state.borrow_mut());
        match (step, &self.profile_start, &self.profile_stop) {
            (dcl_js::profile::Step::Start, Some(start), _) => {
                start.call(&mut self.store, dcl_js::profile::INTERVAL_MS)
            }
            (dcl_js::profile::Step::Stop, _, Some(stop)) => {
                stop.call(&mut self.store, ())?;
                let noted = self.store.data_mut().noted.take();
                dcl_js::profile::done(&mut *state.borrow_mut(), noted);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// The guest's memory, for the scene's statistics: all of it counts as used, since what the
    /// guest's own allocator has free inside it is not the host's to see.
    fn memory(&self) -> stats::Memory {
        stats::Memory {
            used: self
                .memory
                .map_or(0, |memory| memory.data_size(&self.store) as u64),
            limit: MAX_GUEST_MEMORY_BYTES as u64,
            external: 0,
        }
    }

    /// Run one entry point to completion, resuming the guest each time something it waits for
    /// is ready. `Ok(true)` is a scene error the guest caught; `Err` ends the scene.
    fn run(
        &mut self,
        runtime: &tokio::runtime::Runtime,
        enter: impl FnOnce(&mut Self) -> wasmtime::Result<i32>,
    ) -> wasmtime::Result<bool> {
        // results that arrived since the last entry are there for the guest from the start
        self.store.data_mut().collect_finished();
        let mut status = enter(self)?;
        loop {
            self.store.data_mut().first_message();
            match status {
                DONE => return Ok(false),
                SCENE_ERROR => return Ok(true),
                WAITING => {
                    let host = self.store.data_mut();
                    if !host.events.is_empty() {
                        bail!("the scene is waiting but left events uncollected");
                    }
                    host.collect_finished();
                    while host.events.is_empty() {
                        // a socket keeps its call outstanding for as long as it is open, so the
                        // wait gives way to the kill flag
                        let next = tokio::time::timeout(EPOCH_INTERVAL, host.pending.next());
                        match runtime.block_on(next) {
                            Ok(Some(event)) => host.queue(event),
                            Ok(None) => bail!("the scene is waiting with no call outstanding"),
                            Err(_) if self.kill_flag.killed() => bail!("scene killed"),
                            Err(_) => (),
                        }
                    }
                    host.collect_finished();
                    status = self.resume.call(&mut self.store, ())?;
                }
                other => bail!("the scene returned status {other}"),
            }
        }
    }
}

/// A scene for a thread to run: its code, what the engine knows of it, and the channels
/// between the two.
pub(crate) struct SceneStart {
    pub code: Code,
    pub initial_crdt_store: CrdtStore,
    pub scene_context: CrdtContext,
    pub storage_root: String,
    pub scene_js: SceneJsFile,
    /// `scene_js` is not the scene's javascript as it was built (`for_the_interpreter`)
    pub rewritten: bool,
    pub crdt_component_interfaces: CrdtComponentInterfaces,
    pub thread_sx: SceneResponseSender,
    pub thread_rx: UnboundedReceiver<RendererResponse>,
    pub global_update_receiver: tokio::sync::broadcast::Receiver<GlobalCrdtStateUpdate>,
    pub super_user: Option<tokio::sync::mpsc::UnboundedSender<SystemApi>>,
    pub scene_origin: bevy::prelude::Vec3,
}

/// What a scene reaches outside the engine, for a test to put its own in the place of.
#[derive(Default)]
pub(crate) struct Outside {
    /// what the scene's permitted requests are sent through: the network when `None`
    pub network: Option<HttpClient>,
    /// what the scene's permitted sockets are opened through: the network when `None`
    pub sockets: Option<WebSocketClient>,
    /// the locale and time zone the scene's `Intl` falls back on: the user's own when `None`
    pub intl_defaults: Option<intl_host::Defaults>,
    /// what the scene's `localStorage` keeps: its file's when `None`
    pub storage: Option<LocalStorage>,
}

pub(crate) fn scene_thread(start: SceneStart, outside: Outside) {
    let SceneStart {
        code,
        initial_crdt_store,
        scene_context,
        storage_root,
        scene_js,
        rewritten,
        crdt_component_interfaces,
        thread_sx,
        thread_rx,
        global_update_receiver,
        super_user,
        scene_origin,
    } = start;
    let Outside {
        network,
        sockets,
        intl_defaults,
        storage,
    } = outside;
    let scene_id = scene_context.scene_id;
    let storage = storage.unwrap_or_else(|| crate::local_storage::of_scene(&storage_root));
    let kill_flag = KillFlag::default();
    KILL_FLAGS
        .lock()
        .unwrap()
        .insert(scene_id, kill_flag.clone());

    let state = Rc::new(RefCell::new(GuestState::default()));
    init_state(
        &mut *state.borrow_mut(),
        initial_crdt_store,
        scene_context,
        storage_root,
        scene_js,
        crdt_component_interfaces,
        thread_sx,
        thread_rx,
        global_update_receiver,
        super_user,
        scene_origin,
        kill_flag.clone(),
    );
    let network = network.unwrap_or_else(|| fetch::guest::network(&*state.borrow()));
    let http = dcl_js::request_policy::client(Rc::downgrade(&state), network);
    state.borrow_mut().put(http);
    let web_socket = websocket::guest::client(&state, sockets);
    state.borrow_mut().put(web_socket);
    state.borrow_mut().put(intl_from_icu(intl_defaults));
    state.borrow_mut().put(storage);
    let fail = |message: String| {
        error!("[{scene_id:?}] {message}: shutting down");
        let _ = state
            .borrow_mut()
            .take::<SceneResponseSender>()
            .try_send(SceneResponse::Error(message));
    };

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .enable_io()
        .build()
        .unwrap();
    let _in_runtime = runtime.enter();

    // The first interval includes every startup operation counted below.
    let metrics_started = Instant::now();
    let mut last_stats = metrics_started;

    let mut guest = match Guest::new(code, state.clone(), kill_flag.clone()) {
        Ok(guest) => guest,
        Err(e) => return fail(format!("wasm scene failed to load: {e:?}")),
    };
    debug!("[{scene_id:?}] wasm scene loaded");
    if guest.profile_start.is_some() && guest.profile_stop.is_some() {
        state.borrow_mut().put(dcl_js::profile::KeepsProfile {
            runs_as_built: !rewritten,
        });
    }

    let run_start = thread_cpu_us();
    let result = guest.run(&runtime, |guest| guest.on_start.call(&mut guest.store, ()));
    state
        .borrow_mut()
        .borrow_mut::<SceneResourceCounters>()
        .run_us += thread_cpu_us().saturating_sub(run_start);
    end_start(&mut *state.borrow_mut());
    // a scene unloaded while it starts is stopped by its kill flag, which is not a failure
    if kill_flag.killed() {
        debug!("[{scene_id:?}] scene loop exiting");
        return;
    }
    if let Err(e) = result {
        return fail(format!("on_start: {e:?}"));
    }

    // lifetime scene-error count; only gates the log cap
    let mut reported_errors = 0;
    // consecutive ticks that never reached the renderer interface functions
    let mut silent_ticks = 0;
    loop {
        let dt = begin_tick(&mut *state.borrow_mut());

        let run_start = thread_cpu_us();
        let result = guest.run(&runtime, |guest| guest.on_update.call(&mut guest.store, dt));
        let cpu_us = thread_cpu_us().saturating_sub(run_start);
        {
            let mut guard = state.borrow_mut();
            let counters = guard.borrow_mut::<SceneResourceCounters>();
            counters.run_us += cpu_us;
            counters.updates_completed += 1;
            counters.update_errors += u64::from(!matches!(result, Ok(false)));
            counters.record_update_cpu(cpu_us);
        }
        // Only completed work publishes a sample. A hung update leaves a gap.
        if last_stats.elapsed() >= stats::INTERVAL {
            let memory = guest.memory();
            let mut guard = state.borrow_mut();
            let open = websocket::guest::open_sockets(&*guard);
            stats::report(&mut *guard, memory, open, metrics_started);
            last_stats = Instant::now();
        }

        if kill_flag.killed() {
            debug!("[{scene_id:?}] scene loop exiting");
            return;
        }

        match result {
            // a trap, or a breach of the contract: unlike a scene error there is no knowing
            // what state the guest is in
            Err(e) => return fail(format!("{e:?}")),
            Ok(true) => {
                reported_errors += 1;
                if reported_errors <= 10 {
                    error!("[{scene_id:?}] scene error in on_update");
                    if reported_errors == 10 {
                        error!("[{scene_id:?}] not logging any further scene errors.")
                    }
                }
            }
            Ok(false) => (),
        }
        if let Err(e) = guest.profile(&state) {
            return fail(format!("profile: {e:?}"));
        }

        if state
            .borrow_mut()
            .try_take::<CommunicatedWithRenderer>()
            .is_some()
        {
            silent_ticks = 0;
        } else {
            silent_ticks += 1;
        }
        if silent_ticks >= 10 {
            return fail("no renderer interaction for 10 consecutive ticks".to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::rpc::{ReadFileResponse, RpcCall};
    use dcl_types::{scene_response_channel, SceneCensus, SceneId};

    // Where the guests and the scenes these tests run are: each is built there first.
    const GUESTS: &str = concat!(
        env!("DCL_ONE_ROOT"),
        "/rendering/bevy-explorer/scene-runtime"
    );

    type Channels = (
        CrdtContext,
        SceneResponseSender,
        UnboundedReceiver<RendererResponse>,
        tokio::sync::broadcast::Receiver<GlobalCrdtStateUpdate>,
        // the scene's copy of the engine's components, as it starts
        CrdtStore,
    );

    /// Plays the engine's part for the scene thread `run` starts: answers each tick and the
    /// scene's file reads from `files`. Returns what the scene logged over `ticks` ticks, and
    /// how long each tick's response took to arrive.
    fn play_engine_for(
        run: impl FnOnce(Channels) + Send + 'static,
        files: &[(&str, Vec<u8>)],
        ticks: usize,
    ) -> (Vec<String>, Vec<Duration>) {
        let played = play(run, files, ticks);
        (played.logs, played.times)
    }

    struct Played {
        logs: Vec<String>,
        times: Vec<Duration>,
        /// What each tick sent the engine, as `sent_lines` writes it.
        sent: Vec<Vec<String>>,
        /// What the scene ended with, if it ended (which only an engine that `expects_an_end`
        /// lets pass).
        ended: Option<String>,
        /// Each report of its statistics the scene made.
        stats: Vec<SceneResourceCounters>,
        /// The scene's reply to the engine's request for a profile, if it made one.
        profile: Option<Result<dcl_types::SceneProfile, String>>,
    }

    /// Every component the SDK defines, so that nothing a scene sends is set aside as unknown.
    fn every_component() -> CrdtComponentInterfaces {
        CrdtComponentInterfaces(
            (1..3000)
                .map(|id| {
                    (
                        dcl_component::SceneComponentId(id),
                        dcl_component::CrdtType::LWW_ANY,
                    )
                })
                .collect(),
        )
    }

    /// What a scene sent the engine in one tick: the entities it made and removed, the
    /// components it wrote (in a fixed order: a scene may write them in any), and the engine
    /// calls it queued (in the order it made them).
    fn sent_lines(
        census: &SceneCensus,
        crdt: &CrdtStore,
        calls: &dcl_types::RpcCalls,
    ) -> Vec<String> {
        let hex = |data: &[u8]| {
            data.iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };
        let mut lines = Vec::new();
        for (what, entities) in [("born", &census.born), ("died", &census.died)] {
            lines.extend(entities.iter().map(|entity| format!("{what} {entity}")));
        }
        for (component, state) in &crdt.lww {
            for entity in &state.updates {
                let entry = &state.last_write[entity];
                let value = match entry.is_some {
                    true => hex(&entry.data),
                    false => "deleted".to_owned(),
                };
                lines.push(format!(
                    "put {entity} component {} at {}: {value}",
                    component.0, entry.timestamp.0
                ));
            }
        }
        for (component, state) in &crdt.go {
            for (entity, values) in &state.0 {
                lines.extend(values.iter().map(|value| {
                    format!(
                        "append {entity} component {}: {}",
                        component.0,
                        hex(&value.data)
                    )
                }));
            }
        }
        lines.sort();
        lines.extend(calls.iter().map(|call| {
            let call = format!("{call:?}");
            let name = call
                .split(|c: char| !c.is_alphanumeric())
                .next()
                .unwrap_or("");
            format!("call {name}")
        }));
        lines
    }

    /// A value appended to a grow-only component of an entity, as an engine tells a scene of it:
    /// a pointer result, say.
    fn append<T: dcl_component::ToDclWriter>(
        store: &mut CrdtStore,
        component: dcl_component::SceneComponentId,
        entity: dcl_component::SceneEntityId,
        value: &T,
    ) {
        let mut bytes = Vec::new();
        dcl_component::DclWriter::new(&mut bytes).write(value);
        store.force_update(
            component,
            dcl_component::CrdtType::GO_ANY,
            entity,
            Some(&mut dcl_component::DclReader::new(&bytes)),
        );
    }

    /// A last-write-wins component's value for an entity, as an engine tells a scene of it.
    /// A scene takes it for news only when `timestamp` is past the last it heard for the two.
    fn put<T: dcl_component::ToDclWriter>(
        store: &mut CrdtStore,
        component: dcl_component::SceneComponentId,
        entity: dcl_component::SceneEntityId,
        timestamp: u32,
        value: &T,
    ) {
        let mut bytes = Vec::new();
        dcl_component::DclWriter::new(&mut bytes).write(value);
        store.try_update(
            component,
            dcl_component::CrdtType::LWW_ANY,
            entity,
            dcl_component::SceneCrdtTimestamp(timestamp),
            Some(&mut dcl_component::DclReader::new(&bytes)),
        );
    }

    /// A last-write-wins component taken from an entity, as an engine tells a scene of it.
    fn remove(
        store: &mut CrdtStore,
        component: dcl_component::SceneComponentId,
        entity: dcl_component::SceneEntityId,
        timestamp: u32,
    ) {
        store.try_update(
            component,
            dcl_component::CrdtType::LWW_ANY,
            entity,
            dcl_component::SceneCrdtTimestamp(timestamp),
            None,
        );
    }

    /// The engine's side of a run.
    #[derive(Default)]
    struct Engine {
        /// The scene's files, for `readFile`.
        files: Vec<(String, Vec<u8>)>,
        /// What the scene's copy of the engine's components holds as the scene starts, for
        /// what a scene may read before its first tick: the player, when one has signed in.
        starts_with: Option<CrdtStore>,
        /// What the engine tells the scene with its first answer: the realm, the player and
        /// whatever else a method reads from the scene's copy of the engine's components.
        tells: Option<CrdtStore>,
        /// Answers the other calls the scene makes of the engine. One it does not answer fails
        /// in the scene, as its reply channel closes.
        answer: Option<Box<dyn FnMut(RpcCall)>>,
        /// What the engine tells the scene later on, as what a player does reaches it: each
        /// with the answer of that number, the first answer being 0 (`tells` goes with that
        /// one). A scene hears of it as its next tick begins. `says` and `kills` fill these.
        later: Vec<(usize, CrdtStore, SceneCensus)>,
        /// The scene is one that ends itself (it throws every tick, say, and its host gives it
        /// up): the run stops there, where otherwise that fails the test.
        expects_an_end: bool,
        /// Pause between answering the calls that came with a tick and replying to the tick,
        /// as is done after a call made part-way through one: V8 ends an update as soon as it
        /// has the tick's reply, and an answer that arrives with it waits for a later update,
        /// one or two on, by how its thread is scheduled. With the pause V8 has the answer in
        /// the tick the call left in, which is where the guest has it. For a scene nobody here
        /// wrote, which awaits what it awaits.
        answers_ahead_of_the_tick: bool,
        /// Ask the scene where its script's time goes, ahead of the answer of that number,
        /// over that many milliseconds of its time.
        profiles: Option<(usize, u32)>,
    }

    impl Engine {
        fn with_files(files: &[(&str, Vec<u8>)]) -> Self {
            Self {
                files: files
                    .iter()
                    .map(|(name, content)| (name.to_string(), content.clone()))
                    .collect(),
                ..Default::default()
            }
        }

        fn later(&mut self, answer: usize) -> &mut (usize, CrdtStore, SceneCensus) {
            let at = match self.later.iter().position(|(when, ..)| *when == answer) {
                Some(at) => at,
                None => {
                    let nothing = SceneCensus {
                        born: Default::default(),
                        died: Default::default(),
                    };
                    self.later.push((answer, CrdtStore::default(), nothing));
                    self.later.len() - 1
                }
            };
            &mut self.later[at]
        }

        /// The store that goes with the answer of that number, to add to: a value appended to
        /// a grow-only component (`append`) or a last-write-wins component's value (`put`).
        fn says(&mut self, answer: usize) -> &mut CrdtStore {
            &mut self.later(answer).1
        }

        /// Have the engine remove an entity, with the answer of that number.
        fn kills(&mut self, answer: usize, entity: dcl_component::SceneEntityId) {
            self.later(answer).2.died.insert(entity);
        }

        /// What goes with the answer of that number: what the engine knows and which
        /// entities it removed.
        fn tells_with(&mut self, answer: usize) -> (CrdtStore, SceneCensus) {
            let mut store = self.tells.take().unwrap_or_default();
            let mut census = SceneCensus {
                born: Default::default(),
                died: Default::default(),
            };
            if let Some(at) = self.later.iter().position(|(when, ..)| *when == answer) {
                let (_, said, killed) = self.later.swap_remove(at);
                store.merge_newer(said);
                census = killed;
            }
            (store, census)
        }

        fn answer(&mut self, call: RpcCall) {
            match (call, &mut self.answer) {
                (RpcCall::ReadFile { filename, response }, _) => {
                    let file = self.files.iter().find(|(name, _)| *name == filename);
                    response.send(match file {
                        Some((_, content)) => Ok(ReadFileResponse {
                            content: content.clone(),
                            hash: "hash".to_owned(),
                        }),
                        None => Err(format!("{filename} not found")),
                    });
                }
                (call, Some(answer)) => answer(call),
                (_, None) => (),
            }
        }
    }

    fn play(
        run: impl FnOnce(Channels) + Send + 'static,
        files: &[(&str, Vec<u8>)],
        ticks: usize,
    ) -> Played {
        play_against(Engine::with_files(files), run, ticks)
    }

    fn play_against(
        mut engine: Engine,
        run: impl FnOnce(Channels) + Send + 'static,
        ticks: usize,
    ) -> Played {
        let scene_id = SceneId(bevy::prelude::Entity::from_raw(7));
        let (response_sx, mut response_rx) = scene_response_channel();
        let (renderer_sx, renderer_rx) = tokio::sync::mpsc::unbounded_channel();
        let (_global_sx, global_rx) = tokio::sync::broadcast::channel(8);
        let context = CrdtContext::new(
            scene_id,
            "hash".to_owned(),
            "title".to_owned(),
            false,
            false,
            false,
        );
        let sender = SceneResponseSender::new(scene_id, response_sx);
        let starts_with = engine.starts_with.take().unwrap_or_default();
        // the stack a scene thread has
        let thread = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(move || run((context, sender, renderer_rx, global_rx, starts_with)))
            .unwrap();

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let mut logs = Vec::new();
        let mut times = Vec::new();
        let mut sent = Vec::new();
        let mut ended = None;
        let mut stats = Vec::new();
        let mut profile = None;
        let mut asked = Instant::now();
        let mut answered_a_call = false;
        while times.len() < ticks {
            let (id, response) = runtime
                .block_on(async {
                    tokio::time::timeout(Duration::from_secs(30), response_rx.recv()).await
                })
                .expect("the scene stopped responding")
                .expect("the scene closed its channel");
            assert_eq!(id, scene_id);
            match response {
                SceneResponse::Ok(census, crdt, _, tick_logs, calls) => {
                    times.push(asked.elapsed());
                    sent.push(sent_lines(&census, &crdt, &calls));
                    answered_a_call |= engine.answers_ahead_of_the_tick && !calls.is_empty();
                    for call in calls {
                        engine.answer(call);
                    }
                    // A scene that asked for something mid-tick gets that answer ahead of the
                    // tick's, not in a race with it: which of the two a scene acts on first
                    // decides what it sends next, and two runs have to agree. The scene's thread
                    // has to be scheduled within the pause, on a machine running every test.
                    if std::mem::take(&mut answered_a_call) {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    logs.extend(tick_logs.into_iter().map(|log| log.message));
                    asked = Instant::now();
                    if let Some((_, millis)) = engine
                        .profiles
                        .take_if(|(answer, _)| *answer == times.len() - 1)
                    {
                        renderer_sx
                            .send(RendererResponse::Profile { millis })
                            .unwrap();
                    }
                    // each answer hands the scene one second
                    let (store, census) = engine.tells_with(times.len() - 1);
                    renderer_sx
                        .send(RendererResponse::Ok(store, census, 1.0))
                        .unwrap();
                }
                SceneResponse::ImmediateRpcCall(call) => {
                    engine.answer(call);
                    answered_a_call = true;
                }
                SceneResponse::Error(error) if engine.expects_an_end => {
                    ended = Some(error);
                    break;
                }
                SceneResponse::Error(error) => panic!("the scene ended: {error}\n{logs:#?}"),
                // a scene reports its resource counters every so often
                SceneResponse::Stats(counters) => stats.push(counters),
                SceneResponse::Profile(taken) => profile = Some(taken),
                other => panic!("unexpected response: {other:?}"),
            }
        }

        // closing the engine's end is how a scene is asked to stop
        drop(renderer_sx);
        thread.join().expect("the scene thread panicked");
        Played {
            logs,
            times,
            sent,
            ended,
            stats,
            profile,
        }
    }

    fn run_in_container(code: Code, scene_js: SceneJsFile) -> impl FnOnce(Channels) + Send {
        run_with_network(code, scene_js, None)
    }

    /// `run_in_container`, with the scene's permitted requests sent through what `network`
    /// makes rather than the network.
    fn run_with_network(
        code: Code,
        scene_js: SceneJsFile,
        network: Option<fn() -> HttpClient>,
    ) -> impl FnOnce(Channels) + Send {
        run_with_clients(code, scene_js, network, None)
    }

    /// `run_with_network`, with the scene's permitted sockets opened through what `sockets`
    /// makes rather than the network.
    fn run_with_clients(
        code: Code,
        scene_js: SceneJsFile,
        network: Option<fn() -> HttpClient>,
        sockets: Option<fn() -> WebSocketClient>,
    ) -> impl FnOnce(Channels) + Send {
        run_with_intl(code, scene_js, network, sockets, intl::defaults())
    }

    /// `run_with_clients`, with the locale and time zone the scene's `Intl` falls back on,
    /// which are otherwise the same for every test and not the machine's.
    fn run_with_intl(
        code: Code,
        scene_js: SceneJsFile,
        network: Option<fn() -> HttpClient>,
        sockets: Option<fn() -> WebSocketClient>,
        intl_defaults: intl_host::Defaults,
    ) -> impl FnOnce(Channels) + Send {
        // a compiled module is not `Send` by declaration only here: it is an `Arc` inside
        struct Sendable(Code);
        unsafe impl Send for Sendable {}
        let code = Sendable(code);
        move |(context, sender, renderer_rx, global_rx, starts_with)| {
            let code = code;
            scene_thread(
                SceneStart {
                    code: code.0,
                    initial_crdt_store: starts_with,
                    scene_context: context,
                    storage_root: "test-wasm-scene".to_owned(),
                    scene_js,
                    rewritten: false,
                    crdt_component_interfaces: every_component(),
                    thread_sx: sender,
                    thread_rx: renderer_rx,
                    global_update_receiver: global_rx,
                    super_user: None,
                    scene_origin: bevy::prelude::Vec3::ZERO,
                },
                Outside {
                    network: network.map(|network| network()),
                    sockets: sockets.map(|sockets| sockets()),
                    intl_defaults: Some(intl_defaults),
                    // a test's scene starts with nothing stored, and leaves nothing behind
                    storage: Some(LocalStorage::new(None, |_| {})),
                },
            )
        }
    }

    fn run_in_v8(scene_js: SceneJsFile) -> impl FnOnce(Channels) + Send {
        move |(context, sender, renderer_rx, global_rx, starts_with)| {
            dcl_deno::test_platform();
            dcl_deno::js::scene_thread(
                starts_with,
                context,
                "test-wasm-scene".to_owned(),
                scene_js,
                every_component(),
                sender,
                renderer_rx,
                global_rx,
                false,
                None,
                bevy::prelude::Vec3::ZERO,
            )
        }
    }

    /// Runs a scene's javascript in the interpreter guest and in V8, each against its own
    /// `engine()`, and fails at the first tick in which the two send the engine different
    /// things or the first line they log differently. `exact` is for a script written for the
    /// comparison; without it every number in a log line counts as equal, for a scene that logs
    /// times and depths.
    ///
    /// The engine here is a thread, and which tick one of its answers lands in is a matter of
    /// scheduling in either runtime. A difference of that kind does not come back, so a pair
    /// of runs that differs is tried again, and the comparison fails when three pairs have.
    fn compare_with_v8(source: &str, engine: impl Fn() -> Engine, ticks: usize, exact: bool) {
        let mut difference = String::new();
        for _ in 0..3 {
            match differences_from_v8(source, &engine, ticks, exact) {
                Ok(()) => return,
                Err(found) => difference = found,
            }
        }
        panic!("{difference}");
    }

    fn differences_from_v8(
        source: &str,
        engine: &impl Fn() -> Engine,
        ticks: usize,
        exact: bool,
    ) -> Result<(), String> {
        let wasm = std::fs::read(format!("{GUESTS}/built/js_guest.wasm"))
            .expect("build the interpreter guest first");
        let module = Module::new(&ENGINE, wasm).unwrap();
        let scene_js = || SceneJsFile(std::sync::Arc::new(source.to_owned()));
        let guest = play_against(
            engine(),
            run_in_container(Code::Interpreter(module), scene_js()),
            ticks,
        );
        let v8 = play_against(engine(), run_in_v8(scene_js()), ticks);
        for (tick, (guest, v8)) in guest.sent.iter().zip(&v8.sent).enumerate() {
            let only = |these: &[String], those: &[String]| {
                these
                    .iter()
                    .filter(|line| !those.contains(line))
                    .cloned()
                    .collect::<Vec<_>>()
            };
            if guest != v8 {
                return Err(format!(
                    "tick {tick} differs\nonly the guest sent: {:#?}\nonly v8 sent: {:#?}",
                    only(guest, v8),
                    only(v8, guest)
                ));
            }
        }
        let shape = |line: &str| {
            let mut shape = String::new();
            for c in line.chars() {
                match c.is_ascii_digit() && !exact {
                    true if shape.ends_with('#') => (),
                    true => shape.push('#'),
                    false => shape.push(c),
                }
            }
            shape
        };
        for (index, (guest, v8)) in guest.logs.iter().zip(&v8.logs).enumerate() {
            if shape(guest) != shape(v8) {
                return Err(format!(
                    "log line {index} differs\nguest: {guest}\n   v8: {v8}"
                ));
            }
        }
        if guest.logs.len() != v8.logs.len() {
            return Err(format!(
                "the guest logged {} lines and v8 {}",
                guest.logs.len(),
                v8.logs.len()
            ));
        }
        if guest.sent.len() != v8.sent.len() || guest.ended.is_some() != v8.ended.is_some() {
            return Err(format!(
                "the guest ran {} ticks and ended with {:?}, v8 {} and {:?}",
                guest.sent.len(),
                guest.ended,
                v8.sent.len(),
                v8.ended
            ));
        }
        Ok(())
    }

    // The scene runtime a build finds is all there and is used: the guest compiles and the
    // rewrite opens. A build that carries it reads it from the executable and nowhere else.
    #[test]
    #[cfg_attr(
        not(feature = "embed-scene-runtime"),
        ignore = "needs the scene runtime built: see scene-runtime/README.md"
    )]
    fn the_scene_runtime_is_found_and_used() {
        for name in ["js_guest.wasm", "tables.txt", "library.js"] {
            let (from, read) = runtime(name).expect(name);
            assert_eq!(
                from.ends_with("carried in this executable"),
                cfg!(feature = "embed-scene-runtime"),
                "{from}"
            );
            assert!(!read.unwrap().is_empty(), "{name}");
        }
        assert!(runtime("anything else").is_none());
        assert!(interpreter().is_some());
        assert!(rewriter().is_some());
    }

    // The same bundle has to drive the engine the same way in the guest as in V8.
    #[test]
    #[ignore = "needs the guest and the scene built: see scene-runtime/README.md"]
    fn the_interpreter_guest_sends_what_v8_sends() {
        let bundle = std::fs::read_to_string(format!("{GUESTS}/scenes/js-scene/bin/index.js"))
            .expect("build the js scene first");
        let files = [("scene.json", b"{\"bench\":{\"entities\":20}}".to_vec())];
        compare_with_v8(&bundle, || Engine::with_files(&files), 30, false);
    }

    // The same scene built against the SDK in this repository, which hands its components to
    // the guest's native core. V8 has no core, so this is the core against the SDK's own code.
    #[test]
    #[ignore = "needs the guest and js-scene-local-sdk built: see scene-runtime/README.md"]
    fn the_native_core_sends_what_the_sdk_sends() {
        let bundle =
            std::fs::read_to_string(format!("{GUESTS}/scenes/js-scene-local-sdk/bin/index.js"))
                .expect("build js-scene-local-sdk first");
        let files = [("scene.json", b"{\"bench\":{\"entities\":20}}".to_vec())];
        compare_with_v8(&bundle, || Engine::with_files(&files), 30, false);
    }

    /// For a comparison script: `report(name, call)` logs what a call answers with, or that it
    /// failed (the two engines word their errors differently). A field that can be absent, and
    /// is, reads as `null` from V8's modules and as undefined from the guest's, which is what
    /// the SDK's typings promise; the two log alike here.
    const REPORT: &str = r#"
        const report = async (name, call) => {
            try {
                const answer = await call();
                console.log(name, JSON.stringify(answer, (key, value) => (value === null ? undefined : value)));
            } catch (error) {
                console.log(name, 'failed');
            }
        };
    "#;

    // The scene API, a service at a time: what a script gets from each function in the guest
    // against what it gets in V8.
    mod adaptation_layer_helper;
    mod bevy_explorer_api;
    mod cannon;
    mod comms_api;
    mod communications_controller;
    mod decode;
    mod engine_api;
    mod environment_api;
    mod ethereum_controller;
    mod http;
    mod input;
    mod intl;
    mod language;
    mod local_storage;
    mod players;
    mod portable_experiences;
    mod receive;
    mod restricted_actions;
    mod retrofit;
    mod runtime;
    mod scene;
    mod signed_fetch;
    mod stores;
    mod testing;
    mod tween;
    mod ui;
    mod user_action_module;
    mod user_identity;
    mod web_socket;

    fn play_engine(
        code: Code,
        scene_js: SceneJsFile,
        files: &[(&str, Vec<u8>)],
        ticks: usize,
    ) -> Vec<String> {
        play_engine_for(run_in_container(code, scene_js), files, ticks).0
    }

    const SCENE_JSON: &[u8] = b"{\"main\":\"bin/scene.wasm\"}";

    #[test]
    #[ignore = "needs the guest built: see scene-runtime/README.md"]
    fn rust_scene_runs_through_the_container() {
        let wasm = std::fs::read(format!("{GUESTS}/scenes/rust-scene/bin/scene.wasm"))
            .expect("build the rust scene first");
        let scene_js = SceneJsFile::from_bytes(wasm.clone()).unwrap();
        assert_eq!(scene_js.wasm_module().as_deref(), Some(wasm.as_slice()));
        // eight seconds, so the scene's five-second report comes round
        let files = [("scene.json", SCENE_JSON.to_vec())];
        let logs = play_engine(Code::Scene(wasm), scene_js, &files, 8);

        let logged = |needle: &str| logs.iter().any(|line| line.contains(needle));
        assert!(logged("rust scene started"), "{logs:?}");
        assert!(logged("world time: 0 s"), "{logs:?}");
        assert!(logged("read scene.json: 25 bytes"), "{logs:?}");
        assert!(logged("player at None"), "{logs:?}");
    }

    fn interpret(source: String, files: &[(&str, Vec<u8>)], ticks: usize) -> Vec<String> {
        let wasm = std::fs::read(format!("{GUESTS}/built/js_guest.wasm"))
            .expect("build the interpreter guest first");
        let module = Module::new(&ENGINE, wasm).unwrap();
        let scene_js = SceneJsFile(std::sync::Arc::new(source));
        play_engine(Code::Interpreter(module), scene_js, files, ticks)
    }

    /// What a script logs in the interpreter guest, against `engine`.
    fn interpret_against(engine: Engine, source: String, ticks: usize) -> Vec<String> {
        let wasm = std::fs::read(format!("{GUESTS}/built/js_guest.wasm"))
            .expect("build the interpreter guest first");
        let module = Module::new(&ENGINE, wasm).unwrap();
        let scene_js = SceneJsFile(std::sync::Arc::new(source));
        play_against(
            engine,
            run_in_container(Code::Interpreter(module), scene_js),
            ticks,
        )
        .logs
    }

    // Not a test of anything: prints what a scene's bundle logs in the interpreter guest over a
    // few ticks against the fake engine, which is the quick way to an error a real scene only
    // shows in a client. `DCL_LOOK_AT=<the scene's folder>`, with its `bin/index.js` built.
    // With `DCL_GUEST_PROFILE=<file>` and the guest that keeps its names, it is also where a
    // real scene's tick goes inside the interpreter.
    //     DCL_LOOK_AT=... cargo test -p dcl_wasmtime look_at_a_scene -- --ignored --nocapture
    #[test]
    #[ignore = "for looking at a scene; needs the guest built"]
    fn look_at_a_scene() {
        let Ok(folder) = std::env::var("DCL_LOOK_AT") else {
            return;
        };
        let read = |file: &str| std::fs::read(format!("{folder}/{file}")).unwrap();
        // DCL_LOOK_BUNDLE: what runs in place of the folder's `bin/index.js`, for a scene that
        // is run by another bundle (an SDK 6 scene, by the adapter)
        let bundle = match std::env::var("DCL_LOOK_BUNDLE") {
            Ok(bundle) => std::fs::read(bundle).unwrap(),
            Err(_) => read("bin/index.js"),
        };
        let bundle = String::from_utf8(bundle).unwrap();
        // what a scene takes for granted of an engine: a player and a camera, both somewhere
        let mut tells = CrdtStore::default();
        let floats = [0.0f32, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];
        let mut transform = floats
            .iter()
            .flat_map(|float| float.to_le_bytes())
            .collect::<Vec<_>>();
        transform.extend_from_slice(&0u32.to_le_bytes());
        for entity in [
            dcl_component::SceneEntityId::PLAYER,
            dcl_component::SceneEntityId::CAMERA,
        ] {
            tells.force_update(
                dcl_component::SceneComponentId::TRANSFORM,
                dcl_component::CrdtType::LWW_ANY,
                entity,
                Some(&mut dcl_component::DclReader::new(&transform)),
            );
        }
        // DCL_LOOK_CANVAS: the engine also says how big the canvas is, as the UI tests' does
        if std::env::var("DCL_LOOK_CANVAS").is_ok() {
            ui::tell_of_a_canvas(&mut tells);
        }
        // DCL_LOOK_CASE: for `ui-compare`, the case to run, in place of its `scene.json`
        let scene = match std::env::var("DCL_LOOK_CASE") {
            Ok(case) => format!("{{\"case\":\"{case}\"}}").into_bytes(),
            Err(_) => read("scene.json"),
        };
        // DCL_LOOK_FILES: the scene can also read these files of its folder, a comma apart
        let mut files = vec![("scene.json".to_owned(), scene)];
        if let Ok(more) = std::env::var("DCL_LOOK_FILES") {
            files.extend(more.split(',').map(|file| (file.to_owned(), read(file))));
        }
        let engine = Engine {
            files,
            tells: Some(tells),
            ..Default::default()
        };
        // DCL_TIMING_GUEST names another build of the guest (a file in the guests' folder, or
        // a whole path), DCL_LOOK_TICKS how long to run
        let guest = std::env::var("DCL_TIMING_GUEST").unwrap_or("js_guest.wasm".to_owned());
        let ticks = std::env::var("DCL_LOOK_TICKS").map_or(20, |ticks| ticks.parse().unwrap());
        let scene_js = SceneJsFile(std::sync::Arc::new(bundle));
        // DCL_LOOK_IN=v8 runs it in V8 instead, for the same figures from the other engine
        let played = if std::env::var("DCL_LOOK_IN").as_deref() == Ok("v8") {
            play_against(engine, run_in_v8(scene_js), ticks)
        } else {
            let guest = match guest.starts_with('/') {
                true => guest,
                false => format!("{GUESTS}/built/{guest}"),
            };
            let wasm = std::fs::read(guest).expect("build the guest first");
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
        // DCL_LOOK_SENT also prints what each tick sent the engine, as the comparisons see it
        if std::env::var("DCL_LOOK_SENT").is_ok() {
            for (tick, sent) in played.sent.iter().enumerate() {
                for line in sent {
                    println!("tick {tick}: {line}");
                }
            }
        }
        let settled = &played.times[played.times.len() / 2..];
        println!(
            "a tick, over the second half of {ticks}: {:?}",
            settled.iter().sum::<Duration>() / settled.len() as u32
        );
    }

    /// For a measurement: a case of `ui-compare` against `engine`, in the guest or
    /// (`DCL_LOOK_IN=v8`) in V8. `DCL_TIMING_GUEST` names another build of the guest (a file in
    /// the guests' folder, or a whole path) and `DCL_TIMING_BUNDLE` (a whole path) another
    /// build of `ui-compare`. Prints what the case logs, and the time of a tick over the second
    /// half of the run.
    fn time_a_case(engine: Engine, ticks: usize) -> Played {
        let bundle = std::env::var("DCL_TIMING_BUNDLE")
            .unwrap_or(format!("{GUESTS}/scenes/ui-compare/bin/index.js"));
        let bundle =
            std::fs::read_to_string(bundle).expect("build scene-runtime/scenes/ui-compare first");
        let scene_js = SceneJsFile(std::sync::Arc::new(bundle));
        let played = if std::env::var("DCL_LOOK_IN").as_deref() == Ok("v8") {
            play_against(engine, run_in_v8(scene_js), ticks)
        } else {
            let guest = std::env::var("DCL_TIMING_GUEST").unwrap_or("js_guest.wasm".to_owned());
            let guest = match guest.starts_with('/') {
                true => guest,
                false => format!("{GUESTS}/built/{guest}"),
            };
            let wasm = std::fs::read(guest).expect("build the guest first");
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
        let settled = &played.times[played.times.len() / 2..];
        println!(
            "a tick, over the second half of {ticks}: {:?}",
            settled.iter().sum::<Duration>() / settled.len() as u32
        );
        played
    }

    // Not a test of anything: prints how long the same SDK7 bundle takes per tick in the
    // interpreter guest and in V8, against an engine that answers at once.
    //     cargo test --release -p dcl_wasmtime timing -- --ignored --nocapture
    #[test]
    #[ignore = "a measurement; needs the guest and the scene built"]
    fn timing_of_the_interpreter_guest_against_v8() {
        const TICKS: usize = 400;
        const WARM_UP: usize = 100;
        // DCL_TIMING_BUNDLE names another bundle of the scene, by its whole path
        let bundle = match std::env::var("DCL_TIMING_BUNDLE") {
            Ok(path) => std::fs::read_to_string(path),
            Err(_) => std::fs::read_to_string(format!("{GUESTS}/scenes/js-scene/bin/index.js")),
        }
        .expect("build the js scene first");
        // DCL_TIMING_GUEST names another build of the guest to time
        let guest = std::env::var("DCL_TIMING_GUEST").unwrap_or("js_guest.wasm".to_owned());
        let wasm = std::fs::read(format!("{GUESTS}/built/{guest}"))
            .expect("build the interpreter guest first");
        let compile = Instant::now();
        let module = Module::new(&ENGINE, wasm).unwrap();
        println!("compiling the guest: {:?}", compile.elapsed());

        for entities in [0, 100, 500, 2000] {
            let scene_json = format!("{{\"bench\":{{\"entities\":{entities}}}}}").into_bytes();
            let files = [("scene.json", scene_json)];
            for engine in ["quickjs", "v8"] {
                let scene_js = SceneJsFile(std::sync::Arc::new(bundle.clone()));
                let (logs, mut times) = if engine == "quickjs" {
                    let code = Code::Interpreter(module.clone());
                    play_engine_for(run_in_container(code, scene_js), &files, TICKS)
                } else {
                    play_engine_for(run_in_v8(scene_js), &files, TICKS)
                };
                assert_eq!(
                    logs.iter().any(|line| line.contains("load:")),
                    entities > 0,
                    "{logs:#?}"
                );
                // the first response is sent before the scene is entered; the second follows
                // its start, where the bundle is parsed and run
                let start = times[0] + times[1];
                let mut steady = times.split_off(WARM_UP);
                steady.sort();
                println!(
                    "{entities:>5} entities  {engine:<8} start {start:>10.1?}  tick median {:>9.1?}  p95 {:>9.1?}",
                    steady[steady.len() / 2],
                    steady[steady.len() * 95 / 100],
                );
            }
        }
    }

    // An ordinary SDK7 bundle, run by the interpreter guest.
    #[test]
    #[ignore = "needs the guest and the scene built: see scene-runtime/README.md"]
    fn js_scene_runs_in_the_interpreter_guest() {
        let bundle = std::fs::read_to_string(format!("{GUESTS}/scenes/js-scene/bin/index.js"))
            .expect("build the js scene first");
        let logs = interpret(bundle, &[("scene.json", SCENE_JSON.to_vec())], 8);

        let logged = |needle: &str| logs.iter().any(|line| line.contains(needle));
        assert!(logged("js scene started"), "{logs:#?}");
        assert!(logged("world time: 0 s"), "{logs:#?}");
        assert!(logged("read scene.json: 25 bytes"), "{logs:#?}");
        assert!(logged("player at"), "{logs:#?}");
    }

    // A scene in the guest reports what a scene always has, as often: its memory, and what it
    // has done and holds.
    #[test]
    #[ignore = "needs the guest built: see scene-runtime/README.md"]
    fn a_scene_in_the_guest_reports_its_statistics() {
        // a socket the scene may not have, and updates slow enough for a report to fall due
        let source = r#"
            const { crdtSendToRenderer } = require('~system/EngineApi');
            module.exports.onStart = async function () {
                new WebSocket('ws://echo.example/').onerror = () => {};
            };
            module.exports.onUpdate = async function () {
                const start = Date.now();
                while (Date.now() - start < 30) {}
                await crdtSendToRenderer({ data: new Uint8Array(0) });
            };
        "#;
        let wasm = std::fs::read(format!("{GUESTS}/built/js_guest.wasm"))
            .expect("build the interpreter guest first");
        let module = Module::new(&ENGINE, wasm).unwrap();
        let scene_js = SceneJsFile(std::sync::Arc::new(source.to_owned()));
        let played = play_against(
            Engine::with_files(&[]),
            run_in_container(Code::Interpreter(module), scene_js),
            200,
        );

        let last = played.stats.last().expect("no report in six seconds");
        assert_eq!(last.sample_seq, played.stats.len() as u64);
        assert!(last.heap_used > 0 && last.heap_used <= last.heap_limit);
        assert_eq!(last.heap_limit, MAX_GUEST_MEMORY_BYTES as u64);
        assert!(last.updates_completed > 0);
        assert_eq!((last.ws_refused, last.ws_open), (1, 0));
    }

    // Asked where its script's time goes, a scene in the guest answers with the stacks its
    // time was under, which add up to the time its updates took, and its own ideas of what an
    // `Error` carries are neither used nor disturbed.
    #[test]
    #[ignore = "needs the guest built: see scene-runtime/README.md"]
    fn a_scene_in_the_guest_says_where_its_time_goes() {
        let source = r#"
            const { crdtSendToRenderer } = require('~system/EngineApi');
            Error.stackTraceLimit = 1;
            Error.prepareStackTrace = () => "the scene's own";
            function hot() {
                const start = Date.now();
                let turns = 0;
                // (the clock is read now and then: a look is taken as each reading returns,
                // and what the looks take is not counted)
                while (Date.now() - start < 20) for (let i = 0; i < 2000; i++) turns += 1;
                return turns;
            }
            function quick() {
                return [1, 2, 3].map((n) => n + 1);
            }
            let updates = 0;
            module.exports.onUpdate = async function () {
                hot();
                quick();
                updates += 1;
                if (updates === 12) {
                    console.log("stack: " + new Error("x").stack + ", limit " + Error.stackTraceLimit);
                }
                await crdtSendToRenderer({ data: new Uint8Array(0) });
            };
        "#;
        let wasm = std::fs::read(format!("{GUESTS}/built/js_guest.wasm"))
            .expect("build the interpreter guest first");
        let module = Module::new(&ENGINE, wasm).unwrap();
        let scene_js = SceneJsFile(std::sync::Arc::new(source.to_owned()));
        // each answer hands the scene a second, so this covers five updates
        let engine = Engine {
            profiles: Some((2, 5000)),
            ..Default::default()
        };
        let played = play_against(
            engine,
            run_in_container(Code::Interpreter(module), scene_js),
            14,
        );

        let profile = played.profile.expect("no profile").expect("refused");
        assert_eq!(profile.ticks, 5);
        // five updates of about twenty milliseconds, less what looking took of them (which is
        // more in a host built without optimisation), a sample each millisecond of the rest
        let counted_ms = profile.counted_ms;
        assert!((60.0..200.0).contains(&counted_ms), "{counted_ms}");
        assert!(profile.unplaced_ms < 2.0, "{}", profile.unplaced_ms);
        assert!((40..200).contains(&profile.samples), "{}", profile.samples);
        let stacks = profile.stacks;
        let under_hot: f64 = stacks
            .iter()
            .filter(|(_, stack)| stack.trim_start().starts_with("at hot ("))
            .map(|(ms, _)| ms)
            .sum();
        assert!(under_hot > 0.9 * counted_ms, "{stacks:#?}");
        // a whole stack, whatever limit the scene has set
        assert!(
            stacks.iter().any(|(_, stack)| stack.lines().count() >= 2),
            "{stacks:#?}"
        );
        let logged = played.logs.join("\n");
        assert!(
            logged.contains("stack: the scene's own, limit 1"),
            "{logged}"
        );
    }

    // The time a script spends in built-in functions is seen as theirs' callers', however few
    // jumps and calls of its own the script makes meanwhile: `sorts` is last in an update and
    // nothing but a few long built-in calls, `loops` is nothing but jumps and takes a fraction
    // of the time, and most of the time is under `sorts`.
    #[test]
    #[ignore = "needs the guest built: see scene-runtime/README.md"]
    fn a_profile_sees_the_time_built_in_functions_take() {
        let source = r#"
            const { crdtSendToRenderer } = require('~system/EngineApi');
            const names = [];
            for (let i = 0; i < 1500; i++) names.push("name" + (i * 7919) % 1000);
            function loops() {
                let sum = 0;
                for (let i = 0; i < 100000; i++) sum += i;
                return sum;
            }
            function sorts() {
                let length = 0;
                for (let i = 0; i < 60; i++) {
                    length += names.join(",").split(",").length + names.slice().sort().length;
                }
                return length;
            }
            module.exports.onUpdate = async function () {
                await crdtSendToRenderer({ data: new Uint8Array(0) });
                loops();
                sorts();
            };
        "#;
        let wasm = std::fs::read(format!("{GUESTS}/built/js_guest.wasm"))
            .expect("build the interpreter guest first");
        let module = Module::new(&ENGINE, wasm).unwrap();
        let scene_js = SceneJsFile(std::sync::Arc::new(source.to_owned()));
        let engine = Engine {
            profiles: Some((2, 5000)),
            ..Default::default()
        };
        let played = play_against(
            engine,
            run_in_container(Code::Interpreter(module), scene_js),
            14,
        );

        let profile = played.profile.expect("no profile").expect("refused");
        assert!(profile.samples > 30, "{}", profile.samples);
        let under = |name: &str| -> f64 {
            profile
                .stacks
                .iter()
                .filter(|(_, stack)| stack.contains(&format!("at {name} (")))
                .map(|(ms, _)| ms)
                .sum()
        };
        let (loops, sorts) = (under("loops"), under("sorts"));
        assert!(
            sorts > 0.6 * profile.counted_ms && sorts > 2.0 * loops,
            "{sorts} under sorts and {loops} under loops, of {}",
            profile.counted_ms
        );
    }

    // A bundle that carries its source map and runs as it was built has its places named by
    // the files it was built from. `tests/profiled_scene.js` is what esbuild makes, as the SDK
    // has it make a build that keeps its names (one CommonJS bundle, its map inline), of two
    // files: `src/hot.ts`, whose `hot(ms)` reads the clock on its second line and loops on its
    // fourth until `ms` have gone by, and `src/index.ts`, whose `onUpdate` calls `hot(20)` on its
    // seventh line and sends the engine nothing on its eighth.
    #[test]
    #[ignore = "needs the guest built: see scene-runtime/README.md"]
    fn a_profile_names_places_in_the_files_a_bundle_was_built_from() {
        let wasm = std::fs::read(format!("{GUESTS}/built/js_guest.wasm"))
            .expect("build the interpreter guest first");
        let module = Module::new(&ENGINE, wasm).unwrap();
        let scene_js = SceneJsFile(std::sync::Arc::new(
            include_str!("wasm_guest/tests/profiled_scene.js").to_owned(),
        ));
        let engine = Engine {
            profiles: Some((2, 5000)),
            ..Default::default()
        };
        let played = play_against(
            engine,
            run_in_container(Code::Interpreter(module), scene_js),
            14,
        );

        let profile = played.profile.expect("no profile").expect("refused");
        let (running, calling): (Vec<_>, Vec<_>) = profile
            .stacks
            .iter()
            .filter_map(|(ms, stack)| {
                let mut frames = stack.lines().map(str::trim);
                Some((
                    (*ms, frames.next()?.to_owned()),
                    frames.next().unwrap_or_default().to_owned(),
                ))
            })
            .unzip();
        let in_the_loop: f64 = running
            .iter()
            .filter(|(_, frame)| frame.starts_with("at hot (src/hot.ts:4:"))
            .map(|(ms, _)| ms)
            .sum();
        assert!(
            in_the_loop > 0.9 * profile.counted_ms,
            "{:#?}",
            profile.stacks
        );
        assert!(
            calling
                .iter()
                .any(|frame| frame.starts_with("at onUpdate (src/index.ts:7:")),
            "{:#?}",
            profile.stacks
        );
    }

    // A javascript scene is given to the sidecar as it is, and told nothing of where the scene
    // runtime is: it runs in the interpreter guest `just scene-runtime` built.
    #[test]
    #[ignore = "needs the scene runtime built: `just scene-runtime`"]
    fn a_spawned_javascript_scene_runs_in_the_built_scene_runtime() {
        let source = r#"
            const { crdtSendToRenderer } = require('~system/EngineApi');
            let updates = 0;
            module.exports.onUpdate = async function () {
                updates += 1;
                console.log('update ' + updates);
                await crdtSendToRenderer({ data: new Uint8Array(0) });
            };
        "#;
        let scene_id = SceneId(bevy::prelude::Entity::from_raw(7));
        let (response_sx, mut response_rx) = scene_response_channel();
        let (_global_sx, global_rx) = tokio::sync::broadcast::channel(8);
        let context = CrdtContext::new(
            scene_id,
            "hash".to_owned(),
            "title".to_owned(),
            false,
            false,
            false,
        );
        let renderer_sx = crate::spawn_scene(
            CrdtStore::default(),
            context,
            SceneJsFile(std::sync::Arc::new(source.to_owned())),
            every_component(),
            SceneResponseSender::new(scene_id, response_sx),
            global_rx,
            "test-wasm-scene".to_owned(),
            None,
            bevy::prelude::Vec3::ZERO,
        );

        let mut engine = Engine::with_files(&[]);
        let mut logs = Vec::new();
        for tick in 0..3 {
            match response_rx
                .blocking_recv()
                .expect("the scene closed its channel")
            {
                (_, SceneResponse::Ok(_, _, _, tick_logs, _)) => {
                    logs.extend(tick_logs.into_iter().map(|log| log.message));
                    let (store, census) = engine.tells_with(tick);
                    renderer_sx
                        .send(RendererResponse::Ok(store, census, 1.0))
                        .unwrap();
                }
                (_, other) => panic!("unexpected response: {other:?}"),
            }
        }
        // closing the engine's end is how a scene is asked to stop: wait until it has
        drop(renderer_sx);
        while response_rx.blocking_recv().is_some() {}
        assert!(
            logs.iter().any(|line| line.contains("update 2")),
            "{logs:#?}"
        );
    }

    // What the interpreter gives a script beyond the language: timers that fire on a tick (the
    // engine here answers at once, so only zero delays are sure to have passed),
    // modules it does not have yet failing only when called, and recursion that ends in an
    // error the script can catch.
    #[test]
    #[ignore = "needs the guest built: see scene-runtime/README.md"]
    fn the_interpreter_guest_keeps_a_script_within_bounds() {
        let source = r#"
            const { crdtSendToRenderer } = require('~system/EngineApi');
            // a deprecated method, which the host does not have
            const { crdtGetMessageFromRenderer } = require('~system/EngineApi');
            let fired = 0;
            module.exports.onStart = async function () {
                setTimeout(() => console.log('timeout fired'), 0);
                const interval = setInterval(() => {
                    fired += 1;
                    if (fired === 3) {
                        clearInterval(interval);
                        console.log('interval fired 3 times');
                    }
                }, 0);
                try {
                    await crdtGetMessageFromRenderer({});
                } catch (error) {
                    console.log('caught: ' + error.message);
                }
                let deepest = 0;
                const recurse = (depth) => {
                    deepest = depth;
                    return recurse(depth + 1) + 1;
                };
                try {
                    recurse(0);
                } catch (error) {
                    console.log('caught: ' + error.name + ' at depth ' + deepest);
                }
            };
            module.exports.onUpdate = async function () {
                await crdtSendToRenderer({ data: new Uint8Array(0) });
            };
        "#;
        let logs = interpret(source.to_owned(), &[], 8);

        let logged = |needle: &str| logs.iter().any(|line| line.contains(needle));
        assert!(logged("timeout fired"), "{logs:#?}");
        assert!(logged("interval fired 3 times"), "{logs:#?}");
        assert!(
            logged("caught: EngineApi/CrdtGetMessageFromRenderer is not implemented by this host"),
            "{logs:#?}"
        );
        assert!(logged("caught: RangeError"), "{logs:#?}");
    }

    fn run_guest(wat: &str) -> String {
        run_guest_as(SceneId(bevy::prelude::Entity::from_raw(8)), wat, false)
    }

    /// `run_guest`, as the scene `scene_id`; with `kill`, the scene is killed once it has a
    /// thread, as one unloaded is.
    fn run_guest_as(scene_id: SceneId, wat: &str, kill: bool) -> String {
        let (response_sx, mut response_rx) = scene_response_channel();
        let (renderer_sx, renderer_rx) = tokio::sync::mpsc::unbounded_channel();
        let (_global_sx, global_rx) = tokio::sync::broadcast::channel(8);
        let context = CrdtContext::new(
            scene_id,
            "hash".to_owned(),
            "title".to_owned(),
            false,
            false,
            false,
        );
        let wasm = wat.as_bytes().to_vec();
        let thread = std::thread::spawn(move || {
            scene_thread(
                SceneStart {
                    code: Code::Scene(wasm),
                    initial_crdt_store: CrdtStore::default(),
                    scene_context: context,
                    storage_root: "test-wasm-scene".to_owned(),
                    scene_js: SceneJsFile(Default::default()),
                    rewritten: false,
                    crdt_component_interfaces: CrdtComponentInterfaces::default(),
                    thread_sx: SceneResponseSender::new(scene_id, response_sx),
                    thread_rx: renderer_rx,
                    global_update_receiver: global_rx,
                    super_user: None,
                    scene_origin: bevy::prelude::Vec3::ZERO,
                },
                Outside {
                    intl_defaults: Some(intl::defaults()),
                    storage: Some(LocalStorage::new(None, |_| {})),
                    ..Default::default()
                },
            )
        });
        if kill {
            while !KILL_FLAGS.lock().unwrap().contains_key(&scene_id) {
                std::thread::sleep(Duration::from_millis(1));
            }
            crate::terminate_scene(scene_id);
        }
        let error = loop {
            match response_rx.blocking_recv() {
                Some((_, SceneResponse::Error(error))) => break error,
                Some((_, SceneResponse::Ok(..))) => {
                    let _ = renderer_sx.send(RendererResponse::Ok(
                        Default::default(),
                        SceneCensus {
                            born: Default::default(),
                            died: Default::default(),
                        },
                        0.0,
                    ));
                }
                Some(_) => (),
                None => break "the scene ended without an error".to_owned(),
            }
        };
        thread.join().expect("the scene thread panicked");
        error
    }

    const EXPORTS: &str = r#"
        (memory (export "memory") 1)
        (func (export "dcl_abi_version") (result i32) (i32.const 1))
        (func (export "dcl_resume") (result i32) (i32.const 0))
    "#;

    // A guest may only import what the container offers: anything else never starts.
    #[test]
    fn a_guest_importing_outside_the_container_never_starts() {
        let error = run_guest(&format!(
            r#"(module
                (import "wasi_snapshot_preview1" "fd_write"
                    (func (param i32 i32 i32 i32) (result i32)))
                {EXPORTS}
                (func (export "dcl_on_start") (result i32) (i32.const 0))
                (func (export "dcl_on_update") (param f64) (result i32) (i32.const 0)))"#
        ));
        assert!(error.contains("failed to load"), "{error}");
    }

    // The namespace the engine's own guest is given is not offered to a scene's module.
    #[test]
    fn a_scene_module_importing_from_the_engine_namespace_never_starts() {
        let error = run_guest(&format!(
            r#"(module
                (import "dcl_engine" "source_take" (func (param i32 i32) (result i32)))
                {EXPORTS}
                (func (export "dcl_on_start") (result i32) (i32.const 0))
                (func (export "dcl_on_update") (param f64) (result i32) (i32.const 0)))"#
        ));
        assert!(error.contains("failed to load"), "{error}");
    }

    // Waiting is only meaningful while a call is outstanding: otherwise nothing can ever
    // resume the tick, and the scene ends.
    #[test]
    fn a_guest_waiting_on_nothing_is_ended() {
        let error = run_guest(&format!(
            r#"(module
                {EXPORTS}
                (func (export "dcl_on_start") (result i32) (i32.const 1))
                (func (export "dcl_on_update") (param f64) (result i32) (i32.const 0)))"#
        ));
        assert!(
            error.contains("waiting with no call outstanding"),
            "{error}"
        );
    }

    // A scene that never touches the renderer is cut off, as a javascript one is.
    #[test]
    fn a_silent_guest_is_ended() {
        let error = run_guest(&format!(
            r#"(module
                {EXPORTS}
                (func (export "dcl_on_start") (result i32) (i32.const 0))
                (func (export "dcl_on_update") (param f64) (result i32) (i32.const 0)))"#
        ));
        assert!(error.contains("no renderer interaction"), "{error}");
    }

    // A trap ends the scene and nothing else.
    #[test]
    fn a_trapping_guest_is_ended() {
        let error = run_guest(&format!(
            r#"(module
                {EXPORTS}
                (func (export "dcl_on_start") (result i32) unreachable)
                (func (export "dcl_on_update") (param f64) (result i32) (i32.const 0)))"#
        ));
        assert!(error.contains("on_start"), "{error}");
    }

    // A scene killed while it starts, as one unloaded is, ends without reporting a failure.
    #[test]
    fn a_guest_killed_while_starting_ends_without_an_error() {
        let ended = run_guest_as(
            SceneId(bevy::prelude::Entity::from_raw(9)),
            &format!(
                r#"(module
                    {EXPORTS}
                    (func (export "dcl_on_start") (result i32) (loop (br 0)) unreachable)
                    (func (export "dcl_on_update") (param f64) (result i32) (i32.const 0)))"#
            ),
            true,
        );
        assert_eq!(ended, "the scene ended without an error");
    }
}
