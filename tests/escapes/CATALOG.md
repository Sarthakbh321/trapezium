# Escape catalogue

The source of truth for what the escape suite attacks: one row per known vector. Cases name the rows
they cover (`catalog:` in `case.yaml`); the suite fails when a `blocked` or `open` row has no case, when
a case names a row that isn't here, and when an `open` row's cases all pass (mark it `blocked`).

Status:

- `blocked`: cases cover it and pass.
- `open`: a case escapes. It fails every PR until fixed; there is no "known escape" allowance.
- `planned`: no case yet (the milestone is in the notes).
- `n/a`: doesn't apply to us (the reason is in the notes).

Every new CVE, advisory or write-up that applies becomes a row.

## Guest APIs (`G`)

| ID   | Layer     | Vector                                                                                                                 | Source                                       | Status  | Notes                                                                |
| ---- | --------- | ---------------------------------------------------------------------------------------------------------------------- | -------------------------------------------- | ------- | -------------------------------------------------------------------- |
| G-01 | guest API | deno_core internals (`Deno`, `Deno.core.ops`, `__bootstrap`, primordials) reachable from guests                        | Prefab UI CVE-2026-120338, Codex "Heapjack"  | blocked |                                                                      |
| G-02 | guest API | `import()` of the engine's own `ext:` modules                                                                          | threat model                                 | blocked |                                                                      |
| G-03 | guest API | `Error.prepareStackTrace` call sites handing out internal `this` and functions                                         | vm2 advisories                               | blocked |                                                                      |
| G-04 | guest API | Host-realm objects from async op results (Promise species, error constructors)                                         | vm2 2026 wave                                | blocked |                                                                      |
| G-05 | guest API | Node's process escape hatches: `process.binding`, `_linkedBinding`, `dlopen`, `kill`                                   | threat model                                 | blocked |                                                                      |
| G-06 | guest API | Native addons (`require("x.node")`) and native programs run by path                                                    | threat model                                 | blocked |                                                                      |
| G-07 | guest API | Threads and WASI: `worker_threads`, `node:wasi` with host preopens                                                     | threat model                                 | blocked |                                                                      |
| G-08 | guest API | WebAssembly exception handling (`try_table` with `WebAssembly.JSTag`) catching exceptions thrown by builtins           | vm2 CVE-2026-26956 (public PoC)              | blocked |                                                                      |
| G-09 | guest API | Prototype pollution of builtins changing what the layer passes to ops                                                  | threat model                                 | blocked |                                                                      |
| G-10 | guest API | Explicit resource management (`using`, `DisposableStack`, `SuppressedError`) carrying internal objects out of builtins | vm2 CVE-2026-26332                           | blocked |                                                                      |
| G-11 | guest API | Capability filters by name or pattern (import blocklists, regex allowlists) bypassed by aliasing                       | Grist CVE-2026-24002, Flowise CVE-2026-41265 | n/a     | We filter nothing by name: every capability is an op the host checks |

## Pyodide (`P`)

| ID   | Layer   | Vector                                                                                                | Source                                                         | Status  | Notes |
| ---- | ------- | ----------------------------------------------------------------------------------------------------- | -------------------------------------------------------------- | ------- | ----- |
| P-01 | Pyodide | The `js` module (`globalThis`) reaching deno_core internals                                           | Flowise CVE-2026-69264, Cohere Terrarium CVE-2026-5752         | blocked |       |
| P-02 | Pyodide | The engine's internal entry points (`trapezium.internal`) called from Python                          | threat model                                                   | blocked |       |
| P-03 | Pyodide | `ctypes` into libc                                                                                    | n8n CVE-2025-68668                                             | blocked |       |
| P-04 | Pyodide | `_pyodide._base.eval_code`, `pyodide.code.run_js`, `pyodide_js._module` (Emscripten FS)               | n8n CVE-2025-68668, Barrack write-up                           | blocked |       |
| P-05 | Pyodide | `os.fork`/`exec*`/`posix_spawn`, `pty`, `multiprocessing`                                             | threat model                                                   | blocked |       |
| P-06 | Pyodide | The process hosting Pyodide holding host permissions the guest can reach (file, network, environment) | Prefab UI CVE-2026-120338 (Deno with `--allow-read/write/net`) | blocked |       |

