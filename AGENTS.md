# MediaFacet contributor instructions

Read the [English](README.md) or [Chinese](README.zh-CN.md) overview and the [workflow](WORKFLOW.md). Answer in the contributor's language. Keep the two READMEs aligned when status, supported platforms or commands change.

- Check the working tree before editing and preserve existing work. Once the repository is initialized, follow the claimed issue, named branch and exact file list. Review staged paths before committing. Do not publish, release or push to `main` without explicit authorization.
- Keep the engine independent of any window or device. Target macOS 11.0 on Intel and Apple Silicon for the core, default dependencies, SDK, CLI, basic audio, future basic video and player. Isolate features with higher requirements. Check link dependencies when changing default features or the toolchain.
- Treat the pinned TTPlayer checkout as a read-only reference. Keep it out of Git, dependencies, tests and releases. Review each proposed source fragment individually. Record verified MIT adaptations with attribution and equivalent tests (A), independently implemented behavior (B), or excluded material (C). Keep original media and third-party binaries out of fixtures.
- Run focused checks, `ruby scripts/check_repository.rb` and `git diff --cached --check`. Validate workflow changes with `actionlint .github/workflows/*.yml` when available. Report commands, actual results, skipped tests and remaining risks.
- Keep macOS on its own daily and manual workflow. Routine PRs and pushes never wait for it. For Apple-specific work and release candidates, record the tested SHA and distinguish cross-linking, native execution and real audio playback.
