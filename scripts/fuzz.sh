#!/usr/bin/env bash
# Run one fuzz target on the nightly pinned in fuzz/rust-toolchain.toml.
#
#   scripts/fuzz.sh <target>                     # 60 s, random seed (FUZZ_SECONDS to change)
#   FUZZ_RUNS=1000000 scripts/fuzz.sh <target>   # fixed run count and seed: deterministic (PR gate)
set -euo pipefail
target="${1:?usage: scripts/fuzz.sh <target>}"
cd "$(dirname "$0")/../fuzz"
mkdir -p "corpus/$target"

args=(-print_final_stats=1)
[[ -f "dict/$target.dict" ]] && args+=("-dict=dict/$target.dict")
if [[ -n "${FUZZ_RUNS:-}" ]]; then
  args+=("-runs=$FUZZ_RUNS" "-seed=${FUZZ_SEED:-1}")
else
  args+=("-max_total_time=${FUZZ_SECONDS:-60}")
fi

exec cargo fuzz run --fuzz-dir . "$target" "corpus/$target" "seeds/$target" "regressions/$target" -- "${args[@]}"
