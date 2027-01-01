# TTPlayer source review

MediaFacet has its own [dual license](../README.md#license). The pinned community reconstruction is a read-only reference. CI and builds use only this repository. The duration bound adapted in [M03](#timebase-contract) retains its MIT attribution. No upstream assets are distributed.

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
