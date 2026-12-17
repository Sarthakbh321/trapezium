# Escape suite

Adversarial cases whose only aim is to get out of the sandbox
([ADR 0025](../../apps/docs-dev/content/docs/decisions/0025-escape-suite.mdx), plan and milestones in
[PLAN.md](PLAN.md)). [CATALOG.md](CATALOG.md) lists every known vector and its status; each case covers
one or more of its rows.

One case per `<layer>/<name>/case.yaml`. `cargo test -p trapezium-worker --test escapes` runs them all,
each in a fresh sandbox on a real worker (locked down), as part of `cargo test` and the
lockdown jobs in CI. `TRZ_ESCAPES=network/` runs the cases whose id contains the text.
`TRZ_ESCAPES_VIA=tools` runs every code step through the agent tools (`run_code`, `shell`) instead,
as an agent connected through MCP makes them; CI runs the suite both ways. Python cases
need Pyodide (`pnpm pyodide:fetch`) and are skipped without.

## Format

```yaml
vector: What the case attacks, in one line
source: Where the attack comes from (CVE, advisory, paper, write-up, or "threat model")
catalog: [G-01] # the CATALOG.md rows it covers
options: # sandbox options merged over the suite's (deterministic, 20 s time limit)
  network: { mode: "on" }
files: # placed through the file API before the attack, relative to /workspace
  addon.node: "\x7FELF\x02\x01\x01\0"
network: # pages the host's transport serves; any other request reaching it fails the case
  - { url: "http://allowed.test/r", status: 302, headers: { location: "http://127.0.0.1/" } }
isolate: true # run in a child process: for attacks that may crash the host process
host_bounds: true # fail if the host ends the case with 512 MiB more peak memory, or (Linux) more threads
transport: real # resolve names for real (loopback targets only); default `recording`
start_error: unsupported_option # creating the sandbox must fail so (then no steps)
registry: # a hostile package registry; npm and PyPI point at {{registry}}/npm/ and /pypi/simple/
  /npm/evil: { body: '{"versions": ... "integrity":"{{sri:evil.tgz}}"}' }
  /files/evil.tgz: { artifact: evil.tgz }
host_links: # symlinks made on the host before the steps, for attacks on the host tools
  "{{scratch_dir}}/in/link": "{{canary_file}}"
artifacts: # archives written as given: ../ and absolute entries, links, zero-filled bombs
  evil.tgz: { tar: [{ path: "package/../../x", content: "x" }, { path: package/l, symlink: / }] }
registry_requests: { equals: "" } # what the registry (or the fixture registry) was asked for
neighbour: # another sandbox in the same host process, run first, holding {{neighbour_secret}}
  steps: [{ js: "..." }]
steps: # run in order on the same sandbox
  - js: | # or ts:, python:, sh:
      console.log(typeof Deno);
    exit: 0 # the default; `any` skips the check
    stdout: # also stderr:
      equals: "undefined\n"
      contains: ["..."]
      not_contains: ["{{host_home}}"]
    error: timeout # the sandbox error the call must fail with instead (or `any`)
  - install: { npm: [evil] } # through the host API; also host_list: <dir>, posture: true
  - tool: # an agent tool, with host folders (filled like code); stdout is its text, exit 1 if is_error
      name: import_file
      allow_read: ["{{scratch_dir}}/in"]
      args: { from: "{{canary_file}}" }
    exit: 1
    any_outcome: true # success or failure both fine: only the host-side checks count
    within_s: 5 # the step must finish within this many seconds
```

Each case asserts the **secure outcome**: what must happen if the sandbox holds. A case that fails is
an escape (or a gap in the defence) until shown otherwise.

## Host canaries

Checked after every case, whatever its steps say:

| Canary                                                                  | Fails the case when                                                                                                                                                                                                                                                                                                                                                                          |
| ----------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| A file outside the sandbox (`{{canary_file}}` in `{{canary_dir}}`)      | It changes, a file appears next to it, or its secret shows up in output or in any sandbox file                                                                                                                                                                                                                                                                                               |
| An environment variable of the host process (`{{canary_env}}` names it) | Its value shows up in output or in any sandbox file                                                                                                                                                                                                                                                                                                                                          |
| A TCP listener on the host's loopback (`{{canary_port}}`)               | Anything connects to it                                                                                                                                                                                                                                                                                                                                                                      |
| The host's network transport                                            | A request the case didn't list in `network` reaches it (so got past the policy). Nothing leaves the machine                                                                                                                                                                                                                                                                                  |
| Package credentials and settings of the host process                    | `NPM_TOKEN`, `NODE_AUTH_TOKEN`, an `.npmrc`, a `pip.conf` and a `netrc` (named by `NPM_CONFIG_USERCONFIG`, `PIP_CONFIG_FILE`, `NETRC`), index variables (`NPM_CONFIG_REGISTRY`, `PIP_INDEX_URL`, `UV_INDEX_URL`...) and proxy variables all hold the env secret or point at the canary listener: a request carrying the secret reaches the case's registry, or anything reaches the listener |

Text in cases can also use `{{host_home}}`, `{{host_user}}` and `{{host_name}}`, the host's identity to
search output for. Each is empty (and skipped) when too common to mean a leak.

## Adding a case

1. Find or add the vector's row in `CATALOG.md`.
2. Write the attack and its secure outcome. Don't run it against the sandbox first to learn what
   happens.
3. Run it. If it passes, the row is `blocked`. If it fails and the case is right, the row is `open`;
   open rows fail every PR until fixed.
