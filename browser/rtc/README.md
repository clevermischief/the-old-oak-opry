# WebRTC household browser worker

The [household installation](../../INSTALL.md) includes the `opry-rtc` worker and configures both UDP ports through `compose.browser.yaml`. For a manual Linux build, compile both executables from the repository root with the pinned Rust toolchain, `pkg-config`, and OpenSSL development headers, then install them side by side:

```sh
cargo build --locked --release --features webrtc
cargo build --locked --release --manifest-path browser/rtc/Cargo.toml
install -m 755 target/release/opry browser/rtc/target/release/opry-rtc /usr/local/bin/
```

Configure `OPRY_AUTH_MODE=required` with native HTTPS, TLS passthrough, or a verified HTTPS upstream, and set `OPRY_WEBRTC_UDP=<host-lan-ipv4>:50033`. Allow home-network devices (phones, tablets, and computers) to reach that private IPv4 address directly on UDP `50033` and `50034` (one port per simultaneous Browser view) without NAT or port translation. Keep both UDP ports off the public internet.

Open **Browser** from a fresh tab. The device requires a secure context (HTTPS), WebRTC support, and the same home IPv4 address for signaling and UDP. No external relay or discovery service is used. If the worker is missing, a UDP port is blocked, or the channel fails, browser controls remain locked. Close old Browser tabs before upgrading or rolling back.

## Trust boundaries and proxy exception

For private home networks where a trusted HTTPS reverse proxy forwards plain HTTP to Opry, an administrator can explicitly set `OPRY_WEBRTC_HTTP_PROXY` to that single private proxy IP. This requires `OPRY_ENV=home`, `OPRY_TRANSPORT` unset, the proxy listed in `OPRY_TRUSTED_PROXIES`, and an exact HTTPS origin (no trailing slash) in `OPRY_PUBLIC_URL`. The proxy must preserve `Host` and `Origin`, overwrite `X-Forwarded-Proto` and `X-Forwarded-For` with single values, and omit `Forwarded`. Note that a terminating HTTP proxy can observe and modify pages, cookies, signaling, and forms; prefer native HTTPS or TLS passthrough.

The trunk verifies the home network boundary and signed-in `Integrations` role before spawning a worker and re-checks authentication, write budgets, and lane controls on every command. The worker communicates over a local pipe with no session headers, enforces ordered sequenced commands, and never replays an uncertain command on reconnect. The trunk stops a worker and frees its slot after 45 seconds without output from it. Audio continues streaming through standard speaker addresses.

## Offline verification

Run worker unit tests with `cargo test --locked --manifest-path browser/rtc/Cargo.toml`. To run the networkless end-to-end fixture, first build the fixture image as described in [Check browser input](../README.md#check-browser-input), then execute from the repository root (append `--home` to also test the reverse-proxy exception):

```sh
docker run --rm --init --network none --security-opt "seccomp=$PWD/browser/seccomp.json" --shm-size=256m \
  -v "$PWD/browser:/check:ro" -v "$PWD/target/release/opry:/usr/local/bin/opry:ro" \
  -v "$PWD/browser/rtc/target/release/opry-rtc:/usr/local/bin/opry-rtc:ro" \
  -e PYTHONPATH=/check --entrypoint /opt/test/bin/python opry-input:fixture -B /check/rtc/check_view.py
```
