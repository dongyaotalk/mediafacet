Closes #<issue-number>

### Task ID

<!-- Replace this whole line with the task slug. / 请将这一整行替换为已认领的任务 ID。 -->

### Change / 变更

<!-- Describe the problem, result and scope. / 说明问题、结果及范围。 -->

### Verification / 验证

<!-- Give the commit, commands, platform, results and untested cases. / 写明提交、命令、环境、结果及未测事项。 -->
<!-- For a macOS-specific check, include the run URL, event and verified SHA. / 专项检查请附运行链接、事件和核验的 SHA。 -->

### Rust acceptance / Rust 验收

<!-- Cite a symbol or test for each item, or explain N/A. See WORKFLOW.md. / 逐项给出代码位置或测试名，不适用时说明原因。详见 WORKFLOW.md。 -->

- [ ] Data flow / 数据流向 — Identify owners and justify each changed `.clone()` and its cost. 说明所有权、借用选择及每处新增或改动的克隆成本与理由。
- [ ] Type boundaries / 类型边界 — Show enum states, `Option` and `Result` handling, and invalid-input tests. No `.unwrap()` in business logic or at input boundaries. 说明合法状态、缺失和错误处理及非法输入测试，核对业务逻辑和外部输入边界未用 `.unwrap()`。
- [ ] Capability contracts / 能力契约 — Name the trait, its implementations and the failure test. 列出同一 Trait 的真实实现与测试替身，说明注入失败后断言的行为。

### Sources / 来源

<!-- State whether code was reused. Include source revision, path, A/B/C decision, adaptation, tests and notices when applicable. -->
<!-- 无移植请明记。有复用请列固定提交、路径、A/B/C 分类、适配、等价测试和许可声明。 -->

- [ ] The earlier issue is open and claimed by the PR author. / 先建的任务仍开放，负责人正确。
- [ ] All changed paths are listed in the issue. / 改动均在文件清单内。
- [ ] I ran the relevant tests and documented any gaps. / 已运行相关测试并记录未测项。
- [ ] I reviewed the diff for private files, credentials and media. / 已排查私有文件、凭据和媒体。
