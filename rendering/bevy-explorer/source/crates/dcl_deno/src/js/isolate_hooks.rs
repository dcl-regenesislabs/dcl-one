//! Isolate-wide V8 callbacks. Scene code reaches these without any op, and a panic inside a V8
//! callback aborts the sidecar. The stack-trace callback runs no scene code; both tolerate
//! termination and never panic. deno_core's stack-trace callback reads getters and calls
//! `Error.prepareStackTrace`, and its WebAssembly callback unwraps a settle that fails while the
//! isolate terminates. Settling a compile result still reads `then` on it, as any promise
//! resolution does.

use deno_core::{
    error::{format_frame, JsStackFrame, NoAnsiColors},
    v8,
};

/// Installs the hooks below, replacing deno_core's.
pub fn install(isolate: &mut v8::Isolate) {
    isolate.set_prepare_stack_trace_callback(prepare_stack_trace);
    isolate.set_wasm_async_resolve_promise_callback(settle_wasm_compilation);
}

const MAX_HEADER_UNITS: usize = 64 * 1024;
const MAX_FRAME_PART_UNITS: usize = 4 * 1024;
const MAX_STACK_BYTES: usize = 1024 * 1024;

/// `error.stack` in deno_core's format, built without running scene code: V8 does not stop
/// JS running inside this callback, not even to terminate it. Only data properties are read,
/// so a getter, a proxy or a scene's `Error.prepareStackTrace` never runs, and every string is
/// cut to a bounded length.
fn prepare_stack_trace<'s, 'i>(
    scope: &mut v8::PinScope<'s, 'i>,
    error: v8::Local<'s, v8::Value>,
    callsites: v8::Local<'s, v8::Array>,
) -> v8::Local<'s, v8::Value> {
    v8::tc_scope!(let scope, scope);
    let undefined: v8::Local<v8::Value> = v8::undefined(scope).into();
    if let Ok(object) = v8::Local::<v8::Object>::try_from(error) {
        // deno_core reads the call sites from here when it reports an uncaught error
        if let Some(name) = v8::String::new(scope, "deno_core::call_site_evals") {
            let key = v8::Private::for_api(scope, Some(name));
            let _ = object.set_private(scope, key, callsites.into());
        }
    }
    let mut stack = header(scope, error);
    for index in 0..callsites.length() {
        if stack.len() > MAX_STACK_BYTES {
            stack.push_str("\n    ...");
            break;
        }
        let Some(callsite) = callsites
            .get_index(scope, index)
            .and_then(|c| v8::Local::<v8::Object>::try_from(c).ok())
        else {
            break;
        };
        let Some(frame) = read_frame(scope, callsite) else {
            break;
        };
        stack.push_str("\n    at ");
        stack.push_str(&format_frame::<NoAnsiColors>(&frame, None));
    }
    v8::String::new(scope, &stack)
        .map(Into::into)
        .unwrap_or(undefined)
}

/// A data property found on `object` or its prototypes; `None` if it is missing, an accessor,
/// or behind a proxy.
fn data_property<'s>(
    scope: &v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    name: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let key: v8::Local<v8::Name> = v8::String::new(scope, name)?.into();
    let get = v8::String::new(scope, "get")?.into();
    let set = v8::String::new(scope, "set")?.into();
    let value = v8::String::new(scope, "value")?.into();
    let mut current = object;
    for _ in 0..32 {
        if current.is_proxy() {
            return None;
        }
        let descriptor = current.get_own_property_descriptor(scope, key)?;
        if let Ok(descriptor) = v8::Local::<v8::Object>::try_from(descriptor) {
            if descriptor.has_own_property(scope, get)?
                || descriptor.has_own_property(scope, set)?
            {
                return None;
            }
            return descriptor.get(scope, value);
        }
        current = v8::Local::<v8::Object>::try_from(current.get_prototype(scope)?).ok()?;
    }
    None
}

fn header<'s>(scope: &v8::PinScope<'s, '_>, error: v8::Local<'s, v8::Value>) -> String {
    let Ok(object) = v8::Local::<v8::Object>::try_from(error) else {
        return String::new();
    };
    let field = |name: &str| {
        data_property(scope, object, name)
            .or_else(|| own_symbol_field(scope, object, name))
            .filter(|v| !v.is_undefined())
            .and_then(|v| {
                if v.is_null() {
                    Some("null".to_owned())
                } else {
                    bounded_string(scope, v, MAX_HEADER_UNITS)
                }
            })
    };
    let message = field("message").unwrap_or_default();
    let name = field("name").unwrap_or_else(|| "Error".to_owned());
    match (message.is_empty(), name.is_empty()) {
        (false, false) => format!("{name}: {message}"),
        (false, true) => message,
        (true, false) => name,
        (true, true) => String::new(),
    }
}

