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

- A 64-bit Linux AMD64 host with Docker Engine, BuildKit, and a Docker Compose v2 release that supports `up --wait`. Linux ARM64 bundles are **alpha** and have not yet been tested on physical ARM64 hardware.
- A private home network with a trusted HTTPS certificate for your host's home DNS name.
- A phone, tablet, or computer on the same home network for setup and everyday control.

## Docker images

Prebuilt images for Linux AMD64 are on two registries, with the same contents on both:

| Image | Docker Hub | GitHub Container Registry |
| --- | --- | --- |
| Opry | [`clevermischief/the-old-oak-opry`](https://hub.docker.com/r/clevermischief/the-old-oak-opry) | [`ghcr.io/clevermischief/the-old-oak-opry`](https://github.com/users/clevermischief/packages/container/package/the-old-oak-opry) |
| Household browser base | [`clevermischief/the-old-oak-opry-browser`](https://hub.docker.com/r/clevermischief/the-old-oak-opry-browser) | [`ghcr.io/clevermischief/the-old-oak-opry-browser`](https://github.com/users/clevermischief/packages/container/package/the-old-oak-opry-browser) |

The [website](https://theoldoakopry.com/guides/getting-started/#docker-usage-and-parameters) and [INSTALL.md](INSTALL.md#docker-usage-and-parameters) have the Docker Compose files and settings. The browser base needs the release bundle, because your own Docker host adds Google Chrome to it.

## Quick start

1. **Download and verify** a [Linux Compose bundle](https://github.com/clevermischief/the-old-oak-opry/releases) using the [installation guide](INSTALL.md#choose-an-installation). Then choose how to run it:
   - **Prebuilt images:** for Linux AMD64, with or without the household browser, when the release lists verified images. The bundle's verifier checks them and writes the Compose files for that exact release. See [prebuilt household image](INSTALL.md#prebuilt-household-image).
   - **Local build:** for ARM64, or a release without published images.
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

   # Optional, shown with their defaults
   OPRY_HTTPS_PORT=7460                # HTTPS port for devices and speaker streams
   OPRY_TZ=Etc/UTC                     # Time zone seen inside the household browser
   OPRY_BROWSER_STREAMS=4              # Most titles the browser plays at once (1-12)
   OPRY_SPEAKER_PORT=7463              # Plain-HTTP speaker stream port (compose.speakers.yaml)
   ```

3. **Start Opry.** For verified prebuilt images, run these commands from the extracted bundle after the verifier has written its Compose files. The `build` line downloads Google Chrome to your own host and adds it to the browser image. For direct media servers only, leave that line and `-f compose.image.browser.yaml` out.

   ```sh
   project=opry-home
   opry_compose() {
     docker compose --env-file household.env -p "$project" \
       -f compose.image.yaml -f compose.image.browser.yaml "$@"
   }
   opry_compose build browser &&
     opry_compose up -d --wait --no-build &&
     opry_compose logs --no-color trunk |
     grep 'one-time setup token' | tail -1
   ```

   For a local build, use the commands below instead. Omit `-f compose.browser.yaml` for direct media servers only. Including it downloads Google Chrome locally during the image build.

   ```sh
   project=opry-home
   docker compose --env-file household.env -p "$project" \
     -f compose.yaml -f compose.browser.yaml up -d --wait --build
   docker compose --env-file household.env -p "$project" \
     -f compose.yaml -f compose.browser.yaml logs --no-color trunk | grep 'one-time setup token' | tail -1
   ```

   For every `household.env` setting, the service written out for Compose, and `docker run` flags, see [Docker usage and parameters](INSTALL.md#docker-usage-and-parameters).

4. **Finish on your device:** Open `https://<OPRY_HOST>:7460/setup` on a phone, tablet, or computer, enter the one-time setup token, and create your first administrator account.
5. **Try a speaker:** In **Settings**, add a **Test tone** and choose **Make an address**. Turn your speaker volume down, open the URL on any network audio player, and listen for three seconds.
6. **Connect a source:** Open **Integrations** to link an Audiobookshelf or Subsonic server, or sign into a supported web library through the household browser. Open **Collection**, select a title, and copy its stream address.

See [INSTALL.md](INSTALL.md) for certificate permissions, firewall ports (HTTPS and optional WebRTC UDP `50033`–`50034`), HTTP speaker overlays, multi-profile browser isolation, backups, and troubleshooting.

## Security and privacy

- **Private LAN only:** Opry is built for trusted home networks with HTTPS, per-device sign-in, household groups with **Library**, **Integrations**, and **Group admin** roles, and a **Super admin** for system settings.
- **Memory-only live audio:** Playback audio passes through memory for less than a second and is never written to disk. Stream addresses act as bearer credentials—treat them like passwords.
- **Isolated browser:** The optional browser runs with no LAN interface, routes outbound web traffic exclusively through a TCP-443 gateway, and lets you forget individual sites or erase profiles from any signed-in device.

## Documentation

- [Install & Operations Guide](INSTALL.md) — full setup, TLS, multi-profile isolation, troubleshooting, recovery, and backups
- [Architecture](ARCHITECTURE.md) — audio pipeline, trust boundaries, storage layout, and codebase map
- [Privacy Statement](PRIVACY.md) — zero telemetry, local data storage, what logs leave out, and browser isolation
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
