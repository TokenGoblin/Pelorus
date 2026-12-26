//! What a confined process may ask of a Linux kernel (ADR 129): the second filter's list.
//!
//! Everything that is not here is refused with `EPERM`, whatever it is called and whenever it
//! came into the kernel. The list was measured on the processes that read pages and the network
//! (`docs/research/phase-17-syscall-audit.md`) and is what an allocator, threads, clocks and two
//! pipes need. Nothing on it takes a path, makes a descriptor for something new, or names
//! another process.
//!
//! # Refused, not killed
//!
//! A process that asks for something else is told no and goes on. It has gained nothing, and a
//! library that asks for more than it was measured to (another libc, another kernel) falls back
//! or fails at that, and does not take the page with it.
//!
//! # What is looked at besides the number
//!
//! The filter sees the numbers that a call is made with, and not what they point at.
//!
//! - `mmap` and `mprotect` with `PROT_EXEC`: no memory is ever made to be run. There is no JIT
//!   (invariant 6), and what the loader mapped is mapped before this.
//! - `clone` makes threads of this process and nothing else. `clone3` hands its flags over in
//!   memory, where a filter cannot read them, so it is answered as by a kernel that does not
//!   have it (`ENOSYS`), and libc uses `clone`.
//! - `tgkill` for this very process: that is how it aborts.
//! - `prctl` names a thread and reads the state of the sandbox.
//! - `futex` without the operations that hand priorities on, which nothing here uses and which
//!   had their share of holes.
//! - `fcntl` reads the flags of a descriptor, and `prlimit64` the limits of this process.

use crate::linux::{
    AUDIT_ARCH, BPF_ABS, BPF_JEQ, BPF_JMP, BPF_K, BPF_LD, BPF_RET, BPF_W, EPERM,
    SECCOMP_DATA_ARCH_OFFSET, SECCOMP_DATA_NR_OFFSET, SECCOMP_RET_ALLOW, SECCOMP_RET_ERRNO,
    SECCOMP_RET_KILL_PROCESS,
};
use crate::linux::{SockFilter, jump, stmt};
use crate::{PolicyError, Rung};

const BPF_JSET: u16 = 0x40;
const BPF_ALU: u16 = 0x04;
const BPF_AND: u16 = 0x50;

/// "No such system call."
const ENOSYS: u32 = 38;

/// Where the arguments of a call are: eight bytes each, the low half first, as both of the
/// architectures here have it.
const ARGUMENTS: u32 = 16;

/// Beyond what `libc` names.
const PR_SET_NAME: u32 = 15;
const PR_GET_NAME: u32 = 16;
const PR_GET_SECCOMP: u32 = 21;
const PR_GET_NO_NEW_PRIVS: u32 = 39;
const PROT_EXEC: u32 = 4;
const CLONE_THREAD: u32 = 0x0001_0000;
/// Every namespace there is a flag for (the one of time is in the bits of the signal that says
/// that a child ended, of which a thread has none), and to be traced, to be waited for, and to be
/// a child of the parent.
const CLONE_NEVER: u32 = 0x7E02_0000 | 0xFF | 0x0000_2000 | 0x0000_4000 | 0x0000_8000;
/// `FUTEX_PRIVATE_FLAG` and `FUTEX_CLOCK_REALTIME`, which go with an operation.
const FUTEX_FLAGS: u32 = 128 | 256;
/// Wait, wake, requeue, compare and requeue, wake with an operation, and wait and wake by bits.
const FUTEX_OPERATIONS: &[u32] = &[0, 1, 3, 4, 5, 9, 10];
/// `F_GETFD`, `F_GETFL`.
const FCNTL_READS: &[u32] = &[1, 3];

