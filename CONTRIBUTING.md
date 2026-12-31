# Contributing

For suspected security vulnerabilities, follow the [security policy](SECURITY.md) before opening an issue or pull request.

## Prerequisites

- Rust toolchain selected by `rust-toolchain.toml`
- `cargo-deny`
- FFmpeg on `PATH`
- Python 3.11+ and Node.js 22
- On Linux: `pkg-config` and OpenSSL development headers for the Rust builds, and OpenSSH (`ssh-keygen`) for the release tests
- Windows works for local Rust development; the browser agent compiles on Linux only
- Optional for integration and installation fixtures: Docker with Compose v2 and OpenSSL

## Running checks

```sh
cargo fetch --locked
cargo fetch --locked --manifest-path browser/rtc/Cargo.toml
cargo fmt --check
cargo clippy --locked --offline --all-targets -- -D warnings
cargo deny --offline check licenses bans sources
cargo deny --offline --manifest-path browser/rtc/Cargo.toml --config deny.toml check licenses bans sources
cargo test --locked --offline
cargo test --locked --offline --no-default-features
cargo test --locked --offline --manifest-path browser/rtc/Cargo.toml
python3 -B scripts/test_package_linux.py
python3 -B scripts/test_release.py
node scripts/check_hearing.mjs
cargo build --locked --offline
python3 scripts/check_formats.py
python3 scripts/check_direct.py
python3 scripts/check_chapters.py
```

- WebRTC is the default browser transport; `--no-default-features` tests the isolated HTTP comparison driver (for local testing only—never deploy that build).
- `scripts/check_formats.py` exercises a software speaker against a disposable trunk (~5 minutes).
- `scripts/check_direct.py` and `scripts/check_chapters.py` run against local generated fixtures with no household accounts or physical speakers required.

### Optional Docker fixtures

- `python3 scripts/check_music.py` and `python3 scripts/check_files.py` test against disposable media servers in Docker.
- `python3 scripts/check_household.py` rehearses full household setup, persistent addresses, browser startup, and backup restore on temporary loopback Compose projects (run `sh scripts/build-linux.sh` and build the [disposable test browser image](browser/README.md#check-browser-input) first; pass `--install-dir /path/to/extracted-bundle` to verify a bundle).
- See [browser/README.md](browser/README.md) for isolated browser integration fixtures.

## Editing artwork

Open the layered SVGs in Inkscape. Use `assets/app-icon.svg` for the installed app, `web/icon.svg` for the simplified favicon, and `assets/logo-light.svg` and `assets/logo-dark.svg` for the README. Keep the app artwork inside the central 80% diameter circle. The background fills the square.

In **Layers and Objects**, keep each word editable in its own named layer. Use Trebuchet MS Bold for the logo lettering. Keep both themes aligned. Edit the diagram and its smaller record emblem in `assets/architecture.svg`.

Keep the `data-fill` and `data-stroke` attributes linked to color roles in `web/tokens.css`. For interface icons, edit simple shapes within each 24 × 24 layer in `assets/ui-icons.svg`. The layer ID becomes the symbol ID in `web/icons.svg`. The page supplies the stroke.

Restore all layers before saving. Run `python scripts/make_icons.py` with Inkscape on your path or set `INKSCAPE` to its executable. This refreshes the colors, manifest, and interface icons and exports the 180, 192, and 512 px PNGs. Inkscape is only needed to regenerate artwork.

## Codebase map

| Area | Start here |
| --- | --- |
| Device, speaker, and app listeners | `src/frontdoor.rs`, `src/streamdoor.rs`, `src/api.rs`, `src/appdoor.rs`, `src/auth/` |
| Playback engine and storage | `src/trunk/`, `src/direct/`, `src/store/` |
| Browser agent and integrations | `src/browser/`, `browser/`, `integrations/` |
| Web UI (phones, tablets, computers) | `web/`, embedded at compile time by `src/pages.rs` |
| Tests | `tests/suite/common.rs` (manual clock and test encoder); keep log-capture tests in `tests/logs.rs` |

See [ARCHITECTURE.md](ARCHITECTURE.md) for trust boundaries, audio pipeline rules, and storage layout.

## Patch guidelines

- **Test-first regressions:** Keep changes focused. Start with a failing test using synthetic data, loopback ports, and temporary storage, apply the fix, and rerun the relevant suites. Describe the behavior, reproduction, checks run, skipped cases, and any impact on existing addresses or saved state.
- **Rust standards:** Write safe Rust (`unsafe_code = "forbid"`), propagate production errors without `unwrap` or `expect`, and pin direct dependencies with `=`. Keep Rust files within 500 lines, functions within 80 lines and 5 arguments, and cognitive complexity at most 15. Use the trunk's `Clock` for timing rules and release locks before awaiting.
- **Mobile-first UI:** Design for phone viewports first while keeping tablet and desktop layouts clean. Keep scripts and styles local (no external CDNs, no inline styles or scripts), render trunk values as text, define light and dark colors only in `web/tokens.css`, and keep `/s/` and `/api/` out of the service-worker cache. Rebuild after editing `web/`.
- **Integrations:** Put service-specific definitions in `integrations/`, register built-ins in `src/integrations.rs`, place icons in `web/`, and test with a local fixture. Follow [integrations/README.md](integrations/README.md) and keep service names out of generic bridge code and logs.
- **Contracts:** Update the implementation, [contracts](contracts/GUIDE.md), examples, and matching tests together while preserving backward compatibility.
- **Privacy:** Never include real credentials, browser profiles, stream addresses, household logs, listening history, or signed-in screenshots in issues or pull requests.

Maintainers preparing release bundles and signed downloads should follow [RELEASING.md](RELEASING.md).
