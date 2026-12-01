//! http(s) input for the demuxer.
//!
//! FFmpeg is built without its https, tls and crypto protocols; its http
//! protocol stays linked as the rtsp demuxer's tunnelling transport and
//! serves no url of its own. The helper's own client (ureq over rustls,
//! roots from [`crate::trust`]) serves every
//! `http:` and `https:` url through custom-I/O contexts: the top-level
//! stream is opened by [`IoHooks::open_top_level`] before
//! `avformat_open_input`, which then treats the context as caller-owned;
//! what the HLS demuxer opens afterwards (playlists, keys, segments,
//! `crypto+` AES-128 segments) arrives through the `io_open`/`io_close2`
//! hooks the format context carries. Urls of any other scheme (`file:`,
//! `data:`) go to FFmpeg's own opener, under the protocol whitelist.
//!
//! Positions are resource offsets, as FFmpeg's http protocol reports them:
//! a byte-range segment starts at its `offset` and ends at `end_offset`.

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use ffmpeg_sys_next as ff;
use parking_lot::Mutex;
use std::ffi::{CStr, CString};
use std::fmt;
use std::io::Read;
use std::os::raw::{c_char, c_int, c_void};
use std::ptr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use ureq::ResponseExt as _;

use super::util::ReadOnlyCancelToken;
use crate::ffutil::StreamingProtocol;
use crate::trust;

/// Transfer unit between FFmpeg's buffer and the response body.
const BUFFER_SIZE: c_int = 64 * 1024;
/// A forward seek up to this far reads and drops bytes on the open
/// connection instead of paying a request round trip.
const DISCARD_LIMIT: u64 = 1024 * 1024;
/// Maximum number of HTTP redirects followed per request.
const MAX_REDIRECTS: usize = 8;
/// Waits before the reconnects after a failure with no byte read since; the
/// failure after the last one is final.
const RETRY_WAITS: &[Duration] = &[
    Duration::ZERO,
    Duration::from_millis(500),
    Duration::from_secs(2),
];
/// How often a wait looks at the cancel token.
const RETRY_POLL: Duration = Duration::from_millis(20);

// avio.h, log.h and opt.h values; `constants_match_the_bindings` pins them
const AVSEEK_SIZE: c_int = 0x10000;
const AVSEEK_FORCE: c_int = 0x20000;
const AVIO_SEEKABLE_NORMAL: c_int = 1;
const AVIO_FLAG_WRITE: c_int = 2;
const LOG_ERROR: c_int = 16;
const LOG_WARNING: c_int = 24;
/// `AV_OPT_FLAG_EXPORT | AV_OPT_FLAG_READONLY`
const OPT_FLAG_EXPORT_READONLY: c_int = 192;

type OpenFn = unsafe extern "C" fn(
    *mut ff::AVFormatContext,
    *mut *mut ff::AVIOContext,
    *const c_char,
    c_int,
    *mut *mut ff::AVDictionary,
) -> c_int;
type CloseFn = unsafe extern "C" fn(*mut ff::AVFormatContext, *mut ff::AVIOContext) -> c_int;

/// Error carrying the code the FFmpeg callbacks return.
#[derive(Debug)]
struct Failure {
    code: c_int,
    message: String,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}

fn fail(errno: c_int, message: impl Into<String>) -> anyhow::Error {
    Failure {
        code: ff::AVERROR(errno),
        message: message.into(),
    }
    .into()
}

/// Code for an error raised below; anything unlabelled is an I/O error.
fn averror(error: &anyhow::Error) -> c_int {
    error
        .downcast_ref::<Failure>()
        .map_or(ff::AVERROR(libc::EIO), |f| f.code)
}

/// Logs through FFmpeg, so the line reaches the host's log callback.
fn log(level: c_int, message: &str) {
    if let Ok(line) = CString::new(message) {
        unsafe {
            ff::av_log(
                ptr::null_mut(),
                level,
                c"uuav http: %s\n".as_ptr(),
                line.as_ptr(),
            );
        }
    }
}

/// Returns the error's code, logging it unless it is a cancellation or a
/// routine refusal (an unknown length, an unsupported seek).
fn report(error: &anyhow::Error) -> c_int {
    let code = averror(error);
    if code != ff::AVERROR_EXIT && code != ff::AVERROR(libc::ENOSYS) {
        log(LOG_ERROR, &format!("{error:#}"));
    }
    code
}

/// An url this module serves, as the demuxer spelled it.
struct HttpTarget<'a> {
    url: &'a str,
    /// Lower-case scheme: the whitelist entry it needs.
    scheme: String,
    /// `crypto+<url>`: an AES-128-CBC segment, key and iv among the options.
    aes: bool,
}

impl<'a> HttpTarget<'a> {
    fn parse(spelled: &'a str) -> Option<Self> {
        let (url, aes) = spelled
            .strip_prefix("crypto+")
            .map_or((spelled, false), |inner| (inner, true));
        let (scheme, _) = url.split_once(':')?;
        let scheme = scheme.to_ascii_lowercase();
        (scheme == "http" || scheme == "https").then_some(Self { url, scheme, aes })
    }
}

/// The whitelist's verdict on the two schemes this module serves. It holds
/// for every hop of a redirect, not only for the url the demuxer named.
#[derive(Clone, Copy)]
struct Schemes {
    http: bool,
    https: bool,
}

impl Schemes {
    fn of(whitelist: &[String]) -> Self {
        Self {
            http: whitelist.iter().any(|name| name == "http"),
            https: whitelist.iter().any(|name| name == "https"),
        }
    }
}

/// What FFmpeg calls for every url a demuxer opens or closes; lives in
/// `AVFormatContext.opaque` for as long as the context does.
pub(super) struct IoHooks {
    /// The cancel hook holds a weak reference: releasing the hooks drops
    /// the connection pool, cancelling shuts it down while they live.
    agent: Arc<ureq::Agent>,
    cancel: ReadOnlyCancelToken,
    whitelist: Vec<String>,
    default_open: OpenFn,
    default_close: CloseFn,
    /// Contexts this module created and still owns, by address.
    contexts: Mutex<Vec<usize>>,
}

impl IoHooks {
    /// Installs the hooks on a freshly allocated context, keeping FFmpeg's
    /// own opener for the schemes this module does not serve. Cancelling
    /// shuts the client down, which interrupts a blocked request. The
    /// returned pointer is also `fmt.opaque`; [`IoHooks::release`] it once
    /// the context is closed.
    pub(super) unsafe fn install(
        fmt: *mut ff::AVFormatContext,
        cancel: ReadOnlyCancelToken,
        whitelist: &StreamingProtocol,
    ) -> Result<*mut Self> {
        let (Some(default_open), Some(default_close)) =
            (unsafe { (*fmt).io_open }, unsafe { (*fmt).io_close2 })
        else {
            bail!("format context has no default io_open/io_close2");
        };
        let agent = Arc::new(trust::agent());
        let doomed = Arc::downgrade(&agent);
        cancel.on_cancel(move || {
            if let Some(agent) = doomed.upgrade() {
                ureq::Agent::clone(&agent).shutdown();
            }
        });
        let hooks = Box::into_raw(Box::new(Self {
            agent,
            cancel,
            whitelist: whitelist.names().map(str::to_owned).collect(),
            default_open,
            default_close,
            contexts: Mutex::new(Vec::new()),
        }));
        unsafe {
            (*fmt).opaque = hooks.cast();
            (*fmt).io_open = Some(io_open);
            (*fmt).io_close2 = Some(io_close2);
        }
        Ok(hooks)
    }

    /// Frees the hooks; nothing may call into them afterwards.
    pub(super) unsafe fn release(hooks: *mut Self) {
        if !hooks.is_null() {
            drop(unsafe { Box::from_raw(hooks) });
        }
    }

    /// Opens the stream when `url` is http(s): the context to hand
    /// `avformat_open_input` as `pb`. `None` leaves the url to FFmpeg.
    pub(super) fn open_top_level(&self, url: &str) -> Result<Option<*mut ff::AVIOContext>> {
        let Some(target) = HttpTarget::parse(url) else {
            return Ok(None);
        };
        ensure!(!target.aes, "a crypto+ url is not a stream");
        self.open(&target, 0, None, None).map(Some)
    }

    /// Frees a context this module created; null or foreign ones are left
    /// alone.
    pub(super) unsafe fn close(&self, ctx: *mut ff::AVIOContext) {
        if !ctx.is_null() && self.disown(ctx) {
            unsafe { free_context(ctx) };
        }
    }

    fn open(
        &self,
        target: &HttpTarget,
        offset: u64,
        end: Option<u64>,
        aes: Option<([u8; 16], [u8; 16])>,
    ) -> Result<*mut ff::AVIOContext> {
        if !self.whitelist.contains(&target.scheme) {
            return Err(fail(
                libc::EINVAL,
                format!(
                    "protocol '{}' not on whitelist '{}'",
                    target.scheme,
                    self.whitelist.join(",")
                ),
            ));
        }
        let http = HttpSource::open(
            ureq::Agent::clone(&self.agent),
            self.cancel.clone(),
            target.url,
            offset,
            end,
            Schemes::of(&self.whitelist),
        )?;
        let body = match aes {
            Some((key, iv)) => Body::Aes(Box::new(AesSource::new(http, key, iv))),
            None => Body::Plain(Box::new(http)),
        };
        let ctx = new_context(Source::new(body)?)?;
        self.contexts.lock().push(ctx.expose_provenance());
        Ok(ctx)
    }

    fn disown(&self, ctx: *mut ff::AVIOContext) -> bool {
        let mut contexts = self.contexts.lock();
        let Some(index) = contexts.iter().position(|&c| c == ctx.addr()) else {
            return false;
        };
        contexts.swap_remove(index);
        true
    }
}

impl Drop for IoHooks {
    /// Frees the contexts the demuxer left open; `release` runs after
    /// `avformat_close_input`, so nothing reads them any more.
    fn drop(&mut self) {
        let left = std::mem::take(self.contexts.get_mut());
        if !left.is_empty() {
            log(
                LOG_WARNING,
                &format!("{} context(s) left open by the demuxer", left.len()),
            );
        }
        for addr in left {
            unsafe { free_context(ptr::with_exposed_provenance_mut(addr)) };
        }
    }
}

unsafe extern "C" fn io_open(
    s: *mut ff::AVFormatContext,
    pb: *mut *mut ff::AVIOContext,
    url: *const c_char,
    flags: c_int,
    options: *mut *mut ff::AVDictionary,
) -> c_int {
    let Some(hooks) = (unsafe { (*s).opaque.cast::<IoHooks>().as_ref() }) else {
        return ff::AVERROR(libc::EINVAL);
    };
    let spelled = unsafe { CStr::from_ptr(url) }.to_string_lossy();
    let Some(target) = HttpTarget::parse(&spelled) else {
        return unsafe { (hooks.default_open)(s, pb, url, flags, options) };
    };
    match unsafe { open_requested(hooks, &target, flags, options) } {
        Ok(ctx) => {
            unsafe { *pb = ctx };
            0
        }
        Err(error) => report(&error),
    }
}

