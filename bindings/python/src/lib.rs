//! Python binding. Deliberately thin: every function forwards JSON to `trapezium_core::envelope`
//! so Python and Node behave identically. The Python API lives in `python/trapezium`.

use pyo3::prelude::*;

#[pymodule]
mod _native {
    use std::sync::Arc;
    use std::time::Duration;

    use pyo3::prelude::*;
    use pyo3::types::PyBytes;
    use trapezium_core::envelope::{self, Handle, NetworkHandler};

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

    /// Call the Python handler from the sandbox's thread (the GIL is taken for the call). An
    /// exception or a malformed return value is the failure the guest sees.
    fn python_handler(handler: Py<PyAny>) -> NetworkHandler {
        Arc::new(move |head: &str, body: &[u8], timeout: Option<Duration>| {
            Python::attach(|py| {
                let out = handler
                    .call1(
                        py,
                        (
                            head,
                            PyBytes::new(py, body),
                            timeout.map(|t| t.as_secs_f64()),
                        ),
                    )
                    .map_err(|e| format!("the network handler raised {e}"))?;
                let (json, bytes) = out
                    .extract::<(String, Bound<'_, PyBytes>)>(py)
                    .map_err(|e| format!("the network handler returned something else: {e}"))?;
                Ok((json, bytes.as_bytes().to_vec()))
            })
        })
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
        /// `network_handler(request_json, body, timeout_s)` returns `(response_json, body)` and
        /// answers guest requests the policy permits in place of the network.
        #[pyo3(signature = (options_json, package_dir=None, network_handler=None))]
        fn open(
            &self,
            py: Python<'_>,
            options_json: &str,
            package_dir: Option<&str>,
            network_handler: Option<Py<PyAny>>,
        ) -> String {
            let handler = network_handler.map(python_handler);
            py.detach(|| self.handle.open_with(options_json, package_dir, handler))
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
