#!/usr/bin/env sh
# Lints on Linux in a container. The browser agent (src/browser/) builds only there, so a
# Windows desk never lints it.
# Usage: scripts/lint-linux.sh
#
# The stock Rust image has no clippy, so this adds the component first (network), as well as
# fetching the crates in Cargo.lock. The lint itself runs offline against those crates.
set -eu

IMAGE="${OPRY_RUST_IMAGE:-rust:1.99.1-bookworm@sha256:e6f2cff35d0f309acf8433b4f05878ed77092602c5065cc81801177da0bb3a9c}"

cd "$(dirname "$0")/.."
SRC="$(pwd -W 2>/dev/null || pwd)" # Windows path under Git Bash

# MSYS_NO_PATHCONV stops Git Bash rewriting /src into a Windows path.
# RUSTUP_TOOLCHAIN keeps rustup from fetching the other components rust-toolchain.toml lists.
MSYS_NO_PATHCONV=1 docker run --rm --network bridge \
  -v "$SRC:/src:ro" -w /src \
  -v opry-cargo-registry:/usr/local/cargo/registry \
  -v opry-target:/target \
  -e CARGO_TARGET_DIR=/target -e RUSTUP_TOOLCHAIN=1.99.1 \
  "$IMAGE" sh -c 'rustup component add clippy >/dev/null 2>&1 && cargo fetch --locked && cargo clippy --locked --offline --all-targets -- -D warnings'
