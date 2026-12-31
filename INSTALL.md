# Install Opry on a home network

Opry runs on a 64-bit Linux AMD64 host with Docker Engine and a Docker Compose v2 release that supports `docker compose up --wait`. You also need a POSIX shell and internet access for the initial download. Local builds require BuildKit. Linux ARM64 bundles are **alpha** and have not been tested on physical ARM64 hardware.

Keep Opry off the public internet. Opry tells home callers from others by each caller's network address, so give it a private home network address where it sees those addresses unchanged, with no NAT or proxy between your devices and the host. Make sure your household devices (phones, tablets, and computers) and speakers can reach the host directly.

The base installation connects directly to supported media servers (Audiobookshelf and Subsonic/Navidrome). Add the optional household browser overlay to sign into supported web libraries (Audible US, Libby, Libro.fm, and Spotify) from your device. The browser keeps a persistent profile and publishes no ports; only grant browser access to people you trust with its signed-in websites.

## Choose an installation

**Linux Compose bundle (recommended).** Run `uname -m` on the Docker host and select `linux-amd64` (`x86_64`) or the alpha `linux-arm64` (`aarch64`) archive (32-bit ARM is unsupported). Download the `.tar.gz` archive, its `.sha256` checksum, and the matching `.sha256.sig` signature from the [release page](https://github.com/clevermischief/the-old-oak-opry/releases). The bundle includes the precompiled trunk and WebRTC worker. AMD64 hosts can use the verified images below, with or without the household browser, when listed for that release.

Verify the signature with OpenSSH (`ssh-keygen -Y verify`). Download the signer file from the [release signing key page](https://theoldoakopry.com/release-key/) and save it as `$HOME/.ssh/opry_allowed_signers`. It holds a single line: `opry-release`, a space, and the full public key. Confirm the key fingerprint through an independent channel, such as the release notes on GitHub, before first use or key rotation, and stop if any verification step fails.

```sh
case "$(uname -m)" in
  x86_64) file=opry-0.1.1-linux-amd64.tar.gz ;;
  aarch64) file=opry-0.1.1-linux-arm64.tar.gz ;;
  *) echo "Unsupported CPU" >&2; exit 1 ;;
esac
ssh-keygen -Y verify -f "$HOME/.ssh/opry_allowed_signers" -I opry-release \
  -n release@theoldoakopry.com -s "$file.sha256.sig" < "$file.sha256" &&
  sha256sum "$file" | cmp - "$file.sha256" &&
  tar -xzf "$file" &&
  cd "${file%.tar.gz}" &&
  sha256sum -c SHA256SUMS
```

### Prebuilt household image

Use this path on Linux AMD64. There are two images: `the-old-oak-opry` runs Opry and the browser's internet gateway, and `the-old-oak-opry-browser` holds everything the optional household browser needs except Google Chrome. Google's terms do not allow Opry to share Chrome, so your own Docker host downloads it from Google, checks its SHA-256 and adds it in a short build step.

A release that has prebuilt images lists the eight signature files below among its downloads, and its release page names each registry that holds them: Docker Hub (`hub`), GitHub Container Registry (`ghcr`), or both. Each copy uses the same image digests. If the release page lists no signature files, the release has no images: use the local build below.

| Image | Docker Hub | GitHub Container Registry |
| --- | --- | --- |
| Opry | [`clevermischief/the-old-oak-opry`](https://hub.docker.com/r/clevermischief/the-old-oak-opry) | [`ghcr.io/clevermischief/the-old-oak-opry`](https://github.com/users/clevermischief/packages/container/package/the-old-oak-opry) |
| Household browser base | [`clevermischief/the-old-oak-opry-browser`](https://hub.docker.com/r/clevermischief/the-old-oak-opry-browser) | [`ghcr.io/clevermischief/the-old-oak-opry-browser`](https://github.com/users/clevermischief/packages/container/package/the-old-oak-opry-browser) |

Start with the verified AMD64 bundle above. Install Python 3.11 or newer, [ORAS](https://oras.land/) 1.5.0 and [Cosign](https://github.com/sigstore/cosign/releases/tag/v3.1.7) 3.1.7 on the host. Download these eight files from the **same release** into a separate directory such as `$HOME/opry-0.1.1-signatures`.

- `cosign.pub` and `cosign.pub.sig`
- `release.json` and `release.json.sig`
- `household-image.sigstore.json` and `household-source.sigstore.json`
- `browser-image.sigstore.json` and `browser-source.sigstore.json`

From the freshly extracted bundle, run the following command. Substitute `ghcr` for `hub` to select GitHub. To also download the corresponding source, notices and CycloneDX SBOM, append `--source-output "$HOME/opry-0.1.1-source"`, naming a directory that does not exist yet. The verifier writes its Compose files once and will not replace them: to run it again, start from a newly extracted bundle.

```sh
python3 -I -B scripts/verify_image.py hub "$HOME/opry-0.1.1-signatures" \
  --signers "$HOME/.ssh/opry_allowed_signers"
```

The verifier checks both OpenSSH endorsements, the bundle version and commit, the image and source manifests in the registry you chose, their detached Cosign signatures and the link from each source to its image. It prints the immutable references and writes these files only after everything passes:

| File | Use |
| --- | --- |
| `compose.image.yaml` | Opry itself. In place of `compose.yaml`. |
| `compose.image.browser.yaml` | Adds the household browser. In place of `compose.browser.yaml`. |
| `compose.image.pools.yaml` | Adds a second browser pool. In place of `compose.pools.yaml`. |

See [image trust](SECURITY.md#container-signatures) for the transparency log warning. Stop on any error. Keep the original bundle files intact.

### Local builds

For ARM64, or a release without prebuilt images, use the verified Linux bundle with the local build commands below. For a signed source ZIP, verify the signature and checksum as above with `file=opry-0.1.1-source.zip`, then unzip it. From a source directory or Git checkout, run `sh scripts/build-linux.sh` to compile `dist/opry` and `dist/opry-rtc`.

Both options build the runtime Docker images locally, fetching Debian packages, speech tools, and the pinned voice model. Including the optional browser overlay also downloads a pinned Google Chrome package directly from Google and verifies its SHA-256 during the build; review the [Chrome terms](https://www.google.com/chrome/terms/) before enabling it, and keep the resulting image and build cache local.

## Prepare the host

1. Reserve a private IPv4 address for the host, point a home DNS name at it, and obtain a TLS certificate for that name from an authority your devices and speakers trust. Keep certificate issuance credentials outside Opry.
2. Place the certificate chain (leaf first) in `fullchain.pem` and the matching unencrypted PEM private key in `privkey.pem` inside a dedicated directory outside the installation folder. Grant UID `1002` read access to both files and execute (search) access to the directory, keeping the private key restricted.
3. In the installation directory, run `cp household.env.example household.env` and set `OPRY_BIND_IP`, `OPRY_HOST` (DNS name without scheme or port), `OPRY_CERT_DIR` (absolute path), and `OPRY_HOME_NETWORKS` (comma-separated private CIDR ranges). Ensure shell environment variables with those names are unset so `household.env` takes effect.
4. Allow the configured HTTPS port (`7460` by default) from the home network only, and verify that addresses outside `OPRY_HOME_NETWORKS` are refused. The private API and root ports stay internal to the trunk container.
5. If enabling the household browser, allow UDP **50033** and **50034** from the home network to `OPRY_BIND_IP` without NAT or port translation (one port per open Browser view). Direct-only installations can leave both UDP ports closed.

## Build and start

Run from the installation directory using a dedicated Compose project name. Use the same name for all updates to that installation. Each project owns its own data and profile volumes.

**Verified images.** Use the generated files from [prebuilt household image](#prebuilt-household-image). Keep this shell function for the backup and maintenance commands. The `build` line downloads Google Chrome and adds it to the verified browser image; review the [Chrome terms](https://www.google.com/chrome/terms/) first and keep the result on your own host. For direct media servers only, leave out `-f compose.image.browser.yaml`, the `build` line and `web-access`.

```sh
project=opry-home
opry_compose() {
  docker compose --env-file household.env -p "$project" \
    -f compose.image.yaml -f compose.image.browser.yaml "$@"
}
opry_compose config --quiet &&
  opry_compose pull trunk web-access &&
  opry_compose build browser &&
  opry_compose up -d --wait --no-build --pull never &&
  opry_compose logs --no-color trunk | grep 'one-time setup token' | tail -1
```

**Local build.** For direct media servers only, omit `-f compose.browser.yaml`.

```sh
project=opry-home
opry_compose() {
  docker compose --env-file household.env -p "$project" \
    -f compose.yaml -f compose.browser.yaml "$@"
}
opry_compose config --quiet &&
  opry_compose up -d --wait --build &&
  opry_compose logs --no-color trunk | grep 'one-time setup token' | tail -1
```

- **Add the browser later:** Include `-f compose.image.browser.yaml` (or `-f compose.browser.yaml` for a local build) and rerun the build and start commands with the same project name. Existing trunk data is preserved.
- **Chrome download fails:** Check for an updated Opry release rather than disabling checksum checks. Existing installations can restart from local images with `opry_compose up -d --wait --no-build --pull never`.
- **Speakers that require plain HTTP:** Add `-f compose.speakers.yaml` before `"$@"` in `opry_compose` and allow `OPRY_SPEAKER_PORT` (`7463`) on the home network only. Copied speaker URLs will use HTTP on that port (unencrypted on the LAN); HTTPS stream URLs remain active, and household devices always use HTTPS.

## Docker usage and parameters

The commands above use the bundle's `compose.yaml` as shipped. It reads your values from `household.env`, and the optional overlay files add the browser, plain-HTTP speaker streams, and a second browser pool. This section lists those settings, then shows the same direct-server service written out by hand for Compose and for `docker run`.

Keep the bundled `compose.yaml`, `compose.browser.yaml` and `compose.pools.yaml` unchanged if you use the prebuilt images: the image verifier accepts only the original files.

### Settings in `household.env`

Compose substitutes these values into the bundled files. Only the first four are required.

| Setting | Default | Purpose |
| --- | --- | --- |
| `OPRY_BIND_IP` | Required | Private LAN IPv4 address on the Docker host where Opry's ports are published. |
| `OPRY_HOME_NETWORKS` | Required | Comma-separated private CIDR ranges allowed to reach Opry. Callers outside them are refused. |
| `OPRY_HOST` | Required | Home DNS name on your certificate, without scheme or port. |
| `OPRY_CERT_DIR` | Required | Absolute host path holding `fullchain.pem` and `privkey.pem`, readable by UID `1002`. |
| `OPRY_HTTPS_PORT` | `7460` | HTTPS port for the web app and stream addresses. |
| `OPRY_SPEAKER_PORT` | `7463` | Plain-HTTP stream port for speakers that cannot use HTTPS (`compose.speakers.yaml`). |
| `OPRY_ACTIVITY_DAYS` | `30` | Days of finished listening history kept until a super admin chooses in Settings. `0` keeps none. |
| `OPRY_METRICS_ENABLED` | `1` | Whether system usage is recorded until a super admin chooses in Settings. `0` turns it off. |
| `OPRY_HOME_DNS` | Empty | Up to three private addresses of your home network's own name server, such as the router, so Activity can show device names. Empty looks up no names. |
| `OPRY_APPS_PORT` | `7461` | Plain-HTTP port for connected apps (`compose.apps.yaml`). |
| `OPRY_TZ` | `Etc/UTC` | Time zone seen inside the household browser. |
| `OPRY_BROWSER_STREAMS` | `4` | Most titles the default browser pool plays at once (`1`–`12`). |
| `OPRY_BROWSER_MEMORY`, `OPRY_BROWSER_CPUS` | `3g`, `4` | Memory and CPU limits for each browser container. |
| `OPRY_WEB_HOSTS` | Empty | Exact comma-separated public HTTPS host names the default browser pool may reach. Empty allows any public HTTPS site. |
| `OPRY_WEB_DENY` | Empty | Additional IP addresses or CIDR ranges blocked in every browser gateway. |
| `OPRY_WEB_MEDIA` | Empty | One exact `hostname=ipv4` private HTTPS media server the default browser pool may reach. Also needs approval on a signed-in device in Settings. |
| `OPRY_SEPARATE_STREAMS` | `2` | Most titles the second browser pool plays at once (`compose.pools.yaml`). |
| `OPRY_SEPARATE_HOSTS`, `OPRY_SEPARATE_MEDIA` | Empty | The second pool's own host list and private media server. |

Write each comment on its own line, as `household.env.example` does. Compose reads a comment that follows an empty value as the value itself, which the browser gateway rejects.

```ini
# Required
OPRY_BIND_IP=192.168.1.20
OPRY_HOME_NETWORKS=192.168.1.0/24
OPRY_HOST=opry.home.example
OPRY_CERT_DIR=/path/to/certs

# Optional, shown with their defaults
OPRY_HTTPS_PORT=7460
OPRY_ACTIVITY_DAYS=30
OPRY_METRICS_ENABLED=1
OPRY_HOME_DNS=
OPRY_TZ=Etc/UTC
OPRY_BROWSER_STREAMS=4
OPRY_WEB_HOSTS=
OPRY_WEB_DENY=
OPRY_WEB_MEDIA=
```

### Docker Compose written out (direct servers)

This is the service that `compose.yaml` defines, with example values in place of the `household.env` settings:

```yaml
services:
  trunk:
    build:
      context: .                                # Build locally from the extracted bundle or source checkout
      target: household
    user: "1002:100"                            # Non-root UID/GID; must have read access to /certs
    restart: unless-stopped
    read_only: true                             # Immutable root filesystem (writes go to /data and /tmp)
    cap_drop:
      - ALL
    security_opt:
      - no-new-privileges:true
    tmpfs:
      - /tmp
    environment:
      - OPRY_ENV=production                     # Required: locks startup guards for household use
      - OPRY_AUTH_MODE=required                 # Required: enables per-device sign-in and /setup
      - OPRY_TRANSPORT=https                    # Required: serves devices and streams over TLS
      - OPRY_TLS_CERT=/certs/fullchain.pem      # Required: certificate chain (leaf first)
      - OPRY_TLS_KEY=/certs/privkey.pem         # Required: matching unencrypted PEM private key
      - OPRY_HOME_NETWORKS=192.168.1.0/24       # Required: private LAN CIDR(s) allowed to connect
      - OPRY_PUBLIC_URL=https://opry.home.example:7460   # Required: base URL of copied stream addresses
      - OPRY_PHONE_ORIGIN=https://opry.home.example:7460 # HTTPS origin for device sign-in and passkeys
      - OPRY_ACTIVITY_DAYS=30                   # Optional: days of listening history until changed in Settings
      - OPRY_METRICS_ENABLED=1                  # Optional: 0 records no system usage until changed in Settings
      - OPRY_HOME_DNS=192.168.1.1               # Optional: home name server that knows your devices' names
    ports:
      - 192.168.1.20:7460:7460                  # Required: HTTPS web app and speaker streams (LAN IP only)
    volumes:
      - data:/data                              # Required: persistent SQLite DB, accounts, and stream keys
      - /path/to/certs:/certs:ro                # Required: read-only TLS certificate directory

volumes:
  data:
```

Plain-HTTP speaker streams and the household browser need more than an extra port: use the [overlay files](#optional-compose-overlays) for them.

### Docker Compose with the prebuilt image

A release with a [prebuilt image](#prebuilt-household-image) runs the same service from Docker Hub or the GitHub Container Registry. The verifier writes this change into `compose.image.yaml` for you: the `build:` block becomes one `image:` line that names the registry you chose and the image digest it verified. Both registries hold the same digest.

```yaml
services:
  trunk:
    # Docker Hub
    image: docker.io/clevermischief/the-old-oak-opry@sha256:<digest printed by the verifier>
    # GitHub Container Registry, instead of the line above
    # image: ghcr.io/clevermischief/the-old-oak-opry@sha256:<digest printed by the verifier>
    user: "1002:100"
    # ...the rest of the service and the volume are the same as above
```

Use the digest rather than a tag: a digest always names the exact image that was signed, and a tag can be moved. With `docker run`, put the same reference in place of `opry:local`.

Each image release also carries three tags for the same digest:

| Tag | Example | Moves |
| --- | --- | --- |
| Exact version | `0.1.1` | Never. Older versions stay available. |
| Minor version | `0.1` | To the newest `0.1.x` release. |
| Latest | `latest` | To the newest release. |

A new patch version, such as `0.1.2`, needs no change to your setup. A release that does need one gets a new minor version, such as `0.2.0`, with steps in its notes. Pulling by a tag skips the signature check, and a tool that updates `latest` by itself also skips the [backup](#backup) to make before each update.

### Docker CLI (`docker run`, direct servers only)

After building the local image from the extracted bundle (`docker build --target household -t opry:local .`):

```sh
docker run -d \
  --name=opry \
  --user 1002:100 \
  --read-only \
  --cap-drop=ALL \
  --security-opt no-new-privileges:true \
  --tmpfs /tmp \
  -e OPRY_ENV=production \
  -e OPRY_AUTH_MODE=required \
  -e OPRY_TRANSPORT=https \
  -e OPRY_TLS_CERT=/certs/fullchain.pem \
  -e OPRY_TLS_KEY=/certs/privkey.pem \
  -e OPRY_HOME_NETWORKS=192.168.1.0/24 \
  -e OPRY_PUBLIC_URL=https://opry.home.example:7460 \
  -e OPRY_PHONE_ORIGIN=https://opry.home.example:7460 \
  -p 192.168.1.20:7460:7460 \
  -v opry_data:/data \
  -v /path/to/certs:/certs:ro \
  --restart unless-stopped \
  opry:local
```

Read the first-run setup token with `docker logs opry 2>&1 | grep 'one-time setup token' | tail -1`. This container keeps its data in its own `opry_data` volume, separate from any Compose project, and the maintenance commands later in this guide are written for Compose.

### `docker run` parameters

| Parameter | Required | Purpose |
| --- | --- | --- |
| `-p <LAN_IP>:7460:7460` | Required | HTTPS web app and stream addresses. Bind to a private LAN address only. |
| `-e OPRY_ENV=production`, `-e OPRY_AUTH_MODE=required` | Required | Household start-up checks and per-device sign-in with first-run `/setup`. |
| `-e OPRY_TRANSPORT=https`, `-e OPRY_TLS_CERT`, `-e OPRY_TLS_KEY` | Required | Serve HTTPS with the certificate chain and private key mounted at `/certs`. |
| `-e OPRY_HOME_NETWORKS` | Required | Comma-separated private CIDR ranges allowed to reach Opry. Callers outside them are refused. |
| `-e OPRY_PUBLIC_URL` | Required | Base URL at the start of every copied stream address. |
| `-e OPRY_PHONE_ORIGIN` | Optional | HTTPS origin for device sign-in and WebAuthn passkeys. Defaults to `OPRY_PUBLIC_URL`. |
| `-e OPRY_ACTIVITY_DAYS`, `-e OPRY_METRICS_ENABLED`, `-e OPRY_HOME_DNS` | Optional | Listening history days, system usage recording, and the home name server, as in the [settings table](#settings-in-householdenv). |
| `-v opry_data:/data` | Required | Persistent state (`state.json`) and SQLite database (`opry.db`) holding accounts, groups, and stream keys. |
| `-v /path/to/certs:/certs:ro` | Required | Read-only host directory with `fullchain.pem` and `privkey.pem` readable by UID `1002`. |

### Optional Compose overlays

Combine overlays with `-f` after `compose.yaml` (using the same `-p` project name):

With prebuilt images, use the generated `compose.image.browser.yaml` and `compose.image.pools.yaml` in place of the files with those names here.

| Overlay file | What it adds |
| --- | --- |
| `compose.browser.yaml` | Adds the isolated `browser` container (`network_mode: none`, Chrome + seccomp, persistent `profile` volume) and TCP-443 `web-access` egress gateway. |
| `compose.speakers.yaml` | Publishes plain-HTTP speaker stream URLs on `OPRY_SPEAKER_PORT` (`7463`) while keeping household devices on HTTPS. |
| `compose.apps.yaml` | Publishes the connected apps address on `OPRY_APPS_PORT` (`7461`) over plain HTTP. See [connected apps](#connected-apps) first. |
| `compose.pools.yaml` | Adds a second isolated browser pool (`separate`) with its own profile volume, tabs, audio, and gateway (place after `compose.browser.yaml`). |

### Connected apps

A connected app is another program on your home network that reads Opry's collection with a key you create under **Settings → Connected apps**. The port it uses is closed in a Docker installation until you add `compose.apps.yaml`, which works with both the prebuilt image and a local build:

1. Add `-f compose.apps.yaml` before `"$@"` in `opry_compose`, then run `opry_compose up -d --wait --no-build --pull never`.
2. Allow `OPRY_APPS_PORT` (`7461`) on the home network only. Never forward it from the internet or pass it through a reverse proxy.
3. In the app, enter its key and `http://<OPRY_BIND_IP>:7461/apps/v1`.

This port uses plain HTTP, so app keys cross your home network unencrypted. It also carries Opry's private management API, which needs its own separate key. Opry refuses callers outside `OPRY_HOME_NETWORKS`. If the app runs in another container on the same host, its address may belong to a Docker network; add that network's range to `OPRY_HOME_NETWORKS`. Leave the overlay out if you connect no apps.

## Finish on your device

1. Keep the first-run log private. Open `https://<OPRY_HOST>:7460/setup` on a phone, tablet, or computer (stop if the browser warns about the certificate), enter the latest one-time token, and create the first super admin account with a password. Setup locks permanently once complete.
2. Turn your speaker volume down. Under **Settings → Test tone and other sources**, add a **Test tone**, choose **Make an address**, copy the URL to a compatible speaker, and let it play for at least three seconds so the speaker registers in Opry. Treat stream addresses like passwords.
3. Open **Integrations** to connect your sources:
   - **Direct servers (Audiobookshelf, Subsonic):** Enter the server URL as reachable from inside the trunk container (avoid `127.0.0.1`) and paste a listener API key.
   - **Web libraries (Audible US, Libby, Libro.fm, Spotify):** Open the integration, sign in via the household browser (wait for **WebRTC connected** before typing), and sync your library.
4. Open **Collection**, select a title, and copy its permanent speaker address—or tap **Listen on this device** for local playback with media controls.

Under **Settings → Household accounts & groups**, create groups and add listeners. Grant **Library** for people who only need to browse and play assigned titles, and reserve **Integrations** and admin roles for trusted managers. Resetting credentials or disabling an account ends its active sessions immediately.

## Protect a shared browser

Anyone with browser access can use every website signed in within that browser profile. Check the displayed origin before typing; entering text reserves the shared view for 90 seconds from the last input.

The browser container has no LAN or internet interface. Outbound web requests travel over a Unix socket to a dedicated gateway container that connects only on TCP port 443 and blocks private ranges and plain HTTP. Keep Chrome's sandbox, site isolation, and container restrictions enabled.

### Optional multi-profile isolation and gateway controls

- **Separate sensitive sign-ins:** Add `-f compose.pools.yaml` after `-f compose.browser.yaml` and rebuild under the same project name. This adds an independent `separate` browser pool with its own storage, tabs, audio, and gateway. Assign each browser pool to groups in **Settings**; never copy profile volumes between groups.
- **Extra deny rules:** Set `OPRY_WEB_DENY` in `household.env` to block additional router, host, or loopback-routed public addresses in both gateways.
- **Exact host allowlists:** Set `OPRY_WEB_HOSTS` or `OPRY_SEPARATE_HOSTS` to comma-separated exact DNS names (including login, asset, and media hosts) to restrict a dedicated pool. Leaving a list empty permits public HTTPS sites.
- **Dedicated local web media:** Prefer direct integrations for local servers. If a browser pool must reach a private HTTPS media server, set `OPRY_WEB_MEDIA` or `OPRY_SEPARATE_MEDIA` to one exact `hostname=ipv4` pair (using a dedicated server IP with a trusted cert, never a host with admin services), recreate the services, and approve it on a signed-in device under **Settings → Security & privacy**. Withdraw approval there before changing or removing the setting.

### Forgetting sign-ins and revoking access

The household recipe blocks ordinary browser downloads and keeps experimental purchased-file transfers disabled.

| Goal | Action |
| --- | --- |
| Sign out this device | **Settings → Your account → Sign out**. Website sessions inside the server browser remain signed in. |
| Forget one website | **Settings → Security & privacy**, select the browser pool, verify the domain, and choose **Forget now**. Revoke remote sessions separately with the website provider. |
| Erase an entire browser profile | Stop playback, open **View browser → Erase this browser → Erase browser profile**, and confirm. Affects everyone sharing that pool. |
| Revoke a person's access | Remove their group permissions or disable their account, review connected app keys, and rotate affected stream addresses under **Security & privacy → Review speaker addresses** (which immediately ends active streams using the old keys). |

Website data cleanup defaults to **Manual**. You can optionally enable automatic cleanup (**When this browser closes** or **After inactivity**) per pool and site under **Settings → Security & privacy**; Opry waits for the pool to become idle before clearing Chrome's cookies, storage, and permissions for that domain. **Private listening** on a device skips recording finished Activity visits and hides title metadata from local media controls (live views, connected apps, and upstream server progress are unaffected).

### Administrator passkeys

On your trusted HTTPS address, a local password super admin can register two distinct WebAuthn passkeys under **Settings → Your account → Passkeys for this account**. Both must be registered before second-factor enforcement begins. Keep the backup passkey stored separately and test it before relying on it.

## Troubleshooting

If you suspect a security issue, follow [SECURITY.md](SECURITY.md) instead of opening a public issue. Keep credentials, stream URLs, and household logs out of public reports.

| Symptom | First check |
| --- | --- |
| Device shows a certificate warning | Verify your home DNS name, full certificate chain, and device clock. Do not proceed until trusted. |
| Device cannot reach `/setup` | Check `OPRY_BIND_IP`, `OPRY_HOME_NETWORKS`, host firewall rules, and `opry_compose ps`. Use the latest setup token. |
| Setup appears again after an update | Stop immediately—verify your Compose project name (`-p`) and mounted volumes before creating any accounts. |
| Speaker cannot open a stream URL | Test reachability on the home LAN, verify speaker HTTPS support, or enable the optional HTTP speaker overlay (`compose.speakers.yaml`). |
| Website signed out | Open its integration page, sign in again, and sync. Confirm the browser container is healthy. |
| Browser shows WebRTC unavailable | Check HTTPS, UDP ports `50033`–`50034`, matching device IPv4 address for HTTPS and UDP, and close unused Browser tabs, then choose **Reconnect**. |
| Browser view closes or title is missing | Verify the account's group memberships and role (`Library` accounts play assigned titles without opening the shared browser). |
| Second concurrent browser title is silent | Check `OPRY_BROWSER_STREAMS` and host CPU/memory load. Opry intentionally mutes any browser audio stream whose owning tab cannot be confirmed. |
| A web integration breaks after a site change | Note the Opry version and [integration set/revision](integrations/README.md). Back up before rolling back or upgrading. |

## Recover administrator access

If another super admin can sign in, they can reset your password from **Settings → Household accounts & groups**, which signs out all active sessions for that account.

If no administrator can sign in, reset an account offline from a private terminal on the Docker host using the same project name, `household.env`, and `opry_compose` function. Take a [stopped backup](#keep-and-recover-the-installation) first. The password prompt below needs Python 3 on the host.

```sh
opry_compose down
opry_compose run --rm --no-deps -T trunk user list
```

Locate an account marked `super_admin`, replace `example-admin` below with its username, and supply a new 8–128 character password via hidden prompt:

```sh
python3 -c '
import getpass, sys, warnings
warnings.simplefilter("error", getpass.GetPassWarning)
password = getpass.getpass("New password: ")
if password != getpass.getpass("Repeat password: "):
    sys.exit("Passwords differ. Retry the reset.")
sys.stdout.buffer.write(password.encode("utf-8"))
' | opry_compose run --rm --no-deps -T trunk user reset example-admin --password-stdin
```

Resetting also unlocks and re-enables the account. Resume service with `opry_compose up -d --wait --no-build --pull never`.

If both administrator passkeys are lost, stop the stack and run `opry_compose run --rm --no-deps -T trunk user recover-passkeys example-admin` to clear its passkeys and revoke sessions while keeping its password required, then restart and register a fresh pair.

## Keep and recover the installation

Use full-disk encryption on the host, store backups encrypted off-host, and restrict Docker daemon, volume, `household.env`, and certificate permissions to the host operator. Note that `tar` produces **unencrypted** archives—write them only to encrypted storage.

- `opry_compose down` stops containers while preserving named volumes. **Never pass `--volumes` or `-v`.**
- The `data` volume holds `state.json` and `opry.db` (plus SQLite WAL companion files). Both household services run as UID `1002`. Never attach a household install to a data volume created by the image's default build target, which runs as UID `65534`: the two do not share file ownership.
- **Certificate renewal:** Replace `fullchain.pem` and `privkey.pem` in `OPRY_CERT_DIR` and run `opry_compose restart trunk`.

### Update an installation

Opry does not update itself. To move to a new release:

1. Follow [Backup](#backup) with the current release's files. Keep the current bundle directory, its `compose.image*.yaml` files if it has them, and the local images until the new release is confirmed.
2. Download and verify the new release in a fresh directory, as in [Choose an installation](#choose-an-installation). Do not extract it over the current one.
3. Copy `household.env` into the new directory and compare it with the new `household.env.example`.
4. In the new directory, define `project` and `opry_compose` again with the **same project name**, then repeat the commands in [Build and start](#build-and-start) for your path. For the prebuilt image, first run the image verifier for the new release so that it writes that release's Compose files.
5. Check sign-in, a saved stream address, and playback. A setup token appears only on first setup: if `/setup` opens again, stop and check the project name.

The prebuilt household image has a minimal toolset, so run maintenance commands from the host. Its `tar` archives do not preserve ACLs.

### Backup

Before upgrading, keep the current release files, local images, `household.env`, and certificates, then archive the stopped volumes together. Run this in the shell where `opry_compose` is defined. Omit the `browser` line for direct-only installs. With `compose.pools.yaml`, uncomment the last archive line so the second profile gets its own file:

```sh
backup=/path/to/encrypted/storage/opry-backup
(
  set -eu
  umask 077
  mkdir "$backup"
  opry_compose down
  opry_compose run --rm --no-deps -T --entrypoint tar trunk -C /data -cf - . > "$backup/data.tar"
  opry_compose run --rm --no-deps -T --entrypoint tar browser -C /profile -cf - . > "$backup/profile.tar"
  # opry_compose run --rm --no-deps -T --entrypoint tar browser-separate -C /profile -cf - . > "$backup/profile-separate.tar"
  opry_compose up -d --wait --no-build --pull never
)
```

### Restore and rollback

Restore only from a trusted backup matching the exact Opry release version. Stop the original project first, build the images, and restore into a **new, unused** Compose project name while keeping the host isolated until you verify accounts, revocations, and stream addresses. Use the shell where `backup` and `opry_compose` are still defined, and leave out the profile lines that do not apply. Skip restoring browser profiles if you prefer fresh sign-ins.

```sh
opry_compose down
project=opry-restored
(
  set -eu
  # For the prebuilt path replace the next line with: opry_compose pull trunk
  opry_compose build
  opry_compose run --rm --no-deps -T --entrypoint tar trunk -C /data -xf - < "$backup/data.tar"
  opry_compose run --rm --no-deps -T --entrypoint tar browser -C /profile -xf - < "$backup/profile.tar"
  # opry_compose run --rm --no-deps -T --entrypoint tar browser-separate -C /profile -xf - < "$backup/profile-separate.tar"
  opry_compose up -d --wait --no-build --pull never
)
```

Sign in and confirm a saved speaker address, playback position, and group permissions. A restore does not bring back approval for a dedicated local web media server: approve it again under **Settings → Security & privacy** if you use one. Restoring an older backup restores earlier credentials, sessions, and keys—reapply any password resets or access revocations made since that backup before reopening household access. To roll back an upgrade, deploy the previous Opry version with its matching pre-upgrade backup in fresh volumes; never start an older binary against an upgraded data volume.
