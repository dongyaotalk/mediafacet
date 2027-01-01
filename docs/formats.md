# Audio format capability and rejection matrix · M04

`mediafacet-decode` provides injectable, byte-budgeted `Read + Seek` probing, fixed-frame-block PCM decoding and explicit seek landing positions backed by `symphonia = "=0.6.1"` (`default-features = false`). No Symphonia types are exposed in the public API.

## Supported and conditional matrix

All supported audio tracks must satisfy the v0.1 baseline audio contract: **1–2 channels** (mono or stereo) and **8,000–96,000 Hz** sample rate. Output blocks are normalized interleaved `f32` PCM (`1..=max_frames_per_block` frames per `decode_next()` call).

| Container | Codec / Profile | Bit depth | Default build | `--features aac` | Gapless trimming | Seek contract | Verification assertion |
| --- | --- | --- | --- | --- | --- | --- | --- |
| RIFF WAVE (`wav`) | Signed PCM `s16le` | 16-bit | Available | Available | Exact PCM | Frame-exact (`≤ 1` input frame; 0-frame trim inside `seek()`) | Exact integer sample recovery across 8/44.1/48/96 kHz, mono & stereo |
| Native FLAC (`flac`) | FLAC lossless | 16-bit, 24-bit | Available | Available | Exact PCM | Packet-accurate (`landed ≤ requested`), exact `landed` reported | Bit-identical 16-bit match vs WAV; exact 24-bit signed recovery (`-2²³..2²³-1`); MD5 verified on unseeked EOF |
| MPEG Elementary (`mp3`) | MPEG-1/2 Layer III (CBR & VBR) | Lossy | Available | Available | Yes (via Xing/LAME delay & padding) | Packet-accurate (`landed ≤ requested`, target `≤ 100 ms`), exact `landed` reported | Distinct true CBR (`128 kbps`) & true VBR (`32/192/256/320 kbps`) fixtures; burst RMS energy vs silence & post-seek burst alignment |
| ISO/MP4 (`isomp4`, `.m4a`/`.mp4`) | AAC-LC (`AudioObjectType = 2`, 1024-sample frame, audio-only) | Lossy | Unavailable (`FeatureDisabled`) | Available (conditional) | **No** (Symphonia 0.6.1 `isomp4`/`aac` does not trim encoder priming) | Packet-accurate (`landed ≤ requested`, target `≤ 100 ms`), exact `landed` reported | Verified explicitly under `--features aac`; HE-AAC/SBR profile and video tracks rejected |

> [!NOTE]
> `ISO/MP4 + AAC-LC` is an **opt-in conditional capability** behind Cargo feature `aac` (`symphonia/isomp4` + `symphonia/aac`). Default builds do not compile `symphonia-format-isomp4` or `symphonia-codec-aac`. Symphonia's `AacDecoder` only decodes AAC-LC (`AudioObjectType::Lc`, `samples == 1024`, `channels <= 2`, no explicit SBR) and ignores in-band SBR extension payloads; MediaFacet does not claim HE-AAC, gapless AAC or raw ADTS support.

## Explicitly rejected combinations and negative cases

