# Fuzzing

[cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) targets. This crate is its own workspace on
the nightly toolchain pinned in `rust-toolchain.toml`; the main workspace stays on stable.

| Path                       | What                                                                      | Committed |
| -------------------------- | ------------------------------------------------------------------------- | --------- |
| `fuzz_targets/<target>.rs` | Thin libFuzzer entry points. The checks live in `trapezium_testkit::fuzz` | yes       |
| `seeds/<target>/`          | Starting inputs                                                           | yes       |
| `regressions/<target>/`    | Minimized inputs that once failed. Replayed forever                       | yes       |
| `dict/<target>.dict`       | Tokens that help the fuzzer build valid inputs                            | yes       |
| `corpus/`, `artifacts/`    | The fuzzer's working corpus and crash files                               | no        |

## Run

```sh
pnpm fuzz resolve_config                       # 60 s, random seed (FUZZ_SECONDS to change)
FUZZ_RUNS=1000000 pnpm fuzz resolve_config     # fixed seed and run count: what the PR gate runs
```

| Target           | Checks                                                                                                       |
| ---------------- | ------------------------------------------------------------------------------------------------------------ |
| `resolve_config` | Config resolution never panics, returns a well-formed envelope, and a resolved config is a fixed point       |
| `host_calls`     | Guest host calls on a small, limited VFS: no panics, limits never exceeded, writes read back, counters match |

| Where                             | How                                                         | Deterministic       |
| --------------------------------- | ----------------------------------------------------------- | ------------------- |
| `cargo test` (every PR)           | Replays seeds, regressions and conformance inputs on stable | yes                 |
| CI `fuzz` job (every PR)          | 1M runs, `-seed=1`, starting from the committed seeds       | yes                 |
| Locally, before touching a parser | `pnpm fuzz <target>` with a time budget and random seed     | no (finds new bugs) |

The stable test `crates/testkit/tests/fuzz_replay.rs` replays every seed, regression and
conformance input through the same checks on every `cargo test`, so PR gates stay deterministic.

## When it finds a crash

1. `cd fuzz && cargo fuzz tmin --fuzz-dir . <target> artifacts/<target>/crash-…` to minimize it.
2. Copy the minimized file to `regressions/<target>/` with a descriptive name.
3. Fix the bug. `cargo test -p trapezium-testkit --test fuzz_replay` proves it.

## Add a target

1. Add the property function to `crates/testkit/src/fuzz.rs` and list it in `TARGETS`.
2. Add `fuzz_targets/<target>.rs` and a `[[bin]]` in `Cargo.toml`.
3. Add `seeds/<target>/` and `regressions/<target>/.gitkeep`. The replay test fails until you do.
