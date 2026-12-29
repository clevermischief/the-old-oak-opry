# Releasing Opry

This guide is for maintainers building, signing, and publishing Linux Compose bundles and source releases.

## Build and verify a Linux Compose bundle

Use a clean checkout of the reviewed release commit on Linux AMD64. Pass `--bundle arm64` to cross-compile the alpha (untested) ARM64 bundle using the pinned Rust image, ARM64 standard library, Debian cross compiler, and ARM64 OpenSSL development headers. First build the [disposable phone image](browser/README.md#check-browser-input) for the installation drill.

The example below builds AMD64; for ARM64 replace the suffix and run the household drill on physical ARM64 hardware when available. The build fetches locked Cargo dependencies, compiles offline in a fresh target directory, and packages the executables and installation files without container images, Chrome, profiles, or local settings. Add `--direct-only` to `check_household.py` for a direct-server-only drill; test the browser on native hardware with the sandbox enabled.

```sh
python3 -B scripts/test_package_linux.py
sh scripts/build-linux.sh --bundle
stage=$(mktemp -d)
(cd dist && sha256sum -c opry-0.1.0-linux-amd64.tar.gz.sha256) &&
  tar -xzf dist/opry-0.1.0-linux-amd64.tar.gz -C "$stage" &&
  (cd "$stage/opry-0.1.0-linux-amd64" && sha256sum -c SHA256SUMS) &&
  python3 -B scripts/check_household.py --install-dir "$stage/opry-0.1.0-linux-amd64"
```

Verify that the commit and both executable hashes in `BUILD.json` match the release. Review the trunk and worker dependency inventories against `licenses/`, embedded assets, and native code. Keep each archive paired with its checksum, and never push local Chrome layers or export builder caches to a public registry.

## Prepare and sign downloads

From a fresh checkout at the exact release tag (`v0.1.0`) and full reviewed commit ID, prepare all unsigned artifacts outside the checkout. No signing credentials are required during build:

```sh
out="$HOME/opry-0.1.0-downloads"
python3 -B scripts/release.py prepare "$reviewed_commit" "$out"
```

Inspect all three archives (`linux-amd64`, `linux-arm64`, and `source.zip`), record their checksums independently, and repeat the household drill with each bundle on a matching host.

On a dedicated, trusted signing workstation (keeping the signing key outside Git, build containers, and CI), verify the digests against your review record and sign only the three approved `.sha256` files using [OpenSSH file signatures](https://man.openbsd.org/ssh-keygen.1):

```sh
(
  cd "$out" &&
  sha256sum opry-0.1.0-linux-amd64.tar.gz | cmp - opry-0.1.0-linux-amd64.tar.gz.sha256 &&
  sha256sum opry-0.1.0-linux-arm64.tar.gz | cmp - opry-0.1.0-linux-arm64.tar.gz.sha256 &&
  sha256sum opry-0.1.0-source.zip | cmp - opry-0.1.0-source.zip.sha256 &&
  ssh-keygen -Y sign -f "$release_key" -n release@theoldoakopry.com \
    opry-0.1.0-linux-amd64.tar.gz.sha256 opry-0.1.0-linux-arm64.tar.gz.sha256 opry-0.1.0-source.zip.sha256
)
```

Verify all nine files (three archives, three `.sha256` files, three `.sha256.sig` files) from the reviewed checkout before publishing and again from a fresh download:

```sh
python3 -B scripts/release.py verify "$reviewed_commit" "$out" --signers "$HOME/.ssh/opry_allowed_signers"
```

Keep a protected offline recovery copy of the signing key and publish its public key and fingerprint through independent channels (see [INSTALL.md](INSTALL.md#choose-an-installation) for the `allowed_signers` format). On key loss or compromise, pause releases, announce the affected fingerprint and versions independently, rotate trusted signers, and re-verify affected downloads from reviewed commits.

## Release checklist

1. Diff the clean candidate against the previous public tag. Review new dependencies, notices, and assets; verify all sample data is fictional and no credentials, profiles, logs, or local settings are present.
2. Align the version across `Cargo.toml`, `Cargo.lock`, and [CHANGELOG.md](CHANGELOG.md). Verify the [integration set manifest](integrations/README.md) matches the embedded definitions. Document supported platforms, known limits, and migration steps.
3. Run CI on the exact commit. From a fresh clone, run the contributor checks, browser fixtures, and a clean [household install](INSTALL.md), testing phone sign-in, speaker playback, restart, backup, and restore. Record any skipped combinations explicitly.
4. Confirm [private vulnerability reporting](SECURITY.md) works and verify redistribution rights, notices, and corresponding source for any prebuilt artifacts.
5. Tag the verified commit, prepare and sign the downloads, publish all verified files together, and verify a fresh download. Keep the previous version and a matching backup available for rollback.
