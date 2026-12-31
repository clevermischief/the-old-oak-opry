# The sound check's excerpt

`check.pcm` is the music every step of the sound check plays. Opry embeds an edited excerpt of the track credited below. The check uses no recording from a household.

| Detail | Value |
| --- | --- |
| Piece | "Love Song [instrumental]" by nene |
| Original WAV SHA-256 | `a7073a9edfebd1856db6afc212dfb93efaa7d0b52cf60f99d6d5e74550438d5d` |
| Source | <https://opengameart.org/content/love-song-instrumental>, file `love_song.wav` (16-bit, 44.1 kHz, stereo) |
| License | [CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/), verified on the source page. The command below reproduces the excerpt checksum byte for byte. |
| Excerpt | 1:32 to 1:57, 25 seconds |
| Changes | 1.2 dB quieter, so that MP3 encoding does not clip it; a 20 ms fade in and a 300 ms fade out |
| Format | Raw sound as the trunk carries it: 16-bit, 44.1 kHz, stereo, little-endian. 4,410,000 bytes |
| Measured | 983 kbit/s as FLAC, true peak −1.3 dBTP, −12.7 LUFS |
| SHA-256 | `203afe59f228feec34621ebb4260a2b0d4b02e8965e08fd78c6ff389cd327d0e` |

It was chosen because it is dense: guitar, bass and drums across both channels. As FLAC it needs about as many bits as loud music does, so a speaker that plays this step will keep up with real music. A tone or a voice would need a third as many and prove less.

To hear it:

```sh
ffplay -f s16le -ar 44100 -ch_layout stereo sound/check.pcm
```

To make it again from the source file:

```sh
ffmpeg -ss 92 -t 25 -i love_song.wav \
  -af "volume=-1.2dB,afade=t=in:st=0:d=0.02,afade=t=out:st=24.7:d=0.3" \
  -ar 44100 -ac 2 -f s16le sound/check.pcm
```

After changing it, run `cargo test` (its length is checked) and `node scripts/check_hearing.mjs` (it must hold nothing a phone would take for a step's signal).
