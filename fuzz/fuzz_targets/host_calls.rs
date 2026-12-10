//! Guest host calls (what a compromised worker could send) against a small, limited VFS: no
//! panics, limits never exceeded, writes read back, counters match the tree. The checks live in
//! `trapezium_testkit::fuzz`.

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    trapezium_testkit::fuzz::host_calls(data);
});
