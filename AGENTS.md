# trapezium

An open-source, embeddable sandbox for AI agents: a virtual filesystem (in-memory by default), a
built-in shell, and Python + JavaScript/TypeScript execution with real packages, imported from Python
or Node. No containers, VMs or services. It must **just work**
(no system setup, deploys anywhere) and **security is never traded away**.

## Read first, keep current

- The developer docs in `apps/docs-dev/content/docs/` are the source of truth: requirements (R1–R8),
  architecture, security model, configuration, testing, CI and decisions (ADRs).
- Update the affected dev docs in the same change as the code. Significant decisions get a new ADR
  in `decisions/`. User-visible changes update `apps/docs/content/docs/`.

## Rules

- **Dependencies:** add them with the CLI (`pnpm add --save-catalog`, `cargo add`, `uv add`) so the
  latest version is resolved. Never hand-write version numbers.
- **Determinism:** gating tests never use the network, the real clock or unseeded randomness.
- **Generated files** (`schema/`, `**/generated/`, `_config_types.py`, `registry.lock.json`) come from
  `pnpm gen` (`cargo xtask gen`, plus the Node API layer bundle from `packages/node-api`). Don't
  edit them by hand.
- **Terminal output:** repo scripts and xtask print through the shared helpers (`xtask/src/ui.rs`,
  `scripts/lib/ui.sh`, `scripts/lib/ui.mjs`, `scripts/lib/ui.py`): headings, aligned tables, ✓ / ! / ✗ status lines,
  colour only on a terminal (`NO_COLOR` off, `FORCE_COLOR` / `CLICOLOR_FORCE` on). Machine-readable
  output (Markdown summaries, JSON) stays plain.

## Commands

Run from the repo root with Node from `.nvmrc` (`nvm use`).

| Command                            | What it does                                                                                         |
| ---------------------------------- | ---------------------------------------------------------------------------------------------------- |
| `pnpm install`                     | Install JS dependencies and git hooks (`uv sync` happens in `build:native`)                          |
| `pnpm build:native`                | Build the Node addon and worker (debug), link the runtime, install the Python extension              |
| `pnpm check`                       | `build:native`, then biome, typecheck, Node tests, ruff + pyright + pytest, both docs builds         |
| `pnpm check:rust`                  | `cargo fmt --check`, clippy `-D warnings`, `cargo test`, generated-file drift check                  |
| `pnpm test:conformance`            | The shared conformance cases through Rust, Node and Python                                           |
| `pnpm coverage`                    | Rust, Node and Python coverage; fails under 90% lines                                                |
| `pnpm pyodide:fetch [pkg ...]`     | Download pinned Pyodide (+ packages) into `target/pyodide/` for the engine tests                     |
| `pnpm linux <cmd>`                 | Run a command in a Linux container (default seccomp), e.g. lockdown tests from macOS                 |
| `pnpm size`                        | Base package size (release worker + Pyodide core), fails above 60 MB compressed                      |
| `pnpm wheel:build` / `:test`       | Build this platform's Python wheel (`target/wheels`) / install it in an empty environment and use it |
| `pnpm npm:build` / `:test`         | The same for the npm packages (`target/npm`), with npm and pnpm                                      |
| `pnpm release:prepare <version>`   | Set the version everywhere and draft its `CHANGELOG.md` section (see the Releases dev doc)           |
| `pnpm notices`                     | Regenerate `THIRD_PARTY_LICENSES.txt` after a dependency change (`--check` only checks)              |
| `pnpm fuzz <target>`               | Fuzz a target for 60 s (`FUZZ_RUNS=N` = deterministic PR mode). See `fuzz/README.md`                 |
| `pnpm gen`                         | Regenerate schema, config types, the fixture registry lock and the Node API layer bundle             |
| `pnpm workloads`                   | Validate the workload corpus (`tests/workloads`) and print the support summary                       |
| `pnpm workloads:run [id]`          | Run the supported workloads through the Python API, offline (needs Pyodide, `workloads:fetch`)       |
| `pnpm workloads:run --live [id]`   | The same with packages from the live registries; notes the versions it used                          |
| `pnpm workloads:fetch` / `:lock`   | Download the workloads' pinned packages / pin the versions the last live run used                    |
| `pnpm security`                    | gitleaks, `pnpm audit`, `cargo deny`, pip-audit, actionlint, zizmor                                  |
| `pnpm format`                      | Format everything (biome, rustfmt, ruff). `format:check` only checks                                 |
| `pnpm fix`                         | Format, then auto-fix lint (biome, rustfmt, ruff)                                                    |
| `pnpm docs:dev` / `pnpm docs:user` | Developer docs (:4322) / user docs (:4321)                                                           |
| `pnpm docs:build`                  | Build both docs sites (static)                                                                       |

Scope to one package: `pnpm --filter trapezium-sandbox test`, `uv run --no-sync pytest bindings/python/tests`,
`cargo test -p trapezium-core`.
