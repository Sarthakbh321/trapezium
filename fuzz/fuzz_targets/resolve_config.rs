//! Config resolution never panics, always returns a well-formed envelope with a known error code,
//! and a resolved config is a fixed point. The checks live in `trapezium_testkit::fuzz`.

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    trapezium_testkit::fuzz::resolve_config(data);
});
