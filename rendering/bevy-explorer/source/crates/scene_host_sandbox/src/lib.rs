//! The Linux process policy for the managed headless image's Wasmtime scene host.
//!
//! The host applies the policy before it reads a scene. The image fixes the userspace paths
//! under this policy. The container runtime supplies the resolver file and the node supplies
//! the Landlock and seccomp support.
//!
//! - Landlock allows reads of system libraries, TLS and resolver configuration, time zone data,
//!   this process's own `/proc` entry, CPU count and quota files, the kernel's memory overcommit
//!   setting and `/dev/urandom`. `/dev/null` is the only writable path in the allowlist. The
//!   runtime keeps its already open IPC and diagnostic streams. Where the kernel supports it,
//!   signals and abstract Unix sockets are also scoped to the sandbox.
//! - seccomp denies starting programs, reaching other processes (ptrace, memory access, pidfds,
//!   signals, signal ownership, limits, scheduling and memory policy of another pid, System V
//!   IPC), changing file metadata, terminal mutation, new sockets other than TCP and UDP
//!   over IPv4 and IPv6 and route netlink,
//!   and kernel interfaces a scene runtime never needs. Threads, futexes and executable memory for
//!   the JIT stay allowed.
//!   seccomp is a deny list: the runtime's own syscalls change with glibc, Wasmtime and Tokio, so the
//!   filter names what must not happen and allows the rest. Syscalls newer than the last one it was
//!   reviewed against answer ENOSYS until someone reviews them.
//!
//! Landlock does not hide filesystem metadata or prevent inotify watches. The allowed cgroup
//! files and the host's own proc entry can expose other PIDs and network-namespace socket
//! metadata. Read-only scheduling queries remain available.
//!
//! On other targets [`apply`] reports [`Landlock::Unsupported`] even in [`Mode::Off`], or fails for
//! [`Mode::Require`],
//! and [`Probe::run`] runs no check.

use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod probe;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Touch nothing. The reported Landlock status still identifies unsupported platforms.
    Off,
    /// Apply what the kernel offers and report it.
    On,
    /// Require seccomp, no_new_privs and Landlock filesystem ABI 3 or later.
    Require,
}

impl Mode {
    pub const ALL: [Self; 3] = [Self::Off, Self::On, Self::Require];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::On => "on",
            Self::Require => "require",
        }
    }
}

impl std::str::FromStr for Mode {
    type Err = anyhow::Error;

