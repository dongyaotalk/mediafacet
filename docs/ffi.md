# Embedding MediaFacet · C ABI v1

M07 is an internal source milestone. [Header](../include/mediafacet.h) · [C example and tests](../tests/ffi/smoke.c) · [Rust ABI tests](../crates/mediafacet-ffi/tests/abi.rs) · [Source review](harvest.md#embed-abi)

```text
C / Objective-C / Swift / Qt host
           include/mediafacet.h
           mediafacet-ffi
      ┌─────────┴──────────┐
serialized control   one leased render token
      Session          Renderer
      └── mediafacet-engine ┘
         mediafacet-decode
         mediafacet-core
```

Rust clients can use the [safe API](api.md) directly. The FFI crate links the same headless engine and emits `libmediafacet_ffi.a` and an rlib. It adds no window, device or production dependency outside the existing Rust stack.

## Build and run

Use rustup with the pinned toolchain, Bash, Python 3.11+, C11, C++17 and nm. On macOS use native Xcode 26.3 and the 26.2 SDK. Install both targets with `rustup target add x86_64-apple-darwin aarch64-apple-darwin`. Run at the repository root.

```sh
export CARGO_BUILD_JOBS=1
cargo test --locked -p mediafacet-ffi
bash scripts/test_ffi.sh
target/ffi/$(uname -m)/example crates/mediafacet-decode/tests/fixtures/pulse.flac
```

The [script](../scripts/test_ffi.sh) selects Cargo's actual archive, compiles the header alone as C and C++, then builds two independent C executables. The `MEDIAFACET_EXAMPLE` branch at the top of [smoke.c](../tests/ffi/smoke.c) is the complete minimal program. It probes the file, opens it, waits for Ready, plays until the first media pull, simulates immediate feedback for that block at anchor zero and tears down on the same thread. Its deadline guards the test loop. Production hosts drain events, use a device callback and deliver measured feedback off that callback.

For example, build just the minimal Intel host with the default Cargo directory.

```sh
export MACOSX_DEPLOYMENT_TARGET=11.0 CARGO_BUILD_JOBS=1
cargo build --locked -p mediafacet-ffi --target x86_64-apple-darwin
xcrun --sdk macosx clang -arch x86_64 -mmacosx-version-min=11.0 -std=c11 \
  -DMEDIAFACET_EXAMPLE -Iinclude tests/ffi/smoke.c \
  target/x86_64-apple-darwin/debug/libmediafacet_ffi.a -Wl,-dead_strip -o target/example
target/example crates/mediafacet-decode/tests/fixtures/pulse.flac
```

For Apple Silicon use the Rust target `aarch64-apple-darwin` and Clang architecture `arm64`. Linux uses the native target, `cc`/`c++` and `-pthread -ldl -lm -lrt -lutil` after the archive. The standalone script is separate from `scripts/check.sh` and all current workflows. Only the declared `mediafacet_` names are public API. Link a single copy of the library into the host. Rust archive members, native runtime symbols and mangled names have no stability guarantee.

## Version and layout

Compare `mediafacet_abi_version()` with `MEDIAFACET_ABI_VERSION` (1) before creating anything. Require the same ABI major. Check capabilities and ignore unknown bits. New v1 fields may only append. Implementations must accept the original sizes, default missing extensions, and never write beyond the negotiated extent. A breaking layout or signature requires a different major. Do not enlarge an embedded time record in place.

Zero each record and apply `MEDIAFACET_INIT(record)` to a simple lvalue. Each starts with native-endian `uint32_t size, version`. A readable, suitably aligned eight-byte prefix is mandatory even for a rejected size. This library requires at least the full v1 size and version 1. Inputs ignore longer tails. Outputs report the written v1 size and preserve trailing storage. Reinitialize before requesting an extension. Leave reserved fields zero. Use ordinary target ABI alignment, IEEE binary32 and fixed-width integers. Never pack the structs or pass a language enum. These records contain no implicit gaps on the tested 64-bit ABIs. They are process-local values.

| C record | Size / alignment in bytes | Rust data represented |
| --- | --- | --- |
| `MediaFacetTime` | 24 / 8 | MediaTime and TimeBase, or signed observation |
| `MediaFacetConfig` | 40 / 4 | OutputFormat and SessionLimits |
| `MediaFacetSnapshot` | 336 / 8 | SessionSnapshot, source, track, segment, format and clock |
| `MediaFacetEvent` | 88 / 8 | A flattened SessionEvent and command outcome |
| `MediaFacetStats` | 152 / 8 | TransportStats and Geometry |
| `MediaFacetReport` | 48 / 8 | RenderReport plus session and observed connection |

[types.rs](../crates/mediafacet-ffi/src/types.rs) uses `repr(C)` with explicit initializers. Rust `offset_of!` and C `offsetof` check all 94 member offsets plus sizes and alignments independently. Optional IDs and absent tags use zero. Booleans use 0 or 1. Unavailable time has denominator 0, distinct from a known zero position. Device and source frame counts include every channel once. Counts widened into `uint64_t` are unsigned. Track counts, rates, negotiated frame counts and byte counts fit `uint32_t` under decoder and engine limits. The two opaque pointer types have no public layout. Pass only the original pointer back to the same library.

## Calls

All names below have the `mediafacet_` prefix. Only `render_into` belongs on a real-time thread.

| Function | Contract |
| --- | --- |
| `abi_version`, `capabilities` | ABI major and a 64-bit mask for headless sessions, pull rendering, segments, volume and codecs. Default WAV/PCM16, FLAC and MP3. Check AAC separately. |
| `default_config`, `probe_config` | Defaults for 48 kHz stereo or defaults matched to a file. Probe uses the bounded decoder synchronously on a non-RT thread. It opens and closes its own reader. Later open can still fail. |
| `create` | Validate settings, allocate a session, initialize the unique owner slot and return Idle. |
| `open` | Copy the path and accept asynchronous open or replacement. A format mismatch fails the request. |
| `snapshot` | Return IDs, track count, selected track and format, duration, position, state, connection, worker visibility, last error and all four cursors. |
| `select_track` | Validate a nonzero ID against the current source. M05 supports the decoder-selected audio track. Unsupported alternatives return an error. |
| `play`, `pause` | Start/resume or freeze. Playing and queued audio are independent. |
| `seek` | Request an absolute position. A paused seek stays paused. |
| `set_segment`, `clear_segment` | Bind a nonempty half-open interval to the active track or remove it. Both use engine seek semantics. |
| `set_volume` | Set finite linear application gain from 0 through 1 inclusive. Mute still consumes media. |
| `poll_event` | Remove at most one event. Empty or invalid destination leaves that destination unchanged. |
| `stats` | Collect transport cursors, geometry, priming, EOF, latency and counters. Can wake the refill worker. |
| `set_connected`, `recover` | Report temporary loss during playback or reconnection. Resume explicitly after reconnection. |
| `acquire`, `release` | Lease the unique token or return it after all callbacks exit. |
| `render_into` | Pull interleaved f32 samples into preallocated host storage and write a report. |
| `present` | Apply signed absolute source feedback with the matching report and confidence. |
| `request_stop` | Latch stop intent. Subsequent pulls silence the buffer and return STOPPING. |
| `stop`, `close` | Join the worker and return to Idle, or retire permanently to Closed. |
| `destroy` | Reclaim Rust ownership after close or a failed worker join. Clear the slot. |

### Results and ownership

Return values other than the version and mask are signed 32-bit status codes. `MEDIAFACET_OK` is zero. All following names have prefix `MEDIAFACET_ERR_`.

| Codes | Meaning |
| --- | --- |
| −1 INVALID, −2 NULL, −3 UTF8, −4 OVERFLOW | Bad input or geometry, missing pointer, invalid UTF-8, unrepresentable length/address/time |
| −5 BUFFER, −6 VERSION, −7 FORMAT | Insufficient prefix or destination, physical render limit, incompatible ABI or unsupported/mismatched format |
| −8 STATE, −9 IO, −10 DECODE, −11 CANCELLED | Illegal transition or frozen feedback, file error, decoder failure, superseded request |
| −12 STALE, −13 SESSION, −14 QUEUE, −15 TOKEN | Retired generation, wrong session, insufficient event credit, duplicate lease |
| −16 DISCONNECTED, −17 BUSY, −18 CLOSED, −19 INTERNAL | Unavailable output, outstanding ownership or active callback, closed handle, fatal internal failure |
| −20 EMPTY, −21 ORDER, −22 STOPPING | Empty event queue, invalid presentation cursor, stop intent latched |

`error_text` copies a static UTF-8 description. Pass a writable `uint64_t needed` and NULL/0 for a size query. The byte count includes the final NUL. A short buffer returns BUFFER with the required count and leaves bytes intact. Unknown statuses have generic text and remain errors. No global last-error buffer or release function is involved. Treat unknown states conservatively, preserve raw values and ignore unrecognized event payloads. Never infer success from an unknown tag.

Paths are 1–65,536 UTF-8 bytes without a terminator or embedded NUL. The library retains only an owned copy when needed. All buffers, descriptors, report copies, time records, text destinations, ID slots and pointer slots belong to the caller. Supply valid, naturally aligned storage in a single allocation per range for the duration of the call. Inputs must stay immutable and initialized. Outputs must be exclusive, writable and disjoint from all other arguments and internal storage. Initialize pointer slots to NULL. Do not free, copy ownership, serialize pointers, fabricate addresses or reuse retired aliases. Numeric checks cannot determine provenance, permissions, lifetimes or the size of an arbitrary allocation. Invalid foreign storage may cause undefined behavior.

### Acceptance and events

A successful command with an ID has been accepted. An invalid argument or immediate rejection leaves the ID slot alone. Retain IDs per session and drain `EVENT_COMMAND` for exactly one Completed, Cancelled or Failed outcome per accepted command. In particular, opening a missing file may first return OK and later fail with IO. Command events carry session ID, request ID and command, with generation zero. State, progress, EOF and error events carry a generation. See the [header](../include/mediafacet.h) for fixed tags mirroring the eleven engine states and ten commands. Poll until EMPTY, including before final disposal if outcomes matter. The engine reserves terminal capacity and may coalesce progress. The FFI has no backlog of its own. On QUEUE drain and retry, including during teardown. Configure 6–256 slots, default 256. Six can accommodate a seek transition plus five potential asynchronous events.

Session IDs are unique within the library instance. Source, track, segment and request IDs are interpreted in context. Accepted commands advance request IDs. Replacement, seek, segment changes, stop and close advance generation and invalidate earlier media. An accepted seek fences old PCM immediately even while the decoder lands. A pull already admitted may complete. Device data already committed cannot be recalled.

## Thread and lifetime contract

Serialize all control work for one handle, including polling, presentation and disposal. Independent sessions can run on different threads. The only permitted overlap on a handle is one render call with ordinary control. A lease pins its session. Never race release or successful destruction with any callback. Prevent future dispatch **and** establish a happens-before edge from the last callback's return. A token slot or an instantaneous busy check alone cannot establish quiescence.

1. Choose a configuration on control. Probe first for unknown sample rates or channel counts. Format is immutable per session. For changes retire the old session, configure another, reopen and seek as needed.
2. Create and open. Acquire the sole borrowed token. Play after readiness. A duplicate lease returns TOKEN. The platform must transfer its callback role with synchronization, use only its token and keep the session alive.
3. Seek, pause, change segments or replace the source through control. On temporary loss call `set_connected(0)`. The engine freezes in Interrupted with unread frames preserved. Reconnect with `set_connected(1)` and explicitly `recover`. A connection bit sampled during a transition is advisory. Check the media count and authoritative control state.
4. Call `request_stop` to block new media. A callback that already passed admission may finish. Stop the platform, wait for callbacks and collect pending feedback off-thread. The intent does not join a worker. `stop`, `close` and `destroy` reject a leased session with BUSY.
5. Return the original token through `release`. The slot becomes NULL and all aliases expire, even if the next lease uses the same address. A foreign live token yields SESSION. Never test retirement by using stale pointers.
6. Drain events. Call `stop` to cancel and join, clear the intent and allow a later reopen. Call `close` to join if necessary and permanently retire. A second close returns CLOSED. File I/O must return before join can finish. Only control may wait.
7. Consume remaining events and call `destroy(&session)`. An unclosed session gives STATE except after a failed worker join. Successful destruction clears the sole slot. Calling again on that NULL value succeeds. A NULL slot address is invalid. No aliases survive destruction.

### PCM and measured feedback

[ADR 0003](adr/0003-realtime.md) defines storage and backpressure. Match the source at 8–96 kHz, mono or stereo, with 1–16,384 frames per period. There is no resampler. Defaults are 1,024 frames per callback, 200 ms target, 500 ms maximum and 4 MiB maximum for scratch plus ring. Limits may decrease. The minimum byte budget is 1,024 and small budgets can reject a full codec packet. At 48 kHz stereo the default prefill is 9,600 frames, low water 2,400 and reservation 192,000 bytes. In-flight frames retain credit until presentation. These bounds exclude the host buffer and decoder-private memory.

Only `render_into` accepts the token. Give it initialized exclusive interleaved floats, a **sample count** and a separate report. NULL samples are allowed for zero. At most 32,768 samples enter a slice. Above this limit BUFFER leaves both outputs untouched. Within it an odd stereo count or an over-negotiated request returns INVALID, reports InvalidRequest and clears the samples. STOPPING takes precedence once latched and fills silence. Other validation or admission errors leave outputs alone. Discard failed buffers. Valid pulls report Inactive, Priming, Media, Underrun or Drained. Media and tail silence are counted separately. A final short block can be Drained before the device plays it. A zero pull consumes nothing.

[ADR 0002](adr/0002-clock.md) defines exact source time. Interpret ticks as `ticks × numerator / denominator` seconds. Both factors must be positive. Seek accepts nonnegative time. Ceil both segment endpoints to obtain the sample interval. Keep the device time base as a rational and use checked integer conversions. A track can have unknown duration through EOF.

| Cursor | Origin |
| --- | --- |
| Decoded | Last exclusive source boundary produced by the decoder |
| Queued | Exclusive boundary published by the producer |
| Submitted | Valid media pulled into host storage, including muted media |
| Presented | Last device observation accepted on control |

Snapshot cursors are absolute. Report `submitted` and stats `submitted`/`presented` count media frames in this generation. Stats also include lifetime counters, queue depth and pending credit. Initial position is the anchor until presentation arrives. `queued_frames` is occupancy. Latency and wall time alone do not advance the clock.

**Platform contract for M08.** Preallocate before dispatch. Each successful pull commits its media prefix to submission. Preserve each report by value across a bounded handoff. Keep the session, generation, device time base, measured latency and the mapping of device frames to valid media. Never acknowledge padding. If submission fails after a pull, retire the generation and re-anchor. Already submitted device data must be flushed or its remaining duration measured when switching generations or devices.

Use `present` off RT with the original nonempty report, an absolute signed source position and Exact or Estimated confidence. A full block's upper boundary in frame units is `ceil(anchor × sample_rate) + report.submitted`. Derive the actual position from the device observation, which can lag that boundary. Reject wrong session even for equal generations, stale work, silence-only reports, backwards positions and values beyond this report. The source clock clamps raw signed observations at zero and at a known track end. Only a report reaching that end can use the upper clamp. Pause and interruption freeze feedback. Deliver pending feedback even during starvation to free credit. Ended requires EOF, queue drain and final presentation. Immediate presentation in the example is a simulation. Reports are trusted host records, not authentication credentials.

## Unsafe and failure review

Only `mediafacet-ffi` has a local FFI exception. The workspace and prior crates retain `unsafe_code = "forbid"`. The wire module forbids unsafe. The FFI crate forbids implicit unsafe operations in unsafe functions and denies undocumented unsafe blocks through Clippy. All pointer-taking exports document Safety. There are 27 unique `unsafe(no_mangle)` attributes, 25 unsafe exports, six private unsafe helpers and one unsafe Sync implementation. The 44 production unsafe blocks comprise 39 in [lib.rs](../crates/mediafacet-ffi/src/lib.rs) and five in [render.rs](../crates/mediafacet-ffi/src/render.rs). Test-only blocks comprise one in lib.rs and 25 in [abi.rs](../crates/mediafacet-ffi/tests/abi.rs).

The following audit groups blocks sharing the same precondition. Numbers identify each block in this revision. All lib.rs entries run on the serialized control side. No pointer borrow escapes the call except the explicitly owned handle and leased token.

| Location and operation | Necessity, owner and invariant | Negative or boundary test |
| --- | --- | --- |
| lib 82, 95, 103, 109 · record/input/output | Read two u32s before typed copies. Host lends aligned readable prefix and exclusive output storage. Only Copy records with all scalar bit patterns valid are admitted. Check size before invoking a mutating operation. | Short event leaves the queue intact, wrong version and extended tail |
| lib 119, 130, 133 · handle/command | Borrow a live Box by shared reference only. Check independent writable ID before dispatch. Write only after acceptance. | NULL session, queue pressure with unchanged ID |
| lib 266, 277 · error_text | Store the count and copy static bytes with a trailing NUL into disjoint host storage. | Size query, short unchanged buffer, unknown status, impossible extent |
| lib 313, 333, 465 · with_path/probe_config/open | Construct a bounded immutable byte view only for the closure. The worker receives an owned path. | Invalid UTF-8, NUL, missing file, empty and overlong input |
| lib 359, 376, 409 · default_config/create | Fill caller-owned config, read an initialized slot and transfer one Box into a NULL slot after validation. | Invalid limits, reserved field, extreme channel count, two sessions |
| lib 426, 432, 443 · destroy | Check the live owner's lease and closure before reconstructing the original Box exactly once. Clear slot before drop. | Busy, unclosed, NULL retry and worker panic |
| lib 485, 503, 515, 531, 554, 588, 604, 616, 628, 640 · select_track/play/pause/seek/set_segment/clear_segment/set_volume/recover/stop/close | Forward the control borrow and separate ID to command. Copy checked time inputs by value. | Paused seek burst, empty segment, invalid volume, disconnected recovery and leased stop |
| lib 656, 676, 701 · snapshot/stats/poll_event | Validate disjoint output before collecting or popping. No stored host references. | NULL snapshot, short event and empty queue |
| lib 726, 749, 763 · set_connected/present/request_stop | Only control borrows the session and original report/time copies. Check identity before advancing. | Equal-generation foreign report, retired generation and racing stop intent |
| lib 785, 787, 793, 817, 826 · acquire/release | Read initialized pointer slot, lease a stable field inside the Box, compare identity before release and invalidate slot. Host joins callbacks first. | Duplicate acquire, foreign release, lease blocks disposal |
| render 32, 111, 120 · Sync, report prefix and token borrow | Renderer is Send. Shared fields are immutable or atomic. Host pins a live lease and distinct report through callback exit. | Held ACTIVE refuses release and re-entry |
| render 129, 135, 164 · slice, renderer and output | Form one bounded exclusive initialized buffer. Only the acquiring LEASED → ACTIVE CAS grants mutable UnsafeCell access. Report copy precedes guard's release store. No overlapping mutable references. | Oversized, partial and zero pull, callback shutdown rendezvous |

`span` checks u64 to usize, multiplication, isize bounds, alignment, NULL and address addition before access. Rejected impossible lengths are never dereferenced. Resource and origin guarantees still belong to the host. The test-only owner/reader injections use live storage through join. The allocation probe includes a positive allocation and a free of memory acquired outside the measurement.

Every export uses non-unwinding `extern "C"`. Pure version and capability queries read constants or the static capability matrix. Fallible controls catch unwinding Rust panics as INTERNAL and retire the affected handle. Panic payload destruction is guarded separately. A second panicking payload is intentionally retained. A failed worker join has already consumed the thread handle. The session may miss Closed, so only disposal is allowed after collecting cancellation events. An unexpected worker panic may become visible only at join. Set external control deadlines and investigate stalled requests. No foreign exception may enter Rust. No guarantee covers OOM, abort, double panic during unwinding, corrupt pointers, process faults or a failing panic hook.

The callback relies on validated geometry, bounded index arithmetic, nonzero generations and release/acquire publication. It has no unwinding recovery path. A broken Rust invariant can abort. One token admission attempt, the M06 gate and at most two sample spans bound the work. `OutputBuffer::bounded` binds a pre-negotiated slice without the off-thread `Renderer::buffer` cleanup of arbitrary lengths. The guard only stores an atomic state on exit. There is no Arc transfer, heap operation, lock wait, decoding, I/O, logging, formatting, host callback, event dispatch or resource destruction on the normal render path.

## Evidence and remaining limits

Local M07 verification used Intel macOS 15.8.5, Rust 1.100.1, Xcode 26.3 (17C529), macOS SDK 26.2, deployment 11.0 and one Cargo job. The PR records commit-specific CI evidence. The routine Linux job runs the Rust workspace. Windows tests core. The daily/manual macOS workflow checks core and an offline audio graph. The following **FFI** results come from separate local runs.

| Target | Archive and C ABI | Final smoke / minimal host | Execution |
| --- | --- | --- | --- |
| x86_64-apple-darwin | x86_64 ALL, 27/27 symbols | x86_64 ALL, macOS 11.0, SDK 26.2, 95 / 90 strong imports | Both native Intel, simulated pulls |
| aarch64-apple-darwin | arm64 ALL, 27/27 symbols | arm64 ALL, macOS 11.0, SDK 26.2, 95 / 90 strong imports | Both cross-linked and inspected |

- `scripts/test_ffi.sh` compares declarations, defined native archive symbols, unresolved references in the independent C object and definitions in the linked host. Xcode nm uses `--no-llvm-bc` to read native tables because the pinned Rust LLVM producer is newer than its embedded bitcode reader. A symbol-free lazy_static object is expected. Rust-internal names stay outside the comparison.
- `lipo` and `otool -hv` check archive slices and object subtypes. The isolated `--inspect-ffi` mode of [macos_probe.sh](../scripts/macos_probe.sh) checks final CPU headers, load commands, `LC_BUILD_VERSION` with vtool, linked paths, transitive non-system libraries, nm imports and dyld_info. Both dead-stripped hosts have zero weak imports and just `/usr/lib/libSystem.B.dylib`. There are no additional application dylibs to follow. System libraries terminate the dependency walk. Recheck the actual embedding application, especially when changing linker options.
- Beyond the [M02 baseline](compatibility.md), the live imports add ISO C exit, sin, cos, tan, pow and powf and POSIX pthread_cond_broadcast/destroy/wait. Header availability checks for both 11.0 targets also covered clock_gettime and sched_yield. The SDK stubs expose the stack guard and failure handler in libsystem_c, the Intel stack probe in libsystem_pthread and the arm64 probe in libcompiler_rt. The latter stub hides the probe for pre-10.15 systems. These runtime checks are bounded by the 11.0 target and SDK evidence. An SDK cannot establish actual Big Sur execution.
- Both targets' locked metadata and `cargo tree -e normal,build,features` retain Symphonia FLAC, MP3, PCM and WAV/RIFF. No AAC, ISO MP4 or optional SIMD in the default graph. No change to external locked packages. The sole workspace metadata build script is still num-traits. The existing allocation-counter 0.8.1 is test-only. The compiler supplies std and unwind support. Their live system imports were reviewed in the final executables.
- `rustc --print cfg` on each target provides native 8/32/64-bit atomics. Intel includes SSE4.1 and cmpxchg16b. Apple Silicon includes NEON and LSE. No native-CPU override. Separate optimized assembly inspection of the wrapper and engine render showed the admission CAS (Intel lock cmpxchgb or arm64 casab), atomic stores and bounded copies/zeroing. No callback-side lock service, allocation, retry loop or atomic emulation helper appeared. Invariant panic paths remain. This gives no hardware latency guarantee.

### Regression coverage

The fixture is the repository's reviewed deterministic pulse signal. Tests also generate a short mono WAV and remove the total-sample field from a temporary copy of the FLAC. No private files are needed.

| Acceptance cases | Evidence |
| --- | --- |
| 01–09 | Standalone C11 and C++17 headers, all_v1_layouts, C static assertions and check_header |
| 10–16 | headers_versions_lengths_and_text, rejected path bytes and error-copy sentinels |
| 17–22 | C lifecycle, independent Host instances, asynchronous IO and unsupported container failures |
| 23–26 | rapid_seek_stays_paused_then_segment_drains_exactly, ten requests, one outcome each, 23-frame interval |
| 27–31 | leases_feedback_and_replacement_are_session_local compares actual nonzero signal at frame 4,800, invalid gains, independent clocks and six-slot queue pressure |
| 32–39 | Active guard unit test, busy disposal, release and bounded_pulls_and_explicit_recovery including 32,769 floats |
| 40–45 | 9,600 media plus 400 silence, mono final clamp, 60,000-frame unknown-duration drain, stale/foreign reports and explicit recovery |
| 46–50 | callback_exits_before_worker_join_and_reopen, channel rendezvous and join, repeated close, injected control and worker panic |
| 51–52 | Allocation/free probe over 2,001 calls with positive control, 100 runs each of the Rust unit and integration binaries and 100 C lifecycles |

The Intel C smoke program also completed with Clang ASan+UBSan, separately with TSan, and under `leaks --atExit` with zero detected leaked bytes. These instrumented C runs link an uninstrumented Rust archive. They cannot exclude Rust races or all lifetime defects. The pinned toolchain has no Miri component available. Linux C execution, native arm64 FFI execution, 32-bit layouts, Big Sur machines, Swift/Qt integration, real devices, end-to-end output latency, process crashes and OOM remain untested. No SDK distribution, device adapter or playback UI is part of this milestone.
