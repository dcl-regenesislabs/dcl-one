//! Write confinement for generator child processes, such as the imposter
//! baker (ADR `2026-11-24-node-volume-layout`, "Local work").
//!
//! [`GeneratorWorkVolume::verify`] refuses unless `/proc/self/mountinfo` and
//! `statx` show the trusted work root on its own block-backed ext4 or xfs
//! filesystem, distinct by mount and by device from every protected upload or
//! cache directory, which must itself be on a block-backed ext4 or xfs
//! filesystem or an NFS share (such as S3 Files). A different device number alone is not enough: overlay,
//! tmpfs and btrfs subvolumes report their own device while sharing capacity,
//! and a bind mount reports the device it aliases. The check proves separation
//! as the kernel sees it; that the work filesystem is a fixed-size volume of
//! its own (for example its own EBS claim) stays a deployment prerequisite this
//! module cannot observe.
//!
//! [`GeneratorWorkVolume::create_job`] makes a fresh job directory and, in the
//! parent, a Landlock ruleset that needs ABI 3 or later, so truncation and
//! cross-directory links and renames are handled.
//! [`GeneratorJob::spawn`] runs the command with stdin from `/dev/null`,
//! stdout and stderr discarded or piped, its working directory, `HOME`,
//! `TMPDIR` and XDG directories inside the job directory, an environment of
//! only the variables the caller set and those [`inherited`] names (so no
//! database URL or other secret of the node reaches it) and, in the child
//! before exec, raw syscalls only: `no_new_privs`, `landlock_restrict_self`
//! and `close_range` marking every other descriptor close-on-exec. The child
//! and its descendants may read and execute anywhere and open `/dev/null` and,
//! on request, GPU character devices; they may create, write, truncate,
//! remove, rename and link files only beneath the job directory. That is
//! write confinement only: what they may read is not limited.
//!
//! Landlock checks access when a file is opened, so a descriptor the child
//! already holds keeps its rights: spawn passes it no file other than
//! `/dev/null` or a pipe. Landlock does not cover metadata changes (mode,
//! owner, timestamps, extended attributes), so file ownership and permissions
//! still guard those. Device ioctls, memory, network and the size of the job
//! directory are not limited here; the bounded work volume limits the disk a
//! child can fill. The caller lists every upload and cache directory the work
//! volume must stay apart from, and removes the job directory when done.
//! Other platforms, and Linux without the required Landlock support, return an
//! error instead of running the command unconfined.

use std::io;
use std::path::{Path, PathBuf};

pub use imp::{GeneratorJob, GeneratorWorkVolume};

/// Variables of the node's environment a confined generator keeps; every
/// other one is removed. The search path, locale and time zone, the display
/// and GPU driver selection, the CA bundle and proxies for its downloads, and
/// Rust logging.
const INHERITED: &[&str] = &[
    "PATH",
    "LANG",
    "LANGUAGE",
    "TZ",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "WAYLAND_SOCKET",
    "XAUTHORITY",
    // the Vulkan loader finds its drivers and layers through these
    "XDG_DATA_DIRS",
    "XDG_CONFIG_DIRS",
    "LD_LIBRARY_PATH",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NIX_SSL_CERT_FILE",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "RUST_LOG",
    "RUST_BACKTRACE",
];

/// Prefixes of the locale and graphics-stack variables a confined generator
/// keeps.
const INHERITED_PREFIXES: &[&str] = &[
    "LC_",
    "VK_",
    "WGPU_",
    "MESA_",
    "LIBGL_",
    "__GLX_",
    "__GL_",
    "__EGL_",
    "__NV_",
    "NVIDIA_",
    "EGL_",
    "GBM_",
    "DRI_",
    "FONTCONFIG_",
    // the imposter renderer's tuning
    "BOIMP_",
];

/// Whether a confined generator keeps the node's variable `name`.
pub fn inherited(name: &str) -> bool {
    INHERITED.contains(&name) || INHERITED_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// Variables an unconfined generator keeps beside the [`inherited`] ones: it
/// runs in the node's home and temporary directories, which a confined job
/// replaces with its own.
const UNCONFINED_INHERITED: &[&str] = &["HOME", "TMPDIR", "XDG_RUNTIME_DIR", "USER", "LOGNAME"];

/// Whether an unconfined generator keeps the node's variable `name`.
pub fn unconfined_inherited(name: &str) -> bool {
    inherited(name) || UNCONFINED_INHERITED.contains(&name)
}

/// Replaces `cmd`'s environment with the node's [`unconfined_inherited`]
/// variables and the ones the caller set or removed on `cmd`, so a generator
/// run without confinement never gets the node's secrets either.
pub fn unconfined_env(cmd: &mut tokio::process::Command) {
    replace_env(cmd, std::env::vars_os(), unconfined_inherited);
}

/// Replaces `cmd`'s environment with the node's [`inherited`] variables and
/// the ones the caller set or removed on `cmd`.
#[cfg_attr(
    not(target_os = "linux"),
    allow(dead_code, reason = "used by the Linux spawn")
)]
fn confine_env(cmd: &mut tokio::process::Command) {
    replace_env(cmd, std::env::vars_os(), inherited);
}

/// Clears `cmd`'s environment, then sets the `parent` variables `keep` names
/// and, over them, the ones the caller set or removed on `cmd`.
fn replace_env(
    cmd: &mut tokio::process::Command,
    parent: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
    keep: fn(&str) -> bool,
) {
    let explicit: Vec<_> = cmd
        .as_std()
        .get_envs()
        .map(|(k, v)| (k.to_owned(), v.map(std::ffi::OsStr::to_owned)))
        .collect();
    cmd.env_clear();
    for (name, value) in parent {
        if name.to_str().is_some_and(keep) {
            cmd.env(name, value);
        }
    }
    for (name, value) in explicit {
        match value {
            Some(value) => cmd.env(name, value),
            None => cmd.env_remove(name),
        };
    }
}

#[derive(Debug, thiserror::Error)]
pub enum GeneratorWorkError {
    #[error("generator write confinement is unavailable: {0}")]
    Unsupported(String),
    #[error("cannot verify the filesystem of {}: {reason}", path.display())]
    Unverified { path: PathBuf, reason: String },
    #[error("{} and {} share a filesystem", work.display(), protected.display())]
    SharedFilesystem { work: PathBuf, protected: PathBuf },
    #[error("invalid generator job name {0:?}")]
    InvalidJobName(String),
    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: io::Error,
    },
}

/// Whether the child may open GPU character devices for reading and writing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuAccess {
    None,
    /// The character devices directly under `/dev/dri` and the `/dev/nvidia*`
    /// character devices present when the job is created.
    CharDevices,
}

/// Where the child's stdout and stderr go. Stdin is always `/dev/null`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildOutput {
    Discard,
    Capture,
}

