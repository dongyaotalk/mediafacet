#!/usr/bin/env bash
# Build the default macOS baseline, audit a single slice, or run the negative cases.
set -euo pipefail
cd "$(dirname "$0")/.."

die() { echo "macOS probe: $*" >&2; exit 1; }
[[ $(uname -s) == Darwin ]] || die "requires macOS"
[[ ${MACOSX_DEPLOYMENT_TARGET:-11.0} == 11.0 ]] || die "expected deployment target 11.0"
export MACOSX_DEPLOYMENT_TARGET=11.0 CARGO_BUILD_JOBS=1
sdk=$(xcrun --sdk macosx --show-sdk-path)
[[ -d "$sdk" && "${SDKROOT:-$sdk}" -ef "$sdk" ]] || die "invalid SDKROOT"
export SDKROOT="$sdk"
out=target/mac11-probe
mkdir -p "$out"

# Static inspection never runs the supplied binary. Resolve each image's run paths
# in loader order, including inherited paths, without consulting the host dyld cache.
inspect() {
  python3 - "$@" <<'PY'
from pathlib import Path
import re
import subprocess
import sys

arch, filename = sys.argv[1:3]
if arch not in ("arm64", "x86_64"):
    sys.exit("unsupported target architecture")
root = Path(filename).resolve(strict=True)
visited = set()

# Reviewed default imports for the pinned compiler and the offline graph.
# Additions require review against the deployment target, not just a newer SDK.
SYSTEM = {
    "/usr/lib/libSystem.B.dylib": "libSystem",
    "/usr/lib/libobjc.A.dylib": "libobjc",
    "/System/Library/Frameworks/Foundation.framework/Versions/C/Foundation": "Foundation",
    "/System/Library/Frameworks/AVFoundation.framework/Versions/A/AVFoundation": "AVFoundation",
}
STRONG = {
    "AVFoundation": set("""
        _OBJC_CLASS_$_AVAudioEngine _OBJC_CLASS_$_AVAudioFormat _OBJC_CLASS_$_AVAudioPCMBuffer
        _OBJC_CLASS_$_AVAudioSourceNode
    """.split()),
    "libSystem": set("""
        _CCRandomGenerateBytes __NSConcreteGlobalBlock __NSGetArgc __NSGetArgv __NSGetEnviron
        __Unwind_Backtrace __Unwind_DeleteException __Unwind_GetDataRelBase __Unwind_GetIP
        __Unwind_GetIPInfo __Unwind_GetLanguageSpecificData __Unwind_GetRegionStart
        __Unwind_GetTextRelBase __Unwind_RaiseException __Unwind_Resume __Unwind_SetGR
        __Unwind_SetIP ___bzero ___error ___memset_chk ___stderrp __dyld_get_image_header
        __dyld_get_image_name __dyld_get_image_vmaddr_slide __dyld_image_count __exit __tlv_atexit
        __tlv_bootstrap _abort _bzero _calloc _chdir _chroot _clock_gettime _close _close$NOCANCEL
        _closedir _dirfd _dispatch_release _dispatch_semaphore_create _dispatch_semaphore_signal
        _dispatch_semaphore_wait _dispatch_time _dlsym _dup _dup2 _execvp _fcntl _fmod _fork
        _fprintf _free _fstat _fstat$INODE64 _getcwd _getenv _getpwuid_r _getuid _ioctl _isatty
        _lseek _malloc _memcmp _memcpy _memmove _memset _mmap _mprotect _munmap _open _opendir
        _opendir$INODE64 _pause _pipe _poll _posix_memalign _posix_spawn_file_actions_adddup2
        _posix_spawn_file_actions_destroy _posix_spawn_file_actions_init _posix_spawnattr_destroy
        _posix_spawnattr_init _posix_spawnattr_setflags _posix_spawnattr_setpgroup
        _posix_spawnattr_setsigdefault _posix_spawnp _pthread_attr_destroy _pthread_attr_init
        _pthread_attr_setstacksize _pthread_create _pthread_detach _pthread_get_stackaddr_np
        _pthread_get_stacksize_np _pthread_join _pthread_mutex_destroy _pthread_mutex_init
        _pthread_mutex_lock _pthread_mutex_trylock _pthread_mutex_unlock
        _pthread_mutexattr_destroy _pthread_mutexattr_init _pthread_mutexattr_settype
        _pthread_self _pthread_setname_np _pthread_threadid_np _puts _read _readdir
        _readdir$INODE64 _readv _realloc _sched_yield _setgid _setgroups _setpgid _setsid _setuid
        _sigaction _sigaddset _sigaltstack _sigemptyset _signal _stat _stat$INODE64 _strerror_r
        _strlen _sysconf _waitpid _write _writev dyld_stub_binder
    """.split()),
    "libobjc": set("""
        _objc_alloc _objc_autoreleasePoolPop _objc_autoreleasePoolPush _objc_msgSend _objc_opt_new
        _objc_release _objc_retainAutoreleasedReturnValue _objc_storeStrong
    """.split()),
}


def tool(name, *args):
    return subprocess.check_output(["xcrun", name, *args], text=True)


def expand(path, loader):
    for token, directory in (("@executable_path/", root.parent), ("@loader_path/", loader)):
        if path == token[:-1]:
            return directory
        if path.startswith(token):
            return directory / path[len(token):]
    if not Path(path).is_absolute():
        sys.exit(f"unsupported relative load path: {path}")
    return Path(path)


def resolve(name, loader, search):
    if name.startswith("@rpath/"):
        candidates = [directory / name[len("@rpath/"):] for directory in search]
    else:
        candidates = [expand(name, loader)]
    for path in candidates:
        if path.is_file():
            return path.resolve()
    sys.exit(f"unresolved dependency: {name}")


def check_imports(binary):
    args = ["-arch", arch]
    symbols = tool("nm", *args, "-m", "-u", binary)
    if subprocess.run(["xcrun", "--find", "dyld_info"], capture_output=True).returncode == 0:
        print(tool("dyld_info", *args, "-imports", binary).rstrip())
    else:
        print(symbols.rstrip())
    strong = set()
    for line in symbols.splitlines():
        if "(undefined)" not in line:
            continue
        match = re.search(r"external (\S+) \(from ([^)]+)\)", line)
        if not match:
            sys.exit(f"unclassified import: {line}")
        name, provider = match.groups()
        if "weak" in line[:match.start()].split():
            print("  weak import", name)
            continue
        if (provider in SYSTEM.values() and name not in STRONG.get(provider, set())) or name in {
            "_AudioHardwareCreateProcessTap", "_AudioHardwareDestroyProcessTap"
        }:
            sys.exit(f"unreviewed strong import: {provider} {name}")
        strong.add((provider, name))
    return strong


def audit(binary, inherited):
    if binary in visited:
        return set()
    visited.add(binary)
    if arch not in tool("lipo", "-archs", binary).split():
        sys.exit(f"{binary.name}: missing baseline {arch} slice")
    args = ["-arch", arch]
    header = tool("otool", *args, "-hv", binary)
    if not re.search(rf"MH_MAGIC_64\s+{arch.upper()}\s+ALL\s+", header):
        sys.exit(f"{binary.name}: unsupported CPU subtype")
    load = tool("otool", *args, "-l", binary)
    build = tool("vtool", *args, "-show-build", binary)
    print(build.rstrip(), tool("otool", *args, "-L", binary).rstrip(), sep="\n")
    if re.search(r"platform\s+MACOS\b", build):
        versions = re.findall(r"\bminos\s+([\d.]+)", build)
    else:
        versions = re.findall(r"cmd LC_VERSION_MIN_MACOSX\s+cmdsize \d+\s+version ([\d.]+)", load)
    if len(versions) != 1:
        sys.exit(f"{binary.name}: missing or ambiguous macOS version")
    minimum = tuple(map(int, versions[0].split(".")))
    minimum += (0,) * (3 - len(minimum))
    if minimum > (11, 0, 0) or (binary == root and minimum != (11, 0, 0)):
        sys.exit(f"{binary.name}: incompatible minos {versions[0]}")

    strong = check_imports(binary)
    search, links = [], []
    for block in load.split("Load command ")[1:]:
        command = re.search(r"\bcmd (LC_\w+)", block).group(1)
        if command == "LC_RPATH":
            search.append(expand(re.search(r"\bpath (.+) \(offset", block).group(1), binary.parent))
        elif command in ("LC_LOAD_DYLIB", "LC_REEXPORT_DYLIB", "LC_LOAD_UPWARD_DYLIB",
                         "LC_LOAD_WEAK_DYLIB", "LC_LAZY_LOAD_DYLIB"):
            links.append((command, re.search(r"\bname (.+) \(offset", block).group(1)))
    for command, name in links:
        if command == "LC_LOAD_WEAK_DYLIB":
            print("  weak load", name)
        if "ttpcomm" in name.lower() or "ttplayer" in name.lower() or name.lower().endswith(".dll"):
            sys.exit(f"excluded runtime dependency: {name}")
        if name in SYSTEM:
            continue
        if name.startswith(("/System/Library/", "/usr/lib/")):
            sys.exit(f"unreviewed system dependency: {name}")
        child = resolve(name, binary.parent, search + inherited)
        audit(child, search + inherited)
    print(f"verified {arch} {binary.name} minos={versions[0]} strong={len(strong)}")
    return strong


if sys.argv[3:] == ["--ffi"]:
    # Final C host with dead stripping. See docs/ffi.md for the SDK review.
    STRONG["libSystem"].update("""
        ___stack_chk_fail ___stack_chk_guard _exit _cos _pow _powf _sin _tan
        _pthread_cond_broadcast _pthread_cond_destroy _pthread_cond_wait
    """.split())
    STRONG["libSystem"].add("____chkstk_darwin" if arch == "x86_64" else "___chkstk_darwin")

imports = audit(root, [])
if sys.argv[3:] == ["--audio"]:
    for cls in ("AVAudioEngine", "AVAudioSourceNode"):
        if ("AVFoundation", "_OBJC_CLASS_$_" + cls) not in imports:
            sys.exit(f"missing AVFoundation binding for {cls}")
PY
}

