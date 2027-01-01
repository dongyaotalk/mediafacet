# macOS 11.0 compatibility · M02

**Deployment target verified for the two probe programs. Native Big Sur acceptance is open on both architectures.** The [audio decision](adr/0001-mac-output.md) explains why the public framework entry point matters.

## Reproduce the baseline

Use a native macOS shell, full Xcode 26.3 (17C529), its macOS 26.2 SDK, Python 3, and rustup with the [pinned toolchain](../rust-toolchain.toml). Select Xcode with a process-local `DEVELOPER_DIR` if needed. Leave `SDKROOT`, `CARGO_BUILD_TARGET` and custom Rust flags unset. Run from the repository root.

```sh
rustup show active-toolchain
rustup target add x86_64-apple-darwin aarch64-apple-darwin
bash -n scripts/macos_probe.sh
bash scripts/macos_probe.sh --self-test
bash scripts/macos_probe.sh
```

[Apple's Xcode requirements](https://developer.apple.com/xcode/system-requirements) distinguish the Xcode 26.3 host range (macOS 15.6 through 26.x) from its macOS deployment range (11 through 26.2). The [Rust Darwin targets](https://doc.rust-lang.org/rustc/platform-support/apple-darwin.html) have different compiler target floors, 10.12 on x86 and 11.0 on ARM64. MediaFacet sets `MACOSX_DEPLOYMENT_TARGET=11.0` for both. Rust 1.100.1 is the current workspace MSRV.

## Evidence by architecture

Local run on Intel macOS 15.8.5 (24H350), Rust and Cargo 1.100.1, Apple Clang 17.0.0, Xcode and SDK as above. The table records this run. For native ARM results, check the manual run linked from the [M02 task](https://github.com/dongyaotalk/mediafacet/issues/3) and its closing PR.

| Target | Core test executable | Offline Objective-C host | Local execution | Big Sur 11.x |
| --- | --- | --- | --- | --- |
| `x86_64-apple-darwin` | x86_64 ALL, minos 11.0 | x86_64 ALL, minos 11.0 | Core test and offline render passed | Untested |
| `aarch64-apple-darwin` | arm64 ALL, minos 11.0 | arm64 ALL, minos 11.0 | Cross-linked and inspected only | Untested |

The [probe](../tests/apple/probe.m) checks a 128-frame, 48 kHz offline impulse. It never requests microphone input or plays through a device. The Rust test and the Objective-C host are separate executables. No Rust audio adapter exists yet.

### Default dependency review

- The [script](../scripts/macos_probe.sh) runs locked `cargo tree -e features` and platform-filtered `cargo metadata` per target. The current graph contains only `mediafacet-core`. No third-party crates, build scripts, native helpers or optional features participate. Rust's standard library and test harness enter the linked executable outside this Cargo graph.
- Cargo's JSON artifact record selects the actual test executable. Each slice imports 119 strong symbols from libSystem, covering runtime startup, unwinding, threading, memory, clocks, dynamic lookup and POSIX services. No additional runtime dylib was observed.
- The audio host loads AVFoundation, Foundation, libobjc and libSystem. Both slices have 18 strong imports, including AVAudioEngine, AVAudioSourceNode, AVAudioFormat and AVAudioPCMBuffer via AVFoundation. Neither product showed weak imports or a direct AVFAudio load.
- Neither graph uses the independent TTPlayer checkout, `ttpcomm` or a Windows ABI. The fixed [source record](harvest.md) and category B boundaries remain unchanged. No code was ported.
- Local files under `target/mac11-probe/{x86_64,arm64}/` include `features.txt`, `metadata.json`, `build.jsonl`, `core-audit.txt`, `audio-audit.txt` and `audio-probe`. Raw logs can contain local paths. Keep them out of Git.

## What fails the audit

Use `bash scripts/macos_probe.sh --inspect arm64 path/to/executable` for static inspection without execution. Repeat for `x86_64` on each future CLI, FFI test host, helper and app executable. Inspect the final linked products, including both slices of universal binaries.

The script checks CPU type and subtype with `lipo` and `otool`, inspects deployment metadata with `vtool` and load commands with `otool -l -L`, and classifies imports with `nm -m -u` and available `dyld_info -imports` output. Roots must target exactly 11.0. Linked non-system libraries may target an older OS. The audit follows absolute paths, loader and executable paths, and inherited run paths recursively. Unresolved or unreviewed system dependencies fail closed. New strong imports from baseline system libraries require review of the symbol list before acceptance.

The self-test links a working executable → bridge → leaf chain, checks a weak import, and rejects an invalid architecture, missing SDK root, missing slice, missing audio bindings, unresolved run path, transitive 12.0 leaf, strong process-tap import and Haswell-only slice. It never runs a rejection fixture.

### Remaining runtime checks

The recorded import set detects changes. It cannot date every symbol or Objective-C selector, resolve dynamic lookups, reconstruct the Big Sur shared cache, or prove which CPU instructions execute. Review new SDK availability annotations, runtime lookups, native build flags and CPU requirements. The baseline uses the standard Rust target features and generic Clang slices. No Haswell or arm64e specialization is required.

No native Big Sur hosts were available for this run. On an Intel and a Big Sur-capable Apple Silicon Mac, transfer the matching test executable and offline host from a trusted build. Verify their digests, record the SHA, OS patch version, native architecture and signing state, then run both. Record dyld failures and the impulse result separately. Never substitute Rosetta, a newer OS or successful cross-linking. Real device playback and application launch belong to later milestones.

The [macOS workflow](../.github/workflows/macos.yml) runs only daily at 03:17 UTC and on manual dispatch. Supply the full `expected_sha` for the selected trusted branch or tag. Record the run URL, event, revision, host and conclusion. PRs and main pushes never enqueue macOS automatically.

**中文结论**　两个架构的 Rust 测试程序与原生音频探针均已链接到 11.0 部署目标。离线渲染只验证音频图与回调。两个架构仍需在 Big Sur 真机验证加载与运行，实际设备播放另行验收。
