# Install Opry on a home network

Use a 64-bit Linux AMD64 host with Docker Engine, BuildKit, Docker Compose v2 (`up --wait`), a POSIX shell, and internet access for the initial image build. *(64-bit Linux ARM64 bundles are also published as **alpha** and have not been tested on physical ARM64 hardware yet.)* Bind Opry to a private, source-preserving home network interface, keep it off the public internet, and ensure your household devices (phones, tablets, computers) and speakers can reach the host directly.

The base installation connects directly to supported media servers (Audiobookshelf and Subsonic/Navidrome). Add the optional household browser overlay to sign into supported web libraries (Audible US, Libby, Libro.fm, and Spotify) from your device. The browser keeps a persistent profile and publishes no ports; only grant browser access to people you trust with its signed-in websites.

## Choose an installation

**Linux Compose bundle (recommended).** Run `uname -m` on the Docker host and select `linux-amd64` (`x86_64`) or the alpha `linux-arm64` (`aarch64`) archive (32-bit ARM is not supported). Download the `.tar.gz` archive, its `.sha256` checksum, and the matching `.sha256.sig` signature. The bundle contains the precompiled `opry` trunk and `opry-rtc` worker—no Git checkout or Rust toolchain is required.

Verify the signature with OpenSSH (`ssh-keygen -Y verify`). Place the trusted release public key in `$HOME/.ssh/opry_allowed_signers` as a single line starting with `opry-release`, a space, and the full public key. Confirm the key fingerprint through an independent channel before first use or key rotation, and stop if any verification step fails.

```sh
case "$(uname -m)" in
  x86_64) file=opry-0.1.0-linux-amd64.tar.gz ;;
  aarch64) file=opry-0.1.0-linux-arm64.tar.gz ;;
  *) echo "Unsupported CPU" >&2; exit 1 ;;
esac
ssh-keygen -Y verify -f "$HOME/.ssh/opry_allowed_signers" -I opry-release \
  -n release@theoldoakopry.com -s "$file.sha256.sig" < "$file.sha256" &&
  sha256sum "$file" | cmp - "$file.sha256" &&
  tar -xzf "$file" &&
  cd "${file%.tar.gz}" &&
  sha256sum -c SHA256SUMS
```

**Source archive or Git checkout.** For the signed source ZIP, run the same verification commands with `file=opry-0.1.0-source.zip` and extract it. From the source directory, run `sh scripts/build-linux.sh` to compile `dist/opry` and `dist/opry-rtc`.