# Link-only adversarial fixtures. Never execute a binary that fails inspection.
expect_failure() {
  local message=$1 log=$out/rejection.log
  shift
  if "$@" >"$log" 2>&1; then
    die "expected failure: $message"
  fi
  grep -Fq "$message" "$log" || { cat "$log" >&2; die "expected diagnostic: $message"; }
  echo "rejected as expected: $message"
}

self_test() {
  local tmp
  tmp=$(mktemp -d "$out/fixtures.XXXXXX")
  local cc=(xcrun --sdk macosx clang -arch x86_64 -x c -)
  expect_failure "unsupported target architecture" inspect i386 "$tmp/main"
  expect_failure "invalid SDKROOT" env SDKROOT="$tmp/missing" bash "$0" --self-test

  # The root supplies the search path for the indirect dependency.
  "${cc[@]}" -dynamiclib -install_name @rpath/libleaf.dylib -o "$tmp/libleaf.dylib" \
    <<< 'int leaf(void) { return 0; }'
  "${cc[@]}" -dynamiclib -install_name @loader_path/libbridge.dylib -L"$tmp" -lleaf \
    -o "$tmp/libbridge.dylib" <<< 'extern int leaf(void); int bridge(void) { return leaf(); }'
  "${cc[@]}" -L"$tmp" -lbridge -Wl,-rpath,@executable_path -o "$tmp/main" \
    <<< 'extern int bridge(void); int main(void) { return bridge(); }'
  inspect x86_64 "$tmp/main" >"$tmp/pass.log"
  grep -q 'verified x86_64 libleaf.dylib' "$tmp/pass.log" || die "missed indirect dylib"
  expect_failure "missing baseline arm64 slice" inspect arm64 "$tmp/main"
  expect_failure "missing AVFoundation binding" inspect x86_64 "$tmp/main" --audio
  mv "$tmp/libleaf.dylib" "$tmp/baseline.dylib"
  expect_failure "unresolved dependency: @rpath/libleaf.dylib" inspect x86_64 "$tmp/main"
  "${cc[@]}" -dynamiclib -mmacosx-version-min=12.0 -install_name @rpath/libleaf.dylib \
    -o "$tmp/libleaf.dylib" <<< 'int leaf(void) { return 0; }'
  expect_failure "libleaf.dylib: incompatible minos 12" inspect x86_64 "$tmp/main"

  "${cc[@]}" -o "$tmp/weak" \
    <<< 'extern int getpid(void) __attribute__((weak_import)); int main(void) { return getpid ? getpid() : 0; }'
  inspect x86_64 "$tmp/weak" >"$tmp/weak.log"
  grep -q 'weak import _getpid' "$tmp/weak.log" || die "weak import misclassified"

  # Deliberately omit availability attributes to create a real strong import.
  "${cc[@]}" -framework CoreAudio -o "$tmp/late-api" \
    <<< 'extern int AudioHardwareCreateProcessTap(void); int main(void) { return AudioHardwareCreateProcessTap(); }'
  expect_failure "unreviewed strong import: CoreAudio _AudioHardwareCreateProcessTap" inspect x86_64 "$tmp/late-api"
  xcrun --sdk macosx clang -arch x86_64h -x c - -o "$tmp/haswell" <<< 'int main(void) { return 0; }'
  expect_failure "missing baseline x86_64 slice" inspect x86_64 "$tmp/haswell"
}

