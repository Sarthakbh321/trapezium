#!/usr/bin/env bash
# Build this machine's Linux wheel in a manylinux_2_28 container, or test one in clean images.
#   scripts/linux-wheel.sh build   `pnpm wheel:build` in the container, output in target/wheels
#   scripts/linux-wheel.sh test    install and use that wheel on the oldest and newest systems
# Needs `pnpm pyodide:fetch`. Without much memory, try the process with an unoptimised build (don't
# publish the result): CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_OPT_LEVEL=0
# CARGO_PROFILE_RELEASE_CODEGEN_UNITS=256 CARGO_BUILD_JOBS=1 scripts/linux-wheel.sh build
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source-path=SCRIPTDIR source=lib/ui.sh
. "$root/scripts/lib/ui.sh"

# glibc 2.28 with the oldest Python we support, and current Debian with the newest.
manylinux="quay.io/pypa/manylinux_2_28@sha256:0741e10a29ff0a5bbab6ac1a8066c26acaca2e0a29207f044ac3ebdae06a2632"
images=(
  "$manylinux|/opt/python/cp310-cp310/bin/python"
  "python:3.14-slim@sha256:03d49e06b761277805c529646a538515c22d7b1e2240fc62b704b0e027a2ae2e|python"
)

build() {
  docker build -q -t trapezium-wheel -f "$root/docker/wheel.Dockerfile" "$root/docker" > /dev/null
  # Everything it writes is under target/manylinux, owned by you rather than root.
  local home=/src/target/manylinux
  mkdir -p "$root/target/manylinux"
  docker run --rm --user "$(id -u):$(id -g)" -v "$root:/src" -w /src \
    -e HOME="$home/home" -e CARGO_HOME="$home/cargo" -e CARGO_TARGET_DIR="$home" \
    -e UV_PROJECT_ENVIRONMENT="$home/venv" -e UV_PYTHON=/opt/python/cp310-cp310/bin/python \
    -e GIT_CONFIG_COUNT=1 -e GIT_CONFIG_KEY_0=safe.directory -e GIT_CONFIG_VALUE_0=/src \
    -e CLICOLOR_FORCE -e CARGO_BUILD_JOBS -e CARGO_PROFILE_RELEASE_LTO \
    -e CARGO_PROFILE_RELEASE_OPT_LEVEL -e CARGO_PROFILE_RELEASE_CODEGEN_UNITS \
    trapezium-wheel bash -euc '
      uv sync --quiet --locked --no-install-project --no-install-workspace
      uv run --no-sync python scripts/build-wheel.py'
}

test_wheel() {
  for entry in "${images[@]}"; do
    ui_note "▸ ${entry%%@*}"
    # Docker's defaults, as an unprivileged user without a network: a typical deployment.
    docker run --rm --user 1000:1000 --network none -e CLICOLOR_FORCE \
      -v "$root/scripts:/src/scripts:ro" -v "$root/target/wheels:/src/target/wheels:ro" \
      "${entry%%|*}" "${entry##*|}" /src/scripts/test-wheel.py
  done
}

case "${1:-}" in
  build) build ;;
  test) test_wheel ;;
  *) ui_die "usage: scripts/linux-wheel.sh build|test" ;;
esac
