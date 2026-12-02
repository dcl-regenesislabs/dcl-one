use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use crate::{default_color_grading, scatter_bloom, BLOOM_SCATTER};
use anyhow::anyhow;
use bevy::log::{error, warn};
use bevy::{
    core_pipeline::tonemapping::{DebandDither, Tonemapping},
    ecs::bundle::Bundle,
    pbr::ShadowFilteringMethod,
};

use futures_util::{
    stream::{SplitSink, SplitStream},
    SinkExt, StreamExt,
};
use serde::Serialize;
pub use tungstenite::client::IntoClientRequest;
use ws_stream_wasm::{WsMessage, WsMeta, WsStream};

pub(crate) struct Trace;

impl Trace {
    pub(crate) fn start(_request: &reqwest::Request) -> Option<Self> {
        None
    }

    pub(crate) fn response(&self, _response: &reqwest::Response) {}

    pub(crate) fn finish(&mut self, _size: u64) {}

    pub(crate) fn fail(&mut self, _reason: &str) {}
}

pub struct WebSocket {
    _meta: WsMeta,
    stream: WsStream,
}

impl WebSocket {
    pub async fn send(&mut self, item: tungstenite::Message) -> Result<(), anyhow::Error> {
        let message = match item {
            tungstenite::Message::Text(text) => ws_stream_wasm::WsMessage::Text(text),
            tungstenite::Message::Binary(bin) => ws_stream_wasm::WsMessage::Binary(bin),
            tungstenite::Message::Close(_) => {
                return self.stream.close().await.map_err(|e| anyhow!(e));
            }
            _ => return Err(anyhow!("unexpected message {item:?}")),
        };

        self.stream.send(message).await.map_err(|e| anyhow!(e))
    }

    pub async fn next(&mut self) -> Option<Result<tungstenite::Message, anyhow::Error>> {
        let next = self.stream.next().await;
        match next {
            Some(WsMessage::Text(text)) => Some(Ok(tungstenite::Message::Text(text))),
            Some(WsMessage::Binary(bin)) => Some(Ok(tungstenite::Message::Binary(bin))),
            None => None,
        }
    }

    pub fn split(self) -> (WebSocketSplitSink, WebSocketSplitStream) {
        let (sink, stream) = self.stream.split();
        (WebSocketSplitSink { sink }, WebSocketSplitStream { stream })
    }
}

pub struct WebSocketSplitSink {
    sink: SplitSink<WsStream, WsMessage>,
}

impl WebSocketSplitSink {
    pub async fn send(&mut self, item: tungstenite::Message) -> Result<(), anyhow::Error> {
        let message = match item {
            tungstenite::Message::Text(text) => ws_stream_wasm::WsMessage::Text(text),
            tungstenite::Message::Binary(bin) => ws_stream_wasm::WsMessage::Binary(bin),
            tungstenite::Message::Close(_) => {
                return self.sink.close().await.map_err(|e| anyhow!(e));
            }
            _ => return Err(anyhow!("unexpected message {item:?}")),
        };

        self.sink.send(message).await.map_err(|e| anyhow!(e))
    }
}

pub struct WebSocketSplitStream {
    stream: SplitStream<WsStream>,
}

impl WebSocketSplitStream {
    pub async fn next(&mut self) -> Option<Result<tungstenite::Message, anyhow::Error>> {
        let next = self.stream.next().await;
        match next {
            Some(WsMessage::Text(text)) => Some(Ok(tungstenite::Message::Text(text))),
            Some(WsMessage::Binary(bin)) => Some(Ok(tungstenite::Message::Binary(bin))),
            None => None,
        }
    }
}

pub async fn websocket<R>(request: R) -> Result<WebSocket, anyhow::Error>
where
    R: IntoClientRequest + Unpin,
{
    let request = request.into_client_request()?;
    let url = request.uri().to_string();
    let headers = request.headers();
    let protocol = headers.get("Sec-Websocket-Protocol");
    let (_meta, stream) = ws_stream_wasm::WsMeta::connect(
        &url,
        protocol
            .as_ref()
            .map(|protocol| vec![protocol.to_str().unwrap()]),
    )
    .await?;
    Ok(WebSocket { _meta, stream })
}

pub trait ReqwestBuilderExt {
    fn connect_timeout(self, timeout: Duration) -> Self;
    fn use_native_tls(self) -> Self;
}

impl ReqwestBuilderExt for reqwest::ClientBuilder {
    fn connect_timeout(self, _timeout: Duration) -> Self {
        self
    }

    fn use_native_tls(self) -> Self {
        self
    }
}

