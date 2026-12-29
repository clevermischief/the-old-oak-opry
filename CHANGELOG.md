# Release notes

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