case "${1-}" in
  --inspect) [[ $# == 3 ]] || die "usage: --inspect <arm64|x86_64> <binary>"; inspect "$2" "$3"; exit ;;
  --inspect-ffi) [[ $# == 3 ]] || die "usage: --inspect-ffi <arm64|x86_64> <binary>"; inspect "$2" "$3" --ffi; exit ;;
  --self-test) self_test; exit ;;
  "") ;;
  *) die "expected --inspect, --inspect-ffi or --self-test" ;;
esac

# Use the Xcode and SDK that were reviewed together. Never change xcode-select.
xcode=$(xcodebuild -version)
sdk_version=$(xcrun --sdk macosx --show-sdk-version)
echo "$xcode"
echo "macOS SDK $sdk_version, default profile, deployment target $MACOSX_DEPLOYMENT_TARGET"
[[ "$xcode" == $'Xcode 26.3\nBuild version 17C529' && "$sdk_version" == 26.2 ]] ||
  die "select Xcode 26.3 (17C529) using DEVELOPER_DIR"
sw_vers
host=$(uname -m)
echo "host=$host"
[[ $(sysctl -in sysctl.proc_translated 2>/dev/null || true) != 1 ]] || die "run natively, outside Rosetta"
[[ "$host" == arm64 || "$host" == x86_64 ]] || die "unsupported host"
[[ -z ${RUSTFLAGS:-}${CARGO_ENCODED_RUSTFLAGS:-}${CARGO_BUILD_TARGET:-} ]] ||
  die "remove custom Rust flags and target overrides for the default profile"
