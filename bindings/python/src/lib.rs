//! Python binding. Deliberately thin: every function forwards JSON to `trapezium_core::envelope`
//! so Python and Node behave identically. The Python API lives in `python/trapezium`.

use pyo3::prelude::*;

#[pymodule]
mod _native {
    use pyo3::prelude::*;
    use pyo3::types::PyBytes;
    use trapezium_core::envelope::{self, Handle};

    /// The library version.
    #[pyfunction]
    fn version() -> &'static str {
        trapezium_core::VERSION
    }

    /// Resolve sandbox options (JSON) into the effective config, as a `{ok}` / `{error}` JSON envelope.
    #[pyfunction]
    fn resolve_config(options_json: &str) -> String {
        envelope::resolve_config(options_json)
    }

    /// A sandbox slot. Methods release the GIL while the sandbox works and return JSON envelopes.
    #[pyclass(frozen)]
    struct NativeSandbox {
        handle: Handle,
    }

    #[pymethods]
    impl NativeSandbox {
        #[new]
        fn new() -> Self {
            Self {
                handle: Handle::default(),
            }
        }

        /// Create the sandbox from options (JSON). `package_dir` is where `runtime/` is installed.
        #[pyo3(signature = (options_json, package_dir=None))]
        fn open(&self, py: Python<'_>, options_json: &str, package_dir: Option<&str>) -> String {
            py.detach(|| self.handle.open(options_json, package_dir))
        }

        /// Run one operation (`run`, `install`, `fs.*`, `info`, `close`) with JSON arguments.
        /// Returns the JSON envelope and file bytes (for `fs.read`).
        fn call<'py>(
            &self,
            py: Python<'py>,
            op: &str,
            args_json: &str,
            data: &[u8],
        ) -> (String, Bound<'py, PyBytes>) {
            let out = py.detach(|| self.handle.call(op, args_json, data.to_vec()));
            (out.json, PyBytes::new(py, &out.data))
        }
    }
}
