# Workload corpus

Realistic agent tasks, written as data. They show what share of real agent work runs and what breaks
([roadmap](../../apps/docs-dev/content/docs/roadmap.mdx#workload-corpus)). `cargo test` (and
`cargo xtask workloads`, which also prints the support summary) checks that every workload is well
formed; `pnpm workloads:run` runs them.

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

## Running

```sh
pnpm pyodide:fetch && pnpm build:native   # once: the worker and Python runtime
pnpm workloads:run                        # the supported workloads; fails if one doesn't pass
pnpm workloads:run --all                  # also gaps and unsupported ones (never fail the run)
pnpm workloads:run xlsx pdf --verbose     # ids containing "xlsx" or "pdf", with step output
```

The runner (`scripts/run-workloads.py`) gives each workload a fresh `Sandbox` from the Python
binding: it installs the packages (from the real registries, so it needs the network), writes the
files, runs the steps and re-reads the outputs with pypdf, openpyxl, python-docx, python-pptx and
the standard library. Recorded `network` responses are served by a network handler, with the network allowlisted to
their hosts: other hosts are refused by the policy (`network_denied`) and other pages fail. A
workload with a `snapshot` or `restore` step is reported as _blocked_ until the API can drive it. On hosts without OS lockdown
(macOS) it runs with `isolation.minimum = "process"` and says so.

## Expectations

- `supported`: works today. `pnpm workloads:run` fails if one doesn't pass.
- `{unsupported: reason}`: never planned. A step must name the documented `error` it fails with, and
  it must fail fast, never hang or crash. Everything in `expected-unsupported/` is this.
- `{gap: [...]}`: planned but missing. Lists what it waits for:

| Gap                 | Missing                                                                                                        | Planned               |
| ------------------- | -------------------------------------------------------------------------------------------------------------- | --------------------- |
| `shell`             | The built-in shell                                                                                             | Done (phase 2)        |
| `shell-installs`    | `pip install` / `npm install` from the shell                                                                   | Done (phase 2)        |
| `package-bins`      | Running a package's `bin` (`npx tsc`, `npm test`)                                                              | Done (phase 2)        |
| `child-process`     | `child_process` / `subprocess` run as processes in the sandbox                                                 | Done (ADR 0023)       |
| `process-ipc`       | Processes or threads that run alongside their parent and message it (`fork`, `worker_threads`): test pools     | Later                 |
| `pyodide-build`     | A feature Pyodide's own build of a package leaves out (polars without Parquet)                                 | Upstream (Pyodide)    |
| `node-builtins`     | Node modules beyond the spike's fs/path/buffer/process/url/util (`events`, `stream`, `zlib`, `module`, `http`) | Mostly done (phase 2) |
| `cjs-named-exports` | `import { x } from "cjs-package"`                                                                              | Done (phase 2)        |
| `wasi`              | WebAssembly commands through `node:wasi` (TypeScript 7.1's `tsc.wasm` in place of its native `tsc`)            | After TypeScript 7.1  |
| `network`           | Guest `fetch`/`requests` through the host allowlist                                                            | Done (ADR 0022)       |
| `snapshots`         | Snapshot and restore of a sandbox                                                                              | Phase 2               |
| `shell-commands`    | Commands bashkit lacks that agents use (`zcat`)                                                                | With the shell        |
| `npm-cli`           | npm commands beyond install/run/test/start/exec (`npm init -y`, `npm pkg set`)                                 | Phase 2               |
| `python-bins`       | A pip package's own command (`pyflakes`, `black`) on `PATH`; `python -m` works                                 | Phase 2               |
| `git`               | `git` in scripts (bashkit has it behind a feature)                                                             | Phase 2               |
| `sqlite-cli`        | The `sqlite3` command (bashkit has it behind a feature; Python's `sqlite3` works)                              | Phase 2               |

Documented errors used by `unsupported` workloads
([ADR 0020](../../apps/docs-dev/content/docs/decisions/0020-denied-capabilities-name-their-error.mdx)):
`command_not_found`, `no_compatible_wheel`, `native_addon`, `process_spawn_denied`,
`listen_denied`, `network_denied`. A step fails as documented when the sandbox raises the code, or
when it exits nonzero naming the code on stderr (a JS error's `code`, a Python exception's message,
an install error's `(code)`). `command_not_found` is bash's exit 127.

## Adding a workload

Copy a neighbour, keep it to one realistic task, and assert on what the agent would check. Prefer
`gap` over `supported` until `pnpm workloads:run --all <name>` passes it. Run `pnpm workloads` (add
`--markdown` for a Markdown summary).
