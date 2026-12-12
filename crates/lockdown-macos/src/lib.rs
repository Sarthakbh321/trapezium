//! macOS worker lockdown: a watcher that ends the worker with its parent, rlimits, and a Seatbelt
//! profile ([`PROFILE`]) that denies everything except a short list of system calls. It needs no
//! privileges, entitlements or code signing. See ADR 0032.
//!
//! Called once, after the engine has started (V8 has created its threads) and before any guest code
//! runs. Every step is irreversible. On other platforms this crate is empty.

#![cfg(target_os = "macos")]

mod sys;

use std::io::ErrorKind;

use rustix::io::Errno;
use rustix::process::{Pid, Resource, Rlimit, setrlimit};
use trapezium_ipc::LockdownReport;

/// The Seatbelt profile, in the sandbox profile language.
pub const PROFILE: &str = include_str!("profile.sb");

/// Apply the lockdown to the calling process (all threads). Irreversible.
///
/// Never panics: each failed step is reported as `false` in the returned report, and the host
/// refuses to run guest code if the report doesn't meet `isolation.minimum`.
#[must_use]
pub fn apply() -> LockdownReport {
    // These come first: they need system calls the profile denies.
    let parent_death = parent_death();
    let rlimits = rlimits();
    let seatbelt = seatbelt();
    LockdownReport {
        platform: "macos".into(),
        seatbelt: seatbelt.is_ok(),
        // Part of the profile, which applies as a whole or not at all.
        syscall_filter: seatbelt.is_ok(),
        landlock: "off".into(),
        rlimits,
        parent_death,
        problem: seatbelt.err(),
        ..Default::default()
    }
}

/// The parent's process id. (rustix's `getppid` panics if an outer sandbox denies the call.)
fn parent() -> Option<Pid> {
    let id = std::os::unix::process::parent_id();
    i32::try_from(id).ok().and_then(Pid::from_raw)
}

/// Die with the parent: macOS has no parent-death signal, so a thread waits for the parent to exit.
/// (The channel's end of file isn't enough: a worker busy with guest code doesn't read it.) If the
/// parent is already gone (we were re-parented), exit now.
fn parent_death() -> bool {
    let Some(parent) = parent() else {
        return false;
    };
    let queue = match sys::watch_exit(parent) {
        Ok(queue) => queue,
        Err(Errno::SRCH) => std::process::exit(1),
        Err(_) => return false,
    };
    if self::parent() != Some(parent) {
        std::process::exit(1);
    }
    std::thread::Builder::new()
        .name("parent-watch".into())
        .stack_size(64 * 1024)
        .spawn(move || {
            sys::wait(&queue);
            std::process::exit(1)
        })
        .is_ok()
}

/// No core dumps (they'd write guest memory to disk), no file writes, few descriptors. There's no
/// memory limit here: macOS doesn't enforce `RLIMIT_DATA` on `mmap`, so the host's sampling is the
/// only one.
fn rlimits() -> bool {
    let limit = |resource, n| {
        let limit = Rlimit {
            current: Some(n),
            maximum: Some(n),
        };
        setrlimit(resource, limit).is_ok()
    };
    limit(Resource::Core, 0) && limit(Resource::Fsize, 0) && limit(Resource::Nofile, 64)
}

/// Apply [`PROFILE`], then check that it took effect: the API is deprecated, so a macOS release
/// that turned it into a no-op must not pass for a locked worker.
fn seatbelt() -> Result<(), String> {
    sys::sandbox_init_profile(PROFILE).map_err(|e| {
        format!(
            "macOS refused the Seatbelt sandbox: {e}. A process that already runs in a sandbox \
             (an app in the App Sandbox, a tool that sandboxes the commands it runs) can't add \
             another"
        )
    })?;
    match std::fs::File::open("/") {
        Err(e) if e.kind() == ErrorKind::PermissionDenied => Ok(()),
        _ => Err("macOS accepted the Seatbelt sandbox but doesn't enforce it".into()),
    }
}
