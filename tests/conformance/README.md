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
