//! The main thread's stack, sampled from the watchdog thread while the main thread is stalled.
//!
//! On Unix the watchdog signals the main thread, whose handler walks its own stack into a static
//! buffer without allocating or locking. On Windows (x86_64) the watchdog suspends the main thread
//! and walks its stack from its context with the unwind tables, allocating nothing until it
//! resumes it, since the suspended thread may hold the heap lock. Symbols are resolved afterwards,
//! on the watchdog thread.

use std::fmt::Write;

/// The deepest stack a sample keeps.
const MAX_FRAMES: usize = 128;

/// The stack as one line per frame, innermost first, with its symbol, file and line when the
/// binary carries them, else its address.
pub fn symbolicate(ips: &[usize]) -> String {
    let mut out = String::new();
    for (index, &ip) in ips.iter().enumerate() {
        let mut resolved = false;
        backtrace::resolve(ip as *mut std::ffi::c_void, |symbol| {
            resolved = true;
            let _ = match symbol.name() {
                Some(name) => write!(out, "{index:>3}: {name}"),
                None => write!(out, "{index:>3}: {ip:#x}"),
            };
            if let (Some(file), Some(line)) = (symbol.filename(), symbol.lineno()) {
                let _ = write!(out, " at {}:{line}", file.display());
            }
            out.push('\n');
        });
        if !resolved {
            let _ = writeln!(out, "{index:>3}: {ip:#x}");
        }
    }
    out
}

#[cfg(unix)]
pub use unix::MainThread;

#[cfg(unix)]
mod unix {
    use std::{
        sync::atomic::{AtomicU8, AtomicUsize, Ordering},
        time::{Duration, Instant},
    };

    use super::MAX_FRAMES;

    /// The signal that asks the main thread for its stack.
    const SIGNAL: libc::c_int = libc::SIGUSR2;
    /// How long the watchdog waits for the main thread's handler.
    const ANSWER_TIMEOUT: Duration = Duration::from_millis(500);

    const IDLE: u8 = 0;
    const REQUESTED: u8 = 1;
    const ANSWERED: u8 = 2;

    /// The one sample in flight: the watchdog requests it, the handler fills it and answers.
    static PHASE: AtomicU8 = AtomicU8::new(IDLE);
    static FRAME_COUNT: AtomicUsize = AtomicUsize::new(0);
    static FRAMES: [AtomicUsize; MAX_FRAMES] = [const { AtomicUsize::new(0) }; MAX_FRAMES];

    pub struct MainThread(libc::pthread_t);

    // SAFETY: a `pthread_t` is an identifier; the watchdog only passes it to `pthread_kill`.
    unsafe impl Send for MainThread {}

    fn handler() -> libc::sighandler_t {
        on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t
    }

    impl MainThread {
        /// The calling thread, with the sampling handler installed.
        pub fn current() -> Result<Self, String> {
            // SAFETY: a zeroed `sigaction` is a valid empty action, filled in before use.
            let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
            action.sa_sigaction = handler();
            action.sa_flags = libc::SA_RESTART;
            // SAFETY: the pointers are to live locals; the handler is async-signal-safe.
            let installed = unsafe {
                libc::sigemptyset(&mut action.sa_mask);
                libc::sigaction(SIGNAL, &action, std::ptr::null_mut())
            };
            if installed != 0 {
                return Err(format!(
                    "the sampling signal handler was not installed: {}",
                    std::io::Error::last_os_error()
                ));
            }
            // SAFETY: always safe to call.
            Ok(Self(unsafe { libc::pthread_self() }))
        }

