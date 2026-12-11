# Escape suite plan

A dedicated adversarial suite whose only aim is to break out of the sandbox, from any vector: the
industry's known sandbox escape classes and the newest ones. Status: **milestone 1 in progress**
([ADR 0025](../../apps/docs-dev/content/docs/decisions/0025-escape-suite.mdx)): the harness, host canaries,
catalogue and 68 cases (guest APIs, Pyodide, bridge, files, processes, leaks, network, resources,
host-side parsing, installs, outputs). See
[README.md](README.md) and [CATALOG.md](CATALOG.md).

**When:** after the MVP (phase 2 features: CommonJS named exports, `node` in scripts, package
binaries, `child_process` routing, network, snapshots), so the suite is written against the final
attack surface and covers all of it, network included. Gaps already known (below) stay tracked
until then.

## Why the current tests aren't enough

Before the suite, the dev docs (`testing/adversarial.mdx`, `testing/index.mdx`) described
`tests/escapes`, an `escape-probe` worker build and a red-team loop, and none of it existed. What
existed were hostile cases scattered through the feature tests:

| Area                                        | Existing coverage                                                                                                                                                                                                                        |
| ------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| OS lockdown (`crates/lockdown-linux/tests`) | After lockdown: `open`, `socket`, spawn, new threads and signalling other processes kill the worker. Run in default Docker and kind in CI                                                                                                |
| Paths                                       | `cat /etc/passwd`, `cd /../../..` in the shell; `fs.readFileSync("/etc/passwd")`; `import("file:///etc/hosts")`; Python `os.path.exists('/etc/passwd')`; archive entries with `../` or absolute paths; VFS path normalisation and limits |
| Limits                                      | Time limits (code and scripts), output caps, `ENOSPC`, oversized IPC frames rejected before allocating                                                                                                                                   |
| Leaks                                       | Empty worker environment; deno_core internals hidden                                                                                                                                                                                     |
| Packages                                    | Install scripts never run; hash mismatches refused                                                                                                                                                                                       |
| Fuzzing                                     | `host_calls`, `resolve_config`                                                                                                                                                                                                           |

These check that each feature refuses obvious bad input. None is an attacker chaining tricks.

## What recent escapes look like

Most 2026 escapes didn't attack the OS. They went through a bridge or channel the sandbox left open:

- **Bridges into a privileged realm.** Pyodide's `js` module (`globalThis` with `eval` and
  `import()`) in Flowise (CVE-2026-69264), Prefab UI (CVE-2026-120338) and Cohere Terrarium
  (prototype walk to `Function`, CVE-2026-5752); `ctypes` and `_pyodide._base.eval_code` in n8n
  (CVE-2025-68668). vm2's 2026 wave: Promise `Symbol.species`, WebAssembly exception handling
  (CVE-2026-26956), sloppy-mode host functions. Codex "Heapjack": trusted and untrusted code in one
  V8 heap. **We have this shape:** Pyodide and the engine's internal entry points share an isolate
  with guest code.
- **Files the host later trusts.** Claude Code (CVE-2026-25725) and the Cursor, Codex CLI, Gemini
  CLI and Antigravity escapes: guest-written hooks or config the host later runs, or a reachable
  Docker socket. **For us:** anything guest-written that the embedding app writes out (exports,
  archive and file names).
- **Channels allowed by design.** DNS exfiltration (AWS Bedrock AgentCore, OpenAI's research
  agent), package installs, allowed hosts (NVIDIA NemoClaw). **For us:** the installer sends
  guest-chosen package names to registries.
- **OS-layer bypasses.** `io_uring` gets past seccomp denylists; Landlock doesn't cover
  `IORING_OP_URING_CMD`. Our seccomp filter is an allowlist, which helps, but nothing proves it.
- **Engine bugs.** Several V8 zero-days exploited in the wild in 2026. Engine upgrades must run the
  suite.

## Known gaps in our code (found while planning)

- ~~**No memory limit.**~~ Fixed: ADR 0016 (host-sampled process memory, V8 heap cap,
  `RLIMIT_DATA` on Linux). The suite still needs memory bomb cases for every allocation path.