/// Opens the work volume of a caller that opted into confinement, so a node
/// that cannot confine its generator refuses to start instead of failing its
/// first job. `work_root` must exist and pass [`GeneratorWorkVolume::verify`]
/// against `protected`, and a probe job, removed again, proves the Landlock
/// ruleset can be built. A protected directory not created yet is checked at
/// its nearest existing ancestor, the filesystem it would be created on.
pub fn open_confined(
    work_root: &Path,
    protected: &[PathBuf],
    gpu: GpuAccess,
) -> Result<GeneratorWorkVolume, GeneratorWorkError> {
    let existing = protected
        .iter()
        .map(|path| nearest_existing(path))
        .collect::<Result<Vec<_>, _>>()?;
    let refs: Vec<&Path> = existing.iter().map(PathBuf::as_path).collect();
    let volume = GeneratorWorkVolume::verify(work_root, &refs)?;
    let probe = volume.create_job(&format!("probe-{}", uuid::Uuid::new_v4().simple()), gpu)?;
    let _ = std::fs::remove_dir_all(probe.path());
    Ok(volume)
}

/// Waits for a generator while draining its pipes, retaining only a bounded
/// tail per stream. Cancelling the wait kills the generator's process group.
/// The child must have been spawned in a new process group with kill_on_drop.
pub async fn wait_bounded(
    mut child: tokio::process::Child,
) -> std::io::Result<std::process::Output> {
    struct Group(Option<u32>);
    impl Drop for Group {
        fn drop(&mut self) {
            #[cfg(unix)]
            if let Some(pid) = self.0.and_then(|p| i32::try_from(p).ok()) {
                // The child owns this group, and its id is never supplied by a request.
                #[allow(
                    unsafe_code,
                    reason = "kill the generator process group on cancellation"
                )]
                // SAFETY: kill takes only integers; the positive child id names its own process group.
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
            }
            #[cfg(not(unix))]
            let _ = self.0;
        }
    }
    async fn tail<R: tokio::io::AsyncRead + Unpin>(pipe: Option<R>) -> std::io::Result<Vec<u8>> {
        use tokio::io::AsyncReadExt;
        let Some(mut pipe) = pipe else {
            return Ok(Vec::new());
        };
        const LIMIT: usize = 64 * 1024;
        let mut result = Vec::new();
        let mut chunk = [0; 8192];
        loop {
            let n = pipe.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            let drop = (result.len() + n).saturating_sub(LIMIT);
            result.drain(..drop);
            result.extend_from_slice(&chunk[..n]);
        }
        Ok(result)
    }
    let _group = Group(child.id());
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (status, stdout, stderr) = tokio::try_join!(child.wait(), tail(stdout), tail(stderr))?;
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

fn nearest_existing(path: &Path) -> Result<PathBuf, GeneratorWorkError> {
    path.ancestors()
        .map(|p| {
            if p.as_os_str().is_empty() {
                Path::new(".")
            } else {
                p
            }
        })
        .find(|p| p.exists())
        .map(Path::to_path_buf)
        .ok_or_else(|| GeneratorWorkError::Unverified {
            path: path.to_path_buf(),
            reason: "neither the directory nor any ancestor exists".into(),
        })
}

#[cfg(target_os = "linux")]
fn io_error(context: impl Into<String>) -> impl FnOnce(io::Error) -> GeneratorWorkError {
    move |source| GeneratorWorkError::Io {
        context: context.into(),
        source,
    }
}

/// A job directory name: one path component the parent chooses.
#[cfg(target_os = "linux")]
fn valid_job_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

