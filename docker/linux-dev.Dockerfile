# Linux build/test environment for developing on macOS (`scripts/linux.sh`). Runs under Docker's
# default seccomp profile, the same as a typical deployment, so lockdown tests here are meaningful.
FROM rust:1.99-bookworm@sha256:e6f2cff35d0f309acf8433b4f05878ed77092602c5065cc81801177da0bb3a9c
RUN apt-get update \
 && apt-get install -y --no-install-recommends strace \
 && rm -rf /var/lib/apt/lists/*
