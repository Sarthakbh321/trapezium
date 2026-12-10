#!/usr/bin/env bash
# Measure the base package size: the release worker binary plus Pyodide's core assets.
#   cargo build --release -p trapezium-worker && pnpm pyodide:fetch && scripts/measure-size.sh
# "Compressed" is deflate -9, close to what a wheel (zip) or npm tarball (gzip) downloads.
# Fails if the compressed base exceeds BUDGET_MB (default 60, phase 1 exit criterion 5). In CI the
# table is also written to the job summary ($GITHUB_STEP_SUMMARY).
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
worker="$root/target/release/trapezium-worker"
pyodide="$root/target/pyodide/314.0.8"
budget_mb="${BUDGET_MB:-60}"
# shellcheck source-path=SCRIPTDIR source=lib/ui.sh
. "$root/scripts/lib/ui.sh"

raw() { wc -c < "$1" | tr -d ' '; }
gz() { gzip -9 -c "$1" | wc -c | tr -d ' '; }
mb() { awk -v b="$1" 'BEGIN { printf "%.1f MB", b / 1000000 }'; }

[ -x "$worker" ] || ui_die "missing $worker (run: cargo build --release -p trapezium-worker)"
[ -f "$pyodide/pyodide.asm.wasm" ] || ui_die "missing Pyodide (run: pnpm pyodide:fetch)"

worker_raw=$(raw "$worker"); worker_gz=$(gz "$worker")
py_raw=0; py_gz=0
for f in pyodide.mjs pyodide.asm.mjs pyodide.asm.wasm python_stdlib.zip pyodide-lock.json; do
  py_raw=$((py_raw + $(raw "$pyodide/$f"))); py_gz=$((py_gz + $(gz "$pyodide/$f")))
done
total_raw=$((worker_raw + py_raw)); total_gz=$((worker_gz + py_gz))
platform="$(uname -s) $(uname -m)"
over=0; [ "$total_gz" -gt $((budget_mb * 1000000)) ] && over=1
verdict=ok; [ "$over" = 1 ] && verdict=err

ui_heading "Base package size · $platform"
UI_RIGHT="2 3" ui_table \
  "Piece|Installed|Compressed" \
  "Worker binary (V8 + engine)|$(mb "$worker_raw")|$(mb "$worker_gz")" \
  "Pyodide core (wasm, JS, stdlib, lock)|$(mb "$py_raw")|$(mb "$py_gz")" \
  "bold:Base|bold:$(mb "$total_raw")|$verdict:$(mb "$total_gz")"

# CI: the same table as Markdown in the job summary.
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  {
    echo "### Base size ($platform)"
    echo
    echo "| Piece | Installed | Compressed |"
    echo "|---|---|---|"
    echo "| Worker binary (V8 + engine) | $(mb "$worker_raw") | $(mb "$worker_gz") |"
    echo "| Pyodide core (wasm, JS, stdlib, lock) | $(mb "$py_raw") | $(mb "$py_gz") |"
    echo "| **Base** | **$(mb "$total_raw")** | **$(mb "$total_gz")** |"
    echo
    [ "$over" = 1 ] && echo "Over the ${budget_mb} MB compressed budget." || echo "Within the ${budget_mb} MB compressed budget."
  } >> "$GITHUB_STEP_SUMMARY"
fi

[ "$over" = 1 ] && ui_die "compressed base $(mb "$total_gz") exceeds the ${budget_mb} MB budget"
ui_ok "within the ${budget_mb} MB compressed budget ($(mb "$total_gz"))"
