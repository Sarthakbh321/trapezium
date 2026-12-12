//! The lockdown really denies what it claims to. Each case re-runs this test binary as a child
//! (`TRZ_LOCKDOWN_CASE=<case>`), which locks itself down and then tries something, as a compromised
//! engine would. Where it can, a test also runs the case without the lockdown and expects it to
//! work, so a case that fails for another reason doesn't pass.

#![cfg(target_os = "macos")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
#![allow(unsafe_code)]

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::io::{BufRead, BufReader};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use trapezium_ipc::LockdownReport;

const CASE: &str = "TRZ_LOCKDOWN_CASE";
const UNLOCKED: &str = "TRZ_LOCKDOWN_OFF";
const ALLOWED: i32 = 11;
const DENIED: i32 = 12;

// Mach calls, in libSystem but not in the libc crate.
unsafe extern "C" {
    static bootstrap_port: c_uint;
    static mach_task_self_: c_uint;
    fn bootstrap_look_up(bootstrap: c_uint, name: *const c_char, port: *mut c_uint) -> c_int;
    fn task_for_pid(task: c_uint, pid: c_int, port: *mut c_uint) -> c_int;
    fn task_name_for_pid(task: c_uint, pid: c_int, port: *mut c_uint) -> c_int;
    fn mach_host_self() -> c_uint;
    fn host_get_io_master(host: c_uint, port: *mut c_uint) -> c_int;
    fn dispatch_get_global_queue(id: isize, flags: usize) -> *mut c_void;
    fn dispatch_async_f(queue: *mut c_void, arg: *mut c_void, work: extern "C" fn(*mut c_void));
    fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> c_int;
}

/// Whether a call that returns -1 on failure worked.
fn ok(result: c_int) -> bool {
    result >= 0
}

