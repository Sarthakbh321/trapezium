//! Test helpers shared by every crate. Nothing here ships in a release build.
//!
//! - [`FakeClock`]: a clock that only moves when told to.
//! - [`registry::FixtureRegistry`]: a local npm registry and PyPI index serving the hash-pinned
//!   fixture packages in `tests/fixtures/registry`, so install tests never use the network.
//! - [`fuzz`]: the properties the fuzz targets in `fuzz/` check, shared with the replay test.
//!
//! Planned additions (dev docs → Testing): the escape-suite harness and the deterministic
//! scheduler.

#![forbid(unsafe_code)]

mod clock;
pub mod fuzz;
pub mod registry;

pub use clock::FakeClock;
