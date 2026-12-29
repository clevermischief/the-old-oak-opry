#!/usr/bin/env sh
# Runs the tests on Linux in a container: the bridge is built for a Linux home server.
# Usage: scripts/test-linux.sh [cargo test args]
#
# Step 1 fetches the crates in Cargo.lock into a Docker volume (network).
# Step 2 builds and tests with no network at all.
# The stock Rust image has no FFmpeg, so OPRY_ALLOW_MISSING_FFMPEG=1 opts the two
# real-encoder tests out explicitly instead of failing silently.
set -eu

IMAGE="${OPRY_RUST_IMAGE:-rust:1.99.1-bookworm@sha256:e6f2cff35d0f309acf8433b4f05878ed77092602c5065cc81801177da0bb3a9c}"

cd "$(dirname "$0")/.."
SRC="$(pwd -W 2>/dev/null || pwd)" # Windows path under Git Bash

run() {
  network="$1"
  shift
  # MSYS_NO_PATHCONV stops Git Bash rewriting /src into a Windows path.
  # RUSTUP_TOOLCHAIN keeps rustup from fetching the extra components rust-toolchain.toml lists.
  MSYS_NO_PATHCONV=1 docker run --rm --network "$network" \
    -v "$SRC:/src:ro" -w /src \
    -v opry-cargo-registry:/usr/local/cargo/registry \
    -v opry-target:/target \
    -e CARGO_TARGET_DIR=/target -e RUSTUP_TOOLCHAIN=1.99.1 \
    -e OPRY_ALLOW_MISSING_FFMPEG=1 \
    "$IMAGE" "$@"
}

run bridge cargo fetch --locked
run none cargo test --locked --offline "$@"
