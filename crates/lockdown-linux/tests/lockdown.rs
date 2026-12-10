//! The lockdown really denies what it claims to. Each case re-runs this test binary as a child
//! (`TRZ_LOCKDOWN_CASE=<case>`), which locks itself down and then tries something.

#![cfg(target_os = "linux")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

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
        other => panic!("unknown case {other}"),
    }
    std::process::exit(0)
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