Both options build the runtime Docker images locally, fetching Debian packages, speech tools, and the pinned voice model. Including the optional browser overlay also downloads a pinned Google Chrome package directly from Google and verifies its SHA-256 during the build; review the [Chrome terms](https://www.google.com/chrome/terms/) before enabling it, and keep the resulting image and build cache local.

## Prepare the host

1. Reserve a private IPv4 address for the host, point a home DNS name at it, and obtain a TLS certificate for that name from an authority your devices and speakers trust. Keep certificate issuance credentials outside Opry.
2. Place the certificate chain (leaf first) in `fullchain.pem` and the matching unencrypted PEM private key in `privkey.pem` inside a dedicated directory outside the installation folder. Grant UID `1002` read access to both files and execute (search) access to the directory, keeping the private key restricted.
3. In the installation directory, run `cp household.env.example household.env` and set `OPRY_BIND_IP`, `OPRY_HOST` (DNS name without scheme or port), `OPRY_CERT_DIR` (absolute path), and `OPRY_HOME_NETWORKS` (comma-separated private CIDR ranges). Ensure shell environment variables with those names are unset so `household.env` takes effect.
4. Allow the configured HTTPS port (`7460` by default) from the home network only, and verify that addresses outside `OPRY_HOME_NETWORKS` are refused. The private API and root ports stay internal to the trunk container.
5. If enabling the household browser, allow UDP **50033** and **50034** from the home network to `OPRY_BIND_IP` without NAT or port translation (one port per open Browser view). Direct-only installations can leave both UDP ports closed.

## Build and start

Run from the installation directory using a dedicated Compose project name (each project owns its own data and profile volumes). For direct media servers only, omit `-f compose.browser.yaml`.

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

- **Add the browser later:** Re-include `-f compose.browser.yaml` and rerun the build and start commands with the same project name. Existing trunk data is preserved.
- **Chrome download fails:** Check for an updated Opry release rather than disabling checksum checks. Existing installations can restart from local images with `opry_compose up -d --wait --no-build --pull never`.
- **Speakers that require plain HTTP:** Add `-f compose.speakers.yaml` before `"$@"` in `opry_compose` and allow `OPRY_SPEAKER_PORT` (`7463`) on the home network only. Copied speaker URLs will use HTTP on that port (unencrypted on the LAN); HTTPS stream URLs remain active, and household devices always use HTTPS.

## Docker usage and parameters

The verified Linux Compose bundle includes `compose.yaml` (direct servers) plus optional overlay files controlled by `household.env`. Below is the self-contained base Compose example, a matching `household.env`, and a single-container `docker run` equivalent for direct servers only.

### Docker Compose (`compose.yaml`, direct servers)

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
      - OPRY_PUBLIC_URL=https://opry.home.example:7460   # Required: base URL copied for speaker streams
      - OPRY_PHONE_ORIGIN=https://opry.home.example:7460 # Required: trusted HTTPS origin for device sign-in
    ports:
      - 192.168.1.20:7460:7460                  # Required: HTTPS web app and speaker streams (LAN IP only)
      # - 192.168.1.20:7463:7463                # optional: plain-HTTP speaker streams (compose.speakers.yaml)
      # - 192.168.1.20:50033:50033/udp          # optional: WebRTC browser view 1 (compose.browser.yaml)
      # - 192.168.1.20:50034:50034/udp          # optional: WebRTC browser view 2 (compose.browser.yaml)
    volumes:
      - opry_data:/data                         # Required: persistent SQLite DB, accounts, and stream keys
      - /path/to/certs:/certs:ro                # Required: read-only TLS certificate directory

volumes:
  opry_data:
```

### Environment file (`household.env`)

```ini
# Required
OPRY_BIND_IP=192.168.1.20           # Private LAN IPv4 address on the Docker host
OPRY_HOME_NETWORKS=192.168.1.0/24   # Comma-separated private CIDR ranges allowed to connect
OPRY_HOST=opry.home.example         # Home DNS name without scheme or port
OPRY_CERT_DIR=/path/to/certs        # Absolute host path holding fullchain.pem and privkey.pem
OPRY_HTTPS_PORT=7460                # HTTPS port published on OPRY_BIND_IP

# Optional (used by compose.browser.yaml, compose.speakers.yaml, and compose.pools.yaml)
OPRY_TZ=Etc/UTC                     # optional: timezone seen inside the household browser
OPRY_BROWSER_STREAMS=4              # optional: max concurrent browser tabs (1-12)
OPRY_BROWSER_MEMORY=3g              # optional: memory cap per browser container
OPRY_BROWSER_CPUS=4                 # optional: CPU cap per browser container
OPRY_SPEAKER_PORT=7463              # optional: plain-HTTP port for legacy speakers
OPRY_WEB_HOSTS=                     # optional: exact comma-separated public HTTPS host allowlist
OPRY_WEB_DENY=                      # optional: extra IP/CIDR blocks denied in browser gateways
OPRY_WEB_MEDIA=                     # optional: one exact hostname=ipv4 private HTTPS media server
OPRY_SEPARATE_STREAMS=2             # optional: max tabs for the second browser pool
OPRY_SEPARATE_HOSTS=                # optional: exact public HTTPS host allowlist for the second pool
OPRY_SEPARATE_MEDIA=                # optional: private HTTPS media server for the second pool
```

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

### Parameters

| Parameter | Required | Purpose |
| --- | --- | --- |
| `-p <LAN_IP>:7460:7460` | Required | HTTPS web interface and speaker stream URLs (bind to a private LAN IP only). |
| `-p <LAN_IP>:7463:7463` | Optional | Plain-HTTP stream port for speakers that cannot use HTTPS (`compose.speakers.yaml`). |
| `-p <LAN_IP>:50033-50034:50033-50034/udp` | Optional | Direct LAN UDP ports for encrypted WebRTC browser views (`compose.browser.yaml`, one port per open view). |
| `-e OPRY_HOME_NETWORKS` | Required | Comma-separated private CIDR ranges allowed to reach Opry; callers outside these ranges are rejected. |
| `-e OPRY_PUBLIC_URL` | Required | Base URL embedded in copied speaker stream addresses. |
| `-e OPRY_PHONE_ORIGIN` | Required | Trusted HTTPS origin for household device sign-in and WebAuthn passkeys. |
| `-e OPRY_TZ` | Optional | Timezone exposed inside the browser container (default `Etc/UTC`). |
| `-e OPRY_BROWSER_STREAMS` | Optional | Maximum concurrent tabs in the default browser pool (`1`–`12`, default `4`). |
| `-e OPRY_BROWSER_MEMORY` / `OPRY_BROWSER_CPUS` | Optional | Per-container memory (`3g`) and CPU (`4`) limits for the browser service. |
| `-e OPRY_WEB_HOSTS` / `OPRY_SEPARATE_HOSTS` | Optional | Exact comma-separated public HTTPS host allowlist for each browser gateway (empty allows any public HTTPS host). |
| `-e OPRY_WEB_DENY` | Optional | Additional IP addresses or CIDRs blocked across both browser gateways. |
| `-e OPRY_WEB_MEDIA` / `OPRY_SEPARATE_MEDIA` | Optional | Single exact `hostname=ipv4` private HTTPS media server allowed for a browser pool (also requires device approval in Settings). |
| `-v opry_data:/data` | Required | Persistent state (`state.json`) and SQLite database (`opry.db`) holding accounts, groups, and stream keys. |
| `-v /path/to/certs:/certs:ro` | Required | Read-only host directory with `fullchain.pem` and `privkey.pem` readable by UID `1002`. |

### Optional Compose overlays

Combine overlays with `-f` after `compose.yaml` (using the same `-p` project name):

| Overlay file | What it adds |
| --- | --- |
| `compose.browser.yaml` | Adds the isolated `browser` container (`network_mode: none`, Chrome + seccomp, persistent `profile` volume) and TCP-443 `web-access` egress gateway. |
| `compose.speakers.yaml` | Publishes plain-HTTP speaker stream URLs on `OPRY_SPEAKER_PORT` (`7463`) while keeping household devices on HTTPS. |
| `compose.pools.yaml` | Adds a second isolated browser pool (`separate`) with its own profile volume, tabs, audio, and gateway (place after `compose.browser.yaml`). |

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

If no administrator can sign in, reset an account offline from a private terminal on the Docker host using the same project name, `household.env`, and `opry_compose` function (take a [stopped backup](#keep-and-recover-the-installation) first):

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

Use full-disk encryption on the host, store backups encrypted off-host, and restrict Docker daemon, volume, `.env`, and certificate permissions to the host operator. Note that `tar` produces **unencrypted** archives—write them only to encrypted storage.

- `opry_compose down` stops containers while preserving named volumes. **Never pass `--volumes` or `-v`.**
- The `data` volume holds `state.json` and `opry.db` (plus SQLite WAL companion files). Both household services run as UID `1002`; never attach a fresh household install to a standalone UID `65534` volume.
- **Certificate renewal:** Replace `fullchain.pem` and `privkey.pem` in `OPRY_CERT_DIR` and run `opry_compose restart trunk`.

### Backup

Before upgrading, keep the current release files, local images, `household.env`, and certificates, then archive the stopped volumes together (omit the `browser` line for direct-only installs; repeat with `browser-separate` if using `compose.pools.yaml`):

```sh
backup=/path/to/encrypted/storage/opry-backup
(
  set -eu
  umask 077
  mkdir "$backup"
  opry_compose down
  opry_compose run --rm --no-deps -T --entrypoint tar trunk -C /data -cf - . > "$backup/data.tar"
  opry_compose run --rm --no-deps -T --entrypoint tar browser -C /profile -cf - . > "$backup/profile.tar"
  opry_compose up -d --wait --no-build --pull never
)
```

### Restore and rollback

Restore only from a trusted backup matching the exact Opry release version. Stop the original project first, build the images, and restore into a **new, unused** Compose project name while keeping the host isolated until you verify accounts, revocations, and stream addresses (skip restoring browser profiles if you prefer fresh sign-ins):

```sh
opry_compose down
project=opry-restored
(
  set -eu
  opry_compose build
  opry_compose run --rm --no-deps -T --entrypoint tar trunk -C /data -xf - < "$backup/data.tar"
  opry_compose run --rm --no-deps -T --entrypoint tar browser -C /profile -xf - < "$backup/profile.tar"
  opry_compose up -d --wait --no-build --pull never
)
```

Sign in and confirm a saved speaker address, playback position, and group permissions. Restoring an older backup restores earlier credentials, sessions, and keys—reapply any password resets or access revocations made since that backup before reopening household access. To roll back an upgrade, deploy the previous Opry version with its matching pre-upgrade backup in fresh volumes; never start an older binary against an upgraded data volume.
