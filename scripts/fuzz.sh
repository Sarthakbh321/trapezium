#!/usr/bin/env bash
# Run one fuzz target on the nightly pinned in fuzz/rust-toolchain.toml.
#
#   scripts/fuzz.sh <target>                     # 60 s, random seed (FUZZ_SECONDS to change)
#   FUZZ_RUNS=1000000 scripts/fuzz.sh <target>   # fixed run count and seed: deterministic (PR gate)
set -euo pipefail
# shellcheck source-path=SCRIPTDIR source=lib/ui.sh
. "$(dirname "$0")/lib/ui.sh"
target="${1:-}"
[ -n "$target" ] || ui_die "usage: scripts/fuzz.sh <target> (targets: $(find "$(dirname "$0")/../fuzz/fuzz_targets" -name '*.rs' -exec basename {} .rs \; | sort | paste -sd ' ' -))"
cd "$(dirname "$0")/../fuzz"
[ -f "fuzz_targets/$target.rs" ] || ui_die "no fuzz target named $target"
mkdir -p "corpus/$target"

args=(-print_final_stats=1)
[[ -f "dict/$target.dict" ]] && args+=("-dict=dict/$target.dict")
if [[ -n "${FUZZ_RUNS:-}" ]]; then
  args+=("-runs=$FUZZ_RUNS" "-seed=${FUZZ_SEED:-1}")
else
  args+=("-max_total_time=${FUZZ_SECONDS:-60}")
fi

if [[ -n "${FUZZ_RUNS:-}" ]]; then
  ui_heading "Fuzzing $target · $FUZZ_RUNS runs, seed ${FUZZ_SEED:-1} (deterministic)"
else
  ui_heading "Fuzzing $target · ${FUZZ_SECONDS:-60} s, random seed"
fi
log="$(mktemp)"
trap 'rm -f "$log"' EXIT
status=0
cargo fuzz run --fuzz-dir . "$target" "corpus/$target" "seeds/$target" "regressions/$target" \
  -- "${args[@]}" 2>&1 | tee "$log" || status=$?

stat() { awk -v k="stat::$1:" 'index($0, k) == 1 { v = substr($0, length(k) + 1); gsub(/ /, "", v); print v }' "$log"; }
runs=$(stat number_of_executed_units); speed=$(stat average_exec_per_sec)
added=$(stat new_units_added); rss=$(stat peak_rss_mb)
if [ -n "$runs" ]; then
  ui_heading "Fuzz summary · $target"
  UI_RIGHT="2" ui_table "Stat|Value" "Runs|$runs" "Runs per second|$speed" \
    "New corpus inputs|$added" "Peak memory|${rss} MB"
fi
if [ "$status" -ne 0 ]; then
  crash=$(grep -o 'artifacts/[^ ]*' "$log" | tail -1 || true)
  ui_die "fuzzing $target found a failure${crash:+ (input: fuzz/$crash)}; see fuzz/README.md"
fi
ui_ok "no failures in ${runs:-all} runs"