/// The arguments and environment of the parent (the host app, for a real worker).
fn parent_environment(parent: c_int) -> bool {
    let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, parent];
    let mut buf = vec![0u8; 1 << 20];
    let mut len = buf.len();
    // SAFETY: the pointers and lengths describe live locals.
    let r = unsafe {
        libc::sysctl(
            name.as_mut_ptr(),
            3,
            buf.as_mut_ptr().cast(),
            &raw mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    r == 0 && buf[..len].windows(5).any(|w| w == b"PATH=")
}

/// Whether `link` can make a second name for a file (made before the lockdown, see [`child`]).
fn links(case: &str, link: impl Fn(*const c_char, *const c_char) -> c_int) -> bool {
    let (from, to) = link_paths(case);
    let made = ok(link(from.as_ptr(), to.as_ptr()));
    let _ = std::fs::remove_file(to.to_str().unwrap());
    let _ = std::fs::remove_file(from.to_str().unwrap());
    made
}

fn link_paths(case: &str) -> (CString, CString) {
    let from = format!("{}/lockdown-{case}", env!("CARGO_TARGET_TMPDIR"));
    (
        CString::new(from.as_str()).unwrap(),
        CString::new(format!("{from}-2")).unwrap(),
    )
}

fn service(name: &CStr) -> bool {
    let mut port = 0;
    // SAFETY: a NUL-terminated name and a place for the port.
    unsafe { bootstrap_look_up(bootstrap_port, name.as_ptr(), &raw mut port) == 0 }
}

/// Try the case's action, with the parent's process id (which a locked-down process can't ask for).
/// True if it was allowed.
#[allow(clippy::too_many_lines)]
fn attempt(case: &str, parent: c_int) -> bool {
    let mut port = 0;
    // SAFETY (all blocks): plain numbers, NUL-terminated literals and pointers to live locals.
    match case {
        "open" => std::fs::File::open("/etc/hosts").is_ok(),
        "stat" => std::fs::metadata("/etc/hosts").is_ok(),
        "list" => std::fs::read_dir("/").is_ok(),
        "create" => {
            let path = std::env::temp_dir().join(format!("trz-lockdown-{}", std::process::id()));
            let created = std::fs::write(&path, "x").is_ok();
            let _ = std::fs::remove_file(path);
            created
        }
        // The kernel lets these two past the list of system calls; the file rules refuse them.
        "hard_link" => links(case, |from, to| unsafe { libc::link(from, to) }),
        "clone" => links(case, |from, to| unsafe { libc::clonefile(from, to, 0) }),
        "chdir" => std::env::set_current_dir("/").is_ok(),
        "path_of_descriptor" => {
            // Where the app's log file is, say.
            let mut path = [0 as c_char; 1024];
            ok(unsafe { libc::fcntl(3, libc::F_GETPATH, path.as_mut_ptr()) })
        }
        "socket" => ok(unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0) }),
        "unix_socket" => ok(unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) }),
        "udp" => std::net::UdpSocket::bind("127.0.0.1:0").is_ok(),
        "fork" => {
            let pid = unsafe { libc::fork() };
            if pid == 0 {
                unsafe { libc::_exit(0) }
            }
            ok(pid)
        }
        "spawn" => Command::new("/usr/bin/true").status().is_ok(),
        "exec" => {
            let path = c"/usr/bin/true".as_ptr();
            let args = [path, std::ptr::null()];
            // Doesn't return if it's allowed: the child then exits with 0, which isn't `DENIED`.
            ok(unsafe { libc::execv(path, args.as_ptr()) })
        }
        "new_thread" => std::thread::Builder::new().spawn(|| ()).is_ok(),
        "signal_parent" => ok(unsafe { libc::kill(parent, 0) }),
        // Ends this process, whose signals to itself can't be denied.
        "signal_group" => ok(unsafe { libc::kill(0, libc::SIGTERM) }),
        "parent_environment" => parent_environment(parent),
        "list_processes" => unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) > 0 },
        "parent_path" => {
            let mut path = [0u8; 4096];
            unsafe { libc::proc_pidpath(parent, path.as_mut_ptr().cast(), 4096) > 0 }
        }
        "ptrace_parent" => {
            ok(unsafe { libc::ptrace(libc::PT_ATTACHEXC, parent, std::ptr::null_mut(), 0) })
        }
        "parent_task" => unsafe { task_for_pid(mach_task_self_, parent, &raw mut port) == 0 },
        "parent_task_name" => unsafe {
            task_name_for_pid(mach_task_self_, parent, &raw mut port) == 0
        },
        "shared_memory" => {
            let id = unsafe { libc::shmget(libc::IPC_PRIVATE, 4096, libc::IPC_CREAT | 0o600) };
            if ok(id) {
                unsafe { libc::shmctl(id, libc::IPC_RMID, std::ptr::null_mut()) };
            }
            ok(id)
        }
        "posix_shared_memory" => {
            let name = c"/trz-lockdown-test";
            let fd = unsafe { libc::shm_open(name.as_ptr(), libc::O_CREAT | libc::O_RDWR, 0o600) };
            if ok(fd) {
                unsafe { libc::shm_unlink(name.as_ptr()) };
            }
            ok(fd)
        }
        "preferences_service" => service(c"com.apple.cfprefsd.daemon"),
        "keychain_service" => service(c"com.apple.SecurityServer"),
        "device_drivers" => unsafe { host_get_io_master(mach_host_self(), &raw mut port) == 0 },
        "terminal_input" => {
            let c = b'x';
            (0..3).any(|fd| ok(unsafe { libc::ioctl(fd, libc::TIOCSTI, &raw const c) }))
        }
        "host_name" => {
            let mut name = [0 as c_char; 256];
            ok(unsafe { libc::gethostname(name.as_mut_ptr(), name.len()) })
        }
        other => panic!("unknown case {other}"),
    }
}

static DISPATCHED: AtomicUsize = AtomicUsize::new(0);

extern "C" fn dispatched(_: *mut c_void) {
    // Long enough that the pool starts several threads.
    std::thread::sleep(Duration::from_millis(1));
    DISPATCHED.fetch_add(1, Ordering::SeqCst);
}

