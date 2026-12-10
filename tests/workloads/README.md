# Workload corpus

Realistic agent tasks, written as data. They show what share of real agent work runs and what breaks
([roadmap](../../apps/docs-dev/content/docs/roadmap.mdx#workload-corpus)). The runner and the gate
come in phase 2. Until then, `cargo test` (and `cargo xtask workloads`, which also prints the support
summary) checks that every workload is well formed.

One task per `<category>/<name>/workload.yaml`. Binary inputs live next to it in `files/`, made by
`make_fixtures.py` (see its docstring).

## Format

```yaml
description: What the agent is doing, in one line
source: Where the pattern comes from (optional)
tags: [python, pandas] # kebab-case; the support matrix groups by them
packages: # installed through the API before the steps (sb.install)
  npm: [zod]
  pypi: [pandas]
files: # placed through the file API, relative to /workspace
  data.csv: |
    a,b
    1,2
  report.pdf: { fixture: files/report.pdf }
network: # recorded responses; every other request is refused
  - url: https://api.example.com/v1/orders
    status: 200 # default 200
    content_type: application/json
    body: '{"orders": []}' # or fixture: files/orders.json
steps: # one call each, in order, on the same sandbox
  - sh: python main.py # or python:, js:, ts: (code), snapshot: <name>, restore: <name>
    exit: 0 # default 0, nonzero when error is set
    stdout: # also stderr:
      contains: ["done"]
      not_contains: ["Traceback"]
      equals: "exact output\n"
      json: { total: 3 } # stdout parsed as JSON contains this (subset match)
    error: network_denied # the documented error the step must fail with
outputs: # files left behind, re-read on the host by an independent reader
  - path: report.xlsx
    kind: xlsx # text json csv html svg png pdf xlsx pptx docx zip tar
    sheets: [Sales]
    cells: { "Sales!B2": 12 }
    formulas: { "Sales!D5": "=SUM(D2:D4)" }
    charts: 1
expect: supported
```

Output checks per kind: `text` (extracted text contains each string; text, json, csv, html, svg,
pdf and Office files), `pages` (pdf), `slides` (pptx), `sheets`/`cells`/`formulas` (xlsx),
`charts` (xlsx, pptx), `images` (pdf, pptx, docx, xlsx; a minimum), `columns`/`rows` (csv, header
excluded from rows), `width`/`height` (png), `entries` (zip, tar), `json` (json). Documents are
checked by reading them back (page counts, cell values, extracted text), never by comparing bytes.

## Expectations

- `supported`: works today apart from the runner itself. It becomes gating when the runner lands.
  Every `supported` workload was checked by running it through the worker.
- `{unsupported: reason}`: never planned. A step must name the documented `error` it fails with, and
  it must fail fast, never hang or crash. Everything in `expected-unsupported/` is this.
- `{gap: [...]}`: planned but missing. Lists what it waits for:

| Gap                 | Missing                                                                                                                                 | Planned                 |
| ------------------- | --------------------------------------------------------------------------------------------------------------------------------------- | ----------------------- |
| `guest-writes`      | Guests can only read the VFS                                                                                                            | Phase 2, first item     |
| `shell`             | The built-in shell (and `pip`/`npm` from it)                                                                                            | Phase 2                 |
| `package-bins`      | Running a package's `bin` (`npx tsc`, `npm test`)                                                                                       | Phase 2, with the shell |
| `child-process`     | `child_process` / `subprocess` routed to the in-process shell                                                                           | Phase 2, with the shell |
| `pyodide-packages`  | Installing Pyodide's prebuilt packages (numpy, pandas, lxml, Pillow…) through the API; the PyPI installer takes pure-Python wheels only | Phase 2 installer       |
| `node-builtins`     | Node modules beyond the spike's fs/path/buffer/process/url/util (`events`, `stream`, `zlib`, `module`, `http`)                          | Phase 2 Node API layer  |
| `cjs-named-exports` | `import { x } from "cjs-package"`                                                                                                       | Phase 2 Node API layer  |
| `network`           | Guest `fetch`/`requests` through the host allowlist                                                                                     | Phase 2 policy          |
| `snapshots`         | Snapshot and restore of a sandbox                                                                                                       | Phase 2                 |

Documented errors used by `unsupported` workloads (the names the phase 2 errors will take):
`command_not_found`, `no_compatible_wheel`, `native_addon`, `process_spawn_denied`,
`listen_denied`, `network_denied`.

## Adding a workload

Copy a neighbour, keep it to one realistic task, and assert on what the agent would check. Prefer
`gap` over `supported` unless you have run it through the worker. Run `cargo xtask workloads`.