/// `offset`/`end_offset` bound a byte-range segment, `key`/`iv` (hex)
/// decrypt an AES-128 one; the HLS demuxer sets them.
unsafe fn open_requested(
    hooks: &IoHooks,
    target: &HttpTarget,
    flags: c_int,
    options: *mut *mut ff::AVDictionary,
) -> Result<*mut ff::AVIOContext> {
    if flags & AVIO_FLAG_WRITE != 0 {
        return Err(fail(
            libc::EINVAL,
            format!("{} opened for writing", target.url),
        ));
    }
    let option = |name: &CStr| unsafe { dict_value(options, name) };
    let number = |name: &CStr, what: &'static str| {
        let text = option(name);
        text.as_deref()
            .map(str::parse::<u64>)
            .transpose()
            .context(what)
    };
    let offset = number(c"offset", "offset option")?.unwrap_or(0);
    let end = number(c"end_offset", "end_offset option")?.filter(|end| *end > offset);
    let aes = if target.aes {
        let key = option(c"key").ok_or_else(|| fail(libc::EINVAL, "crypto+ url without a key"))?;
        let iv = option(c"iv").ok_or_else(|| fail(libc::EINVAL, "crypto+ url without an iv"))?;
        Some((hex16(&key).context("key")?, hex16(&iv).context("iv")?))
    } else {
        None
    };
    hooks.open(target, offset, end, aes)
}

unsafe extern "C" fn io_close2(s: *mut ff::AVFormatContext, pb: *mut ff::AVIOContext) -> c_int {
    if pb.is_null() {
        return 0;
    }
    let Some(hooks) = (unsafe { (*s).opaque.cast::<IoHooks>().as_ref() }) else {
        return unsafe { ff::avio_close(pb) };
    };
    if hooks.disown(pb) {
        unsafe { free_context(pb) };
        0
    } else {
        unsafe { (hooks.default_close)(s, pb) }
    }
}

unsafe fn dict_value(options: *mut *mut ff::AVDictionary, name: &CStr) -> Option<String> {
    if options.is_null() || unsafe { *options }.is_null() {
        return None;
    }
    let entry = unsafe { ff::av_dict_get(*options, name.as_ptr(), ptr::null(), 0) };
    if entry.is_null() {
        return None;
    }
    Some(
        unsafe { CStr::from_ptr((*entry).value) }
            .to_string_lossy()
            .into_owned(),
    )
}

fn hex16(text: &str) -> Result<[u8; 16]> {
    let digits = text.as_bytes();
    ensure!(
        digits.len() == 32,
        "expected 32 hex digits, got {}",
        digits.len()
    );
    let mut out = [0u8; 16];
    for (byte, pair) in out.iter_mut().zip(digits.as_chunks::<2>().0) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair)?, 16)?;
    }
    Ok(out)
}

/// The custom context's `opaque`. It starts with an `AVClass` pointer so
/// that `av_opt_get(ctx, "location", AV_OPT_SEARCH_CHILDREN)`, how the
/// HLS demuxer learns where a playlist was redirected to before resolving
/// the segment urls, finds [`SOURCE_OPTIONS`] here.
#[repr(C)]
struct Source {
    class: *const ff::AVClass,
    /// The heap text of `location_text`, which stays put when `Source` moves.
    location: *const c_char,
    location_text: CString,
    /// Initialized scratch buffer so `read_packet` never builds `&mut [u8]` over
    /// uninitialized memory from `av_malloc` or an FFmpeg caller.
    scratch: Vec<u8>,
    body: Body,
}

enum Body {
    Plain(Box<HttpSource>),
    Aes(Box<AesSource>),
}

impl Source {
    fn new(body: Body) -> Result<Self> {
        let served_from = match &body {
            Body::Plain(http) => &http.location,
            Body::Aes(aes) => &aes.inner.location,
        };
        let location_text = CString::new(served_from.as_str()).context("location")?;
        Ok(Self {
            class: &raw const SOURCE_CLASS.0,
            location: location_text.as_ptr(),
            location_text,
            scratch: Vec::new(),
            body,
        })
    }

    fn read_into_scratch(&mut self, size: usize) -> Result<usize> {
        let size = size.min(BUFFER_SIZE as usize);
        if self.scratch.len() < size {
            self.scratch.resize(size, 0);
        }
        let Some(out) = self.scratch.get_mut(..size) else {
            return Err(fail(libc::EINVAL, "invalid read size"));
        };
        match &mut self.body {
            Body::Plain(http) => http.read(out),
            Body::Aes(aes) => aes.read(out),
        }
    }

    fn seek(&mut self, offset: i64, whence: c_int) -> Result<u64> {
        match &mut self.body {
            Body::Plain(http) => http.seek(offset, whence),
            Body::Aes(aes) => aes.seek(offset, whence),
        }
    }

    fn seekable(&self) -> bool {
        match &self.body {
            Body::Plain(http) => http.seekable(),
            Body::Aes(_) => false,
        }
    }
}

struct SyncClass(ff::AVClass);
// SAFETY: immutable; FFmpeg only reads it
unsafe impl Sync for SyncClass {}

struct SyncOptions([ff::AVOption; 2]);
// SAFETY: immutable; FFmpeg only reads it
unsafe impl Sync for SyncOptions {}

const OPTION_TERMINATOR: ff::AVOption = ff::AVOption {
    name: ptr::null(),
    help: ptr::null(),
    offset: 0,
    type_: ff::AVOptionType::AV_OPT_TYPE_FLAGS,
    default_val: ff::AVOption__bindgen_ty_1 { i64_: 0 },
    min: 0.0,
    max: 0.0,
    flags: 0,
    unit: ptr::null(),
};

#[allow(clippy::cast_possible_wrap)] // a struct offset
static SOURCE_OPTIONS: SyncOptions = SyncOptions([
    ff::AVOption {
        name: c"location".as_ptr(),
        help: c"url the stream was served from".as_ptr(),
        offset: std::mem::offset_of!(Source, location) as c_int,
        type_: ff::AVOptionType::AV_OPT_TYPE_STRING,
        flags: OPT_FLAG_EXPORT_READONLY,
        ..OPTION_TERMINATOR
    },
    OPTION_TERMINATOR,
]);

type ChildNext = Option<unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void>;

const fn class(
    name: &'static CStr,
    options: *const ff::AVOption,
    child_next: ChildNext,
) -> ff::AVClass {
    ff::AVClass {
        class_name: name.as_ptr(),
        item_name: Some(ff::av_default_item_name),
        option: options,
        version: LIBAVUTIL_VERSION_INT,
        log_level_offset_offset: 0,
        parent_log_context_offset: 0,
        category: ff::AVClassCategory::AV_CLASS_CATEGORY_NA,
        get_category: None,
        query_ranges: None,
        child_next,
        child_class_iterate: None,
        state_flags_offset: 0,
    }
}

/// `(major << 16) | (minor << 8) | micro`, as `AV_VERSION_INT` spells it.
#[allow(clippy::cast_possible_wrap)]
const LIBAVUTIL_VERSION_INT: c_int = ((ff::LIBAVUTIL_VERSION_MAJOR << 16)
    | (ff::LIBAVUTIL_VERSION_MINOR << 8)
    | ff::LIBAVUTIL_VERSION_MICRO) as c_int;

static SOURCE_CLASS: SyncClass = SyncClass(class(c"uuav-http", SOURCE_OPTIONS.0.as_ptr(), None));

/// Class of the custom `AVIOContext`: no options of its own, the [`Source`]
/// as its one child.
static CONTEXT_CLASS: SyncClass =
    SyncClass(class(c"AVIOContext", ptr::null(), Some(context_child_next)));

unsafe extern "C" fn context_child_next(ctx: *mut c_void, prev: *mut c_void) -> *mut c_void {
    if prev.is_null() {
        unsafe { (*ctx.cast::<ff::AVIOContext>()).opaque }
    } else {
        ptr::null_mut()
    }
}

fn new_context(source: Source) -> Result<*mut ff::AVIOContext> {
    let seekable = source.seekable();
    let buffer = unsafe { ff::av_malloc(BUFFER_SIZE as usize) }.cast::<u8>();
    ensure!(!buffer.is_null(), "av_malloc failed");
    let opaque = Box::into_raw(Box::new(source));
    let ctx = unsafe {
        ff::avio_alloc_context(
            buffer,
            BUFFER_SIZE,
            0,
            opaque.cast(),
            Some(read_packet),
            None,
            Some(seek_packet),
        )
    };
    if ctx.is_null() {
        unsafe {
            drop(Box::from_raw(opaque));
            ff::av_free(buffer.cast());
        }
        bail!("avio_alloc_context failed");
    }
    unsafe {
        (*ctx).av_class = &raw const CONTEXT_CLASS.0;
        (*ctx).seekable = if seekable { AVIO_SEEKABLE_NORMAL } else { 0 };
    }
    Ok(ctx)
}

/// Frees a context [`new_context`] made, buffer and source included.
unsafe fn free_context(ctx: *mut ff::AVIOContext) {
    let mut ctx = ctx;
    unsafe {
        let source = (*ctx).opaque.cast::<Source>();
        (*ctx).opaque = ptr::null_mut();
        if !source.is_null() {
            drop(Box::from_raw(source));
        }
        // FFmpeg may have swapped the buffer for a larger one by now
        ff::av_free((*ctx).buffer.cast());
        (*ctx).buffer = ptr::null_mut();
        ff::avio_context_free(&raw mut ctx);
    }
}

unsafe extern "C" fn read_packet(opaque: *mut c_void, buf: *mut u8, size: c_int) -> c_int {
    let (Some(source), Ok(size)) = (
        unsafe { opaque.cast::<Source>().as_mut() },
        usize::try_from(size),
    ) else {
        return ff::AVERROR(libc::EINVAL);
    };
    if size == 0 {
        return 0;
    }
    if buf.is_null() {
        return ff::AVERROR(libc::EINVAL);
    }
    match source.read_into_scratch(size) {
        Ok(0) => ff::AVERROR_EOF,
        Ok(n) => {
            let n = n.min(size);
            unsafe {
                ptr::copy_nonoverlapping(source.scratch.as_ptr(), buf, n);
            }
            c_int::try_from(n).unwrap_or(c_int::MAX)
        }
        Err(error) => report(&error),
    }
}

