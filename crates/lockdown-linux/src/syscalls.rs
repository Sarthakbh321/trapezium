//! The syscall allowlist for a locked-down worker, after the engine has started.
//!
//! Derived by tracing real workloads (JS, Pyodide boot, `import pandas`) under `strace -f` and
//! reading seccomp kills from the kernel audit log. There is deliberately no `socket`, `connect`,
//! `execve`, `clone`, `fork`, `ptrace`, `mount` or `kill`. Every addition needs a reason in a comment.
//!
//! Two outcomes besides "allowed":
//! - [`FAIL`]: the call fails with an errno. For libc's lazy file probes (e.g. malloc reads
//!   `/proc/sys/vm/overcommit_memory` the first time an arena shrinks), which handle failure.
//! - anything else: the process is killed (`SIGSYS`).

use libc::*;

/// Syscalls that fail with the given errno instead of running. No file can be opened.
pub const FAIL: &[(i64, i32)] = &[
    #[cfg(target_arch = "x86_64")]
    (SYS_open, EACCES),
    (SYS_openat, EACCES),
    (SYS_openat2, EACCES),
    // `clone3` passes its flags through a pointer that seccomp can't inspect. ENOSYS makes libc fall
    // back to `clone`, which the allowlist doesn't include, so new threads and processes are fatal.
    (SYS_clone3, ENOSYS),
];

/// Like [`FAIL`], but installed last, after the allowlist: installing a filter calls `prctl`
/// (`PR_SET_NO_NEW_PRIVS`) and then `seccomp`, so failing either earlier keeps the later filters
/// off. The allowlist lets both through; this last filter is what fails them.
pub const FAIL_LAST: &[(i64, i32)] = &[
    // Nothing can change the process's attributes (dumpable, no_new_privs, seccomp) once it is
    // locked down. One option is answered differently: see [`PRCTL_IGNORED`].
    (SYS_prctl, EINVAL),
    // Only needed to install the filters. Afterwards a compromised worker can't add a filter of
    // its own either (it could only restrict itself further, but there is no need to allow it).
    (SYS_seccomp, EINVAL),
];

/// The `prctl` option that reports success without running. V8 on arm64 labels its memory regions
/// with it, and aborts if that fails after it frees pages, as it does on every exit (x86_64 never
/// calls it). The label only shows in `/proc/<pid>/maps`, so nothing depends on it being set.
pub const PRCTL_IGNORED: c_int = PR_SET_VMA;

/// Syscall numbers the worker may make. Anything not here or in [`FAIL`] kills the process.
pub const ALLOWED: &[i64] = &[
    // The IPC channel (stdin/stdout) and stderr.
    SYS_read,
    SYS_write,
    SYS_readv,
    SYS_writev,
    SYS_close,
    // Memory: V8 heap, WebAssembly memories, JIT code pages.
    SYS_mmap,
    SYS_munmap,
    SYS_mprotect,
    SYS_madvise,
    SYS_mremap,
    SYS_brk,
    // Memory protection keys: V8 write-protects JIT code with them on CPUs that support PKU.
    SYS_pkey_alloc,
    SYS_pkey_free,
    SYS_pkey_mprotect,
    // Threads that already exist: V8's platform workers park and wake on futexes.
    SYS_futex,
    SYS_sched_yield,
    SYS_gettid,
    SYS_getpid,
    // Thread start/exit bookkeeping in glibc (own thread only): restartable sequences and the
    // robust-futex list. Needed if a thread created before lockdown is still starting up.
    SYS_rseq,
    SYS_set_robust_list,
    // Read-only scheduling queries (V8 sizes its thread pool and checks thread priorities).
    SYS_sched_getaffinity,
    SYS_sched_getparam,
    SYS_sched_getscheduler,
    // Time and randomness (`performance.now`, `crypto.getRandomValues`).
    SYS_clock_gettime,
    SYS_clock_getres,
    SYS_clock_nanosleep,
    // How glibc before 2.31 sleeps on x86_64 (Red Hat 8, manylinux_2_28): `nanosleep` is
    // `clock_nanosleep` on the monotonic clock, so it gives nothing more. Without it, the worker was
    // killed whenever one of its threads slept (issue #12). arm64 has only `clock_nanosleep`.
    #[cfg(target_arch = "x86_64")]
    SYS_nanosleep,
    SYS_getrandom,
    // Signals delivered to us (V8 uses SIGSEGV handlers for WebAssembly bounds checks).
    SYS_rt_sigreturn,
    SYS_rt_sigprocmask,
    SYS_sigaltstack,
    // Exit.
    SYS_exit,
    SYS_exit_group,
];