| Category | Examples | Expected error |
| --- | --- | --- |
| Uncompiled or excluded containers | ISO/MP4 without `--features aac`, Ogg, MKV/WebM, AIFF, CAF, raw ADTS | `DecodeError::UnsupportedContainer` |
| Excluded codecs or profiles | WAV `u8`/float/ADPCM/A-law, MP1/MP2, ALAC, HE-AAC / SBR (`AudioObjectType = 5`) | `DecodeError::UnsupportedCodec` |
| Out-of-contract audio specs | `0` or `≥ 3` channels, `< 8,000` Hz or `> 96,000` Hz, 8-bit or 32-bit FLAC | `DecodeError::UnsupportedAudioSpec` |
| Video-only or video-bearing containers | ISO/MP4 with `hdlr = "vide"` (`avc1`, etc.), RIFF `AVI ` (both default and `--features aac`) | `DecodeError::NoSupportedTrack` |
| Spoofed / fake extensions | Plain text, PNG, Ogg, WebM or a lone fake `0xFF 0xFB` sync word with `.wav`/`.flac`/`.mp3`/`.m4a` hint | `UnsupportedContainer` / `InvalidData`; valid content with mismatched hint sets `extension_mismatch = true` (`ContentFirst`) or fails with `ExtensionMismatch` (`StrictExtension`) |
| Empty or truncated containers | 0-byte input, truncated RIFF/`data`, truncated FLAC `StreamInfo`/frame (MD5 failure), truncated ID3v2/MP3, truncated ISO/MP4 | `DecodeError::EmptySource` / `DecodeError::Truncated` |
| Oversized metadata | ID3v2 tag, FLAC metadata block(s), RIFF `LIST`/`id3 ` chunk, or ISO/MP4 `meta`/`udta` box exceeding `DecodeLimits::max_metadata_bytes` (default 64 KiB; ID3v2 hard cap 1 MiB) | `DecodeError::MetadataTooLarge` (rejected from headers before reading payload) |
| Read budget exceeded | Stream requiring more than `max_probe_bytes` during probe/open or `max_packet_read_bytes` during `decode_next()`/`seek()` | `DecodeError::BudgetExceeded` (underlying reader reads `≤ limit` bytes) |
| Corrupt timestamps | Regressing or duplicate packet PTS, `pts < dts`, negative PTS beyond encoder delay, or packet starting past known duration | `DecodeError::CorruptTimestamp` |
| Unseekable streams & out-of-bounds seeks | Non-seekable `Read + Seek` returning `Unsupported`/`NotSeekable`; `seek(t)` with `t > duration` | `DecodeError::Unseekable` / `DecodeError::OutOfBounds` |
| Reader cursor preservation | Short reads (e.g. 7-byte chunks) and any probe/open failure from offset `0` or non-zero offset | Caller stream position is always restored to its original offset |

## Resource budgets (`DecodeLimits`)

| Limit | Default | Allowed range | Purpose |
| --- | --- | --- | --- |
| `max_probe_bytes` | `262,144` (256 KiB) | `64 B ..= 16 MiB` | Hard upper bound on bytes read across prefix inspection and format probing |
| `max_metadata_bytes` | `65,536` (64 KiB) | `0 B ..= 1 MiB` | Hard upper bound on ID3v2 / FLAC / RIFF / MP4 metadata sizes |
| `max_packet_read_bytes` | `524,288` (512 KiB) | `1 KiB ..= 16 MiB` | Hard upper bound on source bytes read per `decode_next()` packet or `seek()` |
| `max_frames_per_block` | `1,024` frames | `1 ..= 16,384` frames | Fixed ceiling on PCM frames emitted per `decode_next()` call |

## Deterministic synthetic fixtures

All committed audio fixtures under `crates/mediafacet-decode/tests/fixtures/` are original MediaFacet test signals (`MIT OR Apache-2.0`) generated from the same pure-integer 48 kHz stereo `s16le` parabolic pulse/silence formula (`60,000` frames = `1.25 s`, three 25 ms non-musical bursts at `100 ms`, `500 ms`, and `1000 ms` separated by exact digital silence) so Python and Rust produce bit-identical PCM on every architecture:

- Generator and offline verifier: [scripts/make_signals.py](../scripts/make_signals.py)
- Manifest with encoder versions, parameters, MPEG bitrate distribution, sizes and SHA-256 digests: [fixture-manifest.json](../crates/mediafacet-decode/tests/fixtures/fixture-manifest.json)
- Committed encoded fixtures: `pulse.flac` (lossless), `pulse.mp3` (genuine 128 kbps CBR), `pulse-vbr.mp3` (genuine VBR across 32/192/256/320 kbps), and `pulse.m4a` (conditional AAC-LC).

Run offline verification without external encoders:

```sh
python3 scripts/make_signals.py --check
cargo test --locked -p mediafacet-decode --test decoder
cargo test --locked -p mediafacet-decode --features aac --test decoder
```
