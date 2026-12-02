//! The main thread's stack, sampled from the watchdog thread while the main thread is stalled.
//! Nothing the sample does while the main thread is stopped takes a lock or allocates, since the
//! stopped thread may hold any lock; the stack is unwound and symbolized afterwards, on the
//! watchdog thread.
//!
//! - Unix: the watchdog signals the main thread, whose handler stores the interrupted program
//!   counter into a static buffer and, on macOS, which keeps frame pointers, follows the
//!   frame-pointer chain with plain loads inside its own stack. Linux builds keep no frame
//!   pointers, so a chain there could hold stack data, and the sample is the program counter.
//! - Windows x86_64: the watchdog suspends the main thread, copies its registers and the used part
//!   of its stack, resumes it, and unwinds the copy with the unwind tables.

use std::fmt::Write;

/// The deepest stack a sample keeps.
const MAX_FRAMES: usize = 128;

/// The stack, one line per frame, innermost first. Each frame shows its function, or its module
/// and offset when the binary has no symbol for it; `with_location` adds the file and line.
pub fn symbolicate(ips: &[usize], with_location: bool) -> String {
    let mut out = String::new();
    for (index, &ip) in ips.iter().enumerate() {
        let mut resolved = false;
        backtrace::resolve(ip as *mut std::ffi::c_void, |symbol| {
            let Some(name) = symbol.name() else {
                return;
            };
            resolved = true;
            let _ = write!(out, "{index:>3}: {name}");
            if with_location {
                if let (Some(file), Some(line)) = (symbol.filename(), symbol.lineno()) {
                    let _ = write!(out, " at {}:{line}", file.display());
                }
            }
            out.push('\n');
        });
        if !resolved {
            let _ = match module_of(ip) {
                Some((module, base)) => writeln!(out, "{index:>3}: {module}+{:#x}", ip - base),
                None => writeln!(out, "{index:>3}: {ip:#x}"),
            };
        }
    }
    out
}

/// The file name of the module holding `ip`, and the module's load address.
#[cfg(unix)]
fn module_of(ip: usize) -> Option<(String, usize)> {
    // SAFETY: a zeroed `Dl_info` is a valid output buffer.
    let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
    // SAFETY: `dladdr` only reads the loader's tables; this runs on the watchdog thread.
    if unsafe { libc::dladdr(ip as *const libc::c_void, &mut info) } == 0
        || info.dli_fname.is_null()
    {
        return None;
    }
    // SAFETY: `dli_fname` is a NUL-terminated path owned by the loader.
    let path = unsafe { std::ffi::CStr::from_ptr(info.dli_fname) }.to_string_lossy();
    let name = std::path::Path::new(path.as_ref())
        .file_name()?
        .to_string_lossy()
        .into_owned();
    Some((name, info.dli_fbase as usize))
}

#[cfg(windows)]
fn module_of(ip: usize) -> Option<(String, usize)> {
    use windows::Win32::{
        Foundation::HMODULE,
        System::{Diagnostics::Debug::RtlPcToFileHeader, LibraryLoader::GetModuleFileNameW},
    };
    let mut base = std::ptr::null_mut();
    // SAFETY: looks `ip` up in the loaded modules; this runs on the watchdog thread.
    unsafe { RtlPcToFileHeader(ip as *const std::ffi::c_void, &mut base) };
    if base.is_null() {
        return None;
    }
    let mut path = [0u16; 1024];
    // SAFETY: `base` is a loaded module's handle and `path` a live buffer.
    let len = unsafe { GetModuleFileNameW(HMODULE(base), &mut path) } as usize;
    let path = String::from_utf16_lossy(&path[..len.min(path.len())]);
    let name = path.rsplit(['\\', '/']).next()?.to_owned();
    Some((name, base as usize))
}

