# Releasing Opry

This guide is for maintainers building, signing, and publishing Linux Compose bundles and source releases.

## Build and verify a Linux Compose bundle

Use a clean checkout of the reviewed release commit on Linux AMD64. Pass `--bundle arm64` to cross-compile the alpha (untested) ARM64 bundle using the pinned Rust image, ARM64 standard library, Debian cross compiler, and ARM64 OpenSSL development headers. First build the [disposable browser test image](browser/README.md#check-browser-input) that stands in for a household device in the installation drill.

The example below builds AMD64; for ARM64 replace the suffix and run the household drill on physical ARM64 hardware when available. The build fetches locked Cargo dependencies, compiles offline in a fresh target directory, and packages the executables and installation files without container images, Chrome, profiles, or local settings. Add `--direct-only` to `check_household.py` for a direct-server-only drill; test the browser on native hardware with the sandbox enabled.

```sh
python3 -B scripts/test_package_linux.py
sh scripts/build-linux.sh --bundle
stage=$(mktemp -d)
(cd dist && sha256sum -c opry-0.1.1-linux-amd64.tar.gz.sha256) &&
  tar -xzf dist/opry-0.1.1-linux-amd64.tar.gz -C "$stage" &&
  (cd "$stage/opry-0.1.1-linux-amd64" && sha256sum -c SHA256SUMS) &&
  python3 -B scripts/check_household.py --install-dir "$stage/opry-0.1.1-linux-amd64"
```

Verify that the commit and both executable hashes in `BUILD.json` match the release. Review the trunk and worker dependency inventories against `licenses/`, embedded assets, and native code. Keep each archive paired with its checksum, and never push local Chrome layers or export builder caches to a public registry.

## Prepare and sign downloads

From a fresh checkout at the exact release tag (`v0.1.1`) and full reviewed commit ID, prepare all unsigned artifacts outside the checkout. No signing credentials are required during build:

```sh
out="$HOME/opry-0.1.1-downloads"
python3 -B scripts/release.py prepare "$reviewed_commit" "$out"
```

Inspect all three archives (`linux-amd64`, `linux-arm64`, and `source.zip`), record their checksums independently, and repeat the household drill with each bundle on a matching host.

On a dedicated, trusted signing workstation (keeping the signing key outside Git, build containers, and CI), verify the digests against your review record and sign only the three approved `.sha256` files using [OpenSSH file signatures](https://man.openbsd.org/ssh-keygen.1):

```sh
(
  cd "$out" &&
  sha256sum opry-0.1.1-linux-amd64.tar.gz | cmp - opry-0.1.1-linux-amd64.tar.gz.sha256 &&
  sha256sum opry-0.1.1-linux-arm64.tar.gz | cmp - opry-0.1.1-linux-arm64.tar.gz.sha256 &&
  sha256sum opry-0.1.1-source.zip | cmp - opry-0.1.1-source.zip.sha256 &&
  ssh-keygen -Y sign -f "$release_key" -n release@theoldoakopry.com \
    opry-0.1.1-linux-amd64.tar.gz.sha256 opry-0.1.1-linux-arm64.tar.gz.sha256 opry-0.1.1-source.zip.sha256
)
```

Verify all nine files (three archives, three `.sha256` files, three `.sha256.sig` files) from the reviewed checkout before publishing and again from a fresh download:

```sh
python3 -B scripts/release.py verify "$reviewed_commit" "$out" --signers "$HOME/.ssh/opry_allowed_signers"
```

Keep a protected offline recovery copy of the signing key and publish its public key and fingerprint through independent channels (see [INSTALL.md](INSTALL.md#choose-an-installation) for the `allowed_signers` format). On key loss or compromise, pause releases, announce the affected fingerprint and versions independently, rotate trusted signers, and re-verify affected downloads from reviewed commits.

## Publish the household images

1. Start with the signed Linux AMD64 bundle for this exact public commit. Build the `household` runtime and the `household-browser` base with locked dependencies. Review the final layers, architecture, version, revision and bundle hash of each. Confirm that the browser base holds no Google Chrome or Widevine file, and never push the `stock-chrome` target or its build cache. Test installation with and without the browser, backup and rollback.
2. For each image, `household` and `browser`, package the matching rebuild inputs, sources and notices as `<image>-source-and-notices.tar` and the CycloneDX SBOM as `<image>.cdx.json`. Attach both to that image as one OCI artifact of type `application/vnd.theoldoakopry.source.v1`. Record each image's two manifest digests, two payload hashes and two target repositories under `images` in `release.json`.
3. Use the release key to endorse `cosign.pub` and `release.json` with OpenSSH under `cosign@theoldoakopry.com`. Sign the four manifest digests with the endorsed Cosign key. Bind each detached bundle to `opry-purpose=release` and `opry-release-sha256` set to the SHA-256 of the exact record bytes. Verify all eight [verification files](INSTALL.md#prebuilt-household-image) (the key, the record, their two endorsements and four image and source signatures) and distribute them together with the release.
4. Preserve every manifest digest at each destination. Give recipients the same access to the matching source as to the image. Run the image verifier with `--source-output` once for each registry, each time from a newly extracted verified bundle and with a new output directory. Pull by digest, test the generated Compose files and verify the source rebuild instructions. List only confirmed destinations in release notes. Keep prior versions and their sources available.
5. After those checks pass at a destination, tag each verified image digest there with the exact version, the minor version and `latest`, for example `0.1.1`, `0.1` and `latest`. Read each tag back and compare its digest. Never move or delete an exact version tag: fix a faulty release with a new version, then move the other two tags to it. Move `latest` only to the newest release, not to a later fix for an older minor version.

## Release checklist

Between releases, record user-visible changes under `## Unreleased` in [CHANGELOG.md](CHANGELOG.md). When preparing a release, move those entries to a versioned heading directly below it. The release check accepts an empty Unreleased section and rejects pending entries.

1. Diff the clean candidate against the previous public tag. Review new dependencies, notices, and assets; verify all sample data is fictional and no credentials, profiles, logs, or local settings are present.
2. Align both the trunk and WebRTC worker manifests and lockfiles with [CHANGELOG.md](CHANGELOG.md). Verify the [integration set manifest](integrations/README.md) matches the embedded definitions. Document supported platforms, known limits, and migration steps.
3. Run CI on the exact commit. From a fresh clone, run the contributor checks, browser fixtures, and a clean [household install](INSTALL.md), testing device sign-in, speaker playback, restart, backup, and restore. Record any skipped combinations explicitly.
4. Confirm [private vulnerability reporting](SECURITY.md) works and verify redistribution rights, notices, and corresponding source for any prebuilt artifacts.
5. Tag the verified commit, prepare and sign the downloads, publish all verified files together, and verify a fresh download. Keep the previous version and a matching backup available for rollback.