impl ReqwestBuilderExt for reqwest::RequestBuilder {
    fn connect_timeout(self, _timeout: Duration) -> Self {
        self
    }

    fn use_native_tls(self) -> Self {
        self
    }
}

pub fn compat<F>(f: F) -> F {
    f
}

pub fn project_directories() -> Option<directories::ProjectDirs> {
    None
}
pub fn write_config_file<T: Serialize>(config: &T) {
    use futures_lite::io::AsyncWriteExt;
    let json = match serde_json::to_string(config) {
        Ok(json) => json,
        Err(e) => {
            error!("couldn't serialize config file: {e:?}");
            return;
        }
    };

    // Systems may run on a compute worker; the io pool drives this on the engine worker's event loop.
    bevy::tasks::IoTaskPool::get()
        .spawn(async move {
            let mut f = match web_fs::File::create("config.json").await {
                Ok(f) => f,
                Err(e) => {
                    warn!("couldn't create config file: {e:?}");
                    return;
                }
            };

            if let Err(e) = f.write_all(json.as_bytes()).await {
                warn!("couldn't write config file: {e:?}");
            }
        })
        .detach();
}

/// The sequence number of the latest whole write of each state file (`state_slots`).
static STATE_SEQ: spin::RwLock<Vec<(String, u64)>> = spin::RwLock::new(Vec::new());

fn state_seq(name: &str) -> Option<u64> {
    STATE_SEQ
        .read()
        .iter()
        .find(|(known, _)| known == name)
        .map(|(_, seq)| *seq)
}

fn set_state_seq(name: &str, seq: Option<u64>) {
    let mut known = STATE_SEQ.write();
    known.retain(|(other, _)| other != name);
    if let Some(seq) = seq {
        known.push((name.to_owned(), seq));
    }
}

/// The bytes of each slot of `name` that exists.
async fn read_state_slots(name: &str) -> std::io::Result<Vec<Vec<u8>>> {
    use futures_lite::io::AsyncReadExt;
    let mut slots = Vec::new();
    for slot in crate::state_slots::slot_names(name) {
        let mut file = match web_fs::File::open(&slot).await {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).await?;
        slots.push(bytes);
    }
    Ok(slots)
}

/// The latest whole write of `name` in the origin's private file system; `None` when there is
/// none. The origin's file system has no atomic replace, so each write goes to one
/// of two slots (`state_slots`).
pub async fn read_state_file(name: &str) -> std::io::Result<Option<String>> {
    let newest = crate::state_slots::newest(&read_state_slots(name).await?);
    set_state_seq(name, Some(newest.as_ref().map_or(0, |(seq, _)| *seq)));
    Ok(newest.map(|(_, contents)| contents))
}

/// Replaces `name` in the origin's private file system, whole or not at all: the write goes to the
/// slot that does not hold the latest whole write, and a failed one is retried there. The sequence
/// is this worker's: another tab writing the same file can overwrite this one's newest slot, so
/// with two tabs the newest whole slot read back need not be the latest write.
pub async fn write_state_file(name: &str, contents: &[u8]) -> std::io::Result<()> {
    use futures_lite::io::AsyncWriteExt;
    let latest = match state_seq(name) {
        Some(seq) => seq,
        None => {
            crate::state_slots::newest(&read_state_slots(name).await?).map_or(0, |(seq, _)| seq)
        }
    };
    let seq = latest + 1;
    let mut file = web_fs::File::create(crate::state_slots::slot_name(name, seq)).await?;
    file.write_all(&crate::state_slots::frame(seq, contents))
        .await?;
    file.flush().await?;
    set_state_seq(name, Some(seq));
    Ok(())
}

