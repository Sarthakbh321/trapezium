# Build environment for the Linux packages (`scripts/linux-packages.sh`): AlmaLinux 8 with glibc 2.28, so
# what it links runs on that version and every later one (the manylinux_2_28 tag).
# Both digests are multi-architecture indexes: each machine builds its own architecture's wheel.
FROM rust:1.99-bookworm@sha256:e6f2cff35d0f309acf8433b4f05878ed77092602c5065cc81801177da0bb3a9c AS rust

FROM quay.io/pypa/manylinux_2_28@sha256:0741e10a29ff0a5bbab6ac1a8066c26acaca2e0a29207f044ac3ebdae06a2632
# Only rustup comes from the Rust image; the toolchain is rust-toolchain.toml's, without its extra
# components. Naming it also stops rustup from installing those at run time.
COPY --from=rust /usr/local/cargo/bin /usr/local/cargo/bin
ENV RUSTUP_HOME=/usr/local/rustup \
    RUSTUP_TOOLCHAIN=1.99.0 \
    PATH=/usr/local/cargo/bin:/opt/python/cp310-cp310/bin:$PATH
RUN CARGO_HOME=/usr/local/cargo rustup toolchain install "$RUSTUP_TOOLCHAIN" --profile minimal && chmod -R a+rX "$RUSTUP_HOME"
