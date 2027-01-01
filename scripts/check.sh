#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# A system cargo may precede rustup's proxies on PATH.
rustup show active-toolchain
cargo_path=$(rustup which cargo)
export PATH="${cargo_path%/*}:$PATH"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}"
if [[ "$(uname -s)" = Darwin ]]; then
  export MACOSX_DEPLOYMENT_TARGET=11.0
fi

ruby scripts/check_repository.rb
python3 scripts/check_pr.py --fixtures
cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
cargo build --workspace --locked
