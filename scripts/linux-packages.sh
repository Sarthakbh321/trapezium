#!/usr/bin/env bash
# Build this machine's Linux packages (the Python wheel and the npm packages) from binaries compiled in
# a manylinux_2_28 container, or test them in clean images.
#   scripts/linux-packages.sh build   output in target/wheels and target/npm
#   scripts/linux-packages.sh test    install and use them on the oldest and newest systems
# Needs `pnpm install` and `pnpm pyodide:fetch`. Without much memory, try the process with an
# unoptimised build (don't publish the result): CARGO_PROFILE_RELEASE_LTO=off CARGO_BUILD_JOBS=1
# CARGO_PROFILE_RELEASE_OPT_LEVEL=0 CARGO_PROFILE_RELEASE_CODEGEN_UNITS=256
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source-path=SCRIPTDIR source=lib/ui.sh
. "$root/scripts/lib/ui.sh"

# glibc 2.28 with the oldest Python and Node we support, and current Debian with the newest.
manylinux="quay.io/pypa/manylinux_2_28@sha256:0741e10a29ff0a5bbab6ac1a8066c26acaca2e0a29207f044ac3ebdae06a2632"
python_images=(
  "$manylinux|/opt/python/cp310-cp310/bin/python"
  "python:3.14-slim@sha256:03d49e06b761277805c529646a538515c22d7b1e2240fc62b704b0e027a2ae2e|python"
)
node_images=(
  "registry.access.redhat.com/ubi8/nodejs-20-minimal@sha256:84f0f604ac8b6c64bae3db1de0682b7028a76c5605dac23eab357bd1ef0a405d"
  "node:26-slim@sha256:d1bc497dd8ceb2b022365a924f667bca16d1cfe64079911ede70f426a8346818"
)

build() {
  docker build -q -t trapezium-packages -f "$root/docker/packages.Dockerfile" "$root/docker" > /dev/null
  # Everything it writes is under target/manylinux, owned by you rather than root.
  local home=/src/target/manylinux
  mkdir -p "$root/target/manylinux"
  docker run --rm --user "$(id -u):$(id -g)" -v "$root:/src" -w /src \
    -e HOME="$home/home" -e CARGO_HOME="$home/cargo" -e CARGO_TARGET_DIR="$home" \
    -e UV_PROJECT_ENVIRONMENT="$home/venv" -e UV_PYTHON=/opt/python/cp310-cp310/bin/python \
    -e GIT_CONFIG_COUNT=1 -e GIT_CONFIG_KEY_0=safe.directory -e GIT_CONFIG_VALUE_0=/src \
    -e CLICOLOR_FORCE -e CARGO_BUILD_JOBS -e CARGO_PROFILE_RELEASE_LTO \
    -e CARGO_PROFILE_RELEASE_OPT_LEVEL -e CARGO_PROFILE_RELEASE_CODEGEN_UNITS \
    trapezium-packages bash -euc '
      uv sync --quiet --locked --no-install-project --no-install-workspace
      uv run --no-sync python scripts/build-wheel.py
      cargo build --release --locked -p trapezium-node'
  # The wheel and the npm package get the same worker.
  node "$root/scripts/build-npm.mjs" --bin-dir "$root/target/manylinux/release"
}

# Docker's defaults, as an unprivileged user without a network: a typical deployment.
clean() {
  ui_note "▸ ${1%%@*}"
  docker run --rm --user 1000:1000 --network none -e CLICOLOR_FORCE \
    -v "$root/scripts:/src/scripts:ro" -v "$root/target/wheels:/src/target/wheels:ro" \
    -v "$root/target/npm:/src/target/npm:ro" "$@"
}

test_packages() {
  for entry in "${python_images[@]}"; do
    clean "${entry%%|*}" "${entry##*|}" /src/scripts/test-wheel.py
  done
  for image in "${node_images[@]}"; do
    clean "$image" node /src/scripts/test-npm.mjs npm
  done
}

case "${1:-}" in
  build) build ;;
  test) test_packages ;;
  *) ui_die "usage: scripts/linux-packages.sh build|test" ;;
esac
