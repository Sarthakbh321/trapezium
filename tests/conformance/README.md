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

## Tool cases

`cases/tools/*.json` call the agent tools (`crates/tools`, [ADR 0036](../../apps/docs-dev/content/docs/decisions/0036-agent-tools-and-mcp-server.mdx))
on a fresh sandbox, so every surface that offers them returns the same results:

```json
{
  "description": "what this proves",
  "options": {},
  "needs": ["python"],
  "steps": [
    {
      "tool": "shell",
      "args": { "command": "echo hi" },
      "expect": { "text": "exit code 0\n--- stdout ---\nhi", "structured": { "exit_code": 0 } }
    }
  ]
}
```

- **Results** are compared as `{text, structured, is_error}`: `text` joins the call's text parts
  with newlines (images and links aren't part of it), `structured` is the structured result.
- **`expect`**: `is_error` (default `false`), `text` and `structured`, matched like the run cases
  (objects as subsets, `{ "$contains": "..." }` for strings). Arguments that don't match the tool's
  schema are a failed call (`is_error: true`) on every surface.
- `options` and `needs` work as for run cases. The host tools (`import_file`, `save_file`) need host
  folders and are tested in `crates/tools` and the escape suite instead.

Runners: `crates/tools/tests/conformance.rs` (the tools directly) and
`crates/mcp/tests/conformance.rs` (through the MCP server). The bindings' tools API and each
framework adapter add theirs. The Rust runners share `trapezium_testkit::conformance`.
