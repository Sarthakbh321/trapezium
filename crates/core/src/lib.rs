//! trapezium core: the single source of truth for sandbox behaviour.
//!
//! Bindings (`bindings/python`, `bindings/node`) are thin: they pass JSON in and out of
//! [`envelope`] so both languages get byte-for-byte identical behaviour.

#![forbid(unsafe_code)]

pub mod assets;
pub mod calls;
mod cjs;
pub mod clock;
pub mod config;
pub mod envelope;
pub mod net;
pub mod sandbox;
pub mod worker;

/// The library version, shared by every crate and package.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
