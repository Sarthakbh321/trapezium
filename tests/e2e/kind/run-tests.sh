#!/bin/sh
# Inside the pod: run every test binary listed in /tests.txt. Stops at the first failure.
set -eu
echo "uid=$(id -u) seccomp=$(grep Seccomp: /proc/self/status | tr -s '\t ' ' ') nnp=$(grep NoNewPrivs /proc/self/status | tr -s '\t ' ' ')"
while read -r bin; do
  echo "== $bin"
  "$bin" --nocapture
done < /tests.txt
echo "all lockdown tests passed"