/// What has to be so of a call besides its number. The kernel takes each argument here as 32
/// bits, or looks at the low ones only, except where both halves are asked for.
enum When {
    Always,
    /// None of these bits is set.
    Without(u32, u32),
    /// All of the first is set and nothing of the second.
    With(u32, u32, u32),
    /// Once these bits are taken off it is one of those.
    OneOf(u32, u32, &'static [u32]),
    /// It is this one.
    Is(u32, u32),
    /// Both arguments are nothing at all, in all of their 64 bits.
    Nothing(u32, u32),
    /// It is answered as by a kernel that does not have it.
    Unknown,
}

struct Rule {
    number: libc::c_long,
    when: When,
}

const fn always(number: libc::c_long) -> Rule {
    Rule {
        number,
        when: When::Always,
    }
}

const fn when(number: libc::c_long, when: When) -> Rule {
    Rule { number, when }
}

/// The list, with what is asked for most in front. `own` is this process's number.
fn rules(own: u32) -> Vec<Rule> {
    let mut all = vec![
        // Threads wait and wake each other.
        when(
            libc::SYS_futex,
            When::OneOf(1, !FUTEX_FLAGS, FUTEX_OPERATIONS),
        ),
        // The two pipes it was given, and what it says to the terminal.
        always(libc::SYS_read),
        always(libc::SYS_write),
        always(libc::SYS_readv),
        always(libc::SYS_writev),
        // Memory.
        when(libc::SYS_mprotect, When::Without(2, PROT_EXEC)),
        when(libc::SYS_mmap, When::Without(2, PROT_EXEC)),
        always(libc::SYS_munmap),
        always(libc::SYS_mremap),
        always(libc::SYS_madvise),
        always(libc::SYS_brk),
        // Clocks, where the kernel does not answer without being called.
        always(libc::SYS_clock_nanosleep),
        always(libc::SYS_nanosleep),
        always(libc::SYS_clock_gettime),
        always(libc::SYS_clock_getres),
        always(libc::SYS_gettimeofday),
        always(libc::SYS_restart_syscall),
        always(libc::SYS_getrandom),
        // What begins and ends a thread.
        when(libc::SYS_clone, When::With(0, CLONE_THREAD, CLONE_NEVER)),
        when(libc::SYS_clone3, When::Unknown),
        always(libc::SYS_set_robust_list),
        always(libc::SYS_rseq),
        always(libc::SYS_gettid),
        always(libc::SYS_getpid),
        always(libc::SYS_sched_getaffinity),
        always(libc::SYS_sched_yield),
        when(
            libc::SYS_prctl,
            When::OneOf(
                0,
                u32::MAX,
                &[
                    PR_SET_NAME,
                    PR_GET_NAME,
                    PR_GET_SECCOMP,
                    PR_GET_NO_NEW_PRIVS,
                ],
            ),
        ),
        when(libc::SYS_prlimit64, When::Nothing(0, 2)),
        always(libc::SYS_exit),
        // Signals of its own: a stack that ran over, and the end.
        always(libc::SYS_rt_sigaction),
        always(libc::SYS_rt_sigprocmask),
        always(libc::SYS_rt_sigreturn),
        always(libc::SYS_sigaltstack),
        when(libc::SYS_tgkill, When::Is(0, own)),
        always(libc::SYS_exit_group),
        // Descriptors that it holds.
        always(libc::SYS_close),
        always(libc::SYS_ppoll),
        always(libc::SYS_fstat),
        when(libc::SYS_fcntl, When::OneOf(1, u32::MAX, FCNTL_READS)),
    ];
    #[cfg(target_arch = "x86_64")]
    all.extend([always(libc::SYS_poll), always(libc::SYS_time)]);
    all
}

const ALLOW: SockFilter = stmt(BPF_RET | BPF_K, SECCOMP_RET_ALLOW);
const REFUSE: SockFilter = stmt(BPF_RET | BPF_K, SECCOMP_RET_ERRNO | EPERM);
const UNKNOWN: SockFilter = stmt(BPF_RET | BPF_K, SECCOMP_RET_ERRNO | ENOSYS);

const fn load(offset: u32) -> SockFilter {
    stmt(BPF_LD | BPF_W | BPF_ABS, offset)
}

/// The low half of an argument.
const fn low(argument: u32) -> SockFilter {
    load(ARGUMENTS + 8 * argument)
}

const fn high(argument: u32) -> SockFilter {
    load(ARGUMENTS + 8 * argument + 4)
}

const fn equal(k: u32, yes: u8, no: u8) -> SockFilter {
    jump(BPF_JMP | BPF_JEQ | BPF_K, k, yes, no)
}

const fn any_of(bits: u32, yes: u8, no: u8) -> SockFilter {
    jump(BPF_JMP | BPF_JSET | BPF_K, bits, yes, no)
}

/// What is done once the number is the rule's. It ends with an answer on every way through, so
/// that nothing after it is come to with an argument in the place of the number.
fn verdict(when: &When) -> Vec<SockFilter> {
    match when {
        When::Always => vec![ALLOW],
        When::Unknown => vec![UNKNOWN],
        When::Without(argument, bits) => vec![low(*argument), any_of(*bits, 1, 0), ALLOW, REFUSE],
        When::With(argument, all, none) => vec![
            low(*argument),
            any_of(*none, 2, 0),
            any_of(*all, 0, 1),
            ALLOW,
            REFUSE,
        ],
        When::OneOf(argument, mask, values) => {
            let mut out = vec![low(*argument), stmt(BPF_ALU | BPF_AND | BPF_K, *mask)];
            for value in *values {
                out.push(equal(*value, 0, 1));
                out.push(ALLOW);
            }
            out.push(REFUSE);
            out
        }
        When::Is(argument, value) => vec![low(*argument), equal(*value, 0, 1), ALLOW, REFUSE],
        When::Nothing(one, two) => vec![
            low(*one),
            equal(0, 0, 7),
            high(*one),
            equal(0, 0, 5),
            low(*two),
            equal(0, 0, 3),
            high(*two),
            equal(0, 0, 1),
            ALLOW,
            REFUSE,
        ],
    }
}

/// The filter for the process whose number is `own`.
pub(crate) fn build(own: u32) -> Result<Vec<SockFilter>, PolicyError> {
    let failed = |detail| PolicyError::Failed {
        rung: Rung::Seccomp,
        detail,
    };
    let mut program = vec![
        // Another way of calling has other numbers, which would mean something else here.
        load(SECCOMP_DATA_ARCH_OFFSET),
        equal(AUDIT_ARCH, 1, 0),
        stmt(BPF_RET | BPF_K, SECCOMP_RET_KILL_PROCESS),
        load(SECCOMP_DATA_NR_OFFSET),
    ];
    for rule in rules(own) {
        let number =
            u32::try_from(rule.number).map_err(|_| failed("a syscall number does not fit"))?;
        let body = verdict(&rule.when);
        let over = u8::try_from(body.len()).map_err(|_| failed("a rule is too long for a jump"))?;
        program.push(equal(number, 0, over));
        program.extend(body);
    }
    program.push(REFUSE);
    Ok(program)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::DENIED_SYSCALLS;

    const OWN: u32 = 4711;

    /// What the kernel would answer: the filter, run by hand.
    fn answer(number: u32, arguments: [u64; 6]) -> u32 {
        let mut data = Vec::new();
        data.extend(number.to_le_bytes());
        data.extend(AUDIT_ARCH.to_le_bytes());
        data.extend(0u64.to_le_bytes());
        for a in arguments {
            data.extend(a.to_le_bytes());
        }
        run(&build(OWN).expect("the filter"), &data)
    }

    fn run(program: &[SockFilter], data: &[u8]) -> u32 {
        let (mut at, mut a) = (0usize, 0u32);
        loop {
            let i = program[at];
            at += 1;
            match i.code {
                c if c == BPF_LD | BPF_W | BPF_ABS => {
                    let from = i.k as usize;
                    a = u32::from_le_bytes(data[from..from + 4].try_into().expect("four bytes"));
                }
                c if c == BPF_ALU | BPF_AND | BPF_K => a &= i.k,
                c if c == BPF_JMP | BPF_JEQ | BPF_K => {
                    at += usize::from(if a == i.k { i.jt } else { i.jf });
                }
                c if c == BPF_JMP | BPF_JSET | BPF_K => {
                    at += usize::from(if a & i.k != 0 { i.jt } else { i.jf });
                }
                c if c == BPF_RET | BPF_K => return i.k,
                c => panic!("an instruction nobody wrote: {c:#x}"),
            }
        }
    }

    const NO: u32 = SECCOMP_RET_ERRNO | EPERM;

    fn asks(number: libc::c_long, arguments: [u64; 6]) -> bool {
        match answer(u32::try_from(number).expect("a number"), arguments) {
            SECCOMP_RET_ALLOW => true,
            NO => false,
            other => panic!("{number} was answered with {other:#x}"),
        }
    }

    #[test]
    fn sandbox_allow_list_what_is_not_on_it_is_refused() {
        let listed: Vec<u32> = rules(OWN).iter().map(|r| r.number as u32).collect();
        // All there are, those that are to come, and the other numbers of the same calls that
        // one architecture has (x32, whose calls have a bit of their own).
        for number in (0..2000).chain(0x4000_0000..0x4000_0800).chain([u32::MAX]) {
            if !listed.contains(&number) {
                assert_eq!(answer(number, [0; 6]), NO, "{number}");
                assert_eq!(answer(number, [u64::MAX; 6]), NO, "{number}");
            }
        }
        for never in DENIED_SYSCALLS {
            assert!(!listed.contains(never));
        }
        for never in [
            libc::SYS_openat,
            libc::SYS_openat2,
            libc::SYS_socket,
            libc::SYS_execve,
            libc::SYS_kill,
            libc::SYS_tkill,
            libc::SYS_ioctl,
            libc::SYS_memfd_create,
            libc::SYS_statx,
            libc::SYS_sendmsg,
            libc::SYS_recvmsg,
            libc::SYS_dup,
        ] {
            assert!(!listed.contains(&(never as u32)));
        }
        let mut once = listed.clone();
        once.sort_unstable();
        once.dedup();
        assert_eq!(once.len(), listed.len(), "nothing is on it twice");
    }

    #[test]
    fn sandbox_allow_list_another_architecture_is_killed() {
        let mut data = vec![0u8; 64];
        data[4..8].copy_from_slice(&0x4000_0003u32.to_le_bytes());
        let program = build(OWN).expect("the filter");
        assert_eq!(run(&program, &data), SECCOMP_RET_KILL_PROCESS);
    }

    #[test]
    fn sandbox_allow_list_no_memory_is_made_to_be_run() {
        for number in [libc::SYS_mmap, libc::SYS_mprotect] {
            for (prot, fine) in [
                (0, true),
                (1, true),
                (3, true),
                (4, false),
                (5, false),
                (7, false),
            ] {
                assert_eq!(asks(number, [0, 4096, prot, 0x22, 0, 0]), fine, "{prot}");
                // What the upper half says makes no difference.
                let high = prot | 0xFFFF_FFFF_0000_0000;
                assert_eq!(asks(number, [0, 4096, high, 0x22, 0, 0]), fine, "{prot}");
            }
        }
    }

    #[test]
    fn sandbox_allow_list_clone_makes_threads_only() {
        let clone = |flags: u64| asks(libc::SYS_clone, [flags, 0, 0, 0, 0, 0]);
        // What libc asks for when it starts a thread.
        assert!(clone(0x003D_0F00));
        // A fork, a spawn, and a thread that wants something for itself.
        assert!(!clone(0x0120_0011));
        assert!(!clone(0x0000_4111));
        for more in [
            0x0002_0000u64, // CLONE_NEWNS
            0x0200_0000,    // CLONE_NEWCGROUP
            0x0400_0000,    // CLONE_NEWUTS
            0x0800_0000,    // CLONE_NEWIPC
            0x1000_0000,    // CLONE_NEWUSER
            0x2000_0000,    // CLONE_NEWPID
            0x4000_0000,    // CLONE_NEWNET
            0x0000_0080,    // CLONE_NEWTIME
            0x0000_2000,    // CLONE_PTRACE
        ] {
            assert!(!clone(0x003D_0F00 | more), "{more:#x}");
        }
        let clone3 = answer(libc::SYS_clone3 as u32, [0; 6]);
        assert_eq!(clone3, SECCOMP_RET_ERRNO | ENOSYS);
    }

    #[test]
    fn sandbox_allow_list_signals_go_to_itself_only() {
        assert!(asks(libc::SYS_tgkill, [u64::from(OWN), 1, 6, 0, 0, 0]));
        for other in [0, 1, u64::from(OWN) + 1, u64::MAX] {
            assert!(!asks(libc::SYS_tgkill, [other, 1, 6, 0, 0, 0]), "{other}");
        }
    }

    #[test]
    fn sandbox_allow_list_what_a_call_is_for_is_looked_at() {
        let prctl = |op: u64| asks(libc::SYS_prctl, [op, 1, 0, 0, 0, 0]);
        assert!(prctl(15) && prctl(21));
        // To be dumped, a filter, and to be traced by others.
        assert!(!prctl(4) && !prctl(22) && !prctl(0x5961_6d61));
        let futex = |op: u64| asks(libc::SYS_futex, [0, op, 0, 0, 0, 0]);
        assert!(futex(0) && futex(1) && futex(129) && futex(137) && futex(0x189));
        for with_priorities in [6, 7, 8, 11, 12, 13, 134, 139] {
            assert!(!futex(with_priorities));
        }
        let fcntl = |op: u64| asks(libc::SYS_fcntl, [0, op, 0, 0, 0, 0]);
        assert!(fcntl(1) && fcntl(3));
        assert!(!fcntl(0) && !fcntl(4) && !fcntl(8) && !fcntl(1030));
        // Its own limits are read, never set, and nobody else's.
        let limits = |pid: u64, set: u64| asks(libc::SYS_prlimit64, [pid, 3, set, 9, 0, 0]);
        assert!(limits(0, 0));
        assert!(!limits(1, 0) && !limits(0, 8) && !limits(0, 1 << 32) && !limits(1 << 32, 0));
    }
}
