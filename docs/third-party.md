# Third-party dependencies and compatibility audit · M04

MediaFacet's original code and documentation remain dual-licensed under `MIT OR Apache-2.0`. This document audits every third-party Cargo dependency locked in [Cargo.lock](../Cargo.lock) for `mediafacet-decode` (default profile and optional `aac` feature), its license obligations, build-script behavior and dual-architecture macOS 11.0 compatibility.

## Locked Cargo dependency closure

`mediafacet-core` remains dependency-free. `mediafacet-decode` pins `symphonia = "=0.6.1"` with `default-features = false`, enabling only `wav`, `pcm`, `flac` and `mp3` by default, and gating `isomp4` + `aac` behind the opt-in `aac` Cargo feature. `opt-simd` (`rustfft`), `mkv`, `ogg`, `vorbis`, `adpcm`, `aiff`, `caf`, `alac`, `mp1`, `mp2`, `ape`, `id3v1`, `id3v2` and experimental video/subtitle features are **disabled**.

### Default profile (`mediafacet-decode`, 18 third-party crates)

| Crate | Locked version | License (SPDX) | MSRV | `build.rs` / `links` | Role |
| --- | --- | --- | --- | --- | --- |
| `symphonia` | `0.6.1` | `MPL-2.0` | `1.85` | None / None | Facade crate (`wav`, `pcm`, `flac`, `mp3`) |
| `symphonia-core` | `0.6.1` | `MPL-2.0` | `1.85` | None / None | Core demuxer/decoder/audio buffer traits |
| `symphonia-common` | `0.6.1` | `MPL-2.0` | `1.85` | None / None | Shared Xiph/FLAC bitstream helpers |
| `symphonia-metadata` | `0.6.1` | `MPL-2.0` | `1.85` | None / None | Embedded RIFF INFO & FLAC Vorbis comment parsing |
| `symphonia-format-riff` | `0.6.1` | `MPL-2.0` | `1.85` | None / None | RIFF WAVE demuxer (`wav` feature only) |
| `symphonia-codec-pcm` | `0.6.1` | `MPL-2.0` | `1.85` | None / None | PCM decoder (`#![forbid(unsafe_code)]`) |
| `symphonia-bundle-flac` | `0.6.1` | `MPL-2.0` | `1.85` | None / None | Native FLAC demuxer and decoder |
| `symphonia-bundle-mp3` | `0.6.1` | `MPL-2.0` | `1.85` | None / None | MPEG Layer III demuxer and decoder (`mp3` feature only) |
| `bitflags` | `2.13.4` | `MIT OR Apache-2.0` | `1.56.0` | None / None | Bitflag definitions in `symphonia-core` |
| `bytemuck` | `1.25.2` | `Zlib OR Apache-2.0 OR MIT` | — | None / None | Safe byte-slice casting in `symphonia-core` |
| `extended` | `0.1.0` | `MIT` | — | None / None | 80-bit float support pulled by `symphonia-format-riff` |
| `lazy_static` | `1.5.1` | `MIT OR Apache-2.0` | — | None / None | Static lookup tables in Symphonia |
| `log` | `0.4.35` | `MIT OR Apache-2.0` | `1.71.0` | None / None | Logging facade (no runtime logger attached) |
| `num-complex` | `0.4.6` | `MIT OR Apache-2.0` | `1.60` | None / None | Complex arithmetic in `symphonia-core` |
| `num-traits` | `0.2.19` | `MIT OR Apache-2.0` | `1.60` | `build.rs` (build-only `autocfg`) / None | Numeric traits used by `num-complex` |
| `autocfg` | `1.5.2` | `Apache-2.0 OR MIT` | `1.0` | None / None | Build-dependency of `num-traits`; probes `rustc` capabilities only, compiles no C/native code |
| `regex-lite` | `0.1.9` | `MIT OR Apache-2.0` | `1.65` | None / None | Lightweight regex in `symphonia-metadata` |
| `smallvec` | `1.16.8` | `MIT OR Apache-2.0` | — | None / None | Small stack vectors in `symphonia-core` / `symphonia-metadata` |

### Conditional `--features aac` additions (+2 third-party crates)

| Crate | Locked version | License (SPDX) | MSRV | `build.rs` / `links` | Role |
| --- | --- | --- | --- | --- | --- |
| `symphonia-format-isomp4` | `0.6.1` | `MPL-2.0` | `1.85` | None / None | ISO/MP4 container demuxer |
| `symphonia-codec-aac` | `0.6.1` | `MPL-2.0` | `1.85` | None / None | AAC-LC decoder (`#![forbid(unsafe_code)]`) |

