# TTPlayer source review

MediaFacet has its own [dual license](../README.md#license). The pinned community reconstruction is a read-only reference. CI and builds use only this repository. The duration bound adapted in [M03](#timebase-contract), the bounded ID3v2 header parser adapted in [M04](#bounded-decode) and the generation-fenced worker lifecycle adapted in [M05](#headless-session) retain their MIT attribution. No upstream assets are distributed.

## Pinned source

| Evidence | Value |
| --- | --- |
| Upstream URI | `git@github.com:Sonic853/TTPlayer.git` |
| Commit | [672790f47ef6803ca4298307530e37f1ca2ca88c](https://github.com/Sonic853/TTPlayer/tree/672790f47ef6803ca4298307530e37f1ca2ca88c) |
| License | [MIT notice](../LICENSES/TTPlayer-MIT.txt), Copyright (c) 2026 Sonic853 |
| LICENSE SHA-256 | `85bde2cada4648bc75a05d6715aa6bb758923175cf1cde05c2ac4ded5cff856d` |
| Sparse checkout | Shallow, partial clone. Root files, `.github/`, `cmake/`, `docs/`, `include/` and `src/`, excluding `src/app/assets/`. No submodules. |
| Exclusions | `assets/`, `third_party/` and `tests` (gitlink `14d4b8400c885831cf48e214fb24774c61910203`, contents and terms unreviewed) |

Keep the optional local `TTPlayer/` directory outside the index, workspace, dependencies and distribution. Do not run or update the checkout. Review any proposed change to the pin separately. The [legacy dependency notes](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/docs/licenses/legacy-third-party.md) identify components with separate terms.

## Review each path and symbol

- **A** — Adapt verified upstream MIT work with a source comment, full attribution and tests for equivalent behavior, errors and resource bounds.
- **B** — Document observable behavior and implement it independently when code origin or a legacy ABI is uncertain.
- **C** — Exclude unverified recovered code, third-party SDKs, old binaries, artwork and media without appropriate rights.

## Review log

For each fragment record the task, upstream URI and full commit, path and symbol or lines, origin and dependencies, license evidence, A/B/C decision, changes and destination, fixtures, equivalence tests and attribution review.

| Task ID | Upstream commit and path | Symbol or lines | Origin, dependencies and license | A/B/C | Adaptation and destination | Fixtures and equivalence tests | Attribution and review |
| --- | --- | --- | --- | --- | --- | --- | --- |
| workspace-baseline | [672790f47ef6803ca4298307530e37f1ca2ca88c / LICENSE](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/LICENSE) | Entire notice | Sonic853, MIT. No runtime dependencies | A (notice only) | Byte-for-byte copy to `LICENSES/TTPlayer-MIT.txt`. No implementation port | SHA-256 comparison and Git isolation checks. No media fixtures | Copyright and terms verified at the pin |
| bounded-decode | [672790f47ef6803ca4298307530e37f1ca2ca88c / src/audio/format_probe.cpp](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/src/audio/format_probe.cpp#L19-L23) | `Id3Header` (lines 19–23) and bounded synchsafe offset (lines 108–112) | Sonic853, MIT; documented in `docs/AUDIO_FORMAT_PROBE_IMPLEMENTATION_20261020.md` line 60. Pure byte/bit checks, no recovery addresses or `ttpcomm` types | A | Rust port `parse_id3v2_header` and 1 MiB / `max_metadata_bytes` bound in `crates/mediafacet-decode/src/source.rs` | Generated synthetic pulse MP3 + ID3v2.3/v2.4/footer/fake-sync/bad-synchsafe/oversized cases in `crates/mediafacet-decode/tests/decoder.rs` (`id3v2_bounded_skip_and_rejection_cases`) | Full MIT notice in `LICENSES/TTPlayer-MIT.txt` and inline attribution comment in `source.rs` |
| headless-session | [672790f47ef6803ca4298307530e37f1ca2ca88c / src/playlist/playback_order.cpp](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/src/playlist/playback_order.cpp#L67-L166) | `RandomPlaybackOrder::State` worker slot, `generation` ticket cancel check (lines 25–27) and commit/join lifecycle (lines 67–166) | Sonic853, MIT; clean modern C++ worker coordination with no recovery addresses, Win32 handles, or `ttpcomm` types (shuffle/TTBL logic excluded) | A | Adapted single-slot latest-job worker, `AtomicU64` generation cancellation checkpoints, mutex-guarded commit gate, and stop/join teardown in `crates/mediafacet-engine/src/worker.rs` | Synthetic non-musical pulse WAV + `BarrierReader` 10 rapid seeks, zero stale PCM commits, and stop/close worker join tests in `crates/mediafacet-engine/tests/session.rs` | Full MIT notice in `LICENSES/TTPlayer-MIT.txt` and inline attribution comment in `worker.rs` |

## timebase-contract

**M03** · [Issue #5](https://github.com/dongyaotalk/mediafacet/issues/5) · [Clock decision](adr/0002-clock.md) · [Rust tests](../crates/mediafacet-core/tests/time_contract.rs)

All references below use Sonic853/TTPlayer at `672790f47ef6803ca4298307530e37f1ca2ca88c` from the pinned URI above. The [complete MIT notice](../LICENSES/TTPlayer-MIT.txt) matches the upstream license byte for byte. Every test uses synthetic integer positions.

### A · Duration bounds

- **Origin.** [include/ttplayer/audio/playback_clock.h, lines 7–13](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/include/ttplayer/audio/playback_clock.h#L7-L13), `BoundPlaybackClock`. The [upstream change description, lines 77–81](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/docs/DISCORD_PRESENCE.md#L77-L81) identifies a specific fix for the unknown-duration clock reset. This isolated helper uses only standard integer comparisons, has no recovery addresses, device calls or vendor types, and matches that documented fix.
- **Adaptation.** [time.rs](../crates/mediafacet-core/src/time.rs) retains the lower and upper bounds in `bound_playback_clock` with a source comment and Copyright (c) 2026 Sonic853, MIT. The Rust version accepts raw observation ticks in a rational base. Explicit `None` replaces the nonpositive duration sentinel. Known zero stays distinct. [clock.rs](../crates/mediafacet-core/src/clock.rs) also checks the resulting cursor against the submitted position and the last observation.
- **Equivalence.** `unknown_duration_keeps_progress_past_32_bits_and_clamps_negative_feedback` and `known_duration_bounds_feedback_but_never_repairs_bad_commands` exercise negative observations, a missing endpoint, a known zero, positions one frame either side of a known endpoint, and invalid seeks. The bound uses constant space with no allocation.

### B · Independent behavior

| Evidence | Decision and destination | Acceptance |
| --- | --- | --- |
| [playback_clock.h, lines 15–22](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/include/ttplayer/audio/playback_clock.h#L15-L22), `ExpandWaveOutPosition` | Legacy waveOut counter semantics. Implemented full-width frame counts and generation checks in `time.rs`, `segment.rs` and `clock.rs`. No 32-bit wrap inference or Windows ABI. | Progress past 2³², checked frame and generation overflow, reverse seek, rejected late feedback |
| [include/ttplayer/audio/cue_sheet.h, lines 16–38](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/include/ttplayer/audio/cue_sheet.h#L16-L38) and [src/audio/cue_sheet.cpp, lines 222–238](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/src/audio/cue_sheet.cpp#L222-L238), `CueFrameToMilliseconds`, `CueTrack::DurationMilliseconds` | Recovery addresses in the display conversion. Implemented general rational rescaling in `time.rs`. Only display values use nearest milliseconds. | `cue_display_rounding_never_moves_pcm_endpoints`, two-hour 44.1/48 kHz conversion, half-frame error bounds, checked overflow |
| [cue_sheet.cpp, lines 147–159](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/src/audio/cue_sheet.cpp#L147-L159) and [339–345](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/src/audio/cue_sheet.cpp#L339-L345), `ParseIndex` and adjacent track endpoints | Reviewed 75 Hz boundaries only. [segment.rs](../crates/mediafacet-core/src/segment.rs) uses typed IDs and exact half-open intervals. No Windows text handling, implicit file matching or legacy size limits. | Adjacent segments, endpoints ±1 PCM frame at both rates, empty, reversed and out-of-range intervals |

The B entries use original Rust code and tests. No CUE parsing, upstream test source or additional runtime dependency is included. **C exclusions** remain unchanged for recovered implementation fragments of uncertain provenance, third-party SDKs, DLLs and original assets.

## bounded-decode

**M04** · [Issue #7](https://github.com/dongyaotalk/mediafacet/issues/7) · [Format matrix](formats.md) · [Third-party audit](third-party.md) · [Rust tests](../crates/mediafacet-decode/tests/decoder.rs)

All references below use Sonic853/TTPlayer at `672790f47ef6803ca4298307530e37f1ca2ca88c` from the pinned URI above. The [complete MIT notice](../LICENSES/TTPlayer-MIT.txt) matches the upstream license byte for byte. All tests use deterministic synthetic non-musical signals generated by [make_signals.py](../scripts/make_signals.py) and in-memory generators.

### A · Bounded ID3v2 header span

- **Origin.** [src/audio/format_probe.cpp, lines 19–23](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/src/audio/format_probe.cpp#L19-L23) (`Id3Header`) and [lines 108–112](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/src/audio/format_probe.cpp#L108-L112) (synchsafe 28-bit size, ID3v2.4 footer flag `0x10`, and 1 MiB skip bound), documented in [docs/AUDIO_FORMAT_PROBE_IMPLEMENTATION_20261020.md, line 60](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/docs/AUDIO_FORMAT_PROBE_IMPLEMENTATION_20261020.md#L60). This isolated check uses pure byte and bit-mask comparisons with no recovery addresses, Win32 handles, or `ttpcomm` headers.
- **Adaptation.** [source.rs](../crates/mediafacet-decode/src/source.rs) implements `parse_id3v2_header` and enforces both `DecodeLimits::max_metadata_bytes` and `HARD_ID3_SKIP_LIMIT` (`1 MiB`) before opening the audio payload, retaining inline attribution (`Copyright (c) 2026 Sonic853, MIT`). Malformed synchsafe headers return `DecodeError::InvalidData`, oversized tags return `DecodeError::MetadataTooLarge` without reading the payload, and valid tags advance the logical stream offset past the tag so fake MPEG sync words inside metadata cannot confuse probing.
- **Equivalence.** `id3v2_bounded_skip_and_rejection_cases` verifies ID3v2.3 without footer, ID3v2.4 with footer flag `0x10` and embedded fake `0xFF 0xFB` bytes, invalid synchsafe MSB `0x80`, and oversized tags exceeding `max_metadata_bytes` while confirming bounded bytes read and exact caller cursor restoration.

### B · Independent behavior

| Evidence | Decision and destination | Acceptance |
| --- | --- | --- |
| [include/ttplayer/audio/format_probe.h, lines 12–29](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/include/ttplayer/audio/format_probe.h#L12-L29), [src/audio/format_probe.cpp, lines 60–106, 129–200](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/src/audio/format_probe.cpp#L60-L106) and [AUDIO_FORMAT_PROBE_IMPLEMENTATION_20261020.md](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/docs/AUDIO_FORMAT_PROBE_IMPLEMENTATION_20261020.md) | Probing is not proof of decodability; extension hints never override container bytes; stream cursor is restored on short reads and failed probes; terminal I/O/budget errors stay distinct from unsupported media. Implemented independently in [source.rs](../crates/mediafacet-decode/src/source.rs) and [decode.rs](../crates/mediafacet-decode/src/decode.rs) on top of Symphonia 0.6.1 without Win32 `IStream`, `HRESULT` or recovery-address routing tables (`004C5757`, `004CBA11`, `004C84CD`). | `probe_and_failed_open_always_restore_reader_position_including_short_reads`, `rejects_budget_exceeded_spoofed_extensions_truncated_video_metadata_and_bad_specs` |
| [include/ttplayer/audio/audio_engine.h, lines 220–264](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/include/ttplayer/audio/audio_engine.h#L220-L264), `DecodedAudioSource` (`Read`, `Seek`, `LastSeekPosition`) | Pull-based bounded PCM decoding and explicit post-seek landed cursor reporting (`SeekOutcome { requested, landed }`) implemented independently in [decode.rs](../crates/mediafacet-decode/src/decode.rs) using `mediafacet-core` `MediaTime` and `FrameCount`. No `WAVEFORMATEX`, push decoder threads, COM handles or tag write-back. | `wav_and_flac_16bit_decode_losslessly_with_bounded_frame_blocks`, `flac_24bit_decodes_losslessly_across_full_signed_range`, `wav_and_flac_seeking_lands_accurately_without_stale_frames`, `mp3_cbr_and_vbr_decode_energy_and_seek_within_100ms` |

### C · Exclusions

- `<ttpcomm/audio_format_probe.h>`, `<ttpcomm/audio_format_probe_impl.h>`, `ttp::format::Identify`, `ttp::format::ReadSnapshot`, `ttp::format::Result` and `HMODULE ttpcomm_module`.
- Recovery-address routing rules (`004C5757`, `004CBA11`, `004C84CD`), legacy plugin/Sound AddIn DLLs, Win32 `CreateFileW`/`IStream`, and out-of-scope legacy formats (`.mac`, `.mpc`, `.tta`, `.ram`, `.wma`, `.mkv`, `.webm`, Ogg, APE, AIFF, CAF).
- Upstream `tests` gitlink (`14d4b8400c885831cf48e214fb24774c61910203`), third-party binaries and copyrighted media assets. Symphonia 0.6.1 and its transitive Cargo dependencies are audited separately in [third-party.md](third-party.md).

## headless-session

**M05** · [Issue #9](https://github.com/dongyaotalk/mediafacet/issues/9) · [Engine & CLI API](api.md) · [Rust tests](../crates/mediafacet-engine/tests/session.rs)

All references below use Sonic853/TTPlayer at `672790f47ef6803ca4298307530e37f1ca2ca88c` from the pinned URI above. The [complete MIT notice](../LICENSES/TTPlayer-MIT.txt) matches the upstream license byte for byte. Every test uses deterministic synthetic non-musical PCM signals or M04 synthetic fixtures with a controllable `NullSink` and zero `thread::sleep`.

### A · Generation-fenced single-slot worker lifecycle

- **Origin.** [src/playlist/playback_order.cpp, lines 25–27](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/src/playlist/playback_order.cpp#L25-L27) (`generation.load(memory_order_relaxed) != ticket` cooperative cancellation check) and [lines 67–166](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/src/playlist/playback_order.cpp#L67-L166) (`RandomPlaybackOrder::State`: single-slot latest-job overwrite under `mutex`, `condition_variable` wakeup, mutex-guarded `work.generation == generation` commit gate, and `stopping = true` + `++generation` + `notify_all()` + `worker.join()` destructor teardown). This isolated worker coordination pattern is clean modern MIT C++ with no recovery addresses, Win32 handles, or `ttpcomm` types. Playlist shuffling, three-round limits, and TTBL ordering are excluded.
- **Adaptation.** [worker.rs](../crates/mediafacet-engine/src/worker.rs) adapts the pattern into safe Rust (`#![forbid(unsafe_code)]`) using `mediafacet_core::segment::Generation`, an `AtomicU64` active generation fence, single-slot `Option<WorkerJob>`, mutex-guarded commit gates on open/seek/decode results, and explicit thread `join()` in `Session::stop`, `Session::close`, and `Drop`, retaining inline MIT attribution (`Copyright (c) 2026 Sonic853, MIT`).
- **Equivalence.** `rapid_ten_seeks_cancel_old_worker_commit_zero_stale_pcm_and_align_pulse` pins the old worker generation on a deterministic `BarrierReader`, issues 10 rapid seeks, and verifies all 9 superseded requests resolve as `Cancelled`, old worker output is discarded at the generation gate, zero stale PCM frames reach `NullSink`, and the final seek aligns sample-accurately. `stop_and_close_join_worker_and_reject_post_close_commands` verifies explicit worker join and clean teardown.

### B · Independent behavior

| Evidence | Decision and destination | Acceptance |
| --- | --- | --- |
| [include/ttplayer/audio/precise_seek_source.h, lines 1–12](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/include/ttplayer/audio/precise_seek_source.h#L1-L12) and [src/audio/precise_seek_source.cpp, lines 18–71](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/src/audio/precise_seek_source.cpp#L18-L71), `PreciseSeekSource` | Contains legacy recovery notes (`004B16FE`/`004B1375`), `WAVEFORMATEX`, and Win32 `MulDiv`. Documented observable behavior only (post-seek decoded-prefix discard and clean empty EOF without fabricating PCM) and implemented independently in [worker.rs](../crates/mediafacet-engine/src/worker.rs) using exact rational `MediaTime` and `FrameCount`. | `lossy_mp3_cbr_vbr_and_flac_seek_trim_decoded_prefix_and_align_pulses`, `rapid_ten_seeks_cancel_old_worker_commit_zero_stale_pcm_and_align_pulse` |
| [include/ttplayer/audio/audio_engine.h, lines 220–264, 273–395](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/include/ttplayer/audio/audio_engine.h#L220-L264) and [src/audio/audio_engine.cpp, lines 1701–1875, 2619–2793, 4175–4555](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/src/audio/audio_engine.cpp#L1701-L1875), `DecodedAudioSource`, `CueSegmentSource`, `AudioEngine` lifecycle | Observable state-machine contracts (`CueSegmentSource` half-open truncation, pending-seek anchor visibility, `pause-then-seek` keeping paused without submitting frames, natural EOF drain before `Ended`, and replacement recovery after open errors) implemented independently in [session.rs](../crates/mediafacet-engine/src/session.rs), [worker.rs](../crates/mediafacet-engine/src/worker.rs), [null_sink.rs](../crates/mediafacet-engine/src/null_sink.rs), and [main.rs](../tools/mediafacet-cli/src/main.rs). Application volume is strictly linear in-memory gain and never mutates OS volume (unlike upstream `waveOutSetVolume`). | `pause_then_seek_keeps_paused_submits_zero_frames_and_resumes_at_target`, `half_open_segment_boundaries_at_48khz_cue_and_44_1khz_never_cross_right_endpoint`, `natural_eof_drains_all_queued_and_submitted_pcm_before_entering_ended`, `stale_generation_and_wrong_track_callbacks_are_rejected_without_corrupting_state`, `missing_and_corrupt_sources_fail_cleanly_and_recover_on_replacement`, `volume_control_scales_pcm_deterministically_and_rejects_invalid_floats`, `bounded_event_queue_coalesces_progress_and_never_drops_terminal_events`, `bounded_pcm_buffer_enforces_hard_ceilings_and_lossless_backpressure`, `recoverable_sink_disconnect_preserves_buffered_pcm_and_resumes_losslessly` |

### C · Exclusions

- `<ttpcomm/*>`, Winamp Input/DSP DLLs, Win32 `waveOut`/`DirectSound`/`WASAPI`/`ASIO`/Media Foundation/MIDI backends, and OS master-volume calls (`waveOutSetVolume`).
- Recovery-address fade/seek routines (`004B16FE`, `004B1375`, `004AC605`, `004ABDE4`, `0045B78E`), `CueSheet` file parsing, `RandomPlaybackOrder` shuffle/TTBL playlist logic, lyric tag write-back, and unreviewed upstream `tests` gitlink (`14d4b8400c885831cf48e214fb24774c61910203`).
- `mediafacet-engine` and `mediafacet-cli` add zero third-party Cargo dependencies and have zero compile, link, path, or runtime dependency on `TTPlayer/`.
