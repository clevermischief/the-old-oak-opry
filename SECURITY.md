# Security policy

## Report a vulnerability privately

Open the public Opry repository on GitHub, select the **Security** tab, and choose **Report a vulnerability**. Follow [GitHub's private vulnerability reporting instructions](https://docs.github.com/en/code-security/how-tos/report-and-fix-vulnerabilities/report-privately). Keep vulnerability details out of public issues, discussions, and pull requests while we investigate.

If private reporting is unavailable, open a minimal issue asking only for a private contact channel—omit the affected component, reproduction steps, and technical details.

Please include in your private report:

- The Opry version and installation method (and the [integration set and revision](integrations/README.md), if applicable).
- Expected vs. observed behavior, potential impact, and required access level.
- Minimal reproduction steps on an installation you control using fictional accounts and synthetic data.

Never attach real passwords, PINs, setup tokens, cookies, API keys, stream addresses, signed-in screenshots, browser profiles, backups, or household logs.

## Container signatures

Start with a [verified Linux bundle](INSTALL.md#choose-an-installation). Compare the OpenSSH release key fingerprint with the [independent signing page](https://theoldoakopry.com/release-key/). The release signer endorses a separate Cosign public key and the release record under `cosign@theoldoakopry.com`. This differs from the `release@theoldoakopry.com` namespace for archive checksums.

The [image verifier](INSTALL.md#prebuilt-household-image) checks each signed subject and its reference to the endorsed record. It uses detached signatures with a directly trusted key. Cosign warns that transparency log verification is skipped. These bundles provide no public log entry or independently trusted signing time. Reject an unexpected key, version, commit, repository, digest or verification failure. Report mismatches privately.

## Supported versions

Only the latest `0.1.x` beta release receives security updates. Report suspected issues in older builds as well; fixes may require upgrading to the latest release. Opry does not auto-update—follow [INSTALL.md](INSTALL.md#keep-and-recover-the-installation) to back up and rebuild all enabled services together when upgrading.
