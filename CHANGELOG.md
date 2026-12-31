# Release notes

## Unreleased

- Added direct links to each Docker image on Docker Hub and the GitHub Container Registry, and corrected a GitHub packages link that did not open.

## 0.1.1 — household image beta

- Added a verified, digest-pinned Docker Compose installation for direct media servers on Linux AMD64. See the [installation guide](INSTALL.md#prebuilt-household-image) for verification, source, notices and the software bill of materials. The release page names each registry that holds the image.
- Added a check for local time zone offsets in source archives.
- Adjusted the installed app icon so the entire record and tonearm fit inside the maskable area.
- Device name lookups for Activity and Speakers now go only to a name server on the home network. Opry no longer asks a resolver on its own machine or in Docker, which could pass the question on. Set `OPRY_HOME_DNS` in `household.env` to your home name server to show device names in a Docker installation.
- A super admin can turn system usage recording on or off under **Settings → System usage**; turning it off erases what was recorded. `household.env` can also set `OPRY_METRICS_ENABLED` and `OPRY_ACTIVITY_DAYS`.
- Corrected the home contracts: the speaker controller guide and examples cover `occupancy`, the catalog's OpenAPI file lists `401`, `429` and `503` answers, `listening-reports` is marked as major 1 in use, and a title's example duration is in whole seconds.
- Removed an unexplained label from the architecture diagram.
- Added `compose.apps.yaml`, an optional overlay that lets [connected apps](INSTALL.md#connected-apps) reach a Docker installation. The private listener now refuses callers outside `OPRY_HOME_NETWORKS`, except Opry's own machine.
- Added a Docker Compose example for the prebuilt image on Docker Hub and the GitHub Container Registry.
- Corrected the installation guide: the `household.env` example no longer puts comments after empty values (which stopped the browser gateway), the settings and `docker run` tables match the bundled Compose files, and updating any installation is described step by step.
- On a wide window, each icon in the top menu now sits beside its label. Page text says "this device" where a tablet or computer can show it too.
- Removed a green speck under the app icon’s tonearm pivot. The logo words, record grooves, stylus, and diagram details now have separate Inkscape layers.
- The prebuilt installation now includes the household browser. A second image holds everything the browser needs except Google Chrome, which your own Docker host downloads from Google, verifies and adds. The image verifier checks both images and writes the matching Compose files.

## 0.1.0 — initial beta

- Manage sources, listeners, groups, and playback from any phone, tablet, or computer over HTTPS, using direct media servers, an optional isolated household browser, or both.
- Build local Docker images from a precompiled Linux AMD64 Compose bundle, an **alpha (untested)** Linux ARM64 bundle, or a source checkout. Including the optional browser service downloads Google Chrome locally during the image build.
- Stream low-latency direct audio (with pure-Rust WAV and FLAC encoding and child-process FFmpeg MP3 encoding), immediate kind-aware browser startup cues, and an embedded browser player with media controls.
- Generate spoken announcements locally with Piper and a pinned English voice model.
- Preserve permanent stream addresses across restarts, and verify higher-quality speaker formats with the local microphone sound check.
- Require per-device username sign-in over HTTPS with group-scoped roles, optional dual-passkey second factor for super admins, and independent permission grants for connected apps.
- Operate the household browser from signed-in devices over encrypted WebRTC (UDP 50033 and 50034 on the home network); both Linux bundles include the `opry-rtc` worker.
- Ships with [Integration set 2](integrations/README.md): Audible (US), Libro.fm, and Spotify at revision 2; Audiobookshelf, Libby, and Subsonic at revision 1.

This beta is intended for evaluation on private home networks. No automatic updates or long-term support are included; always keep a matching backup before upgrading. Website layouts, speaker behavior, and browser sign-in persistence can vary—verify your own setup before relying on it.
