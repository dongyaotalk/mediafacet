# Contributing to MediaFacet · 参与映棱开发

[English README](README.md) · [简体中文 README](README.zh-CN.md) · [Source review](docs/harvest.md)

## One task per change

1. Search for an existing issue or PR before editing code, documentation or CI. Open a [task](https://github.com/dongyaotalk/mediafacet/issues/new?template=work-item.yml) with the problem, evidence and testable acceptance criteria. A maintainer checks ownership and overlap, then adds `claimed`. Keep it open until merge.
2. Use the exact [form headings](.github/ISSUE_TEMPLATE/work-item.yml). Give a unique lowercase hyphenated **Task ID**, the PR author's **Owner** login with `@`, and the exact source **Branch**. Under **Allowed write files**, put one repository-relative path per line, without bullets, globs or directories. Include old and new names for renames. Revise the task before expanding scope.
3. Check `git status --short --branch`, fetch the latest upstream `main`, then create the declared branch from it. Preserve work in progress. Push only the topic branch. Test substantive changes, including error cases. Stage by exact name and review `git diff --cached` and `git diff --cached --check`.
4. Open a PR to `main` using the [PR template](.github/pull_request_template.md). Replace the first line and task ID. For example, if task 42 was claimed with ID `time-base`, start with

```text
Closes #42

### Task ID

time-base

### Change / 变更
```

5. Check the native closing link to exactly one earlier issue in this repository. An issue opened later requires a new PR. Run `python3 scripts/check_pr.py --pr 17` from a trusted checkout of the pushed head, replacing 17 with the **PR** number. For an existing trusted base checkout, pass the full reviewed SHA with `--head` and the repository with `--repo`. This uses authenticated GitHub CLI. It checks the owner, slug, branch, SHA and all paginated file paths. After an issue edit, edit the PR description to refresh CI and run the check again before merge.
6. Verify the actual jobs for that head and resolve review comments. Only merge when authorized. Use squash merge without bypasses, confirm the issue closed, fast-forward local `main` and review the push checks. Delete only the merged topic. If `git branch -d` refuses after a squash, keep the local branch. Never force-delete it. Tags, releases and package publication need separate authorization.

## Rust acceptance

For each Rust change, write the expected behavior and a failure case in the issue before implementation. In the PR, cite the relevant symbol or test for each criterion, or explain why it does not apply. Reviewers check the evidence against the diff before accepting the change. CI verifies the task and runs tests. These design judgments require review.

| Criterion | Acceptance evidence |
| --- | --- |
| Data flow | Identify who owns the data and how long consumers need it. Prefer `&T` for reads, `&mut T` for exclusive changes and a move when ownership transfers. For each added or changed `.clone()`, explain why borrowing or moving falls short, what gets copied or shared and the cost. Check allocations and reference counting on real-time paths. |
| Type boundaries | Put state-specific data in enum variants so contradictory states cannot be constructed. Use `Option` for expected absence and `Result` for failure. Never use `.unwrap()` in business logic or at external input boundaries. Handle errors explicitly or propagate them with `?`. Test the returned error and the state left behind after invalid input. |
| Capability contracts | Define or reuse a small trait for a replaceable dependency before implementing the module. Keep implementation data private. Have the real adapter and a test double implement the same trait. Inject the double into the unchanged caller, exercise success and deterministic failure offline, and assert the specified recovery, stop or continuation behavior. |

**Example.** In the [decoder tests](crates/mediafacet-decode/tests/decoder.rs), `UnseekableReader` borrows a byte slice and implements `Read` and `Seek`. Its `seek` returns `ErrorKind::Unsupported`. The test calls the production `probe_reader` and checks both `Err(DecodeError::Unseekable)` and that all bytes remain unread.

### Rust 变更验收

设计时先在 Issue 中写明预期行为和失败场景。提交 PR 时逐项列出代码位置或测试名，不适用的项目写明原因。审阅者在验收前对照改动核实证据。CI 检查任务关联并运行测试，以下设计判断由审阅者把关。

| 验收项 | 通过条件 |
| --- | --- |
| 数据流向 | 说明数据归谁所有、使用方需要持有多久。只读优先用 `&T`，独占修改用 `&mut T`，移交所有权时优先移动。对每处新增或改动的 `.clone()`，解释为何不能借用或移动、复制了哪些数据或共享了什么句柄，以及成本。实时路径还要核对内存分配和引用计数。 |
| 类型边界 | 用带数据的枚举让每种状态只携带合法数据，避免构造矛盾状态。用 `Option` 表达允许的缺失，用 `Result` 表达失败。业务逻辑和外部输入边界禁用 `.unwrap()`，显式处理错误或用 `?` 传递。用非法输入测试返回的错误和失败后的状态。 |
| 能力契约 | 搭模块前先为可替换的依赖定义或复用小型 Trait，隐藏实现内部数据。真实实现和测试替身显式实现同一 Trait。向同一调用方注入替身，无需改动业务逻辑即可离线复现成功与失败，并断言随后按约定恢复、停止或继续。 |

**验收示例**　[解码测试](crates/mediafacet-decode/tests/decoder.rs)中的 `UnseekableReader` 借用字节切片，实现 `Read` 和 `Seek`，让 `seek` 稳定返回 `ErrorKind::Unsupported`。测试调用原有的 `probe_reader`，同时断言返回 `Err(DecodeError::Unseekable)` 且没有消耗任何输入字节。

## Local checks and CI

With Git, rustup, Python 3.11+ and Ruby installed, run `bash scripts/check.sh` from a clean checkout or after staging new files. It checks the Git index and source records, runs offline contract tests, then formats in check mode, lints, tests and builds the locked workspace. Use `python3 scripts/check_pr.py --fixtures` for offline cases. Check workflow edits with `actionlint .github/workflows/*.yml`.

| Event | Expected evidence |
| --- | --- |
| PR to main | [Linux repository checks, Windows core tests and pr-contract](.github/workflows/check.yml) |
| Push to main or manual routine run | Linux repository checks and Windows core tests |
| Daily at 03:17 UTC (11:17 Beijing) or manual dispatch | [macOS toolchain](.github/workflows/macos.yml) on the default or selected ref |

The PR job uses read-only permissions and the checker from the base commit. The initial in-repository PR introducing the checker uses its own revision because the bootstrap base lacks the script. Review workflow changes manually. Never expose credentials to proposed code.

Keep macOS out of global required checks. PRs and pushes never queue or wait for the daily run, including workflow edits. Investigate scheduled failures separately. For changes to the toolchain, dependencies, default features, Apple APIs, FFI, packaging or macOS workflow, review both architectures separately. If remote evidence is needed, select a trusted branch in **Actions → macOS toolchain → Run workflow** and supply its full `expected_sha`. For a pushed branch in this repository, use

```sh
gh workflow run macos.yml --ref "$(git branch --show-current)" -f expected_sha="$(git rev-parse HEAD)"
```

Record the event, run URL, SHA and conclusion. Missing, skipped or stale jobs provide no evidence. Verify release candidates independently on the frozen commit. The macOS job checks minimal C binaries for both targets and runs locked Rust tests on the runner architecture.

## Compatibility and provenance

Keep macOS 11.0 as the deployment and support goal on Intel (`x86_64`) and Apple Silicon (`arm64`) for pure Rust, native code, the SDK, CLI, player, basic audio and future basic video. Check default feature trees, transitive dependencies, imports and final Mach-O minimum OS on both architectures. Distinguish the Rust MSRV, build host, SDK and deployment target. Optional capabilities must declare OS and hardware requirements and load separately. Test fallback or unavailability on older systems without raising the baseline. Record native execution, cross-linking, device output and untested cases separately.

Original contributions use [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE) at the recipient's option. Follow the [source review log](docs/harvest.md). Keep TTPlayer read-only, outside Git and CI. Classify each path and symbol as A (verified MIT adaptation with complete notice and equivalent tests), B (independent implementation of observed behavior) or C (excluded). Exclude unverified reconstructed code, third-party SDKs, original assets and private data. Use generated non-musical signals and original text.

## 中文速查

先建同仓 Issue，经维护者确认并标记 `claimed` 后，从最新主线创建任务分支。使用唯一任务 ID、负责人账号和精确路径清单。改名前后路径都要列明。主体变更必须测试，按文件暂存，执行 `bash scripts/check.sh`。按模板开 PR，第一行写 `Closes #编号`。用 `python3 scripts/check_pr.py --pr PR编号` 核对当前提交。Issue 变更后编辑 PR 说明重新触发检查。

PR 核对 Linux、Windows 和 pr-contract。经授权 squash 合并后确认 Issue 已关闭，再核对主线的 Linux 和 Windows。不得强删本地分支或擅自发布。macOS 只在北京时间每天 11:17 或手动触发，普通 PR 和推送不等待。工具链、默认依赖、FFI 和 Apple 专项另验双架构，候选发布另验冻结提交。

基础功能以 macOS 11.0 双架构为目标，不能由间接依赖抬高系统要求。高级功能独立声明硬件和系统门槛，须验证低系统降级。交叉链接、原生执行、实际播放分开记录。原创贡献采用 `MIT OR Apache-2.0`，TTPlayer 只读参考，逐项登记来源、分类与许可。
