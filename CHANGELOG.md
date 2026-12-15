# Changelog

What changed for people who use Trapezium. The Python and npm packages share one version.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org). Before 1.0, any release can change the API.

## [0.1.0-alpha.2] - 2026-12-15

A fix for Linux x64, and clearer errors when the sandbox's process stops.

### Fixed

- **Linux x64:** the sandbox's process was sometimes stopped by its own lockdown, about once in 300 runs,
  when the code waited or slept. The call it used is now allowed. (#13)

### Changed

- When the sandbox's process stops, the error says how, for example "the worker was killed by SIGSYS
  (signal 31): a system call the lockdown doesn't allow". Before, it only said the connection had closed. (#13)

## [0.1.0-alpha.1] - 2026-12-14

The first release: a sandbox for AI agents that you import into your Python or Node app. It's an alpha, so
the API can still change, and it hasn't had an external security audit.

### Added

- **Files:** each sandbox has its own filesystem in memory. Read and write it from your app with `sb.fs`.
- **Shell:** run bash scripts with pipes, `grep`, `sed`, `awk`, `jq`, `find` and about 150 other commands.
- **Python, JavaScript and TypeScript** over the same files, with Python 3.14 from Pyodide and many of Node's
  built-in modules.
- **Packages:** install from npm and PyPI, including numpy, pandas, scikit-learn and matplotlib. Every file is
  checked against its published hash, and install scripts never run.
- **Network access:** off by default. Allow the hosts your agent needs, or answer its requests yourself, for
  example to add credentials the code never sees.
- **Isolation:** code runs in a separate process that the operating system locks down, with seccomp on Linux and
  Seatbelt on macOS. Time, memory, output and storage are limited.
- **Presets** for common setups: `offline`, `strict`, `datascience` and `dev_agent`.

### Platforms

- Linux with glibc 2.28 or later, x64 and arm64
- macOS 26 or later on Apple silicon
- Python 3.10 or later, and Node 20 or later

### Known limits

- No `git`, no `sqlite3` command, and no commands installed by Python packages.
- No packages that need native programs, such as PyTorch, sharp and esbuild. Compiled Python packages work only if
  Pyodide builds them.
- vitest and TypeScript 7's `tsc` don't run yet.
- Sandboxes can't be saved and restored, and directories from your machine can't be mounted.
- The first Python run in a sandbox takes over a second (1.3 s on an Apple silicon Mac). Later runs don't wait.

[What works and what doesn't](https://trapezium-sandbox.github.io/docs/limits) has the full list.
