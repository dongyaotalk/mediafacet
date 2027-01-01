#!/usr/bin/env bash
# Standalone v1 header, symbol, link and lifecycle checks. No device access.
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_BUILD_JOBS=1
cargo_path=$(rustup which cargo)
export PATH="${cargo_path%/*}:$PATH"
host=$(uname -m)
os=$(uname -s)
fixture=crates/mediafacet-decode/tests/fixtures/pulse.flac
common=(-Wall -Wextra -Werror -pedantic -Iinclude)
case "$os" in
  Darwin)
    [[ "$host" == x86_64 || "$host" == arm64 ]]
    [[ $(sysctl -in sysctl.proc_translated 2>/dev/null || true) != 1 ]]
    [[ -z ${RUSTFLAGS:-}${CARGO_ENCODED_RUSTFLAGS:-}${CARGO_BUILD_TARGET:-} ]]
    export MACOSX_DEPLOYMENT_TARGET=11.0
    export SDKROOT="$(xcrun --sdk macosx --show-sdk-path)"
    cpus=(x86_64 arm64)
    ;;
  Linux) cpus=("$host") ;;
  *) echo "test_ffi.sh supports Darwin and Linux" >&2; exit 1 ;;
esac

for cpu in "${cpus[@]}"; do
  dir="target/ffi/$cpu"
  mkdir -p "$dir"
  if [[ "$os" == Darwin ]]; then
    target=x86_64-apple-darwin
    if [[ "$cpu" == arm64 ]]; then target=aarch64-apple-darwin; fi
    flags=(-arch "$cpu" -mmacosx-version-min=11.0 -Wunguarded-availability)
    cc=(xcrun --sdk macosx clang "${flags[@]}")
    cxx=(xcrun --sdk macosx clang++ "${flags[@]}")
    libs=(-Wl,-dead_strip)
  else
    target=$(rustc -vV | awk '/^host:/ {print $2}')
    cc=("${CC:-cc}")
    cxx=("${CXX:-c++}")
    libs=(-pthread -ldl -lm -lrt -lutil)
  fi
  echo "Checking $target"
  "${cc[@]}" "${common[@]}" -std=c11 -x c -fsyntax-only - <<< '#include "mediafacet.h"'
  "${cxx[@]}" "${common[@]}" -std=c++17 -x c++ -fsyntax-only - <<< '#include "mediafacet.h"'
  cargo tree --locked -p mediafacet-ffi --target "$target" -e normal,build,features >"$dir/features.txt"
  cargo metadata --locked --filter-platform "$target" --format-version 1 >"$dir/metadata.json"
  cargo build --locked -p mediafacet-ffi --target "$target" --message-format=json-render-diagnostics >"$dir/build.jsonl"
  archive=$(python3 - "$dir/build.jsonl" <<'PY'
import json, sys
with open(sys.argv[1]) as f:
    paths = [p for msg in map(json.loads, f) if msg["reason"] == "compiler-artifact"
             and msg["target"]["name"] == "mediafacet_ffi"
             for p in msg["filenames"] if p.endswith("/libmediafacet_ffi.a")]
if len(paths) != 1:
    sys.exit("expected one static library")
print(paths[0])
PY
  )
  cflags=("${common[@]}" -std=c11)
  "${cc[@]}" "${cflags[@]}" -c tests/ffi/smoke.c -o "$dir/smoke.o"
  "${cc[@]}" "$dir/smoke.o" "$archive" "${libs[@]}" -o "$dir/smoke"
  "${cc[@]}" "${cflags[@]}" -DMEDIAFACET_EXAMPLE tests/ffi/smoke.c "$archive" "${libs[@]}" -o "$dir/example"
  if [[ "$os" == Darwin ]]; then
    [[ $(xcrun lipo -archs "$archive") == "$cpu" ]]
    xcrun otool -hv "$archive" >"$dir/headers.txt"
    awk -v cpu="$(tr '[:lower:]' '[:upper:]' <<< "$cpu")" '
      /MH_MAGIC/ {count++; if ($1!="MH_MAGIC_64" || $2!=cpu || $3!="ALL") exit 1}
      END {print count, "objects checked"; if (!count) exit 1}' "$dir/headers.txt"
    for exe in smoke example; do
      bash scripts/macos_probe.sh --inspect-ffi "$cpu" "$dir/$exe" >"$dir/$exe.audit"
      grep -E 'verified |weak |sdk |dylib \(' "$dir/$exe.audit"
    done
    # Inspect native symbol tables without decoding newer Rust LLVM bitcode.
    xcrun nm --no-llvm-bc -gU "$archive" >"$dir/defined.txt"
    xcrun nm -gu "$dir/smoke.o" >"$dir/used.txt"
    xcrun nm -gU "$dir/smoke" >"$dir/linked.txt"
  else
    nm -g --defined-only "$archive" >"$dir/defined.txt"
    nm -gu "$dir/smoke.o" >"$dir/used.txt"
    nm -g --defined-only "$dir/smoke" >"$dir/linked.txt"
  fi
  python3 - "$dir" <<'PY'
from pathlib import Path
import re, sys
header = Path("include/mediafacet.h").read_text()
api = sorted(re.findall(r"\b(mediafacet_\w+)\(", header))
if len(set(api)) != 27 or len(api) != 27:
    sys.exit("unexpected v1 declarations")
for name in ("defined", "used", "linked"):
    symbols = (Path(sys.argv[1]) / (name + ".txt")).read_text()
    actual = sorted(re.findall(r"(?:^|\s)_?(mediafacet_\w+)$", symbols, re.M))
    if actual != api:
        sys.exit(f"{name} mismatch: {actual}")
print(len(api), "v1 functions declared, defined, referenced and linked")
PY
  if [[ "$cpu" == "$host" ]]; then
    echo "Native execution on $host"
    "$dir/example" "$fixture"
    "$dir/smoke" "$fixture"
  else
    echo "Cross-linked only for $cpu"
  fi
done
