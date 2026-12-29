<p>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/logo-light.svg">
    <img alt="The Old Oak Opry" src="assets/logo-light.svg" width="430" height="116">
  </picture>
</p>

# The Old Oak Opry

The Old Oak Opry is a private household audio bridge. It connects your media servers and supported web libraries and gives each audiobook, album, or playlist a stable network stream address (`/s/<key>`) that any network audio speaker can play—managed from any phone, tablet, or computer on your home network.

![The Old Oak Opry architecture and household flow](assets/architecture.svg)

## Supported sources

| Mode | Built-in integrations | How it works |
| --- | --- | --- |
| **Direct servers** | Audiobookshelf, Subsonic / Navidrome | Connects over your network using per-listener API keys with instant playback and progress sync. |
| **Optional household browser** | Audible (US), Libby, Libro.fm, Spotify | Runs an isolated, sandboxed browser container for web sign-ins, controlled from your device over WebRTC. |
| **Built-in & custom** | Test tone, custom JSON definitions | Built-in tone generator for speaker testing; households can import custom integration files. |

## Requirements

- A 64-bit Linux AMD64 host with Docker Engine, BuildKit, and Docker Compose v2 (`up --wait`). *(Linux ARM64 bundles are also provided as **alpha** and have not yet been tested on physical ARM64 hardware; Windows builds are supported for local Rust development.)*
- A private home network with a trusted HTTPS certificate for your host's home DNS name.
- A phone, tablet, or computer on the same home network for setup and everyday control.

## Quick start

1. **Download and verify** the latest Linux Compose bundle (or clone this repository and run `sh scripts/build-linux.sh`). See [Install Opry](INSTALL.md#choose-an-installation) for signature and checksum verification commands.
2. **Configure your environment:**

   ```sh
   cp household.env.example household.env
   ```

   ```ini
   # Required
   OPRY_BIND_IP=192.168.1.20           # Private LAN IPv4 address on your Docker host
   OPRY_HOME_NETWORKS=192.168.1.0/24   # Private LAN CIDR(s) allowed to reach Opry
   OPRY_HOST=opry.home.example         # Home DNS name matching your TLS certificate
   OPRY_CERT_DIR=/path/to/certs        # Directory with fullchain.pem & privkey.pem (UID 1002 readable)
   OPRY_HTTPS_PORT=7460                # HTTPS port for devices and speaker streams

   # Optional (for compose.browser.yaml and compose.speakers.yaml overlays)
   OPRY_TZ=Etc/UTC                     # optional: timezone seen inside the household browser
   OPRY_BROWSER_STREAMS=4              # optional: max concurrent browser playback tabs (1-12)
   OPRY_SPEAKER_PORT=7463              # optional: plain-HTTP speaker stream port
   ```

3. **Build and start Opry** (omit `-f compose.browser.yaml` for direct media servers only; including it downloads Google Chrome locally during the image build):

   ```sh
   project=opry-home
   docker compose --env-file household.env -p "$project" \
     -f compose.yaml -f compose.browser.yaml up -d --wait --build
   docker compose --env-file household.env -p "$project" \
     -f compose.yaml -f compose.browser.yaml logs --no-color trunk | grep 'one-time setup token' | tail -1
   ```

   For an inline `compose.yaml` example, `docker run` CLI flags, and a full Required/Optional parameter table, see [Docker usage and parameters](INSTALL.md#docker-usage-and-parameters).

4. **Finish on your device:** Open `https://<OPRY_HOST>:7460/setup` on a phone, tablet, or computer, enter the one-time setup token, and create your first administrator account.
5. **Try a speaker:** In **Settings**, add a **Test tone** and choose **Make an address**. Turn your speaker volume down, open the URL on any network audio player, and listen for three seconds.
6. **Connect a source:** Open **Integrations** to link an Audiobookshelf or Subsonic server, or sign into a supported web library through the household browser. Open **Collection**, select a title, and copy its stream address.

See [INSTALL.md](INSTALL.md) for certificate permissions, firewall ports (HTTPS and optional WebRTC UDP `50033`–`50034`), HTTP speaker overlays, multi-profile browser isolation, backups, and troubleshooting.

## Security and privacy

- **Private LAN only:** Opry is built for trusted home networks with HTTPS, per-device sign-in, and role-scoped household groups (`Library`, `Integrations`, `GroupAdmin`, `SuperAdmin`).
- **Memory-only live audio:** Playback audio passes through memory for less than a second and is never written to disk. Stream addresses act as bearer credentials—treat them like passwords.
- **Isolated browser:** The optional browser runs with no LAN interface, routes outbound web traffic exclusively through a TCP-443 gateway, and lets you forget individual sites or erase profiles from any signed-in device.

## Documentation

- [Install & Operations Guide](INSTALL.md) — full setup, TLS, multi-profile isolation, troubleshooting, recovery, and backups
- [Architecture](ARCHITECTURE.md) — audio pipeline, trust boundaries, storage layout, and codebase map
- [Privacy Statement](PRIVACY.md) — zero telemetry, local data storage, log redaction, and browser isolation
- [Security Policy](SECURITY.md) — private vulnerability reporting and supported versions
- [Release Notes](CHANGELOG.md) — version history and beta limitations
- [Integration Versions](integrations/README.md) — how built-in integrations are versioned and updated
- [WebRTC Browser Worker](browser/rtc/README.md) — manual build, UDP ports, and reverse-proxy trust rules
- [Sound Check Provenance](sound/README.md) — CC0 test audio source, edits, and verification
- [Home Media Contracts](contracts/README.md) — open HTTP specs and [integration guide](contracts/GUIDE.md) for connected apps and speaker controllers
- [Contributing](CONTRIBUTING.md) — local builds, test suites, [browser fixtures](browser/README.md), and coding standards
- [Releasing](RELEASING.md) — maintainer bundle builds, OpenSSH signing, and release checklist

## License

Opry's own code is licensed under the [MIT License](LICENSE). See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for bundled components and redistribution notices.
