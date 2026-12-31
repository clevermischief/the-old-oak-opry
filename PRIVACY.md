# Privacy statement

The Old Oak Opry is a self-hosted household audio bridge designed to run entirely on your private home network. Clever Mischief does not operate any cloud service for Opry and receives no data from your installation.

## Telemetry and analytics

- **No telemetry or tracking:** Opry collects and transmits no analytics, usage statistics, crash reports, or update checks to Clever Mischief or any third party.
- **Speech engine opt-out:** Local speech announcement rendering disables ONNX Runtime telemetry before loading the speech engine (`ORT_DISABLE_TELEMETRY=1`).

## Data kept on your host

All persistent data stays in the volumes you configure on your own machine:

| Storage | What it contains | Retention and control |
| --- | --- | --- |
| `state.json` (`/data`) | Configured sources and media-server accounts (server address, username, and API key), synced titles and library loans, stream addresses and their keys, speaker names, home network addresses and formats, speaker controllers and connected apps (labels and keys), and settings. | Retained until edited or removed. Never stores audio. |
| `opry.db` (`/data`) | Household accounts (usernames, display names, optional email addresses, and Argon2id credential hashes), groups, sessions, WebAuthn passkey registrations, speaker grants, optional listening activity (title, the listener's home network address, speaker name, and times), records of files copied by connected apps, and optional 24h/7d/30d system usage rollups. | A super admin chooses how long finished listening history is kept under **Settings → Activity history** (30 days unless changed); **No history** stores none. A super admin turns system usage recording on or off under **Settings → System usage**; turning it off erases what was recorded. `OPRY_ACTIVITY_DAYS` and `OPRY_METRICS_ENABLED` in `household.env` set where both start, and a choice made in Settings wins. |
| Browser profile (`/profile`, optional) | Persistent Chrome profile for websites you sign into through the optional household browser, including Chrome's disk cache (up to 128 MB). | Clear a single website via **Settings → Security & privacy → Forget now**, enable automatic cleanup on idle/close, or wipe the entire profile with **View browser → Erase this browser → Erase browser profile**. |

## Data never stored or logged

- **Live playback audio:** Audio passes through memory for less than one second and is never recorded or written to disk. *(Copying files is a separate operation for connected apps that hold the **May copy files** grant: Opry reads a title's original files from your direct media server when the app asks. Copying purchased titles through the household browser temporarily holds a downloaded file until read or expired after five idle minutes, and is disabled in the default household installation.)*
- **Microphone audio:** During the speaker sound check, your device's microphone is analyzed locally inside your web browser (`web/hear.js`) to detect test tones. Audio from the microphone is never recorded, transmitted to Opry, stored, or logged.
- **Sensitive fields in logs:** Opry excludes API keys, stream keys and paths, titles, artists, speaker names, usernames, emails, PINs/passwords/hashes, session cookies, connected-app labels, and text typed into the household browser from application logs. Logs do include the home network addresses of callers and speakers and internal identifiers.
- **Private listening mode:** Enabling **Private listening** on a device skips recording finished Activity visits for that session and hides title metadata from local media controls.

## Network connections you initiate

Opry only makes outbound connections that you explicitly configure or trigger:

- **Direct media servers:** Connects to the Audiobookshelf or Subsonic/Navidrome servers you configure using the API keys you supply.
- **Speaker controllers:** Sends play and stop commands to the speaker controllers you configure.
- **Optional household browser:** Runs without LAN access and routes outbound HTTPS (TCP port 443 only) through its dedicated gateway to websites you visit or sign into. The only exception is one dedicated private media server, if you configure and approve it. Those websites remain governed by their own privacy policies and terms.
- **Local image builds:** Building Docker images locally downloads the Debian base image and packages (including FFmpeg), the Piper speech engine from PyPI, the pinned Piper voice model from Hugging Face, and—only if you enable `compose.browser.yaml`—a checksum-verified Google Chrome package directly from Google.
- **Prebuilt images:** Choosing the prebuilt images downloads them, and their source and SBOM if you ask for them, from Docker Hub or GitHub Container Registry. Adding the household browser to them also downloads the pinned Chrome package from Google.
- **Optional home DNS lookup:** To show a name beside a home network address on the Activity and Speakers pages, Opry can ask a name server about private LAN IP addresses only, keeping results in memory. It sends these questions only to a name server that itself has a private address on the home network: the one you name in `OPRY_HOME_DNS`, such as your router, or one the host already lists. It never asks a resolver on its own machine or in Docker, because those pass questions on to servers Opry cannot see. With the bundled Compose files and `OPRY_HOME_DNS` left empty, Opry looks up no names. What your own name server does with a question it cannot answer is up to that device.

## Security and reporting

See [SECURITY.md](SECURITY.md) for private vulnerability reporting and [INSTALL.md](INSTALL.md#protect-a-shared-browser) for multi-profile isolation and access revocation, and [Keep and recover the installation](INSTALL.md#keep-and-recover-the-installation) for backup encryption guidance.
