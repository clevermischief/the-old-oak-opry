# Third-party notices

Opry's [MIT License](LICENSE) covers its own work. The components below retain their respective terms. Product names, service names, and built-in integration icons (`web/{audible,audiobookshelf,libby,librofm,spotify,subsonic}.png`) identify compatibility and remain the trademarks and property of their respective owners.

Clever Mischief licenses the Home Media Contracts specifications, schemas, fixtures, and example programs included in [this copy](contracts/README.md) under the same MIT terms.

## Files in the source tree and Opry executable

The passkey verifier includes the following unmodified components under the [Mozilla Public License 2.0](https://www.mozilla.org/MPL/2.0/). The source distribution includes the [MPL text](licenses/MPL-2.0.txt). Each Linux bundle carries a copy alongside the notice for each covered crate. Download [webauthn-rs 0.6.3](https://static.crates.io/crates/webauthn-rs/webauthn-rs-0.6.3.crate), [webauthn-rs-core 0.6.3](https://static.crates.io/crates/webauthn-rs-core/webauthn-rs-core-0.6.3.crate), [webauthn-rs-proto 0.6.3](https://static.crates.io/crates/webauthn-rs-proto/webauthn-rs-proto-0.6.3.crate), [webauthn-attestation-ca 0.6.3](https://static.crates.io/crates/webauthn-attestation-ca/webauthn-attestation-ca-0.6.3.crate), and [crypto-glue 0.2.3](https://static.crates.io/crates/crypto-glue/crypto-glue-0.2.3.crate). `Cargo.lock` contains each archive's SHA-256 checksum.

Opry uses the Apache-2.0 option for [asn1-rs-impl 0.2.0](https://github.com/rusticata/asn1-rs/tree/a20e5f7319c896737ad0f2557037817b91ad854f/impl) and [kbkdf 0.1.0-rc.1](https://github.com/RustCrypto/KDFs/blob/a163784aa7d04b9496e3fb7afb56ef8fdeb35512/kbkdf/README.md#license). The [Apache text](licenses/Apache-2.0.txt) comes from the asn1-rs workspace. The MPL text comes from the [WebAuthn workspace](https://github.com/kanidm/webauthn-rs/blob/39b46e4a632bccd29b45b12e3aaa28cecbd85c01/LICENSE.md).

| Component | Origin and terms |
| --- | --- |
| Browser sandbox profile | [Playwright v1.62.1](https://github.com/microsoft/playwright/blob/v1.62.1/utils/docker/seccomp_profile.json), Apache-2.0. Opry modified the profile. Keep [seccomp.LICENSE](browser/seccomp.LICENSE) and [seccomp.NOTICE](browser/seccomp.NOTICE) with it. |
| Sound check music | "Love Song [instrumental]" by nene, [OpenGameArt](https://opengameart.org/content/love-song-instrumental), [CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/). [Sound check provenance](sound/README.md) records the source, edits, and checksum. |
| Announcements and cues | The [rendering script](voice/render.py) generates the eleven MP3s in `voice/clips/`. Nine use Opry's text and the Kristin voice, including the countdowns. The script also generates silence and a two-note waiting chime. The synthesizer and voice model are listed below. |
| Rust dependencies | [Cargo.lock](Cargo.lock) pins the inputs. Each dependency retains its own license. For a distributed executable, include the applicable upstream license and notice files for the exact target and feature graph, including native code in dependency crates. |

The Linux bundle includes the [Rust standard library](https://rust-lang.org/policies/licenses/) in the compiled program. See `licenses/rust/COPYRIGHT-library.html` and the accompanying license texts from the build toolchain. `BUILD.json` records the compiler version.

## Prebuilt household image

For releases that include a prebuilt image, the same repository serves an OCI attachment containing `household-source-and-notices.tar` and the CycloneDX software bill of materials, `household.cdx.json`. The browser image has its own repository and attachment, with `browser-source-and-notices.tar` and `browser.cdx.json`. Follow the [verified download procedure](INSTALL.md#prebuilt-household-image) with `--source-output` to retrieve these files by digest and check their hashes. Extract the verified archive into an empty directory for source code, notices and rebuild instructions. Keep each companion available with its matching image when redistributing it. The browser image holds no Google Chrome file: the household's own Docker host adds Chrome.

## Software installed by the container recipes

| Component | Origin and terms |
| --- | --- |
| Native TLS | Rustls uses system OpenSSL on Linux and Windows CNG on Windows. Include the ISC notices from `rustls-webpki 0.103.17` and `untrusted 0.9.0` with prebuilt distributions, alongside the other Rust dependency notices. |
| Debian base and system packages | The recipes use Debian Bookworm. Preserve package copyright files under `/usr/share/doc` and license texts under `/usr/share/common-licenses`. [Debian license information](https://www.debian.org/legal/licenses/) |
| FFmpeg | The audited Debian Bookworm build, `7:5.1.9-0+deb12u1`, reports GNU GPL v2 or later. Opry invokes the executable as a separate process. Preserve Debian's FFmpeg notice and provide matching source when distributing the binary in an image. [FFmpeg licensing](https://ffmpeg.org/legal.html) · [Debian source](https://sources.debian.org/src/ffmpeg/7%3A5.1.9-0%2Bdeb12u1/) |
| Piper and its bundled components | [piper-tts 1.4.2](https://pypi.org/project/piper-tts/1.4.2/) is GPL-3.0-or-later. Preserve the wheel's notices and provide corresponding source for the code shipped in the exact wheel, including bundled components such as eSpeak NG and their build inputs. [Piper source v1.4.2](https://github.com/OHF-Voice/piper1-gpl/tree/v1.4.2) |
| ONNX Runtime and other Python packages | [ONNX Runtime](https://github.com/microsoft/onnxruntime/blob/main/LICENSE) is MIT with [third-party notices](https://github.com/microsoft/onnxruntime/blob/main/ThirdPartyNotices.txt). Preserve the files shipped in the exact installed wheels and inventory transitive dependencies separately. The runtime recipe pins `onnxruntime==1.32.0` and `piper-tts==1.4.2`, with transitive versions resolved by pip. |
| Kristin voice model | Bryce Beattie publishes Kristin as public domain. His ONNX download matches the SHA-256 of the pinned model in [Dockerfile](Dockerfile). The bundled JSON changes dataset, audio-quality, and language metadata relative to the creator's JSON. The Dockerfile pins the model, configuration, and model card separately; preserve the card and this attribution. [Creator's downloads and terms](https://brycebeattie.com/files/tts/) · [Piper voice repository](https://huggingface.co/rhasspy/piper-voices/tree/main/en/en_US/kristin/medium) |
| Chromium | The `chromium` browser target installs Debian Chromium. Its notices and corresponding source obligations are package-specific. Use the exact installed version and Debian package copyright file. [Debian Chromium source](https://sources.debian.org/src/chromium/) |
| Google Chrome | The `stock-chrome` target downloads the complete executable from Google for the user's own local build. The `household-browser` target it starts from reads only that package's dependency list and holds none of its files. Exclude that executable, its package, and all layers containing it from Opry downloads and registries. Google's terms grant a personal license and restrict redistribution, subject to separate terms for open-source components. [Chrome additional terms](https://www.google.com/chrome/terms/) · [Google software terms](https://policies.google.com/terms) |

## Release artifacts

- **Linux Compose bundle.** Contains Opry's executables and installation files. `BUILD.json` lists the crates Cargo compiled for the build (including build-time dependencies) and identifies the bundled SQLite source. See `licenses/` for the collected crate notices; the [SQLite dedication](https://sqlite.org/copyright.html) covers SQLite itself. Docker fetches the runtime packages, voice model, and optional Chrome package during the household's local installation.
- **Public Git and source archives.** Include this file, Opry's MIT License, and the notices and license texts identified for any vendored files. Keep third-party binaries, household profiles, and cached downloads out of the source archive.
- **Standalone executables.** Build from the public tag, inventory the linked dependency graph, and attach the corresponding upstream terms and notices. Embedded assets retain the attributions above. A standalone executable does not include FFmpeg or the browser.
- **Prebuilt runtime or Chromium images.** Before distributing any container image, inventory all installed packages and their exact source versions, preserve in-image notices, and provide corresponding source for copyleft components, including Debian patches and build scripts. [GPL v2, section 3](https://www.debian.org/legal/licenses/gpl2) · [GPL v3, section 6](https://www.gnu.org/licenses/gpl-3.0.html#section6)
- **Disposable test dependencies.** Test scripts may pull independent fixture-server images or use packages installed by the tester; their licenses remain with their vendors' distributions.

## Household browser worker

The `opry-rtc` executable uses [str0m](https://github.com/algesten/str0m) with system OpenSSL. Both Linux bundles include its [lockfile](browser/rtc/Cargo.lock) and dependency notices. The `is`, `str0m-openssl`, and `str0m-proto` crates use the MIT text from their upstream workspace at [6b996d9](https://github.com/algesten/str0m/blob/6b996d994df0f333c943e77fba2cc35ee484cabe/LICENSE-MIT.txt) and [5f2183c](https://github.com/algesten/str0m/blob/5f2183ce7c67117cd1960dfeb11bed11fc188b66/LICENSE-MIT.txt).
