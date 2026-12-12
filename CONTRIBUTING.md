# Contributing

1. Set up: `nvm use && pnpm install` (Rust is pinned by `rust-toolchain.toml` and installs on first `cargo` run).
2. Branch from `main`: `<type>/<short-description>` (e.g. `feat/network-allowlist`).
3. Commit with [Conventional Commits](https://www.conventionalcommits.org): `type(scope): subject`,
   enforced by a git hook. Scopes are package names (`docs`, `docs-dev`, `docs-kit`) or `core`,
   `bindings`, `repo`, `deps`, `ci`, `release`.
4. Verify: `pnpm check && pnpm check:rust` (`pnpm check` also runs on push).
5. Open a PR using the template, with a Conventional Commit as its title. `main` takes changes only
   through PRs, and all CI checks must pass on a branch that is up to date.
6. Merge by **squash** (the default: the PR title becomes the commit) or by **rebase**, when every commit
   in the PR is worth keeping and has a Conventional Commit message. For a large change, prefer a
   [stack of small PRs](https://docs.github.com/en/pull-requests/reference/stacked-pull-requests).

Read the developer docs first (`pnpm docs:dev`), especially the security model and testing strategy.

## Try it from source

You need [Rust](https://rustup.rs), [uv](https://docs.astral.sh/uv/), [pnpm](https://pnpm.io) and Node
(the version in `.nvmrc`).

```sh
nvm use && pnpm install
pnpm pyodide:fetch                # the Python runtime
pnpm build:native                 # the worker and both bindings
pnpm --filter trapezium-sandbox build  # the TypeScript API
```

- **Python:** run a script from the repo with `uv run --no-sync python app.py`.
- **Node:** in another project, run `npm install /path/to/trapezium/bindings/node`.

On macOS, create sandboxes with `isolation.minimum` set to `"process"`.
