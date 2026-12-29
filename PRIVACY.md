# Privacy statement

The Old Oak Opry is a self-hosted household audio bridge designed to run entirely on your private home network. Clever Mischief does not operate any cloud service for Opry and receives no data from your installation.

## Telemetry and analytics

- **No telemetry or tracking:** Opry collects and transmits no analytics, usage statistics, crash reports, or update checks to Clever Mischief or any third party.
- **Speech engine opt-out:** Local speech announcement rendering disables ONNX Runtime telemetry before loading the speech engine (`ORT_DISABLE_TELEMETRY=1`).

## Data kept on your host

All persistent data stays in the volumes you configure on your own machine:

| Storage | What it contains | Retention and control |
| --- | --- | --- |
| `state.json` (`/data`) | Configured sources, stream branches, keys, integrations, speaker names/formats, and settings. | Retained until edited or removed. Never stores audio. |
| `opry.db` (`/data`) | Household accounts (Argon2id credential hashes), groups, sessions, WebAuthn passkey registrations, speaker grants, optional listening activity visits, and optional 24h/7d/30d system usage rollups. | Set `OPRY_ACTIVITY_DAYS=0` (or choose **0 days** in **Settings**) to disable finished listening history completely. System metrics are toggled independently via `OPRY_METRICS_ENABLED`. |
| Browser profile (`/profile`, optional) | Persistent Chrome profile for websites you sign into through the optional household browser. | Clear a single website via **Settings → Security & privacy → Forget now**, enable automatic cleanup on idle/close, or wipe the entire profile with **Erase browser profile**. |

## Data never stored or logged

- **Live playback audio:** Audio passes through memory for less than one second and is never recorded or written to disk. *(Optional purchased-file copying for authorized connected apps temporarily holds a downloaded file until read or expired after five idle minutes; this feature is disabled in the default household installation.)*
- **Microphone audio:** During the speaker sound check, your device's microphone is analyzed locally inside your web browser (`web/hear.js`) to detect test tones. Audio from the microphone is never recorded, transmitted to Opry, stored, or logged.
- **Sensitive fields in logs:** Opry excludes API keys, stream keys and paths, titles, artists, speaker names, usernames, emails, PINs/passwords/hashes, session cookies, connected-app labels, and text typed into the household browser from application logs.
- **Private listening mode:** Enabling **Private listening** on a device skips recording finished Activity visits for that session and hides title metadata from local media controls.

## Network connections you initiate

Opry only makes outbound connections that you explicitly configure or trigger:

- **Direct media servers:** Connects to the Audiobookshelf or Subsonic/Navidrome servers you configure using the API keys you supply.
- **Optional household browser:** Runs without LAN access and routes outbound HTTPS (TCP port 443 only) through its dedicated gateway to websites you visit or sign into. Those websites remain governed by their own privacy policies and terms.
- **Local image builds:** Building Docker images locally downloads Debian base packages, FFmpeg, the pinned Piper speech model, and—only if you enable `compose.browser.yaml`—a checksum-verified Google Chrome package directly from Google.
- **Optional home DNS lookup:** To label unnamed speakers on the Activity page, Opry may query your local home network's DNS server for private LAN IP addresses only, keeping results in memory.

## Security and reporting

See [SECURITY.md](SECURITY.md) for private vulnerability reporting and [INSTALL.md](INSTALL.md#protect-a-shared-browser) for multi-profile isolation, access revocation, and backup encryption guidance.
