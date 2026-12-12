#!/usr/bin/env bash
# Run the worker lockdown tests in a kind cluster, in a namespace enforcing the `restricted` Pod
# Security Standard. Needs a kind cluster (`kind create cluster`), kubectl, and Pyodide fetched.
#   scripts/kind-lockdown.sh
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
dir="$root/tests/e2e/kind"
ctx="$root/target/kind-image"
pyodide="$root/target/pyodide/314.0.8"
# shellcheck source-path=SCRIPTDIR source=lib/ui.sh
. "$root/scripts/lib/ui.sh"

# 1. Build the test binaries (and the worker they spawn) on this Linux host.
ui_heading "1/4 Building the lockdown tests"
cargo test --locked -p trapezium-worker -p trapezium-lockdown-linux --no-run --message-format=json \
  | jq -r 'select(.profile.test == true and .executable != null) | .executable' > "$root/target/kind-tests.txt"

ui_ok "$(wc -l < "$root/target/kind-tests.txt" | tr -d ' ') test binaries built"

# 2. Stage them at their absolute paths, plus Pyodide, the fixture registry (the package tests
#    serve it from memory), the escape and conformance cases, and the sources whose
#    `escape-case:` markers cover catalogue rows. The crates are needed anyway: the tests find the
#    repo as `CARGO_MANIFEST_DIR/../..`, which only resolves if `crates/worker` exists.
rm -rf "$ctx" && mkdir -p "$ctx/root"
stage() { mkdir -p "$ctx/root$(dirname "$1")" && cp -a "$1" "$ctx/root$1"; }
while read -r bin; do stage "$bin"; done < "$root/target/kind-tests.txt"
stage "$root/target/debug/trapezium-worker"
stage "$pyodide"
stage "$root/tests/fixtures/registry"
stage "$root/tests/escapes"
stage "$root/tests/conformance"
stage "$root/crates"
stage "$root/bindings/node/test"
stage "$root/bindings/python/tests"
cp "$root/target/kind-tests.txt" "$ctx/root/tests.txt"
cp "$dir/run-tests.sh" "$ctx/root/run-tests.sh"
printf 'ENV TRZ_PYODIDE_DIR=%s\n' "$pyodide" | cat "$dir/Dockerfile" - > "$ctx/Dockerfile"
ui_heading "2/4 Building and loading the test image"
docker build -q -t trapezium-lockdown:ci "$ctx" >/dev/null
kind load docker-image trapezium-lockdown:ci >/dev/null
ui_ok "trapezium-lockdown:ci loaded into kind"

# 3. The namespace really enforces `restricted`: a privileged pod must be rejected.
ui_heading "3/4 Checking the namespace enforces the restricted Pod Security Standard"
kubectl apply -f "$dir/namespace.yaml" >/dev/null
if kubectl -n trapezium-restricted run psa-probe --image=trapezium-lockdown:ci --restart=Never \
    --privileged --dry-run=server -o name >/dev/null 2>&1; then
  ui_die "namespace does not enforce the restricted Pod Security Standard"
fi
ui_ok "a privileged pod is rejected"

# 4. Run the job and wait for it to finish either way.
ui_heading "4/4 Running the tests in a restricted pod"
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
case "$status" in
  *Complete*) ui_ok "kind restricted: every lockdown test passed" ;;
  *) ui_die "kind restricted: the job ended as ${status:-timed out}" ;;
esac