#[cfg(target_os = "linux")]
mod imp {
    use std::ffi::c_long;
    use std::fs::{self, DirBuilder, File, OpenOptions};
    use std::io;
    use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
    use std::os::unix::fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt};
    use std::path::{Path, PathBuf};
    use std::process::Stdio;

    use tokio::process::{Child, Command};

    use super::{ChildOutput, GeneratorWorkError, GpuAccess, io_error, valid_job_name};

    // Landlock filesystem access rights, from the kernel's
    // `include/uapi/linux/landlock.h`.
    const FS_EXECUTE: u64 = 1 << 0;
    const FS_WRITE_FILE: u64 = 1 << 1;
    const FS_READ_FILE: u64 = 1 << 2;
    const FS_READ_DIR: u64 = 1 << 3;
    const FS_MAKE_CHAR: u64 = 1 << 6;
    const FS_MAKE_BLOCK: u64 = 1 << 11;
    const FS_TRUNCATE: u64 = 1 << 14;
    /// Every right of ABI 3, from `EXECUTE` through `REFER` (ABI 2) and
    /// `TRUNCATE` (ABI 3). Device ioctls (ABI 5) stay unhandled.
    const HANDLED: u64 = (FS_TRUNCATE << 1) - 1;
    const REQUIRED_ABI: c_long = 3;
    const READ_ONLY: u64 = FS_EXECUTE | FS_READ_FILE | FS_READ_DIR;
    const JOB_RIGHTS: u64 = HANDLED & !(FS_MAKE_CHAR | FS_MAKE_BLOCK);
    const NULL_DEVICE_RIGHTS: u64 = FS_READ_FILE | FS_WRITE_FILE | FS_TRUNCATE;
    const GPU_RIGHTS: u64 = FS_READ_FILE | FS_WRITE_FILE;
    const CREATE_RULESET_VERSION: u32 = 1;
    const RULE_PATH_BENEATH: u32 = 1;

    #[repr(C)]
    struct RulesetAttr {
        handled_access_fs: u64,
    }

    #[repr(C, packed)]
    struct PathBeneathAttr {
        allowed_access: u64,
        parent_fd: i32,
    }

    /// Filesystems that live on one block device, so a different device
    /// number means different backing capacity.
    const BLOCK_BACKED: &[&str] = &["ext4", "xfs"];
    const NETWORK_SHARES: &[&str] = &["nfs", "nfs4"];

    /// A trusted work root verified to be its own filesystem.
    #[derive(Debug)]
    pub struct GeneratorWorkVolume {
        root: PathBuf,
        mount_id: u64,
    }

    /// A fresh job directory and the Landlock ruleset confining writes to it.
    #[derive(Debug)]
    pub struct GeneratorJob {
        dir: PathBuf,
        ruleset: OwnedFd,
    }

    impl GeneratorWorkVolume {
        /// Verifies that `work_root` is on a block-backed ext4 or xfs
        /// filesystem apart from every directory in `protected`, each on a
        /// block-backed ext4 or xfs filesystem or an NFS share.
        pub fn verify(work_root: &Path, protected: &[&Path]) -> Result<Self, GeneratorWorkError> {
            if protected.is_empty() {
                return Err(GeneratorWorkError::Unverified {
                    path: work_root.to_path_buf(),
                    reason: "no protected upload or cache directory was given".into(),
                });
            }
            let mountinfo = fs::read_to_string("/proc/self/mountinfo")
                .map_err(io_error("reading /proc/self/mountinfo"))?;
            let mounts =
                parse_mountinfo(&mountinfo).map_err(|reason| GeneratorWorkError::Unverified {
                    path: work_root.to_path_buf(),
                    reason,
                })?;
            let work = block_backed(observe(work_root, &mounts)?)?;
            for path in protected {
                separation(&work, &protected_kind(observe(path, &mounts)?)?)?;
            }
            Ok(Self {
                mount_id: work.mount.id,
                root: work.path,
            })
        }

        /// Creates `<work root>/<name>`, which must not exist yet, with `home`,
        /// `tmp` and `run` inside, and the ruleset for it.
        pub fn create_job(
            &self,
            name: &str,
            gpu: GpuAccess,
        ) -> Result<GeneratorJob, GeneratorWorkError> {
            self.create_job_with(name, gpu, landlock_abi())
        }

        fn create_job_with(
            &self,
            name: &str,
            gpu: GpuAccess,
            abi: io::Result<c_long>,
        ) -> Result<GeneratorJob, GeneratorWorkError> {
            if !valid_job_name(name) {
                return Err(GeneratorWorkError::InvalidJobName(name.to_owned()));
            }
            require_abi(abi)?;
            let dir = self.root.join(name);
            DirBuilder::new()
                .mode(0o700)
                .create(&dir)
                .map_err(io_error(format!("creating {}", dir.display())))?;
            let job = self.prepare_job(&dir, gpu).map(|ruleset| GeneratorJob {
                dir: dir.clone(),
                ruleset,
            });
            if job.is_err() {
                let _ = fs::remove_dir_all(&dir);
            }
            job
        }

        /// Prepares a fresh directory whose ownership lock the caller holds
        /// through child execution, publication and removal. The caller must
        /// prevent renames or replacement while this handle exists.
        pub fn prepare_claimed_job(
            &self,
            dir: &Path,
            gpu: GpuAccess,
        ) -> Result<GeneratorJob, GeneratorWorkError> {
            require_abi(landlock_abi())?;
            let canonical = fs::canonicalize(dir).map_err(io_error("resolving claimed job"))?;
            if canonical != dir || canonical == self.root || !canonical.starts_with(&self.root) {
                return Err(GeneratorWorkError::Unverified {
                    path: dir.to_path_buf(),
                    reason: "the claimed job must be a canonical child of the verified root".into(),
                });
            }
            let ruleset = self.prepare_job(dir, gpu)?;
            Ok(GeneratorJob {
                dir: canonical,
                ruleset,
            })
        }

        fn prepare_job(&self, dir: &Path, gpu: GpuAccess) -> Result<OwnedFd, GeneratorWorkError> {
            let dir_fd = open_path(dir, libc::O_DIRECTORY | libc::O_NOFOLLOW)?;
            let (mount_id, _) = mount_identity(dir, dir_fd.as_fd())?;
            if mount_id != self.mount_id {
                return Err(GeneratorWorkError::Unverified {
                    path: dir.to_path_buf(),
                    reason: "the job directory is not on the verified work mount".into(),
                });
            }
            for sub in ["home", "tmp", "run"] {
                let path = dir.join(sub);
                DirBuilder::new()
                    .mode(0o700)
                    .create(&path)
                    .map_err(io_error(format!("creating {}", path.display())))?;
            }
            build_ruleset(dir_fd.as_fd(), gpu)
        }

        #[cfg(test)]
        fn unverified_for_tests(root: &Path) -> Self {
            let root = fs::canonicalize(root).expect("test root");
            let fd = open_path(&root, libc::O_DIRECTORY).expect("test root");
            let (mount_id, _) = mount_identity(&root, fd.as_fd()).expect("test root");
            Self { root, mount_id }
        }
    }

    impl GeneratorJob {
        pub fn path(&self) -> &Path {
            &self.dir
        }

        /// Spawns `cmd` confined to the job directory. The working directory,
        /// stdio, `HOME`, `TMPDIR` and XDG variables set on `cmd` are replaced,
        /// and of the node's environment only the [`inherited`](super::inherited)
        /// variables are passed.
        pub fn spawn(
            &self,
            mut cmd: Command,
            output: ChildOutput,
        ) -> Result<Child, GeneratorWorkError> {
            let ruleset = self
                .ruleset
                .try_clone()
                .map_err(io_error("duplicating the Landlock ruleset"))?;
            let home = self.dir.join("home");
            let out = || match output {
                ChildOutput::Discard => Stdio::null(),
                ChildOutput::Capture => Stdio::piped(),
            };
            super::confine_env(&mut cmd);
            cmd.current_dir(&self.dir)
                .env("HOME", &home)
                .env("TMPDIR", self.dir.join("tmp"))
                .env("XDG_RUNTIME_DIR", self.dir.join("run"))
                .env("XDG_CACHE_HOME", home.join(".cache"))
                .env("XDG_CONFIG_HOME", home.join(".config"))
                .env("XDG_DATA_HOME", home.join(".local/share"))
                .env("XDG_STATE_HOME", home.join(".local/state"))
                .stdin(Stdio::null())
                .stdout(out())
                .stderr(out());
            #[allow(
                unsafe_code,
                reason = "pre_exec runs the confinement in the forked child"
            )]
            // SAFETY: the closure only issues raw syscalls on a descriptor it
            // owns and allocates nothing, so it is async-signal-safe.
            unsafe {
                cmd.pre_exec(move || confine_child(ruleset.as_raw_fd()));
            }
            cmd.spawn()
                .map_err(io_error("spawning the confined generator"))
        }
    }

    /// Runs in the forked child: no allocation, locks or panics.
    fn confine_child(ruleset: RawFd) -> io::Result<()> {
        #[allow(unsafe_code, reason = "raw syscalls between fork and exec")]
        // SAFETY: plain syscalls with integer arguments.
        unsafe {
            if libc::syscall(libc::SYS_prctl, libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                || libc::syscall(libc::SYS_landlock_restrict_self, ruleset, 0) != 0
                || libc::syscall(
                    libc::SYS_close_range,
                    3,
                    u32::MAX,
                    libc::CLOSE_RANGE_CLOEXEC,
                ) != 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }

    fn landlock_abi() -> io::Result<c_long> {
        #[allow(unsafe_code, reason = "Landlock has no libc wrapper")]
        // SAFETY: the version query takes no attribute pointer.
        let abi = unsafe {
            libc::syscall(
                libc::SYS_landlock_create_ruleset,
                std::ptr::null::<RulesetAttr>(),
                0usize,
                CREATE_RULESET_VERSION,
            )
        };
        if abi < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(abi)
        }
    }

    fn require_abi(abi: io::Result<c_long>) -> Result<(), GeneratorWorkError> {
        match abi {
            Ok(abi) if abi >= REQUIRED_ABI => Ok(()),
            Ok(abi) => Err(GeneratorWorkError::Unsupported(format!(
                "Landlock ABI {abi} lacks truncation control; ABI {REQUIRED_ABI} is required"
            ))),
            Err(err) => Err(GeneratorWorkError::Unsupported(format!(
                "Landlock is unavailable: {err}"
            ))),
        }
    }

    fn build_ruleset(
        job_dir: BorrowedFd<'_>,
        gpu: GpuAccess,
    ) -> Result<OwnedFd, GeneratorWorkError> {
        let attr = RulesetAttr {
            handled_access_fs: HANDLED,
        };
        #[allow(unsafe_code, reason = "Landlock has no libc wrapper")]
        // SAFETY: `attr` outlives the call and its size is passed with it.
        let fd = unsafe {
            libc::syscall(
                libc::SYS_landlock_create_ruleset,
                &raw const attr,
                size_of::<RulesetAttr>(),
                0u32,
            )
        };
        let fd = RawFd::try_from(fd)
            .ok()
            .filter(|fd| *fd >= 0)
            .ok_or_else(|| {
                GeneratorWorkError::Unsupported(format!(
                    "creating a Landlock ruleset: {}",
                    io::Error::last_os_error()
                ))
            })?;
        #[allow(unsafe_code, reason = "taking ownership of the new ruleset descriptor")]
        // SAFETY: the kernel returned a fresh descriptor nothing else owns.
        let ruleset = unsafe { OwnedFd::from_raw_fd(fd) };

        let root = open_path(Path::new("/"), libc::O_DIRECTORY)?;
        add_rule(&ruleset, root.as_fd(), READ_ONLY)?;
        add_rule(&ruleset, job_dir, JOB_RIGHTS)?;
        let null = char_device(Path::new("/dev/null"))?.ok_or_else(|| {
            GeneratorWorkError::Unsupported("/dev/null is not a character device".into())
        })?;
        add_rule(&ruleset, null.as_fd(), NULL_DEVICE_RIGHTS)?;
        if gpu == GpuAccess::CharDevices {
            for device in gpu_devices()? {
                add_rule(&ruleset, device.as_fd(), GPU_RIGHTS)?;
            }
        }
        Ok(ruleset)
    }

    fn add_rule(
        ruleset: &OwnedFd,
        parent: BorrowedFd<'_>,
        access: u64,
    ) -> Result<(), GeneratorWorkError> {
        let attr = PathBeneathAttr {
            allowed_access: access,
            parent_fd: parent.as_raw_fd(),
        };
        #[allow(unsafe_code, reason = "Landlock has no libc wrapper")]
        // SAFETY: `attr` outlives the call and both descriptors are open.
        let rc = unsafe {
            libc::syscall(
                libc::SYS_landlock_add_rule,
                ruleset.as_raw_fd(),
                RULE_PATH_BENEATH,
                &raw const attr,
                0u32,
            )
        };
        if rc != 0 {
            return Err(GeneratorWorkError::Unsupported(format!(
                "adding a Landlock rule: {}",
                io::Error::last_os_error()
            )));
        }
        Ok(())
    }

    /// An `O_PATH` descriptor, so opening grants no access by itself.
    fn open_path(path: &Path, flags: libc::c_int) -> Result<OwnedFd, GeneratorWorkError> {
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | flags)
            .open(path)
            .map(OwnedFd::from)
            .map_err(io_error(format!("opening {}", path.display())))
    }

    /// `path` opened without following a final symlink, when it is a
    /// character device. Block devices and everything else yield `None`.
    fn char_device(path: &Path) -> Result<Option<OwnedFd>, GeneratorWorkError> {
        let fd = open_path(path, libc::O_NOFOLLOW)?;
        let is_char = File::from(
            fd.try_clone()
                .map_err(io_error("duplicating a descriptor"))?,
        )
        .metadata()
        .map_err(io_error(format!("inspecting {}", path.display())))?
        .file_type()
        .is_char_device();
        Ok(is_char.then_some(fd))
    }

    fn gpu_devices() -> Result<Vec<OwnedFd>, GeneratorWorkError> {
        let mut candidates = Vec::new();
        for (dir, prefix) in [("/dev/dri", ""), ("/dev", "nvidia")] {
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                if entry.file_name().to_string_lossy().starts_with(prefix) {
                    candidates.push(entry.path());
                }
            }
        }
        let mut devices = Vec::new();
        for path in candidates {
            if let Some(fd) = char_device(&path)? {
                devices.push(fd);
            }
        }
        Ok(devices)
    }

    /// The mount ID and device of an open file, from `statx`.
    fn mount_identity(
        path: &Path,
        fd: BorrowedFd<'_>,
    ) -> Result<(u64, (u32, u32)), GeneratorWorkError> {
        #[allow(unsafe_code, reason = "statx on a descriptor")]
        // SAFETY: an all-zero statx is a valid value of this plain C struct.
        let mut buf: libc::statx = unsafe { std::mem::zeroed() };
        #[allow(unsafe_code, reason = "statx on a descriptor")]
        // SAFETY: the empty path is NUL-terminated, the descriptor is open and
        // `buf` is writable for the call.
        let rc = unsafe {
            libc::statx(
                fd.as_raw_fd(),
                c"".as_ptr(),
                libc::AT_EMPTY_PATH,
                libc::STATX_MNT_ID,
                &raw mut buf,
            )
        };
        if rc != 0 {
            return Err(io_error(format!("statx {}", path.display()))(
                io::Error::last_os_error(),
            ));
        }
        if buf.stx_mask & libc::STATX_MNT_ID == 0 {
            return Err(GeneratorWorkError::Unverified {
                path: path.to_path_buf(),
                reason: "the kernel did not report a mount ID".into(),
            });
        }
        Ok((buf.stx_mnt_id, (buf.stx_dev_major, buf.stx_dev_minor)))
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct MountEntry {
        id: u64,
        dev: (u32, u32),
        mount_point: PathBuf,
        fstype: String,
        source: String,
    }

    #[derive(Debug)]
    struct Observed {
        path: PathBuf,
        mount: MountEntry,
    }

    /// The mount of a directory, found by its `statx` mount ID and checked
    /// against the device `statx` reports.
    fn observe(path: &Path, mounts: &[MountEntry]) -> Result<Observed, GeneratorWorkError> {
        let path =
            fs::canonicalize(path).map_err(io_error(format!("resolving {}", path.display())))?;
        let fd = open_path(&path, libc::O_DIRECTORY | libc::O_NOFOLLOW)?;
        let (mount_id, dev) = mount_identity(&path, fd.as_fd())?;
        match_mount(path, mount_id, dev, mounts)
    }

    fn match_mount(
        path: PathBuf,
        mount_id: u64,
        dev: (u32, u32),
        mounts: &[MountEntry],
    ) -> Result<Observed, GeneratorWorkError> {
        let unverified =
            |path: PathBuf, reason: String| GeneratorWorkError::Unverified { path, reason };
        let Some(mount) = mounts.iter().find(|m| m.id == mount_id) else {
            return Err(unverified(
                path,
                format!("mount {mount_id} is not in mountinfo"),
            ));
        };
        if mount.dev != dev {
            return Err(unverified(
                path,
                format!(
                    "mountinfo reports device {:?} but statx reports {dev:?}",
                    mount.dev
                ),
            ));
        }
        Ok(Observed {
            path,
            mount: mount.clone(),
        })
    }

    /// The work root's own filesystem must be a block-backed ext4 or xfs:
    /// overlay, tmpfs and btrfs subvolumes report a device of their own while
    /// sharing capacity, so only then do distinct devices prove separation.
    fn block_backed(work: Observed) -> Result<Observed, GeneratorWorkError> {
        let mount = &work.mount;
        if !BLOCK_BACKED.contains(&mount.fstype.as_str()) || !mount.source.starts_with("/dev/") {
            return Err(GeneratorWorkError::Unverified {
                reason: format!(
                    "{} is {} from {}, not a block-backed {}",
                    mount.mount_point.display(),
                    mount.fstype,
                    mount.source,
                    BLOCK_BACKED.join(" or ")
                ),
                path: work.path,
            });
        }
        Ok(work)
    }

    /// Filesystems a protected directory may be on: a block-backed ext4 or
    /// xfs, whose device the work root's differs from, or an NFS share, which
    /// the block-backed work root can never be. Overlay, tmpfs and btrfs
    /// report devices of their own while sharing capacity, so they prove
    /// nothing and are refused.
    fn protected_kind(protected: Observed) -> Result<Observed, GeneratorWorkError> {
        if NETWORK_SHARES.contains(&protected.mount.fstype.as_str()) {
            return Ok(protected);
        }
        block_backed(protected)
    }

    fn separation(work: &Observed, protected: &Observed) -> Result<(), GeneratorWorkError> {
        if work.mount.id == protected.mount.id || work.mount.dev == protected.mount.dev {
            return Err(GeneratorWorkError::SharedFilesystem {
                work: work.path.clone(),
                protected: protected.path.clone(),
            });
        }
        Ok(())
    }

    /// Parses `/proc/<pid>/mountinfo` (proc(5)); any malformed line fails.
    fn parse_mountinfo(text: &str) -> Result<Vec<MountEntry>, String> {
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                parse_mount_line(line).ok_or_else(|| format!("malformed mountinfo line {line:?}"))
            })
            .collect()
    }

    fn parse_mount_line(line: &str) -> Option<MountEntry> {
        let fields: Vec<&str> = line.split(' ').collect();
        let separator = fields.iter().position(|f| *f == "-")?;
        if separator < 6 || fields.len() < separator + 3 {
            return None;
        }
        let (major, minor) = fields[2].split_once(':')?;
        Some(MountEntry {
            id: fields[0].parse().ok()?,
            dev: (major.parse().ok()?, minor.parse().ok()?),
            mount_point: PathBuf::from(unescape(fields[4])?),
            fstype: fields[separator + 1].to_owned(),
            source: unescape(fields[separator + 2])?,
        })
    }

    /// Decodes the `\NNN` octal escapes the kernel writes for space, tab,
    /// newline and backslash.
    fn unescape(field: &str) -> Option<String> {
        let mut out = Vec::with_capacity(field.len());
        let mut bytes = field.bytes();
        while let Some(b) = bytes.next() {
            if b == b'\\' {
                let digits: Vec<u8> = bytes.by_ref().take(3).collect();
                if digits.len() != 3 {
                    return None;
                }
                let text = std::str::from_utf8(&digits).ok()?;
                out.push(u8::from_str_radix(text, 8).ok()?);
            } else {
                out.push(b);
            }
        }
        String::from_utf8(out).ok()
    }

    #[cfg(test)]
    mod tests {
        use std::os::fd::IntoRawFd;

        use super::*;

        struct Fixture {
            base: PathBuf,
        }

        impl Fixture {
            fn new() -> Self {
                let base = std::env::temp_dir()
                    .join(format!("generator-work-test-{}", uuid::Uuid::new_v4()));
                fs::create_dir_all(base.join("work/sibling")).expect("fixture");
                fs::create_dir_all(base.join("uploads")).expect("fixture");
                fs::write(base.join("uploads/part"), "upload bytes").expect("fixture");
                Self {
                    base: fs::canonicalize(base).expect("fixture"),
                }
            }

            fn work(&self) -> PathBuf {
                self.base.join("work")
            }

            fn uploads(&self) -> PathBuf {
                self.base.join("uploads")
            }

            fn job(&self) -> GeneratorJob {
                GeneratorWorkVolume::unverified_for_tests(&self.work())
                    .create_job("job-1", GpuAccess::CharDevices)
                    .expect("job")
            }
        }

        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.base);
            }
        }

        #[allow(clippy::print_stderr, reason = "records a skipped test")]
        fn skip(test: &str, why: &str) {
            eprintln!("SKIPPED {test}: {why}");
        }

        fn landlock_ready(test: &str) -> bool {
            match landlock_abi() {
                Ok(abi) if abi >= REQUIRED_ABI => true,
                other => {
                    // Nothing to test without the ABI; CI's runners may lack it.
                    skip(
                        test,
                        &format!("Landlock ABI {other:?} below {REQUIRED_ABI}"),
                    );
                    false
                }
            }
        }

        async fn run(job: &GeneratorJob, script: &str, args: &[&Path]) -> std::process::Output {
            let mut cmd = Command::new("sh");
            cmd.arg("-c").arg(script).arg("sh").args(args);
            job.spawn(cmd, ChildOutput::Capture)
                .expect("spawn")
                .wait_with_output()
                .await
                .expect("wait")
        }

        /// The script fails on a Landlock denial: `EACCES`, or `EXDEV` for a
        /// link or rename across the job directory boundary.
        async fn assert_denied(job: &GeneratorJob, script: &str, target: &Path) {
            let out = run(job, script, &[target]).await;
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success()
                    && (stderr.contains("Permission denied") || stderr.contains("cross-device")),
                "{script:?} on {}: {:?} {stderr}",
                target.display(),
                out.status
            );
        }

        #[tokio::test]
        async fn child_writes_inside_its_job_directory() {
            if !landlock_ready("child_writes_inside_its_job_directory") {
                return;
            }
            let fixture = Fixture::new();
            let job = fixture.job();
            let script = r#"set -e
                echo ok > out
                mkdir -p d/e
                mv out d/e/out
                ln -s d/e/out link
                cat link > copy
                ln copy hard
                rm hard
                printf abcdef > trunc
                truncate -s 2 trunc
                : > emptied
                touch "$TMPDIR/t" "$HOME/h" "$XDG_RUNTIME_DIR/r"
                mkdir -p "$XDG_CACHE_HOME/x"
                echo noise > /dev/null
                printf '%s|%s|%s' "$HOME" "$TMPDIR" "$XDG_CACHE_HOME" > env
                sh -c 'echo child > nested'
            "#;
            let out = run(&job, script, &[]).await;
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let dir = job.path();
            assert_eq!(
                fs::read_to_string(dir.join("d/e/out")).expect("out"),
                "ok\n"
            );
            assert_eq!(fs::read_to_string(dir.join("trunc")).expect("trunc"), "ab");
            assert_eq!(
                fs::read_to_string(dir.join("nested")).expect("nested"),
                "child\n"
            );
            assert!(dir.join("tmp/t").exists() && dir.join("home/h").exists());
            assert_eq!(
                fs::read_to_string(dir.join("env")).expect("env"),
                format!(
                    "{}|{}|{}",
                    dir.join("home").display(),
                    dir.join("tmp").display(),
                    dir.join("home/.cache").display()
                )
            );
        }

        #[tokio::test]
        async fn child_cannot_create_files_outside_its_job_directory() {
            if !landlock_ready("child_cannot_create_files_outside_its_job_directory") {
                return;
            }
            let fixture = Fixture::new();
            let job = fixture.job();
            let unique = format!("generator-work-escape-{}", uuid::Uuid::new_v4());
            let targets = [
                fixture.work().join("sibling/f"),
                fixture.work().join("f"),
                fixture.uploads().join("f"),
                fixture.base.join("f"),
                std::env::temp_dir().join(&unique),
            ];
            for target in &targets {
                assert_denied(&job, r#"echo x > "$1""#, target).await;
                assert_denied(&job, r#"mkdir "$1""#, target).await;
                assert_denied(&job, r#"mkfifo "$1""#, target).await;
                assert!(!target.exists(), "{} was created", target.display());
            }
        }

        #[tokio::test]
        async fn child_cannot_change_files_outside_its_job_directory() {
            if !landlock_ready("child_cannot_change_files_outside_its_job_directory") {
                return;
            }
            let fixture = Fixture::new();
            let job = fixture.job();
            let part = fixture.uploads().join("part");
            for script in [
                r#": > "$1""#,
                r#"truncate -s 0 "$1""#,
                r#"echo x >> "$1""#,
                r#"rm -f "$1""#,
                r#"mv "$1" ./stolen"#,
                r#"ln "$1" ./hard"#,
                r#"ln -s "$1" ./sym && echo x >> ./sym"#,
                r#"ln -s "$(dirname "$1")" ./dir && echo x > ./dir/new"#,
            ] {
                assert_denied(&job, script, &part).await;
                assert_eq!(
                    fs::read_to_string(&part).expect("part"),
                    "upload bytes",
                    "{script}"
                );
            }
            assert!(!job.path().join("hard").exists() && !job.path().join("stolen").exists());
            assert!(!fixture.uploads().join("new").exists());
            // A file moved out of the job directory would escape it.
            let out = run(
                &job,
                r#"echo x > mine && mv mine "$1""#,
                &[&fixture.work().join("sibling/mine")],
            )
            .await;
            assert!(!out.status.success());
            assert!(!fixture.work().join("sibling/mine").exists());
        }

        #[tokio::test]
        async fn descendants_inherit_the_confinement() {
            if !landlock_ready("descendants_inherit_the_confinement") {
                return;
            }
            let fixture = Fixture::new();
            let job = fixture.job();
            let target = fixture.uploads().join("from-descendant");
            assert_denied(
                &job,
                r#"sh -c 'sh -c "echo x > \"\$1\"" sh "$1"' sh "$1""#,
                &target,
            )
            .await;
            assert_denied(&job, r#"( sleep 0.1; echo x > "$1" ) & wait $!"#, &target).await;
            assert_denied(&job, r#"setsid -w sh -c 'echo x > "$1"' sh "$1""#, &target).await;
            assert!(!target.exists());
        }

        #[tokio::test]
        async fn inherited_writable_descriptors_are_not_passed() {
            if !landlock_ready("inherited_writable_descriptors_are_not_passed") {
                return;
            }
            let fixture = Fixture::new();
            let job = fixture.job();
            let path = fixture.uploads().join("held-open");
            let fd = File::create(&path).expect("file").into_raw_fd();
            #[allow(
                unsafe_code,
                reason = "simulates a descriptor opened without close-on-exec"
            )]
            // SAFETY: `fd` is a descriptor this test owns.
            let rc = unsafe { libc::fcntl(fd, libc::F_SETFD, 0) };
            assert_eq!(rc, 0);
            let out = run(&job, &format!("echo x >&{fd}"), &[]).await;
            #[allow(unsafe_code, reason = "closes the simulated descriptor")]
            // SAFETY: `fd` is still owned by this test.
            let _ = File::from(unsafe { OwnedFd::from_raw_fd(fd) });
            // The shell's wording differs (dash refuses a descriptor above 9 as a syntax error).
            assert!(!out.status.success());
            assert_eq!(fs::read_to_string(&path).expect("file"), "");
        }

        #[test]
        fn unsupported_landlock_fails_closed() {
            for abi in [
                Err(io::Error::from_raw_os_error(libc::ENOSYS)),
                Err(io::Error::from_raw_os_error(libc::EOPNOTSUPP)),
                Ok(1),
                Ok(2),
            ] {
                assert!(matches!(
                    require_abi(abi),
                    Err(GeneratorWorkError::Unsupported(_))
                ));
            }
            assert!(require_abi(Ok(3)).is_ok() && require_abi(Ok(7)).is_ok());

            let fixture = Fixture::new();
            let volume = GeneratorWorkVolume::unverified_for_tests(&fixture.work());
            for abi in [Ok(2), Err(io::Error::from_raw_os_error(libc::ENOSYS))] {
                let job = volume.create_job_with("job-1", GpuAccess::None, abi);
                assert!(matches!(job, Err(GeneratorWorkError::Unsupported(_))));
                assert!(!fixture.work().join("job-1").exists());
            }
        }

        #[test]
        fn job_names_and_existing_directories_are_refused() {
            let fixture = Fixture::new();
            let volume = GeneratorWorkVolume::unverified_for_tests(&fixture.work());
            for name in [
                "",
                ".",
                "..",
                ".hidden",
                "a/b",
                "../sibling",
                "a b",
                &"x".repeat(65),
            ] {
                assert!(matches!(
                    volume.create_job_with(name, GpuAccess::None, Ok(REQUIRED_ABI)),
                    Err(GeneratorWorkError::InvalidJobName(_))
                ));
            }
            assert!(matches!(
                volume.create_job_with("sibling", GpuAccess::None, Ok(REQUIRED_ABI)),
                Err(GeneratorWorkError::Io { .. })
            ));
        }

        const MOUNTINFO: &str = "\
22 1 259:1 / / rw,relatime shared:1 - xfs /dev/nvme0n1p1 rw
30 22 259:5 / /local/scratch/imposter-bakes rw,relatime - ext4 /dev/nvme1n1 rw
31 22 259:6 / /local/scratch/entity-uploads rw,relatime shared:7 master:2 - ext4 /dev/nvme2n1 rw
32 22 259:6 /uploads /local/alias rw,relatime - ext4 /dev/nvme2n1 rw
33 22 0:50 / /local/overlay rw - overlay overlay rw,lowerdir=/a,upperdir=/b,workdir=/c
34 22 0:51 / /local/tmp rw - tmpfs tmpfs rw
35 22 0:52 / /local/sub\\040vol rw - btrfs /dev/nvme3n1 rw
36 22 0:53 / /shared/content rw,relatime - nfs4 127.0.0.1:/ rw
";

        fn observed(mounts: &[MountEntry], id: u64) -> Result<Observed, GeneratorWorkError> {
            let entry = mounts.iter().find(|m| m.id == id).expect("entry");
            match_mount(entry.mount_point.clone(), id, entry.dev, mounts)
        }

        #[test]
        fn mount_separation_needs_distinct_block_filesystems() {
            let mounts = parse_mountinfo(MOUNTINFO).expect("parse");
            assert_eq!(mounts.len(), 8);
            assert_eq!(mounts[6].mount_point, Path::new("/local/sub vol"));
            let work = block_backed(observed(&mounts, 30).expect("work")).expect("block");
            let uploads = observed(&mounts, 31).expect("uploads");
            assert!(separation(&work, &uploads).is_ok());
            // A protected directory on a network share only needs its own mount.
            let shared = protected_kind(observed(&mounts, 36).expect("shared")).expect("nfs");
            assert!(separation(&work, &shared).is_ok());
            assert!(matches!(
                block_backed(shared),
                Err(GeneratorWorkError::Unverified { .. })
            ));
            // Overlay, tmpfs and btrfs prove no separation on either side.
            for id in [33, 34, 35] {
                assert!(matches!(
                    protected_kind(observed(&mounts, id).expect("observed")),
                    Err(GeneratorWorkError::Unverified { .. })
                ));
            }
            // A bind mount of the upload filesystem has its own mount ID.
            let alias = observed(&mounts, 32).expect("alias");
            assert!(matches!(
                separation(&alias, &uploads),
                Err(GeneratorWorkError::SharedFilesystem { .. })
            ));
            assert!(matches!(
                separation(&uploads, &uploads),
                Err(GeneratorWorkError::SharedFilesystem { .. })
            ));
            // Their own device numbers do not prove separate capacity.
            for id in [33, 34, 35] {
                assert!(matches!(
                    block_backed(observed(&mounts, id).expect("observed")),
                    Err(GeneratorWorkError::Unverified { .. })
                ));
            }
            for (id, dev) in [(30, (259, 6)), (99, (259, 5))] {
                assert!(matches!(
                    match_mount(PathBuf::from("/x"), id, dev, &mounts),
                    Err(GeneratorWorkError::Unverified { .. })
                ));
            }
        }

        #[test]
        fn malformed_mountinfo_is_refused() {
            for text in [
                "1 2 3",
                "x 1 259:1 / / rw - ext4 /dev/a rw",
                "1 0 259 / / rw - ext4 /dev/a rw",
                "1 0 259:1 / / rw - ext4",
                "1 0 259:1 / /\\0 rw - ext4 /dev/a rw",
                "1 0 259:1 / /\\08x rw - ext4 /dev/a rw",
            ] {
                assert!(parse_mountinfo(text).is_err(), "{text}");
            }
        }

        #[test]
        fn verify_refuses_directories_on_one_filesystem() {
            let fixture = Fixture::new();
            assert!(matches!(
                GeneratorWorkVolume::verify(&fixture.work(), &[&fixture.uploads()]),
                Err(GeneratorWorkError::SharedFilesystem { .. }
                    | GeneratorWorkError::Unverified { .. })
            ));
            assert!(matches!(
                GeneratorWorkVolume::verify(&fixture.work(), &[]),
                Err(GeneratorWorkError::Unverified { .. })
            ));
            assert!(matches!(
                GeneratorWorkVolume::verify(&fixture.base.join("missing"), &[&fixture.uploads()]),
                Err(GeneratorWorkError::Io { .. })
            ));
        }

        #[test]
        fn verify_refuses_a_bind_mount_alias() {
            let text = fs::read_to_string("/proc/self/mountinfo").expect("mountinfo");
            let mounts = parse_mountinfo(&text).expect("parse");
            let usable = |m: &&MountEntry| {
                BLOCK_BACKED.contains(&m.fstype.as_str())
                    && m.source.starts_with("/dev/")
                    && m.mount_point.is_dir()
                    && fs::canonicalize(&m.mount_point).ok().as_deref()
                        == Some(m.mount_point.as_path())
            };
            let candidates: Vec<&MountEntry> = mounts.iter().filter(usable).collect();
            let pair = candidates.iter().find_map(|a| {
                candidates
                    .iter()
                    .find(|b| b.id != a.id && b.dev == a.dev)
                    .map(|b| (*a, *b))
            });
            let Some((a, b)) = pair else {
                skip(
                    "verify_refuses_a_bind_mount_alias",
                    "no two mounts of one block filesystem",
                );
                return;
            };
            assert!(matches!(
                GeneratorWorkVolume::verify(&a.mount_point, &[&b.mount_point]),
                Err(GeneratorWorkError::SharedFilesystem { .. })
            ));
        }

        #[test]
        fn open_confined_refuses_one_filesystem_and_a_missing_root() {
            let fixture = Fixture::new();
            // A protected directory not created yet is checked where it would be.
            assert!(matches!(
                super::super::open_confined(
                    &fixture.work(),
                    &[fixture.uploads().join("not/yet")],
                    GpuAccess::None
                ),
                Err(GeneratorWorkError::SharedFilesystem { .. }
                    | GeneratorWorkError::Unverified { .. })
            ));
            assert!(matches!(
                super::super::open_confined(
                    &fixture.base.join("missing"),
                    &[fixture.uploads()],
                    GpuAccess::None
                ),
                Err(GeneratorWorkError::Io { .. })
            ));
            let entries: Vec<_> = fs::read_dir(fixture.work()).expect("work").collect();
            assert_eq!(entries.len(), 1, "no probe job is left");
        }

        #[test]
        fn a_missing_directory_is_checked_at_its_nearest_ancestor() {
            let fixture = Fixture::new();
            assert_eq!(
                super::super::nearest_existing(&fixture.uploads().join("a/b")).expect("ancestor"),
                fixture.uploads()
            );
            assert_eq!(
                super::super::nearest_existing(Path::new("no-such-dir/x")).expect("ancestor"),
                Path::new(".")
            );
        }

        /// With `GENERATOR_WORK_TEST_PROTECTED_DIR`, a verified volume opens,
        /// its probe job proves the ruleset and is removed again.
        #[test]
        fn open_confined_probes_and_leaves_no_job() {
            let Some(protected) = std::env::var_os("GENERATOR_WORK_TEST_PROTECTED_DIR") else {
                skip(
                    "open_confined_probes_and_leaves_no_job",
                    "GENERATOR_WORK_TEST_PROTECTED_DIR is unset",
                );
                return;
            };
            if !landlock_ready("open_confined_probes_and_leaves_no_job") {
                return;
            }
            let fixture = Fixture::new();
            let volume = super::super::open_confined(
                &fixture.work(),
                &[PathBuf::from(protected).join("not-created")],
                GpuAccess::CharDevices,
            )
            .expect("separate filesystems");
            let entries: Vec<_> = fs::read_dir(fixture.work()).expect("work").collect();
            assert_eq!(entries.len(), 1, "the probe job is removed");
            volume.create_job("job-1", GpuAccess::None).expect("job");
        }

        /// Set `GENERATOR_WORK_TEST_PROTECTED_DIR` to a directory on another
        /// block filesystem than `TMPDIR` to run verification end to end.
        #[tokio::test]
        async fn verified_volume_confines_a_child() {
            let Some(protected) = std::env::var_os("GENERATOR_WORK_TEST_PROTECTED_DIR") else {
                skip(
                    "verified_volume_confines_a_child",
                    "GENERATOR_WORK_TEST_PROTECTED_DIR is unset",
                );
                return;
            };
            if !landlock_ready("verified_volume_confines_a_child") {
                return;
            }
            let fixture = Fixture::new();
            let volume = GeneratorWorkVolume::verify(&fixture.work(), &[Path::new(&protected)])
                .expect("separate filesystems");
            let claimed = fixture.work().join("staging/claimed");
            fs::create_dir_all(&claimed).unwrap();
            let job = volume
                .prepare_claimed_job(&claimed, GpuAccess::None)
                .expect("claimed job");
            assert!(
                volume
                    .prepare_claimed_job(&fixture.work(), GpuAccess::None)
                    .is_err()
            );
            assert!(
                volume
                    .prepare_claimed_job(
                        &fixture.work().join("staging/../staging/claimed"),
                        GpuAccess::None
                    )
                    .is_err()
            );
            let out = run(&job, "echo ok > out", &[]).await;
            assert!(out.status.success());
            assert_denied(&job, r#"echo x > "$1""#, &fixture.work().join("sibling/f")).await;
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use std::convert::Infallible;
    use std::path::Path;

    use tokio::process::{Child, Command};

    use super::{ChildOutput, GeneratorWorkError, GpuAccess};

    #[derive(Debug)]
    pub struct GeneratorWorkVolume(Infallible);

    #[derive(Debug)]
    pub struct GeneratorJob(Infallible);

    impl GeneratorWorkVolume {
        pub fn verify(_work_root: &Path, _protected: &[&Path]) -> Result<Self, GeneratorWorkError> {
            Err(GeneratorWorkError::Unsupported(
                "Landlock write confinement needs Linux".into(),
            ))
        }

        pub fn prepare_claimed_job(
            &self,
            _dir: &Path,
            _gpu: GpuAccess,
        ) -> Result<GeneratorJob, GeneratorWorkError> {
            match self.0 {}
        }

        pub fn create_job(
            &self,
            _name: &str,
            _gpu: GpuAccess,
        ) -> Result<GeneratorJob, GeneratorWorkError> {
            match self.0 {}
        }
    }

    impl GeneratorJob {
        pub fn path(&self) -> &Path {
            match self.0 {}
        }

        pub fn spawn(
            &self,
            _cmd: Command,
            _output: ChildOutput,
        ) -> Result<Child, GeneratorWorkError> {
            match self.0 {}
        }
    }
}

#[cfg(all(test, unix))]
mod output_tests {
    use std::process::Stdio;

    #[tokio::test]
    async fn generator_output_is_drained_with_bounded_tails() {
        let child = tokio::process::Command::new("/bin/sh")
            .args(["-c", "head -c 200000 /dev/zero; printf end; head -c 200000 /dev/zero >&2; printf err >&2"])
            .process_group(0).kill_on_drop(true)
            .stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let out = super::wait_bounded(child).await.unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout.len(), 65536);
        assert_eq!(out.stderr.len(), 65536);
        assert!(out.stdout.ends_with(b"end"));
        assert!(out.stderr.ends_with(b"err"));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn cancelling_generator_wait_kills_descendants() {
        use tokio::io::AsyncBufReadExt;
        let mut child = tokio::process::Command::new("/bin/sh")
            .args(["-c", "sleep 60 & echo $!; wait"])
            .process_group(0)
            .kill_on_drop(true)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdout = tokio::io::BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        stdout.read_line(&mut line).await.unwrap();
        let pid: u32 = line.trim().parse().unwrap();
        child.stdout = Some(stdout.into_inner());
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(100),
                super::wait_bounded(child)
            )
            .await
            .is_err()
        );
        let alive = || {
            std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .ok()
                .is_some_and(|s| s.rsplit(") ").next().is_some_and(|s| !s.starts_with('Z')))
        };
        for _ in 0..100 {
            if !alive() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("generator descendant outlived cancellation");
    }
}

#[cfg(all(test, unix))]
mod env_tests {
    const NODE_SECRET: &str = "DCL_TEST_NODE_SECRET_CONFINED";

    /// A confined generator sees the caller's variables and the inherited ones, and none of
    /// the node's others: a variable this test gives its own process and the test database
    /// URL stand in for its secrets.
    #[tokio::test]
    async fn a_confined_generator_gets_only_the_inherited_and_the_callers_variables() {
        const NAME: &str = "generator_work::env_tests::a_confined_generator_gets_only_the_inherited_and_the_callers_variables";
        assert!(!super::inherited(NODE_SECRET));
        if std::env::var_os(NODE_SECRET).is_none() {
            // Run again in a process whose environment holds the secret, never mutating this one.
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args([NAME, "--exact", "--test-threads=1"])
                .env(NODE_SECRET, "secret")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && stdout.contains("test result: ok. 1 passed"),
                "{stdout}{}",
                String::from_utf8_lossy(&out.stderr)
            );
            return;
        }
        let mut cmd = tokio::process::Command::new("/usr/bin/env");
        cmd.env("JOB_SETTING", "kept")
            .env("DATABASE_URL", "postgres://example");
        cmd.env_remove("DATABASE_URL");
        super::confine_env(&mut cmd);
        let out = cmd.output().await.unwrap();
        let env = String::from_utf8(out.stdout).unwrap();
        let names: Vec<&str> = env.lines().filter_map(|l| l.split('=').next()).collect();
        assert!(names.contains(&"JOB_SETTING"), "{names:?}");
        if std::env::var_os("PATH").is_some() {
            assert!(names.contains(&"PATH"), "{names:?}");
        }
        for name in &names {
            assert!(
                super::inherited(name) || *name == "JOB_SETTING",
                "{name} reached the child"
            );
        }
        assert!(!names.contains(&NODE_SECRET), "{names:?}");
        assert!(!names.contains(&"CATALYST_TEST_DATABASE_URL"));
        assert!(!names.contains(&"DATABASE_URL"));
    }

    /// Whether confined or not, a generator child gets the caller's variables and the kept ones
    /// of its parent, never the parent's secrets.
    #[tokio::test]
    async fn a_generator_child_never_gets_the_nodes_secrets_in_either_mode() {
        let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
        let parent = || {
            [
                ("PATH", path.clone()),
                ("HOME", "/data".into()),
                ("DATABASE_URL", "postgres://user:secret@db/catalyst".into()),
                ("AWS_SECRET_ACCESS_KEY", "secret".into()),
                ("LIVEKIT_API_SECRET", "secret".into()),
            ]
            .map(|(k, v)| (std::ffi::OsString::from(k), v))
        };
        for (mode, keep, home) in [
            ("confined", super::inherited as fn(&str) -> bool, false),
            ("unconfined", super::unconfined_inherited, true),
        ] {
            let mut cmd = tokio::process::Command::new("/usr/bin/env");
            cmd.env("XDG_CACHE_HOME", "/job/cache");
            super::replace_env(&mut cmd, parent(), keep);
            let out = cmd.output().await.unwrap();
            let env = String::from_utf8(out.stdout).unwrap();
            let names: Vec<&str> = env.lines().filter_map(|l| l.split('=').next()).collect();
            for secret in [
                "DATABASE_URL",
                "AWS_SECRET_ACCESS_KEY",
                "LIVEKIT_API_SECRET",
            ] {
                assert!(
                    !names.contains(&secret),
                    "{mode}: {secret} reached the child"
                );
            }
            assert!(names.contains(&"PATH"), "{mode}: {names:?}");
            assert!(names.contains(&"XDG_CACHE_HOME"), "{mode}: {names:?}");
            assert_eq!(names.contains(&"HOME"), home, "{mode}: {names:?}");
        }
    }

    #[test]
    fn the_inherited_variables_leave_out_secrets() {
        for kept in [
            "PATH",
            "LC_ALL",
            "VK_ICD_FILENAMES",
            "XDG_DATA_DIRS",
            "BOIMP_V2_THRESHOLD",
            "SSL_CERT_FILE",
            "DISPLAY",
        ] {
            assert!(super::inherited(kept), "{kept}");
        }
        for dropped in [
            "DATABASE_URL",
            "AWS_SECRET_ACCESS_KEY",
            "LIVEKIT_API_SECRET",
            "HOME",
        ] {
            assert!(!super::inherited(dropped), "{dropped}");
        }
    }
}
