//! The calls that need `unsafe`: `sandbox_init`, which no maintained crate wraps on its own, and
//! `kevent`.

#![allow(unsafe_code)]

use std::ffi::{CStr, CString, c_char, c_int};
use std::os::fd::OwnedFd;

use rustix::event::kqueue::{Event, EventFilter, EventFlags, ProcessEvents, kevent, kqueue};
use rustix::io::Errno;

use super::Pid;

// Part of libSystem, which every program links. Declared in `<sandbox.h>`.
unsafe extern "C" {
    fn sandbox_init(profile: *const c_char, flags: u64, errorbuf: *mut *mut c_char) -> c_int;
    fn sandbox_free_error(errorbuf: *mut c_char);
}

/// Apply a Seatbelt profile (its text, not a name) to this process, for good.
pub fn sandbox_init_profile(profile: &str) -> Result<(), String> {
    let profile = CString::new(profile).map_err(|e| e.to_string())?;
    let mut error: *mut c_char = std::ptr::null_mut();
    // SAFETY: `profile` is a NUL-terminated string that outlives the call, and `error` is a valid
    // place for the call to store a message. Flags 0 means `profile` is the profile's text.
    let status = unsafe { sandbox_init(profile.as_ptr(), 0, &raw mut error) };
    if status == 0 {
        return Ok(());
    }
    if error.is_null() {
        return Err(std::io::Error::last_os_error().to_string());
    }
    // SAFETY: on failure `error` is a NUL-terminated string that the call allocated; it's copied
    // before it's freed, once, with the function meant for it.
    unsafe {
        let message = CStr::from_ptr(error).to_string_lossy().trim().to_owned();
        sandbox_free_error(error);
        Err(message)
    }
}

/// A queue that gets an event when `pid` exits.
pub fn watch_exit(pid: Pid) -> Result<OwnedFd, Errno> {
    let queue = kqueue()?;
    let filter = EventFilter::Proc {
        pid,
        flags: ProcessEvents::EXIT,
    };
    let change = Event::new(filter, EventFlags::ADD, std::ptr::null_mut());
    let mut none: [Event; 0] = [];
    // SAFETY: the change names a process, not a file descriptor, so none can be closed under it.
    unsafe { kevent(&queue, &[change], &mut none, None) }?;
    Ok(queue)
}

/// Wait for `queue`'s next event. Returns early only if waiting isn't possible.
pub fn wait(queue: &OwnedFd) {
    let mut events = Vec::with_capacity(1);
    loop {
        // SAFETY: no changes are registered.
        let got = unsafe {
            kevent(
                queue,
                &[],
                rustix::buffer::spare_capacity(&mut events),
                None,
            )
        };
        match got {
            Ok(0) | Err(Errno::INTR) => {}
            Ok(_) | Err(_) => return,
        }
    }
}
