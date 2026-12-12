# Conformance cases

Language-agnostic test cases. The same files run through the Rust core, the Node binding and the
Python binding, so all three must agree.

Each case is a JSON file:

```json
{
  "description": "what this proves",
  "input": { "...": "options passed to resolveConfig / resolve_config" },
  "expect": { "ok": { "...": "subset the resolved config must contain" } }
}
```

or `"expect": { "error": { "code": "unknown_key", "path": "limits.timeout" } }`.

**Subset match:** objects in `ok` must be contained in the result (extra keys are fine); arrays and
scalars must be equal. Every runner also checks that empty options resolve exactly to
`schema/defaults.json`.

Runners: `crates/core/tests/conformance.rs`, `bindings/node/test/conformance.test.ts`,
`bindings/python/tests/test_conformance.py`.

## Run cases

`cases/run/*.json` drive a real sandbox through each binding's public API (Rust: the core's
`envelope`; Node: `Sandbox`; Python: `Sandbox`), so all three must create, run and fail the same way:

```json
{
  "description": "what this proves",
  "options": { "limits": { "timeout_s": 5 } },
  "needs": ["python"],
  "steps": [
    { "op": "fs.write", "path": "a.txt", "text": "hi" },
    {
      "op": "run",
      "language": "javascript",
      "code": "console.log(1)",
      "expect": { "ok": { "stdout": "1\n", "exit_code": 0 } }
    },
    {
      "op": "fs.read",
      "path": "missing.txt",
      "expect": { "error": { "code": "not_found", "path": "/workspace/missing.txt" } }
    }
  ]
}
```

- **`options`** are merged over the host's: `deterministic: true`, and on hosts without OS lockdown
  (not Linux or macOS) `isolation.minimum: "process"`.
- **`needs`**: `python` skips the case where Pyodide isn't available to that runner.
- **Steps** use the envelope's operations and argument names (`crates/core/src/envelope.rs`):
  `run` (`language`, `code`), `shell` (`script`), `fs.write` (`path`, `text`), `fs.read` (`path`;
  the result is the text), `fs.list`, `fs.stat`, `fs.exists`, `fs.mkdir` (`path`), `fs.remove`
  (`path`, `recursive`), `fs.rename` (`from`, `to`), `install` (`npm`, `pypi`), `info` (the result is
  `{config, lockdown}`), `close`.
- **Results** are compared in the envelope's shape, snake_case: a run is
  `{stdout, stderr, exit_code}` (`duration_ms` is never compared), a stat `{kind, size, modified_ms}`,
  a listing `[{name, kind, size}]`.
- **`expect`**: `{ "ok": value }` matches like the config cases (objects as subsets), and a string
  can be `{ "$contains": "text" }`. `{ "error": { "code", "path" } }` expects the binding's sandbox
  error with that code (and path, when given). A step without `expect` must succeed, and a `run` or `shell` step without one must also
  exit 0.

Runners: `crates/worker/tests/conformance.rs` (it needs the worker binary), and the `run` cases in
`bindings/node/test/conformance.test.ts` and `bindings/python/tests/test_conformance.py`.
