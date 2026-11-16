//! The container ABI as a guest sees it: the `dcl` imports, the four entry points, and the
//! small executor that turns "a handle whose result arrives as an event" into a future.
//!
//! The host owns the loop. It calls `dcl_on_start` once and `dcl_on_update(dt)` per tick; each
//! returns 0 (done), 1 (waiting on an event) or 2 (done, with a scene error). While the guest
//! waits the host calls `dcl_resume` each time an event is ready.

use std::{
    cell::RefCell,
    collections::HashMap,
    future::Future,
    pin::Pin,
    task::{Context, Poll, RawWaker, RawWakerVTable, Waker},
};

#[link(wasm_import_module = "dcl")]
extern "C" {
    fn method(name_ptr: *const u8, name_len: usize) -> i32;
    fn call(method: i32, req_ptr: *const u8, req_len: usize) -> i32;
    fn call_sync(method: i32, req_ptr: *const u8, req_len: usize) -> i32;
    fn sync_take(ptr: *mut u8, cap: usize) -> i32;
    fn crdt_send(ptr: *const u8, len: usize) -> i32;
    fn crdt_recv() -> i32;
    fn event_peek(out_ptr: *mut u32) -> i32;
    fn event_take(ptr: *mut u8, cap: usize) -> i32;
    fn log(level: i32, ptr: *const u8, len: usize);
    fn now_ms() -> f64;
}

const DONE: i32 = 0;
const PENDING: i32 = 1;
const SCENE_ERROR: i32 = 2;

const EVENT_RESULT: u32 = 0;
const EVENT_ERROR: u32 = 1;

pub type CallResult = Result<Vec<u8>, String>;
type Entry = Pin<Box<dyn Future<Output = Result<(), String>>>>;
type Task = Pin<Box<dyn Future<Output = ()>>>;

#[derive(Default)]
struct Runtime {
    // the entry point the host is waiting on
    entry: Option<Entry>,
    // futures the scene spawned; the tick never waits for them
    tasks: Vec<Task>,
    // results that arrived for handles nobody has polled yet
    results: HashMap<i32, CallResult>,
}

thread_local! {
    static RUNTIME: RefCell<Runtime> = RefCell::new(Runtime::default());
}

/// Resolves when the host delivers the event for this handle.
struct Handle(i32);

impl Future for Handle {
    type Output = CallResult;

    fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<CallResult> {
        match RUNTIME.with(|rt| rt.borrow_mut().results.remove(&self.0)) {
            Some(result) => Poll::Ready(result),
            None => Poll::Pending,
        }
    }
}

pub fn log_info(message: &str) {
    unsafe { log(0, message.as_ptr(), message.len()) }
}

pub fn log_error(message: &str) {
    unsafe { log(1, message.as_ptr(), message.len()) }
}

pub fn elapsed_ms() -> f64 {
    unsafe { now_ms() }
}

/// The host's id for a method name, or `None` when this host does not implement it.
pub fn method_id(name: &str) -> Option<i32> {
    match unsafe { method(name.as_ptr(), name.len()) } {
        0 => None,
        id => Some(id),
    }
}

pub async fn call_method(method: i32, request: &[u8]) -> CallResult {
    Handle(unsafe { call(method, request.as_ptr(), request.len()) }).await
}

pub fn call_method_sync(method: i32, request: &[u8]) -> CallResult {
    let len = unsafe { call_sync(method, request.as_ptr(), request.len()) };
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

/// Send this tick's CRDT messages; resolves with the engine's messages for the scene.
pub async fn crdt_send_to_renderer(messages: &[u8]) -> CallResult {
    Handle(unsafe { crdt_send(messages.as_ptr(), messages.len()) }).await
}

/// The engine's current CRDT state for the scene, without sending anything.
pub async fn crdt_get_state() -> CallResult {
    Handle(unsafe { crdt_recv() }).await
}

/// Run a future alongside the ticks. A tick never waits for it.
pub fn spawn(future: impl Future<Output = ()> + 'static) {
    RUNTIME.with(|rt| rt.borrow_mut().tasks.push(Box::pin(future)));
}

fn take_events() {
    loop {
        let mut header = [0u32; 3];
        if unsafe { event_peek(header.as_mut_ptr()) } == 0 {
            return;
        }
        let [handle, kind, len] = header;
        let mut payload = vec![0u8; len as usize];
        unsafe { event_take(payload.as_mut_ptr(), payload.len()) };
        let result = match kind {
            EVENT_RESULT => Ok(payload),
            EVENT_ERROR => Err(String::from_utf8_lossy(&payload).into_owned()),
            // streams are not used by this scene
            _ => continue,
        };
        RUNTIME.with(|rt| rt.borrow_mut().results.insert(handle as i32, result));
    }
}

fn noop_waker() -> Waker {
    const VTABLE: RawWakerVTable = RawWakerVTable::new(|_| RAW, |_| {}, |_| {}, |_| {});
    const RAW: RawWaker = RawWaker::new(std::ptr::null(), &VTABLE);
    unsafe { Waker::from_raw(RAW) }
}

// Everything is polled on every entry: the host only calls in when an event is ready, and a
// scene has a handful of futures.
fn drive() -> i32 {
    take_events();
    let waker = noop_waker();
    let mut context = Context::from_waker(&waker);

    // not borrowed while polling: a task may spawn, or look up a result
    let mut tasks = RUNTIME.with(|rt| std::mem::take(&mut rt.borrow_mut().tasks));
    tasks.retain_mut(|task| task.as_mut().poll(&mut context).is_pending());
    RUNTIME.with(|rt| {
        let mut rt = rt.borrow_mut();
        tasks.append(&mut rt.tasks);
        rt.tasks = tasks;
    });

    let Some(mut entry) = RUNTIME.with(|rt| rt.borrow_mut().entry.take()) else {
        return DONE;
    };
    match entry.as_mut().poll(&mut context) {
        Poll::Pending => {
            RUNTIME.with(|rt| rt.borrow_mut().entry = Some(entry));
            PENDING
        }
        Poll::Ready(Ok(())) => DONE,
        Poll::Ready(Err(error)) => {
            log_error(&error);
            SCENE_ERROR
        }
    }
}

fn enter(entry: impl Future<Output = Result<(), String>> + 'static) -> i32 {
    RUNTIME.with(|rt| rt.borrow_mut().entry = Some(Box::pin(entry)));
    drive()
}

#[no_mangle]
pub extern "C" fn dcl_abi_version() -> i32 {
    1
}

#[no_mangle]
pub extern "C" fn dcl_on_start() -> i32 {
    std::panic::set_hook(Box::new(|info| {
        log_error(&format!("scene panicked: {info}"))
    }));
    enter(crate::engine::on_start())
}

#[no_mangle]
pub extern "C" fn dcl_on_update(dt: f64) -> i32 {
    enter(crate::engine::on_update(dt as f32))
}

#[no_mangle]
pub extern "C" fn dcl_resume() -> i32 {
    drive()
}