rustup show active-toolchain
cargo_path=$(rustup which cargo)
export PATH="${cargo_path%/*}:$PATH"
export CARGO_TARGET_DIR="$PWD/$out/cargo"
rustc -Vv
cargo --version
xcrun --sdk macosx clang --version
[[ $(rustc --version) == "rustc 1.100.1 "* ]] || die "expected Rust 1.100.1"

for cpu in x86_64 arm64; do
  target=x86_64-apple-darwin
  if [[ "$cpu" == arm64 ]]; then target=aarch64-apple-darwin; fi
  dir="$out/$cpu"
  mkdir -p "$dir"
  echo "=== $target ==="
  grep -Fxq "$target" <<< "$(rustup target list --installed)" || die "run rustup target add $target"
  rustc --target "$target" --print deployment-target
  rustc --target "$target" --print cfg | grep 'target_feature='
  cargo tree --locked -p mediafacet-core --target "$target" -e features | tee "$dir/features.txt"
  cargo metadata --locked --filter-platform "$target" --format-version 1 >"$dir/metadata.json"
  cargo test --locked -p mediafacet-core --target "$target" --no-run --message-format=json >"$dir/build.jsonl"

  # Use Cargo's actual artifact, independent of target directory layout or old files.
  core=$(python3 - "$dir" <<'PY'
import json
from pathlib import Path
import sys

directory = Path(sys.argv[1])
metadata = json.loads((directory / "metadata.json").read_text())
for pkg in metadata["packages"]:
    if "TTPlayer" in Path(pkg["manifest_path"]).parts or pkg["name"].lower() == "ttpcomm":
        sys.exit("excluded dependency in Cargo metadata")
    if pkg["links"] or any("custom-build" in t["kind"] for t in pkg["targets"]):
        print(f'Review native/build script: {pkg["name"]} {pkg["version"]}', file=sys.stderr)
executables = []
for line in (directory / "build.jsonl").read_text().splitlines():
    item = json.loads(line)
    if item["reason"] == "compiler-message":
        print(item["message"]["rendered"], file=sys.stderr)
    if (item["reason"] == "compiler-artifact" and item["target"]["name"] == "mediafacet_core"
            and item["profile"]["test"] and item["executable"]):
        executables.append(item["executable"])
if len(executables) != 1:
    sys.exit("expected one linked core test executable")
print(executables[0])
PY
  )
  echo "core test binary: $core"
  audio="$dir/audio-probe"
  xcrun --sdk macosx clang -arch "$cpu" -mmacosx-version-min=11.0 -fobjc-arc -fblocks \
    -fno-modules -Wall -Wextra -Werror -Wunguarded-availability \
    -framework AVFoundation -framework Foundation tests/apple/probe.m -o "$audio"
  inspect "$cpu" "$core" | tee "$dir/core-audit.txt"
  inspect "$cpu" "$audio" --audio | tee "$dir/audio-audit.txt"
  if [[ "$cpu" == "$host" ]]; then
    echo "Native execution: $cpu on macOS $(sw_vers -productVersion)"
    "$core"
    "$audio"
  else
    echo "Cross-linked only: $cpu"
  fi
done
