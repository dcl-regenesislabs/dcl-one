//! Where a scene's script time goes: while the host asks for it, the running script's stack is
//! noted each so many milliseconds of script time, and handed over when the host says to stop.
//!
//! QuickJS calls the handler below every so many calls and jumps of the script it runs, and the
//! stack is the one a new `Error` is given. While the host asks, that is every `PERIOD` of them
//! and as each call of a function that is not a script's returns
//! (`quickjs-interrupt-period.patch`): often enough that the clock says which look is noted, and
//! not how many calls and jumps the script running makes. What such a call took is the calling
//! function's own time, at the line of the call.
//!
//! Time counts only inside an entry point. A stack is noted at the first look after each mark,
//! and carries the time from the mark before to that mark, so the notes add up to the time the
//! scene took. The marks are a varying time apart, half the interval asked for to half as much
//! again: updates that are all alike are then not always looked at in the same place.
//!
//! A frame's line and column are where that function last made a call, which for the function
//! on top is not the line being run.

use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::{c_int, c_void},
};

use rquickjs::{qjs, Ctx, Object, Persistent};

// frames kept of a stack: QuickJS itself stops at 64
const DEPTH: i32 = 48;
// what the stacks handed over may come to: a note whose stack is one too many is counted, and
// its stack is not kept
const MOST_BYTES: usize = 1024 * 1024;

const VERSION: u32 = 1;

// how many calls and jumps of the script go by between two looks
const PERIOD: c_int = 100;

// `quickjs-interrupt-period.patch`
extern "C" {
    fn JS_SetInterruptPeriod(ctx: *mut qjs::JSContext, period: c_int);
}

struct Profile {
    interval_ms: f64,
    // how long after the last mark the next one is
    next_ms: f64,
    // what the times between marks are drawn from: never 0
    drawn: u32,
    // when the time not yet counted began: `None` outside an entry point
    since: Option<f64>,
    // the looks since then, and what one takes, which is not the scene's time: it is found as
    // the host asks, and a script that calls many short functions has a look for each
    looks: u32,
    look_ms: f64,
    // time counted since the last mark
    owed_ms: f64,
    notes: u32,
    // time by stack, as QuickJS writes one
    stacks: HashMap<String, f64>,
    kept_bytes: usize,
    // time of the notes whose stack was not kept, or could not be read
    unplaced_ms: f64,
}

thread_local! {
    static PROFILE: RefCell<Option<Profile>> = const { RefCell::new(None) };
    // the interpreter's own `Error`, from before any script ran: where the limits a stack is
    // written under are set, whatever the scene has made of the global since
    static ERROR: RefCell<Option<(Persistent<Object<'static>>, qjs::JSValue)>> = const { RefCell::new(None) };
}

/// Called before any script runs.
pub(crate) fn install(ctx: &Ctx<'_>) -> rquickjs::Result<()> {
    let error: Object = ctx.globals().get("Error")?;
    let raw = error.as_raw();
    ERROR.with(|slot| *slot.borrow_mut() = Some((Persistent::save(ctx, error), raw)));
    Ok(())
}

/// Held while the guest is inside an entry point.
pub(crate) struct Entered;

pub(crate) fn entered() -> Entered {
    PROFILE.with(|profile| {
        if let Some(profile) = profile.borrow_mut().as_mut() {
            profile.since = Some(unsafe { super::now_ms() });
            profile.looks = 0;
        }
    });
    Entered
}

impl Drop for Entered {
    fn drop(&mut self) {
        PROFILE.with(|profile| {
            if let Some(profile) = profile.borrow_mut().as_mut() {
                if let Some(since) = profile.since.take() {
                    profile.owed_ms += profile.gone(unsafe { super::now_ms() }, since);
                }
            }
        });
    }
}

impl Profile {
    // how long after a mark the next one is: half the interval to half as much again
    fn draw(&mut self) -> f64 {
        self.drawn ^= self.drawn << 13;
        self.drawn ^= self.drawn >> 17;
        self.drawn ^= self.drawn << 5;
        self.interval_ms * (0.5 + f64::from(self.drawn) / (f64::from(u32::MAX) + 1.0))
    }

    // the scene's time from `since` to `now`: what the looks in it took is left out
    fn gone(&self, now: f64, since: f64) -> f64 {
        now - since - f64::from(self.looks) * self.look_ms
    }
}

// how many times looks are timed as the host asks, each for how long, and how many at most
const TIMINGS: u32 = 4;
const TIMED_MS: f64 = 0.5;
const TIMED_LOOKS: u32 = 50_000;

pub(crate) fn start(ctx: &Ctx<'_>, interval_ms: f64) {
    let raw = ctx.as_raw().as_ptr();
    PROFILE.with(|profile| {
        // no mark is reached while looks are timed
        *profile.borrow_mut() = Some(Profile {
            interval_ms: interval_ms.max(0.1),
            next_ms: f64::INFINITY,
            drawn: 0x9e37_79b9,
            since: Some(0.0),
            looks: 0,
            look_ms: 0.0,
            owed_ms: 0.0,
            notes: 0,
            stacks: HashMap::new(),
            kept_bytes: 0,
            unplaced_ms: 0.0,
        });
    });
    // the least of a few timings: the first are of code the host has yet to make quick
    let mut look_ms = f64::INFINITY;
    for _ in 0..TIMINGS {
        let began = unsafe { super::now_ms() };
        let (mut now, mut looks) = (began, 0);
        while now - began < TIMED_MS && looks < TIMED_LOOKS {
            unsafe { look(std::ptr::null_mut(), raw.cast()) };
            looks += 1;
            // (one more reading of the clock for every 64 looks, which each read it once)
            if looks % 64 == 0 {
                now = unsafe { super::now_ms() };
            }
        }
        look_ms = look_ms.min((unsafe { super::now_ms() } - began) / f64::from(looks.max(1)));
    }
    PROFILE.with(|profile| {
        if let Some(profile) = profile.borrow_mut().as_mut() {
            profile.look_ms = look_ms;
            profile.since = None;
            profile.looks = 0;
            profile.next_ms = profile.draw();
        }
    });
    unsafe {
        qjs::JS_SetInterruptHandler(qjs::JS_GetRuntime(raw), Some(look), raw.cast());
        JS_SetInterruptPeriod(raw, PERIOD);
    }
}

/// Stops, and answers with what was noted: a version, the time counted, the time of the notes
/// whose stack was not kept, the number of notes and of stacks, then each stack's time, length
/// and text. Numbers are little-endian, times `f64` milliseconds, the rest `u32`.
pub(crate) fn stop(ctx: &Ctx<'_>) -> Option<Vec<u8>> {
    let raw = ctx.as_raw().as_ptr();
    unsafe {
        qjs::JS_SetInterruptHandler(qjs::JS_GetRuntime(raw), None, std::ptr::null_mut());
        JS_SetInterruptPeriod(raw, 0);
    }
    let profile = PROFILE.with(|profile| profile.borrow_mut().take())?;
    let counted = profile.stacks.values().sum::<f64>() + profile.unplaced_ms + profile.owed_ms;
    let mut out = Vec::with_capacity(32 + profile.kept_bytes + 12 * profile.stacks.len());
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&counted.to_le_bytes());
    out.extend_from_slice(&(profile.unplaced_ms + profile.owed_ms).to_le_bytes());
    out.extend_from_slice(&profile.notes.to_le_bytes());
    out.extend_from_slice(&(profile.stacks.len() as u32).to_le_bytes());
    for (stack, ms) in &profile.stacks {
        out.extend_from_slice(&ms.to_le_bytes());
        out.extend_from_slice(&(stack.len() as u32).to_le_bytes());
        out.extend_from_slice(stack.as_bytes());
    }
    Some(out)
}