    fn from_str(mode: &str) -> anyhow::Result<Self> {
        Self::ALL
            .into_iter()
            .find(|candidate| candidate.as_str() == mode)
            .ok_or_else(|| {
                let expected = Self::ALL.map(Self::as_str).join(", ");
                anyhow::anyhow!("unknown sandbox mode {mode:?}: expected one of {expected}")
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub landlock: Landlock,
    pub seccomp: bool,
    pub no_new_privs: bool,
}

impl Status {
    /// Only required mode demands an enforced policy.
    pub fn satisfies(&self, mode: Mode) -> bool {
        mode != Mode::Require
            || (self.seccomp
                && self.no_new_privs
                && matches!(
                    self.landlock,
                    Landlock::FullyEnforced | Landlock::PartiallyEnforced
                ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Landlock {
    FullyEnforced,
    /// The kernel enforces an older Landlock ABI than the one requested.
    PartiallyEnforced,
    /// Not applied: the kernel has no Landlock, or the mode was [`Mode::Off`].
    NotEnforced,
    /// The platform has no Landlock.
    Unsupported,
    /// A ruleset is enforced, but the filesystem ABI lacks file truncation controls.
    BelowRequiredAbi,
}

/// One named result per check. Each field is true when the check holds: the action was denied for
/// `cannot_*`, and it worked for `can_*`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub cannot_spawn_program: bool,
    pub cannot_replace_program: bool,
    pub cannot_execute_memfd: bool,
    pub cannot_fork: bool,
    pub cannot_use_clone3: bool,
    pub cannot_create_temp_file: bool,
    pub cannot_change_file_metadata: bool,
    pub cannot_open_home: bool,
    pub cannot_read_other_process: bool,
    pub cannot_open_unix_socket: bool,
    pub cannot_use_sysv_ipc: bool,
    pub cannot_open_other_inet_protocol: bool,
    pub cannot_open_non_route_netlink: bool,
    pub cannot_signal_other_process: bool,
    pub cannot_signal_process_group: bool,
    pub cannot_set_signal_owner: bool,
    pub cannot_inject_terminal_input: bool,
    pub cannot_ptrace_other_process: bool,
    pub cannot_reschedule_other_process: bool,
    pub cannot_read_other_limits: bool,
    pub can_run_thread: bool,
    pub can_run_jit_code: bool,
    pub can_connect_loopback_tcp: bool,
    pub can_resolve_localhost: bool,
    pub can_write_dev_null: bool,
    pub can_read_own_proc: bool,
    pub can_signal_self: bool,
}

impl Report {
    /// Overall result of the scene host CLI self-check.
    pub fn all_hold(&self) -> bool {
        let Report {
            cannot_spawn_program,
            cannot_replace_program,
            cannot_execute_memfd,
            cannot_fork,
            cannot_use_clone3,
            cannot_create_temp_file,
            cannot_change_file_metadata,
            cannot_open_home,
            cannot_read_other_process,
            cannot_open_unix_socket,
            cannot_use_sysv_ipc,
            cannot_open_other_inet_protocol,
            cannot_open_non_route_netlink,
            cannot_signal_other_process,
            cannot_signal_process_group,
            cannot_set_signal_owner,
            cannot_inject_terminal_input,
            cannot_ptrace_other_process,
            cannot_reschedule_other_process,
            cannot_read_other_limits,
            can_run_thread,
            can_run_jit_code,
            can_connect_loopback_tcp,
            can_resolve_localhost,
            can_write_dev_null,
            can_read_own_proc,
            can_signal_self,
        } = *self;
        [
            cannot_spawn_program,
            cannot_replace_program,
            cannot_execute_memfd,
            cannot_fork,
            cannot_use_clone3,
            cannot_create_temp_file,
            cannot_change_file_metadata,
            cannot_open_home,
            cannot_read_other_process,
            cannot_open_unix_socket,
            cannot_use_sysv_ipc,
            cannot_open_other_inet_protocol,
            cannot_open_non_route_netlink,
            cannot_signal_other_process,
            cannot_signal_process_group,
            cannot_set_signal_owner,
            cannot_inject_terminal_input,
            cannot_ptrace_other_process,
            cannot_reschedule_other_process,
            cannot_read_other_limits,
            can_run_thread,
            can_run_jit_code,
            can_connect_loopback_tcp,
            can_resolve_localhost,
            can_write_dev_null,
            can_read_own_proc,
            can_signal_self,
        ]
        .into_iter()
        .all(|holds| holds)
    }
}

/// Call once, on the main thread, while the process has one thread: Landlock covers only the
/// calling thread and the threads it creates afterwards.
///
/// Exit the process if this returns an error in [`Mode::On`] or [`Mode::Require`]. A failed step
/// can leave earlier restrictions in place, including non-dumpable, no-new-privileges or Landlock.
pub fn apply(mode: Mode) -> anyhow::Result<Status> {
    #[cfg(target_os = "linux")]
    {
        linux::apply(mode)
    }
    #[cfg(not(target_os = "linux"))]
    {
        if mode == Mode::Require {
            anyhow::bail!("the scene host sandbox is only available on Linux");
        }
        Ok(Status {
            landlock: Landlock::Unsupported,
            seccomp: false,
            no_new_privs: false,
        })
    }
}

/// What the checks need from outside the sandbox: a loopback listener to connect to, and a second
/// process of the same user, a child that exits when the probe is dropped.
pub struct Probe {
    #[cfg(target_os = "linux")]
    targets: probe::Targets,
}

impl Probe {
    /// Call before [`apply`], which would refuse both.
    pub fn prepare() -> std::io::Result<Self> {
        Ok(Probe {
            #[cfg(target_os = "linux")]
            targets: probe::Targets::prepare()?,
        })
    }

    /// Tries each action the sandbox denies and each it must still allow.
    pub fn run(&self) -> Report {
        #[cfg(target_os = "linux")]
        {
            probe::run(&self.targets)
        }
        #[cfg(not(target_os = "linux"))]
        {
            Report::default()
        }
    }
}