/// Removes `name` from the origin's private file system, the slot holding the latest write last,
/// so that a removal cut short never leaves an older write to be read back.
pub async fn remove_state_file(name: &str) -> std::io::Result<()> {
    let newest = crate::state_slots::slot_name(name, state_seq(name).unwrap_or(0));
    let mut slots = crate::state_slots::slot_names(name);
    slots.sort_by_key(|slot| *slot == newest);
    for slot in slots {
        match web_fs::remove_file(&slot).await {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    set_state_seq(name, None);
    Ok(())
}

/// Whether `write_state_file_at_exit` writes: on the web, no.
pub const STATE_FILE_WRITTEN_AT_EXIT: bool = false;

/// At exit: the web has no last frame to rely on, so the latest write is what the next run reads;
/// `pending` is left to finish on its own and `contents` is not written.
pub fn write_state_file_at_exit(
    _name: &str,
    _contents: Option<Vec<u8>>,
    pending: Option<bevy::tasks::Task<std::io::Result<()>>>,
) -> std::io::Result<()> {
    if let Some(pending) = pending {
        pending.detach();
    }
    Ok(())
}

#[derive(Default)]
pub struct AsyncRwLock<T>(spin::RwLock<T>);

impl<T> AsyncRwLock<T> {
    pub fn new(value: T) -> Self {
        Self(spin::RwLock::new(value))
    }

    pub async fn read(&self) -> spin::RwLockReadGuard<'_, T> {
        self.0.read()
    }

    pub async fn write(&self) -> spin::RwLockWriteGuard<'_, T> {
        self.0.write()
    }

    pub fn blocking_read(&self) -> spin::RwLockReadGuard<'_, T> {
        self.0.read()
    }

    pub fn blocking_write(&self) -> spin::RwLockWriteGuard<'_, T> {
        self.0.write()
    }

    pub fn try_read(&self) -> Result<spin::RwLockReadGuard<'_, T>, NoError> {
        Ok(self.0.read())
    }

    pub fn try_write(&self) -> Result<spin::RwLockWriteGuard<'_, T>, NoError> {
        Ok(self.0.write())
    }
}

#[derive(Debug)]
pub struct NoError;

// The engine runs on a worker with no document to ask, so the page reports the browser's
// pointer-lock state here ([`report_pointer_lock`], exported by the root crate's web.rs and
// called from engine.js on `pointerlockchange` / `pointerlockerror`); page and engine share the
// wasm memory, so these two atomics are the whole channel. A request takes effect
// asynchronously (winit dispatches it to the page, the browser then fires the change event), so
// the engine marks its request pending and the page's next report settles it.
static POINTER_LOCKED: AtomicBool = AtomicBool::new(false);
static POINTER_LOCK_PENDING: AtomicBool = AtomicBool::new(false);

/// Page side: the browser's pointer-lock state changed (or a request was refused).
pub fn report_pointer_lock(locked: bool) {
    POINTER_LOCKED.store(locked, Ordering::Relaxed);
    POINTER_LOCK_PENDING.store(false, Ordering::Release);
}

/// The engine is about to request the pointer lock.
pub fn platform_pointer_lock_requested() {
    POINTER_LOCK_PENDING.store(true, Ordering::Relaxed);
}

/// The browser's pointer-lock state as last reported, or `None` while a request is pending.
pub fn platform_pointer_is_locked() -> Option<bool> {
    (!POINTER_LOCK_PENDING.load(Ordering::Acquire)).then(|| POINTER_LOCKED.load(Ordering::Relaxed))
}

/// The browser language as a BCP-47 tag (`en-GB`). The engine runs in a worker.
pub fn system_language() -> Option<String> {
    use wasm_bindgen::JsCast;
    js_sys::global()
        .dyn_into::<web_sys::WorkerGlobalScope>()
        .ok()
        .and_then(|scope| scope.navigator().language())
}

pub fn default_camera_components() -> impl Bundle {
    (
        Tonemapping::AcesFitted,
        DebandDither::Enabled,
        default_color_grading(),
        scatter_bloom(BLOOM_SCATTER),
        ShadowFilteringMethod::Gaussian,
    )
}

// Persist a scene's composite to the user's real filesystem via the File System Access API. The
// directory handle is acquired once with a picker and remembered in IndexedDB (keyed by scene id)
// so later saves skip the prompt. All of that lives in web_save.js; this just binds it. Returns
// the written path.
mod web_save {
    use wasm_bindgen::prelude::*;
    #[wasm_bindgen(module = "/src/web_save.js")]
    extern "C" {
        // `scene_target` is JSON `{root, projectId, parcels, title}` — web_save uses it to locate
        // and verify the scene's project folder under the granted directory handle.
        #[wasm_bindgen(catch, js_name = saveSceneFile)]
        pub async fn save_scene_file(
            scene_target: &str,
            rel_path: &str,
            bytes: &[u8],
        ) -> Result<JsValue, JsValue>;
    }
}

pub async fn save_scene_composite(
    _scene_hash: String,
    bytes: Vec<u8>,
    scene_target: String,
) -> Result<String, String> {
    match web_save::save_scene_file(&scene_target, "assets/scene/main.composite", &bytes).await {
        Ok(v) => Ok(v.as_string().unwrap_or_default()),
        Err(e) => Err(js_error_message(&e)),
    }
}

