//! Node.js binding. Deliberately thin: every function forwards JSON to `trapezium_core::envelope`
//! so Node and Python behave identically. The TypeScript API lives in `src/index.ts`.

use napi_derive::napi;

/// The library version.
#[napi]
#[must_use]
pub fn version() -> &'static str {
    trapezium_core::VERSION
}

/// Resolve sandbox options (JSON) into the effective config, as a `{ok}` / `{error}` JSON envelope.
#[napi]
#[must_use]
#[allow(clippy::needless_pass_by_value)] // napi passes owned strings across the boundary.
pub fn resolve_config(options_json: String) -> String {
    trapezium_core::envelope::resolve_config(&options_json)
}
