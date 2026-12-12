//! Descriptors the worker inherits from the host app.

#![allow(unsafe_code)]

use std::ffi::c_int;

/// The first descriptor after stdin, stdout (the channel) and stderr.
const FIRST: c_int = 3;
/// How far to go when the open descriptors can't be listed.
const FALLBACK_END: c_int = 65_536;

/// Close every descriptor except stdin, stdout and stderr.
///
/// Rust, Python and Node open files close-on-exec, but other libraries in the host app may not, and
/// then the worker starts with the app's files and connections. The lockdown can't help: it stops
/// the worker from opening things, not from using what's already open.
///
/// Call it before anything else: whatever is open then came from the host.
pub fn close_inherited() {
    // On Linux, a link to `/proc/self/fd`. Collected first, so that closing doesn't disturb the
    // listing; the listing's own descriptor is closed by then, and closing it again does nothing.
    let open: Option<Vec<c_int>> = std::fs::read_dir("/dev/fd").ok().map(|entries| {
        entries
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.parse().ok())
            .filter(|fd| *fd >= FIRST)
            .collect()
    });
    for fd in open.unwrap_or_else(|| (FIRST..FALLBACK_END).collect()) {
        // SAFETY: nothing in this process has opened a descriptor yet, so no owner is left with a
        // closed one. Closing one that isn't open fails without effect.
        unsafe { libc::close(fd) };
    }
}
