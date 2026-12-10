#!/usr/bin/env bash
# Run a command in a Linux container with the repo mounted, under Docker's default seccomp profile.
#   scripts/linux.sh cargo test -p trapezium-worker
# Build output and the cargo registry live in Docker volumes, separate from the host's target/.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
image="trapezium-linux-dev"
docker build -q -t "$image" -f "$root/docker/linux-dev.Dockerfile" "$root/docker" >/dev/null
tty=()
[ -t 0 ] && tty=(-it)
exec docker run --rm ${tty[@]+"${tty[@]}"} \
  -v "$root:/src" -w /src \
  -v trapezium-cargo:/usr/local/cargo/registry \
  -v trapezium-target:/target -e CARGO_TARGET_DIR=/target \
  -e TRZ_PYODIDE_DIR=/src/target/pyodide/314.0.8 \
  -e CARGO_PROFILE_DEV_DEBUG=0 -e CARGO_PROFILE_TEST_DEBUG=0 \
  "$image" "$@"