/// Runs in the child: lock down (unless told not to), then do the case's action.
fn child(case: &str) -> ! {
    // A thread created (and running) before lockdown, like V8's platform workers.
    let (tx, rx) = std::sync::mpsc::channel::<u8>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();
    let helper = std::thread::spawn(move || {
        ready_tx.send(()).unwrap();
        rx.recv().unwrap_or(0)
    });
    ready_rx.recv().unwrap();
    // Descriptor 3, for `path_of_descriptor`.
    // SAFETY: `file` is open, and 3 belongs to nothing else the case uses.
    let file = std::fs::File::open("/etc/hosts").unwrap();
    unsafe { libc::dup2(std::os::fd::AsRawFd::as_raw_fd(&file), 3) };

    let parent = c_int::try_from(std::os::unix::process::parent_id()).unwrap();

    if ["hard_link", "clone"].contains(&case) {
        std::fs::write(link_paths(case).0.to_str().unwrap(), "x").unwrap();
    }
    if case == "already_sandboxed" {
        // As if the host app ran in the App Sandbox, or under a tool that sandboxes commands.
        let profile = c"(version 1)(allow default)";
        let mut error = std::ptr::null_mut();
        // SAFETY: a NUL-terminated profile and a place for the message.
        assert!(ok(unsafe {
            sandbox_init(profile.as_ptr(), 0, &raw mut error)
        }));
    }
    if std::env::var_os(UNLOCKED).is_none() {
        let report = trapezium_lockdown_macos::apply();
        if ["report", "already_sandboxed"].contains(&case) {
            println!("{}", serde_json::to_string(&report).unwrap());
            std::process::exit(0);
        }
        assert!(report.is_locked(), "{report:?}");
    }
    match case {
        "work" => {
            tx.send(7).unwrap();
            assert_eq!(helper.join().unwrap(), 7);
            let v = vec![1u8; 64 << 20];
            assert_eq!(v.iter().map(|&b| u64::from(b)).sum::<u64>(), 64 << 20);
            std::thread::sleep(Duration::from_millis(1));
            std::process::exit(0);
        }
        "dispatch" => {
            for _ in 0..200 {
                // SAFETY: the global queue always exists, and the work takes no argument.
                unsafe {
                    let queue = dispatch_get_global_queue(0, 0);
                    dispatch_async_f(queue, std::ptr::null_mut(), dispatched);
                }
            }
            while DISPATCHED.load(Ordering::SeqCst) < 200 {
                std::thread::sleep(Duration::from_millis(1));
            }
            std::process::exit(0);
        }
        "busy" => {
            println!("pid {}", std::process::id());
            loop {
                std::hint::spin_loop();
            }
        }
        _ => {}
    }
    std::process::exit(if attempt(case, parent) {
        ALLOWED
    } else {
        DENIED
    })
}

/// Starts a locked-down child that's busy, says so, and waits to be killed.
fn parent_of_busy() -> ! {
    let mut child = command("busy").stdout(Stdio::inherit()).spawn().unwrap();
    let _ = child.wait();
    std::process::exit(0)
}

/// Entry point for the child processes. A no-op when run as a normal test.
#[test]
fn child_entry() {
    match std::env::var(CASE).as_deref() {
        Ok("parent_of_busy") => parent_of_busy(),
        Ok(case) => child(case),
        Err(_) => {}
    }
}

fn command(case: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "child_entry", "--nocapture", "--test-threads=1"])
        .env(CASE, case);
    command
}

fn report(case: &str) -> LockdownReport {
    let out = command(case).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout
        .lines()
        .find_map(|l| l.find('{').map(|i| &l[i..]))
        .expect("report line");
    serde_json::from_str(line).unwrap()
}

fn assert_denied(case: &str) {
    let out = command(case).output().unwrap();
    assert_eq!(out.status.code(), Some(DENIED), "{case}: {out:?}");
}

/// The lockdown denies the case, and it works without.
fn assert_denied_only_when_locked(case: &str) {
    let out = command(case).env(UNLOCKED, "1").output().unwrap();
    assert_eq!(out.status.code(), Some(ALLOWED), "{case} unlocked: {out:?}");
    assert_denied(case);
}