        /// The main thread's return addresses, innermost first (the first frames are the
        /// handler's own).
        pub fn sample(&self) -> Result<Vec<usize>, String> {
            // SAFETY: a zeroed `sigaction` is a valid output buffer.
            let mut current: libc::sigaction = unsafe { std::mem::zeroed() };
            // SAFETY: only reads the installed action into a live local.
            unsafe { libc::sigaction(SIGNAL, std::ptr::null(), &mut current) };
            if current.sa_sigaction != handler() {
                return Err("another handler replaced the sampling signal's".to_owned());
            }
            // an answer that came after an earlier sample timed out is stale
            let _ = PHASE.compare_exchange(ANSWERED, IDLE, Ordering::AcqRel, Ordering::Acquire);
            if PHASE
                .compare_exchange(IDLE, REQUESTED, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return Err("the main thread has not answered an earlier sample".to_owned());
            }
            // SAFETY: the main thread lives as long as the process.
            let sent = unsafe { libc::pthread_kill(self.0, SIGNAL) };
            if sent != 0 {
                PHASE.store(IDLE, Ordering::Release);
                return Err(format!(
                    "the sampling signal was not sent: {}",
                    std::io::Error::from_raw_os_error(sent)
                ));
            }
            let deadline = Instant::now() + ANSWER_TIMEOUT;
            while PHASE.load(Ordering::Acquire) != ANSWERED {
                if Instant::now() > deadline {
                    return Err(format!(
                        "the main thread did not answer the sampling signal within {} ms",
                        ANSWER_TIMEOUT.as_millis()
                    ));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let count = FRAME_COUNT.load(Ordering::Relaxed);
            let ips = FRAMES[..count]
                .iter()
                .map(|ip| ip.load(Ordering::Relaxed))
                .collect();
            PHASE.store(IDLE, Ordering::Release);
            Ok(ips)
        }
    }

    /// Walks the interrupted thread's stack into [`FRAMES`]: no allocation, no lock. Keeps
    /// `errno` for the interrupted code.
    extern "C" fn on_signal(_: libc::c_int) {
        if PHASE.load(Ordering::Acquire) != REQUESTED {
            return;
        }
        let errno = errno_location();
        // SAFETY: `errno_location` points at this thread's errno.
        let saved_errno = unsafe { *errno };
        let mut count = 0;
        // SAFETY: the unsynchronized walk takes no lock; the closure only stores atomics.
        unsafe {
            backtrace::trace_unsynchronized(|frame| {
                FRAMES[count].store(frame.ip() as usize, Ordering::Relaxed);
                count += 1;
                count < MAX_FRAMES
            })
        };
        FRAME_COUNT.store(count, Ordering::Relaxed);
        PHASE.store(ANSWERED, Ordering::Release);
        // SAFETY: as above.
        unsafe { *errno = saved_errno };
    }

    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
    fn errno_location() -> *mut libc::c_int {
        // SAFETY: always safe to call.
        unsafe { libc::__error() }
    }

    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "freebsd")))]
    fn errno_location() -> *mut libc::c_int {
        // SAFETY: always safe to call.
        unsafe { libc::__errno_location() }
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub use windows_x64::MainThread;

#[cfg(all(windows, target_arch = "x86_64"))]
mod windows_x64 {
    use windows::Win32::{
        Foundation::{BOOL, HANDLE},
        System::{
            Diagnostics::Debug::{
                RtlLookupFunctionEntry, RtlVirtualUnwind, CONTEXT, CONTEXT_CONTROL_AMD64,
                CONTEXT_INTEGER_AMD64, UNW_FLAG_NHANDLER,
            },
            Threading::{
                GetCurrentThreadId, GetCurrentThreadStackLimits, OpenThread, ResumeThread,
                SuspendThread, THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME,
            },
        },
    };

    use super::MAX_FRAMES;

    // Declared here rather than taken from `windows`, whose wrapper builds an error on failure:
    // that may allocate while the main thread is suspended.
    #[link(name = "kernel32")]
    extern "system" {
        fn GetThreadContext(thread: HANDLE, context: *mut CONTEXT) -> BOOL;
    }

    /// `GetThreadContext` needs a 16-byte aligned `CONTEXT`.
    #[repr(C, align(16))]
    struct AlignedContext(CONTEXT);

    pub struct MainThread {
        handle: HANDLE,
        /// The thread's stack, `[low, high)`: the walk reads no memory outside it.
        stack: (u64, u64),
    }

    // SAFETY: the handle is a kernel object handle, usable from any thread.
    unsafe impl Send for MainThread {}

    impl MainThread {
        /// The calling thread.
        pub fn current() -> Result<Self, String> {
            // SAFETY: opens the calling thread; the handle stays open for the process's life.
            let handle = unsafe {
                OpenThread(
                    THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION,
                    BOOL(0),
                    GetCurrentThreadId(),
                )
            }
            .map_err(|e| format!("the main thread could not be opened: {e}"))?;
            let (mut low, mut high) = (0usize, 0usize);
            // SAFETY: the pointers are to live locals.
            unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
            Ok(Self {
                handle,
                stack: (low as u64, high as u64),
            })
        }

        /// The main thread's return addresses, innermost first.
        pub fn sample(&self) -> Result<Vec<usize>, String> {
            let mut frames = [0usize; MAX_FRAMES];
            // SAFETY: a zeroed `CONTEXT` is valid; the flags say which registers to fill.
            let mut context = AlignedContext(unsafe { std::mem::zeroed() });
            context.0.ContextFlags = CONTEXT_CONTROL_AMD64 | CONTEXT_INTEGER_AMD64;
            // SAFETY: the handle has THREAD_SUSPEND_RESUME.
            if unsafe { SuspendThread(self.handle) } == u32::MAX {
                return Err(format!(
                    "the main thread could not be suspended: {}",
                    std::io::Error::last_os_error()
                ));
            }
            // Nothing between the suspension and the resumption allocates.
            // SAFETY: the handle has THREAD_GET_CONTEXT; the context is aligned.
            let got_context = unsafe { GetThreadContext(self.handle, &mut context.0) }.as_bool();
            let context_error = std::io::Error::last_os_error();
            let count = if got_context {
                // SAFETY: the thread is suspended, so its stack holds still.
                unsafe { self.unwind(&mut context.0, &mut frames) }
            } else {
                0
            };
            // SAFETY: resumes the suspension above.
            unsafe { ResumeThread(self.handle) };
            if !got_context {
                return Err(format!(
                    "the main thread's context could not be read: {context_error}"
                ));
            }
            Ok(frames[..count].to_vec())
        }

        /// Walks the stack from `context` with the unwind tables, as far as each step moves up
        /// the stack and stays inside it.
        ///
        /// # Safety
        /// The thread must stay suspended for the walk.
        unsafe fn unwind(&self, context: &mut CONTEXT, frames: &mut [usize; MAX_FRAMES]) -> usize {
            let (low, high) = self.stack;
            let mut count = 0;
            while count < MAX_FRAMES && context.Rip != 0 {
                frames[count] = context.Rip as usize;
                count += 1;
                let rsp = context.Rsp;
                if rsp < low || rsp + 8 > high {
                    break;
                }
                let mut image_base = 0u64;
                // SAFETY: a lookup in the loaded modules' unwind tables.
                let entry = unsafe { RtlLookupFunctionEntry(context.Rip, &mut image_base, None) };
                if entry.is_null() {
                    // a leaf function: the return address is on top of the stack, checked to be
                    // inside it above
                    // SAFETY: `rsp` is inside the suspended thread's stack.
                    context.Rip = unsafe { *(rsp as *const u64) };
                    context.Rsp = rsp + 8;
                } else {
                    let mut handler_data = std::ptr::null_mut();
                    let mut establisher_frame = 0u64;
                    // SAFETY: `entry` is the unwind entry for `context.Rip` in `image_base`.
                    let _ = unsafe {
                        RtlVirtualUnwind(
                            UNW_FLAG_NHANDLER,
                            image_base,
                            context.Rip,
                            entry,
                            context,
                            &mut handler_data,
                            &mut establisher_frame,
                            None,
                        )
                    };
                }
                if context.Rsp <= rsp {
                    break;
                }
            }
            count
        }
    }
}

/// Where the main thread's stack cannot be sampled.
#[cfg(not(any(unix, all(windows, target_arch = "x86_64"))))]
pub struct MainThread;

#[cfg(not(any(unix, all(windows, target_arch = "x86_64"))))]
impl MainThread {
    pub fn current() -> Result<Self, String> {
        Err("stack sampling is not supported on this platform".to_owned())
    }

    pub fn sample(&self) -> Result<Vec<usize>, String> {
        Err("stack sampling is not supported on this platform".to_owned())
    }
}