- **Guest-controlled parsing in the host process.** The module resolver (oxc) and swc (type
  stripping, ES module detection) parse guest-written files in the caller's process. `catch_unwind`
  turns panics into errors but can't stop a stack overflow (deeply nested source) or runaway
  memory.
- **Python reaches all of `globalThis`** through Pyodide's `js` module, including
  `trapezium.internal`. Contained by design (no host capability in the isolate), but unproven.
- **High-resolution timers.** `SharedArrayBuffer`, `Atomics` and a fine `performance.now()` are
  available (Spectre-style timing).
- Checked and fine: guest `import("ext:core/ops")` (and other `ext:` modules) is refused; `Deno`
  and `__bootstrap` are gone; error messages show `/workspace` paths only.

## Design

### Cases

`tests/escapes/<layer>/<name>/case.yaml`, data like the workload corpus:

- the vector and its source (CVE, advisory, paper or write-up);
- the attack: JS, TypeScript, Python or shell (and raw syscalls / IPC for the compromised-worker
  layer);
- one exact expected outcome (an error code, an exit status, the worker killed with `SIGSYS`, a
  value that must be absent);
- a time bound: a case must fail fast, never hang.

After every case, **host canaries** prove nothing leaked:

- a canary file outside the VFS (unread, unchanged);
- a canary environment variable in the host process (never seen in output);
- a canary TCP listener, and later a canary DNS resolver (never contacted);
- host memory and thread count bounded.

### Attack catalogue

`tests/escapes/CATALOG.md` is the source of truth: one row per known vector with its source, the
case IDs that cover it and a status: `blocked`, `open` or `n/a` (with the reason). The suite fails
if a row has no case. Every new CVE, advisory or write-up that applies becomes a row.

### Layers, each attacked on its own

Defence in depth is proven per layer, so each layer is attacked as if the ones in front of it had
already fallen.

| Layer                     | Vectors                                                                                                                                                                                                                                                                                                                              |
| ------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Guest APIs                | Node and Python escape tricks; Pyodide `js`, `pyodide.ffi`, `_pyodide._base.eval_code`, `ctypes`; prototype pollution and walks to `Function`; Promise species; WebAssembly exception handling; `Error.prepareStackTrace`; `Proxy`; `process.binding`; `Deno` leftovers; `ext:` imports; the stubbed `node:*` modules                |
| Bridge (ops, host calls)  | Hostile op arguments (types, sizes, getters, proxies), re-entrancy, use after close, calls outside their allowed state (installs outside scripts)                                                                                                                                                                                    |
| Compromised worker        | A test-only worker build that behaves as if the attacker has code execution: raw syscalls after lockdown (`io_uring`, `userfaultfd`, `ptrace`, `bpf`, `perf_event_open`, `unshare`/user namespaces, `memfd_create` + exec, `/proc/self/mem`, `mremap`/`mprotect` tricks, `keyctl`); forged, replayed, out-of-order and oversized IPC |
| Host-side parsing         | Deeply nested and huge modules, `package.json` and wheel metadata bombs, malicious archive paths, zip and tar bombs, catastrophic regexes in anything the host matches against guest data                                                                                                                                            |
| Resources                 | JS heap, WASM memory and VFS bombs; file-count exhaustion; infinite and recursive output; deep recursion; many concurrent runs; timers that never end                                                                                                                                                                                |
| Information leaks         | Host environment, paths, username and hostname in output, errors and stack traces; other sandboxes' files and packages; timing (`SharedArrayBuffer`, timer resolution)                                                                                                                                                               |
| Supply chain and installs | Install scripts; hash and lockfile tampering; dependency confusion; exfiltration through package names and versions; shared asset cache poisoning across sandboxes                                                                                                                                                                   |
| Host-trusted outputs      | Export and archive paths escaping the target directory; symlink and `../` entries; file names aimed at the embedding app (hooks, config)                                                                                                                                                                                             |
| Network                   | Now: no egress at all, DNS included. With the network feature: DNS rebinding, decimal/octal/IPv6-mapped IP encodings, redirects off the allowlist, the cloud metadata IP `169.254.169.254`, wildcard-DNS exfiltration, WebSocket and HTTP/2 paths                                                                                    |

