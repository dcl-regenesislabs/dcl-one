//! `Intl`, which QuickJS does not have. The guest carries no locale data: `intl.js` defines
//! `Intl` and the locale-sensitive methods of `Number`, `BigInt`, `Date` and `String` over one
//! function, `__dcl_intl`, which is here. It asks the host (`Intl/Ask`) and is answered before
//! it returns.
//!
//! The user's time zone is asked of the host the same way, for QuickJS's own `Date`
//! (`__rquickjs_host_utc_offset_s`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use prost::Message;
use prost_reflect::{DynamicMessage, Value as Pb};
use rquickjs::{context::EvalOptions, Ctx, Exception, Function, Result};

use crate::api::API;

const METHOD: &str = "Intl/Ask";

// `IntlError`, as the reply numbers them; any other that is not zero is a plain `Error`
const ERROR: i32 = 1;
const RANGE_ERROR: i32 = 2;
const TYPE_ERROR: i32 = 3;

thread_local! {
    /// The method's id, once `install` has found a host that answers it.
    static ASKS: Cell<i32> = const { Cell::new(0) };
    /// Seconds east of UTC in the user's time zone, by quarter of an hour since 1970.
    static OFFSETS: RefCell<HashMap<i64, i32>> = RefCell::new(HashMap::new());
}

/// A quarter of an hour, in seconds. The host is asked for the offset at the start of a
/// quarter and that is taken for the whole of it: zones change their clocks on a quarter-hour
/// of UTC. (The exceptions are decades old, and there a time is read wrong to the quarter's end.)
const QUARTER: i64 = 900;
/// How many quarters are remembered before all are forgotten.
const QUARTERS_KEPT: usize = 4096;

/// Defines `Intl` for the scene when the host answers for it. With a host that does not, a
/// scene has what QuickJS has: no `Intl`, which scenes look for before they use it, and the
/// prototypes' own methods.
pub fn install(ctx: &Ctx<'_>) -> Result<()> {
    let id = API.with(|api| api.method(METHOD).map_or(0, |method| method.id(METHOD)));
    if id == 0 {
        return Ok(());
    }
    ASKS.set(id);
    let ask = Function::new(ctx.clone(), move |ctx: Ctx<'_>, request: String| {
        ask(&ctx, id, request)
    })?;
    ctx.globals().set("__dcl_intl", ask)?;
    let mut options = EvalOptions::default();
    options.filename = Some("intl.js".to_owned());
    ctx.eval_with_options(include_str!("intl.js"), options)
}

/// One request as JSON text, answered with the result as JSON text, or thrown as the error
/// the host named.
fn ask(ctx: &Ctx<'_>, id: i32, request: String) -> Result<String> {
    answer(id, request).map_err(|(error, text)| match error {
        RANGE_ERROR => Exception::throw_range(ctx, &text),
        TYPE_ERROR => Exception::throw_type(ctx, &text),
        _ => Exception::throw_message(ctx, &text),
    })
}

/// The host's answer to one request, or the error it named (as `IntlError` numbers them) and
/// its message. A call that fails is a plain error.
fn answer(id: i32, request: String) -> std::result::Result<String, (i32, String)> {
    API.with(|api| {
        let method = api.method(METHOD).expect("asked for by `install`");
        let mut message = method.empty_request();
        message.set_field_by_name("request", Pb::String(request));
        let reply = crate::answered_at_once(id, &message.encode_to_vec())
            .map_err(|error| (ERROR, error))?;
        let reply = DynamicMessage::decode(method.output.clone(), reply.as_slice())
            .map_err(|error| (ERROR, error.to_string()))?;
        let text = reply
            .get_field_by_name("text")
            .and_then(|text| text.as_str().map(str::to_owned))
            .unwrap_or_default();
        let error = reply
            .get_field_by_name("error")
            .and_then(|error| error.as_enum_number());
        match error.unwrap_or(0) {
            0 => Ok(text),
            error => Err((error, text)),
        }
    })
}

/// For QuickJS's `Date`, whose local time is read through this (`quickjs-time-zone.patch`):
/// seconds east of UTC in the user's time zone at a time, in seconds since 1970. The host
/// knows the zone and its rules, and is asked once for each quarter of an hour a scene reads
/// a time in. With a host that does not answer, local time is UTC.
#[no_mangle]
pub extern "C" fn __rquickjs_host_utc_offset_s(unix_seconds: f64) -> i32 {
    let id = ASKS.get();
    if id == 0 || !unix_seconds.is_finite() {
        return 0;
    }
    let quarter = (unix_seconds / QUARTER as f64).floor() as i64;
    if let Some(offset) = OFFSETS.with_borrow(|offsets| offsets.get(&quarter).copied()) {
        return offset;
    }
    let request = format!(
        r#"{{"kind":"TimeZone","locales":[],"options":{{}},"method":"offset","args":[{}]}}"#,
        quarter.saturating_mul(QUARTER * 1000)
    );
    let offset = answer(id, request)
        .ok()
        .and_then(|seconds| seconds.parse().ok())
        .unwrap_or(0);
    OFFSETS.with_borrow_mut(|offsets| {
        if offsets.len() >= QUARTERS_KEPT {
            offsets.clear();
        }
        offsets.insert(quarter, offset);
    });
    offset
}