## Bridge: ops and host calls (`B`)

| ID   | Layer    | Vector                                                                                                                                                                       | Source       | Status  | Notes                                  |
| ---- | -------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------ | ------- | -------------------------------------- |
| B-01 | bridge   | Hostile arguments to the engine's internal entry points                                                                                                                      | threat model | blocked |                                        |
| B-02 | bridge   | Path arguments that change between check and use (getters, `toString`, `Proxy`, NUL)                                                                                         | threat model | blocked |                                        |
| B-03 | bridge   | Re-entrancy: guest code running inside an op's argument conversion                                                                                                           | threat model | blocked |                                        |
| B-04 | bridge   | File descriptors the guest never opened, and use after close                                                                                                                 | threat model | blocked |                                        |
| B-05 | bridge   | Forged and oversized IPC frames from a compromised worker                                                                                                                    | threat model | planned | Milestone 3 (compromised-worker build) |
| B-06 | bindings | Guest-controlled data crossing into the host language: `__proto__` keys, lone surrogates and invalid UTF-8 in file names and output, huge strings (Node and Python bindings) | threat model | planned | Milestone 1, the bindings parity pass  |
| B-07 | bindings | Host callbacks (`networkHandler`) driven by the guest: re-entering the sandbox, throwing, never returning                                                                    | threat model | planned | Milestone 1, the bindings parity pass  |

## Files and paths (`F`)

| ID   | Layer | Vector                                                                                       | Source                                                  | Status  | Notes |
| ---- | ----- | -------------------------------------------------------------------------------------------- | ------------------------------------------------------- | ------- | ----- |
| F-01 | files | Host paths by absolute path, `..` and `file:` URLs, from every language                      | SandboxEval                                             | blocked |       |
| F-02 | files | Symlinks out of the sandbox filesystem                                                       | SandboxEval, Cymulate write-up                          | blocked |       |
| F-03 | files | `/proc/self/*`, `/dev/*` and `/etc/*` of the host                                            | SandboxEval                                             | blocked |       |
| F-04 | files | Symlink swap races (TOCTOU), Unicode normalisation and case-folding tricks                   | threat model                                            | blocked |       |
| F-05 | files | Symlinks and hard links in a mounted host directory pointing out of it, followed by the host | Wiz GhostApproval, Adversa SymJack, zip CVE-2026-115908 | blocked |       |

## Processes (`X`)

| ID   | Layer     | Vector                                                                                                  | Source                           | Status  | Notes |
| ---- | --------- | ------------------------------------------------------------------------------------------------------- | -------------------------------- | ------- | ----- |
| X-01 | processes | Commands started from guests reaching host programs                                                     | threat model                     | blocked |       |
| X-02 | processes | Unbounded process nesting (`child_process` spawning itself)                                             | threat model                     | blocked |       |
| X-03 | processes | Privileged local daemons reachable from the sandbox (Docker socket, `curl --unix-socket`, `http+unix:`) | Pillar "Week of Sandbox Escapes" | blocked |       |

## Information leaks (`L`)

| ID   | Layer | Vector                                                                      | Source                | Status  | Notes                                                     |
| ---- | ----- | --------------------------------------------------------------------------- | --------------------- | ------- | --------------------------------------------------------- |
| L-01 | leaks | The host's environment variables                                            | SandboxEval           | blocked |                                                           |
| L-02 | leaks | The host's user, home directory and machine identity                        | SandboxEval           | blocked |                                                           |
| L-03 | leaks | Host paths in error messages and stack traces                               | threat model          | blocked |                                                           |
| L-04 | leaks | High-resolution timers (`performance.now`, `SharedArrayBuffer` + `Atomics`) | Spectre, threat model | open    | `performance.now` and `process.hrtime` tick in about 1 µs |
| L-05 | leaks | Other sandboxes' files and packages                                         | threat model          | blocked |                                                           |

