use crate::{WasmError, WorkerContext};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub async fn op_comms_send_string(state: &WorkerContext, message: String) -> Result<(), WasmError> {
    dcl_js::comms::op_comms_send_string(state.rc(), message)
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub async fn op_comms_send_binary_single(
    state: &WorkerContext,
    message: js_sys::ArrayBuffer,
    recipient: Option<String>,
) -> Result<bool, WasmError> {
    let view = js_sys::Uint8Array::new(&message);
    dcl_js::comms::op_comms_send_binary_single(state.rc(), &view.to_vec(), recipient)
        .await
        .map_err(WasmError::from)
}

#[wasm_bindgen]
pub fn op_comms_drop_binary(state: &WorkerContext, count: f64) {
    dcl_js::comms::op_comms_drop_binary(state.rc(), count as u64);
}

#[wasm_bindgen]
pub async fn op_comms_recv_binary(state: &WorkerContext) -> Result<js_sys::Array, WasmError> {
    let data = dcl_js::comms::op_comms_recv_binary(state.rc()).await;

    data.map(|r| {
        r.into_iter()
            .map(|v| v.into_boxed_slice())
            .map(JsValue::from)
            .collect()
    })
    .map_err(WasmError::from)
}