## License and provenance notes

- **MPL-2.0 file-level copyleft (`symphonia* 0.6.1`)**: Symphonia crates are consumed unmodified from crates.io via Cargo. MediaFacet's original files remain dual-licensed `MIT OR Apache-2.0` and do not include copied or modified Symphonia source files. Source distributions must preserve crates.io coordinates / version metadata (and, for any binary distribution, satisfy MPL-2.0 Section 3.2 source-availability and notice obligations for Symphonia crates).
- **Embedded upstream notices inside Symphonia crates**:
  - `symphonia-codec-pcm 0.6.1` (`src/lib.rs`) includes Sun Microsystems' unrestricted-use notice for G.711 A-law/Mu-law lookup helpers (not enabled in MediaFacet's WAV `s16le` capability matrix).
  - `symphonia-codec-aac 0.6.1` (`src/aac/mod.rs`, optional `aac` feature only) includes attribution noting code originally authored by Kostya Shishkov for NihAV and relicensed to Symphonia under MPL-2.0 with the author's permission.
- **TTPlayer reference isolation**: The read-only local `TTPlayer/` checkout is excluded from Git, Cargo workspace, builds, CI and releases. See [harvest.md](harvest.md) and [LICENSES/TTPlayer-MIT.txt](../LICENSES/TTPlayer-MIT.txt).
- **Development-only fixture encoders**: `ffmpeg` (version 9.1) and `lame` (64-bit version 4.1) were invoked only on the developer host by [scripts/make_signals.py](../scripts/make_signals.py) to encode the synthetic pulse fixtures listed in [fixture-manifest.json](../crates/mediafacet-decode/tests/fixtures/fixture-manifest.json). Neither FFmpeg nor LAME is linked, bundled, or required to build, test or run MediaFacet or its CI jobs.

## Dual-architecture macOS 11.0 audit

Audited on Intel macOS 15.8.5 (24H350), Xcode 26.3 (17C529), macOS SDK 26.2, Rust/Cargo 1.100.1, `MACOSX_DEPLOYMENT_TARGET=11.0`, `CARGO_BUILD_JOBS=1`, using locked `cargo tree -e features`, `cargo metadata --filter-platform`, `lipo`, `otool -hv -L`, `vtool -show-build` and `nm -m -u` on the linked `mediafacet-decode` integration test binaries (`tests/decoder.rs`):

| Target | Profile | Mach-O slice | `minos` / `sdk` | Linked dylibs | Strong imports | Execution status |
| --- | --- | --- | --- | --- | --- | --- |
| `x86_64-apple-darwin` | Default | `X86_64 ALL` | `11.0` / `26.2` | `/usr/lib/libSystem.B.dylib` only | `124` (`119` M02 core baseline + `_cos`, `_pow`, `_powf`, `_sin`, `_tan`) | Native macOS 15.8.5 tests passed (12/12); Big Sur 11.x untested |
| `x86_64-apple-darwin` | `--features aac` | `X86_64 ALL` | `11.0` / `26.2` | `/usr/lib/libSystem.B.dylib` only | `125` (default + `_sinf`) | Native macOS 15.8.5 tests passed (12/12); Big Sur 11.x untested |
| `aarch64-apple-darwin` | Default | `ARM64 ALL` | `11.0` / `26.2` | `/usr/lib/libSystem.B.dylib` only | `124` (`119` M02 core baseline + `_cos`, `_pow`, `_powf`, `_sin`, `_tan`) | Cross-linked & statically inspected locally; Big Sur 11.x untested |
| `aarch64-apple-darwin` | `--features aac` | `ARM64 ALL` | `11.0` / `26.2` | `/usr/lib/libSystem.B.dylib` only | `125` (default + `_sinf`) | Cross-linked & statically inspected locally; Big Sur 11.x untested |

- All 5 additional default strong imports (`_cos`, `_pow`, `_powf`, `_sin`, `_tan`) and the 1 conditional `aac` import (`_sinf`) are standard C99 `libm` entry points exported by `/usr/lib/libSystem.B.dylib` across all macOS versions including macOS 11.0.
- No Apple frameworks, no non-system dylibs, no `links` native crates, no Haswell/AVX-only (`x86_64h`) or `arm64e` slices and no CPAL/CoreAudio process-tap symbols enter the dependency closure.
- Static inspection confirms deployment metadata and import symbols only; native execution on Intel and Apple Silicon macOS 11.x Big Sur remains open and is tracked separately from newer macOS hosts.