unsafe extern "C" fn look(_runtime: *mut qjs::JSRuntime, opaque: *mut c_void) -> c_int {
    PROFILE.with(|profile| {
        // writing a stack runs no script, so nothing can be here twice; were it, it would wait
        let Ok(mut profile) = profile.try_borrow_mut() else {
            return;
        };
        let Some(profile) = profile.as_mut() else {
            return;
        };
        let Some(since) = profile.since else {
            return;
        };
        profile.looks += 1;
        let mut owed = profile.owed_ms + profile.gone(unsafe { super::now_ms() }, since);
        if owed < profile.next_ms {
            return;
        }
        // every mark gone by since the last look is this stack's: more than one where what ran
        // between the two looks took longer than the marks are apart
        let mut ms = 0.0;
        while owed >= profile.next_ms {
            ms += profile.next_ms;
            owed -= profile.next_ms;
            profile.next_ms = profile.draw();
        }
        profile.owed_ms = owed;
        profile.notes += 1;
        match unsafe { stack(opaque.cast()) } {
            Some(stack) => match profile.stacks.get_mut(&stack) {
                Some(kept) => *kept += ms,
                None if profile.kept_bytes + stack.len() <= MOST_BYTES => {
                    profile.kept_bytes += stack.len();
                    profile.stacks.insert(stack, ms);
                }
                None => profile.unplaced_ms += ms,
            },
            None => profile.unplaced_ms += ms,
        }
        // writing the stack is not the scene's time
        profile.since = Some(unsafe { super::now_ms() });
        profile.looks = 0;
    });
    0
}

// The running script's stack, written the way the interpreter writes one whatever the scene has
// asked of `Error`: its own formatter is not called, and its limit is not the one used.
unsafe fn stack(ctx: *mut qjs::JSContext) -> Option<String> {
    let error_class = ERROR.with(|slot| slot.borrow().as_ref().map(|(_, raw)| *raw))?;
    let formatter = c"prepareStackTrace".as_ptr();
    let limit = c"stackTraceLimit".as_ptr();
    let their_formatter = qjs::JS_GetPropertyStr(ctx, error_class, formatter);
    let their_limit = qjs::JS_GetPropertyStr(ctx, error_class, limit);
    qjs::JS_SetPropertyStr(ctx, error_class, formatter, qjs::JS_UNDEFINED);
    qjs::JS_SetPropertyStr(
        ctx,
        error_class,
        limit,
        qjs::JS_MKVAL(qjs::JS_TAG_INT, DEPTH),
    );

    let error = qjs::JS_NewError(ctx);
    let stack = qjs::JS_GetPropertyStr(ctx, error, c"stack".as_ptr());
    let mut length = 0;
    let text = qjs::JS_ToCStringLen(ctx, &mut length, stack);
    let read = (!text.is_null()).then(|| {
        let bytes = std::slice::from_raw_parts(text.cast::<u8>(), length as usize);
        let read = String::from_utf8_lossy(bytes).into_owned();
        qjs::JS_FreeCString(ctx, text);
        read
    });
    if read.is_none() {
        // nothing of this is the scene's to catch
        qjs::JS_FreeValue(ctx, qjs::JS_GetException(ctx));
    }
    qjs::JS_FreeValue(ctx, stack);
    qjs::JS_FreeValue(ctx, error);

    // each takes the value it is given
    qjs::JS_SetPropertyStr(ctx, error_class, formatter, their_formatter);
    qjs::JS_SetPropertyStr(ctx, error_class, limit, their_limit);
    read
}
