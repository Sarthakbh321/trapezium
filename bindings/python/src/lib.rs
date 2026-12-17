//! Python binding. Deliberately thin: every function forwards JSON to `trapezium_core::envelope`
//! so Python and Node behave identically. The Python API lives in `python/trapezium`.

use pyo3::prelude::*;

#[pymodule]
mod _native {
    use std::sync::{Arc, mpsc};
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

    /// Run the `trapezium` command line (`args` without the program name) and return its exit
    /// code. `trapezium mcp` serves MCP on stdin and stdout until the client disconnects.
    #[pyfunction]
    #[pyo3(signature = (args, package_dir=None))]
    fn cli_main(py: Python<'_>, args: Vec<String>, package_dir: Option<&str>) -> i32 {
        py.detach(|| trapezium_mcp::cli::main(args, package_dir.map(std::path::Path::new)))
    }

    /// A sandbox slot. Methods release the GIL while the sandbox works and return JSON envelopes.
    #[pyclass(frozen)]
    struct NativeSandbox {
        handle: Handle,
    }

    /// Call the Python handler on a thread of its own (it takes the GIL) and wait at most
    /// `timeout`, as the Node binding does: a handler that never returns fails the guest's request
    /// once the run's time is up, instead of holding the run. Its thread can't be stopped and is
    /// left to finish (or not) on its own. An exception or a malformed return value is the failure
    /// the guest sees.
    fn python_handler(handler: Py<PyAny>) -> NetworkHandler {
        let handler = Arc::new(handler);
        Arc::new(move |head: &str, body: &[u8], timeout: Option<Duration>| {
            let (tx, rx) = mpsc::channel();
            let (handler, head, body) = (Arc::clone(&handler), head.to_owned(), body.to_vec());
            std::thread::Builder::new()
                .name("trapezium-network-handler".into())
                .spawn(move || {
                    let out = Python::attach(|py| {
                        let out = handler
                            .call1(
                                py,
                                (
                                    head.as_str(),
                                    PyBytes::new(py, &body),
                                    timeout.map(|t| t.as_secs_f64()),
                                ),
                            )
                            .map_err(|e| format!("the network handler raised {e}"))?;
                        let (json, bytes) = out
                            .extract::<(String, Bound<'_, PyBytes>)>(py)
                            .map_err(|e| {
                                format!("the network handler returned something else: {e}")
                            })?;
                        Ok((json, bytes.as_bytes().to_vec()))
                    });
                    let _ = tx.send(out);
                })
                .map_err(|e| format!("the network handler couldn't be called: {e}"))?;
            match timeout {
                Some(t) => rx
                    .recv_timeout(t)
                    .map_err(|_| "the network handler timed out".to_owned())?,
                None => rx
                    .recv()
                    .map_err(|_| "the network handler went away".to_owned())?,
            }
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

        /// The agent tools for this sandbox, as a JSON envelope. `host_json` is the host access
        /// (`{"allow_read": [...], "output": ...}`).
        fn tool_specs(&self, py: Python<'_>, host_json: &str) -> String {
            py.detach(|| trapezium_tools::envelope::specs(&self.handle, host_json))
        }

        /// Call an agent tool with JSON arguments. Returns the JSON envelope of its output.
        fn call_tool(
            &self,
            py: Python<'_>,
            name: &str,
            args_json: &str,
            host_json: &str,
        ) -> String {
            py.detach(|| trapezium_tools::envelope::call(&self.handle, name, args_json, host_json))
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