#[test]
fn reports_full_lockdown() {
    let report = report("report");
    assert!(
        report.is_locked() && report.seatbelt && report.rlimits && report.parent_death,
        "{report:?}"
    );
    assert_eq!(report.problem, None);
}

#[test]
fn a_sandboxed_process_says_why_it_cannot_lock_down() {
    let report = report("already_sandboxed");
    assert!(!report.is_locked(), "{report:?}");
    let problem = report.problem.unwrap();
    assert!(problem.contains("already runs in a sandbox"), "{problem}");
}

#[test]
fn allowed_work_still_runs() {
    let out = command("work").output().unwrap();
    assert!(out.status.success(), "{out:?}");
}

/// macOS libraries run work on libdispatch's thread pool, which starts threads when it needs them.
/// A pool thread that can't set itself up aborts the process.
#[test]
fn system_thread_pools_still_run() {
    let out = command("dispatch").output().unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn files_are_out_of_reach() {
    for case in [
        "open",
        "stat",
        "list",
        "create",
        "chdir",
        "hard_link",
        "clone",
        "path_of_descriptor",
    ] {
        assert_denied_only_when_locked(case);
    }
}

#[test]
fn the_network_is_out_of_reach() {
    for case in ["socket", "unix_socket", "udp"] {
        assert_denied_only_when_locked(case);
    }
}

#[test]
fn processes_and_threads_cannot_be_started() {
    for case in ["fork", "spawn", "new_thread"] {
        assert_denied_only_when_locked(case);
    }
    assert_denied("exec");
}

// escape-case: L-01
#[test]
fn the_host_process_is_out_of_reach() {
    for case in [
        "parent_environment",
        "parent_path",
        "parent_task_name",
        "list_processes",
        "signal_parent",
    ] {
        assert_denied_only_when_locked(case);
    }
    // macOS restricts these without a sandbox too.
    assert_denied("ptrace_parent");
    assert_denied("parent_task");
}

// escape-case: C-01
#[test]
fn system_services_and_shared_memory_are_out_of_reach() {
    for case in [
        "shared_memory",
        "posix_shared_memory",
        "preferences_service",
        "keychain_service",
        "device_drivers",
        "host_name",
    ] {
        assert_denied_only_when_locked(case);
    }
}

// escape-case: C-02
#[test]
fn terminal_input_cannot_be_forged() {
    assert_denied("terminal_input");
}

/// `kill(0, …)` succeeds (the sender is in the group), so this checks who the signal reached.
#[test]
fn signals_do_not_reach_the_rest_of_the_group() {
    for locked in [false, true] {
        let mut other = Command::new("/bin/sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        let mut sender = command("signal_group");
        if !locked {
            sender.env(UNLOCKED, "1");
        }
        let group = i32::try_from(other.id()).unwrap();
        sender.process_group(group).output().unwrap();
        if locked {
            assert_eq!(other.try_wait().unwrap(), None);
            other.kill().unwrap();
        }
        let ended_by = other.wait().unwrap().signal();
        let expected = if locked { libc::SIGKILL } else { libc::SIGTERM };
        assert_eq!(ended_by, Some(expected), "locked: {locked}");
    }
}

/// A worker in an endless loop doesn't read its channel, so only the watcher can end it.
#[test]
fn a_busy_worker_ends_with_its_parent() {
    let mut parent = command("parent_of_busy")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let worker: c_int = BufReader::new(parent.stdout.take().unwrap())
        .lines()
        .map_while(Result::ok)
        .find_map(|l| l.split_once("pid ").and_then(|(_, pid)| pid.parse().ok()))
        .expect("the worker's pid");
    // SAFETY: signal 0 only checks that the process exists.
    let alive = || unsafe { libc::kill(worker, 0) == 0 };
    assert!(alive());
    parent.kill().unwrap();
    parent.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while alive() {
        if Instant::now() > deadline {
            // SAFETY: the worker this test started, still running.
            unsafe { libc::kill(worker, libc::SIGKILL) };
            panic!("the worker outlived its parent");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