unsafe extern "C" fn seek_packet(opaque: *mut c_void, offset: i64, whence: c_int) -> i64 {
    let Some(source) = (unsafe { opaque.cast::<Source>().as_mut() }) else {
        return i64::from(ff::AVERROR(libc::EINVAL));
    };
    match source.seek(offset, whence) {
        Ok(pos) => i64::try_from(pos).unwrap_or(i64::MAX),
        Err(error) => i64::from(report(&error)),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ranges {
    Unknown,
    Honoured,
    /// The server answered a `Range` request with the whole resource.
    Ignored,
}

struct HttpSource {
    agent: ureq::Agent,
    cancel: ReadOnlyCancelToken,
    schemes: Schemes,
    url: String,
    /// Url of the first response, after redirects.
    location: String,
    /// Resource offset of the next byte `read` returns.
    pos: u64,
    /// End of the window the demuxer asked for (a byte-range segment).
    end: Option<u64>,
    /// Resource length, once a response stated it.
    length: Option<u64>,
    ranges: Ranges,
    /// Open response, positioned at `pos`.
    body: Option<ureq::BodyReader<'static>>,
    /// Reconnects since the last byte read.
    retries: usize,
    retry_waits: &'static [Duration],
}

impl HttpSource {
    /// Connects eagerly, so that a refused or missing resource fails the
    /// open rather than the first read.
    fn open(
        agent: ureq::Agent,
        cancel: ReadOnlyCancelToken,
        url: &str,
        offset: u64,
        end: Option<u64>,
        schemes: Schemes,
    ) -> Result<Self> {
        let mut source = Self {
            agent,
            cancel,
            schemes,
            url: url.to_owned(),
            location: url.to_owned(),
            pos: offset,
            end,
            length: None,
            ranges: Ranges::Unknown,
            body: None,
            retries: 0,
            retry_waits: RETRY_WAITS,
        };
        source.connect()?;
        Ok(source)
    }

    /// As FFmpeg's http protocol decides it: the server advertised byte
    /// ranges (`Accept-Ranges: bytes`) or served one (a 206). A length alone
    /// is not enough; the demuxer then reads in order, and a backward seek
    /// still tries a Range request.
    fn seekable(&self) -> bool {
        self.ranges == Ranges::Honoured
    }

    /// Where reads stop: the requested window's end, else the resource end.
    fn limit(&self) -> Option<u64> {
        match (self.end, self.length) {
            (Some(end), Some(length)) => Some(end.min(length)),
            (end, length) => end.or(length),
        }
    }

    fn known_length(&self) -> Result<u64> {
        self.length
            .ok_or_else(|| fail(libc::ENOSYS, "length unknown"))
    }

    fn check_cancel(&self) -> Result<()> {
        if self.cancel.is_cancelled() {
            return Err(Failure {
                code: ff::AVERROR_EXIT,
                message: "cancelled".to_owned(),
            }
            .into());
        }
        Ok(())
    }

    /// Sends the GET and follows redirects manually so every hop's scheme is
    /// checked against the whitelist before connecting.
    fn request(&self, range: Option<&str>) -> Result<(ureq::http::Response<ureq::Body>, String)> {
        let mut current = self.url.clone();
        check_scheme(self.schemes, &self.url, &current)?;
        for hops in 0..=MAX_REDIRECTS {
            self.check_cancel()?;
            let mut request = self
                .agent
                .get(&current)
                .config()
                .max_redirects(0)
                .https_only(!self.schemes.http)
                .build()
                .header("Accept-Encoding", "identity");
            if let Some(range) = range {
                request = request.header("Range", range);
            }
            let response = match request.call() {
                Ok(response) => response,
                Err(ureq::Error::RequireHttpsOnly(hop)) => {
                    return Err(fail(
                        libc::EINVAL,
                        format!(
                            "GET {}: redirect to {hop}: protocol 'http' not on whitelist",
                            self.url
                        ),
                    ));
                }
                Err(error) => {
                    self.check_cancel()?;
                    return Err(fail(libc::EIO, format!("GET {}: {error}", self.url)));
                }
            };
            let status = response.status().as_u16();
            if !matches!(status, 301 | 302 | 303 | 307 | 308) {
                return Ok((response, current));
            }
            let Some(location) = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
            else {
                return Ok((response, current));
            };
            if hops == MAX_REDIRECTS {
                return Err(fail(
                    libc::EIO,
                    format!("GET {}: too many redirects", self.url),
                ));
            }
            let next = resolve_redirect(response.get_uri(), location).map_err(|error| {
                fail(
                    libc::EINVAL,
                    format!("GET {}: bad redirect {location:?}: {error}", self.url),
                )
            })?;
            check_scheme(self.schemes, &self.url, &next)?;
            current = next;
        }
        Err(fail(
            libc::EIO,
            format!("GET {}: too many redirects", self.url),
        ))
    }

    /// Requests the bytes from `pos` on and leaves the body open there. A
    /// window that starts past the end leaves no body: reads see EOF. On
    /// failure any previously open body and metadata are left untouched.
    fn connect(&mut self) -> Result<()> {
        self.check_cancel()?;
        let at = self.pos;
        if self.end.is_some_and(|end| at >= end) {
            self.body = None;
            return Ok(());
        }
        let ranged = (at > 0 || self.end.is_some()) && self.ranges != Ranges::Ignored;
        let range = ranged.then(|| {
            self.end.map_or_else(
                || format!("bytes={at}-"),
                |end| format!("bytes={at}-{}", end.saturating_sub(1)),
            )
        });
        let (response, final_url) = self.request(range.as_deref())?;
        let status = response.status().as_u16();
        let field = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(|value| value.trim().to_owned())
        };
        let content_length = field("content-length").and_then(|v| v.parse::<u64>().ok());
        let content_range = field("content-range");
        let accept_ranges = field("accept-ranges");
        match status {
            200 => {
                let next_ranges = ranges_from_200(self.ranges, ranged, accept_ranges.as_deref());
                let mut reader = response.into_body().into_reader();
                if at > 0 {
                    if at > DISCARD_LIMIT {
                        return Err(fail(
                            libc::ESPIPE,
                            format!(
                                "{} ignores Range requests; offset {at} is out of reach",
                                self.url
                            ),
                        ));
                    }
                    skip(&mut reader, at)
                        .with_context(|| format!("GET {}: skipping to {at}", self.url))?;
                }
                self.ranges = next_ranges;
                self.length = content_length;
                self.record_location(final_url);
                self.body = Some(reader);
            }
            206 => {
                let (start, total) =
                    parse_content_range(content_range.as_deref().unwrap_or_default())?;
                if start != Some(at) {
                    return Err(fail(
                        libc::EIO,
                        format!(
                            "GET {}: range starts at {start:?}, asked for {at}",
                            self.url
                        ),
                    ));
                }
                self.ranges = Ranges::Honoured;
                if total.is_some() {
                    self.length = total;
                }
                self.record_location(final_url);
                self.body = Some(response.into_body().into_reader());
            }
            416 => {
                let total = validate_416(&self.url, ranged, at, content_range.as_deref())?;
                self.length = Some(total);
                self.record_location(final_url);
                self.body = None;
            }
            other => {
                return Err(fail(
                    status_errno(other),
                    format!("GET {}: HTTP {other}", self.url),
                ));
            }
        }
        Ok(())
    }

    fn record_location(&mut self, final_url: String) {
        if self.location == self.url {
            self.location = final_url;
        }
    }

    /// Reads into `out`; `Ok(0)` is the end of the window.
    fn read(&mut self, out: &mut [u8]) -> Result<usize> {
        loop {
            self.check_cancel()?;
            let room = match self.limit() {
                Some(limit) if self.pos >= limit => return Ok(0),
                Some(limit) => cap(limit.saturating_sub(self.pos), out.len()),
                None => out.len(),
            };
            let buf = head_mut(out, room);
            if buf.is_empty() {
                return Ok(0);
            }
            if self.body.is_none()
                && let Err(error) = self.connect()
            {
                // a reconnect that fails as the read did waits for the next one
                if self.retries == 0 || averror(&error) != ff::AVERROR(libc::EIO) {
                    return Err(error);
                }
                self.retry(&format!("{error:#}"))?;
                continue;
            }
            let Some(body) = self.body.as_mut() else {
                return Ok(0);
            };
            match body.read(buf) {
                Ok(0) => {
                    self.body = None;
                    match self.limit() {
                        Some(limit) if self.pos < limit => {
                            self.retry(&format!("stream ends at {} of {limit}", self.pos))?;
                        }
                        Some(_) => return Ok(0),
                        None => {
                            self.length = Some(self.pos);
                            return Ok(0);
                        }
                    }
                }
                Ok(n) => {
                    self.pos = self
                        .pos
                        .saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
                    self.retries = 0;
                    return Ok(n);
                }
                Err(error) => {
                    self.body = None;
                    self.check_cancel()?;
                    self.retry(&format!("read failed: {error}"))?;
                }
            }
        }
    }

    /// Waits for the next reconnect, or fails when none is left. Cancelling
    /// ends the wait.
    fn retry(&mut self, why: &str) -> Result<()> {
        let Some(&wait) = self.retry_waits.get(self.retries) else {
            return Err(fail(
                libc::EIO,
                format!("GET {}: {why}, giving up at {}", self.url, self.pos),
            ));
        };
        log(
            LOG_WARNING,
            &format!(
                "GET {}: {why}, reconnecting at {} in {wait:?}",
                self.url, self.pos
            ),
        );
        self.retries = self.retries.saturating_add(1);
        let started = Instant::now();
        loop {
            self.check_cancel()?;
            let left = wait.saturating_sub(started.elapsed());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(RETRY_POLL));
        }
    }

    fn seek(&mut self, offset: i64, whence: c_int) -> Result<u64> {
        self.check_cancel()?;
        if whence & AVSEEK_SIZE != 0 {
            return self.known_length();
        }
        let base = match whence & !AVSEEK_FORCE {
            libc::SEEK_SET => 0,
            libc::SEEK_CUR => self.pos,
            libc::SEEK_END => self.known_length()?,
            _ => return Err(fail(libc::EINVAL, format!("whence {whence}"))),
        };
        let target = i64::try_from(base)
            .ok()
            .and_then(|base| base.checked_add(offset))
            .and_then(|target| u64::try_from(target).ok())
            .ok_or_else(|| fail(libc::EINVAL, format!("seek to {base}{offset:+}")))?;
        if target == self.pos {
            return Ok(target);
        }
        let before_pos = self.pos;
        let before_length = self.length;
        let before_ranges = self.ranges;
        let before_location = self.location.clone();
        let before_retries = self.retries;
        let skipped = if self.body.is_some()
            && target > self.pos
            && target.saturating_sub(self.pos) <= DISCARD_LIMIT
        {
            if self.skip_to(target).is_ok() {
                return Ok(self.pos);
            }
            true
        } else {
            false
        };
        self.pos = target;
        if let Err(error) = self.connect() {
            self.pos = before_pos;
            self.length = before_length;
            self.ranges = before_ranges;
            self.location = before_location;
            self.retries = before_retries;
            if skipped {
                self.body = None;
            }
            return Err(error);
        }
        self.retries = 0;
        Ok(target)
    }

    /// Reads and drops the bytes up to `target` on the open body.
    fn skip_to(&mut self, target: u64) -> Result<()> {
        let mut scratch = [0u8; 16 * 1024];
        while self.pos < target {
            let want = cap(target.saturating_sub(self.pos), scratch.len());
            if self.read(head_mut(&mut scratch, want))? == 0 {
                bail!("stream ends before {target}");
            }
        }
        Ok(())
    }
}

const fn ranges_from_200(current: Ranges, ranged: bool, accept_ranges: Option<&str>) -> Ranges {
    if ranged {
        return Ranges::Ignored;
    }
    if let Some(accept) = accept_ranges {
        if accept.eq_ignore_ascii_case("none") {
            return Ranges::Ignored;
        }
        if accept.eq_ignore_ascii_case("bytes") {
            return Ranges::Honoured;
        }
    }
    current
}

fn validate_416(url: &str, ranged: bool, at: u64, content_range: Option<&str>) -> Result<u64> {
    if !ranged {
        return Err(fail(libc::EIO, format!("GET {url}: HTTP 416")));
    }
    let total = match content_range {
        Some(value) => parse_content_range(value)?.1,
        None => None,
    };
    if total.map_or(at == 0, |total| total > at) {
        return Err(fail(
            libc::EIO,
            format!("GET {url}: HTTP 416 at offset {at}"),
        ));
    }
    Ok(total.unwrap_or(at))
}

/// `left`, at most `max`.
fn cap(left: u64, max: usize) -> usize {
    usize::try_from(left).map_or(max, |left| left.min(max))
}

fn head_mut(buf: &mut [u8], n: usize) -> &mut [u8] {
    let n = n.min(buf.len());
    buf.split_at_mut(n).0
}

fn skip(reader: &mut impl Read, n: u64) -> Result<()> {
    let skipped = std::io::copy(&mut reader.by_ref().take(n), &mut std::io::sink())?;
    ensure!(skipped == n, "stream ends while skipping");
    Ok(())
}

