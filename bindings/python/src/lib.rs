//! Python binding. Deliberately thin: every function forwards JSON to `trapezium_core::envelope`
//! so Python and Node behave identically. The Python API lives in `python/trapezium`.

use pyo3::prelude::*;

#[pymodule]
mod _native {
    use pyo3::prelude::*;

    /// The library version.
    #[pyfunction]
    fn version() -> &'static str {
        trapezium_core::VERSION
    }

    /// Resolve sandbox options (JSON) into the effective config, as a `{ok}` / `{error}` JSON envelope.
    #[pyfunction]
    fn resolve_config(options_json: &str) -> String {
        trapezium_core::envelope::resolve_config(options_json)
    }
}
