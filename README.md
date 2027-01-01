# MediaFacet · 映棱

**One media engine, many playback experiences.**

[简体中文](README.zh-CN.md) · [Development workflow](WORKFLOW.md)

[![Repository checks](https://github.com/dongyaotalk/mediafacet/actions/workflows/check.yml/badge.svg?branch=main)](https://github.com/dongyaotalk/mediafacet/actions/workflows/check.yml)

MediaFacet is a project to build an embeddable media engine in Rust. The first goal is to decode local audio and control playback on a precise timeline. A native macOS player will be the first application to use the engine.

**Status — planning.** This repository contains the design goals, contribution workflow and CI configuration. There is no engine, SDK, CLI or player to build or install yet.

## Why share a timeline?

Click a line in a song to replay it, or select a paragraph to hear it read aloud. Both actions need a way to find a segment, cancel an earlier seek and highlight the text that matches what you hear. A decoder can already be several buffers ahead of the listener.

The plan is for one playback session to track the estimated position at the output device. Each host decides how to display it. A paragraph can then keep its place in the recording even when a change in font size moves it to another page.

## Development plan

| Stage | What we want to verify |
| --- | --- |
| Headless playback | Use a generated WAV file and a controlled clock to test seeking, pause and segment boundaries without an audio device. After three rapid seeks, only the final segment should play. |
| Local audio | Bound memory use while reading WAV/PCM, FLAC and MP3. Report the actual position reached after a seek. |
| Embedding | Expose a safe Rust API and a small C interface in the MediaFacet SDK. Use the `mediafacet` CLI to test the same engine without a window. |
| MediaFacet Player | Use Swift, AppKit and native macOS audio output for a local queue, A–B loops and clickable, synchronized LRC lyrics. |
| A second host | Link paragraphs to audio segments and test that changing the page layout preserves the link. |

The first preview is intended for developers building from source. Video is a later research topic. Streaming, DRM and a Windows player are outside the first preview.

## macOS compatibility goal

The deployment target is **macOS 11.0 Big Sur** on both Intel (`x86_64`) and Apple Silicon (`arm64`). It covers the Rust core, default dependencies, SDK, CLI, player, basic audio and future basic video. Optional features with higher system or hardware requirements must leave the baseline usable.

Neither architecture has been tested with MediaFacet on Big Sur. Native playback on each architecture will need separate verification.

## Contributing

Start with a [scoped task](https://github.com/dongyaotalk/mediafacet/issues/new?template=work-item.yml) and follow the [workflow](WORKFLOW.md). Keep both READMEs in sync. The [routine checks](.github/workflows/check.yml) run on Linux. The separate [macOS toolchain check](.github/workflows/macos.yml) runs daily at 03:17 UTC or on manual dispatch. Ordinary pull requests and pushes to `main` do not queue or wait for it.

## License

MediaFacet's original code and documentation are dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option (`MIT OR Apache-2.0`).

Third-party material retains its own license. [TTPlayer](https://github.com/Sonic853/TTPlayer/tree/672790f47ef6803ca4298307530e37f1ca2ca88c) is a source reference. This repository includes no TTPlayer implementation or assets.
