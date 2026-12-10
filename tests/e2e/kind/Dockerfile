# Test image for the kind job. The build context (made by scripts/kind-lockdown.sh) mirrors the
# absolute paths the test binaries were built with, so CARGO_BIN_EXE_* paths still resolve.
FROM ubuntu:24.04@sha256:168a88cc61bdd95c8f871e3903d4e0a525e340c2b28a70dadd6d1503ecc7c391
COPY root/ /
USER 1000:1000
