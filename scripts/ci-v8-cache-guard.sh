#!/usr/bin/env bash
# CI: after a Rust cache restore, make v8's build script run again if the cache kept its state but
# not the librusty_v8.a it downloads into target/<profile>/gn_out.
#   scripts/ci-v8-cache-guard.sh [profile ...]   (default: debug release)
set -euo pipefail
[ "$#" -gt 0 ] || set -- debug release
for profile in "$@"; do
  dir="target/$profile"
  if compgen -G "$dir/build/v8-*" >/dev/null && ! compgen -G "$dir/gn_out/obj/librusty_v8.a" >/dev/null; then
    echo "$dir: librusty_v8.a missing from the cache; rerunning v8's build script"
    rm -rf "$dir"/build/v8-* "$dir"/.fingerprint/v8-* "$dir"/deps/libv8-* "$dir"/deps/v8-*
  fi
done
