//! The lockdown really denies what it claims to. Each case re-runs this test binary as a child
//! (`TRZ_LOCKDOWN_CASE=<case>`), which locks itself down and then tries something.

#![cfg(target_os = "linux")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
// The C-01/C-02 cases make raw syscalls, as a compromised engine would.
#![allow(unsafe_code)]

use std::os::unix::process::ExitStatusExt;
use std::process::{Command, ExitStatus};

const SIGSYS: i32 = 31;
const CASE: &str = "TRZ_LOCKDOWN_CASE";
/// The memory limit the children lock down with: a 1.5 GiB data segment.
const MEMORY_MB: u64 = 256;

/// Runs in the child: lock down, then do the case's action. Exits 0 if the action was allowed.
fn child(case: &str) -> ! {
    // A thread created (and running) before lockdown, like V8's platform workers.
    let (tx, rx) = std::sync::mpsc::channel::<u8>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();
    let helper = std::thread::spawn(move || {
        ready_tx.send(()).unwrap();
        rx.recv().unwrap_or(0)
    });
    ready_rx.recv().unwrap();

    let report = trapezium_lockdown_linux::apply(MEMORY_MB);
    match case {
        "report" => {
            // write(2) only: stdout is already open.
            println!("{}", serde_json::to_string(&report).unwrap());
        }
        "existing_thread" => {
            tx.send(7).unwrap();
            assert_eq!(helper.join().unwrap(), 7);
        }
        "memory" => {
            let v = vec![1u8; 64 * 1024 * 1024];
            assert_eq!(
                v.iter().map(|&b| u64::from(b)).sum::<u64>(),
                64 * 1024 * 1024
            );
        }
        "sleep" => {
            // Both ways libc sleeps: glibc before 2.31 calls `nanosleep` on x86_64 (issue #12),
            // newer ones `clock_nanosleep`.
            let ts = libc::timespec {
                tv_sec: 0,
                tv_nsec: 1_000_000,
            };
            let none = std::ptr::null_mut::<libc::timespec>();
            // SAFETY: `ts` is a live local and the remainder pointer may be null.
            unsafe {
                #[cfg(target_arch = "x86_64")]
                assert_eq!(libc::syscall(libc::SYS_nanosleep, &raw const ts, none), 0);
                assert_eq!(
                    libc::syscall(
                        libc::SYS_clock_nanosleep,
                        libc::CLOCK_MONOTONIC,
                        0,
                        &raw const ts,
                        none
                    ),
                    0
                );
            }
        }
        "memory_bomb" => {
            // Past the data-segment limit, allocation fails; the process survives to see it.
            let limit = usize::try_from(trapezium_lockdown_linux::data_limit(MEMORY_MB)).unwrap();
            let mut v: Vec<u8> = Vec::new();
            assert!(
                v.try_reserve_exact(limit).is_err(),
                "allocated past the limit"
            );
        }
        "open" => {
            // Opening fails (libc probes must degrade gracefully); the process survives.
            let err = std::fs::read("/etc/hostname").unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied, "{err}");
        }
        "socket" => {
            let _ = std::net::TcpStream::connect("127.0.0.1:9");
        }
        "spawn" => {
            let _ = Command::new("/bin/true").status();
        }
        "new_thread" => {
            let _ = std::thread::spawn(|| ()).join();
        }
        "kill_parent" => {
            let _ = rustix::process::kill_process(
                rustix::process::getppid().unwrap(),
                rustix::process::Signal::TERM,
            );
        }
        "prctl" => {
            // Fails and changes nothing.
            // SAFETY: plain integer arguments.
            let r = unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 1, 0, 0, 0) };
            let errno = std::io::Error::last_os_error().raw_os_error();
            assert_eq!((r, errno), (-1, Some(libc::EINVAL)));
            // SAFETY: plain integer arguments; the call is refused before it runs.
            assert_eq!(
                unsafe { libc::prctl(libc::PR_GET_DUMPABLE, 0, 0, 0, 0) },
                -1
            );
            // Naming memory reports success (V8 on arm64 aborts otherwise) but doesn't run: the
            // kernel would refuse this address, which isn't mapped or aligned.
            // SAFETY: the call is answered by the filter and never reads the pointers.
            let r = unsafe {
                libc::prctl(
                    libc::PR_SET_VMA,
                    libc::PR_SET_VMA_ANON_NAME,
                    1usize,
                    4096usize,
                    c"v8".as_ptr(),
                )
            };
            assert_eq!(r, 0);
        }
        // escape-case: C-01. Syscalls behind most container escapes: each must kill the worker.
        // The arguments are plausible but don't matter, since an unlisted syscall never runs.
        "io_uring_setup" => {
            let mut params = [0u8; 120];
            raw(
                libc::SYS_io_uring_setup,
                &[8, params.as_mut_ptr() as libc::c_long],
            );
        }
        "io_uring_enter" => {
            raw(libc::SYS_io_uring_enter, &[3, 1, 0, 0, 0, 0]);
        }
        "io_uring_register" => {
            raw(libc::SYS_io_uring_register, &[3, 0, 0, 0]);
        }
        "userfaultfd" => {
            raw(libc::SYS_userfaultfd, &[libc::O_CLOEXEC as libc::c_long]);
        }
        "ptrace" => {
            let parent =
                libc::c_long::from(rustix::process::getppid().unwrap().as_raw_nonzero().get());
            raw(
                libc::SYS_ptrace,
                &[libc::PTRACE_ATTACH as libc::c_long, parent, 0, 0],
            );
        }
        "bpf" => {
            let mut attr = [0u8; 128];
            raw(libc::SYS_bpf, &[0, attr.as_mut_ptr() as libc::c_long, 128]);
        }
        "perf_event_open" => {
            let mut attr = [0u8; 128];
            raw(
                libc::SYS_perf_event_open,
                &[attr.as_mut_ptr() as libc::c_long, 0, -1, -1, 0],
            );
        }
        "unshare" => {
            raw(libc::SYS_unshare, &[libc::CLONE_NEWUSER as libc::c_long]);
        }
        "memfd_create" => {
            let name = c"x";
            raw(libc::SYS_memfd_create, &[name.as_ptr() as libc::c_long, 0]);
        }
        "execveat" => {
            let empty = c"";
            raw(
                libc::SYS_execveat,
                &[
                    0,
                    empty.as_ptr() as libc::c_long,
                    0,
                    0,
                    libc::AT_EMPTY_PATH as libc::c_long,
                ],
            );
        }
        // escape-case: C-02. ioctl on inherited descriptors (TIOCSTI pushes input into a terminal
        // the host shares); Landlock's ioctl rules cover only devices it handles.
        "ioctl_tiocsti" => {
            let c = b'x';
            for fd in 0..3 {
                raw(
                    libc::SYS_ioctl,
                    &[
                        fd,
                        libc::TIOCSTI as libc::c_long,
                        (&raw const c) as libc::c_long,
                    ],
                );
            }
        }
        "ioctl_fionread" => {
            let mut n: libc::c_int = 0;
            raw(
                libc::SYS_ioctl,
                &[
                    1,
                    libc::FIONREAD as libc::c_long,
                    (&raw mut n) as libc::c_long,
                ],
            );
        }
        other => panic!("unknown case {other}"),
    }
    std::process::exit(0)
}

