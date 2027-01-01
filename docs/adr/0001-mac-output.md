# ADR 0001 · Native audio output on macOS

**Accepted for M02.** Keep the Rust core independent of audio hardware. Use AVFoundation as the public entry point for the first macOS output adapter. See the [compatibility checks](../compatibility.md) and [offline host](../../tests/apple/probe.m).

## What the baseline needs

Basic audio, the core, the SDK, the CLI, the player and future basic video share a macOS 11.0 deployment target on Intel and Apple Silicon. A system capture feature cannot determine which systems can load the player.

[AVAudioEngine](https://developer.apple.com/documentation/avfaudio/avaudioengine) is available from macOS 10.10 and [AVAudioSourceNode](https://developer.apple.com/documentation/avfaudio/avaudiosourcenode) from 10.15. The macOS 26.2 SDK headers mark manual rendering and offline rendering as available from 10.13. The probe creates a mono Float32 source, connects it to the main mixer and requests one offline buffer. The first sample has a known value so a disconnected source returning silence fails the check.

## Linking decision

Import `AVFoundation/AVFoundation.h`. Link AVFoundation and Foundation explicitly. Disable implicit module linking and compile with availability warnings treated as errors. The SDK's `AVFAudio.tbd` has a previous-install-name entry for AVFoundation with a macOS boundary at 11.3. A documentation module name alone does not establish that a direct AVFAudio load will work at 11.0. Check the final load commands and require both classes to resolve through AVFoundation.

The [CPAL maintainer's explanation in issue 1241](https://github.com/RustAudio/cpal/issues/1241) traces the raised CoreAudio build floor to process taps introduced into CPAL in 0.17. [CPAL 0.18.2's platform table](https://docs.rs/crate/cpal/0.18.2) lists macOS 14.2 and requires 14.6 or later for loopback. An executable importing process-tap symbols strongly can fail before any feature check runs. Keep this backend and wrappers that pull it in out of the default dependency graph. Reevaluate specific versions and feature sets only with fresh link and runtime evidence.

## Consequences

- The probe tests the framework boundary. A future Apple adapter will own the graph and device lifecycle. The core retains timing and playback state. M02 introduces no recording, device output or codec.
- Isolate features requiring newer systems or hardware. A future optional module needs explicit availability and symbol checks, an older-system fallback test and a separate supported-system test. A successful advanced build cannot replace the default checks.
- The pinned [TTPlayer CMake checks](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/CMakeLists.txt#L21-L29) and [Windows build notes](https://github.com/Sonic853/TTPlayer/blob/672790f47ef6803ca4298307530e37f1ca2ca88c/docs/BUILDING.md) illustrate a Win32/x86 DLL boundary. This is category B evidence only. No implementation, build script, DLL, `ttpcomm` ABI or test asset is reused.
