# How Opry works

The Old Oak Opry is a self-hosted Rust audio bridge designed around three parts:

- **Trunk** — the long-running Rust service that authenticates household devices (phones, tablets, and computers), manages the unified collection, transcodes or relays live audio, and enforces playback lifecycle rules.
- **Roots** — sound sources feeding the trunk, such as a built-in test tone or isolated browser tabs. Direct media servers (Audiobookshelf and Subsonic) stream straight into the trunk without a separate root process.
- **Branches** — stable, keyed stream addresses (`/s/<key>`) that any network audio speaker can fetch. The trunk never depends on speaker makes or controller-specific protocols.

![The Old Oak Opry architecture and household flow](assets/architecture.svg)

## Streaming and audio pipeline

- **Transient audio only:** Live playback audio stays in memory for less than a second and is never written to disk. Optional purchased-file transfers for authorized connected apps are a separate, explicitly granted operation (disabled in the default household installation).
- **Stream addresses:** The front listener serves both `/s/<key>` and `/s/<key>/1.mp3`, plus per-chapter addresses (`/s/<key>/chapter-<n>.mp3`) for supported direct audiobooks. `HEAD` requests return the content type immediately without starting playback.
- **Playback lifecycle:** Direct titles start immediately with their own audio. Browser and root sources start after sustained listening (750 ms by default) and pause three seconds after the last listener leaves. Visits, bookmarks, and newly seen speakers are recorded only after a listener stays for at least three seconds, so short stream probes leave nothing behind.
- **Formats and sound check:** Every speaker receives 128 kbit/s MP3 by default, sharing one child-process FFmpeg encoder per branch. Lossless WAV and FLAC streams are encoded in pure Rust (`src/wav.rs`, `src/flac.rs`); a direct title whose sample rate or channel layout must change for the speaker goes through an FFmpeg child process instead. A speaker receives FLAC, WAV, or 320 kbit/s MP3 only after a signed-in household member confirms it with the sound check or a super admin chooses it manually. The sound check measures test tones locally in the listening device's browser (`web/hear.js`)—microphone audio is never sent, stored, or logged.
- **Speaker identity:** Speakers are matched by home IP address and self-reported `User-Agent`. If a known address reports a new identity, Opry falls back to 128 kbit/s MP3 until an administrator confirms whether it is the same speaker.

## Isolated household browser

The optional browser container runs websites' official players so you can sign in from a phone, tablet, or computer without exposing credentials to custom scrapers:

- **Display-driven control:** On Linux, the browser agent drives the browser through its virtual display, keyboard, mouse, and accessibility interface with no open debugging or remote-control port.
- **Per-title isolation:** Multiple concurrent titles play in separate tabs with isolated audio outputs. If the agent cannot positively confirm which tab owns an audio stream, it withholds the audio rather than leaking another title's sound. Idle playback tabs close after five minutes of silence.
- **Network containment:** The browser container runs with no LAN or internet network interface. Outbound HTTPS (TCP 443 only) travels over a Unix socket to a dedicated gateway container that blocks private/LAN ranges and plain HTTP.
- **WebRTC device view:** Interactive browser frames and input travel directly between signed-in household devices and Opry over encrypted WebRTC channels (UDP 50033 and 50034, one worker process per active view). The trunk re-verifies the user's session and role on every command.

## Trust boundaries and persistence

- **Household access:** The production Compose setup enforces HTTPS and per-device sign-in with Argon2id credential hashing. Account lists remain hidden until sign-in. Overlapping household groups govern the **Library**, **Integrations**, and **Group admin** roles, and a **Super admin** manages every group and system settings. Every account signs in with a password or PIN, and a super admin needs a password. Local password super admins may register two WebAuthn passkeys as a second factor.
- **Stream URLs:** Each stream address contains an independent random key and works on the home network without a browser session. The optional HTTP speaker overlay (`compose.speakers.yaml`) exposes keyed streams only; anyone observing LAN HTTP traffic can read the stream key and audio.
- **Connected apps:** External home programs connect to the private listener (`127.0.0.1:7461` unless `OPRY_API_ADDR` is set) using per-app bearer keys under the [Home Media Contracts](contracts/README.md). `compose.yaml` keeps this listener inside the trunk container; the optional `compose.apps.yaml` publishes it on the LAN address over plain HTTP. It answers only home network addresses and Opry's own machine. Catalog access, live session visibility (which never exposes speaker names), playback controls, file transfers, and listening reports are granted independently. Revoking an app key takes effect immediately without breaking previously issued stream addresses.
- **Durable storage:** The data volume stores `state.json` (sources, branches, integrations, keys, and settings) and WAL-mode SQLite `opry.db` (accounts, groups, sessions, passkey registrations, speaker grants, listening activity visits, and system metrics). Activity history follows the configured retention period (`0` disables finished visit storage completely); 24h/7d/30d system metrics are configured independently.
- **Privacy in logs:** Keys, stream paths, titles, artists, speaker names, usernames, credentials, session cookies, and user input are excluded from logs.

## Codebase layout

| Directory | Responsibility |
| --- | --- |
| `src/frontdoor.rs`, `src/streamdoor.rs`, `src/api.rs`, `src/appdoor.rs` | HTTP/HTTPS listeners, stream serving, private API, and connected-app endpoints |
| `src/auth/` | Per-device authentication, Argon2id hashing, sessions, group RBAC, and WebAuthn passkeys |
| `src/trunk/` | Core bridge state, playback rules, branches, remote control, speaker registry, and activity |
| `src/direct/` | Direct Audiobookshelf and Subsonic/Navidrome clients, chapters, music, and progress sync |
| `src/browser/`, `browser/` | Linux display-driven browser agent, tab/audio routing, WebRTC worker (`browser/rtc/`), and sandbox config |
| `src/store/` | `state.json` persistence and SQLite (`opry.db`) migrations and queries |
| `src/wav.rs`, `src/flac.rs`, `src/encode.rs`, `src/transcode.rs` | Pure-Rust lossless encoders and child-process FFmpeg MP3 encoding |
| `integrations/` | Built-in integration definitions and versioned set manifests |
| `web/` | Mobile-first HTML, CSS, and JavaScript web app (for phones, tablets, and computers), embedded by `src/pages.rs` |