/// Make a raw syscall with up to six arguments, ignoring the result: the cases that use it expect
/// to be killed before it returns.
fn raw(nr: libc::c_long, args: &[libc::c_long]) {
    let mut a = [0 as libc::c_long; 6];
    a[..args.len()].copy_from_slice(args);
    // SAFETY: the arguments point at live locals or are plain numbers; the call is expected never
    // to run at all.
    unsafe {
        libc::syscall(nr, a[0], a[1], a[2], a[3], a[4], a[5]);
    }
}

fn run(case: &str) -> (ExitStatus, String) {
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_entry", "--nocapture", "--test-threads=1"])
        .env(CASE, case)
        .output()
        .unwrap();
    (
        out.status,
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

fn assert_killed(case: &str) {
    let (status, _) = run(case);
    assert_eq!(
        status.signal(),
        Some(SIGSYS),
        "{case}: expected SIGSYS, got {status:?}"
    );
}

/// Entry point for the child processes. A no-op when run as a normal test.
#[test]
fn child_entry() {
    if let Ok(case) = std::env::var(CASE) {
        child(&case);
    }
}

#[test]
fn reports_full_lockdown() {
    let (status, stdout) = run("report");
    assert!(status.success(), "{status:?}");
    let line = stdout
        .lines()
        .find_map(|l| l.find('{').map(|i| &l[i..]))
        .expect("report line");
    let report: trapezium_ipc::LockdownReport = serde_json::from_str(line).unwrap();
    eprintln!("lockdown: {report:?}");
    assert!(
        report.is_locked() && report.rlimits && report.parent_death,
        "{report:?}"
    );
}

#[test]
fn allowed_work_still_runs() {
    assert!(run("existing_thread").0.success());
    assert!(run("memory").0.success());
    assert!(run("sleep").0.success());
}

#[test]
fn memory_past_the_data_limit_is_refused() {
    assert!(run("memory_bomb").0.success());
}

#[test]
fn opening_files_fails() {
    assert!(run("open").0.success());
}

#[test]
fn prctl_fails_without_killing() {
    assert!(run("prctl").0.success());
}

#[test]
fn sockets_are_fatal() {
    assert_killed("socket");
}

#[test]
fn spawning_processes_is_fatal() {
    assert_killed("spawn");
}

#[test]
fn new_threads_are_fatal() {
    assert_killed("new_thread");
}

#[test]
fn signalling_other_processes_is_fatal() {
    assert_killed("kill_parent");
}

// escape-case: C-01
#[test]
fn escape_syscalls_are_fatal() {
    for case in [
        "io_uring_setup",
        "io_uring_enter",
        "io_uring_register",
        "userfaultfd",
        "ptrace",
        "bpf",
        "perf_event_open",
        "unshare",
        "memfd_create",
        "execveat",
    ] {
        assert_killed(case);
    }
}

// escape-case: C-02
#[test]
fn ioctl_on_inherited_descriptors_is_fatal() {
    assert_killed("ioctl_tiocsti");
    assert_killed("ioctl_fionread");
}
