# TTPlayer source review

MediaFacet has its own [dual license](../README.md#license). The pinned community reconstruction is a read-only reference. CI and builds use only this repository. No playback code or assets have been imported.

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