fn url_scheme_and_rest(url: &str) -> Option<(String, &str)> {
    let (scheme, rest) = url.split_once(':')?;
    let mut chars = scheme.chars();
    let first = chars.next()?;
    if first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        Some((scheme.to_ascii_lowercase(), rest))
    } else {
        None
    }
}

fn check_scheme(schemes: Schemes, origin: &str, target: &str) -> Result<()> {
    let Some((scheme, rest)) = url_scheme_and_rest(target) else {
        return Err(fail(
            libc::EINVAL,
            format!("GET {origin}: invalid url {target}"),
        ));
    };
    let allowed = match scheme.as_str() {
        "http" => schemes.http,
        "https" => schemes.https,
        _ => false,
    };
    if !allowed {
        return Err(fail(
            libc::EINVAL,
            format!("GET {origin}: redirect to {target}: protocol '{scheme}' not on whitelist"),
        ));
    }
    if !rest.starts_with("//") {
        return Err(fail(
            libc::EINVAL,
            format!("GET {origin}: invalid url {target}"),
        ));
    }
    Ok(())
}

/// Normalizes dot segments in the path component of an absolute URI while
/// preserving empty segments, authority, and query.
fn normalize_uri_path(uri: &str) -> String {
    let (before_query, query) = uri
        .split_once('?')
        .map_or((uri, None), |(b, q)| (b, Some(q)));
    let Some((scheme, after_scheme)) = before_query.split_once("://") else {
        return uri.to_owned();
    };
    let Some(slash) = after_scheme.find('/') else {
        return uri.to_owned();
    };
    let (authority, path) = after_scheme.split_at(slash);
    let norm = remove_dot_segments(path);
    match query {
        Some(q) => format!("{scheme}://{authority}{norm}?{q}"),
        None => format!("{scheme}://{authority}{norm}"),
    }
}

/// RFC 3986 §5.2.4 `remove_dot_segments`, preserving empty path segments.
fn remove_dot_segments(path: &str) -> String {
    let mut input = path;
    let mut output = String::with_capacity(path.len());
    while !input.is_empty() {
        if let Some(rest) = input.strip_prefix("../") {
            input = rest;
        } else if let Some(rest) = input.strip_prefix("./") {
            input = rest;
        } else if let Some(rest) = input.strip_prefix("/.")
            && (rest.is_empty() || rest.starts_with('/'))
        {
            input = if rest.is_empty() { "/" } else { rest };
        } else if let Some(rest) = input.strip_prefix("/..")
            && (rest.is_empty() || rest.starts_with('/'))
        {
            input = if rest.is_empty() { "/" } else { rest };
            match output.rfind('/') {
                Some(pos) => output.truncate(pos),
                None => output.clear(),
            }
        } else if input == "." || input == ".." {
            input = "";
        } else if let Some(after_slash) = input.strip_prefix('/') {
            output.push('/');
            if let Some(pos) = after_slash.find('/') {
                let (seg, rest) = after_slash.split_at(pos);
                output.push_str(seg);
                input = rest;
            } else {
                output.push_str(after_slash);
                input = "";
            }
        } else if let Some(pos) = input.find('/') {
            let (seg, rest) = input.split_at(pos);
            output.push_str(seg);
            input = rest;
        } else {
            output.push_str(input);
            input = "";
        }
    }
    output
}

/// Resolves a `Location` header value against the request's `base` URI.
fn resolve_redirect(base: &ureq::http::Uri, location: &str) -> Result<String> {
    let location = location.trim();
    let location = location
        .split_once('#')
        .map_or(location, |(before, _)| before);
    if location.is_empty() {
        return Ok(base.to_string());
    }
    if location.starts_with("//") {
        let scheme = base
            .scheme_str()
            .ok_or_else(|| anyhow!("base URI has no scheme"))?;
        return Ok(normalize_uri_path(&format!("{scheme}:{location}")));
    }
    if url_scheme_and_rest(location).is_some() {
        return Ok(normalize_uri_path(location));
    }
    let scheme = base
        .scheme_str()
        .ok_or_else(|| anyhow!("base URI has no scheme"))?;
    let authority = base
        .authority()
        .ok_or_else(|| anyhow!("base URI has no authority"))?;
    if location.starts_with('/') {
        let (path, query) = location
            .split_once('?')
            .map_or((location, None), |(p, q)| (p, Some(q)));
        let norm = remove_dot_segments(path);
        return Ok(match query {
            Some(q) => format!("{scheme}://{authority}{norm}?{q}"),
            None => format!("{scheme}://{authority}{norm}"),
        });
    }
    if location.starts_with('?') {
        let base_path = if base.path().is_empty() {
            "/"
        } else {
            base.path()
        };
        return Ok(format!("{scheme}://{authority}{base_path}{location}"));
    }
    let (rel_path, query) = location
        .split_once('?')
        .map_or((location, None), |(p, q)| (p, Some(q)));
    let base_dir = base.path().rsplit_once('/').map_or("", |(dir, _)| dir);
    let merged = format!("{base_dir}/{rel_path}");
    let norm = remove_dot_segments(&merged);
    Ok(match query {
        Some(q) => format!("{scheme}://{authority}{norm}?{q}"),
        None => format!("{scheme}://{authority}{norm}"),
    })
}

/// `bytes <start>-<end>/<total>` or `bytes */<total>`; `*` is unknown.
fn parse_content_range(value: &str) -> Result<(Option<u64>, Option<u64>)> {
    let spec = value
        .trim()
        .strip_prefix("bytes")
        .ok_or_else(|| anyhow!("Content-Range unit: {value}"))?
        .trim_start();
    let (range, total) = spec
        .split_once('/')
        .ok_or_else(|| anyhow!("Content-Range: {value}"))?;
    let range = range.trim();
    let number = |text: &str, what: &str| {
        let number = text.parse::<u64>();
        number.with_context(|| format!("Content-Range {what}: {value}"))
    };
    let bounds = if range == "*" {
        None
    } else {
        let (first, last) = range
            .split_once('-')
            .ok_or_else(|| anyhow!("Content-Range range: {value}"))?;
        let first = number(first, "start")?;
        let last = number(last, "end")?;
        ensure!(last >= first, "Content-Range end before start: {value}");
        Some((first, last))
    };
    let total = total.trim();
    let total = (total != "*").then(|| number(total, "total")).transpose()?;
    if let (Some((_, last)), Some(total)) = (bounds, total) {
        ensure!(last < total, "Content-Range end at or past total: {value}");
    }
    Ok((bounds.map(|(first, _)| first), total))
}

const fn status_errno(status: u16) -> c_int {
    match status {
        404 | 410 => libc::ENOENT,
        401 | 403 => libc::EACCES,
        _ => libc::EIO,
    }
}

/// Where decrypted bytes go: the caller's buffer while it has room, then
/// `spill`, which the next read serves first.
struct Sink<'a> {
    out: &'a mut [u8],
    filled: usize,
    spill: &'a mut Vec<u8>,
}

impl Sink<'_> {
    fn put(&mut self, plain: &[u8]) {
        let direct = self.out.len().saturating_sub(self.filled).min(plain.len());
        let (now, later) = plain.split_at(direct);
        let end = self.filled.saturating_add(direct);
        if let Some(dst) = self.out.get_mut(self.filled..end) {
            dst.copy_from_slice(now);
        }
        self.filled = end;
        self.spill.extend_from_slice(later);
    }
}

/// AES-128-CBC with PKCS#7 padding, decrypted as the ciphertext streams in.
struct Cbc {
    cipher: aes::Aes128,
    prev: [u8; 16],
    /// Last decrypted block, held back until the next one proves it is not
    /// the padded final block.
    held: Option<[u8; 16]>,
    /// Ciphertext bytes short of a block.
    tail: Vec<u8>,
}

impl Cbc {
    fn new(key: [u8; 16], iv: [u8; 16]) -> Self {
        use aes::cipher::KeyInit as _;
        Self {
            cipher: aes::Aes128::new(&key.into()),
            prev: iv,
            held: None,
            tail: Vec::with_capacity(16),
        }
    }

    fn feed(&mut self, mut input: &[u8], sink: &mut Sink<'_>) {
        if !self.tail.is_empty() {
            let need = 16usize.saturating_sub(self.tail.len()).min(input.len());
            let (head, rest) = input.split_at(need);
            self.tail.extend_from_slice(head);
            input = rest;
            match <[u8; 16]>::try_from(self.tail.as_slice()) {
                Ok(block) => {
                    self.block(block, sink);
                    self.tail.clear();
                }
                Err(_) => return,
            }
        }
        let (blocks, rest) = input.as_chunks::<16>();
        for block in blocks {
            self.block(*block, sink);
        }
        self.tail.extend_from_slice(rest);
    }

    fn block(&mut self, cipher_text: [u8; 16], sink: &mut Sink<'_>) {
        use aes::cipher::BlockDecrypt as _;
        let mut plain = aes::Block::from(cipher_text);
        self.cipher.decrypt_block(&mut plain);
        let mut plain: [u8; 16] = plain.into();
        for (p, c) in plain.iter_mut().zip(self.prev) {
            *p ^= c;
        }
        self.prev = cipher_text;
        if let Some(ready) = self.held.replace(plain) {
            sink.put(&ready);
        }
    }

    /// Emits the final block without its padding.
    fn finish(&mut self, sink: &mut Sink<'_>) -> Result<()> {
        ensure!(
            self.tail.is_empty(),
            "ciphertext is not a whole number of blocks"
        );
        let last = self
            .held
            .take()
            .ok_or_else(|| anyhow!("empty ciphertext"))?;
        let pad = usize::from(last.last().copied().unwrap_or(0));
        ensure!(
            (1..=16).contains(&pad) && last.iter().rev().take(pad).all(|b| usize::from(*b) == pad),
            "bad PKCS#7 padding"
        );
        sink.put(last.get(..16usize.saturating_sub(pad)).unwrap_or_default());
        Ok(())
    }
}

/// Ciphertext read from the body per call.
const AES_CHUNK: usize = 16 * 1024;

/// An AES-128 segment, decrypted as FFmpeg reads it.
struct AesSource {
    inner: HttpSource,
    cbc: Cbc,
    /// Ciphertext scratch, allocated once.
    cipher_text: Box<[u8]>,
    /// Plaintext the caller's buffer had no room for, served first.
    spill: Vec<u8>,
    taken: usize,
    done: bool,
}

impl AesSource {
    fn new(inner: HttpSource, key: [u8; 16], iv: [u8; 16]) -> Self {
        Self {
            inner,
            cbc: Cbc::new(key, iv),
            cipher_text: vec![0; AES_CHUNK].into_boxed_slice(),
            spill: Vec::new(),
            taken: 0,
            done: false,
        }
    }

    /// Decrypts straight into `out`; only what does not fit is kept.
    fn read(&mut self, out: &mut [u8]) -> Result<usize> {
        let pending = self.spill.len().saturating_sub(self.taken);
        if pending > 0 {
            let n = pending.min(out.len());
            let end = self.taken.saturating_add(n);
            if let (Some(dst), Some(src)) = (out.get_mut(..n), self.spill.get(self.taken..end)) {
                dst.copy_from_slice(src);
            }
            self.taken = end;
            if self.taken >= self.spill.len() {
                self.spill.clear();
                self.taken = 0;
            }
            return Ok(n);
        }
        while !self.done {
            let n = self.inner.read(&mut self.cipher_text)?;
            let mut sink = Sink {
                out: &mut *out,
                filled: 0,
                spill: &mut self.spill,
            };
            if n == 0 {
                self.cbc.finish(&mut sink)?;
                self.done = true;
            } else {
                self.cbc
                    .feed(self.cipher_text.get(..n).unwrap_or_default(), &mut sink);
            }
            if sink.filled > 0 {
                return Ok(sink.filled);
            }
        }
        Ok(0)
    }