/// The value of an own data property keyed by a symbol described as `description`. deno_web's
/// `DOMException` keeps its name and message under such symbols and exposes them only through
/// prototype getters, which this file does not call.
fn own_symbol_field<'s>(
    scope: &v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    description: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    if object.is_proxy() {
        return None;
    }
    let keys = object.get_own_property_names(
        scope,
        v8::GetPropertyNamesArgs {
            mode: v8::KeyCollectionMode::OwnOnly,
            property_filter: v8::PropertyFilter::SKIP_STRINGS,
            index_filter: v8::IndexFilter::SkipIndices,
            key_conversion: v8::KeyConversionMode::KeepNumbers,
        },
    )?;
    let value = v8::String::new(scope, "value")?;
    for index in 0..keys.length().min(64) {
        let Some(symbol) = keys
            .get_index(scope, index)
            .and_then(|k| v8::Local::<v8::Symbol>::try_from(k).ok())
        else {
            continue;
        };
        let Ok(named) = v8::Local::<v8::String>::try_from(symbol.description(scope)) else {
            continue;
        };
        // Only the ASCII field names 'message' and 'name' are requested here.
        if named.length() != description.len() || named.to_rust_string_lossy(scope) != description {
            continue;
        }
        let descriptor = object.get_own_property_descriptor(scope, symbol.into())?;
        let descriptor = v8::Local::<v8::Object>::try_from(descriptor).ok()?;
        if !descriptor.has_own_property(scope, value.into())? {
            return None;
        }
        return descriptor.get(scope, value.into());
    }
    None
}

/// A primitive as a string of at most `max_units` UTF-16 units. `None` for null, undefined,
/// symbols and objects, whose conversion could run scene code.
fn bounded_string(
    scope: &v8::PinScope<'_, '_>,
    value: v8::Local<v8::Value>,
    max_units: usize,
) -> Option<String> {
    if value.is_null_or_undefined() || value.is_symbol() || value.is_object() {
        return None;
    }
    let string = value.to_string(scope)?;
    let length = string.length();
    let mut units = vec![0u16; length.min(max_units)];
    string.write_v2(scope, 0, &mut units, v8::WriteFlags::empty());
    let mut out = String::from_utf16_lossy(&units);
    if length > max_units {
        out.push('…');
    }
    Some(out)
}

/// The parts of a V8 call site that deno_core's formatter reads.
fn read_frame<'s>(
    scope: &v8::PinScope<'s, '_>,
    callsite: v8::Local<'s, v8::Object>,
) -> Option<JsStackFrame> {
    let call = |name: &str| -> Option<v8::Local<'s, v8::Value>> {
        let method = data_property(scope, callsite, name)?;
        let method = v8::Local::<v8::Function>::try_from(method).ok()?;
        method.call(scope, callsite.into(), &[])
    };
    let file_name = call("getFileName")?;
    let line = call("getLineNumber")?;
    let column = call("getColumnNumber")?;
    let eval_origin = call("getEvalOrigin")?;
    let type_name = call("getTypeName")?;
    let function_name = call("getFunctionName")?;
    let method_name = call("getMethodName")?;
    let is_top_level = call("isToplevel")?;
    let is_eval = call("isEval")?;
    let is_native = call("isNative")?;
    let is_constructor = call("isConstructor")?;
    let is_async = call("isAsync")?;
    let is_promise_all = call("isPromiseAll")?;
    let promise_index = call("getPromiseIndex")?;
    let number = |v: v8::Local<v8::Value>| v.is_number().then(|| v.integer_value(scope)).flatten();
    let file_name =
        bounded_string(scope, file_name, MAX_FRAME_PART_UNITS).filter(|name| !name.is_empty());
    let eval_origin = bounded_string(scope, eval_origin, MAX_FRAME_PART_UNITS);
    let is_wasm = file_name
        .as_deref()
        .is_some_and(|name| name.starts_with("wasm://"));
    // deno_core subtracts one from the 1-based Wasm coordinates.
    let position = |value| number(value).filter(|value| !is_wasm || *value > 0);
    Some(JsStackFrame {
        file_name,
        line_number: position(line),
        column_number: position(column),
        is_eval: is_eval.is_true() && eval_origin.is_some(),
        eval_origin,
        type_name: bounded_string(scope, type_name, MAX_FRAME_PART_UNITS),
        function_name: bounded_string(scope, function_name, MAX_FRAME_PART_UNITS)
            .filter(|name| !name.is_empty()),
        method_name: bounded_string(scope, method_name, MAX_FRAME_PART_UNITS),
        is_top_level: Some(is_top_level.is_true()),
        is_native: is_native.is_true(),
        is_constructor: is_constructor.is_true(),
        is_async: is_async.is_true(),
        is_promise_all: is_promise_all.is_true(),
        is_wasm,
        promise_index: number(promise_index),
    })
}

/// Settles an asynchronous WebAssembly compile; the promise may already be unusable when the
/// isolate is terminating. Remove this override once the runtime includes the fix from
/// denoland/deno#37235.
extern "C" fn settle_wasm_compilation(
    _isolate: v8::UnsafeRawIsolatePtr,
    context: v8::Local<v8::Context>,
    resolver: v8::Local<v8::PromiseResolver>,
    result: v8::Local<v8::Value>,
    success: v8::WasmAsyncSuccess,
) {
    // SAFETY: V8 passes a live context for this callback
    v8::callback_scope!(unsafe scope, context);
    if success == v8::WasmAsyncSuccess::Success {
        let _ = resolver.resolve(scope, result);
    } else {
        let _ = resolver.reject(scope, result);
    }
}