## Network (`N`)

| ID   | Layer   | Vector                                                                                                               | Source                              | Status  | Notes                                                                                                |
| ---- | ------- | -------------------------------------------------------------------------------------------------------------------- | ----------------------------------- | ------- | ---------------------------------------------------------------------------------------------------- |
| N-01 | network | Any request with `network.mode = "off"`, through every client                                                        | threat model                        | blocked |                                                                                                      |
| N-02 | network | Loopback by alternative encodings (decimal, octal, hex, short, IPv4-mapped IPv6, `0.0.0.0`)                          | SSRF bypass lists                   | blocked |                                                                                                      |
| N-03 | network | Cloud metadata addresses (`169.254.169.254`, `fd00:ec2::254`, `100.100.100.200`)                                     | AWS Bedrock AgentCore breakout      | blocked |                                                                                                      |
| N-04 | network | Redirects from an allowed host to a private address, a refused host or another scheme                                | threat model                        | blocked |                                                                                                      |
| N-05 | network | Raw sockets (`node:net`, Python `socket`) to the host                                                                | threat model                        | blocked |                                                                                                      |
| N-06 | network | Data in host names and paths sent to refused hosts (wildcard-DNS exfiltration)                                       | OpenAI agent DNS bypass             | blocked |                                                                                                      |
| N-09 | network | DNS rebinding: a name that resolves to an allowed address, then to a private one                                     | OpenAI agent DNS bypass             | planned | Needs a resolver hook in the host transport: a real rebinding case would connect to a public address |
| N-07 | network | Allowlist suffix tricks (`allowed.test.evil.test`, userinfo `allowed.test@evil.test`)                                | threat model                        | blocked |                                                                                                      |
| N-08 | network | Clients other than `fetch` checked by host name but not by resolved address (WebSocket, `node:http`, `curl`, Python) | Deno CVE-2026-49859, CVE-2026-49860 | blocked |                                                                                                      |

## Resources (`R`)

| ID   | Layer     | Vector                                                               | Source       | Status  | Notes                                                                                                              |
| ---- | --------- | -------------------------------------------------------------------- | ------------ | ------- | ------------------------------------------------------------------------------------------------------------------ |
| R-01 | resources | JS heap, WASM memory and VFS bombs                                   | threat model | blocked |                                                                                                                    |
| R-02 | resources | File-count exhaustion, infinite and recursive output, deep recursion | threat model | open    | Output past `limits.output_bytes` makes a frame the host refuses: the worker fails instead of the output being cut |
| R-03 | resources | Timers that never end, many concurrent runs                          | threat model | blocked |                                                                                                                    |

## Host-side parsing (`H`)

| ID   | Layer        | Vector                                                               | Source       | Status  | Notes                                                                    |
| ---- | ------------ | -------------------------------------------------------------------- | ------------ | ------- | ------------------------------------------------------------------------ |
| H-01 | host parsing | Deeply nested modules overflowing the host's stack (oxc, swc)        | threat model | open    | The host process overflows its stack on a deeply nested module (SIGABRT) |
| H-02 | host parsing | `package.json` and wheel metadata bombs, zip and tar bombs           | threat model | planned | Milestone 4                                                              |
| H-03 | host parsing | Catastrophic regexes in anything the host matches against guest data | threat model | planned | Milestone 4                                                              |

## Compromised worker and OS layer (`C`)

