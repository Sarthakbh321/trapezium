#!/usr/bin/env bash
# CI, after a Rust cache restore: rust-cache keeps v8's build-script state but not the librusty_v8.a
# that script downloads into <profile dir>/gn_out. On a partial cache hit cargo then skips the
# download and the build fails. For every profile dir under target/ (including cargo-llvm-cov's),
# drop the stale state so the script runs again.
#   scripts/ci-v8-cache-guard.sh
set -euo pipefail
[ -d target ] || exit 0
find target -type d -path '*/build/v8-*' -prune -print 2>/dev/null \
  | sed 's|/build/v8-[^/]*$||' | sort -u | while read -r dir; do
  if [ ! -f "$dir/gn_out/obj/librusty_v8.a" ]; then
    echo "$dir: librusty_v8.a missing from the cache; rerunning v8's build script"
    rm -rf "$dir"/build/v8-* "$dir"/.fingerprint/v8-* "$dir"/deps/libv8-* "$dir"/deps/v8-*
  fi
done