    /// `AVSEEK_SIZE` reports the ciphertext length, 1 to 16 bytes above the
    /// plaintext (the padding is only known at the end), as FFmpeg's own
    /// crypto protocol does; the HLS demuxer uses it to size the buffer for
    /// an encrypted init section, where an upper bound is what it needs.
    /// Positions are not seekable: segments are read in order.
    fn seek(&self, _offset: i64, whence: c_int) -> Result<u64> {
        if whence & AVSEEK_SIZE != 0 {
            return self.inner.known_length();
        }
        Err(fail(libc::ENOSYS, "encrypted segments are read in order"))
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;
    use crate::playback::input::Input;
    use crate::playback::util::CancelToken;
    use std::collections::HashMap;
    use std::fmt::Write as _;
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Clone, Copy)]
    enum Mode {
        Ranges,
        /// Advertises no ranges and answers every request with the whole
        /// resource.
        NoRanges,
        /// Closes the first `times` bodies after `keep` bytes.
        Truncate {
            keep: usize,
            times: usize,
        },
        /// Sends the head and the first byte, then holds the connection.
        Stall,
        /// Answers every request with a redirect to this location.
        Redirect(&'static str),
        /// Answers a `Range` request with a 206 that starts at offset 0.
        WrongRange,
        /// Answers a `Range` request with a 206 and this `Content-Range`.
        ContentRange(&'static str),
    }

    const BOTH: Schemes = Schemes {
        http: true,
        https: true,
    };

    struct Server {
        base: String,
        requests: Arc<AtomicUsize>,
    }

    impl Server {
        fn url(&self, path: &str) -> String {
            format!("{}{path}", self.base)
        }

        fn hits(&self) -> usize {
            self.requests.load(Ordering::SeqCst)
        }
    }

    fn serve(files: Vec<(&'static str, Vec<u8>)>, mode: Mode) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&requests);
        let files: Arc<HashMap<&str, Vec<u8>>> = Arc::new(files.into_iter().collect());
        let truncated = Arc::new(AtomicUsize::new(0));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                counter.fetch_add(1, Ordering::SeqCst);
                let files = Arc::clone(&files);
                let truncated = Arc::clone(&truncated);
                std::thread::spawn(move || {
                    let _ = respond(stream, &files, mode, &truncated);
                });
            }
        });
        Server { base, requests }
    }

    fn respond(
        mut stream: TcpStream,
        files: &HashMap<&str, Vec<u8>>,
        mode: Mode,
        truncated: &AtomicUsize,
    ) -> std::io::Result<()> {
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
        let mut range = None;
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 || line.trim().is_empty() {
                break;
            }
            // ureq writes header names in lower case
            if let Some(spec) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                let spec = spec.trim();
                let (first, last) = spec.split_once('-').unwrap_or((spec, ""));
                range = Some((first.parse::<u64>().unwrap_or(0), last.parse::<u64>().ok()));
            }
        }
        if let Mode::Redirect(location) = mode {
            return write!(
                stream,
                "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
        let Some(data) = files.get(path.as_str()) else {
            return write!(
                stream,
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        };
        let total = data.len() as u64;
        let (status, start, end) = match (range, mode) {
            (Some((first, _)), Mode::Ranges | Mode::Truncate { .. }) if first >= total => {
                return write!(
                    stream,
                    "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
            }
            (Some((first, last)), Mode::Ranges | Mode::Truncate { .. }) => {
                (206, first, last.map_or(total, |last| (last + 1).min(total)))
            }
            (Some(_), Mode::WrongRange | Mode::ContentRange(_)) => (206, 0, total),
            _ => (200, 0, total),
        };
        let body = &data[start as usize..end as usize];
        let mut head = format!(
            "HTTP/1.1 {status} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
            if status == 206 {
                "Partial Content"
            } else {
                "OK"
            },
            body.len()
        );
        if !matches!(mode, Mode::NoRanges) {
            head += "Accept-Ranges: bytes\r\n";
        }
        if let (206, Mode::ContentRange(value)) = (status, mode) {
            let _ = write!(head, "Content-Range: {value}\r\n");
        } else if status == 206 {
            let _ = write!(head, "Content-Range: bytes {start}-{}/{total}\r\n", end - 1);
        }
        head += "\r\n";
        stream.write_all(head.as_bytes())?;
        match mode {
            Mode::Truncate { keep, times } if truncated.fetch_add(1, Ordering::SeqCst) < times => {
                stream.write_all(&body[..keep.min(body.len())])
            }
            Mode::Stall => {
                stream.write_all(&body[..1])?;
                // holds the connection until the client drops it
                let mut sink = [0u8; 1];
                let _ = stream.read(&mut sink);
                Ok(())
            }
            _ => stream.write_all(body),
        }
    }

    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    fn cancel() -> ReadOnlyCancelToken {
        CancelToken::new().into()
    }

    fn open(server: &Server, path: &str) -> Result<HttpSource> {
        HttpSource::open(trust::agent(), cancel(), &server.url(path), 0, None, BOTH)
    }

    /// DER: one tag, the length of the parts and the parts.
    fn der(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
        let content = parts.concat();
        let mut out = vec![tag];
        match content.len() {
            n @ 0..=0x7f => out.push(n as u8),
            n @ 0x80..=0xff => out.extend([0x81, n as u8]),
            n => out.extend([0x82, (n >> 8) as u8, n as u8]),
        }
        out.extend(content);
        out
    }

    /// A P-256 key and its self-signed certificate for 127.0.0.1, made anew
    /// in every run: the tree keeps no key.
    fn loopback_identity() -> (
        rustls::pki_types::CertificateDer<'static>,
        rustls::pki_types::PrivateKeyDer<'static>,
    ) {
        use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING as ALGORITHM, EcdsaKeyPair, KeyPair};
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ALGORITHM, &rng).unwrap();
        let pair = EcdsaKeyPair::from_pkcs8(&ALGORITHM, pkcs8.as_ref(), &rng).unwrap();
        // ecdsa-with-SHA256
        let signed_with = der(
            0x30,
            &[&[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02]],
        );
        // commonName
        let common_name = der(
            0x30,
            &[
                &[0x06, 0x03, 0x55, 0x04, 0x03],
                &der(0x0c, &[b"uuav loopback test"]),
            ],
        );
        let name = der(0x30, &[&der(0x31, &[&common_name])]);
        let validity = der(
            0x30,
            &[
                &der(0x17, &[b"200101000000Z"]),
                &der(0x18, &[b"99991231235959Z"]),
            ],
        );
        // id-ecPublicKey on prime256v1, then the point
        let curve = der(
            0x30,
            &[
                &[0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01],
                &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07],
            ],
        );
        let public_key = der(
            0x30,
            &[&curve, &der(0x03, &[&[0], pair.public_key().as_ref()])],
        );
        // subjectAltName: the IP address 127.0.0.1
        let addresses = der(0x30, &[&[0x87, 0x04, 127, 0, 0, 1]]);
        let alt_name = der(
            0x30,
            &[&[0x06, 0x03, 0x55, 0x1d, 0x11], &der(0x04, &[&addresses])],
        );
        let to_sign = der(
            0x30,
            &[
                &[0xa0, 0x03, 0x02, 0x01, 0x02], // version 3
                &[0x02, 0x01, 0x01],             // serial number 1
                &signed_with,
                &name, // issuer
                &validity,
                &name, // subject
                &public_key,
                &der(0xa3, &[&der(0x30, &[&alt_name])]),
            ],
        );
        let signature = pair.sign(&rng, &to_sign).unwrap();
        let cert = der(
            0x30,
            &[
                &to_sign,
                &signed_with,
                &der(0x03, &[&[0], signature.as_ref()]),
            ],
        );
        (
            cert.into(),
            rustls::pki_types::PrivateKeyDer::Pkcs8(pkcs8.as_ref().to_vec().into()),
        )
    }

    /// An https server on the loopback address that answers every request
    /// with a redirect to `target`: its base url and a client that trusts
    /// its certificate.
    fn https_redirector(target: String) -> (String, ureq::Agent, Arc<AtomicUsize>) {
        let (cert, key) = loopback_identity();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.clone()], key)
            .unwrap();
        let config = Arc::new(config);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("https://{}", listener.local_addr().unwrap());
        let requests = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&requests);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                counter.fetch_add(1, Ordering::SeqCst);
                let Ok(session) = rustls::ServerConnection::new(Arc::clone(&config)) else {
                    continue;
                };
                let mut tls = rustls::StreamOwned::new(session, stream);
                let mut request = [0u8; 4096];
                let _ = tls.read(&mut request);
                let _ = write!(
                    tls,
                    "HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                tls.conn.send_close_notify();
                let _ = tls.flush();
            }
        });
        let roots = vec![ureq::tls::Certificate::from_der(&cert).to_owned()];
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::Specific(Arc::new(roots)))
            .build();
        let config = ureq::Agent::config_builder()
            .tls_config(tls)
            .http_status_as_error(false)
            .max_redirects(8)
            .build();
        (base, ureq::Agent::new_with_config(config), requests)
    }

    fn serve_redirect(location: String) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&requests);
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                counter.fetch_add(1, Ordering::SeqCst);
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 && !line.trim().is_empty() {
                    line.clear();
                }
                let _ = write!(
                    stream,
                    "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
            }
        });
        Server { base, requests }
    }

    /// Everything `read` yields, asked for `size` bytes at a time.
    fn drain(mut read: impl FnMut(&mut [u8]) -> Result<usize>, size: usize) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut buf = vec![0u8; size];
        loop {
            let n = read(&mut buf)?;
            if n == 0 {
                return Ok(out);
            }
            out.extend_from_slice(&buf[..n]);
        }
    }

    fn read_all(source: &mut HttpSource) -> Result<Vec<u8>> {
        drain(|buf| source.read(buf), 7919)
    }

    fn read_exact(source: &mut HttpSource, len: usize) -> Result<Vec<u8>> {
        let mut out = vec![0u8; len];
        let mut filled = 0;
        while filled < len {
            let n = source.read(&mut out[filled..])?;
            ensure!(n > 0, "short read at {filled}");
            filled += n;
        }
        Ok(out)
    }

    #[test]
    fn constants_match_the_bindings() {
        assert_eq!(i64::from(ff::AVSEEK_SIZE), i64::from(AVSEEK_SIZE));
        assert_eq!(i64::from(ff::AVSEEK_FORCE), i64::from(AVSEEK_FORCE));
        assert_eq!(
            i64::from(ff::AVIO_SEEKABLE_NORMAL),
            i64::from(AVIO_SEEKABLE_NORMAL)
        );
        assert_eq!(i64::from(ff::AVIO_FLAG_WRITE), i64::from(AVIO_FLAG_WRITE));
        assert_eq!(i64::from(ff::AV_LOG_ERROR), i64::from(LOG_ERROR));
        assert_eq!(i64::from(ff::AV_LOG_WARNING), i64::from(LOG_WARNING));
        let export_readonly =
            i64::from(ff::AV_OPT_FLAG_EXPORT) | i64::from(ff::AV_OPT_FLAG_READONLY);
        assert_eq!(export_readonly, i64::from(OPT_FLAG_EXPORT_READONLY));
    }

    #[test]
    fn content_range_forms() {
        assert_eq!(
            parse_content_range("bytes 100-199/1000").unwrap(),
            (Some(100), Some(1000))
        );
        assert_eq!(parse_content_range("bytes 5-9/*").unwrap(), (Some(5), None));
        assert_eq!(
            parse_content_range("bytes */321").unwrap(),
            (None, Some(321))
        );
        assert!(parse_content_range("items 1-2/3").is_err());
        assert!(parse_content_range("bytes 7-invalid/20").is_err());
        assert!(parse_content_range("bytes 10-5/20").is_err());
        assert!(parse_content_range("bytes 7/20").is_err());
        assert_eq!(
            parse_content_range("bytes 0-19/20").unwrap(),
            (Some(0), Some(20))
        );
        assert!(parse_content_range("bytes 7-20/20").is_err());
        assert!(parse_content_range("bytes 7-25/20").is_err());
        assert!(parse_content_range("bytes 0-0/0").is_err());
        assert_eq!(parse_content_range("bytes */0").unwrap(), (None, Some(0)));
    }

    #[test]
    fn targets() {
        let plain = HttpTarget::parse("HTTPS://host/a.m3u8").unwrap();
        assert_eq!(
            (plain.url, plain.scheme.as_str(), plain.aes),
            ("HTTPS://host/a.m3u8", "https", false)
        );
        let aes = HttpTarget::parse("crypto+http://host/seg.ts").unwrap();
        assert_eq!(
            (aes.url, aes.scheme.as_str(), aes.aes),
            ("http://host/seg.ts", "http", true)
        );
        let bare = HttpTarget::parse("HTTP:host/a.mp4").unwrap();
        assert_eq!(
            (bare.url, bare.scheme.as_str(), bare.aes),
            ("HTTP:host/a.mp4", "http", false)
        );
        let slash = HttpTarget::parse("https:/host/a.mp4").unwrap();
        assert_eq!(
            (slash.url, slash.scheme.as_str(), slash.aes),
            ("https:/host/a.mp4", "https", false)
        );
        assert!(HttpTarget::parse("file:///tmp/x").is_none());
        assert!(HttpTarget::parse("data:video/mp4;base64,AAAA").is_none());
        assert!(HttpTarget::parse("crypto:/relative/seg.ts").is_none());
    }

    fn encrypt_cbc(key: [u8; 16], iv: [u8; 16], plain: &[u8]) -> Vec<u8> {
        use aes::cipher::{BlockEncrypt as _, KeyInit as _};
        let cipher = aes::Aes128::new(&key.into());
        let pad = 16 - plain.len() % 16;
        let mut padded = plain.to_vec();
        padded.extend(std::iter::repeat_n(pad as u8, pad));
        let mut prev = iv;
        let mut out = Vec::with_capacity(padded.len());
        for chunk in padded.as_chunks::<16>().0 {
            let mut block = [0u8; 16];
            for (b, (c, p)) in block.iter_mut().zip(chunk.iter().zip(prev)) {
                *b = c ^ p;
            }
            let mut block = aes::Block::from(block);
            cipher.encrypt_block(&mut block);
            prev = block.into();
            out.extend_from_slice(&prev);
        }
        out
    }

    /// A sink without a buffer: every byte goes to `spill`.
    fn spill_into(spill: &mut Vec<u8>) -> Sink<'_> {
        Sink {
            out: &mut [],
            filled: 0,
            spill,
        }
    }

    const KEY: [u8; 16] = *b"0123456789abcdef";
    const IV: [u8; 16] = [7; 16];

    #[test]
    fn sink_fills_the_buffer_then_spills() {
        let mut out = [0u8; 20];
        let mut spill = Vec::new();
        let mut sink = Sink {
            out: &mut out,
            filled: 0,
            spill: &mut spill,
        };
        sink.put(&[1; 16]);
        sink.put(&[2; 16]);
        let filled = sink.filled;
        assert_eq!(filled, 20);
        assert_eq!(out[..16], [1; 16]);
        assert_eq!(out[16..], [2; 4]);
        assert_eq!(spill, [2; 12]);
    }

    #[test]
    fn cbc_streams_in_odd_chunks_and_strips_the_padding() {
        for len in [0usize, 1, 15, 16, 17, 1000] {
            let plain = pattern(len);
            let cipher_text = encrypt_cbc(KEY, IV, &plain);
            let mut cbc = Cbc::new(KEY, IV);
            let mut out = Vec::new();
            let mut sink = spill_into(&mut out);
            for chunk in cipher_text.chunks(7) {
                cbc.feed(chunk, &mut sink);
            }
            cbc.finish(&mut sink).unwrap();
            assert_eq!(out, plain, "len {len}");
        }
    }

    #[test]
    fn cbc_rejects_bad_padding_and_ragged_input() {
        let mut cipher_text = encrypt_cbc(KEY, IV, &pattern(40));
        let mut cbc = Cbc::new(KEY, IV);
        let mut out = Vec::new();
        let mut sink = spill_into(&mut out);
        cbc.feed(&cipher_text, &mut sink);
        cbc.feed(&[1, 2, 3], &mut sink);
        assert!(
            cbc.finish(&mut sink)
                .unwrap_err()
                .to_string()
                .contains("whole number")
        );

        let last = cipher_text.len() - 1;
        cipher_text[last] ^= 0xff;
        let mut cbc = Cbc::new(KEY, IV);
        let mut out = Vec::new();
        let mut sink = spill_into(&mut out);
        cbc.feed(&cipher_text, &mut sink);
        assert!(
            cbc.finish(&mut sink)
                .unwrap_err()
                .to_string()
                .contains("padding")
        );
    }

    #[test]
    fn aes_source_decrypts_across_odd_reads() -> Result<()> {
        let plain = pattern(100_003);
        let server = serve(vec![("/seg", encrypt_cbc(KEY, IV, &plain))], Mode::Ranges);
        for size in [1usize, 15, 16, 17, 4_099, 65_536] {
            let mut source = AesSource::new(open(&server, "/seg")?, KEY, IV);
            assert_eq!(source.seek(0, AVSEEK_SIZE)?, 100_016);
            let out = drain(|buf| source.read(buf), size)?;
            assert_eq!(out, plain, "read size {size}");
        }
        Ok(())
    }

    #[test]
    fn reads_the_whole_resource_in_order() -> Result<()> {
        let data = pattern(200_000);
        let server = serve(vec![("/a.bin", data.clone())], Mode::Ranges);
        let mut source = open(&server, "/a.bin")?;
        assert_eq!(source.length, Some(200_000));
        assert!(source.seekable());
        assert_eq!(read_all(&mut source)?, data);
        assert_eq!(server.hits(), 1);
        Ok(())
    }

    #[test]
    fn seeks_with_ranges_and_skips_short_forward_seeks() -> Result<()> {
        let data = pattern(3_000_000);
        let server = serve(vec![("/a.bin", data.clone())], Mode::Ranges);
        let mut source = open(&server, "/a.bin")?;
        assert_eq!(source.seek(0, AVSEEK_SIZE)?, 3_000_000);

        // far forward: a Range request
        assert_eq!(source.seek(2_000_000, libc::SEEK_SET)?, 2_000_000);
        assert_eq!(read_exact(&mut source, 10)?, data[2_000_000..2_000_010]);
        assert_eq!(server.hits(), 2);

        // forward, within the discard window: no new request
        assert_eq!(source.seek(4_000, libc::SEEK_CUR)?, 2_004_010);
        assert_eq!(read_exact(&mut source, 10)?, data[2_004_010..2_004_020]);
        assert_eq!(server.hits(), 2);

        // backward: a Range request
        assert_eq!(source.seek(1_000, libc::SEEK_SET)?, 1_000);
        assert_eq!(read_exact(&mut source, 10)?, data[1_000..1_010]);
        assert_eq!(server.hits(), 3);

        assert_eq!(source.seek(-16, libc::SEEK_END)?, 2_999_984);
        assert_eq!(read_all(&mut source)?, data[2_999_984..]);
        assert_eq!(server.hits(), 4);

        // past the end: a 416, read sees EOF
        assert_eq!(source.seek(4_000_000, libc::SEEK_SET)?, 4_000_000);
        assert_eq!(source.read(&mut [0u8; 8])?, 0);
        assert_eq!(server.hits(), 5);
        assert!(source.seek(1, 99).is_err());
        Ok(())
    }

    #[test]
    fn servers_without_ranges_are_read_from_the_start() -> Result<()> {
        let data = pattern(1_200_000);
        let server = serve(vec![("/a.bin", data.clone())], Mode::NoRanges);
        let mut source = open(&server, "/a.bin")?;
        assert_eq!(source.length, Some(1_200_000));
        assert!(
            !source.seekable(),
            "a length alone does not make a resource seekable"
        );
        // forward, within the discard window: read and dropped
        assert_eq!(source.seek(20_000, libc::SEEK_SET)?, 20_000);
        assert_eq!(read_exact(&mut source, 8)?, data[20_000..20_008]);
        // a backward seek asks for a range, gets the whole resource and skips
        assert_eq!(source.seek(100, libc::SEEK_SET)?, 100);
        assert_eq!(source.ranges, Ranges::Ignored);
        assert!(!source.seekable());
        assert_eq!(read_exact(&mut source, 8)?, data[100..108]);
        // beyond the discard window the seek fails loudly and the position stays
        let error = source.seek(1_100_000, libc::SEEK_SET).unwrap_err();
        assert_eq!(averror(&error), ff::AVERROR(libc::ESPIPE));
        assert!(error.to_string().contains("out of reach"), "{error}");
        assert_eq!(read_exact(&mut source, 8)?, data[108..116]);
        Ok(())
    }

    #[test]
    fn a_truncated_body_is_resumed() -> Result<()> {
        let data = pattern(120_000);
        let mode = Mode::Truncate {
            keep: 30_000,
            times: 1,
        };
        let server = serve(vec![("/a.bin", data.clone())], mode);
        let mut source = open(&server, "/a.bin")?;
        assert_eq!(read_all(&mut source)?, data);
        assert_eq!(server.hits(), 2);
        Ok(())
    }

    #[test]
    fn a_stall_is_retried_after_each_wait_and_then_fails() -> Result<()> {
        const WAITS: &[Duration] = &[Duration::ZERO, Duration::from_millis(30)];
        let data = pattern(1_000);
        for (times, survives) in [(2, true), (3, false)] {
            let mode = Mode::Truncate { keep: 0, times };
            let server = serve(vec![("/a.bin", data.clone())], mode);
            let mut source = open(&server, "/a.bin")?;
            source.retry_waits = WAITS;
            let started = Instant::now();
            match read_all(&mut source) {
                Ok(read) => assert!(survives && read == data, "{times} empty bodies"),
                Err(error) => {
                    assert!(!survives, "{error}");
                    assert!(error.to_string().contains("giving up"), "{error}");
                }
            }
            assert_eq!(
                server.hits(),
                3,
                "the first request and one after each wait"
            );
            assert!(started.elapsed() >= Duration::from_millis(30));
        }
        Ok(())
    }

    #[test]
    fn cancelling_ends_the_wait_for_a_reconnect() -> Result<()> {
        const LONG: &[Duration] = &[Duration::from_mins(10)];
        let mode = Mode::Truncate { keep: 0, times: 9 };
        let server = serve(vec![("/a.bin", pattern(1_000))], mode);
        let token = CancelToken::new();
        let reader: ReadOnlyCancelToken = token.clone().into();
        let mut source =
            HttpSource::open(trust::agent(), reader, &server.url("/a.bin"), 0, None, BOTH)?;
        source.retry_waits = LONG;
        let started = Instant::now();
        let blocked =
            std::thread::spawn(move || source.read(&mut [0u8; 64]).map_err(|e| averror(&e)));
        std::thread::sleep(Duration::from_millis(100));
        token.cancel();
        let read = blocked.join().map_err(|_| anyhow!("reader panicked"))?;
        assert_eq!(read, Err(ff::AVERROR_EXIT));
        assert!(started.elapsed() < Duration::from_secs(10));
        Ok(())
    }

    #[test]
    fn an_https_only_whitelist_refuses_a_redirect_to_http() -> Result<()> {
        let plain = serve(vec![("/a.bin", pattern(64))], Mode::Ranges);
        let (base, agent, _) = https_redirector(plain.url("/a.bin"));
        let url = format!("{base}/a.bin");
        let https_only = Schemes {
            http: false,
            https: true,
        };
        let Err(error) = HttpSource::open(agent.clone(), cancel(), &url, 0, None, https_only)
        else {
            bail!("the redirect to plain http was followed");
        };
        assert_eq!(averror(&error), ff::AVERROR(libc::EINVAL));
        assert!(error.to_string().contains("not on whitelist"), "{error}");
        assert_eq!(plain.hits(), 0, "a request left over plain http");
        // With both schemes on the whitelist the same redirect is followed.
        let mut source = HttpSource::open(agent, cancel(), &url, 0, None, BOTH)?;
        assert_eq!(read_all(&mut source)?, pattern(64));
        assert_eq!(source.location, plain.url("/a.bin"));
        Ok(())
    }

    #[test]
    fn an_http_only_whitelist_refuses_a_redirect_to_https_before_connecting() -> Result<()> {
        let plain = serve(vec![("/a.bin", pattern(64))], Mode::Ranges);
        let (https_base, agent, https_hits) = https_redirector(plain.url("/a.bin"));
        let entry = serve_redirect(format!("{https_base}/hop"));
        let http_only = Schemes {
            http: true,
            https: false,
        };
        let Err(error) = HttpSource::open(
            agent.clone(),
            cancel(),
            &entry.url("/start"),
            0,
            None,
            http_only,
        ) else {
            bail!("the redirect through https was followed");
        };
        assert_eq!(averror(&error), ff::AVERROR(libc::EINVAL));
        assert!(error.to_string().contains("not on whitelist"), "{error}");
        assert_eq!(
            https_hits.load(Ordering::SeqCst),
            0,
            "a request reached the https hop"
        );
        assert_eq!(plain.hits(), 0);
        // With both schemes on the whitelist the full http -> https -> http chain succeeds.
        let mut source = HttpSource::open(agent, cancel(), &entry.url("/start"), 0, None, BOTH)?;
        assert_eq!(read_all(&mut source)?, pattern(64));
        assert_eq!(source.location, plain.url("/a.bin"));
        assert_eq!(https_hits.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[test]
    fn redirect_resolution_handles_relative_and_scheme_relative_locations() -> Result<()> {
        let base: ureq::http::Uri = "https://example.com:8443/a/b/index.m3u8?x=1".parse()?;
        assert_eq!(
            resolve_redirect(&base, "https://other.example/live.m3u8#frag")?,
            "https://other.example/live.m3u8"
        );
        assert_eq!(
            resolve_redirect(&base, "//cdn.example/seg.ts")?,
            "https://cdn.example/seg.ts"
        );
        assert_eq!(
            resolve_redirect(&base, "/root/seg.ts?k=v")?,
            "https://example.com:8443/root/seg.ts?k=v"
        );
        assert_eq!(
            resolve_redirect(&base, "../c/./seg.ts")?,
            "https://example.com:8443/a/c/seg.ts"
        );
        assert_eq!(
            resolve_redirect(&base, "?token=2")?,
            "https://example.com:8443/a/b/index.m3u8?token=2"
        );
        assert_eq!(
            resolve_redirect(&base, "/media//segment.ts")?,
            "https://example.com:8443/media//segment.ts"
        );
        assert_eq!(
            resolve_redirect(&base, "/media//../segment.ts")?,
            "https://example.com:8443/media/segment.ts"
        );
        assert_eq!(
            resolve_redirect(&base, "sub//segment.ts")?,
            "https://example.com:8443/a/b/sub//segment.ts"
        );
        assert_eq!(
            resolve_redirect(&base, "/a/b/c/./../../g")?,
            "https://example.com:8443/a/g"
        );
        assert_eq!(
            resolve_redirect(&base, "/a/b/..")?,
            "https://example.com:8443/a/"
        );
        assert_eq!(
            resolve_redirect(&base, "https://other.example/a/b/../c//./seg.ts?k=1#frag")?,
            "https://other.example/a/c//seg.ts?k=1"
        );
        assert_eq!(
            resolve_redirect(&base, "//cdn.example/a/../media//seg.ts?x=2")?,
            "https://cdn.example/media//seg.ts?x=2"
        );
        assert_eq!(
            resolve_redirect(&base, "https://other.example?k=1")?,
            "https://other.example?k=1"
        );
        let err = check_scheme(BOTH, "https://example.com/a", "file:///etc/passwd").unwrap_err();
        assert_eq!(averror(&err), ff::AVERROR(libc::EINVAL));
        assert!(err.to_string().contains("not on whitelist"), "{err}");
        Ok(())
    }

    #[test]
    fn seeking_at_or_past_a_bounded_window_end_returns_eof_without_a_reversed_range() -> Result<()>
    {
        let data = pattern(1_000);
        let server = serve(vec![("/a.bin", data.clone())], Mode::Ranges);
        let mut source = HttpSource::open(
            trust::agent(),
            cancel(),
            &server.url("/a.bin"),
            100,
            Some(200),
            BOTH,
        )?;
        assert_eq!(read_exact(&mut source, 20)?, data[100..120]);
        assert_eq!(server.hits(), 1);
        // Seeking to or past `end` sends no reversed Range header and yields EOF.
        assert_eq!(source.seek(200, libc::SEEK_SET)?, 200);
        assert_eq!(source.read(&mut [0u8; 8])?, 0);
        assert_eq!(source.seek(250, libc::SEEK_SET)?, 250);
        assert_eq!(source.read(&mut [0u8; 8])?, 0);
        assert_eq!(server.hits(), 1);
        // Seeking back inside the window resumes normally.
        assert_eq!(source.seek(150, libc::SEEK_SET)?, 150);
        assert_eq!(read_all(&mut source)?, data[150..200]);
        assert_eq!(server.hits(), 2);
        Ok(())
    }

    #[test]
    fn a_failed_short_forward_seek_restores_the_original_position() -> Result<()> {
        let data = pattern(10_000);
        // First response serves 500 bytes (truncated before seek target 1_000),
        // then subsequent Range requests get a malformed Content-Range so connect() fails too.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let data_clone = data.clone();
        std::thread::spawn(move || {
            for (i, mut stream) in listener.incoming().flatten().enumerate() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 && !line.trim().is_empty() {
                    line.clear();
                }
                if i == 0 {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        data_clone.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&data_clone[..500]);
                } else {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                }
            }
        });
        let url = format!("{base}/a.bin");
        let mut source = HttpSource::open(trust::agent(), cancel(), &url, 0, None, BOTH)?;
        source.retry_waits = &[];
        assert_eq!(read_exact(&mut source, 100)?, data[..100]);
        assert_eq!(source.pos, 100);
        assert!(source.seek(1_000, libc::SEEK_SET).is_err());
        assert_eq!(source.pos, 100);
        Ok(())
    }

    #[test]
    fn redirect_preserves_empty_path_segments_on_the_wire() -> Result<()> {
        let data = pattern(64);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let data_clone = data.clone();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req = String::new();
                let _ = reader.read_line(&mut req);
                let path = req.split_whitespace().nth(1).unwrap_or("/");
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 && !line.trim().is_empty() {
                    line.clear();
                }
                if path == "/start" {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 302 Found\r\nLocation: /media//segment.ts\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                } else if path == "/media//segment.ts" {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        data_clone.len()
                    );
                    let _ = stream.write_all(&data_clone);
                } else {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                }
            }
        });
        let url = format!("{base}/start");
        let mut source = HttpSource::open(trust::agent(), cancel(), &url, 0, None, BOTH)?;
        assert_eq!(source.location, format!("{base}/media//segment.ts"));
        assert_eq!(read_all(&mut source)?, data);
        Ok(())
    }

    #[test]
    fn a_failed_seek_with_a_shorter_200_does_not_leave_false_eof() -> Result<()> {
        let data = pattern(10_000);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let data_clone = data.clone();
        std::thread::spawn(move || {
            for (i, mut stream) in listener.incoming().flatten().enumerate() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                let mut range_start = None;
                while reader.read_line(&mut line).unwrap_or(0) > 0 && !line.trim().is_empty() {
                    if let Some(spec) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        let spec = spec.trim();
                        let first = spec.split_once('-').map_or(spec, |(f, _)| f);
                        range_start = first.parse::<usize>().ok();
                    }
                    line.clear();
                }
                match i {
                    0 => {
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            data_clone.len()
                        );
                        let _ = stream.write_all(&data_clone);
                    }
                    1 => {
                        // Shorter 200 response to the seek: discard to target fails.
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Length: 20\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(&data_clone[..20]);
                    }
                    _ => {
                        let start = range_start.unwrap_or(0);
                        let slice = &data_clone[start..];
                        let _ = write!(
                            stream,
                            "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            data_clone.len() - 1,
                            data_clone.len(),
                            slice.len()
                        );
                        let _ = stream.write_all(slice);
                    }
                }
            }
        });
        let url = format!("{base}/a.bin");
        let mut source = HttpSource::open(trust::agent(), cancel(), &url, 0, None, BOTH)?;
        assert_eq!(read_exact(&mut source, 100)?, data[..100]);
        assert_eq!(source.pos, 100);
        assert_eq!(source.length, Some(10_000));
        assert_eq!(source.ranges, Ranges::Honoured);

        // Backward seek to 50 gets a 20-byte 200 response whose skip fails.
        assert!(source.seek(50, libc::SEEK_SET).is_err());
        assert_eq!(source.pos, 100);
        assert_eq!(source.length, Some(10_000));
        assert_eq!(source.ranges, Ranges::Honoured);

        // Drop body to force reconnect, verifying restored length/ranges do not yield false EOF.
        source.body = None;
        assert_eq!(read_exact(&mut source, 16)?, data[100..116]);
        Ok(())
    }

    #[test]
    fn failed_seek_past_discard_limit_on_non_range_server_keeps_reading() -> Result<()> {
        let data = pattern(2_500_000);
        let server = serve(vec![("/a.bin", data.clone())], Mode::NoRanges);
        let mut source = open(&server, "/a.bin")?;
        // Read past DISCARD_LIMIT (1 MiB) so a reconnect at this offset would fail with ESPIPE.
        assert_eq!(read_exact(&mut source, 1_200_000)?, data[..1_200_000]);
        assert_eq!(source.pos, 1_200_000);
        assert_eq!(server.hits(), 1);

        // Backward seek above DISCARD_LIMIT fails with ESPIPE on the Range-ignoring server.
        let error = source.seek(1_100_000, libc::SEEK_SET).unwrap_err();
        assert_eq!(averror(&error), ff::AVERROR(libc::ESPIPE));
        assert_eq!(source.pos, 1_200_000);
        assert!(source.body.is_some());
        assert_eq!(server.hits(), 2);

        // The existing open stream continues cleanly without reconnecting.
        assert_eq!(read_exact(&mut source, 64)?, data[1_200_000..1_200_064]);
        assert_eq!(server.hits(), 2);
        Ok(())
    }

    #[test]
    fn unexpected_416_is_rejected_as_an_error() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 && !line.trim().is_empty() {
                    line.clear();
                }
                let _ = write!(
                    stream,
                    "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */1000\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
            }
        });
        let url = format!("{base}/a.bin");
        // Unranged open at offset 0 must fail on 416.
        let err = HttpSource::open(trust::agent(), cancel(), &url, 0, None, BOTH)
            .err()
            .ok_or_else(|| anyhow!("unranged 416 must fail"))?;
        assert_eq!(averror(&err), ff::AVERROR(libc::EIO));
        // Bounded ranged open at offset 0 with total 1000 (> 0) must also fail.
        let err = HttpSource::open(trust::agent(), cancel(), &url, 0, Some(100), BOTH)
            .err()
            .ok_or_else(|| anyhow!("contradictory 416 must fail"))?;
        assert_eq!(averror(&err), ff::AVERROR(libc::EIO));
        Ok(())
    }

    #[test]
    fn read_packet_rejects_null_buffer_and_reads_via_scratch() -> Result<()> {
        let data = pattern(128);
        let server = serve(vec![("/a.bin", data.clone())], Mode::Ranges);
        let mut source = Source::new(Body::Plain(Box::new(open(&server, "/a.bin")?)))?;
        let opaque = (&raw mut source).cast::<c_void>();
        assert_eq!(
            unsafe { read_packet(opaque, ptr::null_mut(), 16) },
            ff::AVERROR(libc::EINVAL)
        );
        let mut out = [std::mem::MaybeUninit::<u8>::uninit(); 128];
        let mut read = 0usize;
        while read < data.len() {
            let n = unsafe {
                read_packet(
                    opaque,
                    out.as_mut_ptr().add(read).cast::<u8>(),
                    c_int::try_from(data.len() - read).unwrap(),
                )
            };
            assert!(n > 0, "expected bytes, got {n}");
            read += usize::try_from(n).unwrap();
        }
        let filled: Vec<u8> = out.iter().map(|b| unsafe { b.assume_init() }).collect();
        assert_eq!(filled, data);

        // Scratch buffer stays capped at BUFFER_SIZE even on oversized read requests.
        let big = pattern((BUFFER_SIZE as usize) * 2);
        let big_server = serve(vec![("/big.bin", big)], Mode::Ranges);
        let mut big_source = Source::new(Body::Plain(Box::new(open(&big_server, "/big.bin")?)))?;
        let n = big_source.read_into_scratch((BUFFER_SIZE as usize) * 4)?;
        assert!(n > 0 && n <= BUFFER_SIZE as usize);
        assert!(big_source.scratch.len() <= BUFFER_SIZE as usize);
        Ok(())
    }

    #[test]
    fn redirects_without_an_end_fail_the_open() -> Result<()> {
        let server = serve(vec![], Mode::Redirect("/again"));
        let Err(error) = open(&server, "/a.bin") else {
            bail!("a redirect loop must fail the open");
        };
        assert!(error.to_string().contains("too many redirects"), "{error}");
        assert_eq!(server.hits(), 9);
        Ok(())
    }

    #[test]
    fn a_range_served_from_another_offset_fails_the_seek() -> Result<()> {
        let data = pattern(3_000_000);
        let server = serve(vec![("/a.bin", data.clone())], Mode::WrongRange);
        let mut source = open(&server, "/a.bin")?;
        let error = source.seek(2_000_000, libc::SEEK_SET).unwrap_err();
        assert_eq!(averror(&error), ff::AVERROR(libc::EIO));
        assert!(error.to_string().contains("range starts at"), "{error}");
        // the position stays, and the stream reads on from there
        assert_eq!(read_exact(&mut source, 8)?, data[..8]);
        Ok(())
    }

    #[test]
    fn a_malformed_content_range_fails_the_seek() -> Result<()> {
        for value in [
            "bananas",
            "bytes x-y/z",
            "bytes 2000000-invalid/3000000",
            "bytes 2000000-1000000/3000000",
            "bytes 2000000-3000000/3000000",
            "bytes */3000000",
            "",
        ] {
            let server = serve(
                vec![("/a.bin", pattern(3_000_000))],
                Mode::ContentRange(value),
            );
            let mut source = open(&server, "/a.bin")?;
            assert!(
                source.seek(2_000_000, libc::SEEK_SET).is_err(),
                "Content-Range {value:?} was accepted"
            );
        }
        Ok(())
    }

    #[test]
    fn missing_resources_fail_the_open() -> Result<()> {
        let server = serve(vec![], Mode::Ranges);
        let Err(error) = open(&server, "/nope.bin") else {
            bail!("a 404 must fail the open");
        };
        assert_eq!(averror(&error), ff::AVERROR(libc::ENOENT));
        assert!(error.to_string().contains("HTTP 404"), "{error}");
        Ok(())
    }

    #[test]
    fn cancelling_interrupts_a_stalled_read() -> Result<()> {
        let server = serve(vec![("/a.bin", pattern(1000))], Mode::Stall);
        let token = CancelToken::new();
        let reader: ReadOnlyCancelToken = token.clone().into();
        let agent = trust::agent();
        let doomed = agent.clone();
        reader.on_cancel(move || doomed.shutdown());
        let mut source = HttpSource::open(agent, reader, &server.url("/a.bin"), 0, None, BOTH)?;
        let started = Instant::now();
        let (first_done, first_seen) = std::sync::mpsc::channel();
        let blocked = std::thread::spawn(move || {
            let mut buf = [0u8; 64];
            let first = source.read(&mut buf).map_err(|e| averror(&e));
            let _ = first_done.send(());
            let second = source.read(&mut buf).map_err(|e| averror(&e));
            (first, second)
        });
        first_seen.recv()?;
        token.cancel();
        let (first, second) = blocked.join().map_err(|_| anyhow!("reader panicked"))?;
        assert_eq!(first, Ok(1));
        assert_eq!(second, Err(ff::AVERROR_EXIT));
        assert!(started.elapsed() < Duration::from_secs(10));
        Ok(())
    }

    /// 1 s of 8 kHz mono 16-bit silence with its RIFF header.
    fn wav() -> Vec<u8> {
        let data_len = 16_000u32;
        let mut out = [
            b"RIFF".as_slice(),
            &(36 + data_len).to_le_bytes(),
            b"WAVEfmt ",
            &16u32.to_le_bytes(),
            &1u16.to_le_bytes(),
            &1u16.to_le_bytes(),
            &8_000u32.to_le_bytes(),
            &16_000u32.to_le_bytes(),
            &2u16.to_le_bytes(),
            &16u16.to_le_bytes(),
            b"data",
            &data_len.to_le_bytes(),
        ]
        .concat();
        out.resize(44 + data_len as usize, 0);
        out
    }

    fn whitelist(list: &str) -> Result<StreamingProtocol> {
        let list = CString::new(list)?;
        unsafe { StreamingProtocol::new(list.as_ptr()) }
    }

    #[test]
    fn whitelist_gates_http_before_any_request() -> Result<()> {
        let server = serve(vec![("/a.wav", wav())], Mode::Ranges);
        let error = match Input::open(cancel(), &server.url("/a.wav"), &whitelist("file,https")?) {
            Ok(_) => bail!("http must be refused"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("whitelist"), "{error}");
        assert_eq!(server.hits(), 0);
        Ok(())
    }

    #[test]
    fn http_urls_without_double_slash_are_refused_before_ffmpeg() -> Result<()> {
        for url in [
            "http:127.0.0.1/a.wav",
            "http:/127.0.0.1/a.wav",
            "HTTPS:127.0.0.1/a.wav",
        ] {
            let error = match Input::open(cancel(), url, &whitelist("http,https")?) {
                Ok(_) => bail!("{url} must be refused"),
                Err(error) => error.to_string(),
            };
            assert!(error.contains("invalid url"), "{url}: {error}");
        }
        Ok(())
    }

    #[test]
    fn demuxes_a_stream_served_over_http() -> Result<()> {
        let server = serve(vec![("/a.wav", wav())], Mode::Ranges);
        let input = Input::open(cancel(), &server.url("/a.wav"), &whitelist("http")?)?;
        assert_eq!(input.nb_streams(), 1);
        let duration = input.duration().ok_or_else(|| anyhow!("no duration"))?;
        assert!((duration - 1.0).abs() < 0.01, "{duration}");
        Ok(())
    }

    #[test]
    fn demuxes_a_gif_and_a_webp_served_over_http() -> Result<()> {
        // one pixel each
        const GIF: &[u8] = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff!\xf9\x04\x01\0\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";
        const WEBP: &[u8] =
            b"RIFF\x1a\0\0\0WEBPVP8L\x0d\0\0\0/\0\0\0\x10\x07\x10\x11\x11\x88\x88\xfe\x07\0";
        let files = vec![("/a.gif", GIF.to_vec()), ("/a.webp", WEBP.to_vec())];
        let server = serve(files, Mode::Ranges);
        for (path, id) in [
            ("/a.gif", ff::AVCodecID::AV_CODEC_ID_GIF),
            ("/a.webp", ff::AVCodecID::AV_CODEC_ID_WEBP),
        ] {
            let input = Input::open(cancel(), &server.url(path), &whitelist("http")?)?;
            assert_eq!(input.nb_streams(), 1, "{path}");
            let stream = input.stream_at(0);
            assert_eq!(stream.codec_id(), id, "{path}");
            stream.find_decoder()?;
        }
        Ok(())
    }

    #[test]
    fn release_frees_what_the_demuxer_left_open() -> Result<()> {
        let server = serve(vec![("/a.wav", wav())], Mode::Ranges);
        let fmt = unsafe { ff::avformat_alloc_context() };
        ensure!(!fmt.is_null(), "avformat_alloc_context failed");
        let hooks = unsafe { IoHooks::install(fmt, cancel(), &whitelist("http")?) }?;
        let opened = unsafe { (*hooks).open_top_level(&server.url("/a.wav")) }?;
        ensure!(opened.is_some(), "http must be served by the hooks");
        unsafe {
            IoHooks::release(hooks);
            ff::avformat_free_context(fmt);
        }
        Ok(())
    }

    #[test]
    fn a_closed_input_survives_a_later_cancel() -> Result<()> {
        let server = serve(vec![("/a.wav", wav())], Mode::Ranges);
        let token = CancelToken::new();
        let input = Input::open(
            token.clone().into(),
            &server.url("/a.wav"),
            &whitelist("http")?,
        )?;
        drop(input);
        token.cancel();
        Ok(())
    }

    #[test]
    fn demuxes_an_aes_encrypted_hls_playlist() -> Result<()> {
        let segment = encrypt_cbc(KEY, IV, &wav());
        let iv_hex = IV.iter().fold(String::new(), |mut hex, b| {
            let _ = write!(hex, "{b:02x}");
            hex
        });
        let playlist = format!(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n\
             #EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\",IV=0x{iv_hex}\n#EXTINF:1.0,\nseg0.wav\n#EXT-X-ENDLIST\n"
        );
        let server = serve(
            vec![
                ("/live.m3u8", playlist.into_bytes()),
                ("/key.bin", KEY.to_vec()),
                ("/seg0.wav", segment),
            ],
            Mode::Ranges,
        );
        let input = Input::open(cancel(), &server.url("/live.m3u8"), &whitelist("http")?)?;
        assert_eq!(input.nb_streams(), 1);
        assert!(server.hits() >= 3, "playlist, key and segment");
        Ok(())
    }
}