// Persist a file into the scene's project folder (File System Access API) at `rel_path` relative to
// the project root — the same handle/folder-match as the composite save, so imported assets land
// alongside main.composite with no extra prompt after the first save.
pub async fn write_scene_file(
    _scene_hash: &str,
    rel_path: &str,
    bytes: &[u8],
    scene_target: &str,
) -> Result<(), String> {
    web_save::save_scene_file(scene_target, rel_path, bytes)
        .await
        .map(|_| ())
        .map_err(|e| js_error_message(&e))
}

// Local DM history, in IndexedDB; see web_dm_history.js. Entries cross as JSON strings.
mod web_dm_history {
    use wasm_bindgen::prelude::*;
    #[wasm_bindgen(module = "/src/web_dm_history.js")]
    extern "C" {
        #[wasm_bindgen(catch, js_name = dmHistoryAppend)]
        pub async fn append(account: &str, partner: &str, entry_json: &str) -> Result<(), JsValue>;
        #[wasm_bindgen(catch, js_name = dmHistoryRead)]
        pub async fn read(account: &str, partner: &str) -> Result<JsValue, JsValue>;
        #[wasm_bindgen(catch, js_name = dmHistoryDelete)]
        pub async fn delete(account: &str, partner: &str) -> Result<(), JsValue>;
        #[wasm_bindgen(catch, js_name = dmHistoryTrim)]
        pub async fn trim(
            account: &str,
            partner: &str,
            keep: u32,
            keep_records: u32,
        ) -> Result<(), JsValue>;
    }
}

pub async fn dm_history_append(
    account: &str,
    partner: &str,
    entry: &crate::DmHistoryEntry,
) -> Result<(), String> {
    let json = serde_json::to_string(entry).map_err(|e| e.to_string())?;
    web_dm_history::append(account, partner, &json)
        .await
        .map_err(|e| js_error_message(&e))
}

pub async fn dm_history_read(
    account: &str,
    partner: &str,
) -> Result<Vec<crate::DmHistoryEntry>, String> {
    let json = web_dm_history::read(account, partner)
        .await
        .map_err(|e| js_error_message(&e))?;
    serde_json::from_str(&json.as_string().unwrap_or_default()).map_err(|e| e.to_string())
}

pub async fn dm_history_delete(account: &str, partner: &str) -> Result<(), String> {
    web_dm_history::delete(account, partner)
        .await
        .map_err(|e| js_error_message(&e))
}

/// Keeps only the last `keep` messages of a conversation and the reactions to them, within the
/// last `keep_records` records.
pub async fn dm_history_trim(
    account: &str,
    partner: &str,
    keep: usize,
    keep_records: usize,
) -> Result<(), String> {
    web_dm_history::trim(
        account,
        partner,
        keep.min(u32::MAX as usize) as u32,
        keep_records.min(u32::MAX as usize) as u32,
    )
    .await
    .map_err(|e| js_error_message(&e))
}

fn js_error_message(e: &wasm_bindgen::JsValue) -> String {
    e.as_string()
        .or_else(|| {
            js_sys::Reflect::get(e, &wasm_bindgen::JsValue::from_str("message"))
                .ok()
                .and_then(|m| m.as_string())
        })
        .unwrap_or_else(|| "save failed".to_string())
}

/// Deep-link sign-in is a native flow; the web page logs in through `LoginWithIdentity`.
pub mod deeplink {
    use std::time::Duration;

    pub fn ensure_scheme_handler() -> Result<(), anyhow::Error> {
        anyhow::bail!("deep-link sign-in is not available on web")
    }

    pub async fn await_signin(
        _request_id: &str,
        _timeout: Duration,
    ) -> Result<String, anyhow::Error> {
        anyhow::bail!("deep-link sign-in is not available on web")
    }
}

mod web_client_logins {
    use wasm_bindgen::prelude::*;
    #[wasm_bindgen(module = "/src/web_client_logins.js")]
    extern "C" {
        #[wasm_bindgen(catch, js_name = clientLoginsRead)]
        pub async fn read() -> Result<JsValue, JsValue>;
        #[wasm_bindgen(catch, js_name = clientLoginsWrite)]
        pub async fn write(json: &str) -> Result<JsValue, JsValue>;
    }
}

pub async fn client_logins_read() -> Result<String, String> {
    web_client_logins::read()
        .await
        .map_err(|e| js_error_message(&e))?
        .as_string()
        .ok_or_else(|| "invalid login queue".into())
}

pub async fn client_logins_write(json: String) -> Result<String, String> {
    web_client_logins::write(&json)
        .await
        .map_err(|e| js_error_message(&e))?
        .as_string()
        .ok_or_else(|| "invalid login queue receipt".into())
}