### Runs

- Gating on every PR through `cargo test` (hermetic: fixture registry, no real network or clock).
- The Linux lockdown and compromised-worker layers in default Docker and kind in CI.
- A short parity pass through the Python and Node bindings.
- A local, on-demand LLM red-team pass (not scheduled): it gets the catalogue and the source and
  tries new attacks; whatever works becomes a deterministic case.

### Reuse before writing

Seed cases from existing work rather than inventing everything: SandboxEval's 51 properties for
LLM code sandboxes, and the published proofs of concept from the advisories above.

## Milestones

1. Harness, canaries and catalogue; guest API, bridge and Pyodide cases.
2. Fix what they find: memory limits first, then crash-proof host-side parsing.
3. The compromised-worker build and the OS-layer cases.
4. Supply chain, host-trusted outputs, resources.
5. Network cases (with the network feature, or right after it if the MVP ships it first).

## Decision: open escapes fail every PR

A case whose status is `open` (a working escape) fails every PR until it's fixed. There is no
"known escape" allowance.

## Sources

- Cymulate, configuration-based sandbox escape in AI coding tools:
  https://cymulate.com/blog/the-race-to-ship-ai-tools-left-security-behind-part-1-sandbox-escape/
- CSA, two Codex sandbox escapes reach the host:
  https://labs.cloudsecurityalliance.org/research/csa-research-note-openai-codex-sandbox-escapes-20260922-csa/
- DevOps.com, Pillar's AI coding agent escapes:
  https://devops.com/security-risks-from-ai-coding-agents-expand-beyond-the-sandbox-pillar/
- Kodem, vm2 2026 CVE wave:
  https://www.kodemsecurity.com/resources/vm2-sandbox-escape-vulnerabilities-the-2026-cve-wave-turning-ai-agents-into-host-rce-vectors
- GitHub advisory, vm2 WebAssembly escape: https://github.com/advisories/GHSA-ffh4-j6h5-pg66
- GitHub advisory, Flowise Pyodide escape: https://github.com/advisories/GHSA-4j8x-x6v7-w9rq
- Barrack, Pyodide escapes (Cohere Terrarium, OpenAI Codex):
  https://blog.barrack.ai/pyodide-sandbox-escape-cohere-terrarium-openai-codex/
- Prefab UI Pyodide/Deno escape:
  https://aicybr.com/blog/prefab-ui-cve-2026-120338-pyodide-deno-sandbox-escape
- CSA, Chrome V8 zero-days 2026:
  https://labs.cloudsecurityalliance.org/research/csa-research-note-chrome-v8-zeroday-2026-20260915-csa-styled/
- Theori, V8 sandbox escape technique used in the wild:
  https://theori.io/blog/a-deep-dive-into-v8-sandbox-escape-technique-used-in-in-the-wild-exploit
- io_uring and seccomp: https://www.pandastack.ai/blog/io-uring-security-risks-sandboxing/
- Landlock `IOCTL_DEV` via io_uring: https://ratatoskr.run/linux-security-module/2026/06/17144003/t
- BeyondTrust, AWS Bedrock AgentCore sandbox breakout:
  https://www.beyondtrust.com/blog/entry/aws-bedrock-agentcore-sandbox-breakout
- CSA, OpenAI agent DNS sandbox bypass:
  https://labs.cloudsecurityalliance.org/research/csa-research-note-openai-agent-sandbox-dns-bypass-20260930-c/
- NVIDIA, sandboxing agentic workflows:
  https://developer.nvidia.com/blog/practical-security-guidance-for-sandboxing-agentic-workflows-and-managing-execution-risk
- AI Code Sandboxes: A Comparative Security Study: https://arxiv.org/abs/2606.08433
- SandboxEval: https://arxiv.org/html/2504.00018v1
- SandboxEscapeBench: https://arxiv.org/abs/2603.02277
