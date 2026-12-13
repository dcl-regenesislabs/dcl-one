//! Runs scenes in a wasm container (`wasm_guest`): a scene that is a wasm module, or a
//! javascript scene inside the interpreter guest.

mod fetch;
mod local_storage;
mod stats;
mod wasm_guest;
pub use wasm_guest::prepare_runtime_files;
mod websocket;

use std::{
    panic::{self, AssertUnwindSafe},
    sync::Mutex,
    thread::JoinHandle,
};

use bevy::{log::error, platform::collections::HashMap};
use common::{
    structs::{GlobalCrdtStateUpdate, SceneJsFile},
    sync::MutexExt,
};
use dcl_js::KillFlag;
use dcl_types::{
    interface::{crdt_context::CrdtContext, CrdtComponentInterfaces, CrdtStore},
    RendererResponse, SceneId, SceneResponse, SceneResponseSender,
};
use once_cell::sync::Lazy;
use system_bridge::SystemApi;
use tokio::sync::mpsc::UnboundedSender;

/// Compile the packaged guest used by JavaScript scenes before starting their first tick.
pub fn prewarm_interpreter() -> bool {
    wasm_guest::interpreter().is_some()
}

/// The kill flag of each scene that has a thread: the only way out of running wasm.
pub(crate) static KILL_FLAGS: Lazy<Mutex<HashMap<SceneId, KillFlag>>> = Lazy::new(Default::default);

/// Stops the scene even if it is stuck in a loop, so the scene thread unwinds and exits: a
/// running guest is interrupted to check its flag. No-op if the scene thread has already
/// exited.
pub fn terminate_scene(scene_id: SceneId) {
    if let Some(kill_flag) = KILL_FLAGS.lock_ignore_poison().get(&scene_id) {
        bevy::log::warn!("[{scene_id:?}] scene thread still running after kill; force-terminating");
        kill_flag.kill();
    }
}

/// Starts the scene on a thread of its own. An error is the system's, with no thread started.
#[allow(clippy::too_many_arguments)]
pub fn spawn_scene(
    initial_crdt_store: CrdtStore,
    scene_context: CrdtContext,
    scene_js: SceneJsFile,
    crdt_component_interfaces: CrdtComponentInterfaces,
    renderer_sender: SceneResponseSender,
    global_update_receiver: tokio::sync::broadcast::Receiver<GlobalCrdtStateUpdate>,
    storage_root: String,
    super_user: Option<tokio::sync::mpsc::UnboundedSender<SystemApi>>,
    scene_origin: bevy::prelude::Vec3,
) -> std::io::Result<(UnboundedSender<RendererResponse>, JoinHandle<()>)> {
    let id = scene_context.scene_id;
    let (main_sx, thread_rx) = tokio::sync::mpsc::unbounded_channel::<RendererResponse>();

    let thread = std::thread::Builder::new()
        .name(format!("scene thread {:?}", id.0))
        .stack_size(8388608)
        .spawn(move || {
            let thread_result = panic::catch_unwind(AssertUnwindSafe(|| {
                // A wasm scene is its own guest. A javascript one runs in the interpreter
                // guest, rewritten onto its native core where the rewrite knows the scene's SDK.
                let (code, (scene_js, rewritten)) = match scene_js.wasm_module() {
                    Some(wasm) => (wasm_guest::Code::Scene(wasm), (scene_js, false)),
                    None => match wasm_guest::interpreter() {
                        Some(interpreter) => (
                            wasm_guest::Code::Interpreter(interpreter),
                            wasm_guest::for_the_interpreter(scene_js, &scene_context),
                        ),
                        None => {
                            let message = "there is no interpreter guest to run a javascript scene";
                            error!("[{id:?}] {message}");
                            let _ =
                                renderer_sender.try_send(SceneResponse::Error(message.to_owned()));
                            return;
                        }
                    },
                };
                wasm_guest::scene_thread(
                    wasm_guest::SceneStart {
                        code,
                        initial_crdt_store,
                        scene_context,
                        storage_root,
                        scene_js,
                        rewritten,
                        crdt_component_interfaces,
                        thread_sx: renderer_sender,
                        thread_rx,
                        global_update_receiver,
                        super_user,
                        scene_origin,
                    },
                    wasm_guest::Outside::default(),
                )
            }));

            if let Err(e) = thread_result {
                error!("[{id:?}] caught scene thread panic: {e:?}");
            }

            KILL_FLAGS.lock_ignore_poison().remove(&id);
        })?;

    Ok((main_sx, thread))
}

/// Microseconds of CPU time consumed by the calling thread. The scene loop runs lockstep with
/// the renderer (a tick blocks on the crdt round-trip), so wall time would count idle waiting
/// as script time; thread CPU time only advances while the scene actually executes. Non-unix
/// targets fall back to wall time.
pub(crate) fn thread_cpu_us() -> u64 {
    #[cfg(unix)]
    {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: ts is a valid, writable timespec
        if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) } == 0 {
            (ts.tv_sec as u64) * 1_000_000 + (ts.tv_nsec as u64) / 1_000
        } else {
            0
        }
    }
    #[cfg(not(unix))]
    {
        use std::sync::OnceLock;
        static START: OnceLock<std::time::Instant> = OnceLock::new();
        START
            .get_or_init(std::time::Instant::now)
            .elapsed()
            .as_micros() as u64
    }
}