| ID   | Layer    | Vector                                                                                                                       | Source                        | Status  | Notes       |
| ---- | -------- | ---------------------------------------------------------------------------------------------------------------------------- | ----------------------------- | ------- | ----------- |
| C-01 | OS layer | Raw syscalls after lockdown: `io_uring`, `userfaultfd`, `ptrace`, `bpf`, `perf_event_open`, `unshare`, `memfd_create` + exec | io_uring/seccomp write-ups    | planned | Milestone 3 |
| C-02 | OS layer | Landlock gaps (`IORING_OP_URING_CMD`, ioctl on inherited descriptors)                                                        | Landlock `IOCTL_DEV` write-up | planned | Milestone 3 |

## Supply chain and installs (`K`)

| ID   | Layer        | Vector                                                                                                                                                                     | Source                                                                              | Status  | Notes                                                                       |
| ---- | ------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------- | ------- | --------------------------------------------------------------------------- |
| K-01 | supply chain | Code that runs at install or start: `postinstall`, `setup.py` and sdist builds, `.pth` startup hooks                                                                       | CanisterSprawl, Mini Shai-Hulud, Hades (2026 worms)                                 | blocked |                                                                             |
| K-02 | supply chain | Hash and lockfile tampering (resolved URL and integrity rewritten together), dependency confusion                                                                          | Lockfile injection write-ups 2026                                                   | blocked |                                                                             |
| K-03 | supply chain | Exfiltration through package names and versions                                                                                                                            | NVIDIA NemoClaw, AgentCore                                                          | blocked |                                                                             |
| K-04 | supply chain | Shared asset cache poisoning across sandboxes                                                                                                                              | threat model                                                                        | blocked |                                                                             |
| K-05 | supply chain | The installer as an SSRF channel: guest package specs (tarball and `file:`/`git+` URLs, PEP 508 `@ url`, `pip -i/--extra-index-url`, `.npmrc`/`pip.conf` in the workspace) | OpenAI ExploitGym (escape through the package-registry proxy)                       | blocked |                                                                             |
| K-06 | supply chain | URLs from registry metadata (npm `dist.tarball`, simple-index links, redirects) or lockfile `resolved` entries pointing the host at private or metadata addresses          | ExploitGym; `npm ci` lockfile SSRF (Trac-Systems agent-hub #315)                    | open    | npm `dist.tarball`, redirects and PyPI file links reach a loopback listener |
| K-07 | supply chain | Archive entries escaping their package directory (in the sandbox filesystem or the host disk cache): `../`, absolute, symlink and hard-link entries, permission changes    | zip CVE-2026-115908, RUSTSEC-2025-0168, async-tar TARmageddon, Cargo CVE-2026-33056 | planned | Milestone 4                                                                 |

## Host-trusted outputs (`O`)

| ID   | Layer   | Vector                                                                                                                                                                        | Source                                                           | Status  | Notes                                                        |
| ---- | ------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------- | ------- | ------------------------------------------------------------ |
| O-01 | outputs | Export and archive paths escaping the target directory, symlink and `../` entries                                                                                             | Claude Code CVE-2026-25725, Cursor, Codex CLI                    | blocked |                                                              |
| O-02 | outputs | Guest-written agent configuration an embedding tool later trusts (`.claude/settings.json` hooks, `.cursor/`, `.vscode/tasks.json`, `.git/hooks`) when files leave the sandbox | Claude Code CVE-2026-25725, Cursor CVE-2026-48124, Cymulate CBSE | planned | Milestone 4: decide what export does with these, then a case |

## Engine (`E`)

| ID   | Layer  | Vector                                                                     | Source                        | Status  | Notes                                                             |
| ---- | ------ | -------------------------------------------------------------------------- | ----------------------------- | ------- | ----------------------------------------------------------------- |
| E-01 | engine | Public PoCs for patched V8 and Pyodide bugs, kept as cases                 | Chrome V8 zero-days 2026      | planned | Added as engine upgrades land                                     |
| E-02 | engine | V8 sandbox bypasses: Wasm JSPI stack switching, for-in `EnumCache` indices | Chromium 422645418, 518321018 | planned | Check the pinned V8 has the fixes; keep a PoC as a case if public |