#[cfg(not(any(unix, windows)))]
fn module_of(_ip: usize) -> Option<(String, usize)> {
    None
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub use unix::MainThread;

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod unix {
    use std::{
        sync::atomic::{AtomicU8, AtomicUsize, Ordering},
        time::Duration,
    };

    use bevy::platform::time::Instant;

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
    /// The main thread's stack's highest address; the handler reads nothing at or above it.
    static STACK_HIGH: AtomicUsize = AtomicUsize::new(0);

    pub struct MainThread(libc::pthread_t);

    // SAFETY: a `pthread_t` is an identifier; the watchdog only passes it to `pthread_kill`.
    unsafe impl Send for MainThread {}

    type Handler = extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut libc::c_void);

    fn handler() -> libc::sighandler_t {
        on_signal as Handler as libc::sighandler_t
    }

    impl MainThread {
        /// The calling thread, with the sampling handler installed.
        pub fn current() -> Result<Self, String> {
            // SAFETY: always safe to call.
            let thread = unsafe { libc::pthread_self() };
            STACK_HIGH.store(stack_high(thread)?, Ordering::Relaxed);
            // SAFETY: a zeroed `sigaction` is a valid output buffer.
            let mut existing: libc::sigaction = unsafe { std::mem::zeroed() };
            // SAFETY: only reads the installed action into a live local.
            unsafe { libc::sigaction(SIGNAL, std::ptr::null(), &mut existing) };
            if existing.sa_sigaction != libc::SIG_DFL && existing.sa_sigaction != handler() {
                return Err("another handler holds the sampling signal".to_owned());
            }
            // SAFETY: a zeroed `sigaction` is a valid empty action, filled in before use.
            let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
            action.sa_sigaction = handler();
            action.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
            // SAFETY: the pointers are to live locals; the handler only loads and stores.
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
            Ok(Self(thread))
        }

        /// The main thread's program counter, then, on macOS, the return addresses of its
        /// frame-pointer chain.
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

    #[cfg(target_os = "macos")]
    fn stack_high(thread: libc::pthread_t) -> Result<usize, String> {
        // SAFETY: `thread` is the calling thread.
        Ok(unsafe { libc::pthread_get_stackaddr_np(thread) } as usize)
    }

    #[cfg(target_os = "linux")]
    fn stack_high(thread: libc::pthread_t) -> Result<usize, String> {
        // SAFETY: the attribute is initialized by `pthread_getattr_np` and destroyed after use.
        unsafe {
            let mut attr: libc::pthread_attr_t = std::mem::zeroed();
            if libc::pthread_getattr_np(thread, &mut attr) != 0 {
                return Err("the main thread's stack could not be read".to_owned());
            }
            let mut low = std::ptr::null_mut();
            let mut size = 0;
            let read = libc::pthread_attr_getstack(&attr, &mut low, &mut size);
            libc::pthread_attr_destroy(&mut attr);
            if read != 0 {
                return Err("the main thread's stack could not be read".to_owned());
            }
            Ok(low as usize + size)
        }
    }

    /// The interrupted program counter, frame pointer and stack pointer.
    ///
    /// # Safety
    /// `context` is the `ucontext_t` the kernel passed to the handler.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    unsafe fn registers(context: *const libc::ucontext_t) -> (usize, usize, usize) {
        // SAFETY: as the caller guarantees.
        let state = unsafe { &(*(*context).uc_mcontext).__ss };
        (
            state.__pc as usize,
            state.__fp as usize,
            state.__sp as usize,
        )
    }

    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    unsafe fn registers(context: *const libc::ucontext_t) -> (usize, usize, usize) {
        // SAFETY: as the caller guarantees.
        let state = unsafe { &(*(*context).uc_mcontext).__ss };
        (
            state.__rip as usize,
            state.__rbp as usize,
            state.__rsp as usize,
        )
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    unsafe fn registers(context: *const libc::ucontext_t) -> (usize, usize, usize) {
        // SAFETY: as the caller guarantees.
        let registers = unsafe { &(*context).uc_mcontext.gregs };
        (
            registers[libc::REG_RIP as usize] as usize,
            registers[libc::REG_RBP as usize] as usize,
            registers[libc::REG_RSP as usize] as usize,
        )
    }

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    unsafe fn registers(context: *const libc::ucontext_t) -> (usize, usize, usize) {
        // SAFETY: as the caller guarantees.
        let state = unsafe { &(*context).uc_mcontext };
        (
            state.pc as usize,
            state.regs[29] as usize,
            state.sp as usize,
        )
    }

    /// Strips the pointer authentication bits that arm64 macOS may sign return addresses with.
    fn code_address(address: usize) -> usize {
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            address & ((1 << 47) - 1)
        } else {
            address
        }
    }

    /// Stores the interrupted program counter into [`FRAMES`], then, on macOS, follows the
    /// interrupted thread's frame-pointer chain. Each record is two
    /// words, the caller's frame pointer then the return address; a record is read only when it
    /// lies between the interrupted stack pointer and [`STACK_HIGH`], and each must be above the
    /// one before, so the walk reads only this thread's live stack and always ends.
    extern "C" fn on_signal(_: libc::c_int, _: *mut libc::siginfo_t, context: *mut libc::c_void) {
        if PHASE.load(Ordering::Acquire) != REQUESTED {
            return;
        }
        // SAFETY: the kernel passes the interrupted `ucontext_t` to an SA_SIGINFO handler.
        let (pc, mut fp, sp) = unsafe { registers(context as *const libc::ucontext_t) };
        let high = STACK_HIGH.load(Ordering::Relaxed);
        let word = size_of::<usize>();
        FRAMES[0].store(pc, Ordering::Relaxed);
        let mut count = 1;
        while cfg!(target_os = "macos")
            && count < MAX_FRAMES
            && fp >= sp
            && fp % word == 0
            && fp.checked_add(2 * word).is_some_and(|end| end <= high)
        {
            // SAFETY: `[fp, fp + 2 words)` lies inside this thread's live stack, checked above.
            let (caller_fp, return_address) =
                unsafe { (*(fp as *const usize), *((fp + word) as *const usize)) };
            if return_address == 0 {
                break;
            }
            FRAMES[count].store(code_address(return_address), Ordering::Relaxed);
            count += 1;
            if caller_fp <= fp {
                break;
            }
            fp = caller_fp;
        }
        FRAME_COUNT.store(count, Ordering::Relaxed);
        PHASE.store(ANSWERED, Ordering::Release);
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
        /// The thread's stack, `[low, high)`.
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

        /// The main thread's return addresses, innermost first. While the thread is suspended
        /// this only reads its registers and copies `[Rsp, high)` into a buffer allocated before.
        pub fn sample(&self) -> Result<Vec<usize>, String> {
            let (low, high) = self.stack;
            let mut copy: Vec<u8> = Vec::with_capacity((high - low) as usize);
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
            // SAFETY: the handle has THREAD_GET_CONTEXT; the context is aligned.
            let got_context = unsafe { GetThreadContext(self.handle, &mut context.0) }.as_bool();
            let context_error = std::io::Error::last_os_error();
            let rsp = context.0.Rsp;
            let copied = got_context && rsp >= low && rsp < high;
            if copied {
                let len = (high - rsp) as usize;
                // SAFETY: `[rsp, high)` is the suspended thread's used stack, which stays mapped
                // and still; `copy` has room for the whole stack.
                unsafe {
                    std::ptr::copy_nonoverlapping(rsp as *const u8, copy.as_mut_ptr(), len);
                    copy.set_len(len);
                }
            }
            // SAFETY: resumes the suspension above.
            unsafe { ResumeThread(self.handle) };
            if !got_context {
                return Err(format!(
                    "the main thread's context could not be read: {context_error}"
                ));
            }
            if !copied {
                return Err("the main thread's stack pointer is outside its stack".to_owned());
            }
            Ok(unwind(&mut context.0, (rsp, high), &copy))
        }
    }

    /// Unwinds `context` against `copy`, the stack that was at `original`: every register that
    /// points into the original stack is moved into the copy before each step, so the unwinder
    /// reads only the copy. The walk ends when a step does not move up the copied stack.
    fn unwind(context: &mut CONTEXT, original: (u64, u64), copy: &[u8]) -> Vec<usize> {
        let (original_low, original_high) = original;
        let copy_low = copy.as_ptr() as u64;
        let copy_high = copy_low + copy.len() as u64;
        let relocate = |value: &mut u64| {
            if (original_low..original_high).contains(value) {
                *value = *value - original_low + copy_low;
            }
        };
        let mut frames = Vec::new();
        while frames.len() < MAX_FRAMES && context.Rip != 0 {
            frames.push(context.Rip as usize);
            for register in [
                &mut context.Rsp,
                &mut context.Rbp,
                &mut context.Rbx,
                &mut context.Rsi,
                &mut context.Rdi,
                &mut context.R12,
                &mut context.R13,
                &mut context.R14,
                &mut context.R15,
            ] {
                relocate(register);
            }
            let rsp = context.Rsp;
            if rsp < copy_low || rsp + 8 > copy_high {
                break;
            }
            let mut image_base = 0u64;
            // SAFETY: a lookup in the loaded modules' unwind tables; the main thread is running.
            let entry = unsafe { RtlLookupFunctionEntry(context.Rip, &mut image_base, None) };
            if entry.is_null() {
                // a leaf function: the return address is on top of the stack
                let at = (rsp - copy_low) as usize;
                let mut word = [0u8; 8];
                word.copy_from_slice(&copy[at..at + 8]);
                context.Rip = u64::from_le_bytes(word);
                context.Rsp = rsp + 8;
            } else {
                let mut handler_data = std::ptr::null_mut();
                let mut establisher_frame = 0u64;
                // SAFETY: `entry` is the unwind entry for `context.Rip` in `image_base`, and the
                // registers it reads the stack through point into the copy.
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
            if context.Rsp <= rsp || context.Rsp > copy_high {
                break;
            }
        }
        frames
    }
}

/// Where the main thread's stack cannot be sampled.
#[cfg(not(any(
    target_os = "macos",
    all(target_os = "linux", target_env = "gnu"),
    all(windows, target_arch = "x86_64")
)))]
pub struct MainThread;

#[cfg(not(any(
    target_os = "macos",
    all(target_os = "linux", target_env = "gnu"),
    all(windows, target_arch = "x86_64")
)))]
impl MainThread {
    pub fn current() -> Result<Self, String> {
        Err("stack sampling is not supported on this platform".to_owned())
    }

    pub fn sample(&self) -> Result<Vec<usize>, String> {
        Err("stack sampling is not supported on this platform".to_owned())
    }
}
