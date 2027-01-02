# MediaFacet · 映棱

**一个媒体内核，不止一种播放体验。**

[English](README.md) · [开发流程](WORKFLOW.md)

[![仓库检查](https://github.com/dongyaotalk/mediafacet/actions/workflows/check.yml/badge.svg?branch=main)](https://github.com/dongyaotalk/mediafacet/actions/workflows/check.yml)

MediaFacet（映棱）旨在用 Rust 构建可嵌入音视频内核，先开发本地音频与 macOS 原生参考播放器。

**当前进度**　M07 已提供整数时间轴、本地音频解码、无设备播放会话、实时 PCM 通路、CLI 和[内部 C ABI v1](docs/ffi.md)。宿主可拉取音频并回传呈现位置。真实设备播放、图形播放器和正式 SDK 发行仍在规划中。

## 构建和测试

安装 rustup 后在仓库根目录运行以下命令。工作区固定使用 Rust 1.100.1（最低 Rust 版本相同）和 2024 edition。

```sh
cargo build --workspace --locked
cargo test --workspace --locked
cargo run --locked -p mediafacet-cli --bin mediafacet -- probe --self-test
cargo run --locked -p mediafacet-cli --bin mediafacet -- simulate --self-test
```

完整检查还需要 Bash、Git、Ruby 和 Python 3.11 以上版本。运行 `bash scripts/check.sh`，详见[开发流程](WORKFLOW.md)。

在 macOS 或 Linux 上可单独运行 `bash scripts/test_ffi.sh`，编译并运行独立 C 示例和测试宿主。编译器与目标要求见[嵌入指南](docs/ffi.md)。

## 为什么要共用一条时间轴？

点击一句歌词重听，或选中一段正文听朗读，都需要找到对应的音频片段、取消上一次跳转，并让文字高亮跟上耳朵听到的内容。解码器处理到的位置可能已经比听众听到的位置提前了好几个缓冲区。

映棱的播放会话根据宿主反馈跟踪呈现位置，各个应用自行决定怎样显示。这样，即使读者调大字号，整段文字移到了下一页，点击它仍能听到同一段录音。

## 开发计划

| 阶段 | 要验证的行为 |
| --- | --- |
| 无设备播放 | 用生成的 WAV 文件和可控时钟测试定位、暂停和片段边界。连续快速跳转三次后，只应播放最后选中的片段。 |
| 本地音频 | 在内存用量受限的条件下读取 WAV/PCM、FLAC 和 MP3，报告跳转后实际到达的位置。 |
| 嵌入其他应用 | 通过 MediaFacet SDK 提供安全的 Rust API 和精简的 C 接口。用 `mediafacet` 命令行工具在无窗口环境下测试同一内核。 |
| 映棱播放器 | 用 Swift、AppKit 和 macOS 原生音频输出实现本地队列、A–B 循环、LRC 歌词同步和点击定位。 |
| 第二个应用示例 | 将段落关联到音频片段，验证页面重新排版后仍能定位到原来的片段。 |

首个预览版计划以源码形式提供给开发者自行构建。流媒体、DRM 和 Windows 播放器不在首版范围内。

## macOS 兼容目标

最低部署目标为 **macOS 11.0 Big Sur**，覆盖 Intel（`x86_64`）和 Apple Silicon（`arm64`）。Rust 内核、默认依赖、SDK、命令行工具、播放器、基础音频和未来的基础视频都遵循这一目标。需要更新系统或特定硬件的可选功能应独立启用，确保基础功能仍能使用。

目前两个架构都还没有 MediaFacet 在 Big Sur 上的实测结果。后续需要分别在两种架构的真机上验证播放。

## 参与开发

Rust 变更按[三项验收准则](WORKFLOW.md#rust-变更验收)审查数据流向、类型边界和能力契约。

先用[任务模板](https://github.com/dongyaotalk/mediafacet/issues/new?template=work-item.yml)说明范围，再按[开发流程](WORKFLOW.md)提交变更。修改项目介绍时同步更新两份 README。[常规检查](.github/workflows/check.yml)在 Linux 和 Windows 上运行。[macOS 工具链检查](.github/workflows/macos.yml)单独运行，每天北京时间 11:17（03:17 UTC）定时触发，也可手动触发。普通 PR 和 `main` 推送都不会排队或等待 macOS 作业。

## 许可证

MediaFacet 的原创代码和文档采用 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 双许可，使用者可任选其一（`MIT OR Apache-2.0`）。

第三方材料沿用各自的许可证。项目参考 [TTPlayer 的固定版本](https://github.com/Sonic853/TTPlayer/tree/672790f47ef6803ca4298307530e37f1ca2ca88c)。详见[来源记录及 MIT 声明](docs/harvest.md)。M03–M05 适配了少量已核实的 MIT 代码。M07 的接口独立实现，仓库不包含上游媒体资源。
