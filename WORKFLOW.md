# Contributing to MediaFacet · 参与映棱开发

[English README](README.md) · [简体中文 README](README.zh-CN.md)

## From task to pull request

1. Search open issues and PRs for overlapping work. Use the [task form](.github/ISSUE_TEMPLATE/work-item.yml) to describe the problem, evidence and acceptance criteria. Record the task ID, owner's GitHub login, branch and exact files. Include both paths for a rename. Have a maintainer confirm the scope and apply `claimed` before starting.
2. Start the named branch from an up-to-date `main`. Keep one task per PR. Agree on any change in scope and update the issue before editing additional files.
3. Run focused tests and update both READMEs when the public status changes. Stage files by name. Run `git diff --cached --check` and `ruby scripts/check_repository.rb` from the root. The latter uses Ruby's standard library and checks the indexed paths, links in the top-level guides and macOS triggers.
4. Use the [PR template](.github/pull_request_template.md). Begin with a standalone closing line such as `Closes #42` for the earlier open task. Use the same task ID. Report the exact revision, test results, source attribution and anything untested.
5. Check the author, branch, issue, file list and required checks before an authorized merge. Confirm the issue closed and review the resulting `main` checks. The task review is manual at this stage. Publication and releases need separate approval.

## Which checks run?

| Event | What runs | When to wait |
| --- | --- | --- |
| Pull request or push to `main` | [Linux repository checks](.github/workflows/check.yml) | Review the routine results. No macOS job is requested, even for workflow edits. |
| Daily at 03:17 UTC (11:17 Beijing) | [macOS toolchain](.github/workflows/macos.yml) on the default branch | Investigate failures separately. Leave unrelated PRs unblocked. |
| Manual dispatch | macOS toolchain on a selected branch or tag | Check the exact revision for Apple-specific work or a release candidate. |

For branch protection, select **Linux repository checks** once it has run. Keep the scheduled and manual macOS job out of required status checks. When the Rust workspace lands, add Linux and Windows core tests to routine CI. Keep macOS in its own workflow.

### Checking a specific revision

For changes to Apple APIs, the toolchain, default dependencies or features, FFI, packaging or the macOS workflow, verify both architectures for that change. Use a manual run when remote evidence is needed. For a release candidate, verify the frozen commit separately. There is no need to wait for the daily run.

After the workflow is on the default branch, choose **Actions → macOS toolchain → Run workflow**. Select a trusted branch or tag and enter its full commit SHA as `expected_sha`. For a pushed branch in this repository, the equivalent GitHub CLI command is

```sh
gh workflow run macos.yml --ref "$(git branch --show-current)" -f expected_sha="$(git rev-parse HEAD)"
```

Record the run URL, event, commit SHA and conclusion. The job fails if the selected ref has moved. A skipped, missing or stale run provides no evidence for the change.

The current check links two minimal C programs targeting macOS 11.0, then inspects the architecture and minimum OS of each Mach-O file. Engine builds, audio output and native Big Sur tests on both architectures remain future work.

## Sources and fixtures

Contributions to MediaFacet's original code and documentation are offered under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE) at the recipient's option. Identify any third-party material and its license in the task and PR.

Keep the independent [TTPlayer checkout](https://github.com/Sonic853/TTPlayer/tree/672790f47ef6803ca4298307530e37f1ca2ca88c) outside the index, build and CI. For any proposed reuse, record the upstream commit, path, symbol, license, adaptation, destination and tests. Preserve the full notice for verified MIT code. Use public behavior only for independent implementations where provenance is uncertain. Exclude unlicensed code, binaries, media and artwork.

Use generated non-musical signals and original text for tests. Keep private notes, personal paths, credentials and recordings out of commits, logs and issue reports.

## 中文速查

先用任务模板说明问题、证据、验收条件、负责人、分支和逐行列出的文件清单。维护者确认并标记 `claimed` 后，从最新 `main` 创建任务分支。变更范围扩大前先更新 Issue。按文件暂存，执行针对性测试、`git diff --cached --check` 和 `ruby scripts/check_repository.rb`。PR 首行单独写 `Closes #编号`，沿用任务 ID，注明来源、测试结果和未测项。当前由人工核对任务范围。

普通 PR 和 `main` 推送只跑 Linux 仓库检查，修改工作流也不会自动触发 macOS。分支保护中仅要求常规检查。macOS 每天北京时间 11:17 在默认分支运行，也可按上方命令手动触发。涉及 Apple 接口、默认依赖、工具链、FFI、打包或 macOS 工作流时，单独核验该提交的双架构结果。候选发布须另验冻结提交。核对运行链接、事件、SHA 和结论，不能用跳过、旧提交或定时任务代替本次专项验证。

目前 macOS 作业只链接和检查两个最小程序。后续需分别验证 Rust 内核、真实音频输出和两种架构的 Big Sur 真机运行。参考源码按路径核验来源与许可，保留完整归属。测试只用自制非音乐信号与原创文本。

贡献的原创代码和文档采用 `MIT OR Apache-2.0` 双许可，使用者可任选其一。请在任务和 PR 中单列第三方材料及其许可证。
