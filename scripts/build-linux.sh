#!/usr/bin/env sh
# Build the Linux trunk and its WebRTC worker for the Dockerfile.
# Usage: scripts/build-linux.sh [--bundle [amd64|arm64] | --fixture]
#
# Step 1 fetches the crates in Cargo.lock into a Docker volume (network).
# Step 2 builds with no network at all.
set -eu

IMAGE="${OPRY_RUST_IMAGE:-rust:1.99.1-bookworm@sha256:e6f2cff35d0f309acf8433b4f05878ed77092602c5065cc81801177da0bb3a9c}"

cd "$(dirname "$0")/.."
SRC="$(pwd -W 2>/dev/null || pwd)" # Windows path under Git Bash
BUILD_REV="${OPRY_BUILD_REV:-$(git rev-parse --short=12 HEAD 2>/dev/null || echo unknown)}"
case "$#:$*" in
  0:|1:--fixture) ;;
  1:--bundle|2:"--bundle amd64"|2:"--bundle arm64")
    BUILD_REV="$(git rev-parse HEAD)"
    changes="$(git status --porcelain)"
    if [ -n "$changes" ] || [ ! -f ARCHITECTURE.md ] || [ ! -f CHANGELOG.md ]; then
      echo "Build the install bundle from a clean public release checkout." >&2
      exit 1
    fi
    if [ "${2:-amd64}" = arm64 ]; then
      IMAGE="$(docker build --platform linux/amd64 --quiet -f scripts/arm64.Dockerfile scripts)"
      test -n "$IMAGE"
    fi ;;
  *) echo "Usage: sh scripts/build-linux.sh [--bundle [amd64|arm64] | --fixture]" >&2; exit 1 ;;
esac
ARCH="${2:-amd64}"
mkdir -p dist

run() {
  network="$1"
  shift
  # MSYS_NO_PATHCONV stops Git Bash rewriting /src into a Windows path.
  MSYS_NO_PATHCONV=1 docker run --rm --network "$network" \
    -v "$SRC:/src:ro" -v "$SRC/dist:/out" -w /src \
    -v opry-cargo-registry:/usr/local/cargo/registry \
    -v opry-target:/target \
    -e CARGO_TARGET_DIR=/target -e RUSTUP_TOOLCHAIN=1.99.1 \
    -e OPRY_BUILD_REV="$BUILD_REV" -e OPRY_BUNDLE_ARCH="$ARCH" \
    "$IMAGE" "$@"
}

run bridge cargo fetch --locked
if [ "${1:-}" = --fixture ]; then
  # Cargo releases its lock between building the trunk and copying the pair.
  # A concurrent fixture build must never overwrite the protected trunk in that gap.
  run none sh -c 'cargo build --locked --offline --release --no-default-features --target-dir /target/http-fixture &&
    install -Dm755 /target/http-fixture/release/opry /out/fixture/opry'
  exit 0
fi
run bridge cargo fetch --locked --manifest-path browser/rtc/Cargo.toml
if [ "${1:-}" = --bundle ]; then
  run none python3 -B scripts/package_linux.py
  exit 0
fi
run none sh -c 'cargo build --locked --offline --release --features webrtc &&
  cargo build --locked --offline --release --manifest-path browser/rtc/Cargo.toml &&
  cp /target/release/opry /target/release/opry-rtc /out/'
ls -l dist/opry dist/opry-rtc
