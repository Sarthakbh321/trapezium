#!/usr/bin/env bash
# Run the worker lockdown tests in a kind cluster, in a namespace enforcing the `restricted` Pod
# Security Standard. Needs a kind cluster (`kind create cluster`), kubectl, and Pyodide fetched.
#   scripts/kind-lockdown.sh
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
dir="$root/tests/e2e/kind"
ctx="$root/target/kind-image"
pyodide="$root/target/pyodide/314.0.8"

# 1. Build the test binaries (and the worker they spawn) on this Linux host.
cargo test --locked -p trapezium-worker -p trapezium-lockdown-linux --no-run --message-format=json \
  | jq -r 'select(.profile.test == true and .executable != null) | .executable' > "$root/target/kind-tests.txt"

# 2. Stage them at their absolute paths, plus Pyodide and the fixture registry (the package tests
#    serve it from memory), and build the image.
rm -rf "$ctx" && mkdir -p "$ctx/root"
stage() { mkdir -p "$ctx/root$(dirname "$1")" && cp -a "$1" "$ctx/root$1"; }
while read -r bin; do stage "$bin"; done < "$root/target/kind-tests.txt"
stage "$root/target/debug/trapezium-worker"
stage "$pyodide"
stage "$root/tests/fixtures/registry"
cp "$root/target/kind-tests.txt" "$ctx/root/tests.txt"
cp "$dir/run-tests.sh" "$ctx/root/run-tests.sh"
printf 'ENV TRZ_PYODIDE_DIR=%s\n' "$pyodide" | cat "$dir/Dockerfile" - > "$ctx/Dockerfile"
docker build -q -t trapezium-lockdown:ci "$ctx"
kind load docker-image trapezium-lockdown:ci

# 3. The namespace really enforces `restricted`: a privileged pod must be rejected.
kubectl apply -f "$dir/namespace.yaml"
if kubectl -n trapezium-restricted run psa-probe --image=trapezium-lockdown:ci --restart=Never \
    --privileged --dry-run=server -o name >/dev/null 2>&1; then
  echo "namespace does not enforce the restricted Pod Security Standard" >&2
  exit 1
fi

# 4. Run the job and wait for it to finish either way.
kubectl -n trapezium-restricted delete job lockdown --ignore-not-found
kubectl apply -f "$dir/job.yaml"
status=""
for _ in $(seq 1 120); do
  status=$(kubectl -n trapezium-restricted get job lockdown \
    -o jsonpath='{.status.conditions[?(@.status=="True")].type}')
  case "$status" in *Complete*|*Failed*) break ;; esac
  sleep 5
done
kubectl -n trapezium-restricted logs job/lockdown || kubectl -n trapezium-restricted describe job lockdown
case "$status" in *Complete*) echo "kind restricted: passed" ;; *) echo "kind restricted: $status" >&2; exit 1 ;; esac
