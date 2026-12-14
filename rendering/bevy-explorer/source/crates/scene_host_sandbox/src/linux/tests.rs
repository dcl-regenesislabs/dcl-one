//! Test policy decisions from synthetic data without issuing the represented syscalls.

use super::*;
use libc::{
    BPF_ABS, BPF_ALU, BPF_AND, BPF_JA, BPF_JEQ, BPF_JGT, BPF_JMP, BPF_K, BPF_LD, BPF_RET, BPF_W,
};

#[test]
fn required_mode_needs_landlock_abi_three() {
    for (abi, required) in [
        (ABI::V1, false),
        (ABI::V2, false),
        (ABI::V3, true),
        (ABI::V9, true),
    ] {
        let status = Status {
            landlock: landlock_enforcement(RulesetStatus::PartiallyEnforced, abi),
            seccomp: true,
            no_new_privs: true,
        };
        assert_eq!(status.satisfies(Mode::Require), required, "{abi:?}");
        assert!(status.satisfies(Mode::On), "{abi:?}");
        assert!(!Status {
            no_new_privs: false,
            ..status
        }
        .satisfies(Mode::Require));
    }
}

#[cfg(target_arch = "x86_64")]
const AUDIT_ARCH: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const AUDIT_ARCH: u32 = 0xc000_00b7;

fn decision(program: &BpfProgram, syscall: i64, args: [u64; 3]) -> u32 {
    // seccomp_data uses native words. The filter only examines nr, arch and the arguments.
    let mut words = [0; 16];
    words[0] = syscall as u32;
    words[1] = AUDIT_ARCH;
    for (index, arg) in args.into_iter().enumerate() {
        words[4 + index * 2] = arg as u32;
        words[5 + index * 2] = (arg >> 32) as u32;
    }

    let mut pc = 0;
    let mut acc = 0;
    loop {
        let insn = &program[pc];
        pc += 1;
        match u32::from(insn.code) {
            op if op == BPF_LD | BPF_W | BPF_ABS => acc = words[insn.k as usize / 4],
            op if op == BPF_ALU | BPF_AND | BPF_K => acc &= insn.k,
            op if op == BPF_JMP | BPF_JA => pc += insn.k as usize,
            op if op == BPF_JMP | BPF_JEQ | BPF_K => {
                pc += usize::from(if acc == insn.k { insn.jt } else { insn.jf });
            }
            op if op == BPF_JMP | BPF_JGT | BPF_K => {
                pc += usize::from(if acc > insn.k { insn.jt } else { insn.jf });
            }
            op if op == BPF_RET | BPF_K => return insn.k,
            op => panic!("unexpected policy instruction {op:#x}"),
        }
    }
}

#[test]
fn process_and_terminal_rule_decisions() -> Result<()> {
    let arch = std::env::consts::ARCH.try_into()?;
    let program = filter(denied_syscalls()?, libc::EPERM, arch)?;
    let refused = libc::SECCOMP_RET_ERRNO | libc::EPERM as u32;
    let allowed = libc::SECCOMP_RET_ALLOW;
    let current = u64::from(std::process::id());
    let other = current + 1;

    let expect = |syscall, args, expected| {
        assert_eq!(
            decision(&program, syscall, args),
            expected,
            "policy for syscall {syscall} and arguments {args:?}"
        );
    };
    for (syscall, single_process) in [
        (libc::SYS_setpriority, libc::PRIO_PROCESS as u64),
        (libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS),
    ] {
        expect(syscall, [single_process, 0, 0], allowed);
        expect(syscall, [single_process, current, 0], allowed);
        expect(syscall, [single_process, other, 0], refused);
        expect(syscall, [single_process + 1, 0, 0], refused);
        expect(syscall, [single_process + 2, 0, 0], refused);
    }
    for syscall in [
        libc::SYS_sched_setattr,
        libc::SYS_move_pages,
        libc::SYS_migrate_pages,
    ] {
        expect(syscall, [0, 0, 0], allowed);
        expect(syscall, [current, 0, 0], allowed);
        expect(syscall, [other, 0, 0], refused);
    }
    expect(libc::SYS_rt_sigqueueinfo, [current, 0, 0], allowed);
    expect(libc::SYS_rt_sigqueueinfo, [other, 0, 0], refused);
    expect(
        libc::SYS_fcntl,
        [0, libc::F_SETOWN as u64, current],
        allowed,
    );
    expect(
        libc::SYS_fcntl,
        [0, libc::F_SETOWN as u64, u32::MAX.into()],
        refused,
    );

    for request in [SIOCSPGRP, libc::TIOCSWINSZ, libc::TCFLSH, libc::TCXONC] {
        expect(libc::SYS_ioctl, [0, request, 0], refused);
    }
    expect(libc::SYS_ioctl, [0, libc::TIOCGWINSZ, 0], allowed);
    Ok(())
}

#[test]
fn unreviewed_syscalls_report_unavailable() {
    let program = newer_syscalls_filter();
    let unavailable = libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32;
    let first_unreviewed = i64::from(LAST_REVIEWED_SYSCALL) + 1;
    assert_eq!(
        decision(&program, SYS_FILE_SETATTR, [0; 3]),
        libc::SECCOMP_RET_ALLOW
    );
    assert_eq!(decision(&program, first_unreviewed, [0; 3]), unavailable);
    #[cfg(target_arch = "x86_64")]
    assert_eq!(decision(&program, 0x4000_0000, [0; 3]), unavailable);
}
