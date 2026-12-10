#!/usr/bin/env bash
# Measure the base package size: the release worker binary plus Pyodide's core assets.
#   cargo build --release -p trapezium-worker && pnpm pyodide:fetch && scripts/measure-size.sh
# "Compressed" is deflate -9, close to what a wheel (zip) or npm tarball (gzip) downloads.
# Fails if the compressed base exceeds BUDGET_MB (default 60, phase 1 exit criterion 5).
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
worker="$root/target/release/trapezium-worker"
pyodide="$root/target/pyodide/314.0.8"
budget_mb="${BUDGET_MB:-60}"

raw() { wc -c < "$1" | tr -d ' '; }
gz() { gzip -9 -c "$1" | wc -c | tr -d ' '; }
mb() { awk -v b="$1" 'BEGIN { printf "%.1f MB", b / 1000000 }'; }

[ -x "$worker" ] || { echo "missing $worker: cargo build --release -p trapezium-worker" >&2; exit 1; }
[ -f "$pyodide/pyodide.asm.wasm" ] || { echo "missing Pyodide: pnpm pyodide:fetch" >&2; exit 1; }

worker_raw=$(raw "$worker"); worker_gz=$(gz "$worker")
py_raw=0; py_gz=0
for f in pyodide.mjs pyodide.asm.mjs pyodide.asm.wasm python_stdlib.zip pyodide-lock.json; do
  py_raw=$((py_raw + $(raw "$pyodide/$f"))); py_gz=$((py_gz + $(gz "$pyodide/$f")))
done
total_raw=$((worker_raw + py_raw)); total_gz=$((worker_gz + py_gz))

echo "### Base size ($(uname -s) $(uname -m))"
echo
echo "| Piece | Installed | Compressed |"
echo "|---|---|---|"
echo "| Worker binary (V8 + engine) | $(mb "$worker_raw") | $(mb "$worker_gz") |"
echo "| Pyodide core (wasm, JS, stdlib, lock) | $(mb "$py_raw") | $(mb "$py_gz") |"
echo "| **Base** | **$(mb "$total_raw")** | **$(mb "$total_gz")** |"
echo
if [ "$total_gz" -gt $((budget_mb * 1000000)) ]; then
  echo "Compressed base $(mb "$total_gz") exceeds the ${budget_mb} MB budget." >&2
  exit 1
fi
echo "Within the ${budget_mb} MB compressed budget."
